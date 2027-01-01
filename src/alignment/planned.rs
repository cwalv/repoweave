//! A member's checkout put where it belongs, in the plan of the verb that has it so.

use super::{Aligner, Found, Member, Pin, Plan, Target};
use crate::diagnosis::{fact_text, Fact, Judged, Report, State};
use crate::git::kept_texts;
use crate::manifest::{LockFile, ProjectName, RepoEntry, RepoPath, Role, SubmoduleRecursion};
use crate::open_entries::tell_stays;
use crate::path_spelling::{weave_relative, CanonicalPath};
use crate::placement::PlacementOutput;
use crate::plan::linked::{NewCheckout, On as PutOn};
use crate::plan::snapshot::{checkout_named, Snapshot};
use crate::plan::{Bytes, Commit, Content, Draft, HeadAt, Left, Otherwise, WhyNot};
use crate::setter::{leads_to, takes_in_from};
use crate::share::{
    fetch_submodules, follow_submodules, populate_submodules, FilePlacement, Filesystem,
    SubmoduleFollowing, SubmodulePopulation,
};
use crate::tree_path::TreePath;
use crate::uncommitted::{DriftReading, JudgedCheckout};
use crate::vcs::{
    refuse_interrupted, vcs_for, BackupSource, CommitId, EphemeralRefName, On, Operation,
    RawRefName, ResolvedRevisionId, Stands as StandsThere, Vcs, WriteBit,
};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, StoreAt, Thing};
use crate::workspace::WorkspaceContext;
use crate::workweave::{scan_uninitialized_submodules, Materialized, Relink};
use crate::writer::Ended;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What stands in a checkout otherwise than its commit has it, and makes room for
/// what comes: nothing that isn't in a commit or a restore point then.
#[derive(Default)]
pub(crate) struct Room {
    taken_up: BTreeMap<TreePath, StandsThere>,
    pub(crate) brought: Option<String>,
}

/// What a move of its branch left behind in a checkout, the files beside that which
/// make room too, and whatever else was judged with them.
pub(crate) type Makes<T> = (DriftReading, Beside, T);

#[derive(Default)]
pub(crate) struct Beside {
    pub(crate) changed: Vec<String>,
    /// Those with the very bytes that come. They may be what a person keeps out of the
    /// VCS, so no store gets the text of one.
    pub(crate) same: Vec<String>,
}

impl Room {
    /// The room that `judge` finds in the checkout of `repo` at `at`. It is asked again
    /// once the files are taken up, for a text that somebody writes after a file was
    /// judged must not be taken up as the judged one.
    pub(crate) fn judged<T>(
        repo: &dyn std::fmt::Display,
        at: &CheckoutAt,
        views: &Views,
        judge: &dyn Fn(&Views) -> anyhow::Result<Makes<T>>,
    ) -> anyhow::Result<(Self, T)> {
        let paths_of = |(behind, beside, _): &Makes<T>| -> [BTreeSet<TreePath>; 2] {
            let kept = [behind.stale(), beside.changed.clone()].concat();
            [&kept, &beside.same]
                .map(|paths| paths.iter().map(|path| TreePath::of_text(path)).collect())
        };
        let mut makes = judge(views)?;
        let mut paths = paths_of(&makes);
        let mut taken_up = BTreeMap::new();
        while paths.iter().any(|paths| !paths.is_empty()) {
            crate::test_pause::point("room-judged");
            let [kept, same] = &paths;
            taken_up = kept_texts().name_each(at, same)?;
            taken_up.extend(kept_texts().keep_each(at, kept)?);
            makes = judge(&Views::new())?;
            let now = paths_of(&makes);
            if std::mem::replace(&mut paths, now) == paths {
                break;
            }
            taken_up.clear();
        }
        let (behind, _, of) = makes;
        let brought = behind.brought();
        let brought = brought.map(|it| format!("rwv: {repo}: {}", it.describe()));
        Ok((Self { taken_up, brought }, of))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.taken_up.is_empty()
    }

    pub(crate) fn made(&self) -> Otherwise {
        Otherwise {
            taken_up: self.taken_up.clone(),
            ..Otherwise::default()
        }
    }
}

/// A member's checkout, and where it belongs.
pub(crate) struct Stands {
    path: RepoPath,
    entry: RepoEntry,
    dir: PathBuf,
    vcs: Box<dyn Vcs>,
    pub(crate) plan: Plan,
    room: Room,
}

/// What is said of a member that comes to be where it belongs.
pub(crate) enum Says {
    MovedFrom(String),
    Fact(Fact),
    /// The restore point of the commits that its checkout had on no branch.
    Kept(String),
}

impl std::fmt::Display for Says {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MovedFrom(branch) => write!(f, "moved from {branch}"),
            Self::Fact(fact) => f.write_str(&fact_text(fact)),
            Self::Kept(name) => write!(
                f,
                "the commits its checkout held on no branch are kept as {name}"
            ),
        }
    }
}

/// What there is to say and to do once the plan is written.
#[derive(Default)]
pub(crate) struct Came {
    /// Whose lines they are, where that isn't the verb as it was typed.
    pub(crate) verb: Option<&'static str>,
    pub(crate) brought: Vec<String>,
    pub(crate) says: Vec<(RepoPath, Says)>,
    pub(crate) notes: Report,
    /// One stays where it is, for what the notes say.
    pub(crate) stays: bool,
    /// One is at another commit than its pin, which its clone hasn't.
    lacks_its_pin: bool,
    /// The members whose files all come to be writable, or none of them.
    turned: Vec<CheckoutAt>,
    /// The members whose submodules come along.
    recurses: Vec<(RepoPath, PathBuf, Role)>,
    /// Submodules are fetched, filled and put where their members record them also in
    /// a member that stays at its commit.
    pub(crate) has_all_follow: bool,
    /// The checkouts that weren't there.
    pub(crate) makes: Vec<(RepoPath, PathBuf, Materialized)>,
    /// The members that come to another commit, by the role their files hold.
    pub(crate) brings: Vec<(RepoPath, PathBuf, Role)>,
}

/// Where a member's checkout goes, from what it's on.
struct Goes {
    at: CheckoutAt,
    leaves: HeadAt,
    to: CommitId,
    on: PutOn,
    bit: WriteBit,
    otherwise: Otherwise,
    /// It's there.
    stays: bool,
}

impl Goes {
    fn put_in(&self, draft: &mut Draft<Commit>) {
        let (at, leaves) = (self.at.clone(), self.leaves.clone());
        let (bit, otherwise) = (self.bit, self.otherwise.clone());
        match self.on.head() == self.leaves {
            true => {
                let to = Commit::There(self.to.clone());
                draft.brings_otherwise(at, leaves, to, bit, &[], otherwise);
            }
            false => draft.switches_otherwise(at, leaves, self.on.clone(), bit, otherwise),
        }
    }
}

impl Stands {
    /// The member at `dir`, where `plan` says it belongs. A move that an older route
    /// left cut short is ended first.
    pub(crate) fn planned(
        views: &Views,
        (path, entry): (&RepoPath, &RepoEntry),
        dir: PathBuf,
        plan: impl FnOnce(&Member<'_>) -> anyhow::Result<Plan>,
    ) -> anyhow::Result<Self> {
        let vcs = vcs_for(entry.vcs_type);
        if views.at_rest(vcs.as_ref(), &dir)?.is_none() {
            views.finish_keyless(vcs.as_ref(), &dir, Operation::Switch)?;
        }
        let plan = plan(&Member {
            path,
            entry,
            dir: &dir,
            vcs: vcs.as_ref(),
        })?;
        Ok(Self {
            path: path.clone(),
            entry: entry.clone(),
            dir,
            vcs,
            plan,
            room: Room::default(),
        })
    }

    pub(crate) fn member(&self) -> Member<'_> {
        Member {
            path: &self.path,
            entry: &self.entry,
            dir: &self.dir,
            vcs: self.vcs.as_ref(),
        }
    }

    /// Its branch is nowhere yet, and is made at the commit that it was judged for.
    pub(crate) fn makes_its_branch(&mut self) {
        if let Target::Branch { found, .. } = &mut self.plan.target {
            *found = Found::Nowhere;
        }
    }

    /// What keeps the member from going there: also that it's the presented
    /// project's, where it `is_shared` with that.
    pub(crate) fn held(
        &mut self,
        views: &Views,
        aligner: &Aligner,
        lock: Option<&LockFile>,
        is_shared: bool,
    ) -> anyhow::Result<Vec<Judged>> {
        let (member, plan) = (self.member(), &self.plan);
        aligner.refuse_claimed(views, &member, plan)?;
        let is_aligned = aligner.is_aligned(views, &member, plan)?;
        if is_aligned && !goes_forward(plan) {
            return Ok(Vec::new());
        }
        if is_shared && !is_aligned {
            let line = aligner.activation_line(views, &member, lock, member.path)?;
            return Ok(Vec::from_iter(line));
        }
        let judge = |views: &Views| {
            let at = JudgedCheckout::here(member.path, member.dir);
            let stopped = at.held_by_operation(member.vcs, views)?;
            let stopped = stopped
                .filter(|it| it.judged_state() == crate::diagnosis::State::EditsMidOperation);
            if let Some(stopped) = stopped {
                let line = vec![stopped.judge(member.vcs)];
                return Ok((DriftReading::default(), Beside::default(), line));
            }
            let behind = match at.left_by_a_move(member.vcs, views)? {
                Ok(behind) => behind,
                Err(held) => {
                    let held = vec![held.judge(member.vcs)];
                    return Ok((DriftReading::default(), Beside::default(), held));
                }
            };
            refuse_interrupted(
                member.dir,
                (*views.checkout(member.vcs, member.dir)?).clone(),
            )?;
            let (lines, found) =
                aligner.blocked_beside(views, &member, plan, member.path, &behind.stale())?;
            let beside = Beside {
                same: found.same.iter().map(TreePath::to_lossy).collect(),
                ..Beside::default()
            };
            Ok((behind, beside, lines))
        };
        let at = CheckoutAt(member.dir.to_path_buf());
        let (room, lines) = Room::judged(member.path, &at, views, &judge)?;
        self.room = room;
        Ok(lines)
    }

    /// Why no plan can put the member there, where only that keeps it.
    pub(crate) fn cannot_go(
        &self,
        views: &Views,
        asking: &Snapshot<'_>,
        of: (&Aligner, &ProjectName),
    ) -> Option<String> {
        let failed = RefCell::new(None);
        let leads = |draft: &mut Draft<Commit>| {
            let led = self.leads(views, (asking, draft), of, &mut Came::default());
            failed.replace(led.err().map(|why| format!("{why:#}")));
        };
        match asking.why_not(&CheckoutAt(self.dir.clone()), &leads) {
            Some(WhyNot::Refused(why)) => Some(why),
            _ => failed.take(),
        }
    }

    /// Where its checkout goes, `None` where nothing says that.
    fn goes(
        &self,
        views: &Views,
        (aligner, project): (&Aligner, &ProjectName),
    ) -> anyhow::Result<Option<Goes>> {
        let (member, plan, dir) = (&self.member(), &self.plan, self.dir.as_path());
        let store = StoreAt(views.store_handle(member.vcs, dir)?.shared_dir().into());
        let to = Aligner::destination(views, member, plan)?;
        let to = to.as_ref().map(|to| to.id());
        let Some((to, on)) = to.and_then(|to| Some((to, put_on(&store, plan, to)?))) else {
            return Ok(None);
        };
        let at = CheckoutAt(dir.to_path_buf());
        let role = crate::settle::role_held_beside(dir, self.entry.role, Some(project));
        Ok(Some(Goes {
            leaves: leads_to(&views.on(member.vcs, dir)?, &at, &store)?,
            at,
            to: to.clone(),
            on,
            bit: crate::settle::bit_of(role),
            otherwise: self.room.made(),
            stays: aligner.is_aligned(views, member, plan)? && !goes_forward(plan),
        }))
    }

    /// Have `draft`, which is written nowhere, move its checkout as
    /// [`leads`](Self::leads) does. Why it can't is that one's to say.
    pub(crate) fn moves_in(
        &self,
        views: &Views,
        draft: &mut Draft<Commit>,
        of: (&Aligner, &ProjectName),
    ) {
        if Aligner::takes_in_from_another(&self.member(), &self.plan, &self.path).is_none() {
            let goes = self.goes(views, of).ok().flatten();
            goes.filter(|goes| !goes.stays)
                .iter()
                .for_each(|goes| goes.put_in(draft));
        }
    }

    /// Have `draft` put the member there, which nothing keeps from it, and note it.
    pub(crate) fn leads(
        &self,
        views: &Views,
        (asking, draft): (&Snapshot<'_>, &mut Draft<Commit>),
        (aligner, project): (&Aligner, &ProjectName),
        came: &mut Came,
    ) -> anyhow::Result<()> {
        let (plan, vcs, dir) = (&self.plan, self.vcs.as_ref(), self.dir.as_path());
        let member = &self.member();
        if self.entry.recurse_submodules != SubmoduleRecursion::Skip {
            let (path, dir) = (self.path.clone(), self.dir.clone());
            came.recurses.push((path, dir, self.entry.role));
        }
        let (facts, notes) = aligner.said_of(views, member, plan, &self.path)?;
        came.says_of(&self.path, facts.into_iter().map(Says::Fact));
        notes.into_iter().for_each(|line| came.notes.add(line));
        came.lacks_its_pin |= matches!(plan.pin, Pin::Unreachable);
        if let Some(foreign) = Aligner::takes_in_from_another(member, plan, &self.path) {
            came.notes.add(foreign);
            came.stays = true;
            return Ok(());
        }
        let store = StoreAt(views.store_handle(vcs, dir)?.shared_dir().to_path_buf());
        let at = CheckoutAt(dir.to_path_buf());
        if self.entry.recurse_submodules == SubmoduleRecursion::Skip {
            draft.keeps_submodules(&at);
        }
        let role = crate::settle::role_held_beside(dir, self.entry.role, Some(project));
        let bit = crate::settle::bit_of(role);
        let is_on = views.on(vcs, dir)?;
        let private_dir = views.handle(vcs, dir)?.private_dir()?.to_path_buf();
        let is_at = is_on.commit();
        let is_noted = |at| crate::settle::is_noted(&private_dir, at, role);
        let turns =
            !is_at.is_none_or(is_noted) && views.checkout(vcs, dir)?.mid_operation().is_none();
        if turns {
            draft.has_files(at.clone(), store.clone(), bit);
            came.turned.push(checkout_named(&at));
        }
        let notes = |draft: &mut Draft<Commit>, at: &CommitId| {
            let (note, text) = crate::settle::as_settled(&private_dir, at, role);
            draft.writes(note.for_a_plan(), Some(Content::Text(Bytes(text))));
        };
        let goes = self.goes(views, (aligner, project))?;
        if goes.is_some() {
            sets_upstream(draft, &store, plan);
        }
        let Some(goes) = goes.filter(|goes| !goes.stays) else {
            is_at
                .filter(|_| turns)
                .iter()
                .for_each(|at| notes(draft, at));
            return Ok(());
        };
        if let (On::Branch { name, .. }, false) = (&is_on, aligner.is_aligned(views, member, plan)?)
        {
            if aligner.is_unexplained(member, name.as_str()) {
                came.says_of(&self.path, [Says::MovedFrom(name.to_string())]);
            }
        }
        let put_in = |draft: &mut Draft<Commit>| goes.put_in(draft);
        let kept = keeps_alone(views, (asking, draft), vcs, &at, &goes.leaves, &put_in)?;
        came.says_of(&self.path, kept.map(|name| Says::Kept(name.to_string())));
        goes.put_in(draft);
        came.brought.extend(self.room.brought.clone());
        if is_at != Some(&goes.to) {
            let (path, dir) = (self.path.clone(), self.dir.clone());
            came.brings.push((path, dir, role));
        }
        notes(draft, &goes.to);
        Ok(())
    }
}

/// A member's checkout that isn't there, and where it belongs.
pub(crate) struct Lacks {
    path: RepoPath,
    entry: RepoEntry,
    clone: PathBuf,
    place: PathBuf,
    vcs: Box<dyn Vcs>,
    pub(crate) plan: Plan,
    store: StoreAt,
    /// Where it comes to be, or why it can be nowhere.
    on: Result<(ResolvedRevisionId, PutOn), String>,
}

impl Lacks {
    /// The member whose `clone` is there, and no checkout at `place`.
    pub(crate) fn planned(
        views: &Views,
        aligner: &Aligner,
        (path, entry): (&RepoPath, &RepoEntry),
        (clone, place): (PathBuf, PathBuf),
        lock: Option<&LockFile>,
    ) -> anyhow::Result<Self> {
        let boxed = vcs_for(entry.vcs_type);
        let vcs = boxed.as_ref();
        let member = Member {
            path,
            entry,
            dir: &clone,
            vcs,
        };
        let plan = aligner.plan_at(views, &member, lock, &place)?;
        aligner.refuse_claimed(views, &member, &plan)?;
        let (wanted, is_declared) = aligner.wanted(entry.role, entry);
        if !is_declared {
            let wanted = EphemeralRefName::chosen(wanted.as_str());
            crate::workweave::refuse_names_below(vcs, views, &clone, &wanted)?;
        }
        let store = StoreAt(views.store_handle(vcs, &clone)?.shared_dir().into());
        let to = match (&plan.target, &plan.pin) {
            (Target::AsFound, Pin::At(pin)) => Some(pin.clone()),
            (Target::AsFound, Pin::None) => declared_tip(views, &member)?,
            _ => Aligner::destination(views, &member, &plan)?,
        };
        let on = match (to, &plan.target, &plan.pin) {
            (Some(to), ..) => {
                let on = match put_on(&store, &plan, to.id()) {
                    // It goes forward once it's there.
                    Some(PutOn::Forward(branch, _)) => PutOn::Standing(branch),
                    Some(on) => on,
                    None if plan.unaligned => {
                        let (store, branch) = (store.clone(), wanted);
                        PutOn::New(BranchAt { store, branch }, to.id().clone())
                    }
                    None => PutOn::None(store.clone(), to.id().clone()),
                };
                Ok((to, on))
            }
            (None, Target::Branch { name, .. }, _) => {
                Err(format!("{name} takes in from a branch of another name"))
            }
            (None, _, Pin::Unreachable) => {
                Err("its clone lacks the commit that rwv.lock pins it at".to_owned())
            }
            (None, ..) => Err(
                "it has no pin, and its clone has no branch of the name that \
                               rwv.toml declares"
                    .to_owned(),
            ),
        };
        Ok(Self {
            path: path.clone(),
            entry: entry.clone(),
            clone,
            place,
            vcs: boxed,
            plan,
            store,
            on,
        })
    }

    pub(crate) fn path(&self) -> &RepoPath {
        &self.path
    }

    pub(crate) fn place(&self) -> CheckoutAt {
        CheckoutAt(self.place.clone())
    }

    /// Why it can be nowhere, where that is so.
    pub(crate) fn held(&self) -> Option<&String> {
        self.on.as_ref().err()
    }

    /// Whether its branch is behind the pin, so that the checkout has to be there
    /// before it can go forward with it.
    pub(crate) fn is_behind(&self) -> bool {
        goes_forward(&self.plan)
    }

    /// Have `draft` make the checkout where it belongs, which nothing keeps from it, and
    /// note it.
    pub(crate) fn leads(
        &self,
        views: &Views,
        draft: &mut Draft<Commit>,
        aligner: &Aligner,
        came: &mut Came,
    ) -> anyhow::Result<()> {
        let Ok((at, on)) = &self.on else {
            return Ok(());
        };
        let (plan, role) = (&self.plan, self.entry.role);
        sets_upstream(draft, &self.store, plan);
        let (branch, relink) = match on {
            PutOn::Standing(it) => (Some(&it.branch), Relink::Attached),
            PutOn::New(it, _) | PutOn::Forward(it, _) => (Some(&it.branch), Relink::Created),
            PutOn::None(..) => (None, Relink::Created),
        };
        let recurses = self.entry.recurse_submodules != SubmoduleRecursion::Skip;
        draft.makes_checkout(NewCheckout {
            at: self.place(),
            on: on.clone(),
            bit: crate::settle::bit_of(role),
            submodules: recurses,
        });
        let member = Member {
            path: &self.path,
            entry: &self.entry,
            dir: &self.clone,
            vcs: self.vcs.as_ref(),
        };
        let (facts, notes) = aligner.said_of(views, &member, plan, &self.path)?;
        came.says_of(&self.path, facts.into_iter().map(Says::Fact));
        // It is on that branch then.
        let notes = notes
            .into_iter()
            .filter(|line| line.state() != State::AlignmentUnaligned);
        notes.for_each(|line| came.notes.add(line));
        let (path, place) = (self.path.clone(), self.place.clone());
        if recurses {
            came.recurses.push((path.clone(), place.clone(), role));
        }
        let made = Materialized {
            at: at.clone(),
            files: None,
            relink,
            branch: branch.cloned(),
            submodules: SubmodulePopulation::default(),
        };
        came.makes.push((path, place, made));
        Ok(())
    }
}

/// Where the branch that the member declares is, by the last fetch where that brought it.
fn declared_tip(views: &Views, member: &Member<'_>) -> anyhow::Result<Option<ResolvedRevisionId>> {
    let (vcs, entry) = (member.vcs, member.entry);
    let branch = RawRefName::new(entry.branch.local_counterpart().as_str());
    let remote = crate::url_remote::present(vcs, views, member.dir, &entry.url)?;
    let store = views.store(vcs, member.dir)?;
    let fetched = remote.and_then(|remote| store.on_remote(&remote, &branch));
    Ok(fetched.or_else(|| store.resolved_tip(&branch)))
}

/// Have `draft` make a restore point of the commits that no branch leads to and that
/// the checkout at `at`, which `leaves` its own HEAD, has no more once it `goes`.
pub(crate) fn keeps_alone(
    views: &Views,
    (asking, draft): (&Snapshot<'_>, &mut Draft<Commit>),
    vcs: &dyn Vcs,
    at: &CheckoutAt,
    leaves: &HeadAt,
    goes: &dyn Fn(&mut Draft<Commit>),
) -> anyhow::Result<Option<crate::vcs::BackupName>> {
    let HeadAt::Lone(store) = leaves else {
        return Ok(None);
    };
    let Some(WhyNot::Leaves(alone)) = asking.why_not(at, goes) else {
        return Ok(None);
    };
    let of = views.store_handle(vcs, &at.0)?;
    let name = of.name_kept_as(&BackupSource::DetachedHead, &alone, None)?;
    crate::setter::keeps(draft, store, &name, alone);
    Ok(Some(name))
}

impl Came {
    fn says_of(&mut self, member: &RepoPath, says: impl IntoIterator<Item = Says>) {
        let says = says.into_iter().map(|says| (member.clone(), says));
        self.says.extend(says);
    }

    /// Say what came of the members, for a verb whose lines go to standard error.
    pub(crate) fn tell(&self, verb: &str) {
        self.brought.iter().for_each(|line| eprintln!("{line}"));
        for (member, line) in &self.says {
            eprintln!("rwv {verb}: {member}: {line}");
        }
        if !self.notes.is_empty() {
            eprint!("{}", self.notes.render_completed(verb));
        }
    }

    /// Whether `left` is told elsewhere or not at all: it is in a member whose
    /// submodules follow in a step of their own, which says what stays there, or it is
    /// of write bits that were turned.
    pub(crate) fn passes_over(&self, left: &Left) -> bool {
        self.is_of_bits(left) || self.recurses.iter().any(|(_, dir, _)| is_in(dir, left))
    }

    fn is_of_bits(&self, left: &Left) -> bool {
        matches!(&left.thing, Thing::Checkout(at) if self.turned.contains(at))
    }

    /// Whether part of the work is left to a person, who is told of it.
    pub(crate) fn leaves_work(&self) -> bool {
        self.stays || self.lacks_its_pin
    }

    /// Share what came, and have submodules follow whose commit has to be fetched.
    /// What stays as it was is named. How the files of each checkout came is answered.
    pub(crate) fn settles(
        &self,
        views: &Views,
        ctx: &WorkspaceContext,
        verb: &str,
        ended: Option<&Ended>,
    ) -> anyhow::Result<Vec<PlacementOutput>> {
        if self.leaves_work() {
            crate::exit_status::something_stays();
        }
        let placed = ended.map(|ended| self.shares(verb, ended));
        if let Some(ended) = ended {
            self.tells_submodules(views, verb, ended)?;
        }
        self.follows(views, ctx, verb, ended);
        Ok(placed.unwrap_or_default())
    }

    /// Share what came with the other checkouts that have the same. Where that can't be,
    /// each file stands there all the same.
    fn shares(&self, verb: &str, ended: &Ended) -> Vec<PlacementOutput> {
        let mut placed = Vec::new();
        for (path, dir, made) in &self.makes {
            let files = ended.placed.get(&CheckoutAt(dir.clone())).copied();
            tells_made(verb, path, made, files);
            placed.extend(files.map(|files| PlacementOutput::new(path, dir, files)));
        }
        let jobs = crate::parallel::resolve_jobs(None);
        let each = crate::parallel::run_in_parallel(&self.brings, jobs, |_, (_, dir, role)| {
            let Some(rewrote) = ended.moved.get(&CheckoutAt(dir.clone())) else {
                return Ok(None);
            };
            let rewrote: Vec<String> = rewrote.iter().map(TreePath::to_lossy).collect();
            let (vcs, fs) = (crate::vcs::project_vcs(), &Filesystem);
            crate::share::reshare(vcs.as_ref(), &Views::new(), dir, *role, &rewrote, fs)
        });
        for ((path, dir, _), files) in self.brings.iter().zip(each) {
            match files {
                Ok(Some(files)) => {
                    outln!("rwv {verb}: {path}: files {files}");
                    placed.push(PlacementOutput::new(path, dir, files));
                }
                Ok(None) => {}
                Err(why) => eprintln!(
                    "rwv {verb}: {path}: failed to share files in {}: {why:#}",
                    dir.display()
                ),
            }
        }
        placed
    }

    /// Name each submodule that came along with its member in the plan itself.
    fn tells_submodules(&self, views: &Views, verb: &str, ended: &Ended) -> anyhow::Result<()> {
        for (path, dir, _) in &self.brings {
            let member = CanonicalPath::of(dir);
            let mut came = SubmoduleFollowing::default();
            for at in ended.moved.keys() {
                let below = at.0.strip_prefix(member.as_path()).unwrap_or(Path::new(""));
                if below != Path::new("") {
                    let commit = views.head(crate::vcs::project_vcs().as_ref(), &at.0)?;
                    came.moved
                        .push((weave_relative(below), commit.id().clone()));
                }
            }
            came.report(&format!("rwv {verb}: "), path);
        }
        Ok(())
    }

    fn follows(&self, views: &Views, ctx: &WorkspaceContext, verb: &str, ended: Option<&Ended>) {
        let prefix = format!("rwv {verb}: ");
        for (path, dir, role) in &self.recurses {
            let left = ended.iter().flat_map(|ended| &ended.left);
            let mut left = left.filter(|left| !self.is_of_bits(left));
            let follows = self.has_all_follow && dir.join(".gitmodules").exists();
            if !follows && !left.any(|left| is_in(dir, left)) {
                continue;
            }
            let clone = ctx.primary_path().join(path.as_path());
            let vcs = crate::vcs::project_vcs();
            let vcs = vcs.as_ref();
            let mut fetched = fetch_submodules(vcs, views, &clone, *role);
            let mut filled = match scan_uninitialized_submodules(dir).is_empty() {
                true => SubmodulePopulation::default(),
                false => populate_submodules(vcs, views, dir, *role, &Filesystem),
            };
            for left in &mut filled.left {
                if let Some(why) = fetched.take_why(&left.path) {
                    left.why = why;
                }
            }
            let mut follows = follow_submodules(vcs, views, dir);
            for (submodule, said) in &mut follows.left {
                if let Some(why) = fetched.take_why(submodule) {
                    said.push_str(&format!("\nIt couldn't be fetched: {why}"));
                }
            }
            fetched.report(&prefix, path);
            filled.report_filled(&prefix, path);
            let left = filled.left_in(&CheckoutAt(dir.clone()));
            left.iter().for_each(tell_stays);
            follows.report(&prefix, path);
            if !follows.left.is_empty() {
                crate::exit_status::something_stays();
            }
        }
    }
}

/// Say that the workweave has its checkout of `path` now.
pub(crate) fn tells_made(
    verb: &str,
    path: &RepoPath,
    made: &Materialized,
    files: Option<FilePlacement>,
) {
    let (summary, note) = (made.summary(), crate::share::files_note(files));
    outln!("rwv {verb}: gave this workweave its checkout of {path}: {summary}{note}");
}

fn is_in(dir: &Path, left: &Left) -> bool {
    let at = match &left.thing {
        Thing::Path(at) => at.as_told(),
        Thing::Checkout(at) => at.0.clone(),
        _ => return false,
    };
    CanonicalPath::of(dir).contains(&CanonicalPath::of(&at))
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

/// Have `draft` set what the member's branch takes in from, where `plan` gives it that.
fn sets_upstream(draft: &mut Draft<Commit>, store: &StoreAt, plan: &Plan) {
    if let Target::Branch {
        name,
        found: Found::LocalGivenUpstream { upstream, .. } | Found::OnRemote { upstream, .. },
        ..
    } = &plan.target
    {
        let (store, branch) = (store.clone(), name.clone());
        takes_in_from(draft, &BranchAt { store, branch }, upstream);
    }
}

/// Where the member comes to be by `plan`, at `to`. `None` where it stays.
fn put_on(store: &StoreAt, plan: &Plan, to: &CommitId) -> Option<PutOn> {
    let (name, found) = match &plan.target {
        Target::AsFound => return None,
        Target::Detached { .. } => return Some(PutOn::None(store.clone(), to.clone())),
        Target::Branch { name, found, .. } => (name, found),
    };
    let branch = BranchAt {
        store: store.clone(),
        branch: name.clone(),
    };
    match found {
        Found::Local { .. } | Found::LocalGivenUpstream { .. } if goes_forward(plan) => {
            Some(PutOn::Forward(branch, to.clone()))
        }
        Found::Local { .. } | Found::LocalGivenUpstream { .. } => Some(PutOn::Standing(branch)),
        Found::OnRemote { .. } | Found::Nowhere => Some(PutOn::New(branch, to.clone())),
        Found::Foreign { .. } => None,
    }
}
