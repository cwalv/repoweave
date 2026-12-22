//! A remote a fetch could not complete is reported with what git refused, not
//! with the `From <url>` line git prints first.

use std::path::{Path, PathBuf};

use crate::common;

const MEMBER: &str = "local/org/a";

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn advance(bare: &Path) {
    let scratch = common::tempdir().unwrap();
    let work = scratch.path().join("work");
    common::git_in(
        scratch.path(),
        &["clone", bare.to_str().unwrap(), work.to_str().unwrap()],
    );
    common::git_in(&work, &["config", "user.email", "t@t"]);
    common::git_in(&work, &["config", "user.name", "T"]);
    std::fs::write(work.join("news"), "news").unwrap();
    common::git_in(&work, &["add", "."]);
    common::git_in(&work, &["commit", "-m", "news"]);
    common::git_in(&work, &["push", "origin", "HEAD:main"]);
}

#[test]
fn the_unconfirmed_cause_carries_the_lines_git_refused_with() {
    let ws = common::build_workspace("alpha", &[(MEMBER, "owned")]);
    let member: PathBuf = ws.workspace.join(MEMBER);
    advance(&ws.manifest_bares[0].1);
    let locked = member.join(".git/refs/remotes/origin/main.lock");
    std::fs::write(&locked, "").unwrap();

    let out = common::rwv()
        .args(["fetch", "--repo", MEMBER])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();

    assert!(!out.status.success());
    let said = text(&out.stderr);
    assert!(said.contains("error: "), "{said}");
    assert!(
        !said.contains("could not be fetched: From "),
        "the cause is not the From header: {said}"
    );
}
