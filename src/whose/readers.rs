//! The facts, read from what stands on this disk. Nothing is written, no
//! remote is asked, and what can't be read whole is an error.

use super::change::{
    BranchAt, CheckoutAt, RecordAt, RefAt, RemoteBranchAt, RemoteTipAt, RootAt, StoreAt, Thing,
};
use super::facts::{
    Answers, CheckoutState, EverOurs, Fact, OnlyHere, PathTexts, Stands, StartedBy, Texts,
    WrittenBy,
};
use super::parts::ProjectFiles;
use crate::path_spelling::CanonicalPath;
use crate::tree_path::TreePath;
use crate::vcs::{
    held_beyond, BackupName, CommitId, HeldAlone, HeldKind, Named, OtherKind, Range, RawRefName,
    RemotesHold, RestorePointMark, Store, StoreHolds, StoreView, Vcs, VcsError,
};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

impl<F: Fact> Answers<F> {
    /// The answer a reader gave, or why it gave none.
    pub fn take<E: std::fmt::Display>(&mut self, of: F::Of, read: Result<F, E>) {
        match read {
            Ok(answer) => self.read(of, answer),
            Err(why) => self.could_not_read(of, format!("{why:#}")),
        }
    }
}

/// Whether the branch of the store `dir` belongs to that `at` names was ever at
/// `at`'s commit, and else which of that commit's history it never held.
pub fn ever_ours(
    views: &crate::views::Views,
    vcs: &dyn Vcs,
    dir: &Path,
    at: &RemoteTipAt,
) -> Result<EverOurs, VcsError> {
    let foreign = views.never_held_by(vcs, dir, &at.branch.branch, &at.tip)?;
    if foreign.is_empty() {
        return Ok(EverOurs::Yes);
    }
    let theirs = foreign.into_iter().map(|commit| WrittenBy {
        author: commit
            .authored
            .split(" <")
            .next()
            .unwrap_or_default()
            .to_owned(),
        summary: commit.summary,
        commit: commit.id,
    });
    Ok(EverOurs::No {
        theirs: theirs.collect(),
    })
}

/// What the weave has at a checkout's place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Belongs {
    Clone,
    /// A checkout linked to this store.
    LinkedTo(StoreAt),
}

pub fn checkout_state(
    vcs: &dyn Vcs,
    at: &CheckoutAt,
    root: &RootAt,
    belongs: &Belongs,
) -> Result<CheckoutState, VcsError> {
    let store = match belongs {
        Belongs::Clone => None,
        Belongs::LinkedTo(store) => Some(store),
    };
    let (mut state, started_by) = vcs.untouched().checkout_state(at, store)?;
    if let Belongs::LinkedTo(ours) = belongs {
        state.stands = match state.stands {
            Stands::HomeOf { store } => Stands::CloneInstead { store },
            Stands::Linked { store } if !is_same_place(&store.0, &ours.0) => {
                Stands::LinkedElsewhere { store }
            }
            stands => stands,
        };
    }
    let mut its_record_went = false;
    if let Stands::Missing { its_root_too } = &mut state.stands {
        let stands = root.0.try_exists();
        *its_root_too = !stands.map_err(|e| VcsError::unreadable(&root.0, format!("{e:#}")))?;
        its_record_went = *its_root_too;
    }
    if let (Some(stopped), Some(op)) = (&mut state.stopped, started_by) {
        let standing = crate::op_state::resolve_to_owner(&root.0)
            .map_err(|e| VcsError::unreadable(&root.0, format!("{e:#}")))?;
        if its_record_went || standing.is_some_and(|standing| standing.record.id == op) {
            stopped.started_by = StartedBy::Rwv;
        }
    }
    Ok(state)
}

/// Whether the VCS ignores in `path` what a tool writes, by the `declared` names.
pub(crate) fn is_tool_output(path: &TreePath, declared: &BTreeSet<String>) -> bool {
    let name = path.as_text().and_then(|path| path.rsplit('/').next());
    name.is_some_and(|name| declared.contains(name))
}

/// The texts of every path of the checkout, which stand at `files_at` where
/// its branch was moved to another commit and they go along. `tool_outputs` are
/// the names the enabled integrations declare as what their tools write;
/// `files` are those of the project whose checkout this is, where it is one:
/// what rwv keeps for itself beside them is no path of the person's.
pub fn texts(
    vcs: &dyn Vcs,
    at: &CheckoutAt,
    files_at: Option<&CommitId>,
    tool_outputs: &BTreeSet<String>,
    files: Option<&ProjectFiles>,
) -> Result<Texts, VcsError> {
    let mut differing = vcs.untouched().every_difference(at, files_at)?;
    for (path, texts) in &mut differing {
        if let PathTexts::Ignored { tool_output } = texts {
            *tool_output = is_tool_output(path, tool_outputs);
        }
    }
    if let Some(files) = files {
        differing.retain(|path, texts| {
            !matches!(texts, PathTexts::Ignored { .. })
                || !path.as_text().is_some_and(crate::state_file::is_rwvs_own)
        });
        for (path, texts) in &mut differing {
            if let (PathTexts::Compared { versions, .. }, Some(path)) =
                (&mut *texts, path.as_text())
            {
                match files.parts(path, versions, files_at) {
                    Ok(parts) => *versions = parts,
                    Err(why) => *texts = PathTexts::CouldNotRead(format!("{why:#}")),
                }
            }
        }
    }
    let mut texts = Texts::of_the_whole_checkout(differing);
    texts.files_at = files_at.cloned();
    Ok(texts)
}

/// What names the commits of one store, read once for every thing of it that
/// goes.
#[derive(Debug)]
pub struct Holders {
    pub(super) at: StoreAt,
    pub(super) store: Store,
    pub(super) holds: StoreHolds,
    by_a_parent: BTreeSet<CommitId>,
}

pub(super) type Tips = Vec<(HeldAlone, CommitId)>;

/// The store at `at`, through its own files at `home` where they stand and are
/// its: a remote's relative url is read from there.
pub(crate) fn opened(vcs: &dyn Vcs, at: &StoreAt, home: Option<&Path>) -> Result<Store, VcsError> {
    let through = home.and_then(|home| vcs.open_store(home).ok());
    match through.filter(|store| is_same_place(store.shared_dir(), &at.0)) {
        Some(store) => Ok(store),
        None => vcs.open_store(&at.0),
    }
}

impl Holders {
    pub fn read(vcs: &dyn Vcs, at: &StoreAt) -> Result<Self, VcsError> {
        // It's let go of here: opened through its own files it would be given again as it is.
        let seen = vcs.open_store(&at.0)?.view()?;
        Self::as_seen(vcs, at, seen)
    }

    /// [`read`](Self::read) where the same look has `seen` the store already.
    pub(super) fn as_seen(vcs: &dyn Vcs, at: &StoreAt, seen: StoreView) -> Result<Self, VcsError> {
        let holds = vcs.untouched().store_holds(at, seen)?;
        Ok(Self {
            at: at.clone(),
            store: opened(
                vcs,
                at,
                holds.checkouts.first().map(|own| own.dir.as_path()),
            )?,
            holds,
            by_a_parent: BTreeSet::new(),
        })
    }

    /// [`read`](Self::read) for the store of the submodule at `path` of
    /// `parent`, whose records of it hold a commit as well.
    pub fn of_submodule(
        vcs: &dyn Vcs,
        at: &StoreAt,
        parent: &CheckoutAt,
        path: &str,
    ) -> Result<Self, VcsError> {
        let recorded = vcs.untouched().submodule_recorded(parent, path)?;
        Ok(Self {
            by_a_parent: recorded.into_iter().collect(),
            ..Self::read(vcs, at)?
        })
    }

    pub fn store(&self) -> &StoreAt {
        &self.at
    }

    /// The folder of each checkout but the store's own.
    pub(super) fn linked_checkouts(&self) -> impl Iterator<Item = PathBuf> + '_ {
        let linked = self.holds.checkouts.iter().skip(1);
        linked.map(|checkout| checkout.dir.clone())
    }

    /// Those that have `branch` checked out, or stopped in an operation that
    /// moves it.
    pub(super) fn checkouts_on(&self, branch: &RawRefName) -> Result<Vec<CheckoutAt>, VcsError> {
        let mut on_it = Vec::new();
        for checkout in &self.holds.checkouts {
            let branches = checkout.branches.as_ref();
            let branches =
                branches.map_err(|why| VcsError::unreadable(&checkout.dir, why.clone()))?;
            if branches.contains(branch) {
                on_it.push(CheckoutAt(checkout.dir.clone()));
            }
        }
        Ok(on_it)
    }

    /// Those stopped in a bisect that goes back to `branch`.
    pub(super) fn bisecting(&self, branch: &RawRefName) -> Result<Vec<CheckoutAt>, VcsError> {
        let mut bisecting = Vec::new();
        for checkout in &self.holds.checkouts {
            let bisects = checkout.bisects.as_ref();
            let bisects =
                bisects.map_err(|why| VcsError::unreadable(&checkout.dir, why.clone()))?;
            if bisects.as_ref() == Some(branch) {
                bisecting.push(CheckoutAt(checkout.dir.clone()));
            }
        }
        Ok(bisecting)
    }

    /// Each branch, here and as last seen at a remote, as an operator reads it.
    pub(super) fn branches(&self) -> Vec<(RefAt, String, CommitId)> {
        let refs = self.refs().into_iter();
        refs.filter(|(at, _, _)| at.branch().is_some())
            .map(|(at, held, tip)| (at, held.name, tip))
            .collect()
    }

    /// The commits nothing of a person's holds in this store but `this`, once
    /// everything in `beside` is gone too.
    pub fn only_here(&self, this: &Thing, beside: &BTreeSet<Thing>) -> Result<OnlyHere, VcsError> {
        let mut beside = beside.clone();
        beside.remove(this);
        let mut tips = match this {
            Thing::Store(store) if self.is_this(store) => self.everything()?,
            Thing::Checkout(at) | Thing::Record(RecordAt::Checkout(at)) => {
                let tips = self.of_checkout(at)?;
                self.beyond_what_stays(tips, this, &beside)?
            }
            Thing::Inside(at) => {
                let mut tips = self.beyond_what_stays(self.of_checkout(at)?, this, &beside)?;
                tips.retain(|(_, commit)| !self.by_a_parent.contains(commit));
                tips
            }
            Thing::Ref(at) => self.beyond_what_stays(self.of_ref(at)?, this, &beside)?,
            _ => {
                let why = format!("{this} is nothing that holds commits in it");
                return Err(VcsError::unreadable(&self.at.0, why));
            }
        };
        let mut seen = HashSet::new();
        tips.retain(|tip| seen.insert(tip.clone()));
        let objects = match this {
            Thing::Store(_) => self.objects(),
            _ => Tips::new(),
        };
        Ok(OnlyHere {
            beside,
            tips,
            objects,
            ..OnlyHere::default()
        })
    }

    fn is_this(&self, store: &StoreAt) -> bool {
        is_same_place(&store.0, &self.at.0)
    }

    fn of_checkout(&self, at: &CheckoutAt) -> Result<Tips, VcsError> {
        let mut checkouts = self.holds.checkouts.iter();
        match checkouts.find(|checkout| is_same_place(&checkout.dir, &at.0)) {
            Some(checkout) => checkout
                .tips
                .clone()
                .map_err(|why| VcsError::unreadable(&at.0, why)),
            None => {
                let why = format!("{} has no record of it", self.at);
                Err(VcsError::unreadable(&at.0, why))
            }
        }
    }

    pub(super) fn of_ref(&self, at: &RefAt) -> Result<Tips, VcsError> {
        let refs = self.refs().into_iter();
        let tips: Tips = refs
            .filter(|(named, _, _)| is_same_ref(named, at))
            .map(|(_, held, commit)| (held, commit))
            .collect();
        let holds_nothing =
            matches!(at, RefAt::RestorePoint { name, .. } if self.holding_nothing().contains(name));
        match tips.is_empty() && !holds_nothing {
            true => {
                let why = format!("no commit is read at {}", Thing::Ref(at.clone()));
                Err(VcsError::unreadable(&self.at.0, why))
            }
            false => Ok(tips),
        }
    }

    /// The restore points that hold nothing: those a rebase left, which go with
    /// their branch, and those of generated files.
    fn holding_nothing(&self) -> HashSet<&BackupName> {
        let backups = self.holds.view.kept.backups.iter();
        backups
            .filter(|backup| {
                let marks = [RestorePointMark::Rebased, RestorePointMark::Generated];
                backup.mark.is_some_and(|mark| marks.contains(&mark))
            })
            .map(|backup| &backup.name)
            .collect()
    }

    /// Every ref a person's commits may hang on.
    pub(super) fn refs(&self) -> Vec<(RefAt, HeldAlone, CommitId)> {
        let view = &self.holds.view;
        let store = || self.at.clone();
        let held = |kind, name: &str| HeldAlone {
            kind,
            name: name.to_owned(),
        };
        let nothing_held = self.holding_nothing();
        let mut refs = Vec::new();
        for (name, facts) in &view.branches {
            let at = RefAt::Branch(BranchAt {
                store: store(),
                branch: name.clone(),
            });
            refs.push((at, held(HeldKind::Branch, name.as_str()), facts.tip.clone()));
        }
        for remote in &view.remotes {
            for (name, tip) in &remote.copies {
                let spelled = format!("{}/{name}", remote.handle);
                let at = RefAt::RemoteCopy(RemoteBranchAt {
                    store: store(),
                    remote: remote.handle.clone(),
                    branch: name.clone(),
                });
                refs.push((at, held(HeldKind::RemoteCopy, &spelled), tip.clone()));
            }
        }
        for backup in &view.kept.backups {
            if !nothing_held.contains(&backup.name) {
                let name = backup.name.clone();
                let what = held(HeldKind::Backup, name.as_str());
                let at = RefAt::RestorePoint {
                    store: store(),
                    name,
                    mark: backup.mark,
                };
                refs.push((at, what, backup.tip.id().clone()));
            }
        }
        for (spelled, other) in &view.others {
            let at = match other.kind {
                OtherKind::Tag => RefAt::Tag {
                    store: store(),
                    tag: RawRefName::new(&other.name),
                },
                _ => RefAt::Other {
                    store: store(),
                    spelled: spelled.clone(),
                },
            };
            let commits = match (&other.names, other.kind) {
                (Named::Commit(_), OtherKind::SetAsideEdits) => self.holds.set_aside.clone(),
                (Named::Commit(commit), _) => vec![commit.clone()],
                (Named::Object { .. }, _) => Vec::new(),
            };
            let what = held(other.kind.held(), &other.name);
            let each = commits.into_iter();
            refs.extend(each.map(|commit| (at.clone(), what.clone(), commit)));
        }
        refs
    }

    /// What its refs name that is no commit.
    pub(super) fn objects(&self) -> Tips {
        let others = self.holds.view.others.values();
        let named = others.filter_map(|other| {
            let (kind, name) = (other.kind.held(), other.name.clone());
            Some((HeldAlone { kind, name }, other.object.clone()?))
        });
        named.collect()
    }

    fn beyond_what_stays(
        &self,
        tips: Tips,
        this: &Thing,
        beside: &BTreeSet<Thing>,
    ) -> Result<Tips, VcsError> {
        let of = tips.iter().map(|(_, commit)| commit.clone()).collect();
        let lost = self.lost(of, this, beside)?;
        let mut tips = tips;
        tips.retain(|(_, commit)| lost.contains(commit));
        Ok(tips)
    }

    /// Every commit the ref or checkout `this` reaches and nothing that stays.
    pub(super) fn commits_only_here(
        &self,
        this: &Thing,
        beside: &BTreeSet<Thing>,
    ) -> Result<BTreeSet<CommitId>, VcsError> {
        let tips = match this {
            Thing::Ref(at) => self.of_ref(at)?,
            _ => self.only_here(this, beside)?.tips,
        };
        self.lost(
            tips.into_iter().map(|(_, commit)| commit).collect(),
            this,
            beside,
        )
    }

    /// What of `these` and the commits before them only `this` holds, once
    /// everything in `beside` is gone too.
    fn lost(
        &self,
        these: BTreeSet<CommitId>,
        this: &Thing,
        beside: &BTreeSet<Thing>,
    ) -> Result<BTreeSet<CommitId>, VcsError> {
        let going = || beside.iter().chain([this]);
        let all_goes =
            going().any(|thing| matches!(thing, Thing::Store(store) if self.is_this(store)));
        let ref_goes = |at: &RefAt| going().any(|thing| takes_the_ref(thing, at));
        let checkout_goes = |dir: &Path| {
            going().any(|thing| match thing {
                Thing::Checkout(gone)
                | Thing::Inside(gone)
                | Thing::Record(RecordAt::Checkout(gone)) => is_same_place(dir, &gone.0),
                _ => false,
            })
        };
        let refs = self.refs().into_iter();
        let mut stays: BTreeSet<CommitId> = refs
            .filter(|(at, _, _)| !ref_goes(at))
            .map(|(_, _, commit)| commit)
            .collect();
        for checkout in &self.holds.checkouts {
            if let (false, Ok(tips)) = (checkout_goes(&checkout.dir), &checkout.tips) {
                let of_one = |held: &HeldAlone| held.kind == HeldKind::OfOneCheckout;
                let tips = tips.iter().filter(|(held, _)| !of_one(held));
                stays.extend(tips.map(|(_, commit)| commit.clone()));
            }
        }
        if all_goes {
            stays.clear();
        }
        if these.is_empty() {
            return Ok(these);
        }
        self.beyond(these, stays)
    }

    pub(super) fn beyond(
        &self,
        these: BTreeSet<CommitId>,
        those: BTreeSet<CommitId>,
    ) -> Result<BTreeSet<CommitId>, VcsError> {
        let commits = self.store.history().commits(&Range {
            to: these.into_iter().collect(),
            excluding: those.into_iter().collect(),
            ..Range::default()
        })?;
        Ok(commits.into_iter().map(|commit| commit.id).collect())
    }

    /// Every commit a ref or a checkout of the store names, none held by what a remote was last seen to
    /// have: that is asked of the remotes.
    fn everything(&self) -> Result<Tips, VcsError> {
        let view = &self.holds.view;
        let nothing_held = self.holding_nothing();
        let holds_nothing = |held: &HeldAlone| {
            held.kind == HeldKind::Backup
                && nothing_held.iter().any(|name| name.as_str() == held.name)
        };
        let mut tips = Tips::new();
        for (held, named) in held_beyond(&self.store, view, RemotesHold::Nothing)?.refs {
            if let (Named::Commit(commit), false) = (named, holds_nothing(&held)) {
                tips.push((held, commit));
            }
        }
        let edits = HeldAlone {
            kind: HeldKind::SetAsideEdits,
            name: String::new(),
        };
        let set_aside = self.holds.set_aside.iter();
        tips.extend(set_aside.map(|commit| (edits.clone(), commit.clone())));
        let named: HashSet<CommitId> = tips.iter().map(|(_, commit)| commit.clone()).collect();
        for checkout in &self.holds.checkouts {
            let own = checkout
                .tips
                .clone()
                .map_err(|why| VcsError::unreadable(&checkout.dir, why))?;
            let is_named_already = |held: &HeldAlone, commit: &CommitId| {
                held.kind == HeldKind::CheckedOut && named.contains(commit)
            };
            tips.extend(
                own.into_iter()
                    .filter(|(held, at)| !is_named_already(held, at)),
            );
        }
        Ok(tips)
    }
}

/// Two restore points are the same by their name, whatever their mark.
pub(super) fn is_same_ref(ours: &RefAt, other: &RefAt) -> bool {
    is_same_place(&ours.store().0, &other.store().0)
        && match (ours, other) {
            (RefAt::RestorePoint { name, .. }, RefAt::RestorePoint { name: other, .. }) => {
                name == other
            }
            _ => ours.of_store(other.store()) == *other,
        }
}

/// Whether `at` is gone once `thing` is. A branch that goes at a remote takes
/// the copy of it here along.
pub(super) fn takes_the_ref(thing: &Thing, at: &RefAt) -> bool {
    match thing {
        Thing::Ref(gone) => is_same_ref(at, gone),
        Thing::RemoteBranch(gone) => is_same_ref(at, &RefAt::RemoteCopy(gone.clone())),
        _ => false,
    }
}

impl RefAt {
    pub(crate) fn store(&self) -> &StoreAt {
        match self {
            RefAt::Branch(at) => &at.store,
            RefAt::RemoteCopy(at) => &at.store,
            RefAt::Head { store, .. }
            | RefAt::Tag { store, .. }
            | RefAt::RestorePoint { store, .. }
            | RefAt::Other { store, .. } => store,
        }
    }

    /// The same ref, of `store`.
    pub(crate) fn in_store(mut self, store: StoreAt) -> Self {
        *match &mut self {
            RefAt::Branch(at) => &mut at.store,
            RefAt::RemoteCopy(at) => &mut at.store,
            RefAt::Head { store, .. }
            | RefAt::Tag { store, .. }
            | RefAt::RestorePoint { store, .. }
            | RefAt::Other { store, .. } => store,
        } = store;
        self
    }

    /// The branch it is, or is a copy of.
    pub(super) fn branch(&self) -> Option<&RawRefName> {
        match self {
            RefAt::Branch(at) => Some(&at.branch),
            RefAt::RemoteCopy(at) => Some(&at.branch),
            _ => None,
        }
    }

    /// The same ref, with the store spelled as `store` is.
    fn of_store(&self, store: &StoreAt) -> RefAt {
        let mut same = self.clone();
        match &mut same {
            RefAt::Branch(at) => at.store = store.clone(),
            RefAt::RemoteCopy(at) => at.store = store.clone(),
            RefAt::Head { store: at, .. }
            | RefAt::Tag { store: at, .. }
            | RefAt::RestorePoint { store: at, .. }
            | RefAt::Other { store: at, .. } => *at = store.clone(),
        }
        same
    }
}

pub(super) fn is_same_place(a: &Path, b: &Path) -> bool {
    CanonicalPath::of(a) == CanonicalPath::of(b)
}

#[cfg(test)]
mod tests {
    use super::super::facts::{Digest, Parts, Staged, Text, TextKind, Versions};
    use super::super::on_disk::*;
    use super::*;
    use crate::git::git_vcs;
    use crate::naming::ProjectName;
    use crate::op_state::{write_owner, OpId, OwnerRecord};
    use crate::vcs::{
        Conclude, DerivedContentPolicy, Integration, MergeOrder, Operation, RecordKey, StoppedKind,
    };
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn file(content: &str) -> Text {
        Text {
            kind: TextKind::File,
            digest: Digest::of(content.as_bytes()),
        }
    }

    fn compared(
        committed: Option<&str>,
        staged: Option<&str>,
        on_disk: Option<&str>,
        hidden: bool,
    ) -> PathTexts {
        PathTexts::Compared {
            hidden,
            versions: Parts::Whole(Versions {
                committed: committed.map(file),
                staged: staged.map_or(Staged::Nothing, |text| Staged::Text(file(text))),
                file: on_disk.map(file),
            }),
        }
    }

    #[test]
    fn reading_every_fact_leaves_each_file_as_it_was() {
        let weave = Weave::new();
        let feat = weave.feat();
        let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        for file in [feat.join("a"), weave.record().join("gitdir")] {
            let opened = std::fs::File::options().append(true).open(file).unwrap();
            opened.set_modified(past).unwrap();
        }
        write(&feat, "b", "edited\n");
        write(&feat, "new", "new\n");
        git(&feat, &["stash", "push", "-q"]);
        write(&feat, "b", "edited again\n");
        git(&feat, &["update-index", "--assume-unchanged", "b"]);
        write(&feat, "a", "a\n");
        let watcher = weave.root.path().join("watcher");
        crate::write_executable(&watcher, "#!/bin/sh\necho ran >> \"$0.log\"\n");
        git(
            &feat,
            &["config", "core.fsmonitor", watcher.to_str().unwrap()],
        );

        let before = everything_below(weave.root.path());
        weave.linked().unwrap();
        weave.texts().unwrap();
        weave.only_here(&weave.checkout()).unwrap();
        weave.only_here(&Thing::Store(weave.store())).unwrap();
        assert_eq!(everything_below(weave.root.path()), before);
    }

    #[test]
    fn each_path_that_differs_is_told_with_its_three_texts() {
        let weave = Weave::new();
        let feat = weave.feat();
        for path in [
            "edited",
            "staged",
            "both",
            "gone",
            "untracked-again",
            "same",
        ] {
            commit(&feat, path, "old\n");
        }
        commit(&feat, ".gitignore", "*.env\ntarget/\nbuild/\n");
        git(&feat, &["config", "status.showUntrackedFiles", "no"]);
        write(&feat, "edited", "mine\n");
        write(&feat, "staged", "next\n");
        write(&feat, "both", "next\n");
        git(&feat, &["add", "staged", "both"]);
        write(&feat, "both", "old\n");
        std::fs::remove_file(feat.join("gone")).unwrap();
        git(&feat, &["rm", "-q", "--cached", "untracked-again"]);
        write(&feat, "folder/new", "new\n");
        write(&feat, "folder/.env", "secret\n");
        write(&feat, "target/debug/x", "x\n");
        write(&feat, "build/x", "x\n");
        git(&feat, &["init", "-q", "inner"]);
        commit(&feat.join("inner"), "own", "own\n");

        let old = Some("old\n");
        let expected = [
            ("edited", compared(old, old, Some("mine\n"), false)),
            (
                "staged",
                compared(old, Some("next\n"), Some("next\n"), false),
            ),
            ("both", compared(old, Some("next\n"), old, false)),
            ("gone", compared(old, old, None, false)),
            ("untracked-again", compared(old, None, old, false)),
            ("folder/new", compared(None, None, Some("new\n"), false)),
            ("folder/.env", PathTexts::Ignored { tool_output: false }),
            ("target", PathTexts::Ignored { tool_output: true }),
            ("build", PathTexts::Ignored { tool_output: false }),
            (
                "inner",
                PathTexts::Repository {
                    in_a_files_place: false,
                },
            ),
        ];
        let expected = expected.map(|(path, texts)| (path.to_owned(), texts));
        assert_eq!(weave.differing(), BTreeMap::from(expected));
    }

    #[test]
    fn a_clone_where_git_tracks_a_file_is_a_clone_and_no_deletion() {
        let weave = Weave::new();
        let feat = weave.feat();
        std::fs::remove_file(feat.join("a")).unwrap();
        git(&feat, &["init", "-q", "a"]);
        commit(&feat.join("a"), "own", "own\n");
        git(&feat, &["init", "-q", "c"]);
        commit(&feat.join("c"), "own", "own\n");
        let repository = |in_a_files_place| PathTexts::Repository { in_a_files_place };
        let expected = [("a", repository(true)), ("c", repository(false))];
        let expected = expected.map(|(path, texts)| (path.to_owned(), texts));
        assert_eq!(weave.differing(), BTreeMap::from(expected.clone()));
        git(&feat, &["update-index", "--assume-unchanged", "a"]);
        assert_eq!(weave.differing(), BTreeMap::from(expected));
    }

    #[test]
    fn a_clone_jj_made_is_told_as_one_and_its_edits_by_itself() {
        let weave = Weave::new();
        let feat = weave.feat();
        commit(&feat, ".gitignore", "*.env\n");
        let nest = feat.join("deep/nest");
        write(&nest, ".jj/repo/store/git_target", "git");
        let store = nest.join(".jj/repo/store/git");
        let clone = ["clone", "-q", "--bare", ".", store.to_str().unwrap()];
        git(&feat, &clone);
        git(&store, &["update-ref", "refs/jj/keep/one", "HEAD"]);
        for file in ["a", ".gitignore"] {
            std::fs::copy(feat.join(file), nest.join(file)).unwrap();
        }
        write(&nest, "b", "typed\n");
        write(&nest, "own.env", "secret\n");
        let in_a_files_place = false;
        let told = PathTexts::Repository { in_a_files_place };
        let told = BTreeMap::from([("deep/nest".to_owned(), told)]);
        assert_eq!(weave.differing(), told);

        let (vcs, at) = (git_vcs(), CheckoutAt(nest.clone()));
        let state = checkout_state(vcs.as_ref(), &at, &weave.at_root(), &Belongs::Clone);
        let Stands::HomeOf { store: found } = state.unwrap().stands else {
            panic!("no clone stands there");
        };
        assert!(is_same_place(&found.0, &store), "{found}");
        let typed = compared(None, None, Some("typed\n"), false);
        let edits = texts_in(&nest).unwrap().all().unwrap().clone();
        assert_eq!(edits, BTreeMap::from([("b".into(), typed)]));
    }

    #[test]
    fn what_a_folder_holds_that_stands_where_git_tracks_a_file_is_told_beside_it() {
        let weave = Weave::new();
        let feat = weave.feat();
        commit(&feat, ".gitignore", "*.env\n");
        std::fs::remove_file(feat.join("a")).unwrap();
        write(&feat, "a/deep/mine", "mine\n");
        write(&feat, "a/.env", "secret\n");
        git(&feat, &["init", "-q", "a/inner"]);
        commit(&feat.join("a/inner"), "own", "own\n");
        let old = Some("a\n");
        let in_a_files_place = false;
        let expected = [
            ("a", compared(old, old, None, false)),
            ("a/deep/mine", compared(None, None, Some("mine\n"), false)),
            ("a/.env", PathTexts::Ignored { tool_output: false }),
            ("a/inner", PathTexts::Repository { in_a_files_place }),
        ];
        let expected = expected.map(|(path, texts)| (path.to_owned(), texts));
        assert_eq!(weave.differing(), BTreeMap::from(expected.clone()));
        git(&feat, &["update-index", "--assume-unchanged", "a"]);
        let mut expected = BTreeMap::from(expected);
        expected.insert("a".to_owned(), compared(old, old, None, true));
        assert_eq!(weave.differing(), expected);
    }

    #[test]
    fn a_path_git_is_told_not_to_look_at_is_told_only_where_it_differs() {
        let weave = Weave::new();
        let feat = weave.feat();
        for path in ["assumed", "skipped", "untouched", "removed", "outside"] {
            commit(&feat, path, "old\n");
        }
        git(
            &feat,
            &[
                "update-index",
                "--assume-unchanged",
                "assumed",
                "untouched",
                "removed",
            ],
        );
        git(
            &feat,
            &["update-index", "--skip-worktree", "skipped", "outside"],
        );
        write(&feat, "assumed", "mine\n");
        write(&feat, "skipped", "mine\n");
        std::fs::remove_file(feat.join("removed")).unwrap();
        std::fs::remove_file(feat.join("outside")).unwrap();

        let old = Some("old\n");
        let expected = [
            ("assumed", compared(old, old, Some("mine\n"), true)),
            ("skipped", compared(old, old, Some("mine\n"), true)),
            ("removed", compared(old, old, None, true)),
            ("outside", PathTexts::Sparse),
        ];
        let expected = expected.map(|(path, texts)| (path.to_owned(), texts));
        assert_eq!(weave.differing(), BTreeMap::from(expected));
    }

    #[test]
    fn a_folder_left_out_of_a_sparse_checkout_is_no_deletion() {
        let weave = Weave::new();
        let feat = weave.feat();
        commit(&feat, "in/x", "x\n");
        commit(&feat, "out/y", "y\n");
        git(&feat, &["sparse-checkout", "set", "in"]);
        assert!(!feat.join("out").exists());
        assert_eq!(weave.differing()["out/y"], PathTexts::Sparse);
        assert!(!weave.differing().contains_key("in/x"));

        let next = git(&feat, &["rev-parse", "HEAD:in/x"]);
        let staged = format!("100644,{next},out/y");
        git(&feat, &["update-index", "--cacheinfo", &staged]);
        git(&feat, &["update-index", "--skip-worktree", "out/y"]);
        let next = Some("x\n");
        let expected = compared(Some("y\n"), next, next, false);
        assert_eq!(weave.differing()["out/y"], expected);
    }

    #[test]
    fn line_ends_git_converts_are_no_difference_and_those_it_keeps_are_one() {
        let weave = Weave::new();
        let feat = weave.feat();
        commit(
            &feat,
            ".gitattributes",
            "kept -text\nconverted text\nstaged text\n",
        );
        for path in ["kept", "converted", "staged"] {
            commit(&feat, path, "one\ntwo\n");
        }
        write(&feat, "converted", "one\r\ntwo\r\n");
        write(&feat, "kept", "one\r\ntwo\r\n");
        write(&feat, "staged", "one\r\nthree\r\n");
        git(&feat, &["add", "staged"]);

        let mut differing = weave.differing();
        let mut versions = |path: &str| match differing.remove(path) {
            Some(PathTexts::Compared {
                versions: Parts::Whole(versions),
                ..
            }) => versions,
            other => panic!("{path}: {other:?}"),
        };
        let kept = versions("kept");
        assert_ne!(kept.file, kept.committed);
        let staged = versions("staged");
        assert_eq!(staged.file.map(Staged::Text), Some(staged.staged));
        assert!(!differing.contains_key("converted"), "{differing:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_link_and_a_programs_bit_are_part_of_the_text() {
        use std::os::unix::fs::PermissionsExt;
        let weave = Weave::new();
        let feat = weave.feat();
        std::fs::set_permissions(feat.join("a"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::remove_file(feat.join("b")).unwrap();
        std::os::unix::fs::symlink("a", feat.join("b")).unwrap();
        git(&feat, &["update-index", "--assume-unchanged", "b"]);

        let differing = weave.differing();
        let on_disk = |path: &str| match &differing[path] {
            PathTexts::Compared {
                versions: Parts::Whole(versions),
                ..
            } => versions.file.clone().unwrap(),
            other => panic!("{path}: {other:?}"),
        };
        assert_eq!(on_disk("a").kind, TextKind::Program);
        assert_eq!(on_disk("a").digest, Digest::of(b"a\n"));
        assert_eq!(on_disk("b").kind, TextKind::Link);
        assert_eq!(on_disk("b").digest, Digest::of(b"a"));
    }

    #[test]
    fn a_submodule_at_another_commit_differs_whatever_its_settings_hide() {
        let weave = Weave::new();
        let feat = weave.feat();
        let from = weave.clone_dir();
        let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
        git(
            &feat,
            &[&add[..], &[from.to_str().unwrap(), "sub"]].concat(),
        );
        git(&feat, &["commit", "-q", "-m", "sub"]);
        git(&feat, &["config", "submodule.sub.ignore", "all"]);
        write(&feat.join("sub"), "a", "its own edit\n");
        assert!(weave.differing().is_empty());

        let moved = commit(&feat.join("sub"), "c", "c\n");
        let PathTexts::Compared {
            versions: Parts::Whole(versions),
            ..
        } = &weave.differing()["sub"]
        else {
            panic!("a submodule is compared");
        };
        let file = versions.file.as_ref().unwrap();
        assert_eq!(file.kind, TextKind::Submodule);
        assert_eq!(file.digest, Digest::recorded(moved.as_str()));
        assert_ne!(versions.committed.as_ref(), Some(file));
    }

    #[test]
    fn both_sides_of_a_conflict_are_unsettled() {
        let weave = Weave::new();
        let feat = weave.feat();
        commit(&weave.clone_dir(), "a", "theirs\n");
        commit(&feat, "a", "ours\n");
        assert!(!try_git(&feat, &["merge", "-q", "main"]).status.success());
        let PathTexts::Compared {
            versions: Parts::Whole(versions),
            ..
        } = &weave.differing()["a"]
        else {
            panic!("a conflicted path is compared");
        };
        assert_eq!(versions.staged, Staged::Unsettled);
        assert_eq!(versions.committed, Some(file("ours\n")));
    }

    #[test]
    fn a_broken_index_a_missing_folder_and_a_store_gone_are_no_empty_list_of_texts() {
        let weave = Weave::new();
        std::fs::write(weave.record().join("index"), "broken").unwrap();
        weave.texts().unwrap_err();
        std::fs::remove_file(weave.record().join("index")).unwrap();
        git(&weave.feat(), &["reset", "-q"]);
        weave.texts().unwrap();
        std::fs::rename(weave.clone_dir(), weave.root.path().join("elsewhere")).unwrap();
        weave.texts().unwrap_err();
        std::fs::remove_dir_all(weave.feat()).unwrap();
        weave.texts().unwrap_err();
    }

    #[test]
    fn a_repository_that_is_none_does_not_answer_with_the_one_around_it() {
        let weave = Weave::new();
        let inner = weave.clone_dir().join("inner");
        std::fs::create_dir_all(inner.join(".git")).unwrap();
        texts_in(&inner).unwrap_err();
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_nobody_may_open_leaves_no_answer_for_the_whole_checkout() {
        let weave = Weave::new();
        write(&weave.feat(), "secret/x", "x\n");
        let _closed = Closed::new(weave.feat().join("secret"));
        weave.texts().unwrap_err();
    }

    #[cfg(unix)]
    #[test]
    fn a_file_nobody_may_open_is_unread_by_itself() {
        let weave = Weave::new();
        write(&weave.feat(), "secret", "x\n");
        write(&weave.feat(), "new", "new\n");
        let _closed = Closed::new(weave.feat().join("secret"));
        let differing = weave.differing();
        assert!(matches!(differing["secret"], PathTexts::CouldNotRead(_)));
        assert_eq!(differing["new"], compared(None, None, Some("new\n"), false));
    }

    #[test]
    fn what_git_says_beside_a_whole_answer_leaves_no_path_unread() {
        let weave = Weave::new();
        let feat = weave.feat();
        let of_an_attribute = "a !text=1\n!b text\n";
        write(&feat, ".gitattributes", of_an_attribute);
        write(&feat, "a", "mine\n");
        let graft = git(&feat, &["rev-parse", "HEAD"]);
        write(&weave.store().0, "info/grafts", &graft);
        git(&feat, &["config", "--global", "trace2.normalTarget", "2"]);
        git(&feat, &["config", "--global", "core.safecrlf", "warn"]);

        let said = try_git(&feat, &["status"]).stderr;
        assert!(!said.is_empty());
        let old = Some("a\n");
        let expected = [
            ("a", compared(old, old, Some("mine\n"), false)),
            (
                ".gitattributes",
                compared(None, None, Some(of_an_attribute), false),
            ),
        ];
        let expected = expected.map(|(path, texts)| (path.to_owned(), texts));
        assert_eq!(weave.differing(), BTreeMap::from(expected));
        weave.linked().unwrap();
        weave.only_here(&Thing::Store(weave.store())).unwrap();
        weave.only_here(&weave.checkout()).unwrap();
    }

    #[test]
    fn a_missing_filter_leaves_only_the_files_it_is_for_unread() {
        let weave = Weave::new();
        let feat = weave.feat();
        for path in ["d.large", "e", "f.large"] {
            commit(&feat, path, "old\n");
        }
        for path in ["d.large", "e", "f.large"] {
            write(&feat, path, "mine\n");
        }
        write(
            &weave.store().0,
            "info/attributes",
            "*.large filter=large\n",
        );
        let config = |key, value| git(&feat, &["config", key, value]);
        config("filter.large.clean", "no-such-program-here");
        let old = Some("old\n");
        let expected = compared(old, old, Some("mine\n"), false);
        let differing = weave.differing();
        assert_eq!(differing["d.large"], expected);
        assert_eq!(differing["e"], expected);

        config("filter.large.required", "true");
        let differing = weave.differing();
        assert!(matches!(differing["d.large"], PathTexts::CouldNotRead(_)));
        assert!(matches!(differing["f.large"], PathTexts::CouldNotRead(_)));
        assert_eq!(differing["e"], expected);
    }

    #[test]
    fn a_text_the_store_lacks_is_unread_and_no_remote_is_asked_for_it() {
        let weave = Weave::new();
        let id = git(&weave.feat(), &["rev-parse", "HEAD:a"]);
        write(&weave.feat(), "a", "mine\n");
        let object = weave
            .store()
            .0
            .join("objects")
            .join(&id[..2])
            .join(&id[2..]);
        let lender = weave.root.path().join("lender");
        let clone = ["clone", "-q", "--no-local", "clone"];
        git(
            weave.root.path(),
            &[&clone[..], &[lender.to_str().unwrap()]].concat(),
        );
        git(
            &lender,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        );
        std::fs::remove_file(object).unwrap();
        let differing = weave.differing();
        assert!(matches!(differing["a"], PathTexts::CouldNotRead(_)));

        let config = |key, value| git(&weave.clone_dir(), &["config", key, value]);
        config("remote.lender.url", lender.to_str().unwrap());
        config("remote.lender.promisor", "true");
        config("remote.lender.partialCloneFilter", "blob:none");
        config("core.repositoryFormatVersion", "1");
        config("extensions.partialClone", "lender");

        let before = everything_below(weave.root.path());
        if let Ok(texts) = weave.texts() {
            let differing = texts.all().unwrap();
            assert!(matches!(differing[&"a".into()], PathTexts::CouldNotRead(_)));
        }
        assert_eq!(everything_below(weave.root.path()), before);
        assert_eq!(git(&weave.feat(), &["cat-file", "blob", &id]), "a");
    }

    #[test]
    fn a_checkout_says_its_store_its_branch_and_its_lock() {
        let weave = Weave::new();
        let state = weave.linked().unwrap();
        let store = weave.store();
        assert_eq!(
            state.stands,
            Stands::Linked {
                store: store.clone()
            }
        );
        assert_eq!(state.on, Some(RawRefName::new("feat")));
        assert_eq!((state.locked, state.stopped), (None, None));
        assert!(!state.used_by_another_process);

        let feat = weave.feat();
        let lock = ["worktree", "lock", "--reason", "on a stick"];
        git(
            &weave.clone_dir(),
            &[&lock[..], &[feat.to_str().unwrap()]].concat(),
        );
        std::fs::write(weave.record().join("index.lock"), "").unwrap();
        let state = weave.linked().unwrap();
        assert_eq!(state.locked.as_deref(), Some("on a stick"));
        assert!(state.used_by_another_process);

        let clone = CheckoutAt(weave.clone_dir());
        let state = checkout_state(
            git_vcs().as_ref(),
            &clone,
            &weave.at_root(),
            &Belongs::Clone,
        )
        .unwrap();
        assert_eq!(state.stands, Stands::HomeOf { store });
    }

    #[test]
    fn a_clone_and_a_link_and_a_bare_folder_in_a_checkouts_place_are_told_apart() {
        let weave = Weave::new();
        let feat = weave.feat();
        std::fs::remove_file(feat.join(".git")).unwrap();
        assert_eq!(weave.linked().unwrap().stands, Stands::NoRepository);

        git(&feat, &["init", "-q"]);
        let store = StoreAt(feat.join(".git"));
        assert_eq!(
            weave.linked().unwrap().stands,
            Stands::CloneInstead { store }
        );

        std::fs::rename(&feat, weave.root.path().join("away")).unwrap();
        let target = Path::new("away");
        crate::symlink::create(target, &feat, crate::symlink::LinkTarget::Directory).unwrap();
        let to = PathBuf::from("away");
        assert_eq!(weave.linked().unwrap().stands, Stands::Link { to });
    }

    #[test]
    fn a_checkout_of_another_clone_is_told_from_the_weaves_own() {
        let weave = Weave::new();
        let from = weave.clone_dir();
        let other = weave.root.path().join("other");
        let paths = [from.to_str().unwrap(), other.to_str().unwrap()];
        git(weave.root.path(), &[&["clone", "-q"][..], &paths].concat());
        let place = weave.root.path().join("place");
        let add = ["worktree", "add", "-q", "-b", "mine"];
        git(&other, &[&add[..], &[place.to_str().unwrap()]].concat());
        let lost = commit(&place, "c", "lost\n");
        git(&place, &["switch", "-q", "--detach"]);
        git(&other, &["branch", "-q", "-D", "mine"]);

        let state = |of: StoreAt| {
            let at = CheckoutAt(place.clone());
            let belongs = Belongs::LinkedTo(of);
            checkout_state(git_vcs().as_ref(), &at, &weave.at_root(), &belongs).unwrap()
        };
        let store = StoreAt(other.join(".git"));
        let stands = Stands::LinkedElsewhere {
            store: store.clone(),
        };
        assert_eq!(state(weave.store()).stands, stands);
        let spelled_otherwise = StoreAt(other.join("..").join("other").join(".git"));
        assert_eq!(
            state(spelled_otherwise).stands,
            Stands::Linked {
                store: store.clone()
            }
        );
        let this = Thing::Checkout(CheckoutAt(place.clone()));
        let holders = Holders::read(git_vcs().as_ref(), &store).unwrap();
        let only = holders.only_here(&this, &BTreeSet::new()).unwrap();
        assert_eq!(commits(only), [lost]);
    }

    #[test]
    fn a_missing_folder_is_told_with_what_its_record_says() {
        let weave = Weave::new();
        let feat = weave.feat();
        commit(&weave.clone_dir(), "a", "theirs\n");
        commit(&feat, "a", "ours\n");
        assert!(!try_git(&feat, &["rebase", "-q", "main"]).status.success());
        git(
            &weave.clone_dir(),
            &["worktree", "lock", feat.to_str().unwrap()],
        );
        std::fs::remove_dir_all(&feat).unwrap();

        let state = weave.linked().unwrap();
        let its_root_too = false;
        assert_eq!(state.stands, Stands::Missing { its_root_too });
        assert_eq!(state.locked.as_deref(), Some(""));
        let stopped = state.stopped.unwrap();
        assert_eq!(stopped.operation, StoppedKind::Replay);
        assert_eq!(stopped.branches_held, [RawRefName::new("feat")]);
        assert_eq!(state.on, None);

        let belongs = Belongs::LinkedTo(weave.store());
        let root = RootAt(weave.root.path().join("deleted"));
        let state = checkout_state(git_vcs().as_ref(), &CheckoutAt(feat), &root, &belongs);
        let its_root_too = true;
        assert_eq!(state.unwrap().stands, Stands::Missing { its_root_too });
    }

    /// Stop `feat` over `main` in what `op` takes in, as a verb of rwv's does.
    fn stopped_by(weave: &Weave, op: &OpId, how: Operation) -> CommitId {
        let vcs = git_vcs();
        let checkout = vcs.open(&weave.feat()).unwrap();
        let seen = checkout.view().unwrap();
        let main = CommitId::parse(&git(&weave.clone_dir(), &["rev-parse", "main"])).unwrap();
        let from = git(&weave.feat(), &["merge-base", "main", "feat"]);
        let key = RecordKey::Op {
            op: op.clone(),
            n: 1,
        };
        let derived = DerivedContentPolicy::keep_target_side();
        let how = match how {
            Operation::Replay => Integration::Replay {
                onto: main.clone(),
                from: CommitId::parse(&from).unwrap(),
                derived,
                key,
            },
            _ => Integration::Merge {
                with: main.clone(),
                order: MergeOrder::HeadFirst,
                message: "merge".to_owned(),
                notes: Vec::new(),
                derived,
                conclude: Conclude::ByVcs,
                key,
            },
        };
        let _ = checkout.integrate(&seen, how);
        main
    }

    #[test]
    fn a_stop_is_rwvs_where_its_own_record_still_names_it() {
        let started_by = |weave: &Weave| weave.linked().unwrap().stopped.unwrap().started_by;
        let with_it_all_gone = |weave: &Weave| {
            let (feat, away) = (weave.feat(), weave.root.path().join("away"));
            std::fs::rename(&feat, &away).unwrap();
            let belongs = Belongs::LinkedTo(weave.store());
            let root = RootAt(weave.root.path().join("deleted"));
            let at = CheckoutAt(feat.clone());
            let state = checkout_state(git_vcs().as_ref(), &at, &root, &belongs);
            std::fs::rename(&away, &feat).unwrap();
            state.unwrap().stopped.unwrap().started_by
        };
        for (how, kind) in [
            (Operation::Replay, StoppedKind::Replay),
            (Operation::Merge, StoppedKind::Merge),
        ] {
            let weave = Weave::new();
            let root = weave.at_root().0;
            commit(&weave.clone_dir(), "a", "theirs\n");
            commit(&weave.feat(), "a", "ours\n");
            let op = OpId::new_now();
            let main = stopped_by(&weave, &op, how);
            assert_eq!(weave.linked().unwrap().stopped.unwrap().operation, kind);
            assert_eq!(started_by(&weave), StartedBy::ThePerson, "no record stands");

            let project = ProjectName::new("app").unwrap();
            let record = |op: &OpId| {
                OwnerRecord::new_sync(op, None, project.clone(), &weave.clone_dir(), &root)
            };
            write_owner(&root, &record(&op)).unwrap();
            assert_eq!(started_by(&weave), StartedBy::Rwv);
            assert_eq!(with_it_all_gone(&weave), StartedBy::Rwv);
            OwnerRecord::path_in(&root).publish(b"{").unwrap();
            weave.linked().unwrap_err();
            let mut later = OpId::new_now();
            while later == op {
                later = OpId::new_now();
            }
            write_owner(&root, &record(&later)).unwrap();
            assert_eq!(started_by(&weave), StartedBy::ThePerson, "another's record");
            write_owner(&root, &record(&op)).unwrap();

            let word = if kind == StoppedKind::Replay {
                "rebase"
            } else {
                "merge"
            };
            git(&weave.feat(), &[word, "--abort"]);
            commit(&weave.feat(), "b", "ours too\n");
            let begun = try_git(&weave.feat(), &[word, main.as_str()]);
            assert!(!begun.status.success());
            assert_eq!(weave.linked().unwrap().stopped.unwrap().operation, kind);
            assert_eq!(started_by(&weave), StartedBy::ThePerson, "begun after it");
            assert_eq!(with_it_all_gone(&weave), StartedBy::ThePerson);
        }
    }

    #[test]
    fn a_stopped_rebase_holds_each_branch_it_takes_along() {
        let weave = Weave::new();
        let feat = weave.feat();
        commit(&weave.clone_dir(), "a", "theirs\n");
        commit(&feat, "c", "c\n");
        git(&feat, &["branch", "lower"]);
        commit(&feat, "a", "ours\n");
        let rebase = ["rebase", "-q", "--update-refs", "main"];
        assert!(!try_git(&feat, &rebase).status.success());
        let held = weave.linked().unwrap().stopped.unwrap().branches_held;
        assert_eq!(held, ["feat", "lower"].map(RawRefName::new));
    }

    #[test]
    fn a_store_gone_and_a_record_gone_are_two_answers() {
        let weave = Weave::new();
        let away = weave.root.path().join("elsewhere");
        std::fs::rename(weave.clone_dir(), &away).unwrap();
        let store = weave.store();
        assert_eq!(weave.linked().unwrap().stands, Stands::StoreGone { store });
        std::fs::rename(&away, weave.clone_dir()).unwrap();
        std::fs::remove_dir_all(weave.record()).unwrap();
        weave.linked().unwrap_err();
    }

    #[test]
    fn a_copied_checkout_does_not_answer_with_the_record_of_the_first() {
        let weave = Weave::new();
        let copy = weave.root.path().join("copy");
        std::fs::create_dir(&copy).unwrap();
        std::fs::copy(weave.feat().join(".git"), copy.join(".git")).unwrap();
        let belongs = Belongs::LinkedTo(weave.store());
        let of_copy = checkout_state(
            git_vcs().as_ref(),
            &CheckoutAt(copy),
            &weave.at_root(),
            &belongs,
        );
        of_copy.unwrap_err();
        weave.linked().unwrap();
    }

    #[test]
    fn a_state_that_does_not_read_is_no_state_at_all() {
        for broken in ["HEAD", "commondir", "gitdir"] {
            let weave = Weave::new();
            std::fs::write(weave.record().join(broken), "").unwrap();
            assert!(weave.linked().is_err(), "{broken}");
        }
        let weave = Weave::new();
        std::fs::write(weave.feat().join(".git"), "").unwrap();
        weave.linked().unwrap_err();
        std::fs::remove_dir_all(weave.feat()).unwrap();
        std::fs::write(weave.record().join("gitdir"), "").unwrap();
        weave.linked().unwrap_err();
    }

    #[cfg(unix)]
    #[test]
    fn a_checkout_or_its_record_nobody_may_open_is_not_missing() {
        let weave = Weave::new();
        let rebase = weave.record().join("rebase-merge/head-name");
        write(
            &weave.record(),
            "rebase-merge/head-name",
            "refs/heads/feat\n",
        );
        for closed in [weave.feat(), weave.record(), rebase] {
            let _closed = Closed::new(closed);
            weave.linked().unwrap_err();
        }
        std::fs::remove_dir_all(weave.feat()).unwrap();
        let _closed = Closed::new(weave.store().0.join("worktrees"));
        weave.linked().unwrap_err();
    }

    #[test]
    fn a_commit_on_no_branch_is_only_here_until_something_else_reaches_it() {
        let weave = Weave::new();
        let this = weave.checkout();
        assert!(weave.only_here(&this).unwrap().tips.is_empty());
        let lost = weave.detached("lost");
        let only = weave.only_here(&this).unwrap();
        assert_eq!(only.tips[0].0.kind, HeldKind::CheckedOut);
        assert_eq!(commits(only), std::slice::from_ref(&lost));

        let holders = [
            "refs/heads/kept",
            "refs/tags/kept",
            "refs/remotes/origin/kept",
            "refs/notes/kept",
            "refs/rwv/backup/kept/0123",
        ];
        for name in holders {
            git(&weave.clone_dir(), &["update-ref", name, lost.as_str()]);
            let only = weave.only_here(&this).unwrap();
            assert!(only.tips.is_empty(), "{name} holds it: {only:?}");
            git(&weave.clone_dir(), &["update-ref", "-d", name]);
        }
        let other = weave.root.path().join("other");
        let add = ["worktree", "add", "-q", "--detach", other.to_str().unwrap()];
        git(&weave.clone_dir(), &[&add[..], &[lost.as_str()]].concat());
        assert!(weave.only_here(&this).unwrap().tips.is_empty());
        git(&other, &["switch", "-q", "--detach", "main"]);
        for name in [
            "refs/bisect/bad",
            "refs/rwv/backup/feat/rebased-0123",
            "refs/rwv/backup/feat/generated-0123",
        ] {
            git(&weave.clone_dir(), &["update-ref", name, lost.as_str()]);
            let only = weave.only_here(&this).unwrap();
            assert_eq!(commits(only), std::slice::from_ref(&lost), "{name}");
            git(&weave.clone_dir(), &["update-ref", "-d", name]);
        }
    }

    #[test]
    fn what_goes_beside_it_holds_nothing_for_it() {
        let weave = Weave::new();
        let lost = weave.detached("lost");
        git(&weave.feat(), &["branch", "beside"]);
        let this = weave.checkout();
        assert!(weave.only_here(&this).unwrap().tips.is_empty());

        let beside = Thing::Ref(weave.branch("beside"));
        let both = [beside.clone(), this.clone()];
        let only = weave.only_here_beside(&this, &both).unwrap();
        assert_eq!(only.beside, BTreeSet::from([beside.clone()]));
        assert_eq!(commits(only), std::slice::from_ref(&lost));
        let only = weave.only_here_beside(&beside, &both).unwrap();
        assert_eq!(commits(only), std::slice::from_ref(&lost));

        let store = [Thing::Store(weave.store())];
        let only = weave.only_here_beside(&this, &store).unwrap();
        assert_eq!(commits(only), [lost]);
    }

    #[test]
    fn a_checkout_whose_place_a_link_takes_is_on_its_own_branch_and_not_on_that_of_the_other() {
        let weave = Weave::new();
        let other = weave.root.path().join("other");
        let add = ["worktree", "add", "-q", "-b", "other", "../other"];
        git(&weave.clone_dir(), &add);
        std::fs::rename(weave.feat(), weave.root.path().join("moved")).unwrap();
        crate::symlink::create(&other, &weave.feat(), crate::symlink::LinkTarget::Directory)
            .unwrap();
        let holders = Holders::read(git_vcs().as_ref(), &weave.store()).unwrap();
        let on = |branch: &str| holders.checkouts_on(&RawRefName::new(branch)).unwrap();
        assert_eq!(on("feat"), [CheckoutAt(weave.feat())]);
        assert_eq!(on("other"), [CheckoutAt(other)]);
    }

    #[test]
    fn what_came_since_the_store_was_seen_is_told_of_its_checkouts() {
        let weave = Weave::new();
        let (vcs, store) = (git_vcs(), weave.store());
        let seen = vcs.open_store(&store.0).unwrap().view().unwrap();
        let lost = weave.detached("lost");
        let holders = Holders::as_seen(vcs.as_ref(), &store, seen.clone()).unwrap();
        let only = holders.only_here(&weave.checkout(), &BTreeSet::new());
        assert_eq!(commits(only.unwrap()), [lost]);

        let later = weave.root.path().join("later");
        let add = ["worktree", "add", "-q", "-b", "later", "../later"];
        git(&weave.clone_dir(), &add);
        let holders = Holders::as_seen(vcs.as_ref(), &store, seen).unwrap();
        let on_it = holders.checkouts_on(&RawRefName::new("later")).unwrap();
        assert_eq!(on_it, [CheckoutAt(later)]);
    }

    #[test]
    fn a_checkouts_own_refs_and_the_edits_a_rebase_put_aside_are_only_here() {
        let weave = Weave::new();
        let feat = weave.feat();
        commit(&weave.clone_dir(), "a", "theirs\n");
        commit(&feat, "a", "ours\n");
        let own = git(&feat, &["commit-tree", "-m", "own", "HEAD^{tree}"]);
        git(&feat, &["update-ref", "refs/worktree/own", &own]);
        write(&feat, "b", "edited\n");
        let rebase = ["rebase", "-q", "--autostash", "main"];
        assert!(!try_git(&feat, &rebase).status.success());

        let only = weave.only_here(&weave.checkout()).unwrap();
        let kinds: Vec<HeldKind> = only.tips.iter().map(|(held, _)| held.kind).collect();
        assert_eq!(kinds, [HeldKind::SetAsideEdits, HeldKind::OfOneCheckout]);
        assert_eq!(only.tips[1].1.as_str(), own);
    }

    #[test]
    fn the_record_of_a_missing_folder_holds_what_its_checkout_held() {
        let weave = Weave::new();
        let lost = weave.detached("lost");
        std::fs::remove_dir_all(weave.feat()).unwrap();
        let record = Thing::Record(RecordAt::Checkout(CheckoutAt(weave.feat())));
        assert_eq!(commits(weave.only_here(&record).unwrap()), [lost]);
    }

    #[test]
    fn a_store_holds_every_ref_and_every_entry_of_what_was_set_aside() {
        let weave = Weave::new();
        let clone = weave.clone_dir();
        let feat = weave.feat();
        for edit in ["first\n", "second\n"] {
            write(&clone, "a", edit);
            git(&clone, &["stash", "push", "-q"]);
        }
        let entry = |n: &str| CommitId::parse(&git(&clone, &["rev-parse", n])).unwrap();
        let on_feat = commit(&feat, "c", "on feat\n");
        git(&feat, &["update-ref", "refs/remotes/origin/feat", "HEAD"]);
        git(
            &clone,
            &["remote", "add", "origin", "https://example.invalid/x"],
        );
        let mut expected = vec![
            entry("stash@{0}"),
            entry("stash@{1}"),
            on_feat,
            entry("main"),
        ];
        expected.sort();
        let only = weave.only_here(&Thing::Store(weave.store())).unwrap();
        assert!(only
            .tips
            .iter()
            .all(|(held, _)| held.kind != HeldKind::RemoteCopy));
        assert_eq!(commits(only), expected);
    }

    #[test]
    fn a_ref_that_does_not_read_is_no_ref_missing_from_the_list() {
        let weave = Weave::new();
        let broken = weave.store().0.join("refs/heads/broken");
        std::fs::write(&broken, "nothing\n").unwrap();
        weave.only_here(&Thing::Store(weave.store())).unwrap_err();
        std::fs::remove_file(&broken).unwrap();
        weave.only_here(&Thing::Store(weave.store())).unwrap();
        let gone = Thing::Ref(weave.branch("never-was"));
        weave.only_here(&gone).unwrap_err();
    }

    #[cfg(unix)]
    #[test]
    fn a_part_of_the_store_nobody_may_open_is_not_empty() {
        let weave = Weave::new();
        write(&weave.clone_dir(), "a", "edited\n");
        git(&weave.clone_dir(), &["stash", "push", "-q"]);
        git(&weave.clone_dir(), &["branch", "team/one"]);
        for closed in [
            "refs/heads/team",
            "refs/heads/team/one",
            "logs/refs/stash",
            "worktrees",
        ] {
            let _closed = Closed::new(weave.store().0.join(closed));
            for this in [Thing::Store(weave.store()), weave.checkout()] {
                let read = weave.only_here(&this);
                assert!(read.is_err(), "{closed}: {read:?}");
            }
        }
    }

    #[test]
    fn a_checkout_whose_record_is_broken_leaves_the_store_unread_and_its_neighbours_told() {
        let weave = Weave::new();
        let other = weave.root.path().join("other");
        git(
            &weave.clone_dir(),
            &["worktree", "add", "-q", other.to_str().unwrap()],
        );
        std::fs::write(weave.store().0.join("worktrees/other/HEAD"), "").unwrap();
        weave.only_here(&weave.checkout()).unwrap();
        weave
            .only_here(&Thing::Checkout(CheckoutAt(other)))
            .unwrap_err();
        weave.only_here(&Thing::Store(weave.store())).unwrap_err();
    }
}
