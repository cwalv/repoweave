//! A store: its refs, remotes, checkouts and settings read from git's files,
//! its branches moved as jj operations.

use super::change::{CheckoutChange, Edits, Stand, Stop, StoreChange};
use super::engine::{home_of, Session};
use super::history::JjHistory;
use super::present::head::{self, RefMove, HEADS};
use super::present::{config, stops};
use super::write::Said;
use super::{commit_id, failed, gix_at, integrate, recording, records, OrFailed};
use crate::git::shared::{
    self, split_remote, RwvRef, EARLIER_PRE_ABORT_PREFIX, PROJECT_URL_REMOTE_KEY, RWV_REF_ROOT,
};
use crate::op_state::SavepointKey;
use crate::path_spelling::CanonicalPath;
use crate::vcs::Vcs as _;
use crate::vcs::{
    BackupSource, BackupWitness, BranchFacts, BranchMove, CommitId, DestroyProof, Effect, Expect,
    History, Kept, MoveWarrant, Named, On, OtherKind, OtherRef, Publish, RawRefName, Registered,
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
    super::pending::recover(&common_dir)?;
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
    fn require_registration_of(&self, dir: &Path, private: &Path) -> Result<(), VcsError> {
        let registrations = CanonicalPath::of(&self.common_dir.join("worktrees"));
        if !registrations.contains(&CanonicalPath::of(private)) {
            return Err(failed(
                "remove a checkout",
                &format!(
                    "its git directory {} is not this store's",
                    private.display()
                ),
            ));
        }
        let points_back = std::fs::read_to_string(private.join("gitdir"))
            .ok()
            .and_then(|recorded| {
                private
                    .join(recorded.trim())
                    .parent()
                    .map(Path::to_path_buf)
            })
            .is_some_and(|recorded| CanonicalPath::of(&recorded).same_directory(dir));
        if !points_back {
            return Err(failed(
                "remove a checkout",
                &format!(
                    "its git directory {} does not point back at it",
                    private.display()
                ),
            ));
        }
        Ok(())
    }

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
        let held = [RwvRef::Records, RwvRef::Log];
        if held.iter().any(|ns| name.starts_with(&ns.prefix())) {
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
        Session::of_store(&self.common_dir)
    }

    /// The checkout the store lives in; the store's own directory where it is bare.
    fn run_in(&self) -> Result<PathBuf, VcsError> {
        let repo = gix_at(&self.common_dir)?;
        let main = repo
            .main_repo()
            .or_failed("open the store's own checkout")?;
        Ok(main
            .workdir()
            .map_or_else(|| self.common_dir.clone(), Path::to_path_buf))
    }

    /// The store as git's backend reads it, which runs the network.
    fn git(&self) -> Result<Store, VcsError> {
        shared::GitVcs.open_store(&self.run_in()?)
    }

    /// Bring what git did to the store's refs into jj's view, where jj has a
    /// checkout to keep it in.
    fn take_in_git_refs(&self) -> Result<(), VcsError> {
        match gix_at(&self.common_dir)?
            .main_repo()
            .or_failed("open the store's own checkout")?
            .workdir()
        {
            Some(_) => self.session().map(drop),
            None => Ok(()),
        }
    }

    fn rename_refs(
        &self,
        repo: &gix::Repository,
        from: &RawRefName,
        to: &RawRefName,
        tip: &CommitId,
    ) -> Result<(), VcsError> {
        let stood = |name: &RawRefName| On::Branch {
            name: name.clone(),
            tip: Some(tip.clone()),
        };
        let (was, now) = (stood(from), stood(to));
        let moves = [
            RefMove::branch(from, Some(tip), None),
            RefMove::branch(to, None, Some(tip)),
        ];
        let message = format!("Branch: renamed {HEADS}{from} to {HEADS}{to}");
        let held: Vec<Registered> = registered(repo)?
            .into_iter()
            .filter(|reg| !reg.gone && reg.holds.as_ref() == Some(from))
            .collect();
        let change = StoreChange {
            refs: moves.to_vec(),
            checkouts: held
                .iter()
                .map(|reg| CheckoutChange {
                    dir: reg.dir.clone(),
                    from: Stand::of(&was),
                    to: Stand::of(&now),
                    edits: Edits::Stay,
                    stop: Stop::Stays,
                    clears: Vec::new(),
                    takes: None,
                })
                .collect(),
            ..StoreChange::default()
        };
        let logs = self.common_dir.join("logs");
        let (old_log, new_log) = (
            logs.join(format!("{HEADS}{from}")),
            logs.join(format!("{HEADS}{to}")),
        );
        let carried_log = std::fs::read(&old_log).ok();
        if let Some(log) = &carried_log {
            if let Some(dir) = new_log.parent() {
                std::fs::create_dir_all(dir).or_failed("carry the reflog")?;
            }
            std::fs::write(&new_log, log).or_failed("carry the reflog")?;
        }
        let said = Said {
            log: Some(message.clone()),
            ..Said::of(&message)
        };
        let moved = self
            .session()
            .and_then(|mut session| session.write(&change, said).map_err(VcsError::from));
        if moved.is_err()
            && carried_log.is_some()
            && head::tip(repo, &format!("{HEADS}{to}"))?.is_none()
        {
            let _ = std::fs::remove_file(&new_log);
        }
        moved
    }

    fn drop_gone(&self, checkout: &Path) -> Result<crate::vcs::Repaired, VcsError> {
        use crate::vcs::{RegistrationPrune, Repaired};
        let found = registered(&gix_at(&self.common_dir)?)?
            .into_iter()
            .find(|reg| !reg.home && CanonicalPath::of(&reg.dir) == CanonicalPath::of(checkout));
        Ok(match found {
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
        })
    }

    /// The checkouts a repair moved, whose jj workspaces must follow.
    fn moved_by(
        &self,
        repair: crate::vcs::RegistrationRepair<'_>,
    ) -> Result<Vec<PathBuf>, VcsError> {
        use crate::vcs::RegistrationRepair as R;
        Ok(match repair {
            R::Reattach { checkout }
            | R::RegisterInPlace { checkout, .. }
            | R::RecordMoved { checkout } => vec![checkout.to_path_buf()],
            R::StoreMoved => registered(&gix_at(&self.common_dir)?)?
                .into_iter()
                .filter(|reg| !reg.home && !reg.gone)
                .map(|reg| reg.dir)
                .collect(),
            R::DropGone { .. } | R::ReleaseHold { .. } => Vec::new(),
        })
    }

    /// Point each checkout's jj workspace at the store's `.jj/repo`, and the
    /// store's record of the workspace at the checkout.
    fn relink_jj(&self, checkouts: &[PathBuf]) -> Result<(), VcsError> {
        use jj_lib::file_util::{canonicalize, path_to_bytes, relative_path, slash_path};
        let Ok(target) = canonicalize(self.run_in()?.join(".jj").join("repo")) else {
            return Ok(());
        };
        let mut session = None;
        for checkout in checkouts {
            let link = checkout.join(".jj").join("repo");
            if !link.is_file() {
                continue;
            }
            let linked = gix_at(checkout)?;
            let name = linked
                .git_dir()
                .file_name()
                .expect("a linked checkout's private directory is named")
                .to_string_lossy()
                .into_owned();
            let workspace =
                canonicalize(checkout.join(".jj")).or_failed("relink jj's workspace")?;
            let toward = relative_path(&workspace, &target);
            let toward = slash_path(&toward);
            let bytes = path_to_bytes(&toward).or_failed("relink jj's workspace")?;
            if std::fs::read(&link).ok().as_deref() != Some(bytes) {
                crate::durable_file::replace(&link, bytes).or_failed("relink jj's workspace")?;
            }
            let session = match &mut session {
                Some(session) => session,
                none => none.insert(self.session()?),
            };
            session
                .repo
                .loader()
                .workspace_store()
                .add(
                    jj_lib::ref_name::WorkspaceName::new(&name),
                    &canonicalize(checkout).or_failed("relink jj's workspace")?,
                )
                .or_failed("relink jj's workspace")?;
        }
        Ok(())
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

    fn push(&self, p: Publish) -> Result<Effect, VcsError> {
        let pushed = self.git()?.push(p)?;
        match self.take_in_git_refs() {
            Ok(()) => Ok(pushed),
            Err(cause) => Err(VcsError::after_write(&self.common_dir, pushed, cause)),
        }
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
        from: &RawRefName,
        to: &RawRefName,
        expect: &CommitId,
    ) -> Result<Effect, VcsError> {
        let refused = |why: String| failed(format!("rename branch {from}"), why);
        let repo = gix_at(&self.common_dir)?;
        if head::tip(&repo, &format!("{HEADS}{to}"))?.is_some() {
            return Err(refused(format!(
                "a local branch named '{to}' already exists"
            )));
        }
        match head::tip(&repo, &format!("{HEADS}{from}"))? {
            Some(tip) if &tip == expect => {}
            now => {
                return Err(refused(format!(
                    "'{from}' is at {}, not {}",
                    now.map_or("nothing".to_owned(), |tip| tip.short().to_owned()),
                    expect.short()
                )))
            }
        }
        let renamed = Effect::Renamed {
            from: from.clone(),
            to: to.clone(),
        };
        self.rename_refs(&repo, from, to, expect)?;
        match config::rename_branch_section(&self.common_dir, from.as_str(), to.as_str()) {
            Ok(()) => Ok(renamed),
            Err(cause) => Err(VcsError::after_write(&self.common_dir, renamed, cause)),
        }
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
        super::checkout::backups::guard(&gix_at(&self.common_dir)?, names)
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
            false => self.git()?.take_from(from, tips),
        }
    }

    fn drop_unclaimed(&self, unclaimed: &Unclaimed) -> Result<Effect, VcsError> {
        let refused = |why: String| {
            failed(
                "drop an unclaimed ref",
                format!("{}: {why}", unclaimed.spelled),
            )
        };
        if !unclaimed.spelled.starts_with(&format!("{RWV_REF_ROOT}/")) {
            return Err(refused("it is outside rwv's namespace".to_owned()));
        }
        let Some(tip) = &unclaimed.tip else {
            return Err(refused(
                "it names no commit, so no restore point can keep what it holds".to_owned(),
            ));
        };
        let mut effects = Vec::new();
        if records::unreached(&gix_at(&self.common_dir)?, tip)? {
            effects.push(self.keep(&BackupSource::DetachedHead, tip, None)?.1);
        }
        crate::test_pause::point("unclaimed-ref-kept");
        head::move_refs_marked(
            &self.run_in()?,
            &[RefMove {
                name: unclaimed.spelled.clone(),
                from: Some(tip.clone()),
                to: None,
            }],
            "rwv: drop an unclaimed ref",
        )?;
        effects.push(Effect::UnclaimedDropped(unclaimed.spelled.clone()));
        Ok(Effect::Many(effects))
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
        absent: &crate::vcs::AbsentRemote,
    ) -> Result<(RemoteHandle, Effect), VcsError> {
        let url = absent.url().as_str();
        config::add_remote(&self.common_dir, absent.remote().name(), url)?;
        Ok((
            absent.remote().clone(),
            Effect::RemoteAdded(RemoteFacts {
                handle: absent.remote().clone(),
                urls: vec![url.to_owned()],
                copies: BTreeMap::new(),
                default: None,
            }),
        ))
    }

    fn repoint_remote(
        &self,
        seen: &RemoteFacts,
        url: &crate::registry::CloneUrl,
    ) -> Result<Effect, VcsError> {
        config::repoint_remote(&self.common_dir, seen.handle.name(), url.as_str())?;
        Ok(Effect::RemoteAdded(RemoteFacts {
            handle: seen.handle.clone(),
            urls: vec![url.as_str().to_owned()],
            copies: seen.copies.clone(),
            default: seen.default.clone(),
        }))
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
        let at = on_commit(&on).clone();
        let said = recording::makes_checkout(&self.common_dir, dir, &at)?;
        let made = std::process::Command::new("git")
            .envs(super::hold::told())
            .args(["worktree", "add", "--quiet", "--no-checkout", "--detach"])
            .arg(dir)
            .arg(at.as_str())
            .current_dir(&self.common_dir)
            .output()
            .or_failed("make a git worktree")?;
        let known_as = match made.status.success() {
            true => Some(super::revert::checkout_name(dir)?),
            false => None,
        };
        recording::made_instead(&self.common_dir, &said, &at, known_as.as_deref())?;
        if known_as.is_none() {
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
        self.require_registration_of(&dir, &private)?;
        if private.join("locked").exists() {
            return Err(failed("remove a checkout", "git worktree lock holds it"));
        }
        let detached = seen
            .on
            .branch()
            .is_none()
            .then(|| seen.on.commit())
            .flatten();
        let mut takes = None;
        let kept = match records::keep_files(&self.id, &dir, seen, None, &[])? {
            Some((kept, _)) => {
                takes = Some(kept.backup().tip.id().clone());
                Some(kept)
            }
            None => match detached {
                Some(at) if records::unreached(&gix_at(&dir)?, at)? => {
                    Some(self.keep(&BackupSource::DetachedHead, at, None)?.0)
                }
                _ => None,
            },
        };
        recording::removes_checkout(&self.common_dir, &private, takes.as_ref(), || {
            if dir.join(".jj").exists() {
                Session::open(&dir)?.forget_workspace()?;
            }
            std::fs::remove_dir_all(&dir).or_failed("remove a checkout")?;
            std::fs::remove_dir_all(&private).or_failed("remove a checkout")
        })?;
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
        use crate::vcs::{RegistrationRepair, Repaired};
        let repaired = match repair {
            RegistrationRepair::DropGone { checkout } => self.drop_gone(checkout)?,
            _ => {
                let git = self.git()?;
                let linked = git
                    .linked()
                    .ok_or_else(|| failed("repair registrations", "the store has no checkouts"))?;
                let (repaired, _) = linked.repair_registrations(repair)?;
                if repaired == Repaired::Done {
                    self.relink_jj(&self.moved_by(repair)?)?;
                }
                repaired
            }
        };
        Ok((
            repaired,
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
