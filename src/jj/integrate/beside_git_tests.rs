//! What git itself makes of a merge, beside what the engine makes of it.

use super::tests::{commit, git, git_out, id, key};
use crate::vcs::{
    Conclude, DerivedContentPolicy, Integrated, Integration, MergeOrder, Resumed, Vcs as _,
    VcsError,
};
use std::path::{Path, PathBuf};

/// One repository made twice, with `topic` to merge into `main`: one for git,
/// one for the engine.
struct Twins {
    _root: tempfile::TempDir,
    by_git: PathBuf,
    by_jj: PathBuf,
}

impl Twins {
    fn new(make: impl Fn(&Path)) -> Self {
        let root = crate::tempdir().unwrap();
        let [by_git, by_jj] = ["git", "jj"].map(|name| {
            let dir = root.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            git(&dir, &["init", "-q", "-b", "main"]);
            crate::git::LineEndings::Verbatim.pin(&dir);
            make(&dir);
            dir
        });
        Self {
            _root: root,
            by_git,
            by_jj,
        }
    }

    fn merge(&self) -> Integrated {
        git_out(
            &self.by_git,
            &["merge", "-q", "--no-ff", "-m", "m", "topic"],
        );
        self.merge_by_jj().unwrap()
    }

    fn merge_by_jj(&self) -> Result<Integrated, VcsError> {
        let checkout = crate::jj::JjVcs.open(&self.by_jj).unwrap();
        checkout.integrate(
            &checkout.view().unwrap(),
            Integration::Merge {
                with: id(&self.by_jj, "topic"),
                order: MergeOrder::HeadFirst,
                message: "m".to_owned(),
                notes: Vec::new(),
                derived: DerivedContentPolicy::vcs_default(),
                conclude: Conclude::ByVcs,
                key: key(),
            },
        )
    }
}

fn stands(dir: &Path, path: &str) -> [String; 4] {
    [
        git(dir, &["ls-files", "-s"]),
        git(dir, &["status", "--porcelain"]),
        std::fs::read_to_string(dir.join(path)).unwrap_or_default(),
        dir.join(".git/MERGE_HEAD").exists().to_string(),
    ]
}

const LINES: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";

/// `f` changed at its first line on `main` and at its last on `topic`, with
/// `attribute` given to it.
fn far_apart(dir: &Path, attribute: &str) {
    git(dir, &["config", "merge.mine.driver", "echo driven > %A"]);
    let fails = "echo half > %A; exit 1";
    git(dir, &["config", "merge.fails.driver", fails]);
    commit(
        dir,
        ".gitattributes",
        &format!("f {attribute}\n"),
        "attributes",
    );
    commit(dir, "f", LINES, "base");
    git(dir, &["switch", "-q", "-c", "topic"]);
    commit(dir, "f", &LINES.replace('9', "nine"), "last line");
    git(dir, &["switch", "-q", "main"]);
    commit(dir, "f", &LINES.replace('1', "one"), "first line");
}

const ATTRIBUTES: &[&str] = &[
    "merge",
    "-merge",
    "binary",
    "merge=union",
    #[cfg(not(windows))]
    "merge=mine",
    #[cfg(not(windows))]
    "merge=fails",
];

#[cfg(windows)]
#[test]
fn a_merge_that_needs_a_driver_is_refused_and_nothing_is_written() {
    let twins = Twins::new(|dir| far_apart(dir, "merge=mine"));
    let stood = || (stands(&twins.by_jj, "f"), id(&twins.by_jj, "HEAD"));
    let before = stood();
    let refused = format!("{:#}", twins.merge_by_jj().unwrap_err());
    assert!(refused.contains("mine (for f)"), "{refused}");
    assert_eq!(stood(), before);

    let info = twins.by_jj.join(".git").join("info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("attributes"), "f !merge\n").unwrap();
    twins.merge_by_jj().unwrap();
    let both = LINES.replace('1', "one").replace('9', "nine");
    assert_eq!(stands(&twins.by_jj, "f")[2], both);
}

#[test]
fn a_file_with_a_merge_attribute_merges_as_git_merges_it() {
    for attribute in ATTRIBUTES {
        let twins = Twins::new(|dir| far_apart(dir, attribute));
        twins.merge();
        assert_eq!(
            stands(&twins.by_jj, "f"),
            stands(&twins.by_git, "f"),
            "{attribute}"
        );
    }
}

#[test]
fn a_file_with_a_merge_attribute_merges_as_git_merges_it_beside_a_conflict() {
    for attribute in ATTRIBUTES {
        let twins = Twins::new(|dir| {
            far_apart(dir, attribute);
            commit(dir, "g", "main\n", "g on main");
            git(dir, &["switch", "-q", "topic"]);
            commit(dir, "g", "topic\n", "g on topic");
            git(dir, &["switch", "-q", "main"]);
        });
        twins.merge();
        assert_eq!(
            stands(&twins.by_jj, "f"),
            stands(&twins.by_git, "f"),
            "{attribute}"
        );
    }
}

#[test]
fn binary_content_no_attribute_names_stops_as_git_stops() {
    let twins = Twins::new(|dir| {
        let text = |line: &str| format!("\0\n{}", LINES.replace(&line[..1], line));
        commit(dir, "f", &text("5"), "base");
        git(dir, &["switch", "-q", "-c", "topic"]);
        commit(dir, "f", &text("9 on topic"), "last line");
        git(dir, &["switch", "-q", "main"]);
        commit(dir, "f", &text("1 on main"), "first line");
    });
    twins.merge();
    assert_eq!(stands(&twins.by_jj, "f"), stands(&twins.by_git, "f"));
}

#[test]
fn a_stop_on_a_file_git_does_not_merge_takes_the_version_staged() {
    let twins = Twins::new(|dir| far_apart(dir, "-merge"));
    assert!(matches!(twins.merge(), Integrated::Stopped { .. }));
    let checkout = crate::jj::JjVcs.open(&twins.by_jj).unwrap();
    assert_eq!(
        checkout.view().unwrap().unresolved_paths(),
        ["f"],
        "opened again"
    );
    for dir in [&twins.by_git, &twins.by_jj] {
        git(dir, &["checkout", "-q", "--theirs", "f"]);
        git(dir, &["add", "f"]);
    }
    git(&twins.by_git, &["commit", "-q", "-m", "m"]);
    let done = checkout.resume(&checkout.view().unwrap()).unwrap();
    assert!(
        matches!(done, Resumed::Integration(Integrated::Done { .. })),
        "{done:?}"
    );
    let tree = |dir: &Path| git(dir, &["rev-parse", "main^{tree}"]);
    assert_eq!(tree(&twins.by_jj), tree(&twins.by_git));
}
