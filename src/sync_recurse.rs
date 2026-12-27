//! `rwv sync --recurse`: a workspace takes in its target, then every
//! workspace whose branch lands into one that did, depth first, a parent
//! before its dependents. Each is an ordinary sync of its own workspace.

use crate::manifest::{Manifest, ProjectName};
use crate::parallel::OutputMode;
use crate::vcs::{project_vcs, vcs_for, RawRefName, Vcs};
use crate::workspace::WorkspaceContext;
use std::path::{Path, PathBuf};

/// One branch of the tree and the workspace that has it checked out.
struct Node {
    branch: String,
    parent: Option<String>,
    workspace: Option<PathBuf>,
    below: Vec<Node>,
}

impl Node {
    fn count(&self) -> usize {
        1 + self.below.iter().map(Node::count).sum::<usize>()
    }

    fn names_beneath(&self, into: &mut Vec<String>) {
        for node in &self.below {
            into.push(node.branch.clone());
            node.names_beneath(into);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn tree(
    views: &crate::views::Views,
    vcs: &dyn Vcs,
    project_dir: &Path,
    project: &ProjectName,
    branch: &str,
    parent: Option<&str>,
    workspace: Option<PathBuf>,
    seen: &mut Vec<String>,
) -> anyhow::Result<Node> {
    seen.push(branch.to_owned());
    let mut below = Vec::new();
    for dependent in crate::merge_upstream::dependents_of(views, vcs, project_dir, branch)? {
        if seen.contains(&dependent) {
            continue;
        }
        let at = holding(views, vcs, project_dir, project, &dependent)?;
        below.push(tree(
            views,
            vcs,
            project_dir,
            project,
            &dependent,
            Some(branch),
            at,
            seen,
        )?);
    }
    Ok(Node {
        branch: branch.to_owned(),
        parent: parent.map(str::to_owned),
        workspace,
        below,
    })
}

/// The workspace whose project checkout has `branch` checked out.
fn holding(
    views: &crate::views::Views,
    vcs: &dyn Vcs,
    project_dir: &Path,
    project: &ProjectName,
    branch: &str,
) -> anyhow::Result<Option<PathBuf>> {
    let held = views
        .store(vcs, project_dir)
        .map(|view| view.holders(&RawRefName::new(branch)))?;
    Ok(held.into_iter().find_map(|checkout| {
        let workspace = crate::workspace::root_of_project_dir(&checkout, project)?;
        (crate::path_spelling::CanonicalPath::of(&crate::records::project_repo(
            &workspace, project,
        )) == crate::path_spelling::CanonicalPath::of(&checkout))
        .then_some(workspace)
    }))
}

/// Why the workspace refuses before its sync runs: an operation stands there,
/// or a checkout of it holds edits.
fn refuses_up_front(
    views: &crate::views::Views,
    workspace: &Path,
    project: &ProjectName,
) -> anyhow::Result<Option<String>> {
    if let Some(owner) = crate::op_state::read_owner(workspace)? {
        return Ok(Some(format!(
            "an operation stands there: `{}` or `{}` first",
            crate::op_state::resume_command_at(owner.verb, workspace),
            crate::op_state::abort_command_at(workspace)
        )));
    }
    let vcs = project_vcs();
    let project_dir = crate::records::project_repo(workspace, project);
    let manifest = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
    let authored = crate::activate::owned_paths(workspace, project, &manifest);
    let mut dirty = Vec::new();
    if views
        .checkout(vcs.as_ref(), &project_dir)?
        .tracked_paths()
        .iter()
        .any(|path| !authored.contains(path))
    {
        dirty.push(crate::workspace::project_rel_path(project).to_string());
    }
    for (path, entry) in manifest.iter_entries() {
        let dir = workspace.join(path.as_path());
        let mvcs = vcs_for(entry.vcs_type);
        if views.handle(mvcs.as_ref(), &dir).is_err() {
            continue;
        }
        if !views
            .checkout(mvcs.as_ref(), &dir)?
            .tracked_paths()
            .is_empty()
        {
            dirty.push(path.to_string());
        }
    }
    Ok((!dirty.is_empty()).then(|| {
        format!(
            "uncommitted edits in {}: commit them or set them aside there first",
            dirty.join(", ")
        )
    }))
}

/// Whether `branch`, checked out nowhere, already holds its parent's tip as
/// it stands now, read afresh: the parent's own sync in this run moved it
/// after the run's views were read.
fn holds_parent(
    vcs: &dyn Vcs,
    project_dir: &Path,
    branch: &str,
    parent: &str,
) -> anyhow::Result<bool> {
    let views = &crate::views::Views::new();
    let store = views.store(vcs, project_dir)?;
    let (Some(ours), Some(theirs)) = (
        store.resolved_tip(&RawRefName::new(branch)),
        store.resolved_tip(&RawRefName::new(parent)),
    ) else {
        return Ok(false);
    };
    Ok(views
        .store_handle(vcs, project_dir)?
        .history()
        .is_ancestor(theirs.id(), ours.id())?)
}

/// Run `rwv sync --recurse` from the workspace `ctx` names.
pub fn run(ctx: &WorkspaceContext, jobs: usize) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let vcs = project_vcs();
    let project = ctx.require_bound_project()?.clone();
    let project_dir = crate::records::project_repo(ctx.active_path(), &project);
    let Some(branch) = crate::branch::checked_out(vcs.as_ref(), views, &project_dir)? else {
        crate::refuse!(
            crate::refusal::RefusalKind::HeadNotOnBranch,
            "rwv sync --recurse: the project repo stands on no branch, so it has no dependents"
        );
    };
    let root = tree(
        views,
        vcs.as_ref(),
        &project_dir,
        &project,
        &branch,
        None,
        Some(ctx.active_path().to_path_buf()),
        &mut Vec::new(),
    )?;
    let total = root.count();
    let mut refused = Vec::new();
    judge_up_front(views, &project, &root, &mut refused)?;
    let mut left = Vec::new();
    walk(
        vcs.as_ref(),
        &project_dir,
        &project,
        &root,
        jobs,
        &refused,
        &mut left,
    )?;
    if left.is_empty() {
        return Ok(());
    }
    eprintln!(
        "rwv sync --recurse: {} of {total} branch(es) did not take in their target:\n  {}",
        left.len(),
        left.join("\n  ")
    );
    Err(crate::exit_status::CompletedWithRemainder.into())
}

/// Judge, before anything moves, every workspace of the tree for what it
/// would refuse whatever its parent takes in, printing each with what its
/// refusal skips.
fn judge_up_front(
    views: &crate::views::Views,
    project: &ProjectName,
    node: &Node,
    refused: &mut Vec<String>,
) -> anyhow::Result<()> {
    if let Some(workspace) = &node.workspace {
        if let Some(why) = refuses_up_front(views, workspace, project)? {
            let mut beneath = Vec::new();
            node.names_beneath(&mut beneath);
            let skipping = match beneath.is_empty() {
                true => String::new(),
                false => format!("; skipping beneath it: {}", beneath.join(", ")),
            };
            eprintln!(
                "rwv sync --recurse: '{}' at {} refuses: {why}{skipping}",
                node.branch,
                workspace.display()
            );
            refused.push(node.branch.clone());
            return Ok(());
        }
    }
    for below in &node.below {
        judge_up_front(views, project, below, refused)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn walk(
    vcs: &dyn Vcs,
    project_dir: &Path,
    project: &ProjectName,
    node: &Node,
    jobs: usize,
    refused: &[String],
    left: &mut Vec<String>,
) -> anyhow::Result<()> {
    let skip = |left: &mut Vec<String>, why: String| {
        let mut beneath = Vec::new();
        node.names_beneath(&mut beneath);
        left.push(match beneath.is_empty() {
            true => format!("'{}': {why}", node.branch),
            false => format!(
                "'{}': {why}; skipped beneath it: {}",
                node.branch,
                beneath.join(", ")
            ),
        });
    };
    if refused.contains(&node.branch) {
        skip(left, "refused before anything moved".to_owned());
        return Ok(());
    }
    match (&node.workspace, &node.parent) {
        (Some(workspace), _) => {
            eprintln!(
                "rwv sync --recurse: syncing '{}' at {}",
                node.branch,
                workspace.display()
            );
            let seat = WorkspaceContext::resolve_for_project(workspace, project)?;
            let run = crate::feature_sync::Run::Fresh(crate::feature_sync::Args {
                from: None,
                target: None,
                reset_to_target: Vec::new(),
                stated: crate::one_run_take::Stated::default(),
                history: None,
                jobs,
            });
            if let Err(e) = crate::feature_sync::run_sync(&seat, run, OutputMode::Text) {
                if !crate::exit_status::is_remainder(&e) {
                    crate::refusal::report(&e, "sync", OutputMode::Text, None);
                    skip(
                        left,
                        format!("its sync at {} did not complete", workspace.display()),
                    );
                    return Ok(());
                }
            }
        }
        (None, Some(parent)) => {
            if !holds_parent(vcs, project_dir, &node.branch, parent)? {
                skip(
                    left,
                    format!(
                        "checked out nowhere, and it lacks the tip of '{parent}': open it with \
                         `rwv workweave create <name> --branch {}` and sync there",
                        crate::path_spelling::shell_word(&node.branch)
                    ),
                );
                return Ok(());
            }
        }
        (None, None) => {}
    }
    for below in &node.below {
        walk(vcs, project_dir, project, below, jobs, refused, left)?;
    }
    Ok(())
}
