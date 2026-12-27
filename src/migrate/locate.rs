use crate::path_spelling::CanonicalPath;
use crate::refusal::RefusalKind;
use std::path::{Path, PathBuf};

/// The primary weave the directory `from` belongs to, found without trusting
/// any workweave marker: the VCS's own registration of the project checkout
/// names the clone, and the clone sits in the primary.
pub(super) fn primary_of(from: &Path) -> anyhow::Result<PathBuf> {
    let start = CanonicalPath::existing(from)
        .map_err(|e| crate::untokened!(EnvironmentPassthrough, "{}: {e:#}", from.display()))?;
    let Some(root) = crate::workspace::enclosing_weaves(
        start.as_path(),
        crate::workspace::WeaveSearch::IncludingPath,
    )
    .next() else {
        crate::refuse!(
            RefusalKind::NoWeaveRoot,
            "{} is in no weave: no directory above it holds `projects/`",
            start.as_path().display()
        );
    };
    let projects = crate::workspace::discover_projects(root);
    for project in &projects {
        if let Some(primary) = crate::workspace::relation_primary(root, project)? {
            return Ok(primary.as_path().to_path_buf());
        }
    }
    if projects.is_empty() {
        if let Some(primary) = marker_primary(root) {
            return Ok(primary);
        }
        if crate::workspace::WorkweaveMarker::path_in(root).exists() {
            crate::refuse!(
                RefusalKind::NoWeaveRoot,
                "{root}: no project checkout is left here to say which weave this workweave \
                 belongs to, and its marker does not name one that is there. Name the primary \
                 weave:\n  rwv -C <primary> doctor --migrate",
                root = root.display()
            );
        }
    }
    Ok(root.to_path_buf())
}

fn marker_primary(root: &Path) -> Option<PathBuf> {
    let text = crate::workspace::WorkweaveMarker::path_in(root)
        .read_to_string()
        .ok()?;
    let held: serde_json::Value = serde_json::from_str(&text).ok()?;
    let primary = PathBuf::from(held.get("primary")?.as_str()?);
    crate::workspace::is_workspace_root(&primary).then_some(primary)
}

/// One checkout of a project: the workspace it sits in, and its directory.
pub(super) struct Checkout {
    pub(super) project: crate::manifest::ProjectName,
    pub(super) workspace: PathBuf,
    pub(super) dir: PathBuf,
}

/// Every checkout of every project in the weave: the primary's, then each
/// workspace a checkout of the project's clone is registered in.
pub(super) fn checkouts(
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<Checkout> {
    let mut found = Vec::new();
    for project in reach.projects(primary) {
        for workspace in reach.workspaces_of(views, primary, &project) {
            if workspace != primary && !reach.reads_workweave_checkouts() {
                continue;
            }
            let dir = crate::workspace::project_dir(&workspace, &project);
            if dir.is_dir() {
                let project = project.clone();
                found.push(Checkout {
                    project,
                    workspace,
                    dir,
                });
            }
        }
    }
    found
}
