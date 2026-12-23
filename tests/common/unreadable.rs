//! Checkouts whose status does not read.

use std::path::{Path, PathBuf};

pub fn corrupt_index(dir: &Path) {
    let index = PathBuf::from(super::git_in(dir, &["rev-parse", "--git-path", "index"]));
    std::fs::write(dir.join(index), "not an index").unwrap();
}

/// What the failed read names after [`status_no_longer_reads`].
#[cfg(not(feature = "jj-engine"))]
pub const UNREAD_BY: &str = "status.showuntrackedfiles";
#[cfg(feature = "jj-engine")]
pub const UNREAD_BY: &str = "index";

/// Make the engine's status of `dir` fail while it still fetches and moves
/// refs. The git engine's fails on a setting of `git status`, under which git
/// still stages and resets; the jj engine asks git for no status.
pub fn status_no_longer_reads(dir: &Path) {
    #[cfg(not(feature = "jj-engine"))]
    super::git_in(
        dir,
        &["config", "status.showUntrackedFiles", "no-such-setting"],
    );
    #[cfg(feature = "jj-engine")]
    corrupt_index(dir);
}
