//! The git an `rwv` command starts, as a `test-pause` build records them in
//! `RWV_TEST_GIT_TRACE`; the harness is `tests/common/spawn_count.rs`.
//!
//! The checked tests hold that the trace records what rwv starts, that every
//! rwv sharing a file appends to it, and that two measurements of one command
//! in one state agree, so a count reported from it can be taken again. The
//! ignored one prints, for a fixed set of commands in a project of three
//! members and two workweaves, how many git each starts with a tally by
//! arguments. The last checked test holds `workweave create` to a count.

use crate::common;
use common::scenario_sandbox::Repo;
use common::scenario_steps::{a, ww};
use common::spawn_count::{project_with_two_workweaves, reported_commands, started_by, table};

fn needs_trace() -> bool {
    if cfg!(feature = "test-pause") {
        return false;
    }
    common::report_skip("rwv traces the git it starts only in a test-pause build");
    true
}

#[test]
fn the_trace_holds_each_git_a_command_starts_and_every_rwv_appends_to_it() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let status = started_by(&sb, &ww("w1"), &["status"], &sb.root.join("status"));
    assert!(
        status.lines().iter().any(|line| line
            == "rev-parse --path-format=absolute --show-toplevel --git-dir --git-common-dir"),
        "rwv status asks where each checkout's top level is; traced:\n{}",
        status.lines().join("\n")
    );
    let listed = started_by(&sb, &a(), &["workweave", "list"], &sb.root.join("list"));
    assert!(listed.total() > 0, "rwv workweave list traced no git");

    let shared = sb.root.join("shared");
    let first = sb
        .rwv_command(&sb.place_root(&ww("w1")), &["status"])
        .env("RWV_TEST_GIT_TRACE", &shared)
        .output()
        .unwrap();
    assert!(first.status.success());
    let second = sb
        .rwv_command(&sb.place_root(&a()), &["workweave", "list"])
        .env("RWV_TEST_GIT_TRACE", &shared)
        .output()
        .unwrap();
    assert!(second.status.success());
    let both: Vec<String> = std::fs::read_to_string(&shared)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        both.iter()
            .map(|line| line.splitn(3, '\t').nth(2).unwrap_or_default())
            .map(str::to_owned)
            .collect::<Vec<_>>(),
        [status.lines(), listed.lines()].concat(),
        "a second rwv appends its git after the first's, and runs alike trace alike"
    );
}

#[test]
fn a_command_measured_twice_in_one_state_starts_the_same_git() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    for (at, args) in [
        (ww("w1"), &["status"][..]),
        (a(), &["workweave", "list"][..]),
        (ww("w1"), &["doctor"][..]),
    ] {
        let trace = sb.root.join("trace");
        let one = started_by(&sb, &at, args, &trace);
        let two = started_by(&sb, &at, args, &trace);
        assert_eq!(
            one, two,
            "rwv {args:?} started different git on a second run"
        );
        assert_eq!(
            one.tally().iter().map(|(n, _)| n).sum::<usize>(),
            one.total(),
            "the tally accounts for every start"
        );
    }
}

#[test]
fn a_command_that_starts_no_git_counts_zero() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let started = started_by(&sb, &a(), &["explain", "doctor"], &sb.root.join("explain"));
    assert_eq!(started.total(), 0, "{:?}", started.lines());
}

/// `cargo test --release --features test-pause --test scenario --
/// git_spawns_test::git_started_per_command --ignored --nocapture`
#[test]
#[ignore = "an instrument: prints how many git each command starts"]
fn git_started_per_command() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    eprintln!("{}", table(&sb, &reported_commands()));
}

#[test]
fn a_setter_asks_each_thing_of_the_project_once() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let member = Repo::Lib.rel_path();
    let lib = sb.checkout(&a(), Repo::Lib);
    let packages = [
        ("Cargo.toml", "[package]\nname = \"lib\"\n"),
        ("package.json", "{\"name\": \"lib\"}\n"),
    ];
    for (file, text) in packages {
        std::fs::write(lib.join(file), text).unwrap();
    }
    let args = ["member", "set-recurse-submodules", &member, "false"];
    let started = started_by(&sb, &a(), &args, &sb.root.join("setter"));
    let count = |git: &str| {
        let lines = started.lines();
        lines.iter().filter(|line| line.starts_with(git)).count()
    };
    let drivers = "config -z --show-scope --get-regexp ^merge";
    assert_eq!(count(drivers), 1, "{}", started.tally_text());
    let others = count("config --get merge") + count("config --local --get merge");
    assert_eq!(others, 0, "{}", started.tally_text());
    let has_a_commit = "rev-parse --verify -q HEAD^{commit}";
    assert_eq!(count(has_a_commit), 0, "{}", started.tally_text());
    let (lists, stores) = ("ls-tree -r -z --full-tree", "hash-object -w --stdin --no");
    let mut planned = started.lines();
    let first_stored = planned.iter().position(|line| line.starts_with(stores));
    planned.truncate(first_stored.expect("the new manifest is stored"));
    planned.sort();
    let twice = planned.chunk_by(|one, other| one == other);
    let twice: Vec<_> = twice.filter(|same| same.len() > 1).collect();
    let of_the_manifest_and_then_of_the_rest = ["-c core.fsmonitor=false cat-file --batch"; 2];
    assert_eq!(
        twice,
        [of_the_manifest_and_then_of_the_rest],
        "{}",
        started.tally_text()
    );
    assert_eq!(count(lists), 1, "{}", started.tally_text());
    let new_manifest_and_two_new_workspaces = 3;
    assert_eq!(
        count(stores),
        new_manifest_and_two_new_workspaces,
        "{}",
        started.tally_text()
    );
}

#[test]
fn an_uncommitted_edit_has_a_setter_ask_nothing_more() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let member = Repo::Lib.rel_path();
    let started = |recurse: &str| {
        let args = ["member", "set-recurse-submodules", &member, recurse];
        started_by(&sb, &a(), &args, &sb.root.join(recurse))
    };
    let clean = started("false");
    let attributes = sb.checkout(&a(), Repo::Proj).join(".gitattributes");
    let by_hand = std::fs::read_to_string(&attributes).unwrap() + "# by hand\n";
    std::fs::write(attributes, by_hand).unwrap();
    let edited = started("true");
    assert_eq!(edited.total(), clean.total(), "{}", edited.tally_text());
}

#[test]
fn a_create_asks_each_thing_once_before_its_first_plan_and_once_after_it() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let args = ["workweave", "create", "--project", "proj", "w3"];
    let started = started_by(&sb, &a(), &args, &sb.root.join("create"));
    let all = started.places();
    let at = |what: &str| all.iter().position(|(_, args)| args.starts_with(what));
    let judged = &all[..at("worktree add").unwrap()];

    let texts = "cat-file --batch";
    let mut asked = std::collections::BTreeMap::new();
    for one in judged.iter().filter(|(_, args)| *args != texts) {
        *asked.entry(one).or_insert(0) += 1;
    }
    let again: Vec<_> = asked.iter().filter(|(_, times)| **times > 1).collect();
    assert!(again.is_empty(), "asked more than once: {again:#?}");
    let judging = |what: &str| {
        judged
            .iter()
            .filter(|(_, args)| args.starts_with(what))
            .count()
    };
    let records_and_the_start_commits_files = 2;
    assert_eq!(
        judging(texts),
        records_and_the_start_commits_files,
        "{judged:#?}"
    );
    let sought = judged
        .iter()
        .find(|(_, args)| args.starts_with("rev-parse") && args.ends_with(":rwv.toml"));
    assert_eq!(sought, None, "no commit is searched for a file it lacks");
    let the_projects_whole_view = 1;
    assert_eq!(
        judging("ls-files -v"),
        the_projects_whole_view,
        "{judged:#?}"
    );

    let what_is_tracked = at("ls-files -z").unwrap();
    let moves = |(_, args): &(&str, &str)| {
        args.starts_with("update-ref") || args.starts_with("symbolic-ref")
    };
    let from = all[..what_is_tracked].iter().rposition(moves).unwrap() + 1;
    let until = all[from..]
        .iter()
        .position(|(_, args)| args.contains(" status "))
        .unwrap();
    let between: Vec<&str> = all[from..from + until]
        .iter()
        .map(|(_, args)| args.trim_start_matches("-c core.fsmonitor=false "))
        .map(|args| args.split(" -").next().unwrap())
        .collect();
    assert_eq!(
        between,
        [
            "config",
            "for-each-ref",
            "worktree list",
            "rev-parse",
            "ls-files",
            "ls-tree",
            "cat-file"
        ],
        "{:#?}",
        &all[from..from + until]
    );
}

/// Of what each removal asks of one checkout or store before it writes, the look asks a
/// thing once and the look again under the claims once more. Beside that the status is
/// asked twice in the first: for what tools made, before all that stands is read, and for
/// what a person has, after it, so that nothing comes in between unseen.
#[test]
fn a_removal_asks_one_place_the_same_thing_once_in_a_look() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let makes = ["branch", "create", "gone", "--target", "main"];
    started_by(&sb, &a(), &makes, &sb.root.join("made"));
    started_by(&sb, &a(), &["switch", "main"], &sb.root.join("made"));
    for args in [
        &["branch", "delete", "gone"][..],
        &["workweave", "delete", "w2", "--project", "proj"],
    ] {
        let started = started_by(&sb, &a(), args, &sb.root.join("removal"));
        let all = started.places();
        let writes = |(_, args): &(&str, &str)| args.starts_with("update-ref");
        let until = all.iter().position(writes).unwrap();
        let mut asked = std::collections::BTreeMap::new();
        for (dir, args) in &all[..until] {
            *asked.entry((*dir, *args)).or_insert(0) += 1;
        }
        let over = |(dir, args): &(&str, &str)| match args.contains(" status ") {
            true => 3,
            false if dir.ends_with("projects/proj") => 3,
            false => 2,
        };
        let more: Vec<_> = asked
            .iter()
            .filter(|(one, times)| **times > over(one))
            .collect();
        assert!(!asked.is_empty() && more.is_empty(), "{args:?}: {more:#?}");
    }
}

/// A git first on the path makes the commit once the checkout was looked at and before the
/// refs of its clone are listed.
#[cfg(unix)]
#[test]
fn a_commit_made_as_a_delete_looks_is_noticed_and_the_same_line_goes_by_it() {
    let sb = project_with_two_workweaves();
    let found = common::cleared_env::command("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let git = String::from_utf8(found.stdout).unwrap().trim().to_owned();
    let (own, seat) = (sb.root.join("own-bin"), sb.checkout(&ww("w2"), Repo::App));
    let (clone, made) = (sb.checkout(&a(), Repo::App), sb.root.join("made"));
    std::fs::create_dir_all(&own).unwrap();
    let text = format!(
        "#!/bin/sh\nfor last; do :; done\ncase \"$PWD $last\" in\n'{}'*' refs/')\n\
         mkdir '{}' 2>/dev/null && '{git}' -C '{}' commit -q --allow-empty -m theirs;;\n\
         esac\nexec '{git}' \"$@\"\n",
        clone.display(),
        made.display(),
        seat.display(),
    );
    common::write_executable(&own.join("git"), text);
    let mut path = std::ffi::OsString::from(&own);
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap());
    let args = ["workweave", "delete", "w2", "--project", "proj"];
    let run = |path: Option<&std::ffi::OsStr>| {
        let mut command = sb.rwv_command(&sb.place_root(&a()), &args);
        command.envs(path.map(|path| ("PATH", path)));
        let out = command.output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        (out.status.code(), said)
    };
    let (code, said) = run(Some(&path));
    assert!(made.exists(), "the commit came between: {said}");
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("moves while rwv looks at it"), "{said}");
    assert!(
        said.contains("nothing was written, and the same line does it"),
        "{said}"
    );
    assert!(seat.exists());

    let (code, said) = run(None);
    assert_eq!(code, Some(0), "{said}");
    assert!(!seat.exists(), "{said}");
    let stays = common::cleared_env::command("git")
        .args(["log", "-1", "--format=%s", "proj--w2"])
        .current_dir(&clone)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&stays.stdout).trim(),
        "theirs",
        "{said}"
    );
}

const GIT_PER_MEMBER_IN_THE_PARENT: usize = 12;
const GIT_PER_MEMBER_IN_THE_NEW_SEAT: usize = 3;

#[test]
fn creating_a_seat_starts_a_fixed_number_of_git_per_member_and_none_in_a_sibling_seat() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let mut siblings = vec![ww("w1"), ww("w2")];
    // A filesystem that clones files adds one hash of the source's files in
    // the parent. What is placed is verified before it comes to the seat.
    for (withheld, name, extra) in [(Some("reflink,hard-link"), "w3", 0), (None, "w4", 1)] {
        sb.withhold(withheld);
        let started = started_by(
            &sb,
            &a(),
            &["workweave", "create", "--project", "proj", name],
            &sb.root.join("create"),
        );
        for sibling in &siblings {
            assert_eq!(
                started.touching(&sb.place_root(sibling)),
                Vec::<&str>::new(),
                "creating {name} reads no sibling seat: nothing it creates is checked out there"
            );
        }
        for member in Repo::MEMBERS {
            let in_parent = started.touching(&sb.checkout(&a(), member));
            assert!(
                in_parent.len() <= GIT_PER_MEMBER_IN_THE_PARENT + extra,
                "{} git in the parent's {member:?} creating {name}, at most {}:\n{}",
                in_parent.len(),
                GIT_PER_MEMBER_IN_THE_PARENT + extra,
                in_parent.join("\n")
            );
            let in_seat = started.touching(&sb.checkout(&ww(name), member));
            assert!(
                in_seat.len() <= GIT_PER_MEMBER_IN_THE_NEW_SEAT,
                "{} git in {name}'s {member:?}, at most {}:\n{}",
                in_seat.len(),
                GIT_PER_MEMBER_IN_THE_NEW_SEAT,
                in_seat.join("\n")
            );
        }
        siblings.push(ww(name));
    }
    sb.withhold(None);
}

#[cfg(target_os = "macos")]
#[test]
fn on_a_mac_rwv_status_asks_apples_go_between_once_and_starts_the_git_it_names() {
    if needs_trace() {
        return;
    }
    const GO_BETWEEN: &str = "/usr/bin/git";
    let asked = common::cleared_env::command(GO_BETWEEN)
        .arg("--exec-path")
        .output()
        .unwrap();
    if !asked.status.success() {
        common::report_skip("this Mac has no command line tools behind /usr/bin/git");
        return;
    }
    let real =
        std::path::Path::new(String::from_utf8(asked.stdout).unwrap().trim_end()).join("git");
    let sb = project_with_two_workweaves();
    let started = common::spawn_count::started_with_path(
        &sb,
        &ww("w1"),
        &["status"],
        &sb.root.join("status"),
        Some("/usr/bin:/bin:/usr/sbin:/sbin".as_ref()),
    );
    let lines = started.lines();
    let through_go_between: Vec<&str> = started
        .programs()
        .into_iter()
        .zip(&lines)
        .filter(|(program, _)| *program == GO_BETWEEN)
        .map(|(_, args)| args.as_str())
        .collect();
    assert_eq!(
        through_go_between,
        ["--exec-path"],
        "rwv status starts the go-between once, to ask it where git is"
    );
    let rest: Vec<&str> = started
        .programs()
        .into_iter()
        .filter(|program| *program != GO_BETWEEN)
        .collect();
    assert!(
        rest.len() > 1,
        "rwv status started {} other git",
        rest.len()
    );
    assert!(
        rest.iter()
            .all(|program| std::path::Path::new(program) == real),
        "every other git starts from {}: {rest:?}",
        real.display()
    );
}

#[cfg(unix)]
#[test]
fn a_git_of_the_users_first_on_path_is_the_git_every_start_runs() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let found = common::cleared_env::command("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let git = String::from_utf8(found.stdout).unwrap().trim().to_owned();
    let own = sb.root.join("own-bin");
    let ran = sb.root.join("own-git-ran");
    std::fs::create_dir_all(&own).unwrap();
    common::write_executable(
        &own.join("git"),
        format!(
            "#!/bin/sh\necho ran >> '{}'\nexec '{git}' \"$@\"\n",
            ran.display()
        ),
    );
    let mut path = std::ffi::OsString::from(&own);
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap());
    let started = common::spawn_count::started_with_path(
        &sb,
        &ww("w1"),
        &["status"],
        &sb.root.join("status"),
        Some(&path),
    );
    assert!(started.total() > 1, "{:?}", started.lines());
    assert!(
        started.programs().iter().all(|program| *program == "git"),
        "each git is left for PATH to find: {:?}",
        started.programs()
    );
    assert_eq!(
        std::fs::read_to_string(&ran).unwrap().lines().count(),
        started.total(),
        "each git rwv starts is the one first on PATH"
    );
}

#[cfg(unix)]
#[test]
fn a_folder_first_on_path_holding_a_link_to_a_git_is_the_git_rwv_uses() {
    if needs_trace() {
        return;
    }
    let sb = project_with_two_workweaves();
    let found = common::cleared_env::command("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let git = String::from_utf8(found.stdout).unwrap().trim().to_owned();
    let linked = sb.root.join("linked-bin");
    std::fs::create_dir_all(&linked).unwrap();
    std::os::unix::fs::symlink(&git, linked.join("git")).unwrap();
    let mut path = std::ffi::OsString::from(&linked);
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap());
    let started = common::spawn_count::started_with_path(
        &sb,
        &ww("w1"),
        &["status"],
        &sb.root.join("status"),
        Some(&path),
    );
    assert!(started.total() > 1, "{:?}", started.lines());
    assert!(
        started.programs().iter().all(|program| *program == "git"),
        "the link to {git} first on PATH is left for PATH to find, never swapped: {:?}",
        started.programs()
    );
}

fn git_started_by_a_dry_run_push_over(unpublished: usize) -> usize {
    let ws = common::build_workspace("p", &[("github/o/lib", "owned")]);
    let project = ws.workspace.join("projects").join("p");
    for n in 0..unpublished {
        common::git_in(
            &project,
            &["commit", "-q", "--allow-empty", "-m", &format!("work {n}")],
        );
    }
    let trace = ws._tmp.path().join("trace");
    let out = common::rwv()
        .env("RWV_TEST_GIT_TRACE", &trace)
        .args(["push", "--dry-run"])
        .current_dir(&ws.workspace)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::read_to_string(&trace).unwrap().lines().count()
}

#[test]
fn a_dry_run_push_starts_the_same_git_over_twenty_unpublished_project_commits_as_over_sixty() {
    if needs_trace() {
        return;
    }
    let twenty = git_started_by_a_dry_run_push_over(20);
    let sixty = git_started_by_a_dry_run_push_over(60);
    assert_eq!(twenty, sixty);
}
