//! `rwv member set-recurse-submodules <repo> <true|false>` and
//! `rwv member add --no-recurse-submodules` record whether new checkouts of a
//! member populate its submodules.
//!
//!   - `false` writes `recurse-submodules = false` on the member's entry and
//!     `true` takes the key out again, `true` being the default;
//!   - a value `rwv.toml` already holds leaves it alone;
//!   - a path the manifest does not list is refused, and a value that is not
//!     a boolean is rejected before anything is read;
//!   - `member add --no-recurse-submodules` records `false` on the entry it
//!     adds.

use std::path::{Path, PathBuf};

use repoweave::manifest::{Manifest, SubmoduleRecursion};

use crate::common;

fn run(args: &[&str], dir: &Path) -> std::process::Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn describe(out: &std::process::Output) -> String {
    format!(
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn succeed(args: &[&str], dir: &Path) -> std::process::Output {
    let out = run(args, dir);
    assert!(
        out.status.success(),
        "`rwv {}` failed; {}",
        args.join(" "),
        describe(&out)
    );
    out
}

/// A bare repo with one commit, as a `file://` URL.
fn origin(tmp: &Path, name: &str) -> String {
    let bare = tmp.join("origin").join(format!("{name}.git"));
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    common::git_in(
        tmp,
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    let seed = tmp.join(format!("seed-{name}"));
    common::git_in(
        tmp,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            seed.to_str().unwrap(),
        ],
    );
    common::git_in(&seed, &["config", "user.email", "test@test.com"]);
    common::git_in(&seed, &["config", "user.name", "Test"]);
    std::fs::write(seed.join("README"), "hello\n").unwrap();
    common::git_in(&seed, &["add", "-A"]);
    common::git_in(&seed, &["commit", "-qm", "initial"]);
    common::git_in(&seed, &["push", "-q", "origin", "main"]);
    std::fs::remove_dir_all(&seed).unwrap();
    common::file_url(&bare)
}

struct Weave {
    ws: PathBuf,
}

impl Weave {
    fn manifest_path(&self) -> PathBuf {
        self.ws.join("projects/demo/rwv.toml")
    }

    fn recursion_of(&self, repo: &str) -> SubmoduleRecursion {
        Manifest::from_path(&self.manifest_path())
            .unwrap()
            .iter_entries()
            .find(|(path, _)| path.as_str() == repo)
            .map(|(_, entry)| entry.recurse_submodules)
            .unwrap_or_else(|| panic!("no entry for {repo}"))
    }

    fn manifest_text(&self) -> String {
        std::fs::read_to_string(self.manifest_path()).unwrap()
    }
}

const ALPHA: &str = "local/origin/alpha";

/// A weave made by `rwv init demo` holding one member, alpha.
fn make_weave(tmp: &Path) -> Weave {
    let ws = tmp.join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    succeed(&["init", "demo", "--history", "linear"], &ws);
    succeed(&["member", "add", &origin(tmp, "alpha")], &ws);
    Weave { ws }
}

#[test]
fn false_is_written_and_true_takes_the_key_out_again() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    assert_eq!(weave.recursion_of(ALPHA), SubmoduleRecursion::Recurse);
    assert!(!weave.manifest_text().contains("recurse-submodules"));

    succeed(
        &["member", "set-recurse-submodules", ALPHA, "false"],
        &weave.ws,
    );
    assert_eq!(weave.recursion_of(ALPHA), SubmoduleRecursion::Skip);
    assert!(
        weave.manifest_text().contains("recurse-submodules = false"),
        "{}",
        weave.manifest_text()
    );

    succeed(
        &["member", "set-recurse-submodules", ALPHA, "true"],
        &weave.ws,
    );
    assert_eq!(weave.recursion_of(ALPHA), SubmoduleRecursion::Recurse);
    assert!(
        !weave.manifest_text().contains("recurse-submodules"),
        "the default is not written out:\n{}",
        weave.manifest_text()
    );
}

#[test]
fn a_value_the_manifest_already_holds_changes_nothing() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let before = weave.manifest_text();

    let out = succeed(
        &["member", "set-recurse-submodules", ALPHA, "true"],
        &weave.ws,
    );

    assert_eq!(weave.manifest_text(), before);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("already has recurse-submodules = true"),
        "{}",
        describe(&out)
    );
}

#[test]
fn a_value_typed_by_hand_is_named_where_the_argument_replaces_it() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let as_committed = weave.manifest_text();
    let by_hand = format!("{}recurse-submodules = false\n", as_committed);
    std::fs::write(weave.manifest_path(), &by_hand).unwrap();
    assert_eq!(weave.recursion_of(ALPHA), SubmoduleRecursion::Skip);
    let head = || common::git_in(weave.ws.join("projects/demo"), &["rev-parse", "HEAD"]);
    let before = head();

    let out = succeed(
        &["member", "set-recurse-submodules", ALPHA, "true"],
        &weave.ws,
    );

    assert_eq!(weave.manifest_text(), as_committed);
    assert_eq!(head(), before);
    let said = String::from_utf8_lossy(&out.stderr);
    let named =
        "recurse-submodules of 'local/origin/alpha': true; your uncommitted false is replaced";
    assert!(said.contains(named), "{}", describe(&out));
}

#[test]
fn a_commit_that_no_branch_leads_to_is_said_to_be_on_none() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let project = weave.ws.join("projects/demo");
    let set = |value| {
        let args = ["member", "set-recurse-submodules", ALPHA, value];
        String::from_utf8(succeed(&args, &weave.ws).stderr).unwrap()
    };
    let on_a_branch = set("false");
    assert!(!on_a_branch.contains("on no branch"), "{on_a_branch}");
    common::git_in(&project, &["checkout", "-q", "--detach"]);

    let said = set("true");

    assert!(said.contains("Committed rwv.toml, on no branch"), "{said}");
    assert_eq!(common::git_in(&project, &["branch", "--show-current"]), "");
}

#[test]
fn a_marked_manifest_that_does_not_parse_is_named_and_the_verb_ends_with_3() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let project = weave.ws.join("projects/demo");
    let before = weave.manifest_text();
    std::fs::write(weave.manifest_path(), "history =\n").unwrap();
    common::git_in(&project, &["add", "rwv.toml"]);
    std::fs::write(weave.manifest_path(), before).unwrap();

    let args = ["member", "set-recurse-submodules", ALPHA, "false"];
    let out = run(&args, &weave.ws);

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let said = String::from_utf8_lossy(&out.stderr);
    let named = "what is marked for commit of rwv.toml does not parse";
    assert!(said.contains(named), "{said}");
    assert_eq!(
        common::git_in(&project, &["show", ":rwv.toml"]),
        "history ="
    );
}

#[test]
fn a_file_that_is_a_link_is_said_to_be_one_whatever_stands_behind_it() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let package = "[package]\nname = \"alpha\"\nversion = \"0.0.0\"\n";
    std::fs::write(weave.ws.join(ALPHA).join("Cargo.toml"), package).unwrap();
    let set = |to: &str| run(&["member", "set-recurse-submodules", ALPHA, to], &weave.ws);
    set("false");
    let file = weave.ws.join("projects/demo/Cargo.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let changed = text.replace(ALPHA, "local/origin/mine");
    assert_ne!(changed, text);
    let theirs = tmp.path().join("theirs.toml");
    std::fs::write(&theirs, &changed).unwrap();
    std::fs::remove_file(&file).unwrap();
    repoweave::symlink::create(&theirs, &file, repoweave::symlink::LinkTarget::File).unwrap();

    let out = set("true");

    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("is a link where a file belongs"), "{said}");
    assert!(!said.contains("a change of yours"), "{said}");
    assert!(!weave.manifest_text().contains("recurse-submodules"));
    assert_eq!(std::fs::read_to_string(&theirs).unwrap(), changed);
}

#[test]
fn a_path_the_manifest_does_not_list_is_refused() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let before = weave.manifest_text();

    let out = run(
        &[
            "member",
            "set-recurse-submodules",
            "github/nobody/nothing",
            "false",
        ],
        &weave.ws,
    );

    assert_eq!(out.status.code(), Some(1), "{}", describe(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("not found in manifest")
            && stderr.contains("rwv explain repo-not-in-manifest"),
        "{stderr}"
    );
    assert_eq!(weave.manifest_text(), before);
}

#[test]
fn a_value_that_is_not_a_boolean_is_rejected_before_anything_is_read() {
    let tmp = common::tempdir().unwrap();

    let out = run(
        &["member", "set-recurse-submodules", ALPHA, "maybe"],
        tmp.path(),
    );

    assert_eq!(out.status.code(), Some(2), "{}", describe(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("invalid value 'maybe'")
            && stderr.contains("true")
            && stderr.contains("false"),
        "{stderr}"
    );
}

#[test]
fn add_with_no_recurse_submodules_records_false_on_the_new_entry() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());

    succeed(
        &[
            "member",
            "add",
            &origin(tmp.path(), "beta"),
            "--no-recurse-submodules",
        ],
        &weave.ws,
    );

    assert_eq!(
        weave.recursion_of("local/origin/beta"),
        SubmoduleRecursion::Skip
    );
    assert_eq!(weave.recursion_of(ALPHA), SubmoduleRecursion::Recurse);
}
