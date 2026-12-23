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
