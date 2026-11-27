//! A write an operation's step left cut short is that operation's to
//! finish, and only its own `--continue` or abort may. Each takes them all up
//! before anything else it does, so no step of theirs meets one, and the
//! operation never drops its record while one stands.

use std::path::{Path, PathBuf};

use crate::manifest::{Manifest, RepoKey};
use crate::op_state::{self, OpVerb, OwnerRecord};
use crate::workspace::project_dir;

/// The checkouts `record`'s steps write: its project's checkout and each
/// member's, in the workspace that owns it and, for a landing, in its
/// target; and each member a take-in moves in place in another workspace.
/// Members are read from `owner`'s manifest of the operation's project.
pub(crate) fn checkouts(record: &OwnerRecord, owner: &Path) -> Vec<PathBuf> {
    let header = record.header();
    let mut workspaces = vec![owner.to_path_buf()];
    if header.verb == OpVerb::Land {
        if let Some(target) = &header.target {
            if target.as_path() != owner {
                workspaces.push(target.as_path().to_path_buf());
            }
        }
    }
    let manifest =
        Manifest::from_path(&project_dir(owner, &header.project).join(Manifest::FILE_NAME)).ok();
    let mut out = Vec::new();
    for workspace in &workspaces {
        out.push(project_dir(workspace, &header.project));
        if let Some(manifest) = &manifest {
            out.extend(
                manifest
                    .iter_repo_paths()
                    .map(|repo| workspace.join(repo.as_path())),
            );
        }
    }
    if let Some(take_in) = &record.take_in {
        for (key, receiving) in &take_in.receiving {
            if let (RepoKey::Member(repo), op_state::Moves::InPlace { workspace }) =
                (key, &receiving.moves)
            {
                out.push(workspace.join(repo.as_path()));
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Finish every write of `record`'s operation a kill or a failed step left
/// cut short in [`checkouts`].
pub(crate) fn finish(
    views: &crate::views::Views,
    record: &OwnerRecord,
    owner: &Path,
) -> Result<(), crate::vcs::VcsError> {
    let key = crate::vcs::RecordKey::Op {
        op: record.header().id,
        n: 0,
    };
    let vcs = crate::vcs::project_vcs();
    for dir in checkouts(record, owner).iter().filter(|dir| dir.exists()) {
        if views.handle(vcs.as_ref(), dir).is_err() {
            continue;
        }
        views.finish_interrupted(vcs.as_ref(), dir, Some(&key))?;
    }
    Ok(())
}
