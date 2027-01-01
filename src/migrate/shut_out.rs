use super::hold;
use crate::reach::Reach;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Shut the releases before this one out of every workspace of the weave, and name
/// each it can't be done in. Returns whether any wasn't shut to them.
pub(super) fn lay_everywhere(views: &crate::views::Views, primary: &Path) -> anyhow::Result<bool> {
    let mut workspaces = BTreeSet::from([primary.to_path_buf()]);
    for project in Reach::Weave.projects(primary) {
        workspaces.extend(Reach::Weave.workspaces_of(views, primary, &project));
    }
    let mut laid: Vec<PathBuf> = Vec::new();
    for workspace in workspaces {
        if !workspace.is_dir() {
            outln!(
                "[left] {}: no folder is there now. Where it comes back, the first command that \
                 writes in it keeps rwv 0.28.4 and earlier out",
                workspace.display()
            );
        } else if let Some((why, line)) = hold::any(&workspace) {
            outln!(
                "[withheld] rwv 0.28.4 and earlier can still write in {}: {why}\n  {line}",
                workspace.display()
            );
        } else if crate::shut_out::lay(&workspace)? {
            laid.push(workspace);
        }
    }
    for workspace in &laid {
        outln!(
            "[migrated] {}: rwv 0.28.4 and earlier write nothing in this workspace from now on",
            crate::shut_out::path_in(workspace)
        );
    }
    Ok(!laid.is_empty())
}
