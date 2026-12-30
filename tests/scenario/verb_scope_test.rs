//! A verb scoped to one project or one seat reads only what its judgment
//! needs: another project's checkouts and workweaves are not read, and
//! another project's store is read only where that project lists a member the
//! acting project lists.
//!
//! The git a run starts is taken from git's own trace, which names the working
//! tree each git ran in, so a test says which checkouts a verb read.

use std::path::PathBuf;

use crate::common;
use common::scenario_sandbox::{Machine, Remote, Repo, Sandbox};
use common::scenario_steps::{a, ww};
use common::spawn_count::{project_with_two_workweaves, run_below, spawned_by, Spawned};

struct Weave {
    sb: Sandbox,
    root: PathBuf,
    solo_extra: PathBuf,
}

impl Weave {
    fn rwv_ok(&self, at: &std::path::Path, args: &[&str]) {
        let out = self.sb.rwv(at, args);
        assert!(
            out.status.success(),
            "rwv {args:?} failed:\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn solo_remote(&self, name: &str) -> String {
        let bare = self.sb.root.join("solo").join(format!("{name}.git"));
        let seed = self.sb.root.join("solo-seed").join(name);
        std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
        std::fs::create_dir_all(seed.parent().unwrap()).unwrap();
        self.sb.git_ok(
            bare.parent().unwrap(),
            &[
                "init",
                "--bare",
                "--initial-branch=main",
                bare.to_str().unwrap(),
            ],
        );
        self.sb.git_ok(
            seed.parent().unwrap(),
            &["clone", bare.to_str().unwrap(), seed.to_str().unwrap()],
        );
        std::fs::write(seed.join("README"), format!("{name}\n")).unwrap();
        self.sb.git_ok(&seed, &["add", "README"]);
        self.sb.git_ok(&seed, &["commit", "-m", "initial"]);
        self.sb.git_ok(&seed, &["push", "origin", "main"]);
        common::file_url(&bare)
    }

    fn solo_dirs(&self) -> Vec<PathBuf> {
        vec![
            self.root.join("projects").join("solo"),
            self.solo_extra.clone(),
            self.sb.workweave_container(Machine::A).join("solo--side"),
        ]
    }

    fn run(&self, at: &common::scenario_sandbox::Place, args: &[&str]) -> Vec<Spawned> {
        let trace = self.sb.root.join("trace");
        spawned_by(&self.sb, at, args, &trace).1
    }
}

/// `proj` with workweaves `w1`, `w2`, and a second project `solo` with a
/// member `extra` of its own, one workweave `side`, and, where `shares`, the
/// member `docs` too.
fn weave(shares: bool) -> Weave {
    let sb = project_with_two_workweaves();
    let root = sb.weave_root(Machine::A);
    let weave = Weave {
        solo_extra: root.join("local").join("solo").join("extra"),
        sb,
        root: root.clone(),
    };
    weave.rwv_ok(
        &root,
        &["init", "--history", "linear", "--no-activate", "solo"],
    );
    let extra = weave.solo_remote("extra");
    weave.rwv_ok(&root, &["member", "add", "--project", "solo", &extra]);
    if shares {
        let docs = weave.sb.remote_url(Remote::origin(Repo::Docs));
        weave.rwv_ok(&root, &["member", "add", "--project", "solo", &docs]);
    }
    weave.rwv_ok(&root, &["workweave", "create", "--project", "solo", "side"]);
    weave
}

fn pin_args() -> [&'static str; 4] {
    ["member", "pin", "local/remotes/app", "HEAD"]
}

#[test]
fn a_verb_for_one_project_starts_no_git_in_a_project_that_shares_no_member() {
    let w = weave(false);
    let solo = w.solo_dirs();
    let verbs: Vec<(common::scenario_sandbox::Place, Vec<&str>)> = vec![
        (ww("w1"), vec!["status"]),
        (ww("w1"), vec!["lock"]),
        (ww("w1"), vec!["lock", "--commit"]),
        (ww("w1"), pin_args().to_vec()),
        (ww("w1"), vec!["abort"]),
        (ww("w1"), vec!["update"]),
        (a(), vec!["workweave", "list", "--project", "proj"]),
        (a(), vec!["workweave", "create", "--project", "proj", "w3"]),
        (ww("w1"), vec!["land"]),
        (a(), vec!["workweave", "delete", "w2", "--project", "proj"]),
        (
            a(),
            vec!["init", "--history", "linear", "--no-activate", "third"],
        ),
    ];
    for (at, args) in verbs {
        let started = w.run(&at, &args);
        assert!(
            !started.is_empty(),
            "rwv {args:?} started no git: the fixture does not measure it"
        );
        assert_eq!(
            run_below(&started, &solo),
            0,
            "rwv {args:?} read the project that shares no member: {started:#?}"
        );
    }
}

#[test]
fn a_verb_for_one_project_starts_no_git_in_a_sibling_workweave() {
    let w = weave(false);
    let w2 = w.sb.place_root(&ww("w2"));
    for (at, args) in [
        (a(), vec!["workweave", "create", "--project", "proj", "w3"]),
        (ww("w1"), vec!["land"]),
    ] {
        let started = w.run(&at, &args);
        assert_eq!(
            run_below(&started, std::slice::from_ref(&w2)),
            0,
            "rwv {args:?} read a sibling workweave: {started:#?}"
        );
    }
}

#[test]
fn a_verb_reads_the_member_a_project_shares_and_no_other_of_its_members() {
    let w = weave(true);
    let extra = [
        w.solo_extra.clone(),
        w.sb.workweave_container(Machine::A).join("solo--side"),
    ];
    for (at, args) in [
        (ww("w1"), vec!["status"]),
        (ww("w1"), vec!["lock"]),
        (ww("w1"), pin_args().to_vec()),
    ] {
        let started = w.run(&at, &args);
        assert_eq!(
            run_below(&started, &extra),
            0,
            "rwv {args:?} read a member the projects do not share: {started:#?}"
        );
        assert!(
            run_below(&started, &[w.root.join("projects").join("solo")]) > 0,
            "rwv {args:?} did not read the project that shares a member"
        );
    }
}

#[test]
fn a_branch_a_sharing_project_declares_is_not_an_operator_branch() {
    let sb = project_with_two_workweaves();
    let root = sb.weave_root(Machine::A);
    let docs = sb.checkout(&a(), Repo::Docs);
    sb.git_ok(&docs, &["branch", "shared-work", "main"]);
    sb.git_ok(&docs, &["switch", "shared-work"]);
    std::fs::write(docs.join("extra.txt"), "x\n").unwrap();
    sb.git_ok(&docs, &["add", "extra.txt"]);
    sb.git_ok(&docs, &["commit", "-m", "unpushed"]);
    sb.git_ok(&docs, &["switch", "main"]);
    let operator_line = |sb: &Sandbox| {
        let out = sb.rwv(&sb.place_root(&ww("w1")), &["status"]);
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .chain(String::from_utf8_lossy(&out.stderr).lines())
            .any(|l| l.contains("operator branch") && l.contains("shared-work"))
    };
    assert!(
        operator_line(&sb),
        "the branch is no one's declaration: status lists it as an operator branch"
    );
    let out = sb.rwv(
        &root,
        &["init", "--history", "linear", "--no-activate", "solo"],
    );
    assert!(out.status.success());
    let docs_url = sb.remote_url(Remote::origin(Repo::Docs));
    let out = sb.rwv(&root, &["member", "add", "--project", "solo", &docs_url]);
    assert!(out.status.success());
    let out = sb.rwv(
        &root,
        &[
            "member",
            "set-branch",
            "--project",
            "solo",
            "local/remotes/docs",
            "shared-work",
        ],
    );
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    sb.git_ok(&docs, &["switch", "main"]);
    assert!(
        !operator_line(&sb),
        "solo declares the branch for the member it shares: status does not list it"
    );
}

#[test]
fn a_feature_a_sharing_project_uses_for_the_shared_member_refuses_the_name() {
    let w = weave(true);
    let created = |name: &str| {
        w.sb.rwv(
            &w.sb.place_root(&ww("w1")),
            &["branch", "create", name, "--project", "proj"],
        )
    };
    let control = created("free-name");
    assert!(
        control.status.success(),
        "a name no project uses is created: {}{}",
        String::from_utf8_lossy(&control.stdout),
        String::from_utf8_lossy(&control.stderr)
    );
    let takes = ["branch", "create", "taken", "--project", "solo"];
    let made = w.sb.rwv(&w.root, &takes);
    let said = String::from_utf8_lossy(&made.stderr);
    assert!(
        !made.status.success() && said.contains("activate"),
        "{said}"
    );
    let solo = w.root.join("projects").join("solo");
    let named = ["branch", "--list", "taken"];
    assert_eq!(w.sb.git_ok(&solo, &named).trim(), "", "nothing is made");
    w.rwv_ok(&w.root, &["activate", "solo"]);
    w.rwv_ok(&w.root, &takes);
    let refused = created("taken");
    assert!(
        !refused.status.success(),
        "solo's feature `taken` lists the member both projects list"
    );
    assert!(String::from_utf8_lossy(&refused.stderr).contains("solo"));
}
