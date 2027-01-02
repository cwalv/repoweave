//! `rwv branch set-history` and `rwv workweave set-link`, `set-copy` and
//! `set-disposable` make all of their change or none: one commit with the
//! change alone, a person's other edits where they were, no question about the
//! project's branch or its record.

use std::path::{Path, PathBuf};

use crate::common;

use common::cli::{describe, run, succeed};
use common::{git_in, PushWorkspace};

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";

struct Setter {
    words: &'static [&'static str],
    key: &'static str,
    value: &'static str,
    other: &'static str,
    changed: &'static str,
    already: &'static str,
}

const SETTERS: [Setter; 4] = [
    Setter {
        words: &["branch", "set-history"],
        key: "history",
        value: "merge",
        other: "ff-only",
        changed: "rwv branch set-history: projects/proj: history unset -> merge",
        already: "rwv branch set-history: projects/proj: history is already merge; nothing to change",
    },
    Setter {
        words: &["workweave", "set-link"],
        key: "link",
        value: ".env",
        other: "hand",
        changed: "rwv workweave set-link: [workweave] link none -> .env",
        already: "rwv workweave set-link: [workweave] link is already .env; nothing to change",
    },
    Setter {
        words: &["workweave", "set-copy"],
        key: "copy",
        value: ".env",
        other: "hand",
        changed: "rwv workweave set-copy: [workweave] copy none -> .env",
        already: "rwv workweave set-copy: [workweave] copy is already .env; nothing to change",
    },
    Setter {
        words: &["workweave", "set-disposable"],
        key: "disposable",
        value: "notes",
        other: "hand",
        changed: "rwv workweave set-disposable: [workweave] disposable none -> notes",
        already:
            "rwv workweave set-disposable: [workweave] disposable is already notes; nothing to change",
    },
];

impl Setter {
    fn args(&self, value: &'static str) -> Vec<&'static str> {
        self.words.iter().copied().chain([value]).collect()
    }

    /// How `rwv.toml` spells `value` for this setter.
    fn spelled(&self, value: &str) -> String {
        match self.key {
            "history" => format!("history = \"{value}\""),
            key => format!("{key} = [\"{value}\"]"),
        }
    }

    /// `text` with `value` typed into it by hand.
    fn typed(&self, text: &str, value: &str) -> String {
        match self.key {
            "history" => format!("{}\n{text}", self.spelled(value)),
            _ => format!("{text}\n[workweave]\n{}\n", self.spelled(value)),
        }
    }
}

fn weave() -> PushWorkspace {
    common::build_workspace_with("proj", &[(APP, "owned"), (LIB, "owned")], None)
}

fn project(w: &PushWorkspace) -> PathBuf {
    w.workspace.join("projects").join(&w.project_name)
}

fn manifest(w: &PushWorkspace) -> String {
    std::fs::read_to_string(project(w).join("rwv.toml")).unwrap()
}

fn committed(w: &PushWorkspace) -> String {
    git_in(project(w), &["show", "HEAD:rwv.toml"])
}

fn staged(w: &PushWorkspace) -> String {
    git_in(project(w), &["show", ":rwv.toml"])
}

fn commits(w: &PushWorkspace) -> usize {
    let count = git_in(project(w), &["rev-list", "--count", "HEAD"]);
    count.parse().unwrap()
}

fn err_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn each_commits_its_change_alone_and_says_what_changed() {
    for setter in SETTERS {
        let w = weave();
        let before = commits(&w);

        let out = succeed(&setter.args(setter.value), &w.workspace);

        let said = err_of(&out);
        assert!(said.contains(setter.changed), "{}: {said}", setter.key);
        let line = said.lines().find(|line| line.starts_with("Committed "));
        assert!(
            line.is_some_and(|line| line.contains("rwv.toml")),
            "{}: {said}",
            setter.key
        );
        assert_eq!(commits(&w), before + 1, "{}", setter.key);
        let files = git_in(project(&w), &["show", "--name-only", "--format=", "HEAD"]);
        let ours = ["rwv.toml", "proj.code-workspace"];
        assert!(
            files.lines().all(|file| ours.contains(&file)),
            "{}: {files}",
            setter.key
        );
        assert!(
            files.lines().any(|file| file == "rwv.toml"),
            "{}",
            setter.key
        );
        let spelled = setter.spelled(setter.value);
        assert!(committed(&w).contains(&spelled), "{}", setter.key);
        assert_eq!(
            manifest(&w).trim_end(),
            committed(&w).trim_end(),
            "{}",
            setter.key
        );
        let found = common::doctor_findings(&w.workspace);
        let ours: Vec<_> = found
            .iter()
            .filter(|line| line.contains("starting-state"))
            .collect();
        assert!(ours.is_empty(), "{}: {ours:?}", setter.key);
        assert_eq!(
            git_in(project(&w), &["status", "--porcelain", "--", "rwv.toml"]),
            "",
            "{}",
            setter.key
        );
    }
}

#[test]
fn a_value_that_stands_changes_nothing() {
    for setter in SETTERS {
        let w = weave();
        succeed(&setter.args(setter.value), &w.workspace);
        let (before, text) = (commits(&w), manifest(&w));

        let out = succeed(&setter.args(setter.value), &w.workspace);

        assert!(err_of(&out).contains(setter.already), "{}", err_of(&out));
        assert_eq!(commits(&w), before, "{}", setter.key);
        assert_eq!(manifest(&w), text, "{}", setter.key);
    }
}

#[test]
fn a_value_typed_by_hand_and_not_committed_gives_way_to_the_one_named() {
    for setter in SETTERS {
        let w = weave();
        let typed = setter.typed(&manifest(&w), setter.other);
        std::fs::write(project(&w).join("rwv.toml"), typed).unwrap();
        let before = commits(&w);

        let out = succeed(&setter.args(setter.value), &w.workspace);

        let said = err_of(&out);
        let replaced = format!("your uncommitted {} is replaced", setter.other);
        assert!(said.contains(&replaced), "{}: {said}", setter.key);
        assert_eq!(commits(&w), before + 1, "{}", setter.key);
        for text in [committed(&w), manifest(&w)] {
            assert!(text.contains(&setter.spelled(setter.value)), "{text}");
            assert!(!text.contains(setter.other), "{}: {text}", setter.key);
        }
    }
}

#[test]
fn the_value_typed_by_hand_that_is_named_is_committed_without_a_word_of_replacing() {
    for setter in SETTERS {
        let w = weave();
        let typed = setter.typed(&manifest(&w), setter.value);
        std::fs::write(project(&w).join("rwv.toml"), typed).unwrap();
        let before = commits(&w);

        let out = succeed(&setter.args(setter.value), &w.workspace);

        let said = err_of(&out);
        assert!(said.contains(setter.changed), "{}: {said}", setter.key);
        assert!(!said.contains("is replaced"), "{}: {said}", setter.key);
        assert_eq!(commits(&w), before + 1, "{}", setter.key);
        assert!(committed(&w).contains(&setter.spelled(setter.value)));
    }
}

#[test]
fn a_persons_other_edit_stays_where_it_was_staged_or_not() {
    for setter in SETTERS {
        for is_staged in [false, true] {
            let w = weave();
            let kept = format!("# mine\n{}", manifest(&w));
            std::fs::write(project(&w).join("rwv.toml"), &kept).unwrap();
            if is_staged {
                git_in(project(&w), &["add", "rwv.toml"]);
            }
            let before = commits(&w);

            succeed(&setter.args(setter.value), &w.workspace);

            let what = format!("{}, staged {is_staged}", setter.key);
            assert_eq!(commits(&w), before + 1, "{what}");
            assert!(!committed(&w).contains("# mine"), "{what}");
            assert!(
                committed(&w).contains(&setter.spelled(setter.value)),
                "{what}"
            );
            let file = manifest(&w);
            assert!(file.contains("# mine"), "{what}: {file}");
            assert!(file.contains(&setter.spelled(setter.value)), "{what}");
            let index = staged(&w);
            assert_eq!(index.contains("# mine"), is_staged, "{what}: {index}");
            assert!(index.contains(&setter.spelled(setter.value)), "{what}");
        }
    }
}

#[test]
fn a_project_on_no_branch_or_on_a_branch_no_record_names_is_committed_on_as_it_stands() {
    for setter in SETTERS {
        let w = weave();
        let branch = git_in(project(&w), &["symbolic-ref", "--short", "HEAD"]);
        let tip = git_in(project(&w), &["rev-parse", "HEAD"]);
        git_in(project(&w), &["switch", "-q", "--detach"]);

        let out = succeed(&setter.args(setter.value), &w.workspace);

        let what = setter.key;
        assert!(
            err_of(&out).contains("on no branch"),
            "{what}: {}",
            err_of(&out)
        );
        assert_eq!(git_in(project(&w), &["rev-parse", &branch]), tip, "{what}");
        assert_ne!(git_in(project(&w), &["rev-parse", "HEAD"]), tip, "{what}");
        assert!(
            committed(&w).contains(&setter.spelled(setter.value)),
            "{what}"
        );

        let w = weave();
        git_in(project(&w), &["switch", "-q", "-c", "unrecorded"]);
        let before = commits(&w);

        let out = succeed(&setter.args(setter.value), &w.workspace);

        assert_eq!(commits(&w), before + 1, "{what}: {}", describe(&out));
        assert!(
            !err_of(&out).contains("on no branch"),
            "{what}: {}",
            err_of(&out)
        );
        let moved = git_in(project(&w), &["rev-parse", "unrecorded"]);
        assert_eq!(moved, git_in(project(&w), &["rev-parse", "HEAD"]), "{what}");
    }
}

#[test]
fn a_member_the_manifest_does_not_list_is_refused_and_nothing_is_written() {
    let w = weave();
    let before = (commits(&w), manifest(&w));

    let out = run(
        &[
            "branch",
            "set-history",
            "merge",
            "--repo",
            "github/acme/nope",
        ],
        &w.workspace,
    );

    let said = describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(
        said.contains("path 'github/acme/nope' not found in manifest"),
        "{said}"
    );
    assert_eq!((commits(&w), manifest(&w)), before);
    let status = run(&["status"], &w.workspace);
    assert!(
        !err_of(&status).contains("cut short"),
        "{}",
        err_of(&status)
    );
}

#[test]
fn a_name_both_static_files_and_the_link_list_claim_is_refused_and_nothing_is_written() {
    let w = weave();
    std::fs::write(project(&w).join("SHARED.md"), "shared\n").unwrap();
    git_in(project(&w), &["add", "SHARED.md"]);
    git_in(project(&w), &["commit", "-qm", "a file"]);
    succeed(
        &["integration", "set-enabled", "static-files", "true"],
        &w.workspace,
    );
    succeed(
        &[
            "integration",
            "set",
            "static-files",
            "files",
            "[\"SHARED.md\"]",
        ],
        &w.workspace,
    );
    let before = (commits(&w), manifest(&w));

    let out = run(&["workweave", "set-link", "SHARED.md"], &w.workspace);

    let said = describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("declared in both"), "{said}");
    assert_eq!((commits(&w), manifest(&w)), before);
    let status = run(&["status"], &w.workspace);
    assert!(!err_of(&status).contains("cut short"));
}

#[test]
fn set_history_says_in_json_whether_it_committed() {
    let w = weave();

    let out = succeed(&["branch", "set-history", "merge", "--json"], &w.workspace);
    let first: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let out = succeed(&["branch", "set-history", "merge", "--json"], &w.workspace);
    let again: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();

    assert_eq!(first["committed"], true, "{first}");
    assert_eq!(first["key"], "projects/proj", "{first}");
    assert_eq!(first["history"], "merge", "{first}");
    assert_eq!(again["committed"], false, "{again}");
    assert_eq!(again["was"], "merge", "{again}");
}

/// What stands at the root of `dir`, each name with where a link there leads.
fn root_of(dir: &Path) -> Vec<(String, Option<PathBuf>)> {
    let mut found: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            (name, std::fs::read_link(&path).ok())
        })
        .collect();
    found.sort();
    found
}

#[test]
fn a_setter_changes_the_project_of_the_weave_it_runs_in_and_no_other_weave() {
    let w = weave();
    succeed(&["workweave", "create", "hotfix"], &w.workspace);
    let seat = w
        .workspace
        .parent()
        .unwrap()
        .join(".workweaves/proj--hotfix");
    let seat_project = seat.join("projects/proj");
    let seat_stands = || {
        (
            root_of(&seat),
            git_in(&seat_project, &["rev-parse", "HEAD"]),
            std::fs::read_to_string(seat_project.join("rwv.toml")).unwrap(),
        )
    };
    let in_seat = seat_stands();

    succeed(&["workweave", "set-link", ".env"], &w.workspace);
    succeed(&["branch", "set-history", "merge"], &w.workspace);

    assert_eq!(seat_stands(), in_seat, "a standing workweave was touched");

    let primary_head = git_in(project(&w), &["rev-parse", "HEAD"]);
    let primary_root = root_of(&w.workspace);
    succeed(&["workweave", "set-copy", ".cache"], &seat);

    assert_eq!(git_in(project(&w), &["rev-parse", "HEAD"]), primary_head);
    assert_eq!(root_of(&w.workspace), primary_root);
    let mine = std::fs::read_to_string(seat_project.join("rwv.toml")).unwrap();
    assert!(mine.contains("copy = [\".cache\"]"), "{mine}");
    assert!(!manifest(&w).contains("copy = "), "{}", manifest(&w));
}
