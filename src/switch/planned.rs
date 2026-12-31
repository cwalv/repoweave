//! A workspace onto another branch of its project in one plan: the project's
//! checkout, each member's, and what the workspace notes of them.

use crate::alignment::planned::{keeps_alone, Came as MembersCame, Room, Stands};
use crate::alignment::{pin_of, Accounting, Aligner, Member, Pin, SeenRecord, WorkspaceState};
use crate::diagnosis::Report;
use crate::git::kept_texts;
use crate::manifest::{LockFile, Manifest, ProjectName, RepoEntry, RepoPath};
use crate::member_selection::MemberSelection;
use crate::plan::linked::On as PutOn;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft, FileAt};
use crate::records::{BranchName, Record};
use crate::setter::{leads_to, restore_point_of, Written};
use crate::vcs::{vcs_for, CommitId, Vcs, WriteBit};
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
    /// `None` where the project's own checkout stays on its branch.
    pub(crate) on: Option<PutOn>,
    pub(crate) branch: Option<(&'a BranchName, &'a Record)>,
    pub(crate) manifest: &'a Manifest,
    pub(crate) lock: Option<&'a LockFile>,
    pub(crate) room: Room,
    /// The files among those that somebody changed, for a restore point.
    pub(crate) kept: Vec<Kept>,
}

/// Its members, by what becomes of each.
pub(crate) struct Members {
    aligner: Aligner,
    stand: Vec<Stands>,
    came: Came,
}

/// What there is to say and to do once the plan is written.
#[derive(Default)]
pub(crate) struct Came {
    members: MembersCame,
    stay: Vec<String>,
    missing: Vec<RepoPath>,
    ready: usize,
}

impl Came {
    fn none_stays(&self) -> bool {
        self.stay.is_empty() && !self.members.stays
    }

    fn is_whole(&self) -> bool {
        self.none_stays() && self.missing.is_empty()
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
            let brought = crate::update::brings_pins(&Views::new(), self.verb, primary, &pins);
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
            true => crate::shared_members::held_by_presented(views, primary, self.project),
            false => Vec::new(),
        };
        let (mut stand, mut came) = (Vec::new(), Came::default());
        for (path, entry) in onto.manifest.iter_entries() {
            let dir = root.join(path.as_path());
            let boxed = vcs_for(entry.vcs_type);
            let vcs = boxed.as_ref();
            let pin = || onto.lock.and_then(|lock| lock.get_entry(path));
            let mut lacks_its_pin = |pinned: &Pin| {
                if let (Pin::Unreachable, false, Some(pin)) = (pinned, is_primary, pin()) {
                    lacks.push((path.clone(), entry.clone(), pin.version.clone()));
                }
            };
            let member = Member {
                path,
                entry,
                dir: &dir,
                vcs,
            };
            if let Some(why) = aligner.stand_in(views, &member) {
                let why = format!("left without a checkout: {path}: {why}");
                came.stay.push(why);
                continue;
            }
            if !dir.exists() || crate::workweave::is_dangling_link(&dir) {
                let clone = primary.join(path.as_path());
                if clone.exists() {
                    lacks_its_pin(&pin_of(vcs, views, &clone, onto.lock, path)?);
                }
                came.missing.push(path.clone());
                continue;
            }
            if let Err(why) = views.handle(vcs, &dir) {
                came.stay.push(stays(path, format!("{why:#}")));
                continue;
            }
            let plan = |member: &Member<'_>| aligner.plan(views, member, onto.lock);
            let mut stands = Stands::planned(views, (path, entry), dir, plan)?;
            lacks_its_pin(&stands.plan.pin);
            let lines = match stands.held(views, &aligner, onto.lock, shared.contains(path)) {
                Err(why) if self.leaves_behind => {
                    came.stay.push(stays(path, format!("{why:#}")));
                    continue;
                }
                lines => lines?,
            };
            if self.leaves_behind && !lines.is_empty() {
                came.members.stays = true;
                (lines.into_iter()).for_each(|line| came.members.notes.add(line));
                continue;
            }
            lines.into_iter().for_each(|line| report.add(line));
            stand.push(stands);
        }
        Ok(Members {
            aligner,
            stand,
            came,
        })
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
            aligner,
            stand,
            mut came,
        } = members;
        let brought = &mut came.members.brought;
        brought.extend(onto.room.brought.clone());
        brought.extend(self.keeps(views, draft, &onto.kept)?);
        self.leads_the_project(views, (asking, draft), onto)?;
        let of = (&aligner, self.project);
        for stands in &stand {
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
            came.members.says.push(format!(
                "the workspace state of {} reads as absent: {why}",
                crate::workspace::project_rel_path(self.project)
            ));
        }
        if let Some(next) = next_state(aligner, onto, came.is_whole()) {
            crate::alignment::leads_state(self.vcs, views, self.dir, draft, &next)?;
        }
        Ok(came)
    }

    fn leads_the_project(
        &self,
        views: &Views,
        (asking, draft): (&Snapshot<'_>, &mut Draft<Commit>),
        onto: &Onto<'_>,
    ) -> anyhow::Result<()> {
        if onto.on.is_none() && onto.room.is_empty() {
            return Ok(());
        }
        let at = CheckoutAt(self.dir.to_path_buf());
        let leaves = leads_to(&views.on(self.vcs, self.dir)?, &at, &self.store)?;
        let otherwise = onto.room.made_in(&at)?;
        let head = views.head(self.vcs, self.dir)?.id().clone();
        let goes = |draft: &mut Draft<Commit>| {
            let (at, leaves, otherwise) = (at.clone(), leaves.clone(), otherwise.clone());
            let bit = WriteBit::Writable;
            match onto.on.clone() {
                Some(on) => draft.switches_otherwise(at, leaves, on, bit, otherwise),
                None => {
                    let to = Commit::There(head.clone());
                    draft.brings_otherwise(at, leaves, to, bit, &[], otherwise);
                }
            }
        };
        keeps_alone(views, (asking, draft), self.vcs, &at, &leaves, &goes)?;
        goes(draft);
        Ok(())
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
    pub(crate) fn finishes(&self, views: &Views, came: Came, ended: &Ended) -> anyhow::Result<()> {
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
        if !came.stay.is_empty() {
            crate::exit_status::something_stays();
        }
        if self.leaves_behind && !came.none_stays() {
            eprintln!(
                "rwv {verb}: once what keeps a member is out of the way, this puts it where it \
                 belongs:\n    {}",
                crate::workspace::spelled_here("rwv update".to_owned())
            );
        }
        crate::setter::tell_left_by_the_plan(Some(ended), [members]);
        members.settles(views, self.ctx, self.dir, verb, ended)?;
        if !came.missing.is_empty() {
            let missing = MemberSelection::only(&came.missing);
            crate::update::align_carrying(views, self.ctx, verb, &missing)?;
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
fn next_state(mut aligner: Aligner, onto: &Onto<'_>, is_whole: bool) -> Option<WorkspaceState> {
    if let (Some(PutOn::New(..)), Some((branch, _))) = (&onto.on, onto.branch) {
        aligner.state.stored.remove(branch.as_str());
    }
    if is_whole {
        return Some(aligner.next_state(onto.manifest));
    }
    let mut state = aligner.corrupt.is_none().then_some(aligner.state)?;
    if let Some((branch, record)) = onto.branch {
        let seen = SeenRecord::from(record);
        state.records.insert(branch.to_string(), seen);
    }
    Some(state)
}
