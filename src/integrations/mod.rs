pub mod cargo_workspace;
pub mod go_work;
pub mod merge;
pub mod npm_workspaces;
pub mod pnpm_workspaces;
pub mod static_files;
pub mod uv_workspace;
pub mod vscode_workspace;

use crate::integration::{
    DrivesTool, HookOutcome, Install, InstallRun, Integration, IntegrationContext, MissingTool,
    Tool,
};
use crate::tool_program::ToolProgram;

pub use cargo_workspace::CargoWorkspace;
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

/// What a failure can mean of a run that installs only what `lock` records.
pub(crate) fn locked_fails(integration: &str, lock: &str) -> String {
    format!(
        "`locked = true` in `[integrations.{integration}]` \
         installs only what {lock} records, so a lock that does not match the members \
         fails the hook; `rwv integration set {integration} locked false` lets it update {lock}"
    )
}

/// The run `integration` asks for, once why there is none yet has been said.
pub(crate) fn run_asked_for(
    integration: &dyn Integration,
    ctx: &IntegrationContext,
) -> anyhow::Result<Option<InstallRun>> {
    Ok(match integration.install(ctx)? {
        Install::Nothing => None,
        Install::Waits(said) => {
            eprintln!("{said}");
            None
        }
        Install::Runs(run) => Some(run),
    })
}

/// Have `integration`'s tool do `run`.
pub(crate) fn install<I: DrivesTool>(
    integration: &I,
    ctx: &IntegrationContext,
    run: &InstallRun,
) -> anyhow::Result<HookOutcome> {
    integration.require_tool_release()?;
    let Some(status) = run_install_tool(I::TOOL, run.args, ctx.workspace_root())? else {
        return Ok(HookOutcome::ToolMissing(MissingTool::of::<I>()));
    };
    if status.success() {
        return Ok(HookOutcome::Done);
    }
    Err(crate::untokened!(
        IntegrationChannel,
        "{}",
        failed(I::TOOL, run, &format!(" ({status})"))
    ))
}

/// What is said of `run` of `tool`, which failed with `how`.
pub(crate) fn failed(tool: Tool, run: &InstallRun, how: &str) -> String {
    let meaning = run.if_it_fails.iter().map(|it| format!("; {it}"));
    let args = run.args.join(" ");
    format!("{tool} {args} failed{how}{}", meaning.collect::<String>())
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
        let Some(member) = ctx.active_repos().find(|rp| {
            entry == rp.as_str()
                || entry
                    .strip_prefix(rp.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        }) else {
            continue;
        };
        let member = member.as_str();
        let files = ctx.member_files();
        let (missing, way_on) = if !files.has_folder(member) {
            (
                "its checkout".to_string(),
                "`rwv update` clones a member whose checkout is missing".to_string(),
            )
        } else if entry == member && !files.has(&format!("{member}/{manifest}")) {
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
fn run_install_tool(
    tool: Tool,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integration::IntegrationContextBase;
    use crate::manifest::{Manifest, ProjectName};
    use crate::workspace::WorkspaceSession;
    use std::collections::{BTreeMap, HashMap};
    use std::path::Path;

    const LIB: &str = "github/acme/lib";
    const LOCKS: [&str; 4] = [
        "Cargo.lock",
        "package-lock.json",
        "pnpm-lock.yaml",
        "uv.lock",
    ];

    fn weave() -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = crate::tempdir().unwrap();
        let to_be = dir.path().join("to-be");
        let write = |path: &Path, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        for (file, of_member, of_project) in [
            (
                "Cargo.toml",
                "[package]\nname = \"lib\"\n".to_owned(),
                format!("[workspace]\nmembers = [\"{LIB}\"]\n"),
            ),
            (
                "package.json",
                "{\"name\": \"lib\"}".to_owned(),
                format!("{{\"workspaces\": [\"{LIB}\"]}}"),
            ),
            (
                "pyproject.toml",
                "[project]\nname = \"lib\"\n".to_owned(),
                format!("[tool.uv.workspace]\nmembers = [\"{LIB}\"]\n"),
            ),
        ] {
            write(&dir.path().join(LIB).join(file), &of_member);
            write(&to_be.join(file), &of_project);
        }
        (dir, to_be)
    }

    /// What each integration with a tool answers, by its lock file.
    fn answers(
        root: &Path,
        to_be: &Path,
        is_locked: bool,
    ) -> BTreeMap<String, Result<String, String>> {
        let mut manifest = format!(
            "history = \"linear\"\n[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \
             \"https://example.invalid/acme/lib.git\"\nbranch = \"main\"\nrole = \"owned\"\n"
        );
        let all = builtin_integrations();
        let with_tool = || all.iter().filter(|it| it.has_install_hook());
        for it in with_tool() {
            manifest += &format!("[integrations.{}]\nlocked = {is_locked}\n", it.name());
        }
        let manifest = Manifest::from_toml_str(&manifest).unwrap();
        let project = ProjectName::new("demo").unwrap();
        let (session, detected) = (WorkspaceSession::new(root), HashMap::new());
        let base = IntegrationContextBase::new(&session, &project, &detected, None);
        let base = base.rehearsed_in(to_be);
        let answer = |it: &dyn Integration| {
            let ctx = base.build_context(&manifest.integrations[it.name()], &manifest);
            match it.install(&ctx) {
                Ok(Install::Runs(run)) => Ok(format!("{} {}", run.lock, run.args.join(" "))),
                Ok(other) => panic!("{}: {other:?}", it.name()),
                Err(why) => Err(format!("{why:#}")),
            }
        };
        let answers = with_tool().map(|it| (it.name().to_owned(), answer(it.as_ref())));
        answers.collect()
    }

    fn runs(answers: BTreeMap<String, Result<String, String>>) -> Vec<String> {
        answers.into_values().map(Result::unwrap).collect()
    }

    #[test]
    fn each_tool_is_chosen_by_the_files_that_are_to_be_and_nothing_is_written() {
        let (dir, to_be) = weave();
        let root = dir.path();

        assert_eq!(
            runs(answers(root, &to_be, false)),
            [
                "Cargo.lock generate-lockfile",
                "package-lock.json install",
                "pnpm-lock.yaml install",
                "uv.lock sync",
            ]
        );
        for (integration, answer) in answers(root, &to_be, true) {
            let why = answer.unwrap_err();
            let names_the_way_out = format!("integration set {integration} locked false");
            assert!(why.contains(&names_the_way_out), "{why}");
        }
        for lock in LOCKS {
            assert!(!to_be.join(lock).exists() && !root.join(lock).exists());
            std::fs::write(to_be.join(lock), "version = 4\n").unwrap();
        }
        assert_eq!(
            runs(answers(root, &to_be, false))[0],
            "Cargo.lock fetch",
            "a resolve that is recorded is kept"
        );
        assert_eq!(
            runs(answers(root, &to_be, true)),
            [
                "Cargo.lock fetch --locked",
                "package-lock.json ci",
                "pnpm-lock.yaml install --frozen-lockfile",
                "uv.lock sync --locked",
            ]
        );
    }

    #[test]
    fn cargo_waits_for_a_member_that_is_not_there_and_names_the_projects_own_file() {
        let (dir, to_be) = weave();
        std::fs::write(
            to_be.join("Cargo.toml"),
            format!("[workspace]\nmembers = [\"{LIB}\", \"github/acme/gone\"]\n"),
        )
        .unwrap();
        let project = ProjectName::new("demo").unwrap();
        let (session, detected) = (WorkspaceSession::new(dir.path()), HashMap::new());
        let manifest = Manifest::from_toml_str(&format!(
            "history = \"linear\"\n[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \
             \"https://example.invalid/acme/lib.git\"\nbranch = \"main\"\nrole = \"owned\"\n"
        ))
        .unwrap();
        let base = IntegrationContextBase::new(&session, &project, &detected, None);
        let base = base.rehearsed_in(&to_be);
        let config = Default::default();
        let place = crate::workspace::project_dir(dir.path(), &project).join("Cargo.toml");
        let place = place.display().to_string();

        let answer = CargoWorkspace.install(&base.build_context(&config, &manifest));

        assert!(
            matches!(&answer, Ok(Install::Waits(said))
                if said.contains("github/acme/gone") && said.contains(&place)),
            "{answer:?}"
        );

        std::fs::remove_file(to_be.join("Cargo.toml")).unwrap();
        let answer = CargoWorkspace.install(&base.build_context(&config, &manifest));

        let refused = format!("{:#}", answer.unwrap_err());
        assert!(refused.contains(&format!("missing: {place};")), "{refused}");
    }
}
