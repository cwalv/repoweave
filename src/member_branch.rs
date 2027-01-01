//! `rwv member set-branch`, and the entry-setting step the creating verbs run
//! for `--set-branch` and `--set-new-branch`: declare a branch for a member,
//! pin the member on it, and switch the member onto it.

use crate::alignment::planned::{Came, Stands};
use crate::alignment::{Accounting, Aligner, Found, Member, Mode, Pin, Plan, Target};
use crate::diagnosis::{ChoiceId, Report, State};
use crate::manifest::{
    LockEntry, LockFile, Manifest, Project, ProjectName, RepoEntry, RepoPath, RepoUrl, Role,
};
use crate::member_split_branch::Splittable;
use crate::member_url::Relinking;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft};
use crate::refusal::RefusalKind;
use crate::repin::Naming;
use crate::setter::{Edit, Listed};
use crate::vcs::{
    project_vcs, vcs_for, RawRefName, Relation, ResolvedRevisionId, TrackingRef, Vcs,
};
use crate::whose::change::{BranchAt, RefAt, StoreAt};
use crate::workspace::{project_dir, WorkspaceContext};
use anyhow::Context;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub(crate) const VERB: &str = "member set-branch";

/// Whether the branch an entry names exists already, or is created for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Creation {
    Existing,
    New,
}

/// One declaration of a member's branch: `<m>=<b>` as a creating verb spells
/// it, with `--pin <m>=<rev>` giving its start, or the arguments of `member
/// set-branch`.
#[derive(Debug, Clone)]
pub struct BranchEntry {
    pub member: RepoPath,
    pub branch: String,
    pub rev: Option<String>,
    pub creation: Creation,
}

fn split_flag<'a>(flag: &str, spec: &'a str) -> anyhow::Result<(&'a str, &'a str)> {
    match spec.split_once('=') {
        Some((member, rest)) if !member.is_empty() && !rest.is_empty() => Ok((member, rest)),
        _ => crate::refuse!(
            RefusalKind::InapplicableFlag,
            "'{spec}' is not `{flag} <member>=<value>`"
        ),
    }
}

impl BranchEntry {
    /// Read `<m>=<b>`: the member path holds no `=`, and the whole remainder
    /// is the branch name.
    pub fn parse(spec: &str, creation: Creation) -> anyhow::Result<Self> {
        let flag = match creation {
            Creation::Existing => "--set-branch",
            Creation::New => "--set-new-branch",
        };
        let (member, branch) = split_flag(flag, spec)?;
        Ok(Self {
            member: RepoPath::new(member)?,
            branch: branch.to_owned(),
            rev: None,
            creation,
        })
    }

    /// Give each `--pin <m>=<rev>` to the entry naming the same member.
    pub fn pinned(mut entries: Vec<Self>, pins: &[String]) -> anyhow::Result<Vec<Self>> {
        let mut seen: Vec<RepoPath> = Vec::new();
        for spec in pins {
            let (member, rev) = split_flag("--pin", spec)?;
            let member = RepoPath::new(member)?;
            if seen.contains(&member) {
                crate::refuse!(
                    RefusalKind::InapplicableFlag,
                    "--pin names {member} more than once"
                );
            }
            let Some(entry) = entries.iter_mut().find(|entry| entry.member == member) else {
                crate::refuse!(
                    RefusalKind::InapplicableFlag,
                    "--pin {member}={rev} needs a --set-branch or --set-new-branch naming {member}"
                );
            };
            entry.rev = Some(rev.to_owned());
            seen.push(member);
        }
        Ok(entries)
    }
}

/// The workspace a setter acts in, read once.
pub(crate) struct Loaded {
    pub(crate) project: ProjectName,
    pub(crate) project_dir: PathBuf,
    pub(crate) workweave_dir: Option<PathBuf>,
    pub(crate) manifest: Manifest,
    pub(crate) old: Option<LockFile>,
    pub(crate) aligner: Aligner,
}

impl Loaded {
    pub(crate) fn open(
        views: &crate::views::Views,
        ctx: &WorkspaceContext,
    ) -> anyhow::Result<Self> {
        let (project, _) = crate::lock::scope(ctx)?;
        let project_dir = project_dir(ctx.active_path(), &project);
        crate::lock::refuse_unreadable_committed_lock(views, &project_dir)?;
        crate::branch::require_recorded(views, ctx)?;
        crate::uncommitted::settle_project_drift(views, &project, &project_dir)?;
        let Project { manifest, .. } =
            Project::from_dir_skip_lock(&project_dir, project.clone())
                .with_context(|| format!("failed to load project '{project}'"))?;
        let old = crate::lock::read_old_lock(&project_dir)?;
        Self::of(views, ctx, manifest, old)
    }

    /// The workspace whose manifest and lock have been read.
    pub(crate) fn of(
        views: &crate::views::Views,
        ctx: &WorkspaceContext,
        manifest: Manifest,
        old: Option<LockFile>,
    ) -> anyhow::Result<Self> {
        let (project, workweave_dir) = crate::lock::scope(ctx)?;
        let project_dir = project_dir(ctx.active_path(), &project);
        let aligner = Aligner::open(
            views,
            ctx.active_path(),
            &project,
            Accounting::scan_sharing(views, ctx.primary_path(), ctx.active_path(), &project)?,
        )?;
        crate::lock::refuse_detached(views, &aligner, &project)?;
        Ok(Self {
            project,
            project_dir,
            workweave_dir,
            manifest,
            old,
            aligner,
        })
    }

    pub(crate) fn checkout(&self, ctx: &WorkspaceContext, member: &RepoPath) -> MemberDir {
        let checkout = crate::workspace::member_checkout_dir(
            member,
            ctx.primary_path(),
            self.workweave_dir.as_deref(),
        );
        MemberDir {
            aligns: self.workweave_dir.is_none() || checkout.is_workweave_slot(),
            dir: checkout.path().to_path_buf(),
        }
    }

    /// Where the lock has `member`, if its clone has that commit.
    fn pinned(
        &self,
        views: &crate::views::Views,
        vcs: &dyn Vcs,
        dir: &Path,
        member: &RepoPath,
    ) -> anyhow::Result<Option<ResolvedRevisionId>> {
        let pin = crate::alignment::pin_of(vcs, views, dir, self.old.as_ref(), member)?;
        Ok(match pin {
            Pin::At(at) => Some(at),
            Pin::None | Pin::Unreachable => None,
        })
    }

    pub(crate) fn in_feature(&self) -> bool {
        matches!(self.aligner.mode, Mode::Feature { .. })
    }
}

pub(crate) struct MemberDir {
    pub(crate) dir: PathBuf,
    pub(crate) aligns: bool,
}

/// What the entry-setting step decided, judged and not yet done.
#[derive(Debug, Clone)]
pub(crate) struct EntryStep {
    pub(crate) member: RepoPath,
    pub(crate) branch: TrackingRef,
    creates: Option<(RawRefName, ResolvedRevisionId)>,
    /// How the branch is found that comes to the pin with the member.
    comes_along: Option<Found>,
    pub(crate) pin: Option<ResolvedRevisionId>,
    pub(crate) was_pin: Option<ResolvedRevisionId>,
    pub(crate) ahead_of_rev: bool,
}

fn branch_tip(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    entry: &RepoEntry,
    branch: &RawRefName,
) -> anyhow::Result<Option<ResolvedRevisionId>> {
    Ok(
        match crate::alignment::find_e(vcs, views, dir, entry, branch)? {
            Found::Local { tip }
            | Found::LocalGivenUpstream { tip, .. }
            | Found::OnRemote { tip, .. } => Some(tip),
            Found::Foreign { .. } => views
                .store(vcs, dir)
                .map(|view| view.resolved_tip(branch))?,
            Found::Nowhere => None,
        },
    )
}

fn reaches_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    pin: &ResolvedRevisionId,
    branch: &RawRefName,
) -> anyhow::Result<bool> {
    let mut tips: Vec<ResolvedRevisionId> = Vec::new();
    let store = views.store_handle(vcs, dir)?;
    let view = views.store(vcs, dir)?;
    tips.extend(view.resolved_tip(branch));
    tips.extend(view.copies_of(branch).into_iter().map(|c| c.tip));
    Ok(tips.iter().any(|tip| {
        tip == pin
            || store
                .history()
                .is_ancestor(pin.id(), tip.id())
                .unwrap_or(false)
    }))
}

/// The branch that `member` is to follow, where nothing keeps one from having that
/// name. `None` where it refused.
fn judge_name(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    loaded: &Loaded,
    verb: &'static str,
    (vcs, member, branch): (&dyn Vcs, &RepoPath, &str),
    refusals: &mut Report,
) -> anyhow::Result<Option<TrackingRef>> {
    let tracking = match TrackingRef::parse(RawRefName::new(branch)) {
        Ok(tracking) => tracking,
        Err(crate::naming::RefNameError::ShaShaped(name)) => {
            return Ok(refused_name(
                refusals,
                vcs,
                member,
                verb,
                State::NameARevision,
                &name,
                &["it reads as a commit id, so there is no branch to track"],
                ChoiceId::C11,
            ));
        }
        Err(crate::naming::RefNameError::TagShaped(name)) => {
            return Ok(refused_name(
                refusals,
                vcs,
                member,
                verb,
                State::NameARevision,
                &name,
                &["it reads as a release tag, so there is no branch to track"],
                ChoiceId::C11,
            ));
        }
        Err(other) => {
            return Err(anyhow::Error::new(other)
                .context(format!("'{branch}' is not a usable branch name")));
        }
    };
    if matches!(
        crate::records::BranchName::parse(
            project_vcs().as_ref(),
            tracking.local_counterpart().as_str()
        ),
        Err(crate::records::NameError::Reserved)
    ) {
        return Ok(refused_name(
            refusals,
            vcs,
            member,
            verb,
            State::NameReserved,
            tracking.local_counterpart().as_str(),
            &[],
            ChoiceId::C11,
        ));
    }
    if let Ok(name) = crate::records::BranchName::parse(
        project_vcs().as_ref(),
        tracking.local_counterpart().as_str(),
    ) {
        let mut features = crate::names::other_projects_with_feature(
            views,
            ctx.primary_path(),
            &loaded.project,
            &name,
            member,
        )?;
        let pvcs = project_vcs();
        if let Ok(store) = crate::records::Store::open(pvcs.as_ref(), views, &loaded.project_dir) {
            if let Ok(view) = store.view() {
                if matches!(
                    view.lookup(&name),
                    crate::records::Lookup::Value(crate::records::Record::Feature { .. })
                ) {
                    features.push(crate::workspace::project_rel_path(&loaded.project).to_string());
                }
            }
        }
        if !features.is_empty() {
            return Ok(refused_name(
                refusals,
                vcs,
                member,
                verb,
                State::NameFeature,
                tracking.local_counterpart().as_str(),
                &features.iter().map(String::as_str).collect::<Vec<_>>(),
                ChoiceId::C11,
            ));
        }
    }
    Ok(Some(tracking))
}

/// Judge one entry-setting step against the workspace, adding every refusal
/// to `refusals` and changing nothing. `None` where it refused.
pub(crate) fn judge_entry(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    loaded: &Loaded,
    verb: &'static str,
    request: &BranchEntry,
    refusals: &mut Report,
) -> anyhow::Result<Option<EntryStep>> {
    let member = &request.member;
    let Some(entry) = loaded.manifest.get_entry(member) else {
        crate::refuse!(
            RefusalKind::RepoNotInManifest,
            "path '{}' not found in manifest",
            member.as_str()
        );
    };
    let vcs = vcs_for(entry.vcs_type);
    let vcs = vcs.as_ref();
    let located = loaded.checkout(ctx, member);
    let dir = located.dir.as_path();
    if !dir.exists() {
        return Err(crate::untokened!(
            Owed,
            "{member}: clone missing on disk; run `rwv update` to re-materialize it, then re-run \
         `rwv {verb}`"
        ));
    }
    let owned_in_feature = loaded.in_feature() && matches!(entry.role, Role::Owned | Role::Fork);
    if owned_in_feature && request.rev.is_some() {
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "rwv {verb}: --at does not apply to an owned or fork member of a feature: its \
             pin stays on the feature's branch, and only its entry changes"
        );
    }

    let named = (vcs, member, request.branch.as_str());
    let Some(tracking) = judge_name(views, ctx, loaded, verb, named, refusals)? else {
        return Ok(None);
    };
    let raw = RawRefName::new(tracking.local_counterpart().as_str());
    let tip = branch_tip(vcs, views, dir, entry, &raw)?;
    let already_declared = entry.branch == tracking;
    match (request.creation, &tip) {
        (Creation::Existing, None) => {
            refusals.add(
                crate::alignment::declared_nowhere(member, dir, &raw)
                    .by_verb(verb)
                    .judge(vcs),
            );
            return Ok(None);
        }
        (Creation::New, Some(_)) if !already_declared => {
            refusals.add(
                State::NameExists
                    .of(member)
                    .member()
                    .by_verb(verb)
                    .subject(tracking.local_counterpart().as_str())
                    .bind("<m>", member)
                    .bind("<b>", tracking.local_counterpart().as_str())
                    .checkout(dir)
                    .judge(vcs),
            );
            return Ok(None);
        }
        _ => {}
    }

    let was_pin = loaded.pinned(views, vcs, dir, member)?;

    if owned_in_feature {
        let creates = match (request.creation, &tip) {
            (Creation::New, None) => {
                let Some(at) = start_of_new_branch(loaded, vcs, views, dir, member, refusals)?
                else {
                    return Ok(None);
                };
                Some((raw, at))
            }
            _ => None,
        };
        return Ok(Some(EntryStep {
            member: member.clone(),
            branch: tracking,
            creates,
            comes_along: None,
            pin: None,
            was_pin,
            ahead_of_rev: false,
        }));
    }

    let mut ahead_of_rev = false;
    let (pin, creates) = match request.creation {
        Creation::Existing => {
            let tip = tip.expect("an existing branch has a tip");
            match &request.rev {
                None => (tip, None),
                Some(rev) => {
                    let Some(at) = views
                        .handle(vcs, dir)?
                        .resolve_spelled(&crate::vcs::Spelled::by_operator(rev.as_str()))?
                    else {
                        refusals.add(
                            State::NameNoSuchBranch
                                .of(member)
                                .member()
                                .subject(rev)
                                .checkout(dir)
                                .judge(vcs),
                        );
                        return Ok(None);
                    };
                    if !reaches_branch(vcs, views, dir, &at, &raw)? {
                        refusals.add(
                            State::PinNotOnDeclaredBranch
                                .of(member)
                                .member()
                                .subject(tracking.local_counterpart().as_str())
                                .only(&[ChoiceId::C25])
                                .bind("<m>", member)
                                .checkout(dir)
                                .judge(vcs),
                        );
                        return Ok(None);
                    }
                    ahead_of_rev = at != tip
                        && views
                            .store_handle(vcs, dir)?
                            .history()
                            .relation(tip.id(), at.id())
                            .is_ok_and(|rel| matches!(rel, Relation::Ahead(_)));
                    (at, None)
                }
            }
        }
        Creation::New => {
            let at = match (&request.rev, &tip, &was_pin) {
                (_, Some(tip), _) if already_declared && request.rev.is_none() => tip.clone(),
                (Some(rev), _, _) => match views
                    .handle(vcs, dir)?
                    .resolve_spelled(&crate::vcs::Spelled::by_operator(rev.as_str()))?
                {
                    Some(at) => at,
                    None => {
                        refusals.add(
                            State::NameNoSuchBranch
                                .of(member)
                                .member()
                                .subject(rev)
                                .checkout(dir)
                                .judge(vcs),
                        );
                        return Ok(None);
                    }
                },
                (None, _, Some(pin)) => pin.clone(),
                (None, _, None) => {
                    refusals.add(
                        State::PinNone
                            .of(member)
                            .member()
                            .only(&[ChoiceId::C25])
                            .bind("<m>", member)
                            .checkout(dir)
                            .judge(vcs),
                    );
                    return Ok(None);
                }
            };
            let creates = tip.is_none().then(|| (raw, at.clone()));
            (at, creates)
        }
    };
    Ok(Some(EntryStep {
        member: member.clone(),
        branch: tracking,
        creates,
        comes_along: None,
        pin: Some(pin),
        was_pin,
        ahead_of_rev,
    }))
}

#[allow(clippy::too_many_arguments)]
fn refused_name(
    refusals: &mut Report,
    vcs: &dyn Vcs,
    member: &RepoPath,
    verb: &'static str,
    state: State,
    name: &str,
    listing: &[&str],
    only: ChoiceId,
) -> Option<TrackingRef> {
    refusals.add(
        state
            .of(member)
            .member()
            .by_verb(verb)
            .subject(name)
            .listing(listing.iter().copied())
            .only(&[only])
            .bind("<m>", member)
            .judge(vcs),
    );
    None
}

/// Where a branch an owned or fork member of a feature declares starts: the
/// member's pin on the branch the feature lands into, else its pin here.
fn start_of_new_branch(
    loaded: &Loaded,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    member: &RepoPath,
    refusals: &mut Report,
) -> anyhow::Result<Option<ResolvedRevisionId>> {
    let version = match target_pin(views, loaded, member, refusals)? {
        TargetPin::Pinned(version) => Some(version),
        TargetPin::Lacks => loaded
            .old
            .as_ref()
            .and_then(|lock| lock.get_entry(member))
            .map(|held| held.version.clone()),
        TargetPin::Refused => return Ok(None),
    };
    let at = version.and_then(|version| {
        views
            .handle(vcs, dir)
            .and_then(|checkout| {
                checkout.resolve_spelled(&crate::vcs::Spelled::in_lock(version.as_str()))
            })
            .ok()
            .flatten()
    });
    if at.is_none() {
        refusals.add(
            State::PinNone
                .of(member)
                .member()
                .only(&[ChoiceId::C25])
                .bind("<m>", member)
                .checkout(dir)
                .judge(vcs),
        );
    }
    Ok(at)
}

enum TargetPin {
    Pinned(crate::vcs::CommitId),
    Lacks,
    Refused,
}

fn target_pin(
    views: &crate::views::Views,
    loaded: &Loaded,
    member: &RepoPath,
    refusals: &mut Report,
) -> anyhow::Result<TargetPin> {
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let dir = &loaded.project_dir;
    let Mode::Feature { branch } = &loaded.aligner.mode else {
        return Ok(TargetPin::Lacks);
    };
    let name = crate::records::BranchName::parse(vcs, branch).map_err(|e| {
        crate::untokened!(Owed, "`{branch}` is not a usable weave branch name: {e:?}")
    })?;
    let crate::records::Record::Feature { target, .. } =
        crate::branch::recorded_value(vcs, views, &loaded.project, dir, &name)?
    else {
        return Ok(TargetPin::Lacks);
    };
    let raw = RawRefName::new(target.as_str());
    let home = views
        .store(vcs, dir)
        .map(|view| view.project_url_remote())?;
    let tip = match crate::push_branch::newer_of_branch_and_upstream(
        vcs,
        views,
        dir,
        &raw,
        home.as_ref(),
    )? {
        crate::push_branch::NewerOfBranchAndUpstream::Tip(tip) => tip,
        crate::push_branch::NewerOfBranchAndUpstream::Nowhere => return Ok(TargetPin::Lacks),
        crate::push_branch::NewerOfBranchAndUpstream::Diverged { .. } => {
            refusals.add(
                State::PushBranchDiverged
                    .of(crate::workspace::project_rel_path(&loaded.project))
                    .project_repo()
                    .subject(target.as_str())
                    .checkout(dir)
                    .judge(vcs),
            );
            return Ok(TargetPin::Refused);
        }
    };
    let Ok(Some(text)) = views
        .store_handle(vcs, dir)
        .and_then(|store| store.history().text(tip.id(), LockFile::FILE_NAME))
    else {
        return Ok(TargetPin::Lacks);
    };
    let Ok(lock) = LockFile::from_json_str(&text) else {
        return Ok(TargetPin::Lacks);
    };
    Ok(match lock.get_entry(member) {
        Some(held) => TargetPin::Pinned(held.version.clone()),
        None => TargetPin::Lacks,
    })
}

/// Judge every `--set-branch` and `--set-new-branch` of a creating verb
/// against the workspace as the new branch will leave it, with `manifest` and
/// `lock` as its first commit starts from. Nothing is written. `moves` also
/// judges the move of each member this workspace aligns, and what the commit
/// would sweep up.
#[allow(clippy::too_many_arguments)]
pub(crate) fn judge_entries(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    verb: &'static str,
    (manifest, lock): (Manifest, Option<LockFile>),
    branch: (&crate::records::BranchName, &crate::records::Record),
    entries: &[BranchEntry],
    moves: bool,
    refusals: &mut Report,
) -> anyhow::Result<Vec<EntryStep>> {
    let (project, workweave_dir) = crate::lock::scope(ctx)?;
    let project_dir = project_dir(ctx.active_path(), &project);
    let aligner = Aligner::prospective(
        views,
        ctx.active_path(),
        &project,
        Accounting::scan_sharing(views, ctx.primary_path(), ctx.active_path(), &project)?,
        Some(branch),
    )?;
    let loaded = Loaded {
        project,
        project_dir,
        workweave_dir,
        manifest,
        old: lock,
        aligner,
    };
    let mut seen: Vec<&RepoPath> = Vec::new();
    for entry in entries {
        if seen.contains(&&entry.member) {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "rwv {verb}: {} is named by more than one --set-branch or --set-new-branch",
                entry.member
            );
        }
        seen.push(&entry.member);
    }
    let mut steps = Vec::new();
    for entry in entries {
        let step = judge_entry(views, ctx, &loaded, verb, entry, refusals)?;
        if let Some(step) = step.as_ref().filter(|_| moves) {
            Follows::by(views, ctx, &loaded, verb, (step.clone(), None), refusals)?;
        }
        steps.extend(step);
    }
    if moves && !steps.is_empty() {
        if let Err(e) = crate::manifest_commit::judge(views, &loaded.project_dir) {
            crate::member_url::merge_refusal(refusals, e)?;
        }
    }
    Ok(steps)
}

/// Do the steps `judge_entries` judged, in the first commit of the branch the
/// workspace is now on. Where that commit fails once the tools ran, `rwv lock
/// --commit` makes it.
pub(crate) fn apply_entries(
    ctx: &WorkspaceContext,
    verb: &'static str,
    steps: &[EntryStep],
    opts: crate::activate::ActivateOptions,
) -> anyhow::Result<()> {
    if steps.is_empty() {
        return Ok(());
    }
    let title = format!("{verb}: set member branches");
    let typed = ("lock", &["--commit"][..]);
    follow_each(
        ctx,
        verb,
        typed,
        None,
        opts,
        Some(&title),
        &|views, loaded, refusals| {
            let each = steps.iter();
            each.map(|step| Follows::by(views, ctx, loaded, verb, (step.clone(), None), refusals))
                .collect()
        },
    )
}

/// The arguments of `rwv member set-branch`.
pub struct SetBranch<'a> {
    pub repo: &'a str,
    pub branch: &'a str,
    pub new: bool,
    pub at: Option<&'a str>,
    pub url: Option<&'a str>,
}

fn candidate_plan(
    views: &crate::views::Views,
    aligner: &Aligner,
    member: &Member<'_>,
    step: &EntryStep,
    lock: &LockFile,
) -> anyhow::Result<Plan> {
    let (name, found, at) = match (&step.creates, &step.comes_along, &step.pin) {
        (Some((name, at)), ..) => (name.clone(), Found::Local { tip: at.clone() }, at.clone()),
        (None, Some(found), Some(at)) => {
            let name = RawRefName::new(step.branch.local_counterpart().as_str());
            (name, found.clone(), at.clone())
        }
        _ => return aligner.plan(views, member, Some(lock)),
    };
    let goes_forward = match &found {
        Found::Local { tip }
        | Found::LocalGivenUpstream { tip, .. }
        | Found::OnRemote { tip, .. } => *tip != at,
        Found::Foreign { .. } | Found::Nowhere => false,
    };
    Ok(Plan {
        target: Target::Branch {
            name,
            found,
            fast_forward_to: goes_forward.then(|| at.clone()),
        },
        pin: Pin::At(at),
        unfound: None,
        unaligned: false,
    })
}

/// A member as it is to follow another branch, judged for a plan that may have
/// more in it.
pub(crate) struct Follows {
    pub(crate) step: EntryStep,
    was: RepoEntry,
    after: RepoEntry,
    /// The entry gets another one.
    has_new_url: bool,
    dir: PathBuf,
    /// `None` where its checkout stays where it is.
    stands: Option<Stands>,
    relink: Relinking,
    /// What the branch it was on is without from then on.
    splits: Option<Splittable>,
}

impl Follows {
    /// Judge what `request` and a new `url` come to, adding every refusal to
    /// `refusals`. `None` where the branch itself refused.
    pub(crate) fn judged(
        views: &crate::views::Views,
        ctx: &WorkspaceContext,
        loaded: &Loaded,
        verb: &'static str,
        (request, url): (&BranchEntry, Option<&RepoUrl>),
        refusals: &mut Report,
    ) -> anyhow::Result<Option<Self>> {
        let Some(step) = judge_entry(views, ctx, loaded, verb, request, refusals)? else {
            return Ok(None);
        };
        Self::by(views, ctx, loaded, verb, (step, url), refusals).map(Some)
    }

    /// What a `step` that is judged and a new `url` come to, with every refusal to
    /// move the member there added to `refusals`.
    fn by(
        views: &crate::views::Views,
        ctx: &WorkspaceContext,
        loaded: &Loaded,
        verb: &'static str,
        (step, url): (EntryStep, Option<&RepoUrl>),
        refusals: &mut Report,
    ) -> anyhow::Result<Self> {
        let member = &step.member.clone();
        let was = loaded.manifest.get_entry(member);
        let was = was.expect("a judged member is in the manifest").clone();
        let mut after = was.clone();
        after.branch = step.branch.clone();
        let vcs = vcs_for(was.vcs_type);
        let located = loaded.checkout(ctx, member);
        let mut relink = Relinking::Stays;
        if let Some(url) = url {
            after.url = url.clone();
            relink = crate::member_url::judge_relink_of(
                vcs.as_ref(),
                views,
                member,
                &located.dir,
                &RawRefName::new(step.branch.local_counterpart().as_str()),
                &was.url,
                url,
                verb,
                refusals,
            )?;
        }
        let mut follows = Self {
            step,
            was,
            after,
            has_new_url: url.is_some(),
            dir: located.dir,
            stands: None,
            relink,
            splits: None,
        };
        let owned_in_feature =
            loaded.in_feature() && matches!(follows.was.role, Role::Owned | Role::Fork);
        if located.aligns && !owned_in_feature {
            let mut lock = loaded.old.clone().unwrap_or(LockFile {
                repositories: Default::default(),
            });
            follows.pins(&mut lock);
            let (step, of) = (&follows.step, (member, &follows.after));
            let mut stands = Stands::planned(views, of, follows.dir.clone(), |member| {
                candidate_plan(views, &loaded.aligner, member, step, &lock)
            })?;
            let held = stands.held(views, &loaded.aligner, Some(&lock), false)?;
            held.into_iter().for_each(|line| refusals.add(line));
            if step.creates.is_some() {
                stands.makes_its_branch();
            }
            follows.stands = Some(stands);
        }
        Ok(follows)
    }

    /// Judge what it comes to that the commits of `splits` go onto a branch of the
    /// member's own. `None` where that branch refused.
    pub(crate) fn split(
        views: &crate::views::Views,
        ctx: &WorkspaceContext,
        loaded: &Loaded,
        verb: &'static str,
        splits: Splittable,
        refusals: &mut Report,
    ) -> anyhow::Result<Option<Self>> {
        let Splittable {
            member, dir, own, ..
        } = &splits;
        refuse_claimed(views, loaded, (member, own.as_str()))?;
        let entry = loaded.manifest.get_entry(member);
        let entry = entry.expect("a judged member is in the manifest");
        let vcs = vcs_for(entry.vcs_type);
        let vcs = vcs.as_ref();
        let named = (vcs, member, own.as_str());
        let Some(branch) = judge_name(views, ctx, loaded, verb, named, refusals)? else {
            return Ok(None);
        };
        let head = views.head(vcs, dir)?;
        let (creates, comes_along) = match crate::alignment::find_e(vcs, views, dir, entry, own)? {
            Found::Nowhere => (Some((own.clone(), head.clone())), None),
            found => (None, Some(found)),
        };
        let step = EntryStep {
            member: member.clone(),
            branch,
            creates,
            comes_along,
            pin: Some(head),
            was_pin: loaded.pinned(views, vcs, dir, member)?,
            ahead_of_rev: false,
        };
        let mut follows = Self::by(views, ctx, loaded, verb, (step, None), refusals)?;
        if let Some(stands) = &follows.stands {
            // It would stay on the branch that goes back.
            let (member, plan) = (stands.member(), &stands.plan);
            let foreign = Aligner::takes_in_from_another(&member, plan, member.path);
            foreign.into_iter().for_each(|line| refusals.add(line));
        }
        follows.splits = Some(splits);
        Ok(Some(follows))
    }

    /// Whether the branch has the commit that the member was pinned at.
    pub(crate) fn has_the_old_pin(&self, views: &crate::views::Views) -> bool {
        let (Some(pin), Some(was)) = (&self.step.pin, &self.step.was_pin) else {
            return false;
        };
        let vcs = vcs_for(self.after.vcs_type);
        let store = views.store_handle(vcs.as_ref(), &self.dir);
        store.is_ok_and(|it| {
            it.history()
                .is_ancestor(was.id(), pin.id())
                .unwrap_or(false)
        })
    }

    /// Set the member's entry in `manifest`.
    pub(crate) fn declares(&self, manifest: &mut Manifest) {
        if let Some(mut held) = manifest.get_entry(&self.step.member).cloned() {
            held.branch = self.after.branch.clone();
            if self.has_new_url {
                held.url = self.after.url.clone();
            }
            manifest.insert_repo(self.step.member.clone(), held);
        }
    }

    /// Set the member's pin in `lock`, where it moves.
    pub(crate) fn pins(&self, lock: &mut LockFile) {
        let held = lock.get_entry(&self.step.member).cloned();
        let entry = match (&self.step.pin, held) {
            (Some(pin), _) => LockEntry {
                vcs_type: self.after.vcs_type,
                url: self.after.url.clone(),
                version: pin.id().clone(),
            },
            (None, Some(held)) if self.has_new_url => LockEntry {
                url: self.after.url.clone(),
                ..held
            },
            _ => return,
        };
        lock.insert_entry(self.step.member.clone(), entry);
    }

    /// Have `draft` make the branch where it isn't there yet, put the checkout on it
    /// and have the branch take in from where its url is.
    pub(crate) fn leads(
        &self,
        views: &crate::views::Views,
        (asking, draft): (&Snapshot<'_>, &mut Draft<Commit>),
        loaded: &Loaded,
        came: &mut Came,
    ) -> anyhow::Result<()> {
        let vcs = vcs_for(self.after.vcs_type);
        match (&self.stands, &self.step.creates) {
            (Some(stands), _) => {
                let of = (&loaded.aligner, &loaded.project);
                stands.leads(views, (asking, draft), of, came)?;
            }
            (None, Some((name, at))) => {
                let store = views.store_handle(vcs.as_ref(), &self.dir)?;
                let store = StoreAt(store.shared_dir().to_path_buf());
                let branch = BranchAt {
                    store,
                    branch: name.clone(),
                };
                draft.moves(RefAt::Branch(branch), Some(Commit::There(at.id().clone())));
            }
            (None, None) => {}
        }
        if let Some(splits) = &self.splits {
            crate::test_pause::point("split-judged");
            let store = views.store_handle(vcs.as_ref(), &self.dir)?;
            let shared = RefAt::Branch(BranchAt {
                store: StoreAt(store.shared_dir().to_path_buf()),
                branch: splits.shared.clone(),
            });
            let stands = asking.tip(&shared).map_err(crate::setter::unread)?;
            if stands != Some(Commit::There(splits.head.clone())) {
                crate::refuse!(
                    RefusalKind::ChangedSinceJudged,
                    "{}: '{}' moved while this was judged; run this again",
                    splits.member,
                    splits.shared
                );
            }
            draft.moves(shared, Some(Commit::There(splits.back_to.clone())));
        }
        self.relink.planned(vcs.as_ref(), &self.dir, draft)
    }

    /// Say where the member is pinned then.
    pub(crate) fn tell_pin(&self, views: &crate::views::Views, verb: &str) -> anyhow::Result<()> {
        if let Some(pin) = &self.step.pin {
            let (member, now) = (&self.step.member, &self.after.branch);
            let pin = pin.id().short();
            eprintln!("rwv {verb}: {member}: pinned at {pin} on {now}");
        }
        self.tell_repin(views, verb)
    }

    /// Say that the pin moved otherwise than forward.
    fn tell_repin(&self, views: &crate::views::Views, verb: &str) -> anyhow::Result<()> {
        let (Some(pin), Some(was)) = (&self.step.pin, &self.step.was_pin) else {
            return Ok(());
        };
        let (vcs, member) = (vcs_for(self.after.vcs_type), &self.step.member);
        crate::lock::report_backward_repin(vcs.as_ref(), views, &self.dir, verb, member, was, pin)
    }

    /// Say what the files don't show, once all is written.
    fn tell(
        &self,
        views: &crate::views::Views,
        verb: &'static str,
        loaded: &Loaded,
    ) -> anyhow::Result<()> {
        let (step, member) = (&self.step, &self.step.member);
        let (was, now) = (&self.was.branch, &step.branch);
        eprintln!("rwv {verb}: {member}: branch {was} -> {now}");
        match (&self.splits, &step.creates) {
            (Some(splits), _) => eprintln!("rwv {verb}: {member}: {}", splits.done()),
            (None, Some((name, at))) => {
                let at = at.id().short();
                eprintln!("rwv {verb}: {member}: created {name} at {at}");
            }
            (None, None) => {}
        }
        let vcs = vcs_for(self.after.vcs_type);
        let vcs = vcs.as_ref();
        if let Some(lines) = self.relink.describe(vcs, member) {
            eprintln!("rwv {verb}: {lines}");
        }
        self.tell_repin(views, verb)?;
        let aligner = &loaded.aligner;
        let own = aligner.checked_out().map(|branch| {
            let project = crate::workspace::project_rel_path(&loaded.project);
            format!("{branch} ({project})")
        });
        let mut others = (aligner.accounting).declarers(member, now.local_counterpart().as_str());
        others.retain(|declarer| Some(declarer) != own.as_ref());
        if !others.is_empty() {
            let shared = crate::diagnosis::fact_text(&crate::diagnosis::Fact {
                kind: crate::diagnosis::FactKind::Shared,
                about: Some(format!(
                    "{} is also declared by {}; a landing into any of them moves it",
                    now.local_counterpart().as_str(),
                    others.join(", ")
                )),
            });
            eprintln!("rwv {verb}: {member}: {shared}");
        }
        if step.ahead_of_rev {
            eprintln!(
                "rwv {verb}: {member}: {now} is ahead of the pin: a landing merges into its tip, \
                 so a member whose pin must stay put needs a branch of its own (`rwv member \
                 set-branch {member} <b> --new --at <rev>`)"
            );
        }
        Ok(())
    }
}

/// Execute `rwv member set-branch <repo> <branch> [--new] [--at <rev>]
/// [--url <url>]`.
///
/// Every refusal is reported before anything changes. The branch, the member's
/// checkout, the entry and the pin then change together, and one commit carries the
/// entry and the pin and nothing else the project repo holds uncommitted.
pub fn run_set_branch(
    request: SetBranch<'_>,
    ctx: &WorkspaceContext,
    opts: crate::activate::ActivateOptions,
) -> anyhow::Result<()> {
    let url: Option<RepoUrl> = request.url.map(str::parse).transpose()?;
    let entry = BranchEntry {
        member: RepoPath::new(request.repo)?,
        branch: request.branch.to_owned(),
        rev: request.at.map(str::to_owned),
        creation: match request.new {
            true => Creation::New,
            false => Creation::Existing,
        },
    };
    let mut typed = vec![request.repo, request.branch];
    typed.extend(request.new.then_some("--new"));
    typed.extend(request.at.iter().flat_map(|at| ["--at", at]));
    typed.extend(request.url.iter().flat_map(|url| ["--url", url]));
    follow_each(
        ctx,
        VERB,
        (VERB, &typed),
        None,
        opts,
        None,
        &|views, loaded, refusals| {
            refuse_claimed(views, loaded, (&entry.member, &entry.branch))?;
            let of = (&entry, url.as_ref());
            let follows = Follows::judged(views, ctx, loaded, VERB, of, refusals)?;
            Ok(follows.into_iter().collect())
        },
    )
}

pub(crate) type Judges<'j> =
    dyn Fn(&crate::views::Views, &Loaded, &mut Report) -> anyhow::Result<Vec<Follows>> + 'j;

/// Have the members that `judges` answers follow their branches, with one commit under
/// `title`, or under the one member's name without that. Where that commit fails once
/// the tools ran, `commits` makes it, or what was `typed`.
pub(crate) fn follow_each(
    ctx: &WorkspaceContext,
    verb: &'static str,
    typed: (&str, &[&str]),
    commits: Option<&str>,
    opts: crate::activate::ActivateOptions,
    title: Option<&str>,
    judges: &Judges<'_>,
) -> anyhow::Result<()> {
    let last = RefCell::new(None);
    let setter = |listed: &[Listed<'_, '_>]| {
        let [listed] = listed else {
            unreachable!("one project is asked of");
        };
        let views = Rc::clone(listed.views());
        crate::branch::require_recorded_unwritten(&views, ctx)?;
        let loaded = Loaded::of(&views, ctx, listed.declared.file.clone(), listed.lock()?)?;
        let mut refusals = Report::default();
        let mut each = judges(&views, &loaded, &mut refusals)?;
        refusals.into_result()?;
        let mut lines = String::new();
        for follows in &mut each {
            let member = &follows.step.member;
            let committed = listed.declared.committed.as_ref();
            if let Some(committed) = committed.and_then(|it| it.get_entry(member)) {
                follows.was.branch = committed.branch.clone();
            }
            let (was, now) = (&follows.was.branch, &follows.after.branch);
            lines += &format!("\n  - {member}: branch {was} -> {now}");
        }
        let one = each
            .first()
            .map(|it| format!("{verb} {} {}", it.step.member, it.after.branch));
        let title = title.map(str::to_owned).or(one).unwrap_or_default();
        let members = each.iter().map(|follows| follows.step.member.clone());
        let naming = Naming::by_name(verb, members);
        let of = Rc::new((loaded, each));
        last.replace(Some(Rc::clone(&of)));
        let [declares, pins, leads] = [(); 3].map(|()| Rc::clone(&of));
        Ok(vec![Edit {
            makes: Box::new(move |manifest| declares.1.iter().for_each(|it| it.declares(manifest))),
            locks: Some(Box::new(move |lock| {
                pins.1.iter().for_each(|it| it.pins(lock))
            })),
            message: format!("{title}\n{lines}"),
            naming,
            carries: Some(Box::new(move |asking, draft, _| {
                let (loaded, each) = &*leads;
                let mut came = Came::default();
                came.verb = Some(verb);
                for follows in each {
                    follows.leads(&views, (asking, draft), loaded, &mut came)?;
                }
                Ok(Some(came))
            })),
            ..Edit::default()
        }])
    };
    let stands = crate::setter::set_each_with_tools(&[ctx], typed, commits, opts, &setter)?;
    let of = last.take().filter(|_| stands);
    let Some((loaded, each)) = of.as_deref() else {
        return Ok(());
    };
    let views = &crate::views::Views::new();
    each.iter()
        .try_for_each(|follows| follows.tell(views, verb, loaded))
}

/// Refuse where a landing of another run is to move the project's branch, or that one
/// of `member`.
fn refuse_claimed(
    views: &crate::views::Views,
    loaded: &Loaded,
    (member, branch): (&RepoPath, &str),
) -> anyhow::Result<()> {
    use crate::manifest::RepoKey;
    let vcs = project_vcs();
    let on = crate::branch::checked_out(vcs.as_ref(), views, &loaded.project_dir)?;
    let member = RepoKey::Member(member.clone());
    let moved: Vec<_> = on
        .map(|on| (RepoKey::Project, on))
        .into_iter()
        .chain([(member, branch.to_owned())])
        .collect();
    crate::landing_claim::refuse_moving_claimed(
        vcs.as_ref(),
        views,
        &loaded.project_dir,
        &loaded.project,
        &moved,
        None,
    )
}
