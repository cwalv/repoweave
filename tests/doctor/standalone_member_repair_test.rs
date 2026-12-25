//! `rwv doctor --fix` for a workweave member that is a full clone of its own
//! instead of a worktree of the canonical clone (`standalone-in-workweave`).
//!
//!   - the clone is replaced by a worktree on the workweave's ephemeral
//!     branch, at the commit the clone had checked out, with the canonical
//!     clone's checkout untouched, and stands whole beside it, where only the
//!     command doctor names removes it;
//!   - a clone a link leads to, or that cannot be renamed, stays where it is;
//!   - while the clone holds anything the canonical clone would not give
//!     back, or there is nothing to link a worktree into, the repair refuses
//!     for that member, names why, and leaves the clone exactly as it was;
//!   - a birth that refuses after the clone was moved aside moves it back.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::common;

const MEMBER: &str = "github/org/widget";
const PROJECT: &str = "app";
const SEAT: &str = "seat";

struct Weave {
    primary: PathBuf,
    seat: PathBuf,
    canonical: PathBuf,
    /// The member slot in the workweave, holding a full clone.
    clone: PathBuf,
    pin: String,
}

/// A workweave created by `rwv workweave create` whose member was then
/// deleted and cloned afresh from the canonical clone, so the canonical
/// clone still holds the workweave's branch and a worktree registration for
/// the slot.
fn weave_with_standalone_member(tmp: &Path) -> Weave {
    let primary = tmp.join("primary");
    let canonical = primary.join(MEMBER);
    std::fs::create_dir_all(&canonical).unwrap();
    common::git_in(&canonical, &["init", "-b", "main"]);
    std::fs::write(canonical.join("README.md"), "widget\n").unwrap();
    common::git_in(&canonical, &["add", "."]);
    common::git_in(&canonical, &["commit", "-m", "initial"]);
    let pin = common::git_in(&canonical, &["rev-parse", "HEAD"]);

    let project_dir = primary.join("projects").join(PROJECT);
    std::fs::create_dir_all(&project_dir).unwrap();
    common::git_in(&project_dir, &["init", "-b", "main"]);
    common::set_up_lock_driver(&project_dir);
    std::fs::write(
        project_dir.join("rwv.toml"),
        format!(
            "history = \"linear\"\n[repositories.\"{MEMBER}\"]\ntype = \"git\"\nurl = \"{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::file_url(&canonical)
        ),
    )
    .unwrap();
    let url = common::file_url(&canonical);
    common::fixture_lock(&project_dir, &[(MEMBER, url.as_str(), pin.as_str())]);
    common::git_in(&project_dir, &["add", "."]);
    common::git_in(&project_dir, &["commit", "-m", "manifest and lock"]);
    common::record_trunk(&project_dir);
    std::fs::write(primary.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();

    common::rwv()
        .args(["workweave", "create", "--project", PROJECT, SEAT])
        .current_dir(&primary)
        .assert()
        .success();
    let seat = tmp.join(".workweaves").join(format!("{PROJECT}--{SEAT}"));
    let clone = seat.join(MEMBER);
    assert!(
        clone.join(".git").is_file(),
        "fixture: created as a worktree"
    );

    std::fs::remove_dir_all(&clone).unwrap();
    common::git_in(
        seat.join("github/org"),
        &["clone", "--quiet", canonical.to_str().unwrap(), "widget"],
    );
    assert!(clone.join(".git").is_dir(), "fixture: now a full clone");

    Weave {
        primary,
        seat,
        canonical,
        clone,
        pin,
    }
}

/// `(exit code, stdout)` of `rwv doctor --fix` in the workweave.
fn doctor_fix(weave: &Weave) -> (Option<i32>, String) {
    let out = common::rwv()
        .args(["doctor", "--fix"])
        .current_dir(&weave.seat)
        .output()
        .unwrap();
    (
        out.status.code(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn standalone_findings(dir: &Path) -> usize {
    let out = common::rwv()
        .args(["doctor", "--json"])
        .current_dir(dir)
        .output()
        .unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "doctor --json must print JSON ({e}); stdout:\n{}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    doc["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| {
            v["kind"] == "clone-topology"
                && v["sub_kind"]
                    .as_object()
                    .is_some_and(|o| o.contains_key("standalone-in-workweave"))
        })
        .count()
}

/// Every ref of a repository, and its HEAD and status.
fn repo_state(repo: &Path) -> (String, String, String) {
    (
        common::git_in(repo, &["for-each-ref", "--format=%(refname) %(objectname)"]),
        common::git_in(repo, &["rev-parse", "HEAD"]),
        common::git_in(repo, &["status", "--porcelain", "--ignored"]),
    )
}

/// Every entry under `root`, `.git` included, keyed by its path relative to
/// `root`: its kind, its permissions, and its bytes (a link's target).
fn tree_bytes(root: &Path) -> BTreeMap<PathBuf, (&'static str, u32, Vec<u8>)> {
    let mut out = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.ends_with(".git/rwv-settled") {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path).unwrap();
            #[cfg(unix)]
            let mode = std::os::unix::fs::PermissionsExt::mode(&meta.permissions());
            #[cfg(not(unix))]
            let mode = u32::from(meta.permissions().readonly());
            let (kind, bytes) = if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path).unwrap();
                ("link", target.to_string_lossy().into_owned().into_bytes())
            } else if meta.is_dir() {
                pending.push(path.clone());
                ("dir", Vec::new())
            } else {
                ("file", std::fs::read(&path).unwrap())
            };
            out.insert(
                path.strip_prefix(root).unwrap().to_path_buf(),
                (kind, mode, bytes),
            );
        }
    }
    out
}

/// Back-date every tracked file and let git rewrite the clone's index, so no
/// entry is racily clean, the reads doctor makes have no reason to rewrite
/// it, and a byte comparison sees only what the repair did.
fn settle_index(clone: &Path) {
    let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    for path in common::git_in(clone, &["ls-files"]).lines() {
        let file = clone.join(path);
        if file.is_file() {
            std::fs::File::options()
                .write(true)
                .open(&file)
                .and_then(|f| f.set_modified(past))
                .unwrap_or_else(|e| panic!("cannot back-date {}: {e}", file.display()));
        }
    }
    common::git_in(clone, &["status", "--porcelain"]);
}

/// The entries listed under the reason line of `report` containing `heading`.
fn listed_under<'a>(report: &'a str, heading: &str) -> Vec<&'a str> {
    report
        .lines()
        .skip_while(|l| !l.contains(heading))
        .skip(1)
        .take_while(|l| l.starts_with("      "))
        .map(str::trim)
        .collect()
}

fn store_of(checkout: &Path) -> PathBuf {
    let common_dir = common::git_in(checkout, &["rev-parse", "--git-common-dir"]);
    repoweave::path_spelling::resolve(&checkout.join(common_dir)).unwrap()
}

fn aside(weave: &Weave) -> PathBuf {
    weave.seat.join("github/org/.widget.rwv-replaced")
}

#[test]
fn doctor_fix_replaces_the_clone_with_a_worktree_at_the_commit_it_had_checked_out() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());

    common::git_in(&weave.clone, &["checkout", "--quiet", "-b", "feature"]);
    std::fs::write(weave.clone.join("README.md"), "widget, featured\n").unwrap();
    common::git_in(&weave.clone, &["commit", "--quiet", "-am", "feature"]);
    let checked_out = common::git_in(&weave.clone, &["rev-parse", "HEAD"]);
    common::git_in(
        &weave.canonical,
        &[
            "fetch",
            "--quiet",
            weave.clone.to_str().unwrap(),
            "feature:feature",
        ],
    );
    assert_ne!(checked_out, weave.pin, "fixture: the clone is past the pin");
    assert_eq!(standalone_findings(&weave.seat), 1);
    settle_index(&weave.clone);
    let canonical_before = repo_state(&weave.canonical);
    let bytes_before = tree_bytes(&weave.clone);

    // The exit status is not asserted: the clone stood past the pin before
    // the repair and the worktree stands where it stood, so `stale-lock` is
    // reported either way.
    let (_, out) = doctor_fix(&weave);
    assert!(
        !out.contains("clone-topology"),
        "doctor --fix must repair the member:\n{out}"
    );
    let fixed = format!(
        "[fixed] core: replaced the full clone of {MEMBER} in workweave {PROJECT}--{SEAT} with a \
         linked checkout of the canonical clone at {} (",
        &checked_out[..12]
    );
    let counts = out
        .lines()
        .find_map(|line| line.strip_prefix(fixed.as_str()))
        .unwrap_or_else(|| panic!("no `{fixed}` line:\n{out}"));
    let counts = counts
        .strip_suffix(')')
        .unwrap_or_else(|| panic!("the line must end with its file counts:\n{out}"));
    let words: Vec<&str> = counts
        .split(", ")
        .map(|part| {
            let (n, word) = part.split_once(' ').expect("`<n> <how>`");
            n.parse::<usize>().expect("a count");
            word
        })
        .collect();
    assert_eq!(words, ["reflinked", "hardlinked", "written"], "{out}");

    assert!(
        weave.clone.join(".git").is_file(),
        "the member must now be a linked worktree"
    );
    assert_eq!(
        store_of(&weave.clone),
        repoweave::path_spelling::resolve(&weave.canonical.join(".git")).unwrap(),
        "the worktree must link into the canonical clone's store"
    );
    assert_eq!(
        common::git_in(&weave.clone, &["symbolic-ref", "--short", "HEAD"]),
        format!("{PROJECT}--{SEAT}"),
    );
    assert_eq!(
        common::git_in(&weave.clone, &["rev-parse", "HEAD"]),
        checked_out,
        "born at the commit the clone had checked out, not at the pin"
    );
    assert_eq!(
        common::read_normalized(weave.clone.join("README.md")),
        "widget, featured\n"
    );
    assert!(
        tree_bytes(&aside(&weave)) == bytes_before,
        "the replaced clone stands aside byte for byte"
    );

    let canonical_after = repo_state(&weave.canonical);
    assert_eq!(
        (&canonical_after.1, &canonical_after.2),
        (&canonical_before.1, &canonical_before.2),
        "the canonical clone's checkout is not touched"
    );
    assert!(
        canonical_after
            .0
            .lines()
            .any(|l| l == format!("refs/heads/{PROJECT}--{SEAT} {checked_out}")),
        "the workweave's branch stands at the commit the clone had checked out:\n{}",
        canonical_after.0
    );

    assert_eq!(standalone_findings(&weave.seat), 0);
    assert_eq!(standalone_findings(&weave.primary), 0);
    common::rwv()
        .args(["status"])
        .current_dir(&weave.seat)
        .assert()
        .success();

    let advised = common::advised_command(&out, "rm -rf");
    run_in_shell(&advised);
    assert!(!aside(&weave).exists(), "{advised}");
    assert!(weave.clone.join("README.md").exists(), "{advised}");
}

fn run_in_shell(command: &str) {
    let ran = common::cleared_env::command("sh")
        .args(["-c", command])
        .status()
        .unwrap();
    assert!(ran.success(), "{command}");
}

/// Work that git's own status passes over: an edit in a file marked
/// skip-worktree, and an edit in a submodule git is told to ignore.
#[test]
fn work_that_git_does_not_list_outlives_the_repair() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    let library = tmp.path().join("library");
    std::fs::create_dir_all(&library).unwrap();
    common::git_in(&library, &["init", "-b", "main"]);
    std::fs::write(library.join("inner.txt"), "inner\n").unwrap();
    common::git_in(&library, &["add", "."]);
    common::git_in(&library, &["commit", "-m", "inner"]);
    let library = library.to_string_lossy();
    let file = "protocol.file.allow=always";
    common::git_in(
        &weave.canonical,
        &["-c", file, "submodule", "add", "-q", &library, "sub"],
    );
    common::git_in(&weave.canonical, &["commit", "-qm", "a submodule"]);
    common::git_in(&weave.clone, &["pull", "-q", "origin", "main"]);
    common::git_in(
        &weave.clone,
        &["-c", file, "submodule", "update", "--init", "-q"],
    );
    common::git_in(&weave.clone, &["config", "submodule.sub.ignore", "all"]);
    common::git_in(
        &weave.clone,
        &["update-index", "--skip-worktree", "README.md"],
    );
    let hidden = ["README.md", "sub/inner.txt"];
    for path in hidden {
        std::fs::write(weave.clone.join(path), "only here\n").unwrap();
    }
    assert_eq!(
        common::git_in(&weave.clone, &["status", "--porcelain"]),
        "",
        "fixture: git lists none of it"
    );

    let (_, out) = doctor_fix(&weave);

    let stands = [aside(&weave), weave.clone.clone()]
        .into_iter()
        .find(|dir| dir.join(".git").is_dir())
        .unwrap_or_else(|| panic!("the full clone is gone:\n{out}"));
    for path in hidden {
        assert_eq!(
            common::read_normalized(stands.join(path)),
            "only here\n",
            "{path}:\n{out}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_clone_a_link_leads_to_stays_and_the_link_is_named() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    let owner = weave.seat.join("github/org");
    let elsewhere = tmp.path().join("elsewhere");
    std::fs::rename(&owner, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &owner).unwrap();
    settle_index(&weave.clone);
    let bytes_before = tree_bytes(&elsewhere);

    let (code, out) = doctor_fix(&weave);

    assert_eq!(code, Some(1), "{out}");
    assert!(tree_bytes(&elsewhere) == bytes_before, "{out}");
    assert!(out.contains("a link stands at"), "{out}");
    let advised = common::advised_command(&out, "rm ");
    run_in_shell(&advised);
    assert!(owner.symlink_metadata().is_err(), "{advised}");
    let (_, out) = doctor_fix(&weave);
    assert!(weave.clone.join(".git").is_file(), "{out}");
    assert!(tree_bytes(&elsewhere) == bytes_before, "{out}");
}

#[cfg(unix)]
#[test]
fn a_clone_that_cannot_be_renamed_stays_and_is_named() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    let owner = weave.seat.join("github/org");
    let writable = |mode| {
        std::fs::set_permissions(&owner, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    settle_index(&weave.clone);
    let bytes_before = tree_bytes(&weave.clone);

    writable(0o555);
    let (code, out) = doctor_fix(&weave);
    writable(0o755);

    assert_eq!(code, Some(1), "{out}");
    let named = format!("failed to move the full clone at {}", weave.clone.display());
    assert!(common::says(&out, &named), "{out}");
    assert!(tree_bytes(&weave.clone) == bytes_before, "{out}");
    assert!(!aside(&weave).exists(), "{out}");
}

/// Run `doctor --fix` over a clone that holds something, and assert it
/// refused for that member naming `reason` and `item`, and changed nothing.
/// Returns doctor's output.
fn assert_refused_and_untouched(weave: &Weave, reason: &str, item: &str) -> String {
    settle_index(&weave.clone);
    let clone_before = repo_state(&weave.clone);
    let bytes_before = tree_bytes(&weave.clone);
    let canonical_before = repo_state(&weave.canonical);

    let (code, out) = doctor_fix(weave);
    assert_eq!(code, Some(1), "a refused repair is an error:\n{out}");
    let refusal = format!("clone-topology fix left {PROJECT}--{SEAT}/{MEMBER} standing");
    let line = out
        .lines()
        .position(|l| l.contains(&refusal))
        .unwrap_or_else(|| panic!("no refusal for the member:\n{out}"));
    let report = out.lines().skip(line).collect::<Vec<_>>().join("\n");
    assert!(report.contains(reason), "must say `{reason}`:\n{out}");
    assert!(report.contains(item), "must name `{item}`:\n{out}");
    assert!(!out.contains("[fixed] core: replaced"), "{out}");

    assert!(weave.clone.join(".git").is_dir(), "still a full clone");
    assert!(
        tree_bytes(&weave.clone) == bytes_before,
        "the clone must be byte-for-byte as it was"
    );
    assert_eq!(repo_state(&weave.clone), clone_before, "clone untouched");
    assert_eq!(
        repo_state(&weave.canonical),
        canonical_before,
        "canonical clone untouched"
    );
    assert!(!aside(weave).exists(), "nothing moved aside");
    assert_eq!(standalone_findings(&weave.seat), 1, "still reported");
    out
}

#[test]
fn refuses_while_the_clone_holds_commits_the_canonical_clone_lacks() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    std::fs::write(weave.clone.join("README.md"), "only here\n").unwrap();
    common::git_in(&weave.clone, &["commit", "--quiet", "-am", "unique"]);

    assert_refused_and_untouched(
        &weave,
        "hold commits no ref of the canonical clone",
        "branch main",
    );
}

#[test]
fn refuses_while_the_canonical_clone_holds_the_commits_but_no_ref_reaches_them() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    std::fs::write(weave.clone.join("README.md"), "unreferenced\n").unwrap();
    common::git_in(&weave.clone, &["commit", "--quiet", "-am", "unique"]);
    let unique = common::git_in(&weave.clone, &["rev-parse", "HEAD"]);
    common::git_in(
        &weave.canonical,
        &[
            "fetch",
            "--quiet",
            weave.clone.to_str().unwrap(),
            "main:held",
        ],
    );
    common::git_in(&weave.canonical, &["branch", "--quiet", "-D", "held"]);
    common::git_in(
        &weave.canonical,
        &["cat-file", "-e", &format!("{unique}^{{commit}}")],
    );

    assert_refused_and_untouched(
        &weave,
        "hold commits no ref of the canonical clone",
        "branch main",
    );
}

#[test]
fn refuses_while_the_clone_holds_uncommitted_changes() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    std::fs::write(weave.clone.join("README.md"), "edited\n").unwrap();

    assert_refused_and_untouched(
        &weave,
        "it holds uncommitted or untracked files",
        "README.md",
    );
}

#[test]
fn refuses_while_the_clone_holds_untracked_files() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    std::fs::write(weave.clone.join("notes.txt"), "scratch\n").unwrap();

    assert_refused_and_untouched(
        &weave,
        "it holds uncommitted or untracked files",
        "notes.txt",
    );
}

#[test]
fn refuses_over_an_ignored_file_that_git_is_told_not_to_show() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    common::git_in(&weave.clone, &["config", "status.showUntrackedFiles", "no"]);
    std::fs::write(weave.clone.join(".git/info/exclude"), "*.env\n").unwrap();
    std::fs::write(weave.clone.join("local.env"), "TOKEN=only-here\n").unwrap();

    assert_refused_and_untouched(&weave, "it holds ignored files", "local.env");
}

#[test]
fn refuses_while_the_clone_holds_ignored_files_until_the_named_clean_removes_them() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    std::fs::write(
        weave.clone.join(".git/info/exclude"),
        "*.env\nnode_modules/\n",
    )
    .unwrap();
    std::fs::write(weave.clone.join("local.env"), "TOKEN=only-here\n").unwrap();
    let installed = weave.clone.join("node_modules/left-pad/lib");
    std::fs::create_dir_all(&installed).unwrap();
    std::fs::write(installed.join("index.js"), "module.exports = 1;\n").unwrap();
    std::fs::write(installed.join("package.json"), "{}\n").unwrap();
    assert_eq!(
        common::git_in(&weave.clone, &["status", "--porcelain"]),
        "",
        "fixture: plain status reads clean"
    );

    let out = assert_refused_and_untouched(&weave, "it holds ignored files", "local.env");
    assert_eq!(
        listed_under(&out, "it holds ignored files"),
        vec!["local.env", "node_modules/"],
        "ignored files are listed under their own heading, an ignored directory as \
         one line:\n{out}"
    );
    assert!(
        listed_under(&out, "it holds uncommitted or untracked files").is_empty(),
        "nothing ignored is listed with the uncommitted or untracked files:\n{out}"
    );
    let heading = out
        .lines()
        .find(|l| l.contains("it holds ignored files"))
        .unwrap();
    let [preview, removal] = named_commands(heading)[..] else {
        panic!("the ignored files' heading must name the preview and the removal: {heading}");
    };

    let previewed = run_named(preview);
    for listed in ["local.env", "node_modules/"] {
        assert!(
            previewed.contains(&format!("Would remove {listed}")),
            "`{preview}` must preview every ignored entry the refusal listed, \
             `{listed}` included:\n{previewed}"
        );
    }
    run_named(removal);

    let (_, out) = doctor_fix(&weave);
    assert!(
        out.contains(&format!(
            "[fixed] core: replaced the full clone of {MEMBER} in workweave {PROJECT}--{SEAT}"
        )),
        "once `{removal}` has run, the repair it was named for must go through:\n{out}"
    );
    assert!(weave.clone.join(".git").is_file(), "now a linked worktree");
    assert_eq!(standalone_findings(&weave.seat), 0);
}

/// The `git …` commands a reason line names in backticks.
fn named_commands(line: &str) -> Vec<&str> {
    line.split('`')
        .skip(1)
        .step_by(2)
        .filter(|span| span.starts_with("git "))
        .collect()
}

/// Run a command an operator was told to run, as written, and return its
/// stdout.
fn run_named(command: &str) -> String {
    let mut words = command.split_whitespace();
    assert_eq!(words.next(), Some("git"), "{command}");
    let out = common::git().args(words).output().unwrap();
    assert!(
        out.status.success(),
        "`{command}` failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn lists_ignored_files_apart_from_untracked_ones_and_names_their_removal() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    std::fs::write(weave.clone.join(".git/info/exclude"), "*.env\n").unwrap();
    std::fs::write(weave.clone.join("local.env"), "TOKEN=only-here\n").unwrap();
    std::fs::write(weave.clone.join("notes.txt"), "scratch\n").unwrap();

    let (code, out) = doctor_fix(&weave);
    assert_eq!(code, Some(1), "{out}");
    assert_eq!(
        listed_under(&out, "it holds uncommitted or untracked files"),
        vec!["notes.txt"],
        "{out}"
    );
    assert_eq!(
        listed_under(&out, "it holds ignored files"),
        vec!["local.env"],
        "{out}"
    );
    let heading = out
        .lines()
        .find(|l| l.contains("it holds ignored files"))
        .unwrap();
    assert!(
        heading.contains("widget clean -X -d -n`") && heading.contains("widget clean -X -d -f`"),
        "the ignored files' heading must name the preview and the removal: {heading}"
    );
    assert_eq!(
        std::fs::read_to_string(weave.clone.join("local.env")).unwrap(),
        "TOKEN=only-here\n",
        "rwv names the removal and never runs it"
    );
}

#[test]
fn refuses_while_worktrees_link_into_the_clone() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    let dependent = tmp.path().join("dependent");
    common::git_in(
        &weave.clone,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "other",
            dependent.to_str().unwrap(),
        ],
    );

    assert_refused_and_untouched(&weave, "other checkouts link into its store", "dependent");
}

#[test]
fn refuses_while_something_stands_where_the_clone_would_be_moved() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    let occupant = aside(&weave);
    std::fs::create_dir_all(&occupant).unwrap();
    std::fs::write(occupant.join("kept.txt"), "left by an earlier run\n").unwrap();
    let clone_before = repo_state(&weave.clone);

    let (code, out) = doctor_fix(&weave);
    assert_eq!(code, Some(1), "{out}");
    assert!(
        out.contains(&format!(
            "clone-topology fix left {PROJECT}--{SEAT}/{MEMBER} standing"
        )),
        "{out}"
    );
    assert!(out.contains(".widget.rwv-replaced already exists"), "{out}");
    assert_eq!(
        std::fs::read_to_string(occupant.join("kept.txt")).unwrap(),
        "left by an earlier run\n",
        "the occupant is not touched"
    );
    assert!(weave.clone.join(".git").is_dir(), "still a full clone");
    assert_eq!(repo_state(&weave.clone), clone_before, "clone untouched");
}

#[test]
fn a_birth_that_refuses_moves_the_clone_back() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    let side = common::git_in(
        &weave.canonical,
        &[
            "commit-tree",
            "-p",
            &weave.pin,
            "-m",
            "side",
            &format!("{}^{{tree}}", weave.pin),
        ],
    );
    common::git_in(
        &weave.canonical,
        &[
            "update-ref",
            &format!("refs/heads/{PROJECT}--{SEAT}"),
            &side,
        ],
    );
    settle_index(&weave.clone);
    let clone_before = repo_state(&weave.clone);
    let bytes_before = tree_bytes(&weave.clone);
    for walked in [Path::new("README.md"), &Path::new(".git").join("HEAD")] {
        assert!(
            bytes_before.contains_key(walked),
            "the byte snapshot must reach {}",
            walked.display()
        );
    }

    let (code, out) = doctor_fix(&weave);
    assert_eq!(code, Some(1), "{out}");
    assert!(
        out.contains(&format!(
            "clone-topology fix left {PROJECT}--{SEAT}/{MEMBER} standing"
        )),
        "{out}"
    );
    assert!(out.contains("name exists (app--seat)"), "{out}");
    assert!(
        weave.clone.join(".git").is_dir(),
        "the clone must be back at the slot, not stranded or gone:\n{out}"
    );
    assert!(
        tree_bytes(&weave.clone) == bytes_before,
        "the clone must be byte-for-byte as it was"
    );
    assert_eq!(repo_state(&weave.clone), clone_before, "clone untouched");
    assert!(!aside(&weave).exists(), "nothing left aside");
    assert_eq!(
        common::git_in(
            &weave.canonical,
            &["rev-parse", &format!("refs/heads/{PROJECT}--{SEAT}")]
        ),
        side,
        "the moved branch is not destroyed"
    );
}

#[test]
fn refuses_while_there_is_no_canonical_clone_to_link_into() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    std::fs::remove_dir_all(&weave.canonical).unwrap();
    let clone_before = repo_state(&weave.clone);

    let (code, out) = doctor_fix(&weave);
    assert_eq!(code, Some(1), "{out}");
    assert!(
        out.contains(&format!(
            "clone-topology fix left {PROJECT}--{SEAT}/{MEMBER} standing"
        )),
        "{out}"
    );
    assert!(out.contains("there is no canonical clone at"), "{out}");
    assert!(
        out.contains(&format!(
            "`rwv update --project {PROJECT}` in the primary weave"
        )),
        "{out}"
    );
    assert!(weave.clone.join(".git").is_dir(), "still a full clone");
    assert_eq!(repo_state(&weave.clone), clone_before, "clone untouched");
    assert!(!aside(&weave).exists(), "nothing moved aside");
}

#[test]
fn refuses_while_the_clone_has_no_commit_checked_out() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    common::git_in(&weave.clone, &["symbolic-ref", "HEAD", "refs/heads/unborn"]);
    let refs_before = common::git_in(
        &weave.clone,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    );

    let (code, out) = doctor_fix(&weave);
    assert_eq!(code, Some(1), "{out}");
    assert!(
        out.contains(&format!(
            "clone-topology fix left {PROJECT}--{SEAT}/{MEMBER} standing"
        )),
        "{out}"
    );
    assert!(out.contains("its checkout stands on no commit"), "{out}");
    assert!(weave.clone.join(".git").is_dir(), "still a full clone");
    assert_eq!(
        common::git_in(
            &weave.clone,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        ),
        refs_before
    );
}

/// The refusal for `reason`, the resolution it names carried out by `resolve`,
/// then the `rwv doctor --fix` the refusal ends on, run as printed.
fn resolved_by(weave: &Weave, reason: &str, resolve: impl FnOnce(&Weave)) {
    let (code, refused) = doctor_fix(weave);
    assert_eq!(code, Some(1), "{refused}");
    assert!(refused.contains(reason), "must say `{reason}`:\n{refused}");
    let advised = common::advised_command(&refused, "rwv doctor --fix");
    assert_eq!(standalone_findings(&weave.seat), 1, "still reported");

    resolve(weave);
    let ran = common::run_advised(&advised, &weave.seat);

    assert!(
        ran.status.success(),
        "`{advised}`:\n{}",
        common::cli::describe(&ran)
    );
    assert!(weave.clone.join(".git").is_file(), "now a linked worktree");
    assert_eq!(standalone_findings(&weave.seat), 0);
}

#[test]
fn an_untracked_file_is_repaired_once_the_listed_file_is_deleted() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    std::fs::write(weave.clone.join("notes.txt"), "scratch\n").unwrap();

    resolved_by(&weave, "it holds uncommitted or untracked files", |w| {
        std::fs::remove_file(w.clone.join("notes.txt")).unwrap()
    });
}

#[test]
fn commits_the_canonical_clone_lacks_are_repaired_once_landed_there() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    std::fs::write(weave.clone.join("README.md"), "only here\n").unwrap();
    common::git_in(&weave.clone, &["commit", "--quiet", "-am", "unique"]);

    resolved_by(&weave, "hold commits no ref of the canonical clone", |w| {
        common::git_in(
            &w.canonical,
            &["fetch", "--quiet", w.clone.to_str().unwrap(), "main:landed"],
        );
    });
}

#[test]
fn a_linked_checkout_into_the_clone_is_repaired_once_removed() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    let dependent = tmp.path().join("dependent");
    common::git_in(
        &weave.clone,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "other",
            dependent.to_str().unwrap(),
        ],
    );

    resolved_by(&weave, "other checkouts link into its store", |w| {
        common::git_in(
            &w.clone,
            &["worktree", "remove", dependent.to_str().unwrap()],
        );
    });
}

#[test]
fn a_leftover_aside_directory_is_repaired_once_removed() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    std::fs::create_dir_all(aside(&weave)).unwrap();

    resolved_by(&weave, "already exists", |w| {
        std::fs::remove_dir_all(aside(w)).unwrap();
    });
}

#[test]
fn a_missing_canonical_clone_is_repaired_by_the_update_the_refusal_names_then_the_fix() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    let mirror = tmp.path().join("mirror.git");
    common::git_in(
        tmp.path(),
        &[
            "clone",
            "--quiet",
            "--bare",
            weave.canonical.to_str().unwrap(),
            mirror.to_str().unwrap(),
        ],
    );
    std::fs::remove_dir_all(&weave.canonical).unwrap();
    let remote_moved_to_the_mirror = [
        ("GIT_CONFIG_COUNT".to_owned(), "1".to_owned()),
        (
            "GIT_CONFIG_KEY_0".to_owned(),
            format!("url.{}.insteadOf", common::file_url(&mirror)),
        ),
        (
            "GIT_CONFIG_VALUE_0".to_owned(),
            common::file_url(&weave.canonical),
        ),
    ];

    resolved_by(&weave, "there is no canonical clone at", |w| {
        let (_, refused) = doctor_fix(w);
        let update = common::advised_command(&refused, "rwv update --project");
        let ran = common::run_advised_with_env(&update, &w.primary, &remote_moved_to_the_mirror);
        assert!(
            ran.status.success(),
            "`{update}`:\n{}",
            common::cli::describe(&ran)
        );
    });
}

#[test]
fn a_clone_on_no_commit_is_repaired_once_it_is_switched_to_a_branch() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    common::git_in(&weave.clone, &["symbolic-ref", "HEAD", "refs/heads/unborn"]);

    resolved_by(&weave, "its checkout stands on no commit", |w| {
        common::git_in(&w.clone, &["switch", "--quiet", "main"]);
    });
}

#[cfg(feature = "jj-engine")]
#[test]
fn a_clone_with_a_commit_jj_made_on_no_branch_is_not_replaced() {
    use crate::common::jj_command::{colocate, commit_at, jj};
    use pollster::FutureExt as _;

    let tmp = common::tempdir().unwrap();
    let weave = weave_with_standalone_member(tmp.path());
    colocate(&weave.clone);
    jj(&weave.clone, |repo| {
        let at = commit_at(repo, weave.pin.trim());
        repo.new_commit(vec![at.id().clone()], at.tree())
            .set_description("made with jj")
            .write()
            .block_on()
            .unwrap();
    });

    let (_, said) = doctor_fix(&weave);

    assert!(
        said.contains(" on no branch (") && said.contains(": made with jj)"),
        "{said}"
    );
    assert!(weave.clone.join(".git").is_dir(), "{said}");
}
