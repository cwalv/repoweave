//! Project initialization: `rwv init`.
//!
//! Creates a new project directory under `projects/`, runs `git init`,
//! writes an empty `rwv.toml`, authors the integration files it implies,
//! commits exactly those files as the project's first commit, and
//! auto-activates the project. Optionally configures a git remote when
//! `--provider` is given.
//!
//! ## Empty-directory bootstrap
//!
//! When invoked in an empty directory (no workspace markers), `rwv init`
//! creates the minimal workspace skeleton (`projects/`) before proceeding.
//! This makes the standard day-0 flow work immediately:
//!
//! ```text
//! mkdir my-ws && cd my-ws
//! rwv init my-project        # bootstraps projects/ and initializes the project
//! rwv member add <url>              # works — workspace context resolves
//! ```
//!
//! Running `rwv init` in a non-empty, non-workspace directory is refused with
//! a clear actionable error.

use crate::manifest::Manifest;
use crate::refusal::{refusal, RefusalKind};
use crate::registry::{builtin_registries, CloneUrl, RepoId};
use crate::vcs::project_vcs;
use crate::workspace::{
    create_identity_dir, enclosing_project, project_dir, projects_dir, require_workspace_or_empty,
    warn_confusable_project_siblings, MintedDir, WorkspaceContext,
};
use anyhow::Context;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Bootstrap a workspace skeleton in `cwd` if it is an empty directory.
///
/// - `cwd` is a primary weave root → no-op; the project is added there.
/// - `cwd` is below a weave root, or is a workweave root → refused before
///   anything is written, naming both ways to proceed.
/// - Empty directory outside any weave → creates `projects/`.
/// - Non-empty directory outside any weave → refused.
fn bootstrap_workspace_if_empty(cwd: &Path, operands: &str) -> anyhow::Result<()> {
    refuse_inside_a_weave(cwd, operands)?;
    require_workspace_or_empty(cwd, false).map_err(|_| {
        crate::refusal::refusal(
            crate::refusal::RefusalKind::OccupiedBootstrapDir,
            format!(
                "`rwv init` requires either an existing workspace or an empty directory; \
                 {} is not a workspace and is not empty. \
                 `rwv init` would create a workspace skeleton (projects/) and initialize a \
                 project. To proceed: run `rwv init {operands}` in an empty directory, or `cd` \
                 into an existing workspace.",
                cwd.display()
            ),
        )
    })?;

    if WorkspaceContext::resolve_unbound(cwd).is_err() {
        let projects_dir = projects_dir(cwd);
        std::fs::create_dir_all(&projects_dir)
            .with_context(|| format!("failed to create {}", projects_dir.display()))?;
        eprintln!(
            "Bootstrapped workspace at {} (created projects/)",
            cwd.display()
        );
    }

    Ok(())
}

/// `operands` is the run's own `<name> --history <h>`, so each spelling the
/// refusal prints runs as printed.
fn refuse_inside_a_weave(cwd: &Path, operands: &str) -> anyhow::Result<()> {
    let Ok(ctx) = WorkspaceContext::resolve_unbound(cwd) else {
        return Ok(());
    };
    let here = crate::path_spelling::CanonicalPath::existing(cwd)
        .with_context(|| format!("failed to canonicalize {}", cwd.display()))?;
    let at_primary_root = ctx.primary_identity().is_some() && &here == ctx.active_root();
    if at_primary_root {
        return Ok(());
    }
    let primary = ctx.primary_path().display();
    let primary_word = crate::workspace::quoted(ctx.primary_path());
    if ctx.primary_identity().is_none() {
        crate::refuse!(
            RefusalKind::InitInsideWeave,
            "{} is inside a workweave, which holds one project, so `rwv init` has nowhere \
             to put the project here. To add the project to the primary weave, run \
             `rwv -C {primary_word} init {operands}`. To start a separate weave, run `rwv init {operands}` \
             from an empty directory that is not inside a weave.",
            cwd.display()
        )
    }
    crate::refuse!(
        RefusalKind::InitInsideWeave,
        "{} is inside the weave at {primary} but is not its root, and `rwv init` acts on \
         the directory it runs in. To start a new weave, run `rwv init {operands}` from an empty \
         directory that is not inside a weave. To add the project to the existing weave, run \
         `rwv -C {primary_word} init {operands}`.",
        cwd.display()
    )
}

/// Initialize a new project in the workspace.
///
/// - Bootstraps a workspace skeleton if `cwd` is an empty directory.
/// - Resolves the workspace root from `cwd`.
/// - Creates `projects/{name}/`.
/// - Runs `git init` in the new directory.
/// - Writes an empty `rwv.toml` (`repositories: {}`).
/// - If `provider` is given (e.g., `"github/owner"`), configures a git remote.
/// - Authors the integration files the empty manifest implies, commits what
///   it wrote, then activates the project (writes `.rwv-active` and surfaces
///   them).
pub fn init(
    name: &crate::manifest::ProjectName,
    history: crate::manifest::History,
    provider: Option<&str>,
    activate: bool,
    adopt_project_repo: bool,
    origin_dir: &Path,
) -> anyhow::Result<()> {
    let remote_url = provider
        .map(|p| provider_remote_url(p, name.as_str()))
        .transpose()?;
    let vcs = project_vcs();
    let views = &crate::views::Views::new();
    if !adopt_project_repo {
        judge_commit_identity(vcs.as_ref(), crate::vcs::CommitIn::NewRepo)?;
    }

    // Bootstrap here rather than at dispatch — the origin dir may be empty
    // (no workspace to resolve yet), and `bootstrap_workspace_if_empty`
    // creates the minimal skeleton so the follow-on `resolve` succeeds. This
    // resolve is a first-resolution of the freshly-bootstrapped workspace,
    // not a re-resolution of the invocation context (which dispatch could
    // not compute pre-bootstrap).
    bootstrap_workspace_if_empty(origin_dir, &format!("{name} --history {history}"))?;
    let ctx = WorkspaceContext::resolve_invocation(origin_dir, None)?;
    let project_dir = project_dir(ctx.primary_path(), name);

    if let Some(enclosing) = enclosing_project(ctx.primary_path(), name) {
        crate::refuse!(
            RefusalKind::NestedProjectName,
            "cannot create project '{name}': `projects/{enclosing}/` is already a project, \
             and rwv reads everything below a project's directory as that project's own \
             files — a project there would exist on disk and never be listed. Choose a name \
             outside `{enclosing}/`, or work in `{enclosing}` itself."
        );
    }

    if adopt_project_repo {
        return adopt(
            vcs.as_ref(),
            views,
            &ctx,
            name,
            history,
            activate,
            &project_dir,
        );
    }
    // The collision check IS the creation: asking the filesystem to make the
    // directory is what consults it about its own equivalence. A prior
    // `exists()` test answers the same question one call earlier and then has
    // to guess at the occupant, which is how git ends up naming the spelling
    // that was asked for rather than the one that is there.
    if let MintedDir::Occupied(occupant) = create_identity_dir(&project_dir)? {
        if holds_a_repo_without_manifest(vcs.as_ref(), &project_dir) {
            crate::refuse!(
                RefusalKind::ProjectDirOccupied,
                "cannot create project '{name}': {}, a repository holding no rwv.toml. To \
                 make that repository the project, run `rwv init {name} --history {history} \
                 --adopt-project-repo`; else choose another name.",
                occupant.describe()
            );
        }
        crate::refuse!(
            RefusalKind::ProjectDirOccupied,
            "cannot create project '{name}': {}. Choose another name, or work \
             in the project that is already there.",
            occupant.describe()
        );
    }
    warn_confusable_project_siblings(ctx.primary_path(), name);

    vcs.init_repo(&project_dir)
        .with_context(|| format!("failed to create a repo in {}", project_dir.display()))?;

    write_skeleton(&project_dir, history)?;

    let declaration_file = match vcs.project(&project_dir)?.merge_driver() {
        Some(driver) => driver
            .declare(
                &views.handle(vcs.as_ref(), &project_dir)?,
                crate::vcs::DeclareIn::WorkingCopy,
            )?
            .map(|declared| declared.file),
        None => None,
    };
    views.wrote_files(&project_dir);
    crate::lock_driver::install(vcs.as_ref(), &project_dir).with_context(|| {
        format!(
            "failed to define the lock merge driver in {}",
            project_dir.display()
        )
    })?;

    if let Some(url) = remote_url {
        let remote =
            crate::url_remote::ensure(vcs.as_ref(), views, name, "init", &project_dir, &url)
                .with_context(|| {
                    format!("failed to add the remote in {}", project_dir.display())
                })?;
        vcs.project(&project_dir)
            .and_then(|project| project.record_url_remote(&vcs.open_store(&project_dir)?, &remote))
            .with_context(|| {
                format!(
                    "failed to record the url remote in {}",
                    project_dir.display()
                )
            })?;
    }

    record_trunk(vcs.as_ref(), views, name, &project_dir)?;
    crate::alignment::record(views, ctx.primary_path(), name)?;

    eprintln!(
        "Initialized project '{}' at {}",
        name,
        project_dir.display()
    );

    crate::activate::author_integration_files(ctx.primary_path(), name)?;
    let manifest = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
    let mut written: BTreeSet<PathBuf> =
        crate::activate::owned_paths(ctx.primary_path(), name, &manifest)
            .into_iter()
            .map(PathBuf::from)
            .collect();
    written.insert(PathBuf::from(Manifest::FILE_NAME));
    written.insert(write_first_lock(
        views,
        ctx.primary_path(),
        &project_dir,
        &manifest,
    )?);
    written.extend(declaration_file);
    views.wrote_files(&project_dir);
    commit_written(
        vcs.as_ref(),
        views,
        &project_dir,
        &written,
        &format!("init {name}"),
    )?;
    let select = if activate {
        let skipped = crate::activate::activate_unless_active(
            views,
            name,
            &ctx,
            crate::activate::ActivateOptions::default(),
            crate::parallel::OutputMode::Text,
            "init",
        )?;
        if skipped.is_empty() {
            String::new()
        } else {
            format!("rwv activate {name}\n  ")
        }
    } else {
        format!("rwv activate {name}\n  ")
    };
    eprintln!(
        "Next steps:\n  \
         {select}rwv member add <url>\n  \
         rwv workweave create <name>"
    );

    Ok(())
}

/// Whether `dir` is a repository that holds no `rwv.toml`: one
/// `--adopt-project-repo` makes a project.
fn holds_a_repo_without_manifest(vcs: &dyn crate::vcs::Vcs, dir: &Path) -> bool {
    vcs.open(dir).is_ok() && !dir.join(Manifest::FILE_NAME).exists()
}

/// `rwv init <name> --adopt-project-repo`: make the repository already at
/// `project_dir` the project, as `rwv init` makes a new one.
fn adopt(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    name: &crate::manifest::ProjectName,
    history: crate::manifest::History,
    activate: bool,
    project_dir: &Path,
) -> anyhow::Result<()> {
    if project_dir.join(Manifest::FILE_NAME).exists() {
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`--adopt-project-repo` writes the rwv.toml a repository lacks, and {} has one: \
             it is the project already",
            project_dir.display()
        );
    }
    if !holds_a_repo_without_manifest(vcs, project_dir) {
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`--adopt-project-repo` makes the repository at {} the project, and there is no \
             repository there; run `rwv init {name} --history {history}` to create one",
            project_dir.display()
        );
    }
    refuse_newer_lock(name, project_dir)?;
    judge_commit_identity(vcs, crate::vcs::CommitIn::Repo(project_dir))?;
    make_repo_a_project(
        vcs,
        views,
        history,
        ctx.primary_path(),
        name,
        project_dir,
        &format!("init {name} --adopt-project-repo"),
    )?;
    record_trunk(vcs, views, name, project_dir)?;
    crate::lock_driver::install(vcs, project_dir).with_context(|| {
        format!(
            "failed to define the lock merge driver in {}",
            project_dir.display()
        )
    })?;
    crate::alignment::record(views, ctx.primary_path(), name)?;
    eprintln!(
        "Made the repository at {} project '{name}'",
        project_dir.display()
    );
    if activate {
        crate::activate::activate_unless_active(
            views,
            name,
            ctx,
            crate::activate::ActivateOptions::default(),
            crate::parallel::OutputMode::Text,
            "init",
        )?;
    }
    Ok(())
}

/// Write the manifest a project starts life with, recording `history`.
fn write_skeleton(project_dir: &Path, history: crate::manifest::History) -> anyhow::Result<()> {
    let (text, _) = Manifest::edit_text(Manifest::SKELETON, |manifest| {
        manifest.history = Some(history);
    })?;
    std::fs::write(project_dir.join(Manifest::FILE_NAME), text)
        .with_context(|| format!("failed to write {}", Manifest::FILE_NAME))
}

/// Refuse before anything is written when a commit made `at` would have
/// no author to record.
pub(crate) fn judge_commit_identity(
    vcs: &dyn crate::vcs::Vcs,
    at: crate::vcs::CommitIn<'_>,
) -> anyhow::Result<()> {
    if vcs
        .has_commit_identity(at)
        .context("failed to read the commit identity")?
    {
        return Ok(());
    }
    Err(crate::untokened!(
        Owed,
        "`rwv init` commits the files it writes, and no author is configured for that \
         commit. Nothing was written. Configure one (`{}`), then run it again.",
        crate::vcs::spelled(vcs, crate::vcs::Action::SetIdentity)
    ))
}

/// Make the repo at `project_dir`, which holds no `rwv.toml`, a project:
/// write the skeleton `rwv.toml` and the lock driver's attribute line, author
/// the integration files the empty manifest implies as `rwv init` does, and
/// commit those and nothing else.
pub(crate) fn make_repo_a_project(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    history: crate::manifest::History,
    root: &Path,
    name: &crate::manifest::ProjectName,
    project_dir: &Path,
    message: &str,
) -> anyhow::Result<()> {
    write_skeleton(project_dir, history)?;
    let mut written = BTreeSet::from([PathBuf::from(Manifest::FILE_NAME)]);
    if let Some(driver) = vcs.project(project_dir)?.merge_driver() {
        if let Some(declared) = driver.declare(
            &views.handle(vcs, project_dir)?,
            crate::vcs::DeclareIn::WorkingCopy,
        )? {
            written.insert(declared.file);
        }
    }
    crate::activate::author_integration_files(root, name)?;
    let manifest = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
    written.insert(write_first_lock(views, root, project_dir, &manifest)?);
    written.extend(
        crate::activate::owned_paths(root, name, &manifest)
            .into_iter()
            .map(PathBuf::from),
    );
    views.wrote_files(project_dir);
    commit_written(vcs, views, project_dir, &written, message)
}

/// Refuse an adopted repository's lock that a newer rwv wrote: the first lock
/// would replace fields this rwv does not read.
fn refuse_newer_lock(
    name: &crate::manifest::ProjectName,
    project_dir: &Path,
) -> anyhow::Result<()> {
    let Ok(text) = crate::manifest::LockFile::path_in(project_dir).read_to_string() else {
        return Ok(());
    };
    match crate::manifest::LockFile::from_json_str(&text) {
        Err(e) if e.downcast_ref::<crate::manifest::NewerRwvLock>().is_some() => Err(
            crate::check::UnparseableProjectKind::refusal(e, name, project_vcs().as_ref()),
        ),
        _ => Ok(()),
    }
}

/// Write the lock `manifest` implies into `project_dir`, so a new project is
/// never lockless; the path written, relative to `project_dir`.
fn write_first_lock(
    views: &crate::views::Views,
    root: &Path,
    project_dir: &Path,
    manifest: &Manifest,
) -> anyhow::Result<PathBuf> {
    let lock = crate::lock::generate_lock(views, manifest, root, None, true)?;
    crate::lock::write_lock_in(views, &lock, project_dir)?;
    Ok(PathBuf::from(crate::manifest::LockFile::FILE_NAME))
}

/// Commit `written` (relative to `project_dir`) and nothing else, as far as
/// each still differs from the committed tree.
fn commit_written(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    written: &BTreeSet<PathBuf>,
    message: &str,
) -> anyhow::Result<()> {
    let dirty: BTreeSet<PathBuf> = views
        .checkout(vcs, project_dir)
        .map(|view| view.reported_paths())
        .context("failed to read project repo status")?
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let paths: Vec<String> = written
        .intersection(&dirty)
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    if paths.is_empty() {
        return Ok(());
    }
    let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let committed = views
        .stage(vcs, project_dir, crate::vcs::Staging::Add(&refs))
        .map_err(anyhow::Error::from)
        .and_then(|()| {
            crate::repin::commit(
                vcs,
                views,
                project_dir,
                &refs,
                message,
                None,
                &crate::repin::Naming::Unnamed,
            )
        });
    match committed {
        Ok(true) => {
            eprintln!("Committed {}", paths.join(", "));
            Ok(())
        }
        Ok(false) => Ok(()),
        Err(refused) => Err(refused.context(format!(
            "the commit was refused: {} {} written in {} and not committed, and the project \
             is not activated",
            paths.join(", "),
            if paths.len() == 1 { "is" } else { "are" },
            project_dir.display()
        ))),
    }
}

/// Record the branch the new project repo is on as `declared`, unless a record
/// already says how it is used.
fn record_trunk(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    name: &crate::manifest::ProjectName,
    project_dir: &Path,
) -> anyhow::Result<()> {
    crate::branch::record_trunk(vcs, views, name, project_dir).with_context(|| {
        format!(
            "could not record the branch {} is on; once the cause is fixed, run \
             `rwv branch set-mode <branch> declared` in it",
            project_dir.display()
        )
    })
}

/// The remote URL `--provider <registry>/<owner>` names for project `name`.
fn provider_remote_url(provider: &str, name: &str) -> anyhow::Result<CloneUrl> {
    let (registry_name, owner) = provider.split_once('/').ok_or_else(|| {
        refusal(
            RefusalKind::MalformedProvider,
            format!(
                "invalid --provider format '{provider}', expected 'registry/owner' \
                 (e.g., 'github/myorg')"
            ),
        )
    })?;

    // Look up the registry to get the clone URL pattern. Parse into
    // `RegistryName` at the boundary so the comparison goes through the
    // newtype's PartialEq — any future normalization (case, prefixes)
    // applies here automatically.
    let target = crate::registry::RegistryName::new(registry_name);
    let registries = builtin_registries();
    let registry = registries
        .iter()
        .find(|r| r.name() == &target)
        .ok_or_else(|| {
            let names = crate::registry::builtin_registry_names();
            let known: Vec<&str> = names.iter().map(|n| n.as_str()).collect();
            refusal(
                RefusalKind::UnknownRegistry,
                format!(
                    "unknown registry '{registry_name}'. Known registries: {}",
                    known.join(", ")
                ),
            )
        })?;

    registry
        .clone_url(&RepoId::new(owner, name))
        .ok_or_else(|| {
            refusal(
                RefusalKind::ProviderCannotMintUrl,
                format!(
                    "'{registry_name}' cannot name a repository from an owner and a project \
                 name alone. Create the project without --provider (`rwv init {name} --history <linear|merge|ff-only>`), \
                 then set the remote once the repo exists."
                ),
            )
        })
}
