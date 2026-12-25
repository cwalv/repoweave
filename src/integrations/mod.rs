pub mod cargo_workspace;
pub mod gita;
pub mod go_work;
pub mod merge;
pub mod npm_workspaces;
pub mod pnpm_workspaces;
pub mod static_files;
pub mod uv_workspace;
pub mod vscode_workspace;

use crate::integration::Integration;
use crate::tool_program::ToolProgram;

pub use cargo_workspace::CargoWorkspace;
pub use gita::Gita;
pub use go_work::GoWork;
pub use npm_workspaces::NpmWorkspaces;
pub use pnpm_workspaces::PnpmWorkspaces;
pub use static_files::StaticFiles;
pub use uv_workspace::UvWorkspace;
pub use vscode_workspace::VscodeWorkspace;

/// Returns all built-in integrations.
pub fn builtin_integrations() -> Vec<Box<dyn Integration>> {
    vec![
        Box::new(NpmWorkspaces),
        Box::new(PnpmWorkspaces),
        Box::new(GoWork),
        Box::new(UvWorkspace),
        Box::new(CargoWorkspace),
        Box::new(Gita),
        Box::new(VscodeWorkspace),
        Box::new(StaticFiles),
    ]
}

/// Whether `[integrations.<name>]` sets `locked = true`.
pub(crate) fn installs_locked(
    ctx: &crate::integration::IntegrationContext,
) -> anyhow::Result<bool> {
    Ok(ctx
        .config()
        .settings::<crate::manifest::LockedInstallConfig>()?
        .locked)
}

/// The refusal of a locked install hook that has no lockfile to install from.
pub(crate) fn locked_without_a_lock(integration: &str, lock: &str) -> anyhow::Error {
    crate::untokened!(
        IntegrationChannel,
        "{lock} records no resolve, and `locked = true` in `[integrations.{integration}]` \
         installs only from one, so the install hook did not run; \
         `rwv integration set {integration} locked false` lets it write {lock}"
    )
}

/// The failure of an install hook: `command` exited with `status`.
pub(crate) fn install_failed(
    integration: &str,
    command: &str,
    status: std::process::ExitStatus,
    locked_lock: Option<&str>,
) -> anyhow::Error {
    match locked_lock {
        None => crate::untokened!(IntegrationChannel, "{command} failed ({status})"),
        Some(lock) => crate::untokened!(
            IntegrationChannel,
            "{command} failed ({status}); `locked = true` in `[integrations.{integration}]` \
             installs only what {lock} records, so a lock that does not match the members \
             fails the hook; `rwv integration set {integration} locked false` lets it update {lock}"
        ),
    }
}

/// The `tool-missing` finding for the tool `integration` declares, when it is
/// not on `PATH`. `consequence` follows the sentence, for an integration that
/// carries on without the tool.
/// The consequence of a missing tool that writes `file` at the weave root: the
/// weave-root link surfaced for it points at nothing until the tool runs.
pub(crate) fn unwritten_file(file: &str) -> String {
    format!("; {file}, which it writes, does not exist, and its weave-root link points at nothing until it does")
}

pub(crate) fn tool_missing_issue<I: crate::integration::DrivesTool>(
    ctx: &crate::integration::IntegrationContext,
    integration: &I,
    consequence: &str,
) -> Option<crate::integration::Issue> {
    if ToolProgram::of(I::TOOL).is_some() {
        return None;
    }
    Some(crate::integration::Issue {
        source: crate::integration::IssueSource::integration(integration.name()),
        severity: crate::integration::Severity::Warning,
        message: format!(
            "{} is not on PATH{consequence}; install it, or `{}` turns this integration off \
             for the project",
            I::TOOL,
            ctx.rwv_line(&format!(
                "integration set-enabled {} false",
                integration.name()
            ))
        )
        .into(),
        kind: crate::integration::IssueKind::ToolMissing,
        safe_to_fix: true,
    })
}

/// Refuses an install hook whose authored list names a member of `rwv.toml`
/// whose checkout is gone, or whose manifest is gone where the entry is the
/// member itself. An entry inside a member that is there, or in no member, is
/// the tool's to judge.
pub(crate) fn require_listed_members_present(
    ctx: &crate::integration::IntegrationContext,
    integration: &str,
    listed: &[String],
    manifest: &str,
) -> anyhow::Result<()> {
    for entry in listed.iter().filter(|e| !e.starts_with('!')) {
        let entry = entry.strip_prefix("./").unwrap_or(entry);
        let Some((member, _)) = ctx.active_repos().find(|(rp, _)| {
            entry == rp.as_str()
                || entry
                    .strip_prefix(rp.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        }) else {
            continue;
        };
        let member = member.as_str();
        let dir = ctx.workspace_root().join(member);
        let (missing, way_on) = if !dir.is_dir() {
            (
                "its checkout".to_string(),
                "`rwv update` clones a member whose checkout is missing".to_string(),
            )
        } else if entry == member && !dir.join(manifest).exists() {
            (
                manifest.to_string(),
                format!(
                    "restore {manifest} in it, or `{}` if the member should go",
                    crate::workspace::spelled_here(format!("rwv member remove {member}"))
                ),
            )
        } else {
            continue;
        };
        let within = if entry == member {
            String::new()
        } else {
            format!(", in member `{member}`")
        };
        return Err(crate::untokened!(
            IntegrationChannel,
            "{integration} lists `{entry}`{within} as a workspace member but {missing} is missing, \
             so the install hook did not run and the lock stays as it was; {way_on}, \
             then `rwv materialize`"
        ));
    }
    Ok(())
}

/// Run an install hook's tool from the weave root `root`, or `Ok(None)` without
/// spawning anything when `tool` is not on `PATH`.
///
/// The lookup comes first because a spawn error cannot say which input was
/// missing: a working directory that does not exist fails with the same
/// not-found kind as a program that does not.
///
/// The tool's stdout goes to rwv's stderr: a verb that runs hooks may owe its
/// own stdout to a machine — `--json`, or the bare path `workweave create
/// --hook-mode` prints for the agent runtime that reads it.
pub(crate) fn run_install_tool(
    tool: crate::integration::Tool,
    args: &[&str],
    root: &std::path::Path,
) -> anyhow::Result<Option<std::process::ExitStatus>> {
    use anyhow::Context;
    let Some(program) = ToolProgram::of(tool) else {
        return Ok(None);
    };
    program
        .command()
        .args(args)
        .current_dir(root)
        .stdout(std::io::stderr())
        .status()
        .map(Some)
        .with_context(|| format!("failed to run {program}"))
}
