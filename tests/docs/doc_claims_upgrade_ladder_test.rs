//! `docs/how-to/upgrade-rwv.md` walked as written: a primary weave and one
//! workweave in the shape v0.25.0 left on disk, taken through the page's
//! commands in the page's order to a clean `rwv doctor --all`, and the
//! sentences of the page whose own commands those steps do not exercise.
//!
//! The v0.25.0 shape: a `.rwv-workweave` marker of `{primary, project,
//! parent}` with no `name`; the workweave index at the project checkout's
//! `.rwv-workweave-index` holding `container`, `workweaves` and a `receipts`
//! list; member entries keyed `version` and `submodules`; `rwv.lock
//! merge=rwv-ours` with `merge.rwv-ours.driver = true`; no branch records and
//! no workspace state.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

const PROJECT: &str = "web-app";
const MEMBER: &str = "local/owner/lib";

struct Weave {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    seat: PathBuf,
    others: Vec<(String, PathBuf)>,
}

impl Weave {
    fn project(&self) -> PathBuf {
        self.root.join("projects").join(PROJECT)
    }

    fn container(&self) -> PathBuf {
        self.root.parent().unwrap().join(".workweaves")
    }
}

fn rwv(dir: &Path, args: &[&str]) -> Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn succeed(dir: &Path, args: &[&str]) -> String {
    let out = rwv(dir, args);
    assert!(
        out.status.success(),
        "rwv {args:?} in {}:\n{}",
        dir.display(),
        common::cli::describe(&out)
    );
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn said(dir: &Path, args: &[&str]) -> String {
    let out = rwv(dir, args);
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn violations(dir: &Path) -> Vec<serde_json::Value> {
    let out = rwv(dir, &["doctor", "--all", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("doctor --json: {e}\n{}", common::cli::describe(&out)));
    json["violations"].as_array().unwrap().clone()
}

fn private_dir(project: &Path) -> PathBuf {
    PathBuf::from(common::git_in(
        project,
        &["rev-parse", "--path-format=absolute", "--git-dir"],
    ))
}

fn rewrite(path: &Path, edit: impl FnOnce(&str) -> String) {
    let text = std::fs::read_to_string(path).unwrap();
    std::fs::write(path, edit(&text)).unwrap();
}

fn pre_schema(manifest: &str) -> String {
    manifest.replace("branch = ", "version = ").replace(
        "role = \"owned\"\n",
        "role = \"owned\"\nsubmodules = \"skip\"\n",
    )
}

fn earlier_release_lock_attribute(attributes: &str) -> String {
    attributes.replace("merge=rwv-lock", "merge=rwv-ours")
}

fn current_weave(others: &[(&str, &str)]) -> Weave {
    let tmp = common::tempdir().unwrap();
    let upstream = tmp.path().join("upstream/owner/lib");
    std::fs::create_dir_all(&upstream).unwrap();
    common::git_in(&upstream, &["init", "-b", "main"]);
    std::fs::write(upstream.join("README.md"), "init\n").unwrap();
    common::git_in(&upstream, &["add", "-A"]);
    common::git_in(&upstream, &["commit", "-m", "initial"]);

    let root = tmp.path().join("ws");
    let project = root.join("projects").join(PROJECT);
    common::git_in(
        tmp.path(),
        &[
            "clone",
            &common::file_url(&upstream),
            &common::under(&root, MEMBER).to_string_lossy(),
        ],
    );
    std::fs::create_dir_all(&project).unwrap();
    common::git_in(&project, &["init", "-b", "main"]);
    common::set_up_lock_driver(&project);
    std::fs::write(project.join(".gitignore"), "*.code-workspace\n").unwrap();
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories.\"{MEMBER}\"]\ntype = \"git\"\nurl = \"{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::file_url(&upstream)
        ),
    )
    .unwrap();
    std::fs::write(root.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    common::record_trunk(&project);
    common::pin_every_member(&root);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "initial"]);
    let seat_made = rwv(
        &root,
        &["workweave", "create", "--project", PROJECT, "feat"],
    );
    assert!(
        seat_made.status.success(),
        "{}",
        common::cli::describe(&seat_made)
    );
    let mut made = Vec::new();
    for (name, dir) in others {
        let dir = tmp.path().join(dir).join(format!("{PROJECT}--{name}"));
        let out = rwv(
            &root,
            &[
                "workweave",
                "create",
                "--project",
                PROJECT,
                name,
                "--dir",
                dir.to_str().unwrap(),
            ],
        );
        assert!(out.status.success(), "{}", common::cli::describe(&out));
        made.push(((*name).to_owned(), dir));
    }
    Weave {
        seat: root
            .parent()
            .unwrap()
            .join(".workweaves")
            .join(format!("{PROJECT}--feat")),
        root,
        others: made,
        _tmp: tmp,
    }
}

/// `weave` as v0.25.0 left it. `container` is what the old index recorded
/// as the directory new workweaves went in, or nothing.
fn as_v0_25_0(weave: &Weave, container: Option<&Path>) {
    let seats: Vec<(&str, &Path)> = std::iter::once(("feat", weave.seat.as_path()))
        .chain(weave.others.iter().map(|(n, d)| (n.as_str(), d.as_path())))
        .collect();
    let checkouts: Vec<PathBuf> = std::iter::once(weave.project())
        .chain(
            seats
                .iter()
                .map(|(_, dir)| dir.join("projects").join(PROJECT)),
        )
        .collect();
    for project in &checkouts {
        rewrite(&project.join("rwv.toml"), pre_schema);
        rewrite(
            &project.join(".gitattributes"),
            earlier_release_lock_attribute,
        );
        common::git_in(project, &["commit", "-qam", "as v0.25.0 left it"]);
    }
    let clone = weave.project();
    common::git_in(
        &clone,
        &["config", "--local", "merge.rwv-ours.driver", "true"],
    );
    common::git_in(
        &clone,
        &["config", "--local", "--unset", "merge.rwv-lock.driver"],
    );
    common::git_in(&clone, &["branch", "-D", common::records::BRANCH]);
    for project in &checkouts {
        let state = private_dir(project).join("rwv-workspace-state");
        if state.exists() {
            std::fs::remove_file(state).unwrap();
        }
    }

    for (_, dir) in &seats {
        std::fs::write(
            dir.join(".rwv-workweave"),
            serde_json::to_string(&serde_json::json!({
                "primary": weave.root,
                "project": PROJECT,
                "parent": weave.root,
            }))
            .unwrap(),
        )
        .unwrap();
    }
    let member = common::under(&weave.root, MEMBER);
    let tip = common::git_in(&member, &["rev-parse", "HEAD"]);
    let receipts: Vec<serde_json::Value> = seats
        .iter()
        .map(|(name, _)| {
            serde_json::json!({
                "store": member,
                "name": format!("{PROJECT}--{name}"),
                "created_at": tip,
            })
        })
        .collect();
    let mut index = serde_json::json!({
        "workweaves": seats
            .iter()
            .map(|(name, dir)| ((*name).to_owned(), serde_json::json!(dir)))
            .collect::<serde_json::Map<_, _>>(),
        "receipts": receipts,
    });
    if let Some(container) = container {
        index["container"] = serde_json::json!(container);
    }
    std::fs::remove_file(common::index_file_of(&clone)).unwrap();
    std::fs::write(
        common::old_path_index_of(&clone),
        serde_json::to_string_pretty(&index).unwrap(),
    )
    .unwrap();
}

fn weave_of_v0_25_0() -> Weave {
    let weave = current_weave(&[]);
    as_v0_25_0(&weave, Some(&weave.container()));
    weave
}

fn marker(dir: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(dir.join(".rwv-workweave")).unwrap()).unwrap()
}

/// The page's block, in its order, over the weave v0.25.0 left. Step 1
/// (finish operations with the old binary) and the lines the page marks
/// conditional (an old-format lock, a left operation, a Go weave's `go.sum`,
/// a workweave other workweaves land into) do not apply to this weave.
#[test]
fn the_documented_order_takes_a_v0_25_0_weave_to_a_clean_doctor() {
    let weave = weave_of_v0_25_0();
    let (primary, seat) = (weave.root.as_path(), weave.seat.as_path());
    assert!(marker(seat).get("name").is_none());

    let refused = rwv(seat, &["doctor"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("unmigrated marker-name"),
        "{}",
        common::cli::describe(&refused)
    );

    succeed(primary, &["doctor", "--migrate"]);
    assert_eq!(marker(seat)["name"], "feat");
    assert!(
        common::index_file_of(weave.project()).is_file(),
        "the index is rebuilt in the project clone"
    );
    assert!(!common::old_path_index_of(weave.project()).exists());
    succeed(primary, &["doctor", "--fix"]);
    let manifest = std::fs::read_to_string(weave.project().join("rwv.toml")).unwrap();
    assert!(manifest
        .lines()
        .all(|line| !line.starts_with("version = ") && !line.starts_with("submodules = ")));
    assert!(manifest.contains("recurse-submodules = false"));
    let attributes = std::fs::read_to_string(weave.project().join(".gitattributes")).unwrap();
    assert!(attributes.contains("rwv.lock merge=rwv-lock") && !attributes.contains("rwv-ours"));

    succeed(primary, &["branch", "set-mode", "main", "declared"]);
    succeed(primary, &["branch", "set-history", "linear"]);
    succeed(primary, &["update"]);
    succeed(primary, &["materialize"]);
    let named: Vec<String> = violations(primary)
        .into_iter()
        .filter(|v| v["kind"] == "unmigrated-workweave")
        .map(|v| v.to_string())
        .collect();
    assert_eq!(
        named.len(),
        1,
        "the primary's doctor names the workweave still to migrate: {named:#?}"
    );

    let seat_arg = seat.to_str().unwrap();
    succeed(primary, &["-C", seat_arg, "doctor", "--fix"]);
    succeed(
        primary,
        &[
            "-C", seat_arg, "branch", "set-mode", "feature", "--target", "main",
        ],
    );
    succeed(primary, &["-C", seat_arg, "update"]);
    succeed(primary, &["-C", seat_arg, "materialize"]);

    succeed(primary, &["doctor", "--fix"]);
    let left = violations(primary);
    assert!(left.is_empty(), "doctor --all left: {left:#?}");
    succeed(primary, &["doctor", "--all"]);
    succeed(seat, &["doctor"]);
}

fn text_of(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn advised_lines(text: &str, needle: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| line.starts_with("rwv -C") && line.contains(needle))
        .map(str::to_owned)
        .collect()
}

/// Step 8: with no container recorded, the rebuild prints a line for each
/// directory the existing workweaves stand in beside the default one, and a
/// printed line, run as printed, sends the next workweave there.
#[test]
fn step_8_prints_a_basedir_line_for_each_other_directory_and_each_clears() {
    let weave = current_weave(&[("one", "seats-one"), ("two", "seats-two")]);
    as_v0_25_0(&weave, None);
    let primary = weave.root.as_path();

    let out = rwv(primary, &["doctor", "--migrate"]);
    let text = text_of(&out);
    let lines = advised_lines(&text, "set-default-create-basedir");
    let [(_, one), (_, two)] = [&weave.others[0], &weave.others[1]];
    let spelled = |dir: &Path| {
        repoweave::path_spelling::command_word(
            &repoweave::path_spelling::resolve(dir.parent().unwrap()).unwrap(),
        )
    };
    assert_eq!(lines.len(), 2, "{text}");
    for dir in [one, two] {
        assert!(
            lines.iter().any(|line| line.contains(&spelled(dir))),
            "no line for {}:\n{text}",
            dir.display()
        );
    }

    let chosen = lines
        .iter()
        .find(|line| line.contains(&spelled(two)))
        .unwrap();
    let ran = common::run_advised(chosen, primary);
    assert!(ran.status.success(), "{}", common::cli::describe(&ran));
    succeed(primary, &["doctor", "--fix"]);
    succeed(primary, &["branch", "set-mode", "main", "declared"]);
    succeed(
        primary,
        &["workweave", "create", "--project", PROJECT, "fresh"],
    );
    assert!(
        two.parent()
            .unwrap()
            .join(format!("{PROJECT}--fresh"))
            .is_dir(),
        "the recorded directory is where the next workweave is made"
    );
    let again = said(primary, &["doctor", "--migrate"]);
    assert!(
        advised_lines(&again, "set-default-create-basedir").is_empty(),
        "the rebuild is done and prints no line again:\n{again}"
    );
}

/// Step 8: an old index file committed to the project repo is removed from
/// the working tree and its deletion is left uncommitted.
#[test]
fn step_8_leaves_the_deletion_of_a_committed_old_index_for_the_operator() {
    let weave = weave_of_v0_25_0();
    let clone = weave.project();
    let old = common::old_path_index_of(&clone);
    common::git_in(&clone, &["add", "-f", ".rwv-workweave-index"]);
    common::git_in(&clone, &["commit", "-qm", "an index committed by hand"]);
    let held = common::git_in(&clone, &["rev-parse", "HEAD:.rwv-workweave-index"]);

    succeed(&weave.root, &["doctor", "--migrate"]);

    assert!(!old.exists());
    assert_eq!(
        common::git_in(&clone, &["diff", "--name-only"]),
        ".rwv-workweave-index",
        "the deletion is in the working tree, uncommitted"
    );
    assert_eq!(
        common::git_in(&clone, &["diff", "--cached", "--name-only"]),
        ""
    );
    assert_eq!(
        common::git_in(&clone, &["rev-parse", "HEAD:.rwv-workweave-index"]),
        held,
        "the committed file is still in HEAD"
    );
    common::git_in(
        &clone,
        &[
            "commit",
            "-qm",
            "drop the old index",
            "--",
            ".rwv-workweave-index",
        ],
    );
    assert_eq!(
        common::git_in(
            &clone,
            &["status", "--porcelain", "--", ".rwv-workweave-index"]
        ),
        ""
    );
}

/// Step 3: while a merge, rebase or cherry-pick is in progress in the project
/// repo, `rwv doctor --fix` declines and changes nothing there; once the
/// operation is ended the same command rewrites the keys.
#[test]
fn step_3_declines_while_a_merge_rebase_or_cherry_pick_is_in_progress() {
    type Begin = fn(&Path);
    type End = fn(&Path);
    let operations: [(&str, Begin, End); 3] = [
        (
            "merge",
            |dir| {
                git_stopped(dir, &["merge", "side"]);
            },
            |dir| {
                common::git_in(dir, &["merge", "--abort"]);
            },
        ),
        (
            "cherry-pick",
            |dir| {
                git_stopped(dir, &["cherry-pick", "side"]);
            },
            |dir| {
                common::git_in(dir, &["cherry-pick", "--abort"]);
            },
        ),
        (
            "rebase",
            |dir| {
                common::git_in(dir, &["checkout", "-q", "side"]);
                git_stopped(dir, &["rebase", "main"]);
            },
            |dir| {
                common::git_in(dir, &["rebase", "--abort"]);
                common::git_in(dir, &["checkout", "-q", "main"]);
            },
        ),
    ];
    for (name, begin, end) in operations {
        let weave = weave_of_v0_25_0();
        succeed(&weave.root, &["doctor", "--migrate"]);
        let clone = weave.project();
        std::fs::write(clone.join("notes.txt"), "base\n").unwrap();
        common::git_in(&clone, &["add", "notes.txt"]);
        common::git_in(&clone, &["commit", "-qm", "notes"]);
        common::git_in(&clone, &["branch", "side"]);
        std::fs::write(clone.join("notes.txt"), "main\n").unwrap();
        common::git_in(&clone, &["commit", "-qam", "main's notes"]);
        common::git_in(&clone, &["checkout", "-q", "side"]);
        std::fs::write(clone.join("notes.txt"), "side\n").unwrap();
        common::git_in(&clone, &["commit", "-qam", "side's notes"]);
        common::git_in(&clone, &["checkout", "-q", "main"]);

        begin(&clone);
        common::git_in(&clone, &["checkout", "HEAD", "--", "notes.txt"]);
        assert_eq!(
            common::git_in(&clone, &["diff", "--cached", "--name-only"]),
            "",
            "{name}: nothing is staged, so only the operation can make it decline"
        );
        let manifest = std::fs::read(clone.join("rwv.toml")).unwrap();
        let attributes = std::fs::read(clone.join(".gitattributes")).unwrap();
        let head = common::git_in(&clone, &["rev-parse", "HEAD"]);
        let status = project_status(&clone);

        let out = rwv(&weave.root, &["doctor", "--fix"]);
        assert!(
            !out.status.success(),
            "{name}: {}",
            common::cli::describe(&out)
        );
        assert!(
            text_of(&out).contains("rwv.toml not rewritten"),
            "{name}: {}",
            common::cli::describe(&out)
        );
        assert_eq!(
            std::fs::read(clone.join("rwv.toml")).unwrap(),
            manifest,
            "{name}"
        );
        assert_eq!(
            std::fs::read(clone.join(".gitattributes")).unwrap(),
            attributes,
            "{name}"
        );
        assert_eq!(
            common::git_in(&clone, &["rev-parse", "HEAD"]),
            head,
            "{name}"
        );
        assert_eq!(project_status(&clone), status, "{name}");

        end(&clone);
        succeed(&weave.root, &["doctor", "--fix"]);
        let rewritten = std::fs::read_to_string(clone.join("rwv.toml")).unwrap();
        assert!(rewritten.contains("branch = "), "{name}: {rewritten}");
    }
}

fn project_status(clone: &Path) -> String {
    common::git_in(
        clone,
        &["status", "--porcelain", "--", ".", ":!.rwv-workweave-index"],
    )
}

fn git_stopped(dir: &Path, args: &[&str]) {
    let out = common::git().args(args).current_dir(dir).output().unwrap();
    assert!(
        !out.status.success(),
        "git {args:?} was meant to stop on a conflict:\n{}",
        text_of(&out)
    );
}

/// Step 4: a lock that does not parse is reported as such, `rwv lock` writes
/// a file that parses and pins no member, and `rwv member pin <repo> HEAD`
/// gives the member its pin back.
#[test]
fn step_4_rwv_lock_alone_pins_nothing_and_member_pin_restores_it() {
    let weave = current_weave(&[]);
    let primary = weave.root.as_path();
    let lock = weave.project().join("rwv.lock");
    let pinned = |dir: &Path| -> usize {
        let text = std::fs::read_to_string(dir.join("rwv.lock")).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("rwv.lock does not parse ({e}):\n{text}"));
        json["repositories"]
            .as_object()
            .map(|pins| {
                pins.values()
                    .filter(|pin| pin.get("version").is_some())
                    .count()
            })
            .unwrap_or(0)
    };
    assert_eq!(pinned(&weave.project()), 1, "the fixture starts pinned");

    // raw lock bytes: a lock in a format the builder no longer writes.
    std::fs::write(&lock, "repos:\n  local/owner/lib: deadbeef\n").unwrap();
    common::git_in(
        weave.project(),
        &["commit", "-qam", "a lock in an earlier format"],
    );
    let findings = common::doctor_findings(primary);
    assert!(
        findings
            .iter()
            .any(|f| f.contains("unparseable-project") && f.contains("malformed")),
        "{findings:?}"
    );

    succeed(primary, &["lock"]);
    assert_eq!(
        pinned(&weave.project()),
        0,
        "rwv lock writes a fresh file that pins no member"
    );
    let bare = common::doctor_findings(primary);
    assert!(
        !bare.is_empty(),
        "a workspace with no pins is not clean: {bare:?}"
    );

    succeed(primary, &["member", "pin", MEMBER, "HEAD"]);
    assert_eq!(pinned(&weave.project()), 1);
    let left = violations(primary);
    assert!(left.is_empty(), "{left:#?}");
}

/// Step 4's last line: `rwv member pin` without `--commit` leaves the rewritten
/// `rwv.lock` uncommitted, which the next landing into the workspace refuses;
/// with `--commit` it is committed and the landing goes on.
#[test]
fn step_4_member_pin_without_commit_leaves_a_lock_the_next_landing_refuses() {
    let weave = current_weave(&[]);
    let primary = weave.root.as_path();
    let primary_lib = common::under(primary, MEMBER);
    std::fs::write(primary_lib.join("next.txt"), "next\n").unwrap();
    common::git_in(&primary_lib, &["add", "next.txt"]);
    common::commit_staged(&primary_lib, "next");
    succeed(primary, &["member", "pin", MEMBER, "HEAD"]);
    assert_eq!(
        common::git_in(weave.project(), &["status", "--porcelain"]),
        "M rwv.lock"
    );
    let seat_lib = common::under(&weave.seat, MEMBER);
    std::fs::write(seat_lib.join("feature.txt"), "feature\n").unwrap();
    common::git_in(&seat_lib, &["add", "feature.txt"]);
    common::commit_staged(&seat_lib, "feature");
    let refused_on_the_lock = |out: &Output| {
        String::from_utf8_lossy(&out.stderr).contains(&format!(
            "projects/{PROJECT} in {}: edits dirty\n    rwv.lock\n",
            primary.display()
        ))
    };
    let out = rwv(&weave.seat, &["land"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        common::cli::describe(&out)
    );
    assert!(refused_on_the_lock(&out), "{}", common::cli::describe(&out));

    succeed(primary, &["member", "pin", MEMBER, "HEAD", "--commit"]);
    assert_eq!(
        common::git_in(weave.project(), &["status", "--porcelain"]),
        ""
    );
    let out = rwv(&weave.seat, &["land"]);
    assert!(
        !refused_on_the_lock(&out),
        "{}",
        common::cli::describe(&out)
    );
}

/// A checkout v0.26 left set back: HEAD detached at the tip its files hold,
/// with the reflog subject that release read the set-back from, the branch
/// moved on and an edit standing. This release reads it as a checkout on no
/// branch whose edit is a plain edit, and names no set-back.
#[test]
fn a_checkout_v0_26_left_set_back_reads_as_on_no_branch_with_plain_edits() {
    let weave = current_weave(&[]);
    let primary = weave.root.as_path();
    let lib = common::under(primary, MEMBER);
    let held = common::git_in(&lib, &["rev-parse", "HEAD"]);
    let tree = common::git_in(&lib, &["rev-parse", "HEAD^{tree}"]);
    let moved = common::git_in(
        &lib,
        &[
            "commit-tree",
            tree.trim(),
            "-p",
            held.trim(),
            "-m",
            "the branch moves on",
        ],
    );
    common::git_in(&lib, &["update-ref", "refs/heads/main", moved.trim()]);
    common::git_in(
        &lib,
        &[
            "update-ref",
            "--no-deref",
            "-m",
            "rwv: set back to the tip its files hold, from main",
            "HEAD",
            held.trim(),
        ],
    );
    std::fs::write(lib.join("README.md"), "an edit\n").unwrap();
    let status = succeed(primary, &["status"]);
    let row = status
        .lines()
        .find(|line| line.starts_with(MEMBER))
        .unwrap_or_else(|| panic!("{status}"));
    assert_eq!(row.split_whitespace().nth(1), Some("-"), "{status}");
    assert!(row.contains("[edits: 1 changed]"), "{status}");
    assert!(
        status.contains(&format!("{MEMBER}: alignment detached")),
        "{status}"
    );
    let doctor = said(primary, &["doctor"]);
    for text in [&status, &doctor] {
        assert!(!text.contains("set back"), "{text}");
        assert!(!text.contains("set-back"), "{text}");
    }
}

/// Step 4 run in order over a committed lock in an earlier format: a landing
/// before the step refuses naming the lock that does not parse, and once
/// `rwv lock` and `rwv member pin <repo> HEAD --commit` have run, the lock the
/// landing reads parses and the landing refuses nothing over it.
#[test]
fn step_4_run_in_order_leaves_a_committed_lock_a_landing_reads() {
    let weave = current_weave(&[]);
    let primary = weave.root.as_path();
    // raw lock bytes: a lock in a format the builder no longer writes.
    std::fs::write(
        weave.project().join("rwv.lock"),
        "repos:\n  local/owner/lib: deadbeef\n",
    )
    .unwrap();
    common::git_in(
        weave.project(),
        &["commit", "-qam", "a lock in an earlier format"],
    );
    let seat_lib = common::under(&weave.seat, MEMBER);
    std::fs::write(seat_lib.join("feature.txt"), "feature\n").unwrap();
    common::git_in(&seat_lib, &["add", "feature.txt"]);
    common::commit_staged(&seat_lib, "feature");

    let out = rwv(&weave.seat, &["land"]);
    let stderr = common::cli::refused(
        &out,
        repoweave::diagnosis::State::UnparseableProjectMalformed,
    );
    assert!(stderr.contains("rwv.lock at commit"), "{stderr}");
    assert!(stderr.contains("does not parse"), "{stderr}");

    succeed(primary, &["lock"]);
    succeed(primary, &["member", "pin", MEMBER, "HEAD", "--commit"]);
    assert_eq!(
        common::git_in(weave.project(), &["status", "--porcelain"]),
        ""
    );
    let out = rwv(&weave.seat, &["land"]);
    let said = common::cli::describe(&out);
    assert!(!said.contains("unparseable-project"), "{said}");
    assert!(!said.contains("failed to parse"), "{said}");
}

/// The generated-file record v0.26 wrote: one entry per file, keyed by name at
/// the top level.
const LEDGER_OF_V0_26: &str = r#"{
  "Cargo.lock": {
    "digest": "sha256:67b018c6d9bae768c02f33bc53a399234abceff4e7d70cc1479edc96ce0a0c92",
    "inputs": {
      "projects/web-app/rwv.toml": "sha256:ba5e1eb4821ef1e762535360f60374fee7ed109b64efcb3cfa5945ac4fbb0067"
    }
  }
}
"#;

/// Step 11: the record v0.26 left in the primary's project directory and in a
/// workweave's is reported by `rwv doctor` naming `rwv materialize`, outlives
/// `rwv update`, and is gone from each once `rwv materialize` runs there.
#[test]
fn step_11_materialize_in_each_seat_rebuilds_the_record_v0_26_left() {
    let weave = current_weave(&[]);
    let seats = [weave.root.clone(), weave.seat.clone()];
    for seat in &seats {
        std::fs::write(
            seat.join("projects")
                .join(PROJECT)
                .join(".rwv-owned-digests"),
            LEDGER_OF_V0_26,
        )
        .unwrap();
    }
    let reported = |seat: &Path| said(seat, &["doctor"]).contains("unreadable-owned-state");
    for seat in &seats {
        let doctor = said(seat, &["doctor"]);
        assert!(
            doctor.contains("unreadable-owned-state") && doctor.contains("`rwv materialize`"),
            "{doctor}"
        );
        succeed(seat, &["update"]);
        assert!(reported(seat), "rwv update leaves the record unread");
    }
    for seat in &seats {
        succeed(seat, &["materialize"]);
    }
    for seat in &seats {
        let doctor = said(seat, &["doctor"]);
        assert!(!doctor.contains("unreadable-owned-state"), "{doctor}");
    }
}

/// Step 11 in a workweave: the record its own project directory holds is the
/// one its `rwv doctor` reports and its `rwv materialize` rebuilds, whatever
/// the primary's holds.
#[test]
fn step_11_a_workweaves_doctor_reports_its_own_record() {
    let weave = current_weave(&[]);
    let record = weave
        .seat
        .join("projects")
        .join(PROJECT)
        .join(".rwv-owned-digests");
    std::fs::write(&record, LEDGER_OF_V0_26).unwrap();
    let doctor = said(&weave.seat, &["doctor"]);
    assert!(
        doctor.contains("unreadable-owned-state")
            && doctor.contains(
                &Path::new(&format!("{PROJECT}--feat"))
                    .join("projects")
                    .join(PROJECT)
                    .join(".rwv-owned-digests")
                    .display()
                    .to_string()
            ),
        "{doctor}"
    );
    let primary = said(&weave.root, &["doctor"]);
    assert!(!primary.contains("unreadable-owned-state"), "{primary}");
    succeed(&weave.seat, &["materialize"]);
    let doctor = said(&weave.seat, &["doctor"]);
    assert!(!doctor.contains("unreadable-owned-state"), "{doctor}");
}

/// Step 11's refusal: over the record v0.26 left, a verb that decides from it
/// refuses naming `rwv materialize`, as does `rwv doctor` with an error, and
/// once `rwv materialize` has rebuilt the record each runs.
#[test]
fn step_11_verbs_that_read_the_record_refuse_until_materialize_rebuilds_it() {
    let weave = current_weave(&[]);
    let primary = weave.root.as_path();
    let upstream = weave.root.parent().unwrap().join("upstream/owner/other");
    std::fs::create_dir_all(&upstream).unwrap();
    common::git_in(&upstream, &["init", "-b", "main"]);
    std::fs::write(upstream.join("README.md"), "other\n").unwrap();
    common::git_in(&upstream, &["add", "-A"]);
    common::git_in(&upstream, &["commit", "-m", "initial"]);
    let url = common::file_url(&upstream);
    std::fs::write(weave.project().join(".rwv-owned-digests"), LEDGER_OF_V0_26).unwrap();

    let refusing: [&[&str]; 2] = [
        &["member", "add", &url, "--role", "owned"],
        &["workweave", "create", "--project", PROJECT, "later"],
    ];
    for args in refusing {
        let stderr = common::cli::refused(
            &rwv(primary, args),
            repoweave::refusal::RefusalKind::UnreadableOwnedState,
        );
        assert!(stderr.contains("`rwv materialize` rebuilds it"), "{stderr}");
    }
    let doctor = rwv(primary, &["doctor"]);
    let reported = common::cli::describe(&doctor);
    assert!(!doctor.status.success(), "{reported}");
    assert!(
        reported.contains("[error: unreadable-owned-state]")
            && reported.contains("`rwv materialize`"),
        "{reported}"
    );

    let rebuilt = succeed(primary, &["materialize"]);
    assert!(rebuilt.contains("[reset]"), "{rebuilt}");
    for args in refusing {
        succeed(primary, args);
    }
    succeed(primary, &["doctor"]);
}
