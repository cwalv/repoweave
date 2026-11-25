//! Abort's `plan_restore` and `restore` on a git store.

use crate::op_state::SavepointKey;
use crate::vcs::{RestoreConsent, RestorePlan, RestoreTarget, Restored, VcsError};
use std::path::Path;

pub(super) fn plan(
    run_in: &Path,
    key: &SavepointKey,
    targets: Vec<RestoreTarget>,
) -> Result<RestorePlan, VcsError> {
    let _ = (run_in, key, targets);
    todo!("plan_restore")
}

pub(super) fn restore(
    run_in: &Path,
    plan: RestorePlan,
    consent: &RestoreConsent,
) -> Result<Restored, VcsError> {
    let _ = (run_in, plan, consent);
    todo!("restore")
}
