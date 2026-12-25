//! What removes a checkout, or writes in one, under each setting of git's that
//! hides some of a person's work from `git status`: no verb passes over it.

use crate::common::{self, cli};
use std::path::{Path, PathBuf};

const PROJECT: &str = "app";
const LIB: &str = "local/owner/lib";

/// A file that ignores `notes`, beside each workspace: `../rules-here` from where
/// a verb is started, and nothing from the top of a member.
const RULES: &str = "rules-here";

struct Weave {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

fn put(dir: &Path, path: &str, text: &str) {
    let at = dir.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

fn repo(at: &Path, files: &[(&str, &str)]) {
    std::fs::create_dir_all(at).unwrap();
    common::git_in(at, &["init", "-q", "-b", "main"]);
    for (path, text) in files {
        put(at, path, text);
    }
    common::git_in(at, &["add", "."]);
    common::git_in(at, &["commit", "-qm", "initial"]);
}

impl Weave {
    fn new() -> Self {
        let tmp = common::tempdir().unwrap();
        let global = |key: &str, value: &str| {
            common::git_in(tmp.path(), &["config", "--global", key, value]);
        };
        global("protocol.file.allow", "always");
        put(tmp.path(), RULES, "notes\n");
        let root = tmp.path().join("ws");
        let upstream = tmp.path().join("upstream/owner/lib");
        let module = tmp.path().join("upstream/owner/module");
        repo(&module, &[("inner", "inner\n")]);
        let files = [
            ("a.txt", "a\n"),
            ("crlf.txt", "one\ntwo\n"),
            ("\u{e9}", "one\n"),
            (".gitignore", "*.log\n"),
        ];
        repo(&upstream, &files);
        let from = common::file_url(&module);
        common::git_in(&upstream, &["submodule", "--quiet", "add", &from, "mod"]);
        common::git_in(&upstream, &["commit", "-qm", "module"]);
        let lib = common::under(&root, LIB);
        let from = common::file_url(&upstream);
        let to = lib.to_str().unwrap();
        common::git_in(
            tmp.path(),
            &["clone", "-q", "--recurse-submodules", &from, to],
        );
        let project = root.join("projects").join(PROJECT);
        std::fs::create_dir_all(&project).unwrap();
        common::git_in(&project, &["init", "-q", "-b", "main"]);
        common::record_trunk(&project);
        common::set_up_lock_driver(&project);
        let manifest = format!(
            "history = \"linear\"\n[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{from}\"\nbranch = \"main\"\nrole = \"owned\"\n"
        );
        put(&project, "rwv.toml", &manifest);
        put(&root, ".rwv-active", &format!("{PROJECT}\n"));
        common::pin_every_member(&root);
        common::git_in(&project, &["add", "-A"]);
        common::git_in(&project, &["commit", "-qm", "initial"]);
        Self { _tmp: tmp, root }
    }

    fn seat(&self) -> PathBuf {
        cli::succeed(
            &["workweave", "create", "--project", PROJECT, "s1"],
            &self.root,
        );
        let seats = self.root.parent().unwrap().join(".workweaves");
        put(&seats, RULES, "notes\n");
        seats.join(format!("{PROJECT}--s1"))
    }
}

fn set(dir: &Path, key: &str, value: &str) {
    common::git_in(dir, &["config", key, value]);
}

/// `args` run in `from` refuses, says one of `named`, and leaves what stands at
/// `path` in `lib`.
#[track_caller]
fn refuses_over(path: &str, named: &[&str], lib: &Path, from: &Path, args: &[&str]) {
    let held = std::fs::read(lib.join(path)).unwrap();
    let out = cli::run(args, from);
    let said = cli::describe(&out);
    assert!(!out.status.success(), "{args:?} went on: {said}");
    let now = std::fs::read(lib.join(path)).ok();
    assert_eq!(now, Some(held), "{args:?} lost {path}: {said}");
    assert!(
        named.iter().any(|name| said.contains(name)),
        "{args:?} says none of {named:?}: {said}"
    );
}

/// Each verb that removes a checkout, over one in which `setup` left work.
#[track_caller]
fn no_removal_passes_over(path: &str, named: &[&str], setup: fn(&Path)) {
    let w = Weave::new();
    let primary = common::under(&w.root, LIB);
    setup(&primary);
    let remove = ["member", "remove", LIB, "--delete"];
    refuses_over(path, named, &primary, &w.root, &remove);

    let w = Weave::new();
    let seat = w.seat();
    let lib = common::under(&seat, LIB);
    put(&lib, "b.txt", "b\n");
    common::git_in(&lib, &["add", "b.txt"]);
    common::git_in(&lib, &["commit", "-qm", "b"]);
    setup(&lib);
    let delete = ["workweave", "delete", "--project", PROJECT, "s1"];
    refuses_over(path, named, &lib, &w.root, &delete);
    refuses_over(path, named, &lib, &seat, &["land", "--retire"]);
}

#[test]
fn a_new_file_in_a_submodule_told_to_ignore_it() {
    no_removal_passes_over("mod/new", &["new"], |lib| {
        set(lib, "submodule.mod.ignore", "untracked");
        put(lib, "mod/new", "mine\n");
    });
}

#[test]
fn an_edit_in_a_submodule_told_to_ignore_it() {
    no_removal_passes_over("mod/inner", &["inner"], |lib| {
        set(lib, "submodule.mod.ignore", "all");
        put(lib, "mod/inner", "mine\n");
    });
}

#[test]
fn an_edit_in_a_submodule_where_all_are_ignored() {
    no_removal_passes_over("mod/inner", &["inner"], |lib| {
        set(lib, "diff.ignoreSubmodules", "dirty");
        put(lib, "mod/inner", "mine\n");
    });
}

#[test]
fn a_commit_in_a_submodule_told_to_ignore_it() {
    no_removal_passes_over("mod/inner", &["submodule mod"], |lib| {
        set(lib, "submodule.mod.ignore", "all");
        put(lib, "mod/inner", "mine\n");
        common::git_in(lib.join("mod"), &["commit", "-qam", "mine"]);
    });
}

/// `rwv doctor --fix` puts a linked checkout where a seat has a full clone, and
/// asks nothing of the clone's submodules: what is in them stays in the clone.
#[test]
fn hidden_work_in_a_submodule_stands_in_the_clone_a_repair_moves_aside() {
    let w = Weave::new();
    let seat = w.seat();
    let lib = common::under(&seat, LIB);
    std::fs::remove_dir_all(&lib).unwrap();
    let from = common::under(&w.root, LIB);
    let (from, to) = (from.to_str().unwrap(), lib.to_str().unwrap());
    common::git_in(&w.root, &["clone", "-q", from, to]);
    let module = w.root.with_file_name("upstream").join("owner/module");
    set(&lib, "submodule.mod.url", &common::file_url(&module));
    common::git_in(&lib, &["submodule", "--quiet", "update", "--init"]);
    set(&lib, "diff.ignoreSubmodules", "dirty");
    put(&lib, "mod/inner", "mine\n");
    put(&lib, "mod/new", "mine too\n");

    let out = cli::run(&["doctor", "--fix"], &seat);
    let said = cli::describe(&out);

    let moved = lib.with_file_name(".lib.rwv-replaced");
    let read = |path: &str| std::fs::read_to_string(moved.join(path)).ok();
    assert!(lib.join(".git").is_file(), "not repaired: {said}");
    assert_eq!(read("mod/inner").as_deref(), Some("mine\n"), "{said}");
    assert_eq!(read("mod/new").as_deref(), Some("mine too\n"), "{said}");
    assert!(said.contains(".lib.rwv-replaced"), "{said}");
}

#[test]
fn an_edit_in_a_submodule_with_no_entry_in_gitmodules() {
    no_removal_passes_over("mod/inner", &["inner", "    mod\n"], |lib| {
        common::git_in(lib, &["rm", "-q", "--cached", ".gitmodules"]);
        std::fs::remove_file(lib.join(".gitmodules")).unwrap();
        common::git_in(lib, &["commit", "-qm", "no entry"]);
        put(lib, "mod/inner", "mine\n");
    });
}

#[cfg(not(target_vendor = "apple"))]
#[test]
fn a_file_whose_name_only_an_accent_apart_tells_from_a_tracked_one() {
    no_removal_passes_over("e\u{301}", &["e\u{301}"], |lib| {
        set(lib, "core.precomposeUnicode", "true");
        put(lib, "e\u{301}", "mine\n");
    });
}

#[test]
fn a_file_ignored_by_rules_that_stand_only_where_rwv_was_started() {
    no_removal_passes_over("notes", &["notes"], |lib| {
        set(lib, "core.excludesFile", &format!("../{RULES}"));
        put(lib, "notes", "mine\n");
    });
}

#[test]
fn an_edit_hidden_by_attributes_git_reads_from_a_commit() {
    let named = match cfg!(feature = "jj-engine") {
        true => "attr.tree",
        false => "a.txt",
    };
    no_removal_passes_over("a.txt", &[named], |lib| {
        set(lib, "filter.low.clean", "tr A-Z a-z");
        put(lib, ".gitattributes", "a.txt filter=low\n");
        common::git_in(lib, &["add", ".gitattributes"]);
        common::git_in(lib, &["commit", "-qm", "attributes"]);
        set(lib, "attr.tree", "HEAD~1");
        put(lib, "a.txt", "A\n");
    });
}

#[test]
fn a_file_git_is_told_not_to_show() {
    no_removal_passes_over("notes", &["notes"], |lib| {
        set(lib, "status.showUntrackedFiles", "no");
        put(lib, "notes", "mine\n");
    });
}

#[test]
fn a_file_whose_line_endings_git_would_not_store() {
    no_removal_passes_over("notes", &["notes"], |lib| {
        set(lib, "core.autocrlf", "true");
        set(lib, "core.safecrlf", "true");
        put(lib, "notes", "mine\n");
    });
}

/// A sync that goes on over work it does not see leaves it as it stands.
#[track_caller]
fn a_sync_leaves(path: &str, goes_on: bool, setup: fn(&Path)) {
    let w = Weave::new();
    let seat = w.seat();
    let lib = common::under(&seat, LIB);
    let home = common::under(&w.root, LIB);
    put(&home, "b.txt", "incoming\n");
    common::git_in(&home, &["add", "b.txt"]);
    common::git_in(&home, &["commit", "-qm", "incoming"]);
    cli::succeed(&["lock", "--commit"], &w.root);
    setup(&lib);
    put(&lib, path, "mine\n");
    let out = cli::run(&["sync"], &seat);
    let said = cli::describe(&out);
    let now = std::fs::read_to_string(lib.join(path)).unwrap();
    assert_eq!(now, "mine\n", "{said}");
    assert_eq!(out.status.success(), goes_on, "{said}");
    assert_eq!(lib.join("b.txt").exists(), goes_on, "{said}");
}

#[test]
fn a_sync_leaves_the_work_git_is_told_not_to_show() {
    a_sync_leaves("notes", true, |lib| {
        set(lib, "status.showUntrackedFiles", "no")
    });
    a_sync_leaves("mod/inner", true, |lib| {
        set(lib, "submodule.mod.ignore", "all");
        set(lib, "submodule.recurse", "true");
    });
    a_sync_leaves("a.txt", true, |lib| {
        set(lib, "core.ignoreStat", "true");
        std::fs::remove_file(lib.join("a.txt")).unwrap();
        common::git_in(lib, &["checkout", "--", "a.txt"]);
    });
}

#[test]
fn a_sync_judges_a_file_whose_line_endings_git_would_not_store() {
    a_sync_leaves("a.txt", false, |lib| {
        set(lib, "core.autocrlf", "true");
        set(lib, "core.safecrlf", "true");
    });
}

#[test]
fn a_commit_refuses_line_endings_git_would_not_write_back_and_names_the_file() {
    let w = Weave::new();
    let project = w.root.join("projects").join(PROJECT);
    let lib = common::under(&w.root, LIB);
    put(&lib, "b.txt", "b\n");
    common::git_in(&lib, &["add", "b.txt"]);
    common::git_in(&lib, &["commit", "-qm", "b"]);
    let head = || common::git_in(&project, &["rev-parse", "HEAD"]);
    let before = head();
    set(&project, "core.autocrlf", "true");
    set(&project, "core.safecrlf", "true");
    let out = cli::run(&["lock", "--commit"], &w.root);
    let said = cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("rwv.lock"), "{said}");
    assert_eq!(head(), before, "{said}");
    if cfg!(feature = "jj-engine") {
        assert!(said.contains("core.safecrlf"), "{said}");
    }
    set(&project, "core.safecrlf", "false");
    cli::succeed(&["lock", "--commit"], &w.root);
    assert_ne!(head(), before);
}
