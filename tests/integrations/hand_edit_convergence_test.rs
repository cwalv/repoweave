//! An intent verb finishes what a hand edit to `rwv.toml` started for its own
//! entry: `rwv member add <url>` over an entry already listed materializes it, and
//! `rwv member remove <path>` over an entry already gone regenerates without it.

use std::path::{Path, PathBuf};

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

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A bare repo at `<tmp>/origin/<name>.git` holding a dependency-free library
/// crate named `name`, and its `file://` URL.
fn crate_origin(tmp: &Path, name: &str) -> String {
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
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
    )
    .unwrap();
    std::fs::write(seed.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
    common::git_in(&seed, &["add", "-A"]);
    common::git_in(&seed, &["commit", "-qm", "initial"]);
    common::git_in(&seed, &["push", "-q", "origin", "main"]);
    std::fs::remove_dir_all(&seed).unwrap();
    common::file_url(&bare)
}

/// The member path `rwv member add` places a crate made by [`crate_origin`] at.
fn placed(name: &str) -> String {
    format!("local/origin/{name}")
}

struct Weave {
    tmp: tempfile::TempDir,
    ws: PathBuf,
}

impl Weave {
    /// A weave made by `rwv init demo` holding the owned crate `alpha`, with
    /// the project committed and locked.
    fn new() -> Self {
        let tmp = common::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join("projects")).unwrap();
        succeed(&["init", "demo", "--history", "linear"], &ws);
        let alpha = crate_origin(tmp.path(), "alpha");
        succeed(&["member", "add", &alpha], &ws);
        let project = ws.join("projects/demo");
        common::git_in(&project, &["config", "user.email", "test@test.com"]);
        common::git_in(&project, &["config", "user.name", "Test"]);
        succeed(&["lock"], &ws);
        Weave { tmp, ws }
    }

    fn origin(&self, name: &str) -> String {
        crate_origin(self.tmp.path(), name)
    }

    fn workweave(&self, name: &str) -> PathBuf {
        succeed(
            &["workweave", "create", "--project", "demo", name],
            &self.ws,
        );
        self.tmp
            .path()
            .join(".workweaves")
            .join(format!("demo--{name}"))
    }
}

fn manifest(workspace: &Path) -> PathBuf {
    workspace.join("projects/demo/rwv.toml")
}

fn generated_members(workspace: &Path) -> String {
    std::fs::read_to_string(workspace.join("projects/demo/Cargo.toml")).unwrap()
}

fn hand_add(workspace: &Path, path: &str, url: &str) {
    let mut text = std::fs::read_to_string(manifest(workspace)).unwrap();
    text.push_str(&format!(
        "\n[repositories.\"{path}\"]\ntype = \"git\"\nurl = \"{url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
    ));
    std::fs::write(manifest(workspace), text).unwrap();
}

/// What `rwv doctor` finds in `workspace`.
fn doctor_findings(workspace: &Path) -> String {
    let out = run(&["doctor"], workspace);
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// What `rwv doctor` finds after a plain `rwv member add` of a fresh `beta`, in the
/// primary or, given a workweave name, in that workweave.
fn doctor_after_a_plain_add(workweave: Option<&str>) -> String {
    let control = Weave::new();
    let workspace = match workweave {
        Some(name) => control.workweave(name),
        None => control.ws.clone(),
    };
    let beta = control.origin("beta");
    succeed(&["member", "add", &beta], &workspace);
    doctor_findings(&workspace)
}

#[test]
fn add_over_a_hand_added_entry_clones_it_and_regenerates_in_the_primary() {
    let weave = Weave::new();
    let beta = weave.origin("beta");
    hand_add(&weave.ws, &placed("beta"), &beta);
    let manifest_before = std::fs::read(manifest(&weave.ws)).unwrap();

    let out = succeed(&["member", "add", &beta], &weave.ws);

    assert!(
        stderr_of(&out).contains("already exists in manifest"),
        "{}",
        describe(&out)
    );
    let clone = weave.ws.join(placed("beta"));
    assert!(
        clone.join("Cargo.toml").is_file(),
        "the add must clone the hand-added entry at its placement"
    );
    assert!(
        generated_members(&weave.ws).contains(&placed("beta")),
        "the regeneration must list the hand-added member"
    );
    assert_eq!(std::fs::read(manifest(&weave.ws)).unwrap(), manifest_before);
    assert_eq!(
        doctor_findings(&weave.ws),
        doctor_after_a_plain_add(None),
        "a finished hand edit must leave what a plain add leaves"
    );
}

#[test]
fn add_over_a_hand_added_entry_creates_the_workweave_worktree() {
    let weave = Weave::new();
    let workweave = weave.workweave("feat");
    let beta = weave.origin("beta");
    hand_add(&workweave, &placed("beta"), &beta);

    succeed(&["member", "add", &beta], &workweave);

    let canonical = weave.ws.join(placed("beta"));
    assert!(
        canonical.join(".git").is_dir(),
        "the canonical clone lands in the primary"
    );
    let worktree = workweave.join(placed("beta"));
    assert!(
        worktree.join(".git").is_file() && worktree.join("Cargo.toml").is_file(),
        "the workweave gets a linked worktree of the canonical clone"
    );
    assert!(generated_members(&workweave).contains(&placed("beta")));
    assert!(
        !generated_members(&weave.ws).contains(&placed("beta")),
        "the primary's manifest never named beta, so its generation must not"
    );
    assert_eq!(
        doctor_findings(&workweave),
        doctor_after_a_plain_add(Some("feat")),
        "a finished hand edit must leave what a plain add leaves"
    );
}

#[test]
fn add_refuses_a_url_that_disagrees_with_the_hand_added_entry() {
    let weave = Weave::new();
    let beta = weave.origin("beta");
    let elsewhere = weave.tmp.path().join("elsewhere/origin/beta.git");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let recorded = common::file_url(&elsewhere);
    hand_add(&weave.ws, &placed("beta"), &recorded);
    let manifest_before = std::fs::read(manifest(&weave.ws)).unwrap();

    let out = run(&["member", "add", &beta], &weave.ws);
    let stderr = stderr_of(&out);

    assert!(!out.status.success(), "the add must refuse; {stderr}");
    assert!(
        stderr.contains(&recorded) && stderr.contains(&beta),
        "the refusal must name both URLs; {stderr}"
    );
    assert!(
        stderr.contains("rwv explain occupied-placement"),
        "{stderr}"
    );
    assert!(
        !weave.ws.join(placed("beta")).exists(),
        "a refused add clones nothing"
    );
    assert_eq!(std::fs::read(manifest(&weave.ws)).unwrap(), manifest_before);
}

/// Whether the clone at `clone` is a clone of `url`.
fn clones(clone: &Path, url: &str) -> bool {
    let source: repoweave::manifest::RepoUrl = url.parse().unwrap();
    let wanted = repoweave::registry::resolve_to_clone_info(&source)
        .unwrap()
        .url;
    repoweave::registry::recorded_remotes(
        repoweave::git::git_vcs().as_ref(),
        &repoweave::views::Views::new(),
        clone,
    )
    .unwrap()
    .iter()
    .any(|(_, recorded)| match recorded {
        repoweave::registry::RecordedRemote::Url(url) => url.names_same_remote(&wanted),
        repoweave::registry::RecordedRemote::RelativePath(_) => false,
    })
}

/// An add over an entry the manifest maps to another URL, whose clone is on
/// disk: the delete the refusal names takes the entry and the clone, and the
/// re-run add lands.
#[test]
fn add_over_an_entry_for_another_url_lands_after_the_named_delete() {
    let weave = Weave::new();
    let beta = placed("beta");
    succeed(&["member", "add", &weave.origin("beta")], &weave.ws);
    let replacement = crate_origin(&weave.tmp.path().join("elsewhere"), "beta");

    let out = run(&["member", "add", &replacement], &weave.ws);
    let stderr = stderr_of(&out);
    assert!(
        !out.status.success() && stderr.contains("rwv explain occupied-placement"),
        "{stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "If replacing it is what's intended, first run `rwv member remove {beta} --delete`."
        )),
        "{stderr}"
    );

    succeed(&["member", "remove", &beta, "--delete"], &weave.ws);
    succeed(&["member", "add", &replacement], &weave.ws);
    assert!(clones(&weave.ws.join(&beta), &replacement));
}

/// The same in a workweave, whose clones the primary weave holds: the delete
/// is named for both, and after both the re-run add lands.
#[test]
fn add_in_a_workweave_over_an_entry_for_another_url_lands_after_the_named_deletes() {
    let weave = Weave::new();
    let workweave = weave.workweave("feat");
    let beta = placed("beta");
    succeed(&["member", "add", &weave.origin("beta")], &workweave);
    let replacement = crate_origin(&weave.tmp.path().join("elsewhere"), "beta");

    let out = run(&["member", "add", &replacement], &workweave);
    let stderr = stderr_of(&out);
    assert!(
        !out.status.success() && stderr.contains("rwv explain occupied-placement"),
        "{stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "If replacing it is what's intended, first run `rwv member remove {beta} --delete` here \
             and then `rwv -C {} member remove {beta} --delete` in the primary weave, which \
             holds the clone.",
            common::native(&weave.ws)
        )),
        "{stderr}"
    );

    succeed(&["member", "remove", &beta, "--delete"], &workweave);
    succeed(&["member", "remove", &beta, "--delete"], &weave.ws);
    succeed(&["member", "add", &replacement], &workweave);
    assert!(clones(&weave.ws.join(&beta), &replacement));
    assert!(workweave.join(&beta).join(".git").is_file());
}

/// Typed from outside both weaves, the two lines a refused add prints are
/// each addressed to the workspace they name: the primary's takes the clone
/// out of the primary weave, the workweave's takes out only the workweave's.
#[test]
fn add_typed_outside_a_workweave_prints_each_removal_addressed_to_its_own_workspace() {
    let weave = Weave::new();
    let workweave = weave.workweave("feat");
    let beta = placed("beta");
    succeed(&["member", "add", &weave.origin("beta")], &workweave);
    let replacement = crate_origin(&weave.tmp.path().join("elsewhere"), "beta");
    let outside = weave.tmp.path();

    let out = run(
        &[
            "-C",
            workweave.to_str().unwrap(),
            "member",
            "add",
            &replacement,
        ],
        outside,
    );
    let stderr = stderr_of(&out);
    assert!(!out.status.success(), "{stderr}");
    let in_workweave = common::advised_command(
        &stderr,
        &format!("rwv -C {} member remove", common::native(&workweave)),
    );
    let in_primary = common::advised_command(
        &stderr,
        &format!("rwv -C {} member remove", common::native(&weave.ws)),
    );

    let first = common::run_advised(&in_workweave, outside);
    assert!(first.status.success(), "{}", describe(&first));
    assert!(
        !workweave.join(&beta).exists() && weave.ws.join(&beta).join(".git").is_dir(),
        "the workweave's line removes the workweave's checkout and leaves the primary's clone"
    );
    let second = common::run_advised(&in_primary, outside);
    assert!(second.status.success(), "{}", describe(&second));
    assert!(
        !weave.ws.join(&beta).exists(),
        "the primary's line removes the primary's clone"
    );
}

/// The weave root's top-level symlinks.
fn root_links(ws: &Path) -> Vec<String> {
    let mut links: Vec<String> = std::fs::read_dir(ws)
        .unwrap()
        .flatten()
        .filter(|e| e.path().symlink_metadata().unwrap().is_symlink())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    links.sort();
    links
}

#[test]
fn re_running_add_new_with_the_same_address_repairs_the_surfacing() {
    let weave = Weave::new();
    let root = weave.tmp.path().join("upstreams");
    std::fs::create_dir_all(&root).unwrap();
    let root_param = format!("root={}", root.display());
    let args = [
        "member",
        "add",
        "local/acme/fresh",
        "--new",
        "--param",
        &root_param,
    ];
    succeed(&args, &weave.ws);
    assert!(
        weave.ws.join("local/acme/fresh/.git").is_dir(),
        "fixture: the creation materializes the member"
    );
    let surfaced = root_links(&weave.ws);
    assert!(
        !surfaced.is_empty(),
        "fixture: the weave must have surfaced something to lose"
    );
    for name in &surfaced {
        std::fs::remove_file(weave.ws.join(name)).unwrap();
    }

    let again = succeed(&args, &weave.ws);

    assert!(
        stderr_of(&again).contains("already exists in manifest"),
        "{}",
        describe(&again)
    );
    assert_eq!(root_links(&weave.ws), surfaced);
}

fn hand_remove(workspace: &Path, path: &str) {
    let gone = repoweave::manifest::RepoPath::new(path).unwrap();
    let listed = repoweave::manifest::Manifest::edit_file(&manifest(workspace), |m| {
        m.remove_repo(&gone);
    })
    .unwrap();
    assert!(
        !listed.contains_repo(&gone),
        "fixture: the manifest lists the entry being hand-removed"
    );
}

#[test]
fn remove_over_a_hand_removed_entry_regenerates_and_keeps_the_clone_in_the_primary() {
    let weave = Weave::new();
    let alpha = placed("alpha");
    hand_remove(&weave.ws, &alpha);
    assert!(
        generated_members(&weave.ws).contains(&alpha),
        "fixture: a hand edit alone regenerates nothing"
    );
    let manifest_before = std::fs::read(manifest(&weave.ws)).unwrap();

    let out = succeed(&["member", "remove", &alpha], &weave.ws);

    assert!(
        stderr_of(&out).contains("already out of the manifest"),
        "{}",
        describe(&out)
    );
    assert!(!generated_members(&weave.ws).contains(&alpha));
    assert!(weave.ws.join(&alpha).join(".git").is_dir());
    assert_eq!(std::fs::read(manifest(&weave.ws)).unwrap(), manifest_before);
}

#[test]
fn remove_delete_over_a_hand_removed_entry_deletes_the_clone_in_the_primary() {
    let weave = Weave::new();
    let alpha = placed("alpha");
    hand_remove(&weave.ws, &alpha);

    succeed(&["member", "remove", &alpha, "--delete"], &weave.ws);

    assert!(!weave.ws.join(&alpha).exists());
    assert!(!generated_members(&weave.ws).contains(&alpha));
}

#[test]
fn remove_over_a_hand_removed_entry_in_a_workweave_keeps_then_deletes_its_worktree() {
    let weave = Weave::new();
    let workweave = weave.workweave("feat");
    let alpha = placed("alpha");
    hand_remove(&workweave, &alpha);

    succeed(&["member", "remove", &alpha], &workweave);
    assert!(!generated_members(&workweave).contains(&alpha));
    assert!(workweave.join(&alpha).join(".git").is_file());

    succeed(&["member", "remove", &alpha, "--delete"], &workweave);
    assert!(!workweave.join(&alpha).exists());
    assert!(
        weave.ws.join(&alpha).join(".git").is_dir(),
        "a workweave's delete removes its own worktree, never the canonical clone"
    );
}

#[test]
fn remove_delete_in_a_workweave_removes_its_worktree_and_never_the_canonical_clone() {
    let weave = Weave::new();
    let workweave = weave.workweave("feat");
    let alpha = placed("alpha");

    succeed(&["member", "remove", &alpha, "--delete"], &workweave);

    assert!(!workweave.join(&alpha).exists());
    assert!(weave.ws.join(&alpha).join(".git").is_dir());
    assert!(generated_members(&weave.ws).contains(&alpha));
    assert!(!generated_members(&workweave).contains(&alpha));
}

/// `rwv member remove <alpha> --delete` in `workspace` refuses with `token`,
/// leaving `rwv.toml` and the checkout as they were, and speaking of remove
/// rather than of the sync that shares its guards.
fn assert_delete_refused(workspace: &Path, token: &str) -> String {
    let alpha = placed("alpha");
    let manifest_before = std::fs::read(manifest(workspace)).unwrap();

    let out = run(&["member", "remove", &alpha, "--delete"], workspace);
    let stderr = stderr_of(&out);

    assert!(!out.status.success(), "the delete must refuse; {stderr}");
    assert!(
        stderr.trim_end().ends_with(&format!("rwv explain {token}")),
        "{stderr}"
    );
    assert_eq!(std::fs::read(manifest(workspace)).unwrap(), manifest_before);
    assert!(workspace.join(&alpha).exists());
    assert!(
        !stderr.contains("dropped from lock") && !stderr.contains("re-run sync"),
        "{stderr}"
    );
    stderr
}

fn commit_in(checkout: &Path) {
    common::git_in(checkout, &["config", "user.email", "test@test.com"]);
    common::git_in(checkout, &["config", "user.name", "Test"]);
    std::fs::write(checkout.join("NEW"), "unique\n").unwrap();
    common::git_in(checkout, &["add", "NEW"]);
    common::git_in(checkout, &["commit", "-qm", "unique"]);
}

#[test]
fn remove_delete_refuses_a_dirty_clone_in_the_primary() {
    let weave = Weave::new();
    std::fs::write(weave.ws.join(placed("alpha")).join("src/lib.rs"), "dirty\n").unwrap();
    let stderr = assert_delete_refused(&weave.ws, "edits");
    assert!(
        stderr.contains(&format!(
            "re-run `rwv member remove {} --delete`",
            placed("alpha")
        )),
        "{stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "rwv member remove: {}: edits dirty\n    src/lib.rs\n",
            placed("alpha")
        )),
        "{stderr}"
    );
}

#[test]
fn remove_delete_refuses_a_dirty_worktree_in_a_workweave() {
    let weave = Weave::new();
    let workweave = weave.workweave("feat");
    std::fs::write(
        workweave.join(placed("alpha")).join("src/lib.rs"),
        "dirty\n",
    )
    .unwrap();
    let stderr = assert_delete_refused(&workweave, "edits");
    assert!(
        stderr.contains(&format!(
            "re-run `rwv member remove {} --delete`",
            placed("alpha")
        )),
        "{stderr}"
    );
}

#[test]
fn remove_delete_refuses_a_clone_with_unpushed_commits_in_the_primary() {
    let weave = Weave::new();
    commit_in(&weave.ws.join(placed("alpha")));
    let stderr = assert_delete_refused(&weave.ws, "dropped-repo-has-unique-commits");
    assert!(
        stderr.contains(&format!(
            "re-run `rwv member remove {} --delete`",
            placed("alpha")
        )),
        "{stderr}"
    );
}

#[test]
fn remove_delete_refuses_a_worktree_with_unique_commits_in_a_workweave() {
    let weave = Weave::new();
    let workweave = weave.workweave("feat");
    common::git_in(
        workweave.join(placed("alpha")),
        &["checkout", "-q", "--detach"],
    );
    commit_in(&workweave.join(placed("alpha")));
    let stderr = assert_delete_refused(&workweave, "dropped-repo-has-unique-commits");
    assert!(
        stderr.contains(&format!(
            "re-run `rwv member remove {} --delete`",
            placed("alpha")
        )),
        "{stderr}"
    );
}

#[test]
fn remove_delete_over_a_hand_removed_entry_refuses_a_clone_another_project_lists() {
    let weave = Weave::new();
    let alpha = placed("alpha");
    let other = weave.ws.join("projects/other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::copy(manifest(&weave.ws), other.join("rwv.toml")).unwrap();
    hand_remove(&weave.ws, &alpha);
    assert_delete_refused(&weave.ws, "shared-clone-referenced");
}

#[test]
fn remove_refuses_a_path_whose_clone_another_project_lists() {
    let weave = Weave::new();
    let beta_url = weave.origin("beta");
    let beta = placed("beta");
    let other = weave.ws.join("projects/other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(
        other.join("rwv.toml"),
        format!(
            "[repositories.\"{beta}\"]\ntype = \"git\"\nurl = \"{beta_url}\"\nbranch = \"main\"\nrole = \"owned\"\n"
        ),
    )
    .unwrap();
    let clone = weave.ws.join(&beta);
    std::fs::create_dir_all(clone.parent().unwrap()).unwrap();
    common::git_in(
        &weave.ws,
        &["clone", "-q", &beta_url, clone.to_str().unwrap()],
    );

    let out = run(&["member", "remove", &beta, "--delete"], &weave.ws);
    let stderr = stderr_of(&out);

    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr
            .trim_end()
            .ends_with("rwv explain repo-not-in-manifest"),
        "{stderr}"
    );
    assert!(clone.join(".git").is_dir());
}

#[test]
fn remove_refuses_a_path_that_holds_nothing() {
    let weave = Weave::new();
    let out = run(&["member", "remove", "local/origin/ghost"], &weave.ws);
    let stderr = stderr_of(&out);
    assert!(!out.status.success(), "{stderr}");
    assert!(
        stderr
            .trim_end()
            .ends_with("rwv explain repo-not-in-manifest"),
        "{stderr}"
    );
}

/// Put a directory where `workspace`'s surfaced `Cargo.lock` link belongs,
/// which no regeneration may take over, so the next add refuses before its
/// install hooks.
fn occupy_cargo_lock(workspace: &Path) {
    let link = workspace.join("Cargo.lock");
    assert!(
        link.symlink_metadata().unwrap().is_symlink(),
        "fixture: the weave surfaces a Cargo.lock link"
    );
    std::fs::remove_file(&link).unwrap();
    std::fs::create_dir(&link).unwrap();
    std::fs::write(link.join("mine"), "# not rwv's\n").unwrap();
}

fn vacate_cargo_lock(workspace: &Path) {
    std::fs::remove_dir_all(workspace.join("Cargo.lock")).unwrap();
}

fn refused(args: &[&str], workspace: &Path) -> String {
    let out = run(args, workspace);
    let stderr = stderr_of(&out);
    assert!(
        !out.status.success(),
        "`rwv {}` must refuse; {stderr}",
        args.join(" ")
    );
    assert!(
        stderr
            .trim_end()
            .ends_with("rwv explain surfacing-path-occupied"),
        "{stderr}"
    );
    stderr
}

#[test]
fn a_refused_url_add_names_the_clone_it_keeps_and_the_command_that_removes_it() {
    let weave = Weave::new();
    let beta_url = weave.origin("beta");
    let beta = placed("beta");
    occupy_cargo_lock(&weave.ws);

    let stderr = refused(&["member", "add", &beta_url], &weave.ws);

    let clone = common::under(&weave.ws, &beta);
    assert!(
        clone.join(".git").is_dir(),
        "the clone is kept for a re-run"
    );
    assert!(
        common::says(
            &stderr,
            &format!("kept the clone it made at {}", clone.display())
        ) && stderr.contains(&format!("`rwv member add {beta_url}` reuses it"))
            && stderr.contains(&format!(
                "`rwv member remove {beta} --delete` in the primary weave"
            )),
        "{stderr}"
    );

    vacate_cargo_lock(&weave.ws);
    succeed(&["member", "remove", &beta, "--delete"], &weave.ws);
    assert!(!clone.exists(), "the named command removes what was named");
}

#[test]
fn a_url_add_refused_over_a_malformed_setting_names_the_fix_before_the_remove() {
    let weave = Weave::new();
    let beta_url = weave.origin("beta");
    let beta = placed("beta");
    let pristine = std::fs::read_to_string(manifest(&weave.ws)).unwrap();
    std::fs::write(
        manifest(&weave.ws),
        format!("{pristine}\n[integrations.go-work]\ngo-version = 1.22\n"),
    )
    .unwrap();

    let out = run(&["member", "add", &beta_url], &weave.ws);
    let stderr = stderr_of(&out);
    assert!(!out.status.success(), "{}", describe(&out));
    let clone = common::under(&weave.ws, &beta);
    assert!(
        clone.join(".git").is_dir()
            && common::says(
                &stderr,
                &format!(
                    "kept the clone it made at {}: once the cause below is fixed",
                    clone.display()
                )
            ),
        "{stderr}"
    );

    let early = run(&["member", "remove", &beta, "--delete"], &weave.ws);
    assert!(
        !early.status.success() && clone.exists(),
        "the order the advice names is the one that works; {}",
        describe(&early)
    );
    let advised = common::advised_command(&stderr, "rwv integration set")
        .replace("<name>", "go-work")
        .replace("<key>", "go-version")
        .replace("<value>", "\"1.22\"");
    let set = common::run_advised(&advised, &weave.ws);
    assert!(set.status.success(), "`{advised}`: {}", describe(&set));
    let again = run(&["member", "add", &beta_url], &weave.ws);
    assert!(again.status.success(), "{}", describe(&again));
    assert!(clone.join(".git").is_dir(), "{stderr}");
}

#[test]
fn a_refused_url_add_in_a_workweave_names_its_worktree_and_its_clone() {
    let weave = Weave::new();
    let workweave = weave.workweave("feat");
    let beta_url = weave.origin("beta");
    let beta = placed("beta");
    occupy_cargo_lock(&workweave);

    let stderr = refused(&["member", "add", &beta_url], &workweave);

    let worktree = common::under(&workweave, &beta);
    let clone = common::under(&weave.ws, &beta);
    assert!(worktree.join(".git").is_file() && clone.join(".git").is_dir());
    assert!(
        common::says(
            &stderr,
            &format!(
                "kept the checkout it made at {}: once the cause below is fixed",
                worktree.display()
            )
        ) && stderr.contains(&format!(
            "`rwv member remove {beta} --delete` in this workweave"
        )) && common::says(
            &stderr,
            &format!("kept the clone it made at {}", clone.display())
        ) && stderr.contains(&format!(
            "`rwv -C {} member remove {beta} --delete` in the primary weave removes it once \
             that checkout is removed",
            common::native(&weave.ws)
        )),
        "{stderr}"
    );

    vacate_cargo_lock(&workweave);
    succeed(&["member", "remove", &beta, "--delete"], &workweave);
    assert!(!worktree.exists());
    succeed(&["member", "remove", &beta, "--delete"], &weave.ws);
    assert!(
        !clone.exists(),
        "the command named for the clone removes it once the worktree is gone"
    );
}

/// The branch a workweave's `remove --delete` deletes is one holding nothing
/// the workweave's parent or the primary weave lacks: a commit made on it and
/// then left by the worktree keeps the branch in place.
#[test]
fn remove_delete_in_a_workweave_keeps_its_branch_when_it_holds_commits() {
    let weave = Weave::new();
    let workweave = weave.workweave("feat");
    let beta_url = weave.origin("beta");
    let beta = placed("beta");
    succeed(&["member", "add", &beta_url], &workweave);
    let worktree = workweave.join(&beta);
    let clone = weave.ws.join(&beta);
    std::fs::write(worktree.join("later.txt"), "later\n").unwrap();
    common::git_in(&worktree, &["add", "later.txt"]);
    common::git_in(&worktree, &["commit", "-qm", "later"]);
    let kept = common::git_in(&worktree, &["rev-parse", "HEAD"]);
    common::git_in(&worktree, &["checkout", "-q", "--detach", "origin/main"]);

    let out = succeed(&["member", "remove", &beta, "--delete"], &workweave);

    assert!(!worktree.exists());
    let stderr = stderr_of(&out);
    assert!(
        stderr.contains("branch demo--feat holds commits no baseline contains"),
        "{}",
        describe(&out)
    );
    assert_eq!(common::git_in(&clone, &["rev-parse", "demo--feat"]), kept);
    let out = run(&["member", "remove", &beta, "--delete"], &weave.ws);
    assert!(
        !out.status.success()
            && stderr_of(&out).contains("holds what no remote has: branch demo--feat"),
        "the branch still holds commits only the clone has; {}",
        describe(&out)
    );
    assert!(clone.join(".git").is_dir());
}

#[test]
fn a_refused_adopt_in_a_workweave_names_only_the_worktree_it_made() {
    let weave = Weave::new();
    let workweave = weave.workweave("feat");
    let beta_url = weave.origin("beta");
    let beta = placed("beta");
    let clone = weave.ws.join(&beta);
    std::fs::create_dir_all(clone.parent().unwrap()).unwrap();
    common::git_in(
        &weave.ws,
        &["clone", "-q", &beta_url, clone.to_str().unwrap()],
    );
    occupy_cargo_lock(&workweave);

    let stderr = refused(&["member", "add", "--adopt", &beta], &workweave);

    let worktree = common::under(&workweave, &beta);
    assert!(
        common::says(
            &stderr,
            &format!("kept the checkout it made at {}", worktree.display())
        ),
        "{stderr}"
    );
    assert!(
        !stderr.contains("kept the clone"),
        "the clone was there before the add; {stderr}"
    );
}

#[test]
fn a_refused_url_add_over_an_existing_clone_names_nothing() {
    let weave = Weave::new();
    let beta_url = weave.origin("beta");
    let clone = weave.ws.join(placed("beta"));
    std::fs::create_dir_all(clone.parent().unwrap()).unwrap();
    common::git_in(
        &weave.ws,
        &["clone", "-q", &beta_url, clone.to_str().unwrap()],
    );
    occupy_cargo_lock(&weave.ws);

    let stderr = refused(&["member", "add", &beta_url], &weave.ws);

    assert!(!stderr.contains("kept the"), "{stderr}");
    assert!(clone.join(".git").is_dir());
}

#[test]
fn a_refused_add_new_takes_back_its_upstream_and_its_member() {
    let weave = Weave::new();
    let root = weave.tmp.path().join("upstreams");
    std::fs::create_dir_all(&root).unwrap();
    let root_param = format!("root={}", root.display());
    occupy_cargo_lock(&weave.ws);

    let stderr = refused(
        &[
            "member",
            "add",
            "local/acme/fresh",
            "--new",
            "--param",
            &root_param,
        ],
        &weave.ws,
    );

    let upstream = common::under(&root, "acme/fresh");
    let member = common::under(&weave.ws, "local/acme/fresh");
    assert!(
        !upstream.exists() && !root.join("acme").exists(),
        "the bare upstream and the directory made for it are gone"
    );
    assert!(!member.exists() && !weave.ws.join("local/acme").exists());
    assert!(root.is_dir(), "the root existed before the add");
    assert!(
        common::says(&stderr, &format!("removed {}", upstream.display()))
            && common::says(&stderr, &format!("removed {}", member.display())),
        "{stderr}"
    );
}

/// An upstream already under `--param root` whose HEAD is detached gives the
/// member cloned from it the same HEAD. The member is removed with the rest of
/// the refused add, so the refusal names the upstream and the repair there,
/// and once that is made the re-run add lands.
#[test]
fn a_detached_upstream_refuses_add_new_naming_the_upstream_to_repair() {
    let weave = Weave::new();
    let root = weave.tmp.path().join("upstreams");
    let upstream = common::under(&root, "acme/fresh");
    std::fs::create_dir_all(&upstream).unwrap();
    common::git_in(&upstream, &["init", "-q", "--bare", "-b", "main"]);
    let seed = weave.tmp.path().join("seed-fresh");
    common::git_in(
        weave.tmp.path(),
        &[
            "clone",
            "-q",
            upstream.to_str().unwrap(),
            seed.to_str().unwrap(),
        ],
    );
    for message in ["first", "second"] {
        common::git_in(&seed, &["commit", "-q", "--allow-empty", "-m", message]);
    }
    common::git_in(&seed, &["push", "-q", "origin", "main"]);
    let first = common::git_in(&upstream, &["rev-parse", "main~1"]);
    common::git_in(&upstream, &["update-ref", "--no-deref", "HEAD", &first]);
    let root_param = format!("root={}", root.display());
    let args = [
        "member",
        "add",
        "local/acme/fresh",
        "--new",
        "--param",
        &root_param,
    ];

    let out = run(&args, &weave.ws);
    let stderr = stderr_of(&out);

    let member = common::under(&weave.ws, "local/acme/fresh");
    assert!(!out.status.success(), "{stderr}");
    assert!(
        common::says(&stderr, &format!("removed {}", member.display())) && !member.exists(),
        "fixture: the refused add took back the member it cloned; {stderr}"
    );
    assert!(
        stderr.contains(&format!(
            "`git -C {} symbolic-ref HEAD refs/heads/<branch>`",
            repoweave::path_spelling::command_word(&upstream)
        )),
        "{stderr}"
    );

    common::git_in(&upstream, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    succeed(&args, &weave.ws);
    common::assert_on_branch(&member, "main");
}

/// A `PATH` holding `git` and a `cargo` that fails every command.
#[cfg(unix)]
fn failing_cargo_path(bin: &Path) -> std::ffi::OsString {
    let path = common::cargo_stand_in_path(bin);
    let cargo = bin.join("cargo");
    common::write_executable(
        &cargo,
        "#!/bin/sh\necho 'stand-in cargo: failing' >&2\nexit 1\n",
    );

    path
}

#[cfg(unix)]
#[test]
fn a_failed_install_hook_leaves_the_add_standing_and_says_so() {
    let weave = Weave::new();
    let beta_url = weave.origin("beta");
    let beta = placed("beta");
    let path = failing_cargo_path(&weave.tmp.path().join("failing-bin"));

    let out = common::rwv()
        .args(["member", "add", &beta_url])
        .current_dir(&weave.ws)
        .env("PATH", &path)
        .output()
        .unwrap();
    let stderr = stderr_of(&out);

    assert!(
        out.status.success(),
        "a failed install hook does not fail the add; {stderr}"
    );
    assert!(
        stderr.contains("stand-in cargo: failing"),
        "fixture: the failure is the install hook's; {stderr}"
    );
    assert!(
        stderr.contains("cargo-workspace: the install hook failed")
            && stderr.contains("`rwv materialize`")
            && stderr.contains("`rwv integration set cargo-workspace install false`"),
        "{stderr}"
    );
    assert!(
        std::fs::read_to_string(manifest(&weave.ws))
            .unwrap()
            .contains(&beta),
        "the manifest edit stands"
    );
    assert!(generated_members(&weave.ws).contains(&beta));
    assert!(
        !stderr.contains("kept the"),
        "a standing member is not residue; {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn a_failed_install_hook_after_add_new_keeps_what_it_created() {
    let weave = Weave::new();
    let root = weave.tmp.path().join("upstreams");
    std::fs::create_dir_all(&root).unwrap();
    let root_param = format!("root={}", root.display());
    let path = failing_cargo_path(&weave.tmp.path().join("failing-bin"));

    let out = common::rwv()
        .args([
            "member",
            "add",
            "local/acme/fresh",
            "--new",
            "--param",
            &root_param,
        ])
        .current_dir(&weave.ws)
        .env("PATH", &path)
        .output()
        .unwrap();
    let stderr = stderr_of(&out);

    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("the install hook failed"), "{stderr}");
    assert!(
        root.join("acme/fresh").is_dir() && weave.ws.join("local/acme/fresh/.git").is_dir(),
        "the manifest lists the member, so nothing it created is taken back; {stderr}"
    );
}

#[test]
fn a_url_add_refused_before_its_hooks_converges_on_a_rerun_reusing_its_checkouts() {
    let weave = Weave::new();
    let workweave = weave.workweave("feat");
    let beta_url = weave.origin("beta");
    let beta = placed("beta");
    occupy_cargo_lock(&workweave);
    refused(&["member", "add", &beta_url], &workweave);
    let clone = weave.ws.join(&beta);
    let worktree = workweave.join(&beta);
    std::fs::write(clone.join("kept-clone"), "").unwrap();
    std::fs::write(worktree.join("kept-worktree"), "").unwrap();
    vacate_cargo_lock(&workweave);

    let out = succeed(&["member", "add", &beta_url], &workweave);

    let stderr = stderr_of(&out);
    assert!(stderr.contains("skipping clone"), "{stderr}");
    assert!(
        clone.join("kept-clone").exists() && worktree.join("kept-worktree").exists(),
        "the re-run reuses the clone and the worktree the refused run made"
    );
    assert!(std::fs::read_to_string(manifest(&workweave))
        .unwrap()
        .contains(&beta));
    assert!(generated_members(&workweave).contains(&beta));
    assert!(workweave
        .join("Cargo.lock")
        .symlink_metadata()
        .unwrap()
        .is_symlink());
}

#[test]
fn a_materialize_refused_over_a_malformed_setting_is_repaired_by_the_integration_set_it_names() {
    let weave = Weave::new();
    let pristine = std::fs::read_to_string(manifest(&weave.ws)).unwrap();
    std::fs::write(
        manifest(&weave.ws),
        format!("{pristine}\n[integrations.go-work]\ngo-version = 1.22\n"),
    )
    .unwrap();

    let refused = run(&["materialize"], &weave.ws);
    let stderr = stderr_of(&refused);
    assert!(!refused.status.success(), "{}", describe(&refused));
    let advised = common::advised_command(&stderr, "rwv integration set")
        .replace("<name>", "go-work")
        .replace("<key>", "go-version")
        .replace("<value>", "\"1.22\"");
    let set = common::run_advised(&advised, &weave.ws);
    assert!(set.status.success(), "`{advised}`: {}", describe(&set));

    let again = run(&["materialize"], &weave.ws);
    assert!(again.status.success(), "{}", describe(&again));
}
