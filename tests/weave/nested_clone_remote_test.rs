//! A remote on this machine counts only where all of it stays: it is looked for
//! where git would fetch it from, and it is the store that counts, not the path.

use std::path::{Path, PathBuf};

use super::nested_clone_removal_test::{
    add_a_submodule, add_a_submodule_to, bare_origin, commit, in_sh, offered, reach_origin_through,
    Weave, APP, IGNORED, LIB, TYPED,
};
use crate::common;
use crate::common::cli::{describe, run};

/// A seat with a clone in the app that holds a commit, all of it on `hub.git`
/// beside the weave.
fn with_a_hub() -> (Weave, PathBuf, PathBuf) {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    let hub = weave.outside().join("hub.git");
    bare_origin(&weave, &nest, &hub);
    (weave, nest, hub)
}

fn set_origin(nest: &Path, url: &str) {
    common::git_in(nest, &["remote", "set-url", "origin", url]);
}

fn slashed(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

/// `to`, which is beside the weave, as git is told it from `from`.
fn relative(weave: &Weave, from: &Path, to: &Path) -> String {
    let outside = repoweave::path_spelling::resolve(weave.outside()).unwrap();
    let from = repoweave::path_spelling::resolve(from).unwrap();
    let up = from.strip_prefix(&outside).unwrap().components().count();
    format!(
        "{}{}",
        "../".repeat(up),
        to.file_name().unwrap().to_str().unwrap()
    )
}

/// It goes while the hub stands, and stays, named, once that is gone.
fn follows_the_hub(what: &str, seat: impl Fn() -> (Weave, PathBuf, PathBuf)) {
    let (weave, nest, hub) = seat();
    std::fs::remove_dir_all(&hub).unwrap();
    let out = weave.delete(&[]);
    assert!(
        describe(&out).contains("where no repository stands now"),
        "{what}: {}",
        describe(&out)
    );
    weave.stays(&out, &nest, &[]);
    let (weave, _, _) = seat();
    let out = weave.delete(&[]);
    assert!(out.status.success(), "{what}: {}", describe(&out));
}

#[test]
fn a_remote_is_looked_for_where_instead_of_sends_git() {
    let rewritten = || {
        let (weave, nest, hub) = with_a_hub();
        set_origin(&nest, "me:hub.git");
        let key = format!("url.{}/.insteadOf", slashed(weave.outside()));
        (weave, nest, hub, key)
    };
    let in_its_own = || {
        let (weave, nest, hub, key) = rewritten();
        common::git_in(&nest, &["config", &key, "me:"]);
        (weave, nest, hub)
    };
    follows_the_hub("its own config", in_its_own);
    let in_an_included = || {
        let (weave, nest, hub, key) = rewritten();
        let included = weave.outside().join("included");
        let into = included.to_str().unwrap();
        common::git_in(&nest, &["config", "--file", into, &key, "me:"]);
        common::git_in(&nest, &["config", "include.path", &slashed(&included)]);
        (weave, nest, hub)
    };
    follows_the_hub("an included file", in_an_included);
    let of_the_person = || {
        let (weave, nest, hub, key) = rewritten();
        let home = weave.primary().join(".git-of-the-person");
        common::git_in(
            &nest,
            &["config", "--file", home.to_str().unwrap(), &key, "me:"],
        );
        (weave, nest, hub, home)
    };
    let (weave, nest, hub, global) = of_the_person();
    let delete = |weave: &Weave, global: &Path| {
        let mut delete = common::rwv();
        delete.args(["workweave", "delete", "--project", "proj", "seat"]);
        delete.env("GIT_CONFIG_GLOBAL", global);
        delete.current_dir(weave.primary()).output().unwrap()
    };
    std::fs::remove_dir_all(hub).unwrap();
    weave.stays(
        &delete(&weave, &global),
        &nest,
        &["where no repository stands now"],
    );
    let (weave, _, _, global) = of_the_person();
    weave.goes(&delete(&weave, &global));
}

/// Where a push went says nothing of where it can be had from.
#[test]
fn only_the_url_that_is_fetched_from_counts() {
    type Pushes = fn(&Path, &str, &str);
    let ways: [(&str, Pushes); 2] = [
        ("pushurl", |nest, _, to| {
            common::git_in(nest, &["remote", "set-url", "--push", "origin", to]);
        }),
        ("pushInsteadOf", |nest, from, to| {
            let key = format!("url.{to}.pushInsteadOf");
            common::git_in(nest, &["config", &key, from]);
        }),
    ];
    for (what, pushes) in ways {
        let (weave, nest, hub) = with_a_hub();
        let gone = slashed(&weave.outside().join("gone.git"));
        set_origin(&nest, &gone);
        pushes(&nest, &gone, &slashed(&hub));
        let out = weave.delete(&[]);
        weave.stays(&out, &nest, &["where no repository stands now", "gone.git"]);

        let (weave, nest, hub) = with_a_hub();
        let gone = slashed(&weave.outside().join("gone.git"));
        set_origin(&nest, &slashed(&hub));
        pushes(&nest, &slashed(&hub), &gone);
        let out = weave.delete(&[]);
        assert!(out.status.success(), "{what}: {}", describe(&out));
    }
}

/// The push wrote `origin/main`, though the server git fetches from never had
/// the commit.
#[test]
fn what_was_pushed_to_another_url_is_not_on_the_server_fetched_from() {
    type Pushes = fn(&Path, &str, &str);
    let ways: [(&str, Pushes); 3] = [
        ("pushurl", |nest, _, to| {
            common::git_in(nest, &["remote", "set-url", "--push", "origin", to]);
        }),
        ("pushInsteadOf", |nest, server, to| {
            let key = format!("url.{to}.pushInsteadOf");
            common::git_in(nest, &["config", &key, server]);
        }),
        ("a second url", |nest, _, to| {
            common::git_in(nest, &["remote", "set-url", "--add", "origin", to]);
            common::git_in(nest, &["remote", "set-url", "--push", "origin", to]);
            common::git_in(nest, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
            common::git_in(nest, &["config", "--unset-all", "remote.origin.pushurl"]);
        }),
    ];
    for (what, pushes) in ways {
        for has_it in [false, true] {
            let weave = Weave::with_a_seat();
            let nest = weave.clone_at(IGNORED);
            commit(&nest, "work.txt", TYPED);
            let side = weave.outside().join("side.git");
            let init = ["init", "-q", "--bare", side.to_str().unwrap()];
            common::git_in(weave.outside(), &init);
            let serves = weave.outside().join("serves");
            let upstream = in_sh(&weave.upstream());
            std::fs::write(&serves, format!("exec git upload-pack {upstream}\n")).unwrap();
            if has_it {
                let push = ["push", "-q", "origin", "HEAD:refs/heads/work"];
                common::git_in(&nest, &push);
            }
            reach_origin_through(&nest, &serves);
            let server = common::git_in(&nest, &["remote", "get-url", "origin"]);
            pushes(&nest, server.trim(), &slashed(&side));
            if what != "a second url" {
                common::git_in(&nest, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
            }
            let copy = common::git_in(&nest, &["log", "-1", "--format=%s", "origin/main"]);
            assert_eq!(copy.trim(), "work.txt", "{what}: the push wrote it");
            std::fs::remove_dir_all(&side).unwrap();
            let out = weave.delete(&[]);
            if has_it {
                assert!(out.status.success(), "{what}: {}", describe(&out));
                continue;
            }
            assert!(!out.status.success(), "{what}: {}", describe(&out));
            weave.stays(&out, &nest, &["1 commit (branch main"]);
            let out = weave.delete(&["--discard-unpublished"]);
            weave.goes(&out);
            assert!(describe(&out).contains("clone scratch/nest: "), "{what}");
        }
    }
}

/// The clone's own record of where it stood names no commit made in it, as the
/// work was done beside it.
#[test]
fn a_clone_that_only_pushed_is_not_one_nobody_worked_in() {
    type Works = fn(&Weave, &Path);
    let ways: [(&str, Works); 2] = [
        ("in a linked worktree", |weave, nest| {
            let beside = weave.outside().join("beside");
            let add = ["worktree", "add", "-q", "-b", "work"];
            common::git_in(nest, &[&add[..], &[beside.to_str().unwrap()]].concat());
            commit(&beside, "work.txt", TYPED);
            common::git_in(&beside, &["push", "-q", "origin", "work"]);
            common::git_in(nest, &["worktree", "remove", beside.to_str().unwrap()]);
        }),
        ("in another clone", |weave, nest| {
            let other = weave.clone_into(&weave.outside().join("other"));
            commit(&other, "work.txt", TYPED);
            common::git_in(nest, &["fetch", "-q", other.to_str().unwrap(), "main"]);
            common::git_in(nest, &["reset", "-q", "--hard", "FETCH_HEAD"]);
            common::git_in(nest, &["push", "-q", "origin", "main"]);
            std::fs::remove_dir_all(other).unwrap();
        }),
    ];
    for (what, work) in ways {
        let weave = Weave::with_a_seat();
        let nest = weave.clone_at(IGNORED);
        let side = weave.outside().join("side.git");
        let init = ["init", "-q", "--bare", side.to_str().unwrap()];
        common::git_in(weave.outside(), &init);
        let serves = weave.outside().join("serves");
        let upstream = in_sh(&weave.upstream());
        std::fs::write(&serves, format!("exec git upload-pack {upstream}\n")).unwrap();
        reach_origin_through(&nest, &serves);
        let push_to = ["remote", "set-url", "--push", "origin", &slashed(&side)];
        common::git_in(&nest, &push_to);
        work(&weave, &nest);
        std::fs::remove_dir_all(&side).unwrap();
        let out = weave.delete(&[]);
        assert!(!out.status.success(), "{what}: {}", describe(&out));
        weave.stays(&out, &nest, &["1 commit (branch "]);
    }
}

/// So one whose pushes are only configured to go elsewhere goes with the
/// network down.
#[test]
fn a_clone_nobody_worked_in_is_not_asked_over_its_push_url() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    let fails = weave.outside().join("fails");
    std::fs::write(&fails, "exit 1\n").unwrap();
    reach_origin_through(&nest, &fails);
    let push_to = [
        "remote",
        "set-url",
        "--push",
        "origin",
        "ssh://example.invalid/mine",
    ];
    common::git_in(&nest, &push_to);
    weave.goes(&weave.delete(&[]));
}

#[test]
fn a_relative_url_is_read_from_where_git_reads_it() {
    let of_a_clone = || {
        let (weave, nest, hub) = with_a_hub();
        set_origin(&nest, &relative(&weave, &nest, &hub));
        (weave, nest, hub)
    };
    follows_the_hub("a clone", of_a_clone);
    let of_a_bare_one = || {
        let (weave, nest, hub) = with_a_hub();
        let bare = nest.with_file_name("bare.git");
        let (from, into) = (nest.to_str().unwrap(), bare.to_str().unwrap());
        common::git_in(weave.outside(), &["clone", "-q", "--bare", from, into]);
        set_origin(&bare, &relative(&weave, &bare, &hub));
        std::fs::remove_dir_all(&nest).unwrap();
        (weave, bare, hub)
    };
    follows_the_hub("a bare one", of_a_bare_one);
    let with_a_linked_worktree = || {
        let (weave, nest, hub) = with_a_hub();
        let beside = common::under(weave.app(), "scratch/deeper/still/beside");
        let add = [
            "worktree",
            "add",
            "-q",
            "--detach",
            beside.to_str().unwrap(),
        ];
        common::git_in(&nest, &add);
        set_origin(&nest, &relative(&weave, &nest, &hub));
        (weave, nest, hub)
    };
    follows_the_hub("one with a linked worktree", with_a_linked_worktree);
}

#[test]
fn a_relative_url_of_a_submodule_is_read_from_its_files() {
    let seat = || {
        let weave = Weave::with_a_seat();
        add_a_submodule(&weave);
        let sub = weave.app().join("sub");
        commit(&sub, "work.txt", TYPED);
        let hub = weave.outside().join("hub.git");
        bare_origin(&weave, &sub, &hub);
        set_origin(&sub, &relative(&weave, &sub, &hub));
        (weave, sub, hub)
    };
    let (weave, sub, hub) = seat();
    std::fs::remove_dir_all(hub).unwrap();
    let out = weave.delete(&["--discard-uncommitted"]);
    weave.stays(
        &out,
        &sub,
        &["submodule sub: ", "where no repository stands now"],
    );
    let (weave, _, _) = seat();
    let said = describe(&weave.delete(&["--discard-uncommitted"]));
    assert!(!said.contains("submodule sub: "), "{said}");
}

/// Each commit of one is on the other, however that is spelled.
#[test]
fn two_clones_that_have_only_each_other_both_stay() {
    type Spelled = fn(&Path, &str) -> String;
    let spellings: [(&str, Spelled); 8] = [
        ("its files", |_, other| format!("../{other}")),
        ("its git directory", |_, other| format!("../{other}/.git")),
        ("with dots", |_, other| format!("./.././{other}/./.git/")),
        ("a file url", |dir, other| {
            common::file_url(dir.join(other).join(".git"))
        }),
        ("a file url with dots", |dir, other| {
            format!("{}/./{other}/../{other}/.git", common::file_url(dir))
        }),
        ("an escaped file url", |dir, other| {
            common::file_url(dir.join(other)).replace("scratch", "%73cratch")
        }),
        ("a path with dots", |dir, other| {
            format!("{}/./{other}/../{other}/.git", slashed(dir))
        }),
        ("a rewritten url", |_, other| format!("me:{other}/.git")),
    ];
    for (what, spelled) in spellings {
        let weave = Weave::with_a_seat();
        let (one, two) = (weave.clone_at("scratch/one"), weave.clone_at("scratch/two"));
        commit(&one, "work.txt", TYPED);
        common::git_in(&two, &["pull", "-q", one.to_str().unwrap(), "main"]);
        let dir = one.parent().unwrap();
        for (nest, other) in [(&one, "two"), (&two, "one")] {
            let key = format!("url.{}/.insteadOf", slashed(dir));
            common::git_in(nest, &["config", &key, "me:"]);
            set_origin(nest, &spelled(dir, other));
            common::git_in(nest, &["fetch", "-q", "origin"]);
        }
        let out = weave.delete(&[]);
        assert!(!out.status.success(), "{what}: {}", describe(&out));
        let says = ["clone scratch/one: ", "clone scratch/two: ", "goes too"];
        weave.stays(&out, &one, &says);
        weave.stays(&out, &two, &[]);
    }
}

/// Each names a linked worktree of the other.
#[test]
fn two_clones_that_lead_to_each_other_by_a_worktree_both_stay() {
    let weave = Weave::with_a_seat();
    let (one, two) = (weave.clone_at("scratch/one"), weave.clone_at("scratch/two"));
    commit(&one, "work.txt", TYPED);
    common::git_in(&two, &["pull", "-q", one.to_str().unwrap(), "main"]);
    for (nest, of) in [(&one, "of-one"), (&two, "of-two")] {
        let at = common::under(weave.app(), &format!("scratch/x/y/{of}"));
        let add = ["worktree", "add", "-q", "--detach", at.to_str().unwrap()];
        common::git_in(nest, &add);
    }
    for (nest, url) in [(&one, "../x/y/of-two"), (&two, "../x/y/of-one")] {
        set_origin(nest, url);
        common::git_in(nest, &["fetch", "-q", "origin"]);
    }
    let out = weave.delete(&[]);
    weave.stays(&out, &one, &["clone scratch/one: ", "clone scratch/two: "]);
    weave.stays(&out, &two, &["goes too"]);
}

/// The commit is on a branch no checkout is on, so nothing but the two stores
/// has it.
#[test]
fn submodules_of_two_members_that_have_only_each_other_both_stay() {
    let weave = Weave::with_a_seat();
    let subs = [APP, LIB].map(|member| {
        let member = common::under(&weave.seat, member);
        add_a_submodule_to(&weave, &member);
        member.join("sub")
    });
    commit(&subs[0], "work.txt", TYPED);
    common::git_in(&subs[1], &["pull", "-q", subs[0].to_str().unwrap(), "HEAD"]);
    for (sub, other) in [(&subs[0], &subs[1]), (&subs[1], &subs[0])] {
        common::git_in(sub, &["branch", "-f", "work", "HEAD"]);
        common::git_in(sub, &["checkout", "-q", "--detach", "HEAD~1"]);
        set_origin(sub, &slashed(other));
    }
    let out = weave.delete(&["--discard-uncommitted", "--discard-unlanded"]);
    weave.stays(&out, &subs[0], &["submodule sub: ", "goes too"]);
    weave.stays(&out, &subs[1], &[]);
}

#[test]
fn a_member_and_a_clone_in_it_that_have_only_each_other_both_stay() {
    let weave = Weave::with_a_seat();
    weave.goes(&weave.delete(&[]));
    let app = common::under(weave.primary(), APP);
    let nest = common::under(&app, IGNORED);
    commit(&app, "work.txt", TYPED);
    std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
    let (from, into) = (app.to_str().unwrap(), nest.to_str().unwrap());
    common::git_in(weave.outside(), &["clone", "-q", from, into]);
    set_origin(&nest, "../../.git");
    set_origin(&app, "scratch/nest/.git");
    for repo in [&app, &nest] {
        common::git_in(repo, &["fetch", "-q", "origin"]);
    }
    let out = run(&["member", "remove", "--delete", APP], weave.primary());
    weave.stays(&out, &nest, &["clone scratch/nest: 2 commits (branch main"]);
    assert!(app.join("work.txt").exists());
}

/// Both a delete's and a retire's checkouts go in one run.
#[test]
fn clones_in_two_checkouts_that_have_only_each_other_both_stay() {
    for bare in [false, true] {
        let weave = Weave::with_a_seat();
        let one = weave.clone_at("scratch/one");
        commit(&one, "work.txt", TYPED);
        let two = common::under(common::under(&weave.seat, LIB), "scratch/two");
        std::fs::create_dir_all(two.parent().unwrap()).unwrap();
        let (from, into) = (one.to_str().unwrap(), two.to_str().unwrap());
        let clone: &[&str] = match bare {
            true => &["clone", "-q", "--bare", from, into],
            false => &["clone", "-q", from, into],
        };
        common::git_in(weave.outside(), clone);
        set_origin(&one, &slashed(&two));
        for out in [weave.delete(&[]), run(&["land", "--retire"], &weave.seat)] {
            weave.stays(&out, &one, &["goes too"]);
            weave.stays(&out, &two, &[]);
        }
    }
}

/// As a build tool keeps them in `member`: a mirror of a server, and a working
/// clone made of that with `flags`.
fn mirrored(weave: &Weave, member: &Path, flags: &[&str]) -> (PathBuf, PathBuf) {
    let mirror = common::under(member, "scratch/repositories/dep.git");
    let nest = common::under(member, "scratch/checkouts/dep");
    for at in [&mirror, &nest] {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    }
    let url = common::file_url(weave.upstream());
    let (kept, into) = (mirror.to_str().unwrap(), nest.to_str().unwrap());
    let make = ["clone", "-q", "--mirror", &url, kept];
    common::git_in(weave.outside(), &make);
    let clone = [&["clone", "-q"], flags, &[kept, into]].concat();
    common::git_in(weave.outside(), &clone);
    (mirror, nest)
}

#[test]
fn a_clone_of_a_mirror_beside_it_goes_with_it_unasked() {
    for flags in [&[][..], &["--shared"], &["--no-hardlinks"]] {
        let weave = Weave::with_a_seat();
        let (_, nest) = mirrored(&weave, &weave.app(), flags);
        common::git_in(&nest, &["checkout", "-q", "rel"]);
        let out = weave.delete(&[]);
        assert!(out.status.success(), "{flags:?}: {}", describe(&out));

        let app = common::under(weave.primary(), APP);
        mirrored(&weave, &app, flags);
        let out = run(&["member", "remove", "--delete", APP], weave.primary());
        assert!(out.status.success(), "{flags:?}: {}", describe(&out));

        let weave = Weave::with_a_seat();
        let (mirror, nest) = mirrored(&weave, &weave.app(), flags);
        commit(&nest, "work.txt", TYPED);
        common::git_in(&nest, &["push", "-q", "origin", "HEAD:refs/heads/work"]);
        let says = [
            "clone scratch/checkouts/dep: 1 commit (branch main",
            "clone scratch/repositories/dep.git: 1 commit",
        ];
        let out = weave.delete(&[]);
        weave.stays(&out, &nest, &says);
        weave.stays(&out, &mirror, &[]);
    }
}

/// The commit is on `hub.git` by a later one that this clone lacks; the other
/// clone has both.
#[test]
fn what_is_left_of_a_clone_is_looked_for_where_another_of_the_run_can_read_it() {
    for repo in [APP, LIB] {
        let (weave, nest, hub) = with_a_hub();
        let further = common::under(common::under(&weave.seat, repo), "scratch/further");
        std::fs::create_dir_all(further.parent().unwrap()).unwrap();
        let (from, into) = (hub.to_str().unwrap(), further.to_str().unwrap());
        common::git_in(weave.outside(), &["clone", "-q", from, into]);
        commit(&further, "later.txt", TYPED);
        common::git_in(&further, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
        set_origin(&nest, &slashed(&further));
        common::git_in(&nest, &["update-ref", "-d", "refs/remotes/origin/main"]);
        weave.goes(&weave.delete(&[]));
    }
}

/// Make `nest`'s origin a server that has what `bare` has when asked.
fn served(weave: &Weave, nest: &Path, bare: &Path) {
    let name = format!("serves-{}", bare.file_name().unwrap().to_str().unwrap());
    let serves = weave.outside().join(name);
    let upload = format!("exec git upload-pack {}\n", in_sh(bare));
    std::fs::write(&serves, upload).unwrap();
    reach_origin_through(nest, &serves);
}

/// The server saves the file as it answers.
#[test]
fn a_file_saved_outside_the_checkouts_while_a_remote_is_asked_is_judged_too() {
    let flagged = "rwv workweave delete seat --discard-unrecognized";
    for line in ["rwv workweave delete seat", "rwv land --retire", flagged] {
        for file in ["notes.md", "projects/notes.md"] {
            let (weave, nest, hub) = with_a_hub();
            common::git_in(&nest, &["update-ref", "-d", "refs/remotes/origin/main"]);
            let (saved, serves) = (weave.seat.join(file), weave.outside().join("serves"));
            let answers = format!("exec git upload-pack {}\n", in_sh(&hub));
            let saves = format!("echo mine > {}\n{answers}", in_sh(&saved));
            std::fs::write(&serves, saves).unwrap();
            reach_origin_through(&nest, &serves);
            let retires = line == "rwv land --retire";
            let at = [weave.primary(), &weave.seat][usize::from(retires)];
            let mut out = common::run_advised(line, at);
            let said = describe(&out);
            assert!(
                said.contains("nothing declares disposable") && said.contains(file),
                "{said}"
            );
            if line != flagged {
                weave.stays(&out, &saved, &["unrecognized-root-entries"]);
                std::fs::rename(&saved, weave.outside().join("kept")).unwrap();
                std::fs::write(&serves, answers).unwrap();
                let rerun = said.split('`').find(|words| words.starts_with("rwv "));
                out = common::run_advised(rerun.unwrap(), at);
            }
            weave.goes(&out);
        }
    }
}

/// One heard that the server dropped the branch; the other last fetched it.
#[test]
fn what_one_clone_last_fetched_does_not_overrule_what_the_server_answers_another() {
    for prunes in [false, true] {
        let (weave, nest, hub) = with_a_hub();
        let stale = common::under(common::under(&weave.seat, LIB), "scratch/stale");
        std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
        let (from, into) = (hub.to_str().unwrap(), stale.to_str().unwrap());
        common::git_in(weave.outside(), &["clone", "-q", from, into]);
        for at in [&nest, &stale] {
            served(&weave, at, &hub);
        }
        common::git_in(&hub, &["update-ref", "refs/heads/main", "main~1"]);
        match prunes {
            true => common::git_in(&nest, &["fetch", "-q", "--prune", "origin"]),
            false => common::git_in(&nest, &["update-ref", "-d", "refs/remotes/origin/main"]),
        };
        let out = weave.delete(&[]);
        assert!(!out.status.success(), "{prunes}: {}", describe(&out));
        weave.stays(&out, &nest, &["clone scratch/nest: 1 commit (branch main"]);
    }
}

/// The same library in two members, the branch made in one of them.
#[test]
fn what_one_submodule_last_fetched_does_not_overrule_what_the_server_answers_another() {
    let weave = Weave::with_a_seat();
    let subs = [APP, LIB].map(|member| {
        let member = common::under(&weave.seat, member);
        add_a_submodule_to(&weave, &member);
        member.join("sub")
    });
    let recorded = common::git_in(&subs[0], &["rev-parse", "HEAD"]);
    common::git_in(&subs[0], &["checkout", "-q", "-b", "feat"]);
    commit(&subs[0], "work.txt", TYPED);
    common::git_in(&subs[0], &["push", "-q", "origin", "feat"]);
    common::git_in(&subs[0], &["checkout", "-q", recorded.trim()]);
    common::git_in(&subs[1], &["fetch", "-q", "origin"]);
    for tag in ["v1", "rel"] {
        common::git_in(&subs[1], &["tag", "-d", tag]);
    }
    for sub in &subs {
        served(&weave, sub, &weave.upstream());
    }
    common::git_in(weave.upstream(), &["branch", "-q", "-D", "feat"]);
    let out = weave.delete(&["--discard-uncommitted", "--discard-unlanded"]);
    weave.stays(&out, &subs[0], &["submodule sub: 1 commit (branch feat"]);
}

/// A fetch that prunes leaves alone what its settings don't have it look for.
#[test]
fn a_branch_the_members_fetch_does_not_look_for_is_asked_for() {
    for in_a_clone in [false, true] {
        for drops in [false, true] {
            let weave = Weave::with_a_seat();
            weave.goes(&weave.delete(&[]));
            let app = common::under(weave.primary(), APP);
            let hub = weave.outside().join("app-hub.git");
            bare_origin(&weave, &app, &hub);
            let nest = common::under(&app, IGNORED);
            std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
            common::git_in(&app, &["clone", "-q", ".", IGNORED]);
            let of = if in_a_clone { &nest } else { &app };
            common::git_in(of, &["checkout", "-q", "-b", "feat"]);
            commit(of, "work.txt", TYPED);
            common::git_in(of, &["push", "-q", hub.to_str().unwrap(), "feat"]);
            common::git_in(of, &["checkout", "-q", "main"]);
            common::git_in(&app, &["remote", "set-branches", "origin", "main"]);
            let by_hand = "feat:refs/remotes/origin/feat";
            common::git_in(&app, &["fetch", "-q", "origin", by_hand]);
            if drops {
                common::git_in(&hub, &["update-ref", "-d", "refs/heads/feat"]);
            }
            let out = run(&["member", "remove", "--delete", APP], weave.primary());
            let said = describe(&out);
            assert_eq!(out.status.success(), !drops, "{in_a_clone}: {said}");
            assert_eq!(app.exists(), drops, "{in_a_clone}: {said}");
            assert!(!drops || said.contains("branch feat"), "{said}");
        }
    }
}

/// The branch the member's fetch does not look for has a later commit too.
#[test]
fn a_commit_below_a_branch_no_fetch_brought_is_held() {
    let weave = Weave::with_a_seat();
    weave.goes(&weave.delete(&[]));
    let app = common::under(weave.primary(), APP);
    let hub = weave.outside().join("app-hub.git");
    bare_origin(&weave, &app, &hub);
    common::git_in(&app, &["remote", "set-branches", "origin", "main"]);
    common::git_in(&app, &["checkout", "-q", "-b", "feat"]);
    commit(&app, "work.txt", TYPED);
    let other = weave.outside().join("other");
    let clone = [
        "clone",
        "-q",
        app.to_str().unwrap(),
        other.to_str().unwrap(),
    ];
    common::git_in(weave.outside(), &clone);
    commit(&other, "later.txt", TYPED);
    let push = ["push", "-q", hub.to_str().unwrap(), "HEAD:refs/heads/feat"];
    common::git_in(&other, &push);
    let out = run(&["member", "remove", "--delete", APP], weave.primary());
    assert!(out.status.success(), "{}", describe(&out));
    assert!(!app.exists());
}

/// What the one it was made of last fetched settles it, as nobody worked in it.
#[test]
fn an_untouched_clone_of_an_untouched_clone_goes_with_the_network_down() {
    let weave = Weave::with_a_seat();
    let first = weave.clone_at("scratch/first");
    let further = first.with_file_name("further");
    let (from, into) = (first.to_str().unwrap(), further.to_str().unwrap());
    common::git_in(weave.outside(), &["clone", "-q", from, into]);
    let fails = weave.outside().join("fails");
    std::fs::write(&fails, "exit 1\n").unwrap();
    reach_origin_through(&first, &fails);
    weave.goes(&weave.delete(&[]));
}

/// The member's own store is fetched by the removal itself.
#[test]
fn what_the_members_own_fetch_brings_counts_for_a_clone_in_it() {
    let primary = |drops: bool| {
        let weave = Weave::with_a_seat();
        weave.goes(&weave.delete(&[]));
        let app = common::under(weave.primary(), APP);
        let hub = weave.outside().join("app-hub.git");
        bare_origin(&weave, &app, &hub);
        let nest = common::under(&app, IGNORED);
        std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
        common::git_in(&app, &["clone", "-q", ".", IGNORED]);
        match drops {
            false => {
                commit(&nest, "work.txt", TYPED);
                common::git_in(&app, &["pull", "-q", nest.to_str().unwrap(), "main"]);
                common::git_in(&app, &["push", "-q", "origin", "main"]);
            }
            true => {
                commit(&app, "work.txt", TYPED);
                common::git_in(&app, &["push", "-q", "origin", "main"]);
                served(&weave, &nest, &hub);
                common::git_in(&nest, &["fetch", "-q", "origin"]);
                common::git_in(&hub, &["update-ref", "refs/heads/main", "main~1"]);
            }
        }
        let out = run(&["member", "remove", "--delete", APP], weave.primary());
        (weave, app, out)
    };
    let (_weave, app, out) = primary(false);
    assert!(out.status.success(), "{}", describe(&out));
    assert!(!app.exists());
    let (weave, app, out) = primary(true);
    weave.stays(&out, &app, &["branch main", "holds what no remote has"]);
}

#[test]
fn an_untouched_clone_of_the_member_in_the_member_goes_unasked() {
    let weave = Weave::with_a_seat();
    weave.goes(&weave.delete(&[]));
    let app = common::under(weave.primary(), APP);
    let nest = common::under(&app, IGNORED);
    std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
    common::git_in(&app, &["clone", "-q", ".", IGNORED]);
    common::git_in(&app, &["remote", "add", "nest", IGNORED]);
    common::git_in(&app, &["fetch", "-q", "nest"]);
    let out = run(&["member", "remove", "--delete", APP], weave.primary());
    assert!(out.status.success(), "{}", describe(&out));
    assert!(!nest.exists());
}

/// A clone of a member's checkout has the primary's store behind it.
#[test]
fn a_clone_of_a_checkout_whose_store_stays_goes_unasked() {
    for url in ["../..", "../../.git", ""] {
        let weave = Weave::with_a_seat();
        let nest = common::under(weave.app(), IGNORED);
        std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
        common::git_in(weave.app(), &["clone", "-q", ".", IGNORED]);
        commit(&nest, "work.txt", TYPED);
        common::git_in(&nest, &["push", "-q", "origin", "HEAD:refs/heads/work"]);
        if !url.is_empty() {
            set_origin(&nest, url);
        }
        let out = weave.delete(&[]);
        assert!(out.status.success(), "`{url}`: {}", describe(&out));
        assert!(!nest.exists());
        let kept = common::git_in(
            common::under(weave.primary(), APP),
            &["log", "-1", "--format=%s", "work"],
        );
        assert_eq!(kept.trim(), "work.txt");
    }
}

/// A linked checkout's submodules are in the primary's git directory, and go
/// with it.
#[test]
fn a_clone_of_a_submodule_that_goes_stays() {
    let weave = Weave::with_a_seat();
    add_a_submodule(&weave);
    let nest = common::under(weave.app(), IGNORED);
    std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
    common::git_in(weave.app(), &["clone", "-q", "sub", IGNORED]);
    commit(&nest, "work.txt", TYPED);
    common::git_in(&nest, &["push", "-q", "origin", "HEAD:refs/heads/work"]);
    let out = weave.delete(&["--discard-uncommitted"]);
    weave.stays(&out, &nest, &["clone scratch/nest: ", "goes too"]);
}

/// Nothing lists what stands in a git directory.
#[test]
fn a_remote_nothing_lists_holds_nothing_once_it_goes() {
    let weave = Weave::with_a_seat();
    weave.goes(&weave.delete(&[]));
    let app = common::under(weave.primary(), APP);
    let nest = weave.clone_into(&common::under(&app, IGNORED));
    commit(&nest, "work.txt", TYPED);
    bare_origin(&weave, &nest, &app.join(".git/hub.git"));
    let out = run(&["member", "remove", "--delete", APP], weave.primary());
    weave.stays(&out, &nest, &["hub.git", "goes too"]);
}

#[test]
fn a_remote_that_reads_its_commits_out_of_what_goes_holds_nothing() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    let hub = weave.outside().join("hub.git");
    let (from, into) = (nest.to_str().unwrap(), hub.to_str().unwrap());
    let clone = ["clone", "-q", "--bare", "--shared", from, into];
    common::git_in(weave.outside(), &clone);
    set_origin(&nest, &slashed(&hub));
    common::git_in(&nest, &["fetch", "-q", "origin"]);
    let says = ["branch main", "reads its commits out of what goes"];
    weave.stays(&weave.delete(&[]), &nest, &says);
    common::git_in(&hub, &["repack", "-qad"]);
    std::fs::remove_file(hub.join("objects/info/alternates")).unwrap();
    weave.goes(&weave.delete(&[]));
}

/// The last command `said` prints that waives nothing: the one to run again.
fn again(said: &str) -> String {
    said.split('`')
        .rfind(|words| words.starts_with("rwv ") && !words.contains(" --discard-"))
        .unwrap_or_else(|| panic!("no line to run again in {said}"))
        .to_owned()
}

#[test]
fn every_removal_refuses_over_a_clone_no_remote_that_stays_has_and_its_lines_lead_out() {
    type Leaves = fn(&Weave, &Path);
    let made: [(&str, Leaves); 4] = [
        ("where no repository stands now", |weave, nest| {
            let hub = weave.outside().join("hub.git");
            commit(nest, "work.txt", TYPED);
            bare_origin(weave, nest, &hub);
            std::fs::remove_dir_all(hub).unwrap();
        }),
        ("where no repository stands now", |weave, _untouched| {
            std::fs::rename(weave.upstream(), weave.outside().join("moved")).unwrap();
        }),
        ("goes too", |weave, nest| {
            commit(nest, "work.txt", TYPED);
            let two = nest.with_file_name("two");
            let (from, into) = (nest.to_str().unwrap(), two.to_str().unwrap());
            common::git_in(weave.outside(), &["clone", "-q", from, into]);
            set_origin(nest, &slashed(&two));
            common::git_in(nest, &["fetch", "-q", "--prune", "origin"]);
        }),
        ("a file, which rwv does not look into", |_, nest| {
            commit(nest, "work.txt", TYPED);
            let bundle = nest.with_file_name("nest.bundle");
            let make = ["bundle", "create", "-q", bundle.to_str().unwrap(), "--all"];
            common::git_in(nest, &make);
            set_origin(nest, &slashed(&bundle));
            common::git_in(nest, &["fetch", "-q", "origin"]);
        }),
    ];
    let remove = format!("rwv member remove {APP} --delete");
    let removals = [
        ("rwv workweave delete seat", false),
        ("rwv land --retire", true),
        (&remove, true),
    ];
    for (why, leave) in made {
        for (first, from_the_seat) in removals {
            for lets_go in [false, true] {
                let weave = Weave::with_a_seat();
                let nest = weave.clone_at(IGNORED);
                leave(&weave, &nest);
                let at = match from_the_seat {
                    true => weave.seat.clone(),
                    false => weave.primary().to_path_buf(),
                };
                let refused = common::run_advised(first, &at);
                weave.stays(&refused, &nest, &["clone scratch/nest: ", why]);
                let said = describe(&refused);
                let line = match lets_go {
                    true => offered(&said),
                    false => again(&said),
                };
                if !lets_go {
                    weave.stays(&common::run_advised(&line, &at), &nest, &[why]);
                    let kept = weave.outside().join("kept");
                    std::fs::rename(nest.parent().unwrap(), &kept).unwrap();
                }
                let out = common::run_advised(&line, &at);
                assert!(out.status.success(), "`{line}`: {}", describe(&out));
                assert!(!weave.app().exists(), "`{line}`: {}", describe(&out));
            }
        }
    }
}

/// As on a disk that is not mounted, which can leave its empty folder.
#[test]
fn a_remote_whose_folder_comes_back_holds_what_it_did() {
    for leaves_a_folder in [false, true] {
        let (weave, nest, hub) = with_a_hub();
        let away = weave.outside().join("away");
        std::fs::rename(&hub, &away).unwrap();
        if leaves_a_folder {
            std::fs::create_dir(&hub).unwrap();
        }
        let out = weave.delete(&[]);
        let at = "hub.git, where no repository stands now";
        let way = "mount or bring back a remote's folder where no repository stands now";
        let flag = "where such a folder is gone for good, let everything listed above go with it: ";
        let now = "is on no remote that is there now";
        weave.stays(&out, &nest, &[now, at, way, flag]);
        assert!(!describe(&out).contains("no longer"), "{}", describe(&out));
        if leaves_a_folder {
            std::fs::remove_dir(&hub).unwrap();
        }
        std::fs::rename(&away, &hub).unwrap();
        weave.goes(&weave.delete(&[]));
    }
}

/// It holds the commits it has, and none before.
#[test]
fn a_remote_with_a_cut_history_holds_only_what_it_has() {
    let (weave, nest, hub) = with_a_hub();
    std::fs::remove_dir_all(&hub).unwrap();
    let (from, into) = (common::file_url(&nest), hub.to_str().unwrap());
    let clone = ["clone", "-q", "--bare", "--depth", "1", &from, into];
    common::git_in(weave.outside(), &clone);
    common::git_in(&nest, &["fetch", "-q", "--prune", "origin"]);
    weave.stays(&weave.delete(&[]), &nest, &["2 commits (", "branch main"]);
    common::git_in(&hub, &["fetch", "-q", "--unshallow", &from]);
    weave.goes(&weave.delete(&[]));

    let (weave, nest, hub) = with_a_hub();
    std::fs::remove_dir_all(&hub).unwrap();
    let from = common::file_url(&nest);
    let clone = [
        "clone",
        "-q",
        "--bare",
        "--depth",
        "1",
        &from,
        hub.to_str().unwrap(),
    ];
    common::git_in(weave.outside(), &clone);
    let of_it = nest.with_file_name("of-it");
    std::fs::remove_dir_all(&nest).unwrap();
    let clone = [
        "clone",
        "-q",
        hub.to_str().unwrap(),
        of_it.to_str().unwrap(),
    ];
    common::git_in(weave.outside(), &clone);
    weave.goes(&weave.delete(&[]));
}

#[test]
fn what_a_remote_has_by_a_ref_that_keeps_nothing_does_not_count() {
    for kind in [
        "refs/jj/keep/x",
        "refs/worktree/x",
        "refs/bisect/bad",
        "refs/rwv/log/x/new/0",
        "refs/rwv/pre-op/x/checkout/app",
    ] {
        let (weave, nest, hub) = with_a_hub();
        common::git_in(&hub, &["update-ref", kind, "main"]);
        common::git_in(&hub, &["update-ref", "refs/heads/main", "main~1"]);
        let out = weave.delete(&[]);
        assert!(!out.status.success(), "{kind}: {}", describe(&out));
        weave.stays(&out, &nest, &["1 commit (branch main"]);
    }
    let (weave, _, hub) = with_a_hub();
    common::git_in(&hub, &["update-ref", "refs/rwv/backup/main/x", "main"]);
    common::git_in(&hub, &["update-ref", "refs/heads/main", "main~1"]);
    weave.goes(&weave.delete(&[]));

    let (weave, nest, hub) = with_a_hub();
    let work = common::git_in(&nest, &["rev-parse", "HEAD"]);
    common::git_in(&hub, &["update-ref", "refs/heads/main", "main~1"]);
    common::git_in(&hub, &["update-ref", "--no-deref", "HEAD", work.trim()]);
    weave.stays(&weave.delete(&[]), &nest, &["1 commit (branch main"]);
}

#[test]
fn a_remote_here_that_cannot_be_judged_holds_nothing() {
    type Unjudged = fn(&Path, &Path);
    let ways: [(&str, Unjudged); 5] = [
        ("a partial clone", |nest, hub| {
            std::fs::remove_dir_all(hub).unwrap();
            common::git_in(nest, &["config", "uploadpack.allowFilter", "true"]);
            let (from, into) = (common::file_url(nest), hub.to_str().unwrap());
            let clone = ["clone", "-q", "--bare", "--filter=blob:none", &from, into];
            common::git_in(nest, &clone);
        }),
        ("a bundle", |nest, hub| {
            std::fs::remove_dir_all(hub).unwrap();
            let make = ["bundle", "create", "-q", hub.to_str().unwrap(), "--all"];
            common::git_in(nest, &make);
        }),
        ("one that reads out of what is gone", |_, hub| {
            let lists = hub.join("objects/info/alternates");
            std::fs::write(lists, "../../gone/objects\n").unwrap();
        }),
        ("a file", |_, hub| {
            std::fs::remove_dir_all(hub).unwrap();
            std::fs::write(hub, "no bundle\n").unwrap();
        }),
        ("no HEAD", |_, hub| {
            std::fs::remove_file(hub.join("HEAD")).unwrap();
        }),
    ];
    for (what, unjudge) in ways {
        let (weave, nest, hub) = with_a_hub();
        unjudge(&nest, &hub);
        let out = weave.delete(&[]);
        assert!(!out.status.success(), "{what}: {}", describe(&out));
        let says = ["branch main", "its remote origin", "cannot be read: "];
        weave.stays(&out, &nest, &says);
        weave.goes(&weave.delete(&["--discard-unpublished"]));
    }
}

#[cfg(unix)]
#[test]
fn a_remote_in_a_folder_closed_to_the_person_holds_nothing() {
    use super::nested_clone_removal_test::set_mode;
    let (weave, nest, hub) = with_a_hub();
    let closed = weave.outside().join("closed");
    std::fs::create_dir(&closed).unwrap();
    let within = closed.join("hub.git");
    std::fs::rename(&hub, &within).unwrap();
    set_origin(&nest, within.to_str().unwrap());
    set_mode(&closed, 0o000);
    let out = weave.delete(&[]);
    set_mode(&closed, 0o700);
    weave.stays(&out, &nest, &["branch main", "cannot be read: "]);
    weave.goes(&weave.delete(&[]));
}
