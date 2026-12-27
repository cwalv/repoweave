//! Pins `rwv workweave create` against git's clean/smudge filter.
//!
//! Under `core.autocrlf = true` — Git for Windows' installer default, and
//! what CI's Windows runners ship — a fresh worktree checkout smudges LF
//! blobs to CRLF on disk while the source's working tree still holds the LF
//! bytes the fixture wrote. The two spellings are one content to git and two
//! byte strings to `std::fs::read`. Whether `rwv.toml` / `rwv.lock` carry
//! uncommitted changes is therefore git's question: an overlay driven by
//! byte inequality writes the source's line endings into a tree whose index
//! expects the filtered ones, and the fresh workweave is born with tracked
//! dirt that blocks `rwv lock --commit` and every later verb with a
//! clean-tree precondition.
//!
//! The cause is forced here with a `HOME` whose `.gitconfig` turns the
//! filter on, so the pin holds on every host rather than only where the
//! platform supplies the config.

use std::path::{Path, PathBuf};

use crate::common;

fn git(home: &Path, dir: &Path, args: &[&str]) {
    let status = common::git()
        .env("HOME", home)
        .args(args)
        .current_dir(dir)
        .status()
        .expect("git should be available");
    assert!(status.success(), "git {args:?} failed in {}", dir.display());
}

fn git_out(home: &Path, dir: &Path, args: &[&str]) -> String {
    let out = common::git()
        .env("HOME", home)
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git should be available");
    assert!(
        out.status.success(),
        "git {args:?} failed in {}",
        dir.display()
    );
    String::from_utf8(out.stdout).unwrap()
}

/// A weave whose project repo has `rwv.toml` + `rwv.lock` committed with LF,
/// under a `HOME` that smudges checkouts to CRLF.
fn smudging_weave(tmp: &Path) -> (PathBuf, PathBuf) {
    let home = tmp.join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join(".gitconfig"),
        "[core]\n\tautocrlf = true\n[user]\n\temail = test@test.com\n\tname = Test\n",
    )
    .unwrap();

    let ws = tmp.join("ws");
    let lib = ws.join("github/org/lib");
    std::fs::create_dir_all(&lib).unwrap();
    git(&home, &lib, &["init", "-q", "-b", "main"]);
    std::fs::write(lib.join("README.md"), "init\n").unwrap();
    git(&home, &lib, &["add", "-A"]);
    git(&home, &lib, &["commit", "-qm", "initial"]);
    let sha = git_out(&home, &lib, &["rev-parse", "HEAD"])
        .trim()
        .to_string();

    let app = ws.join("projects/app");
    std::fs::create_dir_all(&app).unwrap();
    git(&home, &app, &["init", "-q", "-b", "main"]);
    common::set_up_lock_driver(&app);
    std::fs::write(
        app.join("rwv.toml"),
        format!(
            "[repositories.\"github/org/lib\"]\ntype = \"git\"\nurl = \"file://{}\"\nbranch = \"main\"\nrole = \"owned\"\n",
            common::url_path(&lib)
        ),
    )
    .unwrap();
    let lib_url = common::file_url(&lib);
    common::fixture_lock(&app, &[("github/org/lib", &lib_url, &sha)]);
    git(&home, &app, &["add", "-A"]);
    git(&home, &app, &["commit", "-qm", "lock: initial"]);
    common::record_trunk(&app);

    std::fs::write(ws.join(".rwv-active"), "app\n").unwrap();
    (home, ws)
}

#[test]
fn a_clean_source_births_a_clean_workweave_under_the_eol_filter() {
    let tmp = common::tempdir().unwrap();
    let (home, ws) = smudging_weave(tmp.path());

    common::rwv()
        .env("HOME", &home)
        .args(["workweave", "create", "--project", "app", "ww1"])
        .current_dir(&ws)
        .assert()
        .success();

    let ww = tmp.path().join(".workweaves/app--ww1");
    let status = git_out(&home, &ww.join("projects/app"), &["status", "--porcelain"]);
    assert!(
        status.is_empty(),
        "a workweave created from a clean source must be clean under the \
         same git config that checked it out; status reports:\n{status}"
    );

    common::rwv()
        .env("HOME", &home)
        .args(["lock", "--commit"])
        .current_dir(&ww)
        .assert()
        .success();
}

#[test]
fn a_genuinely_dirty_lock_stays_in_the_source_and_the_workweave_holds_the_committed_one() {
    let tmp = common::tempdir().unwrap();
    let (home, ws) = smudging_weave(tmp.path());

    let app = ws.join("projects/app");
    // raw lock bytes: an append onto the committed lock, so it reads as
    // tracked-dirty. The shared builder writes a whole file for given content
    // and cannot make an existing one dirty.
    let committed = std::fs::read(app.join("rwv.lock")).unwrap();
    let mut dirty = committed.clone();
    dirty.extend_from_slice(b"\n");
    std::fs::write(app.join("rwv.lock"), &dirty).unwrap();

    common::rwv()
        .env("HOME", &home)
        .args(["workweave", "create", "--project", "app", "ww1"])
        .current_dir(&ws)
        .assert()
        .success();

    let ww_lock = tmp
        .path()
        .join(".workweaves/app--ww1/projects/app/rwv.lock");
    let unsmudged = |bytes: Vec<u8>| {
        bytes
            .into_iter()
            .filter(|b| *b != b'\r')
            .collect::<Vec<u8>>()
    };
    assert_eq!(
        unsmudged(std::fs::read(ww_lock).unwrap()),
        unsmudged(committed),
        "the workweave starts from commits and holds the committed lock"
    );
    assert_eq!(
        std::fs::read(app.join("rwv.lock")).unwrap(),
        dirty,
        "the source keeps its uncommitted lock"
    );
}

/// A checkout smudges the committed `.code-workspace` to CRLF; an authoring
/// verb that generates the same content must leave that file as it found it,
/// or git reports it modified with an empty diff and `rwv lock --commit`
/// refuses the project as dirty.
#[test]
fn an_authoring_verb_leaves_a_smudged_unchanged_workspace_file_clean() {
    let tmp = common::tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join(".gitconfig"),
        "[core]\n\tautocrlf = true\n[user]\n\temail = test@test.com\n\tname = Test\n",
    )
    .unwrap();
    let upstream = tmp.path().join("upstream/lib");
    std::fs::create_dir_all(&upstream).unwrap();
    git(&home, &upstream, &["init", "-q", "-b", "main"]);
    std::fs::write(upstream.join("README.md"), "init\n").unwrap();
    git(&home, &upstream, &["add", "-A"]);
    git(&home, &upstream, &["commit", "-qm", "initial"]);

    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let rwv = |args: &[&str], cwd: &Path| {
        common::rwv()
            .env("HOME", &home)
            .args(args)
            .current_dir(cwd)
            .assert()
            .success();
    };
    rwv(&["init", "app", "--history", "linear"], &ws);
    rwv(&["workweave", "create", "--project", "app", "ww1"], &ws);
    let ww = tmp.path().join(".workweaves/app--ww1");
    let file = ww.join("projects/app/app.code-workspace");
    let smudged = std::fs::read(&file).unwrap();
    assert!(
        smudged.windows(2).any(|w| w == b"\r\n"),
        "the fixture should check the file out with CRLF"
    );

    rwv(&["member", "add", &common::file_url(&upstream)], &ww);

    assert_eq!(
        std::fs::read(&file).unwrap(),
        smudged,
        "`rwv member add` changed nothing in the file and should not have rewritten it"
    );
    let status = git_out(&home, &ww.join("projects/app"), &["status", "--porcelain"]);
    assert!(
        !status.contains("app.code-workspace"),
        "the unchanged file should read clean; status reports:\n{status}"
    );
    rwv(&["lock", "--commit"], &ww);
}

/// A landing has git write the primary's `rwv.lock` with CRLF. Pinning the
/// same commits again leaves that file alone: another size at the same content
/// is an edit to git, and stops the next landing.
#[test]
fn locking_again_after_a_landing_leaves_a_smudged_lock_clean_and_the_next_landing_goes() {
    let tmp = common::tempdir().unwrap();
    let (home, ws) = smudging_weave(tmp.path());
    let rwv = |args: &[&str], cwd: &Path| {
        let done = common::rwv()
            .env("HOME", &home)
            .args(args)
            .current_dir(cwd)
            .assert()
            .success();
        String::from_utf8(done.get_output().stderr.clone()).unwrap()
    };
    rwv(&["workweave", "create", "--project", "app", "ww1"], &ws);
    let ww = tmp.path().join(".workweaves/app--ww1");
    let lib = ww.join("github/org/lib");
    let app = ws.join("projects/app");
    let land = |text: &str| {
        std::fs::write(lib.join("new.txt"), text).unwrap();
        git(&home, &lib, &["add", "-A"]);
        git(&home, &lib, &["commit", "-qm", text.trim()]);
        rwv(&["lock", "--commit"], &ww);
        rwv(&["land"], &ww);
    };
    land("one\n");
    let landed = std::fs::read(app.join("rwv.lock")).unwrap();
    assert!(
        landed.windows(2).any(|w| w == b"\r\n"),
        "the landing should check the lock out with CRLF"
    );

    let said = rwv(&["lock"], &ws);

    assert!(said.contains("rwv.lock is unchanged"), "{said}");
    assert_eq!(std::fs::read(app.join("rwv.lock")).unwrap(), landed);
    assert_eq!(git_out(&home, &app, &["status", "--porcelain"]), "");
    land("two\n");
}

/// Where nothing converts line endings, a lock with CRLF is an edit, and
/// locking writes it as rwv does.
#[test]
fn locking_mends_a_lock_whose_line_endings_alone_were_edited() {
    let tmp = common::tempdir().unwrap();
    let (home, ws) = smudging_weave(tmp.path());
    let app = ws.join("projects/app");
    git(&home, &app, &["config", "core.autocrlf", "false"]);
    let committed = std::fs::read_to_string(app.join("rwv.lock")).unwrap();
    // raw lock bytes: the committed text with other line endings, which the
    // shared builder never writes.
    std::fs::write(app.join("rwv.lock"), committed.replace('\n', "\r\n")).unwrap();

    common::rwv()
        .env("HOME", &home)
        .arg("lock")
        .current_dir(&ws)
        .assert()
        .success();

    assert_eq!(
        std::fs::read_to_string(app.join("rwv.lock")).unwrap(),
        committed
    );
    assert_eq!(git_out(&home, &app, &["status", "--porcelain"]), "");
}
