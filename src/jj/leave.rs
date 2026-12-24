//! Leaving a repository on the jj engine. jj's store is read and taken in
//! once more, what only it lists gets a branch, and then git's repository
//! needs neither it nor rwv.

use super::engine::{self, home_unless_bare, workspace_name, Session};
use super::hold::Hold;
use super::moved_elsewhere::branch_let_go;
use super::present::{config, index, leaving, unsupported};
use super::{
    changed_history, checkout, commit_id, failed, gix_at, listed, log_ref, other_versions, pending,
    set_aside, store, JjVcs,
};
use crate::liveness::Runs;
use crate::oplog::entry::OpenEntry;
use crate::oplog::{running, Log};
use crate::path_spelling::CanonicalPath;
use crate::vcs::{
    Backup, BranchMade, LeaveBlock, LeaveHeld, LeaveJudged, Leaving, ListedCommit, Registered,
    Stays, StoreOps as _, UnfinishedVerb, VcsError,
};
use jj_lib::file_util::path_from_bytes;
use jj_lib::ref_name::WorkspaceNameBuf;
use jj_lib::settings::UserSettings;
use pollster::FutureExt as _;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const READ: &str = "read jj's store";

/// jj's store beside a repository, as its files read.
enum Beside {
    Nothing,
    /// Each workspace the latest operations name, with the place recorded.
    Store(BTreeMap<WorkspaceNameBuf, Option<PathBuf>>),
    /// One that does not open, and why.
    Unread(String),
}

fn beside(git: &gix::Repository, home: &Path) -> Result<Beside, VcsError> {
    if !home.join(".jj").exists() || pending::is_half_made(git.common_dir()) {
        return Ok(Beside::Nothing);
    }
    match workspaces(git, home, &engine::settings(git)?) {
        Ok(found) => Ok(Beside::Store(found)),
        Err(why) if may_read_later(&why) => Err(failed(READ, format!("{why:#}"))),
        Err(why) => Ok(Beside::Unread(format!("{why:#}"))),
    }
}

/// Whether what failed is reading a file that is there, as against a file
/// that is missing or says nothing jj understands.
fn may_read_later(why: &anyhow::Error) -> bool {
    use std::io::ErrorKind::{InvalidData, NotADirectory, NotFound, UnexpectedEof};
    why.chain()
        .filter_map(|cause| cause.downcast_ref::<std::io::Error>())
        .any(|e| {
            !matches!(
                e.kind(),
                NotFound | NotADirectory | InvalidData | UnexpectedEof
            )
        })
}

fn workspaces(
    git: &gix::Repository,
    home: &Path,
    settings: &UserSettings,
) -> anyhow::Result<BTreeMap<WorkspaceNameBuf, Option<PathBuf>>> {
    let ws = engine::load_or_why(settings, home)?;
    let jj = ws.repo_loader();
    let mut found = BTreeMap::new();
    for id in jj.op_heads_store().get_op_heads().block_on()? {
        let view = jj.load_operation(&id).block_on()?.view().block_on()?;
        if let Some(head) = changed_history::lacked_by(git, jj, &view) {
            let head = commit_id(head);
            let why = format!("it names commit {}, which git does not hold", head.short());
            return Err(failed(READ, why).into());
        }
        for name in view.wc_commit_ids().keys() {
            let place = jj.workspace_store().get_workspace_path(name)?;
            found.insert(name.clone(), place);
        }
    }
    Ok(found)
}

fn standing(git: &gix::Repository) -> Result<Vec<Registered>, VcsError> {
    let mut found = store::registered(git)?;
    found.retain(|reg| !reg.gone);
    Ok(found)
}

/// The `.jj/repo` that the `.jj` of the linked `checkout` names as its store.
fn named_store(checkout: &Path) -> Option<PathBuf> {
    let dotjj = checkout.join(".jj");
    let named = std::fs::read(dotjj.join("repo")).ok()?;
    Some(dotjj.join(path_from_bytes(&named).ok()?))
}

/// Whether the `.jj` of the linked `checkout` is a workspace of the store in
/// `home`, which may be gone already.
fn links_to(checkout: &Path, home: &Path) -> bool {
    let named = named_store(checkout);
    let lives = named
        .as_deref()
        .and_then(Path::parent)
        .and_then(Path::parent);
    lives.is_some_and(|lives| CanonicalPath::of(lives).same_directory(home))
}

/// Whether a kill left the `.jj` of the checkout registered as `reg` half made.
fn has_half_a_dotjj(reg: &Registered) -> bool {
    reg.private_dir
        .as_deref()
        .is_some_and(pending::is_half_made)
}

/// Whether the checkout registered as `reg` has something to be taken in, or a
/// `.jj` that is one of the store in `home` once it is, as where the repository
/// has moved since.
fn is_to_be_taken_in(reg: &Registered, home: &Path) -> Result<bool, VcsError> {
    if reg.home || links_to(&reg.dir, home) || has_half_a_dotjj(reg) {
        return Ok(true);
    }
    if !reg.dir.join(".jj").exists() {
        return Ok(branch_let_go(&reg.dir)?.is_some());
    }
    Ok(named_store(&reg.dir).is_some_and(|store| !store.exists()))
}

/// `listed`, by the branches that together reach all of it: one for each that
/// no other of them stands on.
fn onto_branches(
    git: &gix::Repository,
    listed: Vec<ListedCommit>,
    held: &[crate::vcs::CommitId],
) -> Result<Vec<BranchMade>, VcsError> {
    let ids: Vec<_> = listed.iter().map(|commit| commit.id.clone()).collect();
    let below: BTreeSet<_> = leaving::region(git, &ids, held)?
        .into_iter()
        .flat_map(|(_, parents)| parents)
        .collect();
    let tips: Vec<_> = ids.into_iter().filter(|id| !below.contains(id)).collect();
    let mut made = Vec::new();
    for (name, commit) in leaving::make_branches(git, &tips)?.into_iter().zip(tips) {
        let reached: BTreeSet<_> = leaving::region(git, std::slice::from_ref(&commit), held)?
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let holds = listed.iter().filter(|one| reached.contains(&one.id));
        made.push(BranchMade {
            name,
            commit,
            holds: holds.cloned().collect(),
        });
    }
    Ok(made)
}

/// Why each `.jj`, each checkout and all that rwv set aside for its operator
/// stays.
fn out_of_reach(git: &gix::Repository, home: &Path) -> Result<Vec<Stays>, VcsError> {
    let mut stays = leaving::set_aside_by_writes(git.common_dir());
    stays.extend(leaving::kept_for_operations(git)?);
    for reg in store::registered(git)? {
        let dotjj = reg.dir.join(".jj");
        if reg.gone {
            stays.push(Stays {
                what: reg.dir.display().to_string(),
                why: "a checkout registered there is not there now; if it comes back, a .jj in \
                      it names a store that is gone"
                    .to_owned(),
            });
        } else if !reg.home
            && dotjj.exists()
            && !links_to(&reg.dir, home)
            && !has_half_a_dotjj(&reg)
        {
            stays.push(Stays {
                what: dotjj.display().to_string(),
                why: "it belongs to another jj store than this repository's".to_owned(),
            });
        }
    }
    for aside in set_aside::standing_in(home) {
        stays.push(Stays {
            what: aside.display().to_string(),
            why: "a jj store moved aside by hand; it holds jj's log of operations".to_owned(),
        });
    }
    Ok(stays)
}

impl Leaving for JjVcs {
    fn judge(&self, home: &Path) -> Result<LeaveJudged, VcsError> {
        let mut judged = LeaveJudged::default();
        if let Some(at) = leaving::inside_jj(home) {
            judged.blocks.push(LeaveBlock::RepositoryInside { at });
            return Ok(judged);
        }
        let git = gix_at(home)?;
        let Some(lives) = home_unless_bare(&git)? else {
            return Err(VcsError::marked_bare(home));
        };
        if !CanonicalPath::of(&lives).same_directory(home) {
            judged
                .blocks
                .push(LeaveBlock::LinkedElsewhere { home: lives });
            return Ok(judged);
        }
        for reg in standing(&git)? {
            let repo = gix_at(&reg.dir)?;
            judged
                .blocks
                .extend(LeaveBlock::waiting(&reg.dir, repo.git_dir()));
            unsupported::at_open(&repo, &reg.dir)?;
            index::open(&repo)?;
            judged.checkouts.push(reg.dir);
        }
        other_versions::refuse_a_newer(home)?;
        let Beside::Store(held) = beside(&git, home)? else {
            return Ok(judged);
        };
        let mut checkouts = BTreeSet::new();
        for reg in store::registered(&git)?.iter().filter(|reg| !reg.gone) {
            checkouts.insert(workspace_name(&gix_at(&reg.dir)?));
        }
        for (name, place) in held {
            let Some(dir) = place.filter(|dir| dir.join(".jj").exists()) else {
                continue;
            };
            let is_a_checkout = judged
                .checkouts
                .iter()
                .any(|at| CanonicalPath::of(at).same_directory(&dir));
            if !checkouts.contains(&name) && !is_a_checkout {
                judged.blocks.push(LeaveBlock::WorkspaceOutside {
                    name: name.as_symbol().to_string(),
                    dir,
                });
            }
        }
        Ok(judged)
    }

    fn unfinished_verbs(&self, primary: &Path) -> anyhow::Result<Vec<UnfinishedVerb>> {
        let log = Log::in_primary(primary);
        let mut found = Vec::new();
        for open in log.open_entries()? {
            let entry = match open {
                OpenEntry::Entry(entry) => entry,
                OpenEntry::Unreadable(why) => {
                    found.push(UnfinishedVerb::Unreadable(why.to_string()));
                    continue;
                }
            };
            let workspace = PathBuf::from(&entry.head.workspaces[0]);
            found.push(if running::has_op(&workspace) {
                UnfinishedVerb::InOperation(workspace)
            } else {
                UnfinishedVerb::Alone {
                    runs: log.runs(&entry.head.id) != Runs::No,
                    verb: entry.verb.clone(),
                    workspace,
                    entry: entry.head.id.clone(),
                }
            });
        }
        Ok(found)
    }

    fn lock(&self, home: &Path) -> Result<Box<dyn std::any::Any>, VcsError> {
        Ok(Box::new(pending::enter_beside(&gix_at(home)?)?))
    }

    fn hold(&self, home: &Path) -> Result<LeaveHeld, VcsError> {
        let git = gix_at(home)?;
        let mut held = LeaveHeld::default();
        let beside = beside(&git, home)?;
        if let Beside::Store(_) = &beside {
            for reg in standing(&git)? {
                if is_to_be_taken_in(&reg, home)? {
                    checkout::open(&reg.dir)?;
                    drop(Session::open(&reg.dir)?);
                }
            }
        }
        crate::test_pause::point("leave-taken-in");

        let git = gix_at(home)?;
        let store = store::as_it_stands(&git)?;
        let mut view = store.view()?;
        let mut on_no_branch = Vec::new();
        for reg in view.checkouts.iter().filter(|reg| !reg.gone) {
            if leaving::is_off_its_branch_by_jj(&reg.dir)? {
                on_no_branch.push(reg.dir.clone());
            }
        }
        view.checkouts
            .retain(|reg| !on_no_branch.contains(&reg.dir));
        let named = view.named_commits();
        let listed = match &beside {
            Beside::Store(_) => listed::beyond(&git, store.history(), &named)?,
            Beside::Nothing | Beside::Unread(_) => engine::load(&engine::settings(&git)?, home)
                .and_then(|ws| listed::still_held(ws.repo_loader(), &git, home))
                .unwrap_or_default(),
        };
        held.branches = onto_branches(&git, listed, &named)?;
        held.in_conflict = leaving::in_conflict(&gix_at(home)?)?;
        held.stays = out_of_reach(&git, home)?;
        let not_read = match &beside {
            Beside::Unread(_) => Some("jj's store does not open"),
            Beside::Nothing => Some("jj's store is gone"),
            Beside::Store(_) if !set_aside::standing_in(home).is_empty() => {
                Some("a jj store was moved aside there and is not read")
            }
            Beside::Store(_) => None,
        };
        let kept = not_read.map(|why| leaving::kept_unread(&git, home, why));
        let kept = kept.transpose()?.flatten();
        held.keeping_refs_stay = kept.is_some();
        held.stays.extend(kept);
        if let Beside::Unread(why) = beside {
            held.unread = Some(format!("jj's store does not open ({why})"));
        }
        Ok(held)
    }

    fn release(&self, home: &Path, held: &LeaveHeld) -> Result<(), VcsError> {
        let git = gix_at(home)?;
        let store = store::as_it_stands(&git)?;
        log_ref::let_go(&store, &|| Ok(BTreeSet::new()))?;
        leaving::drop_refs_and_settings(&git, held)?;
        leaving::remove_empty_ref_dirs(git.common_dir());
        Ok(())
    }

    fn remove(&self, home: &Path) -> Result<Vec<PathBuf>, VcsError> {
        let git = gix_at(home)?;
        if let Some(hold) = Hold::standing(&git) {
            hold.without_jj();
        }
        let mut removed = Vec::from_iter(leaving::remove_dotjj(home)?);
        crate::test_pause::point("leave-store-gone");
        for reg in standing(&git)? {
            if !reg.home && (links_to(&reg.dir, home) || has_half_a_dotjj(&reg)) {
                removed.extend(leaving::remove_dotjj(&reg.dir)?);
            }
        }
        for reg in store::registered(&git)? {
            if let Some(private) = &reg.private_dir {
                leaving::remove_own_files(private)?;
            }
        }
        leaving::remove_own_files(git.common_dir())?;
        leaving::remove_lock(git.common_dir())?;
        Ok(removed)
    }

    fn restore_points(&self, home: &Path) -> Result<Vec<Backup>, VcsError> {
        Ok(store::as_it_stands(&gix_at(home)?)?.view()?.kept.backups)
    }

    fn drop_setting(&self, home: &Path, key: &str, value: &str) -> Result<Vec<String>, VcsError> {
        let git = gix_at(home)?;
        config::drop_local_value(git.common_dir(), key, value)?;
        config::local_values(git.common_dir(), key)
    }

    fn remove_log(&self, primary: &Path) -> anyhow::Result<bool> {
        Log::in_primary(primary).clear()
    }
}
