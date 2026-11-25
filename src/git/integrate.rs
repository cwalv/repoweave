//! `integrate` and `resume` on a git checkout, under the kill bracket.

use super::bracket::{Bracket, Marker};
use super::bring::At;
use crate::vcs::{CheckoutView, Integrated, Integration, Recovered, Resumed, VcsError};

pub(super) fn integrate(
    at: At<'_>,
    seen: &CheckoutView,
    how: Integration,
) -> Result<Integrated, VcsError> {
    let _ = (at, seen, how);
    todo!("integrate")
}

pub(super) fn resume(at: At<'_>, seen: &CheckoutView) -> Result<Resumed, VcsError> {
    let _ = (at, seen);
    todo!("resume")
}

/// `recover(Resolve)` of an interrupted integrate, resume or restore.
pub(super) fn resolve(
    at: At<'_>,
    bracket: Bracket,
    marker: &Marker,
) -> Result<Recovered, VcsError> {
    let _ = (at, bracket, marker);
    todo!("recover an integration")
}
