//! What a verb says it kept of a checkout is every edit in it, those outside a
//! sparse checkout's part too: `git add` passes over them without a word.

use super::git_init_inside_test::{read, write, Told, Weave, APP, SET_ASIDE};
use crate::common;
use std::path::{Path, PathBuf};

const MERGE: [&str; 4] = ["doctor", "--fix", "--merge-edited-drift", APP];
const DELETE: [&str; 5] = [
    "workweave",
    "delete",
    "feat",
    "--discard-uncommitted",
    "--discard-unlanded",
];

const TRACKED: &str = "a tracked file's edit\n";
const UNTRACKED: &str = "an untracked file\n";

/// A checkout that a verb keeps the edits of, whose `tracked` is to stand outside.
struct Edited {
    at: PathBuf,
    tracked: &'static str,
}

type Does = fn(&Weave, &dyn Fn(&Edited)) -> Told;

/// Each sets its checkout up, has it edited, and runs the verb.
const VERBS: [(&str, Does); 5] = [
    ("delete", |weave, edits| {
        edits(&Edited {
            at: weave.at(APP),
            tracked: "README",
        });
        weave.told(&weave.root, &DELETE)
    }),
    ("abort", |weave, edits| {
        edits(&Edited {
            at: weave.at(APP),
            tracked: "both",
        });
        weave.told(&weave.seat, &["abort"])
    }),
    ("restore", |weave, edits| {
        let point = weave.kept_in_a_point("notes");
        edits(&Edited {
            at: weave.at(APP),
            tracked: "README",
        });
        weave.told(&weave.seat, &["restore-point", "restore", APP, &point])
    }),
    ("set-aside", |weave, edits| {
        let at = weave.drifted();
        write(&at, "both", "first\nedited\n");
        edits(&Edited {
            at,
            tracked: "README",
        });
        weave.told(&weave.root, &SET_ASIDE)
    }),
    ("carry", |weave, edits| {
        let at = weave.drifted();
        write(&at, "both", "first\nedited\n");
        edits(&Edited {
            at,
            tracked: "README",
        });
        weave.told(&weave.root, &MERGE)
    }),
];

fn of(verb: &str) -> Weave {
    match verb {
        "abort" => Weave::stopped_sync(),
        _ => Weave::new(),
    }
}

/// `tracked` and the folder `out` stand outside from here on, each with an edit.
fn edits_outside(weave: &Weave, Edited { at, tracked }: &Edited) {
    let but = format!("!/{tracked}");
    let sparse = ["sparse-checkout", "set", "--no-cone", "/*", &but, "!/out/"];
    weave.sb.git_ok(at, &sparse);
    assert_eq!(read(at, tracked), "(gone)");
    write(at, tracked, TRACKED);
    write(at, "out/new", UNTRACKED);
}

/// The restore points of `clone` that hold `text` at `path`.
fn holding(weave: &Weave, clone: &Path, path: &str, text: &str) -> Vec<String> {
    let points = weave.points(clone);
    let holds = |point: &&str| {
        let shown = weave.sb.git(clone, &["show", &format!("{point}:{path}")]);
        shown.status.success() && shown.stdout == text.as_bytes()
    };
    points.lines().filter(holds).map(str::to_owned).collect()
}

#[test]
fn an_edit_outside_the_sparse_part_is_in_the_restore_point_of_every_verb_that_keeps_edits() {
    let mut lost = Vec::new();
    for (verb, does) in VERBS {
        let weave = of(verb);
        let edited = std::cell::Cell::new("");
        let told = does(&weave, &|it| {
            edits_outside(&weave, it);
            edited.set(it.tracked);
        });
        let clone = common::under(&weave.root, APP);
        for (path, text) in [(edited.get(), TRACKED), ("out/new", UNTRACKED)] {
            // A restore writes nothing where it would have to write outside.
            let stays = verb == "restore" && told.exit == 1 && read(&weave.at(APP), path) == text;
            if !stays && holding(&weave, &clone, path, text).is_empty() {
                lost.push(format!(
                    "{verb}: {path}, exit {}:\n{}",
                    told.exit, told.said
                ));
            }
        }
    }
    assert!(lost.is_empty(), "in no restore point:\n{}", lost.join("\n"));
}

/// As a person makes a sparse checkout every day.
#[test]
fn a_deleted_workweaves_edit_outside_the_cone_is_kept() {
    let weave = Weave::new();
    let at = weave.at(APP);
    write(&at, "out/tracked", "committed\n");
    weave.sb.git_ok(&at, &["add", "-A"]);
    weave.sb.git_ok(&at, &["commit", "-qm", "a folder"]);
    weave
        .sb
        .git_ok(&at, &["sparse-checkout", "set", "--cone", "in"]);
    write(&at, "out/tracked", TRACKED);

    weave.ends(&weave.root, &DELETE);

    assert!(!at.exists());
    let clone = common::under(&weave.root, APP);
    let kept = holding(&weave, &clone, "out/tracked", TRACKED);
    assert_eq!(kept.len(), 1, "{kept:?}");
}

/// Git writes no file there, so the carry stops, and names the way back.
#[test]
fn a_carry_over_an_edit_outside_the_sparse_part_leaves_it_and_so_does_the_way_back() {
    let weave = Weave::new();
    let at = weave.drifted();
    let tracked = "both";
    let edited = Edited { at, tracked };
    edits_outside(&weave, &edited);
    let at = &edited.at;

    let told = weave.told(&weave.root, &MERGE);

    assert_eq!(read(at, tracked), TRACKED, "{}", told.said);
    let kept = holding(&weave, at, tracked, TRACKED);
    let [point] = &kept[..] else {
        panic!("{kept:?}: {}", told.said);
    };
    let point = point.trim_start_matches("refs/rwv/backup/");
    let back = ["restore-point", "restore", APP, point, "--whole"];
    assert!(told.said.contains(&back.join(" ")), "{}", told.said);
    weave.ends(&weave.root, &back);
    assert_eq!(read(at, tracked), TRACKED);
    assert_eq!(read(at, "out/new"), UNTRACKED);
}

#[test]
fn an_edit_set_aside_outside_the_sparse_part_comes_back_by_the_line_its_restore_names() {
    let weave = Weave::new();
    let at = weave.drifted();
    let tracked = "both";
    let edited = Edited { at, tracked };
    edits_outside(&weave, &edited);
    let at = &edited.at;

    let told = weave.told(&weave.root, &SET_ASIDE);

    let kept = holding(&weave, at, tracked, TRACKED);
    let [point] = &kept[..] else {
        panic!("{kept:?}: {}", told.said);
    };
    assert_eq!(read(at, tracked), "(gone)", "{}", told.said);
    let point = point.trim_start_matches("refs/rwv/backup/");
    let back = ["restore-point", "restore", APP, point, "--merge"];
    assert!(told.said.contains(&back.join(" ")), "{}", told.said);
    let refused = weave.told(&weave.root, &back);
    assert_eq!(refused.exit, 1, "{}", refused.said);
    let mut lines = refused.said.split('`');
    let line = lines.find_map(|line| line.strip_prefix("git "));
    let line: Vec<&str> = line.expect("a line of git's").split(' ').collect();
    weave.sb.git_ok(at, &line);
    assert_eq!(read(at, tracked), TRACKED);
}
