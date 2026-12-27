//! git's `core.safecrlf` with `core.autocrlf` in the operator's config: rwv
//! records its own files and keeps what it discards whatever a line ending
//! git converts would say.

use super::submodule_recurse_setting_test::{stopped, Stopped};
use super::submodule_update_test::{rwv_output_with, weave};

const CONVERTING_AND_STRICT: &[(&str, &str)] = &[
    ("protocol.file.allow", "always"),
    ("core.autocrlf", "true"),
    ("core.safecrlf", "true"),
];

#[test]
fn a_lock_is_committed_where_git_refuses_a_line_ending_it_converts() {
    let weave = weave();
    weave.add();

    let (done, said) =
        rwv_output_with(&weave.primary, CONVERTING_AND_STRICT, &["lock", "--commit"]);

    assert!(done, "{said}");
}

#[test]
fn an_abort_keeps_an_edit_where_git_refuses_a_line_ending_it_converts() {
    let Stopped { seat, .. } = stopped("false", "app");
    std::fs::write(seat.app.join("README"), "mine\n").unwrap();

    let (done, said) = rwv_output_with(&seat.workweave(), CONVERTING_AND_STRICT, &["abort"]);

    assert!(done, "{said}");
    assert!(said.contains("restore point"), "{said}");
}
