use super::{
    git_dir_link, handle, local_branch, ref_savepoint_ref, Absent, FiledSavepoint, GitDirLink,
    GitVcs, RwvRef, Saved, SavedCheckout, LOCAL_BRANCH_NAMESPACE,
};
use crate::op_state::SavepointKey;
use crate::path_spelling::printed_path;
use crate::vcs::{
    BackupSource, BranchFacts, BranchMove, CommitId, DestroyProof, Effect, Expect, Kept,
    MoveWarrant, Named, On, OtherKind, OtherRef, Publish, Pushed, RawRefName, Registered,
    RemoteFacts, RemoteHandle, RemoteRoles, RemoteTracking, Replace, SavepointDrop, SavepointEntry,
    SavepointFiling, Site, StoreId, StoreView, Unclaimed, Upstream, VcsError,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const REMOTE_TRACKING_ROOT: &str = "refs/remotes/";

#[derive(Default)]
struct BranchSettings {
    remote: Option<String>,
    merge: Option<String>,
    push_remote: Option<String>,
}

#[derive(Default)]
struct Settings {
    branches: BTreeMap<String, BranchSettings>,
    remotes: BTreeMap<String, Vec<String>>,
    push_default: Option<String>,
    default_remote: Option<String>,
    url_remote: Option<String>,
}

/// Which of a key's starting states a drop takes: every one, as the seam asks, or,
/// inside the backend's own restore, the one entry it has just put back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Dropped {
    Every(SavepointDrop),
    Checkout,
    Branch(RawRefName),
}

impl GitVcs {
    pub(super) fn store_view(run_in: &Path) -> Result<StoreView, VcsError> {
        let settings = Self::settings(run_in)?;
        let remote_names: Vec<String> = settings.remotes.keys().cloned().collect();
        let mut remotes: Vec<RemoteFacts> = settings
            .remotes
            .iter()
            .map(|(name, urls)| RemoteFacts {
                handle: RemoteHandle::new(name.clone()),
                urls: urls.clone(),
                copies: BTreeMap::new(),
                default: None,
            })
            .collect();
        let mut branches = BTreeMap::new();
        let mut kept = Kept::default();
        let savepoint_prefix = RwvRef::PreOp.prefix();
        let backup_prefix = RwvRef::Backup.prefix();
        let records_prefix = RwvRef::Records.prefix();
        let entries_prefix = RwvRef::Entries.prefix();
        let rwv_root = format!("{}/", super::rwv_ref::ROOT);
        let mut unclassified: Vec<(String, String)> = Vec::new();
        let mut defaults: Vec<(String, String)> = Vec::new();
        let listing = Self::run(
            [
                "for-each-ref",
                "--format=%(objectname) %(symref)|%(refname)",
            ],
            run_in,
        )?;
        for line in listing.lines().filter(|l| !l.is_empty()) {
            let Some((fields, refname)) = line.split_once('|') else {
                return Err(unreadable(run_in, line));
            };
            let Some((oid, symref)) = fields.split_once(' ') else {
                return Err(unreadable(run_in, line));
            };
            if !symref.is_empty() {
                if let Some(remote) = refname
                    .strip_prefix(REMOTE_TRACKING_ROOT)
                    .and_then(|tracked| tracked.strip_suffix("/HEAD"))
                {
                    defaults.push((remote.to_owned(), symref.to_owned()));
                }
                continue;
            }
            let classified = refname.starts_with(LOCAL_BRANCH_NAMESPACE)
                || refname.starts_with(REMOTE_TRACKING_ROOT)
                || refname.starts_with(&rwv_root);
            if !classified {
                unclassified.push((refname.to_owned(), oid.to_owned()));
                continue;
            }
            let Ok(tip) = CommitId::parse(oid) else {
                return Err(unreadable(run_in, line));
            };
            if let Some(name) = refname.strip_prefix(LOCAL_BRANCH_NAMESPACE) {
                let own = settings.branches.get(name);
                branches.insert(
                    RawRefName::new(name),
                    BranchFacts {
                        tip,
                        takes_in_from: own.and_then(BranchSettings::upstream),
                        takes_in_from_local: own.and_then(BranchSettings::local_upstream),
                        publishes_to: own
                            .and_then(|b| b.push_remote.clone())
                            .or_else(|| settings.push_default.clone())
                            .or_else(|| {
                                own.filter(|b| b.merge.is_none())
                                    .and_then(|b| b.remote.clone())
                            })
                            .filter(|name| name != ".")
                            .map(RemoteHandle::new),
                    },
                );
            } else if let Some(tracked) = refname.strip_prefix(REMOTE_TRACKING_ROOT) {
                let Some((remote, branch)) = split_remote(tracked, &remote_names)
                    .or_else(|| tracked.split_once('/'))
                    .filter(|(_, branch)| !branch.is_empty())
                else {
                    unclassified.push((refname.to_owned(), oid.to_owned()));
                    continue;
                };
                if !remotes.iter().any(|r| r.handle.name() == remote) {
                    remotes.push(RemoteFacts {
                        handle: RemoteHandle::new(remote),
                        urls: Vec::new(),
                        copies: BTreeMap::new(),
                        default: None,
                    });
                }
                if let Some(facts) = remotes.iter_mut().find(|r| r.handle.name() == remote) {
                    facts.copies.insert(RawRefName::new(branch), tip);
                }
            } else if let Some(below) = refname.strip_prefix(&backup_prefix) {
                kept.backups.push(Self::backup_named(below, tip));
            } else if let Some(below) = refname.strip_prefix(&records_prefix) {
                if let Some(key) = op_record_key(below) {
                    kept.records.push(key);
                }
            } else if let Some(below) = refname.strip_prefix(&savepoint_prefix) {
                match savepoint_entry(below, tip.clone()) {
                    Some((key, entry)) => kept.savepoints.entry(key).or_default().push(entry),
                    None => kept.unclaimed.push(Unclaimed {
                        spelled: refname.to_owned(),
                        tip: Some(tip),
                        earlier: !below.contains('/') && below.parse::<SavepointKey>().is_ok(),
                    }),
                }
            } else if !refname.starts_with(&entries_prefix) {
                kept.unclaimed.push(Unclaimed {
                    spelled: refname.to_owned(),
                    tip: Some(tip),
                    earlier: refname.starts_with(super::rwv_ref::EARLIER_PRE_ABORT_PREFIX),
                });
            }
        }
        let common = super::topology::of(run_in)?.common_dir.clone();
        for (dir, private) in super::restore_backup::checkouts(&common) {
            if let Ok(Some(record)) = super::checkout_record::read(&private) {
                kept.records
                    .push(crate::vcs::RecordKey::Checkout { dir, id: record.id });
            }
        }
        Self::commits_only(run_in, &mut kept.unclaimed)?;
        for (remote, target) in defaults {
            if let Some(facts) = remotes.iter_mut().find(|r| r.handle.name() == remote) {
                facts.default = crate::vcs::RemoteDefaultBranch::from_symref_target(
                    &target,
                    &super::remote_tracking_namespace(&facts.handle),
                );
            }
        }
        let configured = |name: &Option<String>| {
            name.as_ref()
                .filter(|name| settings.remotes.contains_key(*name))
                .map(RemoteHandle::new)
        };
        let roles = RemoteRoles {
            new_branches_from: configured(&settings.default_remote),
            url_remote: configured(&settings.url_remote),
        };
        Ok(StoreView {
            branches,
            remotes,
            checkouts: Self::registered(run_in)?,
            kept,
            others: Self::others(run_in, unclassified)?,
            roles,
            linked_writes: Vec::new(),
        })
    }

    /// What each of `refs` names, through any tag, read in one batch: an object
    /// the store lacks is named as missing, never refused, so one broken ref
    /// does not hide the store.
    pub(super) fn others(
        run_in: &Path,
        refs: Vec<(String, String)>,
    ) -> Result<BTreeMap<String, OtherRef>, VcsError> {
        if refs.is_empty() {
            return Ok(BTreeMap::new());
        }
        let objects: std::collections::BTreeSet<&str> =
            refs.iter().map(|(_, oid)| oid.as_str()).collect();
        let asked: String = objects.iter().map(|oid| format!("{oid}^{{}}\n")).collect();
        let answers = Self::run_with_stdin(
            ["cat-file", "--batch-check=%(objectname) %(objecttype)"],
            run_in,
            asked.as_bytes(),
        )?;
        let mut named: BTreeMap<String, Named> = BTreeMap::new();
        for (oid, answer) in objects.iter().zip(answers.lines()) {
            let names = match answer.split_once(' ') {
                Some((id, "commit")) => {
                    Named::Commit(CommitId::parse(id).map_err(|_| unreadable(run_in, answer))?)
                }
                Some((id, kind)) if !answer.ends_with(" missing") => Named::Object {
                    id: id.to_owned(),
                    kind: kind.to_owned(),
                },
                _ => Named::Object {
                    id: (*oid).to_owned(),
                    kind: "missing object".to_owned(),
                },
            };
            named.insert((*oid).to_owned(), names);
        }
        refs.into_iter()
            .map(|(refname, oid)| {
                let names = named.get(&oid).cloned().unwrap_or(Named::Object {
                    id: oid.clone(),
                    kind: "missing object".to_owned(),
                });
                let itself = CommitId::parse(&oid).map_err(|_| unreadable(run_in, &oid))?;
                let object = (names.commit() != Some(&itself)).then_some(itself);
                let (kind, name) = if let Some(name) = refname.strip_prefix("refs/tags/") {
                    (OtherKind::Tag, name.to_owned())
                } else if refname == "refs/stash" {
                    (OtherKind::SetAsideEdits, String::new())
                } else if refname.starts_with("refs/jj/keep/") {
                    let short = |id: &CommitId| id.short().to_owned();
                    let name = names.commit().map_or_else(|| refname.clone(), short);
                    (OtherKind::Listed, name)
                } else {
                    (OtherKind::Other, refname.clone())
                };
                Ok((
                    refname,
                    OtherRef {
                        kind,
                        name,
                        names,
                        object,
                    },
                ))
            })
            .collect()
    }

    fn settings(run_in: &Path) -> Result<Settings, VcsError> {
        let mut settings = Settings::default();
        let Some(listing) = Self::run_or_absent(
            [
                "config",
                "-z",
                "--get-regexp",
                r"^(branch\.|remote\.|checkout\.defaultremote$|rwv\.url-remote$)",
            ],
            run_in,
            Absent::ConfigKey,
        )?
        else {
            return Ok(settings);
        };
        for record in listing.split_terminator('\0') {
            let (key, value) = record.split_once('\n').unwrap_or((record, ""));
            match key {
                "remote.pushdefault" => {
                    settings.push_default = Some(value.to_owned());
                    continue;
                }
                "checkout.defaultremote" => {
                    settings.default_remote = Some(value.to_owned());
                    continue;
                }
                "rwv.url-remote" => {
                    settings.url_remote = Some(value.to_owned());
                    continue;
                }
                _ => {}
            }
            let Some((section, rest)) = key.split_once('.') else {
                continue;
            };
            let Some((name, variable)) = rest.rsplit_once('.') else {
                continue;
            };
            match section {
                "branch" => {
                    let branch = settings.branches.entry(name.to_owned()).or_default();
                    match variable {
                        "remote" => branch.remote = Some(value.to_owned()),
                        "merge" => branch.merge = Some(value.to_owned()),
                        "pushremote" => branch.push_remote = Some(value.to_owned()),
                        _ => {}
                    }
                }
                "remote" => {
                    let urls = settings.remotes.entry(name.to_owned()).or_default();
                    if variable == "url" {
                        urls.push(value.to_owned());
                    }
                }
                _ => {}
            }
        }
        Ok(settings)
    }

    /// Clear the tip of each unclaimed reference that names no commit the
    /// store holds.
    fn commits_only(run_in: &Path, unclaimed: &mut [Unclaimed]) -> Result<(), VcsError> {
        if unclaimed.is_empty() {
            return Ok(());
        }
        let asked: String = unclaimed
            .iter()
            .filter_map(|u| u.tip.as_ref())
            .map(|tip| format!("{tip}\n"))
            .collect();
        let answer = Self::run_with_stdin(
            ["cat-file", "--batch-check=%(objectname) %(objecttype)"],
            run_in,
            asked.as_bytes(),
        )?;
        let commits: Vec<&str> = answer
            .lines()
            .filter_map(|line| line.strip_suffix(" commit"))
            .collect();
        for u in unclaimed {
            if u.tip
                .as_ref()
                .is_some_and(|tip| !commits.contains(&tip.as_str()))
            {
                u.tip = None;
                u.earlier = false;
            }
        }
        Ok(())
    }

    /// Every standing checkout that holds `branch`.
    pub(super) fn holders(run_in: &Path, branch: &RawRefName) -> Result<Vec<PathBuf>, VcsError> {
        Ok(Self::registered(run_in)?
            .into_iter()
            .filter(|reg| !reg.gone && reg.holds.as_ref() == Some(branch))
            .map(|reg| reg.dir)
            .collect())
    }

    pub(super) fn registered(run_in: &Path) -> Result<Vec<Registered>, VcsError> {
        let listing =
            Self::run_trimmed_awaiting_peers(["worktree", "list", "--porcelain"], run_in)?;
        let mut checkouts = Vec::new();
        for (n, block) in listing.split("\n\n").enumerate() {
            let mut dir = None;
            let mut holds = None;
            let mut head = None;
            let mut detached = false;
            let mut gone = false;
            let mut bare = false;
            for line in block.lines() {
                if let Some(path) = line.strip_prefix("worktree ") {
                    dir = Some(printed_path(path));
                } else if let Some(oid) = line.strip_prefix("HEAD ") {
                    head = CommitId::parse(oid).ok();
                } else if line == "detached" {
                    detached = true;
                } else if let Some(name) = line
                    .strip_prefix("branch ")
                    .and_then(|full| full.strip_prefix(LOCAL_BRANCH_NAMESPACE))
                {
                    holds = Some(RawRefName::new(name));
                } else if line == "prunable" || line.starts_with("prunable ") {
                    gone = true;
                } else if line == "bare" {
                    bare = true;
                }
            }
            let Some(mut dir) = dir.filter(|dir| !bare && !crate::writer::is_aside(dir)) else {
                continue;
            };
            if n == 0 && git_dir_link(&dir).is_none() {
                if let Some(home) = separate_home(&dir, run_in) {
                    dir = home;
                }
            }
            let private_dir = git_dir_link(&dir).map(|link| link.git_dir().to_path_buf());
            if holds.is_none() && !gone && dir.exists() {
                holds = match &private_dir {
                    Some(private) => rebasing_in(private),
                    None => Self::rebasing(&dir)?,
                };
            } else if holds.is_none() {
                let store = &super::topology::of(run_in)?.common_dir;
                let record = super::untouched::record_of(&dir, store).ok().flatten();
                holds = record.and_then(|private| rebasing_in(&private));
            }
            checkouts.push(Registered {
                dir,
                holds,
                at: head.filter(|_| detached),
                gone,
                home: n == 0,
                private_dir,
            });
        }
        Ok(checkouts)
    }
}

impl GitVcs {
    pub(super) fn move_branch(
        store: &StoreId,
        run_in: &Path,
        m: BranchMove,
    ) -> Result<Effect, VcsError> {
        let (branch, expect, to, warrant) = match m {
            BranchMove::Gone(proof) => return Self::delete_local(store, run_in, proof),
            BranchMove::Tip {
                branch,
                expect,
                to,
                warrant,
            } => (branch, expect, to, warrant),
        };
        let refname = local_branch(branch.as_str());
        let refused = |stderr: String| {
            VcsError::command_failed(
                vec!["update-ref".to_owned(), refname.clone()],
                run_in,
                stderr,
            )
        };
        let from = match (&expect, &warrant) {
            (Expect::Absent, MoveWarrant::Birth) => None,
            (Expect::Tip(from), MoveWarrant::FastForward) => {
                if !Self::descends(run_in, from.as_str(), to.as_str())? {
                    return Err(refused("not a fast-forward".to_owned()));
                }
                Some(from)
            }
            (Expect::Tip(from), MoveWarrant::Kept(kept)) => {
                let keeps_it = kept.backup().tip.id() == from && kept.store() == store;
                if !keeps_it {
                    return Err(VcsError::refused(run_in, crate::vcs::Why::Moved));
                }
                Some(from)
            }
            (expect, warrant) => {
                return Err(refused(format!(
                    "{warrant:?} does not warrant a move expecting {expect:?}"
                )))
            }
        };
        if from.is_some() {
            if let Some(holder) = GitVcs::holders(run_in, &branch)?.first() {
                return Err(refused(format!(
                    "branch '{}' is checked out at {}",
                    branch,
                    holder.display()
                )));
            }
        }
        let old = from.map_or("", CommitId::as_str);
        Self::run_awaiting_peers(["update-ref", &refname, to.as_str(), old], run_in)?;
        Ok(Effect::Branch {
            name: branch,
            from: from.cloned(),
            to: Some(to),
        })
    }

    pub(super) fn set_takes_in_from(
        run_in: &Path,
        branch: &RawRefName,
        expect: Option<&Upstream>,
        to: Option<&Upstream>,
    ) -> Result<Effect, VcsError> {
        let settings = Self::settings(run_in)?;
        let now = settings
            .branches
            .get(branch.as_str())
            .and_then(BranchSettings::upstream);
        if now.as_ref() != expect {
            return Err(VcsError::command_failed(
                vec!["config".to_owned(), format!("branch.{branch}.merge")],
                run_in,
                format!(
                    "'{branch}' takes in from {} now, not {}",
                    spelled(now.as_ref()),
                    spelled(expect)
                ),
            ));
        }
        let (remote, merge) = (
            format!("branch.{branch}.remote"),
            format!("branch.{branch}.merge"),
        );
        match to {
            Some(upstream) => {
                Self::run(["config", &remote, upstream.remote.name()], run_in)?;
                Self::run(
                    ["config", &merge, &local_branch(upstream.branch.as_str())],
                    run_in,
                )?;
            }
            None => {
                for key in [&remote, &merge] {
                    Self::run_or_absent(["config", "--unset", key], run_in, Absent::ConfigKey)?;
                }
            }
        }
        Ok(Effect::Upstream {
            branch: branch.clone(),
            to: to.cloned(),
        })
    }

    pub(super) fn rename_branch(
        run_in: &Path,
        from: &RawRefName,
        to: &RawRefName,
        expect: &CommitId,
    ) -> Result<Effect, VcsError> {
        let refused = |stderr: String| {
            VcsError::command_failed(
                vec!["branch".to_owned(), "--move".to_owned(), from.to_string()],
                run_in,
                stderr,
            )
        };
        if GitVcs.local_branch_tip(run_in, to)?.is_some() {
            return Err(refused(format!(
                "a local branch named '{to}' already exists"
            )));
        }
        match GitVcs.local_branch_tip(run_in, from)? {
            Some(tip) if tip.id() == expect => {}
            now => {
                return Err(refused(format!(
                    "'{from}' is at {}, not {}",
                    now.map_or("nothing".to_owned(), |tip| tip.id().short().to_owned()),
                    expect.short()
                )))
            }
        }
        let renamed = Effect::Renamed {
            from: from.clone(),
            to: to.clone(),
        };
        if let Err(cause) = Self::run(["branch", "--move", from.as_str(), to.as_str()], run_in) {
            let moved = GitVcs.local_branch_tip(run_in, from)?.is_none()
                && GitVcs
                    .local_branch_tip(run_in, to)?
                    .is_some_and(|tip| tip.id() == expect);
            return Err(match moved {
                true => VcsError::after_write(run_in, renamed, cause),
                false => cause,
            });
        }
        let unset =
            Self::config_get(run_in, &format!("branch.{to}.merge")).and_then(|merge| match merge {
                Some(_) => Self::run(["branch", "--unset-upstream", to.as_str()], run_in).map(drop),
                None => Ok(()),
            });
        match unset {
            Ok(()) => Ok(renamed),
            Err(cause) => Err(VcsError::after_write(run_in, renamed, cause)),
        }
    }
}

impl GitVcs {
    pub(super) fn file_savepoints(
        store: &StoreId,
        run_in: &Path,
        key: &SavepointKey,
        filing: &[SavepointFiling],
    ) -> Result<Effect, VcsError> {
        let filed = Self::savepoints_under(run_in, key)?;
        let refused = |stderr: String| {
            VcsError::command_failed(
                vec!["update-ref".to_owned(), "--stdin".to_owned()],
                run_in,
                stderr,
            )
        };
        let mut transaction = String::new();
        let mut verified: BTreeMap<String, String> = BTreeMap::new();
        let mut verify = |branch: &RawRefName, tip: String| -> Result<(), VcsError> {
            match verified.insert(local_branch(branch.as_str()), tip.clone()) {
                Some(before) if before != tip => Err(refused(format!(
                    "'{branch}' is filed at {before} and at {tip} in one filing"
                ))),
                _ => Ok(()),
            }
        };
        for filing in filing {
            match filing {
                SavepointFiling::Checkout { dir, on, standing } => {
                    if handle::open_store(dir)?.id() != store {
                        return Err(refused(format!(
                            "{} is not a checkout of this store",
                            dir.display()
                        )));
                    }
                    let view = handle::open(dir)?.view()?;
                    if view.on != *on || view.standing != *standing {
                        return Err(VcsError::Refused {
                            repo: dir.clone(),
                            refusal: Box::new(crate::vcs::Refusal {
                                why: crate::vcs::Why::Moved,
                                now: Some(crate::vcs::Now::Checkout(Box::new(view))),
                                effect: None,
                            }),
                        });
                    }
                    let head = view.head(dir)?;
                    let saved = match view.on {
                        On::Branch { name, tip: Some(_) } => {
                            verify(&name, head.id().to_string())?;
                            SavedCheckout::On(name)
                        }
                        On::Detached { .. } | On::Branch { tip: None, .. } => {
                            SavedCheckout::Detached
                        }
                    };
                    let name = saved.ref_name(key);
                    let mut old = "0".repeat(head.id().as_str().len());
                    for before in filed
                        .iter()
                        .filter(|f| matches!(f.saved, Saved::Checkout(_)))
                    {
                        if before.ref_name == name {
                            old = before.at.to_string();
                            continue;
                        }
                        let nested = |a: &str, b: &str| {
                            a.strip_prefix(b).is_some_and(|rest| rest.starts_with('/'))
                        };
                        if nested(&name, &before.ref_name) || nested(&before.ref_name, &name) {
                            return Err(refused(format!(
                                "the checkout's starting state {} would replace {}, and one name \
                                 nests inside the other; drop the starting states under {key} first",
                                name, before.ref_name
                            )));
                        }
                        transaction += &format!("delete {} {}\n", before.ref_name, before.at);
                    }
                    transaction += &format!("update {name} {} {old}\n", head.id());
                }
                SavepointFiling::Branch { name, .. }
                    if filed
                        .iter()
                        .any(|f| matches!(&f.saved, Saved::Ref(filed) if filed == name)) => {}
                SavepointFiling::Branch { name, tip } => {
                    verify(name, tip.to_string())?;
                    transaction += &format!("update {} {tip}\n", ref_savepoint_ref(key, name));
                }
            }
        }
        for (branch, tip) in verified {
            transaction += &format!("verify {branch} {tip}\n");
        }
        if !transaction.is_empty() {
            Self::run_with_stdin(["update-ref", "--stdin"], run_in, transaction.as_bytes())?;
        }
        Ok(Effect::Savepoints {
            key: key.clone(),
            filed: Some(Self::entries_under(run_in, key)?),
        })
    }

    pub(super) fn drop_savepoints(
        run_in: &Path,
        key: &SavepointKey,
        which: Dropped,
    ) -> Result<Effect, VcsError> {
        let filed = Self::savepoints_under(run_in, key)?;
        if filed.is_empty() {
            return Ok(Effect::Savepoints {
                key: key.clone(),
                filed: None,
            });
        }
        let dropping: Vec<&FiledSavepoint> = filed
            .iter()
            .filter(|f| match (&which, &f.saved) {
                (Dropped::Every(_), _) => true,
                (Dropped::Checkout, Saved::Checkout(_)) => true,
                (Dropped::Branch(branch), Saved::Ref(name)) => branch == name,
                _ => false,
            })
            .collect();
        let mut effects = Vec::new();
        if which == Dropped::Every(SavepointDrop::KeepUnreached) {
            for f in &dropping {
                let tip = f.at.clone().into();
                if Self::commits_reached_by_no_branch(
                    &Self::work_dir_for_store(run_in),
                    &tip,
                    RemoteTracking::Counted,
                )?
                .is_empty()
                {
                    continue;
                }
                let source = match &f.saved {
                    Saved::Ref(branch) => BackupSource::Branch(branch.clone()),
                    Saved::Checkout(_) => BackupSource::DetachedHead,
                };
                let entry = Self::write_backup_ref(run_in, &source, &tip, None)?;
                effects.push(Effect::Backup { entry, kept: true });
            }
        }
        if !dropping.is_empty() {
            let transaction: String = dropping
                .iter()
                .map(|f| format!("delete {} {}\n", f.ref_name, f.at))
                .collect();
            Self::run_with_stdin(["update-ref", "--stdin"], run_in, transaction.as_bytes())?;
        }
        let left = Self::entries_under(run_in, key)?;
        effects.push(Effect::Savepoints {
            key: key.clone(),
            filed: (!left.is_empty()).then_some(left),
        });
        Ok(match effects.len() {
            1 => effects.remove(0),
            _ => Effect::Many(effects),
        })
    }

    pub(super) fn entries_under(
        run_in: &Path,
        key: &SavepointKey,
    ) -> Result<Vec<SavepointEntry>, VcsError> {
        Ok(Self::savepoints_under(run_in, key)?
            .into_iter()
            .map(|f| match f.saved {
                Saved::Checkout(SavedCheckout::On(branch)) => SavepointEntry::Checkout {
                    on: Some(branch),
                    tip: f.at,
                },
                Saved::Checkout(SavedCheckout::Detached) => SavepointEntry::Checkout {
                    on: None,
                    tip: f.at,
                },
                Saved::Ref(name) => SavepointEntry::Branch { name, tip: f.at },
            })
            .collect())
    }
}

impl GitVcs {
    pub(super) fn drop_unclaimed(run_in: &Path, unclaimed: &Unclaimed) -> Result<Effect, VcsError> {
        let refused = |stderr: String| {
            VcsError::command_failed(
                vec![
                    "update-ref".to_owned(),
                    "-d".to_owned(),
                    unclaimed.spelled.clone(),
                ],
                run_in,
                stderr,
            )
        };
        if !unclaimed
            .spelled
            .starts_with(&format!("{}/", super::rwv_ref::ROOT))
        {
            return Err(refused(format!(
                "{} is outside rwv's namespace",
                unclaimed.spelled
            )));
        }
        let Some(tip) = &unclaimed.tip else {
            return Err(refused(format!(
                "{} names no commit, so no restore point can keep what it holds",
                unclaimed.spelled
            )));
        };
        let mut effects = Vec::new();
        let at = tip.clone().into();
        if !Self::commits_reached_by_no_branch(
            &Self::work_dir_for_store(run_in),
            &at,
            RemoteTracking::Counted,
        )?
        .is_empty()
        {
            let entry = Self::write_backup_ref(run_in, &BackupSource::DetachedHead, &at, None)?;
            effects.push(Effect::Backup { entry, kept: true });
        }
        crate::test_pause::point("unclaimed-ref-kept");
        Self::run(
            ["update-ref", "-d", &unclaimed.spelled, tip.as_str()],
            run_in,
        )?;
        effects.push(Effect::UnclaimedDropped(unclaimed.spelled.clone()));
        Ok(Effect::Many(effects))
    }

    fn delete_local(
        store: &StoreId,
        run_in: &Path,
        proof: DestroyProof,
    ) -> Result<Effect, VcsError> {
        let Some(subject) = proof.branch_subject() else {
            return Err(VcsError::command_failed(
                vec!["delete_local".to_owned()],
                run_in,
                format!("the proof is about {}, not a branch", proof.describe()),
            ));
        };
        let branch = subject.branch.clone();
        let tip = subject.tip.id().clone();
        let refname = local_branch(branch.as_str());
        let refused = |stderr: String| {
            VcsError::command_failed(
                vec!["update-ref".to_owned(), "-d".to_owned(), refname.clone()],
                run_in,
                stderr,
            )
        };
        if subject.site != &Site::Local || handle::open_store(proof.store())?.id() != store {
            return Err(refused(format!(
                "the proof is about {}, not this store's local branch",
                proof.describe()
            )));
        }
        if let Some(holder) = GitVcs::holders(run_in, &branch)?.first() {
            return Err(refused(format!(
                "branch '{branch}' is checked out at {}",
                holder.display()
            )));
        }
        Self::run_awaiting_peers(["update-ref", "-d", &refname, tip.as_str()], run_in)?;
        let section = format!("branch.{branch}");
        let removed = Self::has_branch_section(run_in, branch.as_str()).and_then(|has| match has {
            true => Self::run(["config", "--remove-section", &section], run_in).map(drop),
            false => Ok(()),
        });
        let deleted = Effect::Branch {
            name: branch,
            from: Some(tip),
            to: None,
        };
        match removed {
            Ok(()) => Ok(deleted),
            Err(cause) => Err(VcsError::after_write(run_in, deleted, cause)),
        }
    }

    pub(super) fn push(
        store: &StoreId,
        run_in: &Path,
        p: Publish,
    ) -> Result<(Pushed, Effect), VcsError> {
        let (remote, branch, words) = Self::push_words(store, run_in, &p)?;
        let sent = Self::run_push(&words, run_in)?;
        let copy = Self::ref_tip(run_in, &super::remote_tracking(&remote, branch.as_str()))?;
        let effect = Effect::Copies {
            remote,
            copies: BTreeMap::from([(branch, copy.map(|tip| tip.id().clone()))]),
        };
        Ok((sent, effect))
    }

    pub(super) fn tags_with(
        store: &StoreId,
        run_in: &Path,
        p: &Publish,
    ) -> Result<Vec<String>, VcsError> {
        let follows = ["config", "--type=bool", "--get", "push.followTags"];
        let follows = Self::run_or_absent(follows, run_in, super::Absent::ConfigKey)?;
        if follows.is_none_or(|follows| follows.trim() != "true") {
            return Ok(Vec::new());
        }
        let (_, _, words) = Self::push_words(store, run_in, p)?;
        let asks = ["--dry-run", "--no-verify"].map(str::to_owned);
        Ok(Self::run_push(&[&asks[..], &words].concat(), run_in)?.tags)
    }

    /// `git push` with `words`, and the tags it reports as new at the remote.
    fn run_push(words: &[String], run_in: &Path) -> Result<Pushed, VcsError> {
        let args = super::Argv::from(
            ["push", "--porcelain"]
                .into_iter()
                .chain(words.iter().map(String::as_str)),
        );
        let output = super::git_command()
            .args(&args)
            .current_dir(run_in)
            .output()
            .map_err(|e| VcsError::io(format!("failed to spawn git {args:?}"), e))?;
        let listed = String::from_utf8_lossy(&output.stdout);
        let of = |flag: &'static str| {
            listed.lines().filter_map(move |line| {
                let mut fields = line.strip_prefix(flag)?.splitn(2, '\t');
                let (_, to) = fields.next()?.rsplit_once(':')?;
                Some((to, fields.next()?))
            })
        };
        let porcelain = |line: &&str| {
            line.starts_with("To ")
                || *line == "Done"
                || line.get(1..2) == Some("\t") && " +-*=!".contains(&line[..1])
        };
        let mut heard: String = listed
            .lines()
            .filter(|l| !porcelain(l))
            .fold(String::new(), |said, line| said + line + "\n");
        heard.push_str(&String::from_utf8_lossy(&output.stderr));
        if output.status.success() {
            let tags = of("*\t").filter_map(|(to, _)| to.strip_prefix("refs/tags/"));
            return Ok(Pushed {
                tags: tags.map(str::to_owned).collect(),
                said: heard,
            });
        }
        let went = of("*\t").chain(of("!\t"));
        let mut said: String = went.map(|(to, why)| format!("{why} {to}\n")).collect();
        said.push_str(&heard);
        Err(VcsError::command_failed(args.into_words(), run_in, said))
    }

    /// The remote and the branch there that `p` writes, and `git push`'s words for
    /// it.
    fn push_words(
        store: &StoreId,
        run_in: &Path,
        p: &Publish,
    ) -> Result<(RemoteHandle, RawRefName, Vec<String>), VcsError> {
        let (remote, branch, lease, refspec) = match p {
            Publish::Tip { remote, r, replace } => {
                let branch = local_branch(r.name().as_str());
                let lease = match replace {
                    Replace::FastForwardOnly => None,
                    Replace::Leased(lease) => Some(format!(
                        "--force-with-lease={branch}:{}",
                        lease.expected().id()
                    )),
                };
                let refspec = format!("{}:{branch}", r.commit().id().as_str());
                (remote, r.name(), lease, refspec)
            }
            Publish::Gone(proof) => {
                let Some(subject) = proof.branch_subject() else {
                    return Err(VcsError::command_failed(
                        vec!["push".to_owned()],
                        run_in,
                        format!("the proof is about {}, not a branch", proof.describe()),
                    ));
                };
                let Site::Remote(remote) = subject.site else {
                    return Err(VcsError::command_failed(
                        vec!["push".to_owned()],
                        run_in,
                        format!("the proof is about {}, not a remote's", proof.describe()),
                    ));
                };
                if handle::open_store(proof.store())?.id() != store {
                    return Err(VcsError::command_failed(
                        vec!["push".to_owned()],
                        run_in,
                        format!("the proof is about {}, in another store", proof.describe()),
                    ));
                }
                let branch = local_branch(subject.branch.as_str());
                let lease = format!("--force-with-lease={branch}:{}", subject.tip.id());
                (remote, subject.branch, Some(lease), format!(":{branch}"))
            }
        };
        let mut words: Vec<String> = lease.into_iter().collect();
        words.extend([remote.name().to_owned(), refspec]);
        Ok((remote.clone(), branch.clone(), words))
    }
}

fn spelled(upstream: Option<&Upstream>) -> String {
    upstream.map_or("nothing".to_owned(), |u| {
        format!("{}/{}", u.remote, u.branch)
    })
}

impl BranchSettings {
    fn upstream(&self) -> Option<Upstream> {
        match (&self.remote, &self.merge) {
            (Some(remote), Some(merge)) if remote != "." => merge
                .strip_prefix(LOCAL_BRANCH_NAMESPACE)
                .map(|branch| Upstream {
                    remote: RemoteHandle::new(remote.clone()),
                    branch: RawRefName::new(branch),
                }),
            _ => None,
        }
    }

    fn local_upstream(&self) -> Option<RawRefName> {
        match (&self.remote, &self.merge) {
            (Some(remote), Some(merge)) if remote == "." => merge
                .strip_prefix(LOCAL_BRANCH_NAMESPACE)
                .map(RawRefName::new),
            _ => None,
        }
    }
}

/// The remote and branch of a remote-tracking ref below `refs/remotes/`. A
/// remote's name may hold a `/`, so the longest remote that prefixes it wins.
pub(super) fn split_remote<'a>(
    tracked: &'a str,
    remotes: &'a [String],
) -> Option<(&'a str, &'a str)> {
    remotes
        .iter()
        .filter_map(|remote| {
            let branch = tracked.strip_prefix(remote.as_str())?.strip_prefix('/')?;
            Some((remote.as_str(), branch))
        })
        .max_by_key(|(remote, _)| remote.len())
        .filter(|(_, branch)| !branch.is_empty())
}

/// The key of the step record filed at `below`, `<op>/<n>`.
fn op_record_key(below: &str) -> Option<crate::vcs::RecordKey> {
    let (op, n) = below.split_once('/')?;
    Some(crate::vcs::RecordKey::Op {
        op: op.parse().ok()?,
        n: n.parse().ok()?,
    })
}

fn savepoint_entry(below: &str, tip: CommitId) -> Option<(SavepointKey, SavepointEntry)> {
    let (key, rest) = below.split_once('/')?;
    let saved = Saved::parse(rest)?;
    let entry = match saved {
        Saved::Checkout(SavedCheckout::On(branch)) => SavepointEntry::Checkout {
            on: Some(branch),
            tip,
        },
        Saved::Checkout(SavedCheckout::Detached) => SavepointEntry::Checkout { on: None, tip },
        Saved::Ref(name) => SavepointEntry::Branch { name, tip },
    };
    Some((key.parse().ok()?, entry))
}

/// git names a store kept apart from its home (`init --separate-git-dir`) as
/// its own main worktree, wherever it runs; only a checkout whose `.git` names
/// that store can say it is the home. Read from any other checkout, the home
/// is listed at the store's directory, still holding its branch.
fn separate_home(store: &Path, run_in: &Path) -> Option<std::path::PathBuf> {
    let Some(GitDirLink::Linked(named)) = git_dir_link(run_in) else {
        return None;
    };
    crate::path_spelling::CanonicalPath::of(&named)
        .same_directory(store)
        .then(|| run_in.to_path_buf())
}

fn rebasing_in(private_dir: &Path) -> Option<RawRefName> {
    ["rebase-merge", "rebase-apply"].iter().find_map(|state| {
        std::fs::read_to_string(private_dir.join(state).join("head-name"))
            .ok()?
            .trim()
            .strip_prefix(LOCAL_BRANCH_NAMESPACE)
            .map(RawRefName::new)
    })
}

fn unreadable(repo: &Path, line: &str) -> VcsError {
    VcsError::command_failed(
        vec!["for-each-ref".into()],
        repo,
        format!("unreadable: {line}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_spelling::CanonicalPath;
    use crate::vcs::{
        BackupSource, RestorePointMark, SavepointDrop, SavepointEntry, SavepointFiling,
    };

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::test_env::command("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn id(text: &str) -> CommitId {
        CommitId::parse(text).unwrap()
    }

    fn name(text: &str) -> RawRefName {
        RawRefName::new(text)
    }

    #[test]
    fn the_log_of_the_writer_s_entries_is_rwv_s_own_ref() {
        let tmp = crate::tempdir().unwrap();
        git(tmp.path(), &["init", "-q", "--initial-branch=main"]);
        git(tmp.path(), &["commit", "-q", "--allow-empty", "-m", "a"]);
        for spelled in ["refs/rwv/entries/log", "refs/rwv/elsewhere/log"] {
            git(tmp.path(), &["update-ref", spelled, "HEAD"]);
        }

        let kept = GitVcs::store_view(tmp.path()).unwrap().kept;

        let unclaimed: Vec<&str> = kept.unclaimed.iter().map(|u| u.spelled.as_str()).collect();
        assert_eq!(unclaimed, ["refs/rwv/elsewhere/log"]);
    }

    #[test]
    fn a_view_names_what_every_other_ref_names_and_a_detached_checkout_s_commit() {
        let tmp = crate::tempdir().unwrap();
        let main = tmp.path().join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "--initial-branch=main"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "a"]);
        let a = id(&git(&main, &["rev-parse", "HEAD"]));
        let tree = git(&main, &["rev-parse", "HEAD^{tree}"]);
        git(&main, &["tag", "-a", "-m", "annotated", "v1"]);
        git(&main, &["tag", "on-tree", &tree]);
        git(&main, &["update-ref", "refs/notes/x", a.as_str()]);
        std::fs::write(
            main.join(".git/refs/tags/dangling"),
            "1111111111111111111111111111111111111111\n",
        )
        .unwrap();
        git(&main, &["switch", "-q", "--detach"]);

        let view = GitVcs::store_view(&main).unwrap();

        let named = |r: &str| view.others[r].names.clone();
        assert_eq!(named("refs/tags/v1"), Named::Commit(a.clone()));
        assert_eq!(view.others["refs/tags/v1"].kind, OtherKind::Tag);
        assert_eq!(view.others["refs/tags/v1"].name, "v1");
        assert_eq!(
            named("refs/tags/on-tree"),
            Named::Object {
                id: tree,
                kind: "tree".to_owned()
            }
        );
        assert_eq!(view.others["refs/notes/x"].kind, OtherKind::Other);
        assert_eq!(
            named("refs/tags/dangling"),
            Named::Object {
                id: "1111111111111111111111111111111111111111".to_owned(),
                kind: "missing object".to_owned()
            },
            "a ref to an object the store lacks is named, never a failed read"
        );
        assert_eq!(view.checkouts[0].at, Some(a));
    }

    #[test]
    fn a_view_reads_branches_with_their_settings_and_each_remote_s_copies() {
        let tmp = crate::tempdir().unwrap();
        let main = tmp.path().join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "--initial-branch=main"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "a"]);
        let a = id(&git(&main, &["rev-parse", "HEAD"]));
        git(&main, &["branch", "side"]);
        git(
            &main,
            &["remote", "add", "origin", "https://example.com/o/r"],
        );
        git(
            &main,
            &["remote", "add", "team/mirror", "https://example.com/t/r"],
        );
        git(
            &main,
            &[
                "config",
                "--add",
                "remote.origin.url",
                "https://example.com/o/r2",
            ],
        );
        git(
            &main,
            &["update-ref", "refs/remotes/origin/main", a.as_str()],
        );
        git(
            &main,
            &["update-ref", "refs/remotes/team/mirror/x/y", a.as_str()],
        );
        git(
            &main,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/main",
            ],
        );
        git(&main, &["config", "branch.main.remote", "origin"]);
        git(&main, &["config", "branch.main.merge", "refs/heads/main"]);
        git(&main, &["config", "branch.side.remote", "."]);
        git(&main, &["config", "branch.side.merge", "refs/heads/main"]);
        git(&main, &["config", "branch.side.pushRemote", "team/mirror"]);

        let view = GitVcs::store_view(&main).unwrap();

        let facts = &view.branches[&name("main")];
        assert_eq!(facts.tip, a);
        assert_eq!(
            facts.takes_in_from,
            Some(Upstream {
                remote: RemoteHandle::new("origin"),
                branch: name("main"),
            })
        );
        assert_eq!(facts.publishes_to, None);
        assert_eq!(
            view.push_target(&name("main"), None),
            Some(RemoteHandle::new("origin"))
        );
        let side = &view.branches[&name("side")];
        assert_eq!(side.takes_in_from, None);
        assert_eq!(side.takes_in_from_local, Some(name("main")));
        assert_eq!(view.upstream_tip(&name("side")), view.tip(&name("main")));
        assert_eq!(side.publishes_to, Some(RemoteHandle::new("team/mirror")));
        let origin = view.remote(&RemoteHandle::new("origin")).unwrap();
        assert_eq!(
            origin.urls,
            ["https://example.com/o/r", "https://example.com/o/r2"]
        );
        assert_eq!(origin.copies.keys().collect::<Vec<_>>(), [&name("main")]);
        let mirror = view.remote(&RemoteHandle::new("team/mirror")).unwrap();
        assert_eq!(mirror.copies[&name("x/y")], a);
        assert_eq!(view.upstream_tip(&name("main")), Some(&a));
        git(&main, &["update-ref", "refs/remotes/gone/kept", a.as_str()]);
        let view = GitVcs::store_view(&main).unwrap();
        let gone = view.remote(&RemoteHandle::new("gone")).unwrap();
        assert!(gone.urls.is_empty());
        assert_eq!(
            gone.copies[&name("kept")],
            a,
            "a remote-tracking ref no remote configures still reaches its commits"
        );
    }

    #[test]
    fn a_view_reads_every_checkout_and_what_it_holds() {
        let tmp = crate::tempdir().unwrap();
        let main = tmp.path().join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "--initial-branch=main"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "a"]);
        let linked = tmp.path().join("linked");
        let rebasing = tmp.path().join("rebasing");
        let gone = tmp.path().join("gone");
        for (dir, branch) in [(&linked, "l"), (&rebasing, "r"), (&gone, "g")] {
            git(
                &main,
                &["worktree", "add", "-q", "-b", branch, dir.to_str().unwrap()],
            );
        }
        git(&rebasing, &["checkout", "-q", "--detach"]);
        let private = PathBuf::from(git(
            &rebasing,
            &["rev-parse", "--path-format=absolute", "--git-dir"],
        ));
        std::fs::create_dir(private.join("rebase-merge")).unwrap();
        std::fs::write(private.join("rebase-merge/head-name"), "refs/heads/r\n").unwrap();
        std::fs::remove_dir_all(&gone).unwrap();

        let view = GitVcs::store_view(&linked).unwrap();

        let at = |dir: &Path| {
            view.checkouts
                .iter()
                .find(|reg| CanonicalPath::of(&reg.dir).same_directory(dir))
                .unwrap_or_else(|| panic!("{} is not listed", dir.display()))
        };
        assert!(at(&main).home);
        assert_eq!(at(&main).holds, Some(name("main")));
        assert!(!at(&linked).home);
        assert_eq!(at(&rebasing).holds, Some(name("r")));
        assert!(at(&gone).gone);
        assert_eq!(at(&gone).holds, Some(name("g")));
        assert!(view.holders(&name("g")).is_empty());
        assert_eq!(view.gone_holders(&name("g")).len(), 1);
        assert!(CanonicalPath::of(view.home().unwrap()).same_directory(&main));
        std::fs::remove_dir_all(&rebasing).unwrap();
        let view = GitVcs::store_view(&linked).unwrap();
        assert_eq!(view.gone_holders(&name("r")).len(), 1);
    }

    #[test]
    fn a_separate_git_dir_home_read_from_a_linked_checkout_still_holds_its_branch() {
        let tmp = crate::tempdir().unwrap();
        let store_dir = tmp.path().join("store.git");
        let home = tmp.path().join("home");
        git(
            tmp.path(),
            &[
                "init",
                "-q",
                "--initial-branch=main",
                &format!("--separate-git-dir={}", store_dir.display()),
                home.to_str().unwrap(),
            ],
        );
        git(&home, &["commit", "-q", "--allow-empty", "-m", "a"]);
        git(&home, &["commit", "-q", "--allow-empty", "-m", "b"]);
        let b = id(&git(&home, &["rev-parse", "HEAD"]));
        let a = id(&git(&home, &["rev-parse", "HEAD~"]));
        git(&home, &["reset", "-q", "--hard", a.as_str()]);
        let linked = tmp.path().join("linked");
        git(
            &home,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "side",
                linked.to_str().unwrap(),
            ],
        );

        let view = GitVcs::store_view(&linked).unwrap();

        assert_eq!(view.holders(&name("main")).len(), 1, "{view:?}");
        assert!(view.checkouts.iter().any(|reg| reg.home));
        let err = store(&linked)
            .move_branch(mv("main", Expect::Tip(a), &b, MoveWarrant::FastForward))
            .unwrap_err();
        assert!(format!("{err}").contains("checked out"), "{err}");
    }

    #[test]
    fn a_view_reads_savepoints_by_key_backups_by_name_and_refs_rwv_did_not_file() {
        let tmp = crate::tempdir().unwrap();
        let main = tmp.path().join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "--initial-branch=main"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "a"]);
        let a = git(&main, &["rev-parse", "HEAD"]);
        let key: SavepointKey = "20261125T000000Z-abcdef".parse().unwrap();
        for below in [
            format!("{key}/checkout/main"),
            format!("{key}/ref/side"),
            format!("{key}/detached"),
        ] {
            git(
                &main,
                &["update-ref", &format!("refs/rwv/pre-op/{below}"), &a],
            );
        }
        git(
            &main,
            &["update-ref", "refs/rwv/backup/main/rebased-0123", &a],
        );
        git(&main, &["update-ref", "refs/rwv/pre-abort/x", &a]);
        git(
            &main,
            &["update-ref", "refs/rwv/pre-op/20261125T000000Z-fedcba", &a],
        );
        let tree = git(&main, &["rev-parse", "HEAD^{tree}"]);
        git(&main, &["update-ref", "refs/rwv/pre-op/tree", &tree]);
        git(
            &main,
            &["update-ref", "refs/rwv/pre-op/not.a.key/checkout/main", &a],
        );

        let view = GitVcs::store_view(&main).unwrap();

        let a = id(&a);
        let mut entries = view.kept.savepoints[&key].clone();
        entries.sort_by_key(|e| format!("{e:?}"));
        assert_eq!(
            entries,
            [
                SavepointEntry::Branch {
                    name: name("side"),
                    tip: a.clone()
                },
                SavepointEntry::Checkout {
                    on: None,
                    tip: a.clone()
                },
                SavepointEntry::Checkout {
                    on: Some(name("main")),
                    tip: a.clone()
                },
            ]
        );
        assert_eq!(view.kept.backups.len(), 1);
        let backup = &view.kept.backups[0];
        assert_eq!(backup.mark, Some(RestorePointMark::Rebased));
        assert_eq!(backup.source, BackupSource::Branch(name("main")));
        assert_eq!(backup.name.as_str(), "main/rebased-0123");
        assert_eq!(
            view.kept
                .unclaimed
                .iter()
                .map(|u| (u.spelled.as_str(), u.tip.as_ref()))
                .collect::<Vec<_>>(),
            [
                ("refs/rwv/pre-abort/x", Some(&a)),
                ("refs/rwv/pre-op/20261125T000000Z-fedcba", Some(&a)),
                ("refs/rwv/pre-op/not.a.key/checkout/main", Some(&a)),
                ("refs/rwv/pre-op/tree", None),
            ]
        );
    }

    fn store_with(branches: &[&str]) -> (tempfile::TempDir, PathBuf, CommitId, CommitId) {
        let tmp = crate::tempdir().unwrap();
        let main = tmp.path().join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "--initial-branch=main"]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "a"]);
        let a = id(&git(&main, &["rev-parse", "HEAD"]));
        git(&main, &["commit", "-q", "--allow-empty", "-m", "b"]);
        let b = id(&git(&main, &["rev-parse", "HEAD"]));
        for branch in branches {
            git(&main, &["branch", branch, a.as_str()]);
        }
        (tmp, main, a, b)
    }

    fn store(dir: &Path) -> crate::vcs::Store {
        super::super::handle::open_store(dir).unwrap()
    }

    fn mv(branch: &str, expect: Expect, to: &CommitId, warrant: MoveWarrant) -> BranchMove {
        BranchMove::Tip {
            branch: name(branch),
            expect,
            to: to.clone(),
            warrant,
        }
    }

    #[test]
    fn a_move_says_what_its_compare_and_swap_made_true() {
        let (_tmp, main, a, b) = store_with(&["side"]);
        let effect = store(&main)
            .move_branch(mv(
                "side",
                Expect::Tip(a.clone()),
                &b,
                MoveWarrant::FastForward,
            ))
            .unwrap();
        assert_eq!(
            effect,
            Effect::Branch {
                name: name("side"),
                from: Some(a),
                to: Some(b.clone()),
            }
        );
        assert_eq!(
            GitVcs::store_view(&main).unwrap().tip(&name("side")),
            Some(&b)
        );
    }

    #[test]
    fn a_move_from_a_tip_the_branch_has_left_writes_nothing() {
        let (_tmp, main, a, b) = store_with(&["side"]);
        git(&main, &["branch", "-f", "side", b.as_str()]);
        assert!(store(&main)
            .move_branch(mv(
                "side",
                Expect::Tip(a.clone()),
                &b,
                MoveWarrant::FastForward
            ))
            .is_err());
        let born = store(&main).move_branch(mv("side", Expect::Absent, &a, MoveWarrant::Birth));
        assert!(born.is_err(), "a birth over a branch that exists");
        assert_eq!(
            GitVcs::store_view(&main).unwrap().tip(&name("side")),
            Some(&b)
        );
    }

    #[test]
    fn a_fast_forward_warrant_does_not_cover_leaving_a_tip_behind() {
        let (_tmp, main, a, b) = store_with(&["side"]);
        git(&main, &["branch", "-f", "side", b.as_str()]);
        let err = store(&main)
            .move_branch(mv(
                "side",
                Expect::Tip(b.clone()),
                &a,
                MoveWarrant::FastForward,
            ))
            .unwrap_err();
        assert!(format!("{err}").contains("not a fast-forward"), "{err}");
    }

    #[test]
    fn a_kept_warrant_covers_only_the_tip_its_backup_holds() {
        let (_tmp, main, a, b) = store_with(&["side"]);
        git(&main, &["branch", "-f", "side", b.as_str()]);
        let source = crate::vcs::BackupSource::Branch(name("side"));
        let (of_a, _) = store(&main).keep(&source, &a, None).unwrap();
        let err = store(&main)
            .move_branch(mv(
                "side",
                Expect::Tip(b.clone()),
                &a,
                MoveWarrant::Kept(of_a),
            ))
            .unwrap_err();
        assert_eq!(err.why(), Some(&crate::vcs::Why::Moved), "{err:?}");
        let (of_b, _) = store(&main).keep(&source, &b, None).unwrap();
        store(&main)
            .move_branch(mv("side", Expect::Tip(b), &a, MoveWarrant::Kept(of_b)))
            .unwrap();
        assert_eq!(
            GitVcs::store_view(&main).unwrap().tip(&name("side")),
            Some(&a)
        );
    }

    #[test]
    fn a_keep_and_a_drop_say_what_they_made_true_and_a_drop_compares_the_tip() {
        let (_tmp, main, a, b) = store_with(&[]);
        let slot = crate::vcs::BackupSource::Branch(name("main"));
        let aborted = Some(RestorePointMark::Aborted);
        let (kept, effect) = store(&main).keep(&slot, &a, aborted).unwrap();
        assert_eq!(
            effect,
            Effect::Backup {
                entry: kept.backup().clone(),
                kept: true
            }
        );
        let mut view = GitVcs::store_view(&main).unwrap();
        assert_eq!(view.kept.backups, [kept.backup().clone()]);
        let (moved, _) = store(&main).keep(&slot, &b, aborted).unwrap();
        assert_eq!(moved.backup().name, kept.backup().name);
        let named = |w: crate::vcs::BackupWitness| {
            crate::vcs::DestroyProof::named_backup(&GitVcs, &main, w, None).unwrap()
        };
        assert_eq!(
            named(kept.clone()).unwrap_err(),
            crate::vcs::BackupKept::Gone
        );
        let proof = named(moved.clone()).unwrap();
        assert!(store(&main).drop_backup(kept.clone(), &proof).is_err());
        assert_eq!(
            GitVcs::store_view(&main).unwrap().kept.backups,
            [moved.backup().clone()]
        );
        let dropped = store(&main).drop_backup(moved.clone(), &proof).unwrap();
        view.apply(&dropped);
        assert_eq!(view.kept.backups, []);
        assert_eq!(GitVcs::store_view(&main).unwrap().kept.backups, []);
    }

    #[test]
    fn a_deletion_says_the_branch_is_gone_and_takes_no_other_store_s_proof() {
        let (_tmp, main, a, _b) = store_with(&["side"]);
        let (_other_tmp, other, other_a, _) = store_with(&["side"]);
        let landed = |dir: &Path, onto: &CommitId| {
            crate::vcs::DestroyProof::landed(
                &GitVcs,
                dir,
                crate::vcs::Site::Local,
                &name("side"),
                &[onto.clone().into()],
            )
            .unwrap()
            .unwrap()
        };
        let foreign = landed(&other, &other_a);
        assert!(store(&main).move_branch(BranchMove::Gone(foreign)).is_err());
        let mut view = GitVcs::store_view(&main).unwrap();
        let gone = store(&main)
            .move_branch(BranchMove::Gone(landed(&main, &a)))
            .unwrap();
        assert_eq!(
            gone,
            Effect::Branch {
                name: name("side"),
                from: Some(a),
                to: None
            }
        );
        view.apply(&gone);
        assert_eq!(view, GitVcs::store_view(&main).unwrap());
        assert_eq!(
            GitVcs::store_view(&other).unwrap().tip(&name("side")),
            Some(&other_a)
        );
    }

    #[test]
    fn a_rename_whose_config_write_fails_still_says_the_branch_moved() {
        let (_tmp, main, a, _b) = store_with(&["side"]);
        let lock = main.join(".git/config.lock");
        std::fs::write(&lock, "").unwrap();
        let failed = store(&main).rename_branch(&name("side"), &name("new"), &a);
        std::fs::remove_file(&lock).unwrap();
        let Err(VcsError::Refused { refusal, .. }) = failed else {
            panic!("the config write's failure is reported: {failed:?}");
        };
        assert!(
            matches!(refusal.why, crate::vcs::Why::Unfinished(_)),
            "{:?}",
            refusal.why
        );
        assert_eq!(
            refusal.effect,
            Some(Effect::Renamed {
                from: name("side"),
                to: name("new")
            })
        );
        assert_eq!(
            GitVcs::store_view(&main).unwrap().tip(&name("new")),
            Some(&a)
        );
    }

    #[test]
    fn a_deletion_whose_config_cleanup_fails_still_says_the_branch_is_gone() {
        let (_tmp, main, a, _b) = store_with(&["side"]);
        git(&main, &["config", "branch.side.merge", "refs/heads/main"]);
        let proof = crate::vcs::DestroyProof::landed(
            &GitVcs,
            &main,
            crate::vcs::Site::Local,
            &name("side"),
            &[a.clone().into()],
        )
        .unwrap()
        .unwrap();
        let lock = main.join(".git/config.lock");
        std::fs::write(&lock, "").unwrap();
        let failed = store(&main).move_branch(BranchMove::Gone(proof));
        std::fs::remove_file(&lock).unwrap();
        let Err(VcsError::Refused { refusal, .. }) = failed else {
            panic!("the cleanup's failure is reported: {failed:?}");
        };
        assert!(
            matches!(refusal.why, crate::vcs::Why::Unfinished(_)),
            "{:?}",
            refusal.why
        );
        assert_eq!(
            refusal.effect,
            Some(Effect::Branch {
                name: name("side"),
                from: Some(a),
                to: None
            })
        );
        assert_eq!(GitVcs::store_view(&main).unwrap().tip(&name("side")), None);
    }

    #[test]
    fn a_fetch_and_an_added_remote_say_what_they_changed_in_the_view() {
        let (tmp, upstream, a, b) = store_with(&["gone", "moved"]);
        git(&upstream, &["branch", "-f", "moved", b.as_str()]);
        let clone = tmp.path().join("clone");
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                upstream.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        git(&upstream, &["branch", "-D", "gone"]);
        git(&upstream, &["branch", "-f", "moved", a.as_str()]);
        git(&upstream, &["branch", "fresh", b.as_str()]);
        let mut view = GitVcs::store_view(&clone).unwrap();
        let (_, fetched) = crate::fetch_claim::FetchClaim::hold(
            &GitVcs,
            &crate::views::Views::new(),
            &clone,
            |claim| Ok(store(&clone).fetch(claim, None, crate::vcs::Tags::Taken, None)?),
        )
        .unwrap();
        view.apply(&fetched);
        let now = GitVcs::store_view(&clone).unwrap();
        assert_eq!(view, now);
        assert_eq!(now.kept.backups.len(), 1, "moved's old tip is kept");

        let other = tmp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        git(&other, &["init", "-q"]);
        let crate::registry::RecordedRemote::Url(url) =
            crate::registry::RecordedRemote::read(other.to_str().unwrap().to_owned())
        else {
            panic!("an absolute path reads as a url");
        };
        let absent = crate::vcs::AbsentRemote::new(RemoteHandle::new("second"), url);
        let (_, added) = store(&clone).add_remote(&absent).unwrap();
        view.apply(&added);
        assert_eq!(view, GitVcs::store_view(&clone).unwrap());
    }

    #[test]
    fn a_fetch_says_which_tags_it_wrote_and_pruned_and_not_those_it_left() {
        let (tmp, upstream, a, b) = store_with(&[]);
        git(&upstream, &["tag", "kept", a.as_str()]);
        let clone = tmp.path().join("clone");
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                upstream.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        git(&clone, &["config", "fetch.pruneTags", "true"]);
        git(&clone, &["tag", "local-only", a.as_str()]);
        git(
            &upstream,
            &["tag", "-a", "-m", "fresh", "fresh", b.as_str()],
        );
        let mut view = GitVcs::store_view(&clone).unwrap();
        let (_, fetched) = crate::fetch_claim::FetchClaim::hold(
            &GitVcs,
            &crate::views::Views::new(),
            &clone,
            |claim| Ok(store(&clone).fetch(claim, None, crate::vcs::Tags::Taken, None)?),
        )
        .unwrap();
        let Effect::Many(effects) = &fetched else {
            panic!("{fetched:?}");
        };
        let tags: Vec<_> = effects
            .iter()
            .filter_map(|e| match e {
                Effect::Others(tags) => Some(tags),
                _ => None,
            })
            .collect();
        let [tags] = tags[..] else {
            panic!("one effect names the tags: {effects:?}");
        };
        let said: Vec<(&str, Option<&Named>)> = tags
            .iter()
            .map(|(refname, now)| (refname.as_str(), now.as_ref().map(|o| &o.names)))
            .collect();
        assert_eq!(
            said,
            [
                ("refs/tags/fresh", Some(&Named::Commit(b.clone()))),
                ("refs/tags/local-only", None),
            ]
        );
        view.apply(&fetched);
        assert_eq!(view, GitVcs::store_view(&clone).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_fetch_whose_backup_of_a_superseded_tip_fails_still_says_what_it_moved() {
        let (tmp, upstream, a, b) = store_with(&["moved"]);
        git(&upstream, &["branch", "-f", "moved", b.as_str()]);
        let clone = tmp.path().join("clone");
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                upstream.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        git(&upstream, &["branch", "-f", "moved", a.as_str()]);
        let blocker = clone.join(".git/hooks/reference-transaction");
        std::fs::write(
            &blocker,
            "#!/bin/sh\n[ \"$1\" = prepared ] && grep -q ' refs/rwv/' && exit 1\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(
            &blocker,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let failed = crate::fetch_claim::FetchClaim::hold(
            &GitVcs,
            &crate::views::Views::new(),
            &clone,
            |claim| Ok(store(&clone).fetch(claim, None, crate::vcs::Tags::Taken, None)?),
        );
        std::fs::remove_file(&blocker).unwrap();
        let refusal = match failed.unwrap_err().downcast::<VcsError>() {
            Ok(VcsError::Refused { refusal, .. }) => refusal,
            other => panic!("the restore point's failure is reported: {other:?}"),
        };
        assert!(
            matches!(refusal.why, crate::vcs::Why::Unfinished(_)),
            "{:?}",
            refusal.why
        );
        let Some(Effect::Many(effects)) = &refusal.effect else {
            panic!("{:?}", refusal.effect);
        };
        assert!(
            effects.iter().any(|e| matches!(
                e,
                Effect::Copies { copies, .. }
                    if copies.get(&name("moved")) == Some(&Some(a.clone()))
            )),
            "the moved remote branch is in the effect: {effects:?}"
        );
    }

    #[test]
    fn an_unclaimed_ref_is_dropped_only_at_its_read_tip_keeping_what_only_it_reaches() {
        let (_tmp, main, a, _b) = store_with(&[]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "c"]);
        let c = id(&git(&main, &["rev-parse", "HEAD"]));
        git(&main, &["reset", "-q", "--hard", a.as_str()]);
        git(&main, &["update-ref", "refs/rwv/pre-op/stray", c.as_str()]);
        let mut view = GitVcs::store_view(&main).unwrap();
        let stray = view.kept.unclaimed[0].clone();
        assert_eq!(stray.tip.as_ref(), Some(&c));

        git(&main, &["update-ref", "refs/rwv/pre-op/stray", a.as_str()]);
        assert!(store(&main).drop_unclaimed(&stray).is_err());
        git(&main, &["update-ref", "refs/rwv/pre-op/stray", c.as_str()]);

        let dropped = store(&main).drop_unclaimed(&stray).unwrap();
        view.apply(&dropped);
        let now = GitVcs::store_view(&main).unwrap();
        assert_eq!(view, now);
        assert_eq!(now.kept.unclaimed, []);
        assert_eq!(
            now.kept
                .backups
                .iter()
                .map(|k| k.tip.id())
                .collect::<Vec<_>>(),
            [&c]
        );
    }

    #[test]
    fn a_push_says_what_the_store_s_copy_became_after_it() {
        let (tmp, upstream, a, b) = store_with(&["side"]);
        let clone = tmp.path().join("clone");
        git(
            tmp.path(),
            &[
                "clone",
                "-q",
                upstream.to_str().unwrap(),
                clone.to_str().unwrap(),
            ],
        );
        git(&clone, &["branch", "-q", "out", b.as_str()]);
        let origin = RemoteHandle::new("origin");
        let mut view = GitVcs::store_view(&clone).unwrap();
        let out = crate::vcs::PublishRef::judged(
            &crate::vcs::LocalRefName::of_branch(&name("out")),
            b.clone().into(),
        );
        let (_, pushed) = store(&clone)
            .push(crate::vcs::Publish::Tip {
                remote: origin.clone(),
                r: out,
                replace: Replace::FastForwardOnly,
            })
            .unwrap();
        view.apply(&pushed);
        assert_eq!(view, GitVcs::store_view(&clone).unwrap());
        assert_eq!(view.copy(&origin, &name("out")), Some(&b));

        let proof = crate::vcs::DestroyProof::landed(
            &GitVcs,
            &clone,
            Site::Remote(origin.clone()),
            &name("side"),
            &[a.clone().into()],
        )
        .unwrap()
        .unwrap();
        let (_, gone) = store(&clone)
            .push(crate::vcs::Publish::Gone(proof))
            .unwrap();
        view.apply(&gone);
        assert_eq!(view, GitVcs::store_view(&clone).unwrap());
        assert_eq!(view.copy(&origin, &name("side")), None);

        git(&clone, &["config", "--unset-all", "remote.origin.fetch"]);
        git(&clone, &["branch", "-q", "unseen", a.as_str()]);
        let mut view = GitVcs::store_view(&clone).unwrap();
        let unseen = crate::vcs::PublishRef::judged(
            &crate::vcs::LocalRefName::of_branch(&name("unseen")),
            a.clone().into(),
        );
        let (_, pushed) = store(&clone)
            .push(crate::vcs::Publish::Tip {
                remote: origin.clone(),
                r: unseen,
                replace: Replace::FastForwardOnly,
            })
            .unwrap();
        view.apply(&pushed);
        assert_eq!(
            view.copy(&origin, &name("unseen")),
            None,
            "no fetch refspec tracks it"
        );
        assert_eq!(view, GitVcs::store_view(&clone).unwrap());
    }

    fn op_key(op: &str) -> SavepointKey {
        SavepointKey::Op(op.parse().unwrap())
    }

    #[test]
    fn a_filing_is_all_or_none_and_a_checkout_s_replaces_its_last() {
        let (_tmp, main, a, b) = store_with(&["side"]);
        let key = op_key("op-1");
        let checkout = || {
            SavepointFiling::checkout(
                &main,
                &crate::git::handle::open(&main)
                    .and_then(|c| c.view())
                    .unwrap(),
            )
        };
        let side_at = |tip: &CommitId| SavepointFiling::Branch {
            name: name("side"),
            tip: tip.clone(),
        };
        let refused = store(&main).file_savepoints(&key, &[checkout(), side_at(&b)]);
        assert!(refused.is_err(), "'side' is at a, not b");
        assert_eq!(
            GitVcs::store_view(&main).unwrap().kept.savepoints,
            BTreeMap::new()
        );
        let filed = store(&main)
            .file_savepoints(&key, &[checkout(), side_at(&a)])
            .unwrap();
        let both = vec![
            SavepointEntry::Checkout {
                on: Some(name("main")),
                tip: b.clone(),
            },
            SavepointEntry::Branch {
                name: name("side"),
                tip: a.clone(),
            },
        ];
        assert_eq!(
            filed,
            Effect::Savepoints {
                key: key.clone(),
                filed: Some(both.clone())
            }
        );
        git(&main, &["switch", "-q", "--detach", a.as_str()]);
        store(&main).file_savepoints(&key, &[checkout()]).unwrap();
        let view = GitVcs::store_view(&main).unwrap();
        assert_eq!(
            view.kept.savepoints[&key],
            [
                SavepointEntry::Checkout {
                    on: None,
                    tip: a.clone(),
                },
                SavepointEntry::Branch {
                    name: name("side"),
                    tip: a.clone(),
                },
            ]
        );
        git(&main, &["switch", "-q", "main"]);
        store(&main).file_savepoints(&key, &[checkout()]).unwrap();
        git(&main, &["commit", "-q", "--allow-empty", "-m", "c"]);
        let c = id(&git(&main, &["rev-parse", "HEAD"]));
        store(&main).file_savepoints(&key, &[checkout()]).unwrap();
        assert_eq!(
            GitVcs::store_view(&main).unwrap().saved_checkout(&key),
            Some((Some(&name("main")), &c)),
            "a re-file on the same branch replaces the starting state in place"
        );
        git(&main, &["switch", "-q", "-c", "x"]);
        store(&main).file_savepoints(&key, &[checkout()]).unwrap();
        git(&main, &["switch", "-q", "main"]);
        git(&main, &["branch", "-q", "-D", "x"]);
        git(&main, &["switch", "-q", "-c", "x/nested"]);
        let err = store(&main)
            .file_savepoints(&key, &[checkout()])
            .unwrap_err();
        assert!(format!("{err}").contains("nests"), "{err}");
        assert_eq!(
            GitVcs::store_view(&main).unwrap().saved_checkout(&key),
            Some((Some(&name("x")), &c))
        );
    }

    #[test]
    fn a_checkout_s_filing_refuses_a_checkout_that_moved_since_it_was_read() {
        let (_tmp, main, _a, _b) = store_with(&[]);
        let read = crate::git::handle::open(&main)
            .and_then(|c| c.view())
            .unwrap();
        git(&main, &["commit", "-q", "--allow-empty", "-m", "moved"]);
        let err = store(&main)
            .file_savepoints(&op_key("op-1"), &[SavepointFiling::checkout(&main, &read)])
            .unwrap_err();
        assert!(
            matches!(&err, VcsError::Refused { refusal, .. } if refusal.why == crate::vcs::Why::Moved),
            "{err}"
        );
        assert_eq!(
            GitVcs::store_view(&main)
                .unwrap()
                .saved_checkout(&op_key("op-1")),
            None
        );
    }

    #[test]
    fn a_checkout_s_filing_refuses_a_checkout_of_another_store() {
        let (_tmp, main, _a, _b) = store_with(&[]);
        let (_other_tmp, other, _, _) = store_with(&[]);
        let err = store(&main)
            .file_savepoints(
                &op_key("op-1"),
                &[SavepointFiling::checkout(
                    &other,
                    &crate::git::handle::open(&other)
                        .and_then(|c| c.view())
                        .unwrap(),
                )],
            )
            .unwrap_err();
        assert!(
            format!("{err}").contains("not a checkout of this store"),
            "{err}"
        );
        assert_eq!(
            GitVcs::store_view(&main).unwrap().kept.savepoints,
            BTreeMap::new()
        );
    }

    #[test]
    fn a_branchs_first_filing_under_a_key_stands_and_a_checkouts_is_replaced() {
        let (_tmp, main, a, b) = store_with(&["side"]);
        let key = op_key("op-1");
        let filing = |tip: &CommitId| {
            [
                SavepointFiling::checkout(
                    &main,
                    &crate::git::handle::open(&main)
                        .and_then(|c| c.view())
                        .unwrap(),
                ),
                SavepointFiling::Branch {
                    name: name("side"),
                    tip: tip.clone(),
                },
            ]
        };
        store(&main).file_savepoints(&key, &filing(&a)).unwrap();
        git(&main, &["branch", "-f", "side", b.as_str()]);
        git(&main, &["commit", "-q", "--allow-empty", "-m", "c"]);
        let c = id(&git(&main, &["rev-parse", "HEAD"]));
        let effect = store(&main).file_savepoints(&key, &filing(&b)).unwrap();
        let Effect::Savepoints {
            filed: Some(entries),
            ..
        } = &effect
        else {
            panic!("{effect:?}");
        };
        assert!(
            entries.contains(&SavepointEntry::Branch {
                name: name("side"),
                tip: a.clone(),
            }),
            "{entries:?}"
        );
        assert!(
            entries.contains(&SavepointEntry::Checkout {
                on: Some(name("main")),
                tip: c,
            }),
            "{entries:?}"
        );
        assert_eq!(entries.len(), 2, "{entries:?}");
        let mut view = GitVcs::store_view(&main).unwrap();
        view.apply(&effect);
        assert_eq!(view, GitVcs::store_view(&main).unwrap());
    }

    #[test]
    fn a_drop_takes_what_it_names_and_keeps_first_what_only_a_savepoint_reaches() {
        let (_tmp, main, a, b) = store_with(&["side"]);
        let key = op_key("op-1");
        git(&main, &["commit", "-q", "--allow-empty", "-m", "c"]);
        let c = id(&git(&main, &["rev-parse", "HEAD"]));
        store(&main)
            .file_savepoints(
                &key,
                &[
                    SavepointFiling::checkout(
                        &main,
                        &crate::git::handle::open(&main)
                            .and_then(|c| c.view())
                            .unwrap(),
                    ),
                    SavepointFiling::Branch {
                        name: name("side"),
                        tip: a.clone(),
                    },
                ],
            )
            .unwrap();
        let mut view = GitVcs::store_view(&main).unwrap();
        let dropped = GitVcs::drop_savepoints(&main, &key, Dropped::Branch(name("side"))).unwrap();
        view.apply(&dropped);
        assert_eq!(view, GitVcs::store_view(&main).unwrap());
        assert_eq!(view.kept.savepoints[&key].len(), 1);
        git(&main, &["reset", "-q", "--hard", b.as_str()]);
        let dropped = store(&main)
            .drop_savepoints(&key, SavepointDrop::KeepUnreached)
            .unwrap();
        view.apply(&dropped);
        let now = GitVcs::store_view(&main).unwrap();
        assert_eq!(view.kept, now.kept);
        assert_eq!(now.kept.savepoints, BTreeMap::new());
        assert_eq!(
            now.kept
                .backups
                .iter()
                .map(|k| k.tip.id())
                .collect::<Vec<_>>(),
            [&c],
            "only c is reached by nothing but the starting state"
        );
        assert!(store(&main)
            .drop_savepoints(&key, SavepointDrop::All)
            .is_ok());
    }

    #[test]
    fn a_branch_a_checkout_holds_moves_through_that_checkout_not_the_store() {
        let (tmp, main, a, b) = store_with(&["side"]);
        let linked = tmp.path().join("linked");
        git(
            &main,
            &["worktree", "add", "-q", linked.to_str().unwrap(), "side"],
        );
        let err = store(&main)
            .move_branch(mv("side", Expect::Tip(a), &b, MoveWarrant::FastForward))
            .unwrap_err();
        assert!(format!("{err}").contains("checked out"), "{err}");
    }

    #[test]
    fn an_upstream_is_set_only_from_what_it_was_read_as() {
        let (_tmp, main, _a, _b) = store_with(&["side"]);
        let origin = Upstream {
            remote: RemoteHandle::new("origin"),
            branch: name("side"),
        };
        let other = Upstream {
            remote: RemoteHandle::new("other"),
            branch: name("x"),
        };
        let s = store(&main);
        assert_eq!(
            s.set_takes_in_from(&name("side"), None, Some(&origin))
                .unwrap(),
            Effect::Upstream {
                branch: name("side"),
                to: Some(origin.clone()),
            }
        );
        assert!(s
            .set_takes_in_from(&name("side"), None, Some(&other))
            .is_err());
        s.set_takes_in_from(&name("side"), Some(&origin), None)
            .unwrap();
        assert_eq!(
            GitVcs::store_view(&main)
                .unwrap()
                .takes_in_from(&name("side")),
            None
        );
    }

    #[test]
    fn a_rename_refuses_a_taken_name_and_a_moved_tip_and_keeps_its_holder() {
        let (tmp, main, a, b) = store_with(&["side", "taken"]);
        let linked = tmp.path().join("linked");
        git(
            &main,
            &["worktree", "add", "-q", linked.to_str().unwrap(), "side"],
        );
        let s = store(&main);
        assert!(s.rename_branch(&name("side"), &name("taken"), &a).is_err());
        assert!(s.rename_branch(&name("side"), &name("new"), &b).is_err());
        let mut view = GitVcs::store_view(&main).unwrap();
        let effect = s.rename_branch(&name("side"), &name("new"), &a).unwrap();
        view.apply(&effect);
        assert_eq!(view, GitVcs::store_view(&main).unwrap());
    }
}
