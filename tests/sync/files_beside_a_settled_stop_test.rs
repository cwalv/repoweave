//! Going on from a stop that jj still has in conflict and git has as settled.
//! The commit takes what is staged, and a file that stands otherwise stays: the
//! command refuses before it writes, and says what leads on.

use crate::common::{self, cli, git_in, under, ENGINE};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";
const ANSWER: &str = "the answer\n";
pub(super) const WORK: &str = "an hour of work\n";
const VERBS: &[(&str, &str)] = &[
    ("sync", "linear"),
    ("sync", "merge"),
    ("land", "linear"),
    ("cherry-pick", "linear"),
];

pub(super) fn save(app: &Path, file: &str, text: &str) {
    std::fs::write(app.join(file), text).unwrap();
}

pub(super) struct Stopped {
    pub(super) _w: common::PushWorkspace,
    pub(super) seat: PathBuf,
    pub(super) app: PathBuf,
    pub(super) verb: &'static str,
}

/// `verb` in the seat, stopped at `f`, where `says` has put what each side
/// has: 0 the base, 1 the seat, 2 the other. `g` is as it was in all of them.
pub(super) fn stopped((verb, history): (&'static str, &str), says: &dyn Fn(&Path, u8)) -> Stopped {
    let w = common::build_workspace_with("proj", &[(APP, "owned")], Some(history));
    let primary = w.workspace.clone();
    let commit = |root: &Path, side: u8| {
        let app = root.join(APP);
        says(&app, side);
        git_in(&app, &["add", "-A"]);
        git_in(&app, &["commit", "-q", "-m", &format!("side {side}")]);
        cli::succeed(&["lock", "--commit"], root);
    };
    save(&primary.join(APP), "g", "g\n");
    commit(&primary, 0);
    let create = |name: &str| {
        let create = ["workweave", "create", "--project", "proj", name];
        cli::succeed(&create, &primary);
        let at = format!(".workweaves/proj--{name}");
        under(primary.parent().unwrap(), &at)
    };
    let (seat, other) = (create("seat"), create("other"));
    commit(&seat, 1);
    let out = match verb {
        "cherry-pick" => {
            commit(&other, 2);
            let picked = git_in(other.join("projects/proj"), &["rev-parse", "HEAD"]);
            cli::run(&["cherry-pick", &picked], &seat)
        }
        _ => {
            commit(&primary, 2);
            cli::run(&[verb], &seat)
        }
    };
    let app = seat.join(APP);
    let shown = cli::describe(&out);
    assert_ne!(git_in(&app, &["ls-files", "-u"]), "", "{shown}");
    Stopped {
        _w: w,
        seat,
        app,
        verb,
    }
}

fn texts(app: &Path, side: u8) {
    save(app, "f", &format!("side {side}\n"));
}

fn with_the_markers_back(verb: (&'static str, &str)) -> Stopped {
    put_the_markers_back(stopped(verb, &texts))
}

/// `f` answered and staged, and what the stop left in it put back over that, as
/// an editor's undo and save do.
fn put_the_markers_back(at: Stopped) -> Stopped {
    let left = std::fs::read(at.app.join("f")).unwrap();
    save(&at.app, "f", ANSWER);
    git_in(&at.app, &["add", "f"]);
    std::fs::write(at.app.join("f"), left).unwrap();
    at
}

/// Every file of the checkout by what it says, git's and jj's own left out.
fn files(app: &Path) -> BTreeMap<String, String> {
    let entries = std::fs::read_dir(app).unwrap().map(Result::unwrap);
    entries
        .filter(|entry| entry.file_type().unwrap().is_file() && entry.file_name() != ".git")
        .map(|entry| {
            let name = entry.file_name().into_string().unwrap();
            (name, common::read_normalized(entry.path()))
        })
        .collect()
}

/// `--continue` leaves the files as they stand. The jj engine refuses, with all
/// as it was, and names `others`; git may commit what is staged.
fn leaves_the_files(at: &Stopped, others: &str) {
    let app = &at.app;
    let recorded = || {
        (
            git_in(app, &["ls-files", "-s"]),
            git_in(app, &["rev-parse", "HEAD"]),
        )
    };
    let (saved, before) = (files(app), recorded());
    let out = cli::run(&[at.verb, "--continue"], &at.seat);
    let shown = cli::describe(&out);
    assert_eq!(files(app), saved, "{}: {shown}", at.verb);
    if ENGINE == "jj" {
        assert_eq!(out.status.code(), Some(1), "{}: {shown}", at.verb);
        assert_eq!(recorded(), before, "{}: {shown}", at.verb);
        assert!(
            shown.contains(&format!("not as staged: {others}. ")),
            "{shown}"
        );
    }
}

/// `--continue` goes to its end, and the commit has `answer` in `f`.
#[cfg(any(unix, feature = "jj-engine"))]
fn goes_on(at: &Stopped, answer: &str) {
    cli::succeed(&[at.verb, "--continue"], &at.seat);
    assert_eq!(
        git_in(&at.app, &["show", "HEAD:f"]),
        answer.trim_end(),
        "{}",
        at.verb
    );
}

#[test]
fn a_file_edited_beside_the_markers_stays_and_so_do_they() {
    for verb in VERBS {
        let at = with_the_markers_back(*verb);
        save(&at.app, "g", WORK);
        save(&at.app, "untracked", WORK);
        leaves_the_files(&at, "f g");
    }
}

#[cfg(feature = "jj-engine")]
#[test]
fn once_the_answer_stands_again_the_command_goes_on_and_the_rest_stays_as_saved() {
    for verb in VERBS {
        let at = with_the_markers_back(*verb);
        save(&at.app, "g", WORK);
        save(&at.app, "untracked", WORK);
        leaves_the_files(&at, "f g");
        save(&at.app, "f", ANSWER);
        git_in(&at.app, &["add", "f"]);
        let saved = files(&at.app);
        goes_on(&at, ANSWER);
        assert_eq!(files(&at.app), saved, "{verb:?}");
        assert_eq!(git_in(&at.app, &["show", "HEAD:g"]), "g", "{verb:?}");
    }
}

#[test]
fn a_file_deleted_beside_the_markers_does_not_come_back() {
    for verb in VERBS {
        let at = with_the_markers_back(*verb);
        std::fs::remove_file(at.app.join("g")).unwrap();
        leaves_the_files(&at, "f g");
    }
}

#[test]
fn the_markers_alone_stay_and_so_does_a_line_under_them() {
    for verb in VERBS {
        let at = with_the_markers_back(*verb);
        leaves_the_files(&at, "f");
        let at = with_the_markers_back(*verb);
        let marks = std::fs::read_to_string(at.app.join("f")).unwrap();
        save(&at.app, "f", &format!("{marks}{WORK}"));
        cli::run(&[at.verb, "--continue"], &at.seat);
        let stands = files(&at.app)["f"].clone();
        assert!(stands.contains(WORK), "{verb:?}: {stands}");
    }
}

/// Stage the commit the checkout stands on as that of the submodule `sub`.
fn point(app: &Path) {
    let tip = git_in(app, &["rev-parse", "HEAD"]);
    let entry = format!("160000,{tip},sub");
    git_in(app, &["update-index", "--add", "--cacheinfo", &entry]);
}

/// Neither stands on disk as anything else than what is staged says.
#[test]
fn a_submodule_and_a_file_left_out_of_the_checkout_are_not_named() {
    let with_a_submodule = |app: &Path, side: u8| {
        texts(app, side);
        if side == 0 {
            let module = "[submodule \"sub\"]\n\tpath = sub\n\turl = ./sub\n";
            save(app, ".gitmodules", module);
            std::fs::create_dir(app.join("sub")).unwrap();
        }
        if side != 1 {
            point(app);
        }
    };
    for verb in VERBS {
        for is_pointed_again in [false, true] {
            let at = put_the_markers_back(stopped(*verb, &with_a_submodule));
            if is_pointed_again {
                point(&at.app);
            }
            git_in(&at.app, &["update-index", "--skip-worktree", "g"]);
            save(&at.app, "g", WORK);
            leaves_the_files(&at, "f");
        }
    }
}

/// Both ways the refusal names, typed to their end.
#[cfg(feature = "jj-engine")]
#[test]
fn what_stands_there_goes_into_the_commit_or_is_set_aside_and_comes_back() {
    for verb in VERBS {
        let at = with_the_markers_back(*verb);
        save(&at.app, "g", WORK);
        let marks = files(&at.app)["f"].clone();
        leaves_the_files(&at, "f g");
        git_in(
            &at.app,
            &["stash", "push", "-q", "--keep-index", "--", "f", "g"],
        );
        assert_eq!(files(&at.app)["f"], ANSWER);
        goes_on(&at, ANSWER);
        git_in(&at.app, &["checkout", "-q", "stash@{0}", "--", "f", "g"]);
        assert_eq!(files(&at.app)["f"], marks, "{verb:?}");
        assert_eq!(files(&at.app)["g"], WORK, "{verb:?}");

        let at = with_the_markers_back(*verb);
        save(&at.app, "f", "another answer\n");
        save(&at.app, "g", WORK);
        git_in(&at.app, &["add", "--", "f", "g"]);
        goes_on(&at, "another answer\n");
        assert_eq!(git_in(&at.app, &["show", "HEAD:g"]), WORK.trim_end());
    }
}

/// Jj holds this in conflict to the end of the stop, whatever is saved at `f`.
#[cfg(unix)]
#[test]
fn a_conflict_of_links_answered_with_a_text_goes_on_and_an_edit_beside_it_stays() {
    let links = |app: &Path, side: u8| {
        let _ = std::fs::remove_file(app.join("f"));
        std::os::unix::fs::symlink(format!("{side}"), app.join("f")).unwrap();
    };
    for verb in VERBS {
        let answered = || {
            let at = stopped(*verb, &links);
            std::fs::remove_file(at.app.join("f")).unwrap();
            save(&at.app, "f", ANSWER);
            git_in(&at.app, &["add", "f"]);
            at
        };
        let at = answered();
        let saved = files(&at.app);
        goes_on(&at, ANSWER);
        assert_eq!(files(&at.app), saved, "{verb:?}");

        let at = answered();
        save(&at.app, "g", WORK);
        leaves_the_files(&at, "g");
    }
}
