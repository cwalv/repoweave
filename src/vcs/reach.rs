//! Which refs reach a commit: each question a [`Range`] whose `excluding` a
//! [`StoreView`] fills, asked of a store's [`History`](super::History).

use super::{
    CommitId, CommitInfo, CommitSummary, HeldAlone, HeldKind, ListedBackup, Named, OtherKind,
    Range, RawRefName, RemoteHandle, RemoteTracking, RestorePointMark, SavepointEntry, Store,
    StoreView, VcsError,
};
use std::collections::{BTreeSet, HashMap, HashSet};

impl StoreView {
    /// The tip of every remote's copy of every branch, as last fetched.
    pub fn remote_tips(&self) -> Vec<CommitId> {
        self.remotes
            .iter()
            .flat_map(|remote| remote.copies.values().cloned())
            .collect()
    }

    /// The tips of remote branches a fetch found rewritten, each kept as a
    /// restore point.
    pub fn superseded_tips(&self) -> Vec<CommitId> {
        self.kept
            .backups
            .iter()
            .filter(|b| b.mark == Some(RestorePointMark::Superseded))
            .map(|b| b.tip.id().clone())
            .collect()
    }

    /// The commits `tip` reaches that no remote's copy of a branch and no
    /// superseded tip reaches: what is not yet pushed.
    pub fn unpushed(&self, tip: &CommitId) -> Range {
        Range {
            to: vec![tip.clone()],
            excluding: self
                .remote_tips()
                .into_iter()
                .chain(self.superseded_tips())
                .collect(),
            ..Range::default()
        }
    }

    /// [`StoreView::unpushed`], less what `base` reaches.
    pub fn unpushed_beyond(&self, tip: &CommitId, base: &CommitId) -> Range {
        let mut range = self.unpushed(tip);
        range.excluding.push(base.clone());
        range
    }

    /// The commits `tip` reaches that no local branch reaches, nor, where
    /// they count, any remote's copy of one.
    pub fn reached_by_no_branch(&self, tip: &CommitId, remote_tracking: RemoteTracking) -> Range {
        let mut excluding: Vec<CommitId> = self.branches.values().map(|b| b.tip.clone()).collect();
        if remote_tracking == RemoteTracking::Counted {
            excluding.extend(self.remote_tips());
        }
        Range {
            to: vec![tip.clone()],
            excluding,
            ..Range::default()
        }
    }

    /// The commits `tip` reaches that neither `onto`, nor any branch other
    /// than `leaving`, nor any remote's copy of one, nor any restore point reaches:
    /// what leaving `leaving` for `onto` would leave on no other ref.
    pub fn stray(
        &self,
        tip: &CommitId,
        leaving: Option<&RawRefName>,
        onto: Option<&CommitId>,
    ) -> Range {
        let branches = self
            .branches
            .iter()
            .filter(|(name, _)| Some(*name) != leaving)
            .map(|(_, facts)| facts.tip.clone());
        let backups = self.kept.backups.iter().map(|b| b.tip.id().clone());
        Range {
            to: vec![tip.clone()],
            excluding: branches
                .chain(self.remote_tips())
                .chain(backups)
                .chain(onto.cloned())
                .collect(),
            ..Range::default()
        }
    }

    /// The commits a push of `tip` publishes: those `pushed` lacks, or, where
    /// there is no `pushed`, those no remote's copy of a branch reaches.
    pub fn published_by(&self, tip: &CommitId, pushed: Option<&CommitId>) -> Range {
        Range {
            to: vec![tip.clone()],
            excluding: match pushed {
                Some(pushed) => vec![pushed.clone()],
                None => self.remote_tips(),
            },
            ..Range::default()
        }
    }

    /// The commits `tip` reaches that no copy of a branch on `remote`
    /// reaches; `None` where `remote` holds no branch, so none reaches it.
    pub fn beyond_remote(&self, tip: &CommitId, remote: &RemoteHandle) -> Option<Range> {
        let copies: Vec<CommitId> = self.remote(remote)?.copies.values().cloned().collect();
        (!copies.is_empty()).then(|| Range {
            to: vec![tip.clone()],
            excluding: copies,
            ..Range::default()
        })
    }

    /// Every ref, and every checkout on no branch, with what it names.
    pub(super) fn every_ref(&self) -> Vec<(HeldAlone, Named)> {
        let held = |kind, name: &str| HeldAlone {
            kind,
            name: name.to_owned(),
        };
        let mut refs = Vec::new();
        for (name, facts) in &self.branches {
            refs.push((
                held(HeldKind::Branch, name.as_str()),
                Named::Commit(facts.tip.clone()),
            ));
        }
        for remote in &self.remotes {
            for (name, tip) in &remote.copies {
                refs.push((
                    held(HeldKind::RemoteCopy, &format!("{}/{name}", remote.handle)),
                    Named::Commit(tip.clone()),
                ));
            }
        }
        for backup in &self.kept.backups {
            refs.push((
                held(HeldKind::Backup, backup.name.as_str()),
                Named::Commit(backup.tip.id().clone()),
            ));
        }
        for (key, entries) in &self.kept.savepoints {
            for entry in entries {
                let tip = match entry {
                    SavepointEntry::Checkout { tip, .. } | SavepointEntry::Branch { tip, .. } => {
                        tip
                    }
                };
                refs.push((
                    held(HeldKind::Savepoint, &key.to_string()),
                    Named::Commit(tip.clone()),
                ));
            }
        }
        for unclaimed in &self.kept.unclaimed {
            if let Some(tip) = &unclaimed.tip {
                refs.push((
                    held(HeldKind::Unclaimed, &unclaimed.spelled),
                    Named::Commit(tip.clone()),
                ));
            }
        }
        for other in self.others.values() {
            let kind = match other.kind {
                OtherKind::Tag => HeldKind::Tag,
                OtherKind::SetAsideEdits => HeldKind::SetAsideEdits,
                OtherKind::Listed => HeldKind::Listed,
                OtherKind::Other => HeldKind::Other,
            };
            let name = match &other.names {
                Named::Commit(_) => other.name.clone(),
                Named::Object { id, kind } => {
                    let short: String = id.chars().take(CommitId::SHORT_WIDTH).collect();
                    let named = match other.name.is_empty() {
                        true => String::new(),
                        false => format!("{} ", other.name),
                    };
                    format!("{named}(naming the {kind} {short}, not a commit)")
                }
            };
            refs.push((HeldAlone { kind, name }, other.names.clone()));
        }
        for checkout in &self.checkouts {
            if let Some(at) = &checkout.at {
                refs.push((
                    held(HeldKind::CheckedOut, at.short()),
                    Named::Commit(at.clone()),
                ));
            }
        }
        refs
    }

    /// Every commit a ref names, or a checkout on no branch stands on.
    #[cfg(feature = "jj-engine")]
    pub(crate) fn named_commits(&self) -> Vec<CommitId> {
        commits_of(&self.every_ref())
    }
}

fn commits_of(held: &[(HeldAlone, Named)]) -> Vec<CommitId> {
    held.iter()
        .filter_map(|(_, named)| match named {
            Named::Commit(tip) => Some(tip.clone()),
            Named::Object { .. } => None,
        })
        .collect()
}

/// Every ref of `store`, every checkout of it on no branch, and every commit
/// it lists that none of them reaches, with what each names.
fn everything_held(store: &Store, view: &StoreView) -> Result<Vec<(HeldAlone, Named)>, VcsError> {
    let mut held = view.every_ref();
    let listed = store.listed_beyond(&commits_of(&held))?;
    held.extend(listed.into_iter().map(|commit| {
        let name = commit.to_string();
        let kind = HeldKind::Listed;
        (HeldAlone { kind, name }, Named::Commit(commit.id))
    }));
    Ok(held)
}

pub fn summaries(commits: Vec<CommitInfo>) -> Vec<CommitSummary> {
    commits
        .into_iter()
        .map(|c| CommitSummary {
            id: c.id,
            subject: c.summary,
        })
        .collect()
}

/// [`StoreView::stray`] of `view`, its commits read from `store`.
pub fn stray_commits(
    store: &Store,
    view: &StoreView,
    tip: &CommitId,
    leaving: Option<&RawRefName>,
    onto: Option<&CommitId>,
) -> Result<Vec<CommitSummary>, VcsError> {
    let range = view.stray(tip, leaving, onto);
    Ok(summaries(store.history().commits(&range)?))
}

/// [`StoreView::reached_by_no_branch`] of `view`, its commits read from `store`.
pub fn reached_by_no_branch(
    store: &Store,
    view: &StoreView,
    tip: &CommitId,
    remote_tracking: RemoteTracking,
) -> Result<Vec<CommitSummary>, VcsError> {
    let range = view.reached_by_no_branch(tip, remote_tracking);
    Ok(summaries(store.history().commits(&range)?))
}

/// Every restore point of `view`, each with the commits it reaches that no
/// branch reaches, nor, where they count, any remote's copy of one; read
/// from `store` in one walk.
pub fn listed_backups(
    store: &Store,
    view: &StoreView,
    remote_tracking: RemoteTracking,
) -> Result<Vec<ListedBackup>, VcsError> {
    let tips: Vec<CommitId> = view
        .kept
        .backups
        .iter()
        .map(|backup| backup.tip.id().clone())
        .collect();
    let Some(first) = tips.first() else {
        return Ok(Vec::new());
    };
    let excluding = view.reached_by_no_branch(first, remote_tracking).excluding;
    let mut held = each_beyond(store, &tips, excluding)?.into_iter();
    Ok(view
        .kept
        .backups
        .iter()
        .map(|backup| ListedBackup {
            backup: backup.clone(),
            held: held.next().expect("one answer per tip asked"),
        })
        .collect())
}

/// For each of `tips`, in order, the commits it reaches that no commit of
/// `excluding` reaches, newest first. A path from a tip to such a commit
/// passes only through such commits, so each tip's share is read from one
/// walk of them all through parents.
fn each_beyond(
    store: &Store,
    tips: &[CommitId],
    excluding: Vec<CommitId>,
) -> Result<Vec<Vec<CommitSummary>>, VcsError> {
    if tips.is_empty() {
        return Ok(Vec::new());
    }
    let walked = store.history().commits(&Range {
        to: tips
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        excluding,
        ..Range::default()
    })?;
    let parents: HashMap<&CommitId, &[CommitId]> = walked
        .iter()
        .map(|commit| (&commit.id, commit.parents.as_slice()))
        .collect();
    let reached_from = |tip: &CommitId| {
        let mut reached: HashSet<&CommitId> = HashSet::new();
        let mut next: Vec<&CommitId> = parents
            .get_key_value(tip)
            .map(|(id, _)| *id)
            .into_iter()
            .collect();
        while let Some(commit) = next.pop() {
            if !reached.insert(commit) {
                continue;
            }
            next.extend(
                parents[commit]
                    .iter()
                    .filter_map(|parent| parents.get_key_value(parent).map(|(id, _)| *id)),
            );
        }
        reached
    };
    Ok(tips
        .iter()
        .map(|tip| {
            let reached = reached_from(tip);
            walked
                .iter()
                .filter(|commit| reached.contains(&commit.id))
                .map(|commit| CommitSummary {
                    id: commit.id.clone(),
                    subject: commit.summary.clone(),
                })
                .collect()
        })
        .collect())
}

/// Whether a copy of a branch on `remote` reaches `commit`, as last fetched.
pub fn reached_by_remote(
    store: &Store,
    view: &StoreView,
    commit: &CommitId,
    remote: &RemoteHandle,
) -> Result<bool, VcsError> {
    match view.beyond_remote(commit, remote) {
        None => Ok(false),
        Some(range) => Ok(store.history().commits(&range)?.is_empty()),
    }
}

/// The commits of `branch` no remote's copy of a branch and no superseded
/// tip reaches, newest first; none where `branch` does not exist.
pub fn unpushed_on(
    store: &Store,
    view: &StoreView,
    branch: &RawRefName,
) -> Result<Vec<CommitSummary>, VcsError> {
    let Some(tip) = view.tip(branch) else {
        return Ok(Vec::new());
    };
    Ok(summaries(store.history().commits(&view.unpushed(tip))?))
}

/// [`unpushed_on`] of each of `branches`, in order, read in one walk.
pub fn unpushed_on_each(
    store: &Store,
    view: &StoreView,
    branches: &[RawRefName],
) -> Result<Vec<Vec<CommitSummary>>, VcsError> {
    let tips: Vec<Option<&CommitId>> = branches.iter().map(|branch| view.tip(branch)).collect();
    let present: Vec<CommitId> = tips.iter().flatten().map(|tip| (*tip).clone()).collect();
    let Some(first) = present.first() else {
        return Ok(vec![Vec::new(); branches.len()]);
    };
    let excluding = view.unpushed(first).excluding;
    let mut held = each_beyond(store, &present, excluding)?.into_iter();
    Ok(tips
        .iter()
        .map(|tip| match tip {
            Some(_) => held.next().expect("one answer per tip asked"),
            None => Vec::new(),
        })
        .collect())
}

/// What a store's remotes count as holding.
#[derive(Debug, Clone, Default)]
pub struct RemotesHold {
    /// Those that were asked, so that their branches as last fetched count no
    /// more.
    pub asked: HashSet<RemoteHandle>,
    /// The id each of their refs names, as they answered just now.
    pub answered: HashSet<String>,
    /// Commits of theirs the store was brought since.
    pub brought: Vec<CommitId>,
    /// The id of each thing held by one with a cut history, which says nothing
    /// of what that reaches.
    pub without_history: HashSet<String>,
}

impl RemotesHold {
    pub fn as_fetched() -> Self {
        Self::default()
    }
}

/// What a store holds that no remote has, and how many commits only that
/// reaches.
#[derive(Debug, Clone, Default)]
pub struct HeldBeyond {
    pub refs: Vec<(HeldAlone, Named)>,
    pub commits: usize,
}

/// [`held_beyond`] the remotes as last fetched, by name.
pub fn held_by_no_remote(store: &Store, view: &StoreView) -> Result<Vec<HeldAlone>, VcsError> {
    let held = held_beyond(store, view, &RemotesHold::as_fetched())?;
    let mut seen = HashSet::new();
    Ok(held
        .refs
        .into_iter()
        .map(|(held, _)| held)
        .filter(|held| seen.insert(held.clone()))
        .collect())
}

/// Everything `store` holds whose commits nothing `remotes` hold reaches: each
/// ref outside the copies of a remote it records a url for, each checkout on
/// no branch, and each commit the VCS lists that no ref holds. A ref whose
/// commit a remote names holds nothing alone, whatever either calls it, and
/// nor does what it reaches. A ref naming an object that is no commit counts
/// unless a remote names that object.
pub fn held_beyond(
    store: &Store,
    view: &StoreView,
    remotes: &RemotesHold,
) -> Result<HeldBeyond, VcsError> {
    let fetched = view.remotes.iter().filter(|r| !r.urls.is_empty());
    let copy_names: HashSet<String> = fetched
        .flat_map(|r| r.copies.keys().map(move |b| format!("{}/{b}", r.handle)))
        .collect();
    let candidates: Vec<(HeldAlone, Named)> = everything_held(store, view)?
        .into_iter()
        .filter(|(held, _)| held.kind != HeldKind::RemoteCopy || !copy_names.contains(&held.name))
        .collect();
    let mut counted = remotes.brought.clone();
    counted.extend(
        commits_of(&candidates)
            .into_iter()
            .filter(|tip| remotes.answered.contains(tip.as_str())),
    );
    counted.extend(copies_of_the_unasked(view, remotes));
    let mut unreached = unreached(store, &candidates, counted)?;
    let mut leads_beyond = HashSet::new();
    if !remotes.without_history.is_empty() {
        let all = unreached.clone();
        unreached.retain(|id, _| !remotes.without_history.contains(id.as_str()));
        leads_beyond = descendants_of(&unreached, &all);
    }
    // The refs a log keeps name every commit it ever wrote, blank ones too.
    let kept = view.others.values().filter(|o| o.kind == OtherKind::Listed);
    let kept: HashSet<&CommitId> = kept.filter_map(|other| other.names.commit()).collect();
    let mut blank = HashSet::new();
    for tip in &kept {
        if let Some(commit) = unreached.get(*tip) {
            if commit.message.is_empty() && is_blank(store, commit)? {
                blank.insert(*tip);
            }
        }
    }
    unreached.retain(|id, _| !blank.contains(id));
    let has_child: HashSet<&CommitId> = unreached.values().flat_map(|c| &c.parents).collect();
    let only_stands_for = |kind| matches!(kind, HeldKind::CheckedOut | HeldKind::Listed);
    let held_tips: HashSet<&CommitId> = candidates
        .iter()
        .filter(|(held, _)| !only_stands_for(held.kind))
        .filter_map(|(_, named)| match named {
            Named::Commit(tip) if unreached.contains_key(tip) => Some(tip),
            _ => None,
        })
        .collect();
    let refs = candidates
        .iter()
        .filter(|(held, named)| match named {
            Named::Object { id, .. } => {
                !remotes.answered.contains(id) && !remotes.without_history.contains(id)
            }
            Named::Commit(tip) if leads_beyond.contains(tip) => true,
            Named::Commit(tip) => {
                unreached.contains_key(tip)
                    && (!only_stands_for(held.kind) || !held_tips.contains(tip))
                    && (!kept.contains(tip)
                        || held.kind != HeldKind::Listed
                        || !has_child.contains(tip))
            }
        })
        .cloned()
        .collect();
    Ok(HeldBeyond {
        refs,
        commits: unreached.len(),
    })
}

fn copies_of_the_unasked<'a>(
    view: &'a StoreView,
    remotes: &'a RemotesHold,
) -> impl Iterator<Item = CommitId> + 'a {
    view.remotes
        .iter()
        .filter(|r| !r.urls.is_empty() && !remotes.asked.contains(&r.handle))
        .flat_map(|r| r.copies.values().cloned())
}

/// Those of `all` outside `these` that reach one of `these`.
fn descendants_of(
    these: &HashMap<CommitId, CommitInfo>,
    all: &HashMap<CommitId, CommitInfo>,
) -> HashSet<CommitId> {
    let mut children: HashMap<&CommitId, Vec<&CommitId>> = HashMap::new();
    for commit in all.values() {
        for parent in &commit.parents {
            children.entry(parent).or_default().push(&commit.id);
        }
    }
    let mut found = HashSet::new();
    let mut next: Vec<&CommitId> = these.keys().collect();
    while let Some(id) = next.pop() {
        for child in children.get(id).into_iter().flatten().copied() {
            if !these.contains_key(child) && found.insert(child.clone()) {
                next.push(child);
            }
        }
    }
    found
}

/// What the remotes that stay hold of all the stores one run removes, each
/// asked by the store that has it for a remote.
#[derive(Debug, Default)]
pub struct Pool {
    /// What they answered now. Of these all they reach is held as well.
    answered: HashSet<String>,
    /// What they had as last fetched. Another store may have heard since that
    /// it is gone, so it says nothing of what somebody made.
    last_fetched: HashSet<String>,
    without_history: HashSet<String>,
}

impl Pool {
    /// Add what the remotes of the store `view` is of hold, counted as
    /// `remotes` says. Those of a store that `only_fetched` had all of it.
    pub fn add(&mut self, view: &StoreView, remotes: &RemotesHold, only_fetched: bool) {
        let id = |id: CommitId| id.as_str().to_owned();
        self.answered.extend(remotes.answered.iter().cloned());
        self.answered
            .extend(remotes.brought.iter().cloned().map(id));
        self.without_history
            .extend(remotes.without_history.iter().cloned());
        self.last_fetched
            .extend(copies_of_the_unasked(view, remotes).map(id));
        if only_fetched {
            let all = view.every_ref().into_iter();
            self.last_fetched.extend(all.map(|(_, named)| match named {
                Named::Commit(commit) => id(commit),
                Named::Object { id, .. } => id,
            }));
        }
    }

    /// `remotes`, those of a store that is left with `refs`, with what the pool
    /// holds of these. A commit is held where one of `stores` has both it and
    /// an id of the pool that reaches it. One that does not read shows nothing.
    /// What was last fetched counts for a store that `only_fetched` alone.
    pub fn count_for(
        &self,
        stores: &[Store],
        refs: &[(HeldAlone, Named)],
        only_fetched: bool,
        mut remotes: RemotesHold,
    ) -> RemotesHold {
        let last_fetched = self.last_fetched.iter().filter(|_| only_fetched);
        let of_pool: HashSet<&String> = self.answered.iter().chain(last_fetched).collect();
        remotes.answered.extend(of_pool.iter().copied().cloned());
        remotes
            .without_history
            .extend(self.without_history.iter().cloned());
        let tips: Vec<CommitId> = of_pool
            .into_iter()
            .flat_map(|id| CommitId::parse(id))
            .collect();
        let mut left: BTreeSet<CommitId> = commits_of(refs).into_iter().collect();
        for store in stores {
            if left.is_empty() {
                break;
            }
            if let Ok(held) = reached_in(store, &left, &tips) {
                left.retain(|id| !held.contains(id));
                remotes.brought.extend(held);
            }
        }
        remotes
    }
}

/// Those of `of` that `store` has and that one of `tips` it has reaches.
fn reached_in(
    store: &Store,
    of: &BTreeSet<CommitId>,
    tips: &[CommitId],
) -> Result<Vec<CommitId>, VcsError> {
    let history = store.history();
    let to: Vec<CommitId> = of.iter().cloned().collect();
    let to: Vec<CommitId> = history.held(&to)?.into_iter().collect();
    if to.is_empty() {
        return Ok(Vec::new());
    }
    let excluding: Vec<CommitId> = history.held(tips)?.into_iter().collect();
    let beyond = history.commits(&Range {
        to: to.clone(),
        excluding,
        ..Range::default()
    })?;
    let beyond: HashSet<CommitId> = beyond.into_iter().map(|commit| commit.id).collect();
    Ok(to.into_iter().filter(|id| !beyond.contains(id)).collect())
}

/// The id of everything `named` are, and of each commit they reach in `store`.
pub fn all_reached(store: &Store, named: &HashSet<String>) -> Result<HashSet<String>, VcsError> {
    let ids: Vec<CommitId> = named.iter().flat_map(|id| CommitId::parse(id)).collect();
    let to: Vec<CommitId> = store.history().held(&ids)?.into_iter().collect();
    let mut all = named.clone();
    if !to.is_empty() {
        let reached = store.history().commits(&Range {
            to,
            ..Range::default()
        })?;
        all.extend(reached.into_iter().map(|c| c.id.as_str().to_owned()));
    }
    Ok(all)
}

/// Whether `commit` changes nothing its only parent, or none, holds.
fn is_blank(store: &Store, commit: &CommitInfo) -> Result<bool, VcsError> {
    let history = store.history();
    match commit.parents.as_slice() {
        [] => Ok(history.files(&commit.id)?.is_empty()),
        [parent] => Ok(history.changed_paths(parent, &commit.id)?.is_empty()),
        _ => Ok(false),
    }
}

/// How many commits `at` reaches that no ref of `store` does.
pub fn held_by_no_ref(store: &Store, view: &StoreView, at: &CommitId) -> Result<usize, VcsError> {
    let refs = view.every_ref();
    let excluding = refs
        .into_iter()
        .filter(|(held, _)| held.kind != HeldKind::CheckedOut)
        .filter_map(|(_, named)| match named {
            Named::Commit(tip) => Some(tip),
            Named::Object { .. } => None,
        })
        .collect();
    let range = Range {
        to: vec![at.clone()],
        excluding,
        ..Range::default()
    };
    Ok(store.history().commits(&range)?.len())
}

fn unreached(
    store: &Store,
    refs: &[(HeldAlone, Named)],
    excluding: Vec<CommitId>,
) -> Result<HashMap<CommitId, CommitInfo>, VcsError> {
    let to: BTreeSet<CommitId> = commits_of(refs).into_iter().collect();
    if to.is_empty() {
        return Ok(HashMap::new());
    }
    let range = Range {
        to: to.into_iter().collect(),
        excluding,
        ..Range::default()
    };
    Ok(store
        .history()
        .commits(&range)?
        .into_iter()
        .map(|c| (c.id.clone(), c))
        .collect())
}

/// Every ref of `store`, every checkout of it on no branch, and every commit
/// it lists that no ref of its own holds, naming what no ref of `other`
/// reaches: history `other` lacks outright, or holds only where nothing names
/// it. Empty when `other` reaches all of `store`'s named
/// history. Sorted as shown.
pub fn unreachable_from(
    store: &Store,
    view: &StoreView,
    other: &Store,
    other_view: &StoreView,
) -> Result<Vec<HeldAlone>, VcsError> {
    let mine = everything_held(store, view)?;
    let theirs = other_view.every_ref();
    let their_objects: HashSet<&String> = theirs
        .iter()
        .filter_map(|(_, named)| match named {
            Named::Object { id, .. } => Some(id),
            Named::Commit(_) => None,
        })
        .collect();
    let excluding: Vec<CommitId> = theirs
        .iter()
        .filter_map(|(_, named)| match named {
            Named::Commit(tip) => Some(tip.clone()),
            Named::Object { .. } => None,
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut asked: Vec<(HeldAlone, Named)> = mine.clone();
    let mut absent: HashSet<CommitId> = HashSet::new();
    let unreached = loop {
        match unreached(other, &asked, excluding.clone()) {
            Ok(unreached) => break unreached,
            Err(VcsError::NotInStore { id, .. }) => {
                let lacking = asked.iter().find_map(|(_, named)| match named {
                    Named::Commit(tip) if tip.as_str() == id => Some(tip.clone()),
                    _ => None,
                });
                let Some(lacking) = lacking else {
                    return Err(VcsError::NotInStore {
                        repo: other.shared_dir().to_path_buf(),
                        id,
                    });
                };
                asked.retain(|(_, named)| named != &Named::Commit(lacking.clone()));
                absent.insert(lacking);
            }
            Err(e) => return Err(e),
        }
    };
    let mut names: Vec<HeldAlone> = mine
        .into_iter()
        .filter(|(_, named)| match named {
            Named::Commit(tip) => absent.contains(tip) || unreached.contains_key(tip),
            Named::Object { id, .. } => !their_objects.contains(id),
        })
        .map(|(held, _)| held)
        .collect();
    names.sort_by_key(ToString::to_string);
    names.dedup();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::git::git_command_in_test()
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn commit(dir: &Path, message: &str) -> CommitId {
        std::fs::write(dir.join("f"), message).unwrap();
        git(dir, &["add", "f"]);
        git(dir, &["commit", "-q", "-m", message]);
        CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap()
    }

    /// A clone of a remote holding one pushed commit on `main`.
    fn clone(root: &Path) -> PathBuf {
        let origin = root.join("origin");
        std::fs::create_dir(&origin).unwrap();
        git(&origin, &["init", "-q", "--initial-branch=main"]);
        commit(&origin, "pushed");
        let dir = root.join("clone");
        git(
            root,
            &[
                "clone",
                "-q",
                origin.to_str().unwrap(),
                dir.to_str().unwrap(),
            ],
        );
        dir
    }

    fn store(dir: &Path) -> Store {
        crate::git::git_vcs().open_store(dir).unwrap()
    }

    fn ids(store: &Store, range: &Range) -> Vec<CommitId> {
        store
            .history()
            .commits(range)
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect()
    }

    #[test]
    fn unpushed_beyond_a_base_leaves_out_what_the_base_reaches() {
        let tmp = crate::tempdir().unwrap();
        let dir = clone(tmp.path());
        let base = commit(&dir, "base");
        let one = commit(&dir, "one");
        let store = store(&dir);
        let view = store.view().unwrap();
        assert_eq!(
            ids(&store, &view.unpushed(&one)),
            [one.clone(), base.clone()]
        );
        assert_eq!(ids(&store, &view.unpushed_beyond(&one, &base)), [one]);
    }

    #[test]
    fn stray_commits_are_those_no_other_branch_no_backup_and_not_onto_reach() {
        let tmp = crate::tempdir().unwrap();
        let dir = clone(tmp.path());
        git(&dir, &["switch", "-q", "-c", "leaving"]);
        let own = commit(&dir, "own");
        let leaving = RawRefName::new("leaving");
        let store = store(&dir);
        let view = store.view().unwrap();
        assert_eq!(
            ids(&store, &view.stray(&own, Some(&leaving), None)),
            std::slice::from_ref(&own)
        );
        assert!(ids(&store, &view.stray(&own, None, None)).is_empty());
        assert!(ids(&store, &view.stray(&own, Some(&leaving), Some(&own))).is_empty());

        git(
            &dir,
            &["update-ref", "refs/rwv/backup/leaving/0123", own.as_str()],
        );
        let view = store.view().unwrap();
        assert!(
            ids(&store, &view.stray(&own, Some(&leaving), None)).is_empty(),
            "a restore point keeps what it reaches"
        );
    }

    #[test]
    fn a_push_publishes_what_the_push_branch_lacks_else_what_no_remote_branch_reaches() {
        let tmp = crate::tempdir().unwrap();
        let dir = clone(tmp.path());
        let pushed = CommitId::parse(&git(&dir, &["rev-parse", "HEAD"])).unwrap();
        let one = commit(&dir, "one");
        let two = commit(&dir, "two");
        let store = store(&dir);
        let view = store.view().unwrap();
        assert_eq!(
            ids(&store, &view.published_by(&two, None)),
            [two.clone(), one.clone()]
        );
        assert_eq!(ids(&store, &view.published_by(&two, Some(&one))), [two]);
        assert!(ids(&store, &view.published_by(&pushed, None)).is_empty());
    }

    #[test]
    fn a_checkout_on_no_branch_at_a_commit_no_remote_has_is_held_by_no_remote() {
        let tmp = crate::tempdir().unwrap();
        let dir = clone(tmp.path());
        let store = store(&dir);
        assert!(held_by_no_remote(&store, &store.view().unwrap())
            .unwrap()
            .is_empty());

        git(&dir, &["switch", "-q", "--detach"]);
        let alone = commit(&dir, "alone");
        let held = held_by_no_remote(&store, &store.view().unwrap()).unwrap();
        assert_eq!(
            held,
            [HeldAlone {
                kind: HeldKind::CheckedOut,
                name: alone.short().to_owned(),
            }]
        );
        assert_eq!(
            held[0].to_string(),
            format!("the checked-out commit {}", alone.short())
        );

        git(&dir, &["branch", "kept"]);
        assert_eq!(
            held_by_no_remote(&store, &store.view().unwrap()).unwrap(),
            [HeldAlone {
                kind: HeldKind::Branch,
                name: "kept".to_owned(),
            }],
            "a checkout at a held branch's tip is not named again"
        );
    }

    #[test]
    fn a_tip_the_other_store_lacks_is_named_never_refused() {
        let tmp = crate::tempdir().unwrap();
        let dir = clone(tmp.path());
        let origin = tmp.path().join("origin");
        assert!(unreachable_from(
            &store(&dir),
            &store(&dir).view().unwrap(),
            &store(&origin),
            &store(&origin).view().unwrap(),
        )
        .unwrap()
        .iter()
        .all(|held| held.kind == HeldKind::RemoteCopy));

        git(&dir, &["switch", "-q", "-c", "own"]);
        commit(&dir, "own");
        git(&dir, &["tag", "v1"]);
        let named: Vec<String> = unreachable_from(
            &store(&dir),
            &store(&dir).view().unwrap(),
            &store(&origin),
            &store(&origin).view().unwrap(),
        )
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
        assert_eq!(named, ["branch own", "tag v1"]);
    }
}
