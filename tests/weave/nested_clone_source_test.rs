//! What a repository was cloned from keeps what it holds, and its branches are
//! no server's: a branch deleted there may have its last copy in the clone,
//! under a remote's name.

use std::path::{Path, PathBuf};
use std::process::Output;

use super::nested_clone_remote_test::served;
use super::nested_clone_removal_test::{
    add_a_submodule_to, commit, in_sh, reach_origin_through, unreachable, Weave, APP, IGNORED,
    TYPED, UNTRACKED,
};
use crate::common;
use crate::common::cli::{describe, run, succeed};

/// Where [`served`] and [`unreachable`] have it.
const SERVER: &str = "ssh://example.invalid/upstream";
const CREATE: &[&str] = &["workweave", "create", "--project", "proj", "seat"];

/// A seat whose app has a submodule, made from the primary's once `before` was
/// done to that. Gives the primary's and the seat's.
fn with_a_submodule(before: impl Fn(&Path)) -> (Weave, PathBuf, PathBuf) {
    with_a_submodule_of(Weave::with_a_seat(), before)
}

fn with_a_submodule_of(weave: Weave, before: impl Fn(&Path)) -> (Weave, PathBuf, PathBuf) {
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

/// As a workweave made by an earlier rwv has it: the branches of `sub` under
/// the remote's name, and nothing that says whose they are.
fn made_before(nest: &Path, sub: &Path) {
    let from = common::file_url(sub);
    let fetch = ["fetch", "-q", &from, "+refs/heads/*:refs/remotes/origin/*"];
    common::git_in(nest, &fetch);
    let noted = "rwv.remote-branches-of";
    common::git_in(nest, &["config", "--unset-all", noted]);
}

fn cloned_from_a_server(weave: &Weave) -> PathBuf {
    let nest = common::under(weave.app(), IGNORED);
    std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
    let serves = weave.outside().join("serves");
    let upload = format!("exec git upload-pack {}\n", in_sh(&weave.upstream()));
    std::fs::write(&serves, upload).unwrap();
    let ssh = format!("core.sshCommand=sh {}", in_sh(&serves));
    let clone = [
        "-c",
        &ssh,
        "-c",
        "ssh.variant=simple",
        "clone",
        "-q",
        "--no-tags",
        SERVER,
    ];
    let into = nest.to_str().unwrap();
    common::git_in(weave.outside(), &[&clone[..], &[into]].concat());
    nest
}

/// End what the log at `log` says last on a byte that is not UTF-8.
fn said_in_latin_1(log: &Path) {
    let mut said = std::fs::read(log).unwrap();
    said.insert(said.len() - 1, 0xe9);
    std::fs::write(log, said).unwrap();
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
                made_before(&nest, &sub);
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
    made_before(&inner, &sub.join("inner"));
    common::git_in(sub.join("inner"), &["branch", "-q", "-D", "mine"]);
    let out = weave.delete(&[]);
    weave.stays(&out, &inner, &["origin/mine"]);
}

/// The primary's submodule had fetched `old` from the server, which has merged
/// and dropped it since, and so has the primary.
#[test]
fn a_branch_the_server_dropped_is_no_commit_of_a_submodule_rwv_made() {
    for is_moved in [false, true] {
        let weave = Weave::with_a_seat();
        let upstream = weave.upstream();
        let before = |sub: &Path| {
            common::git_in(&upstream, &["branch", "old", "rel^0"]);
            common::git_in(&upstream, &["tag", "-d", "rel"]);
            common::git_in(sub, &["tag", "-d", "rel"]);
            common::git_in(sub, &["fetch", "-q", "--no-tags", "origin"]);
            let url = ["remote", "set-url", "origin", SERVER];
            common::git_in(sub, &url);
        };
        let (weave, sub, nest) = with_a_submodule_of(weave, before);
        let listed = common::git_in(&nest, &["for-each-ref", "--format=%(refname)"]);
        assert!(listed.contains("refs/remotes/origin/old"), "{listed}");
        assert!(listed.contains("refs/heads/main"), "{listed}");
        common::git_in(&upstream, &["branch", "-q", "-D", "old"]);
        common::git_in(&sub, &["update-ref", "-d", "refs/remotes/origin/old"]);
        served(&weave, &nest, &upstream);
        if is_moved {
            let url = "ssh://example.invalid/moved";
            common::git_in(&nest, &["remote", "set-url", "origin", url]);
            weave.stays(&weave.delete(&[]), &nest, &["origin/old"]);
        } else {
            unreachable(&weave, &nest);
            weave.goes(&weave.delete(&[]));
        }
    }
}

/// Asked of a server that answers, and no longer has the branch.
#[test]
fn a_commit_that_only_a_push_left_under_a_remotes_name_is_asked_about() {
    for is_a_submodule in [true, false] {
        let (weave, nest, _) = with_a_servers_clone(is_a_submodule);
        let (upstream, both) = (weave.upstream(), weave.outside().join("both"));
        let at = in_sh(&upstream);
        let takes = format!("*receive-pack*) exec git receive-pack {at};;");
        let gives = format!("*) exec git upload-pack {at};;");
        std::fs::write(&both, format!("case \"$2\" in {takes} {gives} esac\n")).unwrap();
        reach_origin_through(&nest, &both);
        commit(&nest, "work.txt", TYPED);
        let made = common::git_in(&nest, &["rev-parse", "--short=12", "HEAD"]);
        common::git_in(&nest, &["push", "-q", "origin", "HEAD:refs/heads/side"]);
        common::git_in(&nest, &["checkout", "-q", "--detach", "HEAD~1"]);
        common::git_in(&nest, &["branch", "-q", "-f", "main", "HEAD"]);
        common::git_in(&upstream, &["branch", "-q", "-D", "side"]);

        let out = weave.delete(&[]);

        weave.stays(&out, &nest, &["origin/side", made.trim()]);
        common::git_in(
            &upstream,
            &[
                "fetch",
                "-q",
                &common::file_url(&nest),
                "+refs/remotes/origin/side:refs/heads/kept",
            ],
        );
        weave.goes(&weave.delete(&[]));
    }
}

/// A member's checkout, and what was set aside in its clone.
#[test]
fn words_that_are_not_utf_8_in_gits_logs_hold_no_checkout() {
    let weave = Weave::with_a_seat();
    let app = weave.app();
    common::git_in(&app, &["commit", "-q", "--allow-empty", "-m", "ends in e"]);
    let primary = common::under(weave.primary(), APP);
    common::git_in(&primary, &["merge", "-q", "proj--seat"]);
    std::fs::write(app.join("aside.txt"), TYPED).unwrap();
    common::git_in(&app, &["stash", "-q", "-u"]);
    said_in_latin_1(&store_of(&app).join("logs/HEAD"));
    said_in_latin_1(&primary.join(".git/logs/refs/stash"));

    weave.goes(&weave.delete(&[]));

    let aside = common::git_in(&primary, &["rev-list", "-g", "refs/stash"]);
    assert_eq!(aside.lines().count(), 1);
}

/// A clone of a server's in the seat's app, by its log or by what rwv noted.
/// Gives it and the primary's app.
fn with_a_servers_clone(is_a_submodule: bool) -> (Weave, PathBuf, PathBuf) {
    let weave = Weave::with_a_seat();
    let (weave, nest) = match is_a_submodule {
        true => {
            let served_there = |sub: &Path| {
                common::git_in(sub, &["remote", "set-url", "origin", SERVER]);
            };
            let (weave, _, nest) = with_a_submodule_of(weave, served_there);
            (weave, nest)
        }
        false => {
            let nest = cloned_from_a_server(&weave);
            (weave, nest)
        }
    };
    let primary = common::under(weave.primary(), APP);
    (weave, nest, primary)
}

/// One that is a folder here says nothing by the log of the server's clone.
#[test]
fn a_second_remote_that_is_a_folder_here_may_have_had_the_last_copy() {
    for is_a_submodule in [true, false] {
        let (weave, nest, primary) = with_a_servers_clone(is_a_submodule);
        served(&weave, &nest, &weave.upstream());
        common::git_in(&primary, &["checkout", "-q", "-b", "mine"]);
        commit(&primary, "mine.txt", TYPED);
        common::git_in(&primary, &["checkout", "-q", "main"]);
        let add = ["remote", "add", "prim", primary.to_str().unwrap()];
        common::git_in(&nest, &add);
        common::git_in(&nest, &["fetch", "-q", "--no-tags", "prim"]);
        common::git_in(&primary, &["branch", "-q", "-D", "mine"]);
        weave.stays(&weave.delete(&[]), &nest, &["prim/mine"]);
    }
}

/// A fork beside the upstream.
#[test]
fn a_second_remote_at_a_server_is_not_asked_about() {
    for is_a_submodule in [true, false] {
        let (weave, nest, _) = with_a_servers_clone(is_a_submodule);
        let fork = weave.upstream();
        common::git_in(&fork, &["checkout", "-q", "-b", "theirs"]);
        commit(&fork, "theirs.txt", TYPED);
        common::git_in(&fork, &["checkout", "-q", "main"]);
        served(&weave, &nest, &fork);
        let add = ["remote", "add", "fork", "ssh://example.invalid/fork"];
        common::git_in(&nest, &add);
        common::git_in(&nest, &["fetch", "-q", "--no-tags", "fork"]);
        let theirs = ["for-each-ref", "refs/remotes/fork/theirs"];
        assert!(!common::git_in(&nest, &theirs).is_empty());
        unreachable(&weave, &nest);
        weave.goes(&weave.delete(&[]));
    }
}

/// A folder was the remote, and is gone; the primary's branch has the rest.
#[test]
fn a_commit_only_a_submodules_log_has_is_named_where_its_remote_is_gone() {
    let (weave, _, nest) = with_a_submodule(|_| {});
    commit(&nest, "left.txt", TYPED);
    said_in_latin_1(&store_of(&nest).join("logs/HEAD"));
    common::git_in(&nest, &["checkout", "-q", "--detach", "HEAD~1"]);
    common::git_in(&nest, &["branch", "-q", "-f", "main", "HEAD"]);
    std::fs::rename(weave.upstream(), weave.outside().join("gone")).unwrap();
    let out = weave.delete(&[]);
    weave.goes(&out);
    let said = "sub had 1 commit that only its log still named";
    assert!(describe(&out).contains(said), "{}", describe(&out));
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
        let nest = cloned_from_a_server(&weave);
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
