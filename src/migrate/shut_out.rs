use super::{digests_format, hold, locate, put_right};
use crate::owned_state::ledger_path;
use crate::reach::Reach;
use crate::views::Views;
use std::path::{Path, PathBuf};

/// Shut the releases before this one out of every workspace of the weave, and name
/// each it can't be done in. Returns whether any was shut now, and how many couldn't be.
pub(super) fn lay_everywhere(views: &Views, primary: &Path) -> (bool, usize) {
    let mut laid: Vec<PathBuf> = Vec::new();
    let mut left_open = 0;
    for workspace in Reach::Weave.workspaces(views, primary) {
        let open = |why: &str, line: &str| {
            outln!(
                "[withheld] rwv 0.28.4 and earlier can still write in {}: {why}\n  {line}",
                workspace.display()
            );
        };
        if !workspace.is_dir() {
            outln!(
                "[left] {}: no folder is there now. Where it comes back, the first command that \
                 writes in it keeps rwv 0.28.4 and earlier out",
                workspace.display()
            );
        } else if crate::shut_out::stands(&workspace) {
            continue;
        } else if let Some(line) = hold::ending(&workspace) {
            left_open += 1;
            open("an operation holds this workspace", &line);
        } else {
            match crate::shut_out::lay(&workspace) {
                Ok(true) => laid.push(workspace),
                Ok(false) => {}
                Err(e) => {
                    left_open += 1;
                    let inside = crate::shut_out::path_in(&workspace).reported();
                    open(&format!("{e:#}"), &put_right(primary, &inside));
                }
            }
        }
    }
    for workspace in &laid {
        outln!(
            "[migrated] {}: rwv 0.28.4 and earlier write nothing in this workspace from now on",
            crate::shut_out::path_in(workspace)
        );
    }
    (!laid.is_empty(), left_open)
}

/// Whether no workspace is shut to rwv 0.28.4, nor has a record of generated files
/// that it can't read.
pub(super) fn nobody(views: &Views, primary: &Path) -> bool {
    let workspaces = Reach::Weave.workspaces(views, primary);
    workspaces.iter().all(|at| !crate::shut_out::stands(at))
        && locate::checkouts(views, primary, &Reach::Weave)
            .iter()
            .filter_map(|checkout| ledger_path(&checkout.dir).read_to_string().ok())
            .all(|text| digests_format::recognizes(&text))
}
