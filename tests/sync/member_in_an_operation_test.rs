//! The verbs that only record, protect or remove a member's checkout are held
//! by the edits it holds, never by a VCS operation in progress there: one that
//! left no edits does not stop them, and one that did is judged as edits, with
//! the choices edits have.

use std::path::Path;

use crate::common;

use common::cli::{refused, run, succeed};
use common::{git_in, PushWorkspace};
use repoweave::diagnosis::State;

const LIB: &str = "github/acme/lib";

const VERBS: [&[&str]; 3] = [
    &["lock"],
    &["member", "set-role", LIB, "reference"],
    &["member", "remove", LIB, "--delete"],
];

fn weave() -> PushWorkspace {
    common::build_workspace("p", &[(LIB, "owned")])
}

fn stop_in_a_merge_with_a_file_staged(lib: &Path) {
    git_in(lib, &["branch", "side"]);
    git_in(lib, &["switch", "-q", "side"]);
    std::fs::write(lib.join("theirs.txt"), "theirs\n").unwrap();
    git_in(lib, &["add", "."]);
    git_in(lib, &["commit", "-qm", "theirs"]);
    git_in(lib, &["push", "-q", "origin", "side"]);
    git_in(lib, &["switch", "-q", "main"]);
    git_in(lib, &["merge", "-q", "--no-commit", "--no-ff", "side"]);
}

#[test]
fn an_operation_that_left_no_edits_holds_none_of_them() {
    for verb in VERBS {
        let w = weave();
        git_in(w.workspace.join(LIB), &["bisect", "start", "-q"]);
        succeed(verb, &w.workspace);
    }
}

#[test]
fn the_edits_an_operation_left_hold_each_of_them_as_edits() {
    for verb in VERBS {
        let w = weave();
        let lib = w.workspace.join(LIB);
        stop_in_a_merge_with_a_file_staged(&lib);
        let out = run(verb, &w.workspace);
        refused(&out, State::EditsDirty);
        assert!(lib.join("theirs.txt").exists());
    }
}
