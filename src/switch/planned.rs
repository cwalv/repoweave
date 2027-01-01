//! A workspace onto another branch of its project in one plan: the project's
//! checkout, each member's, and what the workspace notes of them.

use crate::alignment::planned::{keeps_alone, Beside, Came as MembersCame, Lacks, Room, Stands};
use crate::alignment::{pin_of, Accounting, Aligner, Member, Pin, SeenRecord, WorkspaceState};
use crate::diagnosis::{Judged, Report};
use crate::entry_report::{self, Standing};
use crate::git::kept_texts;
use crate::manifest::{LockFile, Manifest, ProjectName, RepoEntry, RepoPath, Role};
use crate::member_selection::MemberSelection;
use crate::placement::PlacementOutput;
use crate::plan::linked::On as PutOn;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft, FileAt, HeadAt, WhyNot};
use crate::records::{BranchName, Record};
use crate::setter::{leads_to, restore_point_of, Written};
use crate::skipped::SkippedEffect;
use crate::uncommitted::JudgedCheckout;
use crate::vcs::{refuse_interrupted, vcs_for, CommitId, Operation, Vcs, WriteBit};
use crate::views::Views;
use crate::whose::change::{CheckoutAt, PathAt, StoreAt};
use crate::whose::Kept;
use crate::workspace::{Checkout, WorkspaceContext};
use crate::writer::effects::Unwatched;
use crate::writer::{Ended, Typed};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::Path;

/// Members whose clone has no commit that the lock pins them at.
pub(crate) type LackedPins = Vec<(RepoPath, RepoEntry, CommitId)>;

pub(crate) type Look<'l, T> =
    dyn Fn(&Snapshot<'_>, &mut Draft<Commit>, &mut LackedPins) -> anyhow::Result<T> + 'l;

/// The workspace whose project repo comes to be on another branch, or whose branch
/// comes to be recorded otherwise.
pub(crate) struct Moves<'a> {
    pub(crate) ctx: &'a WorkspaceContext,
    pub(crate) project: &'a ProjectName,
    pub(crate) dir: &'a Path,
    pub(crate) vcs: &'a dyn Vcs,
    pub(crate) store: StoreAt,
    pub(crate) verb: &'static str,
    /// A member that can't come along stays where it is, and nothing is refused for
    /// it.
    pub(crate) leaves_behind: bool,
    pub(crate) jobs: usize,
    pub(crate) then: Then,
}

/// What comes after the members are where they go.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Then {
    /// The verb is done, and no tool runs by itself.
    Done,
    Tools,
    /// The rest of a run that says by itself what it did.
    Rest,
}

/// What its members are judged by.
pub(crate) struct By<'b> {
    pub(crate) aligner: Aligner,
    /// The members that the presented project has the word on, where that is another.
    pub(crate) shared: BTreeSet<RepoPath>,
    /// Which of them are judged at all.
    pub(crate) covers: &'b dyn Fn(&RepoPath, Role) -> bool,
    /// The workspace is noted as aligned then.
    pub(crate) stores_state: bool,
    /// Submodules are seen to also in a member that stays at its commit.
    pub(crate) has_submodules_follow: bool,
}

/// Where it goes, and what the commit there has.
pub(crate) struct Onto<'a> {
    pub(crate) of_project: OfProject,
    pub(crate) branch: Option<(&'a BranchName, &'a Record)>,
    /// The same plan gives the branch that record.
    pub(crate) writes_record: bool,
    pub(crate) manifest: &'a Manifest,
    pub(crate) lock: Option<&'a LockFile>,
}

/// What becomes of the project's own checkout.
pub(crate) struct OfProject {
    /// `None` where it stays on its branch.
    pub(crate) on: Option<PutOn>,
    pub(crate) room: Room,
    /// The files that make room which somebody changed, for a restore point.
    pub(crate) kept: Vec<Kept>,
}

/// Its members, by what becomes of each.
pub(crate) struct Members {
    aligner: Aligner,
    /// Each with the views it was judged by.
    stand: Vec<(Views, Stands)>,
    lack: Vec<(Views, Lacks)>,
    came: Came,
}

/// One member as it was judged.
struct One {
    is: Is,
    lacks: Option<(RepoPath, RepoEntry, CommitId)>,
}

enum Is {
    /// It has no checkout, and what it is made from has to be brought first.
    Missing,
    /// It has no checkout, and the plan makes it.
    Lacking(Box<(Views, Lacks)>),
    /// It stays, for what the line says.
    Staying(Stay),
    /// It stays, for what holds it.
    Held(Vec<Judged>),
    There(Box<(Views, Stands)>, Vec<Judged>),
}

/// A member that stays as it is, for what no state of it says.
#[derive(Clone)]
pub(crate) struct Stay {
    pub(crate) member: RepoPath,
    pub(crate) why: String,
    /// The token of the refusal that it stays for.
    pub(crate) refusal: Option<String>,
    /// There is no checkout where it belongs.
    is_without: bool,
}

impl Stay {
    pub(crate) fn of(member: &RepoPath, why: &anyhow::Error) -> Self {
        Self {
            member: member.clone(),
            why: format!("{why:#}"),
            refusal: crate::refusal::kind_of(why).map(|kind| kind.token()),
            is_without: false,
        }
    }

    /// The same of one that has no checkout where it belongs.
    pub(crate) fn has_none(self) -> Self {
        Self {
            is_without: true,
            ..self
        }
    }

    pub(crate) fn without(member: &RepoPath, why: String) -> Self {
        Self {
            member: member.clone(),
            why,
            refusal: None,
            is_without: true,
        }
    }
}

impl std::fmt::Display for Stay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let how = match self.is_without {
            true => "left without a checkout",
            false => "left as it stands",
        };
        write!(f, "{how}: {}: {}", self.member, self.why)
    }
}

/// What there is to say and to do once the plan is written.
#[derive(Default)]
pub(crate) struct Came {
    pub(crate) members: MembersCame,
    pub(crate) stay: Vec<Stay>,
    /// Those that take more than this plan.
    missing: Vec<RepoPath>,
    ready: usize,
    stores_state: bool,
    /// Checkouts have come beside those of the plan.
    has_others: bool,
    /// What changed elsewhere since the workspace last saw it.
    changed: String,
    entries: Standing,
}

impl Came {
    fn none_stays(&self) -> bool {
        self.stay.is_empty() && !self.members.stays
    }

    /// Whether the workspace is noted as aligned: also where a member is held by what
    /// is in it, for that is told of it by itself.
    fn is_noted(&self) -> bool {
        self.stores_state && self.stay.is_empty() && self.missing.is_empty()
    }
}

/// What came of it, for a verb that answers with values.
#[derive(Default)]
pub(crate) struct Finished {
    pub(crate) placements: Vec<PlacementOutput>,
    pub(crate) skipped: Option<SkippedEffect>,
}

impl Members {
    /// Name those too that stay for what was found before, and those that lack what
    /// was to be there by now. `has_come` says that others came before the plan.
    pub(crate) fn leave(&mut self, stay: &[Stay], has_come: bool) {
        let came = &mut self.came;
        came.stay.extend(stay.iter().cloned());
        let why = "what its checkout is made from isn't there";
        let missing = std::mem::take(&mut came.missing);
        came.stay
            .extend(missing.iter().map(|it| Stay::without(it, why.to_owned())));
        came.has_others = has_come;
    }

    /// Report each that would have to go to a branch it can't be put on, for a verb
    /// that leaves nobody on the branch it goes away from.
    pub(crate) fn go_or_refuse(&self, report: &mut Report) -> anyhow::Result<()> {
        for (views, stands) in &self.stand {
            let (member, plan) = (stands.member(), &stands.plan);
            if !self.aligner.is_aligned(views, &member, plan)? {
                report.extend(Aligner::takes_in_from_another(&member, plan, member.path));
            }
        }
        Ok(())
    }
}

impl<'a> Moves<'a> {
    /// The verb in the workspace, with what was seen of its project repo. A move that
    /// an older route left cut short there is ended first.
    pub(crate) fn begun(
        ctx: &'a WorkspaceContext,
        (project, dir): (&'a ProjectName, &'a Path),
        vcs: &'a dyn Vcs,
        verb: &'static str,
    ) -> anyhow::Result<(Self, Views)> {
        let views = Views::new();
        let seen = views.finish_keyless(vcs, dir, Operation::Switch)?;
        refuse_interrupted(dir, (*seen).clone())?;
        let store = StoreAt(views.store_handle(vcs, dir)?.shared_dir().to_path_buf());
        let moves = Self {
            ctx,
            project,
            dir,
            vcs,
            store,
            verb,
            leaves_behind: false,
            jobs: crate::parallel::resolve_jobs(None),
            then: Then::Done,
        };
        Ok((moves, views))
    }
}

impl Moves<'_> {
    /// Have what `look` plans written for the verb as it was typed. A pin that it
    /// finds lacking is fetched, and it looks once more. `None` where there was
    /// nothing to do.
    pub(crate) fn written<T>(
        &self,
        args: Vec<String>,
        look: &Look<'_, T>,
    ) -> anyhow::Result<(T, Option<Ended>)> {
        let writer = crate::open_entries::writer(self.ctx.weave_root(), self.vcs, &Unwatched);
        let typed = Typed {
            verb: self.verb.to_owned(),
            args,
            workspace: self.ctx.active_path().to_path_buf(),
            kept_in: Some(self.store.clone()),
            takes_back: None,
            goes_on_from: None,
        };
        let lacks = RefCell::new(LackedPins::new());
        let goes_without = Cell::new(false);
        let asks = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            let mut pins = LackedPins::new();
            let came = look(asking, draft, &mut pins)?;
            match pins.is_empty() || goes_without.get() {
                true => Ok(came),
                false => {
                    lacks.replace(pins);
                    Err(crate::untokened!(
                        InternalInvariant,
                        "internal: a pin is to be fetched before there is a plan"
                    ))
                }
            }
        };
        let mut written = crate::setter::written(&writer, &typed, &asks);
        let pins = lacks.take();
        if !pins.is_empty() {
            let primary = self.ctx.primary_path();
            let leaves = self.leaves_behind;
            let brought = crate::update::brings_pins(self.verb, primary, &pins, self.jobs, leaves);
            match leaves {
                true => goes_without.set(true),
                false => brought?,
            }
            written = crate::setter::written(&writer, &typed, &asks);
        }
        let Written { came, ended, .. } = written?;
        Ok((came, ended))
    }

    /// Ask what a plan made from `views` rests on beside what it changes, so that
    /// it's made again where that is no more so.
    pub(crate) fn asks(&self, asking: &Snapshot<'_>, views: &Views) -> anyhow::Result<()> {
        let at = CheckoutAt(self.dir.to_path_buf());
        for name in [Manifest::FILE_NAME, LockFile::FILE_NAME] {
            let _ = asking.content_of(&FileAt::InCheckout(PathAt::new(&at, name)));
        }
        if let Some(state) = crate::alignment::state_path(self.vcs, views, self.dir)? {
            let _ = asking.content_of(&state.for_a_plan());
        }
        Ok(())
    }

    /// What becomes of the project's own checkout where it stays on its branch: it
    /// comes along where the branch was moved elsewhere.
    pub(crate) fn stays_on_its_branch(&self, views: &Views) -> anyhow::Result<OfProject> {
        let repo = crate::workspace::project_rel_path(self.project);
        let judge = |views: &Views| {
            let at = JudgedCheckout::here(&repo, self.dir);
            let behind = at.left_by_a_move(self.vcs, views)?;
            let behind = behind.map_err(|held| held.project_repo().judge(self.vcs).refused())?;
            Ok((behind, Beside::default(), ()))
        };
        let at = CheckoutAt(self.dir.to_path_buf());
        let (room, ()) = Room::judged(&repo, &at, views, &judge)?;
        Ok(OfProject {
            on: None,
            room,
            kept: Vec::new(),
        })
    }

    /// Judge the move of every member. What keeps one from it goes into `report`,
    /// or is what it stays for.
    pub(crate) fn judges(
        &self,
        views: &Views,
        onto: &Onto<'_>,
        report: &mut Report,
        lacks: &mut LackedPins,
    ) -> anyhow::Result<Members> {
        let (root, primary) = (self.ctx.active_path(), self.ctx.primary_path());
        let accounting = Accounting::scan_sharing(views, primary, root, self.project)?;
        let aligner = Aligner::prospective(views, root, self.project, accounting, onto.branch)?;
        let is_primary = matches!(self.ctx.checkout, Checkout::Primary { .. });
        let shared = match is_primary {
            true => {
                crate::shared_members::held_by_presented_of(primary, self.project, onto.manifest)
            }
            false => Default::default(),
        };
        let by = By {
            aligner,
            shared,
            covers: &|_, _| true,
            stores_state: true,
            has_submodules_follow: true,
        };
        self.judges_by(views, by, onto, report, lacks)
    }

    /// [`Self::judges`] for the members and by the aligner that the verb has.
    pub(crate) fn judges_by(
        &self,
        views: &Views,
        by: By<'_>,
        onto: &Onto<'_>,
        report: &mut Report,
        lacks: &mut LackedPins,
    ) -> anyhow::Result<Members> {
        let entries = onto.manifest.iter_entries();
        let entries = entries.filter(|(path, entry)| (by.covers)(path, entry.role));
        let entries: Vec<_> = entries.map(|of| (of, by.shared.contains(of.0))).collect();
        let aligner = by.aligner;
        let each = crate::parallel::run_in_parallel(&entries, self.jobs, |_, (of, is_shared)| {
            self.judges_one(views, &aligner, onto.lock, *of, *is_shared)
        });
        let (mut stand, mut lack) = (Vec::new(), Vec::new());
        let mut came = Came {
            stores_state: by.stores_state,
            ..Came::default()
        };
        came.members.has_all_follow = by.has_submodules_follow;
        for (((path, _), _), one) in entries.into_iter().zip(each) {
            let one = match one {
                Err(why) if self.leaves_behind => {
                    let stay = Stay::of(path, &why);
                    came.stay
                        .push(match self.ctx.active_path().join(path.as_path()).exists() {
                            true => stay,
                            false => stay.has_none(),
                        });
                    continue;
                }
                one => one?,
            };
            lacks.extend(one.lacks);
            match one.is {
                Is::Missing => came.missing.push(path.clone()),
                Is::Lacking(lacks) => lack.push(*lacks),
                Is::Staying(why) => came.stay.push(why),
                Is::Held(lines) => {
                    came.members.stays = true;
                    (lines.into_iter()).for_each(|line| came.members.notes.add(line));
                }
                Is::There(stands, lines) => {
                    lines.into_iter().for_each(|line| report.add(line));
                    stand.push(*stands);
                }
            }
        }
        Ok(Members {
            aligner,
            stand,
            lack,
            came,
        })
    }

    /// Judge the move of one member, beside the others.
    fn judges_one(
        &self,
        views: &Views,
        aligner: &Aligner,
        lock: Option<&LockFile>,
        (path, entry): (&RepoPath, &RepoEntry),
        is_shared: bool,
    ) -> anyhow::Result<One> {
        let (views, primary) = (views.beside(), self.ctx.primary_path());
        let is_primary = matches!(self.ctx.checkout, Checkout::Primary { .. });
        let dir = self.ctx.active_path().join(path.as_path());
        let boxed = vcs_for(entry.vcs_type);
        let vcs = boxed.as_ref();
        let mut one = One {
            is: Is::Missing,
            lacks: None,
        };
        let lacked = |pinned: &Pin| {
            let pin = lock.and_then(|lock| lock.get_entry(path))?;
            let is_fetched = matches!(pinned, Pin::Unreachable) && !is_primary;
            is_fetched.then(|| (path.clone(), entry.clone(), pin.version.clone()))
        };
        let member = Member {
            path,
            entry,
            dir: &dir,
            vcs,
        };
        if let Some(why) = aligner.stand_in(&views, &member) {
            one.is = Is::Staying(Stay::without(path, why));
            return Ok(one);
        }
        let is_cut_off = crate::workweave::is_dangling_link(&dir);
        if (is_cut_off && !is_primary) || !dir.exists() {
            let clone = primary.join(path.as_path());
            if is_primary || !clone.exists() {
                return Ok(one);
            }
            let has_record = views.store(vcs, &clone)?.registration(&dir).is_some();
            if is_cut_off || has_record {
                one.lacks = lacked(&pin_of(vcs, &views, &clone, lock, path)?);
                return Ok(one);
            }
            let lacking = Lacks::planned(&views, aligner, (path, entry), (clone, dir), lock)?;
            one.lacks = lacked(&lacking.plan.pin);
            one.is = match lacking.held() {
                Some(why) => Is::Staying(Stay::without(path, why.clone())),
                None => Is::Lacking(Box::new((views, lacking))),
            };
            return Ok(one);
        }
        if let Err(why) = views.handle(vcs, &dir) {
            one.is = Is::Staying(Stay::of(path, &why.into()));
            return Ok(one);
        }
        let on = views.on(vcs, &dir)?;
        let views = match on.commit().is_some() || !self.leaves_behind {
            true => views,
            // No plan leads away from a branch without a commit, on which a clone stands
            // that an earlier release was killed in.
            false => {
                let plan = aligner.plan(&views, &member, lock)?;
                aligner.apply(&views, &member, &plan, path)?;
                Views::new()
            }
        };
        let plan = |member: &Member<'_>| aligner.plan(&views, member, lock);
        let mut stands = Stands::planned(&views, (path, entry), dir, plan)?;
        one.lacks = lacked(&stands.plan.pin);
        one.is = match stands.held(&views, aligner, lock, is_shared)? {
            lines if self.leaves_behind && !lines.is_empty() => Is::Held(lines),
            lines => Is::There(Box::new((views, stands)), lines),
        };
        Ok(one)
    }

    /// Have `draft` put every checkout where it goes, and note it.
    pub(crate) fn leads(
        &self,
        views: &Views,
        (asking, draft): (&Snapshot<'_>, &mut Draft<Commit>),
        onto: &Onto<'_>,
        members: Members,
    ) -> anyhow::Result<Came> {
        let Members {
            mut aligner,
            stand,
            lack,
            mut came,
        } = members;
        let is_new = onto.writes_record && matches!(onto.of_project.on, Some(PutOn::New(..)));
        if let (true, Some((branch, _))) = (is_new, onto.branch) {
            aligner.state.stored.remove(branch.as_str());
        }
        came.members.brought = self.leads_the_project(views, (asking, draft), &onto.of_project)?;
        let of = (&aligner, self.project);
        for (views, stands) in &stand {
            if self.leaves_behind {
                if let Some(why) = stands.cannot_go(views, asking, of) {
                    came.stay.push(Stay {
                        is_without: false,
                        ..Stay::without(stands.member().path, why)
                    });
                    continue;
                }
            }
            came.ready += 1;
            stands.leads(views, (asking, draft), of, &mut came.members)?;
        }
        for (views, lacks) in &lack {
            let leads = |draft: &mut Draft<Commit>| {
                let _ = lacks.leads(views, draft, &aligner, &mut MembersCame::default());
            };
            if let Some(WhyNot::Refused(why)) = asking.why_not(&lacks.place(), &leads) {
                came.stay.push(Stay::without(lacks.path(), why));
                continue;
            }
            lacks.leads(views, draft, &aligner, &mut came.members)?;
            match lacks.is_behind() {
                true => came.missing.push(lacks.path().clone()),
                false => came.ready += 1,
            }
        }
        if let Some(why) = &aligner.corrupt {
            came.members.brought.push(format!(
                "rwv {}: the workspace state of {} reads as absent: {why}",
                self.verb,
                crate::workspace::project_rel_path(self.project)
            ));
        }
        // What is brought once the plan is written says so then.
        if came.missing.is_empty() {
            let is_noted = came.is_noted();
            if !onto.writes_record {
                came.changed = aligner.record_change(views, self.verb, is_noted)?;
            }
            if is_noted {
                let entries =
                    entry_report::standing(self.vcs, views, self.dir, &aligner, onto.manifest);
                let (verb, ctx) = (self.verb, self.ctx);
                let said = entry_report::render(views, verb, ctx, &aligner, &entries, false);
                came.changed.push_str(&said);
                came.entries = entries;
            }
        }
        if let Some(next) = next_state(aligner, onto, &came) {
            crate::alignment::leads_state(self.vcs, views, self.dir, draft, &next)?;
        }
        Ok(came)
    }

    /// Have `draft` put the project's own checkout where it goes, and answer what
    /// there is to say of its files then.
    pub(crate) fn leads_the_project(
        &self,
        views: &Views,
        (asking, draft): (&Snapshot<'_>, &mut Draft<Commit>),
        onto: &OfProject,
    ) -> anyhow::Result<Vec<String>> {
        if onto.on.is_none() && onto.room.is_empty() {
            return Ok(Vec::new());
        }
        let brought = onto.room.brought.clone().into_iter();
        let said = brought.chain(self.keeps(views, draft, &onto.kept)?);
        let at = CheckoutAt(self.dir.to_path_buf());
        let leaves = leads_to(&views.on(self.vcs, self.dir)?, &at, &self.store)?;
        let otherwise = onto.room.made();
        let head = views.head(self.vcs, self.dir)?.id().clone();
        let goes = |draft: &mut Draft<Commit>| {
            let (at, leaves, otherwise) = (at.clone(), leaves.clone(), otherwise.clone());
            let bit = WriteBit::Writable;
            let to = match onto.on.clone() {
                Some(PutOn::None(_, to)) if matches!(leaves, HeadAt::Lone(_)) => to,
                Some(on) => return draft.switches_otherwise(at, leaves, on, bit, otherwise),
                None => head.clone(),
            };
            draft.brings_otherwise(at, leaves, Commit::There(to), bit, &[], otherwise);
        };
        keeps_alone(views, (asking, draft), self.vcs, &at, &leaves, &goes)?;
        goes(draft);
        Ok(said.collect())
    }

    /// Have `draft` make a restore point of the generated files that are `kept`, and
    /// answer the line that names it.
    fn keeps(
        &self,
        views: &Views,
        draft: &mut Draft<Commit>,
        kept: &[Kept],
    ) -> anyhow::Result<Option<String>> {
        if kept.is_empty() {
            return Ok(None);
        }
        let at = CheckoutAt(self.dir.to_path_buf());
        let seen = views.checkout(self.vcs, self.dir)?;
        let name = restore_point_of(draft, kept_texts(), (&at, &self.store), &seen, kept)?;
        let label = crate::workspace::project_rel_path(self.project).to_string();
        let what = crate::whose::said::kept(self.dir, kept);
        Ok(name.map(|name| crate::activate::KeptBefore::new(name.to_string(), label, what).line()))
    }

    /// Say what came of the members, bring those that take more than one plan, and have
    /// submodules follow whose commit has to be fetched.
    pub(crate) fn finishes(
        &self,
        views: &Views,
        came: &Came,
        ended: Option<&Ended>,
    ) -> anyhow::Result<Finished> {
        let verb = self.verb;
        let members = &came.members;
        members.brought.iter().for_each(|line| eprintln!("{line}"));
        for (member, line) in &members.says {
            outln!("rwv {verb}: {member}: {line}");
        }
        for line in &came.stay {
            eprintln!("rwv {verb}: {line}");
        }
        let kinds: BTreeSet<_> = came.stay.iter().flat_map(|stay| &stay.refusal).collect();
        kinds
            .iter()
            .for_each(|kind| eprintln!("rwv explain {kind}"));
        if !members.notes.is_empty() {
            let notes = members.notes.render_completed(verb);
            outln!("{}", notes.trim_end_matches('\n'));
        }
        eprint!("{}", came.changed);
        if !came.stay.is_empty() || members.leaves_work() {
            crate::exit_status::something_stays();
        }
        if self.leaves_behind && !came.none_stays() {
            let line = crate::diagnosis::for_spelled_project("rwv update".to_owned());
            eprintln!(
                "rwv {verb}: once what keeps a member is out of the way, this puts it where it \
                 belongs:\n    {}",
                crate::workspace::addressed(self.ctx.active_path(), &line)
            );
        }
        entry_report::relink(views, verb, self.ctx, &came.entries);
        crate::setter::tell_left_by_the_plan(ended, [members]);
        let placements = members.settles(views, self.ctx, self.dir, verb, ended)?;
        if !came.missing.is_empty() {
            let more = MemberSelection::only(&came.missing);
            crate::update::align_carrying(self.ctx, verb, &more)?;
        }
        let ready = came.ready + came.missing.len();
        if self.then != Then::Rest {
            outln!("rwv {verb}: done ({ready} repo(s) ready)");
        }
        let is_same = members.brings.is_empty() && members.makes.is_empty();
        let has_others = (came.has_others || !is_same) && self.then != Then::Tools;
        let skipped = has_others.then(|| crate::update::says_no_hook_ran(self.ctx, self.project));
        Ok(Finished {
            placements,
            skipped: skipped.flatten(),
        })
    }
}

/// The state of the workspace once it is there, `None` where the one it has can't be
/// read and not every member comes along.
fn next_state(aligner: Aligner, onto: &Onto<'_>, came: &Came) -> Option<WorkspaceState> {
    if !came.stores_state {
        return None;
    }
    if came.is_noted() || onto.branch.is_none() {
        return Some(aligner.next_state_storing(onto.manifest, came.entries.store));
    }
    let mut state = aligner.corrupt.is_none().then_some(aligner.state)?;
    if let Some((branch, record)) = onto.branch.filter(|_| onto.writes_record) {
        let seen = SeenRecord::from(record);
        state.records.insert(branch.to_string(), seen);
    }
    Some(state)
}
