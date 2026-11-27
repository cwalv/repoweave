//! The branch model's observation and ref-type surface.
//!
//! What these tests are for, stated once so the shape is not mistaken for
//! ceremony:
//!
//!   1. **"Which ref is this checkout on."** The suite had no assertion of
//!      that shape at all — the fetch-detach test asserts `rev-parse HEAD`
//!      equality against a fixture that pre-detached the repo, so it cannot
//!      see a detach. `head_attachment` gives that question a type, and
//!      every test here that touches ref state asserts against it.
//!   2. **Four states, not one `None`.** `current_ref` collapsed "on a
//!      branch" / "unborn" / "detached" / "not a repo at all" into a single
//!      `Ok(None)`. Each is pinned separately below, including the two that
//!      are errors rather than states.
//!   3. **Adversarial, not happy-path.** A witness whose repo moved under
//!      it, a MOVE onto a repo stopped mid-bisect, a create that finds the
//!      branch already there, a remote whose HEAD is unset or malformed.
//!      Those are the cases the shipped code got wrong.
//!
//! Type-level invariants (no cross-type comparison, no `as_str()`
//! laundering, no forged witness) are enforced by `compile_fail` doctests
//! on the types and pinned by error code in
//! `tests/source/branch_model_compile_fail_test.rs`.

use repoweave::git::git_vcs;
use repoweave::manifest::{ProjectName, WorkweaveId, WorkweaveName};
use repoweave::op_state::SavepointKey;
use repoweave::vcs::{
    EphemeralRefName, HeadAttachment, MidOperation, RawRefName, RefNameError, ResolvedRevisionId,
    TrackingRef, VcsError, VcsErrorKind,
};
use std::path::Path;
use tempfile::TempDir;

use crate::common;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// A repo with no commits: HEAD is symbolic and points at an unborn branch.
fn empty_repo() -> TempDir {
    let dir = common::tempdir().unwrap();
    common::git_in(dir.path(), &["init"]);
    common::git_in(dir.path(), &["config", "user.email", "test@test.com"]);
    common::git_in(dir.path(), &["config", "user.name", "Test"]);
    dir
}

/// The handle of a remote git names `origin`, as the seam hands one out.
fn a_remote_named_origin() -> repoweave::vcs::RemoteHandle {
    let dir = empty_repo();
    common::git_in(
        dir.path(),
        &["remote", "add", "origin", "file:///nowhere/origin.git"],
    );
    repoweave::views::Views::new()
        .store(&*git_vcs(), dir.path())
        .map(|view| view.recorded_urls())
        .unwrap()
        .pop()
        .expect("the remote just added")
        .remote
}

/// A repo with one commit on `main`.
fn repo_with_commit() -> TempDir {
    let dir = empty_repo();
    commit(dir.path(), "one", "1");
    dir
}

/// Commit `content` to `file` in `repo` and return the resulting tip.
fn commit(repo: &Path, file: &str, content: &str) -> ResolvedRevisionId {
    std::fs::write(repo.join(file), content).unwrap();
    common::git_in(repo, &["add", "."]);
    common::git_in(repo, &["commit", "-m", file]);
    repoweave::views::Views::new()
        .head(&*git_vcs(), repo)
        .unwrap()
}

/// The branch HEAD is on, as git itself reports it — the independent
/// oracle the `head_attachment` assertions are checked against.
fn git_says_branch(repo: &Path) -> Option<String> {
    let out = common::git()
        .args(["symbolic-ref", "--short", "HEAD"])
        .current_dir(repo)
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).unwrap().trim().to_owned())
}

// ---------------------------------------------------------------------------
// §4.5 — "no current branch" is not one state
// ---------------------------------------------------------------------------

#[test]
fn head_attachment_reports_the_branch_a_checkout_is_on() {
    let repo = repo_with_commit();

    let observed = repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap();

    match &observed {
        HeadAttachment::Attached(a) => {
            assert_eq!(a.to_string(), "main");
            assert_eq!(a.repo(), repo.path(), "witness carries its provenance");
        }
        other => panic!("expected Attached, got {other:?}"),
    }
    assert_eq!(
        observed.to_string(),
        "on branch 'main'",
        "the rendering is the operator-facing half of the assertion shape"
    );
    assert_eq!(git_says_branch(repo.path()).as_deref(), Some("main"));
}

#[test]
fn head_attachment_reports_unborn_separately_from_attached() {
    let repo = empty_repo();

    match repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap()
    {
        HeadAttachment::Unborn(u) => {
            // `symbolic-ref` succeeds here, so the state is reportable
            // rather than merely diagnosable.
            assert_eq!(u.name().as_str(), "main");
            assert_eq!(u.repo(), repo.path());
        }
        other => panic!("expected Unborn, got {other:?}"),
    }
}

#[test]
fn head_attachment_reports_detached_separately_from_unborn() {
    let repo = repo_with_commit();
    let tip = repoweave::views::Views::new()
        .head(&*git_vcs(), repo.path())
        .unwrap();
    common::git_in(repo.path(), &["checkout", "--detach", tip.id().as_str()]);

    match repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap()
    {
        HeadAttachment::Detached(d) => {
            assert_eq!(d.at(), &tip);
            assert_eq!(d.repo(), repo.path());
        }
        other => panic!("expected Detached, got {other:?}"),
    }
    assert_eq!(
        git_says_branch(repo.path()),
        None,
        "fixture really is detached"
    );
}

#[test]
fn head_attachment_names_the_branch_not_the_shortest_unambiguous_ref() {
    // `git symbolic-ref --short HEAD` answers with the shortest name that
    // is unambiguous *among all refs*, so a tag of the same name turns
    // `main` into `heads/main`. Every witness minted in the repo would then
    // carry a value that is not a branch name and does not round-trip.
    let repo = repo_with_commit();
    common::git_in(repo.path(), &["tag", "main"]);
    assert_eq!(
        common::git_in(repo.path(), &["symbolic-ref", "--short", "HEAD"]),
        "heads/main",
        "fixture really is ambiguous; without this the test proves nothing"
    );

    let observed = repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap();

    assert_eq!(observed.to_string(), "on branch 'main'");
    let HeadAttachment::Attached(a) = &observed else {
        panic!("expected Attached, got {observed:?}");
    };
    // The round trip is the property that matters: the name a witness
    // carries has to be resolvable as a branch.
    assert!(
        repoweave::views::Views::new()
            .store(&*git_vcs(), a.repo())
            .map(|view| view.resolved_tip(&RawRefName::new("main")))
            .unwrap()
            .is_some(),
        "the observed name must resolve under refs/heads/"
    );
}

#[test]
fn a_symbolic_head_that_names_no_branch_is_an_error_not_an_attachment() {
    // HEAD can be pointed outside `refs/heads/` by hand. That is none of
    // the three attachment states, and reporting it as an attachment would
    // put a non-branch name into a witness — the same corruption the
    // abbreviation caused, arriving by a different route.
    let repo = repo_with_commit();
    common::git_in(repo.path(), &["symbolic-ref", "HEAD", "refs/foo/bar"]);

    let err = repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap_err();
    assert_eq!(err.kind(), VcsErrorKind::Failed);
    assert!(
        err.to_string().contains("refs/foo/bar"),
        "the error should name what it found, got: {err}"
    );
}

#[test]
fn head_attachment_on_a_non_repo_is_not_a_detached_head() {
    // The shipped `current_ref` returned `Ok(None)` here, which is why
    // `rwv push` reported "stands on no branch" for a directory with no
    // git in it at all.
    let dir = common::tempdir().unwrap();

    match repoweave::views::Views::new().attachment(&*git_vcs(), dir.path()) {
        Err(VcsError::Open {
            repo: p,
            failure: repoweave::vcs::OpenFailure::NotACheckout,
        }) => assert_eq!(p, dir.path()),
        other => panic!("expected NotARepo, got {other:?}"),
    }
}

#[test]
fn head_attachment_kinds_are_distinguishable_in_json_output() {
    // Doctor / push / lock all report through the `--json` surface; the
    // point of the split is lost if the wire form re-collapses it.
    let dir = common::tempdir().unwrap();
    let err = repoweave::views::Views::new()
        .attachment(&*git_vcs(), dir.path())
        .unwrap_err();
    assert_eq!(err.kind(), VcsErrorKind::NotACheckout);
}

#[test]
fn the_head_commit_of_an_unborn_branch_is_refused_naming_the_branch() {
    let repo = empty_repo();

    let err = repoweave::views::Views::new()
        .head(&*git_vcs(), repo.path())
        .unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("unborn HEAD") && text.contains("on branch 'main'"),
        "expected the unborn message to name the branch, got: {text}"
    );
}

// ---------------------------------------------------------------------------
// §4.3 — MOVE takes a witness, and the witness carries its repo
// ---------------------------------------------------------------------------

#[test]
fn advance_attached_ref_moves_the_ref_the_checkout_is_on() {
    let repo = repo_with_commit();
    let base = repoweave::views::Views::new()
        .head(&*git_vcs(), repo.path())
        .unwrap();

    // Build a target commit on a side branch, then come back to main.
    common::git_in(repo.path(), &["checkout", "-b", "side"]);
    let target = commit(repo.path(), "two", "2");
    common::git_in(repo.path(), &["checkout", "main"]);

    let HeadAttachment::Attached(witness) = repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap()
    else {
        panic!("fixture should be attached");
    };
    git_vcs().advance_attached_ref(&witness, &target).unwrap();

    // Which ref is this checkout on? Still `main` — a MOVE does not change
    // the attachment, which is the whole of R1.
    let after = repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap();
    assert_eq!(after.to_string(), "on branch 'main'");
    assert_eq!(
        repoweave::views::Views::new()
            .head(&*git_vcs(), repo.path())
            .unwrap(),
        target
    );
    assert_ne!(target, base);
}

#[test]
fn advance_attached_ref_refuses_a_witness_whose_repo_moved_under_it() {
    let repo = repo_with_commit();
    common::git_in(repo.path(), &["checkout", "-b", "side"]);
    let target = commit(repo.path(), "two", "2");
    common::git_in(repo.path(), &["checkout", "main"]);

    let HeadAttachment::Attached(witness) = repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap()
    else {
        panic!("fixture should be attached");
    };

    // Something else moves the repo between observation and consumption —
    // the TOCTOU form of the cross-repo pass.
    common::git_in(repo.path(), &["checkout", "side"]);

    match git_vcs().advance_attached_ref(&witness, &target) {
        Err(VcsError::StaleRefWitness {
            repo: r,
            expected,
            observed,
        }) => {
            assert_eq!(r, repo.path());
            assert_eq!(expected, "on branch 'main'");
            assert_eq!(observed, "on branch 'side'");
        }
        other => panic!("expected StaleRefWitness, got {other:?}"),
    }
}

#[test]
fn advance_attached_ref_refuses_a_witness_for_a_repo_that_became_detached() {
    let repo = repo_with_commit();
    let base = repoweave::views::Views::new()
        .head(&*git_vcs(), repo.path())
        .unwrap();
    common::git_in(repo.path(), &["checkout", "-b", "side"]);
    let target = commit(repo.path(), "two", "2");
    common::git_in(repo.path(), &["checkout", "main"]);

    let HeadAttachment::Attached(witness) = repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap()
    else {
        panic!("fixture should be attached");
    };
    common::git_in(repo.path(), &["checkout", "--detach", base.id().as_str()]);

    // This is the shape that landed commits on nothing: a phase detaches a
    // repo while a later phase still holds a witness for it.
    let err = git_vcs()
        .advance_attached_ref(&witness, &target)
        .unwrap_err();
    assert_eq!(err.kind(), VcsErrorKind::StaleRefWitness);
    assert_eq!(
        repoweave::views::Views::new()
            .head(&*git_vcs(), repo.path())
            .unwrap(),
        base,
        "the refusal is a refusal: nothing moved"
    );
}

#[test]
fn a_witness_from_one_repo_cannot_move_another() {
    // The cross-repo pass has no runtime form to test: the witness carries
    // its repo and the MOVE takes no independent path, so the only way to
    // name a second repo is a witness for THAT repo. What is testable is
    // that the target really is derived from the witness.
    let repo_a = repo_with_commit();
    let repo_b = repo_with_commit();
    common::git_in(repo_b.path(), &["checkout", "-b", "side"]);
    let b_target = commit(repo_b.path(), "two", "2");
    common::git_in(repo_b.path(), &["checkout", "main"]);

    let HeadAttachment::Attached(witness_a) = repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo_a.path())
        .unwrap()
    else {
        panic!("fixture should be attached");
    };

    // `b_target` is not an object in repo A at all, so the MOVE derived from
    // witness A fails against A rather than quietly advancing B.
    assert!(git_vcs()
        .advance_attached_ref(&witness_a, &b_target)
        .is_err());
    assert_eq!(
        repoweave::views::Views::new()
            .attachment(&*git_vcs(), repo_b.path())
            .unwrap()
            .to_string(),
        "on branch 'main'"
    );
    assert_ne!(
        repoweave::views::Views::new()
            .head(&*git_vcs(), repo_b.path())
            .unwrap(),
        b_target
    );
}

#[test]
fn advance_attached_ref_refuses_a_non_fast_forward() {
    let repo = repo_with_commit();
    let base = repoweave::views::Views::new()
        .head(&*git_vcs(), repo.path())
        .unwrap();
    common::git_in(repo.path(), &["checkout", "-b", "side"]);
    common::git_in(repo.path(), &["reset", "--hard", base.id().as_str()]);
    let divergent = commit(repo.path(), "side-only", "s");
    common::git_in(repo.path(), &["checkout", "main"]);
    let _ = commit(repo.path(), "main-only", "m");
    let main_tip = repoweave::views::Views::new()
        .head(&*git_vcs(), repo.path())
        .unwrap();

    let HeadAttachment::Attached(witness) = repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap()
    else {
        panic!("fixture should be attached");
    };
    assert!(git_vcs()
        .advance_attached_ref(&witness, &divergent)
        .is_err());
    assert_eq!(
        repoweave::views::Views::new()
            .head(&*git_vcs(), repo.path())
            .unwrap(),
        main_tip
    );
}

// ---------------------------------------------------------------------------
// §3.6 — the mid-operation precondition on detached MOVEs
// ---------------------------------------------------------------------------

#[test]
fn advance_detached_head_moves_a_detached_head() {
    let repo = repo_with_commit();
    let base = repoweave::views::Views::new()
        .head(&*git_vcs(), repo.path())
        .unwrap();
    let target = commit(repo.path(), "two", "2");
    common::git_in(repo.path(), &["checkout", "--detach", base.id().as_str()]);

    let HeadAttachment::Detached(witness) = repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap()
    else {
        panic!("fixture should be detached");
    };
    git_vcs().advance_detached_head(&witness, &target).unwrap();

    // Still detached: moving a detached HEAD is a MOVE, not an ATTACH.
    match repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap()
    {
        HeadAttachment::Detached(d) => assert_eq!(d.at(), &target),
        other => panic!("expected Detached, got {other:?}"),
    }
}

#[test]
fn advance_detached_head_refuses_a_repo_stopped_mid_bisect() {
    // `Detached` collapses "rwv detached this at a lock SHA" with "the
    // operator is mid-bisect". Only the first is rwv's to move, and the
    // shipped detection did not look for a bisect at all.
    let repo = repo_with_commit();
    let base = repoweave::views::Views::new()
        .head(&*git_vcs(), repo.path())
        .unwrap();
    let mid = commit(repo.path(), "two", "2");
    let tip = commit(repo.path(), "three", "3");

    common::git_in(repo.path(), &["bisect", "start"]);
    common::git_in(repo.path(), &["bisect", "bad", tip.id().as_str()]);
    common::git_in(repo.path(), &["bisect", "good", base.id().as_str()]);

    let bisect_position = repoweave::views::Views::new()
        .head(&*git_vcs(), repo.path())
        .unwrap();
    let HeadAttachment::Detached(witness) = repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap()
    else {
        panic!("a bisect leaves HEAD detached");
    };

    match git_vcs().advance_detached_head(&witness, &mid) {
        Err(VcsError::MidOperation { repo: r, operation }) => {
            assert_eq!(r, repo.path());
            assert_eq!(
                operation,
                MidOperation::Bisect,
                "the refusal names the operation"
            );
        }
        other => panic!("expected MidOperation, got {other:?}"),
    }
    assert_eq!(
        repoweave::views::Views::new()
            .head(&*git_vcs(), repo.path())
            .unwrap(),
        bisect_position,
        "the operator's bisect position survives the refusal"
    );
}

#[test]
fn mid_operation_sees_a_bisect_that_mid_op_cannot() {
    let repo = repo_with_commit();
    let base = repoweave::views::Views::new()
        .head(&*git_vcs(), repo.path())
        .unwrap();
    let _ = commit(repo.path(), "two", "2");
    let tip = commit(repo.path(), "three", "3");
    common::git_in(repo.path(), &["bisect", "start"]);
    common::git_in(repo.path(), &["bisect", "bad", tip.id().as_str()]);
    common::git_in(repo.path(), &["bisect", "good", base.id().as_str()]);

    assert_eq!(
        repoweave::views::Views::new().mid_operation(&*git_vcs(), repo.path()),
        Some(MidOperation::Bisect)
    );
    assert!(
        repoweave::views::Views::new()
            .mid_op(&*git_vcs(), repo.path())
            .is_none(),
        "a bisect has no conflict-resume path, so it is not a ConflictOp — \
         which is exactly why the precondition needs its own accessor"
    );
}

#[test]
fn mid_operation_is_none_in_a_clean_repo() {
    let repo = repo_with_commit();
    assert_eq!(
        repoweave::views::Views::new().mid_operation(&*git_vcs(), repo.path()),
        None
    );
}

#[test]
fn advance_detached_head_refuses_a_stale_witness() {
    let repo = repo_with_commit();
    let base = repoweave::views::Views::new()
        .head(&*git_vcs(), repo.path())
        .unwrap();
    let target = commit(repo.path(), "two", "2");
    common::git_in(repo.path(), &["checkout", "--detach", base.id().as_str()]);

    let HeadAttachment::Detached(witness) = repoweave::views::Views::new()
        .attachment(&*git_vcs(), repo.path())
        .unwrap()
    else {
        panic!("fixture should be detached");
    };
    // Someone reattaches between observation and consumption.
    common::git_in(repo.path(), &["checkout", "main"]);

    let err = git_vcs()
        .advance_detached_head(&witness, &target)
        .unwrap_err();
    assert_eq!(err.kind(), VcsErrorKind::StaleRefWitness);
    assert_eq!(
        repoweave::views::Views::new()
            .attachment(&*git_vcs(), repo.path())
            .unwrap()
            .to_string(),
        "on branch 'main'"
    );
}

// ---------------------------------------------------------------------------
// §4.2 — TrackingRef::parse and §8.8's rejections
// ---------------------------------------------------------------------------

#[test]
fn tracking_ref_accepts_a_branch_name() {
    let t = TrackingRef::parse(RawRefName::new("main")).unwrap();
    assert_eq!(t.to_string(), "main");
    assert_eq!(t.local_counterpart().as_str(), "main");

    let nested = TrackingRef::parse(RawRefName::new("release/1.x")).unwrap();
    assert_eq!(nested.to_string(), "release/1.x");
}

#[test]
fn tracking_ref_rejects_commit_id_shaped_input() {
    // `version:` declares what to TRACK; the lock records where you ARE.
    for pin in [
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "deadbeef",
        "0123456",
    ] {
        match TrackingRef::parse(RawRefName::new(pin)) {
            Err(RefNameError::ShaShaped(s)) => assert_eq!(s, pin),
            other => panic!("expected ShaShaped for {pin:?}, got {other:?}"),
        }
    }
}

#[test]
fn tracking_ref_accepts_short_hex_words_that_are_plausible_branch_names() {
    // The rejection is a shape heuristic with a stated floor, not "contains
    // hex digits". Below git's abbreviation floor these are just words.
    for word in ["cafe", "beef", "dad"] {
        assert!(
            TrackingRef::parse(RawRefName::new(word)).is_ok(),
            "{word} should parse"
        );
    }
}

#[test]
fn tracking_ref_rejects_tag_shaped_input() {
    for tag in ["v1.0", "v1.2.3", "v0.3.4-rc1"] {
        match TrackingRef::parse(RawRefName::new(tag)) {
            Err(RefNameError::TagShaped(s)) => assert_eq!(s, tag),
            other => panic!("expected TagShaped for {tag:?}, got {other:?}"),
        }
    }
}

#[test]
fn tracking_ref_rejects_names_git_itself_would_refuse() {
    for (name, why) in [
        ("", "empty"),
        ("feat/../etc", "dot dot"),
        ("has space", "space"),
        ("caret^", "caret"),
        ("tilde~1", "tilde"),
        ("colon:name", "colon"),
        ("star*", "glob"),
        ("trailing/", "trailing slash"),
        ("/leading", "leading slash"),
        ("double//slash", "empty component"),
        ("ends.", "trailing dot"),
        (".hidden", "dot-leading component"),
        ("feat/.hidden", "dot-leading component"),
        ("branch.lock", "reflog-name collision"),
        ("@", "bare @"),
        ("at@{0}", "reflog syntax"),
    ] {
        assert!(
            TrackingRef::parse(RawRefName::new(name)).is_err(),
            "{name:?} should be rejected ({why})"
        );
    }
}

#[test]
fn tracking_ref_projections_are_named_not_implicit() {
    let t = TrackingRef::parse(RawRefName::new("main")).unwrap();

    // Two different questions, two different projections. Neither is an
    // identity, and each has a function whose doc states the assumption.
    assert_eq!(t.local_counterpart().as_str(), "main");
    let remote = t.on_remote();
    assert_eq!(remote.branch(), "main");
    assert_eq!(remote.to_string(), "main on the remote");
}

// ---------------------------------------------------------------------------
// §3.5 / §4.2 — EphemeralRefName::mint
// ---------------------------------------------------------------------------

#[test]
fn ephemeral_names_are_flat_and_derived_from_the_identity_alone() {
    let name = EphemeralRefName::mint(
        &WorkweaveId {
            project: ProjectName::new("foundations").unwrap(),
            name: WorkweaveName::new("fix-42").unwrap(),
        }
        .flat(),
    );
    assert_eq!(name.to_string(), "foundations--fix-42");
    assert_eq!(name.to_raw().as_str(), "foundations--fix-42");
    assert!(
        !name.to_string().contains('/'),
        "no third component: nothing read it, and three sites disagreed \
         about what it should be"
    );
}

#[test]
fn the_ephemeral_name_spells_the_directory_name() {
    // The workweave directory and its ephemeral branch are both named by the
    // identity's flat address. Pinned so `mint` cannot start transforming it
    // and give one workweave two spellings.
    let id = WorkweaveId {
        project: ProjectName::new("chatly/web-app").unwrap(),
        name: WorkweaveName::new("fix-42").unwrap(),
    };
    assert_eq!(
        EphemeralRefName::mint(&id.flat()).to_string(),
        id.flat().as_str()
    );
}

#[test]
fn ephemeral_name_minting_rejects_the_pair_that_used_to_collide() {
    // Project `p` + workweave `x--y` and project `p--x` + workweave `y` used
    // to mint the same name ("p--x--y") because mint validated neither
    // input. Resolved at the constructor boundary rather than left as a
    // legibility problem: `--` is refused in both a project name and a
    // workweave name, so neither half of the colliding pair can be
    // constructed, and mint never sees them.
    assert!(ProjectName::new("p--x").is_err());
    assert!(WorkweaveName::new("x--y").is_err());
}

// ---------------------------------------------------------------------------
// §4.2 — RemoteDefaultBranch: the absence is explicit
// ---------------------------------------------------------------------------

#[test]
fn remote_default_branch_is_none_when_origin_head_is_unset() {
    // The shipped implementation fabricated "main" here, so the publish
    // gate compared an observation against an invention.
    let repo = repo_with_commit();
    let origin = a_remote_named_origin();
    assert!(git_vcs()
        .remote_default_branch(repo.path(), &origin)
        .unwrap()
        .is_none());
}

#[test]
fn remote_default_branch_reads_the_symref_when_it_is_set() {
    let repo = repo_with_commit();
    common::git_in(repo.path(), &["branch", "trunk"]);
    common::git_in(
        repo.path(),
        &[
            "update-ref",
            "refs/remotes/origin/trunk",
            "refs/heads/trunk",
        ],
    );
    common::git_in(
        repo.path(),
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );

    let origin = a_remote_named_origin();
    let observed = git_vcs()
        .remote_default_branch(repo.path(), &origin)
        .unwrap();
    let observed = observed.expect("symref is set");
    assert_eq!(observed.to_string(), "trunk");
    assert_eq!(
        observed.local_counterpart().as_str(),
        "trunk",
        "the publish gate compares through a named projection, not a cast"
    );
}

#[test]
fn remote_default_branch_is_none_for_a_symref_outside_the_remote_namespace() {
    // A malformed symref is an absence, never a default. This is reachable
    // for real: `git remote set-head` is not the only way `origin/HEAD` gets
    // written, and a hand-written one can point anywhere.
    let repo = repo_with_commit();
    common::git_in(
        repo.path(),
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/heads/main",
        ],
    );

    let origin = a_remote_named_origin();
    assert!(
        git_vcs()
            .remote_default_branch(repo.path(), &origin)
            .unwrap()
            .is_none(),
        "a symref pointing outside the remote namespace names no default — \
         and there is no fallback to invent one"
    );
    // The rule's exhaustive cases (empty target, empty branch, malformed
    // branch) are unit-tested against `from_symref_target` in `src/vcs.rs`,
    // where the rule lives.
}

#[test]
fn remote_default_branch_on_a_non_repo_is_an_error_not_an_absence() {
    let dir = common::tempdir().unwrap();
    let origin = a_remote_named_origin();
    match git_vcs().remote_default_branch(dir.path(), &origin) {
        Err(VcsError::Open {
            repo: p,
            failure: repoweave::vcs::OpenFailure::NotACheckout,
        }) => assert_eq!(p, dir.path()),
        other => panic!("expected NotARepo, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// §4.3 — listings are report-only by type
// ---------------------------------------------------------------------------

#[test]
fn listings_return_observed_names() {
    let repo = repo_with_commit();
    common::git_in(repo.path(), &["branch", "p--ww"]);
    common::git_in(repo.path(), &["branch", "p--other"]);
    common::git_in(repo.path(), &["branch", "unrelated"]);
    // A tag sharing a branch name, because `%(refname:short)` renders that
    // branch as `heads/p--ww` — not a branch name, not matched by the
    // prefix a caller asks for, and not resolvable under refs/heads/. A
    // fixture without the collision cannot see the difference.
    common::git_in(repo.path(), &["tag", "p--ww"]);
    // Nested too: `lstrip=2` must drop exactly `refs/heads/`, no more.
    common::git_in(repo.path(), &["branch", "p--deep/inner"]);

    let mut all: Vec<String> = repoweave::views::Views::new()
        .store(&*git_vcs(), repo.path())
        .map(|view| view.branches.keys().cloned().collect::<Vec<_>>())
        .unwrap()
        .iter()
        .map(|n| n.as_str().to_owned())
        .collect();
    all.sort();
    assert_eq!(
        all,
        ["main", "p--deep/inner", "p--other", "p--ww", "unrelated"]
    );

    let mut prefixed: Vec<String> = repoweave::views::Views::new()
        .store(&*git_vcs(), repo.path())
        .map(|view| view.names_starting("p--"))
        .unwrap()
        .iter()
        .map(|n| n.as_str().to_owned())
        .collect();
    prefixed.sort();
    assert_eq!(
        prefixed,
        ["p--deep/inner", "p--other", "p--ww"],
        "\"starting with the prefix\" means exactly that: the shipped glob \
         required a slash and matched none of these, and a `<prefix>*` \
         pattern would still drop the nested one"
    );

    // Every name a listing reports has to be usable as a branch name, or
    // "what is left over" reads as "these do not exist".
    for name in &prefixed {
        assert!(
            repoweave::views::Views::new()
                .store(&*git_vcs(), repo.path())
                .map(|view| view.resolved_tip(&RawRefName::new(name.clone())))
                .unwrap()
                .is_some(),
            "listed name {name:?} does not resolve under refs/heads/"
        );
    }
}

#[test]
fn listing_a_prefix_with_no_matches_is_empty_not_an_error() {
    let repo = repo_with_commit();
    assert!(repoweave::views::Views::new()
        .store(&*git_vcs(), repo.path())
        .map(|view| view.names_starting("nothing--"))
        .unwrap()
        .is_empty());
}

// ---------------------------------------------------------------------------
// The canonical-form check that replaced the unchecked constructor
// ---------------------------------------------------------------------------

#[test]
fn resolved_revisions_from_ref_resolution_are_canonical_by_construction() {
    let sha1 = "a".repeat(40);
    let sha256 = "b".repeat(64);
    assert_eq!(
        ResolvedRevisionId::from_rev_parse_output(&sha1).map(|r| r.id().as_str().to_owned()),
        Some(sha1.clone())
    );
    assert!(ResolvedRevisionId::from_rev_parse_output(&sha256).is_some());
    // Trailing newline from command output is tolerated; everything else
    // that is not a canonical object name is refused rather than asserted
    // away by a doc comment.
    assert!(ResolvedRevisionId::from_rev_parse_output(&format!("{sha1}\n")).is_some());
    for bad in [
        "",
        "abc1234",
        "not-a-sha",
        "refs/rwv/pre-op/op-1",
        &"A".repeat(40),
        &"a".repeat(39),
        &"a".repeat(41),
        &"g".repeat(40),
    ] {
        assert!(
            ResolvedRevisionId::from_rev_parse_output(bad).is_none(),
            "{bad:?} is not a canonical commit id"
        );
    }
}

fn key(op: &str) -> SavepointKey {
    SavepointKey::Op(op.parse().unwrap())
}

#[test]
fn a_filed_savepoint_is_read_back_by_its_key() {
    let repo = repo_with_commit();
    let head = repoweave::views::Views::new()
        .head(&*git_vcs(), repo.path())
        .unwrap();

    let filed = git_vcs()
        .open_store(repo.path())
        .unwrap()
        .file_savepoints(
            &key("op-1"),
            &[repoweave::vcs::SavepointFiling::checkout(
                repo.path(),
                &git_vcs().open(repo.path()).unwrap().view().unwrap(),
            )],
        )
        .unwrap();
    let mut view = repoweave::vcs::StoreView::default();
    view.apply(&filed);
    assert_eq!(view.saved_tip(&key("op-1")), Some(head.clone()));
    assert_eq!(
        repoweave::views::Views::new()
            .store(&*git_vcs(), repo.path())
            .ok()
            .and_then(|view| view.saved_tip(&key("op-1"))),
        Some(head)
    );
    assert!(
        common::savepoint::checkout_tip(repo.path(), "op-1").is_some(),
        "the ref is on disk, not merely planned"
    );
    assert_eq!(
        repoweave::views::Views::new()
            .store(&*git_vcs(), repo.path())
            .ok()
            .and_then(|view| view.saved_tip(&key("absent"))),
        None
    );
}
