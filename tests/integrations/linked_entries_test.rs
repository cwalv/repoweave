//! What `static-files` links at the root is a person's: a file, a folder, a link to
//! either or to nothing, a file nobody may read, or nothing at all stops no verb, and nothing of it is noted.

use crate::common;
use common::cli::{describe, succeed};
use common::{git_in, PushWorkspace};
use repoweave::diagnosis::State;
use repoweave::symlink::{self, LinkTarget};
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";
const KINDS: [&str; 7] = [
    "file",
    "folder",
    "led-file",
    "led-folder",
    "led-nowhere",
    "shut",
    "gone",
];
/// As rwv 0.28.4 writes it for such a project.
const EARLIER: &str = r#"{ "generated": {}, "surfaced-links": ["own-file", "own-folder"] }"#;

struct Weave(PushWorkspace);

impl Weave {
    /// Each kind is there twice, as the workspace's own and as the primary's.
    fn new() -> Self {
        let weave = Self(common::build_workspace("proj", &[(APP, "owned")]));
        let project = weave.project();
        for of in ["own", "primary"] {
            let at = |kind: &str| project.join(format!("{of}-{kind}"));
            std::fs::write(at("file"), "text\n").unwrap();
            std::fs::create_dir(at("folder")).unwrap();
            std::fs::write(at("folder").join("in"), "text\n").unwrap();
            for (kind, leads) in [
                ("file", LinkTarget::File),
                ("folder", LinkTarget::Directory),
                ("nowhere", LinkTarget::File),
            ] {
                let to = PathBuf::from(format!("{of}-{kind}"));
                symlink::create(&to, &at(&format!("led-{kind}")), leads).unwrap();
            }
            std::fs::write(at("shut"), "a secret\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let nobody = std::fs::Permissions::from_mode(0o000);
                std::fs::set_permissions(at("shut"), nobody).unwrap();
            }
        }
        std::fs::write(project.join(".gitignore"), "*-shut\n").unwrap();
        git_in(&project, &["add", "-A"]);
        git_in(&project, &["commit", "-qm", "what is linked"]);
        weave
    }

    fn root(&self) -> &Path {
        &self.0.workspace
    }

    fn project(&self) -> PathBuf {
        self.root().join("projects/proj")
    }

    fn lists_them(&self) {
        let own = KINDS.map(|kind| format!("\"own-{kind}\""));
        let primarys =
            KINDS.map(|kind| format!("{{ path = \"primary-{kind}\", from = \"primary\" }}"));
        let all = format!("[{}]", [own, primarys].concat().join(", "));
        let set = ["integration", "set", "static-files", "files", &all];
        succeed(&set, self.root());
    }

    fn are_linked_in(&self, workspace: &Path) {
        for of in ["own", "primary"] {
            for (kind, text) in [
                ("file", ""),
                ("led-file", ""),
                ("folder", "in"),
                ("led-folder", "in"),
            ] {
                let link = workspace.join(format!("{of}-{kind}"));
                assert!(link.is_symlink(), "{}", link.display());
                let file = if text.is_empty() {
                    link
                } else {
                    link.join(text)
                };
                let read = std::fs::read_to_string(&file);
                let read = read.unwrap_or_else(|e| panic!("{}: {e}", file.display()));
                assert_eq!(read.trim_end(), "text", "{}", file.display());
            }
        }
    }

    /// The everyday verbs, in the primary and in a workweave of its own.
    fn goes_on(&self) {
        for line in [
            &["member", "set-role", APP, "reference"][..],
            &["member", "set-role", APP, "owned"],
            &["lock", "--commit"],
            &["branch", "create", "feat"],
            &["switch", "main"],
            &["materialize"],
            &["workweave", "create", "w"],
        ] {
            self.goes(line);
        }
        let seat = self.root().with_file_name(".workweaves").join("proj--w");
        self.are_linked_in(&seat);
        self.goes(&["workweave", "delete", "w"]);
        self.are_linked_in(self.root());
        assert_eq!(git_in(self.project(), &["status", "--porcelain"]), "");
        let ledger = std::fs::read_to_string(self.ledger()).unwrap_or_default();
        let noted = ledger.split("surfaced-links").next().unwrap();
        assert!(!noted.contains("own-"), "{ledger}");
    }

    /// Status 3 is for the entry that is listed and isn't there.
    fn goes(&self, line: &[&str]) {
        let out = common::cli::run(line, self.root());
        let is_done = matches!(out.status.code(), Some(0 | 3));
        assert!(is_done, "{line:?}: {}", describe(&out));
    }

    fn ledger(&self) -> PathBuf {
        self.project().join(".rwv-owned-digests")
    }
}

#[test]
fn whatever_is_linked_stops_no_verb() {
    let weave = Weave::new();
    weave.lists_them();
    weave.goes(&["integration", "set-enabled", "static-files", "true"]);
    weave.are_linked_in(weave.root());
    weave.goes_on();
}

#[test]
fn whatever_is_linked_stops_no_migration() {
    let weave = Weave::new();
    weave.lists_them();
    let manifest = weave.project().join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let table = "[integrations.static-files]\n";
    assert!(text.contains(table), "{text}");
    let text = text.replace(table, &format!("{table}enabled = true\n"));
    std::fs::write(&manifest, text).unwrap();
    git_in(weave.project(), &["commit", "-qam", "on since 0.28.4"]);
    std::fs::write(weave.ledger(), EARLIER).unwrap();

    let migrated = succeed(&["doctor", "--migrate"], weave.root());

    let said = describe(&migrated);
    assert!(said.contains("[migrated] digests-format"), "{said}");
    weave.goes_on();
}

/// What a person did to a linked file and has not committed.
#[derive(Debug, Clone, Copy)]
enum Change {
    Edited,
    Staged,
    Deleted,
}

impl Change {
    const ALL: [Self; 3] = [Self::Edited, Self::Staged, Self::Deleted];

    fn made_in(self, project: &Path) -> (Option<String>, String) {
        let linked = project.join("own-file");
        match self {
            Self::Edited | Self::Staged => std::fs::write(&linked, "a person's\n").unwrap(),
            Self::Deleted => std::fs::remove_file(&linked).unwrap(),
        }
        if matches!(self, Self::Staged) {
            git_in(project, &["add", "own-file"]);
        }
        stands(project)
    }
}

/// The linked file's text, and how it stands to the commit.
fn stands(project: &Path) -> (Option<String>, String) {
    let text = std::fs::read_to_string(project.join("own-file")).ok();
    (text, git_in(project, &["status", "--porcelain"]))
}

impl Weave {
    fn with_the_links_on() -> Self {
        let weave = Self::new();
        weave.lists_them();
        weave.goes(&["integration", "set-enabled", "static-files", "true"]);
        weave
    }

    fn stops_over(&self, line: &[&str]) {
        let out = common::cli::run(line, self.root());
        let said = common::cli::refused(&out, State::EditsDirty);
        assert!(said.contains("own-file"), "{line:?}: {said}");
    }

    fn commits_another_text(&self, project: &Path) {
        std::fs::write(project.join("own-file"), "another\n").unwrap();
        git_in(project, &["commit", "-qam", "another"]);
    }
}

#[test]
fn a_delete_stops_over_what_a_person_changed_in_a_linked_file() {
    let weave = Weave::with_the_links_on();
    let seat = weave.root().with_file_name(".workweaves").join("proj--w");
    let project = seat.join("projects/proj");
    for change in Change::ALL {
        weave.goes(&["workweave", "create", "w"]);
        let was = change.made_in(&project);
        weave.stops_over(&["workweave", "delete", "w"]);
        assert_eq!(stands(&project), was, "{change:?}");
        let discards = ["workweave", "delete", "w", "--discard-uncommitted"];
        succeed(&discards, weave.root());
    }
}

/// A file that is gone stands in no move's way.
#[test]
fn a_switch_and_a_pull_stop_over_what_a_person_changed_in_a_linked_file() {
    for change in [Change::Edited, Change::Staged] {
        let weave = Weave::with_the_links_on();
        let project = weave.project();
        weave.goes(&["branch", "create", "feat"]);
        weave.commits_another_text(&project);
        weave.goes(&["switch", "main"]);
        let was = change.made_in(&project);
        weave.stops_over(&["switch", "feat"]);
        assert_eq!(stands(&project), was, "switch, {change:?}");

        let weave = Weave::with_the_links_on();
        let project = weave.project();
        let others = weave.root().with_file_name("others");
        git_in(&project, &["push", "-q", "origin", "main"]);
        let [url, clone] = [&weave.0.project_bare, &others].map(|at| at.to_str().unwrap());
        git_in(weave.root(), &["clone", "-q", url, clone]);
        weave.commits_another_text(&others);
        git_in(&others, &["push", "-q", "origin", "main"]);
        let was = change.made_in(&project);
        weave.stops_over(&["pull"]);
        assert_eq!(stands(&project), was, "pull, {change:?}");
    }
}

/// It stays theirs and uncommitted, whatever the verb commits beside it.
#[test]
fn no_commit_of_a_verb_takes_in_what_a_person_changed_in_a_linked_file() {
    for change in Change::ALL {
        let weave = Weave::new();
        weave.lists_them();
        let project = weave.project();
        let was = change.made_in(&project);
        for line in [
            &["integration", "set-enabled", "static-files", "true"][..],
            &["member", "set-role", APP, "reference"],
        ] {
            weave.goes(line);
            assert_eq!(stands(&project), was, "{line:?}, {change:?}");
        }
    }
}
