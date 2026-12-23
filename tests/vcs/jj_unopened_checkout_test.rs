//! A checkout the jj engine cannot open: each verb that meets it prints why,
//! and exits as `rwv status` and a refused verb do.

use crate::common;
use crate::common::jj_command::{colocate, jj, rebase};
use crate::common::unchanged::{assert_unchanged, everything};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Output;

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";

struct Unopened {
    weave: common::PushWorkspace,
    seat: PathBuf,
    why: String,
}

/// The workweave `seat` of a weave of `app` and `lib`, whose `app` stands
/// where `jj rebase`, run in the primary, moved two branches, with nothing
/// that says which of them it was on.
fn unopened() -> Unopened {
    let weave = common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned")]);
    common::cli::succeed(
        &["workweave", "create", "--project", "proj", "seat"],
        &weave.workspace,
    );
    let seat = weave
        .workspace
        .parent()
        .unwrap()
        .join(".workweaves/proj--seat");
    let (home, app) = (weave.workspace.join(APP), seat.join(APP));
    let branch = common::git_in(&app, &["branch", "--show-current"]);
    std::fs::write(app.join("two.txt"), "two\n").unwrap();
    common::git_in(&app, &["add", "."]);
    common::git_in(&app, &["commit", "-q", "-m", "two"]);
    common::git_in(&app, &["branch", "beside"]);
    let log =
        PathBuf::from(common::git_in(&app, &["rev-parse", "--absolute-git-dir"])).join("logs/HEAD");
    let kept: String = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter(|line| !line.contains("checkout: moving"))
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(&log, kept).unwrap();
    std::fs::write(home.join("ahead.txt"), "ahead\n").unwrap();
    common::git_in(&home, &["add", "."]);
    common::git_in(&home, &["commit", "-q", "-m", "ahead"]);
    common::cli::succeed(&["lock", "--commit"], &weave.workspace);
    if !home.join(".jj").exists() {
        colocate(&home);
    }
    jj(&home, |_| {});
    rebase(
        &home,
        &common::git_in(&app, &["rev-parse", "HEAD"]),
        &common::git_in(&home, &["rev-parse", "HEAD"]),
    );
    let mut names = [branch, "beside".to_owned()];
    names.sort();
    Unopened {
        why: format!(
            "a jj command moved {} and left HEAD on none of them; run `git switch <branch>` there",
            names.join(" and ")
        ),
        weave,
        seat,
    }
}

impl Unopened {
    fn run(&self, args: &[&str]) -> (Output, String) {
        let root = self.weave.workspace.parent().unwrap();
        let before = everything(&root.join(".workweaves/proj--seat").join(APP));
        let out = common::cli::run(args, &self.seat);
        let said = format!("rwv {args:?}: {}", common::cli::describe(&out));
        assert_unchanged(&before, &self.seat.join(APP), &said);
        assert!(said.contains(&self.why), "{said}");
        (out, said)
    }
}

#[test]
fn status_names_why_a_checkout_does_not_open_and_reads_the_rest() {
    let at = unopened();

    let (out, said) = at.run(&["status"]);

    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(
        said.contains(&format!("rwv status: {APP}: could not ")),
        "{said}"
    );
    assert!(!said.contains("unreachable"), "{said}");
    assert!(!said.contains("remote add"), "{said}");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let row = text.lines().find(|line| line.starts_with(LIB)).unwrap();
    assert!(row.contains("[ok]"), "{said}");

    let (out, said) = at.run(&["status", "--json"]);
    assert_eq!(out.status.code(), Some(3), "{said}");
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    let unread = json["unread"].as_array().unwrap();
    assert_eq!(unread.len(), 1, "{said}");
    assert_eq!(unread[0]["subject"], APP, "{said}");
    assert!(unread[0]["error"].as_str().unwrap().contains(&at.why));
    let app = json["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|repo| repo["path"] == APP)
        .unwrap();
    assert_eq!(app["relation"], "unknown", "{said}");
}

/// A repository the engine refuses at open, for a verb that only reads too:
/// `config` is what of its configuration the engine cannot take.
fn refused_at_open(config: &str, why: &str) {
    let weave = common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned")]);
    let app = weave.workspace.join(APP);
    common::git_in(&app, &["config", "core.repositoryformatversion", "1"]);
    let file = app.join(".git/config");
    let written = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{written}{config}")).unwrap();

    for (args, code) in [
        (&["status"][..], 3),
        (&["lock"], 1),
        (&["lock", "--commit"], 1),
    ] {
        let out = common::cli::run(args, &weave.workspace);
        let said = format!("rwv {args:?}: {}", common::cli::describe(&out));
        assert_eq!(out.status.code(), Some(code), "{said}");
        assert!(said.contains(why), "{said}");
        assert!(said.contains("the git engine handles it"), "{said}");
        assert!(!said.contains("unreachable"), "{said}");
        assert!(!said.contains("remote add"), "{said}");
    }
    let out = common::cli::run(&["status"], &weave.workspace);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let row = |repo: &str| {
        let found = text.lines().find(|line| line.starts_with(repo));
        found.unwrap_or_else(|| panic!("no row for {repo}:\n{text}"))
    };
    assert!(row(APP).contains("[unknown]"), "{text}");
    assert!(row(LIB).contains("[ok]"), "{text}");
}

/// The repository put back from a backup without its `.jj`, which then names
/// commits git no longer holds.
#[test]
fn status_refuses_a_jj_store_that_names_commits_git_lacks_as_a_write_does() {
    let weave = common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned")]);
    let app = weave.workspace.join(APP);
    if !app.join(".jj").exists() {
        colocate(&app);
    }
    let kept = everything(&app.join(".git"));
    std::fs::write(app.join("since.txt"), "since\n").unwrap();
    common::git_in(&app, &["add", "."]);
    common::git_in(&app, &["commit", "-q", "-m", "since"]);
    jj(&app, |_| {});
    std::fs::remove_dir_all(app.join(".git")).unwrap();
    for (path, content) in &kept {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    std::fs::create_dir_all(app.join(".git/refs")).unwrap();
    let before = everything(&app);

    let out = common::cli::run(&["status"], &weave.workspace);

    let said = common::cli::describe(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(
        said.contains("which the git repository does not hold"),
        "{said}"
    );
    assert!(said.contains("[unknown]"), "{said}");
    assert_unchanged(&before, &app, &said);
}

#[test]
fn a_repository_whose_refs_are_in_reftable_is_refused_by_name() {
    refused_at_open(
        "[extensions]\n\trefStorage = reftable\n",
        "keeps its refs in the reftable format",
    );
}

#[test]
fn a_repository_with_an_extension_git_does_not_know_is_refused_by_name() {
    refused_at_open(
        "[extensions]\n\tnobodys = true\n",
        "it uses extensions.nobodys, which git does not know",
    );
}

#[test]
fn land_sync_and_lock_each_print_why_a_checkout_does_not_open() {
    let at = unopened();
    for args in [&["land"][..], &["sync"], &["lock"], &["lock", "--commit"]] {
        let (out, said) = at.run(args);
        assert_eq!(out.status.code(), Some(1), "{said}");
        assert!(!said.contains("edits dirty"), "{said}");
        assert!(!said.contains("commit your edits"), "{said}");
    }
}

/// A move onto a commit jj holds in conflict: a verb that only reads names
/// the move, and one that writes refuses to follow it, naming the file.
#[test]
fn land_sync_and_lock_name_the_conflict_a_move_would_bring() {
    let weave = common::build_workspace("proj", &[(APP, "owned")]);
    common::cli::succeed(
        &["workweave", "create", "--project", "proj", "seat"],
        &weave.workspace,
    );
    let root = weave.workspace.parent().unwrap();
    let seat = root.join(".workweaves/proj--seat");
    let (home, app) = (weave.workspace.join(APP), seat.join(APP));
    for (at, content) in [(&app, "two\n"), (&home, "ahead\n")] {
        std::fs::write(at.join("both.txt"), content).unwrap();
        common::git_in(at, &["add", "."]);
        common::git_in(at, &["commit", "-q", "-m", content.trim()]);
    }
    common::cli::succeed(&["lock", "--commit"], &weave.workspace);
    if !home.join(".jj").exists() {
        colocate(&home);
    }
    jj(&home, |_| {});
    rebase(
        &home,
        &common::git_in(&app, &["rev-parse", "HEAD"]),
        &common::git_in(&home, &["rev-parse", "HEAD"]),
    );
    let before = everything(&app);
    for args in [&["land"][..], &["sync"], &["lock"]] {
        let out = common::cli::run(args, &seat);
        let said = format!("rwv {args:?}: {}", common::cli::describe(&out));
        assert_unchanged(&before, &app, &said);
        assert_eq!(out.status.code(), Some(1), "{said}");
        assert!(
            said.contains("in conflict in both.txt; resolve it with jj first"),
            "{said}"
        );
        assert!(!said.contains("edits dirty"), "{said}");
    }
}
