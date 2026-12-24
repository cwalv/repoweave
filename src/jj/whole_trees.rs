//! Every listing of a whole tree. One costs by the size of the repository, not
//! by what a move changes, so tests count them.

use super::OrFailed;
use crate::vcs::VcsError;

#[cfg_attr(test, track_caller)]
pub(super) fn list(
    repo: &gix::Repository,
    tree: gix::ObjectId,
    what: &str,
) -> Result<gix::index::File, VcsError> {
    is_listed();
    repo.index_from_tree(&tree).or_failed(what)
}

/// Said by whoever lists one in another way.
#[cfg_attr(test, track_caller)]
pub(super) fn is_listed() {
    #[cfg(test)]
    count::listed();
}

/// Those of this thread, which is the one a verb lists trees on.
#[cfg(test)]
pub(super) mod count {
    use std::cell::RefCell;
    use std::panic::Location;

    thread_local! {
        static BY: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    #[track_caller]
    pub(in crate::jj) fn listed() {
        let at = Location::caller();
        BY.with_borrow_mut(|by| by.push(format!("{}:{}", at.file(), at.line())));
    }

    /// What `verb` returned, and who listed a whole tree meanwhile.
    pub(in crate::jj) fn during<T>(verb: impl FnOnce() -> T) -> (T, Vec<String>) {
        BY.take();
        let done = verb();
        (done, BY.take())
    }
}
