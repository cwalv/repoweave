//! A member a workweave's lock pins, that the workweave has no worktree for —
//! added to its manifest after the workweave was made, created with
//! `rwv member add --new` before it had a commit, or arriving by sync.
//!
//!   - doctor reports it as `workweave-drift`, and only as that;
//!   - `rwv doctor --fix` creates it when the canonical clone holds the pinned
//!     revision, and `rwv fetch` when the canonical clone is not on disk;
//!   - afterwards `rwv fetch` and `rwv doctor` agree;
//!   - sync brings a member the source added, at the source's pin, and a
//!     land replay does not park on a member the target lacks.

use assert_cmd::Command as AssertCommand;
use std::path::{Path, PathBuf};

use crate::common;

const OWNED_PATH: &str = "github/org/owned";
const LATE_PATH: &str = "github/org/late";
const PROJECT: &str = "app";

fn rwv() -> AssertCommand {
    common::rwv()
}

fn init_repo(path: &Path, file: &str) -> String {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "-b", "main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    std::fs::write(path.join(file), format!("{file}\n")).unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
    common::git_in(path, &["rev-parse", "HEAD"])
}

fn manifest_entry(path: &str, url: &Path, role: &str) -> String {
    format!(
        "history = \"linear\"\n[repositories.\"{path}\"]\ntype = \"git\"\nurl = \"file://{url}\"\nbranch = \"main\"\nrole = \"{role}\"\n",
        url = common::url_path(url),
    )
}

/// Append `path` to the manifest and lock in `project_dir` and commit both.
fn add_to_project(project_dir: &Path, path: &str, url: &Path, role: &str, pin: &str) {
    let manifest_path = project_dir.join("rwv.toml");
    let manifest = std::fs::read_to_string(&manifest_path).unwrap();
    std::fs::write(
        &manifest_path,
        format!("{manifest}\n{}", manifest_entry(path, url, role)),
    )
    .unwrap();
    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(project_dir.join("rwv.lock")).unwrap())
            .unwrap();
    let mut rows: Vec<(String, String, String)> = lock["repositories"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(p, e)| {
            (
                p.clone(),
                e["url"].as_str().unwrap().to_owned(),
                e["version"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    rows.push((path.to_owned(), common::file_url(url), pin.to_owned()));
    let rows: Vec<(&str, &str, &str)> = rows
        .iter()
        .map(|(p, u, v)| (p.as_str(), u.as_str(), v.as_str()))
        .collect();
    common::fixture_lock(project_dir, &rows);
    common::git_in(project_dir, &["add", "rwv.toml", "rwv.lock"]);
    common::git_in(project_dir, &["commit", "-m", &format!("add {path}")]);
}

struct Weave {
    tmp: PathBuf,
    primary: PathBuf,
}

impl Weave {
    fn project_dir(&self) -> PathBuf {
        self.primary.join("projects").join(PROJECT)
    }

    fn workweave(&self, name: &str) -> PathBuf {
        self.tmp
            .join(".workweaves")
            .join(format!("{PROJECT}--{name}"))
    }

    fn create(&self, name: &str, from: Option<&Path>) -> PathBuf {
        let mut cmd = rwv();
        cmd.args(["workweave", "create", "--project", PROJECT, name]);
        cmd.current_dir(from.unwrap_or(&self.primary))
            .assert()
            .success();
        self.workweave(name)
    }
}

/// A primary weave with one owned member, committed and locked.
fn make_weave(tmp: &Path) -> Weave {
    let primary = tmp.join("primary");
    std::fs::create_dir_all(primary.join("github/org")).unwrap();
    let owned = primary.join(OWNED_PATH);
    let owned_pin = init_repo(&owned, "OWNED");
    let project_dir = primary.join("projects").join(PROJECT);
    init_repo(&project_dir, "PLACEHOLDER");
    common::set_up_lock_driver(&project_dir);
    std::fs::write(
        project_dir.join("rwv.toml"),
        manifest_entry(OWNED_PATH, &owned, "owned"),
    )
    .unwrap();
    common::fixture_lock(
        &project_dir,
        &[(OWNED_PATH, common::file_url(&owned).as_str(), &owned_pin)],
    );
    common::git_in(
        &project_dir,
        &["add", ".gitattributes", "rwv.toml", "rwv.lock"],
    );
    common::git_in(&project_dir, &["commit", "-m", "lock: initial"]);
    common::record_trunk(&project_dir);
    std::fs::write(primary.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
    Weave {
        tmp: tmp.to_path_buf(),
        primary,
    }
}

fn store_of(checkout: &Path) -> PathBuf {
    let common_dir = common::git_in(checkout, &["rev-parse", "--git-common-dir"]);
    repoweave::path_spelling::resolve(&checkout.join(common_dir)).unwrap()
}

/// `checkout` is a linked worktree of `canonical` at `pin`, on `branch` for a
/// member of an `owned` or `fork` role and detached for a `dependency` or
/// `reference` one, whose branch the primary has checked out.
fn assert_worktree_at(checkout: &Path, canonical: &Path, role: &str, branch: &str, pin: &str) {
    assert!(
        checkout.join(".git").is_file(),
        "{} must be a linked worktree",
        checkout.display()
    );
    assert_eq!(
        store_of(checkout),
        repoweave::path_spelling::resolve(&canonical.join(".git")).unwrap(),
        "{} must link into the canonical clone's store",
        checkout.display()
    );
    let expected = match role {
        "dependency" | "reference" => None,
        _ => Some(branch),
    };
    assert_eq!(common::checkout_ref(checkout).as_deref(), expected);
    assert_eq!(common::git_in(checkout, &["rev-parse", "HEAD"]), pin);
}

/// The findings `rwv doctor --json` reports about `path` that speak to whether
/// the workspace has its checkout, as `kind` or `kind/sub_kind`.
fn findings_about(workspace: &Path, path: &str) -> Vec<String> {
    let out = rwv()
        .args(["doctor", "--json"])
        .current_dir(workspace)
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
        .filter(|v| v["path"] == path)
        .filter(|v| {
            [
                "workweave-drift",
                "dangling-reference",
                "stale-lock",
                "unresolvable-lock-entry",
                "head-unreadable",
            ]
            .contains(&v["kind"].as_str().unwrap())
        })
        .map(|v| match v["sub_kind"].as_str() {
            Some(sub) => format!("{}/{sub}", v["kind"].as_str().unwrap()),
            None => v["kind"].as_str().unwrap().to_owned(),
        })
        .collect()
}

fn run(cmd: &[&str], dir: &Path) -> std::process::Output {
    rwv().args(cmd).current_dir(dir).output().unwrap()
}

fn describe(out: &std::process::Output) -> String {
    format!(
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn a_late_added_member_of_each_role_is_created_by_doctor_fix() {
    for role in ["owned", "dependency", "reference"] {
        let tmp = common::tempdir().unwrap();
        let weave = make_weave(tmp.path());
        let seat = weave.create("seat", None);

        let canonical = weave.primary.join(LATE_PATH);
        let pin = init_repo(&canonical, "LATE");
        add_to_project(&weave.project_dir(), LATE_PATH, &canonical, role, &pin);
        add_to_project(
            &seat.join("projects").join(PROJECT),
            LATE_PATH,
            &canonical,
            role,
            &pin,
        );

        assert_eq!(
            findings_about(&seat, LATE_PATH),
            vec!["workweave-drift/missing".to_owned()],
            "role {role}: doctor reports the gap once, as the finding whose repair \
             applies — never also as a dangling reference whose remedy is fetch"
        );
        let report = run(&["doctor"], &seat);
        assert_eq!(
            report.status.code(),
            Some(1),
            "role {role}: {}",
            describe(&report)
        );

        let fixed = run(&["doctor", "--fix"], &seat);
        assert!(fixed.status.success(), "role {role}: {}", describe(&fixed));
        assert_worktree_at(&seat.join(LATE_PATH), &canonical, role, "app--seat", &pin);

        let fetched = run(&["update"], &seat);
        assert!(
            fetched.status.success(),
            "role {role}: {}",
            describe(&fetched)
        );
        assert_eq!(
            findings_about(&seat, LATE_PATH),
            Vec::<String>::new(),
            "role {role}: fetch and doctor agree"
        );
        assert_worktree_at(&seat.join(LATE_PATH), &canonical, role, "app--seat", &pin);
    }
}

#[test]
fn a_late_added_member_whose_canonical_clone_is_not_on_disk_is_created_by_fetch() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let seat = weave.create("seat", None);

    let source = tmp.path().join("source-late");
    let pin = init_repo(&source, "LATE");
    let upstream = tmp.path().join("upstream-late.git");
    common::git_in(
        tmp.path(),
        &[
            "clone",
            "--bare",
            &source.to_string_lossy(),
            &upstream.to_string_lossy(),
        ],
    );
    add_to_project(
        &seat.join("projects").join(PROJECT),
        LATE_PATH,
        &upstream,
        "reference",
        &pin,
    );

    assert_eq!(
        findings_about(&seat, LATE_PATH),
        vec!["workweave-drift/missing-unfetched".to_owned()]
    );
    let fixed = run(&["doctor", "--fix"], &seat);
    assert_eq!(fixed.status.code(), Some(1), "{}", describe(&fixed));
    let canonical = weave.primary.join(LATE_PATH);
    assert!(
        !canonical.exists() && !seat.join(LATE_PATH).exists(),
        "doctor --fix never clones; that is fetch's, behind the network"
    );

    let fetched = run(&["update"], &seat);
    assert!(fetched.status.success(), "{}", describe(&fetched));
    assert_worktree_at(
        &seat.join(LATE_PATH),
        &canonical,
        "reference",
        "app--seat",
        &pin,
    );
    assert_eq!(
        findings_about(&seat, LATE_PATH),
        Vec::<String>::new(),
        "fetch and doctor agree"
    );
}

#[test]
fn a_reference_member_arriving_by_sync_is_a_worktree_on_its_declared_branch() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let seat = weave.create("seat", None);

    let canonical = weave.primary.join(LATE_PATH);
    init_repo(&canonical, "LATE");
    let pin = common::git_in(&canonical, &["rev-parse", "HEAD"]);
    add_to_project(
        &weave.project_dir(),
        LATE_PATH,
        &canonical,
        "reference",
        &pin,
    );
    std::fs::write(canonical.join("AHEAD"), "a\n").unwrap();
    common::git_in(&canonical, &["add", "AHEAD"]);
    common::git_in(&canonical, &["commit", "-m", "ahead of the pin"]);
    let ahead = common::git_in(&canonical, &["rev-parse", "HEAD"]);
    common::git_in(&canonical, &["checkout", "-q", &pin]);

    let synced = run(&["sync"], &seat);
    assert!(synced.status.success(), "{}", describe(&synced));

    let checkout = seat.join(LATE_PATH);
    assert_eq!(
        store_of(&checkout),
        repoweave::path_spelling::resolve(&canonical.join(".git")).unwrap(),
        "the member must be a worktree of the canonical clone's store"
    );
    assert_eq!(
        common::checkout_ref(&checkout).as_deref(),
        Some("main"),
        "a reference member sits on its declared branch where that branch reaches the pin \
         and no other workspace has it checked out"
    );
    assert_eq!(common::git_in(&checkout, &["rev-parse", "HEAD"]), ahead);
    let lock =
        std::fs::read_to_string(seat.join("projects").join(PROJECT).join("rwv.lock")).unwrap();
    assert!(
        lock.contains(&pin),
        "the workweave's lock pins the member where the source's does; lock:\n{lock}"
    );
}

#[test]
fn a_land_does_not_park_on_a_member_its_target_lacks() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let parent = weave.create("parent", None);
    let child = weave.create("child", Some(&parent));

    let canonical = weave.primary.join(LATE_PATH);
    let pin = init_repo(&canonical, "LATE");
    add_to_project(
        &parent.join("projects").join(PROJECT),
        LATE_PATH,
        &canonical,
        "reference",
        &pin,
    );
    assert!(
        !parent.join(LATE_PATH).exists(),
        "fixture: the target lacks it"
    );

    let landed = run(&["land"], &child);
    assert!(
        landed.status.success(),
        "land must land rather than park on a member the target lacks; {}",
        describe(&landed)
    );
    assert!(
        !child.join(".rwv-op").exists() && !parent.join(common::OP_LEASE).exists(),
        "no op may be left parked"
    );
    assert_worktree_at(
        &child.join(LATE_PATH),
        &canonical,
        "reference",
        "app--child",
        &pin,
    );
    assert_worktree_at(
        &parent.join(LATE_PATH),
        &canonical,
        "reference",
        "app--parent",
        &pin,
    );
    assert_eq!(
        findings_about(&parent, LATE_PATH),
        Vec::<String>::new(),
        "the landing leaves the target holding every member its lock now pins"
    );
}

#[test]
fn a_land_retire_lands_into_a_target_that_lacked_a_member() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let parent = weave.create("parent", None);
    let child = weave.create("child", Some(&parent));

    let canonical = weave.primary.join(LATE_PATH);
    let pin = init_repo(&canonical, "LATE");
    add_to_project(
        &parent.join("projects").join(PROJECT),
        LATE_PATH,
        &canonical,
        "reference",
        &pin,
    );

    let landed = run(&["land", "--retire"], &child);
    assert!(
        landed.status.success(),
        "retire's merged-check must find the target holding the member; {}",
        describe(&landed)
    );
    assert!(!child.exists(), "--retire deletes the workweave");
    assert_worktree_at(
        &parent.join(LATE_PATH),
        &canonical,
        "reference",
        "app--parent",
        &pin,
    );
}

#[test]
fn a_member_added_with_new_from_a_workweave_is_created_after_its_first_commit() {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let seat = weave.create("seat", None);
    let lab = tmp.path().join("lab");
    std::fs::create_dir_all(&lab).unwrap();

    let added = run(
        &[
            "member",
            "add",
            "local",
            "--new",
            "--param",
            &format!("root={}", lab.display()),
            "--param",
            "owner=acme",
            "--param",
            "repo=fresh",
        ],
        &seat,
    );
    assert_eq!(added.status.code(), Some(3), "{}", describe(&added));
    let stderr = String::from_utf8_lossy(&added.stderr);
    assert!(
        stderr.contains("`rwv member pin local/acme/fresh HEAD` then `rwv doctor --fix`"),
        "the skip names the repair that will work; {}",
        describe(&added)
    );

    let member = "local/acme/fresh";
    let canonical = weave.primary.join(member);
    assert!(
        !seat.join(member).exists(),
        "fixture: no commit, so no worktree yet"
    );
    common::git_in(&canonical, &["config", "user.email", "test@test.com"]);
    common::git_in(&canonical, &["config", "user.name", "Test"]);
    std::fs::write(canonical.join("README"), "fresh\n").unwrap();
    common::git_in(&canonical, &["add", "README"]);
    common::git_in(&canonical, &["commit", "-m", "first"]);
    let pin = common::git_in(&canonical, &["rev-parse", "HEAD"]);

    let locked = run(&["member", "pin", member, "HEAD"], &seat);
    assert!(locked.status.success(), "{}", describe(&locked));
    assert_eq!(
        findings_about(&seat, member),
        vec!["workweave-drift/missing".to_owned()]
    );

    let fixed = run(&["doctor", "--fix"], &seat);
    assert!(fixed.status.success(), "{}", describe(&fixed));
    assert_worktree_at(&seat.join(member), &canonical, "owned", "app--seat", &pin);

    let fetched = run(&["update"], &seat);
    assert!(fetched.status.success(), "{}", describe(&fetched));
    assert_eq!(
        findings_about(&seat, member),
        Vec::<String>::new(),
        "fetch and doctor agree"
    );
}

/// A seat that added a member of `role` from an upstream holding one commit
/// on `main`, and committed the manifest change.
struct Added {
    _tmp: tempfile::TempDir,
    weave: Weave,
    seat: PathBuf,
    upstream: PathBuf,
    path: String,
}

impl Added {
    fn canonical(&self) -> PathBuf {
        self.weave.primary.join(&self.path)
    }

    fn member(&self) -> PathBuf {
        self.seat.join(&self.path)
    }

    fn commit_on(&self, dir: &Path, file: &str) -> String {
        common::git_in(dir, &["config", "user.email", "test@test.com"]);
        common::git_in(dir, &["config", "user.name", "Test"]);
        std::fs::write(dir.join(file), format!("{file}\n")).unwrap();
        common::git_in(dir, &["add", file]);
        common::git_in(dir, &["commit", "-m", file]);
        common::git_in(dir, &["rev-parse", "HEAD"])
    }

    /// Push a commit onto the upstream's `main` from a clone of its own, and
    /// fetch it into the primary's clone.
    fn advance_upstream(&self, file: &str) -> String {
        let other = self._tmp.path().join("other");
        common::git_in(
            self._tmp.path(),
            &[
                "clone",
                self.upstream.to_str().unwrap(),
                other.to_str().unwrap(),
            ],
        );
        let commit = self.commit_on(&other, file);
        common::git_in(&other, &["push", "origin", "main"]);
        common::git_in(self.canonical(), &["fetch", "origin"]);
        commit
    }

    fn primary_lock(&self) -> String {
        std::fs::read_to_string(self.weave.project_dir().join("rwv.lock")).unwrap()
    }
}

fn seat_adding_a_member(role: &str) -> Added {
    let tmp = common::tempdir().unwrap();
    let weave = make_weave(tmp.path());
    let seat = weave.create("seat", None);
    let lab = tmp.path().join("upstream");
    std::fs::create_dir_all(&lab).unwrap();
    let upstream = lab.join("added.git");
    common::init_bare_repo_with_commit(&upstream);

    let added = run(
        &[
            "member",
            "add",
            &common::file_url(&upstream),
            "--role",
            role,
        ],
        &seat,
    );
    assert!(added.status.success(), "{}", describe(&added));
    let seat_project = seat.join("projects").join(PROJECT);
    let manifest = std::fs::read_to_string(seat_project.join("rwv.toml")).unwrap();
    let path = manifest
        .lines()
        .filter_map(|l| l.strip_prefix("[repositories.\""))
        .filter_map(|l| l.strip_suffix("\"]"))
        .find(|p| *p != OWNED_PATH)
        .expect("the manifest names the added member")
        .to_owned();
    if !common::git_in(&seat_project, &["status", "--porcelain"]).is_empty() {
        common::git_in(&seat_project, &["add", "-A"]);
        common::commit_staged(&seat_project, "add the member");
    }
    Added {
        _tmp: tmp,
        weave,
        seat,
        upstream,
        path,
    }
}

/// The landing succeeded without offering a copy, `main` of the member's
/// clone is at `at`, and the primary pins it there with its checkout on
/// `main`.
fn assert_landed_on_main(added: &Added, landed: &std::process::Output, at: &str) {
    let text = describe(landed);
    assert!(landed.status.success(), "{text}");
    assert!(
        !text.contains("not on declared branch") && !text.contains("cherry-pick"),
        "the landing composes the member it adds; {text}"
    );
    let canonical = added.canonical();
    assert_eq!(
        common::git_in(&canonical, &["rev-parse", "refs/heads/main"]),
        at,
        "the member's declared branch moves to the landed pin; {text}"
    );
    assert_eq!(
        common::checkout_ref(&canonical).as_deref(),
        Some("main"),
        "the primary's checkout is on the declared branch; {text}"
    );
    assert_eq!(common::git_in(&canonical, &["rev-parse", "HEAD"]), at);
    let lock = added.primary_lock();
    assert!(lock.contains(at), "main's lock pins it; lock:\n{lock}");
}

/// A seat adds an owned member whose upstream holds one commit on `main`,
/// commits on it, and lands into the primary's `main`, which never listed it:
/// `main` of the member's clone fast-forwards to the landed pin.
#[test]
fn a_member_the_feature_adds_fast_forwards_its_declared_branch_to_the_landed_pin() {
    let added = seat_adding_a_member("owned");
    let work = added.commit_on(&added.member(), "WORK");

    let landed = run(&["land"], &added.seat);
    assert_landed_on_main(&added, &landed, &work);
}

/// The same landing where the primary's checkout of the member stands
/// detached: the target never listed the member, so its checkout there is no
/// alignment of the target's to refuse, and `main`, checked out nowhere,
/// moves as a ref.
#[test]
fn a_member_the_feature_adds_lands_where_the_targets_checkout_of_it_is_detached() {
    let added = seat_adding_a_member("owned");
    common::git_in(added.canonical(), &["checkout", "--detach"]);
    let work = added.commit_on(&added.member(), "WORK");

    let landed = run(&["land"], &added.seat);
    assert_landed_on_main(&added, &landed, &work);
}

/// The member's upstream gained a commit the feature lacks: the member is
/// composed onto it by the target's `history`, as a member the target lists
/// is, and the landed pin is the composed commit.
#[test]
fn a_member_the_feature_adds_is_composed_onto_its_declared_branch_by_the_targets_history() {
    let added = seat_adding_a_member("owned");
    common::git_in(added.canonical(), &["checkout", "--detach"]);
    let work = added.commit_on(&added.member(), "WORK");
    let theirs = added.advance_upstream("THEIRS");
    common::git_in(added.canonical(), &["checkout", "main"]);

    let landed = run(&["land"], &added.seat);
    let composed = common::git_in(added.canonical(), &["rev-parse", "refs/heads/main"]);
    assert_ne!(
        composed,
        work,
        "linear rebases the work; {}",
        describe(&landed)
    );
    assert_eq!(
        common::git_in(added.canonical(), &["rev-parse", &format!("{composed}^")]),
        theirs,
        "the work is rebased onto the upstream's commit; {}",
        describe(&landed)
    );
    assert_landed_on_main(&added, &landed, &composed);
}

/// A `dependency` member the feature adds, pinned at a commit its declared
/// branch does not reach, refuses before anything moves, as one the target
/// lists does.
#[test]
fn a_dependency_the_feature_adds_off_its_declared_branch_refuses_before_anything_moves() {
    let added = seat_adding_a_member("dependency");
    let canonical = added.canonical();
    common::git_in(&canonical, &["checkout", "-b", "side"]);
    let side = added.commit_on(&canonical, "SIDE");
    common::git_in(&canonical, &["checkout", "main"]);
    common::git_in(added.member(), &["checkout", "--detach", &side]);
    let seat_project = added.seat.join("projects").join(PROJECT);
    let lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(seat_project.join("rwv.lock")).unwrap())
            .unwrap();
    let rows: Vec<(String, String, String)> = lock["repositories"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(p, e)| {
            let version = if *p == added.path {
                side.clone()
            } else {
                e["version"].as_str().unwrap().to_owned()
            };
            (p.clone(), e["url"].as_str().unwrap().to_owned(), version)
        })
        .collect();
    let rows: Vec<(&str, &str, &str)> = rows
        .iter()
        .map(|(p, u, v)| (p.as_str(), u.as_str(), v.as_str()))
        .collect();
    common::fixture_lock(&seat_project, &rows);
    common::git_in(&seat_project, &["add", "rwv.lock"]);
    common::commit_staged(&seat_project, "pin the dependency off main");
    let before = common::git_in(added.weave.project_dir(), &["rev-parse", "HEAD"]);

    let landed = run(&["land"], &added.seat);
    let text = describe(&landed);
    assert!(!landed.status.success(), "{text}");
    assert!(
        text.contains("not on declared branch") && text.contains(&side[..12]),
        "the refusal names the pin its branch does not reach; {text}"
    );
    assert_eq!(
        common::git_in(added.weave.project_dir(), &["rev-parse", "HEAD"]),
        before,
        "nothing moves; {text}"
    );
}

fn ok(cmd: &[&str], dir: &Path) {
    let out = run(cmd, dir);
    assert!(out.status.success(), "{cmd:?}: {}", describe(&out));
}

impl Added {
    fn pin_back(&self, rev: &str) {
        ok(&["member", "pin", &self.path, rev, "--commit"], &self.seat);
    }

    /// The seat's checkout of the member fast-forwards to the upstream's new
    /// commit, `file`, and the seat's lock pins it there.
    fn lock_published(&self, file: &str) -> String {
        let commit = self.advance_upstream(file);
        common::git_in(self.member(), &["merge", "--ff-only", "origin/main"]);
        ok(&["lock", "--commit"], &self.seat);
        commit
    }

    fn landed_pin(&self) -> String {
        let lock: serde_json::Value = serde_json::from_str(&self.primary_lock()).unwrap();
        lock["repositories"][&self.path]["version"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn main(&self) -> String {
        common::git_in(self.canonical(), &["rev-parse", "refs/heads/main"])
    }
}

/// A pin moved back by name, in one step or two, off commits the upstream
/// holds lands where it was put, and the declared branch does not move.
#[test]
fn a_pin_put_back_by_name_on_a_member_the_feature_adds_lands_there() {
    let added = seat_adding_a_member("owned");
    let base = common::git_in(added.member(), &["rev-parse", "HEAD"]);
    added.lock_published("FIRST");
    let tip = added.commit_on(&added._tmp.path().join("other"), "SECOND");
    common::git_in(added._tmp.path().join("other"), &["push", "origin", "main"]);
    common::git_in(added.member(), &["pull", "--ff-only", "origin", "main"]);
    ok(&["lock", "--commit"], &added.seat);
    added.pin_back("HEAD~1");
    added.pin_back("HEAD~2");

    let landed = run(&["land"], &added.seat);
    let text = describe(&landed);
    assert!(landed.status.success(), "{text}");
    assert!(!text.contains("the landing records"), "{text}");
    assert_eq!(added.landed_pin(), base, "{text}");
    assert_eq!(
        common::git_in(added.member(), &["rev-parse", "HEAD"]),
        tip,
        "the seat's checkout stays at its tip; {text}"
    );
}

/// Work committed after the pin was put back was never locked: the landing
/// records it, and with it the commit it is built on.
#[test]
fn work_made_after_a_pin_was_put_back_is_landed_with_what_it_is_built_on() {
    let added = seat_adding_a_member("owned");
    let published = added.lock_published("PUBLISHED");
    added.pin_back("HEAD~1");
    let work = added.commit_on(&added.member(), "WORK");
    assert_eq!(
        common::git_in(added.member(), &["rev-parse", "HEAD~1"]),
        published
    );

    let landed = run(&["land"], &added.seat);
    assert!(
        describe(&landed).contains("lock behind the checkout by 2 commits"),
        "the landing says what it records in place of the pin; {}",
        describe(&landed)
    );
    assert_landed_on_main(&added, &landed, &work);
}

/// A tip the feature's lock never pinned was never put back, though a pin by
/// name was made below it and a remote branch holds it.
#[test]
fn work_never_locked_is_landed_over_a_pin_by_name_though_a_remote_branch_holds_it() {
    let added = seat_adding_a_member("owned");
    added.commit_on(&added.member(), "FIRST");
    let work = added.commit_on(&added.member(), "SECOND");
    common::git_in(
        added.member(),
        &["push", "origin", "HEAD:refs/heads/review"],
    );
    added.pin_back("HEAD~1");

    let landed = run(&["land"], &added.seat);
    assert_landed_on_main(&added, &landed, &work);
}

/// The feature locked two commits of its own and put the pin back on the
/// first: the declared branch fast-forwards to that pin, in the primary's
/// checkout or as a ref, and an abandoned second commit stays in the seat.
#[test]
fn a_declared_branch_fast_forwards_to_a_pin_put_back_behind_the_checkout() {
    for detached in [false, true] {
        let added = seat_adding_a_member("owned");
        if detached {
            common::git_in(added.canonical(), &["checkout", "--detach"]);
        }
        let first = added.commit_on(&added.member(), "FIRST");
        let second = added.commit_on(&added.member(), "SECOND");
        ok(&["lock", "--commit"], &added.seat);
        added.pin_back("HEAD~1");

        let landed = run(&["land"], &added.seat);
        assert_landed_on_main(&added, &landed, &first);
        assert_eq!(added.landed_pin(), first);
        assert_eq!(
            common::git_in(added.member(), &["rev-parse", "HEAD"]),
            second,
            "detached {detached}: {}",
            describe(&landed)
        );
    }
}

/// The declared branch gained a commit a pin put back behind the checkout
/// lacks: composing the checkout would land what was put back, so the
/// landing refuses before anything moves.
#[test]
fn a_pin_put_back_that_the_declared_branch_diverged_from_refuses_before_anything_moves() {
    let added = seat_adding_a_member("owned");
    let first = added.commit_on(&added.member(), "FIRST");
    added.commit_on(&added.member(), "SECOND");
    ok(&["lock", "--commit"], &added.seat);
    added.pin_back("HEAD~1");
    added.advance_upstream("THEIRS");
    let main = added.main();
    let before = common::git_in(added.weave.project_dir(), &["rev-parse", "HEAD"]);

    let landed = run(&["land"], &added.seat);
    let text = describe(&landed);
    assert!(!landed.status.success(), "{text}");
    assert!(
        text.contains("pin not on declared branch") && text.contains(&first[..12]),
        "{text}"
    );
    assert_eq!(added.main(), main, "{text}");
    assert_eq!(
        common::git_in(added.weave.project_dir(), &["rev-parse", "HEAD"]),
        before,
        "{text}"
    );
}

/// The checkout holds the declared branch's tip only through a merge's second
/// parent, so composing it would write a merge there: a pin put back lands
/// without the checkout being composed.
#[test]
fn a_checkout_a_pin_was_put_back_behind_is_not_composed() {
    let added = seat_adding_a_member("owned");
    let member = added.member();
    let start = common::git_in(&member, &["rev-parse", "HEAD"]);
    added.commit_on(&member, "PUBLISHED");
    common::git_in(&member, &["push", "origin", "HEAD:main"]);
    let work = added.commit_on(&member, "WORK");
    common::git_in(&member, &["reset", "--hard", &start]);
    common::git_in(
        &member,
        &["merge", "--no-ff", "-m", "merge the work", &work],
    );
    let merge = common::git_in(&member, &["rev-parse", "HEAD"]);
    ok(&["lock", "--commit"], &added.seat);
    added.pin_back(&work);

    let landed = run(&["land"], &added.seat);
    assert_landed_on_main(&added, &landed, &work);
    assert_eq!(
        common::git_in(&member, &["rev-parse", "HEAD"]),
        merge,
        "{}",
        describe(&landed)
    );
}
