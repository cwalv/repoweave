//! A write an operation's step left cut short is that operation's to
//! finish, and only its own `--continue` or abort may. Each takes them all up
//! before anything else it does, so no step of theirs meets one, and the
//! operation never drops its record while one stands. One the operator moved
//! since cannot be finished: the continue refuses naming it, the abort
//! restores everything else and names it, and either ends it under
//! `--abandon-interrupted`.

use std::path::{Path, PathBuf};

use crate::cli::consent::AbandonInterruptedConsent;
use crate::manifest::{RepoKey, VcsType};
use crate::op_state::{self, OpVerb, OwnerRecord, ResolvedOwner};
use crate::refusal::RefusalKind;
use crate::vcs::{RecordKey, RecoverHow, Vcs, VcsError};
use crate::workspace::{project_dir, WorkspaceContext};

/// The checkouts `record`'s steps write, each with the VCS it is held in:
/// each repo the record names a backend for, in the workspace that owns the
/// operation and, for a landing, in its target; each member a take-in moves
/// in place in another workspace; and, for a member move, the destination
/// project's checkout. The record names them, so a manifest a stop left
/// unparseable does not narrow them.
pub(crate) fn checkouts(record: &OwnerRecord, owner: &Path) -> Vec<(PathBuf, Box<dyn Vcs>)> {
    let header = record.header();
    let mut workspaces = vec![owner.to_path_buf()];
    if header.verb == OpVerb::Land {
        if let Some(target) = &header.target {
            if target.as_path() != owner {
                workspaces.push(target.as_path().to_path_buf());
            }
        }
    }
    let at = |workspace: &Path, repo: &RepoKey| match repo {
        RepoKey::Project => project_dir(workspace, &header.project),
        RepoKey::Member(path) => workspace.join(path.as_path()),
    };
    let mut out: Vec<(PathBuf, Box<dyn Vcs>)> = Vec::new();
    for workspace in &workspaces {
        for (repo, vcs_type) in &record.backends {
            out.push((at(workspace, repo), crate::vcs::vcs_for(*vcs_type)));
        }
    }
    if let Some(take_in) = &record.take_in {
        for (key, receiving) in &take_in.receiving {
            if let (RepoKey::Member(repo), op_state::Moves::InPlace { workspace }) =
                (key, &receiving.moves)
            {
                out.push((
                    workspace.join(repo.as_path()),
                    crate::vcs::vcs_for(backend_type(record, key)),
                ));
            }
        }
        if let Some(moving) = &take_in.moving {
            out.push((project_dir(owner, &moving.to), crate::vcs::project_vcs()));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

fn backend_type(record: &OwnerRecord, repo: &RepoKey) -> VcsType {
    record.backends.get(repo).copied().unwrap_or(VcsType::Git)
}

/// A write of the operation's own that `recover` refused to finish, left as
/// the kill left it.
pub(crate) struct Unfinished {
    pub dir: PathBuf,
    pub why: String,
}

/// Finish every write of `record`'s operation a kill or a failed step left
/// cut short: in each of [`checkouts`], and each linked checkout created or
/// removed in a store the operation reaches. One `recover` refuses to finish
/// (the checkout moved since, a holder took it, what it names is gone) is
/// returned, or under `abandon` ended where it stands with what it held kept.
pub(crate) fn finish(
    views: &crate::views::Views,
    record: &OwnerRecord,
    owner: &Path,
    primary: &Path,
    verb: &str,
    abandon: Option<AbandonInterruptedConsent>,
) -> anyhow::Result<Vec<Unfinished>> {
    let own = RecordKey::Op {
        op: record.id.clone(),
        n: 0,
    };
    let mut unfinished = Vec::new();
    for (dir, vcs) in checkouts(record, owner) {
        if !dir.exists() || views.handle(vcs.as_ref(), &dir).is_err() {
            continue;
        }
        let seen = views.checkout(vcs.as_ref(), &dir)?;
        if !same_op(seen.interrupted.as_ref().and_then(|i| i.key.as_ref()), &own) {
            continue;
        }
        match views.recover(vcs.as_ref(), &dir, RecoverHow::Resolve) {
            Ok(recovered) => {
                report_kept(verb, &dir, kept_names(&recovered));
                if let crate::vcs::Recovered::Finished { kept, .. } = &recovered {
                    for line in kept
                        .iter()
                        .flat_map(crate::vcs::BackupWitness::says_unhidden)
                    {
                        eprintln!("  {line}");
                    }
                }
            }
            Err(e) if unfinishable(&e) => match abandon {
                Some(_) => {
                    let abandoned = views.recover(vcs.as_ref(), &dir, RecoverHow::Abandon)?;
                    report_abandoned(verb, &dir, kept_names(&abandoned));
                }
                None => unfinished.push(Unfinished {
                    dir,
                    why: format!("{e:#}"),
                }),
            },
            Err(e) => return Err(e.into()),
        }
    }
    unfinished.extend(finish_linked(
        views, record, owner, primary, verb, &own, abandon,
    )?);
    Ok(unfinished)
}

/// What `recover` refuses where the operator, or another process, moved what
/// the write would finish: the exits are the abandon and the abort.
fn unfinishable(e: &VcsError) -> bool {
    matches!(e, VcsError::Refused { .. } | VcsError::NotInStore { .. })
}

fn kept_names(recovered: &crate::vcs::Recovered) -> Vec<String> {
    match recovered {
        crate::vcs::Recovered::Finished { kept, .. }
        | crate::vcs::Recovered::Abandoned { kept, .. } => {
            kept.iter().map(|w| w.backup().name.to_string()).collect()
        }
        _ => Vec::new(),
    }
}

fn same_op(standing: Option<&RecordKey>, own: &RecordKey) -> bool {
    matches!(
        (standing, own),
        (Some(RecordKey::Op { op: a, .. }), RecordKey::Op { op: b, .. }) if a == b
    )
}

fn report_kept(verb: &str, dir: &Path, kept: Vec<String>) {
    eprintln!(
        "rwv {verb}: finished the interrupted write of the checkout {} this operation began",
        dir.display()
    );
    for name in kept {
        eprintln!("  what was written there since is kept as restore point {name} (`rwv restore-point list`)");
    }
}

fn report_abandoned(verb: &str, dir: &Path, kept: Vec<String>) {
    eprintln!(
        "rwv {verb}: ended the interrupted write of the checkout {} this operation began, and \
         left the checkout as it stands",
        dir.display()
    );
    for name in kept {
        eprintln!(
            "  what that write held is kept as restore point {name} (`rwv restore-point list`)"
        );
    }
}

fn finish_linked(
    views: &crate::views::Views,
    record: &OwnerRecord,
    owner: &Path,
    primary: &Path,
    verb: &str,
    own: &RecordKey,
    abandon: Option<AbandonInterruptedConsent>,
) -> anyhow::Result<Vec<Unfinished>> {
    let store_of = |repo: &RepoKey| match repo {
        RepoKey::Member(path) => primary.join(path.as_path()),
        RepoKey::Project => project_dir(primary, &record.project),
    };
    let mut stores: Vec<(VcsType, PathBuf)> = Vec::new();
    let mut add = |vcs_type, store: PathBuf| {
        if !stores.iter().any(|(_, held)| held == &store) {
            stores.push((vcs_type, store));
        }
    };
    for repo in record.backends.keys() {
        add(backend_type(record, repo), store_of(repo));
    }
    if let Some(take_in) = &record.take_in {
        for (_, write) in take_in.linked_writes(&record.id) {
            add(backend_type(record, &write.repo), write.store.clone());
        }
        for path in take_in.made_in_target() {
            let repo = RepoKey::Member(path.clone());
            add(backend_type(record, &repo), store_of(&repo));
        }
    }
    let mut unfinished = Vec::new();
    for (vcs_type, store) in stores {
        let vcs = crate::vcs::vcs_for(vcs_type);
        let Ok(view) = views.store(vcs.as_ref(), &store) else {
            continue;
        };
        for write in view.linked_writes.clone() {
            let Some(stopped) = write.interrupted else {
                continue;
            };
            if !same_op(stopped.key.as_ref(), own) {
                continue;
            }
            match views.recover_linked(vcs.as_ref(), &store, &write.dir, RecoverHow::Resolve) {
                Ok(crate::vcs::LinkedRecovered::Finished { kept, held }) => {
                    let held = held.map(|k| k.name.to_string());
                    let mut names: Vec<String> =
                        kept.into_iter().map(|k| k.name.to_string()).collect();
                    report_kept(verb, &write.dir, names.clone());
                    if let Some(name) = held {
                        eprintln!(
                            "  what the checkout held is kept as restore point {name} \
                             (`rwv restore-point list`)"
                        );
                        names.push(name);
                    }
                    if let Some(key) = &stopped.key {
                        op_state::linked_done(owner, key, &names)?;
                    }
                }
                Ok(_) => {}
                Err(e) if unfinishable(&e) => match abandon {
                    Some(_) => {
                        views.recover_linked(
                            vcs.as_ref(),
                            &store,
                            &write.dir,
                            RecoverHow::Abandon,
                        )?;
                        report_abandoned(verb, &write.dir, Vec::new());
                    }
                    None => unfinished.push(Unfinished {
                        dir: write.dir.clone(),
                        why: format!("{e:#}"),
                    }),
                },
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(unfinished)
}

/// The operation `ctx` runs inside, when `invoked` and `project` are what its
/// record names: only that operation's own `--continue` may take up its
/// writes, and a mismatch is the verb's own resume check to refuse.
fn own_operation(
    ctx: &WorkspaceContext,
    invoked: OpVerb,
    project: Option<&str>,
) -> anyhow::Result<Option<ResolvedOwner>> {
    let Some(owner) = op_state::resolve_to_owner(ctx.active_path())? else {
        return Ok(None);
    };
    let matches = owner.record.verb == invoked
        && project.is_none_or(|project| project == owner.record.project.as_str());
    Ok(matches.then_some(owner))
}

/// Take up, for `invoked`'s `--continue`, every write of its operation a kill
/// cut short; refuse, naming the exits, while one cannot be finished.
pub(crate) fn finish_on_continue(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    invoked: OpVerb,
    project: Option<&str>,
    abandon: Option<AbandonInterruptedConsent>,
) -> anyhow::Result<()> {
    let Some(owner) = own_operation(ctx, invoked, project)? else {
        return Ok(());
    };
    let resume = op_state::resume_command(invoked);
    let unfinished = finish(
        views,
        &owner.record,
        owner.owner_workspace.as_path(),
        ctx.primary_path(),
        resume.trim_start_matches("rwv "),
        abandon,
    )?;
    let resume = op_state::resume_command_at(invoked, owner.owner_workspace.as_path());
    let abort = crate::workspace::addressed(owner.owner_workspace.as_path(), "rwv abort");
    if unfinished.is_empty() {
        return Ok(());
    }
    crate::refuse!(
        RefusalKind::InterruptedWriteMoved,
        "{resume}: a write this operation began was cut short, and cannot be finished: {}\n\
         Either end it and go on, leaving the checkout as it stands and keeping what the \
         write held as a restore point:\n\t{resume} --abandon-interrupted\n\
         or roll the operation back, every other checkout restored:\n\t{abort}",
        unfinished
            .iter()
            .map(|u| format!("\n  {}: {}", u.dir.display(), u.why))
            .collect::<String>()
    );
}

/// Take up, for an abort, every write of the operation a kill cut short. One
/// that cannot be finished stays interrupted, and the abort's plan names it.
pub(crate) fn finish_on_abort(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    abandon: Option<AbandonInterruptedConsent>,
) -> anyhow::Result<()> {
    let Some(owner) = op_state::resolve_to_owner(ctx.active_path())? else {
        return Ok(());
    };
    finish(
        views,
        &owner.record,
        owner.owner_workspace.as_path(),
        ctx.primary_path(),
        "abort",
        abandon,
    )?;
    Ok(())
}
