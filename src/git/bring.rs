//! `bring`, `commit` and `recover` on a git checkout, each under the kill
//! bracket.

use super::bracket::{Bracket, Marker};
use crate::vcs::{
    Annotation, BringPlan, BringTo, Brought, CheckoutView, CommitWhat, Committed, OpRecord,
    RecordKey, RecoverHow, Recovered, VcsError,
};
use std::path::Path;

pub(super) fn plan(
    dir: &Path,
    private_dir: &Path,
    seen: &CheckoutView,
    to: BringTo,
) -> Result<BringPlan, VcsError> {
    let _ = (dir, private_dir, seen, to);
    todo!("plan_bring")
}

pub(super) fn bring(
    dir: &Path,
    private_dir: &Path,
    plan: BringPlan,
    key: Option<&RecordKey>,
) -> Result<Brought, VcsError> {
    let _ = (dir, private_dir, plan, key);
    todo!("bring")
}

pub(super) fn commit(
    dir: &Path,
    private_dir: &Path,
    seen: &CheckoutView,
    what: CommitWhat,
    message: &str,
    notes: &[Annotation],
    key: Option<&RecordKey>,
) -> Result<Committed, VcsError> {
    let _ = (dir, private_dir, seen, what, message, notes, key);
    todo!("commit")
}

pub(super) fn recover(
    dir: &Path,
    private_dir: &Path,
    seen: &CheckoutView,
    how: RecoverHow,
) -> Result<Recovered, VcsError> {
    let _ = (dir, private_dir, seen, how);
    let _: Option<(Bracket, Marker)> = None;
    todo!("recover")
}

pub(super) fn record(store: &Path, key: &RecordKey) -> Result<Option<OpRecord>, VcsError> {
    let _ = (store, key);
    todo!("record")
}

pub(super) fn release(store: &Path, key: &RecordKey) -> Result<crate::vcs::Effect, VcsError> {
    let _ = (store, key);
    todo!("release")
}
