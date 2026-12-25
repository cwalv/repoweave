use super::engine::Session;
use super::moved_elsewhere_tests::{
    git,
    jj_command::{commit_at, jj, jj_workspace},
};
use super::write_tests::{everything, killed_at, meanwhile, part, STEPS};
use super::JjVcs;
use crate::alignment::Departure;
use crate::op_state::{OpId, SavepointKey};
use crate::vcs::{
    BringTo, Brought, CommitId, Conclude, DerivedContentPolicy, EditsOutcome, EditsPolicy,
    Integrated, Integration, MergeOrder, On, RecordKey, RestoreConsent, RestoreTarget, RestoreWhat,
    SavepointFiling, Vcs as _, VcsError,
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
        let top = crate::path_spelling::resolve(root.path()).unwrap();
        let dir = top.join("r");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        crate::git::LineEndings::Verbatim.pin(&dir);
        let base = [
            "a",
            "gone",
            "dir/c",
            "dir/same",
            "dir2/d",
            "dir2/e",
            "dir2/gone",
        ];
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
        let clone = &["clone", "-q", "r", "twin"][..];
        git(
            &top,
            &[clone, &crate::git::LineEndings::VERBATIM_CLONE].concat(),
        );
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
pub(super) fn face(dir: &Path) -> [String; 3] {
    let mut files = Vec::new();
    let mut within = vec![dir.to_path_buf()];
    while let Some(at) = within.pop() {
        for entry in std::fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap();
            match path.is_dir() {
                _ if name == ".git" || name == ".jj" => {}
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
pub(super) fn changed_by_jj(dir: &Path) -> Vec<String> {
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

fn merge(with: CommitId, key: RecordKey) -> Integration {
    Integration::Merge {
        with,
        order: MergeOrder::HeadFirst,
        message: "merge".to_owned(),
        notes: Vec::new(),
        derived: DerivedContentPolicy::keep_target_side(),
        conclude: Conclude::ByVcs,
        key,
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

/// `main` left for `other` by a jj command, which writes the index anew
/// without git's flags, as `jj new other` does.
fn without_flags(rules: &[&str]) -> Sparse {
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
    s
}

fn assert_no_edit_left_out(s: &Sparse) {
    let seen = JjVcs.open(&s.dir).unwrap().view().unwrap();
    let outside = |path: &str| path.starts_with("dir2/") || path.starts_with("apart/");
    let edits: Vec<_> = seen.edits.iter().filter(|e| outside(&e.path)).collect();
    assert!(edits.is_empty(), "{edits:?}");
}

#[test]
fn a_verb_that_only_reads_sees_no_file_deleted_and_leaves_the_index_without_flags() {
    for rules in [CONE, COLLAPSED, PATTERNS] {
        crate::engine::set_access(crate::engine::Access::Writes);
        let s = without_flags(rules);
        crate::engine::set_access(crate::engine::Access::Reads);
        let index = std::fs::read(s.dir.join(".git/index")).unwrap();

        assert_no_edit_left_out(&s);

        assert!(index == std::fs::read(s.dir.join(".git/index")).unwrap());
    }
}

#[test]
fn the_flags_a_jj_command_dropped_are_put_back() {
    for rules in [CONE, COLLAPSED] {
        let s = without_flags(rules);

        assert_no_edit_left_out(&s);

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
        .integrate(&checkout.view().unwrap(), merge(id(&s.dir, "other"), key()))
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

#[test]
fn a_checkout_made_beside_a_sparse_one_gets_the_files_git_would_give_it() {
    for rules in [CONE, COLLAPSED, PATTERNS] {
        let s = Sparse::new(rules);
        let [new, git_new] = ["new", "git-new"].map(|name| s.dir.with_file_name(name));
        let add = ["worktree", "add", "-q", "--detach"];
        let bare = [&add[..], &["--no-checkout", new.to_str().unwrap(), "other"]].concat();
        git(&s.dir, &bare);
        let whole = [&add[..], &[git_new.to_str().unwrap(), "other"]].concat();
        git(&s.twin, &whole);
        let at = id(&s.dir, "other");
        Session::born(&new, &On::Detached { at }, None).unwrap();
        assert_eq!(face(&new), face(&git_new), "{rules:?}");
        assert_eq!(changed_by_jj(&new), Vec::<String>::new(), "{rules:?}");
    }
}

/// jj, which converts nothing, would store anew each file it has to read.
#[test]
fn a_users_jj_reads_no_converted_file_again_after_the_set_changed() {
    let s = Sparse::new(CONE);
    for dir in [&s.dir, &s.twin] {
        git(dir, &["config", "core.autocrlf", "true"]);
        for path in ["a", "gone", "dir/c", "dir/same"] {
            std::fs::remove_file(dir.join(path)).unwrap();
        }
        git(dir, &["checkout", "-q", "--", "a", "gone", "dir"]);
        assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"one\r\n");
    }
    for at in ["other", "main"] {
        s.detach(at);
        s.assert_as_git(at);
        s.assert_jj_sees_no_edit(at);
    }
}

#[test]
fn a_carry_goes_past_a_file_that_stands_where_the_set_leaves_a_directory_out() {
    let s = Sparse::new(CONE);
    for dir in [&s.dir, &s.twin] {
        put(dir, "apart", "mine\n");
    }
    put(&s.dir, "dir/mine", "mine\n");
    git(&s.dir, &["add", "dir/mine"]);
    s.onto_moved_tip(EditsPolicy::Carry).unwrap();
    git(&s.twin, &["reset", "-q", "--hard", "other"]);
    put(&s.twin, "dir/mine", "mine\n");
    git(&s.twin, &["add", "dir/mine"]);
    s.assert_as_git("carried");
}

#[test]
fn a_merge_given_up_leaves_a_sparse_checkout_as_it_was() {
    let s = Sparse::new(CONE);
    git(&s.dir, &["sparse-checkout", "disable"]);
    commit(&s.dir, "clashes", &[("dir2/d", "three\n")]);
    git(&s.dir, &["sparse-checkout", "set", "--cone", "dir"]);
    let before = face(&s.dir);
    let checkout = JjVcs.open(&s.dir).unwrap();
    let seen = checkout.view().unwrap();
    let op = OpId::new_now();
    let saved: SavepointKey = op.to_string().parse().unwrap();
    let filing = SavepointFiling::Checkout {
        dir: s.dir.clone(),
        on: seen.on.clone(),
        standing: seen.standing.clone(),
    };
    checkout.store().file_savepoints(&saved, &[filing]).unwrap();
    let own = RecordKey::Op { op, n: 1 };
    let how = merge(id(&s.dir, "other"), own.clone());
    let stopped = checkout.integrate(&seen, how).unwrap();
    assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");

    let checkout = JjVcs.open(&s.dir).unwrap();
    let target = RestoreTarget {
        what: RestoreWhat::Checkout {
            seen: Box::new(checkout.view().unwrap()),
            checkout: checkout.clone(),
            left: None,
        },
        key: saved,
        wrote: Vec::new(),
        own_stop: Some(own),
    };
    let plan = checkout.store().plan_restore(vec![target]).unwrap();
    let consent = RestoreConsent::default();
    checkout.store().restore(plan, &consent).unwrap();
    assert_eq!(face(&s.dir), before);
}

/// The paths jj's record of the checkout says it holds files for.
fn held_by_jj(dir: &Path) -> Vec<RepoPathBuf> {
    let ws = jj_workspace(dir);
    ws.working_copy().sparse_patterns().unwrap().to_vec()
}

/// `dir2` left out, and a commit on `main` whose merge with `other` conflicts
/// there: the checkout comes to hold a file for the conflict.
fn clashing_outside() -> Sparse {
    let s = Sparse::new(CONE);
    git(&s.dir, &["sparse-checkout", "disable"]);
    commit(&s.dir, "clashes", &[("dir2/d", "three\n")]);
    git(&s.dir, &["sparse-checkout", "set", "--cone", "dir"]);
    drop(Session::open(&s.dir).unwrap());
    s
}

fn merge_other(dir: &Path) -> Result<Integrated, VcsError> {
    let checkout = JjVcs.open(dir).unwrap();
    checkout.integrate(&checkout.view().unwrap(), merge(id(dir, "other"), key()))
}

#[test]
fn a_write_killed_at_any_step_leaves_jj_the_file_set_that_goes_with_the_files() {
    if let Some(part) = part() {
        let _ = merge_other(Path::new(part.as_str().unwrap()));
        return;
    }
    let test = "a_write_killed_at_any_step_leaves_jj_the_file_set_that_goes_with_the_files";
    let test = format!("jj::sparse_tests::{test}");
    for (step, finished) in STEPS {
        let s = clashing_outside();
        let (before, held) = (face(&s.dir), held_by_jj(&s.dir));
        killed_at(step, &test, &serde_json::json!(s.dir));
        assert_eq!(held_by_jj(&s.dir), held, "killed at {step}");

        let view = JjVcs.open(&s.dir).unwrap().view().unwrap();
        assert_eq!(view.stopped.is_some(), finished, "{step}");
        assert_eq!(s.dir.join("dir2/d").exists(), finished, "{step}");
        assert_eq!(held_by_jj(&s.dir) != held, finished, "{step}");
        assert!(!s.dir.join("dir2/e").exists(), "{step}");
        if !finished {
            assert_eq!(face(&s.dir), before, "{step}");
            s.assert_jj_sees_no_edit(step);
        }
    }
}

#[test]
fn a_write_that_fails_at_any_step_leaves_jj_the_file_set_it_had() {
    for (step, _) in STEPS
        .into_iter()
        .filter(|(step, _)| *step != "store-published")
    {
        let s = clashing_outside();
        let (before, held) = (face(&s.dir), held_by_jj(&s.dir));
        meanwhile(step, || Err(super::failed("write", "a test fails it")));
        merge_other(&s.dir).unwrap_err();
        assert_eq!(face(&s.dir), before, "{step}");
        assert_eq!(held_by_jj(&s.dir), held, "{step}");
        assert!(!s.dir.join("dir2/d").exists(), "{step}");
        s.assert_jj_sees_no_edit(step);
    }
}

/// Every file of the checkout and what git and rwv keep of it, less the
/// objects, which nothing names, and jj's pins of its own.
fn all_but_objects(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = everything(dir);
    let own = [".git/objects", ".git/refs/jj/keep", ".jj"].map(|within| dir.join(within));
    #[expect(
        clippy::disallowed_methods,
        reason = "every path here is a join onto `dir`, so the prefix is lexical by construction"
    )]
    found.retain(|path, _| !own.iter().any(|within| path.starts_with(within)));
    found
}

#[test]
fn a_filter_that_fails_leaves_refs_index_files_records_and_file_set_as_they_were() {
    refuses_whole("dir/c");
}

#[test]
fn a_filter_that_fails_on_a_conflict_leaves_all_as_it_was() {
    refuses_whole("dir2/d");
}

/// A merge whose filter fails on `path`, and that is made once it does not.
fn refuses_whole(path: &str) {
    let s = clashing_outside();
    let declared = format!("{path} filter=odd\n");
    std::fs::write(s.dir.join(".git/info/attributes"), declared).unwrap();
    for (key, value) in [
        ("filter.odd.smudge", "exit 1"),
        ("filter.odd.clean", "cat"),
        ("filter.odd.required", "true"),
    ] {
        git(&s.dir, &["config", key, value]);
    }
    drop(Session::open(&s.dir).unwrap());
    let (before, held) = (all_but_objects(&s.dir), held_by_jj(&s.dir));

    let said = format!("{:#}", merge_other(&s.dir).unwrap_err());

    assert!(said.contains(path), "{said}");
    let after = all_but_objects(&s.dir);
    let changed: Vec<_> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .collect();
    assert!(changed.is_empty(), "{changed:?}");
    assert_eq!(held_by_jj(&s.dir), held);
    assert!(!s.dir.join(".jj/rwv-converted").exists());

    git(&s.dir, &["config", "filter.odd.smudge", "cat"]);
    let stopped = merge_other(&s.dir).unwrap();
    assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
}
