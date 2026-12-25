//! A member with a file in ISO-8859-1, which git converts and jj does not:
//! after a `jj` command there each verb works, and the file stays as it is.

use crate::common;
use crate::common::jj_command::{jj, rebase};
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";
const LATIN: &[u8] = b"h\xe9 one\n";

fn commit(repo: &Path, name: &str, bytes: &[u8]) {
    std::fs::write(repo.join(name), bytes).unwrap();
    common::git_in(repo, &["add", "."]);
    common::git_in(repo, &["commit", "-q", "-m", name]);
}

/// A workspace, its workweave `seat`, and the member's checkout in each.
fn seat() -> (common::PushWorkspace, PathBuf, PathBuf, PathBuf) {
    seat_with(&[])
}

/// [`seat`], whose member holds `more` files in the same encoding.
fn seat_with(more: &[String]) -> (common::PushWorkspace, PathBuf, PathBuf, PathBuf) {
    let weave = common::build_verbatim_workspace("proj", &[(APP, "owned")], Some("linear"));
    let home = weave.workspace.join(APP);
    let attributes = b"*.latin working-tree-encoding=ISO-8859-1\n";
    commit(&home, ".gitattributes", attributes);
    for name in more {
        std::fs::write(home.join(name), LATIN).unwrap();
    }
    commit(&home, "f.latin", LATIN);
    common::cli::succeed(&["lock", "--commit"], &weave.workspace);
    common::cli::succeed(
        &["workweave", "create", "--project", "proj", "seat"],
        &weave.workspace,
    );
    let root = weave.workspace.parent().unwrap();
    let seat = root.join(".workweaves/proj--seat");
    let app = seat.join(APP);
    (weave, seat, home, app)
}

fn assert_holds(checkout: &Path, latin: &[u8], said: &str) {
    let stands = std::fs::read(checkout.join("f.latin")).unwrap();
    assert_eq!(
        stands.escape_ascii().to_string(),
        latin.escape_ascii().to_string(),
        "{said}"
    );
    assert_eq!(
        common::git_in(checkout, &["status", "--porcelain"]),
        "",
        "{said}"
    );
}

#[test]
fn each_verb_works_after_a_jj_command_beside_a_file_only_git_converts() {
    let (_weave, seat, home, app) = seat();
    assert_holds(&app, LATIN, "workweave create");
    commit(&app, "two.txt", b"two\n");
    let verbs: &[&[&str]] = &[
        &["status"],
        &["lock", "--commit"],
        &["sync"],
        &["doctor"],
        &["land"],
    ];
    for verb in verbs {
        jj(&app, |_| {});
        let out = common::cli::run(verb, &seat);
        let said = common::cli::describe(&out);
        assert!(out.status.success(), "{said}");
        assert!(!said.contains("f.latin"), "{said}");
        assert_holds(&app, LATIN, &said);
    }
    assert!(home.join("two.txt").exists());
    assert_holds(&home, LATIN, "land");
}

#[test]
fn a_landing_after_a_jj_command_writes_a_file_only_git_converts_as_git_does() {
    let (_weave, seat, home, app) = seat();
    let two = b"h\xe9 two\n";
    commit(&app, "f.latin", two);
    jj(&app, |_| {});

    let out = common::cli::succeed(&["land"], &seat);

    let said = common::cli::describe(&out);
    assert_holds(&home, two, &said);
    assert_holds(&app, two, &said);
}

#[test]
fn a_file_that_stands_as_git_stores_it_is_named_with_the_way_on_and_left() {
    const NAME: &str = "of two words.latin";
    let (_weave, seat, home, app) = seat_with(&[NAME.to_owned()]);
    commit(&app, "two.txt", b"two\n");
    commit(&home, "ahead.txt", b"ahead\n");
    let stored = "h\u{e9} one\n".as_bytes();
    std::fs::write(app.join(NAME), stored).unwrap();
    jj(&app, |_| {});
    let [two, ahead] = [&app, &home].map(|repo| common::git_in(repo, &["rev-parse", "HEAD"]));
    rebase(&home, &two, &ahead);

    let out = common::cli::succeed(&["lock", "--dirty"], &seat);

    let said = common::cli::describe(&out);
    let stands = format!("{NAME} stands as git stores it");
    assert!(said.contains(&stands), "{said}");
    let (_, way_on) = said.split_once("To have git write it, ").unwrap();
    let file = format!("delete '{}' and run", common::native(app.join(NAME)));
    assert!(way_on.starts_with(&file), "{said}");
    let command = way_on.split('`').nth(1).unwrap();
    assert_eq!(std::fs::read(app.join(NAME)).unwrap(), stored);
    let out = common::cli::succeed(&["status", "--json"], &seat);
    let status: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let repos = status["repos"].as_array().unwrap();
    let row = repos.iter().find(|row| row["path"] == APP).unwrap();
    assert_eq!(row["edits"]["changed"], 1, "{status}");

    std::fs::remove_file(app.join(NAME)).unwrap();
    let ran = common::cleared_env::command("sh")
        .args(["-c", command])
        .current_dir(&seat)
        .output()
        .unwrap();
    assert!(ran.status.success(), "{command}: {ran:?}");
    assert_eq!(std::fs::read(app.join(NAME)).unwrap(), LATIN, "{command}");
    assert_holds(&app, LATIN, &said);
}

/// What `rwv land` starts git for, after a `jj` command, where the member holds
/// `count` such files and the landing brings another version of one.
#[cfg(feature = "test-pause")]
fn conversions_of_a_landing(count: usize) -> Vec<String> {
    // Git and rwv read a file again that is dated in the second its index is.
    let settle = || std::thread::sleep(std::time::Duration::from_millis(1100));
    let more: Vec<String> = (1..count).map(|n| format!("{n}.latin")).collect();
    let (weave, seat, home, app) = seat_with(&more);
    settle();
    for checkout in [&home, &app] {
        common::git_in(checkout, &["update-index", "--force-write-index"]);
    }
    commit(&app, "f.latin", b"h\xe9 two\n");
    jj(&app, |_| {});
    let trace = weave.workspace.parent().unwrap().join("trace");
    let out = common::rwv()
        .args(["land"])
        .current_dir(&seat)
        .env("RWV_TEST_GIT_TRACE", &trace)
        .output()
        .unwrap();
    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    assert_holds(&home, b"h\xe9 two\n", &said);
    let started = std::fs::read_to_string(trace).unwrap();
    let converts = |line: &&str| line.contains("hash-object") || line.contains("--filters");
    started
        .lines()
        .filter(converts)
        .map(str::to_owned)
        .collect()
}

#[cfg(feature = "test-pause")]
#[test]
fn a_landing_asks_git_for_the_changed_files_alone() {
    for count in [2, 200] {
        let started = conversions_of_a_landing(count);
        assert!(!started.is_empty(), "{count}: no git wrote the file");
        let others = started
            .iter()
            .filter(|line| !line.contains("--path=f.latin"));
        assert_eq!(others.count(), 0, "{count}: {started:#?}");
    }
}
