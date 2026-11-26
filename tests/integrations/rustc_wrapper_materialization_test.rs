//! cargo-workspace's `rustc-wrapper` key tracks the host at every
//! materialization, not only when the managed files are authored: `rwv
//! materialize`, the first activation `rwv clone` performs, and `rwv workweave
//! create` write it where the wrapper is on `PATH` and strip it where it is
//! not, and the weave root links the file in the same pass.
//!
//! Unix only: the `cargo` and `sccache` stand-ins are shebang scripts a child
//! resolves off `PATH`, the boundary `common::cargo_stand_in_path` states.

#![cfg(unix)]

use std::path::{Path, PathBuf};

use crate::common;

const WRAPPER_KEY: &str = "rustc-wrapper = \"sccache\"";

fn git_init_with_commit(dir: &Path) {
    common::git_in(dir, &["init", "--initial-branch=main"]);
    common::git_in(dir, &["config", "user.email", "test@test.com"]);
    common::git_in(dir, &["config", "user.name", "Test"]);
    common::git_in(dir, &["add", "-A"]);
    common::git_in(dir, &["commit", "-m", "init"]);
}

fn install_sccache(bin: &Path) {
    let sccache = bin.join("sccache");
    common::write_executable(&sccache, "#!/bin/sh\nexec \"$@\"\n");
}

fn uninstall_sccache(bin: &Path) {
    std::fs::remove_file(bin.join("sccache")).unwrap();
}

/// A bare member repo holding one crate, returned as its `file://` URL.
fn crate_remote(tmp: &Path) -> String {
    let work = tmp.join("lib-src");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(
        work.join("Cargo.toml"),
        "[package]\nname = \"lib\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    git_init_with_commit(&work);
    let bare = tmp.join("lib.git");
    common::git_in(
        tmp,
        &[
            "clone",
            "--bare",
            &work.to_string_lossy(),
            &bare.to_string_lossy(),
        ],
    );
    common::file_url(&bare)
}

/// A weave whose active project `app` lists the crate at `github/acme/lib`
/// and asks for the wrapper, with the member cloned and the project a repo.
fn weave(tmp: &Path, url: &str) -> PathBuf {
    let ws = tmp.join("ws");
    std::fs::create_dir_all(ws.join("projects/app")).unwrap();
    common::git_in(
        tmp,
        &["clone", url, &ws.join("github/acme/lib").to_string_lossy()],
    );
    std::fs::write(
        ws.join("projects/app/rwv.toml"),
        format!(
            "[repositories.\"github/acme/lib\"]\ntype = \"git\"\nurl = \"{url}\"\n\
             branch = \"main\"\nrole = \"owned\"\n\n\
             [integrations.cargo-workspace]\nrustc-wrapper = \"sccache\"\n\n\
             [integrations.vscode-workspace]\nenabled = false\n"
        ),
    )
    .unwrap();
    git_init_with_commit(&ws.join("projects/app"));
    common::record_trunk(&ws.join("projects/app"));
    std::fs::write(ws.join(".rwv-active"), "app\n").unwrap();
    ws
}

fn rwv(ws: &Path, path: &std::ffi::OsStr, args: &[&str]) -> String {
    let out = common::rwv()
        .args(args)
        .current_dir(ws)
        .env("PATH", path)
        .output()
        .expect("rwv should run");
    let report = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success(),
        "`rwv {}` failed:\n{report}",
        args.join(" ")
    );
    report
}

/// The wrapper key as the weave root sees it: through a link into the project
/// copy, which is the only place cargo's upward config discovery finds it.
fn surfaced_config(ws: &Path, project: &str) -> Option<String> {
    let link = ws.join(".cargo/config.toml");
    let is_link = link
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink());
    let resolves_to_project = repoweave::path_spelling::resolve(&link).ok()
        == repoweave::path_spelling::resolve(
            &ws.join("projects").join(project).join(".cargo/config.toml"),
        )
        .ok();
    (is_link && resolves_to_project)
        .then(|| std::fs::read_to_string(&link).ok())
        .flatten()
}

#[test]
fn materialize_fits_the_wrapper_key_to_the_host_both_ways() {
    let tmp = common::tempdir().unwrap();
    let url = crate_remote(tmp.path());
    let ws = weave(tmp.path(), &url);
    let bin = tmp.path().join("bin");
    let path = common::cargo_stand_in_path(&bin);
    let config = ws.join("projects/app/.cargo/config.toml");

    rwv(&ws, &path, &["doctor", "--fix"]);
    assert!(
        !config.exists(),
        "fixture: with no wrapper on PATH, authoring writes no wrapper key"
    );

    install_sccache(&bin);
    let report = rwv(&ws, &path, &["materialize"]);
    assert!(
        std::fs::read_to_string(&config).is_ok_and(|c| c.contains(WRAPPER_KEY)),
        "materialize must write the wrapper key once the wrapper is installed:\n{report}"
    );
    assert!(
        surfaced_config(&ws, "app").is_some_and(|c| c.contains(WRAPPER_KEY)),
        "and link it at the weave root in the same pass:\n{report}"
    );

    uninstall_sccache(&bin);
    let report = rwv(&ws, &path, &["materialize"]);
    assert!(
        !config.exists(),
        "materialize must strip the key once the wrapper is gone — cargo \
         hard-errors on a wrapper it cannot spawn:\n{report}"
    );
}

#[test]
fn clone_fits_the_wrapper_key_at_its_first_activation() {
    let tmp = common::tempdir().unwrap();
    let url = crate_remote(tmp.path());
    let authoring = weave(tmp.path(), &url);
    let bin = tmp.path().join("bin");
    let path = common::cargo_stand_in_path(&bin);

    rwv(&authoring, &path, &["doctor", "--fix"]);
    let project = authoring.join("projects/app");
    common::fixture_lock_at_remote_tips(&project, &[("github/acme/lib", &url)]);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "authored"]);
    let source = tmp.path().join("app.git");
    common::git_in(
        tmp.path(),
        &[
            "clone",
            "--bare",
            &project.to_string_lossy(),
            &source.to_string_lossy(),
        ],
    );

    install_sccache(&bin);
    let fresh = tmp.path().join("fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    let report = rwv(&fresh, &path, &["clone", &common::file_url(&source)]);
    assert!(
        surfaced_config(&fresh, "app").is_some_and(|c| c.contains(WRAPPER_KEY)),
        "clone's first activation must write the wrapper key and link it:\n{report}"
    );
}

#[test]
fn workweave_create_fits_the_wrapper_key_in_the_new_seat() {
    let tmp = common::tempdir().unwrap();
    let url = crate_remote(tmp.path());
    let ws = weave(tmp.path(), &url);
    let bin = tmp.path().join("bin");
    let path = common::cargo_stand_in_path(&bin);

    rwv(&ws, &path, &["doctor", "--fix"]);
    let project = ws.join("projects/app");
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "authored"]);

    install_sccache(&bin);
    let report = rwv(
        &ws,
        &path,
        &["workweave", "create", "--project", "app", "seat"],
    );
    let seat = tmp.path().join(".workweaves/app--seat");
    assert!(
        surfaced_config(&seat, "app").is_some_and(|c| c.contains(WRAPPER_KEY)),
        "create's materialization must write the wrapper key in the seat and link it:\n{report}"
    );
}

fn status(dir: &Path) -> String {
    common::git_in(dir, &["status", "--porcelain", "--untracked-files=all"])
}

fn tracks(dir: &Path, path: &str) -> bool {
    !common::git_in(dir, &["ls-files", "--", path]).is_empty()
}

/// The wrapper key is a fact about one host, so the file holding it is never
/// tracked: fitted, it leaves the project repo clean and out of every commit.
#[test]
fn a_fitted_wrapper_config_is_never_tracked() {
    let tmp = common::tempdir().unwrap();
    let url = crate_remote(tmp.path());
    let ws = weave(tmp.path(), &url);
    let bin = tmp.path().join("bin");
    let path = common::cargo_stand_in_path(&bin);
    let project = ws.join("projects/app");

    install_sccache(&bin);
    let report = rwv(&ws, &path, &["doctor", "--fix"]);
    rwv(&ws, &path, &["materialize"]);

    assert!(
        surfaced_config(&ws, "app").is_some_and(|c| c.contains(WRAPPER_KEY)),
        "{report}"
    );
    assert!(!tracks(&project, ".cargo/config.toml"), "{report}");
    assert!(!status(&project).contains(".cargo"), "{}", status(&project));
}

/// A project that tracks the wrapper config from before is converged: the
/// next materialization untracks it in a commit of its own, so a host
/// without the wrapper stays clean and a seat made there is clean from birth.
#[test]
fn a_tracked_wrapper_config_is_untracked_and_a_host_without_the_wrapper_stays_clean() {
    let tmp = common::tempdir().unwrap();
    let url = crate_remote(tmp.path());
    let ws = weave(tmp.path(), &url);
    let bin = tmp.path().join("bin");
    let path = common::cargo_stand_in_path(&bin);
    let project = ws.join("projects/app");
    install_sccache(&bin);
    rwv(&ws, &path, &["doctor", "--fix"]);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["add", "-f", ".cargo/config.toml"]);
    common::git_in(&project, &["commit", "-m", "the wrapper config, tracked"]);
    assert!(tracks(&project, ".cargo/config.toml"));

    uninstall_sccache(&bin);
    let report = rwv(&ws, &path, &["materialize"]);

    assert!(!tracks(&project, ".cargo/config.toml"), "{report}");
    assert_eq!(status(&project), "", "{report}");
    let report = rwv(
        &ws,
        &path,
        &["workweave", "create", "--project", "app", "seat"],
    );
    let seat = tmp.path().join(".workweaves/app--seat/projects/app");
    assert_eq!(status(&seat), "", "{report}");
}

/// A config holding keys of the operator's may be tracked, so the key only
/// some hosts can run is never fitted into it.
#[test]
fn the_wrapper_key_is_not_fitted_into_a_config_holding_the_operators_keys() {
    let tmp = common::tempdir().unwrap();
    let url = crate_remote(tmp.path());
    let ws = weave(tmp.path(), &url);
    let bin = tmp.path().join("bin");
    let path = common::cargo_stand_in_path(&bin);
    let project = ws.join("projects/app");
    std::fs::create_dir_all(project.join(".cargo")).unwrap();
    std::fs::write(project.join(".cargo/config.toml"), "[build]\njobs = 2\n").unwrap();
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "the operator's cargo config"]);
    rwv(&ws, &path, &["doctor", "--fix"]);
    common::git_in(&project, &["add", "-A"]);
    common::git_in(&project, &["commit", "-m", "authored"]);

    install_sccache(&bin);
    let report = rwv(&ws, &path, &["materialize"]);

    let config = std::fs::read_to_string(project.join(".cargo/config.toml")).unwrap();
    assert!(!config.contains("rustc-wrapper"), "{report}\n{config}");
    assert!(report.contains("was not fitted to this host"), "{report}");
    assert!(tracks(&project, ".cargo/config.toml"));
    assert!(!status(&project).contains(".cargo"), "{}", status(&project));
    let doctor = rwv(&ws, &path, &["doctor"]);
    assert!(!doctor.contains(".cargo/config.toml"), "{doctor}");
}

/// A stand-in cargo that logs each subcommand to `log`, and the member lock
/// pinning `serde 1.0.1`.
fn logged_cargo_and_member_lock(tmp: &Path, ws: &Path) -> (std::ffi::OsString, PathBuf) {
    let bin = tmp.join("bin");
    let path = common::cargo_stand_in_path(&bin);
    let log = tmp.join("cargo.log");
    common::write_executable(
        &bin.join("cargo"),
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{}'\ncase \"$1\" in\n  \
             generate-lockfile|fetch|update)\n    [ -s Cargo.lock ] || printf 'version = 4\\n' > \
             Cargo.lock ;;\nesac\nexit 0\n",
            log.display()
        ),
    );
    std::fs::write(
        ws.join("github/acme/lib/Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"lib\"\nversion = \"0.1.0\"\ndependencies = [\n \
         \"serde\",\n]\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.1\"\n\
         source = \"registry+https://github.com/rust-lang/crates.io-index\"\n\
         checksum = \"0000000000000000000000000000000000000000000000000000000000000000\"\n",
    )
    .unwrap();
    (path, log)
}

fn assert_seeded(ws: &Path, log: &Path, report: &str) {
    let lock = std::fs::read_to_string(ws.join("projects/app/Cargo.lock")).unwrap();
    assert!(
        lock.contains("name = \"serde\"\nversion = \"1.0.1\""),
        "{report}\n{lock}"
    );
    assert!(!lock.contains("name = \"lib\""), "{lock}");
    let ran = std::fs::read_to_string(log).unwrap();
    assert!(
        ran.contains("fetch") && !ran.contains("generate-lockfile"),
        "{ran}"
    );
}

/// With no weave lock to keep, the resolve starts from the members' own locks:
/// rwv seeds the weave's `Cargo.lock` with every registry package they pin and
/// asks cargo to fetch onto it, never to resolve afresh.
#[test]
fn a_missing_weave_lock_is_seeded_from_the_members_locks() {
    let tmp = common::tempdir().unwrap();
    let url = crate_remote(tmp.path());
    let ws = weave(tmp.path(), &url);
    let (path, log) = logged_cargo_and_member_lock(tmp.path(), &ws);

    let report = rwv(&ws, &path, &["doctor", "--fix"]);

    assert_seeded(&ws, &log, &report);
}

/// `materialize --regenerate-drifted` over a drifted weave lock discards it
/// and reseeds from the members' locks: the versions come back to theirs, not
/// to the newest.
#[test]
fn regenerate_drifted_reseeds_the_weave_lock_from_the_members_locks() {
    let tmp = common::tempdir().unwrap();
    let url = crate_remote(tmp.path());
    let ws = weave(tmp.path(), &url);
    let (path, log) = logged_cargo_and_member_lock(tmp.path(), &ws);
    rwv(&ws, &path, &["doctor", "--fix"]);
    let lock = ws.join("projects/app/Cargo.lock");
    let drifted = std::fs::read_to_string(&lock)
        .unwrap()
        .replace("version = \"1.0.1\"", "version = \"1.0.200\"");
    std::fs::write(&lock, drifted).unwrap();
    std::fs::remove_file(&log).unwrap();

    let report = rwv(&ws, &path, &["materialize", "--regenerate-drifted"]);

    assert_seeded(&ws, &log, &report);
}
