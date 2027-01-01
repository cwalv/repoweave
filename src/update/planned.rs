//! The members of a workspace where the branch that is checked out has them: what no
//! plan can make comes first, each whole by itself, and then all of them in one plan.

use super::{MemberOutcomeOutput, MemberOutcomeStatus, UpdateJsonOutput, UPDATE_SCHEMA_URL};
use crate::activate::ActivateOptions;
use crate::alignment::planned::{tells_made, Says};
use crate::alignment::{Accounting, Aligner, Member};
use crate::diagnosis::{FactOutput, Report};
use crate::manifest::{LockFile, Manifest, ProjectName, RepoEntry, RepoPath, Role};
use crate::member_selection::MemberSelection;
use crate::parallel::{run_in_parallel, OutputMode};
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft};
use crate::stdout::Diverted;
use crate::switch::planned::{By, Came, LackedPins, Moves, Onto, Stay, Then};
use crate::vcs::{project_vcs, vcs_for, Vcs};
use crate::views::Views;
use crate::workspace::{project_dir, Checkout, WorkspaceContext};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::Path;

/// A run of `rwv update`, or the part of another verb that is the same.
pub(crate) struct Updating<'a> {
    pub(crate) verb: &'static str,
    pub(crate) selection: &'a MemberSelection,
    pub(crate) jobs: usize,
    pub(crate) output: OutputMode,
    pub(crate) activation: ActivateOptions,
    /// The members whose remotes were asked for their pins already.
    pub(crate) asked: &'a BTreeSet<RepoPath>,
    pub(crate) then: Then,
    /// Submodules are fetched, filled and put where their members record them.
    pub(crate) has_submodules_follow: bool,
}

/// What `rwv.toml` and `rwv.lock` have in the checkout of the project at `dir`.
fn project_files(
    vcs: &dyn Vcs,
    views: &Views,
    dir: &Path,
) -> anyhow::Result<(Manifest, Option<LockFile>)> {
    let (manifest, lock) = match views.on(vcs, dir)?.commit() {
        Some(_) => crate::switch::project_files(vcs, views, dir, &views.head(vcs, dir)?)?,
        None => {
            let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME));
            (manifest, crate::lock::read_old_lock(dir)?)
        }
    };
    Ok((manifest?, lock))
}

/// What came before the plan.
#[derive(Default)]
struct Brought {
    /// Those that stay without what they lack.
    stay: Vec<Stay>,
    /// Something was written, and what was read before is no more so.
    is_read_anew: bool,
    has_come: bool,
}

impl Updating<'_> {
    pub(crate) fn runs(&self, typed_in: &WorkspaceContext) -> anyhow::Result<UpdateJsonOutput> {
        let diverted = self.output.is_json().then(Diverted::begin);
        let only = match self.then {
            Then::Done => only_project(typed_in)?,
            Then::Tools | Then::Rest => None,
        };
        let bound;
        let ctx = match &only {
            Some(project) => {
                bound = WorkspaceContext::resolve_for_project(typed_in.active_path(), project)?;
                &bound
            }
            None => typed_in,
        };
        let project = ctx.require_active_project_on_disk()?.clone();
        let (dir, vcs) = (project_dir(ctx.active_path(), &project), project_vcs());
        let vcs = vcs.as_ref();
        let (moving, first) = Moves::begun(ctx, (&project, &dir), vcs, self.verb)?;
        let moving = Moves {
            leaves_behind: true,
            jobs: self.jobs,
            then: match &only {
                Some(_) => Then::Tools,
                None => self.then,
            },
            ..moving
        };
        let brought = self.brings(&moving, &first)?;
        let first = RefCell::new((!brought.is_read_anew).then_some(first));
        let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>, lacks: &mut LackedPins| {
            let views = first.take().unwrap_or_default();
            self.updates(&moving, &views, &brought, (asking, draft), lacks)
        };
        let args = self.selection.filter().typed();
        let args = args.flat_map(|(flag, value)| [flag.to_owned(), value.to_owned()]);
        let ((manifest, came), ended) = moving.written(args.collect(), &look)?;
        let views = &Views::new();
        let finished = moving.finishes(views, &came, ended.as_ref())?;
        let mut skipped = Vec::from_iter(finished.skipped);
        if let Some(project) = &only {
            outln!(
                "rwv {}: activating project '{project}', the only project in this weave (none \
                 was active)",
                self.verb
            );
            let activation = self.activation;
            let activated =
                crate::activate::activate_with_options(views, project, typed_in, activation);
            skipped.extend(activated?);
        }
        drop(diverted);
        Ok(UpdateJsonOutput {
            schema: UPDATE_SCHEMA_URL.to_owned(),
            outcomes: self.outcomes(ctx, &manifest, &came),
            judged: came.members.notes.output(),
            placements: finished.placements,
            resolution: Some(ctx.resolution()),
            skipped,
        })
    }

    fn covers(&self, member: &RepoPath, role: Role) -> bool {
        self.selection.covers(member, role)
    }

    /// The aligner of the workspace as it is, or why it isn't one that can be aligned.
    fn aligner(&self, moving: &Moves<'_>, views: &Views) -> anyhow::Result<Aligner> {
        let (ctx, project) = (moving.ctx, moving.project);
        let (root, primary) = (ctx.active_path(), ctx.primary_path());
        crate::branch::require_recorded(views, ctx)?;
        let accounting = Accounting::scan_sharing(views, primary, root, project)?;
        let aligner = Aligner::open(views, root, project, accounting)?;
        super::refuse_detached_project(views, &aligner, self.verb)?;
        if matches!(ctx.checkout, Checkout::Workweave { .. }) {
            return Ok(aligner.carrying_edits());
        }
        let outgoing = crate::shared_members::outgoing(primary, project);
        let is_presented_next = self.then == Then::Tools;
        Ok(match outgoing.filter(|_| is_presented_next) {
            Some(outgoing) => {
                let none = Accounting::default();
                aligner.leaving(Aligner::open(views, primary, &outgoing, none)?)
            }
            None => {
                let covers = |member: &RepoPath, role| self.covers(member, role);
                crate::shared_members::refuse_moving(views, primary, project, &covers)?;
                aligner
            }
        }
        .carrying_edits())
    }

    /// Bring what no plan can make: the clones that aren't there, the checkouts that are
    /// gone and that a clone still has a record of, and the commit of a member on a
    /// branch without one. Nothing comes where the run is refused.
    fn brings(&self, moving: &Moves<'_>, views: &Views) -> anyhow::Result<Brought> {
        let (ctx, mut brought) = (moving.ctx, Brought::default());
        let (root, primary) = (ctx.active_path(), ctx.primary_path());
        let is_absent = |member: &RepoPath| {
            let at = root.join(member.as_path());
            !at.exists() || crate::workweave::is_dangling_link(&at)
        };
        let (manifest, lock) = project_files(moving.vcs, views, moving.dir)?;
        let lock = lock.as_ref();
        super::warns_of_orphans(self.verb, &manifest, lock);
        let covered = manifest.iter_entries();
        let covered = covered.filter(|(member, entry)| self.covers(member, entry.role));
        let (absent, present): (Vec<_>, Vec<_>) =
            covered.partition(|(member, _)| is_absent(member));
        let is_without_a_commit = |(member, entry): &(&RepoPath, &RepoEntry)| {
            let (vcs, at) = (vcs_for(entry.vcs_type), root.join(member.as_path()));
            let on = Views::new().on(vcs.as_ref(), &at);
            on.is_ok_and(|on| on.commit().is_none())
        };
        let without_a_commit: Vec<_> = present.into_iter().filter(is_without_a_commit).collect();
        if absent.is_empty() && without_a_commit.is_empty() {
            return Ok(brought);
        }
        let aligner = self.aligner(moving, views)?;
        brought.is_read_anew = true;
        let (no_clone, gone): (Vec<_>, Vec<_>) = absent
            .into_iter()
            .partition(|(member, _)| !primary.join(member.as_path()).exists());
        let births = super::shared_store_lock(ctx, moving.project)?;
        let born = [births.as_ref(), lock];
        let came = run_in_parallel(&no_clone, self.jobs, |_, (member, entry)| {
            self.clones(primary, member, entry, &born)
        });
        for ((member, _), came) in no_clone.into_iter().zip(came) {
            match came {
                // In a workweave it's the checkout made from it that comes.
                Ok(()) => brought.has_come |= root == primary,
                Err(why) => brought.stay.push(Stay::of(member, &why).has_none()),
            }
        }
        for of in gone {
            match self.comes_back(moving, of, lock) {
                Ok(has_come) => brought.has_come |= has_come,
                Err(why) => brought.stay.push(Stay::of(of.0, &why).has_none()),
            }
        }
        for of in without_a_commit {
            match gets_a_commit(&aligner, root, of, lock) {
                Ok(has_come) => brought.has_come |= has_come,
                Err(why) => brought.stay.push(Stay::of(of.0, &why)),
            }
        }
        Ok(brought)
    }

    fn clones(
        &self,
        primary: &Path,
        member: &RepoPath,
        entry: &RepoEntry,
        births: &[Option<&LockFile>],
    ) -> anyhow::Result<()> {
        let (place, vcs) = (primary.join(member.as_path()), vcs_for(entry.vcs_type));
        let (verb, vcs, views) = (self.verb, vcs.as_ref(), &Views::new());
        let birth = births
            .iter()
            .flatten()
            .find_map(|lock| lock.get_entry(member));
        let says = |line: &str| outln!("{line}");
        crate::alignment::one_by_one::clone_member(
            verb, vcs, views, member, entry, &place, birth, &says,
        )?;
        let (role, recurse) = (entry.role, entry.recurse_submodules);
        let prefix = format!("rwv {verb}: ");
        crate::workweave::fetch_member_submodules(
            vcs, views, &place, member, role, recurse, &prefix,
        );
        crate::settle::settle(vcs, &place, role).map(drop)
    }

    /// Bring back the checkout of a member whose folder is gone, or whose link leads
    /// nowhere, by what its clone still has of it. Where that is nothing the plan makes
    /// a new one, `false`.
    fn comes_back(
        &self,
        moving: &Moves<'_>,
        (member, entry): (&RepoPath, &RepoEntry),
        lock: Option<&LockFile>,
    ) -> anyhow::Result<bool> {
        let (ctx, project) = (moving.ctx, moving.project);
        let Checkout::Workweave { name, dir, .. } = &ctx.checkout else {
            return Ok(false);
        };
        let (root, primary) = (ctx.active_path(), ctx.primary_path());
        let [at, clone] = [root, primary].map(|root| root.join(member.as_path()));
        let (vcs, views) = (vcs_for(entry.vcs_type), &Views::new());
        let vcs = vcs.as_ref();
        if crate::workweave::stand_in(vcs, views, &at, &clone).is_some() {
            return Ok(false);
        }
        let has_record = views.store(vcs, &clone)?.registration(&at).is_some();
        if !has_record && !at.exists() {
            return Ok(false);
        }
        let pin = lock.and_then(|lock| lock.get_entry(member));
        let start = match pin {
            Some(pin) => pin.version.clone(),
            None => views.head(vcs, &clone)?.id().clone(),
        };
        let (role, recurse, start) = (entry.role, entry.recurse_submodules, start.as_str());
        let name = name.require(dir.as_path(), project)?;
        let made = crate::workweave::materialize_member(
            vcs, views, primary, root, project, name, member, role, recurse, start, None,
        )?;
        tells_made(self.verb, member, &made, made.files);
        Ok(true)
    }

    fn updates(
        &self,
        moving: &Moves<'_>,
        views: &Views,
        brought: &Brought,
        (asking, draft): (&Snapshot<'_>, &mut Draft<Commit>),
        lacks: &mut LackedPins,
    ) -> anyhow::Result<(Manifest, Came)> {
        moving.asks(asking, views)?;
        let aligner = self.aligner(moving, views)?;
        let of_project = moving.stays_on_its_branch(views)?;
        let (manifest, lock) = project_files(moving.vcs, views, moving.dir)?;
        let record = aligner.record.clone();
        let onto = Onto {
            of_project,
            branch: record.as_ref().map(|(branch, record)| (branch, record)),
            writes_record: false,
            manifest: &manifest,
            lock: lock.as_ref(),
        };
        let stay = &brought.stay;
        let stays = |member: &RepoPath| stay.iter().any(|stay| stay.member == *member);
        let by = By {
            aligner,
            shared: BTreeSet::new(),
            covers: &|member, role| self.covers(member, role) && !stays(member),
            stores_state: self.selection.stores_state(),
            has_submodules_follow: self.has_submodules_follow,
        };
        let mut report = Report::default();
        let mut members = moving.judges_by(views, by, &onto, &mut report, lacks)?;
        report.into_result()?;
        lacks.retain(|(member, ..)| !self.asked.contains(member));
        members.leave(stay, brought.has_come);
        let came = moving.leads(views, (asking, draft), &onto, members)?;
        Ok((manifest, came))
    }

    fn outcomes(
        &self,
        ctx: &WorkspaceContext,
        manifest: &Manifest,
        came: &Came,
    ) -> Vec<MemberOutcomeOutput> {
        let entries = manifest.iter_entries();
        let entries = entries.filter(|(member, entry)| self.covers(member, entry.role));
        let of = |(member, _): (&RepoPath, &RepoEntry)| {
            let stays = came.stay.iter().find(|stay| stay.member == *member);
            let says = came.members.says.iter().filter(|(of, _)| of == member);
            let says: Vec<&Says> = says.map(|(_, says)| says).collect();
            let at = ctx.primary_path().join(member.as_path());
            MemberOutcomeOutput {
                path: member.to_string(),
                absolute_path: crate::path_spelling::WirePath::of(&at),
                status: match stays {
                    Some(_) => MemberOutcomeStatus::Failed,
                    None => MemberOutcomeStatus::Ok,
                },
                message: stays.map(|stay| format!("{member}: {}", stay.why)),
                refusal: stays.and_then(|stay| stay.refusal.clone()),
                moved_from: says.iter().find_map(|says| match says {
                    Says::MovedFrom(branch) => Some(branch.clone()),
                    _ => None,
                }),
                facts: says
                    .iter()
                    .filter_map(|says| match says {
                        Says::Fact(fact) => Some(FactOutput {
                            fact: fact.kind,
                            about: fact.about.clone(),
                        }),
                        _ => None,
                    })
                    .collect(),
            }
        };
        entries.map(of).collect()
    }
}

/// Lead a member off a branch without a commit, on which a clone stands that an earlier
/// release was killed in, and which no plan leads away from. `false` where something
/// holds it there, which is told of where the members are judged.
fn gets_a_commit(
    aligner: &Aligner,
    root: &Path,
    (path, entry): (&RepoPath, &RepoEntry),
    lock: Option<&LockFile>,
) -> anyhow::Result<bool> {
    let (vcs, dir) = (vcs_for(entry.vcs_type), &root.join(path.as_path()));
    let (vcs, views) = (vcs.as_ref(), &Views::new());
    let member = Member {
        path,
        entry,
        dir,
        vcs,
    };
    if aligner.stand_in(views, &member).is_some() {
        return Ok(false);
    }
    let plan = aligner.plan(views, &member, lock)?;
    aligner.apply(views, &member, &plan, path)?;
    Ok(views.on(vcs, dir)?.commit().is_some())
}

/// The weave's only project, where the weave presents none: also where the command
/// names it.
fn only_project(ctx: &WorkspaceContext) -> anyhow::Result<Option<ProjectName>> {
    let Some(primary) = ctx.primary_identity() else {
        return Ok(None);
    };
    let root = ctx.primary_path();
    let presented = primary.pointer().selection()?;
    if presented.is_some_and(|project| project_dir(root, project).is_dir()) {
        return Ok(None);
    }
    Ok(match crate::workspace::discover_projects(root).as_slice() {
        [only] if ctx.active_project().is_none_or(|named| named == only) => Some(only.clone()),
        _ => None,
    })
}
