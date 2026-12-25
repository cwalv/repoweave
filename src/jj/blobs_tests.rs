use super::JjVcs;
use crate::alignment::Departure;
use crate::git::git_command_in_test;
use crate::op_state::OpId;
use crate::vcs::{
    Birth, BringTo, CheckoutFiles, CommitId, CommitWhat, Conclude, DerivedContentPolicy,
    FoundBranch, Integrated, Integration, MergeOrder, Merged, RecordKey, Vcs as _, VcsError,
};
use std::path::{Path, PathBuf};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_command_in_test()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
}

fn id(dir: &Path, rev: &str) -> CommitId {
    CommitId::parse(&git(dir, &["rev-parse", rev])).unwrap()
}

fn commit(dir: &Path, message: &str, files: &[(&str, &str)]) {
    for (path, text) in files {
        let at = dir.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    }
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", message]);
}

/// `main` and `other` a commit each from their base: both changed `both`,
/// `other` alone `d/b`, `new/n` and `gone`, and none of them `kept`. `apart`
/// changes a file of its own.
struct Upstream {
    root: tempfile::TempDir,
    dir: PathBuf,
}

const BOTH: &str = "1\n2\n3\n4\n5\n6\n7\n8\n9\n";

impl Upstream {
    fn new() -> Self {
        let root = crate::tempdir().unwrap();
        let dir = root.path().join("up");
        std::fs::create_dir(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        crate::git::LineEndings::Verbatim.pin(&dir);
        git(&dir, &["config", "uploadpack.allowFilter", "true"]);
        let base = [
            ("both", BOTH),
            ("d/b", "one\n"),
            ("gone", "gone\n"),
            ("kept", "kept\n"),
        ];
        commit(&dir, "base", &base);
        git(&dir, &["branch", "apart"]);
        git(&dir, &["switch", "-qc", "other"]);
        std::fs::remove_file(dir.join("gone")).unwrap();
        let theirs = BOTH.replace('9', "nine");
        let files = [("both", &*theirs), ("d/b", "two\n"), ("new/n", "new\n")];
        commit(&dir, "other", &files);
        git(&dir, &["switch", "-q", "apart"]);
        commit(&dir, "apart", &[("elsewhere", "apart\n")]);
        git(&dir, &["switch", "-q", "main"]);
        commit(&dir, "main", &[("both", &BOTH.replace('1', "one"))]);
        Self { root, dir }
    }

    fn partial_clone(&self, how: &[&str]) -> PathBuf {
        let at = self.root.path().join("partial");
        let url = format!("file://{}", self.dir.display());
        let clone = [
            "clone",
            "-q",
            "--filter=blob:none",
            &url,
            at.to_str().unwrap(),
        ];
        let pinned = &crate::git::LineEndings::VERBATIM_CLONE[..];
        git(self.root.path(), &[&clone[..], pinned, how].concat());
        at
    }

    /// Take the content `other` has of `path` out of the store.
    fn lose(&self, path: &str) -> String {
        let blob = git(&self.dir, &["rev-parse", &format!("other:{path}")]);
        let (first, rest) = blob.split_at(2);
        std::fs::remove_file(self.dir.join(".git/objects").join(first).join(rest)).unwrap();
        blob
    }
}

fn lacks(dir: &Path, branch: &str) -> Vec<String> {
    let listed = git(dir, &["rev-list", "--objects", "--missing=print", branch]);
    let missing = listed.lines().filter(|line| line.starts_with('?'));
    missing.map(str::to_owned).collect()
}

fn packs(dir: &Path) -> usize {
    let packs = std::fs::read_dir(dir.join(".git/objects/pack")).unwrap();
    packs
        .filter(|pack| {
            let name = pack.as_ref().unwrap().file_name();
            name.to_string_lossy().ends_with(".pack")
        })
        .count()
}

fn face(dir: &Path) -> [String; 4] {
    [
        std::fs::read_to_string(dir.join(".git/HEAD")).unwrap(),
        git(dir, &["for-each-ref"]),
        git(dir, &["status", "--porcelain"]),
        git(dir, &["worktree", "list"]),
    ]
}

fn switch(dir: &Path, to: &CommitId) -> Result<(), VcsError> {
    let checkout = JjVcs.open(dir)?;
    let to = BringTo::Switch {
        branch: FoundBranch::named(dir.join(".git"), "taken", to.clone().into()),
        departure: Departure::granted(),
    };
    let plan = checkout.plan_bring(&checkout.view()?, to)?;
    checkout.bring(plan, None).map(drop)
}

fn ways(dir: &Path, other: &CommitId) -> Vec<(&'static str, Integration)> {
    let key = || RecordKey::Op {
        op: OpId::new_now(),
        n: 1,
    };
    let derived = DerivedContentPolicy::keep_target_side;
    vec![
        (
            "merge",
            Integration::Merge {
                with: other.clone(),
                order: MergeOrder::HeadFirst,
                message: "merged".to_owned(),
                notes: Vec::new(),
                derived: derived(),
                conclude: Conclude::ByVcs,
                key: key(),
            },
        ),
        (
            "replay",
            Integration::Replay {
                onto: other.clone(),
                from: id(dir, "main~1"),
                derived: derived(),
                key: key(),
            },
        ),
        (
            "copy",
            Integration::Copy {
                commits: vec![other.clone()],
                mainline: None,
                conclude: Conclude::ByVcs,
                key: key(),
            },
        ),
    ]
}

fn integrate(dir: &Path, how: Integration) -> Result<Integrated, VcsError> {
    let checkout = JjVcs.open(dir)?;
    checkout.integrate(&checkout.view()?, how)
}

fn make_a_checkout(dir: &Path, at: &CommitId) -> Result<PathBuf, VcsError> {
    let made = dir.with_file_name("made");
    let store = JjVcs.open_store(dir)?;
    let on = at.clone().into();
    store.linked().unwrap().create_checkout(
        &made,
        Birth::Detached(&on),
        CheckoutFiles::Written,
        None,
    )?;
    Ok(made)
}

#[test]
fn a_partial_clone_fetches_what_a_switch_writes_in_one_fetch_and_nothing_else() {
    let up = Upstream::new();
    let dir = up.partial_clone(&[]);
    let (other, before) = (id(&dir, "origin/other"), packs(&dir));
    assert_eq!(lacks(&dir, "origin/other~1..origin/other").len(), 3);

    switch(&dir, &other).unwrap();

    assert_eq!(git(&dir, &["symbolic-ref", "HEAD"]), "refs/heads/taken");
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    let text = |path: &str| std::fs::read_to_string(dir.join(path)).unwrap();
    assert_eq!(
        (text("d/b"), text("new/n")),
        ("two\n".into(), "new\n".into())
    );
    assert!(!dir.join("gone").exists());
    assert_eq!(packs(&dir), before + 1);
    assert_eq!(lacks(&dir, "origin/apart~1..origin/apart").len(), 1);
}

#[test]
fn a_partial_clone_integrates_work_whose_content_it_lacks() {
    for n in 0..3 {
        let up = Upstream::new();
        let dir = up.partial_clone(&[]);
        let (name, how) = ways(&dir, &id(&dir, "origin/other")).remove(n);

        let done = integrate(&dir, how).unwrap();

        assert!(matches!(done, Integrated::Done { .. }), "{name}: {done:?}");
        assert_eq!(git(&dir, &["status", "--porcelain"]), "", "{name}");
        let both = std::fs::read_to_string(dir.join("both")).unwrap();
        let merged = BOTH.replace('1', "one").replace('9', "nine");
        assert_eq!(both, merged, "{name}");
        assert_eq!(lacks(&dir, "origin/apart~1..origin/apart").len(), 1);
    }
}

#[test]
fn a_checkout_is_made_in_a_partial_clone_of_a_commit_whose_content_it_lacks() {
    let up = Upstream::new();
    let dir = up.partial_clone(&[]);
    let made = make_a_checkout(&dir, &id(&dir, "origin/other")).unwrap();
    assert_eq!(git(&made, &["status", "--porcelain"]), "");
    assert_eq!(std::fs::read_to_string(made.join("d/b")).unwrap(), "two\n");
}

#[test]
fn what_a_sparse_set_leaves_out_is_not_fetched() {
    let up = Upstream::new();
    let dir = up.partial_clone(&["--sparse"]);

    switch(&dir, &id(&dir, "origin/other")).unwrap();

    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    assert!(!dir.join("d/b").exists());
    assert_eq!(lacks(&dir, "origin/other~1..origin/other").len(), 2);
}

#[test]
fn a_partial_clone_that_reaches_no_remote_refuses_with_nothing_moved() {
    let up = Upstream::new();
    let dir = up.partial_clone(&[]);
    let other = id(&dir, "origin/other");
    let gone = up.dir.with_file_name("moved-away");
    std::fs::rename(&up.dir, &gone).unwrap();
    let before = face(&dir);

    let e = format!("{:#}", switch(&dir, &other).unwrap_err());

    assert!(e.contains("fetch both, d/b, new/n from origin"), "{e}");
    assert_eq!(face(&dir), before);
    assert!(!dir.join(".jj").exists(), "a .jj is left behind");
}

#[test]
fn a_store_that_lost_what_a_step_reads_is_refused_by_path_with_nothing_moved() {
    let up = Upstream::new();
    let (dir, other) = (up.dir.as_path(), id(&up.dir, "other"));
    let kept = git(dir, &["cat-file", "blob", "other:d/b"]);
    let blob = up.lose("d/b");
    let before = face(dir);
    let mut refused = vec![("switch", switch(dir, &other))];
    for (name, how) in ways(dir, &other) {
        refused.push((name, integrate(dir, how).map(drop)));
    }
    refused.push(("make a checkout", make_a_checkout(dir, &other).map(drop)));

    for (name, refused) in refused {
        let e = format!("{:#}", refused.expect_err(name));
        assert!(e.contains("read d/b: "), "{name}: {e}");
        assert!(e.contains("git fetch --refetch"), "{name}: {e}");
    }
    assert_eq!(face(dir), before);
    assert!(!dir.with_file_name("made").exists());
    assert!(!dir.join(".jj").exists(), "a .jj is left behind");

    let again = dir.with_file_name("again");
    std::fs::write(&again, format!("{kept}\n")).unwrap();
    let stored = git(dir, &["hash-object", "-w", again.to_str().unwrap()]);
    assert_eq!(stored, blob);
    switch(dir, &other).unwrap();
}

fn merge_into_no_checkout(
    dir: &Path,
    main: &CommitId,
    other: &CommitId,
) -> Result<Merged, VcsError> {
    let store = JjVcs.open_store(dir)?;
    let derived = DerivedContentPolicy::keep_target_side();
    store.history().merge(main, other, &derived)
}

#[test]
fn a_merge_written_into_no_checkout_is_refused_for_lost_content_both_sides_changed() {
    let up = Upstream::new();
    let (main, other) = (id(&up.dir, "main"), id(&up.dir, "other"));
    up.lose("both");
    let e = merge_into_no_checkout(&up.dir, &main, &other).unwrap_err();
    assert!(format!("{e:#}").contains("read both: "), "{e:#}");
}

#[test]
fn a_merge_written_into_no_checkout_fetches_only_what_both_sides_changed() {
    let up = Upstream::new();
    let dir = up.partial_clone(&["--sparse"]);
    let (main, other) = (id(&dir, "main"), id(&dir, "origin/other"));

    let merged = merge_into_no_checkout(&dir, &main, &other).unwrap();

    assert!(merged.conflicts.is_empty(), "{:?}", merged.conflicts);
    let held = git(
        &dir,
        &["ls-tree", "-r", "--name-only", merged.tree.as_str()],
    );
    assert_eq!(held, "both\nd/b\nkept\nnew/n");
    assert_eq!(lacks(&dir, "origin/other~1..origin/other").len(), 2);
}

#[test]
fn a_sparse_partial_clone_commits_and_stops_on_a_conflict_without_the_files_it_leaves_out() {
    let up = Upstream::new();
    let dir = up.partial_clone(&["--sparse"]);
    std::fs::write(dir.join("both"), BOTH.replace('9', "neuf")).unwrap();
    git(&dir, &["add", "both"]);
    let checkout = JjVcs.open(&dir).unwrap();
    let seen = checkout.view().unwrap();
    let both = CommitWhat::Paths(vec!["both".to_owned()]);
    checkout.commit(&seen, both, "mine", &[], None).unwrap();

    let (_, merge) = ways(&dir, &id(&dir, "origin/other")).remove(0);
    let stopped = integrate(&dir, merge).unwrap();

    assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
    let unmerged = git(&dir, &["diff", "--name-only", "--diff-filter=U"]);
    assert_eq!(unmerged, "both");
    assert_eq!(lacks(&dir, "origin/other~1..origin/other").len(), 2);
}

#[test]
fn lost_content_a_step_does_not_read_does_not_stop_it() {
    let up = Upstream::new();
    up.lose("kept");
    switch(&up.dir, &id(&up.dir, "other")).unwrap();
    assert_eq!(
        std::fs::read_to_string(up.dir.join("d/b")).unwrap(),
        "two\n"
    );
}
