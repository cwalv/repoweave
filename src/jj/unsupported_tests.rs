use super::engine::Session;
use super::JjVcs;
use crate::git::git_command_in_test;
use crate::vcs::{
    BringTo, CommitId, Conclude, DerivedContentPolicy, EditsPolicy, Integration, MergeOrder,
    RecordKey, Vcs as _, VcsError,
};
use std::path::{Path, PathBuf};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_command_in_test()
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_DATE", "@1700000000 +0000")
        .env("GIT_COMMITTER_DATE", "@1700000000 +0000")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim_end().to_owned()
}

fn repo(args: &[&str]) -> (tempfile::TempDir, PathBuf) {
    let root = crate::tempdir().unwrap();
    let dir = root.path().join("repo");
    std::fs::create_dir(&dir).unwrap();
    git(&dir, &[&["init", "-q", "-b", "main"], args].concat());
    std::fs::write(dir.join("a"), "a\n").unwrap();
    git(&dir, &["add", "a"]);
    git(&dir, &["commit", "-qm", "base"]);
    (root, dir)
}

#[cfg(unix)]
fn not_utf8_name() -> std::ffi::OsString {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(b"caf\xe9".to_vec())
}

#[cfg(unix)]
fn stage_not_utf8_name(dir: &Path, index: Option<&Path>) {
    let blob = git(dir, &["hash-object", "-w", "--stdin"]);
    let mut command = git_command_in_test();
    command.current_dir(dir).args(["update-index", "--add"]);
    command.arg("--cacheinfo");
    let mut spec = std::ffi::OsString::from(format!("100644,{blob},"));
    spec.push(not_utf8_name());
    command.arg(spec);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn refused_at_open(dir: &Path, says: &str) {
    for opened in [JjVcs.open(dir).map(|_| ()), Session::open(dir).map(|_| ())] {
        let message = match opened {
            Err(e) => format!("{e:#}"),
            Ok(()) => panic!("opened a repository that says: {says}"),
        };
        assert!(message.contains(says), "{message}");
        assert!(message.contains("the git engine handles it"), "{message}");
    }
    assert!(!dir.join(".jj").exists(), "a .jj is left behind");
}

#[test]
fn an_extension_git_does_not_know_is_refused_and_one_it_knows_is_not() {
    let (_root, dir) = repo(&[]);
    git(&dir, &["config", "core.repositoryformatversion", "1"]);
    git(&dir, &["config", "extensions.worktreeConfig", "true"]);
    JjVcs.open(&dir).unwrap();
    git(&dir, &["config", "extensions.zorkmid", "true"]);
    refused_at_open(&dir, "extensions.zorkmid");
}

#[test]
fn a_worktree_named_elsewhere_is_refused() {
    let (root, dir) = repo(&[]);
    let elsewhere = root.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    git(
        &dir,
        &["config", "core.worktree", elsewhere.to_str().unwrap()],
    );
    refused_at_open(&dir, "core.worktree");
}

#[test]
fn a_graft_file_is_refused() {
    let (_root, dir) = repo(&[]);
    let head = git(&dir, &["rev-parse", "HEAD"]);
    std::fs::create_dir_all(dir.join(".git/info")).unwrap();
    std::fs::write(dir.join(".git/info/grafts"), format!("{head}\n")).unwrap();
    refused_at_open(&dir, "info/grafts");
}

#[test]
fn a_partial_clone_without_trees_is_refused() {
    let (_root, dir) = repo(&[]);
    git(
        &dir,
        &["config", "remote.origin.url", "https://example.invalid/x"],
    );
    git(
        &dir,
        &["config", "remote.origin.partialclonefilter", "blob:none"],
    );
    JjVcs.open(&dir).unwrap();
    git(
        &dir,
        &["config", "remote.origin.partialclonefilter", "tree:0"],
    );
    refused_at_open(&dir, "tree:0");
}

#[test]
fn a_reftable_repository_is_refused_and_leaves_no_jj_behind() {
    let probe = crate::tempdir().unwrap();
    let out = git_command_in_test()
        .args(["init", "-q", "--ref-format=reftable"])
        .current_dir(probe.path())
        .output()
        .unwrap();
    if !out.status.success() {
        crate::report_skip("git before 2.45 creates no reftable repository");
        return;
    }
    let (_root, dir) = repo(&["--ref-format=reftable"]);
    refused_at_open(&dir, "reftable");
}

#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_in_the_index_is_refused_with_nothing_written() {
    let (_root, dir) = repo(&[]);
    stage_not_utf8_name(&dir, None);
    let before = git(&dir, &["ls-files", "--stage"]);
    let message = JjVcs.open(&dir).map(|_| ()).unwrap_err();
    assert!(
        format!("{message:#}").contains(r#""caf\xe9""#),
        "{message:#}"
    );
    refused_at_open_with_staged(&dir);
    assert_eq!(git(&dir, &["ls-files", "--stage"]), before);
}

#[cfg(unix)]
fn refused_at_open_with_staged(dir: &Path) {
    assert!(matches!(Session::open(dir), Err(VcsError::Open { .. })));
    assert!(!dir.join(".jj").exists(), "a .jj is left behind");
}

#[cfg(unix)]
fn a_branch_holding_the_name(dir: &Path) -> CommitId {
    let index = dir.join(".git").join("rwv-test-index");
    git(
        dir,
        &[
            "read-tree",
            "--index-output",
            index.to_str().unwrap(),
            "HEAD",
        ],
    );
    stage_not_utf8_name(dir, Some(&index));
    let tree = {
        let out = git_command_in_test()
            .args(["write-tree"])
            .current_dir(dir)
            .env("GIT_INDEX_FILE", &index)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    let commit = git(dir, &["commit-tree", &tree, "-p", "HEAD", "-m", "incoming"]);
    std::fs::remove_file(&index).unwrap();
    git(dir, &["update-ref", "refs/heads/other", &commit]);
    CommitId::parse(&commit).unwrap()
}

#[cfg(unix)]
#[test]
fn an_incoming_commit_with_a_path_that_is_not_utf8_is_refused_before_anything_moves() {
    let (_root, dir) = repo(&[]);
    let incoming = a_branch_holding_the_name(&dir);
    let checkout = JjVcs.open(&dir).unwrap();
    let seen = checkout.view().unwrap();
    let before = (
        git(&dir, &["rev-parse", "HEAD", "main", "other"]),
        git(&dir, &["status", "--porcelain"]),
        git(&dir, &["for-each-ref"]),
    );
    let key = RecordKey::Op {
        op: crate::op_state::OpId::new_now(),
        n: 1,
    };
    let merge = Integration::Merge {
        with: incoming.clone(),
        order: MergeOrder::HeadFirst,
        message: "merge".to_owned(),
        notes: Vec::new(),
        derived: DerivedContentPolicy::keep_target_side(),
        conclude: Conclude::ByVcs,
        key,
    };
    let e = checkout.integrate(&seen, merge).unwrap_err();
    assert!(format!("{e:#}").contains(r#""caf\xe9""#), "{e:#}");
    let other = dir.with_file_name("other");
    git(
        &dir,
        &["worktree", "add", "-q", "--detach", other.to_str().unwrap()],
    );
    git(
        &other,
        &["update-ref", "refs/heads/main", incoming.as_str()],
    );
    let checkout = JjVcs.open(&dir).unwrap();
    let advanced = checkout.plan_bring(
        &checkout.view().unwrap(),
        BringTo::BranchTip {
            edits: EditsPolicy::Refuse,
        },
    );
    let refused = advanced.and_then(|plan| checkout.bring(plan, None));
    let e = refused.unwrap_err();
    assert!(format!("{e:#}").contains(r#""caf\xe9""#), "{e:#}");
    git(
        &other,
        &[
            "update-ref",
            "refs/heads/main",
            before.0.lines().next().unwrap(),
        ],
    );
    assert_eq!(
        before,
        (
            git(&dir, &["rev-parse", "HEAD", "main", "other"]),
            git(&dir, &["status", "--porcelain"]),
            git(&dir, &["for-each-ref"]),
        )
    );
    assert!(!dir.join(".jj").exists(), "a .jj is left behind");
}
