//! A workspace onto another branch of its project in one plan: the project's
//! checkout, each member's, and what the workspace notes of them.

use crate::alignment::{
    pin_of, Accounting, Aligner, Found, Member, Pin, Plan, SeenRecord, Target, WorkspaceState,
};
use crate::diagnosis::{Judged, Report};
use crate::git::kept_texts;
use crate::manifest::{
    LockFile, Manifest, ProjectName, RepoEntry, RepoPath, Role, SubmoduleRecursion,
};
use crate::member_selection::MemberSelection;
use crate::path_spelling::CanonicalPath;
use crate::plan::linked::On as PutOn;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Bytes, Commit, Content, Draft, FileAt, HeadAt, Left, Otherwise, WhyNot};
use crate::records::{BranchName, Record};
use crate::setter::{leads_to, restore_point_of, Written};
use crate::tree_path::TreePath;
use crate::uncommitted::{DriftReading, JudgedCheckout};
use crate::vcs::{
    refuse_interrupted, vcs_for, BackupSource, CommitId, On, Operation, Upstream, Vcs, WriteBit,
};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, ConfigAt, PathAt, RefAt, StoreAt, Thing};
use crate::whose::Kept;
use crate::workspace::{Checkout, WorkspaceContext};
use crate::writer::effects::Unwatched;
use crate::writer::{Ended, Typed};
use std::cell::RefCell;
use std::path::{Path, PathBuf};

/// Members whose clone has no commit that the lock pins them at.
pub(super) type LackedPins = Vec<(RepoPath, RepoEntry, CommitId)>;

pub(super) type Look<'l, T> =
    dyn Fn(&Snapshot<'_>, &mut Draft<Commit>, &mut LackedPins) -> anyhow::Result<T> + 'l;

/// The workspace whose project repo comes to be on another branch.
pub(super) struct Moves<'a> {
    pub(super) ctx: &'a WorkspaceContext,
    pub(super) project: &'a ProjectName,
    pub(super) dir: &'a Path,
    pub(super) vcs: &'a dyn Vcs,
    pub(super) store: StoreAt,
    pub(super) verb: &'static str,
}

/// Where it goes, and what the commit there has.
pub(super) struct Onto<'a> {
    pub(super) on: PutOn,
    pub(super) branch: Option<(&'a BranchName, &'a Record)>,
    pub(super) manifest: &'a Manifest,
    pub(super) lock: Option<&'a LockFile>,
    pub(super) room: Room,
    /// The files among those that somebody changed, for a restore point.
    pub(super) kept: Vec<Kept>,
}

/// What stands in a checkout otherwise than its commit has it, and makes room for
/// what comes: nothing that isn't in a commit or a restore point then.
pub(super) struct Room {
    paths: Vec<String>,
    brought: Option<String>,
}

impl Room {
    /// The files that a move of its branch left `behind`, and those `beside` them.
    pub(super) fn of(
        repo: &dyn std::fmt::Display,
        behind: &DriftReading,
        beside: Vec<String>,
    ) -> Self {
        let brought = behind.brought();
        Self {
            paths: [behind.stale(), beside].concat(),
            brought: brought.map(|it| format!("rwv: {repo}: {}", it.describe())),
        }
    }
}

/// Its members, by what becomes of each.
pub(super) struct Members<'m> {
    aligner: Aligner,
    stand: Vec<Stands<'m>>,
    came: Came,
}

struct Stands<'m> {
    path: &'m RepoPath,
    entry: &'m RepoEntry,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
    plan: Plan,
    room: Room,
}

/// What there is to say and to do once the plan is written.
#[derive(Default)]
pub(super) struct Came {
    brought: Vec<String>,
    says: Vec<String>,
    notes: Report,
    stay: Vec<String>,
    foreign: bool,
    missing: Vec<RepoPath>,
    ready: usize,
    /// The members whose submodules come along.
    recurses: Vec<(RepoPath, PathBuf, Role)>,
    /// The members that come to another commit, by the role their files hold.
    brings: Vec<(RepoPath, PathBuf, Role)>,
}

impl Came {
    fn is_whole(&self) -> bool {
        self.stay.is_empty() && self.missing.is_empty() && !self.foreign
    }
}

impl Moves<'_> {
    /// Have what `look` plans written for the verb as it was typed. A pin that it
    /// finds lacking is fetched, and it looks once more.
    pub(super) fn written<T>(
        &self,
        args: Vec<String>,
        look: &Look<'_, T>,
    ) -> anyhow::Result<(T, Ended)> {
        let writer = crate::open_entries::writer(self.ctx.weave_root(), self.vcs, &Unwatched);
        let typed = Typed {
            verb: self.verb.to_owned(),
            args,
            workspace: self.ctx.active_path().to_path_buf(),
            kept_in: self.store.clone(),
            takes_back: None,
            goes_on_from: None,
        };
        let lacks = RefCell::new(LackedPins::new());
        let asks = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            let mut pins = LackedPins::new();
            let came = look(asking, draft, &mut pins)?;
            match pins.is_empty() {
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
            crate::update::brings_pins(&Views::new(), self.verb, primary, &pins)?;
            written = crate::setter::written(&writer, &typed, &asks);
        }
        let Written { came, ended, .. } = written?;
        let ended = ended.ok_or_else(|| {
            crate::untokened!(
                InternalInvariant,
                "internal: a move of a branch did nothing"
            )
        })?;
        Ok((came, ended))
    }

    /// Ask what a plan made from `views` rests on beside what it changes, so that
    /// it's made again where that is no more so.
    pub(super) fn asks(&self, asking: &Snapshot<'_>, views: &Views) -> anyhow::Result<()> {
        let at = CheckoutAt(self.dir.to_path_buf());
        for name in [Manifest::FILE_NAME, LockFile::FILE_NAME] {
            let _ = asking.content_of(&FileAt::InCheckout(PathAt::new(&at, name)));
        }
        if let Some(state) = crate::alignment::state_path(self.vcs, views, self.dir)? {
            let _ = asking.content_of(&state.for_a_plan());
        }
        Ok(())
    }

    /// Judge the move of every member. What keeps one from it goes into `report`.
    pub(super) fn judges<'m>(
        &self,
        views: &Views,
        onto: &Onto<'m>,
        report: &mut Report,
        lacks: &mut LackedPins,
    ) -> anyhow::Result<Members<'m>> {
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
                let why = format!("left as it stands: {path}: {why:#}");
                came.stay.push(why);
                continue;
            }
            if views.at_rest(vcs, &dir)?.is_none() {
                views.finish_keyless(vcs, &dir, Operation::Switch)?;
            }
            let plan = aligner.plan(views, &member, onto.lock)?;
            lacks_its_pin(&plan.pin);
            aligner.refuse_claimed(views, &member, &plan)?;
            let is_shared = shared.contains(path);
            let (lines, room) = held(views, &aligner, &member, &plan, onto.lock, is_shared)?;
            lines.into_iter().for_each(|line| report.add(line));
            stand.push(Stands {
                path,
                entry,
                dir,
                vcs: boxed,
                plan,
                room,
            });
        }
        Ok(Members {
            aligner,
            stand,
            came,
        })
    }

    /// Have `draft` put every checkout where it goes, and note it.
    pub(super) fn leads(
        &self,
        views: &Views,
        (asking, draft): (&Snapshot<'_>, &mut Draft<Commit>),
        onto: &Onto<'_>,
        members: Members<'_>,
    ) -> anyhow::Result<Came> {
        let Members {
            aligner,
            stand,
            mut came,
        } = members;
        came.ready = stand.len();
        came.brought.extend(onto.room.brought.clone());
        came.brought.extend(self.keeps(views, draft, &onto.kept)?);
        let at = CheckoutAt(self.dir.to_path_buf());
        let leaves = leads_to(&views.on(self.vcs, self.dir)?, &at, &self.store)?;
        let otherwise = makes_room(&at, &onto.room)?;
        if matches!(leaves, HeadAt::Lone(_)) {
            let calls = |alone: &mut Draft<Commit>| {
                let (at, leaves, on) = (at.clone(), leaves.clone(), onto.on.clone());
                alone.switches_otherwise(at, leaves, on, WriteBit::Writable, otherwise.clone());
            };
            if let Some(WhyNot::Leaves(lone)) = asking.why_not(&at, &calls) {
                let of = views.store_handle(self.vcs, self.dir)?;
                let restore_point = RefAt::RestorePoint {
                    store: self.store.clone(),
                    name: of.name_kept_as(&BackupSource::DetachedHead, &lone, None)?,
                    mark: None,
                };
                draft.moves(restore_point, Some(Commit::There(lone)));
            }
        }
        draft.switches_otherwise(at, leaves, onto.on.clone(), WriteBit::Writable, otherwise);
        for of in &stand {
            self.leads_member(views, draft, &aligner, of, &mut came)?;
            if of.entry.recurse_submodules != SubmoduleRecursion::Skip {
                let (path, dir) = (of.path.clone(), of.dir.clone());
                came.recurses.push((path, dir, of.entry.role));
            }
        }
        if let Some(why) = &aligner.corrupt {
            came.says.push(format!(
                "the workspace state of {} reads as absent: {why}",
                crate::workspace::project_rel_path(self.project)
            ));
        }
        if let Some(next) = next_state(aligner, onto, came.is_whole()) {
            let state = crate::alignment::state_to_be(self.vcs, views, self.dir, &next)?;
            if let Some((path, text)) = state {
                draft.writes(path.for_a_plan(), Some(Content::Text(Bytes(text))));
            }
        }
        Ok(came)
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

    fn leads_member(
        &self,
        views: &Views,
        draft: &mut Draft<Commit>,
        aligner: &Aligner,
        of: &Stands<'_>,
        came: &mut Came,
    ) -> anyhow::Result<()> {
        let (plan, vcs, dir) = (&of.plan, of.vcs.as_ref(), of.dir.as_path());
        let member = &Member {
            path: of.path,
            entry: of.entry,
            dir,
            vcs,
        };
        let (facts, notes) = aligner.said_of(views, member, plan, of.path)?;
        for fact in &facts {
            let fact = crate::diagnosis::fact_text(fact);
            came.says.push(format!("{}: {fact}", of.path));
        }
        let foreign = Aligner::takes_in_from_another(member, plan, of.path);
        let is_foreign = foreign.is_some();
        came.foreign |= is_foreign;
        for line in notes.into_iter().chain(foreign) {
            came.notes.add(line);
        }
        let store = StoreAt(views.store_handle(vcs, dir)?.shared_dir().to_path_buf());
        let to = Aligner::destination(views, member, plan)?;
        let (Some(to), false) = (to, is_foreign) else {
            return Ok(());
        };
        let to = to.id();
        let Some(on) = put_on(draft, &store, plan, to) else {
            return Ok(());
        };
        let is_aligned = aligner.is_aligned(views, member, plan)?;
        if is_aligned && !goes_forward(plan) {
            return Ok(());
        }
        let is_on = views.on(vcs, dir)?;
        if let (On::Branch { name, .. }, false) = (&is_on, is_aligned) {
            if aligner.is_unexplained(member, name.as_str()) {
                came.says.push(format!("{}: moved from {name}", of.path));
            }
        }
        let at = CheckoutAt(dir.to_path_buf());
        let leaves = leads_to(&is_on, &at, &store)?;
        let otherwise = makes_room(&at, &of.room)?;
        let role = crate::settle::role_held_beside(dir, of.entry.role, Some(self.project));
        let bit = crate::settle::bit_of(role);
        match on.head() == leaves {
            true => {
                let to = Commit::There(to.clone());
                draft.brings_otherwise(at, leaves, to, bit, &[], otherwise);
            }
            false => draft.switches_otherwise(at, leaves, on, bit, otherwise),
        }
        came.brought.extend(of.room.brought.clone());
        if views.head(vcs, dir)?.id() != to {
            let (path, dir) = (of.path.clone(), of.dir.clone());
            came.brings.push((path, dir, role));
        }
        let checkout = views.handle(vcs, dir)?;
        let (note, text) = crate::settle::as_settled(checkout.private_dir()?, to, role);
        draft.writes(note.for_a_plan(), Some(Content::Text(Bytes(text))));
        Ok(())
    }

    /// Say what came of the members, bring those that weren't there, and have
    /// submodules follow whose commit has to be fetched.
    pub(super) fn finishes(&self, views: &Views, came: Came, ended: &Ended) -> anyhow::Result<()> {
        let verb = self.verb;
        came.brought.iter().for_each(|line| eprintln!("{line}"));
        came.says
            .iter()
            .for_each(|line| outln!("rwv {verb}: {line}"));
        for line in &came.stay {
            eprintln!("rwv {verb}: {line}");
        }
        if !came.notes.is_empty() {
            outln!(
                "{}",
                came.notes.render_completed(verb).trim_end_matches('\n')
            );
        }
        if !came.stay.is_empty() || came.foreign {
            crate::exit_status::something_stays();
        }
        self.shares(views, &came, ended);
        self.follows(views, &came, ended)?;
        if !came.missing.is_empty() {
            let missing = MemberSelection::only(&came.missing);
            crate::update::align_carrying(views, self.ctx, verb, &missing)?;
        }
        let ready = came.ready + came.missing.len();
        outln!("rwv {verb}: done ({ready} repo(s) ready)");
        if !came.brings.is_empty() {
            crate::update::says_no_hook_ran(self.ctx, self.project);
        }
        Ok(())
    }

    /// Share what came with the other checkouts that have the same. Where that can't be,
    /// each file stands there all the same.
    fn shares(&self, views: &Views, came: &Came, ended: &Ended) {
        for (path, dir, role) in &came.brings {
            let Some(rewrote) = ended.moved.get(&CheckoutAt(dir.clone())) else {
                continue;
            };
            let rewrote: Vec<String> = rewrote.iter().map(TreePath::to_lossy).collect();
            let fs = &crate::share::Filesystem;
            match crate::share::reshare(self.vcs, views, dir, *role, &rewrote, fs) {
                Ok(Some(files)) => outln!("rwv {}: {path}: files {files}", self.verb),
                Ok(None) => {}
                Err(why) => eprintln!(
                    "rwv {}: {path}: failed to share files in {}: {why:#}",
                    self.verb,
                    dir.display()
                ),
            }
        }
    }

    fn follows(&self, views: &Views, came: &Came, ended: &Ended) -> anyhow::Result<()> {
        let prefix = format!("rwv {}: ", self.verb);
        let is_in = |dir: &Path, left: &Left| {
            let at = match &left.thing {
                Thing::Path(at) => at.as_told(),
                Thing::Checkout(at) => at.0.clone(),
                _ => return false,
            };
            CanonicalPath::of(dir).contains(&CanonicalPath::of(&at))
        };
        for left in &ended.left {
            if !came.recurses.iter().any(|(_, dir, _)| is_in(dir, left)) {
                eprintln!("{prefix}{left}");
                crate::exit_status::something_stays();
            }
        }
        let mut behind = Vec::new();
        for (path, dir, role) in &came.recurses {
            if ended.left.iter().any(|left| is_in(dir, left)) {
                let clone = self.ctx.primary_path().join(path.as_path());
                let vcs = crate::vcs::project_vcs();
                crate::share::fetch_submodules(vcs.as_ref(), views, &clone, *role)
                    .report(&prefix, path);
                behind.push(path.clone());
            }
        }
        let (root, only) = (self.ctx.active_path(), MemberSelection::only(&behind));
        let follow = crate::update::follow_member_submodules;
        if !behind.is_empty() && !follow(views, root, self.dir, &only, self.verb)?.is_empty() {
            crate::exit_status::something_stays();
        }
        Ok(())
    }
}

/// What keeps a member from going where `plan` puts it: also that it's the presented
/// project's, where it `is_shared` with that. Beside it, what makes room there.
fn held(
    views: &Views,
    aligner: &Aligner,
    member: &Member<'_>,
    plan: &Plan,
    lock: Option<&LockFile>,
    is_shared: bool,
) -> anyhow::Result<(Vec<Judged>, Room)> {
    let nothing = || Room::of(member.path, &DriftReading::default(), Vec::new());
    let is_aligned = aligner.is_aligned(views, member, plan)?;
    if is_aligned && !goes_forward(plan) {
        return Ok((Vec::new(), nothing()));
    }
    if is_shared && !is_aligned {
        let line = aligner.activation_line(views, member, lock, member.path)?;
        return Ok((Vec::from_iter(line), nothing()));
    }
    let at = JudgedCheckout::here(member.path, member.dir);
    let behind = match at.left_by_a_move(member.vcs, views)? {
        Ok(behind) => behind,
        Err(held) => return Ok((vec![held.judge(member.vcs)], nothing())),
    };
    refuse_interrupted(
        member.dir,
        (*views.checkout(member.vcs, member.dir)?).clone(),
    )?;
    let (lines, found) =
        aligner.blocked_beside(views, member, plan, member.path, &behind.stale())?;
    Ok((lines, Room::of(member.path, &behind, found.same)))
}

fn goes_forward(plan: &Plan) -> bool {
    let to = match &plan.target {
        Target::Branch {
            fast_forward_to, ..
        } => fast_forward_to.as_ref(),
        _ => None,
    };
    to.is_some()
}

fn makes_room(at: &CheckoutAt, room: &Room) -> anyhow::Result<Otherwise> {
    let paths = room.paths.iter().map(|path| TreePath::of_text(path));
    Ok(Otherwise {
        taken_up: kept_texts().keep_each(at, &paths.collect())?,
        ..Otherwise::default()
    })
}

/// The state of the workspace once it is there, `None` where the one it has can't be
/// read and not every member comes along.
fn next_state(mut aligner: Aligner, onto: &Onto<'_>, is_whole: bool) -> Option<WorkspaceState> {
    if let (PutOn::New(..), Some((branch, _))) = (&onto.on, onto.branch) {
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

/// Where the member comes to be by `plan`, at `to`, with what its branch takes in
/// from where that is to be set. `None` where it stays.
fn put_on(draft: &mut Draft<Commit>, store: &StoreAt, plan: &Plan, to: &CommitId) -> Option<PutOn> {
    let (name, found) = match &plan.target {
        Target::AsFound => return None,
        Target::Detached { .. } => return Some(PutOn::None(store.clone(), to.clone())),
        Target::Branch { name, found, .. } => (name, found),
    };
    let branch = BranchAt {
        store: store.clone(),
        branch: name.clone(),
    };
    if let Found::LocalGivenUpstream { upstream, .. } | Found::OnRemote { upstream, .. } = found {
        takes_in_from(draft, &branch, upstream);
    }
    match found {
        Found::Local { .. } | Found::LocalGivenUpstream { .. } if goes_forward(plan) => {
            Some(PutOn::Forward(branch, to.clone()))
        }
        Found::Local { .. } | Found::LocalGivenUpstream { .. } => Some(PutOn::Standing(branch)),
        Found::OnRemote { .. } | Found::Nowhere => Some(PutOn::New(branch, to.clone())),
        Found::Foreign { .. } => None,
    }
}

fn takes_in_from(draft: &mut Draft<Commit>, at: &BranchAt, of: &Upstream) {
    let is = [
        ("remote", of.remote.to_string()),
        ("merge", format!("refs/heads/{}", of.branch)),
    ];
    for (key, value) in is {
        let (store, key) = (at.store.clone(), format!("branch.{}.{key}", at.branch));
        draft.sets(ConfigAt { store, key }, vec![Bytes(value.into_bytes())]);
    }
}
