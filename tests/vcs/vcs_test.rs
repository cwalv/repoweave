use repoweave::git::git_vcs;
use repoweave::vcs::{
    ConflictOp, DiscardOutcome, LockDriverPart, LockDriverSetup, RawRefName, RegistrationPrune,
    ResolvedRevisionId, VcsError,
};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

use crate::common;

/// Create a fresh git repo in a temp directory with one initial commit.
fn init_repo() -> TempDir {
    let dir = common::tempdir().unwrap();
    let p = dir.path();

    common::git_in(p, &["init"]);
    common::git_in(p, &["config", "user.email", "test@test.com"]);
    common::git_in(p, &["config", "user.name", "Test"]);

    fs::write(p.join("README.md"), "init").unwrap();
    common::git_in(p, &["add", "."]);
    common::git_in(p, &["commit", "-m", "initial"]);

    dir
}

// ============================================================================
// has_uncommitted_changes
// ============================================================================

#[test]
fn has_uncommitted_changes_clean_repo() {
    let dir = init_repo();
    let vcs = git_vcs();
    assert!(!repoweave::views::Views::new()
        .checkout(&*vcs, dir.path())
        .map(|view| view.reported().next().is_some())
        .unwrap());
}

#[test]
fn has_uncommitted_changes_staged_changes() {
    let dir = init_repo();
    let p = dir.path();

    fs::write(p.join("new.txt"), "staged content").unwrap();
    common::git_in(p, &["add", "new.txt"]);

    let vcs = git_vcs();
    assert!(repoweave::views::Views::new()
        .checkout(&*vcs, p)
        .map(|view| view.reported().next().is_some())
        .unwrap());
}

#[test]
fn has_uncommitted_changes_unstaged_modification() {
    let dir = init_repo();
    let p = dir.path();

    // Modify a tracked file without staging.
    fs::write(p.join("README.md"), "modified").unwrap();

    let vcs = git_vcs();
    assert!(repoweave::views::Views::new()
        .checkout(&*vcs, p)
        .map(|view| view.reported().next().is_some())
        .unwrap());
}

#[test]
fn has_uncommitted_changes_untracked_file() {
    let dir = init_repo();
    let p = dir.path();

    fs::write(p.join("untracked.txt"), "hello").unwrap();

    let vcs = git_vcs();
    assert!(repoweave::views::Views::new()
        .checkout(&*vcs, p)
        .map(|view| view.reported().next().is_some())
        .unwrap());
}

// ============================================================================
// display names
// ============================================================================

fn display_name_of_head(p: &std::path::Path) -> Option<String> {
    let vcs = git_vcs();
    let head = repoweave::views::Views::new().head(&*vcs, p).unwrap();
    vcs.open(p)
        .unwrap()
        .store()
        .display_names(std::slice::from_ref(head.id()))
        .unwrap()
        .remove(head.id())
}

#[test]
fn display_name_no_tag() {
    let dir = init_repo();
    assert_eq!(display_name_of_head(dir.path()), None);
}

#[test]
fn display_name_lightweight_tag() {
    let dir = init_repo();
    let p = dir.path();

    common::git_in(p, &["tag", "v0.1.0"]);

    let tag = display_name_of_head(p);
    assert_eq!(tag.as_deref(), Some("v0.1.0"));
}

#[test]
fn display_name_annotated_tag() {
    let dir = init_repo();
    let p = dir.path();

    common::git_in(p, &["tag", "-a", "v1.0.0", "-m", "release v1.0.0"]);

    let tag = display_name_of_head(p);
    assert_eq!(tag.as_deref(), Some("v1.0.0"));
}

#[test]
fn display_name_tag_not_at_head() {
    let dir = init_repo();
    let p = dir.path();

    // Tag the first commit, then create a second commit so HEAD moves past the tag.
    common::git_in(p, &["tag", "v0.0.1"]);

    fs::write(p.join("second.txt"), "second").unwrap();
    common::git_in(p, &["add", "."]);
    common::git_in(p, &["commit", "-m", "second commit"]);

    assert_eq!(display_name_of_head(p), None);
}

#[test]
fn display_name_multiple_tags() {
    let dir = init_repo();
    let p = dir.path();

    common::git_in(p, &["tag", "v1.0.0"]);
    common::git_in(p, &["tag", "release-1"]);

    let tag = display_name_of_head(p);
    let tag_str = tag.as_deref();
    // When multiple tags point at HEAD, we get one of them.
    assert!(
        tag_str == Some("v1.0.0") || tag_str == Some("release-1"),
        "expected one of the two tags, got {:?}",
        tag
    );
}

#[test]
fn a_tag_in_the_retired_savepoint_prefix_is_an_ordinary_tag() {
    let dir = init_repo();
    let p = dir.path();

    common::git_in(p, &["tag", "savepoint/2024-01-01-abc"]);

    assert_eq!(
        display_name_of_head(p).as_deref(),
        Some("savepoint/2024-01-01-abc")
    );
}

#[test]
fn display_name_skips_pre_op_only() {
    let dir = init_repo();
    let p = dir.path();

    common::git_in(p, &["tag", "rwv/pre-op/op-xyz"]);

    assert_eq!(display_name_of_head(p), None);
}

#[test]
fn display_name_prefers_release_over_transient() {
    // Release-shape tag `v9.9.9` alongside transient savepoint tag — release wins.
    let dir = init_repo();
    let p = dir.path();

    common::git_in(p, &["tag", "rwv/pre-op/old"]);
    common::git_in(p, &["tag", "v9.9.9"]);

    let tag = display_name_of_head(p);
    assert_eq!(tag.as_deref(), Some("v9.9.9"));
}

#[test]
fn display_name_prefers_release_over_lightweight() {
    // When both a release-shape tag and an arbitrary tag point at HEAD, the
    // release tag is preferred regardless of git's ordering.
    let dir = init_repo();
    let p = dir.path();

    common::git_in(p, &["tag", "aaa-arbitrary"]);
    common::git_in(p, &["tag", "v1.2.3"]);

    let tag = display_name_of_head(p);
    assert_eq!(tag.as_deref(), Some("v1.2.3"));
}

#[test]
fn a_named_head_skips_a_savepoint_tag() {
    // Only transient savepoint tags at HEAD: the display form falls back to
    // the SHA.
    let dir = init_repo();
    let p = dir.path();

    common::git_in(p, &["tag", "rwv/pre-op/op-1"]);

    let vcs = git_vcs();
    let head = repoweave::views::Views::new().named_head(&*vcs, p).unwrap();
    assert_eq!(head.display_str(), head.id().as_str());
    assert_eq!(head.display_str().len(), 40);
}

#[test]
fn a_named_head_picks_the_release_tag_over_a_transient_one() {
    let dir = init_repo();
    let p = dir.path();

    common::git_in(p, &["tag", "rwv/pre-op/op-1"]);
    common::git_in(p, &["tag", "v9.9.9"]);

    let vcs = git_vcs();
    let head = repoweave::views::Views::new().named_head(&*vcs, p).unwrap();
    assert_eq!(head.display_str(), "v9.9.9");
}

#[test]
fn revision_id_tag_form_equals_sha_form_after_resolve() {
    // Acceptance scenario (c) — at the ResolvedRevisionId layer: a tag-form
    // id resolved against the repo compares equal to the head-form SHA id.
    // Post-split: a `RawRevisionId` cannot be compared to a
    // `ResolvedRevisionId` at all (no `PartialEq`), so the only assertion
    // that remains is the canonical-SHA equality after resolving.
    // The compile-time invariant is exercised by the `compile_fail`
    // doc-test in `vcs.rs`.
    let dir = init_repo();
    let p = dir.path();
    common::git_in(p, &["tag", "v1.0.0"]);

    let vcs = git_vcs();
    let head_sha_form = repoweave::views::Views::new().head(&*vcs, p).unwrap();
    let tag_form_resolved = resolve(p, "v1.0.0").unwrap();
    assert_eq!(tag_form_resolved, head_sha_form);
}

#[test]
fn has_uncommitted_changes_deleted_tracked_file() {
    let dir = init_repo();
    let p = dir.path();

    // Delete a tracked file without staging the deletion.
    fs::remove_file(p.join("README.md")).unwrap();

    let vcs = git_vcs();
    assert!(repoweave::views::Views::new()
        .checkout(&*vcs, p)
        .map(|view| view.reported().next().is_some())
        .unwrap());
}

#[test]
fn has_uncommitted_changes_gitignored_file() {
    let dir = init_repo();
    let p = dir.path();

    // Add a .gitignore, commit it, then create an ignored file.
    fs::write(p.join(".gitignore"), "*.log\n").unwrap();
    common::git_in(p, &["add", ".gitignore"]);
    common::git_in(p, &["commit", "-m", "add gitignore"]);

    fs::write(p.join("debug.log"), "some logs").unwrap();

    let vcs = git_vcs();
    // Ignored files should NOT count as uncommitted changes.
    assert!(!repoweave::views::Views::new()
        .checkout(&*vcs, p)
        .map(|view| view.reported().next().is_some())
        .unwrap());
}

#[test]
fn has_uncommitted_changes_staged_deletion() {
    let dir = init_repo();
    let p = dir.path();

    // Stage removal of a tracked file.
    common::git_in(p, &["rm", "README.md"]);

    let vcs = git_vcs();
    assert!(repoweave::views::Views::new()
        .checkout(&*vcs, p)
        .map(|view| view.reported().next().is_some())
        .unwrap());
}

// ============================================================================
// dirty_file_names / tracked_dirty_file_names / is_tracked
// ============================================================================

#[test]
fn dirty_file_names_lists_tracked_and_untracked() {
    let dir = init_repo();
    let p = dir.path();
    fs::write(p.join("README.md"), "modified").unwrap();
    fs::write(p.join("scratch.txt"), "new").unwrap();

    let mut names = repoweave::views::Views::new()
        .checkout(&*git_vcs(), p)
        .map(|view| view.reported_paths())
        .unwrap();
    names.sort();
    assert_eq!(names, vec!["README.md", "scratch.txt"]);
}

#[test]
fn tracked_dirty_file_names_excludes_untracked() {
    let dir = init_repo();
    let p = dir.path();
    fs::write(p.join("README.md"), "modified").unwrap();
    fs::write(p.join("scratch.txt"), "new").unwrap();

    assert_eq!(
        repoweave::views::Views::new()
            .checkout(&*git_vcs(), p)
            .map(|view| view.tracked_paths())
            .unwrap(),
        ["README.md"]
    );
}

#[test]
fn dirty_file_names_empty_on_clean_repo() {
    let dir = init_repo();
    let p = dir.path();

    assert!(repoweave::views::Views::new()
        .checkout(&*git_vcs(), p)
        .map(|view| view.reported_paths())
        .unwrap()
        .is_empty());
    assert!(repoweave::views::Views::new()
        .checkout(&*git_vcs(), p)
        .map(|view| view.tracked_paths())
        .unwrap()
        .is_empty());
}

#[test]
fn is_tracked_distinguishes_committed_from_untracked() {
    let dir = init_repo();
    let p = dir.path();
    fs::write(p.join("scratch.txt"), "new").unwrap();

    assert!(git_vcs().is_tracked(p, Path::new("README.md")).unwrap());
    assert!(!git_vcs().is_tracked(p, Path::new("scratch.txt")).unwrap());
}

#[test]
fn is_tracked_is_false_rather_than_err_outside_a_repo() {
    let dir = common::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("loose.txt"), "loose").unwrap();

    assert!(!git_vcs().is_tracked(p, Path::new("loose.txt")).unwrap());
}

// ============================================================================
// init_repo
// ============================================================================

#[test]
fn init_repo_creates_git_directory() {
    let dir = common::tempdir().unwrap();
    let repo_path = dir.path().join("new-repo");

    let vcs = git_vcs();
    vcs.init_repo(&repo_path).unwrap();

    assert!(
        repo_path.join(".git").exists(),
        "should create .git directory"
    );
}

#[test]
fn init_repo_sets_main_as_initial_branch() {
    let dir = common::tempdir().unwrap();
    let repo_path = dir.path().join("new-repo");

    let vcs = git_vcs();
    vcs.init_repo(&repo_path).unwrap();

    // Verify the initial branch is "main" by reading HEAD.
    let head = fs::read_to_string(repo_path.join(".git/HEAD")).unwrap();
    assert!(
        head.contains("refs/heads/main"),
        "initial branch should be main, got: {head}"
    );
}

#[test]
fn init_repo_creates_nested_directories() {
    let dir = common::tempdir().unwrap();
    let repo_path = dir.path().join("a").join("b").join("c").join("repo");

    let vcs = git_vcs();
    vcs.init_repo(&repo_path).unwrap();

    assert!(
        repo_path.join(".git").exists(),
        "should create nested dirs and init repo"
    );
}

#[test]
fn init_repo_is_recognized_by_is_repo() {
    let dir = common::tempdir().unwrap();
    let repo_path = dir.path().join("new-repo");

    let vcs = git_vcs();
    vcs.init_repo(&repo_path).unwrap();

    assert!(
        vcs.open(&repo_path).is_ok(),
        "init_repo result should be recognized as a repo"
    );
}

/// `git rev-parse --git-dir` walks up past any directory to an enclosing
/// repo's own `.git`, so a directory with no `.git` of its own but sitting
/// inside one must not read as a repo — the trait promises `path` itself is
/// the repo or worktree, not merely somewhere underneath one.
#[test]
fn a_bare_directory_inside_an_enclosing_repo_is_not_a_repo() {
    let outer = common::tempdir().unwrap();
    common::git_in(outer.path(), &["init"]);

    let nested = outer
        .path()
        .join("weave")
        .join("target")
        .join("release")
        .join("deps");
    fs::create_dir_all(&nested).unwrap();

    let vcs = git_vcs();
    assert!(
        common::git()
            .args(["rev-parse", "--git-dir"])
            .current_dir(&nested)
            .output()
            .unwrap()
            .status
            .success(),
        "the walk-up itself must still succeed from here, or this test is not exercising it"
    );
    assert!(
        !vcs.open(&nested).is_ok(),
        "a directory with no .git of its own is not a repo, however deep \
         inside an enclosing one it sits"
    );
}

// ============================================================================
// ResolvedRevisionId — typed identity, equality, and serialization
// ============================================================================

#[test]
fn revision_id_from_canonical_no_display_uses_canonical_for_both() {
    // Without an explicit display form, the id and `display_str` agree.
    let r = ResolvedRevisionId::from_canonical(
        repoweave::vcs::CommitId::parse("0123456789abcdef0123456789abcdef01234567").unwrap(),
        None,
    );
    assert_eq!(r.id().as_str(), "0123456789abcdef0123456789abcdef01234567");
    assert_eq!(r.display_str(), "0123456789abcdef0123456789abcdef01234567");
}

#[test]
fn revision_id_from_canonical_with_display_form() {
    let r = ResolvedRevisionId::from_canonical(
        repoweave::vcs::CommitId::parse("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap(),
        Some("v1.0.0".to_string()),
    );
    assert_eq!(r.id().as_str(), "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert_eq!(r.display_str(), "v1.0.0");
}

#[test]
fn revision_id_from_canonical_suppresses_redundant_display() {
    // When `display` equals canonical, suppress it so serialization is clean.
    let r = ResolvedRevisionId::from_canonical(
        repoweave::vcs::CommitId::parse("0123456789abcdef0123456789abcdef01234567").unwrap(),
        Some("0123456789abcdef0123456789abcdef01234567".to_string()),
    );
    assert_eq!(r.id().as_str(), "0123456789abcdef0123456789abcdef01234567");
    assert_eq!(r.display_str(), "0123456789abcdef0123456789abcdef01234567");
}

#[test]
fn revision_id_equality_compares_canonical() {
    // Tag-form and SHA-form referring to the same canonical commit compare equal.
    let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string();
    let tag_form = ResolvedRevisionId::from_canonical(
        repoweave::vcs::CommitId::parse(&sha).unwrap(),
        Some("v1.0.0".to_string()),
    );
    let sha_form =
        ResolvedRevisionId::from_canonical(repoweave::vcs::CommitId::parse(&sha).unwrap(), None);
    assert_eq!(tag_form, sha_form);

    // Different canonical SHAs are never equal, even with matching display.
    let other = ResolvedRevisionId::from_canonical(
        repoweave::vcs::CommitId::parse("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb").unwrap(),
        Some("v1.0.0".to_string()),
    );
    assert_ne!(tag_form, other);
}

/// What is serialized is read back as a pin, so a resolved revision writes
/// its commit id even when it carries a name for display.
#[test]
fn revision_id_serializes_the_commit_id_not_the_display_form() {
    let r = ResolvedRevisionId::from_canonical(
        repoweave::vcs::CommitId::parse("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap(),
        Some("v1.0.0".to_string()),
    );
    let json = serde_json::to_string(&r).unwrap();
    assert_eq!(json, "\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"");
    assert_eq!(r.display_str(), "v1.0.0");
}

#[test]
fn revision_id_serialize_canonical_when_no_display() {
    let r = ResolvedRevisionId::from_canonical(
        repoweave::vcs::CommitId::parse("0123456789abcdef0123456789abcdef01234567").unwrap(),
        None,
    );
    let json = serde_json::to_string(&r).unwrap();
    assert_eq!(json, "\"0123456789abcdef0123456789abcdef01234567\"");
}

#[test]
fn raw_revision_id_deserializes_scalar_verbatim() {
    // Post-split: lock-file scalars deserialize into `RawRevisionId`,
    // not `ResolvedRevisionId`. `ResolvedRevisionId` has no `Deserialize`
    // impl on purpose — resolution to a canonical SHA is path-rooted and
    // cannot happen at the deserializer layer.
    let r: repoweave::vcs::RawRevisionId = serde_json::from_str("\"v1.0.0\"").unwrap();
    assert_eq!(r.as_str(), "v1.0.0");
}

#[test]
fn revision_id_round_trip_scalar() {
    let original = ResolvedRevisionId::from_canonical(
        repoweave::vcs::CommitId::parse("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap(),
        Some("v1.0.0".to_string()),
    );
    let json = serde_json::to_string(&original).unwrap();
    // Round-trip through the parse boundary: a resolved value serializes
    // as a single scalar, and re-parsing it lands in `RawRevisionId`
    // (deserialize only ever yields raw — re-resolution requires a repo).
    let restored: repoweave::vcs::RawRevisionId = serde_json::from_str(&json).unwrap();
    assert_eq!(
        restored.as_str(),
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    );
    assert!(restored.is_commit_id());
}

// ============================================================================
// Resolving a spelling fills in the canonical SHA and keeps the spelling to show
// ============================================================================

#[test]
fn resolve_revision_tag_to_canonical_sha() {
    let dir = init_repo();
    let p = dir.path();
    common::git_in(p, &["tag", "v1.0.0"]);
    let head_sha = common::git_in(p, &["rev-parse", "HEAD"]);

    let resolved = resolve(p, "v1.0.0").unwrap();
    assert_eq!(
        resolved.id().as_str(),
        &head_sha,
        "canonical should be the SHA"
    );
    assert_eq!(
        resolved.display_str(),
        "v1.0.0",
        "display preserves the tag-form"
    );
}

#[test]
fn resolve_revision_sha_passes_through() {
    let dir = init_repo();
    let p = dir.path();
    let head_sha = common::git_in(p, &["rev-parse", "HEAD"]);

    let resolved = resolve(p, &head_sha).unwrap();
    assert_eq!(resolved.id().as_str(), &head_sha);
    // SHA input — no separate display form.
    assert_eq!(resolved.display_str(), &head_sha);
}

#[test]
fn resolve_revision_unknown_revision_errors() {
    let dir = init_repo();
    let result = resolve(dir.path(), "v9.9.9-nope");
    assert!(result.is_none());
}

#[test]
fn resolve_revision_then_equal_to_head_revision() {
    // Equality between the tag-form lock entry's resolved ResolvedRevisionId and
    // the HEAD's ResolvedRevisionId — the canonical-SHA equality the spec requires.
    let dir = init_repo();
    let p = dir.path();
    common::git_in(p, &["tag", "v0.3.4"]);

    let vcs = git_vcs();
    let lock_entry = resolve(p, "v0.3.4").unwrap();
    let head = repoweave::views::Views::new().head(&*vcs, p).unwrap();
    assert_eq!(
        lock_entry, head,
        "tag-form lock and SHA HEAD should compare equal once both resolved"
    );
}

#[test]
fn the_head_commit_is_an_id_and_its_tag_is_a_display_name() {
    let dir = init_repo();
    let p = dir.path();
    common::git_in(p, &["tag", "v0.3.4"]);

    let vcs = git_vcs();
    let head = repoweave::views::Views::new().head(&*vcs, p).unwrap();
    let head_sha = common::git_in(p, &["rev-parse", "HEAD"]);
    assert_eq!(head.id().as_str(), &head_sha);
    assert_eq!(head.display_str(), head_sha);
    assert_eq!(display_name_of_head(p).as_deref(), Some("v0.3.4"));
}

// ============================================================================
// Stage D: raw-vs-resolved invariants
// ============================================================================

#[test]
fn raw_revision_id_equality_is_string_identity() {
    // RawRevisionId carries the YAML scalar verbatim; equality is string
    // identity, not any kind of commit-identity. Two distinct strings are
    // distinct values even if they would resolve to the same SHA in some
    // repo — resolution is the boundary that produces SHA-identity.
    use repoweave::vcs::RawRevisionId;
    let a = RawRevisionId::new("v1.0.0");
    let b = RawRevisionId::new("v1.0.0");
    let c = RawRevisionId::new("v2.0.0");
    assert_eq!(a, b);
    assert_ne!(a, c);
}

#[test]
fn raw_revision_id_roundtrips_through_the_lock_codec() {
    // The parse boundary: a raw value serializes to a single scalar and
    // deserializes back into a RawRevisionId with the original string.
    use repoweave::vcs::RawRevisionId;
    let original = RawRevisionId::new("v0.3.4");
    let json = serde_json::to_string(&original).unwrap();
    let restored: RawRevisionId = serde_json::from_str(&json).unwrap();
    assert_eq!(restored, original);
    assert_eq!(restored.as_str(), "v0.3.4");
}

#[test]
fn raw_revision_id_tag_resolves_to_head_sha() {
    // The resolution boundary in miniature: given a repo whose HEAD is at
    // a tag `v1.0.0`, a `RawRevisionId::new("v1.0.0")` fed through
    // Resolving produces a `ResolvedRevisionId` whose
    // canonical SHA matches `vcs::head_commit`.
    use repoweave::vcs::RawRevisionId;
    let dir = init_repo();
    let p = dir.path();
    common::git_in(p, &["tag", "v1.0.0"]);

    let raw = RawRevisionId::new("v1.0.0");
    let vcs = git_vcs();
    let resolved = resolve(p, raw.as_str()).unwrap();
    let head = repoweave::views::Views::new().head(&*vcs, p).unwrap();
    assert_eq!(resolved, head);
    // Display preserves the tag form for human-readable output / lock writes.
    assert_eq!(resolved.display_str(), "v1.0.0");
}

// ============================================================================
// A remote's copy of a branch, as the store view reads it
// ============================================================================

/// Build a workspace with two repos: a "remote" with one commit on `main`,
/// and a "local" clone whose remote is named `remote_name`. Returns the
/// workspace tempdir and the path to the local clone.
fn repo_with_remote(remote_name: &str) -> (TempDir, std::path::PathBuf) {
    let workspace = common::tempdir().unwrap();
    let remote_path = workspace.path().join("remote");
    let local_path = workspace.path().join("local");

    // Build the remote repo with one commit on `main`.
    fs::create_dir_all(&remote_path).unwrap();
    common::git_in(&remote_path, &["init", "--initial-branch=main"]);
    common::git_in(&remote_path, &["config", "user.email", "test@test.com"]);
    common::git_in(&remote_path, &["config", "user.name", "Test"]);
    fs::write(remote_path.join("README.md"), "remote").unwrap();
    common::git_in(&remote_path, &["add", "."]);
    common::git_in(&remote_path, &["commit", "-m", "initial"]);

    // Clone into local with the requested remote name and fetch.
    let remote_url = common::file_url(&remote_path);
    let local_str = local_path.to_str().unwrap();
    common::git_in(
        workspace.path(),
        &["clone", "--origin", remote_name, &remote_url, local_str],
    );

    (workspace, local_path)
}

/// The one remote of a clone, as the seam hands it out.
fn only_remote(
    vcs: &dyn repoweave::vcs::Vcs,
    repo: &std::path::Path,
) -> repoweave::vcs::RemoteHandle {
    let mut remotes = repoweave::views::Views::new()
        .store(vcs, repo)
        .map(|view| view.recorded_urls())
        .unwrap();
    assert_eq!(remotes.len(), 1, "the fixture clone has one remote");
    remotes.pop().unwrap().remote
}

#[test]
fn a_remote_copy_is_read_from_the_remote_it_is_asked_of() {
    let (_ws, local) = repo_with_remote("other");
    let expected_sha = common::git_in(&local, &["rev-parse", "other/main"]);

    let vcs = git_vcs();
    let remote = only_remote(vcs.as_ref(), &local);
    let resolved = repoweave::views::Views::new()
        .store(&*vcs, &local)
        .unwrap()
        .on_remote(&remote, &RawRefName::new("main"))
        .unwrap();

    assert_eq!(resolved.id().as_str(), &expected_sha);
    assert_eq!(resolved.display_str(), "other/main");
}

#[test]
fn a_branch_the_remote_lacks_has_no_remote_copy() {
    let (_ws, local) = repo_with_remote("origin");

    let vcs = git_vcs();
    let remote = only_remote(vcs.as_ref(), &local);
    let view = repoweave::views::Views::new().store(&*vcs, &local).unwrap();

    assert_eq!(
        view.on_remote(&remote, &RawRefName::new("nonexistent-branch")),
        None
    );
}

// ============================================================================
// Vcs::conflict_resolution_hint — per-op resume guidance text
// ============================================================================
//
// The hint text is embedded verbatim in sync's conflict-bail messages and is
// the user-visible "what do I type next?" for each VCS op. Lock in the
// per-op `--continue` command name and the canonical "git add <files>" step
// so a wording drift won't slip past CI.

#[test]
fn conflict_resolution_hint_rebase_does_not_spell_git_rebase_continue() {
    // Seam-rule: the VCS impl stops at staging for Rebase; rwv core appends
    // `rwv sync --continue` / `rwv land --continue`. The hint must NOT
    // spell `git rebase --continue` in operator-facing text.
    let vcs = git_vcs();
    let hint = vcs.conflict_resolution_hint(ConflictOp::Rebase);
    assert!(
        !hint.contains("git rebase --continue"),
        "rebase hint must NOT spell `git rebase --continue` (seam-rule violation); got: {hint:?}"
    );
    assert!(
        hint.contains("git add <files>"),
        "rebase hint must mention `git add <files>`; got: {hint:?}"
    );
    // Sanity: must not leak other ops' continue verbs.
    assert!(
        !hint.contains("git merge --continue"),
        "rebase hint leaked merge vocabulary: {hint:?}"
    );
    assert!(
        !hint.contains("git cherry-pick --continue"),
        "rebase hint leaked cherry-pick vocabulary: {hint:?}"
    );
}

#[test]
fn conflict_resolution_hint_merge_uses_git_merge_continue() {
    let vcs = git_vcs();
    let hint = vcs.conflict_resolution_hint(ConflictOp::Merge);
    assert!(
        hint.contains("git merge --continue"),
        "merge hint must mention `git merge --continue`; got: {hint:?}"
    );
    assert!(
        hint.contains("git add <files>"),
        "merge hint must mention `git add <files>`; got: {hint:?}"
    );
    assert!(
        !hint.contains("git rebase --continue"),
        "merge hint leaked rebase vocabulary: {hint:?}"
    );
    assert!(
        !hint.contains("git cherry-pick --continue"),
        "merge hint leaked cherry-pick vocabulary: {hint:?}"
    );
}

#[test]
fn conflict_resolution_hint_cherry_pick_uses_git_cherry_pick_continue() {
    let vcs = git_vcs();
    let hint = vcs.conflict_resolution_hint(ConflictOp::CherryPick);
    assert!(
        hint.contains("git cherry-pick --continue"),
        "cherry-pick hint must mention `git cherry-pick --continue`; got: {hint:?}"
    );
    assert!(
        hint.contains("git add <files>"),
        "cherry-pick hint must mention `git add <files>`; got: {hint:?}"
    );
    assert!(
        !hint.contains("git rebase --continue"),
        "cherry-pick hint leaked rebase vocabulary: {hint:?}"
    );
    assert!(
        !hint.contains("git merge --continue"),
        "cherry-pick hint leaked merge vocabulary: {hint:?}"
    );
}

#[test]
fn conflict_resolution_hint_does_not_mention_rwv_abort() {
    // The trait method returns only the *resolution* steps; the surrounding
    // sync.rs framing supplies the `rwv abort` rollback option. Keeping the
    // VCS-vocabulary text and the rwv-CLI text in their own layers is the
    // whole point of the trait — verify the separation.
    let vcs = git_vcs();
    for op in [
        ConflictOp::Rebase,
        ConflictOp::Merge,
        ConflictOp::CherryPick,
    ] {
        let hint = vcs.conflict_resolution_hint(op);
        assert!(
            !hint.contains("rwv abort"),
            "trait hint for {op:?} leaked rwv-CLI vocabulary: {hint:?}"
        );
        assert!(
            !hint.contains("rwv sync"),
            "trait hint for {op:?} leaked rwv-CLI vocabulary: {hint:?}"
        );
    }
}

// ============================================================================
// The lock merge driver's setup
// ============================================================================

fn driver_state(dir: &Path) -> Result<LockDriverSetup, VcsError> {
    let vcs = git_vcs();
    let checkout = vcs.open(dir)?;
    let driver = vcs
        .project(dir)?
        .merge_driver()
        .expect("git runs a merge driver");
    driver.state(&checkout)
}

fn install_driver(dir: &Path) {
    let vcs = git_vcs();
    let checkout = vcs.open(dir).unwrap();
    let driver = vcs.project(dir).unwrap().merge_driver().unwrap();
    driver.install(&checkout).unwrap();
}

fn setup(dir: &Path) -> LockDriverSetup {
    driver_state(dir).unwrap()
}

fn commit_attributes(dir: &Path, text: &str) {
    fs::write(dir.join(".gitattributes"), text).unwrap();
    common::git_in(dir, &["add", ".gitattributes"]);
    common::git_in(dir, &["commit", "-m", "attributes"]);
}

#[test]
fn the_declaration_is_read_from_the_checked_out_commit() {
    let dir = init_repo();
    let p = dir.path();
    assert_eq!(setup(p).declaration, LockDriverPart::Absent);

    fs::write(p.join(".gitattributes"), common::LOCK_DRIVER_ATTRIBUTE).unwrap();
    assert_eq!(
        setup(p).declaration,
        LockDriverPart::Absent,
        "an uncommitted line does not travel with the branch"
    );

    commit_attributes(p, common::LOCK_DRIVER_ATTRIBUTE);
    assert_eq!(setup(p).declaration, LockDriverPart::Current);
}

#[test]
fn an_unborn_branch_reads_the_working_declaration() {
    let dir = common::tempdir().unwrap();
    let p = dir.path();
    git_vcs().init_repo(p).unwrap();
    fs::write(p.join(".gitattributes"), common::LOCK_DRIVER_ATTRIBUTE).unwrap();
    assert_eq!(setup(p).declaration, LockDriverPart::Current);
}

#[test]
fn every_driver_an_earlier_release_assigned_the_lock_is_superseded() {
    for text in [
        "rwv.lock merge=rwv-ours\n",
        "rwv.lock merge=ours\n",
        "*.png binary\nrwv.lock merge=rwv-lock\nrwv.lock merge=ours\n",
    ] {
        let dir = init_repo();
        commit_attributes(dir.path(), text);
        assert_eq!(
            setup(dir.path()).declaration,
            LockDriverPart::Superseded,
            "{text:?}"
        );
    }
}

#[test]
fn a_superseded_line_the_current_one_outranks_is_not_in_force() {
    let dir = init_repo();
    commit_attributes(dir.path(), "rwv.lock merge=ours\nrwv.lock merge=rwv-lock\n");
    assert_eq!(setup(dir.path()).declaration, LockDriverPart::Current);
}

#[test]
fn the_definition_is_current_only_when_it_names_rwvs_command() {
    let dir = init_repo();
    let p = dir.path();
    assert_eq!(setup(p).definition, LockDriverPart::Absent);

    common::git_in(p, &["config", "merge.rwv-ours.driver", "true"]);
    assert_eq!(setup(p).definition, LockDriverPart::Superseded);

    install_driver(p);
    assert_eq!(setup(p).definition, LockDriverPart::Current);
    assert_eq!(
        common::git_in(p, &["config", "--get", "merge.rwv-lock.driver"]).trim(),
        common::LOCK_DRIVER_COMMAND
    );
    assert!(
        !common::git()
            .args(["config", "--get", "merge.rwv-ours.driver"])
            .current_dir(p)
            .status()
            .unwrap()
            .success(),
        "defining the driver replaces the earlier definition"
    );

    install_driver(p);
    assert_eq!(setup(p).definition, LockDriverPart::Current);

    common::git_in(p, &["config", "merge.rwv-lock.driver", "true"]);
    assert_eq!(
        setup(p).definition,
        LockDriverPart::Superseded,
        "a driver that keeps one side is not rwv's"
    );
}

#[test]
fn a_linked_worktree_shares_its_clones_definition() {
    let dir = init_repo();
    let p = dir.path();
    install_driver(p);
    let linked = dir.path().join("linked");
    common::git_in(
        p,
        &["worktree", "add", "-b", "other", linked.to_str().unwrap()],
    );
    assert_eq!(setup(&linked).definition, LockDriverPart::Current);
}

fn write_lock_marker(repo: &Path, body: &str) {
    // raw lock bytes: an arbitrary marker, because the path is the subject and
    // nothing on this route parses one. A real lock would make the surviving
    // side unreadable in the failure output.
    fs::write(repo.join("rwv.lock"), body).unwrap();
}

/// A repo whose lock both `main` and `feat` changed from their base, with a
/// lock merge driver that records each run in `driver-ran` and conflicts.
fn diverged_lock_with_a_recording_driver() -> (TempDir, repoweave::vcs::CommitId) {
    let dir = init_repo();
    let p = dir.path();
    fs::write(p.join(".gitattributes"), common::LOCK_DRIVER_ATTRIBUTE).unwrap();
    write_lock_marker(p, "base\n");
    common::git_in(p, &["add", "."]);
    common::git_in(p, &["commit", "-m", "base"]);
    common::git_in(p, &["checkout", "-q", "-b", "feat"]);
    write_lock_marker(p, "feat\n");
    common::git_in(p, &["commit", "-qam", "feat"]);
    let feat = repoweave::vcs::CommitId::parse(&common::git_in(p, &["rev-parse", "HEAD"])).unwrap();
    common::git_in(p, &["checkout", "-q", "main"]);
    write_lock_marker(p, "main\n");
    common::git_in(p, &["commit", "-qam", "main"]);
    common::git_in(
        p,
        &[
            "config",
            "merge.rwv-lock.driver",
            "echo ran >> driver-ran; exit 1",
        ],
    );
    (dir, feat)
}

#[test]
fn rwvs_own_merges_settle_the_lock_without_running_the_driver() {
    let (dir, feat) = diverged_lock_with_a_recording_driver();
    let p = dir.path();
    let main = repoweave::vcs::CommitId::parse(&common::git_in(p, &["rev-parse", "HEAD"])).unwrap();
    let merged = git_vcs()
        .open_store(p)
        .unwrap()
        .history()
        .merge(
            &main,
            &feat,
            &repoweave::vcs::DerivedContentPolicy::vcs_default(),
        )
        .unwrap();
    assert!(merged.conflicts.is_empty(), "{merged:?}");
    let opened = git_vcs().open(p).unwrap();
    let seen = opened.view().unwrap();
    let integrated = opened
        .integrate(
            &seen,
            repoweave::vcs::Integration::Merge {
                with: feat.clone(),
                order: repoweave::vcs::MergeOrder::HeadFirst,
                message: "merge".to_owned(),
                notes: Vec::new(),
                derived: repoweave::vcs::DerivedContentPolicy::vcs_default(),
                conclude: repoweave::vcs::Conclude::ByVcs,
                key: repoweave::vcs::RecordKey::Op {
                    op: repoweave::op_state::OpId::new_now(),
                    n: 0,
                },
            },
        )
        .unwrap();
    assert!(
        matches!(integrated, repoweave::vcs::Integrated::Done { .. }),
        "{integrated:?}"
    );
    assert!(
        !p.join("driver-ran").exists(),
        "rwv writes the lock of a merge it makes; the driver must not run"
    );
}

fn diverged_in_a_bare_repo_declaring_a_derived_path(
) -> (TempDir, PathBuf, [repoweave::vcs::CommitId; 2]) {
    let dir = common::tempdir().unwrap();
    let work = dir.path().join("work");
    let bare = dir.path().join("bare.git");
    fs::create_dir(&work).unwrap();
    let p = work.as_path();
    common::git_in(p, &["init", "-q", "-b", "main"]);
    common::git_in(p, &["config", "user.email", "test@test.com"]);
    common::git_in(p, &["config", "user.name", "Test"]);
    fs::write(p.join(".gitattributes"), "DERIVED merge=rwv-ours\n").unwrap();
    fs::write(p.join("DERIVED"), "base\n").unwrap();
    fs::write(p.join("OTHER"), "base\n").unwrap();
    common::git_in(p, &["add", "."]);
    common::git_in(p, &["commit", "-qm", "base"]);
    common::git_in(p, &["checkout", "-qb", "feat"]);
    fs::write(p.join("DERIVED"), "feat\n").unwrap();
    fs::write(p.join("FEAT_ONLY"), "feat\n").unwrap();
    common::git_in(p, &["add", "."]);
    common::git_in(p, &["commit", "-qm", "feat"]);
    let feat = common::git_in(p, &["rev-parse", "HEAD"]);
    common::git_in(p, &["checkout", "-q", "main"]);
    fs::write(p.join("DERIVED"), "main\n").unwrap();
    fs::write(p.join("MAIN_ONLY"), "main\n").unwrap();
    common::git_in(p, &["add", "."]);
    common::git_in(p, &["commit", "-qm", "main"]);
    let main = common::git_in(p, &["rev-parse", "HEAD"]);
    common::git_in(
        dir.path(),
        &["clone", "-q", "--bare", "work", bare.to_str().unwrap()],
    );
    let parse = |id: String| repoweave::vcs::CommitId::parse(&id).unwrap();
    (dir, bare, [parse(main), parse(feat)])
}

/// Merge `with` into a fresh clone of `work` on `main`, by the seam's merge,
/// under `derived`.
fn merge_in_a_checkout(
    work: &std::path::Path,
    n: usize,
    with: &repoweave::vcs::CommitId,
    derived: repoweave::vcs::DerivedContentPolicy,
) -> Result<std::path::PathBuf, repoweave::vcs::VcsError> {
    let checkout = work.with_file_name(format!("work-{n}"));
    common::git_in(
        work.parent().unwrap(),
        &[
            "clone",
            "-q",
            "-b",
            "main",
            "work",
            checkout.to_str().unwrap(),
        ],
    );
    common::git_in(&checkout, &["fetch", "-q", "origin", with.as_str()]);
    let opened = git_vcs().open(&checkout).unwrap();
    let seen = opened.view().unwrap();
    opened.integrate(
        &seen,
        repoweave::vcs::Integration::Merge {
            with: with.clone(),
            order: repoweave::vcs::MergeOrder::HeadFirst,
            message: "merge".to_owned(),
            notes: Vec::new(),
            derived,
            conclude: repoweave::vcs::Conclude::ByVcs,
            key: repoweave::vcs::RecordKey::Op {
                op: repoweave::op_state::OpId::new_now(),
                n: 0,
            },
        },
    )?;
    Ok(checkout)
}

#[test]
fn a_declared_derived_path_both_sides_changed_merges_the_same_with_and_without_a_checkout() {
    use repoweave::vcs::DerivedContentPolicy;
    let (dir, bare, [main, feat]) = diverged_in_a_bare_repo_declaring_a_derived_path();
    let work = dir.path().join("work");
    let base =
        repoweave::vcs::CommitId::parse(&common::git_in(&work, &["rev-parse", "main~1"])).unwrap();
    for (n, (policy, want)) in [
        (DerivedContentPolicy::keep_incoming(feat.clone()), "feat\n"),
        (DerivedContentPolicy::keep_incoming(main.clone()), "main\n"),
        (DerivedContentPolicy::keep_target_side(), "main\n"),
    ]
    .into_iter()
    .enumerate()
    {
        let store = git_vcs().open_store(&bare).unwrap();
        let merged = store.history().merge(&main, &feat, &policy).unwrap();
        assert_eq!(merged.conflicts, Vec::<String>::new(), "{policy:?}");
        let without = store.history().text(&merged.tree, "DERIVED").unwrap();
        let checkout = merge_in_a_checkout(&work, n, &feat, policy.clone()).unwrap();
        let with = common::git_in(&checkout, &["show", "HEAD:DERIVED"]);
        assert_eq!(
            without.as_deref(),
            Some(want),
            "{policy:?} without a checkout"
        );
        assert_eq!(format!("{with}\n"), want, "{policy:?} in a checkout");
    }
    let neither = DerivedContentPolicy::keep_incoming(base);
    let store = git_vcs().open_store(&bare).unwrap();
    assert!(matches!(
        store.history().merge(&main, &feat, &neither),
        Err(repoweave::vcs::VcsError::Refused { .. })
    ));
    assert!(matches!(
        merge_in_a_checkout(&work, 9, &feat, neither),
        Err(repoweave::vcs::VcsError::Refused { .. })
    ));
}

#[test]
fn reading_the_setup_outside_a_repo_is_an_error_not_an_absence() {
    let dir = common::tempdir().unwrap();
    match driver_state(dir.path()) {
        Err(VcsError::Open {
            repo: p,
            failure: repoweave::vcs::OpenFailure::NotACheckout,
        }) => assert_eq!(p, dir.path()),
        other => panic!("expected NotARepo, got {other:?}"),
    }
}

// ============================================================================
// Vcs::rebase
// ============================================================================
//
// Native rebase consolidates sync's project-repo path. The three behaviors
// codified: clean rebase succeeds, a real conflict surfaces as
// VcsError::RebaseConflict (repo left mid-rebase for `git rebase --continue`),
// and an rwv.lock collision is silently auto-resolved when replay-exclusion
// is configured.

// ============================================================================
// rebase_stopped_commit_detail
// ============================================================================

// ============================================================================
// rebase_continue
// ============================================================================

// ============================================================================
// discard_captured_change
// ============================================================================

fn status_of(repo: &Path) -> String {
    String::from_utf8(
        common::git()
            .args(["status", "--porcelain"])
            .current_dir(repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
}

/// Each shape of uncommitted change the working file is the whole of goes back
/// to the parent commit's version, or away where that commit has none.
#[test]
fn discard_captured_change_discards_a_change_the_working_file_is_all_of() {
    let vcs = git_vcs();

    let unstaged = init_repo();
    fs::write(unstaged.path().join("README.md"), "edited").unwrap();
    let staged = init_repo();
    fs::write(staged.path().join("README.md"), "edited").unwrap();
    common::git_in(staged.path(), &["add", "README.md"]);
    for repo in [&unstaged, &staged] {
        assert_eq!(
            vcs.open(repo.path())
                .unwrap()
                .discard_captured(&[(Path::new("README.md"), &b"edited"[..])])
                .map(|(outcomes, _)| outcomes[0])
                .unwrap(),
            DiscardOutcome::Discarded
        );
        assert_eq!(
            fs::read_to_string(repo.path().join("README.md")).unwrap(),
            "init"
        );
        assert_eq!(status_of(repo.path()), "");
    }

    let untracked = init_repo();
    fs::write(untracked.path().join("new.lock"), "fresh").unwrap();
    let added = init_repo();
    fs::write(added.path().join("new.lock"), "fresh").unwrap();
    common::git_in(added.path(), &["add", "new.lock"]);
    for repo in [&untracked, &added] {
        assert_eq!(
            vcs.open(repo.path())
                .unwrap()
                .discard_captured(&[(Path::new("new.lock"), &b"fresh"[..])])
                .map(|(outcomes, _)| outcomes[0])
                .unwrap(),
            DiscardOutcome::Discarded
        );
        assert!(!repo.path().join("new.lock").exists());
        assert_eq!(status_of(repo.path()), "");
    }
}

/// A byte the caller did not capture is never discarded: not one the working
/// file gained since, and not a staged version the working file does not show.
#[test]
fn discard_captured_change_never_discards_what_was_not_captured() {
    let vcs = git_vcs();

    let moved_on = init_repo();
    fs::write(moved_on.path().join("README.md"), "edited again").unwrap();
    assert_eq!(
        vcs.open(moved_on.path())
            .unwrap()
            .discard_captured(&[(Path::new("README.md"), &b"edited"[..])])
            .map(|(outcomes, _)| outcomes[0])
            .unwrap(),
        DiscardOutcome::ChangedSinceCapture
    );
    assert_eq!(
        fs::read_to_string(moved_on.path().join("README.md")).unwrap(),
        "edited again"
    );

    let staged_apart = init_repo();
    fs::write(staged_apart.path().join("README.md"), "staged").unwrap();
    common::git_in(staged_apart.path(), &["add", "README.md"]);
    fs::write(staged_apart.path().join("README.md"), "edited").unwrap();
    assert_eq!(
        vcs.open(staged_apart.path())
            .unwrap()
            .discard_captured(&[(Path::new("README.md"), &b"edited"[..])])
            .map(|(outcomes, _)| outcomes[0])
            .unwrap(),
        DiscardOutcome::HoldsUncapturedChange
    );
    assert_eq!(
        fs::read_to_string(staged_apart.path().join("README.md")).unwrap(),
        "edited"
    );
    assert_eq!(
        common::git_in(staged_apart.path(), &["show", ":README.md"]),
        "staged",
        "the staged version must survive"
    );
}

// ============================================================================
// RegistrationRepair::DropGone
// ============================================================================

/// A store at `<tmp>/store` with a worktree registered at `<tmp>/wt`.
fn store_with_a_worktree() -> (TempDir, PathBuf, PathBuf) {
    let tmp = common::tempdir().unwrap();
    let store = tmp.path().join("store");
    fs::create_dir(&store).unwrap();
    common::git_in(&store, &["init"]);
    common::git_in(&store, &["config", "user.email", "test@test.com"]);
    common::git_in(&store, &["config", "user.name", "Test"]);
    common::git_in(&store, &["commit", "--allow-empty", "-m", "initial"]);
    let worktree = tmp.path().join("wt");
    common::git_in(
        &store,
        &["worktree", "add", "-b", "wt", worktree.to_str().unwrap()],
    );
    (tmp, store, worktree)
}

fn registers(store: &Path, worktree: &Path) -> bool {
    common::git_in(store, &["worktree", "list", "--porcelain"])
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .any(|registered| Path::new(registered) == worktree)
}

fn drop_gone(store: &Path, checkout: &Path) -> RegistrationPrune {
    let (repaired, _) = git_vcs()
        .linked_in(store, |linked| {
            linked.repair_registrations(repoweave::vcs::RegistrationRepair::DropGone { checkout })
        })
        .unwrap();
    match repaired {
        repoweave::vcs::Repaired::Done => RegistrationPrune::Pruned,
        repoweave::vcs::Repaired::Left(left) => left,
        other => panic!("dropping a registration answered {other:?}"),
    }
}

#[test]
fn prune_drops_the_registration_of_a_removed_worktree() {
    let (_tmp, store, worktree) = store_with_a_worktree();
    fs::remove_dir_all(&worktree).unwrap();

    let outcome = drop_gone(&store, &worktree);

    assert_eq!(outcome, RegistrationPrune::Pruned);
    assert!(!registers(&store, &worktree));
    common::git_in(&store, &["branch", "-d", "wt"]);
}

#[test]
fn prune_keeps_a_locked_registration() {
    let (_tmp, store, worktree) = store_with_a_worktree();
    common::git_in(&store, &["worktree", "lock", worktree.to_str().unwrap()]);
    fs::remove_dir_all(&worktree).unwrap();

    let outcome = drop_gone(&store, &worktree);

    assert_eq!(outcome, RegistrationPrune::Locked);
    assert!(registers(&store, &worktree));
}

#[test]
fn prune_keeps_a_registration_whose_directory_stands() {
    let (_tmp, store, worktree) = store_with_a_worktree();
    fs::remove_file(worktree.join(".git")).unwrap();
    fs::write(worktree.join("work.txt"), "keep").unwrap();
    assert!(
        common::git_in(&store, &["worktree", "list", "--porcelain"]).contains("prunable"),
        "fixture: git calls the registration prunable"
    );

    let outcome = drop_gone(&store, &worktree);

    assert_eq!(outcome, RegistrationPrune::DirectoryPresent);
    assert!(registers(&store, &worktree));
    assert!(worktree.join("work.txt").exists());
}

#[test]
fn prune_of_an_unregistered_path_changes_nothing() {
    let (tmp, store, worktree) = store_with_a_worktree();
    fs::remove_dir_all(&worktree).unwrap();

    let outcome = drop_gone(&store, &tmp.path().join("elsewhere"));

    assert_eq!(outcome, RegistrationPrune::NotRegistered);
    assert!(registers(&store, &worktree));
}

// ============================================================================
// Vcs::stage_paths then Vcs::commit_only: a commit of named paths' working
// content, as `rwv init` makes one
// ============================================================================

fn status(repo: &Path) -> String {
    let out = common::git()
        .args(["status", "--porcelain", "--untracked-files=all"])
        .current_dir(repo)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

fn names_at_head(repo: &Path) -> String {
    common::git_in(repo, &["ls-tree", "-r", "--name-only", "HEAD"])
}

/// Another staged file, an untracked file, and `ours.txt` written for the
/// commit.
fn seed_unrelated_work(p: &Path) {
    fs::write(p.join("staged.txt"), "staged").unwrap();
    common::git_in(p, &["add", "staged.txt"]);
    fs::write(p.join("loose.txt"), "loose").unwrap();
    fs::write(p.join("ours.txt"), "ours").unwrap();
}

fn commit_ours(p: &Path) -> bool {
    let vcs = git_vcs();
    vcs.open(p)
        .unwrap()
        .stage(repoweave::vcs::Staging::Add(&["ours.txt"]))
        .unwrap();
    vcs.commit_only(p, &["ours.txt"], "ours", &[]).unwrap()
}

#[test]
fn a_named_path_commit_leaves_other_staged_edited_and_untracked_work_as_it_was() {
    let dir = init_repo();
    let p = dir.path();
    seed_unrelated_work(p);
    fs::write(p.join("README.md"), "edited").unwrap();
    let parent = common::git_in(p, &["rev-parse", "HEAD"]);

    assert!(commit_ours(p));

    assert_eq!(common::git_in(p, &["rev-parse", "HEAD~1"]), parent);
    assert_eq!(names_at_head(p), "README.md\nours.txt");
    assert_eq!(common::git_in(p, &["show", "HEAD:README.md"]), "init");
    assert_eq!(status(p), " M README.md\nA  staged.txt\n?? loose.txt\n");
}

#[test]
fn a_named_path_commit_before_the_first_commit_leaves_other_staged_work_staged() {
    let dir = common::tempdir().unwrap();
    let p = dir.path();
    common::git_in(p, &["init", "-q", "-b", "main"]);
    common::git_in(p, &["config", "user.email", "test@test.com"]);
    common::git_in(p, &["config", "user.name", "Test"]);
    seed_unrelated_work(p);

    assert!(commit_ours(p));

    assert_eq!(common::git_in(p, &["rev-list", "--count", "HEAD"]), "1");
    assert_eq!(names_at_head(p), "ours.txt");
    assert_eq!(status(p), "A  staged.txt\n?? loose.txt\n");
}

#[cfg(unix)]
#[test]
fn edits_dirty_for_an_untracked_file_prints_choices_that_clear_it() {
    let repo = init_repo();
    let dir = repo.path();
    fs::write(dir.join("notes.txt"), "mine\n").unwrap();
    let vcs = git_vcs();

    let judged = repoweave::diagnosis::dirty(
        vcs.as_ref(),
        &repoweave::views::Views::new(),
        "lib",
        dir,
        vec!["notes.txt".to_owned()],
    )
    .judge(vcs.as_ref());
    let lines: Vec<String> = judged
        .output()
        .choices
        .iter()
        .flat_map(|choice| choice.run.clone())
        .collect();
    assert!(
        lines.iter().any(|line| line.contains("add --all")),
        "{lines:?}"
    );
    assert!(
        lines.iter().all(|line| !line.ends_with("stash push")),
        "{lines:?}"
    );

    let set_aside = lines
        .iter()
        .find(|line| line.contains("stash push --include-untracked"))
        .expect("the set-aside line is printed");
    let words: Vec<&str> = set_aside.split_whitespace().skip(1).collect();
    common::git_in(dir, &words[2..]);
    assert!(common::git_in(dir, &["status", "--porcelain"])
        .trim()
        .is_empty());

    common::git_in(dir, &["stash", "pop"]);
    for printed in ["add --all", "commit --all -m <message>"] {
        let line = lines
            .iter()
            .find(|line| line.ends_with(printed))
            .unwrap_or_else(|| panic!("`{printed}` is printed: {lines:?}"))
            .replace("<message>", "mine");
        let words: Vec<&str> = line.split_whitespace().skip(1).collect();
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(&words[2..])
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{line}: {out:?}");
    }
    assert!(
        common::git_in(dir, &["status", "--porcelain"])
            .trim()
            .is_empty(),
        "the printed commit lines, run as printed, commit the untracked file"
    );
}

/// A failed VCS command is reported as the command line an operator could
/// type, never as a debug-formatted argument list.
#[test]
fn a_failed_command_reads_as_the_line_that_ran() {
    let err = VcsError::command_failed(
        vec!["rebase".to_owned(), "--onto".to_owned(), "a b".to_owned()],
        PathBuf::from("/w/lib"),
        "error: cannot rebase\n".to_owned(),
    );
    assert_eq!(
        err.to_string(),
        "VCS action (git: `git -C /w/lib rebase --onto 'a b'`) failed: error: cannot rebase"
    );
}

fn resolve(dir: &Path, spelled: &str) -> Option<repoweave::vcs::ResolvedRevisionId> {
    git_vcs()
        .open(dir)
        .unwrap()
        .resolve_spelled(&repoweave::vcs::Spelled::in_lock(spelled))
        .unwrap()
}

fn history_merge_conflicts(
    repo: &Path,
    ours: &repoweave::vcs::CommitId,
    theirs: &repoweave::vcs::CommitId,
    derived: &repoweave::vcs::DerivedContentPolicy,
) -> Vec<String> {
    git_vcs()
        .open_store(repo)
        .unwrap()
        .history()
        .merge(ours, theirs, derived)
        .unwrap()
        .conflicts
}

#[test]
fn a_history_merge_under_the_default_policy_still_conflicts_on_a_derived_path() {
    let (_dir, bare, [main, feat]) = diverged_in_a_bare_repo_declaring_a_derived_path();
    assert_eq!(
        history_merge_conflicts(
            &bare,
            &main,
            &feat,
            &repoweave::vcs::DerivedContentPolicy::vcs_default()
        ),
        ["DERIVED"]
    );
}

#[test]
fn a_history_merge_still_conflicts_on_an_undeclared_path_and_writes_no_ref() {
    let (dir, bare, _) = diverged_in_a_bare_repo_declaring_a_derived_path();
    let p = dir.path().join("work");
    fs::write(p.join("OTHER"), "main-other\n").unwrap();
    common::git_in(&p, &["commit", "-qam", "other on main"]);
    common::git_in(&p, &["checkout", "-q", "feat"]);
    fs::write(p.join("OTHER"), "feat-other\n").unwrap();
    common::git_in(&p, &["commit", "-qam", "other on feat"]);
    common::git_in(
        &bare,
        &[
            "fetch",
            "-q",
            p.to_str().unwrap(),
            "main:main",
            "+feat:feat",
        ],
    );
    let refs = common::git_in(&bare, &["for-each-ref"]);
    let tip = |name: &str| {
        repoweave::vcs::CommitId::parse(&common::git_in(&bare, &["rev-parse", name])).unwrap()
    };
    let (main, feat) = (tip("main"), tip("feat"));
    assert_eq!(
        history_merge_conflicts(
            &bare,
            &main,
            &feat,
            &repoweave::vcs::DerivedContentPolicy::keep_incoming(feat.clone())
        ),
        ["OTHER"]
    );
    assert_eq!(common::git_in(&bare, &["for-each-ref"]), refs);
}

fn mktree(repo: &Path, listing: &str) -> String {
    use std::io::Write as _;
    let mut child = common::git()
        .arg("mktree")
        .current_dir(repo)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(listing.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_history_merge_reads_attributes_from_ours_even_when_it_holds_none() {
    let (_dir, bare, [main, feat]) = diverged_in_a_bare_repo_declaring_a_derived_path();
    let listing: String = common::git_in(&bare, &["ls-tree", main.as_str()])
        .lines()
        .filter(|line| !line.ends_with("\t.gitattributes"))
        .map(|line| format!("{line}\n"))
        .collect();
    let tree = mktree(&bare, &listing);
    let ours = repoweave::vcs::CommitId::parse(&common::git_in(
        &bare,
        &[
            "commit-tree",
            &tree,
            "-p",
            main.as_str(),
            "-m",
            "undeclared",
        ],
    ))
    .unwrap();
    assert_eq!(
        history_merge_conflicts(
            &bare,
            &ours,
            &feat,
            &repoweave::vcs::DerivedContentPolicy::keep_incoming(feat.clone())
        ),
        ["DERIVED"]
    );
}

#[test]
fn a_history_merge_in_a_checkout_reads_attributes_from_ours_not_its_files() {
    let (dir, _bare, [_, feat]) = diverged_in_a_bare_repo_declaring_a_derived_path();
    let work = dir.path().join("work");
    let declared = fs::read_to_string(work.join(".gitattributes")).unwrap();
    common::git_in(&work, &["rm", "-q", ".gitattributes"]);
    common::git_in(&work, &["commit", "-qm", "undeclared"]);
    fs::write(work.join(".gitattributes"), declared).unwrap();
    let ours =
        repoweave::vcs::CommitId::parse(&common::git_in(&work, &["rev-parse", "HEAD"])).unwrap();
    assert_eq!(
        history_merge_conflicts(
            &work,
            &ours,
            &feat,
            &repoweave::vcs::DerivedContentPolicy::keep_incoming(feat.clone())
        ),
        ["DERIVED"]
    );
}
