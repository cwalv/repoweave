//! The refusal, made before a verb writes anything, for a verb that will
//! commit in a repo where the VCS names no author.

use crate::vcs::{Action, CommitIn, Vcs};
use std::path::Path;

/// Refuse when any of `repos`, the checkouts `verb` will commit in, has no
/// author for a commit made there. The refusal names each such repo and what
/// sets its author.
pub(crate) fn require<'a>(
    verb: &str,
    repos: impl IntoIterator<Item = (&'a dyn Vcs, &'a Path)>,
) -> anyhow::Result<()> {
    let mut lacking = Vec::new();
    for (vcs, dir) in repos {
        let named = vcs.has_commit_identity(CommitIn::Repo(dir)).map_err(|e| {
            crate::untokened!(
                EnvironmentPassthrough,
                "failed to read the commit identity in {}: {e:#}",
                dir.display()
            )
        })?;
        if !named {
            lacking.push(format!(
                "  {}:\n  {}",
                dir.display(),
                crate::vcs::spelled_in(vcs, Action::SetCheckoutIdentity, dir)
            ));
        }
    }
    if lacking.is_empty() {
        return Ok(());
    }
    Err(crate::untokened!(
        Owed,
        "`rwv {verb}` commits where no author is configured, so it would stop half way. \
         Nothing was changed. Set an author where it commits, then run it again:\n{}",
        lacking.join("\n")
    ))
}
