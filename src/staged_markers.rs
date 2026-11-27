use std::path::{Path, PathBuf};

use crate::op_state::OpVerb;
use crate::refusal::RefusalKind;
use crate::workspace::WorkspaceContext;

pub(crate) fn refuse_staged_markers(
    ctx: &WorkspaceContext,
    verb: OpVerb,
    allowed: &[String],
) -> anyhow::Result<()> {
    let vcs = crate::vcs::project_vcs();
    let vcs = vcs.as_ref();
    let views = &crate::views::Views::new();
    let project_name = ctx
        .active_project()
        .map(crate::workspace::project_rel_path)
        .unwrap_or_default();
    let mut held: Vec<(String, Vec<(String, u32)>)> = Vec::new();
    for (name, dir) in stopped_checkouts(ctx) {
        let Ok(view) = views.checkout(vcs, &dir) else {
            continue;
        };
        if view.stopped.is_none() {
            continue;
        }
        // The project's `rwv.toml` is judged by the manifest stop, not here.
        let manifest_stop = name == project_name;
        let sites: Vec<(String, u32)> = view
            .edits
            .iter()
            .filter(|edit| !allowed.contains(&edit.path))
            .filter(|edit| !(manifest_stop && edit.path == crate::manifest::Manifest::FILE_NAME))
            .flat_map(|edit| {
                edit.marker_lines
                    .iter()
                    .map(|line| (edit.path.clone(), *line))
            })
            .collect();
        if !sites.is_empty() {
            held.push((name, sites));
        }
    }
    if held.is_empty() {
        return Ok(());
    }
    let workspace = ctx.active_path();
    let resume = crate::op_state::resume_command_at(verb, workspace);
    let mut text = String::from("files marked resolved still hold conflict markers:\n");
    for (repo, sites) in &held {
        for (path, line) in sites {
            text.push_str(&format!("  {repo}: {path}:{line}\n"));
        }
    }
    text.push_str(&format!(
        "Remove the marker lines, mark the file resolved again and run `{resume}`; where a file holds \
         such lines on purpose, run `{resume} --allow-conflict-markers <path>`, naming it \
         relative to its repo. `{}` puts every repo back.",
        crate::op_state::abort_command_at(workspace)
    ));
    crate::refuse!(RefusalKind::ConflictMarkersLeft, "{text}")
}

fn stopped_checkouts(ctx: &WorkspaceContext) -> Vec<(String, PathBuf)> {
    let root: &Path = ctx.active_path();
    let mut dirs: Vec<(String, PathBuf)> = ctx
        .active_project()
        .map(|project| {
            (
                crate::workspace::project_rel_path(project),
                crate::workspace::project_dir(root, project),
            )
        })
        .into_iter()
        .collect();
    dirs.extend(
        crate::workspace::scan_repos_on_disk(root)
            .into_iter()
            .map(|repo| (repo.to_string(), root.join(repo.as_path()))),
    );
    dirs
}
