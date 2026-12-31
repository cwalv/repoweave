//! `rwv clone` — clone a project and its members into the workspace.
//!
//! The source must be a URL or a `<registry>/<owner>/<repo>` shorthand. A
//! plain path is refused: a local remote is spelled `file://`, and a project
//! already in the weave is brought up with `rwv update`.

use crate::activate::ActivateOptions;
use crate::brought::Brought;
use crate::diagnosis::{Judged, JudgedOutput, Report, State};
use crate::exit_status::CompletedWithRemainder;
use crate::manifest::{History, LockEntry, Manifest, ProjectName, RepoEntry, RepoPath};
use crate::member_clone::Clones;
use crate::member_selection::MemberSelection;
use crate::parallel::{run_in_parallel, OutputMode, Reporter};
use crate::placement::PlacementOutput;
use crate::refusal::RefusalKind;
use crate::registry;
use crate::skipped::SkippedEffect;
use crate::update::{declared_and_pinned, resolve_pin, tell_failed, MemberOutcomeOutput};
use crate::vcs::{project_vcs, vcs_for, CloneCheckout, CommitIn, PinOutcome, Vcs};
use crate::views::Views;
use crate::workspace::{rwv_line, Resolution};
use anyhow::Context;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Schema URL embedded in `rwv clone --json` output. Pins to the committed
/// artifact under `docs/reference/schemas/clone.json`.
pub const CLONE_SCHEMA_URL: &str = crate::schema_url::schema_url!("clone");

/// Top-level envelope for `rwv clone --json`.
///
/// Shape: `{ "$schema": "<url>", "outcomes": [...], "left": [...] }`.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct CloneJsonOutput {
    #[serde(rename = "$schema")]
    pub schema: String,
    pub outcomes: Vec<MemberOutcomeOutput>,
    /// The members the clone brought without a commit to place them at: the
    /// lock has no entry for them (`pin` `none`), or pins a commit no ref in
    /// the clone reaches (`pin` `unreachable`). A member that could not be
    /// brought is not here: its outcome is `failed`. The exit status is `0`
    /// when this is empty and no outcome is `failed`.
    pub left: Vec<JudgedOutput>,
    /// How the files of each checkout the clone created were placed. Empty,
    /// not absent, when it placed none.
    pub placements: Vec<PlacementOutput>,
    /// Resolved workspace coordinates (weave root, optional workweave
    /// identity, project). Absent when no project is resolved.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
    /// The materialization side effects this clone skipped, each naming the
    /// command that performs it. Empty, not absent, when it skipped none.
    #[serde(default)]
    pub skipped: Vec<SkippedEffect>,
}

impl CloneJsonOutput {
    fn print(&self) -> anyhow::Result<()> {
        let out = serde_json::to_string_pretty(self).context("failed to serialize clone output")?;
        outln!("{out}");
        Ok(())
    }
}

/// The folders above a new project that this run made. Those that are empty when
/// it ends go again.
struct MadeAbove(Vec<PathBuf>);

impl Drop for MadeAbove {
    fn drop(&mut self) {
        for dir in &self.0 {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// The directory `rwv clone <source> <dir>` makes its weave in: `dir`, read
/// against `base`, which the clone creates when absent. One holding anything
/// is refused, a
/// weave root among them, since a second project cloned into a weave is
/// spelled with `-C`; `allow_non_empty` waives it for a directory that is no
/// weave.
pub fn named_target(
    base: &Path,
    dir: &Path,
    source: &str,
    allow_non_empty: bool,
) -> anyhow::Result<PathBuf> {
    let target = base.join(dir);
    let occupied = std::fs::read_dir(&target).is_ok_and(|mut entries| entries.next().is_some());
    if occupied && crate::workspace::is_workspace_root(&target) {
        crate::refuse!(
            RefusalKind::OccupiedBootstrapDir,
            "{} is a weave already; to clone another project into it, run `rwv -C {} clone \
             {source}`",
            target.display(),
            crate::workspace::quoted(&target)
        );
    }
    if occupied && !allow_non_empty {
        crate::refuse!(
            RefusalKind::OccupiedBootstrapDir,
            "{} is not empty; name a new or empty directory, or pass --allow-non-empty-dir to \
             make the weave there anyway",
            target.display()
        );
    }
    Ok(target)
}

/// Resolve `source` to a clone URL.
///
/// Accepts full URLs (returned as-is) or `registry/owner/repo` shorthand
/// (resolved via the built-in registries to an HTTPS clone URL).
fn resolve_source(source: &str) -> anyhow::Result<registry::CloneUrl> {
    let parsed: crate::manifest::RepoUrl = source.parse()?;
    if parsed.is_plain_path() {
        return Err(registry::unresolvable_source(
            Some("rwv clone"),
            source,
            Some(
                "To bring up the members of a project already in this weave at \
                 projects/<name>/, drop SOURCE: `rwv update --project <name>`."
                    .to_owned(),
            ),
        ));
    }
    Ok(registry::resolve_to_clone_info(&parsed)?.url)
}

/// Run `rwv clone`: clone the project source, then each member at the commit
/// its lock pins, activating the project when none is active.
///
/// `workspace_root` is the directory where repos and `projects/` live (CWD).
///
/// The project is brought aside, judged there, and put in its place whole; then
/// each member is, as it has come. So a run that is cut short leaves the project
/// and each member that had come.
///
/// The lock is read and never written. A member it has no entry for, or whose
/// entry no ref in the clone reaches, is cloned at the tip of its declared
/// branch and listed as left. A member that could not be cloned is named, and
/// the project is not activated then. Either way the run completes, and returns
/// [`CompletedWithRemainder`] once it has printed them.
///
/// `jobs` members come at once (post-[`crate::parallel::resolve_jobs`]); with more
/// than one, each line has its repo path before it.
///
/// Under `--json`, one `{ "$schema": ..., "outcomes": [...] }` envelope
/// reaches stdout after all repos complete, its records sorted by repo path.
pub fn run_clone(
    source: &str,
    workspace_root: &Path,
    selection: &MemberSelection,
    jobs: usize,
    output: OutputMode,
    init_manifest: Option<History>,
    activation: ActivateOptions,
) -> anyhow::Result<()> {
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let url = resolve_source(source)?;
    let name = ProjectName::new(registry::repo_name_from_source(url.as_str()))?;
    let project_dir = crate::workspace::project_dir(workspace_root, &name);
    let above = project_dir.ancestors().skip(1);
    let missing = above.take_while(|dir| !dir.exists());
    let _above = MadeAbove(missing.map(Path::to_path_buf).collect());
    let projects = crate::workspace::projects_dir(workspace_root);
    std::fs::create_dir_all(projects).context("failed to create projects/ directory")?;
    if let Some(crate::workspace::RootObservation::Primary { pointer, .. }) =
        crate::workspace::observe_root(workspace_root)
    {
        pointer.selection()?;
    }
    if project_dir.exists() {
        crate::refuse!(
            RefusalKind::ProjectDirOccupied,
            "cannot clone project '{name}': {}\n\
             Hint: if that is this project, `rwv update --project {name}` brings up its \
             members in place. To clone this one beside it, run `rwv clone {source}` in an \
             empty directory, which becomes a weave of its own.",
            crate::workspace::describe_existing(&project_dir)
        );
    }
    if init_manifest.is_some() {
        crate::init::judge_commit_identity(vcs, CommitIn::NewRepo)?;
    }
    let cloning = format!("rwv clone: cloning project '{name}'");
    match output {
        OutputMode::Json => eprintln!("{cloning}"),
        OutputMode::Text => outln!("{cloning}"),
    }

    let aside = Brought::beside(&project_dir)
        .with_context(|| format!("failed to make a folder beside {}", project_dir.display()))?;
    let waits = crate::workspace::project_dir(aside.at(), &name);
    let remote = vcs
        .clone_repo(&url, &waits, CloneCheckout::BroughtAside)
        .map_err(|why| {
            let shown = registry::without_secret(url.as_str());
            url.unsaid_in(why.into())
                .context(format!("failed to clone project source '{shown}'"))
        })?;
    judge_manifest(source, &waits, init_manifest)?;
    let typed = typed_args(source, selection, init_manifest, activation);
    let settles = || -> anyhow::Result<Vec<String>> {
        let views = aside.views();
        vcs.project(&waits)?
            .record_url_remote(&vcs.open_store(&waits)?, &remote)?;
        let message = format!("clone --init-manifest {}", typed[0]);
        let committed = init_manifest.map(|history| {
            crate::init::make_repo_a_project(
                vcs,
                views,
                history,
                aside.at(),
                &name,
                &waits,
                &message,
            )
        });
        let committed = committed.transpose()?.unwrap_or_default();
        crate::branch::record_trunk(vcs, views, &name, &waits)?;
        crate::lock_driver::install(vcs, &waits)?;
        Ok(committed)
    };
    let committed = settles()
        .with_context(|| format!("project '{name}' is not cloned, and nothing of it is left"))?;
    // One that doesn't read is put in its place, where it can be mended.
    if let Ok(manifest) = Manifest::from_path(&waits.join(Manifest::FILE_NAME)) {
        let members = manifest.iter_entries();
        let members = members.map(|(path, entry)| (path, entry.role));
        let label = crate::workspace::project_rel_path(&name);
        let named = selection.filter().require_naming(members, &label);
        named.context("Nothing was left on disk")?;
    }
    crate::init::puts_project(vcs, workspace_root, &name, aside, ("clone", &typed))?;
    crate::init::tell_committed(&committed);

    let clones = Clones::of(workspace_root, &project_dir, ("clone", &typed))?;
    let members = brings_members(
        &clones,
        workspace_root,
        &project_dir,
        selection,
        jobs,
        output,
    )?;
    let failed = members.iter().filter_map(|(.., pin)| pin.as_ref().err());
    let failed: Vec<&anyhow::Error> = failed.collect();
    let left = judge_left(&members, workspace_root);
    let mut skipped = Vec::new();
    if failed.is_empty() {
        if output == OutputMode::Text {
            outln!("rwv clone: done ({} repo(s) ready)", members.len());
        }
        let views = &Views::new();
        crate::alignment::record(views, workspace_root, &name)?;
        let ctx = crate::workspace::WorkspaceContext::resolve_unbound(workspace_root)?;
        skipped = crate::activate::activate_unless_active(
            views, &name, &ctx, activation, output, "clone",
        )?;
    }

    let is_whole = left.is_empty() && failed.is_empty();
    if output.is_json() {
        let outcomes = members.iter().map(|(path, _, pin)| {
            let place = workspace_root.join(path.as_path());
            MemberOutcomeOutput::of(path, &place, pin.as_ref().err())
        });
        let envelope = CloneJsonOutput {
            schema: CLONE_SCHEMA_URL.to_owned(),
            outcomes: outcomes.collect(),
            left: left.iter().map(Judged::output).collect(),
            placements: Vec::new(),
            resolution: None,
            skipped,
        };
        envelope.print()?;
    } else if !left.is_empty() {
        let mut listed = Report::default();
        for judged in left {
            listed.add(judged);
        }
        outln!("{}", listed.render("clone").trim_end());
    }
    if !failed.is_empty() {
        if output == OutputMode::Text {
            failed.iter().for_each(|why| tell_failed("clone", why));
        }
        let (failed, of) = (failed.len(), members.len());
        eprintln!(
            "rwv clone: {failed} of {of} repo(s) not cloned, and so project '{name}' is not \
             activated"
        );
        tell_ways_on(workspace_root, &name, selection);
    }
    if !is_whole {
        return Err(CompletedWithRemainder.into());
    }
    Ok(())
}

/// What was typed after the verb, with no secret part of an address in it.
fn typed_args(
    source: &str,
    selection: &MemberSelection,
    init_manifest: Option<History>,
    activation: ActivateOptions,
) -> Vec<String> {
    let mut args = vec![registry::without_secret(source).into_owned()];
    if let Some(history) = init_manifest {
        args.extend(["--init-manifest".to_owned(), format!("--history={history}")]);
    }
    let narrows = selection.filter().typed();
    args.extend(narrows.flat_map(|(flag, value)| [flag.to_owned(), value.to_owned()]));
    if activation.no_materialize {
        args.push("--no-materialize".to_owned());
    }
    args
}

/// Refuse the clone of `source` that waits at `waits` where it is no project and
/// is to be none, and where it is one and is to be made one.
fn judge_manifest(source: &str, waits: &Path, makes_one: Option<History>) -> anyhow::Result<()> {
    match (waits.join(Manifest::FILE_NAME).exists(), makes_one) {
        (true, None) | (false, Some(_)) => Ok(()),
        (true, Some(_)) => crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`--init-manifest` writes the `rwv.toml` a repository lacks, and {source} has \
             one. Nothing was left on disk. Run `rwv clone {source}`."
        ),
        (false, None) => crate::refuse!(
            RefusalKind::NotAProject,
            "{source} holds no `rwv.toml`, so it is not a project (an empty repository \
             holds none). Nothing was left on disk. To make it one, run `rwv clone \
             {source} --init-manifest --history <linear|merge|ff-only>`."
        ),
    }
}

/// A member that the clone covers, and what became of its pin, or why it isn't
/// there.
type Member = (RepoPath, RepoEntry, anyhow::Result<PinOutcome>);

/// Bring each member of the project at `project_dir` that `selection` covers to its
/// place in the weave at `root`, up to `jobs` at once, in the manifest's order.
fn brings_members(
    clones: &Clones,
    root: &Path,
    project_dir: &Path,
    selection: &MemberSelection,
    jobs: usize,
    output: OutputMode,
) -> anyhow::Result<Vec<Member>> {
    let (manifest, lock) = declared_and_pinned("clone", project_dir)?;
    let covered: Vec<(RepoPath, RepoEntry)> = manifest
        .iter_entries()
        .filter(|(path, entry)| selection.covers(path, entry.role))
        .map(|(path, entry)| (path.clone(), entry.clone()))
        .collect();
    let writes = Mutex::new(());
    let came = run_in_parallel(&covered, jobs, |_, (path, entry)| {
        let says = |line: &str| match output {
            OutputMode::Json => eprintln!("{line}"),
            OutputMode::Text if jobs > 1 => {
                Reporter::parallel(path.to_string(), &writes).out(line);
            }
            OutputMode::Text => outln!("{line}"),
        };
        let place = root.join(path.as_path());
        let pin = lock.as_ref().and_then(|lock| lock.get_entry(path));
        match place.exists() {
            true => stands_already(&place, path, entry, pin),
            false => clones.brings(path, entry, pin, &place, &says),
        }
    });
    let members = covered.into_iter().zip(came);
    Ok(members
        .map(|((path, entry), pin)| (path, entry, pin))
        .collect())
}

/// What the clone at `place`, which another project of the weave has too, holds of
/// `pin`. It stays on the commit it is on.
fn stands_already(
    place: &Path,
    member: &RepoPath,
    entry: &RepoEntry,
    pin: Option<&LockEntry>,
) -> anyhow::Result<PinOutcome> {
    let (vcs, views) = (vcs_for(entry.vcs_type), &Views::new());
    let vcs: &dyn Vcs = vcs.as_ref();
    crate::workweave::fetch_member_submodules(
        vcs,
        views,
        place,
        member,
        entry.role,
        entry.recurse_submodules,
        "rwv clone: ",
    );
    crate::settle::settle_moved(vcs, views, place, entry.role, crate::settle::Moved::Not)
        .with_context(|| member.to_string())?;
    let held = pin.map(|pin| resolve_pin(vcs, views, place, &pin.version));
    Ok(match held {
        None => PinOutcome::None,
        Some(Ok(Some(_))) => PinOutcome::Reached,
        Some(_) => PinOutcome::Unreachable,
    })
}

/// Each member the clone placed without its pin, judged: `pin` `none` where
/// the lock has no entry, `unreachable` where no ref reaches the entry.
fn judge_left(members: &[Member], root: &Path) -> Vec<Judged> {
    let judged = members.iter().filter_map(|(path, entry, pin)| {
        let state = match pin.as_ref().ok()? {
            PinOutcome::Reached => return None,
            PinOutcome::None => State::PinNone,
            PinOutcome::Unreachable => State::PinUnreachable,
        };
        let left = state.of(path).bind("<m>", path);
        let left = left.checkout(&root.join(path.as_path()));
        Some(left.judge(vcs_for(entry.vcs_type).as_ref()))
    });
    judged.collect()
}

/// Name the two ways on from a clone that lacks a member.
fn tell_ways_on(root: &Path, name: &ProjectName, selection: &MemberSelection) {
    let brings = format!("update --project {name}");
    let narrows = selection.filter().flags();
    let brings = narrows.fold(brings, |line, flag| line + " " + &flag);
    eprintln!(
        "choices:\n  clone the rest, once it can be reached\n    {}\n  \
         work without it\n    {}",
        rwv_line(root, &brings),
        rwv_line(root, &format!("activate {name}"))
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_source_passes_through_urls() {
        let url = "https://github.com/org/repo.git";
        assert_eq!(resolve_source(url).unwrap().to_string(), url);
    }

    #[test]
    fn resolve_source_passes_through_ssh_urls() {
        let url = "git@github.com:org/repo.git";
        assert_eq!(resolve_source(url).unwrap().to_string(), url);
    }

    #[test]
    fn resolve_source_passes_through_file_urls() {
        let url = format!("file://{}", std::env::temp_dir().join("repo.git").display());
        assert_eq!(resolve_source(&url).unwrap().to_string(), url);
    }

    #[test]
    fn resolve_source_resolves_registry_shorthand() {
        let url = resolve_source("github/cwalv/repoweave").unwrap();
        assert_eq!(url.to_string(), "https://github.com/cwalv/repoweave.git");
    }

    #[test]
    fn resolve_source_refuses_two_segments_naming_the_shorthand_and_file_url() {
        let refused = resolve_source("cwalv/repoweave").unwrap_err();
        assert_eq!(
            crate::refusal::kind_of(&refused),
            Some(RefusalKind::UnresolvableRepoSource)
        );
        let message = format!("{refused:#}");
        assert!(message.contains("`<registry>/<owner>/<repo>`"), "{message}");
        assert!(message.contains("github, gitlab, bitbucket"), "{message}");
        assert!(message.contains("file://"), "{message}");
    }

    #[test]
    fn resolve_source_resolves_three_part_shorthand() {
        let url = resolve_source("gitlab/org/proj").unwrap();
        assert_eq!(url.to_string(), "https://gitlab.com/org/proj.git");
    }

    #[test]
    fn resolve_source_rejects_invalid_shorthand() {
        assert!(resolve_source("not-a-valid-source").is_err());
    }

    #[test]
    fn resolve_source_rejects_four_part_shorthand() {
        assert!(resolve_source("a/b/c/d").is_err());
    }
}
