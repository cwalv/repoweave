//! `.jj` ignores itself. jj-lib does not write this file; the `jj` command
//! does.

use crate::jj::OrFailed;
use crate::vcs::VcsError;
use std::path::Path;

pub(in crate::jj) fn hide(checkout: &Path) -> Result<(), VcsError> {
    let ignore = checkout.join(".jj").join(".gitignore");
    if ignore.exists() {
        return Ok(());
    }
    std::fs::write(&ignore, "/*\n").or_failed("write .jj/.gitignore")
}

/// The command that shows each commit jj-lib keeps from git's collection in
/// the store of `checkout`.
pub(in crate::jj) fn shown_by(checkout: &Path) -> String {
    format!(
        "git -C {} for-each-ref --format=\"%(objectname:short=12) %(subject)\" refs/jj/keep",
        crate::workspace::quoted(checkout)
    )
}

/// jj-lib writes `refs/jj/keep/*` and cannot be told another name: git is
/// told to leave them out of decorations and of what a fetch offers.
pub(in crate::jj) fn hide_keep_refs(common_dir: &Path) -> Result<(), VcsError> {
    for (section, name) in [("log", "excludeDecoration"), ("transfer", "hideRefs")] {
        super::config::add_local(common_dir, section, name, "refs/jj/keep")?;
    }
    Ok(())
}
