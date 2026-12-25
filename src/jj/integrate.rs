//! Taking other work into a checkout's branch with jj's merges, and stopping
//! for the operator the way git does.

use super::engine::{self, author_of, jj_id, rwv_id, signature, Session, Settle};
use super::moved_elsewhere::conflicts_of;
use super::present::head::{self, RefMove};
use super::present::merges::{self, Left, Merged, Merger, Stop};
use super::present::stops::{self, CopySequence, CopyStop, Pick, Recorded, ReplayStop, Step};
use super::present::unsettled::{self, Asked};
use super::present::{blobs, config, index, second_opinion, unconverted, unsupported};
use super::three::{self, Settled};
use super::write::Said;
use super::{change, failed, oid, reach, records, OrFailed};
use crate::git::shared::restore_backup::checkouts;
use crate::git::shared::{
    replay as replay_record, with_trailers, with_trailers_replaced, COPIED_FROM,
    DERIVED_CONTENT_DRIVER_NAME, RWV_MERGE_DRIVER_NAME,
};
use crate::manifest::Manifest;
use crate::state_file::StateFile;
use crate::vcs::{
    Annotation, Authorship, CheckoutView, CommitId, CommitInfo, Committed, Conclude, Conflict,
    DerivedContentPolicy, DerivedContentResolution, EditKind, Effect, Held, HeldWhy, Integrated,
    Integration, MergeOrder, MessageFrom, NewCommit, On, Outcome, RawRefName, RecordKey, Renamed,
    Resumed, Rewrites, Standing, StoppedKind, TreeFrom, VcsError, Why,
};
use jj_lib::commit::Commit;
use jj_lib::conflict_labels::ConflictLabels;
use jj_lib::merge::{Merge, SameChange};
use jj_lib::merged_tree::MergedTree;
use jj_lib::object_id::ObjectId as _;
use jj_lib::repo::Repo;
use jj_lib::settings::SignBehavior;
use pollster::FutureExt as _;
use serde::{Deserialize, Serialize};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::path::Path;

/// What an integration standing stopped in the checkout is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct State {
    pub(super) key: RecordKey,
    branch: Option<RawRefName>,
    pub(super) start: CommitId,
    what: What,
    pub(super) said: String,
    pub(super) stood: Option<Stood>,
    /// What the commits made so far placed by a rename they met.
    renamed: Vec<Renamed>,
}

/// What a stop is gone on from where a `jj` command removed git's files of it,
/// and what tells jj's own copy of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Stood {
    /// The commit jj's working copy was, conflict and all.
    pub(super) copy: CommitId,
    /// Where HEAD stood, that commit's one parent.
    tip: CommitId,
    pub(super) at: CommitId,
    todo: Vec<CommitId>,
    left: Vec<LeftAt>,
    /// Whether the paths of `left` were shown as unresolved again since.
    shown_again: bool,
}

type Version = Option<(u32, String)>;

/// A path in conflict whose file jj takes for a resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LeftAt {
    path: String,
    stages: [Version; 3],
    file: Version,
}

impl Stood {
    fn new(
        copy: &Commit,
        tip: &CommitId,
        at: &CommitId,
        todo: &[CommitId],
        stop: &Option<Stop>,
    ) -> Self {
        let version =
            |entry: &index::Version| entry.map(|(mode, id)| (mode.bits(), id.to_hex().to_string()));
        let left = stop.iter().flat_map(|stop| {
            stop.left.iter().map(|(path, left)| LeftAt {
                path: path.clone(),
                stages: stop.stages[path].each_ref().map(version),
                file: version(&left.file),
            })
        });
        Self {
            copy: rwv_id(copy.id()),
            tip: tip.clone(),
            at: at.clone(),
            todo: todo.to_vec(),
            left: left.collect(),
            shown_again: false,
        }
    }

    /// The paths `files` holds as the stop left them: nothing says whether
    /// that is their resolution.
    fn unsure(
        &self,
        git: &gix::Repository,
        files: &index::Entries,
    ) -> Result<BTreeMap<String, index::Stages>, VcsError> {
        let entry = |version: &Version| {
            let (mode, id) = version.as_ref()?;
            let id = gix::ObjectId::from_hex(id.as_bytes()).ok()?;
            Some((gix::index::entry::Mode::from_bits_retain(*mode), id))
        };
        let left = self.left.iter();
        let left = left.map(|left| (left.path.as_str(), entry(&left.file)));
        let as_left = unconverted::as_left(git, files, left)?;
        let unsure = self.left.iter();
        let unsure = unsure.filter(|left| as_left.contains(&left.path.as_str()));
        Ok(unsure
            .map(|left| (left.path.clone(), left.stages.each_ref().map(entry)))
            .collect())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
enum What {
    Replay {
        onto: CommitId,
        from: CommitId,
        derived: DerivedContentPolicy,
    },
    Merge {
        with: CommitId,
        order: MergeOrder,
        message: String,
        conclude: Conclude,
    },
    Copy {
        commits: Vec<CommitId>,
        mainline: Option<usize>,
        conclude: Conclude,
        /// The copies the branch had taken when the copy stopped.
        made: Vec<CommitId>,
    },
}

/// What stopped in the checkout whose private directory is `private_dir`; an
/// error where its record is there and does not read.
pub(super) fn read_state(private_dir: &Path) -> Result<Option<State>, VcsError> {
    let at = StateFile::JjIntegration.in_dir(private_dir);
    let what = format!("read {at}, which says what stopped here");
    let bytes = match at.read() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        bytes => bytes.or_failed(&what)?,
    };
    let state = serde_json::from_slice(&bytes);
    state.map(Some).map_err(|e| {
        failed(
            what,
            format!("{e:#}. Finish what stopped, or abort it, with git"),
        )
    })
}

fn write_state(private_dir: &Path, state: &State) -> Result<(), VcsError> {
    let bytes = serde_json::to_vec(state).expect("a state serializes");
    StateFile::JjIntegration
        .in_dir(private_dir)
        .publish(&bytes)
        .or_failed("record the stop")
}

pub(super) fn forget_state(private_dir: &Path) {
    let _ = StateFile::JjIntegration.in_dir(private_dir).remove();
    let _ = replay_record::remove_records_in(private_dir);
}

/// End what the integration keyed `key` left in a checkout of the store at
/// `common_dir` once its record is released, but for one still stopped there.
pub(super) fn forget_released(common_dir: &Path, key: &RecordKey) {
    for (_, private_dir) in checkouts(common_dir) {
        let ours = matches!(read_state(&private_dir), Ok(Some(state)) if state.key == *key);
        if ours && stops::kind(&private_dir).is_none() {
            forget_state(&private_dir);
        }
    }
}

/// The operation stopped in the checkout, where a `jj` command that moved the
/// working copy removed git's files of the stop. The branch stands where the
/// stop left it, and HEAD where jj put it.
pub(super) fn ended_by_jj(git: &gix::Repository) -> Result<Option<State>, VcsError> {
    let private_dir = git.git_dir();
    if stops::kind(private_dir).is_some() {
        return Ok(None);
    }
    let Ok(Some(state)) = read_state(private_dir) else {
        return Ok(None);
    };
    let (Some(stood), On::Detached { at }) = (state.stands_at(git)?, head::on(git)?) else {
        return Ok(None);
    };
    if let Some(name) = &state.branch {
        let tip = head::tip(git, &format!("{}{name}", head::HEADS))?;
        if tip.as_ref() != Some(state.branch_stands(&stood)) {
            return Ok(None);
        }
    }
    let still_there = state.kind() == StoppedKind::Replay && at == stood.tip;
    let moved = head::last_move(private_dir);
    let by_jj = match &moved {
        Some(message) if message == super::moved_elsewhere::EXPORTED => {
            state.branch.is_some() || at != state.start
        }
        Some(message) => still_there && *message == stopped_message(&stood.tip),
        None => false,
    };
    let stood = Some(stood);
    Ok(by_jj.then_some(State { stood, ..state }))
}

/// Where the branch stood when the merge or copy stopped in the checkout did.
/// None for a stop git went on from since: its own commands moved the branch.
pub(super) fn branch_at_stop(private_dir: &Path) -> Result<Option<CommitId>, VcsError> {
    let Some(stop) = stops::read(private_dir)?.filter(|stop| stop.kind != StoppedKind::Replay)
    else {
        return Ok(None);
    };
    let state = read_state(private_dir)?.filter(|state| state.is(&stop));
    let stood = state.and_then(|state| state.stood);
    Ok(stood
        .filter(|stood| stop.at.as_ref() == Some(&stood.at))
        .map(|stood| stood.tip))
}

fn stopped_message(tip: &CommitId) -> String {
    format!("rebase: checkout {tip}")
}

impl State {
    pub(super) fn kind(&self) -> StoppedKind {
        match &self.what {
            What::Replay { .. } => StoppedKind::Replay,
            What::Merge { .. } => StoppedKind::Merge,
            What::Copy { .. } => StoppedKind::Copy,
        }
    }

    pub(super) fn label(&self) -> &'static str {
        match &self.what {
            What::Replay { .. } => "rebase",
            What::Merge { .. } => "merge",
            What::Copy { .. } => "cherry-pick",
        }
    }

    /// Where the operation is stopped. A replay's own record says so too after
    /// a `git rebase --continue` stopped it again.
    fn stands_at(&self, git: &gix::Repository) -> Result<Option<Stood>, VcsError> {
        let (Some(stood), What::Replay { onto, .. }) = (&self.stood, &self.what) else {
            return Ok(self.stood.clone());
        };
        let recorded = Recorded::read(git.git_dir(), &self.start, onto)?;
        let Some((tip, left)) = recorded.position(git, onto)? else {
            return Ok(None);
        };
        let Some(Step::Pick(pick)) = left.into_iter().next() else {
            return Ok(None);
        };
        let mut stood = stood.clone();
        if pick.commit != stood.at {
            stood.left.clear();
        }
        Ok(Some(Stood {
            tip,
            at: pick.commit,
            ..stood
        }))
    }

    pub(super) fn branch(&self) -> Option<&RawRefName> {
        self.branch.as_ref()
    }

    fn branch_stands<'a>(&'a self, stood: &'a Stood) -> &'a CommitId {
        match &self.what {
            What::Copy { .. } => &stood.tip,
            What::Replay { .. } | What::Merge { .. } => &self.start,
        }
    }

    pub(super) fn composed(&self) -> bool {
        matches!(
            self.what,
            What::Merge {
                conclude: Conclude::ByCore,
                ..
            } | What::Copy {
                conclude: Conclude::ByCore,
                ..
            }
        )
    }

    /// The commits a stopped copy put on its branch before it stopped.
    pub(super) fn made(&self) -> &[CommitId] {
        match &self.what {
            What::Copy { made, .. } => made,
            What::Replay { .. } | What::Merge { .. } => &[],
        }
    }

    /// Whether the stop git's files tell of is this one.
    pub(super) fn is(&self, stop: &stops::GitStop) -> bool {
        match &self.what {
            What::Replay { onto, .. } => {
                stop.kind == StoppedKind::Replay && stop.onto.as_ref() == Some(onto)
            }
            What::Merge { with, .. } => {
                stop.kind == StoppedKind::Merge && stop.at.as_ref() == Some(with)
            }
            What::Copy { commits, .. } => {
                stop.kind == StoppedKind::Copy
                    && stop.at.as_ref().is_none_or(|at| commits.contains(at))
                    && stop.onto.as_ref().is_none_or(|start| *start == self.start)
                    && (stop.at.is_some() || stop.onto.is_some())
            }
        }
    }
}

pub(super) struct At<'a> {
    pub(super) dir: &'a Path,
    pub(super) private_dir: &'a Path,
    pub(super) common_dir: &'a Path,
}

impl At<'_> {
    pub(super) fn view(&self) -> Result<CheckoutView, VcsError> {
        super::checkout::read(self.dir)
    }

    pub(super) fn refused(&self, why: Why, seen: &CheckoutView) -> VcsError {
        VcsError::Refused {
            repo: self.dir.to_path_buf(),
            refusal: Box::new(crate::vcs::Refusal {
                why,
                now: Some(crate::vcs::Now::Checkout(Box::new(seen.clone()))),
                effect: None,
            }),
        }
    }

    /// A session on the checkout, where it still stands as `seen`.
    fn open(&self, seen: &CheckoutView) -> Result<Session, VcsError> {
        let session = Session::open(self.dir)?;
        match session.stood_on(&seen.on) {
            true => Ok(session),
            false => Err(self.refused(Why::Moved, &self.view()?)),
        }
    }

    pub(super) fn startable(&self, seen: &CheckoutView) -> Result<(), VcsError> {
        if let Some(busy) = &seen.busy {
            return Err(self.refused(Why::Busy(busy.by.clone()), seen));
        }
        if seen.stopped.is_some() {
            return Err(self.refused(Why::Stopped, seen));
        }
        Ok(())
    }
}

/// A commit to write.
pub(super) struct Fresh {
    pub(super) tree: MergedTree,
    pub(super) parents: Vec<CommitId>,
    pub(super) message: String,
    /// The commit this one is a rewrite of, whose change it stays.
    pub(super) like: Option<CommitId>,
    /// Whose author it keeps; the committer's where none.
    pub(super) author: Option<CommitId>,
}

/// Write `fresh`, seen by nothing until a branch takes it, and signed where
/// git signs the commits made here.
pub(super) fn write(session: &Session, fresh: Fresh) -> Result<CommitId, VcsError> {
    write_signed(session, fresh, config::signing_key(&session.git)?)
}

/// [`write`], for a commit of rwv's own bookkeeping: it costs nobody a use of
/// their key.
pub(super) fn write_unsigned(session: &Session, fresh: Fresh) -> Result<CommitId, VcsError> {
    write_signed(session, fresh, None)
}

fn write_signed(
    session: &Session,
    fresh: Fresh,
    key: Option<String>,
) -> Result<CommitId, VcsError> {
    let mut tx = session.transaction();
    let repo = tx.repo_mut();
    let parents = match fresh.parents.is_empty() {
        true => vec![repo.store().root_commit_id().clone()],
        false => fresh.parents.iter().map(jj_id).collect(),
    };
    let mut builder = repo.new_commit(parents, fresh.tree).detach();
    builder.set_description(fresh.message);
    let git = &session.git;
    let who = config::signature(git);
    builder.set_committer(signature(&who));
    match &fresh.author {
        Some(of) => builder.set_author(session.commit(of)?.author().clone()),
        None => builder.set_author(signature(&config::author(git).unwrap_or(who))),
    };
    if let Some(like) = &fresh.like {
        let like = session.commit(like)?;
        builder.set_change_id(like.change_id().clone());
        builder.set_predecessors(vec![like.id().clone()]);
    }
    let what = match key {
        Some(key) => {
            builder.set_sign_behavior(SignBehavior::Force);
            builder.set_sign_key_override(key);
            "write a signed commit"
        }
        None => "write a commit",
    };
    let made = builder.write_hidden().block_on().or_failed(what)?;
    Ok(rwv_id(made.id()))
}

pub(super) fn paths_with_driver(
    git: &gix::Repository,
    declared_in: &CommitId,
    paths: Vec<String>,
) -> Result<Vec<(String, String)>, VcsError> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let mut stack = merges::attributes_of(git, declared_in)?;
    let mut found = stack.selected_attribute_matches(["merge"]);
    let mut out = Vec::new();
    for path in paths {
        if let Some(driver) = merges::driver_of(&mut stack, &mut found, &path)? {
            out.push((path, driver));
        }
    }
    Ok(out)
}

/// Which side of a path both changed `derived` keeps, by the driver the path
/// names; `None` where it merges as any other.
fn kept_side(derived: &DerivedContentPolicy, theirs: &CommitId, driver: &str) -> Option<Side> {
    let lock = driver == RWV_MERGE_DRIVER_NAME;
    let generated = driver == DERIVED_CONTENT_DRIVER_NAME;
    match derived.resolution() {
        _ if !lock && !generated => None,
        DerivedContentResolution::VcsDefault => lock.then_some(Side::Ours),
        DerivedContentResolution::KeepIncoming { incoming } if incoming == theirs && generated => {
            Some(Side::Theirs)
        }
        _ => Some(Side::Ours),
    }
}

#[derive(Clone, Copy)]
pub(super) enum Side {
    Ours,
    Theirs,
}

/// A merge as git makes it.
pub(super) struct AsGit {
    pub(super) tree: MergedTree,
    /// `None` where git merges it all. jj has no conflict for some of what
    /// git stops on, a file renamed two ways, so `tree` does not tell.
    pub(super) stop: Option<Stop>,
    pub(super) said: String,
    /// The files a rename placed, `ours` being here.
    pub(super) renamed: Vec<Renamed>,
}

fn picked_name(session: &Session, commit: &Commit) -> Result<String, VcsError> {
    use gix::prelude::ObjectIdExt as _;
    let id = gix::ObjectId::from_bytes_or_panic(commit.id().as_bytes());
    let short = id
        .attach(&session.git)
        .shorten()
        .or_failed("read a commit")?;
    let subject = commit.description().lines().next().unwrap_or_default();
    Ok(format!("{short} ({subject})"))
}

/// `merged`, jj's merge of `ours` and `theirs`, as git makes it: a path both
/// sides changed that names one of rwv's drivers is resolved to one side, gix
/// decides each other git does not merge line by line, and a file renamed on one
/// side takes what the other changed. Every text is merged by jj.
pub(super) fn resolve_derived(
    session: &Session,
    merged: MergedTree,
    [ours, base, theirs]: [&Settled; 3],
    labels @ [our_label, base_label, their_label]: [&str; 3],
    declared_in: &CommitId,
    side_kept: impl Fn(&str) -> Option<Side>,
) -> Result<AsGit, VcsError> {
    let git = &session.git;
    let [ours_id, base_id, theirs_id] = [ours, base, theirs]
        .map(|term| engine::tree_id(term.tree()).expect("a tree in no conflict is one"));
    let by_us = blobs::changes(git, Some(base_id), ours_id)?;
    let by_them = blobs::changes(git, Some(base_id), theirs_id)?;
    let of_theirs: BTreeMap<&str, index::Version> = by_them
        .iter()
        .map(|(path, _, theirs)| (path.as_str(), *theirs))
        .collect();
    let mut both: BTreeMap<String, index::Stages> = BTreeMap::new();
    for (path, base, ours) in &by_us {
        if let Some(theirs) = of_theirs
            .get(path.as_str())
            .filter(|theirs| *theirs != ours)
        {
            both.insert(path.clone(), [*base, *ours, *theirs]);
        }
    }
    let listed = OnceCell::new();
    let sides = || {
        if listed.get().is_none() {
            let [b, o, t] = [base_id, ours_id, theirs_id].map(|id| index::entries_of_tree(git, id));
            let _ = listed.set([b?, o?, t?]);
        }
        let sides: &[index::Entries; 3] = listed.get().expect("just listed");
        Ok::<_, VcsError>(sides.each_ref())
    };
    let conflict = merged.has_conflict();
    let looks_for_renames =
        conflict || merges::may_have_moved(&by_us, &by_them) && merges::may_meet_a_rename(sides()?);
    if both.is_empty() && !looks_for_renames {
        return as_jj(session, merged, labels);
    }
    let manifest = Manifest::FILE_NAME;
    let conflicted = |path: &str| {
        let held = second_opinion::held_at(&merged, path)?;
        Ok::<_, VcsError>(held.as_resolved().is_none())
    };
    let mut merger = Merger::new(git, declared_in, session.repo.store().merge_options())?;
    let mut settled: index::Changes = BTreeMap::new();
    let mut stopped: BTreeMap<String, index::Stages> = BTreeMap::new();
    let mut left = BTreeMap::new();
    let mut renamed = Vec::new();
    let mut pairs = Vec::new();
    if looks_for_renames {
        let renames = merger.renames_or_say([base_id, ours_id, theirs_id]);
        renamed = renames.placed(sides()?);
        pairs = renames.pairs(sides()?);
    }
    if conflict {
        for pair in pairs {
            if !conflicted(&pair.from)? && !conflicted(&pair.to)? {
                continue;
            }
            both.retain(|path, _| *path != pair.from && *path != pair.to);
            let made = merger.pair(&pair)?;
            settled.insert(pair.from, None);
            if let Some(Merged::Clean(file)) = made {
                settled.insert(pair.to, Some(file));
                continue;
            }
            if let Some(Merged::Stopped(leaves)) = made {
                left.insert(pair.to.clone(), leaves);
            }
            stopped.insert(pair.to, pair.versions.map(Some));
        }
    }
    let kept: BTreeMap<String, Side> =
        paths_with_driver(git, declared_in, both.keys().cloned().collect())?
            .into_iter()
            .filter_map(|(path, driver)| Some((path, side_kept(&driver)?)))
            .collect();
    for (path, stages) in both {
        let by_meaning = match path == manifest {
            true => second_opinion::manifest_in(git, &merged, stages, [our_label, their_label])?,
            false => None,
        };
        let to = match (&by_meaning, kept.get(&path)) {
            (None, Some(Side::Ours)) => stages[1],
            (None, Some(Side::Theirs)) => stages[2],
            _ => match by_meaning.map_or_else(|| merger.file(&path, stages), |m| Ok(Some(m)))? {
                None => continue,
                Some(Merged::Clean(file)) => Some(file),
                Some(Merged::Stopped(leaves)) => {
                    left.insert(path.clone(), leaves);
                    stopped.insert(path, stages);
                    continue;
                }
            },
        };
        settled.insert(path, to);
    }
    let said = merger.said()?;
    let labels = merged.labels().clone();
    let tree = with_paths(session, merged, labels.clone(), &settled, &stopped)?;
    if !tree.has_conflict() {
        let stop = None;
        return Ok(AsGit {
            tree,
            stop,
            said,
            renamed,
        });
    }
    let (held, stages) = engine::split(git, &tree)?;
    let [_, ours, theirs] = sides()?;
    let made = merges::apart(git, held, stages, [ours, theirs], [our_label, their_label])?;
    let named = [our_label, base_label, their_label];
    for (path, leaves) in files_left(session, made.tree, &made.stages, named)? {
        left.entry(path).or_insert(leaves);
    }
    for path in &made.of_two_types {
        if let Some(left) = left.get_mut(path) {
            left.kind = "distinct types";
        }
    }
    let whole = engine::tree_at(session, made.tree);
    let tree = with_paths(session, whole, labels, &BTreeMap::new(), &made.stages)?;
    let stop = Some(Stop {
        tree: made.tree,
        stages: made.stages,
        left,
    });
    Ok(AsGit {
        tree,
        stop,
        said,
        renamed,
    })
}

fn as_jj(session: &Session, tree: MergedTree, labels: [&str; 3]) -> Result<AsGit, VcsError> {
    let stop = conflict_shown(session, &tree, labels)?;
    Ok(AsGit {
        tree,
        stop,
        said: String::new(),
        renamed: Vec::new(),
    })
}

/// What git is shown of `tree` as jj merged it; `None` where nothing in it is
/// in conflict.
pub(super) fn conflict_shown(
    session: &Session,
    tree: &MergedTree,
    labels: [&str; 3],
) -> Result<Option<Stop>, VcsError> {
    if !tree.has_conflict() {
        return Ok(None);
    }
    let (files, stages) = engine::split(&session.git, tree)?;
    let mut held = files;
    for (path, [_, ours, theirs]) in &stages {
        index::set(&mut held, path, ours.or(*theirs));
    }
    let files = index::write_tree(&session.git, &held)?;
    let left = files_left(session, files, &stages, labels)?;
    Ok(Some(Stop {
        tree: files,
        stages,
        left,
    }))
}

/// The file at each path of `stages` git's tools would not read as a conflict
/// in what jj writes: a text marked for them, or the version `tree` holds.
fn files_left(
    session: &Session,
    tree: gix::ObjectId,
    stages: &BTreeMap<String, index::Stages>,
    labels: [&str; 3],
) -> Result<BTreeMap<String, Left>, VcsError> {
    let git = &session.git;
    let options = session.repo.store().merge_options();
    let mut left = BTreeMap::new();
    for (path, stages) in stages {
        let kind = merges::kind(git, stages)?;
        let file = match kind {
            "contents" if merges::reads_as_gits(git, stages, options)? => continue,
            "contents" => merges::marked(git, stages, labels, options)?,
            _ => blobs::version_at(git, Some(tree), path)?,
        };
        left.insert(path.clone(), Left { file, kind });
    }
    Ok(left)
}

/// `tree` with each path of `settled` as given there, and each of `stopped` in
/// conflict. jj's own builder would merge the three versions of such a path
/// again, line by line.
pub(super) fn with_paths(
    session: &Session,
    tree: MergedTree,
    labels: ConflictLabels,
    settled: &index::Changes,
    stopped: &BTreeMap<String, index::Stages>,
) -> Result<MergedTree, VcsError> {
    if settled.is_empty() && stopped.is_empty() {
        return Ok(tree);
    }
    let git = &session.git;
    let store = session.repo.store();
    let mut terms = tree.into_tree_ids();
    if terms.is_resolved() && !stopped.is_empty() {
        terms = Merge::repeated(terms.first().clone(), 2);
    }
    let labels = match labels.num_sides() == Some(terms.num_sides()) {
        true => labels,
        false => ConflictLabels::unlabeled(),
    };
    let ids = terms
        .iter()
        .enumerate()
        .map(|(n, term)| {
            let from = gix::ObjectId::from_bytes_or_panic(term.as_bytes());
            let mut changes = settled.clone();
            for (path, _) in settled.iter().filter(|(_, to)| to.is_none()) {
                if index::is_directory(git, from, path)? {
                    changes.remove(path);
                }
            }
            for (path, [base, ours, theirs]) in stopped {
                if index::is_directory(git, from, path)? {
                    changes.remove(path);
                    continue;
                }
                let version = [ours, base, theirs].get(n).copied().copied().flatten();
                changes.insert(path.clone(), version);
            }
            let id = index::changed_tree(git, from, &changes)?;
            Ok(jj_lib::backend::TreeId::from_bytes(id.as_bytes()))
        })
        .collect::<Result<Vec<_>, VcsError>>()?;
    let ids = Merge::from_vec(ids);
    if let Some(id) = ids.resolve_trivial(SameChange::Accept) {
        return Ok(MergedTree::resolved(store.clone(), id.clone()));
    }
    let (labels, ids) = labels.simplify_with(&ids);
    Ok(MergedTree::new(store.clone(), ids, labels))
}

const MERGE: &str = "merge the two branches";

/// The merge of what the commits `one` and `other` have in common, bases with
/// several bases of their own included; empty where they have nothing.
///
/// Where several bases hold the same change, jj takes each as it stands, the
/// change cancels out, and the text it replaced comes back. This can go once jj
/// merges the bases first itself: https://github.com/jj-vcs/jj/issues/6369
fn common_tree(
    session: &Session,
    repo: &dyn Repo,
    one: &[jj_lib::backend::CommitId],
    other: &jj_lib::backend::CommitId,
) -> Result<Settled, VcsError> {
    let settled = |id| {
        let commit = repo.store().get_commit(id).or_failed("read a commit")?;
        Settled::at(&session.git, MERGE, &commit, None)
    };
    let bases = repo
        .index()
        .common_ancestors(one, std::slice::from_ref(other))
        .block_on()
        .or_failed("find a merge base")?;
    let Some((first, others)) = bases.split_first() else {
        let empty = repo.store().empty_merged_tree();
        return Ok(Settled::of(empty).expect("no files are in conflict"));
    };
    let mut made = settled(first)?;
    for (n, id) in others.iter().enumerate() {
        let base = common_tree(session, repo, &bases[..=n], id)?;
        let next = settled(id)?;
        let merged = three::merge([&made, &base, &next], Default::default(), MERGE)?;
        made = as_a_base(session, merged)?;
    }
    Ok(made)
}

/// `tree`, a merge of bases, as one to merge from. A text in conflict has its
/// markers there, as git leaves them: no side has those lines, so a side that
/// differs from the other there is asked for. Nothing merges with an `rwv.toml`
/// the bases disagree on, and another file is as it was before both.
fn as_a_base(session: &Session, tree: MergedTree) -> Result<Settled, VcsError> {
    if let Some(settled) = Settled::of(tree.clone()) {
        return Ok(settled);
    }
    let git = &session.git;
    let options = session.repo.store().merge_options();
    let (mut held, conflicts) = engine::split(git, &tree)?;
    for (path, stages) in conflicts {
        let version = match merges::kind(git, &stages)? {
            "contents" if path == Manifest::FILE_NAME => {
                let text = "the merge bases disagree on this file\n";
                let text = git.write_blob(text).or_failed("write a base")?.detach();
                Some((gix::index::entry::Mode::FILE, text))
            }
            "contents" => merges::marked(git, &stages, ["one", "before", "other"], options)?,
            _ => stages[0],
        };
        index::set(&mut held, &path, version);
    }
    let made = engine::tree_at(session, index::write_tree(git, &held)?);
    Ok(Settled::of(made).expect("a tree git has is in no conflict"))
}

/// What `old` changed since `below`, made on `dest` by jj, and the three.
fn made_again(
    session: &Session,
    [dest, below, old]: [&Commit; 3],
    what: &str,
) -> Result<(MergedTree, [Settled; 3]), VcsError> {
    let tip = rwv_id(old.id());
    let settled = |commit, tip| Settled::at(&session.git, what, commit, tip);
    let terms = [
        settled(dest, None)?,
        settled(below, Some(&tip))?,
        settled(old, None)?,
    ];
    let labels = [dest, below, old].map(Commit::conflict_label);
    let made = three::merge(terms.each_ref(), labels, what)?;
    Ok((made, terms))
}

/// `theirs` merged into `ours`, conflicts recorded.
pub(super) fn merged_tree(
    session: &Session,
    ours: &CommitId,
    theirs: &CommitId,
    derived: &DerivedContentPolicy,
) -> Result<AsGit, VcsError> {
    let (a, b) = (session.commit(ours)?, session.commit(theirs)?);
    let bases = reach::merge_bases(&session.git, ours, theirs)?;
    let labels = ["HEAD", "merged common ancestors", theirs.as_str()];
    let holds_all = match (bases.contains(ours), bases.contains(theirs)) {
        (true, _) => Some(&b),
        (_, true) => Some(&a),
        _ => None,
    };
    if let Some(holds_all) = holds_all {
        return as_jj(session, holds_all.tree(), labels);
    }
    unsettled::refuse_terms(&session.git, MERGE, ours, theirs)?;
    let (merged, terms) = {
        let mut tx = session.transaction();
        let repo = tx.repo_mut();
        repo.index_commits(&[a.clone(), b.clone()])
            .block_on()
            .or_failed("read history")?;
        let base = common_tree(session, repo, &[a.id().clone()], b.id())?;
        let labels = [
            a.conflict_label(),
            "merged common ancestors".to_owned(),
            b.conflict_label(),
        ];
        let settled = |commit| Settled::at(&session.git, MERGE, commit, None);
        let terms = [settled(&a)?, base, settled(&b)?];
        (three::merge(terms.each_ref(), labels, MERGE)?, terms)
    };
    resolve_derived(session, merged, terms.each_ref(), labels, ours, |driver| {
        kept_side(derived, theirs, driver)
    })
}

fn effect(state: &State, tip: &CommitId) -> Effect {
    moved(state, &state.start, tip)
}

fn moved(state: &State, from: &CommitId, tip: &CommitId) -> Effect {
    match &state.branch {
        Some(name) if tip != from => Effect::Branch {
            name: name.clone(),
            from: Some(from.clone()),
            to: Some(tip.clone()),
        },
        _ => Effect::none(),
    }
}

/// Where the checkout stands once `state`'s branch is at `tip`.
fn standing(state: &State, tip: &CommitId) -> On {
    match &state.branch {
        Some(name) => On::Branch {
            name: name.clone(),
            tip: Some(tip.clone()),
        },
        None => On::Detached { at: tip.clone() },
    }
}

fn branch_move(state: &State, tip: &CommitId) -> Vec<RefMove> {
    branch_move_from(state, &state.start, tip)
}

fn branch_move_from(state: &State, from: &CommitId, tip: &CommitId) -> Vec<RefMove> {
    state
        .branch
        .iter()
        .map(|name| RefMove::branch(name, Some(from), Some(tip)))
        .collect()
}

pub(super) fn integrate(
    at: At<'_>,
    seen: &CheckoutView,
    how: Integration,
) -> Result<Integrated, VcsError> {
    at.startable(seen)?;
    let (branch, start) = match &seen.on {
        On::Branch {
            name,
            tip: Some(tip),
        } => (Some(name.clone()), tip.clone()),
        On::Detached { at } => (None, at.clone()),
        _ => return Err(at.refused(Why::Moved, seen)),
    };
    let held: Vec<Held> = seen
        .edits
        .iter()
        .filter(|e| e.kind != EditKind::Untracked)
        .map(|e| Held {
            path: e.path.clone(),
            why: HeldWhy::EditedAndMoved,
        })
        .collect();
    if !held.is_empty() {
        return Err(at.refused(Why::EditsHeld(held), seen));
    }
    let now = at.view()?;
    if now.on != seen.on || now.stopped.is_some() {
        return Err(at.refused(Why::Moved, &now));
    }
    let git = super::gix_at(at.dir)?;
    let incoming: &[CommitId] = match &how {
        Integration::Replay { onto, .. } => std::slice::from_ref(onto),
        Integration::Merge { with, .. } => std::slice::from_ref(with),
        Integration::Copy { commits, .. } => commits,
    };
    for commit in incoming {
        unsupported::names_in(&git, Some(&start), commit, std::iter::empty())?;
    }
    blobs::before_integrating(&git, &start, &how)?;
    record_finished_outside(&at)?;
    let session = at.open(seen)?;
    let key = how.key().clone();
    match how {
        Integration::Replay {
            onto,
            from,
            derived,
            ..
        } => {
            if let DerivedContentResolution::KeepIncoming { .. } = derived.resolution() {
                return Err(at.refused(Why::Unsupported, seen));
            }
            let mut left = Vec::new();
            for id in commits_between(&session.git, &from, &start)? {
                let commit = session.commit(&id)?;
                if commit.tree_ids() != below(&commit)?.tree_ids() {
                    left.extend([Step::Pick(pick(&session, &id)?), Step::Record]);
                }
            }
            let progress = Progress {
                tip: onto.clone(),
                last: None,
                recorded: Recorded {
                    record: Some(String::new()),
                    plan: Some(match left.is_empty() {
                        true => "noop\n".to_owned(),
                        false => stops::plan(at.private_dir, &start, &onto, &left),
                    }),
                },
                left,
            };
            let state = State {
                key,
                branch,
                start,
                what: What::Replay {
                    onto,
                    from,
                    derived,
                },
                said: String::new(),
                stood: None,
                renamed: Vec::new(),
            };
            refuse_conflicted(&session, &state, &state.start, &progress.tip)?;
            replay(at, session, state, progress)
        }
        Integration::Merge {
            with,
            order,
            message,
            notes,
            derived,
            conclude,
            ..
        } => {
            let state = State {
                key,
                branch,
                start: start.clone(),
                what: What::Merge {
                    with: with.clone(),
                    order,
                    message: with_trailers(&message, &notes),
                    conclude,
                },
                said: String::new(),
                stood: None,
                renamed: Vec::new(),
            };
            refuse_conflicted(&session, &state, &start, &with)?;
            merge(at, session, state, &start, &with, &derived)
        }
        Integration::Copy {
            commits,
            mainline,
            conclude,
            ..
        } => {
            if conclude == Conclude::ByCore && commits.len() != 1 {
                return Err(at.refused(Why::Unsupported, seen));
            }
            let state = State {
                key,
                branch,
                start: start.clone(),
                what: What::Copy {
                    commits: commits.clone(),
                    mainline,
                    conclude,
                    made: Vec::new(),
                },
                said: String::new(),
                stood: None,
                renamed: Vec::new(),
            };
            copy(at, session, state, start, commits)
        }
    }
}

/// The commits of `from..to` that are no merge, oldest first.
fn commits_between(
    git: &gix::Repository,
    from: &CommitId,
    to: &CommitId,
) -> Result<Vec<CommitId>, VcsError> {
    Ok(between(git, from, to)?
        .into_iter()
        .filter(|c| c.parents.len() <= 1)
        .map(|c| c.id)
        .collect())
}

/// The commits of `from..to`, oldest first.
fn between(
    git: &gix::Repository,
    from: &CommitId,
    to: &CommitId,
) -> Result<Vec<CommitInfo>, VcsError> {
    use crate::vcs::History as _;
    let history = super::history::JjHistory {
        opened_at: git.common_dir().to_path_buf(),
    };
    let mut found = history.commits(&crate::vcs::Range::beyond(to, from))?;
    found.reverse();
    Ok(found)
}

/// The commit a replay takes what `commit` changed against.
fn below(commit: &Commit) -> Result<Commit, VcsError> {
    let mut parents = commit
        .parents()
        .block_on()
        .or_failed("read a commit's parents")?;
    Ok(parents.remove(0))
}

fn refuse_conflicted(
    session: &Session,
    state: &State,
    from: &CommitId,
    to: &CommitId,
) -> Result<(), VcsError> {
    let branch = state.branch.as_ref().map_or("HEAD", |name| name.as_str());
    engine::refuse_conflicted(&session.git, branch, Some(from), to)
}

fn pick(session: &Session, id: &CommitId) -> Result<Pick, VcsError> {
    let commit = session.commit(id)?;
    Ok(Pick {
        commit: id.clone(),
        summary: commit
            .description()
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned(),
    })
}

/// How far a replay has come.
struct Progress {
    tip: CommitId,
    /// The commit last copied, or dropped.
    last: Option<CommitId>,
    recorded: Recorded,
    left: Vec<Step>,
}

/// Run each step left in turn, and settle the checkout on the result, or on
/// the first commit that conflicts.
fn replay(
    at: At<'_>,
    mut session: Session,
    mut state: State,
    progress: Progress,
) -> Result<Integrated, VcsError> {
    let What::Replay { onto, derived, .. } = &state.what else {
        unreachable!("a replay's state is one");
    };
    let Progress {
        mut tip,
        mut last,
        mut recorded,
        left,
    } = progress;
    let mut asked = Vec::new();
    for step in &left {
        if let Step::Pick(pick) = step {
            let against = below(&session.commit(&pick.commit)?)?;
            asked.push(Asked {
                commit: pick.commit.clone(),
                against: Some(rwv_id(against.id())),
            });
        }
    }
    unsettled::refuse(
        &session.git,
        "carry this branch's commits".to_owned(),
        &asked,
    )?;
    for (n, step) in left.iter().enumerate() {
        let id = match step {
            Step::Pick(pick) => &pick.commit,
            Step::Record => {
                if let Some(last) = &last {
                    recorded.add(last, &tip);
                }
                continue;
            }
        };
        last = Some(id.clone());
        let old = session.commit(id)?;
        let below = below(&old)?;
        let dest = session.commit(&tip)?;
        let (tree, terms) = made_again(&session, [&dest, &below, &old], "replay a commit")?;
        let name = picked_name(&session, &old)?;
        let merged = resolve_derived(
            &session,
            tree,
            terms.each_ref(),
            ["HEAD", &format!("parent of {name}"), &name],
            &tip,
            |driver| kept_side(derived, id, driver),
        )?;
        let renamed = merged.renamed.iter().cloned().map(Renamed::turned);
        state.renamed.extend(renamed);
        if merged.stop.is_some() {
            return stop_replay(at, session, state, (tip, recorded), &left, n, merged);
        }
        let tree = merged.tree;
        let emptied = tree.tree_ids() == dest.tree_ids() && below.tree_ids() != old.tree_ids();
        if emptied && !keeps_emptied(derived) {
            continue;
        }
        tip = write(
            &session,
            Fresh {
                tree,
                parents: vec![tip],
                message: old.description().to_owned(),
                like: Some(id.clone()),
                author: Some(id.clone()),
            },
        )?;
    }
    let rewritten = recorded.rewritten(onto);
    let outcome = replayed(&session.git, &state, &tip, &recorded)?;
    session.settle(
        Settle {
            moves: branch_move(&state, &tip),
            message: Some(format!(
                "rebase (finish): returning to refs/heads/{}",
                state.branch.as_ref().map_or("", |b| b.as_str())
            )),
            leaves: vec![state.start.clone()],
            copies: map_of(&outcome),
            stop: change::Stop::Ends,
            ..Settle::at(standing(&state, &tip))
        },
        Said {
            key: Some(&state.key),
            outcome: Some(records::stored(&outcome)),
            ..Said::of("rwv: replay")
        },
    )?;
    drop(session);
    super::present::hooks::after_replay(&super::gix_at(at.dir)?, at.dir, &rewritten);
    Ok(Integrated::Done {
        view: at.view()?,
        effect: effect(&state, &tip),
    })
}

fn keeps_emptied(derived: &DerivedContentPolicy) -> bool {
    matches!(
        derived.resolution(),
        DerivedContentResolution::KeepTargetSideKeepingEmpty
    )
}

fn map_of(outcome: &Outcome) -> Vec<(CommitId, Option<CommitId>)> {
    match outcome {
        Outcome::Integrated { rewrites, .. } => rewrites.map.clone(),
        _ => Vec::new(),
    }
}

/// What the replay `state` is of made of each commit, as `recorded` tells it:
/// no commit's image where that does not account for every commit.
fn replayed(
    git: &gix::Repository,
    state: &State,
    tip: &CommitId,
    recorded: &Recorded,
) -> Result<Outcome, VcsError> {
    let What::Replay { onto, from, .. } = &state.what else {
        unreachable!("a replay's state is one");
    };
    let ids = |from, to| -> Result<Vec<CommitId>, VcsError> {
        let found = between(git, from, to)?;
        Ok(found.into_iter().map(|c| c.id).collect())
    };
    let written = ids(onto, tip)?;
    let told = replay_record::read(
        recorded.record.as_deref(),
        recorded.plan.as_deref(),
        &ids(from, &state.start)?,
        onto,
        &written,
    );
    Ok(Outcome::Integrated {
        tip: tip.clone(),
        rewrites: Rewrites {
            complete: told.is_some(),
            map: told.map(|told| told.images).unwrap_or_default(),
            written,
            superseded: Vec::new(),
        },
        derived_resolved: dropped_derived(git, from, &state.start, tip)?,
        renamed: still_placed(git, state, tip)?,
    })
}

/// What a stop came to that the operator ended with git's own command: its
/// branch moved and none of git's stop files left. It is read of git alone,
/// which jj may not know of yet.
pub(super) fn finished_outside(dir: &Path) -> Result<Option<Outcome>, VcsError> {
    let git = super::gix_at(dir)?;
    let private_dir = git.git_dir().to_path_buf();
    if stops::kind(&private_dir).is_some() {
        return Ok(None);
    }
    let Some(state) = read_state(&private_dir)? else {
        return Ok(None);
    };
    let tip = match &state.branch {
        Some(name) => head::tip(&git, &format!("{}{name}", head::HEADS))?,
        None => head::on(&git)?.commit().cloned(),
    };
    let Some(tip) = tip.filter(|tip| *tip != state.start) else {
        return Ok(None);
    };
    if ended_by_jj(&git)?.is_some() {
        return Ok(None);
    }
    if let What::Copy { .. } = &state.what {
        return copied(&git, &state, &tip).map(Some);
    }
    if let What::Replay { onto, .. } = &state.what {
        let recorded = Recorded::read(&private_dir, &state.start, onto)?;
        return replayed(&git, &state, &tip, &recorded).map(Some);
    }
    let What::Merge { with, order, .. } = &state.what else {
        unreachable!("a stop is a replay, a merge or a copy");
    };
    let parents = super::history::info(&git, &tip)?.parents;
    let expected = match order {
        MergeOrder::HeadFirst => [state.start.clone(), with.clone()],
        MergeOrder::IncomingFirst => [with.clone(), state.start.clone()],
    };
    Ok(Some(merged_outcome(
        &tip,
        vec![tip.clone()],
        parents == expected,
        still_placed(&git, &state, &tip)?,
    )))
}

/// [`record_finished_outside`] where that integration ran detached, so its
/// state tells its result from `HEAD`: called before anything moves `HEAD`.
pub(super) fn record_detached_finished_outside(at: &At<'_>) -> Result<(), VcsError> {
    if read_state(at.private_dir)?.is_some_and(|state| state.branch.is_none()) {
        record_finished_outside(at)?;
    }
    Ok(())
}

/// Write the record of an integration the operator finished with git itself,
/// while the state [`finished_outside`] reads it from still stands: an
/// integration starting in the checkout replaces that state.
fn record_finished_outside(at: &At<'_>) -> Result<(), VcsError> {
    let Some(previous) = read_state(at.private_dir)? else {
        return Ok(());
    };
    let recorded = records::record(at.common_dir, &previous.key)?;
    if let Some(outcome) = recorded.and_then(|record| record.done) {
        records::write_record(at.common_dir, &previous.key, &outcome)?;
    }
    Ok(())
}

/// What `state` holds as placed that `tip` still has there: a later commit or
/// the operator may have moved it on.
fn still_placed(
    git: &gix::Repository,
    state: &State,
    tip: &CommitId,
) -> Result<Vec<Renamed>, VcsError> {
    if state.renamed.is_empty() {
        return Ok(Vec::new());
    }
    let held = index::entries_of(git, tip)?;
    let stands = |file: &&Renamed| file.stands().iter().all(|path| held.contains_key(*path));
    Ok(state.renamed.iter().filter(stands).cloned().collect())
}

/// The derived paths `from..start` changed whose version `tip` does not hold.
fn dropped_derived(
    git: &gix::Repository,
    from: &CommitId,
    start: &CommitId,
    tip: &CommitId,
) -> Result<Vec<String>, VcsError> {
    let bases = reach::merge_bases(git, from, start)?;
    let now = Some(blobs::tree_of(git, tip)?);
    let mut candidates = Vec::new();
    for (path, _, at_start) in
        blobs::changes_between(git, bases.first().or(Some(from)), Some(start))?
    {
        if at_start != blobs::version_at(git, now, &path)? {
            candidates.push(path);
        }
    }
    Ok(paths_with_driver(git, tip, candidates)?
        .into_iter()
        .filter(|(_, driver)| {
            driver == DERIVED_CONTENT_DRIVER_NAME || driver == RWV_MERGE_DRIVER_NAME
        })
        .map(|(path, _)| path)
        .collect())
}

/// Stand at the commit below `left[n]`, the first that conflicts, its conflict
/// in the files and the index, with git's own rebase state beside it: the
/// branch and the commits still to copy stay as they were.
fn stop_replay(
    at: At<'_>,
    mut session: Session,
    state: State,
    (tip, recorded): (CommitId, Recorded),
    left: &[Step],
    n: usize,
    AsGit {
        tree, stop, said, ..
    }: AsGit,
) -> Result<Integrated, VcsError> {
    let (What::Replay { onto, derived, .. }, Step::Pick(stopped)) = (&state.what, &left[n]) else {
        unreachable!("a replay stops at a commit");
    };
    let old = session.commit(&stopped.commit)?;
    let signs = config::signs(&session.git)?;
    let mut tx = session.transaction();
    let conflicted = tx
        .repo_mut()
        .new_commit(vec![jj_id(&tip)], tree)
        .set_change_id(old.change_id().clone())
        .set_predecessors(vec![old.id().clone()])
        .set_description(old.description())
        .set_author(old.author().clone())
        .detach()
        .write_hidden()
        .block_on()
        .or_failed("record the conflict")?;
    let stands = State {
        said,
        stood: Some(Stood::new(&conflicted, &tip, &stopped.commit, &[], &stop)),
        ..state.clone()
    };
    let copies = recorded.rewritten(onto).into_iter();
    let record_stop = |_: &Session| {
        stops::write_replay(
            at.private_dir,
            &ReplayStop {
                branch: state.branch.as_ref(),
                start: &state.start,
                onto,
                done: &left[..n],
                at: stopped,
                todo: &left[n + 1..],
                keeps_emptied: keeps_emptied(derived),
                signs,
                message: old.description(),
                author: author_of(&old),
                recorded: &recorded,
            },
        )?;
        write_state(at.private_dir, &stands)?;
        records::write_stop(at.common_dir, &state.key, StoppedKind::Replay, at.dir)
    };
    session.settle(
        Settle {
            message: Some(stopped_message(&tip)),
            files: Some(rwv_id(conflicted.id())),
            shows: stop,
            copies: copies.map(|(was, now)| (was, Some(now))).collect(),
            stop: change::Stop::Begins,
            ..Settle::at(On::Detached { at: tip.clone() })
        },
        Said {
            key: Some(&state.key),
            then: Some(Box::new(record_stop)),
            ..Said::of("rwv: replay, stopped on a conflict")
        },
    )?;
    drop(session);
    stopped_now(at, Effect::none())
}

fn paths_of(stop: &Option<Stop>) -> Vec<String> {
    let stages = stop.iter().flat_map(|stop| stop.stages.keys());
    stages.cloned().collect()
}

fn stopped_now(at: At<'_>, effect: Effect) -> Result<Integrated, VcsError> {
    let view = at.view()?;
    let conflicts = conflicts(at.dir, &view)?;
    let mut vcs_said = match &view.stopped {
        Some(stopped) => stopped.vcs_said.clone(),
        None => String::new(),
    };
    for c in &conflicts {
        vcs_said.push_str(&format!("CONFLICT: {}\n", c.path));
    }
    Ok(Integrated::Stopped {
        view,
        effect,
        conflicts,
        vcs_said,
    })
}

fn merge(
    at: At<'_>,
    mut session: Session,
    mut state: State,
    start: &CommitId,
    with: &CommitId,
    derived: &DerivedContentPolicy,
) -> Result<Integrated, VcsError> {
    let What::Merge {
        order,
        message,
        conclude,
        ..
    } = &state.what
    else {
        unreachable!("a merge's state is one");
    };
    let holds = !records::none_reaches(&session.git, with, vec![oid(start)])?;
    if holds && *order == MergeOrder::HeadFirst {
        records::write_record(
            at.common_dir,
            &state.key,
            &merged_outcome(start, Vec::new(), true, Vec::new()),
        )?;
        return Ok(Integrated::Done {
            view: at.view()?,
            effect: Effect::none(),
        });
    }
    let AsGit {
        tree,
        stop,
        said,
        renamed,
    } = merged_tree(&session, start, with, derived)?;
    state.renamed.extend(renamed);
    let clean = stop.is_none();
    if clean && *conclude == Conclude::ByVcs {
        let message = message.clone();
        let tip = conclude_merge(&mut session, &state, tree, message)?;
        return Ok(Integrated::Done {
            view: at.view()?,
            effect: effect(&state, &tip),
        });
    }
    let conflicts = paths_of(&stop);
    let mut tx = session.transaction();
    let standing_merge = tx
        .repo_mut()
        .new_commit(vec![jj_id(start)], tree)
        .set_description(message.clone())
        .detach()
        .write_hidden()
        .block_on()
        .or_failed("record the merge")?;
    let stood = Stood::new(&standing_merge, start, with, &[], &stop);
    let stopped = State {
        said,
        stood: Some(stood),
        ..state.clone()
    };
    let record_stop = |_: &Session| {
        stops::write_merge(at.private_dir, start, with, message, &conflicts)?;
        write_state(at.private_dir, &stopped)?;
        records::write_stop(at.common_dir, &state.key, StoppedKind::Merge, at.dir)
    };
    session.settle(
        Settle {
            files: Some(rwv_id(standing_merge.id())),
            shows: stop,
            stop: change::Stop::Begins,
            ..Settle::at(standing(&state, start))
        },
        Said {
            key: Some(&state.key),
            then: Some(Box::new(record_stop)),
            ..Said::of("rwv: merge, stopped before its commit")
        },
    )?;
    drop(session);
    match clean {
        true => Ok(Integrated::Composed {
            view: at.view()?,
            effect: Effect::none(),
        }),
        false => stopped_now(at, Effect::none()),
    }
}

/// The parent of `old` a copy of it is taken against.
fn copied_against(old: &Commit, mainline: Option<usize>) -> Result<Commit, VcsError> {
    let mut parents = old
        .parents()
        .block_on()
        .or_failed("read a commit's parents")?;
    let id = rwv_id(old.id());
    let n = match mainline {
        Some(n) => n,
        None if parents.len() == 1 => 1,
        None => {
            return Err(super::failed(
                format!("copy {}", id.short()),
                "it is a merge, and no parent to copy it against was named",
            ))
        }
    };
    match n.checked_sub(1).filter(|at| *at < parents.len()) {
        Some(at) => Ok(parents.swap_remove(at)),
        None => Err(super::failed(
            format!("copy {}", id.short()),
            format!("it has no parent {n}"),
        )),
    }
}

/// `message` naming `source` as `git cherry-pick -x` does: in the trailer
/// block that ends it, or in one of its own.
fn copied_message(message: &str, source: &CommitId) -> String {
    let text = message.trim_end();
    let last = text.rsplit("\n\n").next().unwrap_or_default();
    let trailer = |line: &str| {
        line.starts_with(COPIED_FROM)
            || line.split_once(": ").is_some_and(|(token, _)| {
                !token.is_empty()
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
    };
    let ends_in_trailers = last.len() < text.len() && last.lines().all(trailer);
    let gap = match text.is_empty() {
        true => "",
        false if ends_in_trailers => "\n",
        false => "\n\n",
    };
    format!("{text}{gap}{COPIED_FROM}{source})\n")
}

/// Copy each of `todo` onto `stood`, where the branch stands, and settle the
/// checkout on the last copy, or on the last before the first that conflicts.
fn copy(
    at: At<'_>,
    mut session: Session,
    mut state: State,
    stood: CommitId,
    todo: Vec<CommitId>,
) -> Result<Integrated, VcsError> {
    let What::Copy {
        mainline,
        conclude,
        made,
        ..
    } = &mut state.what
    else {
        unreachable!("a copy's state is one");
    };
    let what = || "copy these commits".to_owned();
    unsettled::refuse(&session.git, what(), &[Asked::alone(stood.clone())])?;
    let mut asked = Vec::new();
    for id in &todo {
        let against = copied_against(&session.commit(id)?, *mainline)?;
        asked.push(Asked {
            commit: id.clone(),
            against: Some(rwv_id(against.id())),
        });
    }
    unsettled::refuse(&session.git, what(), &asked)?;
    let mut tip = stood.clone();
    for (n, id) in todo.iter().enumerate() {
        let old = session.commit(id)?;
        let below = copied_against(&old, *mainline)?;
        let dest = session.commit(&tip)?;
        let (tree, terms) = made_again(&session, [&dest, &below, &old], "copy a commit")?;
        let held = *conclude == Conclude::ByCore;
        let name = picked_name(&session, &old)?;
        let merged = resolve_derived(
            &session,
            tree,
            terms.each_ref(),
            ["HEAD", &format!("parent of {name}"), &name],
            &tip,
            |driver| (held && driver == RWV_MERGE_DRIVER_NAME).then_some(Side::Ours),
        )?;
        state.renamed.extend(merged.renamed.iter().cloned());
        if merged.stop.is_some() || held {
            return stop_copy(at, session, state, (&stood, &tip), &todo[n..], merged);
        }
        let tree = merged.tree;
        if tree.tree_ids() == dest.tree_ids() {
            continue;
        }
        tip = write(
            &session,
            Fresh {
                tree,
                parents: vec![tip],
                message: copied_message(old.description(), id),
                like: None,
                author: Some(id.clone()),
            },
        )?;
        made.push(tip.clone());
    }
    finish_copy(at, &mut session, &state, &stood, &tip)
}

/// Stand with the branch at `tip` and the copy of the first of `todo` left in
/// the files and the index, as `git cherry-pick` leaves one: conflicted, or
/// for core to conclude.
fn stop_copy(
    at: At<'_>,
    mut session: Session,
    state: State,
    (stood, tip): (&CommitId, &CommitId),
    todo: &[CommitId],
    AsGit {
        tree, stop, said, ..
    }: AsGit,
) -> Result<Integrated, VcsError> {
    let What::Copy {
        commits, mainline, ..
    } = &state.what
    else {
        unreachable!("a copy's state is one");
    };
    let old = session.commit(&todo[0])?;
    let message = copied_message(old.description(), &todo[0]);
    let conflicts = paths_of(&stop);
    let conflicted = stop.is_some();
    let mut tx = session.transaction();
    let standing_copy = tx
        .repo_mut()
        .new_commit(vec![jj_id(tip)], tree)
        .set_description(message.clone())
        .set_author(old.author().clone())
        .detach()
        .write_hidden()
        .block_on()
        .or_failed("record the copy")?;
    let stopped = State {
        said,
        stood: Some(Stood::new(&standing_copy, tip, &todo[0], &todo[1..], &stop)),
        ..state.clone()
    };
    let logged = (stood != tip)
        .then(|| logged_copy(&session, tip))
        .transpose()?;
    let record_stop = |session: &Session| {
        let picks = todo
            .iter()
            .map(|id| pick(session, id))
            .collect::<Result<Vec<_>, _>>()?;
        stops::write_copy(
            at.private_dir,
            &CopyStop {
                at: &todo[0],
                message: &message,
                conflicts: &conflicts,
                sequence: (commits.len() > 1).then_some(CopySequence {
                    start: &state.start,
                    tip,
                    todo: &picks,
                    mainline: *mainline,
                }),
            },
        )?;
        write_state(at.private_dir, &stopped)?;
        records::write_stop(at.common_dir, &state.key, StoppedKind::Copy, at.dir)
    };
    session.settle(
        Settle {
            moves: branch_move_from(&state, stood, tip),
            message: logged,
            files: Some(rwv_id(standing_copy.id())),
            shows: stop,
            stop: change::Stop::Begins,
            ..Settle::at(standing(&state, tip))
        },
        Said {
            key: Some(&state.key),
            then: Some(Box::new(record_stop)),
            ..Said::of("rwv: copy, stopped before its commit")
        },
    )?;
    drop(session);
    let effect = moved(&state, stood, tip);
    match conflicted {
        true => stopped_now(at, effect),
        false => Ok(Integrated::Composed {
            view: at.view()?,
            effect,
        }),
    }
}

/// What the log says of a branch moved to the copy `tip`.
fn logged_copy(session: &Session, tip: &CommitId) -> Result<String, VcsError> {
    Ok(format!("cherry-pick: {}", pick(session, tip)?.summary))
}

/// Move the branch from `stood` to the last copy, `tip`, and end the copy.
fn finish_copy(
    at: At<'_>,
    session: &mut Session,
    state: &State,
    stood: &CommitId,
    tip: &CommitId,
) -> Result<Integrated, VcsError> {
    let outcome = copied(&session.git, state, tip)?;
    settle_copy(session, state, (stood, tip), copy_done(state, &outcome))?;
    Ok(Integrated::Done {
        view: at.view()?,
        effect: moved(state, stood, tip),
    })
}

fn copy_done<'a>(state: &'a State, outcome: &Outcome) -> (change::Stop, Said<'a>) {
    let said = Said {
        key: Some(&state.key),
        outcome: Some(records::stored(outcome)),
        ..Said::of("rwv: copy")
    };
    (change::Stop::Ends, said)
}

fn settle_copy(
    session: &mut Session,
    state: &State,
    (stood, tip): (&CommitId, &CommitId),
    (stop, said): (change::Stop, Said<'_>),
) -> Result<(), VcsError> {
    let message = (stood != tip)
        .then(|| logged_copy(session, tip))
        .transpose()?;
    session.settle(
        Settle {
            moves: branch_move_from(state, stood, tip),
            message,
            leaves: off_branch(&session.git, state)?,
            stop,
            ..Settle::at(standing(state, tip))
        },
        said,
    )
}

/// The commit a `jj` command left HEAD on, off the branch of the operation.
fn off_branch(git: &gix::Repository, state: &State) -> Result<Vec<CommitId>, VcsError> {
    Ok(match head::on(git)? {
        On::Detached { at } if at != state.start => vec![at],
        _ => Vec::new(),
    })
}

/// What each commit of the copy `state` is of became on the branch now at
/// `tip`, by the line `git cherry-pick -x` leaves in a copy's message, so that
/// one the operator's own git finished reads the same.
fn copied(git: &gix::Repository, state: &State, tip: &CommitId) -> Result<Outcome, VcsError> {
    let What::Copy { commits, .. } = &state.what else {
        unreachable!("a copy's state is one");
    };
    let made: Vec<_> = between(git, &state.start, tip)?
        .into_iter()
        .filter(|made| made.parents.len() <= 1)
        .collect();
    let written: Vec<CommitId> = made.iter().map(|made| made.id.clone()).collect();
    let map: Vec<(CommitId, Option<CommitId>)> = commits
        .iter()
        .map(|was| {
            let now = made
                .iter()
                .find(|made| made.copied_from.as_ref() == Some(was))
                .map(|made| made.id.clone());
            (was.clone(), now)
        })
        .collect();
    let complete = map.iter().filter(|(_, now)| now.is_some()).count() == written.len();
    let renamed = still_placed(git, state, tip)?;
    Ok(copied_outcome(tip, map, written, complete, renamed))
}

fn copied_outcome(
    tip: &CommitId,
    map: Vec<(CommitId, Option<CommitId>)>,
    written: Vec<CommitId>,
    complete: bool,
    renamed: Vec<Renamed>,
) -> Outcome {
    Outcome::Integrated {
        tip: tip.clone(),
        rewrites: Rewrites {
            map,
            written,
            superseded: Vec::new(),
            complete,
        },
        derived_resolved: Vec::new(),
        renamed,
    }
}

/// Commit the resolution standing where a copy stopped, unless the operator
/// committed it or it holds no change, and copy the commits left.
fn resume_copy(
    at: At<'_>,
    seen: &CheckoutView,
    mut state: State,
    say: &mut dyn FnMut(String),
) -> Result<Integrated, VcsError> {
    let stood = seen
        .on
        .commit()
        .cloned()
        .expect("a stopped copy stands on a commit");
    let mut session = at.open(seen)?;
    let mut tip = stood.clone();
    if let Some(id) = seen.stopped.as_ref().and_then(|s| s.at.clone()) {
        let tree = staged_tree(&session)?;
        if tree.tree_ids() != session.commit(&stood)?.tree_ids() {
            let message = match stops::message(at.private_dir) {
                Some(message) => message,
                None => copied_message(session.commit(&id)?.description(), &id),
            };
            tip = write(
                &session,
                Fresh {
                    tree,
                    parents: vec![stood.clone()],
                    message,
                    like: None,
                    author: Some(id),
                },
            )?;
        }
    }
    if let Some(stood_at) = state.stood.as_ref().filter(|s| s.tip == tip) {
        say(came_out_empty(at.dir, &session.commit(&stood_at.at)?));
    }
    let left: Vec<CommitId> = stops::left_to_copy(at.private_dir)
        .into_iter()
        .skip(1)
        .collect();
    if left.is_empty() {
        return finish_copy(at, &mut session, &state, &stood, &tip);
    }
    if let What::Copy { made, .. } = &mut state.what {
        made.extend((tip != stood).then(|| tip.clone()));
    }
    let record_one = |_: &Session| {
        stops::copied_one(at.private_dir, &tip)?;
        write_state(at.private_dir, &state)
    };
    let said = Said {
        then: Some(Box::new(record_one)),
        ..Said::of("rwv: copy")
    };
    settle_copy(
        &mut session,
        &state,
        (&stood, &tip),
        (change::Stop::Stays, said),
    )?;
    copy(at, session, state, tip, left)
}

/// Commit what stands staged as the copy core concludes; `None` where it
/// holds no change.
fn conclude_copy(
    session: &mut Session,
    state: &State,
    message: String,
) -> Result<Option<CommitId>, VcsError> {
    let What::Copy { commits, .. } = &state.what else {
        unreachable!("a copy's state is one");
    };
    let tree = staged_tree(session)?;
    let made = match tree.tree_ids() == session.commit(&state.start)?.tree_ids() {
        true => None,
        false => Some(write(
            session,
            Fresh {
                tree,
                parents: vec![state.start.clone()],
                message,
                like: None,
                author: None,
            },
        )?),
    };
    let tip = made.as_ref().unwrap_or(&state.start);
    let map = commits.iter().map(|was| (was.clone(), made.clone()));
    let renamed = still_placed(&session.git, state, tip)?;
    let written = made.iter().cloned().collect();
    let outcome = copied_outcome(tip, map.collect(), written, true, renamed);
    settle_copy(
        session,
        state,
        (&state.start, tip),
        copy_done(state, &outcome),
    )?;
    Ok(made)
}

fn merged_outcome(
    tip: &CommitId,
    written: Vec<CommitId>,
    complete: bool,
    renamed: Vec<Renamed>,
) -> Outcome {
    Outcome::Integrated {
        tip: tip.clone(),
        rewrites: Rewrites {
            map: Vec::new(),
            written,
            superseded: Vec::new(),
            complete,
        },
        derived_resolved: Vec::new(),
        renamed,
    }
}

/// Make the merge commit `state` is of, holding `tree`, and settle on it.
fn conclude_merge(
    session: &mut Session,
    state: &State,
    tree: MergedTree,
    message: String,
) -> Result<CommitId, VcsError> {
    let What::Merge { with, order, .. } = &state.what else {
        unreachable!("a merge's state is one");
    };
    let parents = match order {
        MergeOrder::HeadFirst => vec![state.start.clone(), with.clone()],
        MergeOrder::IncomingFirst => vec![with.clone(), state.start.clone()],
    };
    let tip = write(
        session,
        Fresh {
            tree,
            parents,
            message,
            like: None,
            author: None,
        },
    )?;
    let renamed = still_placed(&session.git, state, &tip)?;
    let outcome = merged_outcome(&tip, vec![tip.clone()], true, renamed);
    session.settle(
        Settle {
            moves: branch_move(state, &tip),
            message: Some("commit (merge): rwv".to_owned()),
            leaves: off_branch(&session.git, state)?,
            stop: change::Stop::Ends,
            ..Settle::at(standing(state, &tip))
        },
        Said {
            key: Some(&state.key),
            outcome: Some(records::stored(&outcome)),
            ..Said::of("rwv: merge")
        },
    )?;
    Ok(tip)
}

/// What the operator staged, as the tree of the commit it becomes.
fn staged_tree(session: &Session) -> Result<MergedTree, VcsError> {
    let git = &session.git;
    let tree = index::write_tree(git, &index::staged(&index::open(git)?))?;
    Ok(engine::tree_at(session, tree))
}

/// Go on from a stop once it is resolved; `say` takes what the operator is to
/// be told of it.
pub(super) fn resume(
    at: At<'_>,
    seen: &CheckoutView,
    say: &mut dyn FnMut(String),
) -> Result<Resumed, VcsError> {
    let Some(stopped) = &seen.stopped else {
        return Err(at.refused(Why::Moved, seen));
    };
    if let Some(busy) = &seen.busy {
        return Err(at.refused(Why::Busy(busy.by.clone()), seen));
    }
    if let (On::Branch { .. }, Standing::Behind { .. }) = (&seen.on, &seen.standing) {
        return Err(at.refused(Why::Moved, seen));
    }
    let Some(state) = read_state(at.private_dir)?.filter(|_| stopped.record.is_some()) else {
        return Err(at.refused(Why::Unsupported, seen));
    };
    if stops::kind(at.private_dir).is_none() {
        return match ended_by_jj(&super::gix_at(at.dir)?)? {
            Some(state) => resume_after_jj(at, seen, state),
            None => Err(at.refused(Why::Moved, seen)),
        };
    }
    if !seen.unresolved_paths().is_empty() {
        return stopped_now(at, Effect::none()).map(Resumed::Integration);
    }
    if state.composed() {
        return Ok(Resumed::Integration(Integrated::Composed {
            view: seen.clone(),
            effect: Effect::none(),
        }));
    }
    if let What::Copy { .. } = &state.what {
        return resume_copy(at, seen, state, say).map(Resumed::Integration);
    }
    if let What::Replay { .. } = &state.what {
        return resume_replay(at, seen, state, say).map(Resumed::Integration);
    }
    let What::Merge { message, .. } = &state.what else {
        unreachable!("only a merge is left");
    };
    let message = message.clone();
    let mut session = at.open(seen)?;
    let tree = staged_tree(&session)?;
    let tip = conclude_merge(&mut session, &state, tree, message)?;
    Ok(Resumed::Integration(Integrated::Done {
        view: at.view()?,
        effect: effect(&state, &tip),
    }))
}

/// Commit the resolution standing where a replay stopped, unless the operator
/// committed it or it holds no change, and run the steps left.
fn resume_replay(
    at: At<'_>,
    seen: &CheckoutView,
    state: State,
    say: &mut dyn FnMut(String),
) -> Result<Integrated, VcsError> {
    let What::Replay { onto, .. } = &state.what else {
        unreachable!("a replay's state is one");
    };
    let left = stops::todo(&super::gix_at(at.dir)?, at.dir)?;
    let recorded = Recorded::read(at.private_dir, &state.start, onto)?;
    let known = recorded.position(&super::gix_at(at.dir)?, onto)?;
    let mut tip = seen
        .on
        .commit()
        .cloned()
        .expect("a stopped replay stands on a commit");
    let mut session = at.open(seen)?;
    if let Some(at_commit) = seen.stopped.as_ref().and_then(|s| s.at.clone()) {
        let tree = staged_tree(&session)?;
        if tree.tree_ids() == session.commit(&tip)?.tree_ids() {
            if known.is_some_and(|(stood, _)| stood == tip) {
                say(came_out_empty(at.dir, &session.commit(&at_commit)?));
            }
        } else {
            let message = match message_at_stop(at.private_dir) {
                Some(message) => message,
                None => session.commit(&at_commit)?.description().to_owned(),
            };
            tip = write(
                &session,
                Fresh {
                    tree,
                    parents: vec![tip],
                    message,
                    like: Some(at_commit.clone()),
                    author: Some(at_commit),
                },
            )?;
        }
    }
    stand_clean(&mut session, &tip, Vec::new())?;
    let progress = Progress {
        last: stops::last_picked(at.private_dir),
        recorded,
        left,
        tip,
    };
    replay(at, session, state, progress)
}

fn came_out_empty(dir: &Path, commit: &Commit) -> String {
    let subject = commit.description().lines().next().unwrap_or_default();
    let id = rwv_id(commit.id());
    format!(
        "rwv: {}: {} \"{subject}\" came out empty at its stop and was dropped; \
         `git show {id}` still shows it",
        dir.display(),
        id.short()
    )
}

/// Go on from a stop a `jj` command ended: the commits HEAD holds beyond it
/// are its resolution.
fn resume_after_jj(at: At<'_>, seen: &CheckoutView, mut state: State) -> Result<Resumed, VcsError> {
    let mut stood = state.stood.clone().expect("a stop jj ended had stood");
    let mut tip = seen.on.commit().cloned().expect("HEAD is detached there");
    let what = || format!("continue the {} jj moved the checkout off", state.label());
    let mut session = at.open(seen)?;
    let mut taken = beyond(&session, &stood.tip, &tip)?;
    let above = reach::merge_bases(&session.git, &stood.tip, &tip)
        .is_ok_and(|bases| bases.first() == Some(&stood.tip));
    if taken.is_empty() || !above {
        let said = format!(
            "HEAD is at {}, which holds no resolution of the stop; `rwv abort` puts the \
             checkout back",
            tip.short()
        );
        return Err(super::failed(what(), said));
    }
    for id in &taken {
        let paths = conflicts_of(&session.commit(id)?.tree());
        if !paths.is_empty() {
            let said = format!(
                "{} is in conflict in {}; resolve it, and put the resolution into it with \
                 `jj squash`",
                id.short(),
                paths.join(", ")
            );
            return Err(super::failed(what(), said));
        }
    }
    if !seen.unresolved_paths().is_empty() {
        return stopped_now(at, Effect::none()).map(Resumed::Integration);
    }
    let mut unsure = stood.unsure(&session.git, &index::entries_of(&session.git, &tip)?)?;
    // `jj` leaves nothing staged, so what is was staged since, to answer.
    unsure.retain(|path, _| !seen.edits.iter().any(|e| e.next_commit && e.path == *path));
    if !stood.shown_again && !unsure.is_empty() {
        stood.shown_again = true;
        state.stood = Some(stood);
        index::mark_unmerged(&session.git, &unsure)?;
        write_state(at.private_dir, &state)?;
        return stopped_now(at, Effect::none()).map(Resumed::Integration);
    }
    let edited =
        |e: &&crate::vcs::Edit| !matches!(e.kind, EditKind::Untracked | EditKind::NotCompared(_));
    let unstaged: Vec<&str> = seen
        .edits
        .iter()
        .filter(|e| edited(e) && e.file)
        .map(|e| e.path.as_str())
        .collect();
    if !unstaged.is_empty() {
        let said = format!(
            "no commit holds the edits of {}; `git add` them, or `jj squash` puts them into {}",
            unstaged.join(", "),
            tip.short()
        );
        return Err(super::failed(what(), said));
    }
    if seen.edits.iter().any(|e| edited(&e)) {
        let held = session.commit(&tip)?;
        let with_staged = write(
            &session,
            Fresh {
                tree: staged_tree(&session)?,
                parents: held.parent_ids().iter().map(rwv_id).collect(),
                message: held.description().to_owned(),
                like: Some(tip.clone()),
                author: Some(tip.clone()),
            },
        )?;
        let without = std::mem::replace(&mut tip, with_staged);
        stand_clean(&mut session, &tip, vec![without])?;
        *taken.last_mut().expect("a resolution was taken") = tip.clone();
    }
    if state.composed() {
        return Ok(Resumed::Integration(Integrated::Composed {
            view: at.view()?,
            effect: Effect::none(),
        }));
    }
    let resolved = session.commit(&tip)?;
    if resolved.description().is_empty()
        && taken.len() == 1
        && !matches!(state.what, What::Merge { .. })
    {
        let old = session.commit(&stood.at)?;
        let replays = matches!(state.what, What::Replay { .. });
        let made = write(
            &session,
            Fresh {
                tree: resolved.tree(),
                parents: vec![stood.tip.clone()],
                message: match replays {
                    true => old.description().to_owned(),
                    false => copied_message(old.description(), &stood.at),
                },
                like: replays.then(|| stood.at.clone()),
                author: Some(stood.at.clone()),
            },
        )?;
        let unnamed = std::mem::replace(&mut tip, made);
        stand_clean(&mut session, &tip, vec![unnamed])?;
        taken = vec![tip.clone()];
    } else if !matches!(state.what, What::Merge { .. }) && config::signs(&session.git)? {
        taken = signed(&session, taken)?;
        let last = taken.last().expect("a resolution was taken").clone();
        if last != tip {
            let unsigned = std::mem::replace(&mut tip, last);
            stand_clean(&mut session, &tip, vec![unsigned])?;
        }
    }
    let start = state.start.clone();
    let done = match &mut state.what {
        What::Merge { message, .. } => {
            let message = match resolved.description() {
                "" => message.clone(),
                said => said.to_owned(),
            };
            let made = conclude_merge(&mut session, &state, resolved.tree(), message)?;
            Integrated::Done {
                view: at.view()?,
                effect: moved(&state, &start, &made),
            }
        }
        What::Replay { onto, .. } => {
            let recorded = Recorded::read(at.private_dir, &start, onto)?;
            let (_, mut left) = recorded
                .position(&session.git, onto)?
                .expect("the replay's position was read before");
            left.remove(0);
            let progress = Progress {
                last: Some(stood.at),
                recorded,
                left,
                tip,
            };
            replay(at, session, state, progress)?
        }
        What::Copy { made, .. } if stood.todo.is_empty() => {
            made.extend(taken);
            finish_copy(at, &mut session, &state, &stood.tip, &tip)?
        }
        What::Copy { made, .. } => {
            made.extend(taken);
            state.stood = None;
            let said = Said {
                then: Some(Box::new(|_| write_state(at.private_dir, &state))),
                ..Said::of("rwv: copy")
            };
            let stays = change::Stop::Stays;
            settle_copy(&mut session, &state, (&stood.tip, &tip), (stays, said))?;
            copy(at, session, state, tip, stood.todo)?
        }
    };
    Ok(Resumed::Integration(done))
}

/// `taken`, commits a `jj` command wrote, oldest first: from the first that
/// has no signature on, each written again with one.
pub(super) fn signed(session: &Session, taken: Vec<CommitId>) -> Result<Vec<CommitId>, VcsError> {
    let mut now: BTreeMap<CommitId, CommitId> = BTreeMap::new();
    let mut out = Vec::new();
    for id in taken {
        let commit = session.commit(&id)?;
        let was: Vec<CommitId> = commit.parent_ids().iter().map(rwv_id).collect();
        let stands = |parent: &CommitId| now.get(parent).unwrap_or(parent).clone();
        let parents: Vec<CommitId> = was.iter().map(stands).collect();
        if commit.is_signed() && parents == was {
            out.push(id);
            continue;
        }
        let made = write(
            session,
            Fresh {
                tree: commit.tree(),
                parents,
                message: commit.description().to_owned(),
                like: Some(id.clone()),
                author: Some(id.clone()),
            },
        )?;
        out.push(made.clone());
        now.insert(id, made);
    }
    Ok(out)
}

fn beyond(session: &Session, from: &CommitId, to: &CommitId) -> Result<Vec<CommitId>, VcsError> {
    use crate::vcs::History as _;
    let history = super::history::JjHistory {
        opened_at: session.git.common_dir().to_path_buf(),
    };
    let found = history.commits(&crate::vcs::Range::beyond(to, from))?;
    Ok(found.into_iter().rev().map(|c| c.id).collect())
}

fn message_at_stop(private_dir: &Path) -> Option<String> {
    std::fs::read_to_string(private_dir.join("rebase-merge").join("message")).ok()
}

/// Leave the stopped commit's conflict behind: stand on `tip`, which holds
/// its resolution, with nothing left over in the files or the index.
fn stand_clean(
    session: &mut Session,
    tip: &CommitId,
    leaves: Vec<CommitId>,
) -> Result<(), VcsError> {
    let stands = On::Detached { at: tip.clone() };
    session.settle(
        Settle {
            message: Some("rebase (continue)".to_owned()),
            files: Some(tip.clone()),
            leaves,
            ..Settle::at(stands)
        },
        Said::of("rwv: take in the resolution"),
    )
}

/// `commit(.., CommitWhat::Composed, .., key)`.
pub(super) fn conclude(
    at: At<'_>,
    seen: &CheckoutView,
    message: &str,
    notes: &[Annotation],
    key: Option<&RecordKey>,
) -> Result<Committed, VcsError> {
    let state = read_state(at.private_dir)?
        .filter(|s| s.composed() && Some(&s.key) == key && seen.stopped.is_some());
    let Some(state) = state else {
        return Err(at.refused(Why::Stopped, seen));
    };
    let mut session = at.open(seen)?;
    let message = with_trailers(message, notes);
    if let What::Copy { .. } = &state.what {
        let id = conclude_copy(&mut session, &state, message)?;
        return Ok(Committed {
            effect: effect(&state, id.as_ref().unwrap_or(&state.start)),
            view: at.view()?,
            id,
        });
    }
    let tree = staged_tree(&session)?;
    let tip = conclude_merge(&mut session, &state, tree, message)?;
    Ok(Committed {
        id: Some(tip.clone()),
        view: at.view()?,
        effect: effect(&state, &tip),
    })
}

/// The conflicts standing in `now`: `yours` the branch's side.
pub(super) fn conflicts(dir: &Path, now: &CheckoutView) -> Result<Vec<Conflict>, VcsError> {
    let git = super::gix_at(dir)?;
    let replaying = now
        .stopped
        .as_ref()
        .is_some_and(|s| s.kind == StoppedKind::Replay);
    let mut stages = index::unmerged(&*index::open(&git)?);
    now.edits
        .iter()
        .filter_map(|e| match &e.kind {
            EditKind::Unresolved(kind) => Some((e.path.clone(), kind.clone())),
            _ => None,
        })
        .map(|(path, kind)| {
            let [base, head, other] = stages.remove(&path).unwrap_or_default();
            let read = |side: Option<(gix::index::entry::Mode, gix::ObjectId)>| {
                side.filter(|(mode, _)| *mode != gix::index::entry::Mode::COMMIT)
                    .map(|(_, id)| index::text(&git, id))
                    .transpose()
            };
            let (yours, incoming) = match replaying {
                true => (other, head),
                false => (head, other),
            };
            Ok(Conflict {
                path,
                kind,
                base: read(base)?,
                yours: read(yours)?,
                incoming: read(incoming)?,
            })
        })
        .collect()
}

pub(super) fn write_commit(session: &Session, commit: NewCommit<'_>) -> Result<CommitId, VcsError> {
    let git = &session.git;
    let tree = match commit.tree {
        TreeFrom::Tree(id) => {
            gix::ObjectId::from_hex(id.as_str().as_bytes()).or_failed("read a tree")?
        }
        TreeFrom::Changed { of, changes } => changed_tree(git, Some(&of), changes)?,
    };
    let (message, like) = match commit.message {
        MessageFrom::New(text) => (text, None),
        MessageFrom::Like { of, key, notes } => {
            let old = session.commit(&of)?;
            let text = with_trailers_replaced(old.description().as_bytes(), key, notes);
            (String::from_utf8_lossy(&text).into_owned(), Some(of))
        }
    };
    write(
        session,
        Fresh {
            tree: engine::tree_at(session, tree),
            parents: commit.parents,
            message,
            like,
            author: match commit.authorship {
                Authorship::Now => None,
                Authorship::Of(of) => Some(of),
            },
        },
    )
}

pub(super) fn changed_tree(
    git: &gix::Repository,
    of: Option<&CommitId>,
    changes: &[crate::vcs::FileChange],
) -> Result<gix::ObjectId, VcsError> {
    let mut entries = match of {
        Some(of) => index::entries_of(git, of)?,
        None => index::Entries::new(),
    };
    for change in changes {
        match &change.content {
            Some(bytes) => {
                let id = git.write_blob(bytes).or_failed("store a file")?.detach();
                entries.insert(change.path.clone(), (gix::index::entry::Mode::FILE, id));
            }
            None => {
                entries.remove(&change.path);
            }
        }
    }
    index::write_tree(git, &entries)
}

#[cfg(test)]
mod as_git_tests;
#[cfg(test)]
mod beside_git_tests;
#[cfg(test)]
mod carried_tests;
#[cfg(test)]
mod replay_tests;
#[cfg(test)]
mod several_bases_tests;
#[cfg(all(test, unix))]
mod signing_tests;
#[cfg(test)]
mod stops_beside_git_tests;
#[cfg(test)]
mod tests;
