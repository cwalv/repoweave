//! Argument dispatch for the `rwv` binary: everything between clap's parse
//! and the verb handlers.
//!
//! Dispatch lives in the library rather than in `main.rs`, and that is
//! load-bearing rather than tidy. A `[[bin]]` target is a *separate crate*
//! from the `[lib]`, so a dispatch layer in `main.rs` can only reach the
//! library through its `pub` surface — which would force the consent tokens
//! to expose a `pub` mint for dispatch to call, and a `pub` mint is reachable
//! from every module of the library, `vcs.rs` included. With dispatch
//! in-crate the mint narrows to `pub(in crate::cli)` and the compiler
//! enforces that only the flag module can construct one. See
//! [`super::consent`].
//!
//! `main.rs` is a shim over [`run`] and holds no logic of its own.

use crate::activate;
use crate::add_remove;
use crate::check;
use crate::cli::{
    consent, BackupAction, BranchAction, Cli, Commands, IntegrationAction, MemberAction,
    SetupAction, WorkweaveAction,
};
use crate::clone;
use crate::explain;
use crate::fetch;
use crate::init;
use crate::lock;
use crate::member_selection::MemberSelection;
use crate::plugins;
use crate::prime;
use crate::pull;
use crate::push;
use crate::setup;
use crate::status;
use crate::sync;
use crate::update;
use crate::update_remote;

use crate::manifest::{ProjectName, WorkweaveName};
use crate::parallel::OutputMode;
use crate::path_spelling::CanonicalPath;
use crate::refusal::{refusal, RefusalKind};
use crate::workspace::{acquire_origin_dir, WorkspaceContext};

use super::operand::{InvocationDir, Operand};
use anyhow::Context;
use clap::{CommandFactory, FromArgMatches};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The `-C <path>` directory, read from the process cwd, which must exist.
///
/// A bare `<project>--<name>` string that matches the workweave name shape but
/// does not exist as a path gets a corrective error pointing at
/// `-w/--workweave`.
fn resolve_cwd_override(operand: Operand, cwd: &InvocationDir) -> anyhow::Result<InvocationDir> {
    let raw = operand.text().to_string_lossy().into_owned();
    let p = operand.locate(cwd);

    // Before trying to canonicalize, check whether this looks like a
    // workweave name (<project>--<name>) that does not exist on disk.
    // That is the most common mistake: passing a workweave identity to
    // -C instead of -w/--workweave.
    if !p.exists() && crate::naming::has_flat_address_shape(&raw) {
        crate::refuse!(
            RefusalKind::WrongAddressFlag,
            "'-C {raw}' looks like a workweave name rather than a path, \
             and no path exists at '{raw}'.\n\
             \n\
             To address a workweave by name, use -w/--workweave:\n\
             \n  rwv -w {raw} <verb>\n\
             \n\
             To address by path, pass the full path to the workweave directory."
        );
    }

    InvocationDir::at(&p)
        .with_context(|| format!("'-C {raw}': path does not exist or cannot be accessed"))
}

/// What `rwv branch set-mode [W] MODE [--target T]` asks for: the last word is
/// the mode, so a branch named like a mode is still a branch when two words
/// are given. A mode that is neither, `--target` with `declared`, and
/// `feature` without `--target` are usage errors, as clap's own are.
fn branch_entries(
    existing: Vec<String>,
    created: Vec<String>,
    pins: Vec<String>,
) -> anyhow::Result<Vec<crate::member_branch::BranchEntry>> {
    use crate::member_branch::{BranchEntry, Creation};
    let entries = existing
        .iter()
        .map(|spec| BranchEntry::parse(spec, Creation::Existing))
        .chain(
            created
                .iter()
                .map(|spec| BranchEntry::parse(spec, Creation::New)),
        )
        .collect::<anyhow::Result<Vec<_>>>()?;
    BranchEntry::pinned(entries, &pins)
}

fn spelling_of(target: Option<String>, declared: bool) -> Option<crate::switch::Spelling> {
    match (target, declared) {
        (Some(target), _) => Some(crate::switch::Spelling::Target(target)),
        (None, true) => Some(crate::switch::Spelling::Declared),
        (None, false) => None,
    }
}

fn set_mode_request(mut words: Vec<String>, target: Option<String>) -> crate::branch::SetMode {
    use clap::error::ErrorKind;
    let usage = |kind: ErrorKind, message: String| -> ! {
        Cli::command()
            .find_subcommand_mut("branch")
            .and_then(|branch| branch.find_subcommand_mut("set-mode"))
            .expect("`branch set-mode` is a Commands variant")
            .error(kind, message)
            .exit()
    };
    let mode_word = words.pop().expect("clap requires at least one word");
    let branch = words.pop();
    let mode = <crate::records::Mode as clap::ValueEnum>::from_str(&mode_word, false)
        .unwrap_or_else(|_| {
            usage(
                ErrorKind::InvalidValue,
                format!(
                    "`{mode_word}` is not a mode: expected `feature` or `declared`, after the \
                     branch when one is named (`rwv branch set-mode [W] <feature|declared>`)"
                ),
            )
        });
    match (mode, &target) {
        (crate::records::Mode::Feature, None) => usage(
            ErrorKind::MissingRequiredArgument,
            "`feature` needs `--target <T>`, the branch the feature lands into".to_owned(),
        ),
        (crate::records::Mode::Declared, Some(_)) => usage(
            ErrorKind::ArgumentConflict,
            "`declared` takes no `--target`: only a feature lands into a target".to_owned(),
        ),
        _ => {}
    }
    crate::branch::SetMode {
        branch,
        mode,
        target,
    }
}

/// The `-w` address for a `<project>--<name>` argument whose project half was
/// spelled with `/`, or `None` when `raw` is not that mistake.
///
/// Only the project half is re-spelled: a workweave name may not contain `/`
/// at all, so a `/` on the right of the separator is a path and not an address
/// missing its encoding.
fn flat_spelling_of(raw: &str) -> Option<String> {
    let (project, name) = crate::naming::split_at_weave_separator(raw)?;
    let id = crate::manifest::WorkweaveId {
        project: ProjectName::new(project).ok()?,
        name: WorkweaveName::new(name).ok()?,
    };
    let flat = id.flat();
    crate::naming::has_flat_address_shape(flat.as_str()).then(|| flat.to_string())
}

/// Resolve the workweave directory for a `-w <project>--<name>` argument.
///
/// ## Validation
///
/// The argument must carry the separator with something on each side of it,
/// and must not be path-shaped: a `/` or `\`, or an argument that exists on
/// disk, gets a corrective error pointing at `-C`. That is the whole of the
/// form check, and it decides only which refusal to print — where the halves
/// end is not its question, because nothing downstream reads them.
///
/// ## Resolution
///
/// Workspace is located from `workspace_origin` (already resolved from `-C` or
/// process cwd). The address is then **resolved, not decoded**: every
/// `(project, name)` pair the weave's registries record is rendered and the
/// ones spelling `raw` are kept, and the unique match is confirmed against its
/// `.rwv-workweave` marker. A project half nothing recorded therefore reports
/// that no such workweave exists, where reading the project out of the string
/// reported that the operator's typo was not a valid project name.
///
/// ## Return value
///
/// Returns `(workweave_path, project)` — the path to feed to the resolver as
/// origin, and the project of the pair the address resolved to.
fn resolve_workweave_flag(
    raw: &str,
    workspace_origin: &Path,
    command: Option<&Commands>,
) -> anyhow::Result<(PathBuf, ProjectName)> {
    // A path-shaped argument (contains a separator) is a mistake: -C handles
    // path addressing. Give a corrective error rather than a confusing
    // "not found" message.
    if raw.contains('/') || raw.contains('\\') {
        if let Some(flat) = flat_spelling_of(raw) {
            crate::refuse!(
                RefusalKind::WrongAddressFlag,
                "'-w {raw}' contains a path separator. A workweave address renders a \
                 multi-segment project name's `/` as `+`:\n\
                 \n  rwv -w {flat} <verb>\n\
                 \n\
                 To address a workweave by path instead, pass -C the full path to the \
                 workweave's directory — the address is not one."
            );
        }
        crate::refuse!(
            RefusalKind::WrongAddressFlag,
            "'-w {raw}' contains a path separator — it looks like a path, not a workweave name.\n\
             \n\
             To address a workweave by path, use -C with the full path to its directory:\n\
             \n  rwv -C {word} <verb>\n\
             \n\
             To address by name, pass <project>--<name> with no separators.",
            word = crate::path_spelling::command_word(Path::new(raw))
        );
    }
    // If the argument exists on disk as a path, the operator probably meant -C.
    if Path::new(raw).exists() {
        crate::refuse!(
            RefusalKind::WrongAddressFlag,
            "'-w {raw}' exists on disk as a path.\n\
             \n\
             To address a workweave by path, use -C:\n\
             \n  rwv -C {word} <verb>\n\
             \n\
             To address by name, pass <project>--<name> (bare name, no path separators).",
            word = crate::path_spelling::command_word(Path::new(raw))
        );
    }

    let (project_str, name_str) =
        crate::naming::split_at_weave_separator(raw).ok_or_else(|| {
            refusal(
                RefusalKind::MalformedWorkweaveAddress,
                format!(
                    "'-w {raw}' is not in the required <project>--<name> form.\n\
                     \n\
                     Provide both the project and the workweave name separated by `--`:\n\
                     \n  rwv -w <project>--<name> <verb>\n\
                     \n\
                     Example:  rwv -w myproj--hotfix land"
                ),
            )
        })?;

    if project_str.is_empty() || name_str.is_empty() {
        crate::refuse!(
            RefusalKind::MalformedWorkweaveAddress,
            "'-w {raw}' is not in the required <project>--<name> form: \
             both the project and name must be non-empty.\n\
             \n\
             Example:  rwv -w myproj--hotfix land"
        );
    }

    // Find the primary workspace root from the workspace_origin path (from -C
    // or process cwd). The registry lives on the primary; look up from there.
    let primary_ctx = WorkspaceContext::resolve_unbound(workspace_origin).with_context(|| {
        format!(
            "'-w {raw}': could not locate a workspace from {}",
            workspace_origin.display()
        )
    })?;
    let primary_root = primary_ctx.primary_path().to_path_buf();

    let recorded = crate::workweave::registered_workweaves(&primary_root);
    let matched = crate::naming::resolve_flat_address(raw, &recorded);

    let crate::manifest::WorkweaveId { project, name } = match matched.as_slice() {
        [id] => id,
        [] => return Err(no_such_workweave(raw, &recorded)),
        ambiguous => {
            return Err(crate::untokened!(
                InternalInvariant,
                "'-w {raw}' renders {} registered workweaves, which the name rules \
                 make impossible",
                ambiguous.len(),
            ))
        }
    };

    if let Some(recorded) = crate::workweave::recorded_workweave_dir(&primary_root, project, name)?
    {
        choose_engine(command, &recorded)?;
        if recorded.is_dir() {
            crate::workspace::reconcile_invocation(&recorded, |root| {
                reconcile_policy(command, root)
            })?;
        }
    }

    // The pair is recorded; whether the directory it points at still is a
    // workweave of that project is the marker round-trip's question.
    let workweave_path =
        crate::workweave::resolve_registered_workweave(&primary_root, project, name).with_context(
            || format!("'-w {raw}': registry lookup failed for project `{project}`, name `{name}`"),
        )?;

    match workweave_path {
        Some(path) => Ok((path, project.clone())),
        None if crate::workweave_index::lookup_raw(&primary_root, project, name)?
            .is_some_and(|recorded| recorded.as_path().symlink_metadata().is_err()) =>
        {
            crate::refuse!(
                RefusalKind::StaleRegistryEntry,
                "'-w {raw}' is recorded for project `{project}` as workweave `{name}`, but the \
                 directory it is recorded at is gone. If it moved, run `rwv doctor --fix` \
                 inside it, which records it where it stands; if it is gone, `rwv workweave \
                 delete {name} --project {project}` removes what is left of it."
            )
        }
        // Listing `raw` back to the operator as a candidate is what a plain
        // "no such workweave" would do here, since the entry is recorded.
        None => crate::refuse!(
            RefusalKind::StaleRegistryEntry,
            "'-w {raw}' is recorded for project `{project}` as workweave `{name}`, but that \
             registry entry does not round-trip through a `.rwv-workweave` marker — the \
             directory is gone, or is another workspace's.\n\
             \n\
             Run `rwv doctor --fix` to prune or re-adopt the entry, then retry."
        ),
    }
}

/// The `-w` refusal for an address nothing recorded renders.
///
/// The candidate menu is every address the weave can actually be given, which
/// is what makes a mistyped project half legible — it is listed beside the
/// spellings that would have worked, where reading the project out of the
/// string could only report that the typo was not a valid project name.
fn no_such_workweave(raw: &str, recorded: &[crate::manifest::WorkweaveId]) -> anyhow::Error {
    if recorded.is_empty() {
        return crate::refusal::refusal(
            RefusalKind::NoSuchWorkweave,
            format!(
                "no workweave is addressable as `{raw}` (this weave's registries \
                 record no workweaves at all; create one with \
                 `rwv workweave create <name>`)"
            ),
        );
    }
    let known = recorded
        .iter()
        .map(|id| id.flat().to_string())
        .collect::<Vec<_>>()
        .join("\n  ");
    crate::refusal::refusal(
        RefusalKind::NoSuchWorkweave,
        format!(
            "no workweave is addressable as `{raw}`.\n\
             \n\
             Registered workweaves:\n  {known}\n\
             \n\
             Run `rwv doctor` if a workweave exists on disk but is missing from the registry."
        ),
    )
}

/// Resolve the workspace context for a project-scoped verb and surface the
/// pointer fall-through as a "target:" line to stderr before acting.
///
/// The rule: any project-scoped verb whose project came from the
/// `.rwv-active` pointer (rather than `--project` or a workweave marker)
/// prints the resolved target before acting, so operators catch a wrong
/// pointer at invocation time instead of by post-hoc git-status forensics.
/// Structurally- or explicitly-resolved invocations stay silent.
///
/// When `-w` addressed the workweave,
/// the resolved context's provenance is re-branded from `Marker` to
/// `WorkweaveFlag` before the target-line check runs, so the explicit
/// `-w` addressing form is correctly recorded in the chain-step field
/// and the target line is suppressed (it only fires for `.rwv-active`
/// fall-throughs, never for explicit addressing).
///
/// Every verb resolved here writes into its project, so it also refuses when
/// `.rwv-active` would send it somewhere other than the project whose
/// directory CWD is inside.
///
/// Wrapping resolve + emit in one call keeps the per-verb dispatch site to
/// a single line and makes it impossible to forget the surfacing on a new
/// project-scoped verb.
fn resolve_project_scoped(
    origin_dir: &Path,
    project_override: Option<crate::manifest::ProjectName>,
    binding: Binding,
) -> anyhow::Result<WorkspaceContext> {
    bind_project_scoped(
        WorkspaceContext::resolve_invocation(origin_dir, project_override)?,
        binding,
    )
}

fn bind_project_scoped(
    ctx: WorkspaceContext,
    binding: Binding,
) -> anyhow::Result<WorkspaceContext> {
    ctx.refuse_cwd_in_inactive_project()?;
    refuse_unsettled_lock(&ctx, binding)?;
    Ok(with_target_surfaced(ctx, binding.workweave_flag))
}

/// How a project-scoped verb binds to its project: whether `-w` addressed it,
/// whether the verb writes the project repo or its lock, and whether it
/// commits the project repo.
#[derive(Clone, Copy)]
struct Binding {
    workweave_flag: bool,
    writes_project: bool,
    commits_project: bool,
}

/// Whether `command` writes the project repo or its lock, and so refuses a
/// lock merge driver this release did not set up before it writes anything.
fn writes_project(command: Option<&Commands>) -> bool {
    match command {
        Some(Commands::Member { .. })
        | Some(Commands::Integration { .. })
        | Some(Commands::Lock { .. })
        | Some(Commands::Sync { .. })
        | Some(Commands::Land { .. })
        | Some(Commands::CherryPick { .. })
        | Some(Commands::Pull { .. }) => true,
        Some(Commands::Update { remote, .. }) => *remote,
        Some(Commands::Branch { action }) => !matches!(action, BranchAction::List { .. }),
        Some(Commands::Workweave {
            action: Some(action),
            ..
        }) => matches!(
            action,
            WorkweaveAction::Create { .. }
                | WorkweaveAction::Delete { .. }
                | WorkweaveAction::SetLink { .. }
                | WorkweaveAction::SetCopy { .. }
                | WorkweaveAction::SetDisposable { .. }
        ),
        _ => false,
    }
}

/// The directory a `rwv workweave delete` names, where the index of the
/// weave at `root` records it and nothing stands there, or where its project
/// checkout is gone: deleting that workweave ends what it holds, a lease on
/// the workspace it runs in included.
fn gone_workweave_deleted(command: Option<&Commands>, root: &Path) -> Option<PathBuf> {
    let Some(Commands::Workweave {
        action: Some(WorkweaveAction::Delete { name, project, .. }),
        ..
    }) = command
    else {
        return None;
    };
    let primary = crate::workspace::WorkweaveMarker::read(root)
        .ok()
        .flatten()
        .map_or_else(
            || root.to_path_buf(),
            |marker| marker.primary().as_path().to_path_buf(),
        );
    crate::workspace::discover_projects(&primary)
        .into_iter()
        .filter(|candidate| project.as_deref().is_none_or(|p| candidate.as_str() == p))
        .find_map(|candidate| {
            let name = WorkweaveName::spelled_in(&candidate, name).ok()?;
            let recorded =
                crate::workweave_index::lookup_raw(&primary, &candidate, &name).ok()??;
            let project_gone = crate::workspace::project_dir(recorded.as_path(), &candidate)
                .symlink_metadata()
                .is_err();
            project_gone.then(|| recorded.as_path().to_path_buf())
        })
}

/// `--continue` resumes an operation as its op record has it, so a parameter
/// of a fresh run passed with it is refused, naming each and the resume.
fn refuse_flags_on_continue(command: Option<&Commands>) -> anyhow::Result<()> {
    use crate::op_state::OpVerb;
    let (verb, what, given): (OpVerb, &str, Vec<(bool, &str)>) = match command {
        Some(Commands::Sync {
            from,
            target,
            reset_to_target,
            taken_own,
            taken_landed,
            history,
            json,
            jobs,
            do_continue: true,
            ..
        }) => {
            if *json {
                crate::refuse!(
                    RefusalKind::InapplicableFlag,
                    "`--json` applies only to a sync that starts: a resumed sync reports in \
                     text. Run `{}`.",
                    crate::op_state::resume_command(OpVerb::Sync)
                );
            }
            (
                OpVerb::Sync,
                "sync",
                vec![
                    (from.is_some(), "--from"),
                    (target.is_some(), "--target"),
                    (!reset_to_target.is_empty(), "--reset-to-target"),
                    (!taken_own.is_empty(), "--taken-own"),
                    (!taken_landed.is_empty(), "--taken-landed"),
                    (history.is_some(), "--history"),
                    (jobs.is_some(), "-j"),
                ],
            )
        }
        Some(Commands::Land {
            target,
            taken_own,
            history,
            retire,
            jobs,
            do_continue: true,
            ..
        }) => (
            OpVerb::Land,
            "landing",
            vec![
                (target.is_some(), "--target"),
                (!taken_own.is_empty(), "--taken-own"),
                (history.is_some(), "--history"),
                (*retire, "--retire"),
                (jobs.is_some(), "-j"),
            ],
        ),
        Some(Commands::CherryPick {
            rev,
            mainline,
            except,
            do_continue: true,
            ..
        }) => (
            OpVerb::CherryPick,
            "port",
            vec![
                (rev.is_some(), "<PROJECT-REV>"),
                (mainline.is_some(), "-m"),
                (!except.is_empty(), "--except"),
            ],
        ),
        Some(Commands::Pull {
            merge_upstream,
            reset_to_upstream,
            do_continue: true,
            ..
        }) => (
            OpVerb::Pull,
            "pull",
            vec![
                (*merge_upstream, "--merge-upstream"),
                (*reset_to_upstream, "--reset-to-upstream"),
            ],
        ),
        Some(Commands::Update {
            merge_upstream,
            reset_to_upstream,
            do_continue: true,
            ..
        }) => (
            OpVerb::UpdateRemote,
            "update",
            vec![
                (*merge_upstream, "--merge-upstream"),
                (!reset_to_upstream.is_empty(), "--reset-to-upstream"),
            ],
        ),
        _ => return Ok(()),
    };
    let given: Vec<&str> = given
        .into_iter()
        .filter_map(|(passed, name)| passed.then_some(name))
        .collect();
    if given.is_empty() {
        return Ok(());
    }
    crate::refuse!(
        RefusalKind::InapplicableFlag,
        "`--continue` resumes the {what} as it started, with every parameter from its op \
         record, so {} cannot be passed again. Run `{}`.",
        given.join(", "),
        crate::op_state::resume_command(verb)
    );
}

/// Whether a `--continue` of a landing or a sync was typed with
/// `--take-as-finished`; `None` for every other command.
fn takes_as_finished(command: Option<&Commands>) -> Option<bool> {
    match command? {
        Commands::Sync {
            do_continue: true,
            take_as_finished,
            ..
        }
        | Commands::Land {
            do_continue: true,
            take_as_finished,
            ..
        } => Some(*take_as_finished),
        _ => None,
    }
}

/// The operation a `--continue` resumes, the project it asserts, and whether
/// it ends a write of that operation's it cannot finish.
fn continued(command: Option<&Commands>) -> Option<(crate::op_state::OpVerb, Option<&str>, bool)> {
    use crate::op_state::OpVerb;
    match command? {
        Commands::Sync {
            do_continue: true,
            consent,
            ..
        } => Some((OpVerb::Sync, None, consent.abandon_interrupted)),
        Commands::Land {
            do_continue: true,
            consent,
            project,
            ..
        } => Some((
            OpVerb::Land,
            project.as_deref(),
            consent.abandon_interrupted,
        )),
        Commands::Pull {
            do_continue: true,
            consent,
            project,
            ..
        } => Some((
            OpVerb::Pull,
            project.as_deref(),
            consent.abandon_interrupted,
        )),
        Commands::CherryPick {
            do_continue: true,
            consent,
            ..
        } => Some((OpVerb::CherryPick, None, consent.abandon_interrupted)),
        Commands::Member {
            action:
                MemberAction::Move {
                    do_continue: true,
                    abandon_interrupted,
                    ..
                },
        } => Some((OpVerb::MemberMove, None, *abandon_interrupted)),
        Commands::Adopt {
            do_continue: true, ..
        } => Some((OpVerb::Adopt, None, false)),
        Commands::Update {
            do_continue: true,
            consent,
            project,
            ..
        } => Some((
            OpVerb::UpdateRemote,
            project.as_deref(),
            consent.abandon_interrupted,
        )),
        _ => None,
    }
}

/// Whether `command` was typed with `--abandon-interrupted`.
fn abandons(command: Option<&Commands>) -> bool {
    match command {
        Some(
            Commands::Doctor {
                abandon_interrupted,
                ..
            }
            | Commands::Abort {
                abandon_interrupted,
                ..
            },
        ) => *abandon_interrupted,
        _ => continued(command).is_some_and(|(_, _, abandon)| abandon),
    }
}

fn continued_with_consent(
    command: Option<&Commands>,
) -> Option<(crate::op_state::OpVerb, &[String])> {
    use crate::op_state::OpVerb;
    match command? {
        Commands::Sync {
            do_continue: true,
            consent,
            ..
        } => Some((OpVerb::Sync, &consent.allow_conflict_markers)),
        Commands::Land {
            do_continue: true,
            consent,
            ..
        } => Some((OpVerb::Land, &consent.allow_conflict_markers)),
        Commands::Pull {
            do_continue: true,
            consent,
            ..
        } => Some((OpVerb::Pull, &consent.allow_conflict_markers)),
        Commands::CherryPick {
            do_continue: true,
            consent,
            ..
        } => Some((OpVerb::CherryPick, &consent.allow_conflict_markers)),
        Commands::Update {
            do_continue: true,
            consent,
            ..
        } => Some((OpVerb::UpdateRemote, &consent.allow_conflict_markers)),
        _ => None,
    }
}

fn continues(
    command: Option<&Commands>,
) -> Option<(
    crate::op_state::OpVerb,
    Option<crate::manifest_conflict::Side>,
)> {
    use crate::op_state::OpVerb;
    match command? {
        Commands::Sync {
            do_continue: true,
            keep,
            ..
        } => Some((OpVerb::Sync, *keep)),
        Commands::Land {
            do_continue: true,
            keep,
            ..
        } => Some((OpVerb::Land, *keep)),
        Commands::Pull {
            do_continue: true,
            keep,
            ..
        } => Some((OpVerb::Pull, *keep)),
        Commands::CherryPick {
            do_continue: true,
            keep,
            ..
        } => Some((OpVerb::CherryPick, keep.map(Into::into))),
        _ => None,
    }
}

/// Whether `command` commits the project repo. Each operation's own
/// `--continue` is not counted: it concludes the operation that stopped.
fn commits_project(command: Option<&Commands>) -> bool {
    match command {
        Some(Commands::Member {
            action: MemberAction::Move {
                do_continue: true, ..
            },
        }) => false,
        Some(Commands::Member { .. }) | Some(Commands::Integration { .. }) => true,
        Some(Commands::Lock { commit, .. }) => *commit,
        Some(Commands::Sync { do_continue, .. })
        | Some(Commands::Land { do_continue, .. })
        | Some(Commands::CherryPick { do_continue, .. })
        | Some(Commands::Pull { do_continue, .. }) => !do_continue,
        Some(Commands::Update { remote, .. }) => *remote,
        Some(Commands::Branch { action }) => !matches!(action, BranchAction::List { .. }),
        _ => false,
    }
}

/// Refuse while the project's lock is unmerged, and, for a verb that writes
/// the project repo or its lock, while its lock merge driver is not set up as
/// this release sets it up.
fn refuse_unsettled_lock(ctx: &WorkspaceContext, binding: Binding) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let Some(project) = ctx.active_project() else {
        return Ok(());
    };
    let dir = crate::workspace::project_dir(ctx.active_path(), project);
    if !dir.is_dir() {
        return Ok(());
    }
    let vcs = crate::vcs::project_vcs();
    let repo = crate::workspace::project_rel_path(project);
    crate::lock_driver::refuse_unresolved(
        vcs.as_ref(),
        views,
        &repo,
        &dir,
        Some(ctx.active_path()),
    )?;
    if binding.commits_project {
        crate::commit_guard::refuse_commit_mid_operation(
            vcs.as_ref(),
            views,
            &repo,
            &dir,
            Some(ctx.active_path()),
        )?;
    }
    if binding.writes_project {
        crate::lock_driver::refuse_unmigrated(vcs.as_ref(), views, &repo, &dir, None)?;
    }
    Ok(())
}

/// The context of a `workweave` verb: its project chosen as any verb's is,
/// by `--project`, the workweave's marker, or `.rwv-active`.
fn workweave_context(
    origin_dir: &Path,
    project: Option<String>,
    binding: Binding,
) -> anyhow::Result<WorkspaceContext> {
    let project_override = project.map(ProjectName::new).transpose()?;
    resolve_project_scoped(origin_dir, project_override, binding)
}

/// [`resolve_project_scoped`] for `status`, which reports on a weave root
/// carrying both identity files instead of refusing to act through it.
/// `doctor` tolerates that and more, through
/// [`WorkspaceContext::resolve_for_doctor`].
///
/// Reachable only by naming it: every other project-scoped verb resolves
/// through [`resolve_project_scoped`] and refuses.
fn resolve_project_scoped_tolerating_disputed_root(
    origin_dir: &Path,
    project_override: Option<crate::manifest::ProjectName>,
    binding: Binding,
) -> anyhow::Result<WorkspaceContext> {
    let ctx = WorkspaceContext::resolve_invocation_tolerating_disputed_root(
        origin_dir,
        project_override,
    )?;
    refuse_unsettled_lock(&ctx, binding)?;
    Ok(with_target_surfaced(ctx, binding.workweave_flag))
}

fn with_target_surfaced(ctx: WorkspaceContext, use_workweave_flag: bool) -> WorkspaceContext {
    let ctx = if use_workweave_flag {
        ctx.with_workweave_flag_provenance()
    } else {
        ctx
    };
    ctx.emit_target_line();
    let led_into = crate::workspace::runs_from()
        .and_then(|dir| crate::workspace::led_into(ctx.active_path(), dir));
    if let Some(there) = led_into {
        eprintln!(
            "target: workspace {}, whose link you are in, not {} where it leads",
            ctx.active_path().display(),
            there.display()
        );
    }
    ctx
}

fn reconcile_policy(
    command: Option<&Commands>,
    root: &Path,
) -> anyhow::Result<crate::workspace::Policy> {
    Ok(
        if destroys_workweave(command) || resumes_a_retire(command, root)? {
            crate::workspace::Policy::Refuse
        } else {
            crate::workspace::Policy::Restore
        },
    )
}

/// Choose the engine `command` runs on in the workspace around `dir`: the one
/// that started the operation holding it, or the landing an abort typed there
/// takes up, and this build's own where there is neither.
fn choose_engine(command: Option<&Commands>, dir: &Path) -> anyhow::Result<()> {
    use crate::engine::{choose, Takes};
    let aborts = matches!(command, Some(Commands::Abort { .. }));
    let held = crate::workspace::enclosing_root(dir)
        .and_then(|root| crate::op_state::resolve_to_owner(&root).ok().flatten())
        .map(|owner| owner.record);
    let started = held
        .or_else(|| {
            let ctx = aborts.then(|| WorkspaceContext::resolve_unbound(dir).ok())??;
            sync::landing_stopped_in_its_retire(&ctx)
        })
        .map(|record| record.engine);
    let takes = match aborts || continued(command).is_some() {
        true => Takes::Up,
        false => Takes::Nothing,
    };
    choose(started, takes, access(command))
}

/// What `command` does to the checkouts it opens. A plugin writes only through
/// the rwv it runs.
fn access(command: Option<&Commands>) -> crate::engine::Access {
    use crate::engine::Access::{Reads, Reports, Writes};
    let Some(command) = command else {
        return Reads;
    };
    match command {
        Commands::Status { .. } => Reports,
        // It judges first, and writes once nothing refuses.
        Commands::Leave { .. } => Reports,
        Commands::Doctor {
            fix,
            migrate,
            locked,
            ..
        } => match (*fix || *migrate, *locked) {
            (true, _) => Writes,
            (false, true) => Reads,
            (false, false) => Reports,
        },
        Commands::Undo { list: true, .. }
        | Commands::Log { .. }
        | Commands::Prime { .. }
        | Commands::Explain { .. }
        | Commands::Resolve
        | Commands::Completions { .. }
        | Commands::External(_) => Reads,
        Commands::Branch { action, .. } => match action {
            BranchAction::List { .. } => Reads,
            BranchAction::SetMode { .. }
            | BranchAction::SetHistory { .. }
            | BranchAction::Rename { .. }
            | BranchAction::Create { .. }
            | BranchAction::Delete { .. } => Writes,
        },
        Commands::RestorePoint { action, .. } => match action {
            BackupAction::List { .. } | BackupAction::Show { .. } => Reads,
            BackupAction::Drop { .. }
            | BackupAction::Restore { .. }
            | BackupAction::Prune { .. } => Writes,
        },
        Commands::Workweave { action, .. } => match action {
            Some(WorkweaveAction::List { .. }) => Reads,
            None
            | Some(
                WorkweaveAction::Create { .. }
                | WorkweaveAction::Delete { .. }
                | WorkweaveAction::SetDefaultCreateBasedir { .. }
                | WorkweaveAction::SetLink { .. }
                | WorkweaveAction::SetCopy { .. }
                | WorkweaveAction::SetDisposable { .. },
            ) => Writes,
        },
        Commands::Push { dry_run, .. } => match *dry_run {
            true => Reads,
            false => Writes,
        },
        Commands::Clone { .. }
        | Commands::Init { .. }
        | Commands::Adopt { .. }
        | Commands::Switch { .. }
        | Commands::Pull { .. }
        | Commands::Sync { .. }
        | Commands::Fetch { .. }
        | Commands::Update { .. }
        | Commands::CherryPick { .. }
        | Commands::Land { .. }
        | Commands::Lock { .. }
        | Commands::Abort { .. }
        | Commands::Undo { .. }
        | Commands::Member { .. }
        | Commands::Integration { .. }
        | Commands::Activate { .. }
        | Commands::Materialize { .. }
        | Commands::Setup { .. } => Writes,
    }
}

/// The name of `command` in the log and how it stands to an open entry, where
/// the whole of it is recorded. A verb that asks for its context first calls
/// [`logged`] itself.
fn logs(command: &Commands) -> Option<(&'static str, Logs)> {
    let verb = match command {
        Commands::Branch { action } => match action {
            BranchAction::Create { .. } => "branch create",
            BranchAction::Delete { .. } => "branch delete",
            BranchAction::Rename { .. } => "branch rename",
            BranchAction::SetHistory { .. } => "branch set-history",
            BranchAction::SetMode { .. } => "branch set-mode",
            BranchAction::List { .. } => return None,
        },
        Commands::Workweave { action, .. } => match action {
            Some(WorkweaveAction::Create { .. }) => "workweave create",
            Some(WorkweaveAction::SetDefaultCreateBasedir { .. }) => {
                "workweave set-default-create-basedir"
            }
            Some(WorkweaveAction::SetLink { .. }) => "workweave set-link",
            Some(WorkweaveAction::SetCopy { .. }) => "workweave set-copy",
            Some(WorkweaveAction::SetDisposable { .. }) => "workweave set-disposable",
            Some(WorkweaveAction::Delete { .. }) => "workweave delete",
            None | Some(WorkweaveAction::List { .. }) => return None,
        },
        Commands::Member { action } => match action {
            MemberAction::Move { do_continue, .. } => {
                return Some(("member move", Logs::of_run(*do_continue)))
            }
            MemberAction::Remove { delete: false, .. } => "member remove",
            MemberAction::Pin { .. } => "member pin",
            MemberAction::SetRole { .. } => "member set-role",
            MemberAction::SetUrl { .. } => "member set-url",
            MemberAction::SetBranch { .. } => "member set-branch",
            MemberAction::SplitBranch { .. } => "member split-branch",
            MemberAction::SetRecurseSubmodules { .. } => "member set-recurse-submodules",
            MemberAction::Remove { delete: true, .. }
            | MemberAction::Add { .. }
            | MemberAction::Place { .. } => return None,
        },
        Commands::Integration { action } => match action {
            IntegrationAction::Set { .. } => "integration set",
            IntegrationAction::SetEnabled { .. } => "integration set-enabled",
            IntegrationAction::Swap { .. } => "integration swap",
        },
        Commands::Switch { .. } => "switch",
        Commands::Update { remote: false, .. } => "update",
        _ => return None,
    };
    Some((verb, Logs::Fresh))
}

/// Why the verb of `command` is not undone, where it changes the weave and is
/// not recorded whole.
fn not_undone_because(command: &Commands) -> Option<&'static str> {
    match command {
        Commands::Clone { .. } | Commands::Init { .. } => Some("it makes a project repo"),
        Commands::Adopt { .. } => Some("it moves whole repos here from another weave"),
        Commands::Leave { .. } => Some("it takes a repo out of rwv"),
        Commands::Member { action } => match action {
            MemberAction::Add { .. } => Some("it makes or takes in a clone"),
            MemberAction::Remove { delete: true, .. } => Some("it deletes a clone"),
            MemberAction::Place { .. } => Some("it moves a clone"),
            _ => None,
        },
        Commands::Workweave { action: None, .. } => Some("the log does not keep what it changed"),
        Commands::Activate { update: true, .. } => {
            Some("the log does not keep which project was active")
        }
        Commands::Doctor { fix, migrate, .. } => {
            (*fix || *migrate).then_some("the log does not keep what it repairs")
        }
        _ => None,
    }
}

/// Have the log say, before the first change `command`, typed at `dir`, makes
/// in its weave, that it is not undone, where that is so.
fn say_not_undone(command: Option<&Commands>, dir: &Path) {
    let Some(why) = command.and_then(not_undone_because) else {
        return;
    };
    let dir = match command {
        Some(Commands::Clone { dir: Some(to), .. }) => dir.join(to),
        _ => dir.to_path_buf(),
    };
    let migrates = matches!(command, Some(Commands::Doctor { migrate: true, .. }));
    let is_of_the_primary = matches!(command, Some(Commands::Adopt { .. }));
    unlogged();
    crate::undo::not_undone(invocation().0, why, move || {
        if migrates {
            let workspace = crate::workspace::enclosing_root(&dir)?;
            return Some((crate::migrate::primary_of(&dir).ok()?, workspace));
        }
        let ctx = WorkspaceContext::resolve_unbound(&dir).ok()?;
        let workspace = match is_of_the_primary {
            true => ctx.primary_path(),
            false => ctx.active_path(),
        };
        Some((ctx.primary_path().to_path_buf(), workspace.to_path_buf()))
    });
}

/// Whether `command` continues, at `root`, an op that retires the workweave:
/// `--retire` is not repeated with `--continue`, so the op record says so.
fn resumes_a_retire(command: Option<&Commands>, root: &Path) -> anyhow::Result<bool> {
    if !matches!(
        command,
        Some(Commands::Land {
            do_continue: true,
            ..
        })
    ) {
        return Ok(false);
    }
    Ok(crate::op_state::resolve_to_owner(root)?.is_some_and(|owner| owner.record.retire))
}

/// The invocation as typed, its flags with it, addressed to `workspace`.
fn typed_for(workspace: &Path) -> String {
    let mut words = vec![format!("rwv -C {}", crate::workspace::quoted(workspace))];
    let mut typed = std::env::args_os().skip(1);
    while let Some(word) = typed.next() {
        let spelled = word.to_string_lossy();
        if spelled == "-C" || spelled == "--cwd" {
            typed.next();
        } else if !spelled.starts_with("-C") && !spelled.starts_with("--cwd=") {
            words.push(crate::path_spelling::command_word(Path::new(&word)));
        }
    }
    words.join(" ")
}

/// Whether `command` removes the workweave it runs in, or one it names.
fn destroys_workweave(command: Option<&Commands>) -> bool {
    matches!(
        command,
        Some(Commands::Land { retire: true, .. })
            | Some(Commands::Workweave {
                action: Some(WorkweaveAction::Delete { .. }),
                ..
            })
    )
}

#[cfg(feature = "jj-engine")]
use crate::jj::{logged, unlogged, Logs};

#[cfg(not(feature = "jj-engine"))]
enum Logs {
    Nothing,
    Fresh,
    GoesOn,
    TakesBack,
}

#[cfg(not(feature = "jj-engine"))]
fn unlogged() {}

#[cfg(not(feature = "jj-engine"))]
fn logged<T>(
    _: &WorkspaceContext,
    _: &'static str,
    _: Logs,
    verb: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    verb()
}

impl Logs {
    fn of_run(continues: bool) -> Self {
        match continues {
            true => Self::GoesOn,
            false => Self::Fresh,
        }
    }
}

/// Run the requested verb and render whatever it declined with.
///
/// The single funnel every refusal leaves through, which is what lets a
/// refusal's route line be printed once and in one shape. Verbs that exit
/// through `std::process::exit` bypass it deliberately and own their own
/// stdout; nothing else may print an error and return one.
pub fn run_and_report() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) if crate::exit_status::is_remainder(&err) => {
            std::process::ExitCode::from(crate::exit_status::COMPLETED_WITH_REMAINDER)
        }
        Err(err) => {
            let (verb, output, unpresented) = invocation();
            let unpresented =
                unpresented.or_else(|| crate::refusal::choices_spelled_for().cloned());
            crate::refusal::report(&err, &verb, output, unpresented.as_ref());
            std::process::ExitCode::FAILURE
        }
    }
}

/// The project `--project` names, where the workspace the invocation
/// resolves to presents another: the choices printed for it must name it
/// too.
fn unpresented_project(at: &clap::ArgMatches) -> Option<ProjectName> {
    let named = at.try_get_one::<String>("project").ok().flatten()?;
    let named = ProjectName::new(named).ok()?;
    crate::shared_members::outgoing(crate::workspace::runs_in()?, &named).map(|_| named)
}

/// The subcommand path this process was invoked with — `workweave delete` for
/// `rwv workweave delete <name>` — and the output mode it asked for,
/// read again from argv: `run` takes none, and a parse it already passed
/// passes here the same way.
fn invocation() -> (String, OutputMode, Option<ProjectName>) {
    let Ok(matches) = Cli::command().try_get_matches_from(std::env::args_os()) else {
        return (String::new(), OutputMode::Text, None);
    };
    let mut path: Vec<String> = Vec::new();
    let mut at = &matches;
    while let Some((name, sub)) = at.subcommand() {
        path.push(name.to_owned());
        at = sub;
    }
    let json = matches!(at.try_get_one::<bool>("json"), Ok(Some(true)));
    (
        path.join(" "),
        OutputMode::from_flag(json),
        unpresented_project(at),
    )
}

/// Whether the verb reads or writes a repository, and so needs the VCS tools
/// its backends drive. One that does not still runs where no usable tool is
/// installed, which is where an operator reads why the others refuse. A plugin
/// is its own program: rwv reads no repository to start it, and the plugin
/// meets whatever tools it needs itself.
fn drives_repositories(command: Option<&Commands>) -> bool {
    match command {
        Some(
            Commands::Explain { .. }
            | Commands::Completions { .. }
            | Commands::Setup { .. }
            | Commands::External(_),
        ) => false,
        None
        | Some(
            Commands::Activate { .. }
            | Commands::Materialize { .. }
            | Commands::Prime { .. }
            | Commands::Resolve
            | Commands::Clone { .. }
            | Commands::Init { .. }
            | Commands::Adopt { .. }
            | Commands::Leave { .. }
            | Commands::Member { .. }
            | Commands::Integration { .. }
            | Commands::Branch { .. }
            | Commands::Switch { .. }
            | Commands::Workweave { .. }
            | Commands::Doctor { .. }
            | Commands::Lock { .. }
            | Commands::Status { .. }
            | Commands::Log { .. }
            | Commands::Abort { .. }
            | Commands::Undo { .. }
            | Commands::RestorePoint { .. }
            | Commands::Sync { .. }
            | Commands::Land { .. }
            | Commands::CherryPick { .. }
            | Commands::Fetch { .. }
            | Commands::Pull { .. }
            | Commands::Update { .. }
            | Commands::Push { .. },
        ) => true,
    }
}

/// Whether clap refused the parse over a `--force` that the verb does not
/// declare.
fn rejects_force(err: &clap::Error) -> bool {
    err.kind() == clap::error::ErrorKind::UnknownArgument
        && err
            .get(clap::error::ContextKind::InvalidArg)
            .map(ToString::to_string)
            .is_some_and(|arg| arg == "--force" || arg.starts_with("--force="))
}

/// Parse `argv` and run the requested verb. The whole of `rwv`'s behavior
/// hangs off this call; `main.rs` does nothing but forward to it.
pub fn run() -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let cmd = super::command(plugins::external_commands_help_section(
        None::<&std::ffi::OsStr>,
    ));

    // Suppress the "For more information, try '--help'" footer on clap errors
    // when `--help`/`-h` is already present in the invocation: re-advising the
    // flag the user just typed is noise. We can't hook this cleanly in clap 4
    // (no stable on-error footer override in derive mode), so detect `--help`
    // in the raw args and, on a clap error, re-render it with that one footer
    // line filtered out. Non-help invocations keep clap's default error path.
    let (cli, spelling) = match cmd.try_get_matches() {
        Ok(matches) => (
            Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit()),
            super::during_op::spelling(&Cli::command(), &matches),
        ),
        Err(err) => {
            if rejects_force(&err) {
                crate::refuse!(
                    RefusalKind::InapplicableFlag,
                    "`--force` is not a flag of this verb, and rwv has no blanket force: each \
                     refusal names the flag that consents to the one loss it would cause. Run \
                     the verb without `--force` and read the refusal it prints."
                );
            }
            if let Some(line) = crate::migrate::removed_spellings::for_parse_error(
                &err,
                &std::env::args_os().collect::<Vec<_>>(),
            ) {
                crate::refuse!(RefusalKind::InapplicableFlag, "{line}");
            }
            let help_requested = std::env::args().any(|a| a == "--help" || a == "-h");
            if help_requested && err.use_stderr() {
                let rendered = err.render().to_string();
                let stripped: String = rendered
                    .lines()
                    .filter(|line| !line.contains("For more information, try"))
                    .collect::<Vec<_>>()
                    .join("\n");
                eprintln!("{stripped}");
                std::process::exit(err.exit_code());
            }
            err.exit();
        }
    };
    if drives_repositories(cli.command.as_ref()) {
        crate::vcs::refuse_unready_tools()?;
    }

    if let Some(Commands::Lock {
        merge_driver: Some(files),
        ..
    }) = &cli.command
    {
        let [base, ours, theirs] = files.as_slice() else {
            unreachable!("clap takes exactly three values for --merge-driver")
        };
        let dir = InvocationDir::at(&acquire_origin_dir()?)?;
        return match crate::lock_driver::run(base, ours, theirs, dir.as_path())? {
            crate::lock_driver::DriverOutcome::Merged => Ok(()),
            crate::lock_driver::DriverOutcome::Conflicted => {
                Err(crate::exit_status::CompletedWithRemainder.into())
            }
        };
    }

    // ------------------------------------------------------------------
    // Single resolution point.
    //
    // Every workspace-scoped verb below reads its context from THIS
    // one call to `acquire_origin_dir`. No downstream handler calls
    // `std::env::current_dir()`; no handler re-resolves the invocation
    // context. Resolution is a pure function of `(argv, origin_dir)` —
    // `project_override` is baked in per verb before `resolve` runs, and
    // the resolved context is threaded to the handler as `&WorkspaceContext`.
    //
    // When `-C <path>` is given, that path (which must exist)
    // substitutes as the origin dir; `acquire_origin_dir` is not called.
    // No `chdir` occurs — the address is threaded through the resolver
    // as a pure argument, just as process cwd would be otherwise.
    //
    // When `-w <project>--<name>` is given, the workspace origin is first
    // located (from `-C` or process cwd), then the registry is consulted to
    // find the workweave path for the named project+name.  That workweave
    // path becomes the origin dir for all downstream resolution.  The flags
    // compose: `-C establishes the workspace, `-w` selects the checkout within
    // it.  The resolved context's provenance is re-branded from `Marker` to
    // `WorkweaveFlag` (via `WorkspaceContext::with_workweave_flag_provenance`)
    // because the explicit `-w` flag, not the containment walk, addressed the
    // workweave — the distinction matters for `emit_target_line` (silent for
    // all explicit forms) and for the chain-step record kept on the context.
    //
    // Exemptions from the pre-resolve step:
    //   - `init`: may run in an empty directory that has
    //     no workspace yet, so bootstrap-then-first-resolve happens
    //     inside the handler with the origin dir passed through.
    //   - `fetch <SOURCE>`: same shape — a bootstrap into an empty (or
    //     `--force`d) directory, resolved after the bootstrap.
    //   - `prime`: resolves at dispatch but tolerates the "no workspace"
    //     case with a graceful `--no-suppress` fallback (Option<&ctx>).
    //   - `completions`, `explain`, `setup claude*`: no workspace involved.
    // ------------------------------------------------------------------

    // Step 1: workspace origin — cwd or -C path.
    crate::engine::set_access(crate::engine::Access::Reads);
    let typed_in = acquire_origin_dir()?;
    let cwd = InvocationDir::at(&typed_in).context("failed to resolve the current directory")?;
    crate::workspace::record_typed_from(cwd.as_path());
    let typed_at = match &cli.cwd_override {
        None => typed_in,
        Some(operand) => typed_in.join(operand.text()),
    };
    let cwd_overridden = cli.cwd_override.is_some();
    let workspace_origin = match cli.cwd_override {
        None => cwd,
        Some(operand) => resolve_cwd_override(operand, &cwd)?,
    };
    if access(cli.command.as_ref()) == crate::engine::Access::Writes {
        unlogged();
    }
    let abandons = abandons(cli.command.as_ref());
    if let Some(consent) = consent::AbandonInterruptedConsent::from_flag(abandons) {
        crate::engine::give_up_what_is_stuck(consent);
    }
    if cli.workweave_flag.is_none() {
        choose_engine(cli.command.as_ref(), workspace_origin.as_path())?;
    }

    // `doctor --migrate` finds the weave by the VCS's own registration, since
    // the marker and the index it would otherwise read are what it migrates.
    if let Some(Commands::Doctor { migrate: true, .. }) = &cli.command {
        if cli.workweave_flag.is_some() {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "`rwv doctor --migrate` is weave-wide and takes no `-w`: it selects one \
                 workweave by reading the index, which may be what there is to migrate. Run \
                 it from the primary or from inside any workweave, or place it with `-C`."
            );
        }
        say_not_undone(cli.command.as_ref(), workspace_origin.as_path());
        if crate::migrate::run(workspace_origin.as_path())? == check::Verdict::Fail {
            std::process::exit(1);
        }
        return Ok(());
    }

    // Step 2: workweave selection — registry lookup when -w is given.
    // `workweave_flag_project` carries the project parsed from `-w <proj>--<name>`.
    // When absent, dispatch uses `workspace_origin` directly.
    let (invocation, workweave_flag_project): (InvocationDir, Option<ProjectName>) =
        match cli.workweave_flag.as_deref() {
            None => (workspace_origin, None),
            Some(raw) => {
                let (ww_path, project) =
                    resolve_workweave_flag(raw, workspace_origin.as_path(), cli.command.as_ref())?;
                let dir = InvocationDir::at(&ww_path).with_context(|| {
                    format!("'-w {raw}': failed to resolve {}", ww_path.display())
                })?;
                (dir, Some(project))
            }
        };
    let origin_dir = invocation.as_path();
    crate::workspace::record_runs_in(origin_dir);
    if let (_, _, Some(unpresented)) = self::invocation() {
        crate::refusal::spell_choices_for(unpresented);
    }
    // `-w` addressing re-brands the resolved context's provenance, so the
    // chain-step record names the flag rather than the marker.
    let use_workweave_flag = workweave_flag_project.is_some();
    let binding = Binding {
        workweave_flag: use_workweave_flag,
        writes_project: writes_project(cli.command.as_ref()),
        commits_project: commits_project(cli.command.as_ref()),
    };

    let enclosing = crate::workspace::enclosing_root(origin_dir);
    super::during_op::refuse_where_held(
        views,
        &spelling,
        enclosing.as_deref(),
        binding.commits_project,
        enclosing
            .as_deref()
            .and_then(|root| gone_workweave_deleted(cli.command.as_ref(), root))
            .as_deref(),
    )?;

    // Step 3: the root's marker against the index and the worktree relation,
    // before the verb resolves the root it runs in. A verb that destroys the
    // workweave refuses on a disagreement; every other verb repairs it.
    refuse_flags_on_continue(cli.command.as_ref())?;
    if let (None, Some(root)) = (&cli.workweave_flag, enclosing.as_deref()) {
        let deletes_here = matches!(
            cli.command,
            Some(Commands::Land { retire: true, .. })
                | Some(Commands::Member {
                    action: MemberAction::Remove { delete: true, .. },
                    ..
                })
        );
        if deletes_here || resumes_a_retire(cli.command.as_ref(), root)? {
            crate::workweave::refuse_in_the_place_of_another(&typed_at, root, &typed_for(root))?;
        }
    }
    crate::workspace::reconcile_invocation(origin_dir, |root| {
        reconcile_policy(cli.command.as_ref(), root)
    })?;
    say_not_undone(cli.command.as_ref(), origin_dir);

    if let Some((invoked, project, abandon)) = continued(cli.command.as_ref()) {
        let ctx = WorkspaceContext::resolve_invocation(origin_dir, None)?;
        crate::op_state::hold_to_continue(ctx.active_path())?;
        crate::op_own_writes::finish_on_continue(
            views,
            &ctx,
            invoked,
            project,
            consent::AbandonInterruptedConsent::from_flag(abandon),
        )?;
    }
    if let Some(take) = takes_as_finished(cli.command.as_ref()) {
        let ctx = WorkspaceContext::resolve_invocation(origin_dir, None)?;
        crate::op_state::journal_take_as_finished(ctx.active_path(), take)?;
    }
    if let Some((typed, keep)) = continues(cli.command.as_ref()) {
        let ctx = WorkspaceContext::resolve_invocation(origin_dir, None)?;
        crate::manifest_conflict::continue_at_stop(&ctx, typed, keep)?;
    }

    if let Some((verb, allowed)) = continued_with_consent(cli.command.as_ref()) {
        let ctx = WorkspaceContext::resolve_invocation(origin_dir, None)?;
        crate::staged_markers::refuse_staged_markers(&ctx, verb, allowed)?;
    }

    let logs = cli.command.as_ref().and_then(logs);
    let in_weave = WorkspaceContext::resolve_unbound(origin_dir);
    let typed = Typed {
        views,
        invocation: &invocation,
        binding,
        is_placed: cwd_overridden || use_workweave_flag,
    };
    match (logs, in_weave) {
        (Some((verb, logs)), Ok(ctx)) => logged(&ctx, verb, logs, || carry_out(cli.command, typed)),
        _ => carry_out(cli.command, typed),
    }
}

/// What a verb is carried out with beside its own arguments.
#[derive(Clone, Copy)]
struct Typed<'a> {
    views: &'a crate::views::Views,
    invocation: &'a InvocationDir,
    binding: Binding,
    /// Whether `-C` or `-w` says where it runs.
    is_placed: bool,
}

fn carry_out(command: Option<Commands>, typed: Typed<'_>) -> anyhow::Result<()> {
    let Typed {
        views,
        invocation,
        binding,
        is_placed,
    } = typed;
    let origin_dir = invocation.as_path();
    match command {
        None => {
            let ctx = WorkspaceContext::resolve_invocation(origin_dir, None)?;
            outln!("{}", ctx.display());
        }
        Some(Commands::Activate {
            project,
            update,
            no_materialize,
        }) => {
            // Unbound: activation replaces the pointer and never reads it, so
            // it is also the repair for one that does not hold a project name.
            let ctx = WorkspaceContext::resolve_unbound(origin_dir)?;
            let project = ProjectName::new(project)?;
            ctx.require_project_to_activate(&project)?;
            let opts = activate::ActivateOptions {
                no_materialize,
                ..Default::default()
            };
            if update {
                activate::activate_aligning(views, &project, &ctx, opts)?;
            } else {
                activate::activate_with_options(views, &project, &ctx, opts)?;
            }
            eprintln!("rwv activate: {project} is the active project");
        }
        Some(Commands::Materialize {
            regenerate_drifted,
            adopt_drifted,
            remove_undeclared_links,
        }) => {
            let ctx = WorkspaceContext::resolve_invocation(origin_dir, None)?;
            // clap refuses the two together, so this reads as the exclusive
            // choice it is rather than a precedence.
            let consent = consent::RegenerateDriftedConsent::from_flag(regenerate_drifted)
                .map(consent::DriftConsent::Regenerate)
                .or_else(|| {
                    consent::AdoptDriftedConsent::from_flag(adopt_drifted)
                        .map(consent::DriftConsent::Adopt)
                });
            let undeclared =
                consent::RemoveUndeclaredLinksConsent::from_flag(remove_undeclared_links);
            activate::materialize(&ctx, consent, undeclared)?;
        }
        Some(Commands::Prime { no_suppress }) => {
            // `prime` tolerates the not-in-a-workspace case (silent unless
            // `--no-suppress`); resolve here and pass `Option<&ctx>` so
            // the handler stays free of resolution logic.
            let ctx = WorkspaceContext::resolve_invocation(origin_dir, None).ok();
            prime::prime(ctx.as_ref(), no_suppress)?;
        }
        Some(Commands::Resolve) => {
            let ctx = WorkspaceContext::resolve_unbound(origin_dir)?;
            outln!("{}", ctx.active_path().display());
        }
        Some(Commands::Clone {
            source,
            dir,
            init_manifest,
            history,
            allow_non_empty_dir,
            select,
            jobs,
            json,
            no_materialize,
        }) => {
            let jobs = crate::parallel::resolve_jobs(jobs);
            let output = OutputMode::from_flag(json);
            let selection = MemberSelection::new(select.parse_filter()?);
            let target = match dir {
                Some(dir) => clone::named_target(origin_dir, &dir, &source, allow_non_empty_dir)?,
                None => {
                    crate::workspace::require_workspace_or_empty(origin_dir, allow_non_empty_dir)?;
                    origin_dir.to_path_buf()
                }
            };
            clone::run_clone(
                &source,
                &target,
                &selection,
                jobs,
                output,
                history.filter(|_| init_manifest),
                activate::ActivateOptions {
                    no_materialize,
                    ..Default::default()
                },
            )?;
        }
        Some(Commands::Adopt {
            dirs,
            do_continue,
            json,
            ..
        }) => {
            crate::adopt::run_adopt(origin_dir, &dirs, do_continue, OutputMode::from_flag(json))?;
        }
        Some(Commands::Leave { repos, all, json }) => {
            let ctx = WorkspaceContext::resolve_unbound(origin_dir)?;
            let which = match all {
                true => crate::leave::Which::All,
                false => crate::leave::Which::Named(repos),
            };
            crate::leave::run_leave(&ctx, &which, OutputMode::from_flag(json))?;
        }
        Some(Commands::Init {
            project,
            history,
            provider,
            no_activate,
            adopt_project_repo,
        }) => {
            // Bootstrap-then-resolve happens inside the handler — see init.rs.
            init::init(
                &ProjectName::new(project)?,
                history,
                provider.as_deref(),
                !no_activate,
                adopt_project_repo,
                origin_dir,
            )?;
        }
        Some(Commands::Integration { action }) => {
            let (project, no_materialize) = match &action {
                IntegrationAction::SetEnabled {
                    project,
                    no_materialize,
                    ..
                }
                | IntegrationAction::Swap {
                    project,
                    no_materialize,
                    ..
                }
                | IntegrationAction::Set {
                    project,
                    no_materialize,
                    ..
                } => (project.clone(), *no_materialize),
            };
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
            let opts = activate::ActivateOptions {
                no_materialize,
                ..Default::default()
            };
            match action {
                IntegrationAction::SetEnabled { name, enabled, .. } => {
                    crate::integration_settings::run_set_enabled(&name, enabled, &ctx, opts)?;
                }
                IntegrationAction::Swap { from, to, .. } => {
                    crate::integration_settings::run_swap(&from, &to, &ctx, opts)?;
                }
                IntegrationAction::Set {
                    name, key, value, ..
                } => {
                    crate::integration_settings::run_set(&name, &key, value.as_deref(), &ctx, opts)?
                }
            }
        }
        Some(Commands::Member { action }) => match action {
            MemberAction::Add {
                url,
                role,
                new,
                adopt,
                no_recurse_submodules,
                params,
                params_json,
                project,
                no_materialize,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                let activation = activate::ActivateOptions {
                    no_materialize,
                    ..Default::default()
                };
                let settings = add_remove::NewMemberSettings {
                    role,
                    no_recurse_submodules,
                };
                if new {
                    let mut request =
                        add_remove::CreationRequest::parse(&url, &params, params_json.as_deref())?;
                    request.locate_path_params(|raw| {
                        Operand::from(std::ffi::OsString::from(raw)).locate(invocation)
                    })?;
                    add_remove::run_add_new(request, settings, &ctx, activation)?;
                } else if adopt {
                    let path = Operand::from(std::ffi::OsString::from(url)).locate(invocation);
                    add_remove::run_add_adopt(&path, settings, &ctx, activation)?;
                } else {
                    add_remove::run_add(&url, settings, &ctx, activation)?;
                }
            }
            MemberAction::Remove {
                path,
                delete,
                delete_shared_clone,
                discard_unpublished,
                project,
                no_materialize,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                add_remove::run_remove(
                    &path,
                    add_remove::Removal::from_flags(delete, delete_shared_clone)?,
                    consent::DiscardUnpublishedConsent::from_flag(discard_unpublished),
                    &ctx,
                    activate::ActivateOptions {
                        no_materialize,
                        ..Default::default()
                    },
                )?;
            }
            MemberAction::Move {
                repos,
                to,
                do_continue,
                abandon_interrupted: _,
                project,
                no_materialize,
                json,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                let run = match to {
                    Some(to) if !do_continue => {
                        crate::member_move::Run::Fresh(crate::member_move::MoveArgs {
                            repos,
                            to,
                            no_materialize,
                        })
                    }
                    _ => crate::member_move::Run::Continue,
                };
                crate::member_move::run_move(&ctx, run, OutputMode::from_flag(json))?;
            }
            MemberAction::SetRole {
                repo,
                role,
                project,
                no_materialize,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::member_settings::run_set_role(
                    &repo,
                    role,
                    &ctx,
                    activate::ActivateOptions {
                        no_materialize,
                        ..Default::default()
                    },
                )?;
            }
            MemberAction::Pin {
                repo,
                rev,
                commit,
                project,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::member_pin::run_pin(
                    &repo,
                    &rev,
                    commit.then_some(lock::CommitMessage::Generated),
                    &ctx,
                )?;
            }
            MemberAction::SetBranch {
                repo,
                branch,
                new,
                at,
                url,
                project,
                no_materialize,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::member_branch::run_set_branch(
                    crate::member_branch::SetBranch {
                        repo: &repo,
                        branch: &branch,
                        new,
                        at: at.as_deref(),
                        url: url.as_deref(),
                    },
                    &ctx,
                    activate::ActivateOptions {
                        no_materialize,
                        ..Default::default()
                    },
                )?;
            }
            MemberAction::SplitBranch {
                repos,
                project,
                no_materialize,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::member_split_branch::run(
                    &ctx,
                    &repos,
                    activate::ActivateOptions {
                        no_materialize,
                        ..Default::default()
                    },
                )?;
            }
            MemberAction::SetUrl {
                repo,
                url,
                project,
                no_materialize,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::member_url::run_set_url(
                    &repo,
                    &url,
                    &ctx,
                    activate::ActivateOptions {
                        no_materialize,
                        ..Default::default()
                    },
                )?;
            }
            MemberAction::Place {
                repo,
                project,
                no_materialize,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::member_place::run_place(
                    &repo,
                    &ctx,
                    activate::ActivateOptions {
                        no_materialize,
                        ..Default::default()
                    },
                )?;
            }
            MemberAction::SetRecurseSubmodules {
                repo,
                recurse,
                project,
                no_materialize,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::member_settings::run_set_recurse_submodules(
                    &repo,
                    crate::manifest::SubmoduleRecursion::from(recurse),
                    &ctx,
                    activate::ActivateOptions {
                        no_materialize,
                        ..Default::default()
                    },
                )?;
            }
        },
        Some(Commands::Workweave {
            hook_mode,
            claude_hook,
            action,
        }) => {
            if claude_hook {
                // The Claude hook reads its own cwd from stdin JSON — that
                // input is a hook-provided argument, not the process cwd,
                // so it does not go through `acquire_origin_dir`.
                crate::workweave::handle_claude_hook()?;
            } else {
                let Some(action) = action else {
                    Cli::command()
                        .find_subcommand_mut("workweave")
                        .expect("`workweave` is a Commands variant")
                        .error(
                            clap::error::ErrorKind::MissingSubcommand,
                            "`--hook-mode` modifies `create`; name the workweave subcommand to run",
                        )
                        .exit();
                };
                match action {
                    WorkweaveAction::List { json, project } => {
                        let ctx = workweave_context(origin_dir, project, binding)?;
                        let project = ctx.require_active_project_on_disk()?;
                        let listed =
                            crate::workweave::list_workweaves(ctx.primary_path(), project)?;
                        if json {
                            outln!(
                                "{}",
                                serde_json::to_string_pretty(
                                    &crate::workweave::WorkweaveListJsonOutput {
                                        schema_url: crate::workweave::WORKWEAVE_LIST_SCHEMA_URL
                                            .to_owned(),
                                        project: project.to_string(),
                                        workweaves: listed,
                                    }
                                )?
                            );
                        } else {
                            for workweave in &listed {
                                outln!(
                                    "{}\t{}",
                                    workweave.name,
                                    crate::path_spelling::printed_path(workweave.path.as_str())
                                        .display()
                                );
                            }
                        }
                    }
                    WorkweaveAction::Delete {
                        name,
                        discard_uncommitted,
                        discard_unlanded,
                        discard_unpublished,
                        discard_unrecognized,
                        delete_remote,
                        delete_remote_unlanded,
                        json,
                        project,
                    } => {
                        let ctx = workweave_context(origin_dir, project, binding)?;
                        let project = ctx.require_active_project_on_disk()?;
                        let named = WorkweaveName::spelled_in(project, name)?;
                        let gone = crate::workweave_index::lookup_raw(
                            ctx.primary_path(),
                            project,
                            &named,
                        )?
                        .filter(|recorded| recorded.as_path().symlink_metadata().is_err());
                        let deletion = crate::workweave::delete_workweave(
                            ctx.primary_path(),
                            project,
                            &named,
                            None,
                            consent::DiscardUncommittedConsent::from_flag(discard_uncommitted),
                            consent::DiscardUnlandedConsent::from_flag(discard_unlanded),
                            consent::DiscardUnpublishedConsent::from_flag(discard_unpublished),
                            consent::DiscardUnrecognizedConsent::from_flag(discard_unrecognized),
                            &crate::deletion::RemoteDeletes {
                                landed: delete_remote,
                                unlanded: delete_remote_unlanded,
                            },
                        )?;
                        if let Some(gone) = &gone {
                            for line in check::release_holds_of_gone(
                                views,
                                ctx.primary_path(),
                                gone.as_path(),
                            )? {
                                eprintln!("rwv workweave delete: {line}");
                            }
                        }
                        crate::workweave::report_deletion(
                            &deletion,
                            project,
                            OutputMode::from_flag(json),
                        )?;
                        if deletion.left_something() {
                            return Err(crate::exit_status::CompletedWithRemainder.into());
                        }
                    }
                    WorkweaveAction::Create {
                        name,
                        new_branch,
                        branch,
                        detach,
                        target,
                        declared,
                        set_branch,
                        set_new_branch,
                        pin,
                        at,
                        dir,
                        basedir,
                        project,
                        no_materialize,
                        json,
                    } => {
                        if json && hook_mode {
                            crate::refuse!(
                                RefusalKind::InapplicableFlag,
                                "`--hook-mode` prints only the path and `--json` prints the \
                                 envelope; pass one"
                            );
                        }
                        let ctx = workweave_context(origin_dir, project, binding)?;
                        let primary_root = ctx.primary_path();
                        let project = ctx.require_active_project_on_disk()?;
                        let source_root = ctx.active_path().to_path_buf();
                        let placement = match (dir, basedir) {
                            (Some(dir), _) => {
                                crate::workweave::Placement::Dir(dir.locate(invocation))
                            }
                            (None, Some(basedir)) => {
                                crate::workweave::Placement::Basedir(basedir.locate(invocation))
                            }
                            (None, None) => crate::workweave::Placement::DefaultBasedir,
                        };
                        let branch = match (new_branch, branch, detach) {
                            (Some(new), _, _) => crate::workweave::BranchChoice::New(new),
                            (None, Some(open), _) => crate::workweave::BranchChoice::Open(open),
                            (None, None, Some(rev)) => crate::workweave::BranchChoice::Detach(rev),
                            (None, None, None) => crate::workweave::BranchChoice::Minted,
                        };
                        let created_name = WorkweaveName::spelled_in(project, name)?;
                        let created =
                            crate::workweave::create_workweave(crate::workweave::CreateWorkweave {
                                primary_root,
                                source_root: &source_root,
                                project,
                                name: &created_name,
                                branch,
                                spelling: spelling_of(target, declared),
                                at,
                                entries: branch_entries(set_branch, set_new_branch, pin)?,
                                placement: &placement,
                                activation: activate::ActivateOptions {
                                    no_materialize,
                                    ..Default::default()
                                },
                            });
                        if hook_mode {
                            let workweave_path = crate::workweave::hand_over_seat(
                                created.map(|created| created.path),
                            )?;
                            outln!("{}", workweave_path.display());
                        } else if json {
                            outln!(
                                "{}",
                                serde_json::to_string_pretty(
                                    &crate::workweave::WorkweaveCreateJsonOutput::of(
                                        project,
                                        &created_name,
                                        created?
                                    )
                                )?
                            );
                        } else {
                            outln!("workweave {created_name}: {}", created?.path.display());
                        }
                    }
                    WorkweaveAction::SetDefaultCreateBasedir { path, project } => {
                        let ctx = workweave_context(origin_dir, project, binding)?;
                        let project = ctx.require_active_project_on_disk()?;
                        let recorded = crate::workweave_index::set_basedir(
                            ctx.primary_path(),
                            project,
                            CanonicalPath::of(&path.locate(invocation)),
                        )?;
                        eprintln!(
                            "recorded the default workweave directory for project `{}`: {}",
                            project.as_str(),
                            recorded.as_path().display()
                        );
                    }
                    WorkweaveAction::SetLink { paths, project } => {
                        let project_override =
                            project.map(crate::manifest::ProjectName::new).transpose()?;
                        let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                        crate::workweave_carry::run(
                            &ctx,
                            crate::workweave_carry::Carried::Link,
                            paths,
                        )?;
                    }
                    WorkweaveAction::SetCopy { paths, project } => {
                        let carried = crate::workweave_carry::Carried::Copy;
                        let project_override =
                            project.map(crate::manifest::ProjectName::new).transpose()?;
                        let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                        crate::workweave_carry::run(&ctx, carried, paths)?;
                    }
                    WorkweaveAction::SetDisposable { paths, project } => {
                        let project_override =
                            project.map(crate::manifest::ProjectName::new).transpose()?;
                        let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                        crate::workweave_carry::run(
                            &ctx,
                            crate::workweave_carry::Carried::Disposable,
                            paths,
                        )?;
                    }
                }
            }
        }
        Some(Commands::Doctor {
            locked,
            fix,
            json,
            all,
            abandon_lost_pins,
            release_unreadable_claims,
            release_unreadable_claims_on,
            release_unreachable_claims,
            forget_gone_workspace,
            merge_edited_drift,
            set_aside_edited_drift,
            take_files_as_edits,
            abandon_interrupted,
            drop_unknown_keys,
            drop_unrecognized_refs,
            kind,
            project,
            migrate: _,
        }) => {
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = with_target_surfaced(
                WorkspaceContext::resolve_for_doctor(origin_dir, project_override)?,
                binding.workweave_flag,
            );
            let located = |operands: Vec<Operand>| -> Vec<std::path::PathBuf> {
                operands
                    .into_iter()
                    .map(|operand| operand.locate(invocation))
                    .collect()
            };
            let abandon_lost_pins =
                consent::AbandonLostPinsConsent::from_checkouts(located(abandon_lost_pins));
            let release_unreadable_claims = consent::ReleaseUnreadableClaimsConsent::from_values(
                located(release_unreadable_claims),
                release_unreadable_claims_on,
            );
            let claim_releases = consent::ClaimReleases::new(
                release_unreadable_claims,
                consent::ReleaseUnreachableClaimsConsent::from_paths(located(
                    release_unreachable_claims,
                )),
            );
            let edited_drift = consent::EditedDriftConsents::from_checkouts(
                located(merge_edited_drift),
                located(set_aside_edited_drift),
            )
            .map_err(|both| {
                refusal(
                    RefusalKind::InapplicableFlag,
                    format!(
                        "`--merge-edited-drift` and `--set-aside-edited-drift` both name {}; \
                         a checkout's edits are merged or set aside, not both",
                        both.display()
                    ),
                )
            })?;
            // Validated at the boundary: an unknown kind refuses here,
            // before any scan runs, naming the valid set.
            let kind_filter = if kind.is_empty() {
                None
            } else {
                Some(check::KindFilter::new(&kind)?)
            };
            if fix {
                if all && matches!(ctx.checkout, crate::workspace::Checkout::Workweave { .. }) {
                    crate::refuse!(
                        RefusalKind::InapplicableFlag,
                        "`--fix --all` in a workweave would repair the primary: `--all` reads \
                         the weave from the primary, and `--fix` repairs only the workspace \
                         doctor runs in. Run `rwv doctor --fix` to repair this workweave and \
                         `rwv doctor --all` to read the whole weave; `{}` repairs the primary.",
                        crate::workspace::rwv_line(ctx.primary_path(), "doctor --fix --all")
                    );
                }
                ctx.refuse_cwd_in_inactive_project()?;
            }
            if let Some(gone) = forget_gone_workspace {
                check::forget_gone_workspace(
                    &crate::views::Views::new(),
                    ctx.primary_path(),
                    &gone.locate(invocation),
                )?;
            }
            let scope = check::Scope::from_all_flag(all);
            let ctx = match (all, &ctx.checkout) {
                (true, crate::workspace::Checkout::Workweave { .. }) if !locked => {
                    WorkspaceContext::resolve_unbound(ctx.primary_path())?
                }
                _ => ctx,
            };
            let verdict = if locked {
                check::run_check_locked(&ctx)?
            } else if json {
                check::run_check_json(&ctx, scope, kind_filter.as_ref())?
            } else {
                check::run_check(
                    &ctx,
                    check::Repair::from_fix_flag(fix),
                    scope,
                    abandon_lost_pins,
                    claim_releases,
                    consent::DriftConsents {
                        edited: edited_drift,
                        take_files_as_edits: consent::TakeFilesAsEditsConsent::from_checkouts(
                            located(take_files_as_edits),
                        ),
                        abandon_interrupted: consent::AbandonInterruptedConsent::from_flag(
                            abandon_interrupted,
                        ),
                    },
                    consent::DropUnknownKeysConsent::from_flag(drop_unknown_keys),
                    consent::DropUnrecognizedRefsConsent::from_flag(drop_unrecognized_refs),
                    kind_filter.as_ref(),
                )?
            };
            if verdict == check::Verdict::Fail {
                std::process::exit(1);
            }
        }
        Some(Commands::Lock {
            dirty,
            repos,
            commit,
            message,
            project,
            merge_driver: _,
        }) => {
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
            let commit = commit.then(|| lock::CommitMessage::from_flag(message));
            let acting = crate::selector::RepoFilter::parse(&[], &repos)?;
            crate::member_selection::require_selector_names_a_repo(&ctx, &acting)?;
            logged(&ctx, "lock", Logs::Fresh, || {
                lock::lock(&ctx, &acting, dirty, commit)
            })?;
        }
        Some(Commands::Status {
            json,
            manifest_only,
            project,
            selector,
        }) => {
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = resolve_project_scoped_tolerating_disputed_root(
                origin_dir,
                project_override,
                binding,
            )?;
            let filter = selector.parse_filter()?;
            crate::member_selection::require_selector_names_a_repo(&ctx, &filter)?;
            logged(&ctx, "status", Logs::Nothing, || {
                if manifest_only {
                    status::run_status_manifest_only(&ctx, OutputMode::from_flag(json), &filter)
                } else {
                    status::run_status(&ctx, OutputMode::from_flag(json), &filter)
                }
            })?;
        }
        Some(Commands::Log {
            range,
            against,
            diff,
            json,
            project,
        }) => {
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = resolve_project_scoped_tolerating_disputed_root(
                origin_dir,
                project_override,
                binding,
            )?;
            let query = match against {
                Some(weave_branch) => crate::log::LogQuery::Against { weave_branch, diff },
                None => crate::log::LogQuery::Range(range),
            };
            crate::log::run(&ctx, &query, OutputMode::from_flag(json))?;
        }
        Some(Commands::Abort {
            leave_target,
            discard_unreadable_record,
            abandon_interrupted,
            json,
        }) => {
            let ctx = WorkspaceContext::resolve_unbound(origin_dir)?;
            let output = OutputMode::from_flag(json);
            if discard_unreadable_record {
                if !crate::undo::discard_unreadable_entries(&ctx, output)? {
                    sync::run_discard_unreadable_record(&ctx, output)?;
                }
            } else {
                crate::op_state::refuse_while_running(ctx.active_path())?;
                let of = crate::op_state::resolve_to_owner(ctx.active_path())
                    .ok()
                    .flatten();
                let end = logged(&ctx, "abort", Logs::TakesBack, || {
                    crate::op_own_writes::finish_on_abort(
                        views,
                        &ctx,
                        consent::AbandonInterruptedConsent::from_flag(abandon_interrupted),
                    )?;
                    let removed = crate::workweave::remake_own_removed(views, &ctx, "abort")?;
                    let end = sync::run_abort(&ctx, leave_target, output)?;
                    views.waited();
                    crate::workweave::remake_removed(views, &ctx, &removed)?;
                    Ok(end)
                })?;
                if let Some(of) = of {
                    crate::undo::aborted(&of)?;
                }
                if end == sync::AbortEnd::WithRemainder {
                    return Err(crate::exit_status::CompletedWithRemainder.into());
                }
            }
        }
        Some(Commands::Undo {
            entry,
            list,
            dry_run,
        }) => {
            let ctx = WorkspaceContext::resolve_unbound(origin_dir)?;
            let request = crate::undo::Request {
                entry,
                list,
                dry_run,
            };
            crate::undo::run(&ctx, &request)?;
        }
        Some(Commands::Branch { action }) => match action {
            BranchAction::List { json, project } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::branch::run_list(&ctx, OutputMode::from_flag(json))?;
            }
            BranchAction::Delete {
                branch,
                target,
                discard_unlanded,
                delete_remote,
                delete_remote_unlanded,
                json,
                project,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::branch::run_delete(
                    &ctx,
                    crate::branch::Delete {
                        branch,
                        target,
                        discard_unlanded: consent::DiscardUnlandedConsent::from_flag(
                            discard_unlanded,
                        ),
                        remote_deletes: crate::deletion::RemoteDeletes {
                            landed: delete_remote,
                            unlanded: delete_remote_unlanded,
                        },
                    },
                    OutputMode::from_flag(json),
                )?;
            }
            BranchAction::Create {
                branch,
                target,
                declared,
                set_branch,
                set_new_branch,
                pin,
                at,
                json,
                project,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::switch::run_create(
                    &ctx,
                    crate::switch::Create {
                        branch,
                        spelling: spelling_of(target, declared),
                        at,
                        entries: branch_entries(set_branch, set_new_branch, pin)?,
                    },
                    OutputMode::from_flag(json),
                )?;
            }
            BranchAction::Rename {
                new,
                adopt,
                json,
                project,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::branch::run_rename(
                    &ctx,
                    crate::branch::Rename { new, adopt },
                    OutputMode::from_flag(json),
                )?;
            }
            BranchAction::SetHistory {
                history,
                unset: _,
                repo,
                json,
                project,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::set_history::run(
                    &ctx,
                    crate::set_history::SetHistory { history, repo },
                    OutputMode::from_flag(json),
                )?;
            }
            BranchAction::SetMode {
                words,
                target,
                json,
                project,
            } => {
                let request = set_mode_request(words, target);
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::branch::run_set_mode(&ctx, request, OutputMode::from_flag(json))?;
            }
        },
        Some(Commands::Switch {
            branch,
            detach,
            project,
        }) => {
            let request = match (branch, detach) {
                (Some(branch), None) => crate::switch::Switch::Branch(branch),
                (None, Some(rev)) => crate::switch::Switch::Detach(rev),
                _ => Cli::command()
                    .find_subcommand_mut("switch")
                    .expect("`switch` is a Commands variant")
                    .error(
                        clap::error::ErrorKind::MissingRequiredArgument,
                        "name the branch to switch to, or `--detach <rev>`; aligning members \
                         for the checked-out branch is `rwv update`",
                    )
                    .exit(),
            };
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
            crate::switch::run_switch(&ctx, request)?;
        }
        Some(Commands::RestorePoint { action }) => match action {
            BackupAction::List { json, project } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::backup::run_list(&ctx, OutputMode::from_flag(json))?;
            }
            BackupAction::Drop {
                repo,
                names,
                all,
                dropping_kept_versions,
                project,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                let dropping = if all {
                    crate::backup::Dropping::All
                } else {
                    crate::backup::Dropping::Named(names)
                };
                crate::backup::run_drop(
                    &ctx,
                    &repo,
                    &dropping,
                    crate::cli::consent::DroppingKeptVersionsConsent::from_flag(
                        dropping_kept_versions,
                    ),
                )?;
            }
            BackupAction::Show {
                repo,
                names,
                next_commit,
                carried,
                path,
                json,
                history,
                project,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                let version = if next_commit {
                    crate::vcs::BackupVersion::NextCommit
                } else if carried {
                    crate::vcs::BackupVersion::Carried
                } else {
                    crate::vcs::BackupVersion::Working
                };
                crate::backup::run_show(
                    &ctx,
                    &repo,
                    &names,
                    path.map(|p| (p, version)),
                    history,
                    OutputMode::from_flag(json),
                )?;
            }
            BackupAction::Restore {
                repo,
                name,
                next_commit,
                merge,
                resolve,
                whole,
                paths,
                json,
                project,
            } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                let what = if whole {
                    crate::vcs::BackupRestore::Whole
                } else {
                    crate::vcs::BackupRestore::Paths {
                        paths: (!paths.is_empty()).then_some(paths),
                        version: if next_commit {
                            crate::vcs::Version::NextCommit
                        } else {
                            crate::vcs::Version::Working
                        },
                        merge,
                        resolve,
                    }
                };
                crate::backup::run_restore(&ctx, &repo, &name, what, OutputMode::from_flag(json))?;
            }
            BackupAction::Prune { project } => {
                let project_override =
                    project.map(crate::manifest::ProjectName::new).transpose()?;
                let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
                crate::backup::run_prune(&ctx)?;
            }
        },
        Some(Commands::Sync {
            keep: _,
            from,
            target,
            reset_to_target,
            taken_own,
            taken_landed,
            history,
            json,
            jobs,
            project,
            do_continue,
            recurse,
            consent: _,
            take_as_finished: _,
        }) => {
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
            if recurse {
                return crate::sync_recurse::run(
                    &ctx,
                    jobs.map_or(1, |n| crate::parallel::resolve_jobs(Some(n))),
                );
            }
            let run = if do_continue {
                crate::feature_sync::Run::Continue
            } else {
                crate::feature_sync::Run::Fresh(crate::feature_sync::Args {
                    from,
                    target,
                    reset_to_target,
                    stated: crate::one_run_take::Stated {
                        own: taken_own,
                        landed: taken_landed,
                    },
                    history,
                    jobs: jobs.map_or(1, |n| crate::parallel::resolve_jobs(Some(n))),
                })
            };
            logged(&ctx, "sync", Logs::of_run(do_continue), || {
                crate::feature_sync::run_sync(&ctx, run, OutputMode::from_flag(json))
            })?;
        }
        Some(Commands::CherryPick {
            rev,
            mainline,
            except,
            json,
            project,
            keep: _,
            do_continue,
            consent: _,
        }) => {
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
            let run = match (do_continue, rev) {
                (false, Some(rev)) => crate::cherry_pick::Run::Fresh(crate::cherry_pick::Args {
                    rev,
                    mainline,
                    except,
                }),
                _ => crate::cherry_pick::Run::Continue,
            };
            logged(&ctx, "cherry-pick", Logs::of_run(do_continue), || {
                crate::cherry_pick::run_cherry_pick(&ctx, run, OutputMode::from_flag(json))
            })?;
        }
        Some(Commands::Land {
            keep: _,
            target,
            allow_member_change,
            taken_own,
            history,
            retire,
            json,
            jobs,
            project,
            discard_unlanded,
            discard_unpublished,
            discard_unrecognized,
            do_continue,
            consent: _,
            take_as_finished: _,
        }) => {
            for (flag, given) in [
                ("--discard-unlanded", discard_unlanded),
                ("--discard-unpublished", discard_unpublished),
                ("--discard-unrecognized", discard_unrecognized),
            ] {
                if given && !do_continue {
                    crate::refuse!(
                        RefusalKind::InapplicableFlag,
                        "`{flag}` applies only with `--continue`, where a landing's retire \
                         stopped over what that flag consents to, which that stop lists"
                    );
                }
            }
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = resolve_project_scoped(origin_dir, project_override.clone(), binding)?;
            let request = if do_continue {
                let op = crate::op_state::resume(ctx.active_path())?;
                sync::SyncRequest::Continue {
                    op: Box::new(op),
                    project_override,
                    allow_member_change,
                    discard_unlanded: consent::DiscardUnlandedConsent::from_flag(discard_unlanded),
                    discard_unpublished: consent::DiscardUnpublishedConsent::from_flag(
                        discard_unpublished,
                    ),
                    discard_unrecognized: consent::DiscardUnrecognizedConsent::from_flag(
                        discard_unrecognized,
                    ),
                }
            } else {
                crate::branch::require_recorded(views, &ctx)?;
                sync::SyncRequest::Fresh {
                    landing: Box::new(crate::land::resolve(
                        &ctx,
                        target.as_deref(),
                        allow_member_change,
                        crate::one_run_take::Stated {
                            own: taken_own,
                            landed: Vec::new(),
                        },
                        retire,
                    )?),
                    history,
                    retire,
                    jobs: jobs.map_or(1, |n| crate::parallel::resolve_jobs(Some(n))),
                }
            };
            logged(&ctx, "land", Logs::of_run(do_continue), || {
                sync::run_land(&ctx, request, OutputMode::from_flag(json))
            })?;
        }
        Some(Commands::Push {
            project,
            dry_run,
            branch,
            overwrite,
            roles,
            repos,
            jobs,
            json,
        }) => {
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
            let filter = crate::selector::RepoFilter::parse(&roles, &repos)?;
            crate::member_selection::require_selector_names_a_repo(&ctx, &filter)?;
            let jobs = match jobs {
                Some(n) => crate::parallel::resolve_jobs(Some(n)),
                None => 1,
            };
            let overwrite = consent::OverwriteConsent::from_flag(&overwrite);
            push::run_push(
                &ctx,
                push::PushRequest {
                    mode: if dry_run {
                        push::PushMode::DryRun
                    } else {
                        push::PushMode::Publish
                    },
                    filter: &filter,
                    overwrite: &overwrite,
                    branch: branch.as_deref(),
                    jobs,
                    output: OutputMode::from_flag(json),
                },
            )?;
        }
        Some(Commands::Fetch {
            selector,
            jobs,
            json,
            project,
        }) => {
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
            let selection = MemberSelection::new(selector.parse_filter()?);
            crate::member_selection::require_selector_names_a_repo(&ctx, selection.filter())?;
            fetch::run_fetch(
                &ctx,
                &selection,
                crate::parallel::resolve_jobs(jobs),
                OutputMode::from_flag(json),
            )?;
        }
        Some(Commands::Pull {
            keep: _,
            merge_upstream,
            reset_to_upstream,
            do_continue,
            project,
            selector,
            jobs,
            json,
            no_materialize,
            consent: _,
        }) => {
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = resolve_project_scoped(origin_dir, project_override, binding)?;
            let selection = MemberSelection::new(selector.parse_filter()?);
            crate::member_selection::require_selector_names_a_repo(&ctx, selection.filter())?;
            let take = if do_continue {
                pull::Take::Continue
            } else {
                pull::Take::Fresh {
                    merge_upstream,
                    reset_to_upstream,
                }
            };
            logged(&ctx, "pull", Logs::of_run(do_continue), || {
                pull::run_pull(
                    &ctx,
                    &selection,
                    crate::parallel::resolve_jobs(jobs),
                    OutputMode::from_flag(json),
                    activate::ActivateOptions {
                        no_materialize,
                        ..Default::default()
                    },
                    take,
                )
            })?;
        }
        Some(Commands::Update {
            remote,
            merge_upstream,
            reset_to_upstream,
            do_continue,
            dirty,
            commit,
            message,
            project,
            selector,
            jobs,
            json,
            no_materialize,
            consent: _,
        }) => {
            let project_override = project.map(crate::manifest::ProjectName::new).transpose()?;
            let ctx = if remote {
                resolve_project_scoped(origin_dir, project_override, binding)?
            } else {
                // A bare update selects the weave's only project when none is
                // active, so a missing selection is not yet a refusal.
                let ctx = WorkspaceContext::resolve_invocation(origin_dir, project_override)
                    .with_context(|| {
                        format!(
                            "rwv update: no repoweave workspace found above {}",
                            origin_dir.display(),
                        )
                    })?;
                bind_project_scoped(ctx, binding)?
            };
            let remote_selection = remote
                .then(|| update_remote::Selection::parse(&selector.roles, &selector.repos))
                .transpose()?;
            let bare_filter;
            let selecting = match &remote_selection {
                Some(selection) => &selection.filter,
                None => {
                    bare_filter = selector.parse_filter()?;
                    &bare_filter
                }
            };
            crate::member_selection::require_selector_names_a_repo(&ctx, selecting)?;
            let jobs = crate::parallel::resolve_jobs(jobs);
            let output = OutputMode::from_flag(json);
            let opts = activate::ActivateOptions {
                no_materialize,
                ..Default::default()
            };
            if let Some(remote_selection) = &remote_selection {
                let commit = commit.then(|| lock::CommitMessage::from_flag(message));
                let take = if do_continue {
                    update_remote::Take::Continue
                } else {
                    update_remote::Take::Fresh(
                        crate::merge_upstream::Flags {
                            merge_upstream,
                            reset_to_upstream,
                        },
                        update_remote::Wire {
                            roles: selector.roles.clone(),
                            repos: selector.repos.clone(),
                            no_materialize,
                        },
                    )
                };
                logged(&ctx, "update", Logs::of_run(do_continue), || {
                    update_remote::run_update_remote(
                        &ctx,
                        dirty,
                        commit,
                        output,
                        remote_selection,
                        jobs,
                        opts,
                        take,
                    )
                })?;
            } else {
                update::run_update(
                    &ctx,
                    &MemberSelection::new(selector.parse_filter()?),
                    jobs,
                    output,
                    opts,
                )?;
            }
        }
        Some(Commands::Completions { shell }) => {
            let mut cmd = Cli::command();
            let bundled: Vec<&str> = crate::explain::known_verbs()
                .filter(|verb| cmd.find_subcommand(verb).is_none())
                .collect();
            for verb in bundled {
                cmd = cmd.subcommand(
                    clap::Command::new(verb)
                        .about(format!(
                            "A plugin bundled with rwv; `rwv {verb} --help` lists its options"
                        ))
                        .arg(
                            clap::Arg::new("args")
                                .num_args(0..)
                                .trailing_var_arg(true)
                                .allow_hyphen_values(true),
                        ),
                );
            }
            let mut script = Vec::new();
            clap_complete::generate(shell, &mut cmd, "rwv", &mut script);
            crate::stdout::write_bytes(&script)
                .context("failed to write the completions to stdout")?;
        }
        Some(Commands::Explain { words, schema }) => {
            explain::explain(&words, schema)?;
        }
        Some(Commands::Setup { action }) => match action {
            SetupAction::Claude { uninstall } => {
                if uninstall {
                    setup::claude_uninstall()?;
                } else {
                    setup::claude()?;
                }
            }
        },
        Some(Commands::External(argv)) => {
            // clap routes any subcommand it does not recognize here. The
            // "builtin first" invariant is enforced by clap's match order:
            // a plugin named `rwv-status` cannot shadow the core `status`
            // verb because clap already matched `status` to `Commands::Status`
            // before this arm is reached. See plugins.rs.
            //
            // `argv` is guaranteed non-empty by clap when an external
            // subcommand is captured (element 0 is the verb, remainder are
            // its args). Verb must be UTF-8 because clap's external-
            // subcommand support requires a nameable subcommand and we
            // format it into the "unknown verb" and "rwv-<verb>" messages.
            let mut iter = argv.into_iter();
            let verb_os: OsString = iter.next().expect(
                "clap's external_subcommand invariant: argv is non-empty when \
                 the External variant is constructed",
            );
            let verb = verb_os.to_str().ok_or_else(|| {
                crate::untokened!(
                    ArgvShim,
                    "external verb name is not valid UTF-8: {:?}",
                    verb_os
                )
            })?;
            let plugin_args: Vec<OsString> = iter.collect();

            // Resolution: always attempt, but treat failure differently
            // depending on whether an explicit addressing flag was given.
            //
            // - Explicit-flag case (`-C` or `-w`): the named target must
            //   exist. A stale path or unregistered name is an rwv error
            //   before any exec — a plugin cannot salvage a wrong address.
            //   (`-w` already errored out above if the registry lookup
            //   failed; `-C` validated existence but workspace containment
            //   still needs to succeed.)
            // - No-flag case: resolution failure is tolerated (soft
            //   fallthrough). Some plugins legitimately run outside a
            //   workspace (`--help`, generators). The plugin receives an
            //   envelope carrying `RWV_VERSION` and nothing else, so
            //   `RWV_WORKSPACE` being absent is its signal that no workspace
            //   was resolved. `RWV_WORKWEAVE` is absent at the primary too
            //   and answers a different question.
            //
            // In both cases we attempt resolution so the envelope is set
            // on the child. On success, the full envelope is injected;
            // on soft-fallthrough failure, only `RWV_VERSION` is set.
            let resolution = if is_placed {
                // Explicit address: failure is an rwv error before exec.
                let ctx =
                    WorkspaceContext::resolve_invocation(origin_dir, None).with_context(|| {
                        format!(
                            "external verb `{verb}`: could not resolve workspace from {}",
                            origin_dir.display()
                        )
                    })?;
                Some(ctx.resolution())
            } else {
                // No flags: soft fallthrough — tolerate resolution failure.
                WorkspaceContext::resolve_invocation(origin_dir, None)
                    .ok()
                    .map(|ctx| ctx.resolution())
            };

            // Exec. Never returns on success; on error, the two documented
            // rwv-side surfaces (unknown verb, exec failure). Successful
            // dispatch exits the process from within `dispatch_external`,
            // so the Ok arm is `Infallible` and the pattern needs no other.
            let Err(not_dispatched) =
                plugins::dispatch_external(verb, &plugin_args, origin_dir, resolution.as_ref());
            return Err(not_dispatched);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaves(command: &clap::Command, path: &[&str], into: &mut Vec<String>) {
        if command.get_subcommands().next().is_none() {
            into.push(path.join(" "));
        }
        for sub in command.get_subcommands() {
            let mut deeper = path.to_vec();
            deeper.push(sub.get_name());
            leaves(sub, &deeper, into);
        }
    }

    /// Every verb with arguments that parse, and whether it writes the
    /// project repo; `update --remote` is the one flag that decides.
    const VERBS: &[(&str, &[&str], bool)] = &[
        ("activate", &["activate", "p"], false),
        ("materialize", &["materialize"], false),
        ("prime", &["prime"], false),
        ("resolve", &["resolve"], false),
        ("clone", &["clone", "u"], false),
        ("init", &["init", "p", "--history", "linear"], false),
        ("adopt", &["adopt", "d"], false),
        ("leave", &["leave", "r"], false),
        ("member add", &["member", "add", "u"], true),
        ("member remove", &["member", "remove", "p"], true),
        ("member move", &["member", "move", "p", "--to", "q"], true),
        (
            "member set-role",
            &["member", "set-role", "p", "owned"],
            true,
        ),
        ("member pin", &["member", "pin", "p", "HEAD"], true),
        (
            "member set-branch",
            &["member", "set-branch", "p", "b"],
            true,
        ),
        ("member set-url", &["member", "set-url", "p", "u"], true),
        ("member place", &["member", "place", "p"], true),
        (
            "member split-branch",
            &["member", "split-branch", "p"],
            true,
        ),
        (
            "member set-recurse-submodules",
            &["member", "set-recurse-submodules", "p", "true"],
            true,
        ),
        (
            "integration set-enabled",
            &["integration", "set-enabled", "i", "true"],
            true,
        ),
        ("integration swap", &["integration", "swap", "i", "j"], true),
        (
            "integration set",
            &["integration", "set", "i", "k", "v"],
            true,
        ),
        ("branch list", &["branch", "list"], false),
        ("branch set-mode", &["branch", "set-mode", "b", "m"], true),
        (
            "branch set-history",
            &["branch", "set-history", "linear"],
            true,
        ),
        ("branch rename", &["branch", "rename", "b"], true),
        ("branch create", &["branch", "create", "b"], true),
        ("branch delete", &["branch", "delete", "b"], true),
        ("switch", &["switch", "b"], false),
        ("workweave create", &["workweave", "create", "w"], true),
        ("workweave delete", &["workweave", "delete", "w"], true),
        ("workweave list", &["workweave", "list"], false),
        (
            "workweave set-default-create-basedir",
            &["workweave", "set-default-create-basedir", "d"],
            false,
        ),
        ("workweave set-link", &["workweave", "set-link", "p"], true),
        ("workweave set-copy", &["workweave", "set-copy", "p"], true),
        (
            "workweave set-disposable",
            &["workweave", "set-disposable", "p"],
            true,
        ),
        ("doctor", &["doctor"], false),
        ("lock", &["lock"], true),
        ("status", &["status"], false),
        ("log", &["log"], false),
        ("abort", &["abort"], false),
        ("restore-point list", &["restore-point", "list"], false),
        (
            "restore-point drop",
            &["restore-point", "drop", "r", "x"],
            false,
        ),
        (
            "restore-point show",
            &["restore-point", "show", "r", "x"],
            false,
        ),
        (
            "restore-point restore",
            &["restore-point", "restore", "r", "x"],
            false,
        ),
        ("restore-point prune", &["restore-point", "prune"], false),
        ("undo", &["undo"], false),
        ("sync", &["sync"], true),
        ("land", &["land"], true),
        ("cherry-pick", &["cherry-pick", "c"], true),
        ("fetch", &["fetch"], false),
        ("pull", &["pull"], true),
        ("update", &["update"], false),
        ("update --remote", &["update", "--remote"], true),
        ("push", &["push"], false),
        ("completions", &["completions", "bash"], false),
        ("explain", &["explain", "x"], false),
        ("setup claude", &["setup", "claude"], false),
    ];

    #[test]
    fn every_verb_a_state_row_names_is_a_command() {
        let mut commands = Vec::new();
        leaves(&crate::cli::Cli::command(), &[], &mut commands);
        for state in crate::diagnosis::State::ALL {
            let meeting = state
                .row()
                .refused_by
                .iter()
                .flat_map(|raiser| match raiser {
                    crate::diagnosis::Raiser::Meets(verbs, _) => verbs.to_vec(),
                    _ => Vec::new(),
                });
            let meeting: Vec<&str> = meeting
                .map(|spelled| spelled.split(" --").next().unwrap_or(spelled))
                .collect();
            for verb in state.row().refusing_verbs().into_iter().chain(meeting) {
                assert!(
                    commands.iter().any(|command| command == verb),
                    "{} {}: `rwv {verb}` is no command",
                    state.axis().token(),
                    state.name()
                );
            }
        }
    }

    #[test]
    fn the_verbs_a_lock_driver_setup_refuses_are_the_verbs_that_write_the_project() {
        let mut clap_leaves = Vec::new();
        leaves(&crate::cli::Cli::command(), &[], &mut clap_leaves);
        let mut table: Vec<&str> = VERBS
            .iter()
            .map(|(name, _, _)| *name)
            .filter(|name| !name.contains("--"))
            .collect();
        table.sort_unstable();
        clap_leaves.sort_unstable();
        assert_eq!(clap_leaves, table, "every verb is decided here");

        use crate::diagnosis::{Raiser, State};
        let row = State::MissingLockMergeDriverAttributeAbsent.row();
        let refuses = |spelling: &str| {
            row.refused_by.iter().any(|raiser| match raiser {
                Raiser::By(spelled) | Raiser::When(spelled, _) => *spelled == spelling,
                Raiser::Every(class) => class.verbs.contains(&spelling),
                Raiser::Meets(..) | Raiser::Note(_) => false,
            })
        };
        for (spelling, argv, writes) in VERBS {
            let matches = crate::cli::Cli::command()
                .try_get_matches_from(std::iter::once("rwv").chain(argv.iter().copied()))
                .unwrap_or_else(|e| panic!("{spelling}: {e}"));
            let cli = crate::cli::Cli::from_arg_matches(&matches)
                .unwrap_or_else(|e| panic!("{spelling}: {e}"));
            assert_eq!(
                writes_project(cli.command.as_ref()),
                *writes,
                "{spelling}: the table and the code disagree"
            );
            assert_eq!(
                refuses(spelling),
                *writes,
                "{spelling}: the lock-driver row's refusing verbs disagree"
            );
        }
    }
}
