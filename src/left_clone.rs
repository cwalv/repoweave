//! What stands of a member its project no longer lists, and stays where it is.

use crate::add_remove::find_other_projects_referencing;
use crate::manifest::{ProjectName, RepoPath};
use crate::member_removal::holds_as_fetched;
use crate::path_spelling::WirePath;
use crate::vcs::Vcs;
use crate::whose::change::Leaving;
use crate::workspace::{Checkout, WorkspaceContext};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The primary's clone of a member the project no longer lists, which only a
/// command that names it deletes, or a workweave's checkout of one that holds
/// something. It stays where it is.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LeftClone {
    pub path: String,
    pub absolute_path: WirePath,
    /// The other projects here that list the member. Empty, not absent, when
    /// none does.
    pub listed_by: Vec<String>,
    /// What keeps it: what is only in it, for a clone with its remotes as last
    /// fetched, and what needs it. A remote as last fetched says nothing of its
    /// tags, so none of the clone's is listed: the deleting command asks. Each
    /// is display text, not a typed discriminant. Empty, not absent, when
    /// nothing does; not read where another project lists the member.
    pub holds: Vec<String>,
    /// The command that deletes it once nothing holds it. Absent where another
    /// project lists the member.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remove: Option<String>,
    /// Why removing it failed, where nothing held it. Absent where none began.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<String>,
    #[serde(skip)]
    pub is_linked: bool,
}

/// End a run that settled dropped members' checkouts: a removal that failed is
/// a failure, and a workweave's checkout that stays is part of the work left.
pub(crate) fn end_over<'a>(left: impl IntoIterator<Item = &'a LeftClone>) -> anyhow::Result<()> {
    let left: Vec<&LeftClone> = left.into_iter().collect();
    if let Some(failed) = left.iter().find_map(|clone| clone.failed.as_ref()) {
        return Err(crate::untokened!(EnvironmentPassthrough, "{failed}"));
    }
    match left.iter().any(|clone| clone.is_linked) {
        true => Err(crate::exit_status::CompletedWithRemainder.into()),
        false => Ok(()),
    }
}

impl LeftClone {
    /// The clone of `repo_path`, which `project` no longer lists, in the
    /// workspace `ctx` names; `None` where that is a workweave, or none stands.
    pub(crate) fn of(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        ctx: &WorkspaceContext,
        project: &ProjectName,
        repo_path: &RepoPath,
    ) -> Option<Self> {
        let clone = ctx.active_path().join(repo_path.as_path());
        if !matches!(ctx.checkout, Checkout::Primary { .. }) || !clone.exists() {
            return None;
        }
        let others = find_other_projects_referencing(ctx.primary_path(), project, repo_path);
        if !others.is_empty() {
            return Some(Self {
                listed_by: others.iter().map(ToString::to_string).collect(),
                remove: None,
                ..Self::holding(ctx, repo_path, &clone, Vec::new())
            });
        }
        let leaving = Leaving::MemberDeleted;
        let holds = holds_as_fetched(vcs, views, ctx, project, repo_path, leaving)
            .unwrap_or_else(|e| vec![format!("what could not be read ({e:#})")]);
        Some(Self::holding(ctx, repo_path, &clone, holds))
    }

    /// What stands at `at` of `member`, which no project lists, and `holds`.
    pub(crate) fn holding(
        ctx: &WorkspaceContext,
        member: &RepoPath,
        at: &Path,
        holds: Vec<String>,
    ) -> Self {
        let line = format!("rwv member remove {member} --delete");
        let line = crate::diagnosis::for_spelled_project(line);
        Self {
            path: member.to_string(),
            absolute_path: WirePath::of(at),
            listed_by: Vec::new(),
            holds,
            remove: Some(crate::workspace::addressed(ctx.active_path(), &line)),
            failed: None,
            is_linked: matches!(ctx.checkout, Checkout::Workweave { .. }),
        }
    }
}

impl std::fmt::Display for LeftClone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (path, at) = (&self.path, self.absolute_path.as_str());
        let (it, as_known) = match self.is_linked {
            true => ("its checkout", ""),
            false => ("its clone", ", as last fetched"),
        };
        write!(f, "{path}: {it} is left at {at}")?;
        match &self.listed_by[..] {
            [] => {}
            [one] => write!(f, ", which {one} lists")?,
            many => write!(f, ", which {} list", many.join(", "))?,
        }
        if !self.holds.is_empty() {
            let holds = self.holds.join("; ");
            write!(f, "\n    what keeps it{as_known}: {holds}")?;
        }
        if let Some(why) = &self.failed {
            write!(f, "\n    {why}")?;
        }
        match &self.remove {
            Some(line) if self.holds.is_empty() => write!(f, "\n    to delete it: `{line}`"),
            Some(line) => write!(f, "\n    once nothing does, `{line}` deletes it"),
            None => Ok(()),
        }
    }
}
