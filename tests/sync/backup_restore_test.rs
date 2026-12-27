//! `rwv restore-point show` and `rwv restore-point restore`, driven through the shipped
//! binary in a weave made by `rwv init` and `rwv member add`.
//!
//! What must hold, each pinned below by the test that names it:
//!
//! - a restore keeps what stands first, as a restore point it names;
//! - a file or next-commit version changed after that keep is left and
//!   named, never overwritten (the operator edits or stages while the restore
//!   is held at a pause point);
//! - a conflicted path is written only under `--resolve`;
//! - `--whole` stands the checkout detached where the restore point was taken, with
//!   a set-back record naming its branch;
//! - a restore killed part-way is finished by the same command run again,
//!   and while it stands interrupted, its restore points are not dropped;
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

    fn restore(&self, args: &[&str]) -> String {
        let mut all = vec!["restore-point", "restore", ALPHA];
        all.extend_from_slice(args);
        succeed(&all, &self.ws)
    }

    fn spawn_restore(&self, args: &[&str], point: &str) -> common::pause::Paused {
        let mut cmd = common::rwv_std();
        cmd.args(["restore-point", "restore", ALPHA])
            .args(args)
            .current_dir(&self.ws);
        common::pause::Paused::spawn(cmd, point, &self.tmp.path().join(point))
            .expect("the restore is held at its point")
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
///
/// Dropping the keep-first `keep_whole_state` from `restore_backup` leaves
/// no restore point named and reddens `kept_name`.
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
    let said = weave.restore(&[&kept, "--", "dir"]);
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

/// A file the operator edits after the restore kept what stood is left
/// and named.
///
/// Writing every file in `write_files` without `classify`'s compare with
/// the keep-first restore point reddens this test.
#[test]
fn a_file_changed_during_the_restore_is_left_and_named() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q"]);
    let held = weave.spawn_restore(&[&kept], "restorebackup-marked");
    weave.write("a.txt", "operator\n");
    let out = held.release();
    assert!(out.status.success(), "{}", describe(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("left a.txt"), "{stdout}");
    assert_eq!(weave.read("a.txt"), "operator\n");
    assert_eq!(weave.read("b.txt"), "one edited\ntwo\nthree\nfour\nfive\n");
}

/// A version staged during the restore, after its files are written and
/// before its next-commit write, is not overwritten: the compare is with the
/// keep-first restore point, inside the index's lock.
///
/// Writing every record in `locked_write` without `classify`'s compare
/// reddens this test.
#[test]
fn a_version_staged_during_the_restore_is_left_and_named() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    let held = weave.spawn_restore(&[&kept, "--whole"], "restorebackup-files");
    weave.write("a.txt", "staged by the operator\n");
    weave.git(&["add", "a.txt"]);
    weave.write("a.txt", "working\n");
    let out = held.release();
    assert!(out.status.success(), "{}", describe(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("left a.txt"), "{stdout}");
    assert_eq!(weave.staged("a.txt"), "staged by the operator");
}

/// Killed between its writes, the restore reads interrupted, its restore points
/// are not dropped, and the same command run again finishes it.
#[test]
fn a_killed_restore_is_finished_by_the_same_command_and_holds_its_backups_meanwhile() {
    for point in [
        "restorebackup-marked",
        "restorebackup-files",
        "restorebackup-index",
        "restorebackup-head",
    ] {
        let weave = Weave::new();
        let kept = weave.backup_of_edits();
        weave.git(&["reset", "-q", "--hard"]);
        let killed = weave.spawn_restore(&[&kept, "--whole"], point).kill();
        assert!(!killed.status.success());
        let refusal = refused(&["restore-point", "drop", ALPHA, &kept], &weave.ws);
        assert!(refusal.contains("cut short"), "{point}: {refusal}");
        weave.restore(&[&kept, "--whole"]);
        assert_eq!(weave.read("a.txt"), "working\n", "{point}");
        assert_eq!(weave.staged("a.txt"), "staged", "{point}");
        assert!(
            !git_status(&weave.alpha(), &["symbolic-ref", "-q", "HEAD"]),
            "{point}"
        );
        assert!(
            !weave.alpha().join(".git").join("rwv-marker").exists(),
            "{point}"
        );
    }
}

/// A file git does not compare with its entry is never written: what the
/// disk holds there is in no restore point.
///
/// Making `not_compared` name no path reddens this test.
#[test]
fn a_file_the_vcs_does_not_compare_is_left_and_named() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    weave.git(&["update-index", "--assume-unchanged", "b.txt"]);
    weave.write("b.txt", "only on disk\n");
    let out = weave.restore(&[&kept]);
    assert!(out.contains("left b.txt"), "{out}");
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
/// restored both ways: what goes is removed before what comes is written.
///
/// Writing the files before the removals in `write_files` reddens this
/// test: the file meets the directory still standing.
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

/// A restore killed part-way is named by the restore point it was restoring, with
/// the command that finishes it, wherever its interruption is reported. A
/// restore of another restore point refuses rather than finishing it, and the
/// command named finishes it.
#[test]
fn a_killed_restore_names_the_command_that_finishes_it() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    let killed = weave
        .spawn_restore(&[&kept, "--whole"], "restorebackup-files")
        .kill();
    assert!(!killed.status.success());
    let finishes = format!("rwv restore-point restore {ALPHA} {kept}");
    let runnable = format!(
        "rwv -C {} restore-point restore {ALPHA} {kept}",
        repoweave::path_spelling::command_word(&weave.ws)
    );

    let dropped = refused(&["restore-point", "drop", ALPHA, &kept], &weave.ws);
    assert!(dropped.contains(&format!("`{finishes}`")), "{dropped}");
    let doctor = common::rwv()
        .args(["doctor"])
        .current_dir(&weave.ws)
        .output()
        .unwrap();
    let said = describe(&doctor);
    assert!(
        said.contains(&format!("`{runnable}` finishes it")),
        "{said}"
    );
    assert!(
        !said.contains("the same `rwv restore-point restore`"),
        "{said}"
    );
    let status = common::rwv()
        .args(["status"])
        .current_dir(&weave.ws)
        .output()
        .unwrap();
    let said = describe(&status);
    assert!(
        said.contains(&format!("`{runnable}` finishes it")),
        "{said}"
    );
    let other = refused(&["restore-point", "restore", ALPHA, "main/nope"], &weave.ws);
    assert!(
        other.contains(&format!("`{finishes}` finishes it")),
        "{other}"
    );
    assert!(weave.alpha().join(".git").join("rwv-marker").exists());

    let rerun = common::rwv()
        .args(&runnable.split_whitespace().collect::<Vec<_>>()[1..])
        .output()
        .unwrap();

    assert!(rerun.status.success(), "{}", describe(&rerun));
    assert_eq!(weave.read("a.txt"), "working\n");
    assert!(!weave.alpha().join(".git").join("rwv-marker").exists());
}

/// The restore point an interrupted restore was putting back is on the wire of
/// `rwv doctor --json` and `rwv status --json`, as the operands of the
/// `rwv restore-point restore` that finishes it.
#[test]
fn a_killed_restore_names_its_backup_in_doctor_and_status_json() {
    let weave = Weave::new();
    let kept = weave.backup_of_edits();
    weave.git(&["reset", "-q", "--hard"]);
    let killed = weave
        .spawn_restore(&[&kept, "--whole"], "restorebackup-files")
        .kill();
    assert!(!killed.status.success());
    let restoring = serde_json::json!({ "path": ALPHA, "restore_point": kept });

    let doctor = common::rwv()
        .args(["doctor", "--json"])
        .current_dir(&weave.ws)
        .output()
        .unwrap();
    let status = common::rwv()
        .args(["status", "--json"])
        .current_dir(&weave.ws)
        .output()
        .unwrap();

    let doctor: serde_json::Value = serde_json::from_slice(&doctor.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", describe(&doctor)));
    let interrupted: Vec<&serde_json::Value> = doctor["violations"]
        .as_array()
        .expect("violations")
        .iter()
        .filter(|v| v["kind"] == "checkout-interrupted")
        .collect();
    assert_eq!(interrupted.len(), 1, "{doctor:#}");
    assert_eq!(interrupted[0]["restoring"], restoring, "{doctor:#}");
    let status: serde_json::Value = serde_json::from_slice(&status.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", describe(&status)));
    let holds = status["holds"].as_array().expect("holds");
    let held: Vec<&serde_json::Value> = holds
        .iter()
        .filter(|h| h["state"] == "interrupted")
        .collect();
    assert_eq!(held.len(), 1, "{status:#}");
    assert_eq!(held[0]["restoring"], restoring, "{status:#}");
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

/// A restore killed between taking the edits back and renaming the
/// set-aside, or after the rename, is finished by the same command run
/// again: the rename happens once, and only after the edits are back.
#[test]
fn a_take_back_killed_before_or_after_its_rename_is_finished_by_running_it_again() {
    for point in ["restorebackup-index", "restorebackup-renamed"] {
        let weave = Weave::new();
        let name = weave.set_aside();
        let killed = weave.spawn_restore(&[&name, "--merge"], point).kill();
        assert!(!killed.status.success());
        let renamed = taken_back(&name);
        let names = weave.backup_names();
        match point {
            "restorebackup-index" => {
                assert!(
                    names.contains(&name) && !names.contains(&renamed),
                    "{point}: {names:?}"
                )
            }
            _ => {
                assert!(
                    names.contains(&renamed) && !names.contains(&name),
                    "{point}: {names:?}"
                );
                let refusal = refused(&["restore-point", "drop", ALPHA, &renamed], &weave.ws);
                assert!(refusal.contains("cut short"), "{point}: {refusal}");
            }
        }
        let doctor = describe(&run(&["doctor"], &weave.ws));
        assert!(
            !doctor.contains("unanchored-restore-point"),
            "{point}: {doctor}"
        );
        weave.restore(&[&name, "--merge"]);
        assert_eq!(
            weave.read("b.txt"),
            "one edited\ntwo\nthree\nfour\nfive\n",
            "{point}"
        );
        let names = weave.backup_names();
        assert!(
            names.contains(&renamed) && !names.contains(&name),
            "{point}: {names:?}"
        );
        assert!(
            !weave.alpha().join(".git").join("rwv-marker").exists(),
            "{point}"
        );
    }
}
