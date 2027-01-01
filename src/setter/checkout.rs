//! The project's checkout as a setter has it: each text in the places where it
//! stands, and how those come to others in one change.

use crate::manifest::ProjectName;
use crate::plan::afterwards::By;
use crate::plan::snapshot::Snapshot;
use crate::plan::{
    Bytes, Commit, Content, Draft, FileAt, HeadAt, NewCommit, Otherwise, PlannedTree,
};
use crate::refusal::RefusalKind;
use crate::tree_path::TreePath;
use crate::uncommitted::{DriftReading, JudgedCheckout, PathDrift};
use crate::vcs::{
    BackupName, CheckoutView, CommitId, Edit, EditKind, Files, Keeps, KeepsTexts, On, OnDisk,
    Paths, ReadsCheckouts, Recorded, Settled, Stands, Tracked, Upstream, Vcs, WriteBit,
};
use crate::views::Views;
use crate::whose::change::{
    BranchAt, CheckoutAt, ConfigAt, LineAt, PathAt, RefAt, RegionAt, StoreAt,
};
use crate::whose::facts::Unread;
use crate::whose::{Kept, Persons};
use anyhow::Context;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

/// A text in each place that has one of its own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct InEach<T> {
    pub(crate) committed: T,
    pub(crate) staged: T,
    pub(crate) file: T,
}

pub(crate) type Texts = InEach<Option<Vec<u8>>>;

/// A file the setting reaches, as it stands and as it is to be.
#[derive(Debug, Clone)]
pub(crate) struct Turn {
    pub(crate) path: String,
    pub(crate) from: Texts,
    pub(crate) to: Texts,
    /// Of a file that no commit has: it is one to be run.
    pub(crate) is_program: bool,
}

impl Turn {
    pub(crate) fn new(path: String, from: Texts, to: Texts) -> Self {
        Self {
            path,
            from,
            to,
            is_program: false,
        }
    }

    /// The same for the file alone: what is committed and marked stays.
    pub(crate) fn of_the_file(self) -> Self {
        let Texts {
            committed, staged, ..
        } = self.from.clone();
        let file = self.to.file;
        Self {
            to: InEach {
                committed,
                staged,
                file,
            },
            ..self
        }
    }
}

/// A project's folder in a workspace, whatever is committed there.
pub(crate) struct Site<'a> {
    pub(crate) root: &'a Path,
    pub(crate) project: &'a ProjectName,
    pub(crate) vcs: &'a dyn Vcs,
    pub(crate) keeps: &'a dyn KeepsTexts,
    pub(crate) at: CheckoutAt,
    /// `None` where it is in no repository.
    store: Option<StoreAt>,
    seen: OnceCell<Arc<CheckoutView>>,
    /// The restore point of all that stands here, once the draft makes one.
    kept: OnceCell<Option<BackupName>>,
    /// Those of generated files alone, each by the files in it.
    kept_generated: RefCell<Vec<(Vec<String>, Option<BackupName>)>>,
}

/// The project's checkout, and the commit that `head` leads to.
pub(crate) struct ProjectAt<'a> {
    site: Site<'a>,
    pub(crate) store: StoreAt,
    pub(crate) files: &'a dyn ReadsCheckouts,
    pub(crate) views: Rc<Views>,
    pub(crate) head: HeadAt,
    pub(crate) tip: CommitId,
    pub(crate) in_tip: Paths,
    pub(crate) seen: Arc<CheckoutView>,
    /// What a move of the branch from elsewhere left behind here.
    pub(crate) behind: DriftReading,
    /// The id of each text that the store has, by the commit or since the plan
    /// put it there.
    ids: RefCell<BTreeMap<Vec<u8>, String>>,
    /// Read before all else here.
    settled: Option<Settled>,
    recorded: RefCell<BTreeMap<String, Recorded>>,
}

/// What a look read of the commit and of what is marked for the next one, which
/// holds for as long as the checkout is settled as it was.
pub(crate) struct HandedOn {
    settled: Settled,
    in_tip: Paths,
    seen: Arc<CheckoutView>,
    behind: DriftReading,
    recorded: BTreeMap<String, Recorded>,
}

/// What the plan comes to in the project.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Comes {
    /// Every file is as it is to be.
    Nothing,
    FilesAlone,
    /// The files of the commit the branch was moved to, and no new commit.
    ItsTip,
    /// The paths that a new commit changes.
    ACommit(Vec<TreePath>),
}

impl Comes {
    pub(crate) fn is_nothing(&self) -> bool {
        *self == Self::Nothing
    }
}

impl<'a> Site<'a> {
    pub(crate) fn new(
        (vcs, keeps): (&'a dyn Vcs, &'a dyn KeepsTexts),
        (root, project): (&'a Path, &'a ProjectName),
        at: CheckoutAt,
        store: Option<StoreAt>,
    ) -> Self {
        Self {
            root,
            project,
            vcs,
            keeps,
            at,
            store,
            seen: OnceCell::new(),
            kept: OnceCell::new(),
            kept_generated: RefCell::default(),
        }
    }

    pub(crate) fn label(&self) -> impl std::fmt::Display {
        crate::workspace::project_rel_path(self.project)
    }

    /// Have the draft make a restore point that holds `what`: of all that stands
    /// here, or of the generated files alone where it is nothing else, and of neither
    /// twice. `None` where nothing differs from the commit, or there is no repository.
    pub(crate) fn restore_point(
        &self,
        draft: &mut Draft<Commit>,
        what: &[Kept],
    ) -> anyhow::Result<Option<BackupName>> {
        if let Some(kept) = self.kept.get() {
            return Ok(kept.clone());
        }
        let Some(store) = &self.store else {
            return Ok(None);
        };
        let generated = generated_alone(what);
        if let Some(files) = &generated {
            let all = self.kept_generated.borrow();
            let mut all = all.iter();
            if let Some((_, kept)) = all.find(|(of, _)| files.iter().all(|it| of.contains(it))) {
                return Ok(kept.clone());
            }
        }
        let seen = match self.seen.get() {
            Some(seen) => Arc::clone(seen),
            None => Views::new().checkout(self.vcs, &self.at.0)?,
        };
        let seen = self.seen.get_or_init(|| seen);
        let at = (&self.at, store);
        let kept = restore_point_of(draft, self.keeps, at, seen, what)?;
        Ok(match generated {
            Some(files) => {
                let mut all = self.kept_generated.borrow_mut();
                all.push((files, kept.clone()));
                kept
            }
            None => self.kept.get_or_init(|| kept).clone(),
        })
    }

    /// Have each of `paths` stay out of the commits to come.
    pub(crate) fn keeps_out<'p>(
        &self,
        draft: &mut Draft<Commit>,
        paths: impl IntoIterator<Item = &'p String>,
    ) {
        for path in paths {
            self.excludes(draft, format!("/{path}"));
        }
    }

    pub(super) fn excludes(&self, draft: &mut Draft<Commit>, line: String) {
        if let Some(store) = self.store.clone() {
            draft.excludes(LineAt { store, line }, true);
        }
    }

    pub(super) fn text_of(&self, asking: &Snapshot<'_>, path: &str) -> Option<Vec<u8>> {
        match asking.content_of(&self.file_at(path)) {
            Ok(Some(Content::Text(Bytes(text)))) => Some(text),
            _ => None,
        }
    }

    /// What is said of `what`, kept as the restore point `name`.
    pub(crate) fn kept_as(&self, name: &BackupName, what: Vec<String>) -> String {
        let label = self.label().to_string();
        crate::activate::KeptBefore::new(name.to_string(), label, what).line()
    }

    pub(crate) fn file_at(&self, path: &str) -> FileAt {
        FileAt::InCheckout(PathAt::new(&self.at, TreePath::of_text(path)))
    }
}

impl<'a> std::ops::Deref for ProjectAt<'a> {
    type Target = Site<'a>;

    fn deref(&self) -> &Site<'a> {
        &self.site
    }
}

impl<'a> ProjectAt<'a> {
    pub(crate) fn open(
        (vcs, keeps): (&'a dyn Vcs, &'a dyn KeepsTexts),
        asking: &Snapshot<'_>,
        views: Rc<Views>,
        (root, project): (&'a Path, &'a ProjectName),
        (at, store): (&CheckoutAt, &StoreAt),
        commits: bool,
    ) -> anyhow::Result<Self> {
        let settled = views.handle(vcs, &at.0)?.settled();
        let seen = views.checkout(vcs, &at.0)?;
        let head = leads_to(&seen.on, at, store)?;
        let of = head.of(at);
        let label = &crate::workspace::project_rel_path(project);
        crate::lock_driver::refuse_unresolved(vcs, &views, label, &at.0, Some(root))?;
        if commits {
            crate::vcs::refuse_interrupted(&at.0, (*seen).clone())?;
            let workspace = Some(root);
            crate::commit_guard::refuse_commit_mid_operation(vcs, &views, label, &at.0, workspace)?;
        }
        let behind = JudgedCheckout::here(label, &at.0).left_by_a_move(vcs, &views)?;
        let behind = behind.map_err(|held| held.project_repo().judge(vcs).refused())?;
        let tip = asking.tip(&of).map_err(unread)?;
        let files = crate::git::checkouts();
        match (tip, seen.on.commit()) {
            (Some(Commit::There(tip)), Some(stands)) if tip == *stands => Ok(Self {
                site: Site {
                    seen: Arc::clone(&seen).into(),
                    ..Site::new(
                        (vcs, keeps),
                        (root, project),
                        at.clone(),
                        Some(store.clone()),
                    )
                },
                store: store.clone(),
                files,
                in_tip: files.all(store, &Files::Of(tip.clone()))?,
                views,
                head,
                tip,
                seen: Arc::clone(&seen),
                behind,
                ids: RefCell::default(),
                settled,
                recorded: RefCell::default(),
            }),
            _ => Err(crate::untokened!(
                EnvironmentPassthrough,
                "{of} was moved while rwv looked at it; run this again"
            )),
        }
    }

    /// The checkout by what an earlier look `handed` on, `None` where that may no
    /// longer hold.
    pub(super) fn handed(
        (vcs, keeps): (&'a dyn Vcs, &'a dyn KeepsTexts),
        asking: &Snapshot<'_>,
        (root, project): (&'a Path, &'a ProjectName),
        (at, store): (&CheckoutAt, &StoreAt),
        handed: HandedOn,
    ) -> anyhow::Result<Option<Self>> {
        let views = Rc::<Views>::default();
        let settled = views.handle(vcs, &at.0)?.settled();
        if settled.as_ref() != Some(&handed.settled) {
            return Ok(None);
        }
        let head = leads_to(&handed.settled.on, at, store)?;
        let tip = asking.tip(&head.of(at)).map_err(unread)?;
        let tip = match (tip, handed.settled.on.commit()) {
            (Some(Commit::There(tip)), Some(stands)) if tip == *stands => tip,
            _ => return Ok(None),
        };
        Ok(Some(Self {
            site: Site::new(
                (vcs, keeps),
                (root, project),
                at.clone(),
                Some(store.clone()),
            ),
            store: store.clone(),
            files: crate::git::checkouts(),
            views,
            head,
            tip,
            in_tip: handed.in_tip,
            seen: handed.seen,
            behind: handed.behind,
            ids: RefCell::default(),
            settled,
            recorded: RefCell::new(handed.recorded),
        }))
    }

    /// What a later look of the same command may go by. A file that is missing may
    /// come back before that, and then is another edit.
    pub(super) fn hands_on(&self) -> Option<HandedOn> {
        let is_missing = |edit: &Edit| edit.kind == EditKind::Removed;
        if self.behind.left.is_some() || self.seen.edits.iter().any(is_missing) {
            return None;
        }
        let settled = self.settled.clone()?;
        (settled.on == self.seen.on).then(|| HandedOn {
            settled,
            in_tip: self.in_tip.clone(),
            seen: Arc::clone(&self.seen),
            behind: self.behind.clone(),
            recorded: self.recorded.borrow().clone(),
        })
    }

    /// What the commit and the index have of each of `paths`, each asked for once.
    pub(crate) fn recorded<'p>(
        &self,
        paths: impl IntoIterator<Item = &'p String>,
    ) -> anyhow::Result<BTreeMap<String, Recorded>> {
        let paths: BTreeSet<&String> = paths.into_iter().collect();
        let mut known = self.recorded.borrow_mut();
        let unread = paths.iter().filter(|path| !known.contains_key(**path));
        let unread: Vec<&str> = unread.map(|path| path.as_str()).collect();
        let untouched = self.vcs.untouched();
        let read = untouched.recorded_of_each(&self.at, &unread, Some(&self.tip))?;
        known.extend(unread.into_iter().map(str::to_owned).zip(read));
        let of_each = paths.into_iter();
        Ok(of_each
            .map(|path| (path.clone(), known[path].clone()))
            .collect())
    }

    pub(crate) fn texts(&self, asking: &Snapshot<'_>, path: &str) -> anyhow::Result<Texts> {
        let path = path.to_owned();
        let was = self.recorded([&path])?;
        self.texts_with(asking, &path, &was[&path])
    }

    /// `path` in its three places, where the commit and the index have it as it
    /// `was` recorded. What only a move of the branch left behind reads as if it
    /// had come along.
    pub(crate) fn texts_with(
        &self,
        asking: &Snapshot<'_>,
        path: &str,
        was: &Recorded,
    ) -> anyhow::Result<Texts> {
        let file = match asking.content_of(&self.file_at(path)) {
            Ok(Some(Content::Text(Bytes(text)))) => Some(text),
            Ok(None) => None,
            Ok(Some(Content::Digest(_))) => unreachable!("what is read has its text"),
            Ok(Some(Content::Link(_))) => {
                return Err(crate::untokened!(Owed, "{path} is a link in {}", self.at))
            }
            Err(why) => return Err(unread(why)),
        };
        let behind = self.behind.left_behind(path);
        let committed = was.committed.clone();
        Ok(InEach {
            staged: match behind {
                None if !self.is_intended_only(path) => was.next.clone(),
                _ => committed.clone(),
            },
            file: match behind {
                Some(PathDrift::Stale) => committed.clone(),
                _ => file,
            },
            committed,
        })
    }

    /// Whether the index only has it noted that a file is to come there.
    fn is_intended_only(&self, path: &str) -> bool {
        let mut edits = self.seen.edits.iter();
        edits.any(|edit| edit.path == path && edit.intended_only())
    }

    /// The one place where a planner puts a text into the store.
    fn kept(&self, mode: &str, text: Option<&[u8]>) -> anyhow::Result<Option<Tracked>> {
        let Some(text) = text else { return Ok(None) };
        let mut ids = self.ids.borrow_mut();
        if !ids.contains_key(text) {
            ids.insert(text.to_vec(), self.keeps.keep(&self.at, text)?);
        }
        let (mode, id) = (mode.to_owned(), ids[text].clone());
        Ok(Some(Tracked { mode, id }))
    }

    /// `text` as the VCS commits it at `path`.
    pub(super) fn taken_in(&self, path: &str, text: &[u8]) -> anyhow::Result<Vec<u8>> {
        let (id, text) = self.keeps.taken_in(&self.at, path, text)?;
        self.ids.borrow_mut().insert(text.clone(), id);
        Ok(text)
    }

    /// Have every file of `turns` come to its new texts, in a commit where that
    /// one changes, and each of the `untracked` go from there and from the index.
    pub(crate) fn turns(
        &self,
        draft: &mut Draft<Commit>,
        turns: &[Turn],
        untracked: &BTreeMap<TreePath, Stands>,
        message: String,
    ) -> anyhow::Result<Comes> {
        let of_turns = turns.iter().map(|turn| TreePath::of_text(&turn.path));
        let of_turns: Vec<TreePath> = of_turns.collect();
        let mut otherwise = self.left_behind()?;
        let mut goes_in = Paths::new();
        let mut alone = Vec::new();
        for (turn, named) in turns.iter().zip(&of_turns) {
            let Turn { path, from, to, .. } = turn;
            let moved = otherwise.taken_up.contains_key(named);
            if !moved && (&from.committed, &from.staged) == (&to.committed, &to.staged) {
                if from.file != to.file {
                    alone.push((path, to.file.clone()));
                }
                continue;
            }
            let is = self.in_tip.get(named).cloned().flatten();
            if let (Some(is), Some(text)) = (&is, &from.committed) {
                self.ids.borrow_mut().insert(text.clone(), is.id.clone());
            }
            let new_mode = if turn.is_program { "100755" } else { "100644" };
            let mode = is.as_ref().map_or(new_mode, |is| is.mode.as_str());
            let kept = |text: &Option<Vec<u8>>| {
                self.kept(mode, text.as_deref())
                    .with_context(|| format!("failed to keep the new text of {path}"))
            };
            // A person's line ends stay as they are. A file that only comes along
            // with the branch is read as the store has it, and has none of its own.
            let is_stale = self.behind.left_behind(path) == Some(PathDrift::Stale);
            let on_disk = match is_stale {
                true => OnDisk::Recorded,
                false => OnDisk::Bytes,
            };
            let new = kept(&to.committed)?;
            let stands = |of: &Texts| -> anyhow::Result<Stands> {
                Ok(Stands {
                    index: kept(&of.staged)?,
                    file: kept(&of.file)?.map(on_disk),
                })
            };
            let (mut now, mut then) = (stands(from)?, stands(to)?);
            if self.is_intended_only(path) {
                now.index = self.kept(mode, Some(b""))?;
                if from.staged == to.staged {
                    then.index = now.index.clone();
                }
            }
            if new != is {
                goes_in.insert(named.clone(), new.clone());
            }
            match otherwise.taken_up.get_mut(named) {
                Some(taken_up) if !is_stale => taken_up.file = now.file,
                None if now != Stands::alike(is) => {
                    otherwise.taken_up.insert(named.clone(), now);
                }
                _ => {}
            }
            if then != Stands::alike(new) {
                otherwise.comes_to.insert(named.clone(), then);
            }
        }
        for (path, now) in untracked {
            let is = self.in_tip.get(path).cloned().flatten();
            if is.is_some() {
                goes_in.insert(path.clone(), None);
            }
            let (index, file) = (None, now.file.clone());
            otherwise
                .comes_to
                .insert(path.clone(), Stands { index, file });
            if !otherwise.taken_up.contains_key(path) && *now != Stands::alike(is) {
                otherwise.taken_up.insert(path.clone(), now.clone());
            }
        }
        let writes_alone = !alone.is_empty();
        for (path, text) in alone {
            let text = text.map(|text| Content::Text(Bytes(text)));
            draft.writes(self.file_at(path), text);
        }
        if goes_in.is_empty() {
            if otherwise == Otherwise::default() {
                return Ok(match writes_alone {
                    true => Comes::FilesAlone,
                    false => Comes::Nothing,
                });
            }
            let tip = Commit::There(self.tip.clone());
            self.brings(draft, tip, &[], otherwise);
            return Ok(Comes::ItsTip);
        }
        let paths: Vec<TreePath> = goes_in.keys().cloned().collect();
        let tree = self.keeps.keep_tree(&self.store, &self.in_tip, &goes_in)?;
        let new = draft.commit(NewCommit {
            store: self.store.clone(),
            parents: vec![Commit::There(self.tip.clone())],
            message,
            tree: PlannedTree {
                planned: tree,
                pins: Vec::new(),
            },
        });
        self.brings(draft, new, &[By::Commit], otherwise);
        Ok(Comes::ACommit(paths))
    }

    /// The project's own checkout is one a person writes in, whatever the roles of
    /// its members.
    fn brings(
        &self,
        draft: &mut Draft<Commit>,
        to: Commit,
        by: &[By<Commit>],
        otherwise: Otherwise,
    ) {
        let (at, head) = (self.at.clone(), self.head.clone());
        draft.brings_otherwise(at, head, to, WriteBit::Writable, by, otherwise);
    }

    /// Each path that the move of the branch changed, as it still stands.
    fn left_behind(&self) -> anyhow::Result<Otherwise> {
        let mut otherwise = Otherwise::default();
        let Some(left_at) = &self.behind.left else {
            return Ok(otherwise);
        };
        let ends = [left_at, &self.tip].map(|commit| Files::Of(commit.clone()));
        let moved: BTreeMap<_, _> = self.files.brings(&self.store, &ends[0], &ends[1])?;
        for (path, [old, new]) in moved {
            let file = match self.behind.left_behind(&path.to_lossy()) {
                Some(PathDrift::Stale) => old.clone(),
                Some(_) => new,
                None => continue,
            };
            let file = file.map(OnDisk::Recorded);
            otherwise.taken_up.insert(path, Stands { index: old, file });
        }
        Ok(otherwise)
    }
}

/// What leads the checkout at `at` to its commit, where it is `on` that.
pub(crate) fn leads_to(on: &On, at: &CheckoutAt, store: &StoreAt) -> anyhow::Result<HeadAt> {
    let store = store.clone();
    match on {
        On::Branch { name, tip: Some(_) } => {
            let branch = name.clone();
            Ok(BranchAt { store, branch }.into())
        }
        On::Detached { .. } => Ok(HeadAt::Lone(store)),
        On::Branch { tip: None, .. } => crate::refuse!(
            RefusalKind::RepoWithoutCommits,
            "{at} has no commit yet, so there is none to change: `git -C {} commit \
             --allow-empty -m init` makes one (what you have marked for commit goes into it); then run this \
             again",
            crate::workspace::quoted(&at.0)
        ),
    }
}

/// Have `draft` set the branch at `at` to take in from `of`.
pub(crate) fn takes_in_from(draft: &mut Draft<Commit>, at: &BranchAt, of: &Upstream) {
    let is = [
        ("remote", of.remote.to_string()),
        ("merge", format!("refs/heads/{}", of.branch)),
    ];
    for (key, value) in is {
        let (store, key) = (at.store.clone(), format!("branch.{}.{key}", at.branch));
        draft.sets(ConfigAt { store, key }, vec![Bytes(value.into_bytes())]);
    }
}

fn generated_alone(what: &[Kept]) -> Option<Vec<String>> {
    let generated = what.iter().map(|kept| match kept {
        Kept::GeneratedFile(at) => Some(at.path.to_lossy()),
        Kept::Region(_) | Kept::Persons(_) => None,
    });
    generated.collect()
}

/// Have the draft make a restore point of all that stands in the checkout at `at`,
/// or of `what` alone where that is generated files. `None` where nothing differs
/// from the commit.
pub(crate) fn restore_point_of(
    draft: &mut Draft<Commit>,
    texts: &dyn KeepsTexts,
    (at, store): (&CheckoutAt, &StoreAt),
    seen: &CheckoutView,
    what: &[Kept],
) -> anyhow::Result<Option<BackupName>> {
    let generated = generated_alone(what);
    // The VCS may be told not to look at one of them.
    let mut writing = BTreeSet::new();
    let what = match &generated {
        Some(paths) => Keeps::Generated(seen, paths),
        None => {
            writing.extend(what.iter().filter_map(path_of));
            refuse_ignored(at, what, &writing)?;
            Keeps::Before {
                writing: &writing,
                had: &Vec::from_iter(seen.on.commit()),
            }
        }
    };
    let state = texts.keep_state(at, what)?;
    Ok(state.map(|(name, commit)| {
        keeps(draft, store, &name, commit);
        name
    }))
}

fn path_of(kept: &Kept) -> Option<TreePath> {
    match kept {
        Kept::GeneratedFile(at)
        | Kept::Region(RegionAt { file: at, .. })
        | Kept::Persons(Persons::Edit(at) | Persons::StagedText(at)) => Some(at.path.clone()),
        Kept::Persons(_) => None,
    }
}

/// A file the VCS ignores goes into no store: it may hold a secret.
fn refuse_ignored(
    at: &CheckoutAt,
    what: &[Kept],
    writing: &BTreeSet<TreePath>,
) -> anyhow::Result<()> {
    let mut ignored = crate::git::checkouts().passed_over(at, writing)?;
    ignored.extend(what.iter().filter_map(|kept| match kept {
        Kept::Persons(Persons::Ignored(at)) => Some(at.path.clone()),
        _ => None,
    }));
    if ignored.is_empty() {
        return Ok(());
    }
    let ignored: Vec<String> = ignored.iter().map(TreePath::to_string).collect();
    Err(crate::untokened!(
        Owed,
        "{}: git is told to ignore {}, and what is ignored goes into no restore point, so nothing \
         was changed. Move it elsewhere, or commit that git doesn't track it any more, and run \
         this again",
        at.0.display(),
        ignored.join(", ")
    ))
}

/// Have the draft make a restore point `name` of `commit`.
pub(crate) fn keeps(
    draft: &mut Draft<Commit>,
    store: &StoreAt,
    name: &BackupName,
    commit: CommitId,
) {
    let restore_point = RefAt::RestorePoint {
        store: store.clone(),
        name: name.clone(),
        mark: None,
    };
    draft.moves(restore_point, Some(Commit::There(commit)));
}

pub(crate) fn unread(it: Unread) -> anyhow::Error {
    crate::untokened!(
        EnvironmentPassthrough,
        "{} can't be read: {:?}",
        it.of,
        it.why
    )
}
