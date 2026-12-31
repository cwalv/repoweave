//! `rwv member set-branch`, and the entry-setting step the creating verbs run
//! for `--set-branch` and `--set-new-branch`: declare a branch for a member,
//! pin the member on it, and switch the member onto it.

use crate::alignment::planned::{Came, Stands};
use crate::alignment::{Accounting, Aligner, Applied, Found, Member, Mode, Pin, Plan, Target};
use crate::diagnosis::{ChoiceId, Report, State};
use crate::manifest::{
    LockEntry, LockFile, Manifest, Project, ProjectName, RepoEntry, RepoPath, RepoUrl, Role,
};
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

    pub(crate) fn in_feature(&self) -> bool {
        matches!(self.aligner.mode, Mode::Feature { .. })
    }
}

pub(crate) struct MemberDir {
    pub(crate) dir: PathBuf,
    pub(crate) aligns: bool,
}

/// What the entry-setting step decided, judged and not yet done.
#[derive(Debug)]
pub(crate) struct EntryStep {
    pub(crate) member: RepoPath,
    pub(crate) branch: TrackingRef,
    creates: Option<(RawRefName, ResolvedRevisionId)>,
    pub(crate) pin: Option<ResolvedRevisionId>,
    pub(crate) was_pin: Option<ResolvedRevisionId>,
    pub(crate) ahead_of_rev: bool,
}

impl EntryStep {
    /// Create the branch where the step creates one, then set the entry in
    /// `manifest` and the pin in `lock`. This is the step a creating verb runs
    /// for each `--set-branch` and `--set-new-branch`, after judging every one
    /// of them, with no relock between.
    pub(crate) fn apply(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        manifest: &mut Manifest,
        lock: &mut LockFile,
    ) -> anyhow::Result<()> {
        if let Some((name, at)) = &self.creates {
            if views
                .store(vcs, dir)
                .map(|view| view.resolved_tip(name))?
                .is_none()
            {
                views.store_write(vcs, dir, |store, _| {
                    Ok(((), crate::vcs::create_branch(store, name, at.id(), None)?))
                })?;
            }
        }
        let mut entry = manifest
            .get_entry(&self.member)
            .cloned()
            .expect("a judged member is in the manifest");
        entry.branch = self.branch.clone();
        manifest.insert_repo(self.member.clone(), entry.clone());
        if let Some(pin) = &self.pin {
            lock.insert_entry(
                self.member.clone(),
                crate::manifest::LockEntry {
                    vcs_type: entry.vcs_type,
                    url: entry.url.clone(),
                    version: pin.id().clone(),
                },
            );
        }
        Ok(())
    }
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

    let tracking = match TrackingRef::parse(RawRefName::new(request.branch.clone())) {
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
                .context(format!("'{}' is not a usable branch name", request.branch)));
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

    let was_pin = match crate::alignment::pin_of(vcs, views, dir, loaded.old.as_ref(), member)? {
        Pin::At(at) => Some(at),
        Pin::None | Pin::Unreachable => None,
    };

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
) -> Option<EntryStep> {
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

/// Judge the move of a member onto the branch `step` declares: the lines that
/// say why it cannot leave where it is.
#[allow(clippy::too_many_arguments)]
pub(crate) fn judge_move(
    loaded: &Loaded,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    member: &RepoPath,
    dir: &Path,
    after: &RepoEntry,
    step: &EntryStep,
    lock: &LockFile,
    refusals: &mut Report,
) -> anyhow::Result<()> {
    let candidate = Member {
        path: member,
        entry: after,
        dir,
        vcs,
    };
    let plan = candidate_plan(views, &loaded.aligner, &candidate, step, lock)?;
    for line in loaded.aligner.blocked(views, &candidate, &plan, member)? {
        refusals.add(line);
    }
    Ok(())
}

/// Put the member where `lock` and its entry say, reporting what that found.
/// The notes are what the verb adds to its own report.
#[allow(clippy::too_many_arguments)]
pub(crate) fn align_member(
    loaded: &Loaded,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    member: &RepoPath,
    dir: &Path,
    after: &RepoEntry,
    lock: &LockFile,
    verb: &str,
) -> anyhow::Result<Vec<String>> {
    let candidate = Member {
        path: member,
        entry: after,
        dir,
        vcs,
    };
    let plan = loaded.aligner.plan(views, &candidate, Some(lock))?;
    let mut notes = Vec::new();
    let mut report = Report::default();
    match loaded.aligner.apply(views, &candidate, &plan, member)? {
        Applied::Aligned {
            facts, notes: more, ..
        } => {
            for fact in &facts {
                notes.push(crate::diagnosis::fact_text(fact));
            }
            for line in more {
                report.add(line);
            }
        }
        Applied::Left { judged } => {
            for line in judged {
                report.add(line);
            }
        }
    }
    if !report.is_empty() {
        eprint!("{}", report.render_completed(verb));
    }
    Ok(notes)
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
    let mut pinned = loaded.old.clone().unwrap_or(LockFile {
        repositories: Default::default(),
    });
    for entry in entries {
        let Some(step) = judge_entry(views, ctx, &loaded, verb, entry, refusals)? else {
            continue;
        };
        let member_entry = loaded
            .manifest
            .get_entry(&entry.member)
            .expect("a judged member is in the manifest");
        let located = loaded.checkout(ctx, &entry.member);
        let owned_in_feature =
            loaded.in_feature() && matches!(member_entry.role, Role::Owned | Role::Fork);
        let mut after = member_entry.clone();
        after.branch = step.branch.clone();
        if let Some(pin) = &step.pin {
            pinned.insert_entry(
                entry.member.clone(),
                crate::manifest::LockEntry {
                    vcs_type: after.vcs_type,
                    url: after.url.clone(),
                    version: pin.id().clone(),
                },
            );
        }
        if moves && located.aligns && !owned_in_feature {
            let vcs = vcs_for(after.vcs_type);
            judge_move(
                &loaded,
                vcs.as_ref(),
                views,
                &entry.member,
                &located.dir,
                &after,
                &step,
                &pinned,
                refusals,
            )?;
        }
        steps.push(step);
    }
    if moves && !steps.is_empty() {
        if let Err(e) = crate::manifest_commit::judge(views, &loaded.project_dir) {
            crate::member_url::merge_refusal(refusals, e)?;
        }
    }
    Ok(steps)
}

/// Run the steps `judge_entries` judged, in the first commit of the branch
/// the workspace is now on: the branches they create, the entries and pins
/// they set, each member they move, and one commit for all of them with no
/// relock between.
pub(crate) fn apply_entries(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    verb: &'static str,
    steps: &[EntryStep],
    opts: crate::activate::ActivateOptions,
) -> anyhow::Result<()> {
    if steps.is_empty() {
        return Ok(());
    }
    let loaded = Loaded::open(views, ctx)?;
    let mut manifest = loaded.manifest.clone();
    let mut lock = loaded.old.clone().unwrap_or(LockFile {
        repositories: Default::default(),
    });
    let mut moved: Vec<(&EntryStep, MemberDir, crate::manifest::RepoEntry)> = Vec::new();
    for step in steps {
        let entry = manifest
            .get_entry(&step.member)
            .expect("a judged member is in the manifest")
            .clone();
        let located = loaded.checkout(ctx, &step.member);
        let vcs = vcs_for(entry.vcs_type);
        let aligns = located.aligns
            && !(loaded.in_feature() && matches!(entry.role, Role::Owned | Role::Fork));
        if aligns {
            views.keep_unpreserved_head(vcs.as_ref(), &located.dir)?;
        }
        step.apply(vcs.as_ref(), views, &located.dir, &mut manifest, &mut lock)?;
        if aligns {
            let mut after = entry.clone();
            after.branch = step.branch.clone();
            moved.push((step, located, after));
        }
    }
    let touches_lock = steps.iter().any(|step| step.pin.is_some());
    let made = crate::add_remove::settle_manifest_and_lock(
        ctx,
        &loaded.project,
        Some(&manifest),
        touches_lock.then_some((views, &lock)),
        opts,
    )?;
    for (step, located, after) in &moved {
        let vcs = vcs_for(after.vcs_type);
        for note in align_member(
            &loaded,
            vcs.as_ref(),
            views,
            &step.member,
            &located.dir,
            after,
            &lock,
            verb,
        )? {
            eprintln!("rwv {verb}: {}: {note}", step.member);
        }
    }

    let edits: Vec<(RepoPath, crate::manifest::RepoEntry)> = steps
        .iter()
        .map(|step| {
            let mut held = manifest
                .get_entry(&step.member)
                .cloned()
                .expect("a judged member is in the manifest");
            held.branch = step.branch.clone();
            (step.member.clone(), held)
        })
        .collect();
    let edit_manifest = move |m: &mut Manifest| {
        for (member, held) in &edits {
            if m.get_entry(member).is_some() {
                m.insert_repo(member.clone(), held.clone());
            }
        }
    };
    let pins: Vec<(RepoPath, crate::manifest::LockEntry)> = steps
        .iter()
        .filter_map(|step| {
            let pin = step.pin.as_ref()?;
            let entry = manifest.get_entry(&step.member)?;
            Some((
                step.member.clone(),
                crate::manifest::LockEntry {
                    vcs_type: entry.vcs_type,
                    url: entry.url.clone(),
                    version: pin.id().clone(),
                },
            ))
        })
        .collect();
    let edit_lock = move |l: &mut LockFile| {
        for (member, entry) in &pins {
            l.insert_entry(member.clone(), entry.clone());
        }
    };
    let listing: String = steps
        .iter()
        .map(|step| {
            let was = loaded
                .manifest
                .get_entry(&step.member)
                .map(|e| e.branch.to_string())
                .unwrap_or_default();
            format!("\n  - {}: branch {was} -> {}", step.member, step.branch)
        })
        .collect();
    crate::manifest_commit::commit(
        views,
        &crate::manifest_commit::MemberCommit {
            project: &loaded.project,
            root: ctx.active_path(),
            project_dir: &loaded.project_dir,
            edit_manifest: &edit_manifest,
            edit_lock: touches_lock.then_some(&edit_lock as &dyn Fn(&mut LockFile)),
            made: Some(&made),
            message: &format!("{verb}: set member branches\n{listing}"),
            naming: crate::repin::Naming::by_name(
                verb,
                steps.iter().map(|step| step.member.clone()),
            ),
        },
    )?;
    for step in steps {
        eprintln!("rwv {verb}: {}: branch -> {}", step.member, step.branch);
    }
    Ok(())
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
    let Some((name, at)) = step.creates.clone() else {
        return aligner.plan(views, member, Some(lock));
    };
    Ok(Plan {
        target: Target::Branch {
            name,
            found: Found::Local { tip: at.clone() },
            fast_forward_to: None,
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
        let member = &request.member;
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
        if let Some((name, at)) = &step.creates {
            let at = at.id().short();
            eprintln!("rwv {verb}: {member}: created {name} at {at}");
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
    set_branch_as(VERB, request, ctx, opts)
}

/// `verb` is the one whose lines are said; what is typed to go on is set-branch's.
pub(crate) fn set_branch_as(
    verb: &'static str,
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
    let member = &entry.member;
    let mut typed = vec![request.repo, request.branch];
    typed.extend(request.new.then_some("--new"));
    typed.extend(request.at.iter().flat_map(|at| ["--at", at]));
    typed.extend(request.url.iter().flat_map(|url| ["--url", url]));
    let last = RefCell::new(None);
    let setter = |listed: &[Listed<'_, '_>]| {
        let [listed] = listed else {
            unreachable!("one project is asked of");
        };
        let views = Rc::clone(listed.views());
        crate::branch::require_recorded_unwritten(&views, ctx)?;
        let loaded = Loaded::of(&views, ctx, listed.declared.file.clone(), listed.lock()?)?;
        refuse_claimed(&views, &loaded, &entry)?;
        let mut refusals = Report::default();
        let of = (&entry, url.as_ref());
        let follows = Follows::judged(&views, ctx, &loaded, verb, of, &mut refusals)?;
        refusals.into_result()?;
        let mut follows = follows.expect("an unrefused judgment has a step");
        let committed = listed.declared.committed.as_ref();
        if let Some(committed) = committed.and_then(|it| it.get_entry(member)) {
            follows.was.branch = committed.branch.clone();
        }
        let (was, now) = (&follows.was.branch, &follows.after.branch);
        let message = format!("{verb} {member} {now}\n\n  - {member}: branch {was} -> {now}");
        let of = Rc::new((loaded, follows));
        last.replace(Some(Rc::clone(&of)));
        let [declares, pins, leads] = [(); 3].map(|()| Rc::clone(&of));
        Ok(vec![Edit {
            makes: Box::new(move |manifest| declares.1.declares(manifest)),
            locks: Some(Box::new(move |lock| pins.1.pins(lock))),
            message,
            naming: Naming::by_name(verb, [member.clone()]),
            carries: Some(Box::new(move |asking, draft, _| {
                let (loaded, follows) = &*leads;
                let mut came = Came::default();
                follows.leads(&views, (asking, draft), loaded, &mut came)?;
                Ok(Some(came))
            })),
            ..Edit::default()
        }])
    };
    let stands = crate::setter::set_each_with_tools(&[ctx], (VERB, &typed), opts, &setter)?;
    let of = last.take().filter(|_| stands);
    let Some((loaded, follows)) = of.as_deref() else {
        return Ok(());
    };
    follows.tell(&crate::views::Views::new(), verb, loaded)
}

/// Refuse where a landing of another run is to move the project's branch, or the one
/// that `entry` names.
fn refuse_claimed(
    views: &crate::views::Views,
    loaded: &Loaded,
    entry: &BranchEntry,
) -> anyhow::Result<()> {
    use crate::manifest::RepoKey;
    let vcs = project_vcs();
    let on = crate::branch::checked_out(vcs.as_ref(), views, &loaded.project_dir)?;
    let member = RepoKey::Member(entry.member.clone());
    let moved: Vec<_> = on
        .map(|on| (RepoKey::Project, on))
        .into_iter()
        .chain([(member, entry.branch.clone())])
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
