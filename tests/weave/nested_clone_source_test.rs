//! What a repository was cloned from keeps what it holds, and its branches are
//! no server's: a branch deleted there may have its last copy in the clone,
//! under a remote's name.

use std::path::{Path, PathBuf};
use std::process::Output;

use super::nested_clone_remote_test::served;
use super::nested_clone_removal_test::{
    add_a_submodule_to, commit, in_sh, unreachable, Weave, APP, IGNORED, TYPED, UNTRACKED,
};
use crate::common;
use crate::common::cli::{describe, run, succeed};

const CREATE: &[&str] = &["workweave", "create", "--project", "proj", "seat"];

/// A seat whose app has a submodule, made from the primary's once `before` was
/// done to that. Gives the primary's and the seat's.
fn with_a_submodule(before: impl Fn(&Path)) -> (Weave, PathBuf, PathBuf) {
    let weave = Weave::with_a_seat();
    weave.goes(&weave.delete(&[]));
    let app = common::under(weave.primary(), APP);
    add_a_submodule_to(&weave, &app);
    let sub = app.join("sub");
    before(&sub);
    succeed(&["lock", "--commit"], weave.primary());
    succeed(CREATE, weave.primary());
    let nest = weave.app().join("sub");
    (weave, sub, nest)
}

/// Has a branch `mine` of its own, which nothing else has.
fn unpublished(sub: &Path) {
    common::git_in(sub, &["checkout", "-q", "-b", "mine"]);
    commit(sub, "work.txt", TYPED);
    common::git_in(sub, &["checkout", "-q", "--detach", "main"]);
}

fn removed(weave: &Weave, retires: bool) -> Output {
    match retires {
        true => run(&["land", "--retire"], &weave.seat),
        false => weave.delete(&[]),
    }
}

fn store_of(repo: &Path) -> PathBuf {
    let ask = ["rev-parse", "--absolute-git-dir"];
    PathBuf::from(common::git_in(repo, &ask).trim())
}

#[test]
fn the_last_copy_of_a_branch_deleted_in_the_primarys_submodule_is_asked_about() {
    type Logs = fn(&Path);
    let logs: [(&str, Logs); 3] = [
        ("kept", |_| {}),
        ("expired", |nest| {
            common::git_in(nest, &["reflog", "expire", "--expire=now", "--all"]);
        }),
        ("none", |nest| {
            std::fs::remove_dir_all(store_of(nest).join("logs")).unwrap();
        }),
    ];
    for retires in [false, true] {
        for is_worked_in in [false, true] {
            for (log, set) in logs {
                let (weave, sub, nest) = with_a_submodule(unpublished);
                served(&weave, &nest, &weave.upstream());
                if is_worked_in {
                    common::git_in(&nest, &["checkout", "-q", "-B", "main"]);
                    commit(&nest, "pushed.txt", TYPED);
                    let to = weave.upstream();
                    let push = ["push", "-q", to.to_str().unwrap(), "HEAD:refs/heads/work"];
                    common::git_in(&nest, &push);
                    common::git_in(&nest, &["checkout", "-q", "--detach", "HEAD~1"]);
                }
                set(&nest);
                common::git_in(&sub, &["branch", "-q", "-D", "mine"]);
                let out = removed(&weave, retires);
                let what = format!("logs {log}, retires {retires}, worked in {is_worked_in}");
                assert!(!out.status.success(), "{what}: {}", describe(&out));
                assert!(nest.exists(), "{what}: {}", describe(&out));
                assert!(
                    describe(&out).contains("origin/mine"),
                    "{what}: {}",
                    describe(&out)
                );
            }
        }
    }
}

/// Neither asks the server, which answers nobody.
#[test]
fn what_the_primarys_submodule_keeps_goes_unasked() {
    type Before = fn(&Path);
    let ways: [(&str, Before); 3] = [
        ("a branch of its own", unpublished),
        ("one the member records", |sub| {
            unpublished(sub);
            common::git_in(sub, &["checkout", "-q", "mine"]);
            let app = sub.parent().unwrap();
            common::git_in(app, &["commit", "-qam", "record it"]);
        }),
        ("a remote's branch as last fetched", |sub| {
            common::git_in(sub, &["checkout", "-q", "--detach"]);
            common::git_in(sub, &["branch", "-q", "-D", "main"]);
            for tag in ["v1", "rel"] {
                common::git_in(sub, &["tag", "-d", tag]);
            }
        }),
    ];
    for retires in [false, true] {
        for (what, before) in ways {
            let (weave, _, nest) = with_a_submodule(before);
            unreachable(&weave, &nest);
            let out = removed(&weave, retires);
            assert!(out.status.success(), "{what}: {}", describe(&out));
            assert!(!weave.seat.exists(), "{what}: {}", describe(&out));
        }
    }
}

#[test]
fn where_the_primarys_submodule_is_gone_the_server_is_asked() {
    let gone = || {
        let (weave, sub, nest) = with_a_submodule(|_| {});
        std::fs::remove_dir_all(store_of(&sub)).unwrap();
        (weave, nest)
    };
    let (weave, nest) = gone();
    unreachable(&weave, &nest);
    weave.stays(&weave.delete(&[]), &nest, &["no answer"]);
    let (weave, nest) = gone();
    served(&weave, &nest, &weave.upstream());
    weave.goes(&weave.delete(&[]));
}

/// The branch is one of a submodule of the submodule.
#[test]
fn the_last_copy_is_asked_about_at_any_depth() {
    let allow = ["-c", "protocol.file.allow=always"];
    let (weave, sub, nest) = with_a_submodule(|sub| {
        let inner = common::git_in(sub, &["remote", "get-url", "origin"]);
        let add = ["submodule", "add", "-q", inner.trim(), "inner"];
        common::git_in(sub, &[&allow[..], &add].concat());
        common::git_in(sub, &["commit", "-qm", "inner"]);
        unpublished(&sub.join("inner"));
        common::git_in(sub.parent().unwrap(), &["commit", "-qam", "record it"]);
    });
    let inner = nest.join("inner");
    assert!(inner.join("base.txt").exists());
    for nest in [&nest, &inner] {
        served(&weave, nest, &weave.upstream());
    }
    common::git_in(sub.join("inner"), &["branch", "-q", "-D", "mine"]);
    let out = weave.delete(&[]);
    weave.stays(&out, &inner, &["origin/mine"]);
}

/// The one it was cloned from is a submodule of the seat, and goes with it.
#[test]
fn a_store_that_goes_too_keeps_nothing() {
    let (weave, _, sub) = with_a_submodule(|_| {});
    unpublished(&sub);
    let nest = common::under(weave.app(), IGNORED);
    std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
    common::git_in(weave.app(), &["clone", "-q", "sub", IGNORED]);
    for nest in [&nest, &sub] {
        served(&weave, nest, &weave.upstream());
    }
    weave.stays(&weave.delete(&[]), &nest, &["branch mine", "origin/mine"]);
    common::git_in(&sub, &["branch", "-q", "-D", "mine"]);
    weave.stays(&weave.delete(&[]), &nest, &["origin/mine"]);
}

/// Its log names the server while it lasts; then the server is asked.
#[test]
fn a_clone_from_a_server_is_asked_about_once_its_log_has_expired() {
    for is_expired in [false, true] {
        let weave = Weave::with_a_seat();
        let nest = common::under(weave.app(), IGNORED);
        std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
        let serves = weave.outside().join("serves");
        let upload = format!("exec git upload-pack {}\n", in_sh(&weave.upstream()));
        std::fs::write(&serves, upload).unwrap();
        let ssh = format!("core.sshCommand=sh {}", in_sh(&serves));
        let url = "ssh://example.invalid/upstream";
        let clone = [
            "-c",
            &ssh,
            "-c",
            "ssh.variant=simple",
            "clone",
            "-q",
            "--no-tags",
            url,
        ];
        let into = nest.to_str().unwrap();
        common::git_in(weave.outside(), &[&clone[..], &[into]].concat());
        unreachable(&weave, &nest);
        if !is_expired {
            weave.goes(&weave.delete(&[]));
            continue;
        }
        common::git_in(&nest, &["reflog", "expire", "--expire=now", "--all"]);
        let out = weave.delete(&[]);
        weave.stays(&out, &nest, &["no answer"]);
        served(&weave, &nest, &weave.upstream());
        weave.goes(&weave.delete(&[]));
    }
}

/// A clone somebody staged stands in the index as a submodule does.
#[test]
fn a_clone_staged_with_everything_else_is_asked_about_as_one_that_is_not() {
    for retires in [false, true] {
        for case in [
            "a commit of its own",
            "its remote is gone",
            "the primary alone had it",
        ] {
            let weave = Weave::with_a_seat();
            let nest = common::under(weave.app(), UNTRACKED);
            let from = match case {
                "the primary alone had it" => {
                    let primary = common::under(weave.primary(), APP);
                    common::git_in(&primary, &["checkout", "-q", "-b", "mine"]);
                    commit(&primary, "mine.txt", TYPED);
                    primary
                }
                _ => weave.upstream(),
            };
            let clone = ["clone", "-q", "--no-tags", from.to_str().unwrap()];
            common::git_in(
                weave.outside(),
                &[&clone[..], &[nest.to_str().unwrap()]].concat(),
            );
            common::git_in(&nest, &["checkout", "-q", "--detach"]);
            match case {
                "a commit of its own" => commit(&nest, "work.txt", TYPED),
                "its remote is gone" => std::fs::remove_dir_all(&from).unwrap(),
                _ => {
                    common::git_in(&from, &["checkout", "-q", "main"]);
                    common::git_in(&from, &["branch", "-q", "-D", "mine"]);
                }
            }
            common::git_in(weave.app(), &["add", "-A"]);
            let listed = common::git_in(weave.app(), &["ls-files", "-s", UNTRACKED]);
            assert!(listed.starts_with("160000"), "{listed}");
            common::git_in(weave.app(), &["commit", "-qm", "all of it"]);
            let out = match retires {
                true => run(&["land", "--retire"], &weave.seat),
                false => weave.delete(&["--discard-uncommitted", "--discard-unlanded"]),
            };
            assert!(
                nest.exists(),
                "{case}, retires {retires}: {}",
                describe(&out)
            );
            assert!(
                describe(&out).contains("nest"),
                "{case}: {}",
                describe(&out)
            );
        }
    }
}
