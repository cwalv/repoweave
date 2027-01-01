//! `rwv member set-role <repo> <role>` edits a member's role in this workspace's
//! manifest, regenerates from it, and settles the member's files.
//!
//!   - both directions, in the primary and in a workweave, with the generated
//!     Cargo workspace dropping and regaining the member;
//!   - a change to `reference` refuses over uncommitted tracked changes;
//!   - an unchanged role leaves rwv.toml alone and settles the files a hand
//!     edit left behind, and an unknown role is rejected;
//!   - a change the regeneration refuses leaves the manifest and the member's
//!     files as they were;
//!   - the change lands through land, the target settles on landing, and
//!     another workweave settles on its next sync.
use std::path::{Path, PathBuf};

use repoweave::manifest::{Manifest, Role};

use crate::common;

use repoweave::diagnosis::State;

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

/// A bare repo holding a dependency-free library crate named `name`, whose
/// `Cargo.toml` ends with `manifest_tail`.
fn crate_origin(tmp: &Path, name: &str, manifest_tail: &str) -> String {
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
    std::fs::create_dir_all(seed.join("src")).unwrap();
    std::fs::write(
        seed.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n{manifest_tail}"
        ),
    )
    .unwrap();
    std::fs::write(seed.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    common::git_in(&seed, &["add", "-A"]);
    common::git_in(&seed, &["commit", "-qm", "initial"]);
    common::git_in(&seed, &["push", "-q", "origin", "main"]);
    std::fs::remove_dir_all(&seed).unwrap();
    common::file_url(&bare)
}

struct Weave {
    tmp: PathBuf,
    ws: PathBuf,
    /// Manifest-relative path of the member whose role the tests change.
    beta: String,
    alpha: String,
}

impl Weave {
    fn project_dir(&self, workspace: &Path) -> PathBuf {
        workspace.join("projects/demo")
    }

    fn role_of(&self, workspace: &Path, repo: &str) -> Role {
        Manifest::from_path(&self.project_dir(workspace).join("rwv.toml"))
            .unwrap()
            .iter_entries()
            .find(|(path, _)| path.as_str() == repo)
            .map(|(_, entry)| entry.role)
            .unwrap()
    }

    fn generated_members(&self, workspace: &Path) -> String {
        std::fs::read_to_string(self.project_dir(workspace).join("Cargo.toml")).unwrap()
    }

    fn create(&self, name: &str) -> PathBuf {
        succeed(
            &["workweave", "create", "--project", "demo", name],
            &self.ws,
        );
        self.tmp.join(".workweaves").join(format!("demo--{name}"))
    }
}

/// A weave made by `rwv init demo` holding two owned library crates, alpha
/// and beta, with the project committed and locked.
fn make_weave(tmp: &Path) -> Weave {
    let ws = tmp.join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    succeed(&["init", "demo", "--history", "linear"], &ws);
    let alpha_url = crate_origin(tmp, "alpha", "");
    let beta_url = crate_origin(tmp, "beta", "");
    succeed(&["member", "add", &alpha_url], &ws);
    succeed(&["member", "add", &beta_url], &ws);
    let project = ws.join("projects/demo");
    common::git_in(&project, &["config", "user.email", "test@test.com"]);
    common::git_in(&project, &["config", "user.name", "Test"]);
    succeed(&["lock"], &ws);

    let weave = Weave {
        tmp: tmp.to_path_buf(),
        alpha: path_of(&ws, &alpha_url),
        beta: path_of(&ws, &beta_url),
        ws,
    };
    assert!(
        weave.generated_members(&weave.ws).contains(&weave.beta),
        "fixture: the generated Cargo workspace lists beta as a member"
    );
    weave
}

/// The path `rwv.toml` in `workspace` lists the repo at `url` under.
fn path_of(workspace: &Path, url: &str) -> String {
    Manifest::from_path(&workspace.join("projects/demo/rwv.toml"))
        .unwrap()
        .iter_entries()
        .find(|(_, entry)| entry.url.to_string() == url)
        .map(|(path, _)| path.as_str().to_owned())
        .unwrap()
}

fn tracked_regular_files(checkout: &Path) -> Vec<PathBuf> {
    let files: Vec<PathBuf> = common::git_in(checkout, &["ls-files", "-s"])
        .lines()
        .filter_map(|line| {
            let (meta, path) = line.split_once('\t')?;
            matches!(meta.split(' ').next(), Some("100644" | "100755")).then(|| checkout.join(path))
        })
        .collect();
    assert!(!files.is_empty(), "{} tracks no file", checkout.display());
    files
}

fn read_only(path: &Path) -> bool {
    std::fs::metadata(path).unwrap().permissions().readonly()
}

fn assert_read_only(checkout: &Path, when: &str) {
    for file in tracked_regular_files(checkout) {
        assert!(read_only(&file), "{when}: {} is writable", file.display());
    }
}

fn assert_writable(checkout: &Path, when: &str) {
    for file in tracked_regular_files(checkout) {
        assert!(!read_only(&file), "{when}: {} is read-only", file.display());
    }
}

/// The lines of `stderr` rwv itself wrote, without the target banner or the
/// progress cargo prints when a regeneration's cargo waits on a lock another
/// cargo holds.
fn rwv_lines(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|line| !line.starts_with("target: "))
        .filter(|line| !line.starts_with("    Blocking waiting for file lock on "))
        .collect()
}

#[test]
fn rwv_lines_drops_cargo_lock_waits_and_keeps_rwv_output() {
    let stderr = "target: project demo (.rwv-active)\n    \
                  Blocking waiting for file lock on package cache\n\
                  'a/b/c' is already owned; nothing to change\n    \
                  Blocking waiting for file lock on build directory\n";
    assert_eq!(
        rwv_lines(stderr),
        vec!["'a/b/c' is already owned; nothing to change"]
    );
}

fn assert_routes_to(stderr: &str, token: &str) {
    let routes: Vec<&str> = stderr
        .lines()
        .filter_map(|l| l.strip_prefix("rwv explain "))
        .collect();
    assert_eq!(routes, vec![token], "stderr was:\n{stderr}");
}

/// Both directions in `workspace`: the manifest, the generated Cargo
/// workspace and the member's files follow the role each way.
fn round_trip(weave: &Weave, workspace: &Path) {
    let beta = workspace.join(&weave.beta);
    assert_writable(&beta, "before");

    succeed(&["member", "set-role", &weave.beta, "reference"], workspace);
    assert_eq!(weave.role_of(workspace, &weave.beta), Role::Reference);
    assert_read_only(&beta, "after `rwv member set-role ... reference`");
    let generated = weave.generated_members(workspace);
    assert!(
        !generated.contains(&weave.beta) && generated.contains(&weave.alpha),
        "a reference member leaves the generated Cargo workspace:\n{generated}"
    );

    succeed(&["member", "set-role", &weave.beta, "owned"], workspace);
    assert_eq!(weave.role_of(workspace, &weave.beta), Role::Owned);
    assert_writable(&beta, "after `rwv member set-role ... owned`");
    assert!(
        weave.generated_members(workspace).contains(&weave.beta),
        "an owned member rejoins the generated Cargo workspace"
    );
}

#[test]
fn role_changes_both_ways_in_the_primary() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    round_trip(&weave, &weave.ws);
}

#[test]
fn role_changes_both_ways_in_a_workweave_and_stays_local() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let seat = weave.create("seat");

    succeed(&["member", "set-role", &weave.beta, "reference"], &seat);
    assert_read_only(&seat.join(&weave.beta), "in the workweave");
    assert_writable(
        &weave.ws.join(&weave.beta),
        "the primary, which has not seen the change",
    );
    assert_eq!(weave.role_of(&weave.ws, &weave.beta), Role::Owned);
    succeed(&["member", "set-role", &weave.beta, "owned"], &seat);

    round_trip(&weave, &seat);
}

#[test]
fn a_change_to_reference_refuses_over_uncommitted_changes() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let beta = common::under(&weave.ws, &weave.beta);
    std::fs::write(beta.join("src/lib.rs"), "pub fn edited() {}\n").unwrap();
    let manifest = std::fs::read(weave.project_dir(&weave.ws).join("rwv.toml")).unwrap();

    let out = run(&["member", "set-role", &weave.beta, "reference"], &weave.ws);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{}", describe(&out));
    assert!(
        stderr.contains(&format!(
            "rwv member set-role: {}: edits dirty\n    src/lib.rs\n",
            weave.beta
        )) && stderr.contains("commit your edits, or set them aside")
            && stderr.contains(&format!(
                "git -C {} commit",
                repoweave::path_spelling::command_word(&beta)
            )),
        "the refusal names the file and the choices: {stderr}"
    );
    assert_routes_to(&stderr, "edits");
    assert_eq!(
        std::fs::read(weave.project_dir(&weave.ws).join("rwv.toml")).unwrap(),
        manifest,
        "nothing is written"
    );
    assert_writable(&beta, "after the refusal");
}

#[test]
fn an_unchanged_role_changes_nothing() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let project = weave.project_dir(&weave.ws);
    let before = common::git_in(&project, &["status", "--porcelain"]);
    let manifest = std::fs::read(project.join("rwv.toml")).unwrap();
    let written_at = std::fs::metadata(project.join("rwv.toml"))
        .unwrap()
        .modified()
        .unwrap();

    let out = succeed(&["member", "set-role", &weave.alpha, "owned"], &weave.ws);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        rwv_lines(&stderr),
        vec![format!(
            "'{}' is already owned; its files are settled",
            weave.alpha
        )],
        "{}",
        describe(&out)
    );
    assert_eq!(std::fs::read(project.join("rwv.toml")).unwrap(), manifest);
    assert_eq!(
        std::fs::metadata(project.join("rwv.toml"))
            .unwrap()
            .modified()
            .unwrap(),
        written_at,
        "rwv.toml is not rewritten"
    );
    assert_eq!(common::git_in(&project, &["status", "--porcelain"]), before);
}

fn manifest_mtime(weave: &Weave) -> std::time::SystemTime {
    std::fs::metadata(weave.project_dir(&weave.ws).join("rwv.toml"))
        .unwrap()
        .modified()
        .unwrap()
}

#[test]
fn an_unchanged_reference_role_makes_the_files_read_only() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let beta = weave.ws.join(&weave.beta);
    let toml = weave.project_dir(&weave.ws).join("rwv.toml");
    let edited = std::fs::read_to_string(&toml).unwrap();
    let section = edited.find(&weave.beta).unwrap();
    let (head, tail) = edited.split_at(section);
    let tail = tail.replacen("role = \"owned\"", "role = \"reference\"", 1);
    std::fs::write(&toml, format!("{head}{tail}")).unwrap();
    assert_eq!(weave.role_of(&weave.ws, &weave.beta), Role::Reference);
    assert_writable(&beta, "fixture: the hand edit left the files writable");
    let written_at = manifest_mtime(&weave);
    let manifest = std::fs::read(&toml).unwrap();

    let out = succeed(&["member", "set-role", &weave.beta, "reference"], &weave.ws);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(&format!(
            "role of '{}': reference, as rwv.toml had it uncommitted",
            weave.beta
        )),
        "{}",
        describe(&out)
    );
    assert_read_only(&beta, "after re-running the role");
    let generated = weave.generated_members(&weave.ws);
    assert!(
        !generated.contains(&weave.beta) && generated.contains(&weave.alpha),
        "the generated Cargo workspace drops the reference member:\n{generated}"
    );
    assert_eq!(std::fs::read(&toml).unwrap(), manifest);
    assert_eq!(
        manifest_mtime(&weave),
        written_at,
        "rwv.toml is not rewritten"
    );
}

#[cfg(unix)]
#[test]
fn an_unchanged_owned_role_makes_a_shared_read_only_file_a_private_writable_copy() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let beta = weave.ws.join(&weave.beta);
    let file = beta.join("src/lib.rs");
    let twin = tmp.path().join("twin-of-lib.rs");
    std::fs::hard_link(&file, &twin).unwrap();
    for f in tracked_regular_files(&beta) {
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o444)).unwrap();
    }
    assert_read_only(&beta, "fixture: a read-only owned member");
    let written_at = manifest_mtime(&weave);

    let out = succeed(&["member", "set-role", &weave.beta, "owned"], &weave.ws);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(&format!(
            "'{}' is already owned; its files are settled",
            weave.beta
        )),
        "{}",
        describe(&out)
    );
    assert_writable(&beta, "after re-running the role");
    assert_eq!(
        std::os::unix::fs::MetadataExt::nlink(&std::fs::metadata(&file).unwrap()),
        1,
        "the file is a private copy"
    );
    assert!(read_only(&twin), "the other link stays read-only");
    assert_eq!(
        manifest_mtime(&weave),
        written_at,
        "rwv.toml is not rewritten"
    );
}

/// A member whose tracked files are all of one write bit but one: the others
/// read-only, or that one alone.
#[cfg(unix)]
fn with_one_file_the_other_way(beta: &Path, others_read_only: bool) {
    let files = tracked_regular_files(beta);
    let (one, others) = files.split_first().unwrap();
    assert!(!others.is_empty(), "fixture: a member of two files or more");
    let read_only: &[PathBuf] = if others_read_only {
        others
    } else {
        std::slice::from_ref(one)
    };
    for file in read_only {
        let mut may = std::fs::metadata(file).unwrap().permissions();
        may.set_readonly(true);
        std::fs::set_permissions(file, may).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn files_that_already_hold_owned_are_no_part_of_the_work_left() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let beta = weave.ws.join(&weave.beta);
    with_one_file_the_other_way(&beta, true);

    let out = succeed(&["member", "set-role", &weave.beta, "owned"], &weave.ws);

    assert_eq!(out.status.code(), Some(0), "{}", describe(&out));
    assert_writable(&beta, "after the role");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("warning"));
}

#[cfg(unix)]
#[test]
fn files_that_already_hold_reference_are_no_part_of_the_work_left() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let beta = weave.ws.join(&weave.beta);
    let toml = weave.project_dir(&weave.ws).join("rwv.toml");
    let edited = std::fs::read_to_string(&toml).unwrap();
    let (head, tail) = edited.split_at(edited.find(&weave.beta).unwrap());
    let tail = tail.replacen("role = \"owned\"", "role = \"reference\"", 1);
    std::fs::write(&toml, format!("{head}{tail}")).unwrap();
    with_one_file_the_other_way(&beta, false);

    let out = succeed(&["member", "set-role", &weave.beta, "reference"], &weave.ws);

    assert_eq!(out.status.code(), Some(0), "{}", describe(&out));
    assert_read_only(&beta, "after the role");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("warning"));
}

#[test]
fn a_change_the_regeneration_refuses_leaves_the_member_as_it_was() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let url = crate_origin(tmp.path(), "nested", "\n[workspace]\nmembers = []\n");
    succeed(&["member", "add", &url, "--role", "reference"], &weave.ws);
    let nested = path_of(&weave.ws, &url);
    let member = weave.ws.join(&nested);
    assert_read_only(&member, "fixture: a reference member");
    let manifest = std::fs::read(weave.project_dir(&weave.ws).join("rwv.toml")).unwrap();

    let out = run(&["member", "set-role", &nested, "owned"], &weave.ws);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(
        stderr.contains("declares its own [workspace]"),
        "the refusal names its cause: {stderr}"
    );
    assert_eq!(
        std::fs::read(weave.project_dir(&weave.ws).join("rwv.toml")).unwrap(),
        manifest
    );
    assert_eq!(weave.role_of(&weave.ws, &nested), Role::Reference);
    assert_read_only(&member, "after the refused change");
}

#[test]
fn an_unknown_role_or_repo_is_rejected() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());

    let out = run(&["member", "set-role", &weave.alpha, "upstream"], &weave.ws);
    assert_eq!(out.status.code(), Some(2), "{}", describe(&out));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("reference"),
        "clap lists the roles it accepts: {}",
        describe(&out)
    );

    let out = run(
        &["member", "set-role", "github/nobody/nothing", "reference"],
        &weave.ws,
    );
    assert_eq!(out.status.code(), Some(1), "{}", describe(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_routes_to(&stderr, "repo-not-in-manifest");
}

/// A role change is a change to the target's entry, which a landing makes
/// only where it is named; until it can be named, the landing refuses it
/// before anything moves.
#[test]
fn a_landing_refuses_a_role_change_to_the_targets_entry() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let seat = weave.create("seat");

    succeed(&["member", "set-role", &weave.beta, "reference"], &seat);
    succeed(&["update"], &seat);
    succeed(&["lock", "--commit"], &seat);
    let out = common::cli::run(&["land"], &seat);
    let stderr = common::cli::refused(&out, State::TargetMemberChanges);
    assert!(stderr.contains("role: owned → reference"), "{stderr}");
    assert_eq!(weave.role_of(&weave.ws, &weave.beta), Role::Owned);
    assert_writable(&weave.ws.join(&weave.beta), "the target, refused");
}

/// The restore point `out` reports keeping `file` in, read back as the
/// version of `file` it holds, its line endings LF: a restore point keeps a
/// file as git stores it, and an ambient `core.autocrlf` stores LF.
fn kept_in_restore_point(out: &std::process::Output, file: &str, workspace: &Path) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let said = format!("the uncommitted versions of {file} are kept as restore point ");
    let name = stderr
        .lines()
        .find_map(|l| l.split_once(&said))
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .unwrap_or_else(|| panic!("no set-aside line for {file}:\n{stderr}"));
    let kept = succeed(
        &["restore-point", "show", "projects/demo", name, "--", file],
        workspace,
    );
    lf(&String::from_utf8_lossy(&kept.stdout))
}

fn lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

#[test]
fn a_cherry_pick_keeps_an_uncommitted_version_of_a_file_rwv_writes_as_a_restore_point() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    succeed(&["branch", "create", "side", "--declared"], &weave.ws);
    let project = weave.project_dir(&weave.ws);
    std::fs::write(project.join("port.txt"), "port me\n").unwrap();
    common::git_in(&project, &["add", "port.txt"]);
    common::commit_staged(&project, "port me");
    succeed(&["switch", "main"], &weave.ws);
    let seat = weave.create("seat");

    let generated = weave.project_dir(&seat).join("Cargo.toml");
    let mut text = std::fs::read_to_string(&generated).unwrap();
    text.push_str("\n# an edit outside the region rwv writes\n");
    std::fs::write(&generated, &text).unwrap();
    let out = succeed(&["cherry-pick", "side"], &seat);

    assert!(weave.project_dir(&seat).join("port.txt").exists());
    assert_eq!(kept_in_restore_point(&out, "Cargo.toml", &seat), lf(&text));
}

#[test]
fn a_sync_keeps_an_uncommitted_version_of_a_file_rwv_writes_as_a_restore_point_and_regenerates_it()
{
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let other = weave.create("other");

    succeed(&["member", "set-role", &weave.beta, "reference"], &weave.ws);

    let generated = weave.project_dir(&other).join("Cargo.toml");
    let mut text = std::fs::read_to_string(&generated).unwrap();
    text.push_str("\n# left by an earlier regeneration\n");
    std::fs::write(&generated, &text).unwrap();
    let out = succeed(&["sync"], &other);
    assert!(!std::fs::read_to_string(&generated)
        .unwrap()
        .contains("left by an earlier regeneration"));
    assert_read_only(&other.join(&weave.beta), "another workweave, on its sync");

    assert_eq!(kept_in_restore_point(&out, "Cargo.toml", &other), lf(&text));
}
