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

/// The settings [`hide_keep_refs`] adds a value to, each with that value.
pub(in crate::jj) const HIDDEN: [(&str, &str); 2] = [
    ("log.excludeDecoration", "refs/jj/keep"),
    ("transfer.hideRefs", "refs/jj/keep"),
];

/// jj-lib writes `refs/jj/keep/*` and cannot be told another name: git is
/// told to leave them out of decorations and of what a fetch offers.
pub(in crate::jj) fn hide_keep_refs(common_dir: &Path) -> Result<(), VcsError> {
    for (key, value) in HIDDEN {
        let (section, name) = key.split_once('.').expect("a key names a section");
        super::config::add_local(common_dir, section, name, value)?;
    }
    Ok(())
}
