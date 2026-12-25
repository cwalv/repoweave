//! Every file read to learn whether it holds what a commit has. Tests count
//! them.

use std::path::Path;

/// Said by whoever reads one.
pub(super) fn is_read(_at: &Path) {
    #[cfg(test)]
    count::read(_at);
}

/// Those of this thread.
#[cfg(test)]
pub(super) mod count {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};

    thread_local! {
        static ALL: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    }

    pub(in crate::jj) fn read(at: &Path) {
        ALL.with_borrow_mut(|all| all.push(at.to_owned()));
    }

    /// What `verb` returned, and the files read meanwhile.
    #[cfg(unix)]
    pub(in crate::jj) fn during<T>(verb: impl FnOnce() -> T) -> (T, Vec<PathBuf>) {
        ALL.take();
        let done = verb();
        (done, ALL.take())
    }
}
