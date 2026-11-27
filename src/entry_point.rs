//! A project's named entry points: the commands its `rwv.toml` declares under
//! `[run.<name>]`, which rwv runs only when an operator names one to
//! `rwv run`. Nothing else runs them.

use crate::add_remove::find_project;
use crate::manifest::{EntryPoint, Manifest};
use crate::refusal::RefusalKind;
use crate::workspace::WorkspaceContext;
use std::ffi::OsString;
use std::path::Path;

/// `rwv run` with no name: each entry point and its command, one per line.
pub fn list(ctx: &WorkspaceContext) -> anyhow::Result<()> {
    let (project, project_dir) = find_project(ctx)?;
    let manifest = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
    if manifest.run.is_empty() {
        eprintln!(
            "project `{project}` declares no entry point; `rwv entry-point set <name> -- \
             <command>...` declares one"
        );
        return Ok(());
    }
    for (name, point) in &manifest.run {
        outln!("{name}: {}", spelled(&point.command));
    }
    Ok(())
}

/// `rwv run <name> [-- <args>...]`: the entry point's command, with `args`
/// after it, in the project's directory, its exit status rwv's own.
pub fn run(
    ctx: &WorkspaceContext,
    name: &str,
    args: &[OsString],
) -> anyhow::Result<std::convert::Infallible> {
    let (project, project_dir) = find_project(ctx)?;
    let manifest = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
    let Some(point) = manifest.run.get(name) else {
        let declared: Vec<&str> = manifest.run.keys().map(String::as_str).collect();
        let listed = match declared.as_slice() {
            [] => "it declares none".to_owned(),
            names => format!("it declares {}", names.join(", ")),
        };
        crate::refuse!(
            RefusalKind::UndeclaredEntryPoint,
            "project `{project}` declares no entry point `{name}`: {listed}; `rwv entry-point \
             set {name} -- <command>...` declares it"
        );
    };
    let mut command = std::process::Command::new(program(&point.command[0], &project_dir));
    command
        .args(&point.command[1..])
        .args(args)
        .current_dir(&project_dir);
    for (key, value) in crate::plugins::envelope_vars(Some(&ctx.resolution())) {
        command.env(key, value);
    }
    crate::plugins::leave_interrupts_to_the_plugin();
    let status = command.status().map_err(|e| {
        anyhow::Error::new(e).context(format!(
            "rwv run {name}: could not start `{}`",
            point.command[0]
        ))
    })?;
    if let Some(code) = status.code() {
        std::process::exit(code);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            eprintln!("rwv run {name}: terminated by signal {signal}");
            std::process::exit(128 + signal);
        }
    }
    std::process::exit(1);
}

/// `rwv entry-point set <name> -- <command>...`.
pub fn set(ctx: &WorkspaceContext, name: &str, command: Vec<String>) -> anyhow::Result<()> {
    judge_name(name)?;
    if command.is_empty() {
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`rwv entry-point set {name}` names no command: give it after `--`, as in `rwv \
             entry-point set {name} -- sh scripts/{name}.sh`"
        );
    }
    let shown = spelled(&command);
    let wanted = command.clone();
    change(
        ctx,
        name,
        Some(EntryPoint { command }),
        format!("entry-point set {name}\n\n  - {name}: {shown}"),
        format!("Set the entry point `{name}` to run `{shown}`"),
        |held| {
            held.filter(|held| held.command == wanted)
                .map(|_| format!("entry point `{name}` already runs `{shown}`; nothing to change"))
        },
    )?;
    Ok(())
}

/// `rwv entry-point remove <name>`.
pub fn remove(ctx: &WorkspaceContext, name: &str) -> anyhow::Result<()> {
    judge_name(name)?;
    change(
        ctx,
        name,
        None,
        format!("entry-point remove {name}"),
        format!("Removed the entry point `{name}`"),
        |held| {
            held.is_none()
                .then(|| format!("no entry point `{name}` is declared; nothing to change"))
        },
    )?;
    Ok(())
}

fn judge_name(name: &str) -> anyhow::Result<()> {
    if !crate::manifest::is_entry_point_name(name) {
        crate::refuse!(
            RefusalKind::EntryPointName,
            "`{name}` is not an entry point's name: lowercase letters and digits in words \
             joined by `-`, starting with a letter, as in `install` or `build-docs`"
        );
    }
    Ok(())
}

/// Write `point` (none removes it) as `[run.<name>]` in the active project's
/// `rwv.toml`, say `said`, and commit it, unless `unchanged` says, from what
/// stands, that nothing changes.
fn change(
    ctx: &WorkspaceContext,
    name: &str,
    point: Option<EntryPoint>,
    message: String,
    said: String,
    unchanged: impl FnOnce(Option<&EntryPoint>) -> Option<String>,
) -> anyhow::Result<()> {
    let (project, project_dir) = find_project(ctx)?;
    let views = &crate::views::Views::new();
    crate::diagnosis::settle_project_drift(views, &project, &project_dir)?;
    let manifest_path = project_dir.join(Manifest::FILE_NAME);
    let before = Manifest::from_path(&manifest_path)?;
    if let Some(said) = unchanged(before.run.get(name)) {
        eprintln!("{said}");
        return Ok(());
    }
    crate::manifest_commit::judge(views, &project_dir)?;
    let (key, value) = (name.to_owned(), point);
    let apply = move |m: &mut Manifest| match &value {
        Some(point) => {
            m.run.insert(key.clone(), point.clone());
        }
        None => {
            m.run.remove(&key);
        }
    };
    Manifest::edit_file(&manifest_path, &apply)?;
    eprintln!("{said}");
    let on_disk = Manifest::from_path(&manifest_path)?;
    let authored =
        crate::manifest_commit::authored_across(views, ctx, &project, &[&before, &on_disk]);
    crate::manifest_commit::commit(
        views,
        &crate::manifest_commit::MemberCommit {
            project: &project,
            project_dir: &project_dir,
            edit_manifest: &apply,
            edit_lock: None,
            authored: &authored,
            message: &message,
            naming: crate::repin::Naming::Unnamed,
        },
    )?;
    Ok(())
}

/// The program `word` names, a path relative to the project's directory
/// where it names one by a separator, as the command reads in `rwv.toml`.
fn program(word: &str, project_dir: &Path) -> std::path::PathBuf {
    let path = Path::new(word);
    if path.is_relative() && path.components().count() > 1 {
        project_dir.join(path)
    } else {
        path.to_path_buf()
    }
}

fn spelled(command: &[String]) -> String {
    command.join(" ")
}
