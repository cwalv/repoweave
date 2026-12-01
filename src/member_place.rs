//! `rwv member place`: key a member's entry at the path its url places it at,
//! and move its clone there, carrying its pin and every other field of the entry.

use crate::manifest::{RepoPath, RepoUrl};
use crate::member_branch::Loaded;
use crate::refusal::RefusalKind;
use crate::registry::{recorded_remotes, resolve_to_clone_info, RecordedRemote};
use crate::workspace::WorkspaceContext;
use std::path::Path;

pub(crate) const VERB: &str = "member place";

/// What happens to the clone on disk.
enum Placement {
    MoveFrom,
    AlreadyAt,
}

/// Execute `rwv member place <repo>`.
///
/// Re-keys the entry from `repo` to the path its url places it at, moves the clone there unless one
/// of the entry's remote already stands there, and commits the entry and its
/// pin under the new key, leaving every other edit to `rwv.toml` where it
/// stands. Every refusal is reported before anything changes.
pub fn run_place(
    repo: &str,
    ctx: &WorkspaceContext,
    opts: crate::activate::ActivateOptions,
) -> anyhow::Result<()> {
    if ctx.primary_identity().is_none() {
        crate::refuse!(
            RefusalKind::WrongCheckoutKind,
            "rwv {VERB} moves the canonical clone, which every workweave's checkout of it \
             links to: run it in the primary weave ({})",
            ctx.primary_path().display()
        );
    }
    let views = &crate::views::Views::new();
    let loaded = Loaded::open(views, ctx, VERB)?;
    let from = RepoPath::new(repo)?;
    let Some(entry) = loaded.manifest.get_entry(&from).cloned() else {
        crate::refuse!(
            RefusalKind::RepoNotInManifest,
            "path '{from}' not found in manifest"
        );
    };
    let Some(to) = crate::registry::placement(&entry.url) else {
        crate::refuse!(
            RefusalKind::UnresolvableRepoSource,
            "rwv {VERB}: the url '{}' of '{from}' places it nowhere; set a url that does with \
             `rwv member set-url`",
            entry.url
        );
    };
    let vcs = crate::vcs::vcs_for(entry.vcs_type);
    if from == to {
        let dir = ctx.primary_path().join(from.as_path());
        let added = if dir.exists() {
            views.handle(vcs.as_ref(), &dir)?;
            crate::member_url::ensure_url_remote(vcs.as_ref(), views, &from, &dir, &entry.url)?
        } else {
            None
        };
        match added {
            Some(remote) => report_remote(&from, &remote, &entry.url),
            None => eprintln!("rwv {VERB}: {from} is already at its placement; nothing to change"),
        }
        return Ok(());
    }
    if loaded.manifest.get_entry(&to).is_some() {
        crate::refuse!(
            RefusalKind::OccupiedPlacement,
            "rwv {VERB}: '{to}' is already a member of {}; remove one of the two entries",
            loaded.project
        );
    }
    let sharers = crate::add_remove::find_other_projects_referencing(
        ctx.primary_path(),
        &loaded.project,
        &from,
    );
    if let Some(other) = sharers.first() {
        crate::refuse!(
            RefusalKind::SharedCloneReferenced,
            "rwv {VERB}: '{from}' is also a member of project '{other}', whose entry would keep \
             naming a path nothing holds; move it there first or remove it from that project"
        );
    }

    let (from_dir, to_dir) = (
        ctx.primary_path().join(from.as_path()),
        ctx.primary_path().join(to.as_path()),
    );
    let placement = match (from_dir.exists(), to_dir.exists()) {
        (true, true) => crate::refuse!(
            RefusalKind::OccupiedPlacement,
            "rwv {VERB}: both '{from}' and '{to}' exist on disk; move one aside so a single \
             clone stands for the member"
        ),
        (false, false) => crate::refuse!(
            RefusalKind::MissingCanonicalClone,
            "rwv {VERB}: no clone stands at '{from}' or '{to}'; run `rwv update` to \
             re-materialize it, then re-run `rwv {VERB} {from}`"
        ),
        (true, false) => {
            if views.handle(vcs.as_ref(), &from_dir).is_err() {
                crate::refuse!(
                    RefusalKind::NonCloneAtPlacement,
                    "rwv {VERB}: '{from}' holds no clone to move"
                );
            }
            let held = crate::check::workweaves_holding(views, ctx, &from_dir, entry.vcs_type);
            if !held.is_empty() {
                crate::refuse!(
                    RefusalKind::CloneTopology,
                    "rwv {VERB}: moving '{from}' would strand the linked checkouts of {}; land \
                     and retire each (`rwv land --retire` from it), then re-run `rwv {VERB} {from}`",
                    held.iter()
                        .map(|w| format!("`{w}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            let mut refusals = crate::diagnosis::Report::default();
            crate::member_url::refuse_taken_url_remote(
                vcs.as_ref(),
                views,
                &from,
                &from_dir,
                &entry.url,
                &mut refusals,
            )?;
            refusals.into_result()?;
            Placement::MoveFrom
        }
        (false, true) => {
            if views.handle(vcs.as_ref(), &to_dir).is_err() {
                crate::refuse!(
                    RefusalKind::NonCloneAtPlacement,
                    "rwv {VERB}: '{to}' holds a directory or file that is not a clone; move it \
                     aside and re-run `rwv {VERB} {from}`"
                );
            }
            refuse_foreign(vcs.as_ref(), views, &to_dir, &to, &entry.url)?;
            Placement::AlreadyAt
        }
    };
    crate::manifest_commit::judge(views, &loaded.project_dir)?;

    if let Placement::MoveFrom = placement {
        if let Some(parent) = to_dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        views.deleted(&from_dir);
        views.deleted(&to_dir);
        std::fs::rename(&from_dir, &to_dir).map_err(|e| {
            crate::untokened!(
                EnvironmentPassthrough,
                "rwv {VERB}: could not move {} to {}: {e:#}",
                from_dir.display(),
                to_dir.display()
            )
        })?;
        remove_empty_parents(&from_dir, ctx.primary_path());
    }
    let added =
        crate::member_url::ensure_url_remote(vcs.as_ref(), views, &to, &to_dir, &entry.url)?;

    let mut manifest = loaded.manifest.clone();
    manifest.remove_repo(&from);
    manifest.insert_repo(to.clone(), entry.clone());
    let pin = loaded
        .old
        .as_ref()
        .and_then(|lock| lock.get_entry(&from).cloned());
    let rekeyed = loaded.old.clone().and_then(|mut lock| {
        let held = lock.repositories.remove(&from)?;
        lock.insert_entry(to.clone(), held);
        Some(lock)
    });
    crate::add_remove::settle_manifest_and_lock(
        ctx,
        &loaded.project,
        Some(&manifest),
        rekeyed.as_ref().map(|lock| (views, lock)),
        &[],
        opts,
    )?;
    views.wrote_files(&loaded.project_dir);

    let authored = crate::manifest_commit::authored_across(
        views,
        ctx,
        &loaded.project,
        &[&loaded.manifest, &manifest],
    );
    let (manifest_from, manifest_to, manifest_entry) = (from.clone(), to.clone(), entry.clone());
    let edit_manifest = move |m: &mut crate::manifest::Manifest| {
        m.remove_repo(&manifest_from);
        m.insert_repo(manifest_to.clone(), manifest_entry.clone());
    };
    let (lock_from, lock_to) = (from.clone(), to.clone());
    let edit_lock = move |l: &mut crate::manifest::LockFile| {
        if let Some(held) = l.repositories.remove(&lock_from) {
            l.insert_entry(lock_to.clone(), held);
        }
    };
    crate::manifest_commit::commit(
        views,
        &crate::manifest_commit::MemberCommit {
            project: &loaded.project,
            project_dir: &loaded.project_dir,
            edit_manifest: &edit_manifest,
            edit_lock: pin
                .is_some()
                .then_some(&edit_lock as &dyn Fn(&mut crate::manifest::LockFile)),
            authored: &authored,
            message: &format!("member move {from}\n\n  - {from}: moved to {to}"),
            naming: crate::repin::Naming::Unnamed,
        },
    )?;
    eprintln!("rwv {VERB}: {from} -> {to}");
    if let Some(remote) = added {
        report_remote(&to, &remote, &entry.url);
    }
    Ok(())
}

fn report_remote(member: &RepoPath, remote: &crate::vcs::RemoteHandle, url: &RepoUrl) {
    eprintln!("rwv {VERB}: {member}: remote {remote} added at {url}");
}

fn refuse_foreign(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    dir: &Path,
    at: &RepoPath,
    url: &RepoUrl,
) -> anyhow::Result<()> {
    let declared = resolve_to_clone_info(url)?.url;
    let recorded = recorded_remotes(vcs, views, dir)?;
    if recorded.iter().any(
        |(_, remote)| matches!(remote, RecordedRemote::Url(r) if r.names_same_remote(&declared)),
    ) {
        return Ok(());
    }
    crate::refuse!(
        RefusalKind::ForeignCloneAtPlacement,
        "rwv {VERB}: '{at}' holds a clone that records no remote naming '{declared}'; move it \
         aside, or give the member that clone's url with `rwv member set-url`"
    )
}

fn remove_empty_parents(removed: &Path, root: &Path) {
    let Ok(relative) = removed.strip_prefix(root) else {
        return;
    };
    for parent in relative.ancestors().skip(1) {
        if parent.as_os_str().is_empty() || std::fs::remove_dir(root.join(parent)).is_err() {
            break;
        }
    }
}
