//! `docs/reference/formats.md` lists the verbs that write `rwv.lock` and the
//! verbs that write none. Each listed writer is driven against a lock a newer
//! rwv wrote and refuses, leaving the lock byte for byte (the merge driver,
//! which git runs to write the merged file, leaves the conflict standing with
//! both sides whole); each listed
//! non-writer is driven where a member stands ahead of its pin and leaves the
//! lock byte for byte.
//! The lists here are the page's: a verb added to either without a drive
//! here, or driven here and dropped from the page, fails.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::common::{self, cli};

const MEMBER: &str = "github/acme/lib";

struct Weave {
    _w: common::PushWorkspace,
    root: PathBuf,
    project: PathBuf,
}

fn weave() -> Weave {
    let w = common::build_workspace("app", &[(MEMBER, "owned")]);
    let root = w.workspace.clone();
    cli::succeed(&["lock", "--commit"], &root);
    common::git_in(root.join("projects/app"), &["push", "-q", "origin", "HEAD"]);
    Weave {
        project: root.join("projects/app"),
        root,
        _w: w,
    }
}

fn seat_of(w: &Weave) -> PathBuf {
    cli::succeed(&["workweave", "create", "--project", "app", "p"], &w.root);
    w.root.parent().unwrap().join(".workweaves/app--p")
}

fn newer(project: &Path) {
    newer_uncommitted(project);
    common::git_in(project, &["commit", "-qam", "newer lock"]);
}

fn newer_uncommitted(project: &Path) {
    let path = project.join("rwv.lock");
    let mut lock: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for entry in lock["repositories"].as_object_mut().unwrap().values_mut() {
        entry["shallow"] = serde_json::Value::Bool(true);
    }
    // raw lock bytes: a field this rwv's builder cannot write is the subject.
    std::fs::write(&path, serde_json::to_string_pretty(&lock).unwrap()).unwrap();
}

fn commit_file(dir: &Path, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    common::git_in(dir, &["add", "-A"]);
    common::git_in(dir, &["commit", "-q", "-m", file]);
}

/// A drive: the workspace to run in, the arguments, and the project whose
/// newer lock the run meets.
struct Drive {
    dir: PathBuf,
    args: Vec<String>,
    lock_of: PathBuf,
}

fn drive(dir: &Path, args: &[&str], lock_of: &Path) -> Drive {
    Drive {
        dir: dir.to_path_buf(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        lock_of: lock_of.to_path_buf(),
    }
}

/// Each listed writer, set up over a newer lock where it reads one.
fn writer(token: &str, w: &Weave) -> Drive {
    match token {
        "lock" | "lock --commit" | "update --remote" | "branch create" | "switch"
        | "workweave create" | "member pin" | "member remove" | "member set-branch"
        | "member set-url" | "member place" | "member add" | "member move" => {
            setup_in_primary(token, w)
        }
        "sync" => {
            let seat = seat_of(w);
            commit_file(&w.root.join(MEMBER), "root.txt", "root\n");
            cli::succeed(&["lock", "--commit"], &w.root);
            newer(&w.project);
            drive(&seat, &["sync"], &w.project)
        }
        "land" => {
            let seat = seat_of(w);
            commit_file(&seat.join(MEMBER), "seat.txt", "seat\n");
            cli::succeed(&["lock", "--commit"], &seat);
            newer(&w.project);
            drive(&seat, &["land"], &w.project)
        }
        "--continue" => {
            // A newer lock reaches a stopped sync only as an edit, since the
            // tip it takes in was judged when it began.
            let seat = seat_of(w);
            commit_file(&seat.join(MEMBER), "same.txt", "seat\n");
            cli::succeed(&["lock", "--commit"], &seat);
            commit_file(&w.root.join(MEMBER), "same.txt", "root\n");
            cli::succeed(&["lock", "--commit"], &w.root);
            let stopped = cli::run(&["sync"], &seat);
            assert!(
                seat.join(".rwv-op").exists(),
                "the sync stops on the conflict: {}",
                cli::describe(&stopped)
            );
            commit_file_resolved(&seat.join(MEMBER), "same.txt", "both\n");
            let seat_project = seat.join("projects/app");
            newer_uncommitted(&seat_project);
            drive(&seat, &["sync", "--continue"], &seat_project)
        }
        "cherry-pick" => {
            cli::succeed(&["branch", "create", "stable", "--declared"], &w.root);
            cli::succeed(&["switch", "main"], &w.root);
            commit_file(&w.root.join(MEMBER), "pick.txt", "pick\n");
            cli::succeed(&["lock", "--commit"], &w.root);
            cli::succeed(&["switch", "stable"], &w.root);
            let seat = seat_of(w);
            let seat_project = seat.join("projects/app");
            newer(&seat_project);
            drive(&seat, &["cherry-pick", "main"], &seat_project)
        }
        "pull" | "--merge-upstream" => {
            forge_newer(w);
            let mut args = vec!["pull"];
            if token == "--merge-upstream" {
                commit_file(&w.project, "local.txt", "mine\n");
                args.push("--merge-upstream");
            }
            drive(&w.root, &args, &w.project)
        }
        "init" => {
            newer(&w.project);
            let other = w.root.join("projects/other");
            std::fs::create_dir_all(&other).unwrap();
            common::git_in(&other, &["init", "-q", "-b", "main"]);
            std::fs::copy(w.project.join("rwv.lock"), other.join("rwv.lock")).unwrap();
            commit_file(&other, "README", "other\n");
            drive(
                &w.root,
                &[
                    "init",
                    "other",
                    "--history",
                    "linear",
                    "--adopt-project-repo",
                ],
                &other,
            )
        }
        "lock --merge-driver" => {
            newer(&w.project);
            let lock = w.project.join("rwv.lock");
            let base = w.root.join("base.lock");
            let theirs = w.root.join("theirs.lock");
            std::fs::copy(&lock, &base).unwrap();
            std::fs::copy(&lock, &theirs).unwrap();
            let base = base.display().to_string();
            let ours = lock.display().to_string();
            let theirs = theirs.display().to_string();
            drive(
                &w.project,
                &["lock", "--merge-driver", &base, &ours, &theirs],
                &w.project,
            )
        }
        other => panic!("formats.md lists `{other}` as a lock writer, and no drive here runs it"),
    }
}

fn commit_file_resolved(dir: &Path, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
    common::git_in(dir, &["add", file]);
}

fn setup_in_primary(token: &str, w: &Weave) -> Drive {
    let other = "github/acme/other";
    match token {
        "member add" => {
            let dir = common::under(&w.root, other);
            std::fs::create_dir_all(&dir).unwrap();
            common::git_in(&dir, &["init", "-q", "-b", "main"]);
            commit_file(&dir, "README", "other\n");
            common::git_in(&dir, &["remote", "add", "origin", &common::file_url(&dir)]);
        }
        "member move" => {
            cli::succeed(&["init", "other", "--history", "linear"], &w.root);
            cli::succeed(&["activate", "app"], &w.root);
        }
        "switch" => {
            cli::succeed(&["branch", "create", "stable", "--declared"], &w.root);
            newer(&w.project);
            cli::succeed(&["switch", "main"], &w.root);
            return drive(&w.root, &["switch", "stable"], &w.project);
        }
        _ => {}
    }
    newer(&w.project);
    let args: Vec<&str> = match token {
        "lock" => vec!["lock"],
        "lock --commit" => vec!["lock", "--commit"],
        "update --remote" => vec!["update", "--remote"],
        "branch create" => vec!["branch", "create", "feat"],
        "switch" => vec!["switch", "stable"],
        "workweave create" => vec!["workweave", "create", "--project", "app", "q"],
        "member pin" => vec!["member", "pin", MEMBER, "HEAD"],
        "member remove" => vec!["member", "remove", MEMBER],
        "member set-branch" => vec!["member", "set-branch", MEMBER, "dev", "--new"],
        "member set-url" => vec![
            "member",
            "set-url",
            MEMBER,
            "https://example.invalid/acme/lib.git",
        ],
        "member place" => vec!["member", "place", MEMBER],
        "member add" => vec!["member", "add", "--adopt", other, "--role", "owned"],
        "member move" => vec!["member", "move", MEMBER, "--to", "other"],
        _ => unreachable!(),
    };
    drive(&w.root, &args, &w.project)
}

/// The project's upstream given a commit holding a newer lock, which the
/// pull fetches.
fn forge_newer(w: &Weave) {
    let forge = w.root.parent().unwrap().join("forge");
    let bare = common::git_in(&w.project, &["remote", "get-url", "origin"]);
    common::git_in(
        w.root.parent().unwrap(),
        &["clone", "-q", bare.trim(), forge.to_str().unwrap()],
    );
    newer(&forge);
    common::git_in(&forge, &["push", "-q", "origin", "HEAD"]);
}

/// Each listed non-writer, run where its member stands ahead of its pin, so
/// a verb that wrote the lock would move the pin.
fn non_writer(token: &str, w: &Weave) -> Drive {
    commit_file(&w.root.join(MEMBER), "ahead.txt", "ahead\n");
    let args: &[&str] = match token {
        "push" => &["push"],
        "doctor" => &["doctor"],
        "activate" => &["activate", "app"],
        "update" => &["update"],
        "pull --reset-to-upstream" => &["pull", "--reset-to-upstream"],
        other => panic!("formats.md lists `{other}` as writing no lock, and no drive here runs it"),
    };
    drive(&w.root, args, &w.project)
}

/// The tokens of formats.md's lists: a span in backticks, `rwv ` dropped,
/// a bare word after an `rwv member` span read as that member verb.
fn listed() -> (BTreeSet<String>, BTreeSet<String>) {
    let page = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/reference/formats.md"),
    )
    .unwrap();
    let section = page
        .split("### The verbs that write the lock\n")
        .nth(1)
        .expect("formats.md has the writers section");
    let (writers, rest) = section
        .split_once("\n\n`rwv push`")
        .expect("the writers list ends at the line naming the verbs that write none");
    let none = format!("`rwv push`{}", rest.split("\n\n").next().unwrap());
    let tokens = |text: &str| {
        let mut group: Option<String> = None;
        text.split('`')
            .skip(1)
            .step_by(2)
            .map(|span| match span.strip_prefix("rwv ") {
                Some(command) => {
                    group = command
                        .split_whitespace()
                        .next()
                        .filter(|verb| ["member", "branch", "workweave"].contains(verb))
                        .map(str::to_owned);
                    command.to_owned()
                }
                None if !span.starts_with('-') => match &group {
                    Some(group) => format!("{group} {span}"),
                    None => span.to_owned(),
                },
                None => span.to_owned(),
            })
            .collect::<BTreeSet<_>>()
    };
    let none = tokens(&none)
        .into_iter()
        .filter(|token| !token.starts_with('-'))
        .collect();
    (tokens(writers), none)
}

fn bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path.join("rwv.lock")).unwrap()
}

#[test]
fn every_listed_lock_writer_refuses_a_newer_rwvs_lock_and_leaves_it_byte_for_byte() {
    let (writers, _) = listed();
    assert!(writers.len() >= 20, "{writers:?}");
    let mut failed = Vec::new();
    for token in &writers {
        let w = weave();
        let d = writer(token, &w);
        let before = (
            bytes(&d.lock_of),
            common::git_in(&d.lock_of, &["rev-parse", "HEAD"]),
        );
        let args: Vec<&str> = d.args.iter().map(String::as_str).collect();

        let out = cli::run(&args, &d.dir);

        let said = cli::describe(&out);
        let after = (
            bytes(&d.lock_of),
            common::git_in(&d.lock_of, &["rev-parse", "HEAD"]),
        );
        if token == "--continue" {
            if out.status.success() || after != before {
                failed.push(format!("{token}: `rwv {}`\n{said}", args.join(" ")));
            }
            continue;
        }
        if token == "lock --merge-driver" {
            let kept = String::from_utf8_lossy(&after.0)
                .contains(String::from_utf8_lossy(&before.0).as_ref());
            if out.status.code() != Some(1)
                || !said.contains("written by a newer rwv than this one")
                || !kept
                || after.1 != before.1
            {
                failed.push(format!("{token}: `rwv {}`\n{said}", args.join(" ")));
            }
            continue;
        }
        let judged = said.lines().any(|line| {
            cli::is_judged_line(
                line,
                repoweave::diagnosis::State::UnparseableProjectMalformed,
            )
        });
        if out.status.success()
            || !judged
            || !said.contains("written by a newer rwv than this one")
            || after != before
        {
            failed.push(format!("{token}: `rwv {}`\n{said}", args.join(" ")));
        }
    }
    assert!(failed.is_empty(), "{}", failed.join("\n\n"));
}

#[test]
fn every_listed_non_writer_leaves_the_lock_byte_for_byte() {
    let (_, none) = listed();
    assert!(none.len() >= 5, "{none:?}");
    for token in &none {
        let w = weave();
        let d = non_writer(token, &w);
        let before = bytes(&d.lock_of);
        let args: Vec<&str> = d.args.iter().map(String::as_str).collect();

        let out = cli::run(&args, &d.dir);

        assert_eq!(
            bytes(&d.lock_of),
            before,
            "{token}: {}",
            cli::describe(&out)
        );
    }
}
