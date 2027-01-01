//! The members of a workspace put in place one after the other, without a plan: how
//! `sync`, `land` and `cherry-pick` align.

use super::{reaches, Aligner, Departure, Found, Member, Off, Pin, Plan, Target};
use crate::diagnosis::{Fact, Judged};
use crate::manifest::{LockEntry, LockFile, Manifest, RepoEntry, RepoPath};
use crate::member_selection::MemberSelection;
use crate::parallel::{run_in_parallel, OutputMode, Reporter};
use crate::placement::PlacementOutput;
use crate::plan::Left;
use crate::refusal::RefusalKind;
use crate::registry;
use crate::update::{
    birth_point, born_line, declared_and_pinned, make_pin_local, resolve_pin, says_no_hook_ran,
    shared_store_lock, tell_failed,
};
use crate::vcs::{vcs_for, CommitId, On, PinOutcome, ResolvedRevisionId, Vcs};
use crate::whose::change::CheckoutAt;
use crate::workspace::{project_dir, Checkout, WorkspaceContext};
use anyhow::Context;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// How the files of each checkout that came were placed, and how the run ended after
/// that: one that ends in a refusal still has them.
pub(crate) struct UpdateRun {
    pub(crate) placements: Vec<PlacementOutput>,
    pub(crate) tail: anyhow::Result<()>,
    /// Each submodule it couldn't fill in a workweave, or whose hook failed there.
    pub(crate) submodules: Vec<Left>,
}

/// The verb a run of the alignment engine reports as.
#[derive(Clone, Copy)]
struct Flavor {
    verb: &'static str,
    closes_the_run: bool,
    /// Whether every member it isn't told of is where its entry has it, so that the
    /// workspace counts as aligned by all of them.
    all_are_there: bool,
}

/// The alignment a landing runs in the workspace that has the target
/// checked out, and then in its source: `rwv update`'s, reported under
/// `land`'s name. Only the alignment that ends the landing says it is done.
pub(crate) fn align_after_landing(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    jobs: usize,
    output: OutputMode,
    moved: Option<&[RepoPath]>,
) -> anyhow::Result<UpdateRun> {
    let selection = match moved {
        Some(moved) => MemberSelection::only(moved),
        None => MemberSelection::new(crate::selector::RepoFilter::parse(&[], &[])?),
    };
    update_members_for(
        views,
        ctx,
        &selection,
        jobs,
        output,
        Flavor {
            verb: "land",
            closes_the_run: false,
            all_are_there: true,
        },
    )
}

/// The alignment `sync` runs once the project branch has taken in its
/// source: `rwv update`'s, reported under `sync`'s name.
pub(crate) fn align_after_sync(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    jobs: usize,
    output: OutputMode,
    moved: (Option<&[RepoPath]>, bool),
) -> anyhow::Result<UpdateRun> {
    align_after(views, ctx, jobs, output, "sync", moved)
}

/// Align the project `ctx` is bound to after `verb` moved the project
/// branch, as `rwv update` aligns them: every member, or only `moved` where
/// the operation knows which members it moved, the workspace's state kept for
/// every member either way, where the operation says that all others are there.
pub(crate) fn align_after(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    jobs: usize,
    output: OutputMode,
    verb: &'static str,
    (moved, all_are_there): (Option<&[RepoPath]>, bool),
) -> anyhow::Result<UpdateRun> {
    let selection = match moved {
        Some(moved) => MemberSelection::only(moved),
        None => MemberSelection::new(crate::selector::RepoFilter::parse(&[], &[])?),
    };
    update_members_for(
        views,
        ctx,
        &selection,
        jobs,
        output,
        Flavor {
            verb,
            closes_the_run: true,
            all_are_there,
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn update_members_for(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    selection: &MemberSelection,
    jobs: usize,
    output: OutputMode,
    flavor: Flavor,
) -> anyhow::Result<UpdateRun> {
    let name = ctx.require_active_project_on_disk()?.clone();
    crate::branch::require_recorded(views, ctx)?;
    let dir = crate::workspace::project_dir(ctx.active_path(), &name);
    crate::uncommitted::settle_project_drift(views, &name, &dir)?;
    let aligner = Aligner::open(
        views,
        ctx.active_path(),
        &name,
        crate::alignment::Accounting::scan_sharing(
            views,
            ctx.primary_path(),
            ctx.active_path(),
            &name,
        )?,
    )?;
    crate::update::refuse_detached_project(views, &aligner, flavor.verb)?;
    if matches!(ctx.checkout, Checkout::Primary { .. }) {
        let covers = |path: &RepoPath, role| selection.covers(path, role);
        crate::shared_members::refuse_moving(views, ctx.primary_path(), &name, &covers)?;
    }
    if let Some(why) = &aligner.corrupt {
        eprintln!(
            "rwv {}: the workspace state of {} reads as absent: {why}",
            flavor.verb,
            crate::workspace::project_rel_path(&name)
        );
    }

    // Per-workspace state (rwv.toml, rwv.lock) lives under active_path — the
    // workweave when in one, primary otherwise. Mirrors add_remove.rs's
    // find_project_dir.
    let project_dir = project_dir(ctx.active_path(), &name);

    // Clone destination (canonical store) is always primary's slot — clone-
    // topology I1. Passing primary_path() as workspace_root routes bring_one
    // to write clones at `<primary>/<repo_path>/`, even when CWD is inside a
    // workweave. See docs/explanation/joints/clone-topology.md.
    let workspace_root = ctx.primary_path();
    let primary_lock = shared_store_lock(ctx, &name)?;
    let duty = match &ctx.checkout {
        Checkout::Workweave { .. } => CloneDuty::SharedStore {
            primary_lock: primary_lock.as_ref(),
        },
        Checkout::Primary { .. } => CloneDuty::Checkouts,
    };

    let MembersRun {
        mut placements,
        moved_or_created,
        tail,
    } = bring_members(
        views,
        flavor.verb,
        &project_dir,
        workspace_root,
        selection,
        jobs,
        output,
        duty,
        flavor.closes_the_run,
    )?;
    if let Err(error) = tail {
        return Ok(UpdateRun {
            placements,
            tail: Err(error),
            submodules: Vec::new(),
        });
    }

    let mut created = match &ctx.checkout {
        Checkout::Workweave {
            name: workweave,
            dir,
            project,
            ..
        } => materialize_workweave_members(
            views,
            ctx,
            &name,
            workweave.require(dir.as_path(), project)?,
            &project_dir,
            selection,
            output,
            flavor.verb,
            &mut placements,
        ),
        Checkout::Primary { .. } => Ok(Made::default()),
    };
    let submodules = created
        .as_mut()
        .map(|made| std::mem::take(&mut made.submodules));
    let submodules = submodules.unwrap_or_default();
    let left = created.as_ref().is_ok_and(|made| !made.left.is_empty());
    let aligned = match &created {
        Ok(made) => align_checkouts(
            views,
            ctx,
            &aligner,
            &project_dir,
            selection,
            &made.left,
            jobs,
            output,
            flavor.verb,
        ),
        Err(_) => Ok(AlignRun::default()),
    };
    let aligned = match aligned {
        Ok(run) => run,
        Err(error) => {
            return Ok(UpdateRun {
                placements,
                tail: Err(error),
                submodules,
            });
        }
    };
    let workspace = ctx.active_path();
    crate::update::follow_member_submodules(
        views,
        workspace,
        &project_dir,
        selection,
        flavor.verb,
    )?;
    if output.is_json() {
        let placed = aligned.placed.iter();
        placements.extend(placed.map(|(rp, dir, files)| PlacementOutput::new(rp, dir, *files)));
    }
    let accepting = aligned.failures.is_empty()
        && created.is_ok()
        && !left
        && selection.stores_state()
        && flavor.all_are_there;
    match accepting {
        true => aligner.report_accepted_record_change(views, flavor.verb)?,
        false => aligner.report_record_change(views, flavor.verb)?,
    }
    if accepting {
        let manifest = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
        let standing = crate::entry_report::report(
            views,
            "update",
            ctx,
            &aligner,
            &project_dir,
            &manifest,
            (true, output),
        );
        crate::alignment::store_state(
            crate::vcs::project_vcs().as_ref(),
            views,
            &project_dir,
            &aligner.next_state_storing(&manifest, standing.store),
        )?;
    }
    // In a workweave the only clones update changes are canonical clones it
    // created for the primary; only a worktree it created is this workweave's.
    let checkout_changed = aligned.changed
        || match &ctx.checkout {
            Checkout::Workweave { .. } => created.as_ref().is_ok_and(|made| made.any),
            Checkout::Primary { .. } => moved_or_created,
        };
    if checkout_changed {
        says_no_hook_ran(ctx, &name);
    }
    let tail = match created {
        Err(error) => Err(error),
        Ok(_) if !aligned.failures.is_empty() => Err(crate::refusal::refusal(
            RefusalKind::PartialRunAborted,
            format!(
                "update could not align {} repo(s):\n  {}",
                aligned.failures.len(),
                aligned.failures.join("\n  ")
            ),
        )),
        Ok(_) if left => Err(crate::exit_status::CompletedWithRemainder.into()),
        Ok(_) => Ok(()),
    };
    Ok(UpdateRun {
        placements,
        tail,
        submodules,
    })
}

/// Which of the checkouts a workweave lacked it has now.
#[derive(Default)]
struct Made {
    any: bool,
    /// The slots left without one, since what stands there stays, or the
    /// clone's record of a gone one.
    left: Vec<PathBuf>,
    submodules: Vec<Left>,
}

/// Give the workweave the worktree of each member it lacks — nothing at the
/// slot while its `rwv.lock` pins the member, or a checkout whose
/// link dangles — through [`crate::workweave::materialize_member`], once the
/// canonical clones hold the pinned revisions. What else stands at a slot is
/// left, and named. How each one's files were placed is added to `placements`
/// for the envelope.
#[allow(clippy::too_many_arguments)]
fn materialize_workweave_members(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project: &crate::manifest::ProjectName,
    workweave: &crate::manifest::WorkweaveName,
    project_dir: &Path,
    selection: &MemberSelection,
    output: OutputMode,
    verb: &str,
    placements: &mut Vec<PlacementOutput>,
) -> anyhow::Result<Made> {
    let manifest = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
    let lock_path = LockFile::path_in(project_dir);
    let lock = if lock_path.exists() {
        Some(LockFile::from_state(&lock_path)?)
    } else {
        None
    };
    let mut failures: Vec<String> = Vec::new();
    let mut kinds: Vec<Option<RefusalKind>> = Vec::new();
    let mut made = Made::default();
    for (repo_path, entry) in manifest.iter_entries() {
        if !selection.covers(repo_path, entry.role) {
            continue;
        }
        let slot = ctx.active_path().join(repo_path.as_path());
        let home = ctx.primary_path().join(repo_path.as_path());
        let vcs = vcs_for(entry.vcs_type);
        if let Some(why) = crate::workweave::stand_in(vcs.as_ref(), views, &slot, &home) {
            eprintln!("rwv {verb}: left without a checkout: {repo_path}: {why}");
            made.left.push(slot);
            continue;
        }
        if !crate::workweave::is_dangling_link(&slot) && slot.exists() {
            if crate::workweave::scan_uninitialized_submodules(&slot).is_empty() {
                continue;
            }
            let submodules = crate::workweave::populate_member_submodules(
                vcs.as_ref(),
                views,
                &slot,
                repo_path,
                entry.role,
                entry.recurse_submodules,
                &format!("rwv {verb}: "),
            );
            made.submodules
                .extend(submodules.left_in(&CheckoutAt(slot)));
            continue;
        }
        let start = match lock.as_ref().and_then(|lock| lock.get_entry(repo_path)) {
            Some(pin) => pin.version.as_str().to_owned(),
            None => continue,
        };
        let step = crate::op_state::journal_linked(
            ctx.active_path(),
            crate::op_state::LinkedWrite {
                repo: crate::manifest::RepoKey::Member(repo_path.clone()),
                store: home,
                dir: slot.clone(),
                kind: crate::op_state::LinkedKind::Create,
                done: false,
                kept: Vec::new(),
            },
        )?;
        let materialized = crate::workweave::materialize_member(
            vcs.as_ref(),
            views,
            ctx.primary_path(),
            ctx.active_path(),
            project,
            workweave,
            repo_path,
            entry.role,
            entry.recurse_submodules,
            &start,
            step.as_ref(),
        );
        match materialized {
            Ok(born) => {
                if let Some(step) = &step {
                    crate::op_state::linked_done(ctx.active_path(), step, &[])?;
                }
                made.any = true;
                let line = format!(
                    "rwv {verb}: gave this workweave its checkout of {repo_path}: {}{}",
                    born.summary(),
                    crate::share::files_note(born.files),
                );
                output.say(&line);
                if let (OutputMode::Json, Some(files)) = (output, born.files) {
                    placements.push(PlacementOutput::new(repo_path, &slot, files));
                }
                let submodules = born.submodules.left_in(&CheckoutAt(slot));
                made.submodules.extend(submodules);
            }
            Err(e) if crate::gone_record::stays(&e) => {
                made.left.push(slot);
                eprintln!("rwv {verb}: left without a checkout: {e:#}");
            }
            Err(e) => {
                kinds.push(crate::refusal::kind_of(&e));
                failures.push(format!("{repo_path}: {e:#}"));
            }
        }
    }
    if failures.is_empty() {
        return Ok(made);
    }
    crate::refuse!(
        crate::refusal::shared_kind(&kinds).unwrap_or(RefusalKind::PartialRunAborted),
        "update brought the pinned revisions into the canonical clones but could not \
         create {} checkout(s) in this workweave:\n  {}",
        failures.len(),
        failures.join("\n  ")
    )
}

/// What [`bring_members`] did, and how it ended: one that failed has its placements all
/// the same.
struct MembersRun {
    placements: Vec<PlacementOutput>,
    /// Some checkout's HEAD is not where it was before this run: a clone it
    /// created, or one it moved. Read whatever the output mode, unlike
    /// `placements`, which also has no record for a fresh clone.
    moved_or_created: bool,
    tail: anyhow::Result<()>,
}

/// Clone each member not on disk, and bring the pins of a workweave into the clones it
/// shares.
///
/// `verb` is the command whose progress lines these are. The lock is read and
/// never written.
#[allow(clippy::too_many_arguments)]
fn bring_members(
    views: &crate::views::Views,
    verb: &'static str,
    project_dir: &Path,
    workspace_root: &Path,
    selection: &MemberSelection,
    jobs: usize,
    output: OutputMode,
    duty: CloneDuty<'_>,
    says_done: bool,
) -> anyhow::Result<MembersRun> {
    let (manifest, existing_lock) = declared_and_pinned(verb, project_dir)?;

    // Snapshot the work list. BTreeMap iteration is deterministic, so the
    // resulting Vec preserves the serial loop's ordering (acceptance: -j 1
    // matches the previous behavior exactly).
    //
    // Apply the `--role` / `--repo` filter here so the worker pool only sees
    // selected repos. Empty filter is a no-op (every repo passes). See
    // `src/selector.rs` for the grammar and union semantics.
    let work_items: Vec<(RepoPath, RepoEntry, Box<dyn Vcs>)> = manifest
        .iter_entries()
        .filter(|(rp, entry)| selection.covers(rp, entry.role))
        .map(|(rp, e)| (rp.clone(), e.clone(), vcs_for(e.vcs_type)))
        .collect();

    let parallel = jobs > 1;
    let write_lock: Mutex<()> = Mutex::new(());

    let outcomes: Vec<(
        anyhow::Result<()>,
        Option<crate::share::FilePlacement>,
        bool,
    )> = run_in_parallel(&work_items, jobs, |_idx, item| {
        let (repo_path, entry, vcs) = item;
        // A parallel reporter forwards subprocess stdout to stdout, which
        // belongs to the envelope under `--json`.
        let reporter = if parallel && output == OutputMode::Text {
            Reporter::parallel(repo_path.as_str().to_string(), &write_lock)
        } else {
            Reporter::serial()
        };
        let member = workspace_root.join(repo_path.as_path());
        let before = views.head(&**vcs, &member).ok();
        let step = bring_one(
            verb,
            vcs.as_ref(),
            views,
            repo_path,
            entry,
            workspace_root,
            existing_lock.as_ref(),
            duty,
            &reporter,
            output,
        );
        if step.is_ok() {
            crate::workweave::fetch_member_submodules(
                vcs.as_ref(),
                views,
                &member,
                repo_path,
                entry.role,
                entry.recurse_submodules,
                &format!("rwv {verb}: "),
            );
        }
        let (step, files) = match step {
            Ok(()) => {
                let now = views.head(&**vcs, &member).ok();
                let moved = match &before {
                    Some(before) if now.as_ref() == Some(before) => crate::settle::Moved::Not,
                    before => crate::settle::Moved::from_revision(before.as_ref()),
                };
                match crate::settle::settle_moved(vcs.as_ref(), views, &member, entry.role, moved) {
                    Ok(settled) => (step, settled.files),
                    Err(e) => (Err(e.context(repo_path.to_string())), None),
                }
            }
            other => (other, None),
        };
        let moved_or_created = step.is_ok() && before != views.head(&**vcs, &member).ok();

        (step, files, moved_or_created)
    });

    // Aggregate outcomes serially in input order — preserves the existing
    // error-report shape.
    let mut succeeded = 0usize;
    let mut errors: Vec<String> = Vec::new();

    // Records follow work_items order whatever order the workers finished in.
    let mut placements = Vec::new();

    let moved_or_created = outcomes.iter().any(|(_, _, moved)| *moved);
    for ((step, files, _), (repo_path, ..)) in outcomes.iter().zip(work_items.iter()) {
        match step {
            Ok(()) => {
                succeeded += 1;
                if let (OutputMode::Text, Some(files)) = (output, files) {
                    outln!("rwv {verb}: {repo_path}: files {files}");
                }
                if let (OutputMode::Json, Some(files)) = (output, files) {
                    let member = workspace_root.join(repo_path.as_path());
                    placements.push(PlacementOutput::new(repo_path, &member, *files));
                }
            }
            Err(error) => {
                if !output.is_json() {
                    tell_failed(verb, error);
                }
                errors.push(format!("{error:#}"));
            }
        }
    }

    let total = succeeded + errors.len();
    if !errors.is_empty() {
        if !output.is_json() {
            eprintln!(
                "rwv {verb}: {succeeded}/{total} repo(s) succeeded, {} failed:",
                errors.len()
            );
            for msg in &errors {
                eprintln!("  - {msg}");
            }
        }
        return Ok(MembersRun {
            placements,
            moved_or_created,
            tail: Err(crate::refusal::refusal(
                RefusalKind::PartialRunAborted,
                format!(
                    "{verb} completed with {} clone failure(s) out of {total} repo(s)",
                    errors.len()
                ),
            )),
        });
    }

    if output == OutputMode::Text && says_done {
        outln!("rwv {verb}: done ({succeeded} repo(s) ready)");
    }

    Ok(MembersRun {
        placements,
        moved_or_created,
        tail: Ok(()),
    })
}

/// What the clones under a run's store root are to the workspace whose lock
/// it reads.
#[derive(Clone, Copy)]
enum CloneDuty<'a> {
    /// They are its checkouts: a missing one is cloned, a present one is left
    /// for alignment.
    Checkouts,
    /// They are the primary's canonical clones, which a workweave's worktrees
    /// share. The workweave's pins are fetched into them and nothing they have
    /// checked out moves; the primary's lock, not the workweave's, says where a
    /// clone not on disk is born.
    SharedStore { primary_lock: Option<&'a LockFile> },
}

/// Per-repo worker of [`bring_members`]: one iteration of its loop body.
///
/// When `output` is a JSON mode, progress lines are emitted to stderr (via
/// `reporter.err`) rather than stdout, so that stdout carries only
/// machine-readable JSON output.
#[allow(clippy::too_many_arguments)]
fn bring_one(
    verb: &'static str,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo_path: &RepoPath,
    entry: &RepoEntry,
    workspace_root: &Path,
    existing_lock: Option<&LockFile>,
    duty: CloneDuty<'_>,
    reporter: &Reporter<'_>,
    output: OutputMode,
) -> anyhow::Result<()> {
    // Helper: route progress to stdout (text mode) or stderr (JSON mode).
    let emit = |msg: &str| {
        if output.is_json() {
            reporter.err(msg);
        } else {
            reporter.out(msg);
        }
    };

    let dest: PathBuf = workspace_root.join(repo_path.as_path());

    let lock_entry = existing_lock.and_then(|l| l.get_entry(repo_path).cloned());

    if let CloneDuty::SharedStore { primary_lock } = duty {
        if !dest.exists() {
            let birth = primary_lock
                .and_then(|l| l.get_entry(repo_path))
                .or(lock_entry.as_ref());
            clone_member(verb, vcs, views, repo_path, entry, &dest, birth, &emit)?;
        }
        return match lock_entry {
            Some(pin) => make_pin_local(
                verb,
                vcs,
                views,
                repo_path,
                entry,
                &dest,
                &pin.version,
                false,
                &emit,
            ),
            None => Ok(()),
        };
    }

    if dest.exists() {
        return Ok(());
    }

    clone_member(
        verb,
        vcs,
        views,
        repo_path,
        entry,
        &dest,
        lock_entry.as_ref(),
        &emit,
    )
    .map(drop)
}

/// What the primary lacks of the member at `path` for a workweave to have it at `pin`.
pub(crate) fn lacking(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    (path, entry): (&RepoPath, &RepoEntry),
    pin: Option<&CommitId>,
) -> Option<&'static str> {
    let clone = ctx.primary_path().join(path.as_path());
    if let Checkout::Primary { .. } = ctx.checkout {
        return None;
    }
    if !clone.exists() {
        return Some("its clone");
    }
    let vcs = vcs_for(entry.vcs_type);
    let has = |pin| matches!(resolve_pin(&*vcs, views, &clone, pin), Ok(Some(_)));
    (!pin.is_none_or(has)).then_some("that commit")
}

/// Bring the primary what it [lacks](lacking) of the member at `path` for `lock`, which
/// nothing on disk needs to name yet.
pub(crate) fn bring_lacking(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    (path, entry): (&RepoPath, &RepoEntry),
    lock: &LockFile,
    verb: &'static str,
) -> anyhow::Result<()> {
    let primary_lock = shared_store_lock(ctx, ctx.require_bound_project()?)?;
    bring_one(
        verb,
        &*vcs_for(entry.vcs_type),
        views,
        path,
        entry,
        ctx.primary_path(),
        Some(lock),
        CloneDuty::SharedStore {
            primary_lock: primary_lock.as_ref(),
        },
        &Reporter::serial(),
        OutputMode::Quiet,
    )
}

/// Clone the member at `repo_path` into `dest`: born attached to the local
/// counterpart of the branch the manifest declares, at `birth`'s pin where the
/// clone holds it, else at that branch's tip on the remote.
///
/// The clone makes no local branch and writes no file, and the bring makes the
/// branch where it starts: a branch made at the remote's tip and then moved
/// back to an older pin would be a rewind, whose tip must be kept first.
#[allow(clippy::too_many_arguments)]
pub(crate) fn clone_member(
    verb: &'static str,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo_path: &RepoPath,
    entry: &RepoEntry,
    dest: &Path,
    birth: Option<&LockEntry>,
    emit: &dyn Fn(&str),
) -> anyhow::Result<PinOutcome> {
    let clone_url = registry::resolve_to_clone_info(&entry.url)
        .with_context(|| repo_path.to_string())?
        .url;

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).with_context(|| {
            format!(
                "{}: failed to create directory {}",
                repo_path.as_str(),
                parent.display()
            )
        })?;
    }

    emit(&format!(
        "rwv {verb}: cloning {} from {} (role: {})",
        repo_path.as_str(),
        clone_url,
        entry.role
    ));

    let counterpart = entry.branch.local_counterpart();
    let failed = || {
        format!(
            "{}: failed to materialize {} on branch '{}'",
            repo_path.as_str(),
            clone_url,
            entry.branch,
        )
    };
    let remote = vcs
        .clone_repo(&clone_url, dest, crate::vcs::CloneCheckout::Unborn)
        .with_context(failed)?;
    let (start, pin) = birth_point(vcs, views, dest, &remote, entry, birth).with_context(failed)?;
    let departure =
        crate::alignment::Departure::of_move(vcs, views, dest, &start).with_context(failed)?;
    views
        .bring_to(
            vcs,
            dest,
            crate::vcs::BringTo::Switch {
                branch: crate::vcs::FoundBranch::new_at(
                    dest.to_path_buf(),
                    crate::vcs::RawRefName::new(counterpart.as_str()),
                    start,
                ),
                departure,
            },
            None,
        )
        .with_context(failed)?;
    let branch = crate::vcs::RawRefName::new(counterpart.as_str());
    let upstream = crate::vcs::Upstream {
        remote,
        branch: crate::vcs::RawRefName::new(entry.branch.on_remote().branch()),
    };
    views
        .store_write(vcs, dest, |store, _| {
            Ok(((), store.set_takes_in_from(&branch, None, Some(&upstream))?))
        })
        .with_context(failed)?;
    emit(&born_line(verb, repo_path, entry, pin, birth));
    Ok(pin)
}

#[derive(Default)]
struct AlignRun {
    changed: bool,
    failures: Vec<String>,
    placed: Vec<(RepoPath, PathBuf, crate::share::FilePlacement)>,
}

/// Put each selected member's checkout where the checked-out branch says,
/// moving only those the engine may move, and report the rest.
#[allow(clippy::too_many_arguments)]
fn align_checkouts(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    aligner: &Aligner,
    project_dir: &Path,
    selection: &MemberSelection,
    left_alone: &[PathBuf],
    jobs: usize,
    output: OutputMode,
    verb: &str,
) -> anyhow::Result<AlignRun> {
    let manifest = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
    let lock_path = LockFile::path_in(project_dir);
    let lock = if lock_path.exists() {
        Some(LockFile::from_state(&lock_path)?)
    } else {
        None
    };
    let items: Vec<(RepoPath, RepoEntry, Box<dyn Vcs>, PathBuf)> = manifest
        .iter_entries()
        .filter(|(rp, entry)| selection.covers(rp, entry.role))
        .map(|(rp, entry)| {
            (
                rp.clone(),
                entry.clone(),
                vcs_for(entry.vcs_type),
                ctx.active_path().join(rp.as_path()),
            )
        })
        .filter(|(_, _, _, dir)| dir.exists() && !left_alone.contains(dir))
        .filter(|(_, _, _, dir)| !crate::workweave::is_dangling_link(dir))
        .collect();
    let results = run_in_parallel(&items, jobs, |_idx, (rp, entry, vcs, dir)| {
        let member = Member {
            path: rp,
            entry,
            dir,
            vcs: vcs.as_ref(),
        };
        let before = views.head(&**vcs, dir).ok();
        let applied = aligner
            .plan(views, &member, lock.as_ref())
            .and_then(|plan| aligner.apply(views, &member, &plan, rp));
        let after = views.head(&**vcs, dir).ok();
        let moved = before != after;
        let files = match &applied {
            Ok(Applied::Aligned { .. }) => {
                let moved = match &before {
                    Some(before) if after.as_ref() == Some(before) => crate::settle::Moved::Not,
                    before => crate::settle::Moved::from_revision(before.as_ref()),
                };
                let settled =
                    crate::settle::settle_moved(vcs.as_ref(), views, dir, entry.role, moved)
                        .map(|settled| settled.files);
                settled
            }
            _ => Ok(None),
        };
        (applied, files, moved)
    });
    let mut run = AlignRun::default();
    let mut left = crate::diagnosis::Report::default();
    let say = |line: String| output.say(&line);
    for ((rp, _, _, dir), (result, files, moved)) in items.iter().zip(results) {
        run.changed |= moved;
        let (result, files) = match files {
            Ok(files) => (result, files),
            Err(e) => (Err(e.context(rp.to_string())), None),
        };
        if let Some(files) = files {
            run.placed.push((rp.clone(), dir.clone(), files));
            if output == OutputMode::Text {
                outln!("rwv {verb}: {rp}: files {files}");
            }
        }
        match result {
            Ok(Applied::Aligned {
                moved_from,
                facts,
                notes,
            }) => {
                if let Some(from) = &moved_from {
                    say(format!("rwv {verb}: {rp}: moved from {from}"));
                }
                for fact in &facts {
                    say(format!(
                        "rwv {verb}: {rp}: {}",
                        crate::diagnosis::fact_text(fact)
                    ));
                }
                for note in notes {
                    left.add(note);
                }
            }
            Ok(Applied::Left { judged }) => {
                let refused = judged
                    .iter()
                    .any(|line| line.state().axis() == crate::diagnosis::Axis::PushBranch);
                if refused {
                    let mut report = crate::diagnosis::Report::default();
                    for line in judged {
                        report.add(line);
                    }
                    let error = report
                        .into_result()
                        .expect_err("a report holding a line refuses");
                    run.failures.push(format!("{rp}: {error:#}"));
                } else {
                    for line in judged {
                        left.add(line);
                    }
                }
            }
            Err(error) => run.failures.push(format!("{rp}: {error:#}")),
        }
    }
    if !left.is_empty() && output == OutputMode::Text {
        outln!("{}", left.render_completed(verb).trim_end_matches('\n'));
    }
    Ok(run)
}

/// What aligning one member did.
#[derive(Debug)]
pub(crate) enum Applied {
    Aligned {
        moved_from: Option<String>,
        facts: Vec<Fact>,
        /// Lines that report the state the member was put in.
        notes: Vec<Judged>,
    },
    /// Not moved; the lines say why and what the operator can run.
    Left { judged: Vec<Judged> },
}

impl Aligner {
    /// Put the member in its expected state when it may move there.
    pub(crate) fn apply(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
        repo: &dyn std::fmt::Display,
    ) -> anyhow::Result<Applied> {
        self.refuse_stand_in(views, m, repo)?;
        if views.at_rest(m.vcs, m.dir)?.is_none() {
            views.finish_own_in(m.vcs, m.dir, crate::vcs::Operation::Switch)?;
        }
        let (facts, notes) = self.said_of(views, m, plan, repo)?;
        if let Some(foreign) = Self::takes_in_from_another(m, plan, repo) {
            return Ok(Applied::Left {
                judged: vec![foreign],
            });
        }
        if let Target::Branch {
            found: Found::LocalGivenUpstream { upstream, .. },
            name,
            ..
        } = &plan.target
        {
            views.store_write(m.vcs, m.dir, |store, seen| {
                Ok((
                    (),
                    store.set_takes_in_from(name, seen.takes_in_from(name), Some(upstream))?,
                ))
            })?;
        }
        if self.is_aligned(views, m, plan)? {
            self.finish_in_place(views, m, plan)?;
            return Ok(Applied::Aligned {
                moved_from: None,
                facts,
                notes,
            });
        }
        let blocked = self.blocked(views, m, plan, repo)?;
        if !blocked.is_empty() {
            return Ok(Applied::Left { judged: blocked });
        }
        let off = self.standing_of(views, m, plan)?;
        let departure = Departure(());
        let moved_from = match &off {
            Off::OnBranch { branch, .. } => self.is_unexplained(m, branch).then(|| branch.clone()),
            _ => None,
        };
        self.move_to(views, m, plan, &departure)?;
        Ok(Applied::Aligned {
            moved_from,
            facts,
            notes,
        })
    }

    fn finish_in_place(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
    ) -> anyhow::Result<()> {
        if let Target::Branch {
            fast_forward_to: Some(pin),
            ..
        } = &plan.target
        {
            if views.on(m.vcs, m.dir)?.attached().is_some() {
                advance(views, m, pin)?;
            }
        }
        Ok(())
    }

    fn move_to(
        &self,
        views: &crate::views::Views,
        m: &Member<'_>,
        plan: &Plan,
        departure: &Departure,
    ) -> anyhow::Result<()> {
        let head = views.on(m.vcs, m.dir)?;
        match &plan.target {
            Target::AsFound => {}
            Target::Detached { at, .. } => match head {
                On::Branch { tip: Some(_), .. } | On::Detached { .. } => {
                    views.bring_to(
                        m.vcs,
                        m.dir,
                        crate::vcs::BringTo::Detach {
                            at: at.id().clone(),
                            departure: *departure,
                        },
                        None,
                    )?;
                }
                On::Branch { tip: None, .. } => {
                    return Err(crate::untokened!(
                        InternalInvariant,
                        "{}: an unborn branch cannot be detached",
                        m.path
                    ))
                }
            },
            Target::Branch {
                name,
                found,
                fast_forward_to,
            } => {
                match found {
                    Found::OnRemote { upstream, tip } => {
                        let at = match &plan.pin {
                            Pin::At(pin) if reaches(m.vcs, views, m.dir, pin, tip)? => pin.clone(),
                            _ => tip.clone(),
                        };
                        views.store_write(m.vcs, m.dir, |store, _| {
                            Ok((
                                (),
                                crate::vcs::create_branch(store, name, at.id(), Some(upstream))?,
                            ))
                        })?;
                    }
                    Found::Nowhere => {
                        let Pin::At(pin) = &plan.pin else {
                            return Ok(());
                        };
                        views.store_write(m.vcs, m.dir, |store, _| {
                            Ok(((), crate::vcs::create_branch(store, name, pin.id(), None)?))
                        })?;
                    }
                    _ => {}
                }
                let tip: ResolvedRevisionId = views
                    .store(m.vcs, m.dir)?
                    .branches
                    .get(name)
                    .map(|facts| facts.tip.clone().into())
                    .ok_or_else(|| {
                        crate::untokened!(
                            InternalInvariant,
                            "{}: branch {name} is absent after it was created",
                            m.path
                        )
                    })?;
                views.switch_to(m.vcs, m.dir, name, &tip, *departure)?;
                if let Some(pin) = fast_forward_to {
                    if views.on(m.vcs, m.dir)?.attached().is_some() {
                        advance(views, m, pin)?;
                    }
                }
            }
        }
        Ok(())
    }
}

/// The member's branch, and its files, forward to `pin`.
fn advance(
    views: &crate::views::Views,
    m: &Member<'_>,
    pin: &ResolvedRevisionId,
) -> anyhow::Result<()> {
    views.bring_to(
        m.vcs,
        m.dir,
        crate::vcs::BringTo::Advance {
            to: pin.id().clone(),
            warrant: crate::vcs::MoveWarrant::FastForward,
        },
        None,
    )?;
    Ok(())
}
