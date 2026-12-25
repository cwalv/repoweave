//! An operation is continued and aborted by the engine that started it,
//! whichever one the verb's own build would choose.

use crate::common;
use crate::common::cli::describe;
#[cfg(not(feature = "jj-engine"))]
use crate::common::cli::refused;
use crate::common::ENGINE;
#[cfg(not(feature = "jj-engine"))]
use repoweave::refusal::RefusalKind;
use std::path::{Path, PathBuf};
use std::process::Output;

const APP: &str = "github/acme/app";

struct Stopped {
    _w: common::PushWorkspace,
    primary: PathBuf,
    seat: PathBuf,
}

fn commit(repo: &Path, text: &str, message: &str) {
    std::fs::write(repo.join("shared.txt"), text).unwrap();
    common::git_in(repo, &["add", "shared.txt"]);
    common::git_in(repo, &["commit", "-q", "-m", message]);
}

fn rwv(args: &[&str], dir: &Path, env: &[(&str, &str)]) -> Output {
    common::rwv()
        .args(args)
        .envs(env.iter().copied())
        .current_dir(dir)
        .output()
        .unwrap()
}

fn succeeded(out: Output) -> Output {
    assert!(out.status.success(), "{}", describe(&out));
    out
}

/// A landing of a workweave stopped on a conflict in its one member, started
/// with `env`.
fn stopped(env: &[(&str, &str)]) -> Stopped {
    let w = common::build_verbatim_workspace("proj", &[(APP, "owned")], Some("linear"));
    let primary = w.workspace.clone();
    common::set_up_lock_driver_committed(primary.join("projects/proj"));
    succeeded(rwv(
        &["workweave", "create", "--project", "proj", "seat"],
        &primary,
        &[],
    ));
    let seat = primary.parent().unwrap().join(".workweaves/proj--seat");
    commit(&seat.join(APP), "seat\n", "the seat's");
    commit(&primary.join(APP), "primary\n", "the primary's");
    succeeded(rwv(&["lock", "--commit"], &primary, &[]));
    let out = rwv(&["land"], &seat, env);
    assert!(!out.status.success(), "{}", describe(&out));
    assert!(seat.join(".rwv-op").exists(), "{}", describe(&out));
    Stopped {
        _w: w,
        primary,
        seat,
    }
}

fn engine_recorded(seat: &Path) -> String {
    let text = std::fs::read_to_string(seat.join(".rwv-op")).unwrap();
    let record: serde_json::Value = serde_json::from_str(&text).unwrap();
    record["engine"].as_str().unwrap().to_owned()
}

fn resolve(seat: &Path) {
    let app = seat.join(APP);
    std::fs::write(app.join("shared.txt"), "both\n").unwrap();
    common::git_in(&app, &["add", "shared.txt"]);
}

#[test]
fn an_operation_records_the_engine_that_started_it() {
    let s = stopped(&[]);
    assert_eq!(engine_recorded(&s.seat), ENGINE);
}

#[cfg(feature = "jj-engine")]
mod in_a_build_with_both {
    use super::*;

    const ON_GIT: (&str, &str) = ("RWV_TEST_ENGINE", "git");

    /// Whether the run of `args` in `seat` had git carry out a rebase, which
    /// only the git engine does.
    fn has_git_rebase(s: &Stopped, args: &[&str], env: &[(&str, &str)]) -> bool {
        let trace = s.primary.parent().unwrap().join("git-trace");
        let mut env = env.to_vec();
        env.push(("RWV_TEST_GIT_TRACE", trace.to_str().unwrap()));
        succeeded(rwv(args, &s.seat, &env));
        std::fs::read_to_string(&trace)
            .unwrap_or_default()
            .lines()
            .any(|line| line.contains("rebase --"))
    }

    fn landed(s: &Stopped) {
        let shown = common::git_in(s.primary.join(APP), &["show", "main:shared.txt"]);
        assert_eq!(shown, "both");
        assert!(!s.seat.join(".rwv-op").exists());
    }

    fn put_back(s: &Stopped, before: &str) {
        assert!(!s.seat.join(".rwv-op").exists());
        let app = s.seat.join(APP);
        assert_eq!(common::git_in(&app, &["log", "-1", "--format=%s"]), before);
        let text = std::fs::read_to_string(app.join("shared.txt")).unwrap();
        assert_eq!(text, "seat\n");
        assert_eq!(common::git_in(&app, &["status", "--porcelain"]), "");
    }

    #[test]
    fn a_landing_started_on_git_is_continued_on_git() {
        let s = stopped(&[ON_GIT]);
        assert_eq!(engine_recorded(&s.seat), "git");
        resolve(&s.seat);
        assert!(has_git_rebase(&s, &["land", "--continue"], &[]));
        landed(&s);
    }

    #[test]
    fn a_landing_started_on_git_is_aborted_on_git() {
        let s = stopped(&[ON_GIT]);
        assert!(has_git_rebase(&s, &["abort"], &[]));
        put_back(&s, "the seat's");
    }

    #[test]
    fn a_landing_started_on_jj_is_continued_on_jj() {
        let s = stopped(&[]);
        resolve(&s.seat);
        assert!(!has_git_rebase(&s, &["land", "--continue"], &[ON_GIT]));
        landed(&s);
    }

    #[test]
    fn a_landing_started_on_jj_is_aborted_on_jj() {
        let s = stopped(&[]);
        assert!(!has_git_rebase(&s, &["abort"], &[ON_GIT]));
        put_back(&s, "the seat's");
    }
}

/// The record is whole, so what it holds can still be put back: the refusal
/// names the engine and never the line that discards the record.
#[cfg(not(feature = "jj-engine"))]
#[test]
fn a_build_without_the_engine_an_operation_names_refuses_to_take_it_up() {
    let s = stopped(&[]);
    resolve(&s.seat);
    let path = s.seat.join(".rwv-op");
    let record = std::fs::read_to_string(&path)
        .unwrap()
        .replace("\"engine\": \"git\"", "\"engine\": \"jj\"");
    std::fs::write(&path, &record).unwrap();
    for (args, dir) in [
        (&["land", "--continue"][..], &s.seat),
        (&["abort"], &s.seat),
        (&["abort"], &s.primary),
        (&["abort", "--discard-unreadable-record"], &s.seat),
    ] {
        let said = refused(&rwv(args, dir, &[]), RefusalKind::OperationOnOtherEngine);
        assert!(said.contains("started on the jj engine"), "{said}");
        assert!(!said.contains("discard"), "{said}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), record);
    }
    let shown = succeeded(rwv(&["status"], &s.seat, &[]));
    let shown = describe(&shown);
    assert!(!shown.contains("discard"), "{shown}");
}
