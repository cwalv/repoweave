//! `rwv member pin <repo> <rev>` — pin one member at a commit of the operator's
//! choosing, forward or backward, and align the member to it.

use crate::alignment::{Aligner, DetachedBecause, Member, Plan, Target};
use crate::diagnosis::{Judged, Report, State};
use crate::lock::CommitMessage;
use crate::manifest::{LockFile, RepoPath};
use crate::vcs::On;
use crate::whose::pins::WhosePins;
use crate::workspace::WorkspaceContext;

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
    let plan = aligner.plan(views, member, Some(candidate))?;
    let blocked = match aligns {
        true => aligner.blocked(views, member, &plan, member.path)?,
        false => Vec::new(),
    };
    refusals_over(views, member, &plan, blocked)
}

/// Those of the lines that keep the member from where `plan` puts it, `blocked`, that
/// refuse a pin there, and what else does.
pub(crate) fn refusals_over(
    views: &crate::views::Views,
    member: &Member<'_>,
    plan: &Plan,
    blocked: Vec<Judged>,
) -> anyhow::Result<Vec<Judged>> {
    let mut lines = Vec::new();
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
    for line in blocked {
        let is_kept = moving_detached_head
            && line.state() == State::AlignmentDetachedUnpushed
            && views
                .checkout(member.vcs, member.dir)?
                .mid_operation()
                .is_none();
        if !is_kept {
            lines.push(line);
        }
    }
    Ok(lines)
}

/// Execute `rwv member pin <repo> <rev> [--commit]`.
///
/// The pin is written by name, so it may move backward. Where the member
/// follows a declared branch, the commit must be one that branch or its
/// upstream reaches. A member left detached with commits no branch holds has them
/// kept as a restore point. The pin, the member's checkout and the commit come
/// together or not at all.
///
/// `ctx` is the already-resolved invocation context (with `--project` baked
/// in when passed). Handlers must not re-resolve.
pub fn run_pin(
    repo: &str,
    rev: &str,
    commit: Option<CommitMessage>,
    ctx: &WorkspaceContext,
) -> anyhow::Result<()> {
    let path = RepoPath::new(repo)?;
    crate::setter::pin(ctx, &path, rev, commit.as_ref())
}

/// The revision `rev` names here: a revision the repo resolves, else the
/// branch of that name on the repo's url remote as last fetched.
pub(crate) fn resolve_pin_target(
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

/// Where the checkout stands against the pin it was just given, when that is
/// not at it: a pin behind the branch's tip leaves the checkout at the tip.
/// What the state offers there records that tip over the pin, so `next`, which
/// commits the pin itself, is printed in its place.
pub(crate) fn report_standing(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    (project, manifest): (&crate::manifest::ProjectName, &crate::manifest::Manifest),
    member: &Member<'_>,
    pin: &crate::vcs::ResolvedRevisionId,
    next: Option<String>,
) -> anyhow::Result<()> {
    let (path, dir, vcs) = (member.path, member.dir, member.vcs);
    let head = views.head(vcs, dir)?;
    let mut standing = crate::pins::standing(vcs, views, dir, &head, pin, &[])?;
    if matches!(standing, crate::pins::Standing::Unpinned(_)) {
        let (primary, root) = (ctx.primary_path(), ctx.active_path());
        let live = crate::pins::live_pins_sharing(views, primary, root, project)?;
        let held = live.get(path).map(Vec::as_slice).unwrap_or_default();
        standing = crate::pins::standing(vcs, views, dir, &head, pin, held)?;
    }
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
