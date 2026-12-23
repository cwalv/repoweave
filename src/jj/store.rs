//! A store: its refs, remotes, checkouts and settings read from git's files,
//! its branches moved as jj operations.

use super::engine::{home_of, Session};
use super::history::JjHistory;
use super::present::head::{self, RefMove, HEADS};
use super::present::{config, stops};
use super::{commit_id, failed, gix_at, integrate, not_built, records, OrFailed};
use crate::git::shared::{
    self, split_remote, RwvRef, EARLIER_PRE_ABORT_PREFIX, PROJECT_URL_REMOTE_KEY, RWV_REF_ROOT,
};
use crate::op_state::SavepointKey;
use crate::path_spelling::CanonicalPath;
use crate::vcs::Vcs as _;
use crate::vcs::{
    BackupSource, BackupWitness, BranchFacts, BranchMove, CommitId, DestroyProof, Effect, Expect,
    History, Kept, MoveWarrant, Named, OtherKind, OtherRef, Publish, RawRefName, Registered,
    RemoteFacts, RemoteHandle, RemoteRoles, RestorePointMark, SavepointDrop, SavepointFiling, Site,
    Store, StoreId, StoreOps, StoreView, Unclaimed, Upstream, VcsError, Why,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub(super) struct JjStore {
    pub(super) id: StoreId,
    pub(super) common_dir: PathBuf,
    history: JjHistory,
    /// Submodules stay git's: jj has none.
    nested: std::sync::OnceLock<Option<Store>>,
}

pub(super) fn of(repo: &gix::Repository) -> Result<Store, VcsError> {
    let common_dir = repo.common_dir().to_path_buf();
    let common_dir = std::fs::canonicalize(&common_dir).unwrap_or(common_dir);
    super::pending::recover(&common_dir, &common_dir.join("rwv-jj-refs"), &common_dir)?;
    Ok(std::sync::Arc::new(JjStore {
        id: StoreId::of(&common_dir)?,
        history: JjHistory {
            common_dir: common_dir.clone(),
        },
        nested: std::sync::OnceLock::new(),
        common_dir,
    }))
}

pub(super) fn open(at: &Path) -> Result<Store, VcsError> {
    if !at.exists() {
        return Err(VcsError::not_a_checkout(at));
    }
    of(&gix_at(at)?)
}

fn on_commit(on: &crate::vcs::Birth<'_>) -> CommitId {
    match on {
        crate::vcs::Birth::Detached(at) => at.id().clone(),
        crate::vcs::Birth::OnBranch(found) => found.start().id().clone(),
    }
}

struct Settings<'a> {
    file: &'a gix::config::File,
}

impl Settings<'_> {
    fn one(&self, section: &str, name: &str, key: &str) -> Option<String> {
        self.file
            .string_by(section, Some(name.into()), key)
            .map(|v| v.to_string())
    }

    fn remotes(&self) -> BTreeMap<String, Vec<String>> {
        let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for section in self.file.sections_by_name("remote").into_iter().flatten() {
            if let Some(name) = section.header().subsection_name() {
                found
                    .entry(name.to_string())
                    .or_default()
                    .extend(section.values("url").iter().map(ToString::to_string));
            }
        }
        found
    }

    fn branch(&self, name: &str, tip: CommitId) -> BranchFacts {
        let remote = self.one("branch", name, "remote");
        let merge = self.one("branch", name, "merge");
        let upstream = merge
            .as_deref()
            .and_then(|m| m.strip_prefix(HEADS))
            .map(RawRefName::new);
        let local = remote.as_deref() == Some(".");
        BranchFacts {
            tip,
            takes_in_from: match (&remote, &upstream) {
                (Some(remote), Some(branch)) if !local => Some(Upstream {
                    remote: RemoteHandle::new(remote.clone()),
                    branch: branch.clone(),
                }),
                _ => None,
            },
            takes_in_from_local: upstream.filter(|_| local),
            publishes_to: self
                .one("branch", name, "pushRemote")
                .or_else(|| {
                    self.file
                        .string("remote.pushDefault")
                        .map(|v| v.to_string())
                })
                .or_else(|| remote.filter(|_| merge.is_none()))
                .filter(|name| name != ".")
                .map(RemoteHandle::new),
        }
    }
}

fn named(repo: &gix::Repository, id: gix::ObjectId) -> Named {
    let object = |kind: &str| Named::Object {
        id: id.to_hex().to_string(),
        kind: kind.to_owned(),
    };
    let Ok(found) = repo.find_object(id) else {
        return object("missing object");
    };
    match found.peel_tags_to_end() {
        Ok(end) if end.kind == gix::object::Kind::Commit => Named::Commit(commit_id(end.id)),
        Ok(end) => Named::Object {
            id: end.id.to_hex().to_string(),
            kind: end.kind.to_string(),
        },
        Err(_) => object("missing object"),
    }
}

/// Every checkout of the store, its own first.
pub(super) fn registered(repo: &gix::Repository) -> Result<Vec<Registered>, VcsError> {
    let one = |dir: PathBuf, private: PathBuf, home: bool| {
        let gone = !dir.join(".git").exists();
        let text = head::head_text(&private).unwrap_or_default();
        let holds = head::symbolic(&text);
        Registered {
            at: CommitId::parse(&text).ok(),
            holds: holds.or_else(|| stops::rebasing(&private).filter(|_| !gone)),
            gone,
            home,
            private_dir: Some(private),
            dir,
        }
    };
    let main = repo
        .main_repo()
        .or_failed("open the store's own checkout")?;
    let mut found = Vec::new();
    if let Some(top) = main.workdir() {
        found.push(one(top.to_path_buf(), main.git_dir().to_path_buf(), true));
    }
    let mut linked: Vec<(PathBuf, PathBuf)> = main
        .worktrees()
        .or_failed("list the checkouts")?
        .into_iter()
        .filter_map(|proxy| Some((proxy.base().ok()?, proxy.git_dir().to_path_buf())))
        .collect();
    linked.sort();
    found.extend(
        linked
            .into_iter()
            .map(|(dir, private)| one(dir, private, false)),
    );
    Ok(found)
}

pub(super) fn holders(
    repo: &gix::Repository,
    branch: &RawRefName,
) -> Result<Vec<PathBuf>, VcsError> {
    Ok(registered(repo)?
        .into_iter()
        .filter(|reg| !reg.gone && reg.holds.as_ref() == Some(branch))
        .map(|reg| reg.dir)
        .collect())
}

impl JjStore {
    fn read(&self) -> Result<StoreView, VcsError> {
        let repo = gix_at(&self.common_dir)?;
        let config = repo.config_snapshot();
        let settings = Settings {
            file: config.plumbing(),
        };
        let urls = settings.remotes();
        let remote_names: Vec<String> = urls.keys().cloned().collect();
        let mut remotes: Vec<RemoteFacts> = urls
            .into_iter()
            .map(|(name, urls)| RemoteFacts {
                handle: RemoteHandle::new(name),
                urls,
                copies: BTreeMap::new(),
                default: None,
            })
            .collect();
        let mut view = StoreView::default();
        let mut kept = Kept {
            records: records::keys(&self.common_dir),
            ..Kept::default()
        };
        for r in repo
            .references()
            .or_failed("read the refs")?
            .all()
            .or_failed("read the refs")?
        {
            let r = r.or_failed("read a ref")?;
            let name = r.name().as_bstr().to_string();
            let id = match r.target() {
                gix::refs::TargetRef::Object(id) => id.to_owned(),
                gix::refs::TargetRef::Symbolic(target) => {
                    let remote = name
                        .strip_prefix("refs/remotes/")
                        .and_then(|tracked| tracked.strip_suffix("/HEAD"));
                    if let Some(facts) =
                        remotes.iter_mut().find(|r| Some(r.handle.name()) == remote)
                    {
                        facts.default = crate::vcs::RemoteDefaultBranch::from_symref_target(
                            &target.as_bstr().to_string(),
                            &format!("refs/remotes/{}/", facts.handle.name()),
                        );
                    }
                    continue;
                }
            };
            if let Some(branch) = name.strip_prefix(HEADS) {
                view.branches.insert(
                    RawRefName::new(branch),
                    settings.branch(branch, commit_id(id)),
                );
            } else if let Some((remote, branch)) = name
                .strip_prefix("refs/remotes/")
                .and_then(|t| split_remote(t, &remote_names).or_else(|| t.split_once('/')))
                .filter(|(_, branch)| !branch.is_empty())
            {
                let at = match remotes.iter().position(|r| r.handle.name() == remote) {
                    Some(at) => at,
                    None => {
                        remotes.push(RemoteFacts {
                            handle: RemoteHandle::new(remote),
                            urls: Vec::new(),
                            copies: BTreeMap::new(),
                            default: None,
                        });
                        remotes.len() - 1
                    }
                };
                remotes[at]
                    .copies
                    .insert(RawRefName::new(branch), commit_id(id));
            } else if name.starts_with(&format!("{RWV_REF_ROOT}/")) {
                self.keep_ref(&repo, &mut kept, &name, id);
            } else if name.starts_with("refs/jj/") {
                continue;
            } else {
                let (kind, shown) = match name.strip_prefix("refs/tags/") {
                    Some(tag) => (OtherKind::Tag, tag.to_owned()),
                    None if name == "refs/stash" => (OtherKind::SetAsideEdits, String::new()),
                    None => (OtherKind::Other, name.clone()),
                };
                view.others.insert(
                    name,
                    OtherRef {
                        kind,
                        name: shown,
                        names: named(&repo, id),
                    },
                );
            }
        }
        let configured = |key: &str| {
            config
                .string(key)
                .map(|v| v.to_string())
                .filter(|name| remote_names.contains(name))
                .map(RemoteHandle::new)
        };
        view.roles = RemoteRoles {
            new_branches_from: configured("checkout.defaultRemote"),
            url_remote: configured(PROJECT_URL_REMOTE_KEY),
        };
        view.remotes = remotes;
        view.checkouts = registered(&repo)?;
        view.kept = kept;
        Ok(view)
    }

    fn keep_ref(&self, repo: &gix::Repository, kept: &mut Kept, name: &str, id: gix::ObjectId) {
        let tip = match named(repo, id) {
            Named::Commit(tip) => Some(tip),
            Named::Object { .. } => None,
        };
        if let (Some(below), Some(tip)) = (name.strip_prefix(&RwvRef::Backup.prefix()), &tip) {
            kept.backups.push(shared::backup_named(below, tip.clone()));
            return;
        }
        if name.starts_with(&RwvRef::Records.prefix()) {
            return;
        }
        let below = name.strip_prefix(&RwvRef::PreOp.prefix());
        if let (Some(below), Some(tip)) = (below, &tip) {
            if let Some((key, entry)) = shared::savepoint_entry(below, tip.clone()) {
                kept.savepoints.entry(key).or_default().push(entry);
                return;
            }
        }
        kept.unclaimed.push(Unclaimed {
            spelled: name.to_owned(),
            earlier: tip.is_some()
                && (name.starts_with(EARLIER_PRE_ABORT_PREFIX)
                    || below
                        .is_some_and(|b| !b.contains('/') && b.parse::<SavepointKey>().is_ok())),
            tip,
        });
    }

    pub(super) fn session(&self) -> Result<Session, VcsError> {
        Session::open(&home_of(&gix_at(&self.common_dir)?)?)
    }

    fn refuse_held(&self, branch: &RawRefName) -> Result<(), VcsError> {
        match holders(&gix_at(&self.common_dir)?, branch)?.first() {
            Some(dir) => Err(failed(
                format!("move branch {branch}"),
                format!("branch '{branch}' is checked out at {}", dir.display()),
            )),
            None => Ok(()),
        }
    }

    fn delete(&self, proof: &DestroyProof) -> Result<Effect, VcsError> {
        let Some(subject) = proof.branch_subject().filter(|s| s.site == &Site::Local) else {
            return Err(failed("delete a branch", proof.describe()));
        };
        if open(proof.store())?.id() != &self.id {
            return Err(failed(
                "delete a branch",
                "the proof is about another store",
            ));
        }
        let (branch, tip) = (subject.branch.clone(), subject.tip.id().clone());
        self.refuse_held(&branch)?;
        self.session()?.move_refs(
            "rwv: delete a branch",
            &[RefMove::branch(&branch, Some(&tip), None)],
            std::slice::from_ref(&tip),
        )?;
        super::present::config::drop_branch_section(&self.common_dir, branch.as_str())?;
        Ok(Effect::Branch {
            name: branch,
            from: Some(tip),
            to: None,
        })
    }
}

impl StoreOps for JjStore {
    fn id(&self) -> &StoreId {
        &self.id
    }

    fn shared_dir(&self) -> &Path {
        &self.common_dir
    }

    fn history(&self) -> &dyn History {
        &self.history
    }

    fn display_names(&self, seen: &StoreView, at: &[CommitId]) -> BTreeMap<CommitId, String> {
        let mut names: BTreeMap<CommitId, String> = BTreeMap::new();
        for tag in seen.others.values().filter(|o| o.kind == OtherKind::Tag) {
            let Named::Commit(commit) = &tag.names else {
                continue;
            };
            if !at.contains(commit) || shared::is_transient_tag(&tag.name) {
                continue;
            }
            let better = match names.get(commit) {
                None => true,
                Some(held) => {
                    crate::vcs::is_release_shape_name(&tag.name)
                        && !crate::vcs::is_release_shape_name(held)
                }
            };
            if better {
                names.insert(commit.clone(), tag.name.clone());
            }
        }
        names
    }

    fn view(&self) -> Result<StoreView, VcsError> {
        self.read()
    }

    fn move_branch(&self, m: BranchMove) -> Result<Effect, VcsError> {
        let (branch, expect, to, warrant) = match m {
            BranchMove::Gone(proof) => return self.delete(&proof),
            BranchMove::Tip {
                branch,
                expect,
                to,
                warrant,
            } => (branch, expect, to, warrant),
        };
        let refused = |why: &str| failed(format!("move branch {branch}"), why);
        let (from, leaves) = match (&expect, &warrant) {
            (Expect::Absent, MoveWarrant::Birth) => (None, Vec::new()),
            (Expect::Tip(from), MoveWarrant::FastForward) => {
                if !self.history().is_ancestor(from, &to)? {
                    return Err(refused("not a fast-forward"));
                }
                (Some(from.clone()), Vec::new())
            }
            (Expect::Tip(from), MoveWarrant::Kept(kept)) => {
                if kept.backup().tip.id() != from || kept.store() != &self.id {
                    return Err(VcsError::refused(&self.common_dir, Why::Moved));
                }
                (Some(from.clone()), vec![from.clone()])
            }
            _ => return Err(refused("nothing warrants it")),
        };
        if from.is_some() {
            self.refuse_held(&branch)?;
        }
        self.session()?.move_refs(
            "rwv: move a branch",
            &[RefMove::branch(&branch, from.as_ref(), Some(&to))],
            &leaves,
        )?;
        Ok(Effect::Branch {
            name: branch,
            from,
            to: Some(to),
        })
    }

    fn push(&self, _p: Publish) -> Result<Effect, VcsError> {
        Err(not_built("StoreOps::push"))
    }

    fn set_takes_in_from(
        &self,
        branch: &RawRefName,
        expect: Option<&Upstream>,
        to: Option<&Upstream>,
    ) -> Result<Effect, VcsError> {
        let now = self.read()?.takes_in_from(branch).cloned();
        if now.as_ref() != expect {
            return Err(failed(
                format!("set what {branch} takes in from"),
                "it takes in from another now",
            ));
        }
        config::set_upstream(
            &self.common_dir,
            branch.as_str(),
            to.map(|u| (u.remote.name(), format!("{HEADS}{}", u.branch))),
        )?;
        Ok(Effect::Upstream {
            branch: branch.clone(),
            to: to.cloned(),
        })
    }

    fn rename_branch(
        &self,
        _from: &RawRefName,
        _to: &RawRefName,
        _expect: &CommitId,
    ) -> Result<Effect, VcsError> {
        Err(not_built("StoreOps::rename_branch"))
    }

    fn keep(
        &self,
        source: &BackupSource,
        tip: &CommitId,
        mark: Option<RestorePointMark>,
    ) -> Result<(BackupWitness, Effect), VcsError> {
        records::keep(&self.id, &self.common_dir, source, tip, mark)
    }

    fn drop_backup(&self, w: BackupWitness, proof: &DestroyProof) -> Result<Effect, VcsError> {
        let about = proof.backup_subject().is_some_and(|b| {
            b.store() == &self.id && b.backup().name == w.backup().name && w.store() == &self.id
        });
        match about {
            true => records::drop_backup(&self.common_dir, &w),
            false => Err(failed("drop a restore point", proof.describe())),
        }
    }

    fn guard_backups(
        &self,
        names: &[crate::vcs::BackupName],
    ) -> Result<Vec<crate::vcs::BackupGuard>, VcsError> {
        Ok(names
            .iter()
            .map(|name| crate::vcs::BackupGuard {
                name: name.clone(),
                held: None,
                sole_home: false,
            })
            .collect())
    }

    fn file_savepoints(
        &self,
        key: &SavepointKey,
        filing: &[SavepointFiling],
    ) -> Result<Effect, VcsError> {
        records::file_savepoints(&self.common_dir, key, filing)
    }

    fn drop_savepoints(
        &self,
        key: &SavepointKey,
        which: SavepointDrop,
    ) -> Result<Effect, VcsError> {
        records::drop_savepoints(&self.id, &self.common_dir, key, which)
    }

    /// The network is git's: jj-lib runs `git fetch` as this does.
    fn fetch(
        &self,
        _claim: &crate::fetch_claim::FetchClaim,
        only: Option<&[RemoteHandle]>,
        superseded: crate::vcs::Superseded,
    ) -> Result<(crate::vcs::PruningFetch, Effect), VcsError> {
        let home = home_of(&gix_at(&self.common_dir)?)?;
        shared::fetch_pruning(&home, only, superseded)
    }

    fn take_from(&self, from: &dyn StoreOps, tips: &[CommitId]) -> Result<(), VcsError> {
        match from.id() == &self.id || tips.is_empty() {
            true => Ok(()),
            false => Err(not_built("StoreOps::take_from")),
        }
    }

    fn drop_unclaimed(&self, _unclaimed: &Unclaimed) -> Result<Effect, VcsError> {
        Err(not_built("StoreOps::drop_unclaimed"))
    }

    fn linked(&self) -> Option<&dyn crate::vcs::LinkedCheckouts> {
        Some(self)
    }

    fn nested(&self) -> Option<&dyn crate::vcs::NestedCheckouts> {
        self.nested
            .get_or_init(|| shared::GitVcs.open_store(&self.common_dir).ok())
            .as_ref()?
            .nested()
    }

    fn url_remote(
        &self,
        seen: &StoreView,
        url: &crate::registry::CloneUrl,
    ) -> crate::vcs::UrlRemote {
        shared::url_remote(seen, url)
    }

    fn add_remote(
        &self,
        _absent: &crate::vcs::AbsentRemote,
    ) -> Result<(RemoteHandle, Effect), VcsError> {
        Err(not_built("StoreOps::add_remote"))
    }

    fn repoint_remote(
        &self,
        _seen: &RemoteFacts,
        _url: &crate::registry::CloneUrl,
    ) -> Result<Effect, VcsError> {
        Err(not_built("StoreOps::repoint_remote"))
    }

    fn record(
        &self,
        key: &crate::vcs::RecordKey,
    ) -> Result<Option<crate::vcs::OpRecord>, VcsError> {
        records::record(&self.common_dir, key)
    }

    fn release(
        &self,
        key: &crate::vcs::RecordKey,
        which: crate::vcs::RecordRelease,
    ) -> Result<Effect, VcsError> {
        records::release(&self.id, &self.common_dir, key, which)
    }

    fn plan_restore(
        &self,
        targets: Vec<crate::vcs::RestoreTarget>,
    ) -> Result<crate::vcs::RestorePlan, VcsError> {
        super::restore::plan(self, targets)
    }

    fn restore(
        &self,
        plan: crate::vcs::RestorePlan,
        _consent: &crate::vcs::RestoreConsent,
    ) -> Result<crate::vcs::Restored, VcsError> {
        super::restore::restore(self, plan)
    }

    fn write_commit(&self, commit: crate::vcs::NewCommit<'_>) -> Result<CommitId, VcsError> {
        integrate::write_commit(&self.session()?, commit)
    }

    fn compose_rewrites(
        &self,
        key: &crate::vcs::RecordKey,
        rewrites: &[(CommitId, Option<CommitId>)],
        tip: &CommitId,
    ) -> Result<Effect, VcsError> {
        records::compose(&self.common_dir, key, rewrites, tip)
    }
}

impl crate::vcs::LinkedCheckouts for JjStore {
    fn create_checkout(
        &self,
        dir: &Path,
        on: crate::vcs::Birth<'_>,
        files: crate::vcs::CheckoutFiles,
        _key: Option<&crate::vcs::RecordKey>,
    ) -> Result<crate::vcs::Born, VcsError> {
        use crate::vcs::{Birth, CheckoutFiles, On, Placed, RefOrigin};
        let mut session = self.session()?;
        let made = std::process::Command::new("git")
            .args(["worktree", "add", "--quiet", "--no-checkout", "--detach"])
            .arg(dir)
            .arg(on_commit(&on).as_str())
            .current_dir(&self.common_dir)
            .output()
            .or_failed("make a git worktree")?;
        if !made.status.success() {
            return Err(failed(
                "make a git worktree",
                String::from_utf8_lossy(&made.stderr),
            ));
        }
        let (to, moves, origin) = match on {
            Birth::Detached(at) => (
                On::Detached {
                    at: at.id().clone(),
                },
                Vec::new(),
                None,
            ),
            Birth::OnBranch(found) => {
                let name = found.name().clone();
                let repo = gix_at(&self.common_dir)?;
                let tip = head::tip(&repo, &format!("{HEADS}{name}"))?;
                let (origin, moves) = match &tip {
                    Some(_) => (RefOrigin::Adopted, Vec::new()),
                    None => (
                        RefOrigin::Authored,
                        vec![RefMove::branch(&name, None, Some(found.start().id()))],
                    ),
                };
                let tip = Some(tip.unwrap_or_else(|| found.start().id().clone()));
                (On::Branch { name, tip }, moves, Some(origin))
            }
        };
        let effect = moves
            .first()
            .zip(to.branch())
            .map(|(m, name)| Effect::Branch {
                name: name.clone(),
                from: None,
                to: m.to.clone(),
            });
        session.move_refs("rwv: make a branch", &moves, &[])?;
        Session::born(dir, &to)?;
        let mut effects = vec![Effect::Checkouts(registered(&gix_at(&self.common_dir)?)?)];
        effects.extend(effect);
        Ok(crate::vcs::Born {
            ref_origin: origin,
            effect: Effect::Many(effects),
            placed: match files {
                CheckoutFiles::Placed(_) => Some(Placed::default()),
                CheckoutFiles::Written => None,
            },
        })
    }

    fn remove_checkout(
        &self,
        c: crate::vcs::Checkout,
        seen: &crate::vcs::CheckoutView,
        _key: Option<&crate::vcs::RecordKey>,
    ) -> Result<crate::vcs::Removed, VcsError> {
        let dir = c.dir().to_path_buf();
        let private = c.private_dir()?.to_path_buf();
        if private == self.common_dir {
            return Err(failed("remove a checkout", "the store lives in it"));
        }
        if private.join("locked").exists() {
            return Err(failed("remove a checkout", "git worktree lock holds it"));
        }
        let detached = seen
            .on
            .branch()
            .is_none()
            .then(|| seen.on.commit())
            .flatten();
        let kept = match records::keep_files(&self.id, &dir, seen, None, &[])? {
            Some((kept, _)) => Some(kept),
            None => match detached {
                Some(at) if records::unreached(&gix_at(&dir)?, at)? => {
                    Some(self.keep(&BackupSource::DetachedHead, at, None)?.0)
                }
                _ => None,
            },
        };
        if dir.join(".jj").exists() {
            Session::open(&dir)?.forget_workspace()?;
        }
        std::fs::remove_dir_all(&dir).or_failed("remove a checkout")?;
        std::fs::remove_dir_all(&private).or_failed("remove a checkout")?;
        let kept = kept.map(|k| k.backup().clone());
        let mut effects = vec![Effect::Checkouts(registered(&gix_at(&self.common_dir)?)?)];
        effects.extend(kept.iter().map(|entry| Effect::Backup {
            entry: entry.clone(),
            kept: true,
        }));
        Ok(crate::vcs::Removed {
            kept,
            effect: Effect::Many(effects),
        })
    }

    fn repair_registrations(
        &self,
        repair: crate::vcs::RegistrationRepair<'_>,
    ) -> Result<(crate::vcs::Repaired, Effect), VcsError> {
        use crate::vcs::{RegistrationPrune, RegistrationRepair, Repaired};
        let RegistrationRepair::DropGone { checkout } = repair else {
            return Err(not_built("LinkedCheckouts::repair_registrations"));
        };
        let repo = gix_at(&self.common_dir)?;
        let at = CanonicalPath::of(checkout);
        let found = registered(&repo)?
            .into_iter()
            .find(|reg| !reg.home && CanonicalPath::of(&reg.dir) == at);
        let left = match found {
            None => Repaired::Left(RegistrationPrune::NotRegistered),
            Some(_) if checkout.exists() => Repaired::Left(RegistrationPrune::DirectoryPresent),
            Some(reg) => {
                let private = reg
                    .private_dir
                    .expect("a linked checkout is registered in one");
                match private.join("locked").exists() {
                    true => Repaired::Left(RegistrationPrune::Locked),
                    false => {
                        std::fs::remove_dir_all(&private).or_failed("drop a registration")?;
                        Repaired::Done
                    }
                }
            }
        };
        Ok((
            left,
            Effect::Checkouts(registered(&gix_at(&self.common_dir)?)?),
        ))
    }

    fn recover(
        &self,
        _dir: &Path,
        _how: crate::vcs::RecoverHow,
    ) -> Result<(crate::vcs::LinkedRecovered, Effect), VcsError> {
        Ok((
            crate::vcs::LinkedRecovered::NothingInterrupted,
            Effect::none(),
        ))
    }
}
