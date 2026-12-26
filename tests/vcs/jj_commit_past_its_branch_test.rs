//! `jj commit` leaves a member's branch behind the commits it makes. A refusal
//! there prints the lines that bring the branch along, and the landing that
//! ends them holds the commits.

use super::jj_log_test::{primary, run, run_ok};
use super::jj_undo_test::{at_primary, commit, refused, said};
use super::jj_write_race_test::{git, ok, seat_of, write, Landing, APP};
use crate::common;
use crate::common::jj_command::{commit_at, jj_with_edits, jj_workspace};
use jj_lib::op_store::RefTarget;
use jj_lib::ref_name::RefNameBuf;
use jj_lib::repo::Repo as _;
use pollster::FutureExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CHOICE: &str = "forward to these commits, return to it, then run the same command again";

/// `jj commit` in the checkout at `dir`, of all it holds.
fn jj_commit(dir: &Path, subject: &str) -> String {
    write(dir, &format!("{subject}.txt"), subject);
    let name = jj_workspace(dir).workspace_name().to_owned();
    jj_with_edits(dir, |repo| {
        let files = repo.view().get_wc_commit_id(&name).unwrap().clone();
        let files = repo.store().get_commit(&files).unwrap();
        let made = repo.rewrite_commit(&files).block_on();
        let made = made.set_description(subject).write().block_on().unwrap();
        repo.check_out(name.clone(), &made).block_on().unwrap();
    });
    git(dir, &["rev-parse", "HEAD"])
}

/// The lines below the choice, as `text` prints them.
fn lines_of(text: &str) -> Vec<String> {
    let below = text.lines().skip_while(|line| !line.contains(CHOICE));
    let lines = below.skip(1).take_while(|line| line.starts_with("    "));
    lines.map(|line| line.trim().to_owned()).collect()
}

/// A directory with a `jj` in it that only has to be found.
fn a_jj(l: &Landing) -> PathBuf {
    let dir = primary(l).parent().unwrap().join("with-jj");
    std::fs::create_dir_all(&dir).unwrap();
    common::write_executable(&dir.join("jj"), "#!/bin/sh\necho 'jj 0.48.0'\n");
    dir
}

fn with_path(mut cmd: Command, first: Option<&Path>) -> Output {
    if let Some(first) = first {
        let path = std::env::var_os("PATH").unwrap();
        let all = std::iter::once(first.to_path_buf()).chain(std::env::split_paths(&path));
        cmd.env("PATH", std::env::join_paths(all).unwrap());
    }
    cmd.output().unwrap()
}

fn unquoted(word: &str) -> &str {
    word.trim_matches(['\'', '"'])
}

/// Run `line` as the refusal printed it: a `jj bookmark set` by jj-lib.
fn follow(l: &Landing, at: &Path, line: &str) -> Output {
    let words: Vec<&str> = line.split(' ').map(unquoted).collect();
    match words.as_slice() {
        ["rwv", args @ ..] => {
            let mut cmd = l.rwv(args);
            cmd.current_dir(at).output().unwrap()
        }
        ["git", args @ ..] => common::git().args(args).current_dir(at).output().unwrap(),
        ["jj", "-R", dir, "bookmark", "set", branch, "-r", to] => {
            let to = git(Path::new(dir), &["rev-parse", to]);
            jj_with_edits(Path::new(dir), |repo| {
                let to = commit_at(repo, &to);
                let target = RefTarget::normal(to.id().clone());
                repo.set_local_bookmark_target(&RefNameBuf::from(*branch), target);
            });
            common::git().arg("--version").output().unwrap()
        }
        _ => panic!("{line}"),
    }
}

#[test]
fn the_lines_a_refused_landing_prints_land_the_commits() {
    for has_jj in [true, false] {
        let l = Landing::new();
        let app = l.seat.join(APP);
        jj_commit(&app, "one");
        let made = jj_commit(&app, "two");
        let jj = has_jj.then(|| a_jj(&l));
        let text = refused(
            &with_path(l.rwv(&["land", "--retire"]), jj.as_deref()),
            "detached with unpushed commits",
        );
        let lines = lines_of(&text);
        assert_eq!(lines.len(), 2, "{text}");
        let brings = match has_jj {
            true => format!("bookmark set proj--seat -r {}", &made[..12]),
            false => "fetch . HEAD:refs/heads/proj--seat".to_owned(),
        };
        assert!(lines[0].ends_with(&brings), "{text}");
        assert_eq!(lines[0].starts_with("jj "), has_jj, "{text}");
        assert_eq!(lines[1], "rwv update", "{text}");
        assert!(!text.contains("branch <name>"), "{text}");
        for line in &lines {
            let out = follow(&l, &l.seat, line);
            assert!(out.status.success(), "{line}: {}", said(&out));
        }
        run_ok(&l, &["land", "--retire"]);
        assert_eq!(git(&l.app, &["rev-parse", "main"]), made);
    }
}

fn edits_of(dir: &Path) -> [String; 3] {
    let index = git(dir, &["ls-files", "--stage"]);
    let status = git(dir, &["status", "--porcelain"]);
    [index, status, git(dir, &["diff", "HEAD"])]
}

#[test]
fn a_branch_is_brought_along_past_edits_that_stay() {
    let l = Landing::new();
    let app = l.seat.join(APP);
    let made = jj_commit(&app, "one");
    write(&app, "a.txt", "staged\n");
    git(&app, &["add", "a.txt"]);
    write(&app, "a.txt", "half\n");
    let text = refused(&run(&l, &["lock"]), "detached with unpushed commits");
    let before = edits_of(&app);
    for line in &lines_of(&text) {
        ok(&follow(&l, &l.seat, line));
    }
    assert_eq!(git(&app, &["rev-parse", "proj--seat"]), made);
    assert_eq!(git(&app, &["branch", "--show-current"]), "proj--seat");
    assert_eq!(edits_of(&app), before);
}

#[test]
fn the_primary_s_own_branch_is_brought_along_too() {
    let l = Landing::new();
    let made = jj_commit(&l.app, "one");
    let text = refused(&at_primary(&l, &["lock"]), "detached with unpushed commits");
    for line in &lines_of(&text) {
        ok(&follow(&l, &primary(&l), line));
    }
    ok(&at_primary(&l, &["lock"]));
    assert_eq!(git(&l.app, &["rev-parse", "main"]), made);
    let lock = std::fs::read_to_string(primary(&l).join("projects/proj/rwv.lock")).unwrap();
    assert!(lock.contains(&made), "{lock}");
}

#[test]
fn commits_beside_the_branch_are_kept_on_a_branch_of_their_own() {
    let l = Landing::new();
    let app = l.seat.join(APP);
    git(&app, &["checkout", "-q", "--detach", "HEAD~1"]);
    jj_commit(&app, "beside");
    let text = refused(&run(&l, &["land"]), "detached with unpushed commits");
    assert!(lines_of(&text).is_empty(), "{text}");
    assert!(text.contains("branch <name> <sha>"), "{text}");
}

#[test]
fn two_members_branches_are_brought_along_before_the_update() {
    let other = "github/acme/lib";
    let w = common::build_workspace("proj", &[(APP, "owned"), (other, "owned")]);
    let seat = seat_of(&w, "seat");
    for repo in [APP, other] {
        jj_commit(&seat.join(repo), "one");
    }
    let mut lock = common::rwv_std();
    let out = lock.arg("lock").current_dir(&seat).output().unwrap();
    let text = refused(&out, "detached with unpushed commits");
    let lines = lines_of(&text);
    assert_eq!(lines.len(), 3, "{text}");
    assert_eq!(lines[2], "rwv update", "{text}");
}

#[test]
fn the_project_s_own_branch_is_brought_along_too() {
    for verb in [&["land"][..], &["sync"], &["lock", "--commit"], &["update"]] {
        let l = Landing::new();
        let project = l.seat.join("projects/proj");
        let made = jj_commit(&project, "notes");
        write(&project, "rwv.toml", &edited(&project));
        let before = edits_of(&project);
        let text = refused(&run(&l, verb), "alignment project detached");
        let lines = lines_of(&text);
        assert_eq!(lines.len(), 2, "{text}");
        assert!(
            lines[1].ends_with("/projects/proj switch proj--seat"),
            "{text}"
        );
        let elsewhere = "projects/proj branch <name>";
        assert!(!crate::common::says(&text, elsewhere), "{text}");
        for line in &lines {
            let out = follow(&l, &l.seat, line);
            assert!(out.status.success(), "{line}: {}", said(&out));
        }
        assert_eq!(edits_of(&project), before, "{verb:?}");
        git(&project, &["commit", "-qam", "the edit"]);
        run_ok(&l, &["land"]);
        let main = primary(&l).join("projects/proj");
        let landed = git(&main, &["log", "--format=%H", "main"]);
        assert!(landed.contains(&made), "{verb:?}: {landed}");
    }
}

/// The project's `rwv.toml` with a comment more.
fn edited(project: &Path) -> String {
    let text = std::fs::read_to_string(project.join("rwv.toml")).unwrap();
    format!("{text}# an edit\n")
}

/// Where the project's commits are on another branch too, nothing is to be
/// brought along.
#[test]
fn a_project_on_commits_another_branch_holds_goes_back_to_its_own() {
    let l = Landing::new();
    let project = l.seat.join("projects/proj");
    jj_commit(&project, "notes");
    git(&project, &["branch", "kept"]);
    let text = refused(&run(&l, &["update"]), "alignment project detached");
    assert!(lines_of(&text).is_empty(), "{text}");
    assert!(text.contains("rwv switch"), "{text}");
}

/// The jj a person has, whose `jj` runs nothing of the suite's own.
fn real_jj(dir: &Path, args: &[&str]) {
    let mut jj = common::cleared_env::command("jj");
    for (key, value) in [("user.name", "Test"), ("user.email", "test@example.com")] {
        jj.arg("--config").arg(format!("{key}={value}"));
    }
    ok(&jj.args(args).current_dir(dir).output().unwrap());
}

/// Both lines a refusal prints, of a member and of the project, typed as they
/// are printed, after a `jj commit` of a real jj.
#[test]
#[ignore = "needs a jj on PATH"]
fn a_real_jj_and_git_take_the_printed_lines() {
    for with_jj in [true, false] {
        for (repo, back) in [
            (APP, "rwv update"),
            ("projects/proj", "/projects/proj switch proj--seat"),
        ] {
            let l = Landing::new();
            let dir = l.seat.join(repo);
            real_jj(&dir, &["status"]);
            write(&dir, "notes.txt", "notes\n");
            real_jj(&dir, &["commit", "-m", "notes"]);
            let made = git(&dir, &["rev-parse", "HEAD"]);
            write(&dir, "later.txt", "later\n");
            let mut land = l.rwv(&["land"]);
            if !with_jj {
                land.env("PATH", without_jj());
            }
            let text = refused(&land.output().unwrap(), "alignment");
            let lines = lines_of(&text);
            println!("{lines:#?}");
            assert!(lines[1].ends_with(back), "{text}");
            let words: Vec<&str> = lines[0].split(' ').map(unquoted).collect();
            match words[0] {
                "jj" => real_jj(&l.seat, &words[1..]),
                _ => ok(&follow(&l, &l.seat, &lines[0])),
            }
            assert_eq!(words[0] == "jj", with_jj, "{text}");
            ok(&follow(&l, &l.seat, &lines[1]));
            assert_eq!(git(&dir, &["branch", "--show-current"]), "proj--seat");
            assert_eq!(git(&dir, &["rev-parse", "proj--seat"]), made);
            assert_eq!(
                std::fs::read_to_string(dir.join("later.txt")).unwrap(),
                "later\n"
            );
            commit(&dir, "later.txt", "later\n");
            run_ok(&l, &["land"]);
            let main = git(&primary(&l).join(repo), &["log", "--format=%H", "main"]);
            assert!(main.contains(&made), "{main}");
        }
    }
}

/// `PATH` without the directories that hold a `jj`.
fn without_jj() -> std::ffi::OsString {
    let path = std::env::var_os("PATH").unwrap();
    let dirs = std::env::split_paths(&path).filter(|dir| !dir.join("jj").exists());
    std::env::join_paths(dirs).unwrap()
}
