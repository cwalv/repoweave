//! A worktree birth says whether it authored its branch or adopted one that
//! was already there with a `RefOrigin`, never a bool.
//!
//! Rollback deletes a branch only when the birth authored it, so an
//! implementation whose `true` meant the other thing would delete a branch
//! that held someone's commits. Both materialize methods return `RefOrigin`,
//! and the two outcomes are named at every producer and consumer. Pinned by
//! diagnostic code, from an external crate, where every visibility narrower
//! than `pub` looks alike.
//!
//! Residue: this pins the shape of the answer, not which variant a backend
//! returns for which state. That is the behavior tests on `create_on`
//! (adopts a pre-existing branch; authors a new one).

use crate::common;

use common::compile_probe::{assert_fails_with, compile};

#[test]
fn the_harness_can_read_a_worktree_birth_as_a_ref_origin() {
    // Control. Everything below asserts a failure, so a broken rustc
    // invocation would make them all pass for the wrong reason.
    let (compiled, stderr) = compile(
        r#"
        use repoweave::vcs::{
            create_on, Birth, CheckoutFiles, FoundBranch, LinkedCheckouts, RefOrigin, Vcs,
            VcsError,
        };
        use std::path::Path;
        pub fn adopted(vcs: &dyn Vcs, found: &FoundBranch, dest: &Path) -> Result<bool, VcsError> {
            let views = repoweave::views::Views::new();
            Ok(create_on(vcs, &views, found, dest, CheckoutFiles::Written, None)? == RefOrigin::Adopted)
        }
        pub fn authored_unpopulated(
            linked: &dyn LinkedCheckouts,
            found: &FoundBranch,
            dest: &Path,
        ) -> Result<bool, VcsError> {
            let born = linked.create_checkout(dest, Birth::OnBranch(found), CheckoutFiles::Unwritten, None)?;
            match born.ref_origin {
                Some(RefOrigin::Authored) => Ok(true),
                Some(RefOrigin::Adopted) | None => Ok(false),
            }
        }
        "#,
    );
    assert!(compiled, "control snippet must compile; got:\n{stderr}");
}

#[test]
fn a_birth_on_a_branch_does_not_answer_with_a_bool() {
    assert_fails_with(
        "E0308",
        "a worktree birth answers with a RefOrigin",
        r#"
        use repoweave::vcs::{create_on, CheckoutFiles, FoundBranch, Vcs, VcsError};
        use std::path::Path;
        pub fn authored(vcs: &dyn Vcs, found: &FoundBranch, dest: &Path) -> Result<bool, VcsError> {
            create_on(vcs, found, dest, CheckoutFiles::Written)
        }
        "#,
    );
}

#[test]
fn a_born_checkout_s_origin_is_not_a_bool() {
    assert_fails_with(
        "E0308",
        "a created checkout names its branch's origin, never a bool",
        r#"
        use repoweave::vcs::{Birth, CheckoutFiles, FoundBranch, LinkedCheckouts, VcsError};
        use std::path::Path;
        pub fn authored(
            linked: &dyn LinkedCheckouts,
            found: &FoundBranch,
            dest: &Path,
        ) -> Result<Option<bool>, VcsError> {
            Ok(linked
                .create_checkout(dest, Birth::OnBranch(found), CheckoutFiles::Unwritten, None)?
                .ref_origin)
        }
        "#,
    );
}

#[test]
fn an_implementation_cannot_answer_a_worktree_birth_with_a_bool() {
    assert_fails_with(
        "E0053",
        "a backend names whether it authored or adopted, it does not pick a polarity for true",
        r#"
        use repoweave::vcs::{
            Birth, CheckoutFiles, CheckoutView, Checkout, LinkedCheckouts, LinkedRecovered,
            RecordKey, RecoverHow, RegistrationRepair, Removed, Repaired, VcsError,
        };
        use std::path::Path;
        pub struct Backend;
        impl LinkedCheckouts for Backend {
            fn create_checkout(
                &self,
                _dir: &Path,
                _on: Birth<'_>,
                _files: CheckoutFiles,
                _key: Option<&RecordKey>,
            ) -> Result<bool, VcsError> {
                Ok(true)
            }
            fn remove_checkout(
                &self,
                _c: Checkout,
                _seen: &CheckoutView,
                _key: Option<&RecordKey>,
            ) -> Result<Removed, VcsError> {
                unimplemented!()
            }
            fn repair_registrations(&self, _r: RegistrationRepair<'_>) -> Result<Repaired, VcsError> {
                unimplemented!()
            }
            fn recover(&self, _dir: &Path, _how: RecoverHow) -> Result<LinkedRecovered, VcsError> {
                unimplemented!()
            }
        }
        "#,
    );
}

#[test]
fn a_ref_origin_is_not_a_bool() {
    assert_fails_with(
        "E0308",
        "RefOrigin does not coerce to a condition",
        r#"
        use repoweave::vcs::RefOrigin;
        pub fn authored(origin: RefOrigin) -> bool {
            if origin {
                return true;
            }
            false
        }
        "#,
    );
}

#[test]
fn a_ref_origin_cannot_be_made_from_a_bool() {
    assert_fails_with(
        "E0277",
        "RefOrigin has no From<bool>",
        r#"
        use repoweave::vcs::RefOrigin;
        pub fn origin(authored: bool) -> RefOrigin {
            authored.into()
        }
        "#,
    );
}
