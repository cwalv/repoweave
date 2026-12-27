//! Which members of a manifest a verb acts on.

use crate::manifest::{RepoPath, Role};
use crate::selector::RepoFilter;

/// The members `--role` and `--repo` name. Decided once, where the flags
/// are parsed; every step of the verb asks it.
#[derive(Debug, Clone)]
pub struct MemberSelection {
    filter: RepoFilter,
    only: Option<std::collections::BTreeSet<RepoPath>>,
}

impl MemberSelection {
    pub fn new(filter: RepoFilter) -> Self {
        Self { filter, only: None }
    }

    /// Exactly `members`, by the operation that moved them: the verb acts on
    /// these and still keeps the workspace's state for every member.
    pub fn only(members: &[RepoPath]) -> Self {
        Self {
            filter: RepoFilter::every_member(),
            only: Some(members.iter().cloned().collect()),
        }
    }

    pub fn filter(&self) -> &RepoFilter {
        &self.filter
    }

    /// Whether `--role` / `--repo` name this member, or name none at all.
    pub fn names(&self, repo_path: &RepoPath, role: Role) -> bool {
        self.filter.matches(repo_path, role)
    }

    /// Whether the verb acts on this member.
    pub fn covers(&self, repo_path: &RepoPath, role: Role) -> bool {
        self.names(repo_path, role)
            && self
                .only
                .as_ref()
                .is_none_or(|only| only.contains(repo_path))
    }

    /// Whether no `--role` or `--repo` narrows the verb, so the workspace's
    /// state follows the manifest whichever members it acted on.
    pub fn stores_state(&self) -> bool {
        self.filter.is_empty()
    }

    /// Whether nothing narrows the verb: no `--role` or `--repo`, and no
    /// operation's own list of members.
    pub fn names_every_member(&self) -> bool {
        self.filter.is_empty() && self.only.is_none()
    }
}

/// Refuse a `--role` / `--repo` that names no repo of the active project.
/// Runs before the verb acts; a project whose manifest does not load, or no
/// active project, leaves the verb's own refusal to speak.
pub fn require_selector_names_a_repo(
    ctx: &crate::workspace::WorkspaceContext,
    filter: &RepoFilter,
) -> anyhow::Result<()> {
    let Some(project) = ctx.active_project() else {
        return Ok(());
    };
    let manifest_path = crate::workspace::project_dir(ctx.active_path(), project)
        .join(crate::manifest::Manifest::FILE_NAME);
    let Ok(manifest) = crate::manifest::Manifest::from_path(&manifest_path) else {
        return Ok(());
    };
    filter.require_naming(
        manifest
            .iter_entries()
            .map(|(path, entry)| (path, entry.role)),
        &crate::workspace::project_rel_path(project),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(text: &str) -> RepoPath {
        RepoPath::new(text).unwrap()
    }

    #[test]
    fn a_selection_of_the_moved_members_acts_on_them_and_keeps_the_state_of_all() {
        let selection = MemberSelection::only(&[path("github/o/a")]);
        assert!(selection.covers(&path("github/o/a"), Role::Owned));
        assert!(!selection.covers(&path("github/o/b"), Role::Owned));
        assert!(selection.stores_state());
    }
}
