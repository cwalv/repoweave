//! A move or a commit that no operation has, as releases up to 0.28.4 leave it when
//! they are killed in it.

use super::git_in;
use std::path::{Path, PathBuf};

pub fn marker(repo: &Path) -> PathBuf {
    let args = [
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "rwv-marker",
    ];
    git_in(repo, &args).into()
}

/// Leave in the checkout at `repo` what an earlier release does that is killed at
/// `point` as it takes it to `to`: `main` for a switch, else a commit.
pub fn left_by_an_earlier_release(repo: &Path, point: &str, to: &str) {
    let (operation, moves) = point.split_once('-').unwrap();
    let (from, to_commit) = (
        git_in(repo, &["rev-parse", "HEAD"]),
        git_in(repo, &["rev-parse", to]),
    );
    let on = super::checkout_ref(repo);
    let (body, git) = match operation {
        "advance" => (
            serde_json::json!({ "branch": on, "from": from, "to": to_commit }),
            vec!["reset", "-q", "--hard", &to_commit],
        ),
        "switch" => (
            serde_json::json!({ "branch": to, "tip": to_commit, "created": false }),
            vec!["switch", "-q", to],
        ),
        _ => (
            serde_json::json!({ "at": to_commit }),
            vec!["checkout", "-q", "--detach", &to_commit],
        ),
    };
    leaves_marker(repo, operation, &from, body, None);
    if moves == "moved" {
        git_in(repo, &git);
    }
}

/// Leave at `repo` what an earlier release does that is killed at `point` as it
/// commits the tracked files that have an edit: `commit-marked`, or `commit-made`.
pub fn commit_left_by_an_earlier_release(repo: &Path, point: &str) {
    commit_begun_by_an_earlier_release(repo, None);
    if point == "commit-made" {
        git_in(repo, &["commit", "-q", "-m", A_SETTING]);
    }
}

const A_SETTING: &str = "a setting";

/// As [`commit_left_by_an_earlier_release`], where the process `git` that makes the
/// commit, which leads a group of its own, goes on.
pub fn commit_begun_by_an_earlier_release(repo: &Path, git: Option<u32>) {
    let parent = git_in(repo, &["rev-parse", "HEAD"]);
    git_in(repo, &["add", "-u"]);
    let tree = git_in(repo, &["write-tree"]);
    let body = serde_json::json!({ "parent": parent, "tree": tree, "message": A_SETTING });
    leaves_marker(repo, "commit", &parent, body, git);
}

fn leaves_marker(
    repo: &Path,
    operation: &str,
    from: &str,
    body: serde_json::Value,
    group: Option<u32>,
) {
    let on = super::checkout_ref(repo);
    let mut ended = super::git().arg("--version").spawn().unwrap();
    ended.wait().unwrap();
    let text = serde_json::json!({
        "operation": operation,
        "key": null,
        "holder": holder(ended.id()),
        "since": { "secs_since_epoch": 1_798_766_792, "nanos_since_epoch": 0 },
        "start": { "on": on, "tip": from },
        "intent": { operation: body },
        "phase": 0,
        "progress": null,
        "group": group,
        "group_born": null,
        "recovering": null,
        "failed": null,
    });
    std::fs::write(marker(repo).with_file_name("rwv-hold"), "").unwrap();
    std::fs::write(marker(repo), text.to_string()).unwrap();
}

#[cfg(feature = "test-pause")]
fn holder(pid: u32) -> String {
    repoweave::body_of_pid(pid)
}

/// Without the hooks the test-pause feature builds, no test that kills runs.
#[cfg(not(feature = "test-pause"))]
fn holder(_: u32) -> String {
    String::new()
}
