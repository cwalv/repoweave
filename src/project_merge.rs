//! The project merge: the merge of two project histories, with the member
//! merges and the relock it needs.
//!
//! The merge is computed as a tree first through the store's history, and in
//! the checkout, stopped before its commit, where that tree conflicts. Either way the merged `rwv.toml` is read before
//! anything moves, the member set is taken from it, the members merge, the
//! checkouts the result drops are pruned once every member has merged, and the
//! project commit is written last, carrying the relock.

use crate::activate::ActivateOptions;
use crate::diagnosis::{ChoiceId, Form, Report, State};
use crate::lock_merge::{merge_pins, Held, MergedPins, Parent, PinFinding, PinMerge, Reach};
use crate::manifest::{LockFile, Manifest, ProjectName, RepoEntry, RepoPath, Role};
use crate::merge_base::MergeBase;
use crate::op_state::{self, RefMove};
use crate::refusal::RefusalKind;
use crate::renamed_files::RenamedInOutput;
use crate::uncommitted::{Counting, JudgedCheckout};
use crate::vcs::DerivedContentPolicy;
use crate::vcs::{
    project_vcs, vcs_for, CommitId, Joining, RawRefName, ResolvedRevisionId, Vcs, VcsError,
};
use crate::verbs::meaning::Why;
use crate::workspace::{project_dir, WorkspaceContext};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The two commits a merge joins. `first` is the first parent of the commit it
/// writes.
#[derive(Debug, Clone)]
pub(crate) struct Sides {
    pub(crate) first: CommitId,
    pub(crate) second: CommitId,
}

/// A member a project merge merges before the project: the first side's pin
/// goes into the member's checkout.
pub(crate) struct MemberMerge {
    pub(crate) path: RepoPath,
    pub(crate) entry: RepoEntry,
    pub(crate) first: CommitId,
}

/// The `owned` and `fork` members of `manifest`, the merged entries, whose
/// pin both sides changed since the base under one declared branch.
fn both_changed(
    manifest: &Manifest,
    held: (Option<&Held>, &Held, &Held),
    merged_declared: &BTreeMap<RepoPath, String>,
) -> Vec<MemberMerge> {
    let (base, first, second) = held;
    manifest
        .iter_entries()
        .filter(|(_, entry)| matches!(entry.role, Role::Owned | Role::Fork))
        .filter_map(|(path, entry)| {
            let (theirs, ours) = (first.pins.get(path)?, second.pins.get(path)?);
            let was = base.and_then(|held| held.pins.get(path));
            let one_branch = first.declared.contains_key(path)
                && first.declared.get(path) == second.declared.get(path)
                && first.declared.get(path) == merged_declared.get(path);
            let changed_apart = theirs != ours && Some(theirs) != was && Some(ours) != was;
            (changed_apart && one_branch).then(|| MemberMerge {
                path: path.clone(),
                entry: entry.clone(),
                first: theirs.clone(),
            })
        })
        .collect()
}

/// The members a merge of `sides` would merge, read without touching the
/// checkout; `None` where the merged `rwv.toml` does not come out clean.
pub(crate) fn member_merges_planned(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    sides: &Sides,
    derived: &DerivedContentPolicy,
) -> anyhow::Result<Option<(Manifest, Vec<MemberMerge>)>> {
    let store = views.store_handle(vcs, dir)?;
    let history = store.history();
    let merged = history.merge(&sides.first, &sides.second, derived)?;
    if !merged
        .conflicts
        .iter()
        .all(|path| path == LockFile::FILE_NAME)
    {
        return Ok(None);
    }
    let Some(text) = history.text(&merged.tree, Manifest::FILE_NAME)? else {
        return Ok(None);
    };
    let Ok(manifest) = Manifest::from_toml_str(&text) else {
        return Ok(None);
    };
    let base_held =
        MergeBase::of(vcs, views, dir, &sides.first, &sides.second)?.map(|base| base.held());
    let held = |commit: &CommitId| crate::unmerged::held_at(vcs, dir, commit);
    let (first, second) = (held(&sides.first)?, held(&sides.second)?);
    let merged_declared: BTreeMap<RepoPath, String> = manifest
        .iter_entries()
        .map(|(path, entry)| {
            (
                path.clone(),
                entry.branch.local_counterpart().as_str().to_owned(),
            )
        })
        .collect();
    let merging = both_changed(
        &manifest,
        (base_held.as_ref(), &first, &second),
        &merged_declared,
    );
    Ok(Some((manifest, merging)))
}

/// Refuse a merge of `merging` where a member's two sides come of a commit in
/// conflict.
pub(crate) fn refuse_unsettled_members(
    views: &crate::views::Views,
    root: &Path,
    merging: &[MemberMerge],
) -> anyhow::Result<()> {
    for member in merging {
        let (dir, vcs) = (
            root.join(member.path.as_path()),
            vcs_for(member.entry.vcs_type),
        );
        if !views.handle(&*vcs, &dir).is_ok() {
            continue;
        }
        let head = views.head(&*vcs, &dir)?;
        refuse_to_join(
            (&*vcs, views, &dir),
            &member.path,
            (head.id(), &member.first),
            Joining::Merge,
        )?;
    }
    Ok(())
}

/// Refuse to bring `theirs` to `ours` in the checkout where a commit in
/// conflict would come in, or be merged from.
pub(crate) fn refuse_to_join(
    (vcs, views, dir): (&dyn Vcs, &crate::views::Views, &Path),
    what: &impl std::fmt::Display,
    (ours, theirs): (&CommitId, &CommitId),
    by: Joining,
) -> anyhow::Result<()> {
    views
        .store_handle(vcs, dir)?
        .refuse_to_join(ours, theirs, by)
        .map_err(|e| crate::untokened!(Owed, "{what}: {e:#}"))
}

/// Where the merged files are read from.
enum Merged {
    Tree(crate::vcs::TreeId),
    Index,
}

impl Merged {
    fn file(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        path: &str,
    ) -> anyhow::Result<Option<String>> {
        match self {
            Self::Tree(tree) => Ok(views.store_handle(vcs, dir)?.history().text(tree, path)?),
            Self::Index => Ok(views.handle(vcs, dir)?.next_commit_version(path)?),
        }
    }
}

/// A merge stopped in `repo`, whose paths are listed: on conflicts, or, where
/// `for_check`, with none, for the decision about a clean text merge.
pub(crate) struct Conflicted {
    pub(crate) repo: String,
    pub(crate) checkout: PathBuf,
    pub(crate) paths: Vec<String>,
    pub(crate) for_check: bool,
}

/// What a member merge came to.
pub(crate) enum Joined {
    Nothing,
    Moved(CommitId),
    Merged(CommitId),
    /// Merged on a branch no checkout holds, which leaves no record: the files
    /// the merge placed by a rename, the branch's own work being here.
    MergedAsRefs(CommitId, Vec<crate::vcs::Renamed>),
}

impl Joined {
    pub(crate) fn tip(&self) -> Option<&CommitId> {
        match self {
            Self::Nothing => None,
            Self::Moved(tip) | Self::Merged(tip) | Self::MergedAsRefs(tip, _) => Some(tip),
        }
    }
}

/// Which parent a merge's source is.
#[derive(Clone, Copy)]
pub(crate) enum Order {
    SourceFirst,
    HeadFirst,
    /// The source second, and a merge commit even where the branch could
    /// fast-forward to it: a merge naming another branch than the one the
    /// branch lands into.
    HeadFirstAlwaysMerge,
}

/// A refusal of a conflict where no checkout can hold it.
pub(crate) enum MemberStop {
    Conflict(Conflicted),
    Refused(anyhow::Error),
}

impl From<anyhow::Error> for MemberStop {
    fn from(error: anyhow::Error) -> Self {
        Self::Refused(error)
    }
}

impl From<VcsError> for MemberStop {
    fn from(error: VcsError) -> Self {
        Self::Refused(error.into())
    }
}

/// Merge `source` into the member `repo`, in its checkout where it has the
/// branch attached, else as refs on the member's expected branch where
/// nothing has that checked out. Idempotent: a merge already staged is
/// finished, one already made is left.
#[allow(clippy::too_many_arguments)]
pub(crate) fn merge_member(
    views: &crate::views::Views,
    as_refs: bool,
    workspace: &Path,
    repo: &RepoPath,
    entry: &RepoEntry,
    dir: &Path,
    source: &CommitId,
    order: Order,
    message: &str,
    derived: DerivedContentPolicy,
) -> Result<Joined, MemberStop> {
    let vcs = vcs_for(entry.vcs_type);
    let member = crate::manifest::RepoKey::Member(repo.clone());
    let seen = views.checkout(vcs.as_ref(), dir)?;
    if let Some(key) = crate::take_in::own_stop(&seen, &op_id(workspace)?)
        .filter(|_| crate::take_in::stopped_in(&seen, crate::vcs::StoppedKind::Merge))
    {
        return merge_in_checkout(
            vcs.as_ref(),
            views,
            repo,
            dir,
            source,
            order,
            message,
            derived,
            key,
        );
    }
    let attached = match &seen.on {
        crate::vcs::On::Branch { name, tip: Some(_) } if !as_refs => Some(name.clone()),
        _ => None,
    };
    let Some(_) = attached else {
        let branch = RawRefName::new(entry.branch.local_counterpart().as_str());
        return merge_branch_as_refs(
            workspace,
            repo,
            vcs.as_ref(),
            views,
            dir,
            &branch,
            source,
            order,
            message,
            derived,
        );
    };
    let head = views.head(vcs.as_ref(), dir)?;
    let source_rev = ResolvedRevisionId::from(source.clone());
    let store = views.store_handle(vcs.as_ref(), dir)?;
    let history = store.history();
    if history.is_ancestor(source, head.id())? {
        return Ok(Joined::Nothing);
    }
    if !matches!(order, Order::HeadFirstAlwaysMerge) && history.is_ancestor(head.id(), source)? {
        views.bring_to(
            vcs.as_ref(),
            dir,
            crate::vcs::BringTo::Advance {
                to: source_rev.id().clone(),
                warrant: crate::vcs::MoveWarrant::FastForward,
            },
            None,
        )?;
        return Ok(Joined::Moved(source.clone()));
    }
    if let Some(held) =
        JudgedCheckout::here(repo, dir).held_by_edits(vcs.as_ref(), views, Counting::Tracked)?
    {
        let mut report = crate::diagnosis::Report::default();
        report.add(held.judge(vcs.as_ref()));
        return Err(MemberStop::Refused(
            report.into_result().expect_err("a judged edit refuses"),
        ));
    }
    let key = op_state::journal_merging(workspace, member, source)?;
    merge_in_checkout(
        vcs.as_ref(),
        views,
        repo,
        dir,
        source,
        order,
        message,
        derived,
        key,
    )
}

/// The op whose record is at `workspace`.
fn op_id(workspace: &Path) -> anyhow::Result<op_state::OpId> {
    Ok(op_state::read_owner(workspace)?
        .ok_or_else(|| {
            crate::untokened!(
                InternalInvariant,
                "no op record at {} for a merge to run under",
                workspace.display()
            )
        })?
        .id)
}

/// Merge `source` into the branch the checkout at `dir` is on as the step
/// keyed `key`, or drive on the merge that step stopped.
#[allow(clippy::too_many_arguments)]
fn merge_in_checkout(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &RepoPath,
    dir: &Path,
    source: &CommitId,
    order: Order,
    message: &str,
    derived: DerivedContentPolicy,
    key: crate::vcs::RecordKey,
) -> Result<Joined, MemberStop> {
    let taken = crate::take_in::integrate(
        vcs,
        views,
        dir,
        crate::vcs::Integration::Merge {
            with: source.clone(),
            order: merge_order(order),
            message: message.to_owned(),
            notes: Vec::new(),
            derived,
            conclude: crate::vcs::Conclude::ByVcs,
            key: key.clone(),
        },
    )?;
    if let crate::take_in::Taken::Stopped { paths, .. } = taken {
        return Err(MemberStop::Conflict(Conflicted {
            repo: repo.to_string(),
            checkout: dir.to_path_buf(),
            paths,
            for_check: false,
        }));
    }
    let tip = crate::take_in::integrated(vcs, views, dir, &key)?
        .map(|done| done.tip)
        .ok_or_else(|| {
            crate::untokened!(
                InternalInvariant,
                "{repo}: the merge of {} left no record of its commit",
                source.short()
            )
        })?;
    Ok(Joined::Merged(tip))
}

fn merge_order(order: Order) -> crate::vcs::MergeOrder {
    match order {
        Order::SourceFirst => crate::vcs::MergeOrder::IncomingFirst,
        Order::HeadFirst | Order::HeadFirstAlwaysMerge => crate::vcs::MergeOrder::HeadFirst,
    }
}

fn parents(order: Order, head: &CommitId, source: &CommitId) -> (CommitId, CommitId) {
    match order {
        Order::SourceFirst => (source.clone(), head.clone()),
        Order::HeadFirst | Order::HeadFirstAlwaysMerge => (head.clone(), source.clone()),
    }
}

/// Merge `source` into the member branch `branch`, which no checkout has
/// attached, without touching a working tree.
#[allow(clippy::too_many_arguments)]
pub(crate) fn merge_branch_as_refs(
    workspace: &Path,
    repo: &RepoPath,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &RawRefName,
    source: &CommitId,
    order: Order,
    message: &str,
    derived: DerivedContentPolicy,
) -> Result<Joined, MemberStop> {
    let branch = branch.clone();
    let refuse = |why: String| MemberStop::Refused(crate::untokened!(Owed, "{repo}: {why}"));
    let Some(tip) = views
        .store(vcs, dir)
        .map(|view| view.resolved_tip(&branch))?
    else {
        return Err(refuse(format!(
            "no checkout has a branch attached and '{branch}' does not exist here, so there is \
             nothing to merge into"
        )));
    };
    if !views
        .store(vcs, dir)
        .map(|view| view.holders(&branch))?
        .is_empty()
    {
        return Err(refuse(format!(
            "'{branch}' is checked out in another workspace; run the merge there"
        )));
    }
    let store = views.store_handle(vcs, dir)?;
    let history = store.history();
    if history.is_ancestor(source, tip.id())? {
        return Ok(Joined::Nothing);
    }
    let at = tip.id().clone();
    let moved = |to: &CommitId| -> Result<(), MemberStop> {
        let moved_ref = op_state::move_ref(
            workspace,
            vcs,
            views,
            dir,
            RefMove {
                repo: crate::manifest::RepoKey::Member(repo.clone()),
                branch: branch.as_str().to_owned(),
                to: to.clone(),
            },
            &at,
            crate::vcs::MoveWarrant::FastForward,
        );
        moved_ref?;
        Ok(())
    };
    if !matches!(order, Order::HeadFirstAlwaysMerge) && history.is_ancestor(tip.id(), source)? {
        moved(source)?;
        return Ok(Joined::Moved(source.clone()));
    }
    let (first, second) = parents(order, &at, source);
    let merged = store.history().merge(&first, &second, &derived)?;
    if !merged.conflicts.is_empty() {
        return Err(refuse(format!(
            "'{branch}' is checked out nowhere and the merge conflicts in {}; a conflict needs a \
             workspace to stop in, so run it where '{branch}' is checked out",
            merged.conflicts.join(", ")
        )));
    }
    let commit = store.write_commit(crate::vcs::NewCommit {
        tree: crate::vcs::TreeFrom::Tree(merged.tree),
        parents: vec![first, second],
        message: crate::vcs::MessageFrom::New(message.to_owned()),
        authorship: crate::vcs::Authorship::Now,
    })?;
    moved(&commit)?;
    let renamed = match order {
        Order::SourceFirst => merged
            .renamed
            .into_iter()
            .map(|file| file.turned())
            .collect(),
        Order::HeadFirst | Order::HeadFirstAlwaysMerge => merged.renamed,
    };
    Ok(Joined::MergedAsRefs(commit, renamed))
}

/// The refusal that stops an operation on a conflict: what conflicted where,
/// the backend's hint up to staging, each conflicted entry's setter, and the
/// two ways out.
/// `resume` is spelled to run against `workspace`, which owns the operation.
pub(crate) fn conflict_stop(
    verb: &str,
    workspace: &Path,
    resume: &str,
    conflicted: &Conflicted,
    vcs: &dyn Vcs,
    setters: &[String],
) -> anyhow::Error {
    let mut text = format!(
        "rwv {verb}: {} in {} ({}) at {}.\n{}",
        if conflicted.for_check {
            "merge stopped for a check"
        } else {
            "merge conflict"
        },
        conflicted.repo,
        conflicted.paths.join(", "),
        conflicted.checkout.display(),
        crate::manifest_conflict::resolution_hint(
            vcs,
            &conflicted.checkout,
            crate::vcs::ConflictOp::Rebase,
            &conflicted.paths,
            setters
        ),
    );
    for line in setters {
        text.push_str(line);
        text.push('\n');
    }
    let abort = crate::op_state::abort_command_at(workspace);
    let keeps = text.contains(&format!("{resume} --keep"));
    text.push_str(&match keeps {
        true => format!(
            "or `{abort}` to put everything back as it was, keeping first as a restore point each edit \
             and commit it would discard"
        ),
        false => format!(
            "then run `{resume}`, or `{abort}` to put everything back as it was, keeping first \
             as a restore point each edit and commit it would discard"
        ),
    });
    crate::refusal::refusal(RefusalKind::OpParked, text)
}

struct MemberReach<'a> {
    views: &'a crate::views::Views,
    root: &'a Path,
    manifest: &'a Manifest,
}

impl Reach for MemberReach<'_> {
    fn reaches(&self, member: &RepoPath, ancestor: &CommitId, of: &CommitId) -> Option<bool> {
        let entry = self.manifest.get_entry(member)?;
        let store = self
            .views
            .store_handle(
                vcs_for(entry.vcs_type).as_ref(),
                &self.root.join(member.as_path()),
            )
            .ok()?;
        store.history().is_ancestor(ancestor, of).ok()
    }
}

/// The pins a merge of the branch checked out here and `other` joins, before
/// anything is merged.
pub(crate) struct PinsToMerge<'a> {
    pub(crate) root: &'a Path,
    /// What the branch checked out here lists.
    pub(crate) manifest: &'a Manifest,
    pub(crate) base: Option<Held>,
    pub(crate) ours: Held,
    pub(crate) theirs: Held,
    pub(crate) other: &'a str,
    pub(crate) verb: &'static str,
}

impl PinsToMerge<'_> {
    /// Refuse each member `refuses` holds the merge would have to ask about:
    /// one whose pin both sides changed, or that `other` removed.
    pub(crate) fn judge(
        &self,
        views: &crate::views::Views,
        refuses: &dyn Fn(&RepoPath, &RepoEntry, Why) -> bool,
        report: &mut Report,
    ) {
        for (path, entry) in self.manifest.iter_entries() {
            self.judge_member(views, path, entry, refuses, None, report);
        }
    }

    /// Refuse `path` where the merge would have to ask about it and `refuses`
    /// holds the question; `offered` is the commit the pin it prints names,
    /// where not the other side's. Whether it refused.
    pub(crate) fn judge_member(
        &self,
        views: &crate::views::Views,
        path: &RepoPath,
        entry: &RepoEntry,
        refuses: &dyn Fn(&RepoPath, &RepoEntry, Why) -> bool,
        offered: Option<&CommitId>,
        report: &mut Report,
    ) -> bool {
        let reach = MemberReach {
            views,
            root: self.root,
            manifest: self.manifest,
        };
        let sides = (self.base.as_ref(), &self.ours, &self.theirs);
        let Some(question) = crate::lock_merge::asked(path, sides, &reach) else {
            return false;
        };
        let Some(mine) = self.ours.pins.get(path) else {
            return false;
        };
        if !refuses(path, entry, question.why) {
            return false;
        }
        let judging = State::PinUnmerged
            .of(path)
            .member()
            .checkout(&self.root.join(path.as_path()))
            .bind("<m>", path)
            .by_verb(self.verb);
        let judging = match self.theirs.pins.get(path) {
            None => judging
                .subject(format!(
                    "this branch pins {}, moved since '{}' removed the member",
                    mine.short(),
                    self.other
                ))
                .only_forms(&[Form::C11MemberRemove]),
            Some(theirs) => {
                let judging = judging
                    .bind("<pin>", theirs)
                    .bind("<rev>", offered.unwrap_or(theirs))
                    .subject(self.both_changed(path, question.why, (mine, theirs), &reach));
                match question.why {
                    Why::Apart => judging,
                    _ => judging.only(&[ChoiceId::C25]),
                }
            }
        };
        report.add(judging.judge(&*vcs_for(entry.vcs_type)));
        true
    }

    fn both_changed(
        &self,
        path: &RepoPath,
        why: Why,
        (mine, theirs): (&CommitId, &CommitId),
        reach: &dyn Reach,
    ) -> String {
        let pins = format!(
            "this branch pins {} and '{}' pins {}",
            mine.short(),
            self.other,
            theirs.short()
        );
        let was = self.base.as_ref().and_then(|held| held.pins.get(path));
        let why = match (why, was) {
            (Why::TakenBack, Some(was)) => {
                let kept = |pin| reach.reaches(path, was, pin) == Some(true);
                let back = match (kept(mine), kept(theirs)) {
                    (false, true) => "this branch".to_owned(),
                    (true, false) => format!("'{}'", self.other),
                    _ => "each".to_owned(),
                };
                format!(
                    ", and {back} took back {}, which both pinned before",
                    was.short()
                )
            }
            (Why::Unseen, _) => ", and this clone lacks a commit needed to compare them".to_owned(),
            _ => ", neither containing the other".to_owned(),
        };
        pins + &why
    }
}

/// One project merge: what it joins and the workspace it runs in.
pub(crate) struct ProjectMerge<'a> {
    pub(crate) ctx: &'a WorkspaceContext,
    pub(crate) project: &'a ProjectName,
    pub(crate) verb: &'static str,
    pub(crate) resume: String,
    pub(crate) opts: ActivateOptions,
    pub(crate) message: String,
    /// Which side the checkout holds: the other is merged in.
    pub(crate) head: Parent,
    pub(crate) members: MemberMerging,
    /// The member rebases this operation made: the merge records each one's
    /// move of the pin the checkout's side held, by name.
    pub(crate) rebases: Vec<op_state::Keyed<op_state::Rebasing>>,
}

/// How a project merge settles its members.
pub(crate) enum MemberMerging {
    /// Merge each member whose pin both sides changed under one branch, the
    /// lineage rule judging each where the branch is a feature.
    BothChanged(Option<Box<crate::feature_sync::FeatureLineage>>),
    /// The members were merged before the project: their tips.
    Done(BTreeMap<RepoPath, CommitId>),
}

impl Sides {
    fn incoming(&self, head: Parent) -> &CommitId {
        match head {
            Parent::First => &self.second,
            Parent::Second => &self.first,
        }
    }

    fn held(&self, head: Parent) -> &CommitId {
        match head {
            Parent::First => &self.first,
            Parent::Second => &self.second,
        }
    }
}

impl ProjectMerge<'_> {
    pub(crate) fn run(
        &self,
        views: &crate::views::Views,
        sides: &Sides,
        renamed: &mut Vec<RenamedInOutput>,
    ) -> anyhow::Result<(CommitId, Vec<crate::sync::MemberOutput>)> {
        let dir = project_dir(self.ctx.active_path(), self.project);
        let vcs = project_vcs();
        let vcs = vcs.as_ref();
        let repo = crate::workspace::project_rel_path(self.project);
        let base = MergeBase::of(vcs, views, &dir, &sides.first, &sides.second)?;
        let merged = self.read_merged(vcs, views, &dir, sides, &repo)?;
        let Some(text) = merged.file(vcs, views, &dir, Manifest::FILE_NAME)? else {
            return Err(unparseable_result(
                vcs,
                &repo,
                &dir,
                (&self.resume, Produced::Merge),
                &NO_MANIFEST_STAGED,
            ));
        };
        let manifest = match Manifest::in_checkout(&text, &dir) {
            Ok(manifest) => manifest,
            Err(error) => {
                if matches!(merged, Merged::Tree(_)) {
                    refuse_untracked_in_the_way(
                        vcs,
                        views,
                        &repo,
                        &dir,
                        (sides, self.head),
                        &self.resume,
                    )?;
                    self.start(vcs, views, &dir, sides)?;
                }
                return Err(unparseable_result(
                    vcs,
                    &repo,
                    &dir,
                    (&self.resume, Produced::Merge),
                    &error,
                ));
            }
        };
        if let Merged::Index = merged {
            refuse_unparseable_working_manifest(vcs, &repo, &dir, &self.resume, &text)?;
        }

        let held = |commit: &CommitId| crate::unmerged::held_at(vcs, &dir, commit);
        let base_held = base.as_ref().map(MergeBase::held);
        let (first_held, second_held) = (held(&sides.first)?, held(&sides.second)?);
        let merged_declared: BTreeMap<RepoPath, String> = manifest
            .iter_entries()
            .map(|(path, entry)| {
                (
                    path.clone(),
                    entry.branch.local_counterpart().as_str().to_owned(),
                )
            })
            .collect();

        let member_merges = match &self.members {
            MemberMerging::BothChanged(lineage) => {
                let merging = both_changed(
                    &manifest,
                    (base_held.as_ref(), &first_held, &second_held),
                    &merged_declared,
                );
                if let Some(lineage) = lineage {
                    let mut report = crate::diagnosis::Report::default();
                    lineage.judge_member_merges(
                        views,
                        self.ctx.active_path(),
                        &manifest,
                        &merging,
                        &repo,
                        &mut report,
                    )?;
                    report.into_result()?;
                }
                self.merge_members(vcs, views, &dir, &merging, sides, renamed)?
            }
            MemberMerging::Done(tips) => tips.clone(),
        };

        let before = read_manifest_at(vcs, views, &dir, sides.held(self.head));
        let mut pruning = Vec::new();
        if let Some(before) = &before {
            for (path, entry) in before.iter_entries() {
                if !manifest.contains_repo(path) {
                    let checkout = self.ctx.active_path().join(path.as_path());
                    pruning.push(
                        match crate::sync::prune_dropped_repo(
                            vcs_for(entry.vcs_type).as_ref(),
                            views,
                            self.ctx,
                            path,
                        ) {
                            Ok(()) => crate::sync::MemberOutput::pruned(path, &checkout),
                            Err(e) => crate::sync::MemberOutput::prune_refused(path, &checkout, &e),
                        },
                    );
                }
            }
        }

        if matches!(merged, Merged::Tree(_)) {
            let started = self.start(vcs, views, &dir, sides);
            if started.is_err() {
                refuse_untracked_in_the_way(
                    vcs,
                    views,
                    &repo,
                    &dir,
                    (sides, self.head),
                    &self.resume,
                )?;
            }
            let paths = started?.unwrap_or_default();
            if !paths.iter().all(|path| path == LockFile::FILE_NAME) {
                return Err(crate::untokened!(
                    InternalInvariant,
                    "the merge computed as clean conflicts in {}",
                    paths.join(", ")
                ));
            }
        }

        let reach = MemberReach {
            views,
            root: self.ctx.active_path(),
            manifest: &manifest,
        };
        let pins = merge_pins(
            &PinMerge {
                base: base_held.as_ref(),
                first: &first_held,
                second: &second_held,
                merged_declared: &merged_declared,
                member_merges: &member_merges,
            },
            &reach,
        );
        report_unsettled(self.verb, &pins);
        let resolved: Vec<(RepoPath, ResolvedRevisionId)> = pins
            .pins
            .iter()
            .map(|(path, pin)| (path.clone(), ResolvedRevisionId::from(pin.clone())))
            .collect();
        let lock = crate::lock::with_pins(
            &manifest,
            None,
            resolved.iter().map(|(path, pin)| (path, pin)),
        );
        crate::lock::write_lock_in(views, &lock, &dir)?;
        views.stage(vcs, &dir, crate::vcs::Staging::Add(&[LockFile::FILE_NAME]))?;

        self.settle(vcs, views, &dir, &manifest)?;

        let ours = match self.head {
            Parent::First => &first_held,
            Parent::Second => &second_held,
        };
        let jumps = crate::remap::rebase_jumps(
            views,
            self.ctx.active_path(),
            &manifest,
            &self.rebases,
            &ours.pins,
            &pins.pins,
            self.ctx.active_path(),
        )?;
        let commit = crate::take_in::conclude(
            vcs,
            views,
            &dir,
            &op_state::journal_merging(
                self.ctx.active_path(),
                crate::manifest::RepoKey::Project,
                sides.incoming(self.head),
            )?,
            &self.message,
            &jumps
                .iter()
                .map(crate::repin::Repin::annotation)
                .collect::<Vec<_>>(),
        )?;
        let commit = commit.ok_or_else(|| {
            crate::untokened!(
                InternalInvariant,
                "{repo}: the merge concluded with no commit"
            )
        })?;
        Ok((commit, pruning))
    }

    /// Merge the incoming side into the project checkout as this merge's
    /// step, left for core to conclude, and the paths it left conflicted;
    /// `None` where the VCS stopped with every path merged, as it does when
    /// it replays a recorded resolution.
    fn start(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        sides: &Sides,
    ) -> anyhow::Result<Option<Vec<String>>> {
        let incoming = sides.incoming(self.head);
        let key = op_state::journal_merging(
            self.ctx.active_path(),
            crate::manifest::RepoKey::Project,
            incoming,
        )?;
        let taken = crate::take_in::integrate(
            vcs,
            views,
            dir,
            crate::vcs::Integration::Merge {
                with: incoming.clone(),
                order: match self.head {
                    Parent::First => crate::vcs::MergeOrder::HeadFirst,
                    Parent::Second => crate::vcs::MergeOrder::IncomingFirst,
                },
                message: self.message.clone(),
                notes: Vec::new(),
                derived: DerivedContentPolicy::keep_incoming(incoming.clone()),
                conclude: crate::vcs::Conclude::ByCore,
                key,
            },
        )?;
        Ok(match taken {
            crate::take_in::Taken::Stopped { paths, .. } if paths.is_empty() => None,
            crate::take_in::Taken::Stopped { paths, .. } => Some(paths),
            crate::take_in::Taken::Done(_) | crate::take_in::Taken::Composed(_) => Some(Vec::new()),
        })
    }

    fn read_merged(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        sides: &Sides,
        repo: &str,
    ) -> anyhow::Result<Merged> {
        let stop = |paths: Vec<String>, for_check: bool| {
            let setters = crate::manifest_conflict::enter_stop(
                vcs,
                views,
                dir,
                self.ctx.active_path(),
                &self.resume,
            );
            conflict_stop(
                self.verb,
                self.ctx.active_path(),
                &self.resume,
                &Conflicted {
                    repo: repo.to_owned(),
                    checkout: dir.to_path_buf(),
                    paths,
                    for_check,
                },
                vcs,
                &setters,
            )
        };
        let key = op_state::journal_merging(
            self.ctx.active_path(),
            crate::manifest::RepoKey::Project,
            sides.incoming(self.head),
        )?;
        let seen = views.checkout(vcs, dir)?;
        if crate::take_in::stopped_under(&seen, &key) {
            let unmerged: Vec<String> = seen
                .unresolved_paths()
                .into_iter()
                .filter(|path| path != LockFile::FILE_NAME)
                .collect();
            if unmerged.is_empty() {
                return Ok(Merged::Index);
            }
            return Err(stop(unmerged, false));
        }
        let mut report = crate::diagnosis::Report::default();
        report.extend(
            JudgedCheckout::here(repo, dir)
                .held_by_edits(vcs, views, Counting::Tracked)?
                .map(|held| held.judge(vcs)),
        );
        report.into_result()?;
        let held = sides.held(self.head);
        let incoming = sides.incoming(self.head);
        let tree = views.store_handle(vcs, dir)?.history().merge(
            held,
            incoming,
            &DerivedContentPolicy::keep_incoming(incoming.clone()),
        )?;
        if tree
            .conflicts
            .iter()
            .all(|path| path == LockFile::FILE_NAME)
        {
            let merged = Merged::Tree(tree.tree);
            let text = merged
                .file(vcs, views, dir, Manifest::FILE_NAME)?
                .unwrap_or_default();
            let recorded =
                crate::manifest_conflict::sides_to_check(vcs, views, dir, held, incoming)?;
            if !crate::manifest_conflict::text_merge_differs(&recorded, &text)? {
                return Ok(merged);
            }
        }
        let mut paths: Vec<String> = self
            .start(vcs, views, dir, sides)?
            .unwrap_or(tree.conflicts)
            .into_iter()
            .filter(|path| path != LockFile::FILE_NAME)
            .collect();
        let mut for_check = false;
        if crate::manifest_conflict::check_merge_in_flight(
            vcs,
            views,
            dir,
            sides.incoming(self.head),
            self.ctx.active_path(),
        )? && !paths.iter().any(|path| path == Manifest::FILE_NAME)
        {
            paths.push(Manifest::FILE_NAME.to_owned());
            for_check = true;
        }
        if paths.is_empty() {
            Ok(Merged::Index)
        } else {
            Err(stop(paths, for_check))
        }
    }

    fn merge_members(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        merging: &[MemberMerge],
        sides: &Sides,
        renamed: &mut Vec<RenamedInOutput>,
    ) -> anyhow::Result<BTreeMap<RepoPath, CommitId>> {
        let mut merged = BTreeMap::new();
        for MemberMerge {
            path,
            entry,
            first: theirs,
        } in merging
        {
            let member_dir = self.ctx.active_path().join(path.as_path());
            if !member_dir.exists() {
                continue;
            }
            let message = format!("Merge the pin of {path} taken from {}", sides.first.short());
            match merge_member(
                views,
                false,
                self.ctx.active_path(),
                path,
                entry,
                &member_dir,
                theirs,
                Order::HeadFirst,
                &message,
                DerivedContentPolicy::keep_incoming(theirs.clone()),
            ) {
                Ok(Joined::Merged(tip)) => {
                    merged.insert(path.clone(), tip);
                }
                Ok(Joined::MergedAsRefs(tip, files)) => {
                    merged.insert(path.clone(), tip);
                    crate::renamed_files::say_merged_as_refs(
                        renamed,
                        self.verb,
                        path,
                        files,
                        crate::renamed_files::UPSTREAM,
                    );
                }
                Ok(Joined::Nothing) if self.began_merging(path, theirs)? => {
                    let vcs = vcs_for(entry.vcs_type);
                    merged.insert(
                        path.clone(),
                        views.head(vcs.as_ref(), &member_dir)?.id().clone(),
                    );
                }
                Ok(Joined::Moved(_) | Joined::Nothing) => {}
                Err(MemberStop::Conflict(conflicted)) => {
                    return Err(conflict_stop(
                        self.verb,
                        self.ctx.active_path(),
                        &self.resume,
                        &conflicted,
                        vcs_for(entry.vcs_type).as_ref(),
                        &crate::manifest_conflict::enter_stop(
                            vcs,
                            views,
                            dir,
                            self.ctx.active_path(),
                            &self.resume,
                        ),
                    ));
                }
                Err(MemberStop::Refused(error)) => return Err(error),
            }
        }
        Ok(merged)
    }

    /// Whether this operation began merging `source` into `path`: a member
    /// that now holds `source` concluded that merge, by `--continue` or by
    /// hand, and its tip is the merge.
    fn began_merging(&self, path: &RepoPath, source: &CommitId) -> anyhow::Result<bool> {
        let merging = op_state::Merging {
            repo: crate::manifest::RepoKey::Member(path.clone()),
            source: source.clone(),
        };
        Ok(op_state::read_owner(self.ctx.active_path())?
            .and_then(|owner| owner.take_in)
            .is_some_and(|take_in| take_in.merges().any(|held| held == &merging)))
    }

    fn settle(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        manifest: &Manifest,
    ) -> anyhow::Result<()> {
        let root = self.ctx.active_path();
        let whole = manifest
            .iter_entries()
            .all(|(path, _)| root.join(path.as_path()).exists());
        if whole {
            let settled =
                crate::add_remove::settle_manifest(self.ctx, self.project, None, self.opts);
            views.wrote_files(dir);
            settled?;
        }
        let authored = crate::activate::authored_paths(root, self.project, manifest);
        let dirty = views.checkout(vcs, dir).map(|view| view.reported_paths())?;
        let carried: Vec<&str> = dirty
            .iter()
            .map(String::as_str)
            .filter(|path| authored.contains(*path))
            .collect();
        if !carried.is_empty() {
            views.stage(vcs, dir, crate::vcs::Staging::Add(&carried))?;
        }
        Ok(())
    }
}

/// Print what the merge of the pins could not settle, and what it kept.
pub(crate) fn report_unsettled(verb: &str, merged: &MergedPins) {
    for question in &merged.questions {
        let finding = merged.findings.iter().find(|finding| {
            let (PinFinding::Unmerged { member, .. } | PinFinding::DeclaredDiffer { member, .. }) =
                finding;
            question.member() == Some(member.as_str())
        });
        match finding {
            Some(PinFinding::Unmerged {
                member,
                first,
                second,
            }) if question.why == Why::Apart => eprintln!(
                "rwv {verb}: {member}: both sides moved the pin under one branch and neither \
                 contains the other ({} and {}); the pin of the first parent is kept, and \
                 `rwv push` refuses until a commit holds both",
                first.short(),
                second.short()
            ),
            Some(PinFinding::Unmerged { .. }) => {
                eprintln!("rwv {verb}: {question}; the pin of the first parent is kept")
            }
            Some(PinFinding::DeclaredDiffer {
                member,
                kept,
                kept_pin,
                other_pin,
                ..
            }) => eprintln!(
                "rwv {verb}: {member}: the parents declare it differently; kept the pin {} of \
                 the {} parent, which the other parent's {} does not reach",
                kept_pin.short(),
                match kept {
                    Parent::First => "first",
                    Parent::Second => "second",
                },
                other_pin.short()
            ),
            None => eprintln!("rwv {verb}: {question}; it goes where the merged rwv.toml says"),
        }
    }
}

fn read_manifest_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
) -> Option<Manifest> {
    let text = views
        .store_handle(vcs, dir)
        .ok()?
        .history()
        .text(commit, Manifest::FILE_NAME)
        .ok()??;
    Manifest::reads_at_commit(&text)
}

/// Why a merge or replay whose `rwv.toml` was removed stops.
pub(crate) const NO_MANIFEST_STAGED: &str = "no rwv.toml is marked resolved";

/// What left the project repo's unparseable `rwv.toml`.
#[derive(Clone, Copy)]
pub(crate) enum Produced {
    Merge,
    Replay,
    ReplayDiffers,
    /// An edit of the working file over a resolved one that parses.
    WorkingEdit,
    /// The resolved file a stopped copy of a picked commit is to commit.
    ResolvedCopy,
}

impl Produced {
    fn says(self) -> &'static str {
        match self {
            Self::Merge => {
                "the merge is in progress and no resolved rwv.toml parses; a resolved \
                 rwv.toml that parses is committed in the merge"
            }
            Self::Replay => {
                "the replay finished and the replayed tip's rwv.toml does not parse; a resolved \
                 rwv.toml that parses becomes part of that commit"
            }
            Self::ReplayDiffers => {
                "the replay finished and the replayed tip's rwv.toml parses, but differs from \
                 the merge of the values of the merge base, the commit replayed onto and the \
                 branch's tip before the replay"
            }
            Self::WorkingEdit => {
                "the resolved rwv.toml parses, but the working rwv.toml differs from the resolved \
                 one and does not parse; nothing is committed while it does not"
            }
            Self::ResolvedCopy => {
                "the copy of the picked commit stopped on rwv.toml and the resolved rwv.toml \
                 does not parse; nothing is committed while it does not"
            }
        }
    }
}

/// The stop where the `rwv.toml` a merge or replay of the project repo at
/// `dir` produced does not parse: what is there, the parser's error, then
/// staging a fix, the operation's continue, and abort.
pub(crate) fn unparseable_result(
    vcs: &dyn Vcs,
    repo: impl std::fmt::Display,
    dir: &Path,
    resume: (&str, Produced),
    error: &dyn std::fmt::Display,
) -> anyhow::Error {
    unparseable_result_saying(vcs, repo, dir, resume, error, &[])
}

/// [`unparseable_result`] with `lines` said after what produced the file.
fn unparseable_result_saying(
    vcs: &dyn Vcs,
    repo: impl std::fmt::Display,
    dir: &Path,
    (resume, produced): (&str, Produced),
    error: &dyn std::fmt::Display,
    lines: &[String],
) -> anyhow::Error {
    let file = dir.join(Manifest::FILE_NAME).display().to_string();
    let parse_error = format!("{error:#}");
    let state = match produced {
        Produced::ReplayDiffers => crate::diagnosis::State::EditsReplayDiffers,
        _ => crate::diagnosis::State::UnparseableProjectMidOperation,
    };
    let judging = state
        .of(repo)
        .project_repo()
        .subject(file)
        .listing(
            std::iter::once(produced.says())
                .chain(lines.iter().map(String::as_str))
                .chain(parse_error.lines()),
        )
        .bind_list("<paths>", [Manifest::FILE_NAME])
        .bind_list("<resume>", resume.split_whitespace())
        .bind_list("<abort>", ["rwv", "abort"])
        .checkout(dir);
    judging.judge(vcs).refused()
}

/// Refuse to start, in the checkout at `dir`, the merge of `sides` into
/// `head`'s, where a path it writes stands there untracked: the merge would
/// refuse to overwrite it.
fn refuse_untracked_in_the_way(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl std::fmt::Display,
    dir: &Path,
    (sides, head): (&Sides, Parent),
    resume: &str,
) -> anyhow::Result<()> {
    let incoming = sides.incoming(head);
    let store = views.store_handle(vcs, dir)?;
    let bases = store.history().merge_bases(&sides.first, &sides.second)?;
    let Some(base) = bases.first() else {
        return Ok(());
    };
    let tracked = views.tracked(vcs, dir)?;
    let mut in_the_way = Vec::new();
    for path in store.history().changed_paths(base, incoming)? {
        if dir.join(&path).exists() && !tracked.holds(&path) {
            in_the_way.push(path);
        }
    }
    if in_the_way.is_empty() {
        return Ok(());
    }
    crate::refuse!(
        RefusalKind::UntrackedCollision,
        "{repo}: the merge of {} would overwrite {}, untracked here; move {} aside, then run \
         `{resume}`",
        incoming.short(),
        in_the_way.join(", "),
        if in_the_way.len() == 1 { "it" } else { "them" },
    );
}

/// The stop where the working `rwv.toml` in the project repo at `dir`
/// differs from `staged`, which parses, and does not parse itself: the
/// operation would commit the staged file and then read the working one.
pub(crate) fn refuse_unparseable_working_manifest(
    vcs: &dyn Vcs,
    repo: impl std::fmt::Display,
    dir: &Path,
    resume: &str,
    staged: &str,
) -> anyhow::Result<()> {
    let Ok(working) = std::fs::read_to_string(dir.join(Manifest::FILE_NAME)) else {
        return Ok(());
    };
    if working == staged {
        return Ok(());
    }
    match Manifest::in_checkout(&working, dir) {
        Ok(_) => Ok(()),
        Err(error) => Err(unparseable_result(
            vcs,
            repo,
            dir,
            (resume, Produced::WorkingEdit),
            &error,
        )),
    }
}

/// Settle the `rwv.toml` the replay of the project repo at `dir` left at its
/// tip. Where it does not parse, a staged `rwv.toml` that does is returned,
/// for the re-map to write into its copy of the replayed tip; without one,
/// or where the checkout is off the tip the replay wrote, the operation stops
/// on [`unparseable_result`].
pub(crate) fn settle_replayed_manifest(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl std::fmt::Display,
    dir: &Path,
    workspace: &Path,
    verb: op_state::OpVerb,
) -> anyhow::Result<Option<String>> {
    let head = views.head(vcs, dir)?;
    let at_head = manifest_text_at(vcs, views, dir, head.id());
    let unparsed = unparseable_at(vcs, views, dir, head.id());
    let differs = match unparsed {
        Some(_) => None,
        None => replayed_tip_differs(vcs, views, dir, workspace)?.map(|(_, differs)| differs),
    };
    let staged = views
        .handle(vcs, dir)?
        .next_commit_version(Manifest::FILE_NAME)?
        .filter(|staged| Some(staged) != at_head.as_ref());
    let rebase = project_rebase(workspace)?;
    let settled = matches!(rebase, Some((_, true)));
    if unparsed.is_none() && differs.is_none() && !(staged.is_some() && settled) {
        return Ok(None);
    }
    if let Some((rebase, true)) = &rebase {
        if settled_copy_recorded(vcs, views, dir, &rebase.key, head.id())? {
            return Ok(None);
        }
    }
    let Some((rebase, _)) = rebase else {
        return Err(crate::untokened!(
            InternalInvariant,
            "{}: its tip {} is no replay this operation journaled",
            dir.display(),
            head.id().short()
        ));
    };
    let history = views.store_handle(vcs, dir)?;
    let replayed = crate::take_in::integrated(vcs, views, dir, &rebase.key)?
        .filter(|done| {
            done.tip == *head.id()
                || history
                    .history()
                    .is_ancestor(&done.tip, head.id())
                    .unwrap_or(false)
        })
        .map(|done| crate::vcs::Replayed {
            images: done.rewrites.map,
            written: done.rewrites.written,
        });
    let replayed_tip = replayed.as_ref().and_then(|replayed| {
        replayed
            .images
            .iter()
            .rev()
            .find_map(|(_, image)| image.clone())
    });
    let mut lines = differs.unwrap_or_default();
    let earlier = replayed.as_ref().map_or(0, |replayed| {
        replayed
            .written
            .iter()
            .filter(|commit| {
                *commit != head.id() && unparseable_at(vcs, views, dir, commit).is_some()
            })
            .count()
    });
    if earlier > 0 {
        lines.push(format!(
            "{earlier} earlier replayed {} the rwv.toml that does not parse, as the replay \
             wrote it: only the tip takes the resolved fix, and rwv's verbs that read a commit \
             by name refuse {}",
            if earlier == 1 {
                "commit keeps"
            } else {
                "commits keep"
            },
            if earlier == 1 { "it" } else { "them" },
        ));
    }
    let resume = op_state::resume_command(verb);
    let (produced, cause) = match &unparsed {
        Some((error, _)) => (Produced::Replay, format!("{error:#}")),
        None => (Produced::ReplayDiffers, String::new()),
    };
    let stop = |error: &dyn std::fmt::Display, lines: &[String]| {
        unparseable_result_saying(vcs, &repo, dir, (&resume, produced), error, lines)
    };
    let fix = match staged {
        None => return Err(stop(&cause, &lines)),
        Some(fix) => match Manifest::in_checkout(&fix, dir) {
            Ok(_) => fix,
            Err(error) => return Err(stop(&error, &lines)),
        },
    };
    refuse_unparseable_working_manifest(vcs, &repo, dir, &resume, &fix)?;
    let in_the_way = match views.on(vcs, dir)?.attached() {
        Some(on) if on.as_str() != rebase.intent.branch => Some(format!(
            "'{on}' is checked out, not '{}', the branch the replay wrote",
            rebase.intent.branch
        )),
        Some(_) => None,
        None => Some(format!(
            "the checkout is on no branch, not on '{}', the branch the replay wrote",
            rebase.intent.branch
        )),
    }
    .or_else(|| match &replayed_tip {
        Some(tip) if tip == head.id() => None,
        Some(tip) => Some(format!(
            "{} stands on the replayed tip {}, a commit made after the replay; only the \
             replayed tip takes the resolved rwv.toml, so move that commit off it to go on",
            head.id().short(),
            tip.short()
        )),
        None => Some(format!(
            "{} is not the tip the replay wrote; only that tip takes the resolved rwv.toml",
            head.id().short()
        )),
    });
    let in_the_way = match in_the_way {
        Some(line) => Some(line),
        None => views
            .checkout(vcs, dir)
            .map(|view| view.tracked_paths())?
            .iter()
            .any(|path| path == LockFile::FILE_NAME)
            .then(|| {
                "rwv.lock has uncommitted edits, which the copy of the replayed tip that \
                 takes the resolved rwv.toml rewrites"
                    .to_owned()
            }),
    };
    if let Some(line) = in_the_way {
        lines.insert(0, line);
        return Err(stop(&cause, &lines));
    }
    op_state::journal_tip_settled(workspace, rebase.intent)?;
    Ok(Some(fix))
}

/// The project replay journaled in `workspace` whose tip, `HEAD` in `dir`
/// with no merge or replay in flight there, holds an `rwv.toml` that parses
/// and differs from the merge of the values, and that nobody settled.
pub(crate) fn replayed_tip_differs(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    workspace: &Path,
) -> anyhow::Result<Option<(op_state::Rebasing, Vec<String>)>> {
    let Some((rebase, false)) = project_rebase(workspace)? else {
        return Ok(None);
    };
    if views.checkout(vcs, dir)?.stopped_in_conflict().is_some() {
        return Ok(None);
    }
    let Some(tip) = manifest_text_at(vcs, views, dir, views.head(vcs, dir)?.id()) else {
        return Ok(None);
    };
    let sides = crate::manifest_conflict::sides_to_check(
        vcs,
        views,
        dir,
        &rebase.intent.from,
        &rebase.intent.onto,
    )?;
    Ok(crate::manifest_conflict::check_tip(&sides, &tip)?.map(|lines| (rebase.intent, lines)))
}

/// Whether the record of the settled project replay `key` names, in place
/// of `head`, its copy taking the resolved `rwv.toml`: the re-map recorded it
/// and was cut short before it moved the branch there.
fn settled_copy_recorded(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    key: &crate::vcs::RecordKey,
    head: &CommitId,
) -> anyhow::Result<bool> {
    Ok(crate::take_in::integrated(vcs, views, dir, key)?
        .is_some_and(|done| done.tip != *head && done.rewrites.superseded.contains(head)))
}

/// The project rebase the operation journaled in `workspace`, and whether
/// the operator settled its tip.
fn project_rebase(
    workspace: &Path,
) -> anyhow::Result<Option<(op_state::Keyed<op_state::Rebasing>, bool)>> {
    let Some(owner) = op_state::read_owner(workspace)? else {
        return Ok(None);
    };
    let settled = owner
        .take_in
        .as_ref()
        .and_then(|take_in| take_in.tip_settled().cloned());
    Ok(owner
        .keyed_rebases()
        .into_iter()
        .find(|rebase| rebase.intent.repo == crate::manifest::RepoKey::Project)
        .map(|rebase| {
            let is_settled = settled.as_ref() == Some(&rebase.intent);
            (rebase, is_settled)
        }))
}

pub(crate) fn manifest_text_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
) -> Option<String> {
    views
        .store_handle(vcs, dir)
        .ok()?
        .history()
        .text(commit, Manifest::FILE_NAME)
        .ok()?
}

/// The parser's error for the `rwv.toml` at `commit` in `dir`, and the file,
/// where it does not parse.
fn unparseable_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
) -> Option<(anyhow::Error, String)> {
    let text = manifest_text_at(vcs, views, dir, commit)?;
    crate::migrate::refuse_manifest_at_commit(&text, dir, commit)
        .or_else(|| Manifest::from_toml_str(&text).err())
        .map(|error| (error, text))
}
