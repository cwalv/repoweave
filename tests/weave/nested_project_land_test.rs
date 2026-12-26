//! A project whose name has several parts (`a/b`, `a/b/c`) lands, retires and
//! deletes as a one-part project does, and a sync refuses what a landing
//! standing in another workspace has half moved.
//!
//! Each test turns red when `root_of_project_dir` is replaced by the
//! checkout's grandparent at the site it serves: the landing's search for the
//! workspace holding its target, and the sync's search for a workspace
//! standing in an operation.

use crate::common;
use std::path::{Path, PathBuf};

const MEMBER: &str = "github/acme/lib";
const SHAPES: [&str; 4] = ["app", "a/b", "a/b/c", "a"];

fn rwv(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = common::rwv()
        .current_dir(dir)
        .args(args)
        .output()
        .expect("rwv runs");
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), shown)
}

fn must(dir: &Path, args: &[&str]) -> String {
    let (ok, shown) = rwv(dir, args);
    assert!(ok, "rwv {args:?} in {}: {shown}", dir.display());
    shown
}

fn commit(dir: &Path, file: &str, content: &str) {
    std::fs::write(dir.join(file), content).unwrap();
    common::git_in(dir, &["add", file]);
    common::git_in(dir, &["commit", "-q", "-m", content.trim()]);
}

struct Weave {
    _ws: common::PushWorkspace,
    project: &'static str,
    primary: PathBuf,
    container: PathBuf,
}

impl Weave {
    fn new(project: &'static str) -> Weave {
        let ws = common::build_workspace(project, &[(MEMBER, "owned")]);
        let primary = ws.workspace.clone();
        let container = ws._tmp.path().join(".workweaves");
        Weave {
            _ws: ws,
            project,
            primary,
            container,
        }
    }

    fn seat(&self, name: &str) -> PathBuf {
        self.container
            .join(format!("{}--{name}", self.project.replace('/', "+")))
    }

    fn create(&self, name: &str) -> PathBuf {
        must(
            &self.primary,
            &["workweave", "create", "--project", self.project, name],
        );
        self.seat(name)
    }

    fn conflicting_pair(&self, seat: &Path) {
        commit(&seat.join(MEMBER), "s.txt", "seat\n");
        must(seat, &["lock", "--commit"]);
        commit(&self.primary.join(MEMBER), "s.txt", "main\n");
        must(&self.primary, &["lock", "--commit"]);
    }

    fn resolve(&self, seat: &Path) {
        let member = seat.join(MEMBER);
        std::fs::write(member.join("s.txt"), "both\n").unwrap();
        common::git_in(&member, &["add", "s.txt"]);
    }
}

#[test]
fn a_landing_stops_aborts_continues_retires_and_deletes_for_every_shape_of_name() {
    for project in SHAPES {
        let weave = Weave::new(project);
        let seat = weave.create("feat");
        weave.conflicting_pair(&seat);

        let (ok, stopped) = rwv(&seat, &["land", "--history", "linear"]);
        assert!(
            !ok && stopped.contains("hit a conflict"),
            "{project}: the landing must stop on the conflict: {stopped}"
        );
        must(&seat, &["abort"]);

        let (ok, stopped) = rwv(&seat, &["land", "--history", "linear"]);
        assert!(
            !ok && stopped.contains("hit a conflict"),
            "{project}: the second landing must stop too: {stopped}"
        );
        weave.resolve(&seat);
        must(&seat, &["land", "--continue"]);

        let second = weave.create("two");
        commit(&second.join(MEMBER), "t.txt", "two\n");
        must(&second, &["land", "--retire"]);
        assert!(!second.exists(), "{project}: the retired seat is gone");

        must(
            &weave.primary,
            &["workweave", "delete", "--project", project, "feat"],
        );
        assert!(!seat.exists(), "{project}: the deleted seat is gone");
    }
}

#[test]
fn a_sync_takes_nothing_in_from_a_branch_a_landing_has_half_moved_for_every_shape_of_name() {
    for project in SHAPES {
        let weave = Weave::new(project);
        let parent = weave.create("w1");
        must(
            &parent,
            &["workweave", "create", "w2", "--new-branch", "w2"],
        );
        let child = weave.seat("w2");
        commit(&child.join(MEMBER), "c.txt", "child\n");
        must(&child, &["lock", "--commit"]);
        weave.conflicting_pair(&parent);

        let (ok, stopped) = rwv(&parent, &["land", "--history", "linear"]);
        assert!(
            !ok && stopped.contains("hit a conflict"),
            "{project}: the landing must stop: {stopped}"
        );

        let (ok, refused) = rwv(&child, &["sync"]);
        assert!(
            !ok && refused.contains("is in the middle of `rwv land`"),
            "{project}: the sync must refuse a half-moved branch: {refused}"
        );

        must(&parent, &["abort"]);
    }
}

#[test]
fn a_project_cannot_stand_inside_another() {
    let weave = Weave::new("a");
    let (ok, refused) = rwv(&weave.primary, &["init", "a/b", "--history", "linear"]);
    assert!(!ok, "a/b inside the project a must be refused: {refused}");
}
