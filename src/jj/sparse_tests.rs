use super::engine::Session;
use super::moved_elsewhere_tests::{
    git,
    jj_command::{commit_at, jj, jj_workspace},
};
use super::JjVcs;
use crate::alignment::Departure;
use crate::op_state::OpId;
use crate::vcs::{
    BringTo, Brought, CommitId, Conclude, DerivedContentPolicy, EditsOutcome, EditsPolicy,
    Integrated, Integration, MergeOrder, RecordKey, Vcs as _, VcsError,
};
use futures::StreamExt as _;
use jj_lib::backend::BackendResult;
use jj_lib::backend::MergedTreeValue;
use jj_lib::gitignore::GitIgnoreFile;
use jj_lib::matchers::{EverythingMatcher, NothingMatcher};
use jj_lib::merged_tree::MergedTree;
use jj_lib::repo::Repo as _;
use jj_lib::repo_path::RepoPathBuf;
use jj_lib::working_copy::SnapshotOptions;
use pollster::FutureExt as _;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn put(dir: &Path, path: &str, text: &str) {
    let at = dir.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, text).unwrap();
}

fn commit(dir: &Path, message: &str, files: &[(&str, &str)]) {
    for (path, text) in files {
        put(dir, path, text);
    }
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", message]);
}

const CONE: &[&str] = &["--cone", "--no-sparse-index", "dir"];
const COLLAPSED: &[&str] = &["--cone", "--sparse-index", "dir"];
const PATTERNS: &[&str] = &["--no-cone", "/*", "!/dir2/", "!/apart/"];

/// `main` checked out with the sparse set `rules` leave of it, `other` a
/// commit ahead of it inside the set and outside, and a copy of the checkout
/// for git to do the same to.
struct Sparse {
    _root: tempfile::TempDir,
    dir: PathBuf,
    twin: PathBuf,
}

impl Sparse {
    fn new(rules: &[&str]) -> Self {
        let root = crate::tempdir().unwrap();
        let top = std::fs::canonicalize(root.path()).unwrap();
        let dir = top.join("r");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        let base = ["a", "gone", "dir/c", "dir2/d", "dir2/e", "dir2/gone"];
        commit(&dir, "base", &base.map(|path| (path, "one\n")));
        git(&dir, &["switch", "-q", "-c", "other"]);
        git(&dir, &["rm", "-q", "gone", "dir2/gone"]);
        let changed = [
            "a", "dir/c", "dir2/d", "top", "dir/new", "dir2/new", "apart/x",
        ];
        commit(&dir, "other", &changed.map(|path| (path, "two\n")));
        git(&dir, &["switch", "-q", "main"]);
        git(&dir, &[&["sparse-checkout", "set"], rules].concat());
        assert!(!dir.join("dir2").exists(), "fixture: dir2 is left out");
        let twin = top.join("twin");
        git(&top, &["clone", "-q", "r", "twin"]);
        git(&twin, &["branch", "-q", "other", "origin/other"]);
        git(&twin, &[&["sparse-checkout", "set"], rules].concat());
        Self {
            _root: root,
            dir,
            twin,
        }
    }

    fn assert_as_git(&self, case: &str) {
        assert_eq!(face(&self.dir), face(&self.twin), "{case}");
        git(&self.dir, &["fsck", "--strict"]);
    }

    fn detach(&self, at: &str) {
        let checkout = JjVcs.open(&self.dir).unwrap();
        let to = BringTo::Detach {
            at: id(&self.dir, at),
            departure: Departure::granted(),
        };
        let plan = checkout.plan_bring(&checkout.view().unwrap(), to).unwrap();
        checkout.bring(plan, None).unwrap();
        git(&self.twin, &["checkout", "-q", "--detach", at]);
    }

    /// Bring the checkout to its branch once something else moved it to
    /// `other`.
    fn onto_moved_tip(&self, edits: EditsPolicy) -> Result<Brought, VcsError> {
        drop(Session::open(&self.dir).unwrap());
        let elsewhere = self.dir.with_file_name("elsewhere");
        let to = elsewhere.to_str().unwrap();
        let add = ["worktree", "add", "-q", "--no-checkout", "--detach", to];
        git(&self.dir, &add);
        git(&elsewhere, &["update-ref", "refs/heads/main", "other"]);
        let checkout = JjVcs.open(&self.dir).unwrap();
        let seen = checkout.view().unwrap();
        let plan = checkout.plan_bring(&seen, BringTo::BranchTip { edits })?;
        checkout.bring(plan, None)
    }

    fn assert_jj_sees_no_edit(&self, case: &str) {
        assert_eq!(changed_by_jj(&self.dir), Vec::<String>::new(), "{case}");
    }
}

fn id(dir: &Path, rev: &str) -> CommitId {
    CommitId::parse(&git(dir, &["rev-parse", rev])).unwrap()
}

/// What a git user sees: status, the index with its flags, and the files.
fn face(dir: &Path) -> [String; 3] {
    let mut files = Vec::new();
    let mut within = vec![dir.to_path_buf()];
    while let Some(at) = within.pop() {
        for entry in std::fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap();
            match path.is_dir() {
                true if name == ".git" || name == ".jj" => {}
                true => within.push(path),
                false => {
                    let text = std::fs::read_to_string(&path).unwrap();
                    files.push(format!(
                        "{} {text}",
                        path.strip_prefix(dir).unwrap().display()
                    ));
                }
            }
        }
    }
    files.sort();
    let staged = git(dir, &["ls-files", "-s", "-t"]);
    [git(dir, &["status", "--porcelain"]), staged, files.join("")]
}

/// The snapshot any `jj` command starts with, run in the checkout at `dir`:
/// the files as jj then holds them.
pub(super) fn jj_status(dir: &Path) -> MergedTree {
    let mut ws = jj_workspace(dir);
    let name = ws.workspace_name().to_owned();
    let mut repo = ws.load_at_head().block_on().unwrap();
    let at = repo.view().get_wc_commit_id(&name).unwrap().clone();
    let wc = repo.store().get_commit(&at).unwrap();
    let mut locked = ws.start_working_copy_mutation().block_on().unwrap();
    let options = SnapshotOptions {
        base_ignores: GitIgnoreFile::empty(),
        progress: None,
        start_tracking_matcher: &EverythingMatcher,
        force_tracking_matcher: &NothingMatcher,
        max_new_file_size: u64::MAX,
    };
    let (tree, _) = locked.locked_wc().snapshot(&options).block_on().unwrap();
    if tree.tree_ids_and_labels() != wc.tree().tree_ids_and_labels() {
        let mut tx = repo.start_transaction();
        let now = tx.repo_mut().rewrite_commit(&wc).block_on();
        let now = now.set_tree(tree.clone()).write().block_on().unwrap();
        let edits = tx.repo_mut().set_wc_commit(name, now.id().clone());
        edits.unwrap();
        tx.repo_mut().rebase_descendants().block_on().unwrap();
        repo = tx.commit("snapshot").block_on().unwrap();
    }
    locked.finish(repo.op_id().clone()).block_on().unwrap();
    tree
}

fn entries(tree: &MergedTree) -> BTreeMap<String, MergedTreeValue> {
    let of = |(path, value): (RepoPathBuf, BackendResult<MergedTreeValue>)| {
        (path.as_internal_file_string().to_owned(), value.unwrap())
    };
    tree.entries().map(of).collect().block_on()
}

/// The paths a `jj status` would name as changed since git's HEAD.
fn changed_by_jj(dir: &Path) -> Vec<String> {
    let files = entries(&jj_status(dir));
    let repo = jj_workspace(dir).load_at_head().block_on().unwrap();
    let head = commit_at(repo.as_ref(), &git(dir, &["rev-parse", "HEAD"]));
    let head = entries(&head.tree());
    let every: BTreeSet<&String> = files.keys().chain(head.keys()).collect();
    every
        .into_iter()
        .filter(|path| files.get(*path) != head.get(*path))
        .cloned()
        .collect()
}

fn key() -> RecordKey {
    RecordKey::Op {
        op: OpId::new_now(),
        n: 1,
    }
}

#[test]
fn a_jj_status_in_a_sparse_checkout_sees_no_file_deleted() {
    for rules in [CONE, COLLAPSED, PATTERNS] {
        let s = Sparse::new(rules);
        drop(Session::open(&s.dir).unwrap());
        s.assert_jj_sees_no_edit("opened");
        s.assert_as_git("opened");
    }
}

#[test]
fn a_move_in_a_sparse_checkout_leaves_what_git_leaves() {
    for rules in [CONE, COLLAPSED, PATTERNS] {
        let s = Sparse::new(rules);
        for at in ["other", "main"] {
            s.detach(at);
            let case = format!("{rules:?} to {at}");
            s.assert_as_git(&case);
            s.assert_jj_sees_no_edit(&case);
        }
    }
}

#[test]
fn a_git_commit_after_a_move_over_a_collapsed_index_holds_every_file_once() {
    let s = Sparse::new(COLLAPSED);
    s.detach("other");
    for dir in [&s.dir, &s.twin] {
        put(dir, "a", "three\n");
        git(dir, &["commit", "-q", "-am", "after"]);
    }
    s.assert_as_git("committed");
    let tree = |dir| git(dir, &["rev-parse", "HEAD^{tree}"]);
    assert_eq!(tree(&s.dir), tree(&s.twin));
}

#[test]
fn a_sparse_set_changed_since_jj_looked_is_taken_up() {
    let s = Sparse::new(CONE);
    drop(Session::open(&s.dir).unwrap());
    for dir in [&s.dir, &s.twin] {
        git(dir, &["sparse-checkout", "set", "dir2"]);
    }
    jj_status(&s.dir);
    drop(Session::open(&s.dir).unwrap());
    s.assert_as_git("another set");
    s.assert_jj_sees_no_edit("another set");
    for dir in [&s.dir, &s.twin] {
        put(dir, "dir2/e", "edited\n");
    }
    drop(Session::open(&s.dir).unwrap());
    assert_eq!(changed_by_jj(&s.dir), ["dir2/e"]);
    s.assert_as_git("edited");
}

#[test]
fn a_checkout_no_longer_sparse_is_read_whole_again() {
    let s = Sparse::new(CONE);
    drop(Session::open(&s.dir).unwrap());
    git(&s.dir, &["sparse-checkout", "disable"]);
    put(&s.dir, "dir2/d", "edited\n");
    drop(Session::open(&s.dir).unwrap());
    assert_eq!(changed_by_jj(&s.dir), ["dir2/d"]);
    assert_eq!(git(&s.dir, &["status", "--porcelain"]), " M dir2/d");
}

#[test]
fn an_edit_left_outside_a_narrowed_set_stays_on_disk() {
    let s = Sparse::new(CONE);
    drop(Session::open(&s.dir).unwrap());
    put(&s.dir, "dir/c", "edited\n");
    drop(Session::open(&s.dir).unwrap());
    git(&s.dir, &["sparse-checkout", "set", "dir2"]);
    drop(Session::open(&s.dir).unwrap());
    let text = std::fs::read_to_string(s.dir.join("dir/c")).unwrap();
    assert_eq!(text, "edited\n");
    assert_eq!(git(&s.dir, &["status", "--porcelain"]), " M dir/c");
}

/// jj writes the index anew without git's flags, as `jj new other` does.
#[test]
fn the_flags_a_jj_command_dropped_are_put_back() {
    for rules in [CONE, COLLAPSED] {
        let s = Sparse::new(rules);
        drop(Session::open(&s.dir).unwrap());
        let other = git(&s.dir, &["rev-parse", "other"]);
        jj(&s.dir, |repo| {
            let other = commit_at(repo, &other);
            let name = jj_lib::ref_name::WorkspaceName::DEFAULT.to_owned();
            repo.check_out(name, &other).block_on().unwrap();
        });
        let left = git(&s.dir, &["status", "--porcelain"]);
        assert!(left.contains("D dir2/d"), "fixture: the flags went: {left}");

        let seen = JjVcs.open(&s.dir).unwrap().view().unwrap();

        let outside = |path: &str| path.starts_with("dir2/") || path.starts_with("apart/");
        let edits: Vec<_> = seen.edits.iter().filter(|e| outside(&e.path)).collect();
        assert!(edits.is_empty(), "{edits:?}");
        for path in ["dir2/d", "dir2/new", "apart/x"] {
            let flagged = git(&s.dir, &["ls-files", "-t", path]);
            assert_eq!(flagged, format!("S {path}"));
        }
    }
}

#[test]
fn a_branch_moved_under_a_sparse_checkout_is_taken_up_as_git_would() {
    for (rules, policy) in [
        (CONE, EditsPolicy::Refuse),
        (COLLAPSED, EditsPolicy::Refuse),
        (CONE, EditsPolicy::SetAside),
        (COLLAPSED, EditsPolicy::Carry),
        (PATTERNS, EditsPolicy::Carry),
    ] {
        let s = Sparse::new(rules);
        let edited = policy != EditsPolicy::Refuse;
        if edited {
            put(&s.dir, "a", "mine\n");
        }
        let brought = s.onto_moved_tip(policy).unwrap();
        git(&s.twin, &["reset", "-q", "--hard", "other"]);
        if let EditsOutcome::Carried { carries, .. } = &brought.edits {
            assert_eq!(carries[0].conflicts[0].path, "a");
            git(&s.dir, &["checkout", "-q", "--theirs", "a"]);
            put(&s.dir, "a", "two\n");
            git(&s.dir, &["add", "a"]);
        }
        let case = format!("{rules:?} {policy:?}");
        s.assert_as_git(&case);
        drop(Session::open(&s.dir).unwrap());
        s.assert_jj_sees_no_edit(&case);
    }
}

#[test]
fn a_conflict_outside_the_sparse_set_stands_in_a_file() {
    let s = Sparse::new(CONE);
    for dir in [&s.dir, &s.twin] {
        git(dir, &["sparse-checkout", "disable"]);
        commit(dir, "clashes", &[("dir2/d", "three\n")]);
        git(dir, &["sparse-checkout", "set", "--cone", "dir"]);
    }
    let checkout = JjVcs.open(&s.dir).unwrap();
    let stopped = checkout
        .integrate(
            &checkout.view().unwrap(),
            Integration::Merge {
                with: id(&s.dir, "other"),
                order: MergeOrder::HeadFirst,
                message: "merge".to_owned(),
                notes: Vec::new(),
                derived: DerivedContentPolicy::keep_target_side(),
                conclude: Conclude::ByVcs,
                key: key(),
            },
        )
        .unwrap();
    assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
    let text = std::fs::read_to_string(s.dir.join("dir2/d")).unwrap();
    assert!(text.contains("two\n") && text.contains("three\n"), "{text}");
    for path in ["dir2/new", "dir2/e", "apart/x"] {
        assert!(!s.dir.join(path).exists(), "{path}");
        let flagged = git(&s.dir, &["ls-files", "-t", path]);
        assert_eq!(flagged, format!("S {path}"));
    }

    put(&s.dir, "dir2/d", "both\n");
    git(&s.dir, &["add", "--sparse", "dir2/d"]);
    let checkout = JjVcs.open(&s.dir).unwrap();
    checkout.resume(&checkout.view().unwrap()).unwrap();
    assert_eq!(git(&s.dir, &["show", "HEAD:dir2/d"]), "both");
    assert_eq!(git(&s.dir, &["show", "HEAD:dir2/e"]), "one");
    assert_eq!(git(&s.dir, &["status", "--porcelain"]), "");
    s.assert_jj_sees_no_edit("resolved");
}
