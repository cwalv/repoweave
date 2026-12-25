//! A conflict whose file has no markers says nothing of itself: the file stands
//! as one side's. `--continue` takes that side only once somebody has said so,
//! and the way it names to say so goes through.

use crate::common;
use crate::common::cli::describe;
use std::path::{Path, PathBuf};
use std::process::Output;

const APP: &str = "github/acme/app";

struct Weave {
    _w: common::PushWorkspace,
    seat: PathBuf,
}

fn rwv(args: &[&str], dir: &Path) -> Output {
    let run = common::rwv().args(args).current_dir(dir).output();
    run.unwrap()
}

fn succeeded(out: Output) {
    assert!(out.status.success(), "{}", describe(&out));
}

fn commit(repo: &Path, file: Option<&[u8]>) {
    match file {
        Some(bytes) => std::fs::write(repo.join("f"), bytes).unwrap(),
        None => std::fs::remove_file(repo.join("f")).unwrap(),
    }
    common::git_in(repo, &["add", "-A"]);
    common::git_in(repo, &["commit", "-q", "-m", "f"]);
}

/// A workweave whose sync has stopped on `f`, which `attributes` say how to
/// convert.
fn stopped(history: &str, attributes: &str, [base, target, own]: [Option<&[u8]>; 3]) -> Weave {
    let w = common::build_workspace_with("proj", &[(APP, "owned")], Some(history));
    let primary = w.workspace.clone();
    common::set_up_lock_driver_committed(primary.join("projects/proj"));
    let app = common::under(&primary, APP);
    for (key, runs) in [("clean", "tr A-Z a-z"), ("smudge", "tr a-z A-Z")] {
        common::git_in(&app, &["config", &format!("filter.upper.{key}"), runs]);
    }
    std::fs::write(app.join(".gitattributes"), attributes).unwrap();
    commit(&app, base);
    succeeded(rwv(&["lock", "--commit"], &primary));
    let create = ["workweave", "create", "--project", "proj", "seat"];
    succeeded(rwv(&create, &primary));
    let seat = primary.parent().unwrap().join(".workweaves/proj--seat");
    commit(&app, target);
    succeeded(rwv(&["lock", "--commit"], &primary));
    commit(&common::under(&seat, APP), own);
    let out = rwv(&["sync"], &seat);
    assert!(!out.status.success(), "{}", describe(&out));
    Weave { _w: w, seat }
}

impl Weave {
    fn go_on(&self) -> (bool, String) {
        let out = rwv(&["sync", "--continue"], &self.seat);
        (out.status.success(), describe(&out))
    }

    fn asks(&self, case: &str) {
        let (went_on, said) = self.go_on();
        assert!(!went_on, "{case}: {said}");
        assert!(
            said.contains("conflict") && said.contains("(f)"),
            "{case}: {said}"
        );
        assert!(said.contains(" add -- <files>"), "{case}: {said}");
    }
}

const DELETED: [Option<&[u8]>; 3] = [Some(b"base\n"), None, Some(b"own\n")];
const BINARY: [Option<&[u8]>; 3] = [Some(b"\0base\n"), Some(b"\0target\n"), Some(b"\0own\n")];

#[test]
fn a_sync_goes_on_from_no_file_nobody_said_is_resolved() {
    for history in ["linear", "merge"] {
        for attributes in ["", "* text=auto eol=crlf\n"] {
            for (kind, sides) in [("deleted", DELETED), ("binary", BINARY)] {
                stopped(history, attributes, sides)
                    .asks(&format!("{history}, {attributes:?}, {kind}"));
            }
        }
    }
}

/// `jj` ends git's stop and stores each file as it stands on disk.
#[cfg(feature = "jj-engine")]
mod after_jj_new {
    use super::*;
    use crate::common::jj_command::{jj_with_edits, jj_workspace};
    use jj_lib::repo::Repo as _;
    use pollster::FutureExt as _;

    impl Weave {
        fn app(&self) -> PathBuf {
            common::under(&self.seat, APP)
        }
    }

    fn as_it_is(text: &str) -> Vec<u8> {
        text.into()
    }

    fn wide(text: &str) -> Vec<u8> {
        let text = format!("\u{feff}{text}");
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[cfg(unix)]
    fn upper(text: &str) -> Vec<u8> {
        text.to_uppercase().into()
    }

    /// A text as a person writes it in a file.
    type Form = fn(&str) -> Vec<u8>;

    /// How `f` is converted, and the form it then has on disk.
    const CONVERSIONS: &[(&str, Form)] = &[
        ("", as_it_is),
        ("* text=auto eol=crlf\n", as_it_is),
        ("f text eol=crlf\n", as_it_is),
        ("f text working-tree-encoding=UTF-16LE-BOM\n", wide),
        #[cfg(unix)]
        ("f -text filter=upper\n", upper),
    ];

    fn deleted_there(attributes: &str, form: Form) -> Weave {
        let (base, own) = (form("base\n"), form("own\n"));
        stopped("linear", attributes, [Some(&base), None, Some(&own)])
    }

    fn jj_new(app: &Path) {
        let name = jj_workspace(app).workspace_name().to_owned();
        jj_with_edits(app, |repo| {
            let files = repo.view().get_wc_commit_id(&name).unwrap().clone();
            let files = repo.store().get_commit(&files).unwrap();
            repo.check_out(name, &files).block_on().unwrap();
        });
    }

    fn jj_squash(app: &Path) {
        let name = jj_workspace(app).workspace_name().to_owned();
        jj_with_edits(app, |repo| {
            let files = repo.view().get_wc_commit_id(&name).unwrap().clone();
            let files = repo.store().get_commit(&files).unwrap();
            let into = files.parents().block_on().unwrap().remove(0);
            let into = repo.rewrite_commit(&into).block_on().set_tree(files.tree());
            into.write().block_on().unwrap();
            repo.record_abandoned_commit(&files);
        });
    }

    #[test]
    fn a_file_left_as_it_stood_is_asked_about_and_git_add_is_the_answer() {
        for (attributes, form) in CONVERSIONS {
            for edit in [None, Some("mine\n")] {
                let case = format!("{attributes:?}, {edit:?}");
                let w = deleted_there(attributes, *form);
                jj_new(&w.app());
                w.asks(&case);
                if let Some(text) = edit {
                    std::fs::write(w.app().join("f"), form(text)).unwrap();
                }
                common::git_in(w.app(), &["add", "--", "f"]);
                let (went_on, said) = w.go_on();
                assert!(went_on, "{case}: {said}");
                let held = common::git_in(w.app(), &["show", "HEAD:f"]);
                assert_eq!(held, edit.unwrap_or("own\n").trim_end(), "{case}");
                let status = common::git_in(w.app(), &["status", "--porcelain"]);
                assert_eq!(status, "", "{case}");
            }
        }
        let binary = stopped("linear", "", BINARY);
        jj_new(&binary.app());
        binary.asks("binary");
    }

    /// Where git converts the file by more than its line ends, the commit `jj`
    /// made holds what git never stores, and `git add` mends that too.
    #[test]
    fn a_file_edited_before_it_is_an_answer() {
        for (attributes, form) in CONVERSIONS {
            let w = deleted_there(attributes, *form);
            std::fs::write(w.app().join("f"), form("mine\n")).unwrap();
            jj_new(&w.app());
            let (mut went_on, mut said) = w.go_on();
            if attributes.contains("encoding") || attributes.contains("filter") {
                assert!(
                    !went_on && said.contains("`git add`"),
                    "{attributes:?}: {said}"
                );
                common::git_in(w.app(), &["add", "--", "f"]);
                (went_on, said) = w.go_on();
            }
            assert!(went_on, "{attributes:?}: {said}");
            let held = common::git_in(w.app(), &["show", "HEAD:f"]);
            assert_eq!(held, "mine", "{attributes:?}");
        }
    }

    #[test]
    fn an_edit_jj_squash_put_into_the_resolution_is_an_answer() {
        for (attributes, form) in &CONVERSIONS[..3] {
            let w = deleted_there(attributes, *form);
            let app = w.app();
            jj_new(&app);
            let commits = common::git_in(&app, &["rev-list", "--count", "HEAD"]);
            std::fs::write(app.join("f"), "mine\n").unwrap();
            jj_squash(&app);
            assert_eq!(common::git_in(&app, &["show", "HEAD:f"]), "mine");
            let (went_on, said) = w.go_on();
            assert!(went_on, "{attributes:?}: {said}");
            assert_eq!(common::git_in(&app, &["show", "HEAD:f"]), "mine");
            let now = common::git_in(&app, &["rev-list", "--count", "HEAD"]);
            assert_eq!(now, commits, "{attributes:?}");
            assert_eq!(common::git_in(&app, &["status", "--porcelain"]), "");
        }
    }

    /// Two commits stand where one was replayed, so no pin can follow it: the
    /// branch holds both, and one flag takes it as it stands.
    fn goes_on_from_two_commits(w: &Weave) {
        let (went_on, said) = w.go_on();
        assert!(!went_on && said.contains("--take-as-finished"), "{said}");
        let args = ["sync", "--continue", "--take-as-finished"];
        succeeded(rwv(&args, &w.seat));
    }

    /// `jj new` drops what is staged, so an answer given before one is lost
    /// each time.
    #[test]
    fn a_file_asked_about_once_is_taken_after_another_jj_new() {
        let w = deleted_there("", as_it_is);
        jj_new(&w.app());
        w.asks("the first time");
        common::git_in(w.app(), &["add", "--", "f"]);
        jj_new(&w.app());
        goes_on_from_two_commits(&w);
        assert_eq!(common::git_in(w.app(), &["show", "HEAD:f"]), "own");
    }

    #[test]
    fn what_else_is_staged_goes_into_the_last_commit_of_a_resolution() {
        for commits in [1, 2] {
            let w = deleted_there("", as_it_is);
            let app = w.app();
            std::fs::write(app.join("f"), "mine\n").unwrap();
            jj_new(&app);
            if commits == 2 {
                std::fs::write(app.join("second"), "second\n").unwrap();
                jj_new(&app);
            }
            let left = common::git_in(&app, &["rev-parse", "HEAD"]);
            let below = common::git_in(&app, &["rev-parse", "HEAD~1"]);
            std::fs::write(app.join("other"), "other\n").unwrap();
            common::git_in(&app, &["add", "--", "other"]);
            match commits {
                1 => succeeded(rwv(&["sync", "--continue"], &w.seat)),
                _ => goes_on_from_two_commits(&w),
            }
            let added = common::git_in(&app, &["diff", "--name-status", &left, "HEAD"]);
            assert_eq!(added, "A\tother", "{commits}");
            assert_eq!(common::git_in(&app, &["rev-parse", "HEAD~1"]), below);
            assert_eq!(common::git_in(&app, &["status", "--porcelain"]), "");
        }
    }

    #[test]
    fn an_abort_names_the_restore_point_that_holds_an_answer_jj_committed() {
        for history in ["linear", "merge"] {
            let w = stopped(history, "", DELETED);
            std::fs::write(w.app().join("f"), "answer\n").unwrap();
            jj_new(&w.app());
            let out = rwv(&["abort"], &w.seat);
            let said = describe(&out);
            assert!(out.status.success(), "{history}: {said}");
            let back = std::fs::read_to_string(w.app().join("f")).unwrap();
            assert_eq!(back.trim_end(), "own", "{history}: {said}");
            let kept = "proj--seat/aborted-working-copy";
            assert!(said.contains(kept), "{history}: {said}");
            let held = format!("refs/rwv/backup/{kept}:f");
            assert_eq!(common::git_in(w.app(), &["show", &held]), "answer");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_whose_filter_cannot_run_is_not_taken() {
        let w = deleted_there("f -text filter=upper\n", upper);
        jj_new(&w.app());
        common::git_in(w.app(), &["config", "filter.upper.clean", "false"]);
        common::git_in(w.app(), &["config", "filter.upper.required", "true"]);
        let (went_on, said) = w.go_on();
        assert!(!went_on && said.contains("\"false\" failed"), "{said}");
    }
}
