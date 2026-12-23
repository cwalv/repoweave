//! A landing stopped in a conflict that git ends, by finishing it or by
//! giving it up: a verb that only reads says where the member stands and that
//! the landing waits, and writes nothing.

use crate::common;
use crate::common::unchanged::{assert_unchanged, everything};
use serde_json::Value;
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";

struct Stopped {
    weave: common::PushWorkspace,
    seat: PathBuf,
    app: PathBuf,
    branch: String,
    stood: String,
}

fn commit_shared(dir: &Path, text: &str) {
    std::fs::write(dir.join("shared.txt"), text).unwrap();
    common::git_in(dir, &["add", "shared.txt"]);
    common::git_in(dir, &["commit", "-q", "-m", text.trim_end()]);
}

/// The landing of the workweave `seat`, stopped where its member and the
/// primary's both add `shared.txt`.
fn stopped(history: &str) -> Stopped {
    let weave = common::build_workspace("proj", &[(APP, "owned")]);
    let root = weave.workspace.parent().unwrap();
    common::cli::succeed(
        &["workweave", "create", "--project", "proj", "seat"],
        &weave.workspace,
    );
    let seat = root.join(".workweaves/proj--seat");
    let app = seat.join(APP);
    commit_shared(&weave.workspace.join(APP), "primary\n");
    common::cli::succeed(&["lock", "--commit"], &weave.workspace);
    commit_shared(&app, "seat\n");
    let branch = common::git_in(&app, &["branch", "--show-current"]);
    let stood = common::git_in(&app, &["rev-parse", "HEAD"]);

    let set_history = ["branch", "set-history", history];
    common::cli::succeed(&set_history, &weave.workspace);
    let of_the_member = [&set_history[..], &["--repo", APP]].concat();
    common::cli::succeed(&of_the_member, &weave.workspace);

    let out = common::cli::run(&["land"], &seat);

    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(seat.join(".rwv-op").exists(), "{said}");
    let unresolved = common::git_in(&app, &["diff", "--name-only", "--diff-filter=U"]);
    assert_eq!(unresolved, "shared.txt", "{said}");
    Stopped {
        weave,
        seat,
        app,
        branch,
        stood,
    }
}

impl Stopped {
    fn git(&self, args: &[&str]) {
        let out = common::git()
            .args(args)
            .current_dir(&self.app)
            .env("GIT_EDITOR", "true")
            .output()
            .unwrap();
        let said = common::cli::describe(&out);
        assert!(out.status.success(), "git {args:?}: {said}");
    }

    fn assert_named_and_nothing_written(&self, what: &str) {
        let root = self.weave.workspace.parent().unwrap();
        let tip = common::git_in(&self.app, &["rev-parse", "HEAD"]);
        let before = everything(root);
        let run = |args: &[&str]| {
            let out = common::cli::run(args, &self.seat);
            let said = format!("{what}: rwv {args:?}: {}", common::cli::describe(&out));
            assert_unchanged(&before, root, &said);
            (out, said)
        };

        let (_, said) = run(&["status"]);
        assert!(said.contains("land in progress"), "{said}");
        assert!(said.contains("land --continue"), "{said}");

        let (out, said) = run(&["status", "--json"]);
        let status: Value = serde_json::from_slice(&out.stdout).expect(&said);
        assert!(status["op"].is_object(), "{said}");
        let repos = status["repos"].as_array().unwrap();
        let row = repos.iter().find(|r| r["path"] == APP).unwrap();
        assert_eq!(row["branch"], self.branch, "{said}");
        assert_eq!(row["tip"], tip, "{said}");
        assert!(row["mid_op"].is_null(), "{said}");

        let (_, said) = run(&["doctor"]);
        assert!(said.contains("op-stopped"), "{said}");
        let (out, said) = run(&["doctor", "--json"]);
        let doctor: Value = serde_json::from_slice(&out.stdout).expect(&said);
        let found = doctor["violations"].as_array().unwrap();
        assert!(found.iter().any(|v| v["kind"] == "op-stopped"), "{said}");
    }
}

const STOPS: [(&str, &str); 2] = [("linear", "rebase"), ("merge", "merge")];

#[test]
fn status_and_doctor_write_nothing_where_git_finished_the_stop() {
    for (history, verb) in STOPS {
        let at = stopped(history);
        std::fs::write(at.app.join("shared.txt"), "both\n").unwrap();
        at.git(&["add", "shared.txt"]);
        at.git(&[verb, "--continue"]);
        assert_ne!(common::git_in(&at.app, &["rev-parse", "HEAD"]), at.stood);
        at.assert_named_and_nothing_written(&format!("{verb} finished"));
    }
}

#[test]
fn status_and_doctor_write_nothing_where_git_gave_the_stop_up() {
    for (history, verb) in STOPS {
        let at = stopped(history);
        at.git(&[verb, "--abort"]);
        assert_eq!(common::git_in(&at.app, &["rev-parse", "HEAD"]), at.stood);
        at.assert_named_and_nothing_written(&format!("{verb} given up"));
    }
}
