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

/// A file as git writes it for a conflict of exactly two sides: the text
/// merge, in the style `merge.conflictStyle` names, `ours` labelled `HEAD`
/// and `theirs` by `subject`. `None` where git would not write markers.
pub(in crate::jj) fn conflict_text(
    repo: &gix::Repository,
    path: &str,
    [base, ours, theirs]: [Option<(gix::index::entry::Mode, gix::ObjectId)>; 3],
    subject: &str,
) -> Result<Option<Vec<u8>>, VcsError> {
    use crate::jj::present::index;
    let tree_of = |side: Option<(gix::index::entry::Mode, gix::ObjectId)>| {
        let entries: index::Entries = side.map(|e| (path.to_owned(), e)).into_iter().collect();
        index::write_tree(repo, &entries)
    };
    let labels = gix::merge::blob::builtin_driver::text::Labels {
        ancestor: Some("base".into()),
        current: Some("HEAD".into()),
        other: Some(subject.into()),
    };
    let options = repo.tree_merge_options().or_failed("merge as git does")?;
    let mut merged = repo
        .merge_trees(
            tree_of(base)?,
            tree_of(ours)?,
            tree_of(theirs)?,
            labels,
            options,
        )
        .or_failed("merge as git does")?;
    let tree = merged.tree.write().or_failed("merge as git does")?;
    let found = repo
        .find_tree(tree)
        .or_failed("read the merge")?
        .lookup_entry_by_path(path)
        .or_failed("read the merge")?;
    Ok(match found {
        Some(entry) => Some(entry.object().or_failed("read the merge")?.detach().data),
        None => None,
    })
}
