//! Activate and deactivate projects.
//!
//! Project **selection** — `rwv activate PROJECT` — is one plan where the
//! project is in a repository (`src/setter/presented.rs`). In none, it makes the
//! weave root present the project by:
//! 1. Collecting the union of `generated_files()` and `managed_files()`
//!    from each enabled integration. This union is the **owner-scoped**
//!    surfacing set used both for symlink creation and for the removal
//!    predicate.
//! 2. Removing old symlinks (from a previous activation) using an
//!    **owner-scoped** predicate: a root symlink is unlinked only if its
//!    name is in the union AND `read_link` resolves to
//!    `projects/<some-project>/<that-file>`. This replaces the previous
//!    blanket "target contains a `projects` component" check, which
//!    swept up unrelated symlinks (e.g. workweave links into source-root
//!    paths under a `projects/` ancestor).
//! 3. Creating new symlinks at the workspace root pointing to the owned
//!    files in the project directory.
//! 4. Writing `.rwv-active` — **at a primary root only**. A workweave root's
//!    project is structural, fixed by its `.rwv-workweave` marker at
//!    creation; the two files are mutually exclusive. Steps 1–3 are
//!    weave-agnostic; step 4 sits outside them, in `activate_with_options`, where a
//!    `PrimaryIdentity` witness is what makes it expressible at all.
//!
//! **Regeneration** — intent mode — is a different operation on a different
//! scope: integrations author their managed/generated files into the target
//! project's own directory and `.rwv-active` is left alone, so `--project`
//! acts on a project without switching to it. Steps 1–3 re-run only when the
//! target is already the project the weave root presents, whose owned-file
//! union the regeneration may have changed.
//!
//! `deactivate` removes the symlinks and `.rwv-active`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Context;

use crate::cli::consent::{RegenerateConsent, RemoveUndeclaredLinksConsent};
use crate::integration::{
    Integration, IntegrationContext, IntegrationContextBase, Issue, IssueKind, OwnedPath, Severity,
    SurfacedAuthor, SurfacedCopy, SurfacedSource,
};
use crate::integration_runner::{
    build_detection_cache, detected, disabled_integration_artifacts, enabled_integrations,
    malformed_settings, run_activate_hooks, run_activations, run_checks, run_host_fits,
    run_verifications, Acted,
};
use crate::integrations::builtin_integrations;
use crate::manifest::{IntegrationConfig, Manifest, ProjectName};
use crate::member_files::OnDisk;
use crate::owned_state::{
    attested_owned_files, forget_owned_digest, ledger_path, reset_unreadable_ledger,
    surfaced_links_asked,
};
use crate::path_spelling::native_relative;
use crate::plan::snapshot::{Asked, Seen};
use crate::plan::FileAt;
use crate::refusal::RefusalKind;
use crate::setter::presented::Presenting;
use crate::skipped::{SkipReason, SkippedEffect};
use crate::state_file::StatePath;
use crate::symlink::LinkTarget;
use crate::vcs::Vcs;
use crate::whose::change::{EntryAt, PathAt, Region, RegionAt, RootAt};
use crate::whose::notes;
use crate::whose::parts::ProjectFiles;
use crate::whose::regions::{self, PartLeft};
use crate::whose::tools::{before_tools, BeforeTools};
use crate::whose::{turned_off, Kept};
use crate::workspace::{
    manifest_placements, observe_root, project_dir, project_rel_dir, strip_projects_prefix,
    Checkout, RootObservation, WorkspaceContext, WorkspaceSession, PROJECTS_DIR,
};

/// Which class of verb is driving activation.
#[derive(Debug, Clone, Copy)]
pub enum ActivationMode {
    /// The target project's integrations author their managed/generated
    /// content into that project's own directory. Regeneration is not
    /// selection: `.rwv-active` is never written, so `--project` targets a
    /// project without switching to it.
    Intent,
    /// Surfacing (symlink creation/repair) runs unconditionally; the
    /// integrations' `verify()` pass reports drift between on-disk
    /// content and what `activate()` would produce — but **never
    /// authors content**.
    Context,
    /// Only the hooks: the ecosystem state implied by current membership and
    /// the recorded pins is made real on disk. No authoring, and no claim on
    /// the weave root's shared names — the project acted on is the one the
    /// root already presents, so there is nothing to select.
    Materialize(Option<RegenerateConsent>),
}

/// What a surfacing call may do with the weave root's SHARED names — the
/// surfaced paths more than one project can produce (`Cargo.toml`, `go.work`,
/// `package.json`, whatever `static-files` declares). The root can show only
/// one project's, so which project's is a fact the root already holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfacingMode {
    /// Project SELECTION: `project` becomes the project the root presents,
    /// and the shared names move with it. The file naming that project is
    /// written after surfacing, so this is the one call that cannot read it.
    Select,
    /// Repair of `project`'s surfacing without selecting it. Shared names
    /// stay with the project the root presents; for any other project only
    /// its per-project-named paths are surfaced.
    Repair,
}

/// Report integration issues to stderr and bail if any are `Severity::Error`.
///
/// `run_activations` runs BEFORE any symlinks are touched, so an error here
/// means the project has not yet been put into the partially-activated state
/// the comment downstream warns about. Continuing past an integration error
/// would leave `.rwv-active` set without the files the integration was
/// supposed to produce. Audit B2; Ousterhout: don't define errors away by
/// logging-and-continuing. Warnings stay warnings.
fn report_and_check_activation_issues(issues: &[crate::integration::Issue]) -> anyhow::Result<()> {
    let mut error_count = 0usize;
    for issue in issues {
        if issue.severity == Severity::Error {
            error_count += 1;
        }
        eprintln!("{}", issue.line());
    }
    if error_count > 0 {
        return Err(crate::untokened!(
            Tally,
            "activate: {error_count} integration error(s); aborting before any symlinks change"
        ));
    }
    Ok(())
}

/// Run `rwv activate PROJECT` against an already-resolved context.
///
/// Surfaces the existing on-disk artifacts and verifies them, **never
/// authoring**. Runs integration activate hooks (`npm install`, `uv sync`,
/// etc.) by default. See [`activate_with_options`] to suppress them.
pub fn activate(
    views: &crate::views::Views,
    project: &ProjectName,
    ctx: &WorkspaceContext,
) -> anyhow::Result<Vec<SkippedEffect>> {
    activate_with_options(views, project, ctx, ActivateOptions::default())
}

/// Regenerate `project`'s integration content in **intent mode**: it is
/// (re)authored into `projects/<project>/`, for the operator to commit
/// alongside the `rwv.toml` / `rwv.lock` change that motivated the verb.
///
/// This does **not** select `project`: `.rwv-active` is left untouched, and
/// the root's surfacing is refreshed only when `project` is already the
/// selected one. That is what makes `--project` a one-shot target rather
/// than a project switch.
pub fn activate_intent(
    project: &ProjectName,
    ctx: &WorkspaceContext,
) -> anyhow::Result<Vec<SkippedEffect>> {
    activate_intent_with_options(project, ctx, ActivateOptions::default())
}

/// Whether an install hook of `project`, its files read from `root`, would
/// run its tool there.
pub(crate) fn hooks_have_work(root: &Path, project: &ProjectName) -> bool {
    let Ok(manifest) = Manifest::from_path(&project_dir(root, project).join(Manifest::FILE_NAME))
    else {
        return true;
    };
    let session = WorkspaceSession::new(root);
    let builtin = builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
    let detection_cache = build_detection_cache(&integrations, root, manifest.iter_entries());
    let ctx_base = IntegrationContextBase::new(
        &session,
        project,
        &detection_cache,
        manifest.workweave.as_ref(),
    );
    crate::integration_runner::any_hook_has_work(&integrations, &manifest, &ctx_base)
}

/// Author `project`'s integration files into its own directory and stop: no
/// surfacing, no install hooks, no selection.
pub(crate) fn author_integration_files(root: &Path, project: &ProjectName) -> anyhow::Result<()> {
    let manifest_path = project_dir(root, project).join(Manifest::FILE_NAME);
    let manifest = Manifest::from_path(&manifest_path)?;
    let session = WorkspaceSession::new(root);
    let builtin = builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
    let detection_cache = build_detection_cache(&integrations, root, manifest.iter_entries());
    let ctx_base = IntegrationContextBase::new(
        &session,
        project,
        &detection_cache,
        manifest.workweave.as_ref(),
    );
    author(&integrations, &manifest, &ctx_base)
}

/// Have the `integrations` named write their part of the files they share with
/// a person, and no other integration anything. Returns the files it changed.
pub(crate) fn author_parts(
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
    named: &BTreeSet<&str>,
) -> anyhow::Result<BTreeSet<String>> {
    let session = WorkspaceSession::new(root);
    let builtin = builtin_integrations();
    let integrations = builtin.iter().map(|b| b.as_ref());
    let integrations: Vec<&dyn Integration> = integrations
        .filter(|integration| named.contains(integration.name()))
        .collect();
    let detection_cache = build_detection_cache(&integrations, root, manifest.iter_entries());
    let ctx_base = IntegrationContextBase::new(
        &session,
        project,
        &detection_cache,
        manifest.workweave.as_ref(),
    );
    let vcs = crate::vcs::project_vcs();
    let files = || ProjectFiles::new(vcs.as_ref(), &session, project, manifest, manifest);
    let window = notes::Window::open(files())?;
    write_what_is_authored(&integrations, manifest, &ctx_base, &files())?;
    window.close()
}

/// Have the integrations write what they write themselves, and write down what
/// that is.
fn author(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> anyhow::Result<()> {
    let vcs = crate::vcs::project_vcs();
    let (session, project) = (ctx_base.session(), ctx_base.project());
    let files = ProjectFiles::new(vcs.as_ref(), session, project, manifest, manifest);
    let left = write_what_is_authored(integrations, manifest, ctx_base, &files)?;
    notes::authored(&files, &left)
}

/// Run the integrations' writes, but for the parts of rwv's a person changed,
/// which are named and returned.
fn write_what_is_authored(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
    files: &ProjectFiles,
) -> anyhow::Result<Vec<PartLeft>> {
    let vcs = crate::vcs::project_vcs();
    let root = ctx_base.workspace_root();
    let regions::Changed {
        mut left,
        mut handed_over,
    } = regions::changed_unplanned(vcs.as_ref(), files, root)?;
    let is_written = |part: &RegionAt| {
        let mut writing = integrations.iter();
        writing.any(|writing| part.region == Region::Managed(writing.name().to_owned()))
    };
    left.retain(|left| is_written(&left.at));
    handed_over.retain(is_written);
    if !handed_over.is_empty() {
        let kept = crate::views::Views::new().keep_edits(vcs.as_ref(), &files.at().0)?;
        if let Some(kept) = kept {
            let said = written_over(ctx_base.project(), &handed_over, &kept.backup().name);
            eprintln!("{said}");
        }
    }
    let act = |integration: &dyn Integration, ctx: &IntegrationContext| integration.activate(ctx);
    let issues = run_activations(
        integrations,
        manifest,
        ctx_base,
        &beside(
            files,
            left.iter().map(|left| left.at.clone()).collect(),
            &act,
        ),
    );
    report_and_check_activation_issues(&issues)?;
    for left in &left {
        eprintln!("[warning] {}: {}", left.integration(), left.says(root));
        crate::exit_status::something_stays();
    }
    Ok(left)
}

/// What is said of the parts `handed_over` to rwv by whoever marked them.
pub(crate) fn written_over(
    project: &ProjectName,
    handed_over: &[RegionAt],
    kept: &crate::vcs::BackupName,
) -> String {
    let paths = handed_over.iter().map(|part| part.file.path.to_string());
    let paths: Vec<String> = paths.collect();
    format!(
        "{}: the part of {} that was marked by hand as rwv's is written over; what stood there \
         is kept as restore point {kept} (`rwv restore-point list`)",
        crate::workspace::project_rel_path(project),
        paths.join(", ")
    )
}

/// How an integration writes that has a part among `left`: without that one.
fn beside<'a>(
    files: &'a ProjectFiles,
    left: Vec<RegionAt>,
    act: &'a dyn Fn(&dyn Integration, &IntegrationContext) -> Acted,
) -> impl Fn(&dyn Integration) -> Option<Acted> + 'a {
    move |integration| {
        let of_it = Region::Managed(integration.name().to_owned());
        let own = left.iter().filter(|left| left.region == of_it);
        let own: BTreeSet<&str> = own.filter_map(|left| left.file.path.as_text()).collect();
        (!own.is_empty())
            .then(|| files.write_beside(&own, integration, &|ctx| act(integration, ctx)))
    }
}

/// `findings` of `project`, each drift that is a person's change in rwv's part
/// of a file told as that: no verb writes over it.
pub(crate) fn told_from_a_persons(
    findings: Vec<Issue>,
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> Vec<Issue> {
    fn drifted(issue: &Issue) -> Option<&Path> {
        match &issue.kind {
            IssueKind::ManagedFileDrift(file) if issue.safe_to_fix => Some(file),
            _ => None,
        }
    }
    if findings.iter().all(|issue| drifted(issue).is_none()) {
        return findings;
    }
    let (session, vcs) = (WorkspaceSession::new(root), crate::vcs::project_vcs());
    let files = ProjectFiles::new(vcs.as_ref(), &session, project, manifest, manifest);
    // Where the notes don't read, the verb that would write says so and doesn't.
    let Ok(regions::Changed { left, .. }) = regions::changed_unplanned(vcs.as_ref(), &files, root)
    else {
        return findings;
    };
    let told = findings.into_iter().map(|issue| {
        let source = issue.source.to_string();
        let of_it = left.iter().find(|left| {
            left.integration() == source && drifted(&issue) == Some(&left.at.file.on_disk())
        });
        match of_it {
            Some(left) => Issue {
                message: left.says(root).into(),
                safe_to_fix: false,
                ..issue
            },
            None => issue,
        }
    });
    told.collect()
}

/// Run **intent-mode** activation bound to an explicit weave directory.
///
/// [`activate_intent`]'s weave-parameterized form: identical in every respect
/// except which weave root it targets, so `rwv doctor --fix` performs the same
/// repair inside a workweave that it performs at primary. Callers pass the
/// weave the detector scanned (`ctx.active_path()`), which is the primary root
/// at primary and the workweave directory inside a workweave — the isolation
/// contract pinned by `doctor_workweave_content_fix_isolation_test`.
///
/// **Install hooks run**, unlike the workweave-flavored
/// [`activate_workweave_intent`]. A `generated_files()` lockfile has no other
/// author — only `cargo generate-lockfile` / `npm install` / `uv sync`
/// produce one, so a hook-suppressed `--fix` reports the lock as regenerable
/// and then leaves it missing. Hooks only fire when doctor already found
/// safe-to-fix drift, so a clean weave still pays nothing.
pub fn activate_intent_at(
    project: &ProjectName,
    weave_dir: &Path,
) -> anyhow::Result<Vec<SkippedEffect>> {
    activate_at(weave_dir, project, None, ActivationMode::Intent)
}

/// Run intent-mode activation with explicit options: `opts` carries the
/// intent verbs' `--no-materialize`.
pub fn activate_intent_with_options(
    project: &ProjectName,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
) -> anyhow::Result<Vec<SkippedEffect>> {
    activate_at(
        ctx.primary_path(),
        project,
        opts.skip_reason(),
        ActivationMode::Intent,
    )
}

/// Run `rwv materialize`: the integration hooks, for the project this checkout
/// already presents, with no claim on selection state.
///
/// Activation conflates two operations. SELECTION decides which project the
/// weave root presents — `.rwv-active`, the root's shared names — and only a
/// primary can express it. MATERIALIZATION makes the ecosystem state implied by
/// current membership and the recorded pins real on disk, and is meaningful in
/// any checkout whose project identity is already fixed: a workweave always,
/// a primary for the project it currently presents. This verb is the second
/// half alone, which is why it takes no project argument — a project name here
/// would be a selection, and the one operation this verb does not perform is
/// selection.
///
/// The refusal and the target come from one read of the root, so the case that
/// refuses is exactly the case with no project to name.
pub fn materialize(
    ctx: &WorkspaceContext,
    regenerate: Option<RegenerateConsent>,
    undeclared: Option<RemoveUndeclaredLinksConsent>,
) -> anyhow::Result<Vec<SkippedEffect>> {
    let root = ctx.active_path();

    let Some(project) = observe_root(root)
        .as_ref()
        .and_then(RootObservation::presented_project)
        .cloned()
    else {
        crate::refuse!(
            RefusalKind::NoActiveProject,
            "nothing is materialized at {}: no project is active here. \
             Run `rwv activate <name>` to select one first.",
            root.display()
        );
    };

    if let Some(presenting) = Presenting::shown_at(root, &project) {
        return presenting.materialize(regenerate, undeclared);
    }
    refuse_materialize_over_malformed_settings(root, &project)?;

    let rebuilt = rebuild_unreadable_ledger(root, &project)?;
    if undeclared.is_some() {
        remove_undeclared_links(root, &project)?;
    }

    let skipped = activate_at(
        root,
        &project,
        None,
        ActivationMode::Materialize(regenerate),
    )?;
    rebuilt.report_recorded()?;
    Ok(skipped)
}

/// A ledger the run replaced with an empty one because it did not parse, so
/// that what the run then records can be named as recorded without a record
/// to judge it against.
pub(crate) struct RebuiltLedger(pub(crate) Option<std::path::PathBuf>);

/// Replace `project`'s ledger under `root` with an empty one when it does not
/// parse, saying so. The verbs that rebuild the record run this before
/// anything reads it; every other verb refuses over it.
fn rebuild_unreadable_ledger(root: &Path, project: &ProjectName) -> anyhow::Result<RebuiltLedger> {
    let dir = project_dir(root, project);
    let made_anew = || {
        let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
        let (session, vcs) = (WorkspaceSession::new(root), crate::vcs::project_vcs());
        let files = ProjectFiles::new(vcs.as_ref(), &session, project, &manifest, &manifest);
        crate::whose::notes::made_anew(&files)
    };
    let Some(error) = reset_unreadable_ledger(&dir, made_anew)? else {
        return Ok(RebuiltLedger(None));
    };
    Ok(RebuiltLedger::told(dir, &error))
}

impl RebuiltLedger {
    pub(crate) fn told(dir: std::path::PathBuf, error: &crate::owned_state::LedgerFault) -> Self {
        eprintln!(
            "[reset] core: {} did not parse ({error}); it is now an empty record, and each \
             generated file is recorded afresh as it is generated",
            ledger_path(&dir)
        );
        Self(Some(dir))
    }

    /// Name each generated file the run recorded into the rebuilt ledger:
    /// the record that did not parse is what would have told an edit of the
    /// operator's from rwv's own generation.
    pub(crate) fn report_recorded(&self) -> anyhow::Result<()> {
        let Some(dir) = &self.0 else {
            return Ok(());
        };
        for name in attested_owned_files(dir)? {
            eprintln!(
                "[recorded] core: {} is recorded as rwv's generation as it stands now. \
                 The earlier record did not parse, so rwv cannot tell whether it held an \
                 edit of yours; if it did, removing the file and running `rwv materialize` \
                 regenerates it from its inputs",
                dir.join(crate::path_spelling::native_relative(&name))
                    .display()
            );
        }
        Ok(())
    }
}

/// Refuse materialize, before anything is touched, while an enabled
/// integration cannot read its settings.
///
/// Every step this verb takes reads the project's declarations: the disabled
/// strip, the attestation sweep, surfacing, the drift settle, the undeclared-
/// link removal, the hooks. An integration whose settings do not parse declares
/// nothing, and the sweeps read that absence as "nothing generates this" — the
/// attestation sweep forgets what the integration still owns. Holding the one
/// integration out is not available either: what it declares is a function of
/// the settings that failed to parse. So the verb refuses whole, the way an
/// intent verb refuses in `activate()` before it writes.
fn refuse_materialize_over_malformed_settings(
    root: &Path,
    project: &ProjectName,
) -> anyhow::Result<()> {
    let manifest_path = project_dir(root, project).join(Manifest::FILE_NAME);
    let manifest = Manifest::from_path(&manifest_path)?;
    let malformed = malformed_settings_at(root, project, &manifest);
    refuse_over_malformed_settings(
        &malformed,
        "materialize: nothing here was changed",
        "what this project's integrations generate and surface cannot be read without them",
    )
}

/// [`malformed_settings`] for `project` as checked out under `root`.
fn malformed_settings_at(
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> Vec<crate::integration::Issue> {
    malformed_settings_at_in(&WorkspaceSession::new(root), root, project, manifest)
}

fn malformed_settings_at_in(
    session: &WorkspaceSession,
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> Vec<crate::integration::Issue> {
    let builtin = builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
    let detection_cache = build_detection_cache(&integrations, root, manifest.iter_entries());
    let ctx_base = IntegrationContextBase::new(
        session,
        project,
        &detection_cache,
        manifest.workweave.as_ref(),
    );
    malformed_settings(&integrations, manifest, &ctx_base)
}

/// Strip what the integrations `project`'s manifest disables authored under
/// `root`, returning the project files it changed for the caller's commit.
pub(crate) fn strip_disabled(root: &Path, project: &ProjectName) -> anyhow::Result<Vec<String>> {
    let manifest = Manifest::from_path(&project_dir(root, project).join(Manifest::FILE_NAME))?;
    let session = WorkspaceSession::new(root);
    let builtin = builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
    let detection_cache = build_detection_cache(&integrations, root, manifest.iter_entries());
    let ctx_base = IntegrationContextBase::new(
        &session,
        project,
        &detection_cache,
        manifest.workweave.as_ref(),
    );
    strip_disabled_integrations(root, &integrations, &manifest, &ctx_base)
}

/// Remove the weave-root links at names `project` no longer declares, naming
/// each as it goes.
///
/// Runs before the activation below rather than inside it: surfacing recreates
/// what the project DOES declare, and a removal that ran afterwards would be
/// deciding about a tree the same command had just rewritten. Announced per
/// link because an operator who reached this flag from `rwv doctor` should see
/// the same list act that they were shown, and one who did not still gets one.
fn remove_undeclared_links(root: &Path, project: &ProjectName) -> anyhow::Result<()> {
    let manifest_path = project_dir(root, project).join(Manifest::FILE_NAME);
    let manifest = Manifest::from_path(&manifest_path)?;
    let declared = owned_paths(root, project, &manifest);
    let links = undeclared_project_links(root, project, &manifest, &declared);
    if links.is_empty() {
        outln!("core: no weave-root links at undeclared names; nothing to remove");
        return Ok(());
    }
    for link in &links {
        outln!("{}", link.removed_from(project));
    }
    unsurface_undeclared(&links)
}

/// A restore point taken before what it holds was written over or went.
pub(crate) struct KeptBefore {
    name: String,
    project: String,
    what: Vec<String>,
}

impl KeptBefore {
    pub(crate) fn new(name: String, project: String, what: Vec<String>) -> Self {
        Self {
            name,
            project,
            what,
        }
    }

    pub(crate) fn say(&self) {
        eprintln!("{}", self.line());
    }

    pub(crate) fn line(&self) -> String {
        let line = crate::workspace::spelled_here(format!(
            "rwv restore-point restore {} {}",
            crate::workspace::quoted(Path::new(&self.project)),
            crate::path_spelling::shell_word(&self.name)
        ));
        format!(
            "what was changed there is kept as restore point {}: {}; to bring it back\n    {line}",
            self.name,
            self.what.join(", ")
        )
    }
}

/// `None` where nothing is to be kept.
pub(crate) fn keep_before_it_goes(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    (dir, project): (&Path, &str),
    kept: &[Kept],
) -> anyhow::Result<Option<KeptBefore>> {
    if kept.is_empty() {
        return Ok(None);
    }
    let generated: Option<Vec<String>> = kept
        .iter()
        .map(|kept| match kept {
            Kept::GeneratedFile(at) => at.path.as_text().map(str::to_owned),
            _ => None,
        })
        .collect();
    let point = match generated {
        Some(paths) => views.keep_generated(vcs, dir, &paths)?,
        None => views.keep_edits(vcs, dir)?,
    };
    Ok(point.map(|point| KeptBefore {
        name: point.backup().name.to_string(),
        project: project.to_owned(),
        what: crate::whose::said::kept(dir, kept),
    }))
}

/// Remove what a disabled integration authored: the state disablement implies
/// is absence, and this is the verb that makes an implied state real.
///
/// Each file removal is announced. Doctor's finding is the loss list an
/// operator reads before choosing this verb, but an operator who never ran
/// doctor still gets one — from the operation itself, as it acts.
///
/// A weave-root link is a separate object from the file it surfaces, owned by
/// rwv regardless of who authored that file, so [`strip_disabled_links`]
/// clears every link a disabled integration declares unconditionally — the
/// file-removal loop above stays scoped to `owned_paths_on_disk`, which
/// answers only for the file.
fn strip_disabled_integrations(
    root: &Path,
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> anyhow::Result<Vec<String>> {
    let found = disabled_integration_artifacts(integrations, manifest, ctx_base);
    let output_dir = ctx_base.output_dir();
    let mut stripped = Vec::new();
    let mut left = BTreeMap::new();
    if !found.is_empty() {
        let vcs = crate::vcs::project_vcs();
        let views = crate::views::Views::new();
        let committed =
            crate::manifest_commit::committed_manifest(vcs.as_ref(), &views, output_dir);
        let committed = committed.ok().flatten();
        let (session, project) = (ctx_base.session(), ctx_base.project());
        let went = turned_off::Went {
            vcs: vcs.as_ref(),
            session,
            project,
            committed: committed.as_ref(),
            manifest,
        };
        let leaving = turned_off::leaving(&went, integrations, &found)?;
        let label = crate::workspace::project_rel_path(project).to_string();
        let at = (output_dir, label.as_str());
        if let Some(kept) = keep_before_it_goes(vcs.as_ref(), &views, at, &leaving.kept)? {
            kept.say();
        }
        left = leaving.left;
    }

    for artifacts in &found {
        let Some(integration) = integrations
            .iter()
            .find(|i| i.name() == artifacts.integration)
        else {
            continue;
        };
        let name = &artifacts.integration;
        let is_part = |path: &&OwnedPath| matches!(path, OwnedPath::MarkedRegion(_));
        let stays = |path: &OwnedPath| left.contains_key(path.name());
        let (parts, whole): (Vec<&OwnedPath>, Vec<_>) = artifacts.paths.iter().partition(is_part);
        // An integration takes out all its parts or none.
        let parts_stay = parts.iter().any(|part| stays(part));
        let gone = parts.iter().copied().filter(|_| !parts_stay);
        let gone = gone.chain(whole.into_iter().filter(|path| !stays(path)));
        let gone: Vec<&OwnedPath> = gone.collect();
        // The integration's own cleanup shape, and ONLY for the class that
        // needs it: taking rwv's region out of a file the operator co-owns
        // needs the format knowledge that lives in the integration. Whole
        // files are removed below instead, because `deactivate` removes the
        // ones it declares without asking whether rwv wrote them.
        if !parts_stay && !parts.is_empty() {
            integration.deactivate(output_dir).with_context(|| {
                format!("{name}: stripping the content of a disabled integration")
            })?;
        }
        let mut did = Vec::new();
        for path in &gone {
            let file = output_dir.join(crate::path_spelling::native_relative(path.name()));
            if let OwnedPath::WholeFile(name) = path {
                if file.is_file() {
                    std::fs::remove_file(&file)
                        .with_context(|| format!("removing {}", file.display()))?;
                }
                forget_owned_digest(output_dir, name)?;
                prune_emptied_parent(output_dir, &file);
            }
            did.push(match file.is_file() {
                true => format!("took its part out of {}", path.name()),
                false => format!("removed {}", path.name()),
            });
        }
        turned_off::forget(output_dir, name, &gone)?;
        let names: Vec<String> = gone.iter().map(|path| path.name().to_owned()).collect();
        unsurface_names(root, &names)?;
        if !did.is_empty() {
            eprintln!("[stripped] {name}: disabled, {}", did.join(", "));
        }
        for (path, why) in artifacts
            .paths
            .iter()
            .filter_map(|path| left.get_key_value(path.name()))
        {
            eprintln!("[warning] {name}: disabled, but what stands in {path} stays, for {why}");
            crate::exit_status::something_stays();
        }
        stripped.extend(names);
    }
    strip_disabled_links(root, manifest, ctx_base)?;
    Ok(stripped)
}

/// Keep each per-weave file of `integrations` out of the project repo: ignored
/// there, and, where the repo tracks one, untracked in a commit of its own.
fn settle_per_weave(
    project_vcs: &dyn Vcs,
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> anyhow::Result<()> {
    let names = crate::integration_runner::per_weave_files(integrations, manifest, ctx_base);
    let dir = ctx_base.output_dir();
    if names.is_empty() || project_vcs.open(dir).is_err() {
        return Ok(());
    }
    for name in &names {
        crate::workweave_index::ensure_ignored_in_dir(dir, &format!("/{name}"))?;
    }
    let views = crate::views::Views::new();
    let held = views.tracked(project_vcs, dir).ok();
    let tracked: Vec<&str> = names
        .iter()
        .filter(|name| held.as_ref().is_some_and(|held| held.holds(name)))
        .map(String::as_str)
        .collect();
    if tracked.is_empty() {
        return Ok(());
    }
    views
        .stage(project_vcs, dir, crate::vcs::Staging::Untrack(&tracked))
        .context("failed to untrack the files this weave generates for itself")?;
    let message = format!(
        "untrack what each weave generates for itself\n\n{}",
        tracked
            .iter()
            .map(|path| format!("  - {path}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    match crate::repin::commit(
        project_vcs,
        &views,
        dir,
        &tracked,
        &message,
        None,
        &crate::repin::Naming::Unnamed,
    ) {
        Ok(committed) => {
            if committed {
                eprintln!(
                    "Committed {}: untracked, since each weave generates its own",
                    tracked.join(", ")
                );
            }
            Ok(())
        }
        Err(refused) => Err(match unstage(project_vcs, &views, dir, &tracked) {
            Ok(()) => refused.context("failed to commit the untracking"),
            Err(e) => refused.context(format!(
                "failed to commit the untracking, and putting {} back failed ({e:#})",
                tracked.join(", ")
            )),
        }),
    }
}

/// What rwv's own writes to a project repo came to: the files it committed,
/// and the files it wrote that also held edits of the operator's, left for
/// their commit.
#[derive(Debug, Default)]
pub(crate) struct RwvWrites {
    pub(crate) committed: Vec<String>,
    pub(crate) left: Vec<String>,
}

/// The tracked files of `project_dir` with uncommitted changes, `None`
/// where it is not a repository.
pub(crate) fn changed_tracked(
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
) -> anyhow::Result<Option<BTreeSet<String>>> {
    if views.handle(project_vcs, project_dir).is_err() {
        return Ok(None);
    }
    Ok(Some(
        views
            .checkout(project_vcs, project_dir)
            .map(|view| view.tracked_paths())
            .context("failed to read project repo status")?
            .into_iter()
            .collect(),
    ))
}

/// Commit `written`, the project files rwv just wrote, with `message`: each
/// one that changed and held no uncommitted change of its own before
/// (`dirty_before`), so the commit carries rwv's writes and nothing the
/// operator wrote. A written file that did hold one is left uncommitted.
pub(crate) fn commit_rwv_writes(
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    written: &[String],
    dirty_before: &BTreeSet<String>,
    message: &str,
) -> anyhow::Result<RwvWrites> {
    views.wrote_files(project_dir);
    let Some(changed) = changed_tracked(project_vcs, views, project_dir)? else {
        return Ok(RwvWrites::default());
    };
    let (carried, left): (Vec<&str>, Vec<&str>) = written
        .iter()
        .filter(|path| changed.contains(*path))
        .map(String::as_str)
        .partition(|path| !dirty_before.contains(*path));
    let left: Vec<String> = left.into_iter().map(str::to_owned).collect();
    if carried.is_empty() {
        return Ok(RwvWrites {
            committed: Vec::new(),
            left,
        });
    }
    views
        .stage(project_vcs, project_dir, crate::vcs::Staging::Add(&carried))
        .context("failed to record rwv's writes for their commit")?;
    let message = format!(
        "{message}\n\n{}",
        carried
            .iter()
            .map(|path| format!("  - {path}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    let committed = crate::repin::commit(
        project_vcs,
        views,
        project_dir,
        &carried,
        &message,
        None,
        &crate::repin::Naming::Unnamed,
    );
    match committed {
        Ok(true) => {
            eprintln!("Committed {}", carried.join(", "));
            Ok(RwvWrites {
                committed: carried.into_iter().map(str::to_owned).collect(),
                left,
            })
        }
        Ok(false) => Ok(RwvWrites {
            committed: Vec::new(),
            left,
        }),
        Err(refused) => Err(match unstage(project_vcs, views, project_dir, &carried) {
            Ok(()) => refused.context("failed to commit rwv's writes"),
            Err(e) => refused.context(format!(
                "failed to commit rwv's writes, and taking {} back out failed ({e:#})",
                carried.join(", ")
            )),
        }),
    }
}

fn unstage(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    paths: &[&str],
) -> Result<(), crate::vcs::VcsError> {
    views.stage(vcs, dir, crate::vcs::Staging::Unstage(paths))
}

/// Unsurface every weave-root link a disabled integration declares, whether
/// or not [`Integration::owned_paths_on_disk`] still evidences its authorship
/// of what the link points at.
///
/// The predicate the file-removal loop above applies — content on disk still
/// matches what rwv would author — exists to protect an operator's edit from
/// being deleted; a link carries no content of its own to protect, and taking
/// it down destroys nothing the operator wrote. So this reuses
/// [`disabled_integration_declarations`] — the same full
/// `generated_files() ∪ managed_files()` union [`undeclared_project_links`]
/// holds out of the general scan — rather than the authorship-filtered
/// subset above: a name a disabled integration ever declared is a name its
/// link may still be stranded at. [`unsurface_names`] is a no-op for a name
/// with no matching symlink, so re-offering names the loop above already
/// cleared costs nothing.
///
/// Silent: an operator reading this output must never see the path of a file
/// they authored, and for a `SurfacedSource::WrittenAtSource` declaration the
/// link's own name and the file's are the same string.
fn strip_disabled_links(
    root: &Path,
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> anyhow::Result<()> {
    let names: Vec<String> = disabled_integration_declarations(root, ctx_base.project(), manifest)
        .into_iter()
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    unsurface_names(root, &names)
}

/// Remove the directory a removed file lived in, if that removal emptied it and
/// it is not the project directory itself.
///
/// Best effort by construction: `remove_dir` refuses a non-empty directory, and
/// a non-empty one is the case to leave alone — anything else parked there is
/// the operator's.
fn prune_emptied_parent(output_dir: &Path, removed: &Path) {
    if let Some(parent) = removed.parent() {
        if parent != output_dir {
            let _ = std::fs::remove_dir(parent);
        }
    }
}

/// Drop attestations for files no enabled integration produces.
///
/// An attestation is a claim that rwv generated a file from recorded inputs.
/// When nothing enabled here declares that file any more — the last member of
/// its ecosystem left, or its integration was just stripped — rwv produces it
/// no longer, and a claim about a derivation it will never redo is a standing
/// finding no verb could ever clear. The file itself is not touched: whether an
/// orphaned generated file should survive its producer is a different question
/// from whether rwv still vouches for it.
fn forget_unproduced_attestations(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> anyhow::Result<()> {
    let output_dir = ctx_base.output_dir();
    let attested = attested_owned_files(output_dir)?;
    if attested.is_empty() {
        return Ok(());
    }
    let default_config = IntegrationConfig::default();
    // Fully-owned declaration, not [`SurfacedSource`]: an attestation follows
    // whether rwv vouches for the bytes, and both a lock a hook writes and a
    // CSV `activate()` writes are vouched for while differing on where the
    // write lands.
    let declared_fully_owned: BTreeSet<String> =
        enabled_integrations(integrations, manifest, &default_config)
            .flat_map(|(integration, config)| {
                let ctx = ctx_base.build_context(config, manifest);
                integration.generated_files(&ctx)
            })
            .map(|f| f.into_parts().0)
            .collect();

    for name in attested
        .iter()
        .filter(|name| !declared_fully_owned.contains(*name))
    {
        forget_owned_digest(output_dir, name)?;
        eprintln!(
            "[forgot] core: nothing enabled here generates {name}; rwv no longer \
             vouches for it"
        );
    }
    Ok(())
}

/// Options for [`activate_with_options`] and the other activations a verb
/// drives.
#[derive(Debug, Clone, Copy, Default)]
pub struct ActivateOptions {
    /// When true, skip materialization: the integration install hooks
    /// (install commands like `npm install`) and the host-dependent settings
    /// fitted alongside them. Every verb that runs hooks takes it as
    /// `--no-materialize`.
    pub no_materialize: bool,
    /// The verb runs no install hooks on any run, so none is reported as
    /// skipped.
    pub hooks_never_run: bool,
}

/// Why an activation runs no install hooks, and whether the run says so.
#[derive(Debug, Clone)]
enum HookSkip {
    Reported(SkipReason),
    Unreported,
}

impl ActivateOptions {
    fn skip_reason(self) -> Option<HookSkip> {
        if self.hooks_never_run {
            Some(HookSkip::Unreported)
        } else {
            self.no_materialize
                .then_some(HookSkip::Reported(SkipReason::NoMaterialize))
        }
    }
}

/// Run activate with options. Public so the CLI can pass `--no-materialize`.
///
/// Moves no checkout: a member the project shares with the project the root
/// presents that holds edits, or is not aligned for the project, refuses the
/// activation, because the project's install hooks would build against it.
pub fn activate_with_options(
    views: &crate::views::Views,
    project: &ProjectName,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
) -> anyhow::Result<Vec<SkippedEffect>> {
    let primary = require_primary(ctx)?;
    crate::shared_members::refuse_for_activation(views, ctx.primary_path(), project)?;
    present(project, ctx, primary, opts)
}

/// Activate `project` when no project is active; otherwise say so in one line
/// naming `rwv activate <project>`, and return that skip as a record.
pub fn activate_unless_active(
    views: &crate::views::Views,
    project: &ProjectName,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
    output: crate::parallel::OutputMode,
    verb: &str,
) -> anyhow::Result<Vec<SkippedEffect>> {
    let active = match ctx.primary_identity() {
        Some(primary) => primary
            .pointer()
            .selection()?
            .filter(|active| project_dir(ctx.primary_path(), active).is_dir())
            .cloned(),
        None => None,
    };
    let Some(active) = active else {
        return activate_with_options(views, project, ctx, opts);
    };
    let skip = SkippedEffect::activation_while_active(&active, project);
    if output.is_json() {
        eprintln!("{}", skip.line_for(verb));
    } else {
        outln!("{}", skip.line_for(verb));
    }
    Ok(vec![skip])
}

/// Activate `project` after aligning its members as `rwv update` does, the
/// members it shares with the project the root presents included. The ones
/// holding edits refuse before anything moves, and one the alignment leaves
/// unaligned refuses the activation after.
pub fn activate_aligning(
    views: &crate::views::Views,
    project: &ProjectName,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
) -> anyhow::Result<Vec<SkippedEffect>> {
    let primary = require_primary(ctx)?;
    let root = ctx.primary_path();
    crate::shared_members::refuse_edits(views, root, project)?;
    crate::update::align_for_activation(
        views,
        &WorkspaceContext::resolve_for_project(root, project)?,
        opts,
    )?;
    crate::shared_members::refuse_for_activation(views, root, project)?;
    present(project, ctx, primary, opts)
}

/// The witness lookup is the workweave guard. Activate has no meaning inside
/// a workweave — the project is fixed at creation time (`rwv workweave
/// create <name>`), so there is no switch to make, and silently
/// retargeting primary from inside one (the status quo before this fix)
/// mutated primary's `.rwv-active` and weave-root symlinks as a side effect
/// of a command run from an unrelated workweave. A workweave has no witness,
/// so the two questions are one lookup.
fn require_primary(ctx: &WorkspaceContext) -> anyhow::Result<&crate::workspace::PrimaryIdentity> {
    match ctx.primary_identity() {
        Some(identity) => Ok(identity),
        None => crate::refuse!(
            RefusalKind::WrongCheckoutKind,
            "rwv activate has no effect in a workweave (project is fixed at creation). \
             cd to primary ({}) and rerun.",
            ctx.primary_path().display()
        ),
    }
}

fn present(
    project: &ProjectName,
    ctx: &WorkspaceContext,
    primary: &crate::workspace::PrimaryIdentity,
    opts: ActivateOptions,
) -> anyhow::Result<Vec<SkippedEffect>> {
    if let Some(presenting) = Presenting::next_at(ctx.primary_path(), project)? {
        let not_run = opts.no_materialize || opts.hooks_never_run;
        let not_run = not_run.then_some(SkipReason::NoMaterialize);
        return presenting.select(not_run, !opts.hooks_never_run);
    }
    let rebuilt = rebuild_unreadable_ledger(ctx.primary_path(), project)?;
    let skipped = activate_at(
        ctx.primary_path(),
        project,
        opts.skip_reason(),
        ActivationMode::Context,
    )?;
    rebuilt.report_recorded()?;

    // Project SELECTION, after activation rather than inside it. An activate
    // hook that errored bails above, so a partially-activated workspace
    // still does not record success.
    primary.select_project(project)?;
    Ok(skipped)
}

/// Shared activation logic.
///
/// `mode`: which class of verb is driving activation (see [`ActivationMode`]).
/// In `Intent` mode the integrations' `activate()` is called (regenerate and
/// commit). In `Context` mode the integrations' `verify()` is called instead
/// (surface + verify, never author).
fn activate_at(
    root: &Path,
    project: &ProjectName,
    skip: Option<HookSkip>,
    mode: ActivationMode,
) -> anyhow::Result<Vec<SkippedEffect>> {
    let activated = activate_in_phases(root, project, skip, mode);
    activated
        .map(|activated| activated.skipped)
        .map_err(ActivationFailure::into_error)
}

/// What an activation did beside writing the integrations' files.
#[derive(Debug, Default)]
pub(crate) struct Activated {
    pub(crate) skipped: Vec<SkippedEffect>,
    /// The files a tool wrote in this run where they stood as committed or as
    /// rwv last wrote them.
    pub(crate) made: BTreeSet<String>,
}

/// How far an activation got before it failed, which is what decides whether
/// its caller can still undo it.
#[derive(Debug)]
pub(crate) enum ActivationFailure {
    /// Failed before any install hook ran, in the content step or in
    /// surfacing. Surfacing is all-or-nothing, so what is left to undo is
    /// whatever the content step wrote into the project directory.
    BeforeHooks(anyhow::Error),
    /// Failed at the install hooks, after the content and surfacing had
    /// landed. What a hook does to the disk — an installed dependency tree, a
    /// rewritten lock — has no inverse.
    AtHooks(anyhow::Error),
}

impl ActivationFailure {
    pub(crate) fn into_error(self) -> anyhow::Error {
        match self {
            ActivationFailure::BeforeHooks(e) | ActivationFailure::AtHooks(e) => e,
        }
    }
}

/// Intent-mode activation for the checkout `ctx` resolved —
/// [`activate_workweave_intent`] inside a workweave, [`activate_intent`] at
/// primary — reporting how far it got when it fails.
pub(crate) fn activate_intent_for(
    project: &ProjectName,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
) -> Result<Activated, ActivationFailure> {
    match &ctx.checkout {
        Checkout::Workweave { dir, .. } => workweave_intent(project, dir.as_path()),
        Checkout::Primary { .. } => activate_in_phases(
            ctx.primary_path(),
            project,
            opts.skip_reason(),
            ActivationMode::Intent,
        ),
    }
}

/// The phases of an activation, returning the side effects it skipped. Each is
/// reported on stderr as it is decided, so a caller that only needs the verb
/// to say so can drop the list; one with a `--json` envelope records it.
fn activate_in_phases(
    root: &Path,
    project: &ProjectName,
    skip: Option<HookSkip>,
    mode: ActivationMode,
) -> Result<Activated, ActivationFailure> {
    let manifest_path = project_dir(root, project).join(Manifest::FILE_NAME);
    let manifest = Manifest::from_path(&manifest_path).map_err(ActivationFailure::BeforeHooks)?;

    let session = WorkspaceSession::new(root);

    let builtin = builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();

    let detection_cache = build_detection_cache(&integrations, root, manifest.iter_entries());
    let ctx_base = IntegrationContextBase::new(
        &session,
        project,
        &detection_cache,
        manifest.workweave.as_ref(),
    );
    let project_vcs = crate::vcs::project_vcs();
    let files = || {
        let vcs = project_vcs.as_ref();
        ProjectFiles::new(vcs, &session, project, &manifest, &manifest)
    };
    let own_window = skip.is_none().then(|| notes::Window::open(files()));
    let own_window = own_window
        .transpose()
        .map_err(ActivationFailure::BeforeHooks)?;

    let Some(noticed) = author_and_surface(
        project_vcs.as_ref(),
        root,
        project,
        &manifest,
        &integrations,
        &ctx_base,
        skip.is_none(),
        mode,
    )
    .map_err(ActivationFailure::BeforeHooks)?
    else {
        let skipped = SkippedEffect::not_presented(project).to_vec();
        skipped.iter().for_each(SkippedEffect::report);
        return Ok(Activated {
            skipped,
            ..Activated::default()
        });
    };
    let hooks = run_hooks(
        project_vcs.as_ref(),
        &integrations,
        &manifest,
        &ctx_base,
        skip,
        mode,
        &noticed,
        own_window,
    );
    match mode {
        ActivationMode::Context | ActivationMode::Materialize(_) => {
            warn_integration_findings(&integrations, &manifest, &ctx_base);
        }
        ActivationMode::Intent => {}
    }
    hooks.map_err(ActivationFailure::AtHooks)
}

/// Print every enabled integration's check and verify findings as warnings,
/// whatever their severity: a verb that authors nothing reports what it left
/// for `rwv doctor --fix` and goes on.
///
/// After the hooks, because they are what write a generated lock: ahead of
/// them this reports missing the lock they are about to write.
fn warn_integration_findings(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) {
    let (root, project) = (ctx_base.workspace_root(), ctx_base.project());
    let findings = run_checks(integrations, manifest, ctx_base)
        .into_iter()
        .chain(run_verifications(integrations, manifest, ctx_base));
    for issue in told_from_a_persons(findings.collect(), root, project, manifest) {
        eprintln!("{}", issue.line());
    }
}

/// [`warn_integration_findings`] for the project of a workspace just made.
pub(crate) fn warn_of_findings(root: &Path, project: &ProjectName, manifest: &Manifest) {
    let session = WorkspaceSession::new(root);
    let builtin = builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
    let detection_cache = build_detection_cache(&integrations, root, manifest.iter_entries());
    let ctx_base = IntegrationContextBase::new(
        &session,
        project,
        &detection_cache,
        manifest.workweave.as_ref(),
    );
    warn_integration_findings(&integrations, manifest, &ctx_base);
}

/// The integration content step for `mode`, then the weave root's surfacing,
/// returning what surfacing reported. `None` when the root presents a different
/// project, which leaves it, and the hooks that act through it, untouched.
#[allow(clippy::too_many_arguments)]
fn author_and_surface(
    project_vcs: &dyn Vcs,
    root: &Path,
    project_name: &ProjectName,
    manifest: &Manifest,
    integrations: &[&dyn Integration],
    ctx_base: &IntegrationContextBase,
    materializing: bool,
    mode: ActivationMode,
) -> anyhow::Result<Option<Vec<String>>> {
    match mode {
        ActivationMode::Intent => {
            author(integrations, manifest, ctx_base)?;
            settle_per_weave(project_vcs, integrations, manifest, ctx_base)?;
        }
        ActivationMode::Context => {
            // Ahead of the verify pass, so it does not report as drift what
            // this materialization is about to settle.
            if materializing {
                fit_to_host(integrations, manifest, ctx_base)?;
            }
            settle_per_weave(project_vcs, integrations, manifest, ctx_base)?;
        }
        ActivationMode::Materialize(_) => {
            let views = &crate::views::Views::new();
            let dirty_before =
                changed_tracked(project_vcs, views, ctx_base.output_dir())?.unwrap_or_default();
            let stripped = strip_disabled_integrations(root, integrations, manifest, ctx_base)?;
            commit_rwv_writes(
                project_vcs,
                views,
                ctx_base.output_dir(),
                &stripped,
                &dirty_before,
                "materialize: strip what disabled integrations authored",
            )?;
            forget_unproduced_attestations(integrations, manifest, ctx_base)?;
            fit_to_host(integrations, manifest, ctx_base)?;
            settle_per_weave(project_vcs, integrations, manifest, ctx_base)?;
        }
    }

    // Everything below acts on the weave ROOT. Which project the root
    // presents is `presented_project` — the single tier of the resolution
    // chain, answering from `.rwv-workweave` in a workweave root and from
    // `.rwv-active` at primary. Reading the pointer directly here would be
    // wrong in a workweave, whose root carries no pointer: every intent verb
    // (`member add`, `member remove`, `update --remote`) and `doctor --fix` run inside one would
    // take the early return below and silently skip surfacing.
    //
    // Intent mode regenerates a project's content without choosing it, so it
    // touches the root only when the target is already the project the root
    // presents — whose owned-file union the regeneration it just ran may have
    // changed.
    if matches!(mode, ActivationMode::Intent) {
        let observed = observe_root(root);
        if observed
            .as_ref()
            .and_then(RootObservation::presented_project)
            != Some(project_name)
        {
            return Ok(None);
        }
    }

    // Surface the owner-scoped symlink set: compute the
    //    `generated_files() ∪ managed_files()` union, remove stale
    //    owner-scoped symlinks, and (re)create the symlinks at `root`
    //    pointing into `projects/<project>/`. It is the surfacing path that
    //    workweave-create also runs, and is re-runnable on its own — it
    //    does NOT write `.rwv-active` (project SELECTION) and does NOT
    //    author integration content.
    //    Context mode IS the selection verb, so it may move the root's shared
    //    names; intent and materialize modes reached this line only because the
    //    root already presents `project_name`, which is the same permission by
    //    the other route.
    let surfacing_mode = match mode {
        ActivationMode::Context => SurfacingMode::Select,
        ActivationMode::Intent | ActivationMode::Materialize(_) => SurfacingMode::Repair,
    };
    let notices = surface_with_notices(project_vcs, root, project_name, manifest, surfacing_mode)?;
    for notice in &notices {
        eprintln!("[warning] core: surfacing: {notice}");
    }
    Ok(Some(notices))
}

/// Bring host-dependent content to this host's answer. A failure fails the
/// verb ahead of the hooks, as a failed hook fails it after them.
fn fit_to_host(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> anyhow::Result<()> {
    let vcs = crate::vcs::project_vcs();
    let (session, project) = (ctx_base.session(), ctx_base.project());
    let files = || ProjectFiles::new(vcs.as_ref(), session, project, manifest, manifest);
    let root = ctx_base.workspace_root();
    let changed = regions::changed_unplanned(vcs.as_ref(), &files(), root)?;
    let left = changed.left.into_iter().map(|left| left.at);
    let left = left.chain(changed.handed_over).collect();
    let window = notes::Window::open(files())?;
    let files = files();
    let beside = beside(&files, left, &|integration, ctx| {
        integration.fit_to_host(ctx).map(|()| Vec::new())
    });
    let issues = run_host_fits(integrations, manifest, ctx_base, &beside);
    window.close()?;
    for issue in &issues {
        eprintln!("[error] {}: {}", issue.source, issue.message);
    }
    if !issues.is_empty() {
        return Err(crate::untokened!(
            Tally,
            "{} integration(s) could not bring host-dependent settings to this host; \
             the install hooks were not run",
            issues.len()
        ));
    }
    Ok(())
}

/// Run integration activate hooks (install commands). They operate on the
/// now-in-place symlinks at the workspace root (e.g., `npm install` reads the
/// symlinked package.json). Suppressed by `--no-materialize` for fast
/// context-switches; the user can run install commands directly when they need
/// them.
#[allow(clippy::too_many_arguments)]
fn run_hooks(
    project_vcs: &dyn Vcs,
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
    skip: Option<HookSkip>,
    mode: ActivationMode,
    noticed: &[String],
    own_window: Option<notes::Window<'_>>,
) -> anyhow::Result<Activated> {
    let (mut skipped, mut made) = (Vec::new(), BTreeSet::new());
    let permit = match skip {
        None => Some(permit_hooks(project_vcs, integrations, manifest, ctx_base)?),
        Some(_) => None,
    };
    if let Some((permit, before)) = permit {
        let window = crate::owned_state::HookWindow::open(
            ctx_base.output_dir(),
            ctx_base.project(),
            ctx_base.workspace_root(),
        )?;
        let (session, project) = (ctx_base.session(), ctx_base.project());
        let files = || ProjectFiles::new(project_vcs, session, project, manifest, manifest);
        let label = crate::workspace::project_rel_path(project).to_string();
        let at = (ctx_base.output_dir(), label.as_str());
        let views = crate::views::Views::new();
        let kept = keep_before_it_goes(project_vcs, &views, at, &before.kept)?;
        let in_project = |path: &String| ctx_base.output_dir().join(native_relative(path));
        let changed = before.changed.clone();
        let texts = || -> Vec<_> {
            changed
                .iter()
                .map(|path| std::fs::read(in_project(path)).ok())
                .collect()
        };
        let stood = texts();
        let (mut own_window, mut held) = (own_window, before.changed);
        let mut made_anew = Vec::new();
        if let ActivationMode::Materialize(Some(_)) = mode {
            for (path, integration) in files().by_tools() {
                let at = in_project(&path);
                if !at.is_file() || !permit.runs(integration) || !files().installs(integration) {
                    continue;
                }
                let text = std::fs::read(&at).with_context(|| format!("reading {path}"))?;
                std::fs::remove_file(&at).with_context(|| format!("removing {path}"))?;
                if let Some(window) = own_window.as_mut() {
                    window.starts_anew(&path);
                }
                made_anew.push((held.remove(&path), path, text));
            }
        }
        let hooks = run_activate_hooks(permit, integrations, manifest, ctx_base);
        for (is_held, path, text) in made_anew {
            // The tool failed or is missing.
            if !in_project(&path).exists() {
                std::fs::write(in_project(&path), text)
                    .with_context(|| format!("putting {path} back"))?;
                held.extend(is_held.then_some(path));
            }
        }
        if let Some(own_window) = own_window {
            own_window.close_beside(&held)?;
        }
        for (path, integration) in files().by_tools() {
            if hooks.ran.contains(integration) {
                made.insert(path);
            }
        }
        if texts() != stood {
            kept.iter().for_each(KeptBefore::say);
        }
        hooks.skipped.iter().for_each(SkippedEffect::report);
        skipped.extend(hooks.skipped);
        let outcome = match mode {
            ActivationMode::Materialize(_) => {
                report_and_check_activate_hook_issues(&hooks.issues).map(|()| Vec::new())
            }
            ActivationMode::Intent | ActivationMode::Context => {
                Ok(converge_over_failed_hooks(&hooks.issues))
            }
        };
        window.close()?;
        skipped.extend(outcome?);
        let rerecorded = project_vcs
            .open(ctx_base.output_dir())
            .and_then(|checkout| checkout.stage(crate::vcs::Staging::Unchanged));
        if let Err(e) = rerecorded {
            eprintln!(
                "[warning] core: {}: files the install hooks rewrote without changing may \
                 read as edited: {e:#}",
                ctx_base.output_dir().display()
            );
        }
        // A tool the hooks ran may have written past its link — a first
        // generation by a renaming writer replaces the link that dangled.
        let after_hooks = match mode {
            ActivationMode::Intent | ActivationMode::Materialize(_) => surface_with_notices(
                project_vcs,
                ctx_base.workspace_root(),
                ctx_base.project(),
                manifest,
                SurfacingMode::Repair,
            )?,
            ActivationMode::Context => {
                root_write_notices(ctx_base.workspace_root(), ctx_base.project(), manifest)
            }
        };
        for notice in after_hooks
            .iter()
            .filter(|notice| !noticed.contains(notice))
        {
            eprintln!("[warning] core: surfacing: {notice}");
        }
    }
    let hooks_had_work =
        || crate::integration_runner::any_hook_has_work(integrations, manifest, ctx_base);
    if let Some(HookSkip::Reported(reason)) = skip.filter(|_| hooks_had_work()) {
        let hooks = SkippedEffect::install_hooks(reason);
        hooks.report();
        skipped.push(hooks);
    }

    Ok(Activated { skipped, made })
}

/// Proof that the install hooks may run: it was asked whose each lock file is
/// that their tools go on from, and every integration's settings deserialize.
/// `permit_hooks` is the only mint and [`run_activate_hooks`] consumes one, so
/// the hooks run only behind both answers.
#[derive(Debug)]
pub struct HooksPermit {
    not_run: BTreeSet<String>,
}

impl HooksPermit {
    /// Mint unconditionally, for the runner's in-crate fixtures. `#[cfg(test)]`:
    /// absent from the library the binary and the integration tests link.
    #[cfg(test)]
    pub(crate) fn granted() -> Self {
        let not_run = BTreeSet::new();
        Self { not_run }
    }

    pub(crate) fn runs(&self, integration: &str) -> bool {
        !self.not_run.contains(integration)
    }
}

/// The install hooks' gate: an integration whose lock file can't be kept, or
/// nobody can say of whose it is, is left out and named, and malformed settings
/// refuse.
fn permit_hooks(
    project_vcs: &dyn Vcs,
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> anyhow::Result<(HooksPermit, BeforeTools)> {
    refuse_hooks_over_malformed_settings(integrations, manifest, ctx_base)?;
    refuse_hooks_over_rivals(ctx_base.workspace_root(), integrations, manifest)?;
    let (session, project) = (ctx_base.session(), ctx_base.project());
    let files = ProjectFiles::new(project_vcs, session, project, manifest, manifest);
    let before = before_tools(project_vcs, &files, ctx_base.workspace_root())?;
    for (integration, why) in &before.not_run {
        eprintln!("[warning] {integration}: its tool was not run, for {why}");
        crate::exit_status::something_stays();
    }
    let not_run = before.not_run.keys().cloned().collect();
    Ok((HooksPermit { not_run }, before))
}

/// Refuse the install hooks while an `[integrations.<name>]` block does not
/// deserialize into the settings type its integration declares.
///
/// A hook that reads its own settings has nothing to act on, and reading them
/// raw it bails — which the runner captures as `IssueKind::IntegrationFailed`,
/// whose advised repair is a regeneration that would have to read the same
/// block it just failed to read. Refusing here is what keeps the cause attached
/// to its remedy: only an edit to `rwv.toml` makes the block readable.
///
/// Placed at the hooks rather than in an [`ActivationMode`] arm: `Intent` gates
/// on `activate()`'s own findings and `Context` reports check and verify
/// findings without gating on either, so a guard written per mode is a guard
/// each new mode must remember. This is the one line every mode reaches the
/// hooks through.
///
/// The population is what `check()` reports. An integration whose `check()`
/// does not deserialize its settings contributes nothing here, and its hook
/// keeps only whatever guard it wrote for itself.
fn refuse_hooks_over_malformed_settings(
    integrations: &[&dyn Integration],
    manifest: &Manifest,
    ctx_base: &IntegrationContextBase,
) -> anyhow::Result<()> {
    refuse_over_malformed_settings(
        &malformed_settings(integrations, manifest, ctx_base),
        "activate: the install hooks were not run",
        "a hook that reads its own has nothing to act on",
    )
}

/// Refuse the install hooks while `rwv.toml` enables two rival integrations:
/// each hook would install the members with its own tool over the other's.
fn refuse_hooks_over_rivals(
    workspace: &Path,
    integrations: &[&dyn Integration],
    manifest: &Manifest,
) -> anyhow::Result<()> {
    let rivals = crate::integration_runner::enabled_rival_issues(workspace, integrations, manifest);
    let Some(first) = rivals.first() else {
        return Ok(());
    };
    crate::refuse!(
        RefusalKind::RivalIntegrationsEnabled,
        "activate: the install hooks were not run. {}",
        first.message
    );
}

/// Refuse, before anything is written, a `manifest` by which no install hook
/// could run: with settings that don't read, or two rivals on.
pub(crate) fn refuse_what_no_tool_reads(
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> anyhow::Result<()> {
    refuse_over_malformed_settings(
        &malformed_settings_at(root, project, manifest),
        "nothing was changed",
        "what the integrations write can't be told without them",
    )?;
    let builtin = builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
    let rivals = crate::integration_runner::enabled_rival_issues(root, &integrations, manifest);
    let Some(first) = rivals.first() else {
        return Ok(());
    };
    crate::refuse!(
        RefusalKind::RivalIntegrationsEnabled,
        "nothing was changed. {}",
        first.message
    );
}

fn refuse_over_malformed_settings(
    malformed: &[crate::integration::Issue],
    refused: &str,
    because: &str,
) -> anyhow::Result<()> {
    if malformed.is_empty() {
        return Ok(());
    }
    let listed = malformed
        .iter()
        .map(|issue| format!("\n  {}: {}", issue.source, issue.message))
        .collect::<String>();
    Err(crate::untokened!(
        Tally,
        "{refused}. {} `[integrations.<name>]` block(s) in rwv.toml yielded no \
         settings, and {because}:{listed}\n\
         Write each key each line names with `rwv integration set <name> <key> <value>`, or \
         remove it with `rwv integration set <name> <key> --unset`, then re-run.",
        malformed.len()
    ))
}

/// Report integration activate-hook issues to stderr and bail if any are
/// `Severity::Error`.
///
/// Treats activate-hook errors like generated-config errors: a single hook
/// failure (e.g., `npm install` errored out) means the workspace is not
/// fully ready to use, and `.rwv-active` should not record success.
/// Warnings stay warnings.
pub(crate) fn report_and_check_activate_hook_issues(
    issues: &[crate::integration::Issue],
) -> anyhow::Result<()> {
    let mut error_count = 0usize;
    for issue in issues {
        if issue.severity == Severity::Error {
            error_count += 1;
        }
        eprintln!("{}", issue.line());
    }
    if error_count == 0 {
        return Ok(());
    }
    let tally = crate::untokened!(
        Tally,
        "activate: {error_count} integration activate-hook error(s); \
         workspace may be partially activated — \
         run `rwv doctor --fix` to repair symlinks and re-run install hooks"
    );
    let refused_on: std::collections::HashSet<RefusalKind> = issues
        .iter()
        .filter(|issue| issue.severity == Severity::Error)
        .filter_map(|issue| issue.message.refusal())
        .collect();
    let mut kinds = refused_on.into_iter();
    match (kinds.next(), kinds.next()) {
        (Some(kind), None) => Err(crate::refusal::refusing(kind, tally)),
        _ => Err(tally),
    }
}

/// Report the hooks' findings for a verb whose job is not running hooks: a
/// failed hook is reported as a skipped effect and the verb goes on, since the
/// change it made is already committed.
fn converge_over_failed_hooks(issues: &[crate::integration::Issue]) -> Vec<SkippedEffect> {
    let mut failed = Vec::new();
    for issue in issues {
        match issue.severity {
            Severity::Warning => eprintln!("[warning] {}: {}", issue.source, issue.message),
            Severity::Error => {
                let skip =
                    SkippedEffect::hook_failed(issue.source.name(), issue.message.to_string());
                skip.report();
                failed.push(skip);
            }
        }
    }
    failed
}

/// Remove activation symlinks at the workspace root (recursively), restricted
/// to **owner-scoped** entries.
///
/// `owned_files` is the union of `generated_files()` and `managed_files()`
/// across all currently-enabled integrations (typically the project being
/// activated). A root symlink is unlinked iff:
///
/// 1. Its root-relative path is in `owned_files`, AND
/// 2. [`RootLinks::is_rwvs`] says it is rwv's.
///
/// A directory a removal empties is pruned; one that was already empty is not
/// the sweep's to judge, since git tracks no empty directory and an operator's
/// scratch directory looks exactly like one.
///
/// Each removal is appended to `removed` as it happens, so a caller holds the
/// record of a sweep that failed partway.
fn remove_activation_symlinks(
    links: &RootLinks,
    owned_files: &BTreeSet<String>,
    removed: &mut Vec<RemovedLink>,
) -> anyhow::Result<()> {
    let skip = sweep_descent_skip(links.root);
    remove_activation_symlinks_in(links.root, links, owned_files, &skip, removed)
}

/// Whose the links at the weave root are, while it surfaces `project`.
struct RootLinks<'a> {
    root: &'a Path,
    sites: SurfacingSites,
    project: Option<&'a str>,
}

impl<'a> RootLinks<'a> {
    fn of(root: &'a Path, project: Option<&'a ProjectName>) -> Self {
        Self {
            root,
            sites: SurfacingSites::of(root),
            project: project.map(ProjectName::as_str),
        }
    }

    /// Whether a link of rwv's stands at `name`.
    fn has(&self, name: &str) -> bool {
        let target = std::fs::read_link(surfaced_link(self.root, name));
        target.is_ok_and(|target| self.is_rwvs(name, &target))
    }

    /// Whether the link `name`, reading `target`, is rwv's to replace or take
    /// away: it leads where rwv would link, or rwv's record of the project it
    /// leads into has it, or that project is gone and it leads nowhere. Any
    /// other is a person's, whatever it looks like.
    fn is_rwvs(&self, name: &str, target: &Path) -> bool {
        let rel = crate::path_spelling::native_relative(name);
        let Some(owner) = surfacing_owner_dir(&self.sites, &rel, target) else {
            return false;
        };
        let dir = self.root.join(PROJECTS_DIR).join(&owner);
        self.project == Some(owner.as_str())
            || !dir.exists()
            || crate::owned_state::surfaced_links(&dir).is_ok_and(|links| links.contains(name))
    }
}

/// [`RootLinks`] at `root` for the project it presents, given to `f`.
fn with_presented_links<T>(root: &Path, f: impl FnOnce(&RootLinks) -> T) -> T {
    let observed = observe_root(root);
    let presented = observed.as_ref();
    let presented = presented.and_then(RootObservation::presented_project);
    f(&RootLinks::of(root, presented))
}

/// A weave-root link a sweep unlinked, and the target it read.
struct RemovedLink {
    link: std::path::PathBuf,
    target: std::path::PathBuf,
}

/// The weave-root directories a symlink sweep must not descend into: every
/// registry segment a project manifest under `root` names, plus the built-ins,
/// every member checkout a manifest names wherever it sits, and `projects/`
/// itself. Computed once at each sweep's entry point —
/// recursing into a candidate skip name would re-read every project manifest
/// per directory entry.
///
/// Held as paths under `root`, not as names: those segments mean a registry
/// or the project tree only at the top level, and a directory deeper down that
/// shares the name is ordinary content.
fn sweep_descent_skip(root: &Path) -> BTreeSet<std::path::PathBuf> {
    let placements = manifest_placements(root);
    let mut skip: BTreeSet<std::path::PathBuf> = placements
        .segments
        .iter()
        .map(|segment| root.join(segment))
        .chain(
            placements
                .members
                .iter()
                .map(|member| root.join(member.as_path())),
        )
        .collect();
    skip.insert(root.join(PROJECTS_DIR));
    skip
}

fn sweep_skips(dir: &Path, skip: &BTreeSet<std::path::PathBuf>) -> bool {
    skip.contains(dir)
        || dir
            .file_name()
            .is_some_and(|name| name == crate::git::GIT_DIR_ENTRY_NAME)
}

/// Which of `names` the weave root currently surfaces out of a project, in
/// `names` order. Read-only.
///
/// Owner-scoped by the same predicate the removal path uses, so a root entry
/// that is a real file, a dangling name, or a link pointing somewhere else is
/// not counted as surfacing.
pub fn surfaced_names(root: &Path, names: &[String]) -> Vec<String> {
    with_presented_links(root, |links| {
        let has = |name: &&String| links.has(name);
        names.iter().filter(has).cloned().collect()
    })
}

/// Unlink the weave-root symlinks surfacing `names`, and prune directories the
/// removal empties.
///
/// Owner-scoped: this is the activation-symlink cleanup pointed at one name set
/// rather than at a whole activation's, and it removes nothing
/// [`surfaced_names`] would not have counted.
pub fn unsurface_names(root: &Path, names: &[String]) -> anyhow::Result<()> {
    let names = names.iter().cloned().collect();
    with_presented_links(root, |links| {
        remove_activation_symlinks(links, &names, &mut Vec::new())
    })
}

/// Unlink every weave-root symlink surfacing a file out of `project`'s
/// directory, leaving the names another project surfaces where they are.
pub fn unsurface_project(
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> anyhow::Result<()> {
    let links = RootLinks::of(root, Some(project));
    let owned: BTreeSet<String> = compute_owned_set(root, project, manifest)
        .into_keys()
        .filter(|name| surfaces_into(root, &links.sites, project, name))
        .collect();
    remove_activation_symlinks(&links, &owned, &mut Vec::new())
}

/// True if `target` (the `read_link` output of a symlink at `link_path`,
/// where `link_path` is a descendant of `root`) names a file owned by the
/// current activation: the target must have one of the forms
///
///   - `projects/<project>/<rel>`  (top-level symlink)
///   - `../projects/<project>/<dir>/<rel>` etc. (nested symlink)
///
/// and `<rel>` (joined back from the `projects/<project>/` boundary to the
/// end of the target) must equal `rel_from_root` — the root-relative path
/// of the symlink itself. This proves the symlink is the surfacing of a
/// project-owned file at the expected location.
///
/// The relative tail comparison is what makes the predicate owner-scoped:
/// a symlink at `root/foo` pointing at `projects/p/bar` is NOT owned
/// surfacing of `foo` (the owner would have produced `projects/p/foo`).
///
/// `<project>` is not a fixed number of components — a project name may
/// itself carry `/` — so the split is read off the two known lengths
/// instead of assumed: whatever sits under `projects/` beyond the trailing
/// `rel_from_root` components is the project's own directory, however many
/// components that takes.
///
/// At a workweave root the absolute target a primary-sourced link reads,
/// `<primary>/projects/<project>/<rel>`, is the same shape rooted at the
/// root's own primary — see [`SurfacingSites`] for what keeps it narrow.
///
/// Returned as that project's directory under `projects/`, as it is spelled
/// there: a name rwv's validator would reject still says whose the link is.
fn surfacing_owner_dir(
    sites: &SurfacingSites,
    rel_from_root: &Path,
    target: &Path,
) -> Option<String> {
    if target.is_absolute() {
        return sites.primary_owner_dir(rel_from_root, target);
    }
    let mut comps = target.components().peekable();
    // Skip any leading parent-dir components (`../../...` for nested links).
    while let Some(c) = comps.peek() {
        if c.as_os_str() == ".." {
            comps.next();
        } else {
            break;
        }
    }
    let sited: std::path::PathBuf = comps.collect();
    owner_dir_under_projects(rel_from_root, strip_projects_prefix(&sited)?)
}

/// The project directory `under_projects` (a target with its `projects/`
/// prefix taken off) surfaces `rel_from_root` out of: whatever precedes a
/// tail equal to `rel_from_root`.
fn owner_dir_under_projects(rel_from_root: &Path, under_projects: &Path) -> Option<String> {
    let under_components: Vec<_> = under_projects.components().collect();
    let rel_components: Vec<_> = rel_from_root.components().collect();
    if under_components.len() <= rel_components.len() {
        return None;
    }
    let split = under_components.len() - rel_components.len();
    if under_components[split..] != rel_components[..] {
        return None;
    }
    let owner = &under_components[..split];
    owner
        .iter()
        .all(|part| part.as_os_str().to_str().is_some())
        .then(|| crate::workspace::slash_separated(owner.iter().copied()))
}

fn remove_activation_symlinks_in(
    dir: &Path,
    links: &RootLinks,
    owned_files: &BTreeSet<String>,
    skip: &BTreeSet<std::path::PathBuf>,
    removed: &mut Vec<RemovedLink>,
) -> anyhow::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return Ok(()),
    };
    let removed_before = removed.len();

    for entry in entries.flatten() {
        let path = entry.path();
        let meta = match path.symlink_metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };

        if meta.file_type().is_symlink() {
            if let Ok(target) = std::fs::read_link(&path) {
                let rel_from_root = match path.strip_prefix(links.root) {
                    Ok(r) => r,
                    Err(_) => continue,
                };
                let name = crate::path_spelling::weave_relative(rel_from_root);
                if owned_files.contains(name.as_str()) && links.is_rwvs(&name, &target) {
                    crate::symlink::remove(&path)?;
                    removed.push(RemovedLink { link: path, target });
                }
            }
        } else if meta.file_type().is_dir() && !sweep_skips(&path, skip) {
            remove_activation_symlinks_in(&path, links, owned_files, skip, removed)?;
        }
    }

    if dir != links.root && removed.len() > removed_before {
        let _ = std::fs::remove_dir(dir);
    }

    Ok(())
}

/// Run **intent-mode** activation inside a workweave: content is authored
/// into the workweave's project directory, which writes through to the
/// project repo the workweave is a view onto.
///
/// Install hooks are suppressed: an intent verb inside a workweave leaves
/// them to `rwv materialize`.
///
/// Used by the intent verbs (`member add`, `member remove`, `update --remote`) when they run inside
/// a workweave. `rwv doctor --fix` deliberately does NOT come through here —
/// it uses [`activate_intent_at`], which runs the hooks; see that function
/// for why a repair verb cannot suppress them.
pub fn activate_workweave_intent(
    project: &ProjectName,
    workweave_dir: &Path,
) -> anyhow::Result<Vec<SkippedEffect>> {
    let activated = workweave_intent(project, workweave_dir);
    activated
        .map(|activated| activated.skipped)
        .map_err(ActivationFailure::into_error)
}

/// Author the files the project's integrations own that the checkout at
/// `root` now lacks, after a move put it on a branch that does not track
/// them, and surface them. Every owned file that stood before keeps its bytes,
/// and no install hook runs: the move changes no membership.
pub(crate) fn author_what_the_branch_lacks(
    views: &crate::views::Views,
    root: &Path,
    project: &ProjectName,
) -> anyhow::Result<()> {
    let dir = project_dir(root, project);
    let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
    let at = |path: &String| dir.join(crate::path_spelling::native_relative(path));
    let owned = owned_paths(root, project, &manifest);
    if owned.iter().all(|path| at(path).exists()) {
        return Ok(());
    }
    let stood: Vec<(std::path::PathBuf, Vec<u8>)> = owned
        .iter()
        .filter_map(|path| std::fs::read(at(path)).ok().map(|bytes| (at(path), bytes)))
        .collect();
    activate_in_phases(
        root,
        project,
        Some(HookSkip::Unreported),
        ActivationMode::Intent,
    )
    .map_err(ActivationFailure::into_error)?;
    for (file, bytes) in stood {
        if std::fs::read(&file).ok().as_ref() != Some(&bytes) {
            std::fs::write(&file, bytes)?;
        }
    }
    views.wrote_files(&dir);
    Ok(())
}

fn workweave_intent(
    project: &ProjectName,
    workweave_dir: &Path,
) -> Result<Activated, ActivationFailure> {
    activate_in_phases(
        workweave_dir,
        project,
        Some(HookSkip::Reported(SkipReason::InsideWorkweave)),
        ActivationMode::Intent,
    )
}

/// One entry of the surfacing union: who declared the path, and whether its
/// link may stand over a file that does not exist yet.
struct SurfacedEntry {
    integration: String,
    source: SurfacedSource,
    copy: SurfacedCopy,
    author: SurfacedAuthor,
}

impl SurfacedEntry {
    /// Take in a second declaration of the same path. Written-through wins,
    /// since suppressing a link a tool needs strands its output; the
    /// primary's copy wins, since a declarer asking for shared state is
    /// asking for the one copy every workweave sees; and an integration's
    /// authorship wins, since its regeneration writes the file whoever else
    /// declares it.
    fn absorb(&mut self, source: SurfacedSource, copy: SurfacedCopy, author: SurfacedAuthor) {
        if source == SurfacedSource::WrittenThroughLink {
            self.source = source;
        }
        if copy == SurfacedCopy::Primary {
            self.copy = copy;
        }
        if author == SurfacedAuthor::Integration {
            self.author = author;
        }
    }
}

/// Whether the link for this declaration should not exist yet: its file has to
/// be written at the source, and nothing has written it.
///
/// The one predicate [`surface_symlinks`] and [`verify_surfacing`] share, so
/// what the creator declines to make is exactly what the check declines to
/// expect. Splitting it is how the two came to disagree at the same root.
fn link_waits_for_its_source(entry: &SurfacedEntry, is_there: bool) -> bool {
    entry.source == SurfacedSource::WrittenAtSource && !is_there
}

/// Compute the owner-scoped surfacing set for `project` at `root`: the union
/// of `generated_files()` and `managed_files()` across all enabled
/// integrations, mapping each file to the integration that declares it.
///
/// This is the single source of truth for the surfacing union — the set of
/// root-relative paths the framework symlinks for a project. Its consumers are
/// the surfacing primitive ([`surface_symlinks`]) and the framework surfacing
/// check ([`verify_surfacing`]). When a path is declared by more than one
/// enabled integration the first declarer wins for the label; the path itself
/// is coalesced (the set is keyed by path; see [`SurfacedEntry::absorb`]).
///
/// Returns `(path -> declaring integration and where its write lands)`.
/// Iteration order is sorted by path (`BTreeMap`), matching the deterministic
/// ordering the previous `BTreeSet` provided to symlink creation.
fn compute_owned_set(
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> std::collections::BTreeMap<String, SurfacedEntry> {
    compute_owned_set_in(&WorkspaceSession::new(root), project, manifest, &|_| false)
}

/// `is_written` says whether a file that isn't there yet comes with this.
fn compute_owned_set_in(
    session: &WorkspaceSession,
    project: &ProjectName,
    manifest: &Manifest,
    is_written: &dyn Fn(&str) -> bool,
) -> std::collections::BTreeMap<String, SurfacedEntry> {
    let builtin = builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
    let files = session.member_files(&OnDisk);
    let detection_cache = detected(&integrations, files, manifest.iter_entries());
    let ctx_base = IntegrationContextBase::new(
        session,
        project,
        &detection_cache,
        manifest.workweave.as_ref(),
    );
    let default_config = IntegrationConfig::default();

    let mut owned: std::collections::BTreeMap<String, SurfacedEntry> =
        std::collections::BTreeMap::new();
    for (integration, config) in enabled_integrations(&integrations, manifest, &default_config) {
        let int_ctx = ctx_base.build_context(config, manifest);
        let mut written = integration.per_weave_files(&int_ctx);
        written.retain(|file| is_written(file));
        for f in integration
            .generated_files(&int_ctx)
            .into_iter()
            .chain(integration.managed_files(&int_ctx))
            .chain(
                written
                    .into_iter()
                    .map(crate::integration::SurfacedFile::written_at_source),
            )
        {
            let copy = f.copy();
            let author = f.author();
            let (name, source) = f.into_parts();
            owned
                .entry(name)
                .and_modify(|held| held.absorb(source, copy, author))
                .or_insert_with(|| SurfacedEntry {
                    integration: integration.name().to_string(),
                    source,
                    copy,
                    author,
                });
        }
    }
    owned
}

/// The files the project's integrations own that the checkout at `dir` holds
/// untracked where `destination` tracks them byte for byte, with those bytes:
/// a move there would write each as it stands, so taking it out of the move's
/// way loses nothing while it still holds them.
pub(crate) fn regenerable_in_the_way(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    root: &Path,
    project: &ProjectName,
    destination: &crate::vcs::CommitId,
) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
    let dir = project_dir(root, project);
    let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
    let Ok(head) = views.head(vcs, &dir) else {
        return Ok(Vec::new());
    };
    let store = views.store_handle(vcs, &dir)?;
    let history = store.history();
    let mut found = Vec::new();
    for path in owned_paths(root, project, &manifest) {
        let Ok(bytes) = std::fs::read(dir.join(crate::path_spelling::native_relative(&path)))
        else {
            continue;
        };
        if history.file(head.id().into(), &path)?.is_some() {
            continue;
        }
        if history.file(destination.into(), &path)?.as_deref() == Some(bytes.as_slice()) {
            found.push((path, bytes));
        }
    }
    Ok(found)
}

/// The root-relative paths rwv surfaces for `project`: the
/// `generated_files() ∪ managed_files()` union, without the declaring
/// integration each came from. [`authored_paths`] is the part a regeneration
/// writes, and so the set an intent verb's commit has to carry.
pub(crate) fn owned_paths(
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> BTreeSet<String> {
    compute_owned_set(root, project, manifest)
        .into_keys()
        .collect()
}

/// The owned paths an integration's regeneration writes, whole or a region:
/// every one but the operator's own files it only surfaces.
pub(crate) fn authored_paths(
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> BTreeSet<String> {
    compute_owned_set(root, project, manifest)
        .into_iter()
        .filter(|(_, entry)| entry.author == SurfacedAuthor::Integration)
        .map(|(name, _)| name)
        .collect()
}

/// What the integrations surface for `manifest`, and whose each of it is.
pub(crate) fn surfaced_by(
    session: &WorkspaceSession,
    project: &ProjectName,
    manifest: &Manifest,
) -> std::collections::BTreeMap<String, SurfacedAuthor> {
    let owned = compute_owned_set_in(session, project, manifest, &|_| false).into_iter();
    owned.map(|(name, entry)| (name, entry.author)).collect()
}

/// The uncommitted versions of authored files a move of the project branch
/// discarded, to be regenerated after it, and the restore point holding them.
pub(crate) struct SetAside {
    pub(crate) paths: Vec<String>,
    pub(crate) restore_point: String,
}

impl SetAside {
    pub(crate) fn line(&self, label: &str) -> String {
        format!(
            "{label}: the uncommitted versions of {} are kept as restore point {} \
             (`rwv restore-point list`) and regenerated",
            self.paths.join(", "),
            self.restore_point
        )
    }
}

/// Discard the uncommitted versions of `authored` files in the checkout at
/// `dir`, keeping the checkout's state as a restore point first.
pub(crate) fn set_aside_authored(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    authored: &BTreeSet<String>,
) -> anyhow::Result<Option<SetAside>> {
    let captured: Vec<(String, Vec<u8>)> = views
        .checkout(vcs, dir)
        .map(|view| view.tracked_paths())?
        .into_iter()
        .filter(|path| authored.contains(path))
        .map(|path| {
            let bytes = std::fs::read(dir.join(&path)).unwrap_or_default();
            (path, bytes)
        })
        .collect();
    if captured.is_empty() {
        return Ok(None);
    }
    let Some(kept) = views.keep_edits(vcs, dir)? else {
        return Ok(None);
    };
    let changes: Vec<(&Path, &[u8])> = captured
        .iter()
        .map(|(path, bytes)| (Path::new(path), bytes.as_slice()))
        .collect();
    views.discard_captured(vcs, dir, &changes)?;
    Ok(Some(SetAside {
        paths: captured.into_iter().map(|(path, _)| path).collect(),
        restore_point: kept.backup().name.to_string(),
    }))
}

/// The owned paths whose link reads the weave's own checkout. A
/// primary-sourced path is absent: every workweave links the primary's copy,
/// so one placed in a workweave's checkout is a copy nothing reads.
pub(crate) fn own_copy_owned_paths(
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> BTreeSet<String> {
    compute_owned_set(root, project, manifest)
        .into_iter()
        .filter(|(_, entry)| entry.copy == SurfacedCopy::Weave)
        .map(|(name, _)| name)
        .collect()
}

/// Every file in `project`'s directory that an intent verb's manifest write
/// and its regeneration may change, as it stood before either ran.
///
/// The set is `rwv.toml`, the owned-state ledger, and the owned paths under
/// each manifest given — the one on disk and the one about to be written, since
/// a regeneration rewrites what the new manifest declares and strips what only
/// the old one did. Only regular files are held: a directory or a link at an
/// owned path is a `static-files` source, which no regeneration writes.
pub(crate) struct RestorePoint {
    files: Vec<(Held, FileBefore)>,
}

enum FileBefore {
    Bytes(Vec<u8>),
    /// With the directories that did not exist either, deepest first.
    Absent(Vec<std::path::PathBuf>),
}

/// A file a [`RestorePoint`] holds: a plain path, or a state file reachable
/// only through its own durable operations.
pub(crate) enum Held {
    File(std::path::PathBuf),
    State(StatePath),
}

impl Held {
    fn symlink_metadata(&self) -> std::io::Result<std::fs::Metadata> {
        match self {
            Held::File(path) => path.symlink_metadata(),
            Held::State(path) => path.symlink_metadata(),
        }
    }

    fn read(&self) -> std::io::Result<Vec<u8>> {
        match self {
            Held::File(path) => std::fs::read(path),
            Held::State(path) => path.read(),
        }
    }

    fn dir(&self) -> Option<&Path> {
        match self {
            Held::File(path) => path.parent(),
            Held::State(path) => Some(path.dir()),
        }
    }

    fn publish(&self, bytes: &[u8]) -> anyhow::Result<()> {
        match self {
            Held::File(path) => crate::durable_file::replace(path, bytes),
            Held::State(path) => path.publish(bytes),
        }
    }

    fn remove(&self) -> std::io::Result<()> {
        match self {
            Held::File(path) => std::fs::remove_file(path),
            Held::State(path) => path.remove(),
        }
    }

    fn missing_dirs(&self) -> Vec<std::path::PathBuf> {
        self.dir()
            .into_iter()
            .flat_map(Path::ancestors)
            .take_while(|dir| dir.symlink_metadata().is_err())
            .map(Path::to_path_buf)
            .collect()
    }

    /// Whether this is the plain file at `path`.
    pub(crate) fn is_file_at(&self, path: &Path) -> bool {
        matches!(self, Held::File(held) if held == path)
    }
}

impl std::fmt::Display for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Held::File(path) => write!(f, "{}", path.display()),
            Held::State(path) => write!(f, "{path}"),
        }
    }
}

impl RestorePoint {
    pub(crate) fn take(
        root: &Path,
        project: &ProjectName,
        manifests: &[&Manifest],
    ) -> anyhow::Result<Self> {
        let dir = project_dir(root, project);
        let mut paths: BTreeSet<std::path::PathBuf> =
            BTreeSet::from([dir.join(Manifest::FILE_NAME)]);
        for manifest in manifests {
            paths.extend(
                owned_paths(root, project, manifest)
                    .into_iter()
                    .map(|file| dir.join(crate::path_spelling::native_relative(&file))),
            );
        }

        let held = [
            Held::State(ledger_path(&dir)),
            Held::State(crate::manifest::LockFile::path_in(&dir)),
        ]
        .into_iter()
        .chain(paths.into_iter().map(Held::File));
        let mut files = Vec::new();
        for held in held {
            let before = match held.symlink_metadata() {
                Ok(meta) if meta.is_file() => FileBefore::Bytes(
                    held.read()
                        .with_context(|| format!("reading {held} before changing it"))?,
                ),
                Ok(_) => continue,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    FileBefore::Absent(held.missing_dirs())
                }
                Err(e) => {
                    return Err(
                        anyhow::Error::new(e).context(format!("reading {held} before changing it"))
                    )
                }
            };
            files.push((held, before));
        }
        Ok(Self { files })
    }

    /// Put every file back as [`RestorePoint::take`] found it, leaving one that
    /// already matches untouched. Returns the files it could not put back.
    pub(crate) fn restore(&self) -> Vec<&Held> {
        let mut unrestored = Vec::new();
        for (held, before) in &self.files {
            let restored = match before {
                FileBefore::Bytes(bytes) => {
                    held.read().is_ok_and(|now| now == *bytes)
                        || held
                            .dir()
                            .map_or(Ok(()), std::fs::create_dir_all)
                            .map_err(anyhow::Error::from)
                            .and_then(|()| held.publish(bytes))
                            .is_ok()
                }
                FileBefore::Absent(missing_dirs) => {
                    let removed = !held.symlink_metadata().is_ok_and(|m| m.is_file())
                        || held.remove().is_ok();
                    for dir in missing_dirs {
                        let _ = std::fs::remove_dir(dir);
                    }
                    removed
                }
            };
            if !restored {
                unrestored.push(held);
            }
        }
        unrestored
    }
}

/// Compute the owner-scoped surfacing set for the project `root` currently
/// presents — the pointer at primary, the marker in a workweave. Returns an
/// empty set if `root` presents no project (in which case no symlinks are
/// owned by rwv and nothing gets removed). This is the deactivate-side
/// analog of step 2 in [`activate_at`].
fn compute_active_owned_set(root: &Path) -> anyhow::Result<BTreeSet<String>> {
    let observed = match observe_root(root) {
        Some(observation) => observation,
        None => return Ok(BTreeSet::new()),
    };
    let active = match observed.presented_project() {
        Some(name) => name.clone(),
        None => return Ok(BTreeSet::new()),
    };
    let manifest_path = project_dir(root, &active).join(Manifest::FILE_NAME);
    if !manifest_path.exists() {
        return Ok(BTreeSet::new());
    }
    let manifest = Manifest::from_path(&manifest_path)?;
    Ok(owned_paths(root, &active, &manifest))
}

/// Surface the owner-scoped symlink set for `project` into `root` (the
/// **step-2 surfacing primitive**, factored out of `activate_at`).
///
/// This is the re-runnable framework primitive that:
///  1. Computes the `generated_files() ∪ managed_files()` union
///     (`compute_owned_set`).
///  2. Removes stale owner-scoped symlinks (union of the new set with the
///     previously-active project's set, each verified to resolve to
///     `projects/<some-project>/<rel>`).
///  3. Creates the symlinks at `<root>/<file>` pointing at
///     `projects/<project>/<file>`, or for a primary-sourced file in a
///     workweave at the primary's `projects/<project>/<file>`, absolutely.
///
/// It does **not** write `.rwv-active` (that is step-1 project SELECTION, a
/// primary-only concept) and does **not** author integration content. Because
/// it is bound to `root` (the CWD weave directory) rather than to primary, it
/// is valid in any weave — it is exactly what workweave-create runs at
/// creation, and what `rwv doctor --fix` re-runs to repair missing surfacing.
///
/// Whether a link is created over a source that does not exist is the
/// declaration's own answer, not this call's: a
/// [`SurfacedSource::WrittenThroughLink`] path gets its link either way,
/// because the link is what routes the tool's write into the project dir,
/// while a [`SurfacedSource::WrittenAtSource`] path is skipped until its file
/// is there.
///
/// `mode` decides whether `project` may take the root's shared names. In
/// [`SurfacingMode::Repair`] it may only when the root already presents it, so
/// a repair scoped to another project surfaces that project's per-project-named
/// paths and leaves every shared name where the presented project put it.
///
/// All or nothing. Every path a link is wanted at is read before any link
/// moves, so an occupant refuses with the root as it was; a link that already
/// reads its wanted target is left in place rather than re-made; and a failure
/// partway through puts back every link and file this call had changed.
///
/// A real file where a tool writes through its link is not an occupant but the
/// tool's write that missed the link. [`SurfacingMode::Repair`] takes it into
/// the project directory and makes the link — when the project's copy loses
/// nothing by it — and otherwise names both copies and leaves the link out. A
/// selection names it and leaves it, since a context verb writes no project
/// content; the one exception is the outgoing project's file on a switch, which
/// goes home before the incoming project's link can take its path.
pub fn surface_symlinks(
    project_vcs: &dyn Vcs,
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
    mode: SurfacingMode,
) -> anyhow::Result<()> {
    for notice in surface_with_notices(project_vcs, root, project, manifest, mode)? {
        eprintln!("[warning] core: surfacing: {notice}");
    }
    Ok(())
}

/// [`surface_symlinks`], returning what it has to say about root writes it left
/// rather than printing it.
fn surface_with_notices(
    project_vcs: &dyn Vcs,
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
    mode: SurfacingMode,
) -> anyhow::Result<Vec<String>> {
    let links = RootLinks::of(root, Some(project));
    let sites = &links.sites;
    let observed = observe_root(root);
    let presented = observed
        .as_ref()
        .and_then(RootObservation::presented_project)
        .cloned();
    let presents_project = mode == SurfacingMode::Select || presented.as_ref() == Some(project);

    // 1. Collect the owner-scoped surfacing set, narrowed to the
    //    per-project-named paths when `project` is not what the root presents.
    let owned = compute_owned_set(root, project, manifest);
    let mut new_owned: BTreeSet<String> = owned.keys().cloned().collect();
    if !presents_project {
        new_owned.retain(|file| is_project_named(file, project));
        let held = compute_active_owned_set(root)?;
        if let Some(collision) = new_owned.iter().find(|file| held.contains(*file)) {
            let presented = presented
                .as_ref()
                .map(ProjectName::as_str)
                .unwrap_or("<none>");
            crate::refuse!(
                RefusalKind::SharedNameContested,
                "surfacing `{collision}` for project `{project}` would take a weave-root name \
                 project `{presented}` also claims; a per-project name cannot be a shared name, \
                 so one of the two projects has to be renamed"
            );
        }
    }
    let is_there = |_: &str, planned: &PlannedLink| planned.source.exists();
    let mut wanted = wanted_links(&links, project, &owned, &is_there);
    wanted.retain(|wanted| new_owned.contains(&wanted.file));

    // Selecting a project in place of another: what the outgoing one's tools
    // left at the root is that project's, and goes home before anything of
    // the incoming one's takes its path.
    let outgoing = match (&presented, mode) {
        (Some(previous), SurfacingMode::Select) if previous != project => {
            Some((previous.clone(), written_through_names(root, previous)?))
        }
        _ => None,
    };

    let mut already_linked: BTreeSet<String> = BTreeSet::new();
    let mut left_unlinked: BTreeSet<String> = BTreeSet::new();
    let mut notices = Vec::new();
    let mut root_writes = Vec::new();
    for wanted in &wanted {
        match link_slot(&links, wanted) {
            LinkSlot::AlreadyLinked => {
                already_linked.insert(wanted.file.clone());
            }
            LinkSlot::Clear => {}
            LinkSlot::RootWrite => {
                let owner = match &outgoing {
                    Some((previous, names)) if names.contains(&wanted.file) => previous,
                    _ => project,
                };
                root_writes.extend(crate::root_write::read(root, owner, &wanted.file)?);
            }
            LinkSlot::Occupied(occupant) => {
                left_unlinked.insert(wanted.file.clone());
                notices.push(no_link_over(root, &wanted.file, &occupant));
                crate::exit_status::something_stays();
            }
        }
    }
    if let Some((previous, names)) = &outgoing {
        for name in names {
            if !wanted.iter().any(|wanted| &wanted.file == name) {
                root_writes.extend(crate::root_write::read(root, previous, name)?);
            }
        }
    }
    // 2. Remove old links of rwv's, of the names `project` declares and those
    //    the previously active project does: without the latter, switching A→B
    //    leaves the links of integrations B doesn't enable.
    //
    //    The union is what makes the candidate set reach names `project` does
    //    not itself declare, so it is available only to the project the root
    //    presents; for any other project the candidates are its own narrowed
    //    set, or the repair would unlink the presented project's surfacing.
    let mut removal_candidates = if presents_project {
        let mut union = new_owned.clone();
        if let Ok(prev_owned) = compute_active_owned_set(root) {
            for f in prev_owned {
                union.insert(f);
            }
        }
        union
    } else {
        new_owned.clone()
    };
    removal_candidates.retain(|file| !already_linked.contains(file));

    // A root write is adopted where the verb may write — a repair, or taking
    // the outgoing project's file home — and otherwise named and left, with its
    // link left out rather than made over it. An outgoing project's conflicting
    // write refuses the switch instead: left at the root, nothing would record
    // whose it is, and the next project to surface its name would take it in.
    let mut adoption = Vec::new();
    let mut outgoing_conflicts = Vec::new();
    let mut taken_in: BTreeMap<ProjectName, TakenIn> = BTreeMap::new();
    for write in &root_writes {
        let owned_by_outgoing = &write.owner != project;
        if mode != SurfacingMode::Repair && !owned_by_outgoing {
            left_unlinked.insert(write.name.clone());
            notices.push(write.unadopted_message(root));
            continue;
        }
        match write.verdict(project_vcs, root)? {
            crate::root_write::Verdict::Adopt(kept) => {
                adoption.extend(write.adoption(root));
                let of_owner = taken_in.entry(write.owner.clone()).or_default();
                if kept.is_empty() {
                    of_owner.rwvs.push(write.name.clone());
                }
                of_owner.kept.extend(kept);
            }
            crate::root_write::Verdict::Conflict if owned_by_outgoing => {
                outgoing_conflicts.push(write)
            }
            crate::root_write::Verdict::Conflict => {
                left_unlinked.insert(write.name.clone());
                notices.push(write.conflict_message(root));
            }
        }
    }
    if let Some(first) = outgoing_conflicts.first() {
        crate::refuse!(
            RefusalKind::ConflictingRootWrite,
            "refusing to switch the weave root from project `{}` to `{project}`, and nothing \
             was changed: {}",
            first.owner,
            outgoing_conflicts
                .iter()
                .map(|write| write.switch_refusal_message(project))
                .collect::<Vec<_>>()
                .join("; ")
        );
    }

    // 2b. Shared names surfaced out of some other project — left behind by a
    //     project switch, or taken by a repair that predates the rule. The
    //     presented project's declarations never reach them, so the removal
    //     cannot.
    let foreign = match presents_project {
        true => foreign_shared_name_links(&links, project, &removal_candidates),
        false => Vec::new(),
    };
    let (reclaimed, theirs): (Vec<_>, Vec<_>) = foreign.into_iter().partition(|link| link.is_rwvs);
    notices.extend(theirs.iter().map(ForeignLink::stays));
    let to_create: Vec<&WantedLink> = wanted
        .iter()
        .filter(|wanted| {
            !already_linked.contains(&wanted.file) && !left_unlinked.contains(&wanted.file)
        })
        .collect();

    let mut kept = Vec::new();
    for (owner, taken_in) in &taken_in {
        let label = crate::workspace::project_rel_path(owner).to_string();
        let at = (project_dir(root, owner), label);
        let views = crate::views::Views::new();
        let at = (at.0.as_path(), at.1.as_str());
        kept.extend(keep_before_it_goes(
            project_vcs,
            &views,
            at,
            &taken_in.kept,
        )?);
    }

    let mut journal = SurfacingJournal::default();
    if let Err(failure) = journal.apply(
        &links,
        &adoption,
        &removal_candidates,
        &reclaimed,
        &to_create,
    ) {
        return Err(journal.roll_back(failure));
    }
    kept.iter().for_each(KeptBefore::say);
    for (owner, taken_in) in taken_in {
        taken_in.note(project_vcs, root, &owner)?;
    }
    let linked = to_create
        .iter()
        .map(|wanted| wanted.file.clone())
        .chain(already_linked);
    settle_surfaced_record(root, sites, project, manifest, presents_project, linked)?;
    Ok(notices)
}

/// What tools left at the root of one project's files, as it is taken in.
#[derive(Default)]
struct TakenIn {
    kept: Vec<Kept>,
    /// The names of those over a file nobody had changed.
    rwvs: Vec<String>,
}

impl TakenIn {
    fn note(&self, vcs: &dyn Vcs, root: &Path, owner: &ProjectName) -> anyhow::Result<()> {
        if self.rwvs.is_empty() {
            return Ok(());
        }
        let manifest = Manifest::from_path(&project_dir(root, owner).join(Manifest::FILE_NAME))?;
        let session = WorkspaceSession::new(root);
        let files = ProjectFiles::new(vcs, &session, owner, &manifest, &manifest);
        notes::carried(&files, &self.rwvs)
    }
}

/// Record the links this surfacing holds into `project`, and take away each
/// link the record says rwv surfaced at a name the presented project no longer
/// declares.
///
/// The record is what tells rwv's link from one an operator made at the same
/// shape: a link it does not name is never removed here, only reported. A
/// name whose link is gone, or resolves elsewhere, leaves the record, so an
/// operator's later link at that name is never mistaken for rwv's.
fn settle_surfaced_record(
    root: &Path,
    sites: &SurfacingSites,
    project: &ProjectName,
    manifest: &Manifest,
    presents_project: bool,
    linked: impl Iterator<Item = String>,
) -> anyhow::Result<()> {
    let dir = project_dir(root, project);
    let mut recorded = crate::owned_state::surfaced_links(&dir)?;
    recorded.extend(linked);
    if presents_project {
        let declared: BTreeSet<String> = compute_owned_set(root, project, manifest)
            .into_keys()
            .collect();
        let session = &WorkspaceSession::new(root);
        let mut withdrawn =
            undeclared_project_links_in(session, root, project, manifest, &declared);
        withdrawn.retain(|link| recorded.contains(link.name()));
        for link in &withdrawn {
            eprintln!("{}", link.withdrawn_from(project));
        }
        unsurface_undeclared(&withdrawn)?;
    }
    recorded.retain(|name| surfaces_into(root, sites, project, name));
    if recorded.is_empty() && !crate::owned_state::ledger_path(&dir).exists() {
        return Ok(());
    }
    crate::owned_state::record_surfaced_links(&dir, recorded)
}

/// Whether the weave-root link at `name` surfaces `name` out of `project`.
fn surfaces_into(root: &Path, sites: &SurfacingSites, project: &ProjectName, name: &str) -> bool {
    let rel = crate::path_spelling::native_relative(name);
    let Ok(target) = std::fs::read_link(root.join(&rel)) else {
        return false;
    };
    surfacing_owner_dir(sites, &rel, &target).as_deref() == Some(project.as_str())
}

/// The names `project` declares as written through their link, from its own
/// manifest.
pub(crate) fn written_through_names(
    root: &Path,
    project: &ProjectName,
) -> anyhow::Result<BTreeSet<String>> {
    let manifest_path = project_dir(root, project).join(Manifest::FILE_NAME);
    if !manifest_path.exists() {
        return Ok(BTreeSet::new());
    }
    let manifest = Manifest::from_path(&manifest_path)?;
    Ok(compute_owned_set(root, project, &manifest)
        .into_iter()
        .filter(|(_, entry)| entry.source == SurfacedSource::WrittenThroughLink)
        .map(|(name, _)| name)
        .collect())
}

/// What a verb that may not adopt says about every root write among
/// `project`'s names: what its own hooks left at the weave root.
fn root_write_notices(root: &Path, project: &ProjectName, manifest: &Manifest) -> Vec<String> {
    compute_owned_set(root, project, manifest)
        .into_iter()
        .filter(|(_, entry)| entry.source == SurfacedSource::WrittenThroughLink)
        .filter_map(
            |(name, _)| match crate::root_write::read(root, project, &name) {
                Ok(write) => write.map(|write| write.unadopted_message(root)),
                Err(e) => Some(format!(
                    "`{name}` at the weave root could not be read to tell whether a tool \
                     wrote it past its link: {e:#}"
                )),
            },
        )
        .collect()
}

/// What the links at a weave root come to with a manifest and the files that go
/// with it, where the root presents that project.
#[derive(Default)]
pub(crate) struct LinksToBe {
    /// Where each link that changes leads then, `None` where it goes.
    pub(crate) turns: BTreeMap<String, Option<std::path::PathBuf>>,
    /// For the project's record: the links rwv has made into it.
    pub(crate) recorded: BTreeSet<String>,
    /// What stands in the way of a link, and stays.
    pub(crate) left: Vec<String>,
    pub(crate) told: Vec<String>,
    /// Those that lead to the project at a name it doesn't declare. The ones rwv
    /// made go in any case.
    pub(crate) undeclared: Vec<UndeclaredLink>,
}

impl LinksToBe {
    pub(crate) fn place(root: &Path, name: &str) -> FileAt {
        FileAt::AtRoot(EntryAt {
            root: RootAt(root.to_path_buf()),
            name: name.to_owned(),
        })
    }
}

/// `is_there` says whether a file of the project will stand, `is_written` whether it
/// comes with this, and `takes_in` whether a file that a tool wrote in a link's
/// place goes home with this, to its project: any other stays. So does what would be
/// made or removed through a person's own link, or in a repository of theirs.
pub(crate) fn links_to_be(
    asked: &Asked,
    session: &WorkspaceSession,
    project: &ProjectName,
    manifest: &Manifest,
    mode: SurfacingMode,
    [is_there, is_written, takes_in]: [&dyn Fn(&str) -> bool; 3],
) -> anyhow::Result<Option<LinksToBe>> {
    let root = session.root();
    let presented = match mode {
        SurfacingMode::Select => presented_asked(asked, root),
        SurfacingMode::Repair => presented_at(root),
    };
    match (mode, presented) {
        (SurfacingMode::Repair, Some(presented)) if presented == *project => {}
        (SurfacingMode::Repair, _) => return Ok(None),
        (SurfacingMode::Select, _) => {}
    }
    let mut recorded = surfaced_links_asked(asked, &project_dir(root, project))?;
    let links = RootLinks::of(root, Some(project));
    let owned = compute_owned_set_in(session, project, manifest, is_written);
    let mut then = LinksToBe::default();
    let is_there = |file: &str, planned: &PlannedLink| match planned.own_copy {
        true => is_there(file),
        false => planned.source.exists(),
    };
    let mut stays = BTreeSet::new();
    for wanted in wanted_links(&links, project, &owned, &is_there) {
        let WantedLink { file, target, .. } = &wanted;
        match link_slot(&links, &wanted) {
            LinkSlot::AlreadyLinked => {
                stays.insert(file.clone());
                recorded.insert(file.clone());
            }
            LinkSlot::Clear => {
                then.turns.insert(file.clone(), Some(target.clone()));
            }
            LinkSlot::RootWrite if takes_in(file) => {
                then.turns.insert(file.clone(), Some(target.clone()));
            }
            LinkSlot::RootWrite => {
                let stays = crate::root_write::unadopted(root, project, file, "materialize");
                then.left.push(stays);
            }
            LinkSlot::Occupied(occupant) => then.left.push(no_link_over(root, file, &occupant)),
        }
    }
    let mut names: BTreeSet<String> = owned.keys().cloned().collect();
    names.extend(compute_active_owned_set(root).unwrap_or_default());
    if mode == SurfacingMode::Repair {
        let off = disabled_integration_declarations_in(session, project, manifest);
        names.extend(off);
    }
    let is_wanted = |name: &str| stays.contains(name) || then.turns.contains_key(name);
    let goes = names
        .iter()
        .filter(|name| !is_wanted(name) && links.has(name));
    let goes: Vec<String> = goes.cloned().collect();
    for link in foreign_shared_name_links(&links, project, &names) {
        match link.is_rwvs {
            true => drop(then.turns.insert(link.name, None)),
            false => {
                let stays = link.stays();
                then.told
                    .push(format!("[warning] core: surfacing: {stays}"));
            }
        }
    }
    then.turns.extend(goes.into_iter().map(|name| (name, None)));
    let declared = owned.into_keys().collect();
    then.undeclared = undeclared_project_links_in(session, root, project, manifest, &declared);
    for link in &then.undeclared {
        if recorded.contains(link.name()) {
            then.told.push(link.withdrawn_from(project));
            then.turns.insert(link.name().to_owned(), None);
        }
    }
    recorded.retain(|name| surfaces_into(root, &links.sites, project, name));
    for (name, to) in std::mem::take(&mut then.turns) {
        match (asked.place(&LinksToBe::place(root, &name)), &to) {
            (Seen::Cannot(why), leads) => {
                let what = match leads {
                    Some(_) => "is not linked",
                    None => "has nothing to lead to any more, and its link stays",
                };
                then.left.push(format!("`{name}` {what}: {why}"));
                recorded.remove(&name);
                continue;
            }
            (_, Some(_)) => recorded.insert(name.clone()),
            (_, None) => recorded.remove(&name),
        };
        then.turns.insert(name, to);
    }
    then.recorded = recorded;
    Ok(Some(then))
}

pub(crate) fn presented_at(root: &Path) -> Option<ProjectName> {
    let observed = observe_root(root);
    let presented = observed.as_ref();
    presented
        .and_then(RootObservation::presented_project)
        .cloned()
}

/// The project that `root` presents before another is selected, once all was
/// asked for by which its links are told from a person's.
pub(crate) fn presented_asked(asked: &Asked, root: &Path) -> Option<ProjectName> {
    let _ = asked.place(&crate::workspace::active_project_at(root));
    let presented = presented_at(root)?;
    let dir = project_dir(root, &presented);
    let _ = asked.place(&crate::owned_state::ledger_at(&dir));
    let _ = asked.place(&manifest_at(&dir));
    Some(presented)
}

/// `rwv.toml` in the project's folder `dir`, as a place that a plan can ask for.
pub(crate) fn manifest_at(dir: &Path) -> FileAt {
    let path = crate::tree_path::TreePath::of_text(Manifest::FILE_NAME);
    let checkout = crate::whose::change::CheckoutAt(dir.to_path_buf());
    FileAt::InCheckout(PathAt::new(&checkout, path))
}

fn wanted_links(
    links: &RootLinks,
    project: &ProjectName,
    owned: &BTreeMap<String, SurfacedEntry>,
    is_there: &dyn Fn(&str, &PlannedLink) -> bool,
) -> Vec<WantedLink> {
    let wanted = owned.iter().filter_map(|(file, entry)| {
        let planned = links.sites.link(links.root, project, file, entry.copy)?;
        (!link_waits_for_its_source(entry, is_there(file, &planned))).then(|| WantedLink {
            file: file.clone(),
            kind: LinkTarget::on_disk(&planned.source),
            written_through: planned.adopts_root_writes(entry),
            target: planned.target,
        })
    });
    wanted.collect()
}

/// A link surfacing wants at `<root>/<file>`, reading `target`.
struct WantedLink {
    file: String,
    target: std::path::PathBuf,
    kind: LinkTarget,
    written_through: bool,
}

/// What stands at the path a wanted link takes, read before anything moves.
enum LinkSlot {
    /// The wanted link itself.
    AlreadyLinked,
    /// Nothing, or a link of rwv's, which the sweep removes.
    Clear,
    /// A real file where a tool writes through the link: the tool's output,
    /// judged in `crate::root_write` rather than refused.
    RootWrite,
    /// Something no sweep removes, at the path carried — which is an ancestor
    /// of the link's path when that ancestor is not a directory.
    Occupied(std::path::PathBuf),
}

fn link_slot(links: &RootLinks, wanted: &WantedLink) -> LinkSlot {
    let root = links.root;
    let link = surfaced_link(root, &wanted.file);
    match link.symlink_metadata() {
        Err(e) => unreadable_slot(root, &link, e.kind()),
        Ok(meta) if meta.file_type().is_symlink() => match std::fs::read_link(&link) {
            Ok(target) if target == wanted.target => LinkSlot::AlreadyLinked,
            Ok(target) if links.is_rwvs(&wanted.file, &target) => LinkSlot::Clear,
            _ => LinkSlot::Occupied(link),
        },
        Ok(meta) if wanted.written_through && meta.is_file() => LinkSlot::RootWrite,
        Ok(_) => LinkSlot::Occupied(link),
    }
}

/// What is said where `name` gets no link, for a person's `occupant` stays.
fn no_link_over(root: &Path, name: &str, occupant: &Path) -> String {
    format!(
        "`{name}` is not linked: {} stands where its link belongs, and rwv didn't put it there; \
         it stays. Once it is gone or moved, `{}` makes the link",
        crate::symlink::described(occupant),
        crate::workspace::rwv_line(root, "materialize")
    )
}

/// The slot at `link`, whose metadata could not be read for an error of
/// `kind`. A file standing where a directory belongs is the occupant whatever
/// the error: Unix reports it as `NotADirectory`, Windows as `NotFound`.
fn unreadable_slot(root: &Path, link: &Path, kind: std::io::ErrorKind) -> LinkSlot {
    let file_ancestor = link
        .ancestors()
        .take_while(|path| *path != root)
        .find(|path| path.metadata().is_ok_and(|m| !m.is_dir()));
    match (file_ancestor, kind) {
        (Some(ancestor), _) => LinkSlot::Occupied(ancestor.to_path_buf()),
        (None, std::io::ErrorKind::NotFound) => LinkSlot::Clear,
        (None, _) => LinkSlot::Occupied(link.to_path_buf()),
    }
}

/// Every weave-root change one surfacing pass made, in the order it made them.
#[derive(Default)]
struct SurfacingJournal {
    files: crate::root_write::FileJournal,
    removed: Vec<RemovedLink>,
    created: Vec<std::path::PathBuf>,
    created_dirs: Vec<std::path::PathBuf>,
}

impl SurfacingJournal {
    fn apply(
        &mut self,
        links: &RootLinks,
        adoption: &[crate::root_write::Op],
        removal_candidates: &BTreeSet<String>,
        reclaimed: &[ForeignLink],
        to_create: &[&WantedLink],
    ) -> anyhow::Result<()> {
        self.files.apply(adoption)?;
        remove_activation_symlinks(links, removal_candidates, &mut self.removed)?;

        let root = links.root;
        for reclaimed in reclaimed {
            let link = surfaced_link(root, &reclaimed.name);
            let target = std::fs::read_link(&link)?;
            crate::symlink::remove(&link)?;
            self.removed.push(RemovedLink { link, target });
        }

        for wanted in to_create {
            let link = surfaced_link(root, &wanted.file);
            if let Some(parent) = link.parent() {
                let missing: Vec<std::path::PathBuf> = parent
                    .ancestors()
                    .take_while(|dir| dir.symlink_metadata().is_err())
                    .map(Path::to_path_buf)
                    .collect();
                if !missing.is_empty() {
                    std::fs::create_dir_all(parent).with_context(|| {
                        format!(
                            "surfacing `{}`: failed to create parent directory {}",
                            wanted.file,
                            parent.display()
                        )
                    })?;
                    self.created_dirs.extend(missing);
                }
            }
            crate::symlink::create(&wanted.target, &link, wanted.kind)?;
            self.created.push(link);
        }
        Ok(())
    }

    /// Put back what this pass changed, after `failure` stopped it.
    fn roll_back(self, failure: anyhow::Error) -> anyhow::Error {
        let SurfacingJournal {
            files,
            removed,
            created,
            mut created_dirs,
        } = self;
        let mut unrestored: Vec<String> = Vec::new();
        for link in created.iter().rev() {
            if crate::symlink::remove(link).is_err() {
                unrestored.push(link.display().to_string());
            }
        }
        created_dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
        for dir in &created_dirs {
            let _ = std::fs::remove_dir(dir);
        }
        for removed in removed.iter().rev() {
            let parent = removed.link.parent().unwrap_or(Path::new(""));
            let kind = LinkTarget::on_disk(&parent.join(&removed.target));
            let restored = std::fs::create_dir_all(parent)
                .map_err(anyhow::Error::from)
                .and_then(|()| crate::symlink::create(&removed.target, &removed.link, kind));
            if restored.is_err() {
                unrestored.push(removed.link.display().to_string());
            }
        }
        unrestored.extend(
            files
                .roll_back()
                .iter()
                .map(|path| path.display().to_string()),
        );
        if unrestored.is_empty() {
            failure.context("surfacing stopped; everything it had changed is back as it was")
        } else {
            failure.context(format!(
                "surfacing stopped, and these could not be put back as they were: {}. \
                 `rwv doctor` reports what is left",
                unrestored.join(", ")
            ))
        }
    }
}

/// The relative symlink target a surfaced file should point at, from the link
/// location (`<root>/<file>`) to the source (`projects/<project>/<file>`).
///
/// For top-level files this is `projects/<project>/<file>`. For nested files
/// like `.cargo/config.toml` we prepend `../` once per directory level so the link
/// remains relative. Reached only through [`SurfacingSites::link`], which is
/// what creation and the check both ask.
/// Where the link surfacing `file`, a `/`-spelled declared name, stands under
/// `root`.
fn surfaced_link(root: &Path, file: &str) -> std::path::PathBuf {
    root.join(crate::path_spelling::native_relative(file))
}

fn relative_symlink_target(project: &ProjectName, file: &str) -> std::path::PathBuf {
    let depth = Path::new(file)
        .parent()
        .map(|p| p.components().count())
        .unwrap_or(0);
    let mut relative_target = std::path::PathBuf::new();
    for _ in 0..depth {
        relative_target.push("..");
    }
    relative_target.push(project_rel_dir(project));
    relative_target.push(crate::path_spelling::native_relative(file));
    relative_target
}

/// Where the links at one weave root read from, settled once per pass so every
/// reader in it judges against the same answer.
///
/// The absolute shape is recognized as rwv's surfacing only under the root's
/// own primary, and never at a `workweave.link` name: that section
/// canonicalizes its source, and a primary root slot that is itself a
/// surfacing link canonicalizes to exactly this shape.
struct SurfacingSites {
    primary: PrimaryProjects,
    workweave_links: BTreeSet<String>,
}

enum PrimaryProjects {
    /// The root is the primary, so its own `projects/` is the primary's.
    Here,
    /// `<primary>/projects`, canonical and in the spelling `read_link` returns,
    /// for a workweave whose marker witnesses its primary.
    At(std::path::PathBuf),
    /// A marker that witnesses no primary: nothing can be linked from it.
    Unknown,
}

/// One link surfacing makes: what `<root>/<file>` reads, and the file that
/// reaches.
struct PlannedLink {
    target: std::path::PathBuf,
    source: std::path::PathBuf,
    own_copy: bool,
}

impl PlannedLink {
    /// Whether a real file at the link's path is a tool write to take into the
    /// source. Only the weave's own copy may take one; the primary's is not
    /// this weave's to write.
    fn adopts_root_writes(&self, entry: &SurfacedEntry) -> bool {
        self.own_copy && entry.source == SurfacedSource::WrittenThroughLink
    }
}

impl SurfacingSites {
    fn of(root: &Path) -> Self {
        let marker = match observe_root(root) {
            Some(RootObservation::Workweave { marker })
            | Some(RootObservation::Disputed { marker, .. }) => marker,
            Some(RootObservation::MarkerUnverifiable { .. }) => {
                return Self {
                    primary: PrimaryProjects::Unknown,
                    workweave_links: BTreeSet::new(),
                }
            }
            Some(RootObservation::Primary { .. }) | None => {
                return Self {
                    primary: PrimaryProjects::Here,
                    workweave_links: BTreeSet::new(),
                }
            }
        };
        let manifest_path = project_dir(root, marker.project()).join(Manifest::FILE_NAME);
        let Ok(manifest) = Manifest::from_path(&manifest_path) else {
            return Self {
                primary: PrimaryProjects::Unknown,
                workweave_links: BTreeSet::new(),
            };
        };
        Self {
            primary: PrimaryProjects::At(marker.primary().as_path().join(PROJECTS_DIR)),
            workweave_links: manifest
                .workweave
                .iter()
                .flat_map(|config| &config.link)
                .map(|name| name.trim_end_matches('/').to_string())
                .collect(),
        }
    }

    /// The link for `copy` of `project`'s `file`, or `None` when that copy
    /// cannot be located from this root.
    ///
    /// The one answer [`surface_symlinks`] creates and [`verify_surfacing`]
    /// expects.
    fn link(
        &self,
        root: &Path,
        project: &ProjectName,
        file: &str,
        copy: SurfacedCopy,
    ) -> Option<PlannedLink> {
        match (copy, &self.primary) {
            (SurfacedCopy::Weave, _) | (SurfacedCopy::Primary, PrimaryProjects::Here) => {
                Some(PlannedLink {
                    target: relative_symlink_target(project, file),
                    source: project_dir(root, project)
                        .join(crate::path_spelling::native_relative(file)),
                    own_copy: true,
                })
            }
            (SurfacedCopy::Primary, PrimaryProjects::At(projects)) => {
                let source = projects
                    .join(crate::path_spelling::native_relative(project.as_str()))
                    .join(crate::path_spelling::native_relative(file));
                Some(PlannedLink {
                    target: source.clone(),
                    source,
                    own_copy: false,
                })
            }
            (SurfacedCopy::Primary, PrimaryProjects::Unknown) => None,
        }
    }

    fn primary_owner_dir(&self, rel_from_root: &Path, target: &Path) -> Option<String> {
        let PrimaryProjects::At(projects) = &self.primary else {
            return None;
        };
        let rel = crate::path_spelling::weave_relative(rel_from_root);
        if self.workweave_links.contains(&rel) {
            return None;
        }
        owner_dir_under_projects(rel_from_root, target.strip_prefix(projects).ok()?)
    }
}

/// Whether the surfaced path `file` is named for `project` — `<project>`
/// followed by an extension, the shape `<project>.code-workspace` has. Such a
/// name cannot collide with another project's, so it may sit at the weave root
/// beside the presented project's surfacing.
///
/// Every other surfaced name is SHARED, and shared names follow the project
/// the root presents rather than whichever project a verb was scoped to.
fn is_project_named(file: &str, project: &ProjectName) -> bool {
    file.strip_prefix(project.as_str())
        .is_some_and(|ext| ext.starts_with('.'))
}

/// The project a top-level surfacing symlink named `name` resolves into:
/// `Some(p)` exactly when `target` is `projects/<p>/<name>`, the shape
/// [`relative_symlink_target`] produces for a top-level file. Any other target
/// is not rwv's surfacing of `name`.
fn surfaced_project(target: &Path, name: &str) -> Option<ProjectName> {
    let rest = strip_projects_prefix(target)?;
    let project = rest.parent()?;
    if project.as_os_str().is_empty() || rest.file_name()? != std::ffi::OsStr::new(name) {
        return None;
    }
    project.to_str()?;
    ProjectName::new(crate::path_spelling::weave_relative(project)).ok()
}

/// A weave-root symlink rwv's surfacing shape claims, at a name the presented
/// project does not declare.
///
/// **The confinement is this type, not a rule someone has to remember.** Its
/// fields are private and it has no public constructor, so the only values that
/// exist are the ones the scan minted on the branch where every conjunct held.
/// [`unsurface_undeclared`] takes these and nothing else,
/// which is what makes "never a file, only a link" a property of the signature:
/// a path that is a regular file cannot be spelled as an argument.
///
/// `target` is the value read at classification time rather than a path to read
/// again. The predicate that decided this link is removable was evaluated
/// against those bytes, and re-reading would decide against a state nobody
/// checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndeclaredLink {
    path: std::path::PathBuf,
    name: String,
    target: std::path::PathBuf,
    owner: String,
}

impl UndeclaredLink {
    /// Root-relative path, `/`-separated.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What the link resolved to when it was classified.
    pub fn target(&self) -> &Path {
        &self.target
    }

    pub(crate) fn removed_from(&self, project: &ProjectName) -> String {
        format!(
            "[removed] core: `{}` -> {} (a link at a name `{project}` no longer declares; the \
             file it pointed at is untouched)",
            self.name(),
            self.quoted_target(),
        )
    }

    pub(crate) fn withdrawn_from(&self, project: &ProjectName) -> String {
        format!(
            "[removed] core: `{}` -> {} (rwv surfaced it at a name `{project}` no longer \
             declares; the file it pointed at is untouched)",
            self.name(),
            self.quoted_target(),
        )
    }

    fn quoted_target(&self) -> String {
        quoted_link_target(&self.target)
    }

    /// The project directory it resolves into.
    pub fn owner(&self) -> &str {
        &self.owner
    }
}

fn quoted_link_target(target: &Path) -> String {
    format!(
        "`{}`",
        if target.is_absolute() {
            target.display().to_string()
        } else {
            crate::path_spelling::weave_relative(target)
        }
    )
}

/// Weave-root symlinks that surface into the PRESENTED project at a name it no
/// longer declares — the residue a dropped declaration leaves, which no verb
/// could see because every candidate set is built from current declarations.
///
/// Four conjuncts, and every one of them is confinement rather than policy:
///
/// 1. the entry is a symlink, read without following it;
/// 2. its target has rwv's own surfacing shape for its own root-relative path
///    ([`surfacing_owner_dir`]) — the predicate the owner-scoped removal
///    already trusts to authorize an unlink;
/// 3. that shape resolves into the project the root presents — the other case
///    belongs to [`foreign_shared_name_links`], and the two partition here
///    rather than overlapping;
/// 4. the name is not in the presented project's declarations, which is the
///    widening: everything else in this file reaches only names rwv currently
///    claims.
///
/// The walk recurses exactly as the removal path does, and skips the same
/// entries, so a nested declaration that left the union (`.cargo/config.toml`
/// when the patch surface changes) is not invisible
/// merely because it sits one directory down.
fn undeclared_project_links(
    root: &Path,
    presented: &ProjectName,
    manifest: &Manifest,
    declared: &BTreeSet<String>,
) -> Vec<UndeclaredLink> {
    undeclared_project_links_in(
        &WorkspaceSession::new(root),
        root,
        presented,
        manifest,
        declared,
    )
}

fn undeclared_project_links_in(
    session: &WorkspaceSession,
    root: &Path,
    presented: &ProjectName,
    manifest: &Manifest,
    declared: &BTreeSet<String>,
) -> Vec<UndeclaredLink> {
    // An integration that cannot read its settings declares nothing, so no
    // name is provably undeclared while one cannot; its malformed-settings
    // finding is what gets reported.
    if !malformed_settings_at_in(session, root, presented, manifest).is_empty() {
        return Vec::new();
    }
    let mut exempt = declared.clone();
    exempt.extend(disabled_integration_declarations_in(
        session, presented, manifest,
    ));
    let skip = sweep_descent_skip(root);
    let sites = SurfacingSites::of(root);
    let mut found = Vec::new();
    collect_undeclared_links_in(root, root, &sites, presented, &exempt, &skip, &mut found);
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// Names declared by integrations that are turned OFF for this project.
///
/// Held out of the sweep above, and not as a convenience. Disablement already
/// has a channel and a verb: the disabled-integration pass reports and
/// removes what rwv authored, and [`strip_disabled_links`] unsurfaces every
/// one of these names' weave-root links unconditionally, authored or not —
/// but never the file behind a link it did not author, because that is the
/// operator's own content and is often the reason the integration was turned
/// off. A second finding keyed on the link here would print that same path
/// back out under a different remedy and undo the distinction the
/// disabled-integration pass takes care to make.
fn disabled_integration_declarations(
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> BTreeSet<String> {
    disabled_integration_declarations_in(&WorkspaceSession::new(root), project, manifest)
}

fn disabled_integration_declarations_in(
    session: &WorkspaceSession,
    project: &ProjectName,
    manifest: &Manifest,
) -> BTreeSet<String> {
    let builtin = builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
    let files = session.member_files(&OnDisk);
    let detection_cache = detected(&integrations, files, manifest.iter_entries());
    let ctx_base = IntegrationContextBase::new(
        session,
        project,
        &detection_cache,
        manifest.workweave.as_ref(),
    );
    let default_config = IntegrationConfig::default();

    integrations
        .iter()
        .filter(|integration| {
            let config = manifest
                .integrations
                .get(integration.name())
                .unwrap_or(&default_config);
            !crate::integration::is_enabled(**integration, config)
        })
        .flat_map(|integration| {
            let config = manifest
                .integrations
                .get(integration.name())
                .unwrap_or(&default_config);
            let ctx = ctx_base.build_context(config, manifest);
            integration
                .generated_files(&ctx)
                .into_iter()
                .chain(integration.managed_files(&ctx))
                .map(|f| f.into_parts().0)
        })
        .collect()
}

fn collect_undeclared_links_in(
    dir: &Path,
    root: &Path,
    sites: &SurfacingSites,
    presented: &ProjectName,
    declared: &BTreeSet<String>,
    skip: &BTreeSet<std::path::PathBuf>,
    found: &mut Vec<UndeclaredLink>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        if meta.file_type().is_dir() {
            if !sweep_skips(&path, skip) {
                collect_undeclared_links_in(&path, root, sites, presented, declared, skip, found);
            }
            continue;
        }
        if !meta.file_type().is_symlink() {
            continue;
        }
        let Ok(rel_from_root) = path.strip_prefix(root) else {
            continue;
        };
        let rel = crate::path_spelling::weave_relative(rel_from_root);
        if declared.contains(rel.as_str()) {
            continue;
        }
        let Ok(target) = std::fs::read_link(&path) else {
            continue;
        };
        let Some(owner) = surfacing_owner_dir(sites, rel_from_root, &target) else {
            continue;
        };
        if owner != presented.as_str() {
            continue;
        }
        found.push(UndeclaredLink {
            path: path.clone(),
            name: rel,
            target,
            owner,
        });
    }
}

/// Unlink the weave-root symlinks `links` names, and prune directories the
/// removal empties.
///
/// Takes receipts and no root: each link carries the absolute path it was found
/// at, so there is no argument that could redirect this at a different tree, and
/// no path that was not classified. The unlink goes through the typed symlink
/// seam, which removes the link by its own type and never follows it.
pub fn unsurface_undeclared(links: &[UndeclaredLink]) -> anyhow::Result<()> {
    for link in links {
        crate::symlink::remove(&link.path)?;
        if let Some(parent) = link.path.parent() {
            let _ = std::fs::remove_dir(parent);
        }
    }
    Ok(())
}

/// Weave-root symlinks that surface a SHARED name out of a project other than
/// `presented` — the state the two-class rule forbids, and the residue a
/// repair scoped to the presented project would otherwise not see, because
/// nothing that project declares claims those names.
///
/// Sorted by name.
/// Excluded: per-project-named links, which coexist by construction, and the
/// names in `declared`, which the owner-scoped surfacing set already reaches.
fn foreign_shared_name_links(
    links: &RootLinks,
    presented: &ProjectName,
    declared: &BTreeSet<String>,
) -> Vec<ForeignLink> {
    let mut found: Vec<ForeignLink> = Vec::new();
    let entries = match std::fs::read_dir(links.root) {
        Ok(entries) => entries,
        Err(_) => return found,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Ok(target) = std::fs::read_link(&path) else {
            continue;
        };
        let Some(owner) = surfaced_project(&target, name) else {
            continue;
        };
        if &owner == presented || is_project_named(name, &owner) || declared.contains(name) {
            continue;
        }
        found.push(ForeignLink {
            is_rwvs: links.is_rwvs(name, &target),
            name: name.to_string(),
            owner,
        });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// A weave-root link into another project than the root presents.
struct ForeignLink {
    name: String,
    owner: ProjectName,
    is_rwvs: bool,
}

impl ForeignLink {
    fn stays(&self) -> String {
        let Self { name, owner, .. } = self;
        format!(
            "`{name}` leads into project `{owner}`, and rwv has no record of making it; it stays"
        )
    }
}

/// Collect the member-incompatibility findings for `project`'s managed files
/// at weave `root`, against the same project-dir view intent-mode activation
/// authors into.
///
/// A thin binding of
/// [`run_member_incompatibilities`](crate::integration_runner::run_member_incompatibilities)
/// to a weave directory, for callers that hold a `root` + manifest rather than
/// an `IntegrationContextBase` — `rwv update --remote`'s post-MOVE report. `rwv doctor`
/// calls the runner directly with the context base it already built; both reach
/// the same per-integration predicate, so the two surfacings cannot diverge.
///
/// `root` is the weave the caller operated on (primary or a workweave), matching
/// [`activate_intent`] / [`activate_workweave_intent`]. Reports only — nothing
/// here refuses or repairs.
pub fn member_incompatibilities(
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> Vec<crate::integration::Issue> {
    let session = WorkspaceSession::new(root);
    let builtin = builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
    let detection_cache = build_detection_cache(&integrations, root, manifest.iter_entries());
    let ctx_base = IntegrationContextBase::new(
        &session,
        project,
        &detection_cache,
        manifest.workweave.as_ref(),
    );
    crate::integration_runner::run_member_incompatibilities(&integrations, manifest, &ctx_base)
}

/// The files `manifest` has linked at the root as a person wrote them, and which
/// `project` doesn't have.
pub(crate) fn static_files_missing(
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> Vec<crate::integration::Issue> {
    let session = WorkspaceSession::new(root);
    let looked_up_as_asked = std::collections::HashMap::new();
    let ctx_base = IntegrationContextBase::new(
        &session,
        project,
        &looked_up_as_asked,
        manifest.workweave.as_ref(),
    );
    run_checks(&[&crate::integrations::StaticFiles], manifest, &ctx_base)
}

/// Framework-level **Axis-1 surfacing** check: assert that every file in the
/// owner-scoped surfacing union exists at `<root>/<file>` as a symlink that
/// resolves to `projects/<project>/<file>` — the primary's, absolutely, for a
/// primary-sourced file in a workweave.
///
/// It reads the same `generated_files() ∪ managed_files()` union that drives
/// symlink creation (`compute_owned_set`) — it lives in the
/// framework and is byte-identical across all integrations, so it is NOT
/// duplicated into per-integration `verify()` bodies (those own Axis-2 content
/// drift). Any divergence between an integration's declared surfacing set and
/// the on-disk symlinks (manual `rm`, interrupted create, a manifest change
/// that adds a file, enabling an integration in an existing workweave) is
/// invisible to the per-integration verify pass; this closes that gap.
///
/// Emits one `Severity::Warning`, `safe_to_fix=true` `Issue` per missing or
/// mis-resolved symlink. The recovery hatch is `rwv doctor --fix`, which calls
/// [`surface_symlinks`] bound to the weave that was scanned — an Axis-1 gap
/// needs no authoring, and [`activate_intent`] would target primary.
///
/// Expectations mirror [`surface_symlinks`] through the one predicate both
/// consult, so the check expects exactly what the creator makes. A link
/// standing over an absent file therefore reads two
/// ways by declaration rather than by verb: pending for a path a tool writes
/// through it, stale for a path whose file should already be there.
///
/// The expectations are likewise symmetric with what a repair may create: a
/// project the root does not present is expected to surface its
/// per-project-named paths and nothing else, and the project the root DOES
/// present is additionally expected to hold every shared name at the root,
/// including names it does not itself declare.
pub fn verify_surfacing(
    project_vcs: &dyn Vcs,
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> Vec<crate::integration::Issue> {
    use crate::integration::{Issue, IssueKind, IssueSource, Severity};

    let session = WorkspaceSession::new(root);
    let links = RootLinks::of(root, Some(project));
    let presents_project = observe_root(root)
        .as_ref()
        .and_then(RootObservation::presented_project)
        == Some(project);
    let owned = compute_owned_set_in(&session, project, manifest, &|_| false);
    let mut issues = Vec::new();

    if presents_project {
        let declared: BTreeSet<String> = owned.keys().cloned().collect();
        let recorded =
            crate::owned_state::surfaced_links(&project_dir(root, project)).unwrap_or_default();
        for link in undeclared_project_links_in(&session, root, project, manifest, &declared) {
            if recorded.contains(link.name()) {
                issues.push(Issue {
                    source: IssueSource::Core,
                    severity: Severity::Warning,
                    message: format!(
                        "surfacing: `{}` is a weave-root link rwv surfaced into project `{}` \
                         at a name `{}` no longer declares (it resolves to {}). `{}`, or the \
                         next verb that surfaces this project, removes it; the file it points \
                         at is untouched.",
                        link.name(),
                        link.owner(),
                        project,
                        link.quoted_target(),
                        crate::workspace::rwv_line(root, "doctor --fix")
                    )
                    .into(),
                    kind: IssueKind::Surfacing,
                    safe_to_fix: true,
                });
                continue;
            }
            issues.push(Issue {
                source: IssueSource::Core,
                severity: Severity::Warning,
                message: format!(
                    "surfacing: `{}` is a weave-root link into project `{}` at a name \
                     `{}` no longer declares (it resolves to {}). Not auto-fixed: on \
                     disk this is indistinguishable from a link you made by hand at the \
                     same shape, so `rwv doctor --fix` leaves it. Remove it with \
                     `{}`, which removes exactly the links reported here and nothing else; \
                     the file it points at is untouched either way.",
                    link.name(),
                    link.owner(),
                    project,
                    link.quoted_target(),
                    crate::workspace::rwv_line(root, "materialize --remove-undeclared-links")
                )
                .into(),
                kind: IssueKind::Surfacing,
                safe_to_fix: false,
            });
        }
        for link in foreign_shared_name_links(&links, project, &declared) {
            let ForeignLink { name, owner, .. } = &link;
            issues.push(Issue {
                source: IssueSource::Core,
                severity: Severity::Warning,
                message: match link.is_rwvs {
                    true => format!(
                        "surfacing: `{name}` resolves into project `{owner}` while the weave root \
                         presents `{project}` (shared names follow the root's project; safe to \
                         --fix)"
                    ),
                    false => format!("surfacing: {}", link.stays()),
                }
                .into(),
                kind: IssueKind::Surfacing,
                safe_to_fix: link.is_rwvs,
            });
        }
    }

    for (file, entry) in &owned {
        if !presents_project && !is_project_named(file, project) {
            continue;
        }
        let Some(planned) = links.sites.link(root, project, file, entry.copy) else {
            continue;
        };
        let source = &planned.source;
        let source_missing = link_waits_for_its_source(entry, source.exists());
        let integration = &entry.integration;

        let link = surfaced_link(root, file);
        let expected_target = &planned.target;

        let link_meta = match link.symlink_metadata() {
            Ok(m) => m,
            Err(_) => {
                // Mirror the create path: a file whose source is absent in a
                // workweave is intentionally not surfaced, so an absent
                // symlink is not flagged.
                if source_missing {
                    continue;
                }
                issues.push(Issue {
                    source: IssueSource::integration(integration),
                    severity: Severity::Warning,
                    message: format!(
                        "surfacing: `{file}` is not surfaced (no symlink at `{}`; safe to --fix)",
                        link.display()
                    )
                    .into(),
                    kind: IssueKind::Surfacing,
                    safe_to_fix: true,
                });
                continue;
            }
        };

        if planned.adopts_root_writes(entry) && link_meta.is_file() {
            let judged = match crate::root_write::read(root, project, file) {
                Ok(None) => None,
                Ok(Some(write)) => Some(
                    write
                        .verdict(project_vcs, root)
                        .map(|verdict| (verdict, write)),
                ),
                Err(e) => Some(Err(e)),
            };
            if let Some(judged) = judged {
                let (severity, message, safe_to_fix) = match judged {
                    Ok((crate::root_write::Verdict::Adopt(_), write)) => {
                        (Severity::Warning, write.unadopted_message(root), true)
                    }
                    Ok((crate::root_write::Verdict::Conflict, write)) => {
                        (Severity::Warning, write.conflict_message(root), false)
                    }
                    Err(e) => (
                        Severity::Error,
                        format!(
                            "`{file}` at the weave root is a real file where its link belongs, \
                             and whether taking it into the project loses anything could not be \
                             determined: {e:#}"
                        ),
                        false,
                    ),
                };
                issues.push(Issue {
                    source: IssueSource::integration(integration),
                    severity,
                    message: format!("surfacing: {message}").into(),
                    kind: IssueKind::Surfacing,
                    safe_to_fix,
                });
                continue;
            }
        }

        if !link_meta.file_type().is_symlink() {
            // A regular file/dir sits where the surfacing symlink should be.
            // This is a real, hand-held divergence — surface it, but flag it
            // as not-safe-to-fix so doctor --fix never clobbers user content
            // sitting at the surfacing path.
            issues.push(Issue {
                source: IssueSource::integration(integration),
                severity: Severity::Warning,
                message: format!(
                    "surfacing: `{file}` is not a symlink (a real file/dir occupies `{}`; \
                     not auto-fixed)",
                    link.display()
                )
                .into(),
                kind: IssueKind::Surfacing,
                safe_to_fix: false,
            });
            continue;
        }

        match std::fs::read_link(&link) {
            Ok(actual) if actual == *expected_target => {
                if source_missing {
                    issues.push(Issue {
                        source: IssueSource::integration(integration),
                        severity: Severity::Warning,
                        message: format!(
                            "surfacing: `{file}` is surfaced but its source no longer exists \
                             at `{}` (stale symlink; safe to --fix)",
                            source.display()
                        )
                        .into(),
                        kind: IssueKind::Surfacing,
                        safe_to_fix: true,
                    });
                }
            }
            Ok(actual) => {
                let replaceable = links.is_rwvs(file, &actual);
                issues.push(Issue {
                    source: IssueSource::integration(integration),
                    severity: Severity::Warning,
                    message: format!(
                        "surfacing: `{file}` symlink resolves to `{}` (expected `{}`; {})",
                        actual.display(),
                        expected_target.display(),
                        if replaceable {
                            "safe to --fix".to_owned()
                        } else {
                            format!(
                                "not rwv's surfacing link, so not auto-fixed; remove it and `{}` \
                                 makes the expected one",
                                crate::workspace::rwv_line(root, "doctor --fix")
                            )
                        }
                    )
                    .into(),
                    kind: IssueKind::Surfacing,
                    safe_to_fix: replaceable,
                });
            }
            Err(e) => {
                issues.push(Issue {
                    source: IssueSource::integration(integration),
                    severity: Severity::Warning,
                    message: format!(
                        "surfacing: `{file}` symlink unreadable at `{}` ({e:#}; safe to --fix)",
                        link.display()
                    )
                    .into(),
                    kind: IssueKind::Surfacing,
                    safe_to_fix: true,
                });
            }
        }
    }

    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integration::{Issue, IssueKind, IssueSource};
    use crate::owned_state::stamp_owned_digest;
    use crate::vcs::project_vcs;

    /// Windows reads `/` as a separator but `Path::join` keeps one it is
    /// handed, so a declared name pushed whole spells `C:\w\.cargo/config.toml`.
    #[cfg(windows)]
    #[test]
    fn a_surfaced_file_joined_onto_a_native_root_holds_no_slash() {
        let root = Path::new(r"C:\w");
        let project = ProjectName::new("web").unwrap();
        let sites = SurfacingSites {
            primary: PrimaryProjects::Here,
            workweave_links: BTreeSet::new(),
        };
        let planned = sites
            .link(root, &project, ".cargo/config.toml", SurfacedCopy::Weave)
            .unwrap();
        assert_eq!(
            planned.source.as_os_str(),
            r"C:\w\projects\web\.cargo\config.toml"
        );
        assert_eq!(
            planned.target.as_os_str(),
            r"..\projects\web\.cargo\config.toml"
        );
        assert_eq!(
            surfaced_link(root, ".cargo/config.toml").as_os_str(),
            r"C:\w\.cargo\config.toml"
        );
    }

    fn issue(integration: &str, severity: Severity, message: &str) -> Issue {
        Issue {
            source: IssueSource::integration(integration),
            severity,
            message: message.into(),
            kind: IssueKind::ToolMissing,
            safe_to_fix: true,
        }
    }

    #[test]
    fn report_and_check_no_issues_returns_ok() {
        assert!(report_and_check_activation_issues(&[]).is_ok());
    }

    #[test]
    fn report_and_check_warnings_only_returns_ok() {
        let issues = vec![issue("npm", Severity::Warning, "w1")];
        assert!(report_and_check_activation_issues(&issues).is_ok());
    }

    #[test]
    fn report_and_check_any_error_bails() {
        // B2: a single integration error must bail BEFORE the caller starts
        // touching symlinks. Logging-and-continuing leaves .rwv-active set
        // without the integration's outputs — Ousterhout: don't define
        // errors away by silently degrading.
        let issues = vec![
            issue("cargo", Severity::Warning, "w"),
            issue("npm", Severity::Error, "boom"),
        ];
        let err = report_and_check_activation_issues(&issues).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("1 integration error") && msg.contains("before any symlinks"),
            "expected aggregate error message about integration errors, got: {msg}"
        );
    }

    #[test]
    fn report_and_check_multiple_errors_aggregate_in_message() {
        let issues = vec![
            issue("a", Severity::Error, "e1"),
            issue("b", Severity::Error, "e2"),
            issue("c", Severity::Warning, "w"),
        ];
        let err = report_and_check_activation_issues(&issues).unwrap_err();
        assert!(err.to_string().contains("2 integration error"));
    }

    // -----------------------------------------------------------------------
    // Repair-verb naming
    // -----------------------------------------------------------------------

    #[test]
    fn hook_that_failed_while_running_names_doctor_fix() {
        // Partial-activation errors (from install hooks like `npm install`,
        // `cargo generate-lockfile`) must name `rwv doctor --fix` as the
        // repair verb — re-running activate does NOT re-run hooks and cannot
        // self-heal. This test asserts the house pattern:
        //   state → verb → escape hatch.
        //
        // Scoped to a hook that ran and failed, which is the only cause that
        // reaches this reporter: `refuse_hooks_over_malformed_settings` takes
        // the settings-parse cause before any hook is called, and re-running
        // the generators repairs nothing there.
        let issues = vec![issue("cargo", Severity::Error, "generate-lockfile failed")];
        let err = report_and_check_activate_hook_issues(&issues).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("doctor --fix"),
            "partial-activation error must name `rwv doctor --fix` as the repair verb; \
             got: {msg}"
        );
        assert!(
            msg.contains("partially activated"),
            "partial-activation error must describe the state; got: {msg}"
        );
    }

    /// A weave whose one project hands `[integrations.cargo-workspace]` the
    /// given body, ready for a context-mode activation with the hooks live.
    fn make_cargo_settings_workspace(settings_body: &str) -> tempfile::TempDir {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("github")).unwrap();
        let project_dir = root.join("projects").join("demo");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(
            project_dir.join(Manifest::FILE_NAME),
            format!("[repositories]\n\n[integrations.cargo-workspace]\n{settings_body}\n"),
        )
        .unwrap();
        std::fs::write(root.join(".rwv-active"), "demo\n").unwrap();
        tmp
    }

    fn activate_context_with_hooks(root: &Path) -> anyhow::Result<Vec<SkippedEffect>> {
        activate_at(
            root,
            &crate::manifest::ProjectName::new("demo").unwrap(),
            None,
            ActivationMode::Context,
        )
    }

    #[test]
    fn settings_that_do_not_parse_send_the_operator_to_the_manifest() {
        // The command operators run takes the context path, whose check and
        // verify passes report and continue. Reaching the hooks with a block
        // that yielded no settings means a raw bail captured as a generic hook
        // failure, and the repair that capture advises — regenerate, re-run the
        // hooks — has to read the block it just failed to read. So the outcome
        // asserted here is the operator-facing one: the run names the verb that
        // fixes it and never names the regeneration that cannot.
        let tmp = make_cargo_settings_workspace("exclude = \"not-a-list\"");
        let err = activate_context_with_hooks(tmp.path()).unwrap_err();
        let msg = err.to_string();

        // The prohibition first, so that whatever removes the guard is reported
        // against the sentence the operator must never see rather than against
        // whichever positive assertion happens to be listed above it.
        assert!(
            !msg.contains("doctor --fix"),
            "a regeneration cannot read a block that does not parse, so the \
             operator must not be sent to one; got: {msg}"
        );
        assert!(
            msg.contains("rwv integration set <name> <key> <value>") && msg.contains("--unset"),
            "the remedy is a change to the manifest, and the operator has to be \
             told the verb that makes it; got: {msg}"
        );
        assert!(
            msg.contains("install hooks were not run"),
            "the run must say the hooks were withheld, not that they failed; \
             got: {msg}"
        );

        // The same weave with a well-formed block activates: what the arm above
        // captured is the settings, not a fixture this activation cannot run
        // against at all.
        let control = make_cargo_settings_workspace("exclude = []");
        activate_context_with_hooks(control.path()).unwrap();
    }

    // -----------------------------------------------------------------------
    // relative_symlink_target
    // -----------------------------------------------------------------------

    #[test]
    fn relative_target_top_level_is_projects_project_file() {
        let t = relative_symlink_target(
            &crate::manifest::ProjectName::new("web-app").unwrap(),
            ".claude",
        );
        assert_eq!(t, Path::new("projects/web-app/.claude"));
    }

    #[test]
    fn relative_target_nested_prepends_parent_dirs() {
        // .cargo/config.toml lives one dir deep, so the link must climb out once.
        let t = relative_symlink_target(
            &crate::manifest::ProjectName::new("p").unwrap(),
            ".cargo/config.toml",
        );
        assert_eq!(t, Path::new("../projects/p/.cargo/config.toml"));
    }

    // -----------------------------------------------------------------------
    // surface_symlinks + verify_surfacing (Axis-1 surfacing)
    // -----------------------------------------------------------------------

    /// Build a workspace on disk with one project whose static-files
    /// integration declares `files`. Each declared file is created in the
    /// project directory with placeholder content. Returns the workspace root.
    fn make_surfacing_workspace(files: &[&str]) -> (tempfile::TempDir, ProjectName) {
        make_surfacing_workspace_authoring(files, files)
    }

    /// Like [`make_surfacing_workspace`] but `declared` are the files the
    /// static-files integration declares (the surfacing union) while only
    /// `authored` are actually written into the project dir. A declared-but-
    /// not-authored file models a source that does not exist on disk (e.g. a
    /// lockfile not yet generated) — without resorting to a destructive
    /// `remove_file` in test code (the codebase keeps deletes out of `src/`
    /// test modules; see the destructive-ops tripwire).
    fn make_surfacing_workspace_authoring(
        declared: &[&str],
        authored: &[&str],
    ) -> (tempfile::TempDir, ProjectName) {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        // Registry marker dir so WorkspaceSession scans cleanly.
        std::fs::create_dir_all(root.join("github")).unwrap();
        let project = write_surfacing_project(root, "web-app", declared, authored);

        // A primary root that presents this project. Shared names follow the
        // pointer, so without it every surfacing call below would be scoped to
        // a project the root does not present.
        std::fs::write(root.join(".rwv-active"), format!("{project}\n")).unwrap();

        (tmp, project)
    }

    /// Write a second project into an existing fixture root, so a test can
    /// scope surfacing to a project the root does not present.
    fn write_surfacing_project(
        root: &Path,
        project: &str,
        declared: &[&str],
        authored: &[&str],
    ) -> ProjectName {
        let project_dir = root.join("projects").join(project);
        std::fs::create_dir_all(&project_dir).unwrap();

        let files_list = declared
            .iter()
            .map(|f| format!("\"{f}\""))
            .collect::<Vec<_>>()
            .join(", ");
        // Disable the default-enabled integrations that declare files
        // unconditionally (vscode-workspace surfaces `<project>.code-workspace`,
        // go-work surfaces `go.work.sum`) so the surfacing union under test is
        // exactly the static-files set we declare. The surfacing machinery is
        // integration-agnostic; isolating one integration keeps the asserts
        // deterministic.
        let manifest_toml = format!(
            "[repositories]\n\
             \n\
             [integrations.static-files]\n\
             enabled = true\n\
             files = [{files_list}]\n\
             \n\
             [integrations.vscode-workspace]\n\
             enabled = false\n\
             \n\
             [integrations.go-work]\n\
             enabled = false\n"
        );
        std::fs::write(project_dir.join(Manifest::FILE_NAME), &manifest_toml).unwrap();

        // Author the requested files in the project dir so they can be surfaced.
        for f in authored {
            let p = project_dir.join(f);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&p, format!("content of {f}\n")).unwrap();
        }

        ProjectName::new(project).unwrap()
    }

    fn load_manifest(root: &Path, project: &ProjectName) -> Manifest {
        let path = root
            .join("projects")
            .join(project.as_str())
            .join(Manifest::FILE_NAME);
        Manifest::from_path(&path).unwrap()
    }

    /// Link `files` at the root as surfacing would, out of `project`.
    fn link_as_surfaced(root: &Path, project: &str, files: &[&str]) {
        for file in files {
            let link = root.join(file);
            std::fs::create_dir_all(link.parent().unwrap()).unwrap();
            crate::symlink::create(
                &relative_symlink_target(&ProjectName::new(project).unwrap(), file),
                &link,
                LinkTarget::File,
            )
            .unwrap();
        }
    }

    fn read_links(root: &Path, files: &[&str]) -> Vec<Option<std::path::PathBuf>> {
        files
            .iter()
            .map(|file| std::fs::read_link(root.join(file)).ok())
            .collect()
    }

    fn surfaced(root: &Path, project: &ProjectName) -> Vec<String> {
        let (vcs, manifest) = (project_vcs(), load_manifest(root, project));
        let mode = SurfacingMode::Repair;
        surface_with_notices(vcs.as_ref(), root, project, &manifest, mode).unwrap()
    }

    #[test]
    fn what_a_person_put_where_links_belong_stays_and_every_other_link_is_made() {
        let theirs = ["CLAUDE.md", "notes", "shared.md", "theirs.md"];
        let declared = [&theirs[..], &[".claude", "AGENTS.md", "gone.md"]].concat();
        let (tmp, project) = make_surfacing_workspace(&declared);
        let root = tmp.path();
        write_surfacing_project(root, "other", &["shared.md"], &["shared.md", "theirs.md"]);
        link_as_surfaced(root, "gone", &["gone.md"]);
        link_as_surfaced(root, "other", &["shared.md", "theirs.md"]);
        std::fs::write(root.join("CLAUDE.md"), "mine\n").unwrap();
        std::fs::create_dir(root.join("notes")).unwrap();
        let before = read_links(root, &theirs);

        let said = surfaced(root, &project).join("\n");

        for name in theirs {
            assert!(said.contains(&format!("`{name}` is not linked")), "{said}");
        }
        assert_eq!(read_links(root, &theirs), before);
        assert_eq!(
            std::fs::read_to_string(root.join("CLAUDE.md")).unwrap(),
            "mine\n"
        );
        for name in [".claude", "AGENTS.md", "gone.md"] {
            let link = std::fs::read_link(root.join(name)).unwrap();
            assert_eq!(link, Path::new("projects/web-app").join(name));
        }
    }

    #[test]
    fn a_link_rwv_noted_in_another_project_is_replaced_and_one_it_did_not_stays_named() {
        let (tmp, project) = make_surfacing_workspace(&["shared.md"]);
        let root = tmp.path();
        let files = ["mine.md", "shared.md", "was.md"];
        write_surfacing_project(root, "other", &files, &files);
        link_as_surfaced(root, "other", &files);
        let noted = ["shared.md", "was.md"].map(str::to_owned).into();
        crate::owned_state::record_surfaced_links(&root.join("projects/other"), noted).unwrap();

        let said = surfaced(root, &project);

        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].contains("`mine.md` leads into project `other`"),
            "{said:?}"
        );
        let links =
            ["mine.md", "shared.md", "was.md"].map(|name| read_links(root, &[name]).remove(0));
        let into = |at: &str| Some(std::path::PathBuf::from(at));
        assert_eq!(
            links,
            [
                into("projects/other/mine.md"),
                into("projects/web-app/shared.md"),
                None
            ]
        );
    }

    #[test]
    fn a_file_where_a_directory_of_links_belongs_is_named_and_stays() {
        let (tmp, project) = make_surfacing_workspace(&[".cargo/config.toml"]);
        let root = tmp.path();
        std::fs::write(root.join(".cargo"), "a file\n").unwrap();

        let said = surfaced(root, &project).join("\n");

        let at = format!("{} (a file)", root.join(".cargo").display());
        assert!(said.contains(&at), "{said}");
        assert!(root.join(".cargo").is_file());
    }

    #[test]
    fn a_file_ancestor_is_the_occupant_whichever_error_the_platform_reports() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join(".cargo"), "a file\n").unwrap();
        let link = root.join(".cargo/config.toml");

        for kind in [
            std::io::ErrorKind::NotFound,
            std::io::ErrorKind::NotADirectory,
        ] {
            assert!(
                matches!(
                    unreadable_slot(root, &link, kind),
                    LinkSlot::Occupied(ref at) if *at == root.join(".cargo")
                ),
                "{kind:?} under a file did not name the file"
            );
        }
    }

    #[test]
    fn a_path_missing_under_directories_is_clear() {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("projects/old/.claude")).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("projects/old/.claude", root.join(".claude")).unwrap();
            std::os::unix::fs::symlink("projects/gone/.agents", root.join(".agents")).unwrap();
        }

        for missing in ["notes.md", "sub/notes.md", ".claude/x.md", ".agents/x.md"] {
            assert!(
                matches!(
                    unreadable_slot(root, &root.join(missing), std::io::ErrorKind::NotFound),
                    LinkSlot::Clear
                ),
                "{missing} was read as occupied"
            );
        }
    }

    /// Mode bits only obstruct an unprivileged process, and these tests assert
    /// on the obstruction.
    #[cfg(unix)]
    fn read_only(dir: &Path) -> std::fs::Permissions {
        use std::os::unix::fs::PermissionsExt;
        let writable = std::fs::metadata(dir).unwrap().permissions();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        writable
    }

    #[test]
    #[cfg(unix)]
    fn a_link_already_at_its_target_is_left_alone() {
        // Observed through a directory nothing may be unlinked from: a pass
        // that re-made the link would have to.
        let (tmp, project) = make_surfacing_workspace(&["sub/notes.md"]);
        let root = tmp.path();
        link_as_surfaced(root, project.as_str(), &["sub/notes.md"]);
        let writable = read_only(&root.join("sub"));

        let result = surface_symlinks(
            project_vcs().as_ref(),
            root,
            &project,
            &load_manifest(root, &project),
            SurfacingMode::Repair,
        );
        std::fs::set_permissions(root.join("sub"), writable).unwrap();

        result.expect("a link already at its target needs no write to stay surfaced");
        assert_eq!(
            std::fs::read_link(root.join("sub/notes.md")).unwrap(),
            Path::new("../projects/web-app/sub/notes.md")
        );
    }

    #[test]
    #[cfg(unix)]
    fn a_failure_after_links_moved_puts_them_back() {
        // No occupant, so the pass starts: `.claude` is replaced, then the
        // link under the read-only `sub/` cannot be made.
        let (tmp, project) = make_surfacing_workspace(&[".claude", "sub/notes.md"]);
        let root = tmp.path();
        link_as_surfaced(root, "old-app", &[".claude"]);
        std::fs::create_dir(root.join("sub")).unwrap();
        let writable = read_only(&root.join("sub"));

        let result = surface_symlinks(
            project_vcs().as_ref(),
            root,
            &project,
            &load_manifest(root, &project),
            SurfacingMode::Repair,
        );
        std::fs::set_permissions(root.join("sub"), writable).unwrap();

        assert!(result.is_err(), "the obstruction must stop the pass");
        assert_eq!(
            std::fs::read_link(root.join(".claude")).unwrap(),
            Path::new("projects/old-app/.claude"),
            "the link the pass replaced before failing must be put back"
        );
    }

    #[cfg(windows)]
    #[test]
    fn an_absolute_link_target_keeps_its_backslashes_and_a_relative_one_takes_slashes() {
        assert_eq!(
            quoted_link_target(Path::new(r"C:\primary\projects\p\a.md")),
            r"`C:\primary\projects\p\a.md`"
        );
        assert_eq!(
            quoted_link_target(Path::new(r"projects\p\a.md")),
            "`projects/p/a.md`"
        );
    }

    #[test]
    fn a_sweep_descends_into_a_nested_directory_named_like_a_registry() {
        // `github` and `projects` are the registry and the project tree only
        // at the top of the weave.
        let (tmp, project) = make_surfacing_workspace(&["docs/github/notes.md"]);
        let root = tmp.path();
        link_as_surfaced(root, project.as_str(), &["docs/github/notes.md"]);
        link_as_surfaced(root, project.as_str(), &["docs/projects/notes.md"]);

        let issues = verify_surfacing(
            project_vcs().as_ref(),
            root,
            &project,
            &load_manifest(root, &project),
        );
        assert!(
            issues
                .iter()
                .any(|issue| issue.message.to_string().contains("docs/projects/notes.md")),
            "an undeclared link under a nested `projects/` must be reported: {issues:?}"
        );

        unsurface_names(root, &["docs/github/notes.md".to_string()]).unwrap();
        assert!(
            root.join("docs/github/notes.md")
                .symlink_metadata()
                .is_err(),
            "a declared link under a nested `github/` must be swept"
        );
    }

    #[test]
    fn a_sweep_still_stops_at_a_top_level_registry_directory() {
        let (tmp, _project) = make_surfacing_workspace(&[".claude"]);
        let root = tmp.path();
        link_as_surfaced(root, "web-app", &["github/acme/notes.md"]);

        unsurface_names(root, &["github/acme/notes.md".to_string()]).unwrap();

        assert!(root
            .join("github/acme/notes.md")
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink()));
    }

    #[test]
    fn a_sweep_prunes_only_directories_it_emptied() {
        let (tmp, project) = make_surfacing_workspace(&[".cargo/config.toml"]);
        let root = tmp.path();
        link_as_surfaced(root, project.as_str(), &[".cargo/config.toml"]);
        std::fs::create_dir(root.join("scratch")).unwrap();

        unsurface_names(root, &[".cargo/config.toml".to_string()]).unwrap();

        assert!(
            root.join("scratch").is_dir(),
            "an empty directory the sweep removed nothing from is the operator's"
        );
        assert!(
            root.join(".cargo").symlink_metadata().is_err(),
            "the directory the removal emptied goes with it"
        );
    }

    #[test]
    fn a_restore_point_puts_back_what_a_regeneration_changed() {
        let (tmp, project) = make_surfacing_workspace(&[".claude"]);
        let root = tmp.path();
        let dir = project_dir(root, &project);
        let manifest = load_manifest(root, &project);
        let mut edited = manifest.clone();
        edited.integrations.insert(
            "static-files".to_string(),
            toml::from_str("enabled = true\nfiles = [\".claude\", \"nested/new.md\"]").unwrap(),
        );
        let manifest_before = std::fs::read(dir.join(Manifest::FILE_NAME)).unwrap();

        let restore_point = RestorePoint::take(root, &project, &[&manifest, &edited]).unwrap();
        Manifest::edit_file(&dir.join(Manifest::FILE_NAME), |m| *m = edited.clone()).unwrap();
        std::fs::create_dir(dir.join("nested")).unwrap();
        std::fs::write(dir.join("nested/new.md"), "made by the failed run\n").unwrap();
        std::fs::write(dir.join(".claude"), "rewritten\n").unwrap();

        assert!(restore_point.restore().is_empty());

        assert_eq!(
            std::fs::read(dir.join(Manifest::FILE_NAME)).unwrap(),
            manifest_before
        );
        assert_eq!(
            std::fs::read_to_string(dir.join(".claude")).unwrap(),
            "content of .claude\n"
        );
        assert!(
            !dir.join("nested").exists(),
            "a file the run created goes, with the directory made for it"
        );
    }

    #[test]
    fn a_restore_point_puts_back_the_ledger_a_regeneration_restamped() {
        let (tmp, project) = make_surfacing_workspace(&[".claude"]);
        let root = tmp.path();
        let dir = project_dir(root, &project);
        let manifest = load_manifest(root, &project);
        stamp_owned_digest(&dir, "Cargo.lock", b"accepted\n").unwrap();
        let before = ledger_path(&dir).read().unwrap();

        let restore_point = RestorePoint::take(root, &project, &[&manifest]).unwrap();
        stamp_owned_digest(&dir, "Cargo.lock", b"regenerated\n").unwrap();
        stamp_owned_digest(&dir, "package-lock.json", b"new\n").unwrap();
        assert_ne!(ledger_path(&dir).read().unwrap(), before);

        assert!(restore_point.restore().is_empty());

        assert_eq!(ledger_path(&dir).read().unwrap(), before);
    }

    #[test]
    fn a_restore_point_removes_a_ledger_the_regeneration_created() {
        let (tmp, project) = make_surfacing_workspace(&[".claude"]);
        let root = tmp.path();
        let dir = project_dir(root, &project);
        let manifest = load_manifest(root, &project);
        assert!(!ledger_path(&dir).exists());

        let restore_point = RestorePoint::take(root, &project, &[&manifest]).unwrap();
        stamp_owned_digest(&dir, "Cargo.lock", b"regenerated\n").unwrap();
        assert!(ledger_path(&dir).exists());

        assert!(restore_point.restore().is_empty());

        assert!(!ledger_path(&dir).exists());
    }

    #[test]
    fn a_restore_point_names_the_files_it_could_not_put_back() {
        let (tmp, project) = make_surfacing_workspace(&[".claude"]);
        let root = tmp.path();
        let dir = project_dir(root, &project);
        let manifest = load_manifest(root, &project);
        stamp_owned_digest(&dir, "Cargo.lock", b"accepted\n").unwrap();
        let manifest_path = dir.join(Manifest::FILE_NAME);

        let restore_point = RestorePoint::take(root, &project, &[&manifest]).unwrap();
        for held in [manifest_path.clone(), dir.join(".rwv-owned-digests")] {
            std::fs::remove_file(&held).unwrap();
            std::fs::create_dir(&held).unwrap();
        }

        let unrestored = restore_point.restore();

        let named: Vec<String> = unrestored.iter().map(|held| held.to_string()).collect();
        assert_eq!(
            named,
            vec![
                ledger_path(&dir).to_string(),
                manifest_path.display().to_string()
            ]
        );
        assert_eq!(
            unrestored
                .iter()
                .map(|held| held.is_file_at(&manifest_path))
                .collect::<Vec<_>>(),
            vec![false, true],
            "only the plain file is the manifest; the ledger is a state file"
        );
    }

    #[test]
    fn a_directory_source_is_surfaced() {
        // `.beads` and `.claude` are surfaced directories in a real weave, and
        // Windows creates a link to a directory with a different call than a
        // link to a file.
        let (tmp, project) = make_surfacing_workspace_authoring(&[".claude"], &[]);
        let root = tmp.path();
        let claude = project_dir(root, &project).join(".claude");
        std::fs::create_dir_all(claude.join("agents")).unwrap();
        std::fs::write(claude.join("agents").join("a.md"), "x").unwrap();
        let manifest = load_manifest(root, &project);

        surface_symlinks(
            project_vcs().as_ref(),
            root,
            &project,
            &manifest,
            SurfacingMode::Repair,
        )
        .unwrap();

        let link = root.join(".claude");
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(
            link.join("agents").join("a.md").is_file(),
            "the link must resolve as a directory"
        );
    }

    #[test]
    fn surface_then_verify_is_clean() {
        let (tmp, project) = make_surfacing_workspace(&[".claude"]);
        let root = tmp.path();
        let manifest = load_manifest(root, &project);

        surface_symlinks(
            project_vcs().as_ref(),
            root,
            &project,
            &manifest,
            SurfacingMode::Repair,
        )
        .unwrap();

        // The symlink exists at the root and resolves to the project copy.
        let link = root.join(".claude");
        let meta = link.symlink_metadata().unwrap();
        assert!(meta.file_type().is_symlink(), ".claude should be a symlink");
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            Path::new("projects/web-app/.claude")
        );

        // verify_surfacing reports nothing — surfacing matches the union.
        let issues = verify_surfacing(project_vcs().as_ref(), root, &project, &manifest);
        assert!(
            issues.is_empty(),
            "expected clean surfacing, got: {issues:?}"
        );
    }

    #[test]
    fn verify_flags_missing_symlink_safe_to_fix() {
        // The motivating case: the union gained a file (e.g. static-files set
        // gained `.claude`) but the symlink was never created in this weave.
        let (tmp, project) = make_surfacing_workspace(&[".claude"]);
        let root = tmp.path();
        let manifest = load_manifest(root, &project);

        // Do NOT surface — the symlink is absent.
        let issues = verify_surfacing(project_vcs().as_ref(), root, &project, &manifest);
        assert_eq!(issues.len(), 1, "expected one missing-surfacing issue");
        let issue = &issues[0];
        assert_eq!(issue.source, IssueSource::integration("static-files"));
        assert_eq!(issue.severity, Severity::Warning);
        assert!(issue.safe_to_fix, "missing symlink is safe to --fix");
        assert!(
            issue.message.to_string().contains(".claude")
                && issue.message.to_string().contains("not surfaced"),
            "message should name the file and the gap: {}",
            issue.message
        );
    }

    #[test]
    fn verify_flags_mis_resolved_symlink() {
        let (tmp, project) = make_surfacing_workspace(&[".claude"]);
        let root = tmp.path();
        let manifest = load_manifest(root, &project);

        // Place a symlink that points somewhere wrong (the owner would have
        // produced `projects/web-app/.claude`). Construct the bad state
        // directly rather than surface-then-delete.
        // Nothing follows this link — `verify_surfacing` reads it with
        // `symlink_metadata` and `read_link` — so the kind is immaterial here
        // and takes the absent-target rule.
        crate::symlink::create(
            Path::new("projects/other/.claude"),
            &root.join(".claude"),
            LinkTarget::File,
        )
        .unwrap();

        let issues = verify_surfacing(project_vcs().as_ref(), root, &project, &manifest);
        assert_eq!(issues.len(), 1);
        assert!(issues[0].safe_to_fix);
        assert!(
            issues[0].message.to_string().contains("resolves to")
                && issues[0].message.to_string().contains("expected"),
            "mis-resolved message should name actual + expected: {}",
            issues[0].message
        );
    }

    #[test]
    fn verify_flags_non_symlink_as_user_held() {
        // A real file sitting at the surfacing path is hand-held content — the
        // owner-scoped removal never touches non-symlinks, so re-surfacing
        // can't repair it. Flag it not-safe-to-fix so --fix won't claim a fix.
        let (tmp, project) = make_surfacing_workspace(&[".claude"]);
        let root = tmp.path();
        let manifest = load_manifest(root, &project);

        std::fs::write(root.join(".claude"), "i am a real file\n").unwrap();

        let issues = verify_surfacing(project_vcs().as_ref(), root, &project, &manifest);
        assert_eq!(issues.len(), 1);
        assert!(
            !issues[0].safe_to_fix,
            "a real file at the surfacing path must not be auto-fixed"
        );
        assert!(issues[0].message.to_string().contains("not a symlink"));
    }

    #[test]
    fn fix_path_re_surfaces_missing_symlink() {
        // End-to-end of the --fix primitive: detect missing → re-surface →
        // verify clean. This is what doctor --fix calls in a workweave.
        let (tmp, project) = make_surfacing_workspace(&[".claude"]);
        let root = tmp.path();
        let manifest = load_manifest(root, &project);

        // Start from the un-surfaced (missing) state — the symlink was never
        // created in this weave (manifest gained the file after create, or a
        // manual rm). The check flags it.
        assert_eq!(
            verify_surfacing(project_vcs().as_ref(), root, &project, &manifest).len(),
            1
        );

        // The fix primitive (NOT activate_intent) creates the symlink.
        surface_symlinks(
            project_vcs().as_ref(),
            root,
            &project,
            &manifest,
            SurfacingMode::Repair,
        )
        .unwrap();
        assert!(
            verify_surfacing(project_vcs().as_ref(), root, &project, &manifest).is_empty(),
            "re-surfacing should clear the missing-symlink finding"
        );
    }

    #[test]
    fn surface_does_not_write_rwv_active() {
        // The factored primitive is step-2 ONLY: it must not perform step-1
        // project SELECTION (.rwv-active write), which is a primary-only
        // concept and must not be dragged into a workweave. Surfacing a
        // project the root does NOT present is where a selection write would
        // be visible, and Select is the mode that would license one.
        let (tmp, project) = make_surfacing_workspace(&[".claude"]);
        let root = tmp.path();
        let other = write_surfacing_project(root, "other-app", &[".claude"], &[".claude"]);
        let manifest = load_manifest(root, &other);

        surface_symlinks(
            project_vcs().as_ref(),
            root,
            &other,
            &manifest,
            SurfacingMode::Select,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join(".rwv-active"))
                .unwrap()
                .trim(),
            project.as_str(),
            "surface_symlinks must not write .rwv-active (that is step-1 selection)"
        );
    }

    /// A declared file written at its source, with no source yet, is not
    /// expected to be surfaced anywhere — the answer no longer depends on
    /// which verb is asking.
    #[test]
    fn verify_does_not_expect_a_link_for_a_source_that_is_not_there() {
        let (tmp, project) = make_surfacing_workspace_authoring(&[".claude"], &[]);
        let root = tmp.path();
        let manifest = load_manifest(root, &project);

        assert!(verify_surfacing(project_vcs().as_ref(), root, &project, &manifest).is_empty());
    }

    /// A weave with one cargo member and nothing authored in the project dir,
    /// so the surfacing union holds `Cargo.lock` (written through its link)
    /// and `Cargo.toml` (written at its source) with BOTH sources absent.
    ///
    /// The fixture exists to stop provenance being tested one arm at a time:
    /// every input the two paths could differ on is held equal here, so the
    /// declaration is the only thing left that can explain a difference in
    /// outcome. `cargo` is never invoked — the declaration gate is a
    /// filesystem test for a member manifest.
    fn make_cargo_surfacing_workspace() -> (tempfile::TempDir, ProjectName) {
        let tmp = crate::tempdir().unwrap();
        let root = tmp.path();
        let member = root.join("github/acme/server");
        std::fs::create_dir_all(&member).unwrap();
        std::fs::write(
            member.join("Cargo.toml"),
            "[package]\nname = \"server\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();

        let project_dir = root.join("projects").join("web-app");
        std::fs::create_dir_all(&project_dir).unwrap();
        std::fs::write(
            project_dir.join(Manifest::FILE_NAME),
            "[repositories.\"github/acme/server\"]\n\
             type = \"git\"\n\
             url = \"https://example.com/server.git\"\n\
             branch = \"main\"\n\
             role = \"owned\"\n\
             \n\
             [integrations.vscode-workspace]\n\
             enabled = false\n\
             \n\
             [integrations.go-work]\n\
             enabled = false\n",
        )
        .unwrap();
        std::fs::write(root.join(".rwv-active"), "web-app\n").unwrap();
        (tmp, ProjectName::new("web-app").unwrap())
    }

    /// The two rows the provenance signal exists for, driven from one fixture
    /// so the difference cannot be an artifact of anything else.
    ///
    /// Catches the loop directly: before the signal, `Cargo.lock`'s dangling
    /// link was created by one verb and reported stale by the next, and
    /// `Cargo.toml` got a dangling link nothing would ever fill.
    #[test]
    fn a_missing_source_means_opposite_things_for_the_two_provenances() {
        let (tmp, project) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        let manifest = load_manifest(root, &project);

        surface_symlinks(
            project_vcs().as_ref(),
            root,
            &project,
            &manifest,
            SurfacingMode::Repair,
        )
        .unwrap();

        assert_eq!(
            std::fs::read_link(root.join("Cargo.lock")).ok(),
            Some(std::path::PathBuf::from("projects/web-app/Cargo.lock")),
            "the lock's link is the route cargo's write takes into the project \
             dir, so it must exist before the file does"
        );
        assert!(
            root.join("Cargo.toml").symlink_metadata().is_err(),
            "nothing writes the managed manifest through its link, so a link \
             over its absent source would dangle forever"
        );

        let issues = verify_surfacing(project_vcs().as_ref(), root, &project, &manifest);
        assert!(
            issues.is_empty(),
            "surfacing just produced this state, so the check that reads it \
             must agree: {issues:?}"
        );
    }

    /// The pending link survives the repair that used to remove it. One round
    /// of the loop, which is all it took to never converge.
    #[test]
    fn repairing_twice_leaves_the_pending_lock_link_alone() {
        let (tmp, project) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        let manifest = load_manifest(root, &project);

        for round in 1..=3 {
            surface_symlinks(
                project_vcs().as_ref(),
                root,
                &project,
                &manifest,
                SurfacingMode::Repair,
            )
            .unwrap();
            assert!(
                root.join("Cargo.lock").symlink_metadata().is_ok(),
                "round {round}: the pending link was removed"
            );
            let issues = verify_surfacing(project_vcs().as_ref(), root, &project, &manifest);
            assert!(
                issues.is_empty(),
                "round {round}: a repair left something for the next check to \
                 report, which is the loop: {issues:?}"
            );
        }
    }

    fn write_root_lock(root: &Path, bytes: &str) {
        std::fs::write(root.join("Cargo.lock"), bytes).unwrap();
    }

    fn write_project_lock(root: &Path, project: &str, bytes: &str) {
        std::fs::write(
            root.join("projects").join(project).join("Cargo.lock"),
            bytes,
        )
        .unwrap();
    }

    /// `project`'s directory made a repo with `bytes` committed as its lock.
    fn commit_project_lock(root: &Path, project: &str, bytes: &str) {
        let repo = root.join("projects").join(project);
        write_project_lock(root, project, bytes);
        for args in [
            &["init", "-q"][..],
            &["add", "Cargo.lock"],
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=T",
                "commit",
                "-qm",
                "lock",
            ],
        ] {
            let out = crate::git::git_command_in_test()
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }

    fn read(path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn is_lock_link(root: &Path, project: &str) -> bool {
        std::fs::read_link(root.join("Cargo.lock")).ok()
            == Some(std::path::PathBuf::from(format!(
                "projects/{project}/Cargo.lock"
            )))
    }

    fn surface(root: &Path, project: &ProjectName, mode: SurfacingMode) -> anyhow::Result<()> {
        surface_symlinks(
            project_vcs().as_ref(),
            root,
            project,
            &load_manifest(root, project),
            mode,
        )
    }

    #[test]
    fn a_lock_written_in_place_reaches_the_project_through_its_link_at_once() {
        // How cargo, uv and npm 10 write: open the path and write it, first
        // generation through the dangling link and every later one alike.
        let (tmp, project) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        surface(root, &project, SurfacingMode::Repair).unwrap();
        assert!(!root.join("projects/web-app/Cargo.lock").exists());

        for generation in ["version = 4\n", "version = 4\n# regenerated\n"] {
            std::fs::write(root.join("Cargo.lock"), generation).unwrap();

            assert_eq!(
                read(&root.join("projects/web-app/Cargo.lock")).as_deref(),
                Some(generation),
                "the write must land in the project with no verb run after it"
            );
            assert!(is_lock_link(root, "web-app"));
        }
        let issues = verify_surfacing(
            project_vcs().as_ref(),
            root,
            &project,
            &load_manifest(root, &project),
        );
        assert!(issues.is_empty(), "nothing is left to adopt: {issues:?}");
    }

    #[test]
    fn a_first_lock_written_past_its_dangling_link_is_adopted_and_relinked() {
        // What `pnpm install` leaves on a first generation: the link dangled,
        // pnpm renamed its file over it, and the project has no lock.
        let (tmp, project) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        write_root_lock(root, "version = 4\n");

        surface(root, &project, SurfacingMode::Repair).unwrap();

        assert!(is_lock_link(root, "web-app"));
        assert_eq!(
            read(&root.join("projects/web-app/Cargo.lock")).as_deref(),
            Some("version = 4\n")
        );
    }

    #[test]
    fn a_root_write_identical_to_the_projects_is_relinked() {
        let (tmp, project) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        write_project_lock(root, "web-app", "version = 4\n");
        write_root_lock(root, "version = 4\n");

        surface(root, &project, SurfacingMode::Repair).unwrap();

        assert!(is_lock_link(root, "web-app"));
    }

    #[test]
    fn a_root_write_over_a_committed_project_copy_is_adopted() {
        // A tool ran where the link was missing: history holds the project
        // copy, so taking the tool's bytes over it loses nothing.
        let (tmp, project) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        commit_project_lock(root, "web-app", "# committed\n");
        write_root_lock(root, "# regenerated\n");

        surface(root, &project, SurfacingMode::Repair).unwrap();

        assert!(is_lock_link(root, "web-app"));
        assert_eq!(
            read(&root.join("projects/web-app/Cargo.lock")).as_deref(),
            Some("# regenerated\n")
        );
    }

    #[test]
    fn a_root_write_over_the_recorded_project_copy_is_adopted() {
        // No commit holds the project copy, but it is still the generation rwv
        // recorded, so taking the tool's bytes loses nothing rwv cannot remake.
        let (tmp, project) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        write_project_lock(root, "web-app", "# accepted\n");
        let digest = crate::owned_state::owned_digest(b"# accepted\n");
        crate::owned_state::edit_own_texts(&root.join("projects/web-app"), |own| {
            own.files.insert("Cargo.lock".to_owned(), digest);
        })
        .unwrap();
        write_root_lock(root, "# regenerated\n");

        surface(root, &project, SurfacingMode::Repair).unwrap();

        assert!(is_lock_link(root, "web-app"));
        assert_eq!(
            read(&root.join("projects/web-app/Cargo.lock")).as_deref(),
            Some("# regenerated\n")
        );
    }

    #[test]
    fn a_root_write_over_a_changed_project_copy_in_no_repository_leaves_both_and_the_link_out() {
        let (tmp, project) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        write_project_lock(root, "web-app", "# edited\n");
        write_root_lock(root, "# the tool's\n");

        surface(root, &project, SurfacingMode::Repair).expect("a conflict is named, not refused");

        assert_eq!(
            read(&root.join("Cargo.lock")).as_deref(),
            Some("# the tool's\n")
        );
        assert!(root
            .join("Cargo.lock")
            .symlink_metadata()
            .unwrap()
            .is_file());
        assert_eq!(
            read(&root.join("projects/web-app/Cargo.lock")).as_deref(),
            Some("# edited\n")
        );
        let issues = verify_surfacing(
            project_vcs().as_ref(),
            root,
            &project,
            &load_manifest(root, &project),
        );
        let conflict = issues
            .iter()
            .find(|i| {
                i.message
                    .to_string()
                    .contains("can't be kept before it is replaced")
            })
            .unwrap_or_else(|| panic!("the conflict must be a finding: {issues:?}"));
        assert!(
            !conflict.safe_to_fix,
            "neither side may be chosen for the operator"
        );
        assert!(
            conflict
                .message
                .to_string()
                .contains("projects/web-app/Cargo.lock"),
            "both paths are named: {}",
            conflict.message
        );
    }

    #[test]
    fn a_verb_that_may_not_write_leaves_a_root_write_and_its_link_out() {
        // `rwv activate` of the project the root already presents.
        let (tmp, project) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        write_root_lock(root, "version = 4\n");

        surface(root, &project, SurfacingMode::Select)
            .expect("an unadopted lock is reported, not refused");

        assert!(root
            .join("Cargo.lock")
            .symlink_metadata()
            .unwrap()
            .is_file());
        assert!(!root.join("projects/web-app/Cargo.lock").exists());
        let issues = verify_surfacing(
            project_vcs().as_ref(),
            root,
            &project,
            &load_manifest(root, &project),
        );
        assert!(
            issues
                .iter()
                .any(|i| i.safe_to_fix && i.message.to_string().contains("not yet taken into")),
            "the check names it as something --fix adopts: {issues:?}"
        );
    }

    /// A second project with a cargo member, its lock written, for switching to.
    fn add_cargo_project(root: &Path, name: &str, lock: &str) -> ProjectName {
        let dir = root.join("projects").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(Manifest::FILE_NAME),
            std::fs::read_to_string(root.join("projects/web-app").join(Manifest::FILE_NAME))
                .unwrap(),
        )
        .unwrap();
        std::fs::write(dir.join("Cargo.lock"), lock).unwrap();
        ProjectName::new(name).unwrap()
    }

    #[test]
    fn switching_projects_takes_the_outgoing_root_write_home_first() {
        let (tmp, _web) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        commit_project_lock(root, "web-app", "# web\n");
        write_root_lock(root, "# web, written past its link\n");
        let api = add_cargo_project(root, "api", "# api\n");

        surface(root, &api, SurfacingMode::Select).unwrap();

        assert_eq!(
            read(&root.join("projects/web-app/Cargo.lock")).as_deref(),
            Some("# web, written past its link\n"),
            "the outgoing project's tool write must not be stranded or discarded"
        );
        assert!(is_lock_link(root, "api"));
    }

    /// Every entry directly under `root`, with what a link reads and what a
    /// file holds, and both projects' locks.
    fn snapshot(root: &Path) -> Vec<(String, String)> {
        let mut entries: Vec<(String, String)> = std::fs::read_dir(root)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let state = match std::fs::read_link(&path) {
                    Ok(target) => format!("link {}", target.display()),
                    Err(_) => format!("{:?}", std::fs::read_to_string(&path).ok()),
                };
                (
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    state,
                )
            })
            .collect();
        for project in ["web-app", "api"] {
            entries.push((
                format!("{project}/Cargo.lock"),
                format!(
                    "{:?}",
                    read(&root.join("projects").join(project).join("Cargo.lock"))
                ),
            ));
        }
        entries.sort();
        entries
    }

    fn conflicting_root_write_in_web_app() -> (tempfile::TempDir, ProjectName) {
        let (tmp, _web) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        write_project_lock(root, "web-app", "# edited\n");
        write_root_lock(root, "# the tool's\n");
        let api = add_cargo_project(root, "api", "# api\n");
        (tmp, api)
    }

    #[test]
    fn switching_away_from_a_conflicting_root_write_is_refused_and_moves_nothing() {
        let (tmp, api) = conflicting_root_write_in_web_app();
        let root = tmp.path();
        let before = snapshot(root);

        let err = surface(root, &api, SurfacingMode::Select).unwrap_err();

        assert_eq!(
            crate::refusal::kind_of(&err),
            Some(RefusalKind::ConflictingRootWrite),
            "{err:#}"
        );
        let message = format!("{err:#}");
        for named in [
            "Cargo.lock",
            "projects/web-app/Cargo.lock",
            "rwv activate api",
        ] {
            assert!(message.contains(named), "{named} unnamed in: {message}");
        }
        assert_eq!(snapshot(root), before);
    }

    #[test]
    fn a_switch_refused_over_a_conflict_proceeds_once_it_is_resolved() {
        let (tmp, api) = conflicting_root_write_in_web_app();
        let root = tmp.path();
        surface(root, &api, SurfacingMode::Select).unwrap_err();

        std::fs::remove_file(root.join("Cargo.lock")).unwrap();
        surface(root, &api, SurfacingMode::Select).unwrap();
        std::fs::write(root.join(".rwv-active"), "api\n").unwrap();
        surface(root, &api, SurfacingMode::Repair).unwrap();

        assert!(is_lock_link(root, "api"));
        assert_eq!(
            read(&root.join("projects/api/Cargo.lock")).as_deref(),
            Some("# api\n"),
            "no pass after the switch takes anything into the incoming project"
        );
        assert_eq!(
            read(&root.join("projects/web-app/Cargo.lock")).as_deref(),
            Some("# edited\n")
        );
    }

    #[test]
    fn a_root_write_that_cannot_be_read_is_reported() {
        let (tmp, project) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        write_root_lock(root, "# the tool's\n");
        std::fs::create_dir(root.join("projects/web-app/Cargo.lock")).unwrap();
        let manifest = load_manifest(root, &project);

        let notices = root_write_notices(root, &project, &manifest);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("could not be read"), "{notices:?}");

        let issues = verify_surfacing(project_vcs().as_ref(), root, &project, &manifest);
        let issue = issues
            .iter()
            .find(|issue| {
                issue
                    .message
                    .to_string()
                    .contains("could not be determined")
            })
            .unwrap_or_else(|| panic!("the read error must be reported: {issues:?}"));
        assert_eq!(
            issue.severity,
            crate::integration::Severity::Error,
            "{issue:?}"
        );
        assert!(!issue.safe_to_fix, "{issue:?}");
    }

    #[test]
    #[cfg(unix)]
    fn a_failure_after_an_adoption_puts_both_files_back() {
        // The lock is adopted, then the link under the read-only `sub/` cannot
        // be made.
        let (tmp, project) = make_cargo_surfacing_workspace();
        let root = tmp.path();
        commit_project_lock(root, "web-app", "# committed\n");
        write_root_lock(root, "# regenerated\n");
        let manifest_path = root.join("projects/web-app").join(Manifest::FILE_NAME);
        let text = std::fs::read_to_string(&manifest_path).unwrap();
        std::fs::write(
            &manifest_path,
            text.replace(
                "[integrations.vscode-workspace]",
                "[integrations.static-files]\nenabled = true\nfiles = [\"sub/notes.md\"]\n\n\
                 [integrations.vscode-workspace]",
            ),
        )
        .unwrap();
        std::fs::create_dir_all(root.join("projects/web-app/sub")).unwrap();
        std::fs::write(root.join("projects/web-app/sub/notes.md"), "n").unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        let writable = read_only(&root.join("sub"));

        let result = surface(root, &project, SurfacingMode::Repair);
        std::fs::set_permissions(root.join("sub"), writable).unwrap();

        assert!(result.is_err(), "the obstruction must stop the pass");
        assert_eq!(
            read(&root.join("Cargo.lock")).as_deref(),
            Some("# regenerated\n"),
            "the root write the pass had taken in must be put back"
        );
        assert!(root
            .join("Cargo.lock")
            .symlink_metadata()
            .unwrap()
            .is_file());
        assert_eq!(
            read(&root.join("projects/web-app/Cargo.lock")).as_deref(),
            Some("# committed\n"),
            "and the project copy it had overwritten"
        );
    }

    #[test]
    fn verify_flags_stale_symlink_when_source_missing() {
        // The incident this pins: a symlink surfaced while the source existed
        // (or left by a repair scoped elsewhere), and the source is gone now.
        // Nothing writes a static file through its link, so the link standing
        // over an absent source is the finding, whether or not it still
        // resolves to the expected target.
        let (tmp, project) = make_surfacing_workspace_authoring(&[".claude"], &[]);
        let root = tmp.path();
        let manifest = load_manifest(root, &project);

        crate::symlink::create(
            Path::new("projects/web-app/.claude"),
            &root.join(".claude"),
            LinkTarget::File,
        )
        .unwrap();

        let issues = verify_surfacing(project_vcs().as_ref(), root, &project, &manifest);
        assert_eq!(
            issues.len(),
            1,
            "expected one stale-symlink issue: {issues:?}"
        );
        assert!(issues[0].safe_to_fix);
        assert!(
            issues[0].message.to_string().contains(".claude")
                && issues[0].message.to_string().contains("no longer exists"),
            "message should name the file and say the source is gone: {}",
            issues[0].message
        );
    }

    #[test]
    fn fix_removes_stale_symlink_without_recreating_it() {
        // End-to-end of the --fix primitive for the same state: the stale
        // link is removed, and (unlike the missing-symlink case) nothing
        // replaces it, because the source is still absent.
        let (tmp, project) = make_surfacing_workspace_authoring(&[".claude"], &[]);
        let root = tmp.path();
        let manifest = load_manifest(root, &project);

        crate::symlink::create(
            Path::new("projects/web-app/.claude"),
            &root.join(".claude"),
            LinkTarget::File,
        )
        .unwrap();
        assert_eq!(
            verify_surfacing(project_vcs().as_ref(), root, &project, &manifest).len(),
            1
        );

        surface_symlinks(
            project_vcs().as_ref(),
            root,
            &project,
            &manifest,
            SurfacingMode::Repair,
        )
        .unwrap();

        assert!(
            root.join(".claude").symlink_metadata().is_err(),
            "the stale symlink should be removed, not recreated (source still missing)"
        );
        assert!(
            verify_surfacing(project_vcs().as_ref(), root, &project, &manifest).is_empty(),
            "after --fix, doctor should report nothing"
        );
    }

    // -----------------------------------------------------------------------
    // Two-class surfacing: shared names follow the project the root presents
    // -----------------------------------------------------------------------

    #[test]
    fn project_named_is_the_project_name_plus_an_extension() {
        let web = ProjectName::new("web-app").unwrap();
        assert!(is_project_named("web-app.code-workspace", &web));
        // Shared names: another project produces the same string.
        assert!(!is_project_named("Cargo.toml", &web));
        assert!(!is_project_named(".claude", &web));
        assert!(!is_project_named(".cargo/config.toml", &web));
        // A prefix match is not enough — `web-app-notes` is a different name,
        // not `web-app` with an extension.
        assert!(!is_project_named("web-app-notes", &web));
        // Multi-segment project names surface nested, and the whole path is
        // what carries the name.
        let nested = ProjectName::new("acme/web-app").unwrap();
        assert!(is_project_named("acme/web-app.code-workspace", &nested));
        assert!(!is_project_named("web-app.code-workspace", &nested));
    }

    /// Fixture for the two-class rule: the root presents `web-app`, which
    /// declares two shared names; `other-app` declares one of them plus one
    /// named for itself. The other shared name — declared only by the
    /// presented project — is the one a repair scoped to `other-app` can
    /// reach only through the previously-active union.
    fn make_two_project_workspace() -> (tempfile::TempDir, ProjectName, ProjectName) {
        let (tmp, presented) = make_surfacing_workspace(&[".claude", "AGENTS.md"]);
        let other = write_surfacing_project(
            tmp.path(),
            "other-app",
            &[".claude", "other-app.code-workspace"],
            &[".claude", "other-app.code-workspace"],
        );
        let manifest = load_manifest(tmp.path(), &presented);
        surface_symlinks(
            project_vcs().as_ref(),
            tmp.path(),
            &presented,
            &manifest,
            SurfacingMode::Repair,
        )
        .unwrap();
        (tmp, presented, other)
    }

    #[test]
    fn repair_for_another_project_leaves_the_shared_name_with_the_presented_one() {
        // The pinned incident: a repair scoped to a project the weave root
        // does not present re-pointed the root's shared names at it. The
        // per-project-named half of the same repair must still happen.
        let (tmp, presented, other) = make_two_project_workspace();
        let root = tmp.path();

        surface_symlinks(
            project_vcs().as_ref(),
            root,
            &other,
            &load_manifest(root, &other),
            SurfacingMode::Repair,
        )
        .unwrap();

        assert_eq!(
            std::fs::read_link(root.join(".claude")).unwrap(),
            Path::new("projects/web-app/.claude"),
            "a shared name must stay with the project the root presents ({presented})"
        );
        assert_eq!(
            std::fs::read_link(root.join("other-app.code-workspace")).unwrap(),
            Path::new("projects/other-app/other-app.code-workspace"),
            "a per-project name is safe to surface for any project"
        );
    }

    #[test]
    fn repair_for_another_project_does_not_unlink_the_presented_project() {
        // The other half of the same stomp: the removal candidates for a
        // non-presented project must not reach the presented project's
        // surfacing, which the previously-active union made them do. The
        // shared name `other-app` does not declare is the case that isolates
        // removal from re-pointing — a repair that unlinks it never puts
        // anything back.
        let (tmp, _presented, other) = make_two_project_workspace();
        let root = tmp.path();

        surface_symlinks(
            project_vcs().as_ref(),
            root,
            &other,
            &load_manifest(root, &other),
            SurfacingMode::Repair,
        )
        .unwrap();

        assert_eq!(
            std::fs::read_link(root.join("AGENTS.md")).unwrap(),
            Path::new("projects/web-app/AGENTS.md"),
            "the presented project's surfacing must survive another project's repair"
        );
    }

    #[test]
    fn verify_for_another_project_expects_only_its_per_project_names() {
        // The detector half: expecting a shared name to be surfaced for a
        // project the root does not present is what licensed the repair.
        let (tmp, _presented, other) = make_two_project_workspace();
        let root = tmp.path();

        let issues = verify_surfacing(
            project_vcs().as_ref(),
            root,
            &other,
            &load_manifest(root, &other),
        );
        assert_eq!(
            issues.len(),
            1,
            "expected only the per-project name: {issues:?}"
        );
        assert!(
            issues[0]
                .message
                .to_string()
                .contains("other-app.code-workspace"),
            "the one finding must be the per-project name: {}",
            issues[0].message
        );
    }

    #[test]
    fn verify_flags_a_shared_name_surfaced_out_of_another_project() {
        // Residue of the incident: a shared name the presented project does
        // not declare, left pointing into another project. Nothing the
        // presented project declares reaches it, so only a root scan sees it.
        let (tmp, presented, _other) = make_two_project_workspace();
        let root = tmp.path();
        crate::symlink::create(
            Path::new("projects/other-app/Cargo.toml"),
            &root.join("Cargo.toml"),
            LinkTarget::File,
        )
        .unwrap();

        let noted = [String::from("Cargo.toml")].into();
        crate::owned_state::record_surfaced_links(&root.join("projects/other-app"), noted).unwrap();

        let issues = verify_surfacing(
            project_vcs().as_ref(),
            root,
            &presented,
            &load_manifest(root, &presented),
        );
        assert_eq!(
            issues.len(),
            1,
            "expected the foreign shared name: {issues:?}"
        );
        assert!(issues[0].safe_to_fix);
        assert!(
            issues[0].message.to_string().contains("Cargo.toml")
                && issues[0].message.to_string().contains("other-app"),
            "the finding must name the path and the project it resolves into: {}",
            issues[0].message
        );
    }

    #[test]
    fn verify_allows_another_projects_per_project_name_at_the_root() {
        // The counterpart: `other-app.code-workspace` resolving into
        // `other-app` while `web-app` is presented is the intended state, not
        // a finding — that is what makes the two classes worth separating.
        let (tmp, presented, other) = make_two_project_workspace();
        let root = tmp.path();
        surface_symlinks(
            project_vcs().as_ref(),
            root,
            &other,
            &load_manifest(root, &other),
            SurfacingMode::Repair,
        )
        .unwrap();

        let issues = verify_surfacing(
            project_vcs().as_ref(),
            root,
            &presented,
            &load_manifest(root, &presented),
        );
        assert!(
            issues.is_empty(),
            "expected clean surfacing, got: {issues:?}"
        );
    }

    #[test]
    fn re_surfacing_the_presented_project_reclaims_a_foreign_shared_name() {
        let (tmp, presented, _other) = make_two_project_workspace();
        let root = tmp.path();
        crate::symlink::create(
            Path::new("projects/other-app/Cargo.toml"),
            &root.join("Cargo.toml"),
            LinkTarget::File,
        )
        .unwrap();

        let noted = [String::from("Cargo.toml")].into();
        crate::owned_state::record_surfaced_links(&root.join("projects/other-app"), noted).unwrap();

        surface_symlinks(
            project_vcs().as_ref(),
            root,
            &presented,
            &load_manifest(root, &presented),
            SurfacingMode::Repair,
        )
        .unwrap();

        assert!(
            root.join("Cargo.toml").symlink_metadata().is_err(),
            "re-surfacing the presented project must clear a foreign shared name"
        );
    }

    #[test]
    fn repair_refuses_a_per_project_name_the_presented_project_also_claims() {
        // The class rule reads a project name out of a path, so a project
        // named `go` makes `go.work` look per-project-named while it is also
        // the shared name the presented project surfaces. Refuse: taking it
        // would be the stomp, and skipping it would hide a naming collision
        // rwv cannot resolve.
        let (tmp, _presented, _other) = make_two_project_workspace();
        let root = tmp.path();
        let presented = write_surfacing_project(root, "web-app", &["go.work"], &["go.work"]);
        let go = write_surfacing_project(root, "go", &["go.work"], &["go.work"]);
        surface_symlinks(
            project_vcs().as_ref(),
            root,
            &presented,
            &load_manifest(root, &presented),
            SurfacingMode::Repair,
        )
        .unwrap();

        let err = surface_symlinks(
            project_vcs().as_ref(),
            root,
            &go,
            &load_manifest(root, &go),
            SurfacingMode::Repair,
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("go.work") && msg.contains("web-app"),
            "the refusal must name the path and the project holding it: {msg}"
        );
        assert_eq!(
            std::fs::read_link(root.join("go.work")).unwrap(),
            Path::new("projects/web-app/go.work"),
            "the refusal must leave the presented project's surfacing in place"
        );
    }

    fn workweave_sites(primary: PrimaryProjects) -> SurfacingSites {
        SurfacingSites {
            primary,
            workweave_links: BTreeSet::new(),
        }
    }

    fn written_through(copy: SurfacedCopy) -> SurfacedEntry {
        SurfacedEntry {
            integration: "test".into(),
            source: SurfacedSource::WrittenThroughLink,
            copy,
            author: SurfacedAuthor::Integration,
        }
    }

    #[test]
    fn a_root_write_is_adopted_into_the_weaves_own_copy_only() {
        let sites = workweave_sites(PrimaryProjects::At("/primary/projects".into()));
        let project = ProjectName::new("alpha").unwrap();
        for (copy, adopts) in [(SurfacedCopy::Weave, true), (SurfacedCopy::Primary, false)] {
            let entry = written_through(copy);
            let planned = sites
                .link(Path::new("/ww"), &project, "x.lock", entry.copy)
                .unwrap();
            assert_eq!(planned.adopts_root_writes(&entry), adopts, "{copy:?}");
        }
    }

    #[test]
    fn a_project_of_two_components_is_named_with_a_slash_whatever_joined_its_parts() {
        let under: std::path::PathBuf = ["team", "app", ".tool", "a.md"].iter().collect();
        assert_eq!(
            owner_dir_under_projects(Path::new(".tool/a.md"), &under).as_deref(),
            Some("team/app")
        );
        let target: std::path::PathBuf = ["projects", "team", "app", "CLAUDE.md"].iter().collect();
        assert_eq!(
            surfaced_project(&target, "CLAUDE.md").map(|p| p.as_str().to_owned()),
            Some("team/app".to_owned())
        );
    }

    #[test]
    fn a_primary_sourced_link_is_recognized_as_rwvs_own_surfacing() {
        let sites = workweave_sites(PrimaryProjects::At("/primary/projects".into()));
        let project = ProjectName::new("alpha").unwrap();
        let read_back = Path::new("/primary/projects/alpha/shared.db");

        let planned = sites
            .link(
                Path::new("/ww"),
                &project,
                "shared.db",
                SurfacedCopy::Primary,
            )
            .unwrap();
        assert_eq!(planned.target, read_back);
        assert_eq!(
            sites
                .primary_owner_dir(Path::new("shared.db"), read_back)
                .as_deref(),
            Some("alpha"),
            "the link as read back must be recognized as rwv's own surfacing"
        );
    }

    #[test]
    fn nothing_is_linked_from_a_primary_the_marker_cannot_witness() {
        let sites = workweave_sites(PrimaryProjects::Unknown);
        let project = ProjectName::new("alpha").unwrap();
        assert!(sites
            .link(Path::new("/ww"), &project, ".beads", SurfacedCopy::Primary)
            .is_none());
        assert!(sites
            .link(Path::new("/ww"), &project, ".beads", SurfacedCopy::Weave)
            .is_some());
    }

    #[test]
    fn a_second_declaration_coalesces_toward_written_through_the_primary_and_an_integration() {
        let mut entry = SurfacedEntry {
            integration: "test".into(),
            source: SurfacedSource::WrittenAtSource,
            copy: SurfacedCopy::Primary,
            author: SurfacedAuthor::Operator,
        };
        entry.absorb(
            SurfacedSource::WrittenThroughLink,
            SurfacedCopy::Weave,
            SurfacedAuthor::Integration,
        );
        assert_eq!(entry.source, SurfacedSource::WrittenThroughLink);
        assert_eq!(entry.copy, SurfacedCopy::Primary);
        assert_eq!(entry.author, SurfacedAuthor::Integration);

        let mut entry = written_through(SurfacedCopy::Weave);
        entry.absorb(
            SurfacedSource::WrittenAtSource,
            SurfacedCopy::Primary,
            SurfacedAuthor::Operator,
        );
        assert_eq!(entry.source, SurfacedSource::WrittenThroughLink);
        assert_eq!(entry.copy, SurfacedCopy::Primary);
        assert_eq!(entry.author, SurfacedAuthor::Integration);
    }
}
