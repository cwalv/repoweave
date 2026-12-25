//! A stop of the engine's beside git's own stop on the same repository.

use super::tests::{git, git_out, id, key};
use crate::jj::moved_elsewhere_tests::jj_command::{
    commit_at, jj, jj_workspace, written_by_another_jj,
};
use crate::jj::other_versions_tests::unchanged;
use crate::op_state::{OpId, SavepointKey};
use crate::vcs::{
    BringTo, Checkout, Conclude, DerivedContentPolicy, Integrated, Integration, MergeOrder,
    MoveWarrant, Outcome, RecordKey, RestoreConsent, RestoreTarget, RestoreWhat, Resumed,
    SavepointFiling, Vcs as _, VcsError,
};
use jj_lib::object_id::ObjectId as _;
use jj_lib::repo::Repo as _;
use pollster::FutureExt as _;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

struct Twins {
    _root: tempfile::TempDir,
    by_git: PathBuf,
    by_jj: PathBuf,
}

type Change = fn(&Path);

fn put(dir: &Path, path: &str, text: &str) {
    let at = dir.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(&at);
    std::fs::write(at, text).unwrap();
}

fn remove(dir: &Path, path: &str) {
    std::fs::remove_file(dir.join(path)).unwrap();
}

#[cfg(unix)]
fn link(dir: &Path, path: &str, to: &str) {
    let _ = std::fs::remove_file(dir.join(path));
    std::os::unix::fs::symlink(to, dir.join(path)).unwrap();
}

#[cfg(unix)]
fn executable(dir: &Path) {
    let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
    std::fs::set_permissions(dir.join("f"), mode).unwrap();
}

#[cfg(unix)]
fn is_executable(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    let held = std::fs::metadata(dir.join("f")).unwrap();
    held.permissions().mode() & 0o111 != 0
}

/// The same commit in each twin: git names a side after its commit.
fn all(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    let made = crate::test_env::command("git")
        .args(["commit", "-q", "-m", message])
        .current_dir(dir)
        .env("GIT_AUTHOR_DATE", "@1700000000 +0000")
        .env("GIT_COMMITTER_DATE", "@1700000000 +0000")
        .status()
        .unwrap();
    assert!(made.success());
}

impl Twins {
    /// `ours` and `theirs` made over `base`, and a last commit on `topic`.
    fn new(base: Change, ours: Change, theirs: Change) -> Self {
        let root = crate::tempdir().unwrap();
        let [by_git, by_jj] = ["git", "jj"].map(|name| {
            let dir = root.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            git(&dir, &["init", "-q", "-b", "main"]);
            crate::git::LineEndings::Verbatim.pin(&dir);
            put(&dir, "kept", "kept\n");
            base(&dir);
            all(&dir, "base");
            git(&dir, &["switch", "-q", "-c", "topic"]);
            theirs(&dir);
            all(&dir, "theirs");
            put(&dir, "last", "last\n");
            all(&dir, "last");
            git(&dir, &["switch", "-q", "main"]);
            ours(&dir);
            all(&dir, "ours");
            dir
        });
        Self {
            _root: root,
            by_git,
            by_jj,
        }
    }

    fn open(&self) -> Checkout {
        crate::jj::JjVcs.open(&self.by_jj).unwrap()
    }

    fn integrate(&self, how: Integration) -> Result<Integrated, VcsError> {
        let checkout = self.open();
        checkout.integrate(&checkout.view().unwrap(), how)
    }

    fn merge_with(&self, key: RecordKey) -> Result<Integrated, VcsError> {
        self.integrate(Integration::Merge {
            with: id(&self.by_jj, "topic"),
            order: MergeOrder::HeadFirst,
            message: "m".to_owned(),
            notes: Vec::new(),
            derived: DerivedContentPolicy::vcs_default(),
            conclude: Conclude::ByVcs,
            key,
        })
    }

    fn merge(&self) -> Integrated {
        let with = id(&self.by_git, "topic");
        let args = ["merge", "-q", "--no-ff", "-m", "m", with.as_str()];
        git_out(&self.by_git, &args);
        self.merge_with(key()).unwrap()
    }

    fn replay(&self) -> Integrated {
        self.replay_with(key())
    }

    fn replay_with(&self, key: RecordKey) -> Integrated {
        for dir in [&self.by_git, &self.by_jj] {
            git(dir, &["switch", "-q", "topic"]);
        }
        git_out(&self.by_git, &["rebase", "-q", "main"]);
        self.replay_in_jj(key)
    }

    fn replay_in_jj(&self, key: RecordKey) -> Integrated {
        self.integrate(Integration::Replay {
            onto: id(&self.by_jj, "main"),
            from: id(&self.by_jj, "topic~2"),
            derived: DerivedContentPolicy::vcs_default(),
            key,
        })
        .unwrap()
    }

    fn copy(&self) -> Integrated {
        git_out(&self.by_git, &["cherry-pick", "-x", "topic~2..topic"]);
        self.integrate(Integration::Copy {
            commits: vec![id(&self.by_jj, "topic~1"), id(&self.by_jj, "topic")],
            mainline: None,
            conclude: Conclude::ByVcs,
            key: key(),
        })
        .unwrap()
    }

    fn resume(&self) -> Result<Integrated, VcsError> {
        let checkout = self.open();
        match checkout.resume(&checkout.view().unwrap())? {
            Resumed::Integration(integrated) => Ok(integrated),
            other => panic!("{other:?}"),
        }
    }
}

/// `text` with its conflicts as git writes them without a base, unlabeled,
/// and each carriage return in sight.
fn unlabeled(text: &str) -> String {
    let mut out = String::new();
    let mut in_base = false;
    for line in text.split_terminator('\n') {
        let (line, end) = match line.strip_suffix('\r') {
            Some(line) => (line, "\\r\n"),
            None => (line, "\n"),
        };
        let marker = |mark: &str| line == mark || line.starts_with(&format!("{mark} "));
        if marker("|||||||") {
            in_base = true;
        } else if marker("<<<<<<<") || marker(">>>>>>>") {
            out.push_str(&line[..7]);
            out.push_str(end);
        } else {
            in_base &= line != "=======";
            if !in_base {
                out.push_str(line);
                out.push_str(end);
            }
        }
    }
    out
}

fn files(dir: &Path) -> BTreeMap<String, String> {
    fn walk(top: &Path, dir: &Path, found: &mut BTreeMap<String, String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let at = entry.unwrap().path();
            let path = at.strip_prefix(top).unwrap();
            if [".git", ".jj"].map(Path::new).contains(&path) {
                continue;
            }
            let path = path.to_str().unwrap().to_owned();
            let kind = at.symlink_metadata().unwrap();
            if kind.is_symlink() {
                let to = std::fs::read_link(&at).unwrap();
                found.insert(path, format!("-> {}", to.display()));
            } else if kind.is_dir() {
                walk(top, &at, found);
            } else {
                let text = String::from_utf8_lossy(&std::fs::read(&at).unwrap()).into_owned();
                found.insert(path, unlabeled(&text));
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(dir, dir, &mut found);
    found
}

fn stands(dir: &Path) -> (String, String, BTreeMap<String, String>) {
    (
        git(dir, &["ls-files", "-s"]),
        git(dir, &["status", "--porcelain"]),
        files(dir),
    )
}

fn none(_: &Path) {}

/// `f` and `g` holding `line`, as git writes them to the disk.
fn converted(dir: &Path, line: &str) {
    let on_disk = |text: &str| match git(dir, &["config", "--default", "", "--get", "rwv.shape"]) {
        shape if shape == "crlf" => text.replace('\n', "\r\n"),
        _ => text.to_uppercase(),
    };
    put(dir, "f", &on_disk(&format!("{line}\n")));
    put(dir, "g", &on_disk(&format!("g {line}\n")));
}

fn with_crlf(dir: &Path) {
    git(dir, &["config", "rwv.shape", "crlf"]);
    put(dir, ".gitattributes", "f text eol=crlf\ng text eol=crlf\n");
    converted(dir, "base");
}

/// Git stores in small letters what stands in capitals.
fn with_a_filter(dir: &Path) {
    git(dir, &["config", "filter.case.clean", "tr A-Z a-z"]);
    git(dir, &["config", "filter.case.smudge", "tr a-z A-Z"]);
    put(dir, ".gitattributes", "f filter=case\ng filter=case\n");
    converted(dir, "base");
}

const CONVERTED: [(&str, Change, Change, Change); 2] = [
    (
        "files with CRLF",
        with_crlf,
        |d| {
            converted(d, "ours");
            remove(d, "g");
        },
        |d| converted(d, "theirs"),
    ),
    (
        "files a filter converts",
        with_a_filter,
        |d| {
            converted(d, "ours");
            remove(d, "g");
        },
        |d| converted(d, "theirs"),
    ),
];

const TWO_TEXTS: (&str, Change, Change, Change) = (
    "two texts",
    |d| put(d, "f", "base\n"),
    |d| put(d, "f", "ours\n"),
    |d| put(d, "f", "theirs\n"),
);

const DELETED_BY_US: (&str, Change, Change, Change) = (
    "deleted by us",
    |d| put(d, "f", "base\n"),
    |d| remove(d, "f"),
    |d| put(d, "f", "theirs\n"),
);

const KINDS: &[(&str, Change, Change, Change)] = &[
    CONVERTED[0],
    CONVERTED[1],
    TWO_TEXTS,
    DELETED_BY_US,
    (
        "deleted by them",
        |d| put(d, "f", "base\n"),
        |d| put(d, "f", "ours\n"),
        |d| remove(d, "f"),
    ),
    (
        "binary",
        |d| put(d, "f", "\0base\n"),
        |d| put(d, "f", "\0ours\n"),
        |d| put(d, "f", "\0theirs\n"),
    ),
    (
        "both added",
        none,
        |d| put(d, "f", "ours\n"),
        |d| put(d, "f", "theirs\n"),
    ),
    #[cfg(unix)]
    (
        "two links",
        |d| link(d, "f", "base"),
        |d| link(d, "f", "ours"),
        |d| link(d, "f", "theirs"),
    ),
    #[cfg(unix)]
    (
        "a link against a file",
        |d| put(d, "f", "base\n"),
        |d| link(d, "f", "ours"),
        |d| put(d, "f", "theirs\n"),
    ),
    #[cfg(unix)]
    (
        "a file against a link",
        |d| put(d, "f", "base\n"),
        |d| put(d, "f", "ours\n"),
        |d| link(d, "f", "theirs"),
    ),
    (
        "a file against a directory",
        none,
        |d| put(d, "f", "ours\n"),
        |d| put(d, "f/in", "theirs\n"),
    ),
    (
        "a directory against a file",
        none,
        |d| put(d, "f/in", "ours\n"),
        |d| put(d, "f", "theirs\n"),
    ),
    (
        "renamed by us, changed by both",
        |d| put(d, "f", "1\n2\n3\n4\n5\n6\n7\n8\n"),
        |d| {
            remove(d, "f");
            put(d, "g", "ours\n2\n3\n4\n5\n6\n7\n8\n");
        },
        |d| put(d, "f", "theirs\n2\n3\n4\n5\n6\n7\n8\n"),
    ),
    (
        "a name changed only in case by them, changed by both",
        |d| put(d, "f", "1\n2\n3\n4\n5\n6\n7\n8\n"),
        |d| put(d, "f", "ours\n2\n3\n4\n5\n6\n7\n8\n"),
        |d| {
            git(d, &["mv", "f", "F"]);
            put(d, "F", "theirs\n2\n3\n4\n5\n6\n7\n8\n");
        },
    ),
    (
        "a name changed only in case by us, changed by both",
        |d| put(d, "f", "1\n2\n3\n4\n5\n6\n7\n8\n"),
        |d| {
            git(d, &["mv", "f", "F"]);
            put(d, "F", "ours\n2\n3\n4\n5\n6\n7\n8\n");
        },
        |d| put(d, "f", "theirs\n2\n3\n4\n5\n6\n7\n8\n"),
    ),
    (
        "a line like a marker",
        |d| put(d, "f", "==========\nbase\n"),
        |d| put(d, "f", "==========\nours\n"),
        |d| put(d, "f", "==========\ntheirs\n"),
    ),
];

/// git stops on the two names too.
const RENAMED_TWO_WAYS: &[(&str, Change, Change, Change)] = &[
    (
        "renamed two ways, beside a conflict",
        |d| {
            put(d, "f", "1\n2\n3\n4\n5\n6\n7\n8\n");
            put(d, "z", "base\n");
        },
        |d| {
            remove(d, "f");
            put(d, "g", "1\n2\n3\n4\n5\n6\n7\n8\n");
            put(d, "z", "ours\n");
        },
        |d| {
            remove(d, "f");
            put(d, "h", "1\n2\n3\n4\n5\n6\n7\n8\n");
            put(d, "z", "theirs\n");
        },
    ),
    (
        "renamed two ways, only in case by us, beside a conflict",
        |d| {
            put(d, "f", "1\n2\n3\n4\n5\n6\n7\n8\n");
            put(d, "z", "base\n");
        },
        |d| {
            git(d, &["mv", "f", "F"]);
            put(d, "z", "ours\n");
        },
        |d| {
            git(d, &["mv", "f", "h"]);
            put(d, "z", "theirs\n");
        },
    ),
    (
        "renamed two ways, only in case by them, beside a conflict",
        |d| {
            put(d, "f", "1\n2\n3\n4\n5\n6\n7\n8\n");
            put(d, "z", "base\n");
        },
        |d| {
            git(d, &["mv", "f", "h"]);
            put(d, "z", "ours\n");
        },
        |d| {
            git(d, &["mv", "f", "F"]);
            put(d, "z", "theirs\n");
        },
    ),
];

fn assert_stops_alike(stop: fn(&Twins) -> Integrated) {
    let mut wrong = Vec::new();
    for (kind, base, ours, theirs) in KINDS {
        let twins = Twins::new(*base, *ours, *theirs);
        let made = stop(&twins);
        let (by_git, by_jj) = (stands(&twins.by_git), stands(&twins.by_jj));
        if by_git != by_jj {
            wrong.push(format!("{kind}\n  git {by_git:?}\n  jj  {by_jj:?}"));
        } else if !matches!(made, Integrated::Stopped { .. }) {
            wrong.push(format!("{kind}: {made:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_replay_stops_on_each_kind_of_conflict_as_git_does() {
    assert_stops_alike(Twins::replay);
}

#[test]
fn a_merge_stops_on_each_kind_of_conflict_as_git_does() {
    assert_stops_alike(Twins::merge);
}

#[test]
fn a_copy_stops_on_each_kind_of_conflict_as_git_does() {
    assert_stops_alike(Twins::copy);
}

#[test]
fn a_stop_writes_no_file_anew_that_git_finds_standing_there() {
    for stop in [Twins::merge, Twins::copy] {
        let twins = Twins::new(
            |dir| {
                git(dir, &["config", "core.autocrlf", "true"]);
                put(dir, "f", "base\n");
            },
            |dir| put(dir, "f", "ours\n"),
            |dir| remove(dir, "f"),
        );
        let made = stop(&twins);
        assert!(matches!(made, Integrated::Stopped { .. }), "{made:?}");
        for dir in [&twins.by_git, &twins.by_jj] {
            assert_eq!(std::fs::read(dir.join("f")).unwrap(), b"ours\n");
        }
        assert_eq!(stands(&twins.by_jj), stands(&twins.by_git));
    }
}

#[cfg(unix)]
#[test]
fn a_file_is_executable_at_a_stop_as_git_leaves_it() {
    let base: Change = |dir| {
        put(dir, ".gitattributes", "f -merge\n");
        put(dir, "f", "base\n");
    };
    let plain: Change = |dir| put(dir, "f", "one side\n");
    let runs: Change = |dir| {
        put(dir, "f", "another side\n");
        executable(dir);
    };
    let deleted: Change = |dir| remove(dir, "f");
    for (ours, theirs) in [(plain, runs), (runs, plain), (runs, deleted)] {
        for stop in [Twins::merge, Twins::copy] {
            let twins = Twins::new(base, ours, theirs);
            let made = stop(&twins);
            assert!(matches!(made, Integrated::Stopped { .. }), "{made:?}");
            assert_eq!(stands(&twins.by_jj), stands(&twins.by_git));
            assert_eq!(is_executable(&twins.by_jj), is_executable(&twins.by_git));
        }
    }
}

/// `n/a` is added by theirs, where `n` is an ignored file of the operator's.
#[test]
fn a_file_renamed_two_ways_has_both_names_beside_a_conflict() {
    for (kind, base, ours, theirs) in RENAMED_TWO_WAYS {
        for stop in [Twins::merge, Twins::replay, Twins::copy] {
            let twins = Twins::new(*base, *ours, *theirs);
            let names = |args: &[&str]| -> BTreeSet<String> {
                let out = git(&twins.by_jj, args);
                out.lines().map(str::to_owned).collect()
            };
            let given: BTreeSet<_> = ["main", "topic~"]
                .iter()
                .flat_map(|side| names(&["ls-tree", "--name-only", side]))
                .collect();
            let made = stop(&twins);
            assert!(
                matches!(made, Integrated::Stopped { .. }),
                "{kind}: {made:?}"
            );
            let mut held = names(&["ls-files"]);
            held.remove("last");
            assert_eq!(held, given, "{kind}");
            let unmerged = names(&["diff", "--name-only", "--diff-filter=U"]);
            assert_eq!(unmerged, BTreeSet::from(["z".to_owned()]), "{kind}");
        }
    }
}

/// The record outlasts the stop, whoever ends it.
#[test]
fn a_replay_that_stopped_tells_what_a_rename_placed_once_it_is_done() {
    let (_, base, ours, theirs) = RENAMED_TWO_WAYS[0];
    for with_git in [false, true] {
        let twins = Twins::new(base, ours, theirs);
        let key = key();
        let made = twins.replay_with(key.clone());
        assert!(matches!(made, Integrated::Stopped { .. }), "{made:?}");
        put(&twins.by_jj, "z", "both\n");
        git(&twins.by_jj, &["add", "z"]);
        let goes_on = ["-c", "core.editor=true", "rebase", "--continue"];
        match with_git {
            true => drop(git(&twins.by_jj, &goes_on)),
            false => drop(twins.resume().unwrap()),
        }
        let record = twins.open().store().record(&key).unwrap().unwrap();
        let Some(crate::vcs::Outcome::Integrated { renamed, .. }) = record.done else {
            panic!("the replay is not done");
        };
        let expected = crate::vcs::Renamed::TwoWays {
            path: "f".to_owned(),
            here: "h".to_owned(),
            incoming: "g".to_owned(),
        };
        assert_eq!(renamed, [expected], "with git: {with_git}");
    }
}

fn holds_for_an_ignored_file(ours: Change, how: fn(&Twins) -> Result<Integrated, VcsError>) {
    let twins = Twins::new(
        |d| {
            put(d, ".gitignore", "n\n");
            put(d, "f", "base\n");
        },
        ours,
        |d| {
            put(d, "f", "theirs\n");
            put(d, "n/a", "added\n");
            git(d, &["add", "-f", "n/a"]);
        },
    );
    let dir = &twins.by_jj;
    put(dir, "n", "mine\n");
    let before = (id(dir, "main"), id(dir, "HEAD"), stands(dir));
    let refused = how(&twins).unwrap_err();
    assert_eq!(refused.in_the_way().unwrap(), ["n (ignored)"]);
    assert_eq!((id(dir, "main"), id(dir, "HEAD"), stands(dir)), before);
    assert_eq!(std::fs::read_to_string(dir.join("n")).unwrap(), "mine\n");
    std::fs::rename(dir.join("n"), dir.with_file_name("away")).unwrap();
    how(&twins).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("n/a")).unwrap(), "added\n");
}

/// The commits of theirs replayed over ours, HEAD on ours.
fn copy_theirs(twins: &Twins) -> Result<Integrated, VcsError> {
    twins.integrate(Integration::Copy {
        commits: vec![id(&twins.by_jj, "topic~1")],
        mainline: None,
        conclude: Conclude::ByVcs,
        key: key(),
    })
}

#[test]
fn a_merge_and_a_copy_hold_for_an_ignored_file_until_it_is_moved_away() {
    let in_conflict: Change = |d| put(d, "f", "ours\n");
    let clean: Change = |d| put(d, "kept", "ours\n");
    for ours in [clean, in_conflict] {
        holds_for_an_ignored_file(ours, |twins| twins.merge_with(key()));
        holds_for_an_ignored_file(ours, copy_theirs);
    }
}

#[test]
fn an_ignored_file_at_the_path_in_conflict_holds_the_merge_that_would_stop_there() {
    let (_, base, ours, theirs) = DELETED_BY_US;
    let merge = |t: &Twins| t.merge_with(key());
    for how in [merge as fn(&Twins) -> _, copy_theirs] {
        let twins = Twins::new(base, ours, theirs);
        let dir = &twins.by_jj;
        std::fs::write(dir.join(".git/info/exclude"), "f\n").unwrap();
        put(dir, "f", "mine\n");
        let before = (id(dir, "main"), stands(dir));
        let refused = how(&twins).unwrap_err();
        assert_eq!(refused.in_the_way().unwrap(), ["f (ignored)"]);
        assert_eq!((id(dir, "main"), stands(dir)), before);
        std::fs::rename(dir.join("f"), dir.with_file_name("away")).unwrap();
        let made = how(&twins).unwrap();
        assert!(matches!(made, Integrated::Stopped { .. }), "{made:?}");
        assert_eq!(std::fs::read_to_string(dir.join("f")).unwrap(), "theirs\n");
    }
}

/// Nothing is written at the old name of a file both sides renamed.
#[test]
fn an_ignored_file_at_the_old_name_of_a_renamed_file_is_left_alone() {
    let [base, ours, theirs]: [Change; 3] = [
        |d| {
            put(d, "f", "1\n2\n3\n4\n5\n6\n7\n8\n");
            put(d, "z", "base\n");
        },
        |d| {
            git(d, &["mv", "f", "g"]);
            put(d, "z", "ours\n");
        },
        |d| {
            git(d, &["mv", "f", "h"]);
            put(d, "z", "theirs\n");
        },
    ];
    let merge = |t: &Twins| t.merge_with(key());
    for how in [merge as fn(&Twins) -> _, copy_theirs] {
        let twins = Twins::new(base, ours, theirs);
        let dir = &twins.by_jj;
        std::fs::write(dir.join(".git/info/exclude"), "f\n").unwrap();
        put(dir, "f", "mine\n");
        let made = how(&twins).unwrap();
        assert!(matches!(made, Integrated::Stopped { .. }), "{made:?}");
        assert_eq!(std::fs::read_to_string(dir.join("f")).unwrap(), "mine\n");
    }
}

/// What a merge, a copy and a replay leave of a file of the operator's, plain
/// or ignored, at a path both sides renamed away and nothing holds.
#[test]
fn a_file_at_a_path_both_sides_renamed_away_is_left_where_it_stands() {
    let renamed: [Change; 3] = [
        |d| {
            put(d, "f", "1\n2\n3\n4\n5\n6\n7\n8\n");
            put(d, "z", "base\n");
        },
        |d| {
            git(d, &["mv", "f", "g"]);
            put(d, "z", "ours\n");
        },
        |d| {
            git(d, &["mv", "f", "h"]);
            put(d, "z", "theirs\n");
        },
    ];
    let mut said = Vec::new();
    for ignored in [false, true] {
        for how in ["merge", "copy", "replay"] {
            let twins = Twins::new(renamed[0], renamed[1], renamed[2]);
            for dir in [&twins.by_git, &twins.by_jj] {
                if ignored {
                    std::fs::write(dir.join(".git/info/exclude"), "f\n").unwrap();
                }
            }
            if how == "replay" {
                for dir in [&twins.by_git, &twins.by_jj] {
                    git(dir, &["switch", "-q", "topic"]);
                }
            }
            for dir in [&twins.by_git, &twins.by_jj] {
                put(dir, "f", "mine\n");
            }
            let git_args: &[&str] = match how {
                "merge" => &["merge", "-q", "--no-ff", "-m", "m", "topic"],
                "copy" => &["cherry-pick", "-x", "topic~2..topic"],
                _ => &["rebase", "-q", "main"],
            };
            let by_git = crate::test_env::command("git")
                .args(git_args)
                .current_dir(&twins.by_git)
                .output()
                .unwrap();
            let by_jj = match how {
                "merge" => twins.merge_with(key()),
                "copy" => twins.integrate(Integration::Copy {
                    commits: vec![id(&twins.by_jj, "topic~1"), id(&twins.by_jj, "topic")],
                    mainline: None,
                    conclude: Conclude::ByVcs,
                    key: key(),
                }),
                _ => twins.integrate(Integration::Replay {
                    onto: id(&twins.by_jj, "main"),
                    from: id(&twins.by_jj, "topic~2"),
                    derived: DerivedContentPolicy::vcs_default(),
                    key: key(),
                }),
            };
            let read = |dir: &Path| std::fs::read_to_string(dir.join("f")).ok();
            let (git_f, jj_f) = (read(&twins.by_git), read(&twins.by_jj));
            let line = format!(
                "{how}, ignored {ignored}: git ok {} f {git_f:?}; jj {} f {jj_f:?}",
                by_git.status.success(),
                match &by_jj {
                    Ok(made) => format!("{made:?}").chars().take(30).collect::<String>(),
                    Err(e) => format!("refused {e}"),
                },
            );
            if jj_f.as_deref() != Some("mine\n") {
                said.push(line);
            }
        }
    }
    assert!(said.is_empty(), "{}", said.join("\n"));
}

#[test]
fn a_replay_holds_for_an_ignored_file_until_it_is_moved_away() {
    for ours in ["base\n", "ours\n"] {
        let twins = Twins::new(
            |d| {
                put(d, ".gitignore", "n\n");
                put(d, "f", "base\n");
            },
            match ours {
                "ours\n" => |d| {
                    put(d, "f", "ours\n");
                    put(d, "n", "added\n");
                    git(d, &["add", "-f", "n"]);
                },
                _ => |d| {
                    put(d, "n", "added\n");
                    git(d, &["add", "-f", "n"]);
                },
            },
            |d| put(d, "f", "theirs\n"),
        );
        let dir = &twins.by_jj;
        git(dir, &["switch", "-q", "topic"]);
        put(dir, "n", "mine\n");
        let before = (id(dir, "topic"), stands(dir));
        let replay = || {
            twins.integrate(Integration::Replay {
                onto: id(dir, "main"),
                from: id(dir, "topic~2"),
                derived: DerivedContentPolicy::vcs_default(),
                key: key(),
            })
        };
        let refused = replay().unwrap_err();
        assert_eq!(refused.in_the_way().unwrap(), ["n (ignored)"], "{ours}");
        assert_eq!((id(dir, "topic"), stands(dir)), before, "{ours}");
        std::fs::rename(dir.join("n"), dir.with_file_name("away")).unwrap();
        let made = replay().unwrap();
        let stopped = matches!(made, Integrated::Stopped { .. });
        assert_eq!(stopped, ours == "ours\n", "{made:?}");
        assert_eq!(std::fs::read_to_string(dir.join("n")).unwrap(), "added\n");
    }
}

#[test]
fn a_file_in_conflict_that_the_disk_spells_otherwise_stays_so_until_it_is_added() {
    let twins = two_texts();
    twins.merge();
    let dir = &twins.by_jj;
    if !dir.join("KEPT").exists() {
        crate::report_skip("this disk tells the spellings apart");
        return;
    }
    let unmerged = git(dir, &["ls-files", "-u"]);
    std::fs::rename(dir.join("f"), dir.join("F")).unwrap();
    put(dir, "kept", "edited\n");
    for _ in 0..2 {
        drop(crate::jj::engine::Session::open(dir).unwrap());
        assert!(in_jj(dir).1, "jj lost the conflict");
        assert_eq!(git(dir, &["ls-files", "-u"]), unmerged);
    }
    std::fs::write(dir.join("F"), "both\n").unwrap();
    git(dir, &["add", "f"]);
    let done = twins.resume().unwrap();
    assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
    assert_eq!(git(dir, &["show", "main:f"]), "both");
    assert_eq!(git(dir, &["status", "--porcelain"]), "M kept");
}

#[test]
fn a_merge_takes_an_untracked_file_that_holds_what_it_adds() {
    let twins = Twins::new(none, |d| put(d, "f", "ours\n"), |d| put(d, "n", "added\n"));
    put(&twins.by_jj, "n", "added\n");
    let made = twins.merge_with(key()).unwrap();
    assert!(matches!(made, Integrated::Done { .. }), "{made:?}");
    assert_eq!(git(&twins.by_jj, &["status", "--porcelain"]), "");
    assert_eq!(git(&twins.by_jj, &["show", "main:n"]), "added");
}

fn two_texts() -> Twins {
    let (_, base, ours, theirs) = TWO_TEXTS;
    Twins::new(base, ours, theirs)
}

/// The parents of jj's working copy, and whether a commit in conflict is in
/// sight there.
fn in_jj(dir: &Path) -> (Vec<String>, bool) {
    let ws = jj_workspace(dir);
    let repo = ws.load_at_head().block_on().unwrap();
    let at = repo.view().get_wc_commit_id(ws.workspace_name()).unwrap();
    let wc = commit_at(repo.as_ref(), &at.hex());
    let parents = wc.parent_ids().iter().map(|id| id.hex()).collect();
    let heads = repo.view().heads();
    let conflict = heads
        .iter()
        .any(|id| commit_at(repo.as_ref(), &id.hex()).has_conflict());
    (parents, conflict)
}

#[test]
fn a_merge_canceled_with_git_leaves_jj_on_head_alone() {
    for cancel in [&["reset", "-q", "--hard"][..], &["merge", "--abort"]] {
        let twins = two_texts();
        twins.merge();
        for dir in [&twins.by_git, &twins.by_jj] {
            git(dir, cancel);
        }
        assert_eq!(stands(&twins.by_jj), stands(&twins.by_git), "{cancel:?}");
        twins.open().view().unwrap();
        drop(crate::jj::engine::Session::open(&twins.by_jj).unwrap());
        let head = git(&twins.by_jj, &["rev-parse", "main"]);
        assert_eq!(in_jj(&twins.by_jj), (vec![head], false), "{cancel:?}");
        assert_eq!(stands(&twins.by_jj), stands(&twins.by_git), "{cancel:?}");
    }
}

#[test]
fn a_stop_ended_by_git_leaves_no_conflicted_copy_in_sight() {
    type Stop = fn(&Twins) -> Integrated;
    let ends: [(Stop, &str); 3] = [
        (Twins::merge, "merge"),
        (Twins::replay, "rebase"),
        (Twins::copy, "cherry-pick"),
    ];
    for (stop, verb) in ends {
        for end in ["--continue", "--abort"] {
            let twins = two_texts();
            stop(&twins);
            for dir in [&twins.by_git, &twins.by_jj] {
                if end == "--continue" {
                    put(dir, "f", "both\n");
                    git(dir, &["add", "f"]);
                }
                git(dir, &[verb, end]);
            }
            drop(crate::jj::engine::Session::open(&twins.by_jj).unwrap());
            let head = git(&twins.by_jj, &["rev-parse", "HEAD"]);
            assert_eq!(in_jj(&twins.by_jj), (vec![head], false), "{verb} {end}");
            assert_eq!(stands(&twins.by_jj), stands(&twins.by_git), "{verb} {end}");
        }
    }
}

#[test]
fn a_stop_on_files_git_converts_goes_on_with_what_git_stores() {
    for (what, base, ours, theirs) in CONVERTED {
        for (verb, stop, goes_on) in STOPS {
            let twins = Twins::new(base, ours, theirs);
            stop(&twins);
            for dir in [&twins.by_git, &twins.by_jj] {
                converted(dir, "both");
                git(dir, &["add", "f", "g"]);
            }
            git(&twins.by_git, goes_on);
            let done = twins.resume().unwrap();
            assert!(
                matches!(done, Integrated::Done { .. }),
                "{what}, {verb}: {done:?}"
            );
            let held = |dir: &Path| git(dir, &["cat-file", "blob", "HEAD:g"]);
            assert_eq!(held(&twins.by_jj), "g both", "{what}, {verb}");
            assert_eq!(
                stands(&twins.by_jj),
                stands(&twins.by_git),
                "{what}, {verb}"
            );
        }
    }
}

#[test]
fn only_the_index_says_a_stop_is_resolved() {
    let twins = two_texts();
    twins.merge();
    put(&twins.by_jj, "f", "both\n");
    let still = twins.resume().unwrap();
    assert!(matches!(still, Integrated::Stopped { .. }), "{still:?}");

    let marked = "<<<<<<< a\nours\n=======\ntheirs\n>>>>>>> b\n";
    for dir in [&twins.by_git, &twins.by_jj] {
        put(dir, "f", marked);
        git(dir, &["add", "f"]);
    }
    git(&twins.by_git, &["commit", "-q", "-m", "m"]);
    let done = twins.resume().unwrap();
    assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
    assert_eq!(git(&twins.by_jj, &["show", "main:f"]), marked.trim_end());
    assert_eq!(stands(&twins.by_jj), stands(&twins.by_git));
}

#[test]
fn the_same_stop_is_made_again_within_a_second() {
    let twins = two_texts();
    let dir = &twins.by_jj;
    git(dir, &["switch", "-q", "topic"]);
    for _ in 0..5 {
        let stopped = twins.replay_in_jj(key());
        assert!(matches!(stopped, Integrated::Stopped { .. }));
        git(dir, &["rebase", "--abort"]);
    }
}

#[test]
fn git_cancels_a_stop_that_no_git_command_has_looked_at() {
    let twins = two_texts();
    twins.merge();
    let recorded = git(&twins.by_jj, &["ls-files", "--debug"]);
    let canceled = git_out(&twins.by_jj, &["merge", "--abort"]);
    let last = std::fs::symlink_metadata(twins.by_jj.join("last"));
    assert!(
        canceled.status.success(),
        "{}\n{recorded}\n{last:?}",
        String::from_utf8_lossy(&canceled.stderr)
    );
}

/// `jj new` at a stop, where `path` was brought to `resolved` first if it was,
/// as jj's own snapshot leaves the copy it stands on.
pub(super) fn jj_new(dir: &Path, path: &str, resolved: Option<&str>) {
    let name = jj_workspace(dir).workspace_name().to_owned();
    let tree = resolved.map(|text| {
        put(dir, path, text);
        let blob = git(dir, &["hash-object", "-w", path]);
        let entry = format!("100644,{blob},{path}");
        let index = dir.join(".git/scratch-index");
        let run = |args: &[&str]| {
            let out = crate::test_env::command("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_INDEX_FILE", &index)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        std::fs::copy(dir.join(".git/index"), &index).unwrap();
        run(&["update-index", "--add", "--cacheinfo", &entry]);
        run(&["write-tree"])
    });
    jj(dir, |repo| {
        let at = repo.view().get_wc_commit_id(&name).unwrap().clone();
        let mut copy = commit_at(repo, &at.hex());
        if let Some(tree) = tree {
            let id = jj_lib::backend::TreeId::try_from_hex(&tree).unwrap();
            let tree = jj_lib::merged_tree::MergedTree::resolved(repo.store().clone(), id);
            copy = repo
                .rewrite_commit(&copy)
                .block_on()
                .set_tree(tree)
                .write()
                .block_on()
                .unwrap();
        }
        let new = repo
            .new_commit(vec![copy.id().clone()], copy.tree())
            .write()
            .block_on()
            .unwrap();
        repo.edit(name.clone(), &new).block_on().unwrap();
    });
}

type Stops = fn(&Twins) -> Integrated;

const STOPS: [(&str, Stops, &[&str]); 3] = [
    ("merge", Twins::merge, &["merge", "--continue"]),
    ("replay", Twins::replay, &["rebase", "--continue"]),
    ("copy", Twins::copy, &["cherry-pick", "--continue"]),
];

#[test]
fn a_stop_jj_took_the_files_of_goes_on_with_the_commit_jj_made() {
    for (what, stop, goes_on) in STOPS {
        let twins = two_texts();
        stop(&twins);
        put(&twins.by_git, "f", "both\n");
        git(&twins.by_git, &["add", "f"]);
        git(&twins.by_git, goes_on);
        jj_new(&twins.by_jj, "f", Some("both\n"));
        for left in ["MERGE_HEAD", "rebase-merge", "CHERRY_PICK_HEAD"] {
            assert!(!twins.by_jj.join(".git").join(left).exists(), "{left}");
        }
        let checkout = twins.open();
        assert!(checkout.view().unwrap().stopped.is_some(), "{what}");
        let done = twins.resume().unwrap();
        assert!(matches!(done, Integrated::Done { .. }), "{what}: {done:?}");
        let log = |dir: &Path| git(dir, &["log", "--topo-order", "--format=%s %T %cs", "HEAD"]);
        let shape = |dir: &Path| git(dir, &["log", "--topo-order", "--format=%T", "HEAD"]);
        assert_eq!(
            shape(&twins.by_jj),
            shape(&twins.by_git),
            "{what}: {}",
            log(&twins.by_jj)
        );
        let on = |dir: &Path| git(dir, &["symbolic-ref", "HEAD"]);
        assert_eq!(on(&twins.by_jj), on(&twins.by_git), "{what}");
        assert_eq!(stands(&twins.by_jj), stands(&twins.by_git), "{what}");
        assert!(!in_jj(&twins.by_jj).1, "{what}");
    }
}

#[test]
fn a_stop_jj_left_in_conflict_refuses_to_go_on_naming_jj_squash() {
    for (what, stop, _) in STOPS {
        let twins = two_texts();
        stop(&twins);
        let branches = |dir: &Path| git(dir, &["for-each-ref", "refs/heads"]);
        let before = branches(&twins.by_jj);
        jj_new(&twins.by_jj, "f", None);
        let refused = twins.resume().unwrap_err().to_string();
        assert!(refused.contains("jj squash"), "{what}: {refused}");
        assert_eq!(branches(&twins.by_jj), before, "{what}");
    }
}

#[test]
fn no_verb_puts_a_commit_jj_holds_in_conflict_on_a_branch() {
    let twins = two_texts();
    let dir = &twins.by_jj;
    twins.merge();
    jj_new(&twins.by_jj, "f", None);
    let conflicted = id(dir, "HEAD");
    git(dir, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    git(dir, &["reset", "-q", "--hard"]);
    std::fs::remove_file(dir.join(".git/rwv-jj-integration")).unwrap();
    let before = id(dir, "main");

    let checkout = twins.open();
    let advance = BringTo::Advance {
        to: conflicted.clone(),
        warrant: MoveWarrant::FastForward,
    };
    let advanced = checkout
        .plan_bring(&checkout.view().unwrap(), advance)
        .and_then(|plan| checkout.bring(plan, None).map(drop));
    let merged = twins.integrate(Integration::Merge {
        with: conflicted.clone(),
        order: MergeOrder::HeadFirst,
        message: "m".to_owned(),
        notes: Vec::new(),
        derived: DerivedContentPolicy::vcs_default(),
        conclude: Conclude::ByVcs,
        key: key(),
    });
    for refused in [advanced, merged.map(drop)] {
        let said = refused.unwrap_err().to_string();
        let holds = format!("jj holds {} in conflict in f. ", conflicted.short());
        assert!(said.contains(&holds), "{said}");
        assert!(said.contains("which is checked out nowhere"), "{said}");
    }
    assert_eq!(id(dir, "main"), before);
}

#[test]
fn an_abort_puts_back_a_stop_jj_took_the_files_of() {
    for resolved in [None, Some("both\n")] {
        for (what, stop, _) in STOPS {
            let twins = two_texts();
            let dir = &twins.by_jj;
            if what == "replay" {
                git(dir, &["switch", "-q", "topic"]);
            }
            let branch = git(dir, &["symbolic-ref", "--short", "HEAD"]);
            let before = (id(dir, "HEAD"), stands(dir));
            let op = SavepointKey::Op(OpId::new_now());
            let checkout = twins.open();
            let seen = checkout.view().unwrap();
            let filing = SavepointFiling::Checkout {
                dir: dir.clone(),
                on: seen.on.clone(),
                standing: seen.standing.clone(),
            };
            checkout.store().file_savepoints(&op, &[filing]).unwrap();
            git(&twins.by_git, &["switch", "-q", "main"]);
            if what == "replay" {
                git(dir, &["switch", "-q", "main"]);
            }
            stop(&twins);
            jj_new(&twins.by_jj, "f", resolved);

            let checkout = twins.open();
            let seen = checkout.view().unwrap();
            let own_stop = seen.stopped.as_ref().and_then(|stop| stop.record.clone());
            assert!(own_stop.is_some(), "{what}");
            let target = RestoreTarget {
                what: RestoreWhat::Checkout {
                    checkout: checkout.clone(),
                    seen: Box::new(seen),
                    left: None,
                },
                key: op,
                wrote: Vec::new(),
                own_stop,
            };
            let store = checkout.store();
            let plan = store.plan_restore(vec![target]).unwrap();
            store.restore(plan, &RestoreConsent::default()).unwrap();
            assert_eq!(git(dir, &["symbolic-ref", "--short", "HEAD"]), branch);
            assert_eq!((id(dir, "HEAD"), stands(dir)), before, "{what}");
            drop(crate::jj::engine::Session::open(dir).unwrap());
            assert!(!in_jj(dir).1, "{what}");
            assert!(twins.open().view().unwrap().stopped.is_none(), "{what}");
        }
    }
}

#[test]
fn a_side_jj_would_drop_unseen_is_asked_for_once() {
    let twins = Twins::new(DELETED_BY_US.1, DELETED_BY_US.2, DELETED_BY_US.3);
    twins.merge();
    jj_new(&twins.by_jj, "f", Some("theirs\n"));
    let asked = twins.resume().unwrap();
    assert!(matches!(asked, Integrated::Stopped { .. }), "{asked:?}");
    git(&twins.by_jj, &["add", "f"]);
    let done = twins.resume().unwrap();
    assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
    assert_eq!(git(&twins.by_jj, &["show", "main:f"]), "theirs");
}

fn conflicts_twice() -> Twins {
    Twins::new(
        |d| {
            put(d, "f", "base\n");
            put(d, "last", "base\n");
        },
        |d| {
            put(d, "f", "ours\n");
            put(d, "last", "ours\n");
        },
        |d| put(d, "f", "theirs\n"),
    )
}

#[test]
fn a_replay_git_went_on_with_goes_on_from_where_jj_ended_it() {
    let twins = conflicts_twice();
    let key = key();
    let olds = ["topic~1", "topic"].map(|rev| id(&twins.by_jj, rev));
    twins.replay_with(key.clone());
    for dir in [&twins.by_git, &twins.by_jj] {
        put(dir, "f", "both\n");
        git(dir, &["add", "f"]);
        git_out(dir, &["rebase", "--continue"]);
        assert_eq!(git(dir, &["status", "--porcelain"]), "UU last");
        put(dir, "last", "both\n");
        git(dir, &["add", "last"]);
    }
    git(&twins.by_git, &["rebase", "--continue"]);
    drop(crate::jj::engine::Session::open(&twins.by_jj).unwrap());
    jj_new(&twins.by_jj, "last", Some("both\n"));
    assert!(!twins.by_jj.join(".git/rebase-merge").exists());
    let done = twins.resume().unwrap();
    assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
    let trees = |dir: &Path| git(dir, &["log", "--format=%s %T", "topic"]);
    assert_eq!(trees(&twins.by_jj), trees(&twins.by_git));
    let record = twins.open().store().record(&key).unwrap().unwrap();
    let Some(Outcome::Integrated { rewrites, .. }) = record.done else {
        panic!("{record:?}")
    };
    let news = ["topic~1", "topic"].map(|rev| Some(id(&twins.by_jj, rev)));
    assert_eq!(rewrites.map, Vec::from_iter(olds.into_iter().zip(news)));
    assert!(rewrites.complete);
}

#[test]
fn a_stop_git_finished_is_read_alike_by_a_verb_that_only_reads_which_writes_nothing() {
    for newer in [false, true] {
        for (what, stop, goes_on) in STOPS {
            let twins = two_texts();
            let dir = &twins.by_jj;
            stop(&twins);
            let stopped = twins.open().view().unwrap().stopped.unwrap();
            put(dir, "f", "both\n");
            git(dir, &["add", "f"]);
            git(dir, goes_on);
            if newer {
                let repo = jj_workspace(dir).load_at_head().block_on().unwrap();
                let field_14 = [14 << 3 | 2, 1, b'x'];
                written_by_another_jj(dir, repo.view().store_view(), &field_14, &[]);
            }
            let read = || {
                let store = crate::jj::JjVcs.open_store(dir).unwrap();
                store.record(stopped.record.as_ref().unwrap()).unwrap()
            };
            let before = unchanged::everything(dir);

            crate::engine::set_access(crate::engine::Access::Reads);
            let by_a_read = read();
            crate::engine::set_access(crate::engine::Access::Writes);

            unchanged::assert_unchanged(&before, dir, what);
            let done = by_a_read.as_ref().and_then(|record| record.done.as_ref());
            let Some(Outcome::Integrated { tip, .. }) = done else {
                panic!("{what}: {by_a_read:?}")
            };
            assert_eq!(*tip, id(dir, "HEAD"), "{what}");
            assert_eq!(by_a_read, read(), "{what}");
        }
    }
}

#[test]
fn a_commit_that_came_out_empty_at_its_stop_is_named() {
    for (what, stop, _) in &STOPS[1..] {
        let twins = two_texts();
        stop(&twins);
        let dir = &twins.by_jj;
        let stopped = twins.open().view().unwrap().stopped.unwrap().at.unwrap();
        git(dir, &["reset", "-q", "--hard"]);
        let private_dir = dir.join(".git");
        let checkout = twins.open();
        let seen = checkout.view().unwrap();
        let mut said = Vec::new();
        super::resume(
            super::At {
                common_dir: &private_dir,
                private_dir: &private_dir,
                dir,
            },
            &seen,
            &mut |line| said.push(line),
        )
        .unwrap();
        assert_eq!(said.len(), 1, "{what}: {said:?}");
        assert!(said[0].contains(&format!("git show {stopped}")), "{said:?}");
        assert!(said[0].contains("\"theirs\""), "{said:?}");
    }
}

#[test]
fn markers_left_in_a_file_a_filter_stores_are_read_from_the_disk() {
    let twins = two_texts();
    twins.merge();
    let dir = &twins.by_git;
    git(dir, &["config", "filter.lfs.clean", "echo pointer"]);
    put(dir, ".git/info/attributes", "f filter=lfs\n");
    put(dir, "f", "<<<<<<< a\nours\n=======\ntheirs\n>>>>>>> b\n");
    git(dir, &["add", "f"]);
    let seen = super::super::checkout::read(dir).unwrap();
    let f = seen.edits.iter().find(|e| e.path == "f").unwrap();
    assert_eq!(f.marker_lines, [1, 3, 5]);
}

#[test]
fn a_stop_reads_beside_an_attribute_rwv_does_not_apply() {
    let twins = two_texts();
    twins.merge();
    let dir = &twins.by_git;
    put(dir, "f", "<<<<<<< a\n");
    git(dir, &["add", "f"]);
    put(
        dir,
        ".git/info/attributes",
        "f working-tree-encoding=UTF-7\n",
    );
    let seen = super::super::checkout::read(dir).unwrap();
    let f = seen.edits.iter().find(|e| e.path == "f").unwrap();
    assert_eq!(f.marker_lines, [1]);
}

#[test]
fn a_replay_on_no_branch_that_jj_ended_has_no_outcome_until_every_commit_is_replayed() {
    let twins = conflicts_twice();
    let key = key();
    git(&twins.by_jj, &["switch", "-q", "--detach", "topic"]);
    twins.replay_in_jj(key.clone());
    jj_new(&twins.by_jj, "f", Some("both\n"));
    let recorded = || twins.open().store().record(&key).unwrap().unwrap().done;

    assert_eq!(recorded(), None);

    let again = twins.resume().unwrap();
    assert!(matches!(again, Integrated::Stopped { .. }), "{again:?}");
    put(&twins.by_jj, "last", "both\n");
    git(&twins.by_jj, &["add", "last"]);
    twins.resume().unwrap();
    let Some(Outcome::Integrated { rewrites, .. }) = recorded() else {
        panic!("no outcome once it is done")
    };
    let news = ["HEAD~1", "HEAD"].map(|rev| Some(id(&twins.by_jj, rev)));
    let made: Vec<_> = rewrites.map.into_iter().map(|(_, now)| now).collect();
    assert_eq!(made, news);
}
