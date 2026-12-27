//! A tag a remote moved is a report, never a failed fetch: the repo's branches
//! and every other repo go on, the tag is taken where no live lock pins the
//! commit the repo held it at, and left where one does.

use assert_cmd::Command;
use std::path::{Path, PathBuf};

use crate::common;

pub(super) const MEMBER: &str = "local/org/a";
pub(super) const OTHER: &str = "local/org/b";

pub(super) struct Weave {
    pub(super) ws: common::PushWorkspace,
}

impl Weave {
    pub(super) fn new() -> Weave {
        Weave {
            ws: common::build_workspace("alpha", &[(MEMBER, "owned"), (OTHER, "owned")]),
        }
    }

    pub(super) fn root(&self) -> &Path {
        &self.ws.workspace
    }

    pub(super) fn member(&self) -> PathBuf {
        self.ws.workspace.join(MEMBER)
    }

    pub(super) fn bare(&self) -> &Path {
        &self.ws.manifest_bares[0].1
    }

    fn other_bare(&self) -> &Path {
        &self.ws.manifest_bares[1].1
    }

    pub(super) fn rwv(&self, args: &[&str]) -> std::process::Output {
        let mut command: Command = common::rwv();
        command
            .args(args)
            .current_dir(self.root())
            .output()
            .expect("rwv runs")
    }
}

pub(super) fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

pub(super) fn advance(bare: &Path, file: &str) -> String {
    let scratch = common::tempdir().unwrap();
    let work = scratch.path().join("work");
    common::git_in(
        scratch.path(),
        &["clone", bare.to_str().unwrap(), work.to_str().unwrap()],
    );
    common::git_in(&work, &["config", "user.email", "t@t"]);
    common::git_in(&work, &["config", "user.name", "T"]);
    std::fs::write(work.join(file), file).unwrap();
    common::git_in(&work, &["add", "."]);
    common::git_in(&work, &["commit", "-m", file]);
    common::git_in(&work, &["push", "origin", "HEAD:main"]);
    common::git_in(&work, &["rev-parse", "HEAD"])
}

fn tag_of(dir: &Path, tag: &str) -> String {
    common::git_in(dir, &["rev-parse", &format!("refs/tags/{tag}^{{commit}}")])
}

/// `v1` on the remote and in the clone at `first`; then the remote moves `v1`
/// to a later commit and its `main` to the same one.
fn upstream_moves_v1(weave: &Weave, first: &str) -> String {
    common::git_in(weave.bare(), &["tag", "v1", first]);
    common::git_in(weave.member(), &["fetch", "--tags", "origin"]);
    let second = advance(weave.bare(), "news");
    common::git_in(weave.bare(), &["tag", "-f", "v1", &second]);
    second
}

/// A commit the remote has that no lock pins.
fn unpinned_commit(weave: &Weave) -> String {
    let commit = advance(weave.bare(), "unpinned");
    common::git_in(weave.member(), &["fetch", "origin"]);
    commit
}

fn remote_main(weave: &Weave) -> String {
    common::git_in(weave.member(), &["rev-parse", "refs/remotes/origin/main"])
}

#[test]
fn a_moved_tag_no_lock_pins_is_taken_and_reported_and_the_fetch_succeeds() {
    let weave = Weave::new();
    let first = unpinned_commit(&weave);
    let second = upstream_moves_v1(&weave, &first);

    let out = weave.rwv(&["fetch"]);

    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(tag_of(&weave.member(), "v1"), second);
    assert_eq!(remote_main(&weave), second, "its branches moved with it");
    let said = text(&out.stdout);
    assert!(
        said.contains(&format!(
            "{MEMBER}: tag v1 moved upstream, taken {}..{}",
            &first[..12],
            &second[..12]
        )),
        "{said}"
    );
}

#[test]
fn a_moved_tag_a_live_lock_pins_is_not_taken_and_the_report_names_what_pins_it() {
    let weave = Weave::new();
    let first = common::git_in(weave.member(), &["rev-parse", "HEAD"]);
    let second = upstream_moves_v1(&weave, &first);
    assert_eq!(tag_of(&weave.member(), "v1"), first);

    let out = weave.rwv(&["fetch"]);

    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        tag_of(&weave.member(), "v1"),
        first,
        "a tag a lock pins is never taken"
    );
    assert_eq!(
        remote_main(&weave),
        second,
        "its branches moved all the same"
    );
    let said = text(&out.stdout);
    for named in [
        "tag v1 moved upstream",
        "is not taken",
        &first[..12],
        &second[..12],
        "alpha",
        &format!("rwv member pin {MEMBER} <rev>"),
    ] {
        assert!(said.contains(named), "{named} missing from {said}");
    }
}

#[test]
fn a_moved_tag_stops_no_other_member_and_pull_completes() {
    let weave = Weave::new();
    let first = unpinned_commit(&weave);
    upstream_moves_v1(&weave, &first);
    let news = advance(weave.other_bare(), "elsewhere");

    let out = weave.rwv(&["pull"]);

    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(
        common::git_in(
            weave.root().join(OTHER),
            &["rev-parse", "refs/remotes/origin/main"]
        ),
        news
    );
}

#[test]
fn the_json_record_carries_each_moved_tag_and_what_became_of_it() {
    let weave = Weave::new();
    let first = unpinned_commit(&weave);
    let second = upstream_moves_v1(&weave, &first);

    let out = weave.rwv(&["fetch", "--json", "--repo", MEMBER]);

    assert!(out.status.success(), "{}", text(&out.stderr));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let record = &json["repos"][0];
    assert_eq!(record["status"], "fetched");
    assert_eq!(
        record["moved_tags"],
        serde_json::json!([{
            "tag": "v1",
            "from": first,
            "to": second,
            "move": "taken",
            "held_by": [],
        }])
    );
}
