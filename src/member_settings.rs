//! `rwv member set-role` and `rwv member set-recurse-submodules` — change one
//! field of a member's entry in this workspace's manifest, and settle what the
//! change reaches.

use crate::activate::ActivateOptions;
use crate::manifest::{Manifest, RepoPath, Role, SubmoduleRecursion};
use crate::refusal::RefusalKind;
use crate::workspace::WorkspaceContext;

/// Execute `rwv member set-role <repo> <role>`.
///
/// The role in `rwv.toml`, what the generated files make of it and the write
/// bits of the member's tracked files are one change, since a role can move a
/// member into or out of an ecosystem's build graph and decides whether a
/// person can write in its files. A role `rwv.toml` already holds is not
/// rewritten, but the generated files are made anew and the member's files
/// settled for it, so a hand edit of the role is finished by running this.
///
/// `ctx` is the already-resolved invocation context (with `--project` baked
/// in when passed). Handlers must not re-resolve.
pub fn run_set_role(
    repo: &str,
    role: Role,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
) -> anyhow::Result<()> {
    let repo_path = &RepoPath::new(repo)?;
    let (project, _) = crate::add_remove::find_project(ctx)?;
    let typed = [repo, &role.to_string()];
    crate::setter::set_with_tools(ctx, ("member set-role", &typed), opts, &|declared| {
        let of = |manifest: &Manifest| manifest.get_entry(repo_path).map(|entry| entry.role);
        let Some(was) = of(&declared.file) else {
            crate::refuse!(
                RefusalKind::RepoNotInManifest,
                "path '{}' not found in manifest",
                repo_path.as_str()
            );
        };
        let committed = declared.committed.as_ref().and_then(of);
        let from = committed.unwrap_or(was);
        let changed = if from == role {
            format!("role {role}")
        } else {
            format!("role {from} -> {role}")
        };
        Ok(crate::setter::Edit {
            makes: Box::new(move |manifest| {
                if let Some(mut entry) = manifest.get_entry(repo_path).cloned() {
                    entry.role = role;
                    manifest.insert_repo(repo_path.clone(), entry);
                }
            }),
            message: format!("member set-role {repo_path} {role}\n\n  - {repo_path}: {changed}"),
            says: if was == role && committed == Some(role) {
                format!("'{repo_path}' is already {role}; its files are settled")
            } else if was == role {
                format!("role of '{repo_path}': {role}, as rwv.toml had it uncommitted")
            } else if committed == Some(role) {
                format!("role of '{repo_path}': {role}; your uncommitted {was} is replaced")
            } else {
                format!("Changed the role of '{repo_path}' from {was} to {role}")
            },
            carries: Some(Box::new(|_, draft, manifest| {
                let root = ctx.active_path();
                crate::setter::settles_files(draft, (root, &project), repo_path, manifest)?;
                Ok(None)
            })),
            ..Default::default()
        })
    })
    .map(drop)
}

/// Execute `rwv member set-recurse-submodules <repo> <true|false>`.
///
/// The setting decides whether a new checkout of the member populates the
/// submodules it records; a checkout that already exists keeps what it has.
/// A value `rwv.toml` already holds is not rewritten, but the generated files
/// are regenerated, so a hand edit of the setting is finished by re-running
/// this.
///
/// `ctx` is the already-resolved invocation context (with `--project` baked
/// in when passed). Handlers must not re-resolve.
pub fn run_set_recurse_submodules(
    repo: &str,
    recursion: SubmoduleRecursion,
    ctx: &WorkspaceContext,
) -> anyhow::Result<()> {
    let repo_path = &RepoPath::new(repo)?;
    let recurse = bool::from(recursion);
    let setting = "recurse-submodules";
    crate::setter::set(
        ctx,
        (
            "member set-recurse-submodules",
            &[repo, &recurse.to_string()],
        ),
        &|declared| {
            let of = |manifest: &Manifest| {
                let entry = manifest.get_entry(repo_path)?;
                Some(bool::from(entry.recurse_submodules))
            };
            let Some(was) = of(&declared.file) else {
                crate::refuse!(
                    RefusalKind::RepoNotInManifest,
                    "path '{}' not found in manifest",
                    repo_path.as_str()
                );
            };
            let committed = declared.committed.as_ref().and_then(of);
            let changed = match committed.unwrap_or(was) {
                from if from == recurse => String::new(),
                from => format!("{from} -> "),
            };
            Ok(crate::setter::Edit {
                makes: Box::new(move |manifest| {
                    if let Some(mut entry) = manifest.get_entry(repo_path).cloned() {
                        entry.recurse_submodules = recursion;
                        manifest.insert_repo(repo_path.clone(), entry);
                    }
                }),
                message: format!(
                    "member set-recurse-submodules {repo_path} {recurse}\n\n  - {repo_path}: \
                     {setting} {changed}{recurse}"
                ),
                says: if was == recurse && committed == Some(recurse) {
                    format!("'{repo_path}' already has {setting} = {recurse}")
                } else if was == recurse {
                    format!("{setting} of '{repo_path}': {recurse}, as rwv.toml had it uncommitted")
                } else if committed == Some(recurse) {
                    format!(
                        "{setting} of '{repo_path}': {recurse}; your uncommitted {was} is replaced"
                    )
                } else {
                    format!("Changed {setting} of '{repo_path}' from {was} to {recurse}")
                },
                ..Default::default()
            })
        },
    )?;
    Ok(())
}
