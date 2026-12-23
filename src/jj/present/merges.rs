//! The merges git makes and jj does not: a file renamed on one side, `union`
//! and the operator's own merge drivers. gix, which jj-lib already carries,
//! makes them in-process.

use crate::jj::OrFailed;
use crate::vcs::VcsError;

/// The tree of `theirs` merged into `ours` from `base` as git merges it;
/// `None` where git would stop too.
pub(in crate::jj) fn clean_as_git(
    repo: &gix::Repository,
    base: gix::ObjectId,
    ours: gix::ObjectId,
    theirs: gix::ObjectId,
) -> Result<Option<gix::ObjectId>, VcsError> {
    let options = repo.tree_merge_options().or_failed("merge as git does")?;
    let mut merged = repo
        .merge_trees(base, ours, theirs, Default::default(), options)
        .or_failed("merge as git does")?;
    if merged.has_unresolved_conflicts(gix::merge::tree::TreatAsUnresolved::git()) {
        return Ok(None);
    }
    Ok(Some(
        merged.tree.write().or_failed("merge as git does")?.detach(),
    ))
}
