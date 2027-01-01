//! `rwv restore-point show` and `rwv restore-point restore`, driven through the shipped
//! binary in a weave made by `rwv init` and `rwv member add`.
//!
//! What must hold, each pinned below by the test that names it:
//!
//! - a restore keeps what stands first, as a restore point it names;
//! - a file git is told to skip is left and named, never overwritten;
//! - a conflicted path is written only under `--resolve`;
//! - `--whole` stands the checkout detached where the restore point was taken, with
//!   a set-back record naming its branch;
//! - a restore that an earlier release was killed in is ended by the line that
//!   whoever meets it prints;
//! - a restore that takes back every edit a set-aside holds renames it taken
//!   back, after which it is no longer the only home of what it holds.

use std::path::{Path, PathBuf};

use crate::common;

const ALPHA: &str = "local/origin/alpha";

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

fn succeed(args: &[&str], dir: &Path) -> String {
    let out = run(args, dir);
    assert!(
        out.status.success(),
        "`rwv {}` failed; {}",
        args.join(" "),
        describe(&out)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn refused(args: &[&str], dir: &Path) -> String {
    let out = run(args, dir);
    assert!(
        !out.status.success(),
        "`rwv {}` should have been refused; {}",
        args.join(" "),
        describe(&out)
    );
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn origin(tmp: &Path) -> String {
    let bare = tmp.join("origin").join("alpha.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    common::git_in(
        tmp,
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    let seed = tmp.join("seed");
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
    std::fs::write(seed.join("a.txt"), "a\n").unwrap();
    std::fs::write(seed.join("b.txt"), "one\ntwo\nthree\nfour\nfive\n").unwrap();
    common::git_in(&seed, &["add", "-A"]);
    common::git_in(&seed, &["commit", "-qm", "initial"]);
    common::git_in(&seed, &["push", "-q", "origin", "main"]);
    std::fs::remove_dir_all(&seed).unwrap();
    common::file_url(&bare)
}

struct Weave {
    tmp: tempfile::TempDir,
    ws: PathBuf,
}

impl Weave {
    fn new() -> Self {
        let tmp = common::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join("projects")).unwrap();
        succeed(&["init", "demo", "--history", "linear"], &ws);
        let url = origin(tmp.path());
        succeed(&["member", "add", &url], &ws);
        let alpha = common::under(&ws, ALPHA);
        common::git_in(&alpha, &["config", "user.email", "test@test.com"]);
        common::git_in(&alpha, &["config", "user.name", "Test"]);
        Weave { tmp, ws }
    }

    fn alpha(&self) -> PathBuf {
        common::under(&self.ws, ALPHA)
    }

    fn git(&self, args: &[&str]) -> String {
        common::git_in(self.alpha(), args)
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.alpha().join(path))
            .unwrap_or_default()
            .replace("\r\n", "\n")
    }

    fn write(&self, path: &str, text: &str) {
        std::fs::write(self.alpha().join(path), text).unwrap();
    }

    fn staged(&self, path: &str) -> String {
        self.git(&["show", &format!(":{path}")])
    }

    /// A restore point of edits: `a.txt` staged as `staged` and edited to
    /// `working`, `b.txt` edited. It is the keep-first restore point of a restore of
    /// HEAD's own tip, kept as a restore point the way rwv names one, which leaves
    /// both files as HEAD has them and the next-commit record as it stood.
    fn backup_of_edits(&self) -> String {
        self.write("a.txt", "staged\n");
        self.git(&["add", "a.txt"]);
        self.write("a.txt", "working\n");
        self.write("b.txt", "one edited\ntwo\nthree\nfour\nfive\n");
        let head = self.git(&["rev-parse", "HEAD"]);
        let tip = format!("main/{}", &head[..12]);
        self.git(&["update-ref", &format!("refs/rwv/backup/{tip}"), &head]);
        let out = succeed(&["restore-point", "restore", ALPHA, &tip], &self.ws);
        kept_name(&out)
    }

    /// A set-aside of `b.txt` edited, as a bring sets one aside: the edits
    /// kept as a whole state, named with the set-aside mark. The checkout is
    /// left clean.
    fn set_aside(&self) -> String {
        self.write("b.txt", "one edited\ntwo\nthree\nfour\nfive\n");
        let head = self.git(&["rev-parse", "HEAD"]);
        let tip = format!("main/{}", &head[..12]);
        self.git(&["update-ref", &format!("refs/rwv/backup/{tip}"), &head]);
        let kept = kept_name(&succeed(
            &["restore-point", "restore", ALPHA, &tip],
            &self.ws,
        ));
        let state = self.git(&["rev-parse", &format!("refs/rwv/backup/{kept}")]);
        let name = format!("main/set-aside-{}", &state[..12]);
        self.git(&["update-ref", &format!("refs/rwv/backup/{name}"), &state]);
        self.git(&["update-ref", "-d", &format!("refs/rwv/backup/{kept}")]);
        self.git(&["update-ref", "-d", &format!("refs/rwv/backup/{tip}")]);
        self.git(&["reset", "-q", "--hard"]);
        name
    }

    fn backup_names(&self) -> Vec<String> {
        self.git(&["for-each-ref", "--format=%(refname)", "refs/rwv/backup/"])
            .lines()
            .filter_map(|r| r.strip_prefix("refs/rwv/backup/"))
            .map(str::to_owned)
            .collect()
    }

    /// A restore that leaves something: it ends with exit 3.
    fn restore_leaving(&self, args: &[&str]) -> String {
        let mut all = vec!["restore-point", "restore", ALPHA];
        all.extend_from_slice(args);
        let out = run(&all, &self.ws);
        assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn restore(&self, args: &[&str]) -> String {
        let mut all = vec!["restore-point", "restore", ALPHA];
        all.extend_from_slice(args);
        succeed(&all, &self.ws)
    }
}

/// Whether git succeeds in `dir`.
fn git_status(dir: &Path, args: &[&str]) -> bool {
    common::git()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status
        .success()
}

fn kept_name(out: &str) -> String {
    out.lines()
        .find_map(|l| l.split("is kept as restore point ").nth(1))
        .and_then(|rest| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("no keep-first restore point named in:\n{out}"))
        .to_owned()
}

/// `show` lists each path with how it differs, and prints each version.
#[test]
fn show_lists_what_differs_and_prints_each_version() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    let listing = succeed(&["restore-point", "show", ALPHA, &kept], &weave.ws);
    assert!(listing.contains("a.txt  the file differs"), "{listing}");
    assert!(listing.contains("b.txt  the file differs"), "{listing}");
    let working = succeed(
        &["restore-point", "show", ALPHA, &kept, "--", "a.txt"],
        &weave.ws,
    );
    assert_eq!(working, "working\n");
    let next = succeed(
        &[
            "restore-point",
            "show",
            ALPHA,
            &kept,
            "--next-commit",
            "--",
            "a.txt",
        ],
        &weave.ws,
    );
    assert_eq!(next, "staged\n");
}

/// What `rwv <args> --json` printed, validated against the committed schema
/// `stem` names.
fn json_of(args: &[&str], dir: &Path, stem: &str) -> serde_json::Value {
    let printed = succeed(args, dir);
    let doc: serde_json::Value = serde_json::from_str(&printed).expect("one JSON document");
    let (errors, _) =
        common::json_schema::conform(&doc, &common::json_schema::committed_schema(stem));
    assert!(errors.is_empty(), "{errors:?}\n{printed}");
    doc
}

#[test]
fn show_json_lists_each_path_with_how_it_differs() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    let doc = json_of(
        &["restore-point", "show", ALPHA, &kept, "--json"],
        &weave.ws,
        "restore-point-show",
    );
    let paths = &doc["restore_points"][0]["paths"];
    assert_eq!(doc["restore_points"][0]["name"], kept.as_str());
    assert!(
        paths
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["path"] == "a.txt" && p["differs"] == "working"),
        "{doc}"
    );
}

#[test]
fn restore_json_names_the_kept_backup_and_the_paths_written() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q"]);
    let doc = json_of(
        &["restore-point", "restore", ALPHA, &kept, "--json"],
        &weave.ws,
        "restore-point-restore",
    );
    assert_eq!(doc["restore_point"], kept.as_str());
    assert!(doc["kept"].as_str().is_some_and(|k| k != kept), "{doc}");
    assert!(
        doc["wrote"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "a.txt"),
        "{doc}"
    );
    assert_eq!(weave.read("a.txt"), "working\n");
}

/// A printed version is the stored one, as `git show <rev>:<path>` prints
/// it: a checkout that writes text CRLF does not change what `show` prints.
#[test]
fn show_prints_the_stored_version_whatever_the_checkout_writes() {
    let weave = Weave::new();
    weave.git(&["config", "core.autocrlf", "true"]);
    let kept = weave.backup_of_edits();
    let working = succeed(
        &["restore-point", "show", ALPHA, &kept, "--", "a.txt"],
        &weave.ws,
    );
    assert_eq!(working, "working\n");
    assert_eq!(
        succeed(
            &[
                "restore-point",
                "show",
                ALPHA,
                &kept,
                "--next-commit",
                "--",
                "a.txt"
            ],
            &weave.ws
        ),
        "staged\n"
    );
}

/// A restore of the files puts the working versions back and leaves the
/// next-commit record alone, keeping first what stood.
#[test]
fn a_restore_puts_back_the_files_and_keeps_first_what_stood() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q"]);
    let out = weave.restore(&[&kept]);
    let before = kept_name(&out);
    assert_eq!(weave.read("a.txt"), "working\n");
    assert_eq!(weave.read("b.txt"), "one edited\ntwo\nthree\nfour\nfive\n");
    assert_eq!(weave.staged("a.txt"), "a");
    let back = succeed(
        &["restore-point", "show", ALPHA, &before, "--", "a.txt"],
        &weave.ws,
    );
    assert_eq!(back, "a\n", "the keep-first restore point holds what stood");
}

/// A weave whose repo has `dir/c.txt` too, `edit` its text when a restore point
/// of edits is made, with that restore point's name.
fn with_a_folder(edit: &str) -> (Weave, String) {
    let weave = Weave::new();
    std::fs::create_dir(weave.alpha().join("dir")).unwrap();
    weave.write("dir/c.txt", "c\n");
    weave.git(&["add", "dir"]);
    weave.git(&["commit", "-qm", "a folder"]);
    weave.write("dir/c.txt", edit);
    let kept = weave.backup_of_edits();
    assert_eq!(weave.read("dir/c.txt"), "c\n");
    (weave, kept)
}

#[test]
fn a_restore_reads_a_folder_a_dot_and_the_top_as_git_does() {
    let all = ["a.txt", "b.txt", "dir/c.txt"];
    for (name, back) in [
        ("./a.txt", &all[..1]),
        ("dir", &all[2..]),
        ("./dir/", &all[2..]),
        (".", &all),
    ] {
        let (weave, kept) = with_a_folder("edited\n");
        let said = weave.restore(&[&kept, "--", name]);
        let restored = said.lines().filter_map(|l| l.strip_prefix("restored "));
        assert_eq!(restored.collect::<Vec<_>>(), back, "{name}: {said}");
        let edited = weave.read("dir/c.txt") == "edited\n";
        assert_eq!(edited, back.contains(&"dir/c.txt"), "{name}");
    }
}

#[test]
fn a_restore_of_a_name_nothing_has_restores_and_keeps_nothing() {
    let (weave, kept) = with_a_folder("edited\n");
    let names = weave.backup_names();
    let within = weave.alpha().join("dir");
    let whole = within.join("c.txt").display().to_string();
    for (from, name, words) in [
        (&weave.ws, "ohter", "no file or folder ohter is in it"),
        (&weave.ws, "a.txt/", "no file or folder a.txt/ is in it"),
        (&weave.ws, "../dir", "from the repo's top"),
        (&weave.ws, whole.as_str(), "from the repo's top"),
        (&within, "c.txt", "did you mean dir/c.txt?"),
    ] {
        let restore = [
            "restore-point",
            "restore",
            ALPHA,
            &kept,
            "--",
            "b.txt",
            name,
        ];
        let said = refused(&restore, from);
        assert!(said.contains(words), "{name}: {said}");
        assert_eq!(weave.read("b.txt"), "one\ntwo\nthree\nfour\nfive\n");
        assert_eq!(weave.backup_names(), names);
    }
}

#[test]
fn a_restore_says_of_each_name_where_nothing_differs() {
    let (weave, kept) = with_a_folder("c\n");
    let said = weave.restore(&[&kept, "--", "a.txt", "dir"]);
    assert!(said.contains("restored a.txt"), "{said}");
    assert!(said.contains("nothing to restore at dir:"), "{said}");
    assert!(!said.contains("nothing to restore at a.txt"), "{said}");
}

#[test]
fn a_restore_of_a_folder_names_the_file_a_clone_stands_in_place_of() {
    let (weave, kept) = with_a_folder("c\n");
    let nest = weave.alpha().join("dir/c.txt");
    std::fs::remove_file(&nest).unwrap();
    std::fs::create_dir(&nest).unwrap();
    common::git_in(&nest, &["init", "-q"]);
    let said = weave.restore_leaving(&[&kept, "--", "dir"]);
    assert!(said.contains("left dir/c.txt: a repository"), "{said}");
    refused(
        &["restore-point", "restore", ALPHA, &kept, "--", "dir/c.txt"],
        &weave.ws,
    );
}

#[test]
fn a_next_commit_restore_writes_the_record_and_not_the_file() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q"]);
    weave.restore(&[&kept, "--next-commit", "--", "a.txt"]);
    assert_eq!(weave.staged("a.txt"), "staged");
    assert_eq!(weave.read("a.txt"), "a\n");
}

/// A conflicted path's next-commit record is replaced only under
/// `--resolve`.
///
/// Making `conflicted_refused` return no path reddens the refusal.
#[test]
fn a_conflicted_path_is_written_only_under_resolve() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    weave.write("a.txt", "set aside\n");
    weave.git(&["stash", "-q"]);
    weave.write("a.txt", "main\n");
    weave.git(&["commit", "-qam", "main"]);
    assert!(!git_status(&weave.alpha(), &["stash", "apply", "-q"]));
    let refusal = refused(
        &[
            "restore-point",
            "restore",
            ALPHA,
            &kept,
            "--next-commit",
            "--",
            "a.txt",
        ],
        &weave.ws,
    );
    assert!(refusal.contains("a.txt stands conflicted"), "{refusal}");
    assert!(
        weave.git(&["ls-files", "-u", "a.txt"]).lines().count() == 3,
        "the conflict stands"
    );
    weave.restore(&[&kept, "--next-commit", "--resolve", "--", "a.txt"]);
    assert_eq!(weave.git(&["ls-files", "-u", "a.txt"]), "");
    assert_eq!(weave.staged("a.txt"), "staged");
}

#[test]
fn a_merge_restore_merges_the_backups_version_onto_what_stands() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    weave.write("b.txt", "one\ntwo\nthree\nfour\nfive edited\n");
    weave.git(&["commit", "-qam", "five"]);
    weave.restore(&[&kept, "--merge", "--", "b.txt"]);
    assert_eq!(
        weave.read("b.txt"),
        "one edited\ntwo\nthree\nfour\nfive edited\n"
    );
}

/// `--whole` puts back both versions and stands detached where the restore point
/// was taken, with a set-back record naming the branch.
#[test]
fn a_whole_restore_stands_detached_where_the_backup_was_taken() {
    let weave = Weave::new();
    let base = weave.git(&["rev-parse", "HEAD"]);
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    weave.write("b.txt", "moved\n");
    weave.git(&["commit", "-qam", "moved"]);
    weave.restore(&[&kept, "--whole"]);
    assert_eq!(weave.read("a.txt"), "working\n");
    assert_eq!(weave.staged("a.txt"), "staged");
    assert_eq!(weave.git(&["rev-parse", "HEAD"]), base);
    assert!(!git_status(&weave.alpha(), &["symbolic-ref", "-q", "HEAD"]));
    let record = weave.alpha().join(".git").join("rwv-record");
    let record = std::fs::read_to_string(&record).unwrap_or_default();
    assert!(
        record.contains("set-back") && record.contains("main"),
        "{record}"
    );
}

#[test]
fn a_file_the_vcs_does_not_compare_is_left_and_named() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    weave.git(&["update-index", "--skip-worktree", "b.txt"]);
    weave.write("b.txt", "only on disk\n");
    let out = weave.restore_leaving(&[&kept]);
    assert!(out.contains("left b.txt"), "{out}");
    let named = [&kept[..], "--", "b.txt"];
    refuses_and_writes_nothing(&weave, &named, "b.txt: the VCS is told to leave it out");
    assert_eq!(weave.read("b.txt"), "only on disk\n");
    assert_eq!(weave.read("a.txt"), "working\n");
}

/// The edits `workweave delete --discard-uncommitted` keeps are the whole
/// state: `show` reads back the file and the next-commit version apart.
///
/// Keeping only the working tree in `keep_edits` (the next-commit record
/// read from the files) reddens the `--next-commit` assertion.
#[test]
fn edits_kept_before_a_discard_read_back_through_show() {
    let weave = Weave::new();
    succeed(
        &[
            "workweave",
            "create",
            "--project",
            "demo",
            "wip",
            "--no-materialize",
        ],
        &weave.ws,
    );
    let seat = weave.tmp.path().join(".workweaves").join("demo--wip");
    let alpha = common::under(&seat, ALPHA);
    std::fs::write(alpha.join("a.txt"), "staged\n").unwrap();
    common::git_in(&alpha, &["add", "a.txt"]);
    std::fs::write(alpha.join("a.txt"), "working\n").unwrap();
    succeed(
        &[
            "workweave",
            "delete",
            "--project",
            "demo",
            "wip",
            "--discard-uncommitted",
        ],
        &weave.ws,
    );
    let listed = succeed(&["restore-point", "list", "--json"], &weave.ws);
    let json: serde_json::Value = serde_json::from_str(&listed).unwrap();
    let name = json["repos"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["path"] == ALPHA)
        .flat_map(|r| r["restore_points"].as_array().unwrap().clone())
        .map(|b| b["name"].as_str().unwrap().to_owned())
        .find(|n| n.starts_with("demo--wip/"))
        .unwrap_or_else(|| panic!("no restore point of the seat's edits:\n{listed}"));
    let working = succeed(
        &["restore-point", "show", ALPHA, &name, "--", "a.txt"],
        &weave.ws,
    );
    assert_eq!(working, "working\n");
    let next = succeed(
        &[
            "restore-point",
            "show",
            ALPHA,
            &name,
            "--next-commit",
            "--",
            "a.txt",
        ],
        &weave.ws,
    );
    assert_eq!(next, "staged\n");
}

/// A path that is a directory in one version and a file in the other is
/// restored both ways.
#[test]
fn a_file_and_a_directory_trade_places_both_ways() {
    let weave = Weave::new();
    std::fs::create_dir_all(weave.alpha().join("d")).unwrap();
    weave.write("d/x", "in a directory\n");
    weave.git(&["add", "d/x"]);
    weave.git(&["commit", "-qm", "d is a directory"]);
    std::fs::remove_dir_all(weave.alpha().join("d")).unwrap();
    weave.write("d", "a file now\n");
    let kept = weave.backup_of_edits();
    assert_eq!(weave.read("d/x"), "in a directory\n");
    weave.git(&["reset", "-q", "--hard"]);
    weave.restore(&[&kept]);
    assert_eq!(weave.read("d"), "a file now\n");
}

fn taken_back(set_aside: &str) -> String {
    set_aside.replace("/set-aside-", "/set-aside-taken-back-")
}

/// Taking back every edit of a set-aside renames it taken back: the restore
/// point stays, and `rwv restore-point drop` takes it with no consent to drop kept
/// versions, which it needed before.
///
/// A restore that never renames reddens the drop at the end of this test.
#[test]
fn a_full_take_back_renames_the_set_aside_and_ends_its_only_home() {
    let weave = Weave::new();
    let name = weave.set_aside();
    let refusal = refused(&["restore-point", "drop", ALPHA, &name], &weave.ws);
    assert!(
        refusal.contains("--dropping-kept-versions"),
        "a set-aside not yet taken back is the only home of its edits: {refusal}"
    );
    let out = weave.restore(&[&name, "--merge"]);
    assert_eq!(weave.read("b.txt"), "one edited\ntwo\nthree\nfour\nfive\n");
    let renamed = taken_back(&name);
    assert!(out.contains(&renamed), "{out}");
    let names = weave.backup_names();
    assert!(names.contains(&renamed), "{names:?}");
    assert!(!names.contains(&name), "{names:?}");
    succeed(&["restore-point", "drop", ALPHA, &renamed], &weave.ws);
}

/// A take-back of some of a set-aside's paths, or one that leaves a path,
/// keeps its mark: what it holds is still held nowhere else.
#[test]
fn a_take_back_of_some_paths_keeps_the_set_aside_marked() {
    let weave = Weave::new();
    let name = weave.set_aside();
    weave.restore(&[&name, "--merge", "--", "b.txt"]);
    assert!(weave.backup_names().contains(&name));
    let refusal = refused(&["restore-point", "drop", ALPHA, &name], &weave.ws);
    assert!(refusal.contains("--dropping-kept-versions"), "{refusal}");
}

/// A restore with `args` says `words` and leaves everything as it stood.
fn refuses_and_writes_nothing(weave: &Weave, args: &[&str], words: &str) {
    let stands = || {
        let status = weave.git(&["status", "--porcelain"]);
        (status, weave.read("a.txt"), weave.read("b.txt"))
    };
    let had = (stands(), weave.backup_names());
    let said = refused(
        &[&["restore-point", "restore", ALPHA][..], args].concat(),
        &weave.ws,
    );
    assert!(said.contains(words), "{said}");
    assert_eq!((stands(), weave.backup_names()), had);
}

#[test]
fn a_restore_with_nothing_to_write_makes_no_restore_point() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.restore(&[&kept]);
    let names = weave.backup_names();
    let said = weave.restore(&[&kept]);
    assert!(said.contains("nothing to restore"), "{said}");
    let doc = json_of(
        &["restore-point", "restore", ALPHA, &kept, "--json"],
        &weave.ws,
        "restore-point-restore",
    );
    assert_eq!(doc.get("kept"), None, "{doc}");
    assert_eq!(doc["wrote"], serde_json::json!([]), "{doc}");
    assert_eq!(weave.backup_names(), names);
}

#[test]
fn a_whole_restore_takes_what_was_committed_since_away_as_a_switch_does_and_no_edit_of_it() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    weave.write("since", "since\n");
    weave.write("edited-since", "since\n");
    weave.git(&["add", "-A"]);
    weave.git(&["commit", "-qm", "since"]);
    let since = weave.git(&["rev-parse", "HEAD"]);
    weave.write("edited-since", "mine\n");

    let said = weave.restore(&[&kept, "--whole"]);

    assert!(!weave.alpha().join("since").exists(), "{said}");
    assert_eq!(weave.read("edited-since"), "mine\n");
    assert_eq!(weave.read("a.txt"), "working\n");
    assert_eq!(weave.git(&["rev-parse", "main"]), since);
    let again = weave.restore(&[&kept, "--whole"]);
    assert!(!again.contains("is kept as restore point"), "{again}");
    assert!(again.contains("stands detached at"), "{again}");
}

#[test]
fn a_whole_restore_keeps_the_commit_that_only_a_detached_head_has() {
    let weave = Weave::new();
    let base = weave.git(&["rev-parse", "HEAD"]);
    let point = weave.backup_of_edits();
    weave.git(&["checkout", "-q", "--detach"]);
    weave.write("a.txt", "one\n");
    weave.git(&["commit", "-qam", "on no branch"]);
    let lone = weave.git(&["rev-parse", "HEAD"]);

    let kept = kept_name(&weave.restore(&[&point, "--whole"]));

    assert_eq!(weave.git(&["rev-parse", "HEAD"]), base);
    let kept = format!("refs/rwv/backup/{kept}");
    assert!(git_status(
        &weave.alpha(),
        &["merge-base", "--is-ancestor", &lone, &kept]
    ));
}

#[cfg(unix)]
#[test]
fn a_whole_restore_starts_the_hook_that_a_switch_starts() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    weave.git(&["commit", "-q", "--allow-empty", "-m", "since"]);
    let hooks = weave.alpha().join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    common::write_executable(&hook, "#!/bin/sh\necho \"$3\" >> .git/hook-ran\n");

    weave.restore(&[&kept]);
    assert_eq!(weave.read(".git/hook-ran"), "");
    weave.restore(&[&kept, "--whole"]);
    assert_eq!(weave.read(".git/hook-ran"), "1\n");
}

#[test]
fn a_restore_names_what_it_cannot_write_yet_and_brings_the_rest_by_name() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    std::fs::remove_file(weave.alpha().join("a.txt")).unwrap();
    weave.git(&["rm", "-q", "--cached", "a.txt"]);
    weave.write("a.txt", "new\n");
    weave.git(&["add", "-N", "a.txt"]);
    refuses_and_writes_nothing(&weave, &[&kept], "a.txt: it's marked by git add -N");
    refuses_and_writes_nothing(&weave, &[&kept, "--whole"], "; without --whole, -- <paths>");
    weave.restore(&[&kept, "--", "b.txt"]);
    assert_eq!(weave.read("b.txt"), "one edited\ntwo\nthree\nfour\nfive\n");
    assert_eq!(weave.read("a.txt"), "new\n");
    let said = refused(
        &["restore-point", "restore", ALPHA, &kept, "--whole"],
        &weave.ws,
    );
    let mut lines = said.split('`');
    let line = lines.find_map(|line| line.strip_prefix("git "));
    let line: Vec<&str> = line.expect("a line of git's").split(' ').collect();
    weave.git(&line);
    assert_eq!(weave.read("a.txt"), "new\n");
    weave.restore(&[&kept, "--whole"]);
    assert_eq!(weave.read("a.txt"), "working\n");
    assert_eq!(weave.staged("a.txt"), "staged");
}

#[test]
fn a_whole_restore_brings_a_file_marked_as_new_back_without_the_mark_and_names_what_sets_it() {
    let weave = Weave::new();
    weave.write("new", "new\n");
    weave.git(&["add", "-N", "new"]);
    let kept = weave.backup_of_edits();
    let marked = || weave.git(&["diff", "--name-only", "--diff-filter=A"]);
    assert_eq!(marked(), "new");
    weave.git(&["add", "-A"]);
    weave.git(&["commit", "-qm", "since"]);

    let said = weave.restore(&[&kept, "--whole"]);

    assert_eq!(
        (weave.read("new"), marked()),
        ("new\n".to_owned(), String::new())
    );
    let mut lines = said.lines().map(str::trim);
    let line = lines.find_map(|line| line.strip_prefix("git "));
    let line: Vec<&str> = line.expect("a line of git's").split(' ').collect();
    weave.git(&line);
    assert_eq!(marked(), "new");
    let again = weave.restore(&[&kept, "--whole"]);
    assert!(!again.contains("add -N"), "{again}");
    assert_eq!(marked(), "new");
}

/// What stood in `path` when `said`, a restore's words, was printed.
fn kept_first(weave: &Weave, said: &str, path: &str) -> String {
    let kept = kept_name(said);
    let show = ["restore-point", "show", ALPHA, &kept, "--", path];
    succeed(&show, &weave.ws).replace("\r\n", "\n")
}

fn ignores(weave: &Weave, path: &str) {
    let exclude = weave.alpha().join(".git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(exclude, format!("/{path}\n")).unwrap();
}

/// The restore point `said` names as keeping what stood holds no `path`.
fn kept_first_lacks(weave: &Weave, said: &str, path: &str) -> bool {
    let spec = format!("refs/rwv/backup/{}:{path}", kept_name(said));
    !git_status(&weave.alpha(), &["cat-file", "-e", &spec])
}

#[test]
fn an_edit_git_is_told_not_to_look_at_is_kept_before_a_restore_writes_there() {
    let edits: [&[&str]; 2] = [&[], &["--whole"]];
    for args in edits {
        let weave = Weave::new();
        let point = weave.backup_of_edits();
        weave.git(&["reset", "-q", "--hard"]);
        weave.git(&["update-index", "--assume-unchanged", "b.txt"]);
        weave.write("b.txt", "hidden\n");

        let said = weave.restore(&[&[&point[..]], args].concat());

        assert_eq!(weave.read("b.txt"), "one edited\ntwo\nthree\nfour\nfive\n");
        assert_eq!(kept_first(&weave, &said, "b.txt"), "hidden\n");
    }
}

/// An ignored file that no path names is left, with the line that brings it, and is
/// kept nowhere until that line is typed.
#[test]
fn an_ignored_file_that_no_path_names_is_left_and_the_line_it_prints_brings_it() {
    let forms: [&[&str]; 3] = [&[], &["--whole"], &["--merge"]];
    for args in forms {
        let weave = Weave::new();
        weave.write("notes", "of the point\n");
        let point = weave.backup_of_edits();
        weave.git(&["reset", "-q", "--hard"]);
        ignores(&weave, "notes");
        weave.write("notes", "ignored\n");
        assert_eq!(weave.git(&["status", "--porcelain"]), "");

        let all = [&["restore-point", "restore", ALPHA, &point[..]][..], args].concat();
        let out = run(&all, &weave.ws);
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(out.status.code(), Some(3), "{args:?}: {}", describe(&out));

        assert_eq!(
            weave.read("b.txt"),
            "one edited\ntwo\nthree\nfour\nfive\n",
            "{args:?}"
        );
        assert_eq!(weave.read("notes"), "ignored\n", "{args:?}");
        assert!(said.contains("left notes"), "{said}");
        assert!(kept_first_lacks(&weave, &said, "notes"), "{said}");
        let line = said.lines().find_map(|line| line.split("first: ").nth(1));
        let line = line.unwrap_or_else(|| panic!("no line in:\n{said}"));
        let line: Vec<&str> = line.strip_prefix("rwv ").unwrap().split(' ').collect();
        assert!(line.contains(&"--") && line.contains(&"notes"), "{line:?}");

        let named = succeed(&line, &weave.ws);

        assert_eq!(weave.read("notes"), "of the point\n", "{args:?}");
        assert_eq!(kept_first(&weave, &named, "notes"), "ignored\n");
    }
}

/// A restore point holds no ignored file, so one that it lacks may have stood there.
#[test]
fn an_ignored_file_that_the_restore_point_does_not_have_stays() {
    let edits: [&[&str]; 2] = [&[], &["--whole"]];
    for args in edits {
        let weave = Weave::new();
        ignores(&weave, "a.txt");
        weave.write("b.txt", "edited\n");
        weave.git(&["rm", "-q", "--cached", "a.txt"]);
        let head = weave.git(&["rev-parse", "HEAD"]);
        weave.git(&["update-ref", "refs/rwv/backup/main/tip", &head]);
        let point = kept_name(&weave.restore(&["main/tip", "--", "b.txt"]));
        weave.git(&["commit", "-qm", "no longer tracked"]);
        weave.write("a.txt", "mine\n");

        weave.restore(&[&[&point[..]], args].concat());

        assert_eq!(weave.read("a.txt"), "mine\n");
        assert_eq!(weave.read("b.txt"), "edited\n");
    }
}

#[test]
fn a_conflict_that_a_merge_leaves_is_walked_away_from_and_comes_back_as_it_was_half_answered() {
    let weave = Weave::new();
    let point = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    let mine = "one mine\ntwo\nthree\nfour\nfive\n";
    weave.write("b.txt", mine);
    weave.git(&["commit", "-qam", "mine"]);
    let stages = || weave.git(&["ls-files", "-u"]);

    let merged = weave.restore(&[&point, "--merge", "--", "b.txt"]);
    let text = weave.read("b.txt");
    assert!(
        text.contains("one mine") && text.contains("one edited"),
        "{text}"
    );
    assert!(text.contains("<<<<<<<"), "{text}");
    let conflict = stages();
    assert_eq!(conflict.lines().count(), 3, "{conflict}");

    weave.write("b.txt", "half answered\n");
    let walked = weave.restore(&[&kept_name(&merged), "--whole"]);
    assert_eq!(
        (weave.read("b.txt"), stages()),
        (mine.to_owned(), String::new())
    );

    weave.restore(&[&kept_name(&walked), "--whole"]);
    assert_eq!(weave.read("b.txt"), "half answered\n");
    assert_eq!(stages(), conflict);
}

#[cfg(unix)]
#[test]
fn a_restore_of_what_a_sparse_checkout_leaves_out_brings_it() {
    for sets_aside in [false, true] {
        for how in [&["--merge"][..], &[], &["--", "b.txt"]] {
            let weave = Weave::new();
            let kept = match sets_aside {
                true => weave.set_aside(),
                false => weave.backup_of_edits(),
            };
            weave.git(&["reset", "-q", "--hard"]);
            let edited = "one edited\ntwo\nthree\nfour\nfive\n";
            weave.git(&["sparse-checkout", "set", "--no-cone", "/*", "!/b.txt"]);
            assert!(!weave.alpha().join("b.txt").exists());

            weave.restore(&[&[&kept[..]], how].concat());
            assert_eq!(weave.read("b.txt"), edited, "{how:?}");
            assert!(weave.git(&["ls-files", "-v", "b.txt"]).starts_with("H "));
        }
    }
}

#[cfg(unix)]
#[test]
fn a_whole_restore_in_a_sparse_checkout_writes_no_file_outside_the_part() {
    let weave = Weave::new();
    weave.write("a.txt", "working\n");
    let base = weave.git(&["rev-parse", "HEAD"]);
    let tip = format!("main/{}", &base[..12]);
    weave.git(&["update-ref", &format!("refs/rwv/backup/{tip}"), &base]);
    let kept = kept_name(&succeed(
        &["restore-point", "restore", ALPHA, &tip],
        &weave.ws,
    ));
    weave.git(&["reset", "-q", "--hard"]);
    weave.write("b.txt", "moved\n");
    weave.git(&["commit", "-qam", "moved"]);
    weave.git(&["sparse-checkout", "set", "--no-cone", "/*", "!/b.txt"]);
    assert!(!weave.alpha().join("b.txt").exists());

    weave.restore(&[&kept, "--whole"]);

    assert!(!weave.alpha().join("b.txt").exists());
    assert_eq!(weave.read("a.txt"), "working\n");
    assert_eq!(weave.git(&["rev-parse", "HEAD"]), base);
    assert_eq!(weave.staged("b.txt"), "one\ntwo\nthree\nfour\nfive");
    assert!(weave.git(&["ls-files", "-v", "b.txt"]).starts_with("S "));
}

#[cfg(unix)]
#[test]
fn a_next_commit_restore_outside_the_sparse_part_changes_the_index_alone() {
    let weave = Weave::new();
    weave.write("b.txt", "one staged\ntwo\nthree\nfour\nfive\n");
    weave.git(&["add", "b.txt"]);
    let base = weave.git(&["rev-parse", "HEAD"]);
    let tip = format!("main/{}", &base[..12]);
    weave.git(&["update-ref", &format!("refs/rwv/backup/{tip}"), &base]);
    let kept = kept_name(&succeed(
        &["restore-point", "restore", ALPHA, &tip],
        &weave.ws,
    ));
    weave.git(&["reset", "-q", "--hard"]);
    weave.git(&["sparse-checkout", "set", "--no-cone", "/*", "!/b.txt"]);

    weave.restore(&[&kept, "--next-commit", "--", "b.txt"]);

    assert!(!weave.alpha().join("b.txt").exists());
    assert_eq!(weave.staged("b.txt"), "one staged\ntwo\nthree\nfour\nfive");
    assert!(weave.git(&["ls-files", "-v", "b.txt"]).starts_with("S "));
}

#[test]
fn a_folder_with_files_of_its_own_stays_where_a_restore_would_have_a_file() {
    let weave = Weave::new();
    weave.write("new", "new\n");
    let kept = weave.backup_of_edits();
    std::fs::remove_file(weave.alpha().join("new")).unwrap();
    std::fs::create_dir(weave.alpha().join("new")).unwrap();
    std::fs::write(weave.alpha().join(".git/info/exclude"), "inside\n").unwrap();
    weave.write("new/inside", "mine\n");
    refuses_and_writes_nothing(&weave, &[&kept], "is a folder");
    assert_eq!(weave.read("new/inside"), "mine\n");
}

/// Linux alone has a file of such a name.
#[cfg(target_os = "linux")]
#[test]
fn a_file_whose_name_is_not_utf8_comes_back_with_the_others() {
    use std::os::unix::ffi::OsStrExt;
    let weave = Weave::new();
    let latin = weave.alpha().join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
    std::fs::write(&latin, "latin\n").unwrap();
    let kept = weave.backup_of_edits();
    std::fs::remove_file(&latin).unwrap();
    let said = weave.restore(&[&kept]);
    assert_eq!(
        std::fs::read_to_string(&latin).unwrap(),
        "latin\n",
        "{said}"
    );
    assert!(said.contains(r#"restored "caf\351""#), "{said}");
}

/// What rwv 0.28.4 wrote into a checkout before it restored there, to the byte but
/// for the ids and the host.
const MARKER_OF_0_28_4: &str = r#"{"operation":"restore-restore-point","key":null,"holder":"pid 1795791 host elsewhere\n","since":{"secs_since_epoch":1798743676,"nanos_since_epoch":919469936},"start":{"on":"main","tip":"HEAD"},"intent":{"restore-backup":{"backup":{"name":"POINT","commit":"HELD"},"keep_first":"main/kept-before-restore-0123","kept":"HELD","target":"HELD","whole":{"detach_at":"HEAD","set_back":"main"},"taken_back":null}},"phase":1,"progress":null,"group":null,"group_born":null,"recovering":null,"failed":null}"#;

#[test]
fn a_restore_that_an_earlier_release_was_cut_short_in_is_ended_by_the_line_it_is_met_with() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    let held = weave.git(&["rev-parse", &format!("refs/rwv/backup/{kept}")]);
    let head = weave.git(&["rev-parse", "HEAD"]);
    let marker = MARKER_OF_0_28_4.replace("POINT", &kept);
    let marker = marker.replace("HELD", &held).replace("HEAD", &head);
    let marker_at = weave.alpha().join(".git/rwv-marker");
    std::fs::write(&marker_at, marker).unwrap();
    weave.write("a.txt", "half of it\n");
    const LINE: &str = "doctor --fix --abandon-interrupted";

    for met in [
        &["restore-point", "restore", ALPHA, &kept][..],
        &["restore-point", "restore", ALPHA, &kept, "--whole"],
        &["restore-point", "drop", ALPHA, &kept],
    ] {
        let said = refused(met, &weave.ws);
        assert!(said.contains(LINE), "{met:?}: {said}");
    }
    let status = describe(&run(&["status"], &weave.ws));
    assert!(status.contains(LINE), "{status}");
    assert_eq!(weave.read("a.txt"), "half of it\n");

    let had = weave.backup_names();
    let line: Vec<&str> = LINE.split(' ').collect();
    let ended = describe(&run(&line, &weave.ws));

    assert!(!marker_at.exists(), "{ended}");
    assert_eq!(weave.read("a.txt"), "half of it\n");
    let now = weave.backup_names();
    let of_it = now.iter().find(|name| !had.contains(name)).unwrap();
    let show = ["restore-point", "show", ALPHA, of_it, "--", "a.txt"];
    weave.git(&["reset", "-q", "--hard"]);
    assert_eq!(succeed(&show, &weave.ws), "half of it\n");
    weave.restore(&[&kept]);
    assert_eq!(weave.read("a.txt"), "working\n");
}

#[test]
fn a_restore_whose_filter_fails_at_one_file_writes_none() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    std::fs::create_dir_all(weave.alpha().join(".git/info")).unwrap();
    weave.write(".git/info/attributes", "b.txt filter=remote\n");
    weave.git(&["config", "filter.remote.smudge", "false"]);
    weave.git(&["config", "filter.remote.clean", "cat"]);
    weave.git(&["config", "filter.remote.required", "true"]);
    refuses_and_writes_nothing(&weave, &[&kept], "b.txt");
}
