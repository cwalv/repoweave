//! `rwv doctor --migrate`: where it runs, what it refuses, what `--fix` and
//! plain `rwv doctor` do about what it migrates, and the floor.

use std::path::{Path, PathBuf};

use crate::common;
use common::rwv;
use repoweave::refusal::RefusalKind;

fn init_repo_with_commit(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "--initial-branch=main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    std::fs::write(path.join("README"), "init").unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
}

/// A primary weave with two projects, each holding one member.
fn two_project_weave(tmp: &Path) -> PathBuf {
    let ws = tmp.join("ws");
    for project in ["web-app", "docs-site"] {
        let repo_path = ws.join("github/org").join(project);
        init_repo_with_commit(&repo_path);
        let project_dir = ws.join("projects").join(project);
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(
            project_dir.join("rwv.toml"),
            format!(
                "history = \"linear\"\n[repositories.\"github/org/{project}\"]\ntype = \"git\"\n\
                 url = \"file://{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
                common::url_path(&repo_path)
            ),
        )
        .unwrap();
        common::make_project_repo(&project_dir);
    }
    ws
}

fn doctor(dir: &Path, args: &[&str]) -> std::process::Output {
    rwv()
        .arg("doctor")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn unmigrated_kinds(ws: &Path) -> Vec<String> {
    let out = doctor(ws, &["--json", "--all"]);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("doctor --json: {e}\n{}", common::cli::describe(&out)));
    doc["violations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|v| v["kind"] == "unmigrated")
        .map(|v| v["sub_kind"].as_str().unwrap().to_owned())
        .collect()
}

fn every_file(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file() {
                files.push((path.clone(), std::fs::read(&path).unwrap()));
            }
        }
    }
    files.sort();
    files
}

fn every_ref(repos: &[PathBuf]) -> Vec<String> {
    repos
        .iter()
        .map(|repo| common::git_in(repo, &["for-each-ref"]))
        .collect()
}

/// The refusals of `--migrate` with another flag, each its own invocation.
#[test]
fn migrate_refuses_every_other_flag_and_writes_nothing() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    let dirs = common::earlier_release_weave(&ws, tmp.path(), "web-app", &["ww", "far", "nest"]);
    let before = every_file(tmp.path());

    let others: &[&[&str]] = &[
        &["--all"],
        &["--project", "web-app"],
        &["--fix"],
        &["--json"],
        &["--locked"],
        &["--kind", "unmigrated"],
        &["--fix", "--abandon-lost-pins", "/nowhere"],
        &["--abandon-lost-pins", "/nowhere"],
        &["--release-unreadable-claims", "/nowhere"],
        &["--release-unreadable-claims-on", "main"],
        &["--release-unreachable-claims", "/nowhere"],
        &["--forget-gone-workspace", "/nowhere"],
        &["--merge-edited-drift", "/nowhere"],
        &["--set-aside-edited-drift", "/nowhere"],
        &["--take-files-as-edits", "/nowhere"],
        &["--abandon-interrupted"],
        &["--drop-unknown-keys"],
        &["--drop-unrecognized-refs"],
    ];
    for other in others {
        let out = doctor(&ws, &[&["--migrate"], *other].concat());
        assert!(
            !out.status.success(),
            "`--migrate {}` must refuse:\n{}",
            other.join(" "),
            common::cli::describe(&out)
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("--migrate"),
            "`--migrate {}` must say which flag it refuses beside:\n{}",
            other.join(" "),
            common::cli::describe(&out)
        );
        assert_eq!(
            every_file(tmp.path()),
            before,
            "`{}` wrote",
            other.join(" ")
        );
    }

    let out = rwv()
        .args(["-w", "web-app--ww", "doctor", "--migrate"])
        .current_dir(&ws)
        .output()
        .unwrap();
    common::cli::refused(&out, RefusalKind::InapplicableFlag);
    assert_eq!(every_file(tmp.path()), before, "`-w` wrote");
    assert!(dirs.iter().all(|dir| dir.join(".rwv-workweave").exists()));
}

/// Plain `rwv doctor` reports each place a migration finds in the projects it
/// reads, `--all` those of the weave, and `--fix` migrates none of it.
#[test]
fn doctor_reports_what_migrate_migrates_and_fix_leaves_it() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    let dirs = common::earlier_release_weave(&ws, tmp.path(), "web-app", &["ww", "far", "nest"]);

    let mut kinds = unmigrated_kinds(&ws);
    kinds.sort();
    kinds.dedup();
    assert_eq!(kinds, ["index-path", "marker-name"]);
    let reported_in = |project: &str| {
        let scoped = doctor(&ws, &["--json", "--project", project]);
        let doc: serde_json::Value = serde_json::from_slice(&scoped.stdout).unwrap();
        doc["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["kind"] == "unmigrated")
    };
    assert!(reported_in("web-app"), "reported for the project in scope");
    assert!(
        !reported_in("docs-site"),
        "state of a project out of scope is read only under `--all`"
    );

    let before = every_file(tmp.path());
    let fixed = doctor(&ws, &["--fix"]);
    assert!(
        !String::from_utf8_lossy(&fixed.stdout).contains("[fixed] core: migrated"),
        "{}",
        common::cli::describe(&fixed)
    );
    for dir in &dirs {
        let held: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join(".rwv-workweave")).unwrap())
                .unwrap();
        assert!(held.get("name").is_none(), "--fix named {}", dir.display());
    }
    assert!(ws.join("projects/web-app/.rwv-workweave-index").exists());
    assert_eq!(
        every_file(tmp.path())
            .into_iter()
            .filter(|(path, _)| path.ends_with(".rwv-workweave")
                || path.ends_with(".rwv-workweave-index"))
            .collect::<Vec<_>>(),
        before
            .into_iter()
            .filter(|(path, _)| path.ends_with(".rwv-workweave")
                || path.ends_with(".rwv-workweave-index"))
            .collect::<Vec<_>>()
    );

    let out = rwv()
        .args(["workweave", "create", "again", "--project", "web-app"])
        .current_dir(&ws)
        .output()
        .unwrap();
    common::cli::refused(&out, RefusalKind::Unmigrated);

    let out = doctor(&ws, &["--migrate"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(
        unmigrated_kinds(&ws).is_empty(),
        "nothing is left to migrate after a run"
    );
}

/// A weave holding a name the floor has passed refuses, listing the bridge,
/// and every file and ref stands exactly as it was.
#[test]
fn a_below_floor_name_refuses_and_writes_nothing() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    common::earlier_release_weave(&ws, tmp.path(), "web-app", &["ww", "far", "nest"]);
    let manifest = ws.join("projects/docs-site/rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, format!("{text}\n[lock]\nmode = \"tag\"\n")).unwrap();

    let repos = [
        ws.join("projects/web-app"),
        ws.join("projects/docs-site"),
        ws.join("github/org/web-app"),
    ];
    let files = every_file(tmp.path());
    let refs = every_ref(&repos);

    let out = doctor(&ws, &["--migrate"]);
    let refusal = common::cli::refused(&out, RefusalKind::Unmigrated);
    assert!(refusal.contains("unmigrated below-floor"), "{refusal}");
    assert!(refusal.contains(&native("docs-site/rwv.toml")), "{refusal}");
    assert!(refusal.contains("install rwv 0.27.2"), "{refusal}");

    assert_eq!(
        every_file(tmp.path()),
        files,
        "a floor refusal writes nothing"
    );
    assert_eq!(every_ref(&repos), refs);

    let kinds = unmigrated_kinds(&ws);
    assert!(kinds.contains(&"below-floor".to_owned()), "{kinds:?}");
}

#[test]
fn a_pre_flat_branch_refuses_below_the_floor_and_writes_nothing() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    common::cli::succeed(
        &[
            "workweave",
            "create",
            "ww",
            "--project",
            "web-app",
            "--detach",
            "HEAD",
        ],
        &ws,
    );
    let member = ws.join("github/org/web-app");
    common::git_in(&member, &["branch", "web-app--ww/x"]);
    let repos = [
        ws.join("projects/web-app"),
        ws.join("projects/docs-site"),
        member,
    ];
    let files = every_file(tmp.path());
    let refs = every_ref(&repos);

    let out = doctor(&ws, &["--migrate"]);
    let refusal = common::cli::refused(&out, RefusalKind::Unmigrated);
    assert!(refusal.contains("unmigrated below-floor"), "{refusal}");
    assert!(
        refusal.contains("`<project>--<name>/<segment>`"),
        "{refusal}"
    );
    assert!(refusal.contains("install rwv 0.25.0"), "{refusal}");
    assert!(refusal.contains("rwv doctor --fix --all"), "{refusal}");
    assert!(
        refusal.contains("(branch `web-app--ww/x` of project `web-app`)")
            && refusal.contains(&native("github/org/web-app")),
        "the place names the store, the branch and the project: {refusal}"
    );

    assert_eq!(every_file(tmp.path()), files);
    assert_eq!(every_ref(&repos), refs);
    assert!(unmigrated_kinds(&ws).contains(&"below-floor".to_owned()));
}

/// Places that need different bridges list each bridge once, the oldest
/// release first.
#[test]
fn two_bridges_are_listed_oldest_first() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    let manifest = ws.join("projects/docs-site/rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, format!("{text}\n[lock]\nmode = \"tag\"\n")).unwrap();
    common::cli::succeed(
        &[
            "workweave",
            "create",
            "ww",
            "--project",
            "web-app",
            "--detach",
            "HEAD",
        ],
        &ws,
    );
    common::git_in(ws.join("github/org/web-app"), &["branch", "web-app--ww/x"]);

    let out = doctor(&ws, &["--migrate"]);
    let refusal = common::cli::refused(&out, RefusalKind::Unmigrated);
    let at = |release: &str| {
        let line = format!("install rwv {release} and run");
        assert_eq!(refusal.matches(&line).count(), 1, "{refusal}");
        refusal.find(&line).unwrap()
    };
    assert!(at("0.25.0") < at("0.27.2"), "{refusal}");
}

/// The floor sees a pre-flat branch in a weave still in the shape the bridge
/// release left: index at its old path and the member keys it wrote.
#[test]
fn a_pre_flat_branch_in_an_earlier_release_weave_refuses_before_any_arm_writes() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    common::earlier_release_weave(&ws, tmp.path(), "web-app", &["ww", "far", "nest"]);
    let manifest = ws.join("projects/web-app/rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, text.replace("branch = ", "version = ")).unwrap();
    let project = ws.join("projects/web-app");
    common::git_in(&project, &["config", "user.email", "test@test.com"]);
    common::git_in(&project, &["config", "user.name", "Test"]);
    common::git_in(&project, &["commit", "-qam", "0.25.0 keys"]);
    let member = ws.join("github/org/web-app");
    common::git_in(
        &member,
        &["branch", "-m", "web-app--ww", "web-app--ww/main"],
    );
    let repos = [
        ws.join("projects/web-app"),
        ws.join("projects/docs-site"),
        member.clone(),
    ];
    let files = every_file(tmp.path());
    let refs = every_ref(&repos);

    let out = doctor(&ws, &["--migrate"]);
    let refusal = common::cli::refused(&out, RefusalKind::Unmigrated);
    assert!(refusal.contains("install rwv 0.25.0"), "{refusal}");
    assert!(
        refusal.contains("(branch `web-app--ww/main` of project `web-app`)"),
        "{refusal}"
    );
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("[migrated]"),
        "{}",
        common::cli::describe(&out)
    );
    assert_eq!(
        every_file(tmp.path()),
        files,
        "a floor refusal writes nothing"
    );
    assert_eq!(every_ref(&repos), refs);

    common::git_in(
        &member,
        &["branch", "-m", "web-app--ww/main", "web-app--ww"],
    );
    let out = doctor(&ws, &["--migrate"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(unmigrated_kinds(&ws).is_empty());
}

/// The bridge lines `text` prints for the ledger's `[lock]` table: each
/// `rwv -C <dir> doctor --fix`, with `<dir>` returned.
fn bridge_dirs(text: &str) -> Vec<PathBuf> {
    bridge_dirs_of(text, " doctor --fix")
}

/// The bridge lines `text` prints that end in `verb`: each
/// `rwv -C <dir>{verb}`, with `<dir>` returned.
fn bridge_dirs_of(text: &str, verb: &str) -> Vec<PathBuf> {
    let lines: Vec<&str> = text
        .split(['\n', '`'])
        .map(str::trim)
        .filter(|line| line.starts_with("rwv -C ") && line.ends_with(verb))
        .collect();
    assert!(!lines.is_empty(), "no bridge line in:\n{text}");
    for line in &lines {
        assert!(!line.contains('<'), "a placeholder is printed: {line}");
    }
    lines
        .iter()
        .map(|line| PathBuf::from(line.split_whitespace().nth(2).unwrap()))
        .collect()
}

/// Asserts `out` refused naming each unmigrated place under the verb that
/// ran, `rwv <verb>: `, and under no other.
fn assert_headed_by(out: &std::process::Output, verb: &str) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let places: Vec<&str> = stderr
        .lines()
        .map(|line| line.trim_start().trim_start_matches("Error: "))
        .filter(|line| line.contains(": unmigrated "))
        .collect();
    assert!(
        !places.is_empty()
            && places
                .iter()
                .all(|line| line.starts_with(&format!("rwv {verb}: "))),
        "not headed by `rwv {verb}`:\n{}",
        common::cli::describe(out)
    );
}

fn same_dir(printed: &Path, expected: &Path) -> bool {
    repoweave::path_spelling::resolve(printed).ok()
        == repoweave::path_spelling::resolve(expected).ok()
}

/// Every surface that prints the bridge for state below the floor names the
/// checkout holding it, the primary's or a workweave's: a reader's refusal,
/// `--migrate`'s refusal, and the finding. The bridge is an earlier release's
/// verb; run as printed by this one, from outside the weave, the line reaches
/// the weave holding that state and reports it.
#[test]
fn a_below_floor_bridge_line_names_the_checkout_holding_the_state() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    common::cli::succeed(&["workweave", "create", "ww", "--project", "web-app"], &ws);
    let seat_project = tmp
        .path()
        .join(native(".workweaves/web-app--ww/projects/web-app"));
    let primary_project = ws.join(native("projects/docs-site"));
    for project in [&primary_project, &seat_project] {
        let manifest = project.join("rwv.toml");
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, format!("{text}\n[lock]\nmode = \"tag\"\n")).unwrap();
    }

    let read = rwv()
        .args(["lock", "--project", "docs-site"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert_headed_by(&read, "lock");
    let refusal = common::cli::refused(&read, RefusalKind::Unmigrated);
    let printed = bridge_dirs(&refusal);
    assert!(
        printed.len() == 1 && same_dir(&printed[0], &primary_project),
        "{refusal}"
    );

    let migrate = doctor(&ws, &["--migrate"]);
    assert_headed_by(&migrate, "doctor");
    let refusal = common::cli::refused(&migrate, RefusalKind::Unmigrated);
    let printed = bridge_dirs(&refusal);
    for expected in [&primary_project, &seat_project] {
        assert!(
            printed.iter().any(|dir| same_dir(dir, expected)),
            "{} not named:\n{refusal}",
            expected.display()
        );
    }

    let finding = doctor(&ws, &["--all"]);
    let said = String::from_utf8_lossy(&finding.stdout).into_owned();
    let printed = bridge_dirs(&said);
    for expected in [&primary_project, &seat_project] {
        assert!(
            printed.iter().any(|dir| same_dir(dir, expected)),
            "{} not named:\n{said}",
            expected.display()
        );
    }

    for dir in printed {
        let line = format!("rwv -C {} doctor --fix", dir.display());
        let ran = common::run_advised(&line, tmp.path());
        let held = [&primary_project, &seat_project]
            .into_iter()
            .find(|project| same_dir(&dir, project))
            .unwrap_or_else(|| panic!("{} names no project of the weave", dir.display()));
        let manifest = held.join("rwv.toml").display().to_string();
        let reached = String::from_utf8_lossy(&ran.stdout)
            .lines()
            .any(|l| l.contains("unmigrated/below-floor") && common::says(l, &manifest));
        assert!(
            reached,
            "`{line}` does not reach the state at {manifest}:\n{}",
            common::cli::describe(&ran)
        );
    }
}

/// Writes the lock of the project at `project` pinning its member
/// `github/org/<name>`, cloned at `ws`, by the branch name `main`, as an
/// earlier release wrote it.
fn pin_by_name(project: &Path, ws: &Path) {
    let name = project.file_name().unwrap().to_str().unwrap();
    let member = format!("github/org/{name}");
    let lock = serde_json::json!({
        "repositories": {
            member.as_str(): {
                "type": "git",
                "url": format!("file://{}", common::url_path(ws.join(&member))),
                "version": "main",
            }
        }
    });
    // raw lock bytes: a name pin is what this rwv's builder cannot write.
    std::fs::write(
        project.join("rwv.lock"),
        serde_json::to_string_pretty(&lock).unwrap(),
    )
    .unwrap();
}

/// A lock entry pinned by a name, in a workweave's checkout: `rwv lock`
/// refuses with the bridge addressed to that checkout and its project. The
/// bridge is an earlier release's `rwv lock --commit`; run as printed by this
/// one, from outside the weave, it reaches that lock and refuses it, writing
/// nothing.
#[test]
fn a_name_pinned_lock_prints_its_bridge_in_the_checkout_holding_it() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    common::cli::succeed(&["workweave", "create", "ww", "--project", "web-app"], &ws);
    let seat = tmp.path().join(native(".workweaves/web-app--ww"));
    let seat_project = seat.join(native("projects/web-app"));
    pin_by_name(&seat_project, &ws);
    let lock = seat_project.join("rwv.lock");
    let before = std::fs::read_to_string(&lock).unwrap();

    let out = common::cli::run(&["lock"], &seat);
    assert_headed_by(&out, "lock");
    let refusal = common::cli::refused(&out, RefusalKind::Unmigrated);
    assert!(
        refusal.contains("pinned by a tag or branch name"),
        "{refusal}"
    );
    let verb = " lock --commit --project web-app";
    let printed = bridge_dirs_of(&refusal, verb);
    assert!(
        printed.len() == 1 && same_dir(&printed[0], &seat_project),
        "{refusal}"
    );

    let line = format!("rwv -C {}{verb}", printed[0].display());
    let ran = common::run_advised(&line, tmp.path());
    let said = common::cli::refused(&ran, RefusalKind::Unmigrated);
    assert!(
        common::says(
            &said,
            &format!("{}: unmigrated below-floor", lock.display())
        ),
        "`{line}` does not reach {}:\n{said}",
        lock.display()
    );
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), before);
}

/// The lock merge driver reads each side's lock as the checkout it runs in
/// holds it: a side pinned by a name leaves the lock conflicted, naming the
/// bridge in that checkout.
#[test]
fn the_lock_merge_driver_names_the_bridge_in_its_checkout() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    let project = ws.join("projects/web-app");
    pin_by_name(&project, &ws);
    let base = tmp.path().join("base.lock");
    let theirs = tmp.path().join("theirs.lock");
    std::fs::copy(project.join("rwv.lock"), &base).unwrap();
    std::fs::copy(project.join("rwv.lock"), &theirs).unwrap();

    let out = rwv()
        .arg("lock")
        .arg("--merge-driver")
        .arg(&base)
        .arg(project.join("rwv.lock"))
        .arg(&theirs)
        .current_dir(&project)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(3),
        "{}",
        common::cli::describe(&out)
    );
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!said.contains("<checkout>"), "{said}");
    let printed: Vec<PathBuf> = said
        .split("rwv -C ")
        .skip(1)
        .filter_map(|rest| rest.split_once(" lock --commit --project web-app"))
        .map(|(dir, _)| PathBuf::from(dir))
        .collect();
    assert!(
        !printed.is_empty() && printed.iter().all(|dir| same_dir(dir, &project)),
        "{said}"
    );
}

/// The state below the floor a commit can hold: `[lock]` in its `rwv.toml`,
/// or a lock entry pinned by a name.
#[derive(Clone, Copy, Debug)]
enum CommittedFloor {
    ManifestTable,
    NamePin,
}

/// A workweave's sync reads its target's `rwv.toml` and `rwv.lock` at the
/// target's tip. A tip holding state below the floor refuses with the bridge
/// in the checkout standing on that commit; with none standing on it, the
/// refusal says so and prints no line to run.
#[test]
fn a_below_floor_target_commit_names_the_checkout_standing_on_it_or_that_none_does() {
    for floor in [CommittedFloor::ManifestTable, CommittedFloor::NamePin] {
        below_floor_target_commit(floor);
    }
}

fn below_floor_target_commit(floor: CommittedFloor) {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    common::cli::succeed(&["workweave", "create", "ww", "--project", "web-app"], &ws);
    let seat = tmp.path().join(".workweaves/web-app--ww");
    let primary_project = ws.join("projects/web-app");
    let (file, verb) = match floor {
        CommittedFloor::ManifestTable => {
            let manifest = primary_project.join("rwv.toml");
            let text = std::fs::read_to_string(&manifest).unwrap();
            std::fs::write(&manifest, format!("{text}\n[lock]\nmode = \"tag\"\n")).unwrap();
            ("rwv.toml", " doctor --fix")
        }
        CommittedFloor::NamePin => {
            pin_by_name(&primary_project, &ws);
            ("rwv.lock", " lock --commit --project web-app")
        }
    };
    common::git_in(&primary_project, &["add", file]);
    common::git_in(
        &primary_project,
        &["commit", "-q", "-m", "an earlier release's state"],
    );
    let tip = common::git_in(&primary_project, &["rev-parse", "--short=12", "HEAD"]);

    let out = common::cli::run(&["sync"], &seat);
    assert_headed_by(&out, "sync");
    let refusal = common::cli::refused(&out, RefusalKind::Unmigrated);
    assert!(
        refusal.contains(&format!("{file} at commit {tip}")),
        "{floor:?}: {refusal}"
    );
    let printed = bridge_dirs_of(&refusal, verb);
    assert!(
        printed.len() == 1 && same_dir(&printed[0], &primary_project),
        "{floor:?}: the bridge runs in the checkout standing on the commit:\n{refusal}"
    );

    common::git_in(&primary_project, &["checkout", "-q", "--detach", "HEAD~1"]);
    let out = common::cli::run(&["sync"], &seat);
    assert_headed_by(&out, "sync");
    let refusal = common::cli::refused(&out, RefusalKind::Unmigrated);
    assert!(
        refusal.contains(&format!("{file} at commit {tip}")),
        "{floor:?}: {refusal}"
    );
    assert!(
        refusal.contains(&format!(
            "no project checkout stands on commit {tip}, and no release rewrites a commit none \
             stands on"
        )),
        "{floor:?}: {refusal}"
    );
    assert!(!refusal.contains("rwv -C"), "{floor:?}: {refusal}");
    assert!(!refusal.contains('<'), "{floor:?}: {refusal}");
}

/// A `--migrate` on a weave holding nothing says so and succeeds, from the
/// primary and from inside a workweave.
#[test]
fn migrate_on_a_current_weave_does_nothing_and_succeeds() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    common::cli::succeed(&["workweave", "create", "ww", "--project", "web-app"], &ws);
    let seat = tmp.path().join(".workweaves/web-app--ww");
    let before = every_file(tmp.path());
    for from in [&ws, &seat] {
        let out = doctor(from, &["--migrate"]);
        assert!(out.status.success(), "{}", common::cli::describe(&out));
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("nothing from an earlier release"),
            "{}",
            common::cli::describe(&out)
        );
    }
    assert_eq!(every_file(tmp.path()), before);
}

fn native(relative: &str) -> String {
    repoweave::path_spelling::native_relative(relative)
        .display()
        .to_string()
}

/// The marker of `name`, a workweave of `web-app` under `tmp`, written with
/// no name, and the project's index made to record no workweave of that
/// name: the state a workweave an earlier release made and no index names
/// leaves.
fn unname(tmp: &Path, ws: &Path, name: &str) -> PathBuf {
    let marker = tmp
        .join(".workweaves")
        .join(format!("web-app--{name}"))
        .join(".rwv-workweave");
    let mut held: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
    held.as_object_mut().unwrap().remove("name");
    std::fs::write(&marker, serde_json::to_string_pretty(&held).unwrap()).unwrap();
    unindex(ws, name);
    marker
}

/// `ws`'s index for `web-app` made to record no workweave named `name`.
fn unindex(ws: &Path, name: &str) {
    let index = ws.join("projects/web-app/.git/rwv-workweave-index");
    let mut listed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&index).unwrap()).unwrap();
    listed["workweaves"]
        .as_object_mut()
        .unwrap()
        .remove(name)
        .unwrap_or_else(|| panic!("the index records no {name}"));
    std::fs::write(&index, serde_json::to_string_pretty(&listed).unwrap()).unwrap();
}

/// `--migrate` in `ws`, which fails listing one withheld `marker-name`
/// place; the line under it, with `<name>` as `name`, run as printed from
/// `ws`.
fn run_the_withheld_adoption(ws: &Path, name: &str) {
    let out = doctor(ws, &["--migrate"]);
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut lines = stdout.lines();
    lines
        .find(|line| line.starts_with("[withheld] marker-name: "))
        .unwrap_or_else(|| panic!("no withheld marker-name line:\n{stdout}"));
    let adopt = lines.next().unwrap().trim();
    let args: Vec<&str> = adopt
        .strip_prefix("rwv ")
        .unwrap_or_else(|| panic!("not an rwv line: {adopt}"))
        .split_whitespace()
        .map(|arg| if arg == "<name>" { name } else { arg })
        .collect();
    assert!(
        args.windows(2).any(|w| w == ["workweave", "create"]),
        "{adopt}"
    );
    common::cli::succeed(&args, ws);
}

/// A workweave whose marker names no workweave, and that no index records:
/// `--migrate` lists it as withheld with the line that adopts it, and fails;
/// once that line has run, `--migrate` succeeds.
#[test]
fn an_unindexed_nameless_marker_is_withheld_until_it_is_adopted() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    common::cli::succeed(&["workweave", "create", "ww", "--project", "web-app"], &ws);
    let marker = unname(tmp.path(), &ws, "ww");

    run_the_withheld_adoption(&ws, "ww");
    let held: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
    assert_eq!(held["name"], "ww", "the printed line adopts the workweave");

    let out = doctor(&ws, &["--migrate"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
}

/// The same for a workweave made inside another: the printed line is
/// addressed to the parent its marker records, and the workweave it adopts
/// records that parent, not the primary.
#[test]
fn an_unindexed_nameless_nested_marker_is_adopted_under_its_own_parent() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    common::cli::succeed(&["workweave", "create", "ww", "--project", "web-app"], &ws);
    let parent = tmp.path().join(".workweaves/web-app--ww");
    common::cli::succeed(
        &["workweave", "create", "nest", "--project", "web-app"],
        &parent,
    );
    let marker = unname(tmp.path(), &ws, "nest");
    let recorded = |marker: &Path| -> PathBuf {
        let held: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(marker).unwrap()).unwrap();
        PathBuf::from(held["parent"].as_str().unwrap())
    };
    assert!(same_dir(&recorded(&marker), &parent), "the setup nests it");

    run_the_withheld_adoption(&ws, "nest");
    let held: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
    assert_eq!(
        held["name"], "nest",
        "the printed line adopts the workweave"
    );
    assert!(
        same_dir(&recorded(&marker), &parent),
        "adopted under {}, not its parent {}",
        recorded(&marker).display(),
        parent.display()
    );

    let out = doctor(&ws, &["--migrate"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
}

/// A damaged marker that still records the parent its workweave was made
/// from: the line `rwv doctor` prints to adopt the directory is addressed to
/// that parent, and the workweave it adopts records it.
#[test]
fn a_damaged_nested_marker_is_adopted_under_the_parent_it_records() {
    let tmp = common::tempdir().unwrap();
    let ws = two_project_weave(tmp.path());
    common::cli::succeed(&["workweave", "create", "ww", "--project", "web-app"], &ws);
    let parent = tmp.path().join(".workweaves/web-app--ww");
    common::cli::succeed(
        &["workweave", "create", "nest", "--project", "web-app"],
        &parent,
    );
    let marker = tmp.path().join(".workweaves/web-app--nest/.rwv-workweave");
    let mut held: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
    held.as_object_mut().unwrap().remove("primary");
    std::fs::write(&marker, serde_json::to_string_pretty(&held).unwrap()).unwrap();
    unindex(&ws, "nest");

    let out = doctor(&ws, &[]);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let adopt = stdout
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("rwv ") && line.contains(" workweave create <name> "))
        .unwrap_or_else(|| panic!("no adoption line:\n{}", common::cli::describe(&out)));
    let args: Vec<&str> = adopt
        .strip_prefix("rwv ")
        .unwrap()
        .split_whitespace()
        .map(|arg| match arg {
            "<name>" => "nest",
            "<project>" => "web-app",
            arg => arg,
        })
        .collect();
    common::cli::succeed(&args, &ws);

    let held: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
    assert_eq!(
        held["name"], "nest",
        "the printed line adopts the workweave"
    );
    let recorded = PathBuf::from(held["parent"].as_str().unwrap());
    assert!(
        same_dir(&recorded, &parent),
        "adopted under {}, not its parent {}",
        recorded.display(),
        parent.display()
    );
}
