//! The clone of a member its project no longer lists, which stays where it is,
//! and what a clone holds that is nowhere else.

use crate::add_remove::find_other_projects_referencing;
use crate::manifest::{IntegrationConfig, Manifest, ProjectName, RepoPath};
use crate::path_spelling::WirePath;
use crate::sync::RemovalCause;
use crate::vcs::{
    several, HeldKind, NestedHolds, NestedStore, RemotesHold, RunRemoves, Vcs, VcsError,
};
use crate::workspace::{project_dir, Checkout, WorkspaceContext};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The primary's clone of a member the project no longer lists. It stays
/// where it is: only a command that names it deletes it.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct LeftClone {
    pub path: String,
    pub absolute_path: WirePath,
    /// The other projects here that list the member. Empty, not absent, when
    /// none does.
    pub listed_by: Vec<String>,
    /// What the clone holds that is nowhere else, its remotes as last fetched:
    /// one entry for each kind of thing, counted, the first few named. Each is
    /// display text, not a typed discriminant. Empty, not absent, when it holds
    /// nothing alone; not read where another project lists the member.
    pub holds: Vec<String>,
    /// The command that deletes the clone. Absent where another project lists
    /// the member.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remove: Option<String>,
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
        let listed_by = find_other_projects_referencing(ctx.primary_path(), project, repo_path);
        let (mut holds, mut remove) = (Vec::new(), None);
        if listed_by.is_empty() {
            holds = goes_unasked(vcs, views, ctx, project, repo_path);
            holds.extend(or_unread(holds_a_deletion_asks_about(vcs, views, &clone)));
            let line =
                RemovalCause::DroppedFromLock.line(ctx.active_path(), repo_path.as_str(), &[]);
            remove = Some(line);
        }
        Some(Self {
            path: repo_path.to_string(),
            absolute_path: WirePath::of(&clone),
            listed_by: listed_by.iter().map(ToString::to_string).collect(),
            holds,
            remove,
        })
    }
}

impl std::fmt::Display for LeftClone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: its clone is left at {}",
            self.path,
            self.absolute_path.as_str()
        )?;
        match &self.listed_by[..] {
            [] => {}
            [one] => write!(f, ", which {one} lists")?,
            many => write!(f, ", which {} list", many.join(", "))?,
        }
        if !self.holds.is_empty() {
            write!(
                f,
                "\n    held nowhere else, as last fetched: {}",
                self.holds.join("; ")
            )?;
        }
        match &self.remove {
            Some(line) => write!(f, "\n    to delete it: `{line}`"),
            None => Ok(()),
        }
    }
}

fn or_unread(read: Result<Vec<String>, VcsError>) -> Vec<String> {
    read.unwrap_or_else(|e| vec![format!("what could not be read ({e:#})")])
}

/// What goes with the clone at `repo_path` in the workspace `ctx` names that
/// `rwv member remove --delete` deletes without asking: files the VCS ignores,
/// but those `project` says are written again or may go, the clone's own hooks,
/// and edits hidden from the VCS.
pub(crate) fn goes_unasked(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project: &ProjectName,
    repo_path: &RepoPath,
) -> Vec<String> {
    let clone = ctx.active_path().join(repo_path.as_path());
    let manifest = project_dir(ctx.active_path(), project).join(Manifest::FILE_NAME);
    let manifest = Manifest::from_path(&manifest).ok();
    let is_spare = |path: &String| {
        let below = repo_path.as_path().join(path);
        manifest.as_ref().is_some_and(|m| may_go(m, &below))
    };
    let read = || {
        let checkout = views.handle(vcs, &clone)?;
        let mut ignored = checkout.ignored()?;
        ignored.retain(|path| !is_spare(path));
        let (folders, files): (Vec<String>, Vec<String>) =
            ignored.into_iter().partition(|path| path.ends_with('/'));
        let hooks = views.store_handle(vcs, &clone)?.own_hooks()?;
        let kinds = [
            several(&files, "ignored file"),
            several(&folders, "ignored folder"),
            several(&hooks, "hook"),
            several(&checkout.hidden_edits()?, "hidden edit"),
        ];
        Ok(kinds.into_iter().flatten().collect())
    };
    or_unread(read())
}

/// Whether `manifest` says that `path`, below the workspace, is disposable, or
/// that a tool of an integration it enables writes it again.
fn may_go(manifest: &Manifest, path: &Path) -> bool {
    let builtin = crate::integrations::builtin_integrations();
    let all: Vec<&dyn crate::integration::Integration> =
        builtin.iter().map(|b| b.as_ref()).collect();
    let default = IntegrationConfig::default();
    crate::integration_runner::enabled_integrations(&all, manifest, &default)
        .flat_map(|(integration, _)| integration.tool_outputs())
        .any(|output| path.iter().any(|name| name == *output))
        || (manifest.workweave.iter())
            .flat_map(|config| &config.disposable)
            .any(|below| path.starts_with(below))
}

/// What the judgment before a deletion refuses over, read without asking a
/// remote.
fn holds_a_deletion_asks_about(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    clone: &Path,
) -> Result<Vec<String>, VcsError> {
    let mut run = RunRemoves::default();
    run.add(clone);
    let fetched = RemotesHold::as_fetched();
    let read = |store: &NestedStore| NestedHolds::read(vcs, clone, Some(&run), store, &fetched);

    let mut own = read(&NestedStore::the_checkout_itself());
    let (starts, others): (Vec<_>, Vec<_>) =
        (own.refs.into_iter()).partition(|(held, _)| held.kind == HeldKind::Savepoint);
    let stands_alone = |(_, at): &(_, _)| !others.iter().any(|(_, other)| other == at);
    let starts: Vec<_> = starts.into_iter().filter(stands_alone).collect();
    own.refs = others.into_iter().chain(starts).collect();
    let mut holds = own.kinds();

    let store = views.store_handle(vcs, clone)?;
    match store.times_set_aside()? {
        0 | 1 => {}
        times => holds.push(format!("edits set aside {times} times")),
    }
    if let Some(nested) = store.nested() {
        let inside = nested.removed_with(clone)?;
        let inside = inside.iter().map(read).filter(|held| !held.is_empty());
        holds.extend(inside.map(|held| held.to_string()));
    }
    Ok(holds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_tool_writes_again_may_go_at_any_depth_and_a_disposable_path_only_there() {
        let manifest = Manifest::from_toml_str(
            "[repositories]\n\n[workweave]\ndisposable = [\"github/acme/app/out\"]\n",
        )
        .unwrap();
        let may_go = |path: &str| may_go(&manifest, Path::new(path));
        assert!(may_go("github/acme/app/web/node_modules/"));
        assert!(may_go("github/acme/app/out/"));
        assert!(!may_go("github/acme/app/web/out/"));
        assert!(!may_go("github/acme/app/node_modules.bak"));
    }
}
