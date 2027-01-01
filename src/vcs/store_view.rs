//! What a store holds at one moment, and the effects that keep a view of it
//! current across the writes core makes.

use super::Store;
use super::{
    Backup, BackupName, BackupWitness, BranchTip, CommitId, DestroyProof, NamedBranch, PublishRef,
    RawRefName, RecordedUrl, RefSavepoint, RemoteHandle, RemoteTip, Replace, ResolvedRevisionId,
    SavepointListing, Upstream, Vcs, VcsError,
};
use crate::branch_ref::BranchRef;
use crate::op_state::SavepointKey;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A store's branches, remotes, checkouts, kept refs and every other ref, as
/// read at one moment. Every field is always present; an empty collection
/// means none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoreView {
    pub branches: BTreeMap<RawRefName, BranchFacts>,
    pub remotes: Vec<RemoteFacts>,
    pub checkouts: Vec<Registered>,
    pub kept: Kept,
    /// Every ref none of the other fields holds, by the name the backend
    /// spells it with in full.
    pub others: BTreeMap<String, OtherRef>,
    pub roles: RemoteRoles,
    /// Creates and removes of linked checkouts whose marker stands.
    pub linked_writes: Vec<LinkedWrite>,
    /// Where each branch was published that doesn't stand here and of which
    /// the store still has settings that say so.
    pub gone_published_to: BTreeMap<RawRefName, RemoteHandle>,
    /// What the VCS said of refs it can't read, which are in none of the others.
    pub left_out: Option<String>,
}

/// A create or remove of the linked checkout at `dir` that a live call holds
/// (`busy`) or a kill interrupted (`interrupted`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedWrite {
    pub dir: PathBuf,
    pub interrupted: Option<super::Interrupted>,
    pub busy: Option<super::Busy>,
}

/// Remotes the store was told to use for a role, each one the store has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteRoles {
    /// Where a new branch is taken from, as the operator configured it (git:
    /// `checkout.defaultRemote`).
    pub new_branches_from: Option<RemoteHandle>,
    /// The project repo's url remote, as the verb that made it recorded it
    /// (git: `rwv.url-remote`).
    pub url_remote: Option<RemoteHandle>,
    /// Where a branch is published that says nothing of it itself (git:
    /// `remote.pushDefault`).
    pub published_to: Option<RemoteHandle>,
}

/// A ref that is no branch, no remote's copy of one, and nothing rwv keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtherRef {
    pub kind: OtherKind,
    /// Its name as the backend shows it to an operator.
    pub name: String,
    pub names: Named,
    /// The id of what it names itself, where that is no commit: a tag with a
    /// text of its own, a file.
    pub object: Option<CommitId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtherKind {
    Tag,
    /// Uncommitted edits the VCS keeps aside from the working copy.
    SetAsideEdits,
    /// One that only keeps a commit another tool lists to its user (git: a
    /// `refs/jj/keep/` ref).
    Listed,
    Other,
}

/// What a ref names, through any tag it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Named {
    Commit(CommitId),
    /// An object that is no commit, by the backend's id and word for its kind.
    Object {
        id: String,
        kind: String,
    },
}

/// What the refs of a remote name, as it answered.
#[derive(Debug, Clone, Default)]
pub struct RemoteRefs {
    /// The tip of each of its branches; in a store with a cut history, of each
    /// the store has a copy of, since any other brings the history it was made
    /// without.
    pub branches: Vec<CommitId>,
    /// The id of everything a ref of it that keeps it names, and of what a tag
    /// object tags.
    pub ids: std::collections::HashSet<String>,
    /// Each of its tags, with the id of what it names itself.
    pub tags: std::collections::BTreeSet<(String, CommitId)>,
}

/// A branch of a remote, as the remote answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchAtRemote {
    pub tip: CommitId,
    /// Whether a fetch gives the store a copy of it.
    pub is_fetched: bool,
}

impl Named {
    pub fn commit(&self) -> Option<&CommitId> {
        match self {
            Self::Commit(id) => Some(id),
            Self::Object { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchFacts {
    pub tip: CommitId,
    pub takes_in_from: Option<Upstream>,
    /// The branch of this store the VCS records the branch takes in from
    /// (git: `branch.<b>.remote` of `.`).
    pub takes_in_from_local: Option<RawRefName>,
    /// The remote the VCS was told to publish the branch to, apart from the
    /// one it takes in from (git: `branch.<b>.pushRemote`, else
    /// `remote.pushDefault`, else a `branch.<b>.remote` naming no branch to
    /// take in); `None` where it was told none.
    pub publishes_to: Option<RemoteHandle>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteFacts {
    pub handle: RemoteHandle,
    /// Each url the remote records, as configured: not as a rewrite rule
    /// resolves it for a transport.
    pub urls: Vec<String>,
    /// The remote's branches as last fetched.
    pub copies: BTreeMap<RawRefName, CommitId>,
    /// The branch the remote names as its default, as last recorded; `None`
    /// where none is recorded or the record names none of its branches.
    pub default: Option<super::RemoteDefaultBranch>,
}

/// A checkout the store has registered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Registered {
    pub dir: PathBuf,
    /// The branch it has checked out, or the branch an operation stopped
    /// there moves when it ends.
    pub holds: Option<RawRefName>,
    /// The commit it stands on where it is on no branch.
    pub at: Option<CommitId>,
    /// Its directory no longer exists; the store still counts it.
    pub gone: bool,
    /// The checkout the store lives in.
    pub home: bool,
    /// Where the VCS keeps this checkout's own state, as the checkout names
    /// it; `None` where it names none.
    pub private_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Kept {
    pub savepoints: BTreeMap<SavepointKey, Vec<SavepointEntry>>,
    pub backups: Vec<Backup>,
    /// Refs in rwv's namespace that no key or restore point names, spelled as the
    /// backend spells a reference. rwv filed none of them.
    pub unclaimed: Vec<Unclaimed>,
    /// What each checkout's own record holds under its key, a stop that
    /// waits or an outcome no verb has printed yet, and each operation step's
    /// record standing in the store.
    pub records: Vec<super::RecordKey>,
}

/// A reference in rwv's namespace that no key or restore point names, spelled as
/// the backend spells a reference; `tip` is `None` where it names no commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unclaimed {
    pub spelled: String,
    pub tip: Option<CommitId>,
    /// The backend marks it as filed by an earlier release, which kept a
    /// starting state under a shape this release does not file.
    pub earlier: bool,
}

/// One thing a starting state saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavepointEntry {
    /// Where a checkout stood: on `on`, or detached where `on` is `None`.
    Checkout {
        on: Option<RawRefName>,
        tip: CommitId,
    },
    Branch {
        name: RawRefName,
        tip: CommitId,
    },
}

/// What a starting state files under its key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavepointFiling {
    /// The checkout at `dir`, only while it stands `on` and `standing` as the
    /// caller read them.
    Checkout {
        dir: PathBuf,
        on: super::On,
        standing: super::Standing,
    },
    /// `name`, only while its tip is `tip`.
    Branch { name: RawRefName, tip: CommitId },
}

/// Which of a key's starting states a drop takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavepointDrop {
    All,
    /// All, keeping first as a restore point each tip one holds that no branch or
    /// remote-tracking branch reaches.
    KeepUnreached,
}

/// What a release of a record takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordRelease {
    All,
    /// All, keeping first as a restore point each commit the record holds that no
    /// branch or remote-tracking branch reaches.
    KeepUnreached,
}

/// A compare-and-swap of one local branch.
#[derive(Debug)]
pub enum BranchMove {
    /// Point `branch` at `to`, only from where `expect` says it is.
    Tip {
        branch: RawRefName,
        expect: Expect,
        to: CommitId,
        warrant: MoveWarrant,
    },
    /// Delete the local branch the proof names, only from the tip it names.
    Gone(DestroyProof),
}

/// What a push that went through answered.
#[derive(Debug, Default)]
pub struct Pushed {
    /// The tags the store's settings sent with the branch.
    pub tags: Vec<String>,
    /// What git wrote beside its report: a hook's words and the remote's.
    pub said: String,
}

/// Point the remote's branch named as `r` is at `r`'s commit, as `replace` allows.
#[derive(Debug)]
pub struct Publish {
    pub remote: RemoteHandle,
    pub r: PublishRef,
    pub replace: Replace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expect {
    Tip(CommitId),
    Absent,
}

/// Why a move may leave the tip it finds: it leaves nothing behind, or what it
/// leaves is kept, or there was nothing to leave.
#[derive(Debug, Clone)]
pub enum MoveWarrant {
    FastForward,
    Kept(BackupWitness),
    Birth,
}

/// What a store write changed, as its compare-and-swap made it true.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Branch {
        name: RawRefName,
        from: Option<CommitId>,
        to: Option<CommitId>,
    },
    Upstream {
        branch: RawRefName,
        to: Option<Upstream>,
    },
    Renamed {
        from: RawRefName,
        to: RawRefName,
    },
    Copies {
        remote: RemoteHandle,
        copies: BTreeMap<RawRefName, Option<CommitId>>,
    },
    RemoteAdded(RemoteFacts),
    /// Refs [`StoreView::others`] holds, by full name: each now as given,
    /// or gone.
    Others(BTreeMap<String, Option<OtherRef>>),
    /// The checkout at `dir` now holds `branch`, or none.
    Holds {
        dir: PathBuf,
        branch: Option<RawRefName>,
    },
    Registration {
        reg: Registered,
        present: bool,
    },
    /// Every checkout the store records.
    Checkouts(Vec<Registered>),
    /// `None`: the key's starting states were dropped.
    Savepoints {
        key: SavepointKey,
        filed: Option<Vec<SavepointEntry>>,
    },
    Backup {
        entry: Backup,
        kept: bool,
    },
    /// The reference is gone from rwv's namespace.
    UnclaimedDropped(String),
    Record {
        key: super::RecordKey,
        kept: bool,
    },
    Many(Vec<Effect>),
}

impl Effect {
    pub fn none() -> Self {
        Self::Many(Vec::new())
    }

    /// The record this effect kept, where it kept one.
    pub fn record_kept(&self) -> Option<&super::RecordKey> {
        match self {
            Self::Record { key, kept: true } => Some(key),
            Self::Many(effects) => effects.iter().find_map(Self::record_kept),
            _ => None,
        }
    }
}

/// Delete the branch or restore point `proof` names.
pub fn destroy(vcs: &dyn Vcs, proof: DestroyProof) -> Result<Effect, VcsError> {
    let store = vcs.open_store(proof.store())?;
    if let Some(backup) = proof.backup_subject() {
        return store.drop_backup(backup.clone(), &proof);
    }
    store.move_branch(BranchMove::Gone(proof))
}

/// Create `branch` at `at`, taking in from `upstream` when one is given.
pub fn create_branch(
    store: &Store,
    branch: &RawRefName,
    at: &CommitId,
    upstream: Option<&Upstream>,
) -> Result<Effect, VcsError> {
    let born = store.move_branch(BranchMove::Tip {
        branch: branch.clone(),
        expect: Expect::Absent,
        to: at.clone(),
        warrant: MoveWarrant::Birth,
    })?;
    Ok(match upstream {
        Some(upstream) => Effect::Many(vec![
            born,
            store.set_takes_in_from(branch, None, Some(upstream))?,
        ]),
        None => born,
    })
}

impl SavepointFiling {
    /// The checkout at `dir` where `seen` reads it.
    pub fn checkout(dir: &std::path::Path, seen: &super::CheckoutView) -> Self {
        Self::Checkout {
            dir: dir.to_path_buf(),
            on: seen.on.clone(),
            standing: seen.standing.clone(),
        }
    }
}

impl StoreView {
    pub fn apply(&mut self, effect: &Effect) {
        match effect {
            Effect::Branch { name, to, .. } => match to {
                Some(tip) => {
                    self.branches
                        .entry(name.clone())
                        .and_modify(|facts| facts.tip = tip.clone())
                        .or_insert_with(|| BranchFacts {
                            tip: tip.clone(),
                            takes_in_from: None,
                            takes_in_from_local: None,
                            publishes_to: None,
                        });
                }
                None => {
                    self.branches.remove(name);
                }
            },
            Effect::Upstream { branch, to } => {
                if let Some(facts) = self.branches.get_mut(branch) {
                    facts.takes_in_from = to.clone();
                    facts.takes_in_from_local = None;
                }
            }
            Effect::Renamed { from, to } => {
                if let Some(mut facts) = self.branches.remove(from) {
                    facts.takes_in_from = None;
                    facts.takes_in_from_local = None;
                    self.branches.insert(to.clone(), facts);
                }
                for reg in &mut self.checkouts {
                    if reg.holds.as_ref() == Some(from) {
                        reg.holds = Some(to.clone());
                    }
                }
            }
            Effect::Copies { remote, copies } => {
                if let Some(facts) = self.remotes.iter_mut().find(|r| &r.handle == remote) {
                    for (branch, tip) in copies {
                        match tip {
                            Some(tip) => {
                                facts.copies.insert(branch.clone(), tip.clone());
                            }
                            None => {
                                facts.copies.remove(branch);
                            }
                        }
                    }
                }
            }
            Effect::RemoteAdded(facts) => {
                self.remotes.retain(|r| r.handle != facts.handle);
                self.remotes.push(facts.clone());
            }
            Effect::Others(moved) => {
                for (spelled, now) in moved {
                    match now {
                        Some(other) => {
                            self.others.insert(spelled.clone(), other.clone());
                        }
                        None => {
                            self.others.remove(spelled);
                        }
                    }
                }
            }
            Effect::Holds { dir, branch } => {
                for reg in &mut self.checkouts {
                    if crate::path_spelling::CanonicalPath::of(&reg.dir).same_directory(dir) {
                        reg.holds = branch.clone();
                    }
                }
            }
            Effect::Record { key, kept } => {
                self.kept.records.retain(|held| held != key);
                if *kept {
                    self.kept.records.push(key.clone());
                }
            }
            Effect::Checkouts(checkouts) => self.checkouts = checkouts.clone(),
            Effect::Registration { reg, present } => {
                self.checkouts.retain(|r| r.dir != reg.dir);
                if *present {
                    self.checkouts.push(reg.clone());
                }
            }
            Effect::Savepoints { key, filed } => match filed {
                Some(entries) => {
                    self.kept.savepoints.insert(key.clone(), entries.clone());
                }
                None => {
                    self.kept.savepoints.remove(key);
                }
            },
            Effect::Backup { entry, kept } => {
                self.kept.backups.retain(|b| b.name != entry.name);
                if *kept {
                    self.kept.backups.push(entry.clone());
                }
            }
            Effect::UnclaimedDropped(spelled) => {
                self.kept.unclaimed.retain(|u| &u.spelled != spelled);
            }
            Effect::Many(effects) => {
                for effect in effects {
                    self.apply(effect);
                }
            }
        }
    }

    pub fn tip(&self, branch: &RawRefName) -> Option<&CommitId> {
        self.branches.get(branch).map(|facts| &facts.tip)
    }

    pub fn resolved_tip(&self, branch: &RawRefName) -> Option<ResolvedRevisionId> {
        self.tip(branch).cloned().map(ResolvedRevisionId::from)
    }

    pub fn takes_in_from(&self, branch: &RawRefName) -> Option<&Upstream> {
        self.branches.get(branch)?.takes_in_from.as_ref()
    }

    pub fn remote(&self, handle: &RemoteHandle) -> Option<&RemoteFacts> {
        self.remotes.iter().find(|r| &r.handle == handle)
    }

    /// `remote`'s copy of `branch`, as last fetched.
    pub fn copy(&self, remote: &RemoteHandle, branch: &RawRefName) -> Option<&CommitId> {
        self.remote(remote)?.copies.get(branch)
    }

    /// The tip of the branch `branch` takes in from: a remote branch as last
    /// fetched, or a branch of this store.
    pub fn upstream_tip(&self, branch: &RawRefName) -> Option<&CommitId> {
        let facts = self.branches.get(branch)?;
        match (&facts.takes_in_from, &facts.takes_in_from_local) {
            (Some(upstream), _) => self.copy(&upstream.remote, &upstream.branch),
            (None, Some(local)) => self.tip(local),
            (None, None) => None,
        }
    }

    /// The branch of this store `branch` takes in from, where it takes in
    /// from one.
    pub fn takes_in_from_local(&self, branch: &RawRefName) -> Option<&RawRefName> {
        self.branches.get(branch)?.takes_in_from_local.as_ref()
    }

    /// Where `branch` publishes: where it was told to, else the remote it
    /// takes in from, else `fallback`. One that doesn't stand here any more
    /// published where the settings it left say.
    pub fn push_target(
        &self,
        branch: &RawRefName,
        fallback: Option<&RemoteHandle>,
    ) -> Option<RemoteHandle> {
        let told = match self.branches.get(branch) {
            Some(facts) => {
                let takes_in = facts.takes_in_from.as_ref();
                let takes_in = takes_in.map(|upstream| &upstream.remote);
                facts.publishes_to.as_ref().or(takes_in)
            }
            None => {
                let left = self.gone_published_to.get(branch);
                left.or(self.roles.published_to.as_ref())
            }
        };
        told.or(fallback).cloned()
    }

    /// Where a new branch is taken from: the remote the operator configured
    /// for it, else `url_remote`.
    pub fn home_remote(&self, url_remote: &RemoteHandle) -> RemoteHandle {
        self.roles
            .new_branches_from
            .clone()
            .unwrap_or_else(|| url_remote.clone())
    }

    /// The branch `remote` names as its default, as last recorded.
    pub fn remote_default(&self, remote: &RemoteHandle) -> Option<super::RemoteDefaultBranch> {
        self.remotes
            .iter()
            .find(|facts| &facts.handle == remote)
            .and_then(|facts| facts.default.clone())
    }

    /// The project repo's url remote: the one recorded for it, else its only
    /// remote, else `None`.
    pub fn project_url_remote(&self) -> Option<RemoteHandle> {
        let configured: Vec<&RemoteFacts> =
            self.remotes.iter().filter(|r| !r.urls.is_empty()).collect();
        self.roles
            .url_remote
            .clone()
            .or_else(|| match configured.as_slice() {
                [only] => Some(only.handle.clone()),
                _ => None,
            })
    }

    /// Every remote a branch publishes to, `url_remote` standing in for a
    /// branch told of none, each once.
    pub fn branch_push_targets(&self, url_remote: Option<&RemoteHandle>) -> Vec<RemoteHandle> {
        let mut targets = Vec::new();
        for branch in self.branches.keys() {
            if let Some(target) = self.push_target(branch, url_remote) {
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
        }
        targets
    }

    /// Each remote's copy of `branch`, as last fetched.
    pub fn copies_of(&self, branch: &RawRefName) -> Vec<RemoteTip> {
        self.remotes
            .iter()
            .filter_map(|remote| {
                Some(RemoteTip {
                    remote: remote.handle.clone(),
                    tip: remote.copies.get(branch)?.clone().into(),
                })
            })
            .collect()
    }

    /// `remote`'s copy of `branch`, as last fetched, displayed as the remote
    /// names it.
    pub fn on_remote(
        &self,
        remote: &RemoteHandle,
        branch: &RawRefName,
    ) -> Option<ResolvedRevisionId> {
        self.copy(remote, branch).map(|tip| {
            ResolvedRevisionId::from_canonical(tip.clone(), Some(format!("{remote}/{branch}")))
        })
    }

    /// Every branch, local or only on a remote, with the tip a reader of its
    /// files uses: the local branch's, else a remote's copy.
    pub fn named_branches(&self) -> Vec<NamedBranch> {
        let mut by_name: BTreeMap<&RawRefName, NamedBranch> = BTreeMap::new();
        for remote in &self.remotes {
            for (name, tip) in &remote.copies {
                by_name.entry(name).or_insert_with(|| NamedBranch {
                    name: name.as_str().to_owned(),
                    tip: tip.clone(),
                    local: false,
                });
            }
        }
        for (name, facts) in &self.branches {
            by_name.insert(
                name,
                NamedBranch {
                    name: name.as_str().to_owned(),
                    tip: facts.tip.clone(),
                    local: true,
                },
            );
        }
        by_name.into_values().collect()
    }

    /// Every local branch and every remote's copy of one, at its tip.
    pub fn branch_tips(&self) -> Vec<BranchTip> {
        let local = self
            .branches
            .iter()
            .map(|(name, facts)| (BranchRef::Local(name.clone()), &facts.tip));
        let copies = self.remotes.iter().flat_map(|remote| {
            remote.copies.iter().map(|(name, tip)| {
                (
                    BranchRef::Remote {
                        remote: remote.handle.clone(),
                        name: name.clone(),
                    },
                    tip,
                )
            })
        });
        local
            .chain(copies)
            .map(|(branch, tip)| BranchTip {
                label: branch.to_string(),
                branch,
                tip: tip.clone().into(),
            })
            .collect()
    }

    /// Every local branch whose name starts with `prefix`.
    pub fn names_starting(&self, prefix: &str) -> Vec<RawRefName> {
        self.branches
            .keys()
            .filter(|name| name.as_str().starts_with(prefix))
            .cloned()
            .collect()
    }

    /// Every remote that records a url, with the first it records.
    pub fn recorded_urls(&self) -> Vec<RecordedUrl> {
        self.remotes
            .iter()
            .filter_map(|remote| {
                Some(RecordedUrl {
                    remote: remote.handle.clone(),
                    url: remote.urls.first()?.clone(),
                })
            })
            .collect()
    }

    /// The directory of the checkout the store lives in.
    pub fn home(&self) -> Option<&Path> {
        self.checkouts
            .iter()
            .find(|reg| reg.home)
            .map(|reg| reg.dir.as_path())
    }

    /// Every present checkout holding `branch`.
    pub fn holders(&self, branch: &RawRefName) -> Vec<PathBuf> {
        self.registered(|reg| !reg.gone && reg.holds.as_ref() == Some(branch))
    }

    /// Every gone checkout the store still counts as holding `branch`.
    pub fn gone_holders(&self, branch: &RawRefName) -> Vec<PathBuf> {
        self.registered(|reg| reg.gone && reg.holds.as_ref() == Some(branch))
    }

    /// Every checkout linked to the store that still stands.
    pub fn linked_standing(&self) -> Vec<PathBuf> {
        self.registered(|reg| !reg.home && !reg.gone)
    }

    pub fn checkout_dirs(&self) -> Vec<PathBuf> {
        self.registered(|_| true)
    }

    /// The store's record of the linked checkout at `checkout`, whether or
    /// not the checkout still stands.
    pub fn registration(&self, checkout: &Path) -> Option<&Registered> {
        let at = crate::path_spelling::CanonicalPath::of(checkout);
        self.checkouts
            .iter()
            .find(|reg| !reg.home && crate::path_spelling::CanonicalPath::of(&reg.dir) == at)
    }

    /// The commit the store records the checkout at `dir` standing on: the
    /// tip of the branch it holds, or where it is detached. Nothing in the
    /// checkout is read.
    pub fn commit_recorded_at(&self, dir: &Path) -> Option<ResolvedRevisionId> {
        let at = crate::path_spelling::CanonicalPath::of(dir);
        let reg = self
            .checkouts
            .iter()
            .find(|reg| crate::path_spelling::CanonicalPath::of(&reg.dir) == at)?;
        match &reg.holds {
            Some(branch) => self.resolved_tip(branch),
            None => reg.at.clone().map(ResolvedRevisionId::from),
        }
    }

    /// The commit HEAD stands on in the standing checkout at `dir`, as the
    /// store registered it: where it stands on no branch, or an operation
    /// stopped there, that commit; else the tip of the branch it holds.
    /// Nothing in the checkout is read.
    pub fn head_registered_at(&self, dir: &Path) -> Option<CommitId> {
        let at = crate::path_spelling::CanonicalPath::of(dir);
        let reg = self
            .checkouts
            .iter()
            .find(|reg| !reg.gone && crate::path_spelling::CanonicalPath::of(&reg.dir) == at)?;
        match (&reg.at, &reg.holds) {
            (Some(at), _) => Some(at.clone()),
            (None, Some(branch)) => self.tip(branch).cloned(),
            (None, None) => None,
        }
    }

    pub fn gone_checkouts(&self) -> Vec<PathBuf> {
        self.registered(|reg| reg.gone)
    }

    /// Every linked checkout registered where nothing stands: the
    /// [`Self::gone_checkouts`], and those that are locked, which no VCS calls gone.
    pub fn missing_checkouts(&self) -> Vec<PathBuf> {
        let is_missing = |dir: &Path| {
            let stands = dir.symlink_metadata();
            stands.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        };
        self.registered(|reg| reg.gone || !reg.home && is_missing(&reg.dir))
    }

    fn registered(&self, which: impl Fn(&Registered) -> bool) -> Vec<PathBuf> {
        self.checkouts
            .iter()
            .filter(|reg| which(reg))
            .map(|reg| reg.dir.clone())
            .collect()
    }

    /// Where the checkout stood when the starting state under `key` was filed:
    /// the branch it was on, `None` where it was detached, and its tip.
    pub fn saved_checkout(&self, key: &SavepointKey) -> Option<(Option<&RawRefName>, &CommitId)> {
        self.kept
            .savepoints
            .get(key)?
            .iter()
            .find_map(|entry| match entry {
                SavepointEntry::Checkout { on, tip } => Some((on.as_ref(), tip)),
                SavepointEntry::Branch { .. } => None,
            })
    }

    pub fn saved_tip(&self, key: &SavepointKey) -> Option<ResolvedRevisionId> {
        self.saved_checkout(key)
            .map(|(_, tip)| ResolvedRevisionId::from(tip.clone()))
    }

    pub fn saved_branch(&self, key: &SavepointKey) -> Option<RawRefName> {
        self.saved_checkout(key)?.0.cloned()
    }

    /// Where `branch` stood when starting states were filed under `key`: as
    /// filed for the branch itself, else for a checkout that was on it.
    pub fn saved_ref(&self, key: &SavepointKey, branch: &RawRefName) -> Option<RefSavepoint> {
        let filed = self.ref_savepoints(key);
        let own = filed.into_iter().find(|saved| saved.branch == *branch);
        own.or_else(|| match self.saved_checkout(key)? {
            (Some(on), tip) if on == branch => Some(RefSavepoint {
                branch: on.clone(),
                at: tip.clone(),
            }),
            _ => None,
        })
    }

    /// The branches whose tips were filed under `key`.
    pub fn ref_savepoints(&self, key: &SavepointKey) -> Vec<RefSavepoint> {
        self.kept
            .savepoints
            .get(key)
            .into_iter()
            .flatten()
            .filter_map(|entry| match entry {
                SavepointEntry::Branch { name, tip } => Some(RefSavepoint {
                    branch: name.clone(),
                    at: tip.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    pub fn savepoint_listing(&self) -> SavepointListing {
        SavepointListing {
            keys: self.kept.savepoints.keys().cloned().collect(),
            unrecognized: self
                .kept
                .unclaimed
                .iter()
                .filter(|u| !u.earlier)
                .map(|u| u.spelled.clone())
                .collect(),
        }
    }

    pub fn backup(&self, name: &BackupName) -> Option<&Backup> {
        self.kept.backups.iter().find(|b| &b.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> CommitId {
        CommitId::parse(&format!("{n:040x}")).unwrap()
    }

    fn name(text: &str) -> RawRefName {
        RawRefName::new(text)
    }

    fn view() -> StoreView {
        let mut view = StoreView::default();
        view.branches.insert(
            name("main"),
            BranchFacts {
                tip: id(1),
                takes_in_from: Some(Upstream {
                    remote: RemoteHandle::new("origin"),
                    branch: name("main"),
                }),
                takes_in_from_local: None,
                publishes_to: None,
            },
        );
        view.remotes.push(RemoteFacts {
            handle: RemoteHandle::new("origin"),
            urls: vec![],
            copies: BTreeMap::from([(name("main"), id(1)), (name("old"), id(2))]),
            default: None,
        });
        view.checkouts.push(Registered {
            dir: PathBuf::from("/w"),
            holds: Some(name("main")),
            at: None,
            gone: false,
            home: true,
            private_dir: None,
        });
        view
    }

    #[test]
    fn a_branch_effect_moves_creates_and_deletes_and_keeps_settings_on_a_move() {
        let mut v = view();
        v.apply(&Effect::Many(vec![
            Effect::Branch {
                name: name("main"),
                from: Some(id(1)),
                to: Some(id(3)),
            },
            Effect::Branch {
                name: name("new"),
                from: None,
                to: Some(id(4)),
            },
        ]));
        assert_eq!(v.tip(&name("main")), Some(&id(3)));
        assert!(v.takes_in_from(&name("main")).is_some());
        assert_eq!(v.tip(&name("new")), Some(&id(4)));
        v.apply(&Effect::Branch {
            name: name("new"),
            from: Some(id(4)),
            to: None,
        });
        assert_eq!(v.tip(&name("new")), None);
    }

    #[test]
    fn a_rename_carries_the_tip_and_the_holder_and_drops_the_upstream() {
        let mut v = view();
        v.apply(&Effect::Renamed {
            from: name("main"),
            to: name("trunk"),
        });
        assert_eq!(v.tip(&name("main")), None);
        assert_eq!(v.tip(&name("trunk")), Some(&id(1)));
        assert_eq!(v.takes_in_from(&name("trunk")), None);
        assert_eq!(v.holders(&name("trunk")), [PathBuf::from("/w")]);
    }

    #[test]
    fn a_copies_effect_moves_and_drops_only_the_copies_it_names() {
        let mut v = view();
        let origin = RemoteHandle::new("origin");
        v.apply(&Effect::Copies {
            remote: origin.clone(),
            copies: BTreeMap::from([(name("old"), None), (name("new"), Some(id(5)))]),
        });
        let copies = &v.remote(&origin).unwrap().copies;
        assert_eq!(
            copies,
            &BTreeMap::from([(name("main"), id(1)), (name("new"), id(5))])
        );
    }

    #[test]
    fn kept_effects_file_and_drop_by_key_and_name() {
        let mut v = view();
        let key: SavepointKey = "op1".parse().unwrap();
        v.apply(&Effect::Savepoints {
            key: key.clone(),
            filed: Some(vec![SavepointEntry::Branch {
                name: name("main"),
                tip: id(1),
            }]),
        });
        assert_eq!(v.kept.savepoints[&key].len(), 1);
        v.apply(&Effect::Savepoints {
            key: key.clone(),
            filed: None,
        });
        assert!(v.kept.savepoints.is_empty());
        let entry = Backup {
            name: BackupName::new("main/0123"),
            tip: id(1).into(),
            mark: None,
            source: super::super::BackupSource::Branch(name("main")),
        };
        v.apply(&Effect::Backup {
            entry: entry.clone(),
            kept: true,
        });
        assert_eq!(v.backup(&entry.name), Some(&entry));
        v.apply(&Effect::Backup { entry, kept: false });
        assert!(v.kept.backups.is_empty());
    }
}
