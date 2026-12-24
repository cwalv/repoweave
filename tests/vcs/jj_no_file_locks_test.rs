//! A disk with no file locks: a verb that would write to a store refuses
//! before it writes anything, and names the git engine as the way on.

use crate::common;
use crate::common::unchanged::everything;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Output;

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";

struct Weave {
    weave: common::PushWorkspace,
}

/// A weave whose `lib` has a commit the lock does not pin.
fn weave() -> Weave {
    let weave = common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned")]);
    let lib = weave.workspace.join(LIB);
    std::fs::write(lib.join("ahead.txt"), "ahead\n").unwrap();
    common::git_in(&lib, &["add", "."]);
    common::git_in(&lib, &["commit", "-q", "-m", "ahead"]);
    Weave { weave }
}

impl Weave {
    fn root(&self) -> &Path {
        &self.weave.workspace
    }

    fn project(&self) -> PathBuf {
        self.root().join("projects").join("proj")
    }

    fn without_locks_under(&self, under: &Path, args: &[&str]) -> Output {
        common::rwv_std()
            .args(args)
            .current_dir(self.root())
            .env("RWV_TEST_WITHHOLD", "advisory-lock")
            .env("RWV_TEST_WITHHOLD_UNDER", under)
            .output()
            .unwrap()
    }

    /// Every file of every repository of the weave.
    fn standing(&self) -> Vec<(PathBuf, BTreeMap<PathBuf, Vec<u8>>)> {
        [self.project(), self.root().join(APP), self.root().join(LIB)]
            .into_iter()
            .map(|dir| {
                let held = everything(&dir);
                (dir, held)
            })
            .collect()
    }

    fn assert_standing(&self, before: &[(PathBuf, BTreeMap<PathBuf, Vec<u8>>)], said: &str) {
        assert_eq!(before, &self.standing()[..], "{said}");
    }
}

#[test]
fn a_lock_commit_on_a_disk_with_no_file_locks_is_refused_with_the_lock_as_it_was() {
    let w = weave();
    let lock = w.project().join("rwv.lock");
    let before = std::fs::read(&lock).ok();
    let standing = w.standing();

    let out = w.without_locks_under(w.root(), &["lock", "--commit"]);

    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("no file locks"), "{said}");
    assert!(said.contains("the git engine handles it"), "{said}");
    assert_eq!(std::fs::read(&lock).ok(), before, "{said}");
    w.assert_standing(&standing, &said);
}

#[test]
fn a_verb_that_only_reads_goes_on_where_there_are_no_file_locks() {
    let w = weave();

    let out = w.without_locks_under(w.root(), &["status"]);

    let said = common::cli::describe(&out);
    assert!(!said.contains("no file locks"), "{said}");
}

#[test]
fn a_member_with_no_file_locks_does_not_stop_a_verb_that_writes_only_the_project() {
    let w = weave();

    let out = w.without_locks_under(&w.root().join(APP), &["lock", "--commit"]);

    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
}
