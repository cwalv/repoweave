//! `rwv member pin <repo> <rev>` — pin one member at a commit of the operator's
//! choosing, forward or backward, and align the member to it.

use crate::alignment::{Accounting, Aligner, Applied, DetachedBecause, Member, Pin, Target};
use crate::diagnosis::{Judged, Report, State};
use crate::lock::{self, CommitMessage};
use crate::manifest::{LockFile, Project, RepoPath};
use crate::manifest_commit::MemberCommit;
use crate::owned_state::{PinSetBy, PinWritten};
use crate::refusal::RefusalKind;
use crate::repin::Naming;
use crate::vcs::{vcs_for, On};
use crate::whose::parts::ProjectFiles;
use crate::whose::pins::{Pins, Whose, WhosePins};
use crate::workspace::{project_dir, WorkspaceContext};
use anyhow::Context;

/// What refuses pinning `member` where `candidate` pins it: a commit its
/// declared branch does not reach, and, where the pin moves the checkout
/// (`aligns`), a checkout that may not leave where it is. A detached HEAD
/// holding unpushed commits does not refuse: it is backed up first.
pub(crate) fn pin_refusals(
    views: &crate::views::Views,
    aligner: &Aligner,
    member: &Member<'_>,
    candidate: &LockFile,
    aligns: bool,
) -> anyhow::Result<Vec<Judged>> {
    let mut lines = Vec::new();
    let plan = aligner.plan(views, member, Some(candidate))?;
    if let Target::Detached {
        at,
        why: DetachedBecause::NotOnDeclaredBranch { branch },
    } = &plan.target
    {
        lines.push(
            crate::alignment::not_on_declared_branch(views, member, member.path, branch, at)?
                .judge(member.vcs),
        );
    }
    let moving_detached_head = matches!(views.on(member.vcs, member.dir)?, On::Detached { .. });
    if aligns {
        for line in aligner.blocked(views, member, &plan, member.path)? {
            let held_for_backup = moving_detached_head
                && line.state() == State::AlignmentDetachedUnpushed
                && views
                    .checkout(member.vcs, member.dir)?
                    .mid_operation()
                    .is_none();
            if !held_for_backup {
                lines.push(line);
            }
        }
    }
    Ok(lines)
}

/// Execute `rwv member pin <repo> <rev> [--commit]`.
///
/// The pin is written by name, so it may move backward. Where the member
/// follows a declared branch, the commit must be one that branch or its
/// upstream reaches. A member left detached with commits no branch holds is
/// backed up before it moves. Every refusal is reported before the restore point is
/// taken, the lock is written or the member moves.
///
/// `ctx` is the already-resolved invocation context (with `--project` baked
/// in when passed). Handlers must not re-resolve.
pub fn run_pin(
    repo: &str,
    rev: &str,
    commit: Option<CommitMessage>,
    ctx: &WorkspaceContext,
) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    crate::branch::require_recorded(views, ctx)?;
    let views = &crate::views::Views::new();
    let (project_name, workweave_dir) = lock::scope(ctx)?;
    let dir_of_project = project_dir(ctx.active_path(), &project_name);
    crate::uncommitted::settle_project_drift(views, &project_name, &dir_of_project)?;
    let project = Project::from_dir_skip_lock(&dir_of_project, project_name.clone())
        .with_context(|| format!("failed to load project '{project_name}'"))?;
    let path = RepoPath::new(repo)?;
    let Some(entry) = project.manifest.get_entry(&path) else {
        crate::refuse!(
            RefusalKind::RepoNotInManifest,
            "path '{}' not found in manifest",
            path.as_str()
        );
    };

    let lock_path = LockFile::path_in(&dir_of_project);
    let old = lock::read_old_lock(&dir_of_project)?;
    let aligner = Aligner::open(
        views,
        ctx.active_path(),
        &project_name,
        Accounting::scan_sharing(views, ctx.primary_path(), ctx.active_path(), &project_name)?,
    )?;
    lock::refuse_detached(views, &aligner, &project_name)?;

    let checkout =
        crate::workspace::member_checkout_dir(&path, ctx.primary_path(), workweave_dir.as_deref());
    let dir = checkout.path();
    let aligns = workweave_dir.is_none() || checkout.is_workweave_slot();
    if !dir.exists() {
        return Err(crate::untokened!(
            Owed,
            "{path}: clone missing on disk; run `rwv update` to re-materialize it, then re-run \
         `rwv member pin`"
        ));
    }
    let vcs = vcs_for(entry.vcs_type);
    let member = Member {
        path: &path,
        entry,
        dir,
        vcs: vcs.as_ref(),
    };

    let mut refusals = Report::default();
    let Some(to) = resolve_pin_target(vcs.as_ref(), views, dir, rev)? else {
        return Err(State::NameNoSuchBranch
            .of(&path)
            .member()
            .subject(rev)
            .checkout(dir)
            .judge(vcs.as_ref())
            .refused());
    };
    let candidate = lock::with_pins(&project.manifest, old.as_ref(), [(&path, &to)]);
    for line in pin_refusals(views, &aligner, &member, &candidate, aligns)? {
        refusals.add(line);
    }
    refusals.into_result()?;

    if let Some(witness) = aligns
        .then(|| views.keep_unpreserved_head(vcs.as_ref(), dir))
        .transpose()?
        .flatten()
    {
        eprintln!(
            "rwv member pin: {path}: the commits its checkout holds on no branch are kept as {}",
            witness.backup().name
        );
    }

    let was = old
        .as_ref()
        .and_then(|lock| lock.get_entry(&path))
        .map(|e| e.version.clone());
    let new = lock::with_pins(&project.manifest, old.as_ref(), [(&path, &to)]);
    let projects = crate::vcs::project_vcs();
    let committed_lock = lock::committed_lock(projects.as_ref(), views, &dir_of_project);
    let session = crate::workspace::WorkspaceSession::new(ctx.active_path());
    let (manifest, root) = (&project.manifest, ctx.active_path());
    let files = ProjectFiles::new(
        projects.as_ref(),
        &session,
        &project_name,
        manifest,
        manifest,
    );
    let mut pins = Pins::of(projects.as_ref(), files, root, None, None);
    let had_one = old.as_ref().is_some_and(|lock| lock.contains_repo(&path));
    let whose = pins.each(had_one.then_some(&path))?;
    let was_rwvs = whose.values().all(|whose| *whose == Whose::Rwvs);
    let committed = committed_lock
        .as_ref()
        .and_then(|lock| Some(lock.get_entry(&path)?.version.clone()));
    let is_first = committed.is_none() && was.as_ref().is_none_or(|was| was == to.id());
    let stands = views.head(vcs.as_ref(), dir).ok();
    let is_checked_out = stands.is_some_and(|stands| stands.id() == to.id());
    let by_word = !is_checked_out && !(is_first && was_rwvs);
    lock::write_lock_in(views, &new, &dir_of_project)?;
    let noted = PinWritten {
        pin: to.id().clone(),
        over: committed.clone(),
        set_by: match by_word {
            true => PinSetBy::Person,
            false => PinSetBy::Rwv,
        },
    };
    crate::owned_state::note_pin(&dir_of_project, &path, noted)?;
    eprintln!("Wrote {lock_path}");
    eprintln!(
        "rwv member pin: {path}: pinned at {} (was {})",
        to.id().short(),
        was.as_ref().map_or("none", |was| was.short())
    );
    if by_word {
        eprintln!(
            "rwv member pin: {path}: `rwv lock` leaves it there, whatever is checked out, until\n    {}",
            lock::follow_the_checkout(&path)
        );
    }
    let old_pin = match crate::alignment::pin_of(vcs.as_ref(), views, dir, old.as_ref(), &path) {
        Err(e) if matches!(e.why(), Some(crate::vcs::Why::Ambiguous { .. })) => Pin::Unreachable,
        other => other?,
    };
    if let Pin::At(was) = old_pin {
        lock::report_backward_repin(vcs.as_ref(), views, dir, "member pin", &path, &was, &to)?;
    }

    if aligns {
        let plan = aligner.plan(views, &member, Some(&new))?;
        match aligner.apply(views, &member, &plan, &path)? {
            Applied::Aligned { facts, notes, .. } => {
                for fact in &facts {
                    eprintln!(
                        "rwv member pin: {path}: {}",
                        crate::diagnosis::fact_text(fact)
                    );
                }
                report_lines(notes);
            }
            Applied::Left { judged } => report_lines(judged),
        }
        let named = crate::workspace::quoted(&path.as_path());
        let line = format!("rwv member pin {named} {} --commit", to.id().as_str());
        let next = commit
            .is_none()
            .then(|| crate::workspace::spelled_here(line));
        report_standing(views, ctx, &project_name, manifest, &member, &to, next)?;
    } else {
        eprintln!(
            "rwv member pin: {path}: this workspace holds no checkout of it; `rwv update` \
             creates one at the pin"
        );
    }

    if let Some(message) = commit {
        let verb = match by_word {
            true => crate::repin::MEMBER_PIN,
            false => crate::repin::MEMBER_PIN_HEAD,
        };
        let pinned = new.get_entry(&path).expect("it has just been pinned");
        let edit_lock = |lock: &mut LockFile| {
            lock.insert_entry(path.clone(), pinned.clone());
        };
        let mut its_own = committed_lock.clone().unwrap_or(LockFile {
            repositories: Default::default(),
        });
        edit_lock(&mut its_own);
        let message = match message {
            CommitMessage::Generated => {
                lock::build_commit_message(&its_own, committed_lock.as_ref(), &[])
            }
            CommitMessage::Given(message) => message,
        };
        let named = (committed.is_some() || by_word).then(|| path.clone());
        let change = MemberCommit {
            project: &project_name,
            root: ctx.active_path(),
            project_dir: &dir_of_project,
            edit_manifest: None,
            edit_lock: Some(&edit_lock),
            surfaced: &[],
            made: None,
            message: &message,
            naming: Naming::by_name(verb, named),
        };
        if !crate::manifest_commit::commit(views, &change)? {
            eprintln!("Lock unchanged, nothing to commit.");
        }
    }
    Ok(())
}

/// The revision `rev` names here: a revision the repo resolves, else the
/// branch of that name on the repo's url remote as last fetched.
fn resolve_pin_target(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    dir: &std::path::Path,
    rev: &str,
) -> anyhow::Result<Option<crate::vcs::ResolvedRevisionId>> {
    if let Some(at) = views
        .handle(vcs, dir)?
        .resolve_spelled(&crate::vcs::Spelled::by_operator(rev))?
    {
        return Ok(Some(at));
    }
    let Ok(tracking) = crate::vcs::TrackingRef::parse(crate::vcs::RawRefName::new(rev)) else {
        return Ok(None);
    };
    let view = views.store(vcs, dir)?;
    let Some(remote) = view.project_url_remote() else {
        return Ok(None);
    };
    let branch = crate::vcs::RawRefName::new(tracking.on_remote().branch());
    Ok(view.on_remote(&remote, &branch))
}

fn report_lines(lines: Vec<Judged>) {
    if lines.is_empty() {
        return;
    }
    let mut report = Report::default();
    for line in lines {
        report.add(line);
    }
    eprint!("{}", report.render_completed("member pin"));
}

/// Where the checkout stands against the pin it was just given, when that is
/// not at it: a pin behind the branch's tip leaves the checkout at the tip.
/// What the state offers there records that tip over the pin, so `next`, which
/// commits the pin itself, is printed in its place.
fn report_standing(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project: &crate::manifest::ProjectName,
    manifest: &crate::manifest::Manifest,
    member: &Member<'_>,
    pin: &crate::vcs::ResolvedRevisionId,
    next: Option<String>,
) -> anyhow::Result<()> {
    let (path, dir, vcs) = (member.path, member.dir, member.vcs);
    let head = views.head(vcs, dir)?;
    let live =
        crate::pins::live_pins_sharing(views, ctx.primary_path(), ctx.active_path(), project)?;
    let held = live.get(path).map(Vec::as_slice).unwrap_or_default();
    let standing = crate::pins::standing(vcs, views, dir, &head, pin, held)?;
    let whose = WhosePins::of(Some(ctx.active_path()), project, manifest);
    let offers = crate::pins::Offers::default();
    let line = crate::pins::judge(member, views, &standing, (&head, pin), &whose, &offers);
    let Some(line) = line else {
        return Ok(());
    };
    let mut report = Report::default();
    report.add(line);
    if !matches!(standing, crate::pins::Standing::Behind { .. }) {
        report = report.without_choices();
        if let Some(next) = next {
            report.note(format!("next: commit the pin: {next}"));
        }
    }
    eprint!("{}", report.render_completed("member pin"));
    Ok(())
}
