//! A workspace onto another branch of its project in one plan: the project's
//! checkout, each member's, and what the workspace notes of them.

use crate::alignment::planned::{keeps_alone, Came as MembersCame, Room, Stands};
use crate::alignment::{pin_of, Accounting, Aligner, Member, Pin, SeenRecord, WorkspaceState};
use crate::diagnosis::{Judged, Report};
use crate::entry_report::{self, Standing};
use crate::git::kept_texts;
use crate::manifest::{LockFile, Manifest, ProjectName, RepoEntry, RepoPath};
use crate::member_selection::MemberSelection;
use crate::plan::linked::On as PutOn;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft, FileAt, HeadAt};
use crate::records::{BranchName, Record};
use crate::setter::{leads_to, restore_point_of, Written};
use crate::vcs::{refuse_interrupted, vcs_for, CommitId, Operation, Vcs, WriteBit};
use crate::views::Views;
use crate::whose::change::{CheckoutAt, PathAt, StoreAt};
use crate::whose::Kept;
use crate::workspace::{Checkout, WorkspaceContext};
use crate::writer::effects::Unwatched;
use crate::writer::{Ended, Typed};
use std::cell::{Cell, RefCell};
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
    came: Came,
}

/// One member as it was judged.
struct One {
    is: Is,
    lacks: Option<(RepoPath, RepoEntry, CommitId)>,
    is_unfilled: bool,
}

enum Is {
    /// It has no checkout yet.
    Missing,
    /// It stays, for what the line says.
    Staying(String),
    /// It stays, for what holds it.
    Held(Vec<Judged>),
    There(Box<(Views, Stands)>, Vec<Judged>),
}

/// What there is to say and to do once the plan is written.
#[derive(Default)]
pub(crate) struct Came {
    members: MembersCame,
    stay: Vec<String>,
    missing: Vec<RepoPath>,
    /// Those that lack the files of a submodule.
    unfilled: Vec<RepoPath>,
    ready: usize,
    /// What changed elsewhere since the workspace last saw it.
    changed: String,
    entries: Standing,
}

impl Came {
    fn none_stays(&self) -> bool {
        self.stay.is_empty() && !self.members.stays
    }

    fn is_whole(&self) -> bool {
        self.none_stays() && !self.brings_more()
    }

    fn brings_more(&self) -> bool {
        !self.missing.is_empty() || !self.unfilled.is_empty()
    }
}

impl Members {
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
            let brought = crate::update::brings_pins(self.verb, primary, &pins);
            match self.leaves_behind {
                true => goes_without.set(brought.is_err()),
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
        let entries: Vec<_> = onto.manifest.iter_entries().collect();
        let jobs = crate::parallel::resolve_jobs(None);
        let each = crate::parallel::run_in_parallel(&entries, jobs, |_, (path, entry)| {
            let is_shared = shared.contains(*path);
            self.judges_one(&aligner, onto.lock, (path, entry), is_shared)
        });
        let (mut stand, mut came) = (Vec::new(), Came::default());
        for ((path, _), one) in entries.into_iter().zip(each) {
            let one = one?;
            lacks.extend(one.lacks);
            if one.is_unfilled {
                came.unfilled.push(path.clone());
            }
            match one.is {
                Is::Missing => came.missing.push(path.clone()),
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
            came,
        })
    }

    /// Judge the move of one member, beside the others: with views of its own, for
    /// those of one [`Views`] wait for each other.
    fn judges_one(
        &self,
        aligner: &Aligner,
        lock: Option<&LockFile>,
        (path, entry): (&RepoPath, &RepoEntry),
        is_shared: bool,
    ) -> anyhow::Result<One> {
        let (views, primary) = (Views::new(), self.ctx.primary_path());
        let is_primary = matches!(self.ctx.checkout, Checkout::Primary { .. });
        let dir = self.ctx.active_path().join(path.as_path());
        let boxed = vcs_for(entry.vcs_type);
        let vcs = boxed.as_ref();
        let mut one = One {
            is: Is::Missing,
            lacks: None,
            is_unfilled: false,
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
            one.is = Is::Staying(format!("left without a checkout: {path}: {why}"));
            return Ok(one);
        }
        if !dir.exists() || crate::workweave::is_dangling_link(&dir) {
            let clone = primary.join(path.as_path());
            if clone.exists() {
                one.lacks = lacked(&pin_of(vcs, &views, &clone, lock, path)?);
            }
            return Ok(one);
        }
        if let Err(why) = views.handle(vcs, &dir) {
            one.is = Is::Staying(stays(path, format!("{why:#}")));
            return Ok(one);
        }
        one.is_unfilled =
            !is_primary && !crate::workweave::scan_uninitialized_submodules(&dir).is_empty();
        let plan = |member: &Member<'_>| aligner.plan(&views, member, lock);
        let mut stands = Stands::planned(&views, (path, entry), dir, plan)?;
        one.lacks = lacked(&stands.plan.pin);
        one.is = match stands.held(&views, aligner, lock, is_shared) {
            Err(why) if self.leaves_behind => Is::Staying(stays(path, format!("{why:#}"))),
            Ok(lines) if self.leaves_behind && !lines.is_empty() => Is::Held(lines),
            lines => Is::There(Box::new((views, stands)), lines?),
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
                    came.stay.push(stays(stands.member().path, why));
                    continue;
                }
            }
            came.ready += 1;
            stands.leads(views, (asking, draft), of, &mut came.members)?;
        }
        if let Some(why) = &aligner.corrupt {
            came.members.brought.push(format!(
                "rwv {}: the workspace state of {} reads as absent: {why}",
                self.verb,
                crate::workspace::project_rel_path(self.project)
            ));
        }
        // What is brought once the plan is written says so then.
        if !came.brings_more() {
            let is_whole = came.is_whole();
            if !onto.writes_record {
                came.changed = aligner.record_change(views, self.verb, is_whole)?;
            }
            if is_whole {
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

    /// Say what came of the members, bring those that weren't there, and have
    /// submodules follow whose commit has to be fetched.
    pub(crate) fn finishes(
        &self,
        views: &Views,
        came: Came,
        ended: Option<&Ended>,
    ) -> anyhow::Result<()> {
        let verb = self.verb;
        let members = &came.members;
        members.brought.iter().for_each(|line| eprintln!("{line}"));
        members
            .says
            .iter()
            .for_each(|line| outln!("rwv {verb}: {line}"));
        for line in &came.stay {
            eprintln!("rwv {verb}: {line}");
        }
        if !members.notes.is_empty() {
            let notes = members.notes.render_completed(verb);
            outln!("{}", notes.trim_end_matches('\n'));
        }
        eprint!("{}", came.changed);
        if !came.stay.is_empty() || members.leaves_work() {
            crate::exit_status::something_stays();
        }
        if self.leaves_behind && !came.none_stays() {
            eprintln!(
                "rwv {verb}: once what keeps a member is out of the way, this puts it where it \
                 belongs:\n    {}",
                crate::workspace::spelled_here("rwv update".to_owned())
            );
        }
        entry_report::relink(views, verb, self.ctx, &came.entries);
        crate::setter::tell_left_by_the_plan(ended, [members]);
        if let Some(ended) = ended {
            members.settles(views, self.ctx, self.dir, verb, ended)?;
        }
        if came.brings_more() {
            let more = [came.missing.as_slice(), &came.unfilled].concat();
            let more = MemberSelection::only(&more);
            crate::update::align_carrying(views, self.ctx, verb, &more)?;
        }
        let ready = came.ready + came.missing.len();
        outln!("rwv {verb}: done ({ready} repo(s) ready)");
        if !members.brings.is_empty() {
            crate::update::says_no_hook_ran(self.ctx, self.project);
        }
        Ok(())
    }
}

fn stays(path: &RepoPath, why: String) -> String {
    format!("left as it stands: {path}: {why}")
}

/// The state of the workspace once it is there, `None` where the one it has can't be
/// read and not every member comes along.
fn next_state(aligner: Aligner, onto: &Onto<'_>, came: &Came) -> Option<WorkspaceState> {
    if came.is_whole() || onto.branch.is_none() {
        return Some(aligner.next_state_storing(onto.manifest, came.entries.store));
    }
    let mut state = aligner.corrupt.is_none().then_some(aligner.state)?;
    if let Some((branch, record)) = onto.branch.filter(|_| onto.writes_record) {
        let seen = SeenRecord::from(record);
        state.records.insert(branch.to_string(), seen);
    }
    Some(state)
}
