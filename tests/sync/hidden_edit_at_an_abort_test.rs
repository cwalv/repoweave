//! What an abort takes back of an edit git is told not to compare is kept in
//! the restore point it makes, and `restore-point show` prints it whole.

use super::files_beside_a_settled_stop_test::{save, stopped, WORK};
use crate::common::{cli, git_in};
use std::path::Path;

const APP: &str = "github/acme/app";

fn sides(app: &Path, side: u8) {
    save(app, "f", &format!("side {side}\n"));
    if side != 1 {
        save(app, "h", &format!("h{side}\n"));
    }
}

/// Where the abort takes the edit, the restore point it names shows it whole
/// and the mark stands. Returns whether it was taken.
fn abort_over_a_hidden_edit(verb: (&'static str, &str), mark: &str, file: &str) -> bool {
    let at = stopped(verb, &sides);
    git_in(&at.app, &["update-index", mark, file]);
    let mut edit = std::fs::read_to_string(at.app.join(file)).unwrap();
    edit.push_str(WORK);
    save(&at.app, file, &edit);
    let out = cli::run(&["abort"], &at.seat);
    let shown = cli::describe(&out);
    let after = std::fs::read_to_string(at.app.join(file)).unwrap();
    if after == edit {
        return false;
    }
    assert!(out.status.success(), "{verb:?} {mark} {file}: {shown}");
    let name = "proj--seat/aborted-working-copy";
    let held = String::from_utf8_lossy(
        &cli::succeed(&["restore-point", "show", APP, name, "--", file], &at.seat).stdout,
    )
    .into_owned();
    assert_eq!(held, edit, "{verb:?} {mark} {file}: {shown}");
    true
}

#[cfg(feature = "jj-engine")]
#[test]
fn an_assume_unchanged_edit_an_abort_takes_is_in_its_restore_point() {
    let mut taken = 0;
    for verb in [("sync", "linear"), ("sync", "merge")] {
        for file in ["g", "h"] {
            taken += usize::from(abort_over_a_hidden_edit(verb, "--assume-unchanged", file));
        }
    }
    assert!(taken >= 1, "no abort took an assume-unchanged edit");
}

#[test]
fn a_skip_worktree_edit_is_never_taken_by_an_abort() {
    for verb in [("sync", "linear"), ("sync", "merge")] {
        for file in ["g", "h"] {
            assert!(
                !abort_over_a_hidden_edit(verb, "--skip-worktree", file),
                "{verb:?} {file}"
            );
        }
    }
}
