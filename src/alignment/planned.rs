//! A member's checkout put where it belongs, in the plan of the verb that has it so.

use super::{find_e, Aligner, Found, Member, Pin, Plan, Target};
use crate::diagnosis::{fact_text, Fact, Judged, Report, State};
use crate::git::kept_texts;
use crate::manifest::{LockFile, ProjectName, RepoEntry, RepoPath, Role, SubmoduleRecursion};
use crate::member_selection::MemberSelection;
use crate::path_spelling::CanonicalPath;
use crate::placement::PlacementOutput;
use crate::plan::linked::{NewCheckout, On as PutOn};
use crate::plan::snapshot::{checkout_named, Snapshot};
use crate::plan::{Bytes, Commit, Content, Draft, HeadAt, Left, Otherwise, WhyNot};
use crate::setter::{leads_to, takes_in_from};
use crate::share::FilePlacement;
use crate::tree_path::TreePath;
use crate::uncommitted::{DriftReading, JudgedCheckout};
use crate::vcs::{
    refuse_interrupted, vcs_for, BackupSource, CommitId, EphemeralRefName, On, Operation,
    RawRefName, ResolvedRevisionId, Stands as StandsThere, Vcs,
};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, RefAt, StoreAt, Thing};
use crate::workspace::WorkspaceContext;
use crate::workweave::{Materialized, Relink};
use crate::writer::Ended;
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
        let leads = |draft: &mut Draft<Commit>| {
            // What fails here fails once more where it is planned.
            let _ = self.leads(views, (asking, draft), of, &mut Came::default());
        };
        match asking.why_not(&CheckoutAt(self.dir.clone()), &leads) {
            Some(WhyNot::Refused(why)) => Some(why),
            _ => None,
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
        let to = Aligner::destination(views, member, plan)?;
        let to = to.as_ref().map(|to| to.id());
        let on = to.and_then(|to| put_on(draft, &store, plan, to));
        let is_aligned = aligner.is_aligned(views, member, plan)?;
        let stays = is_aligned && !goes_forward(plan);
        let (Some(to), Some(on), false) = (to, on, stays) else {
            is_at
                .filter(|_| turns)
                .iter()
                .for_each(|at| notes(draft, at));
            return Ok(());
        };
        if let (On::Branch { name, .. }, false) = (&is_on, is_aligned) {
            if aligner.is_unexplained(member, name.as_str()) {
                came.says_of(&self.path, [Says::MovedFrom(name.to_string())]);
            }
        }
        let leaves = leads_to(&is_on, &at, &store)?;
        let otherwise = self.room.made();
        let goes = |draft: &mut Draft<Commit>| {
            let (at, leaves, otherwise) = (at.clone(), leaves.clone(), otherwise.clone());
            match on.head() == leaves {
                true => {
                    let to = Commit::There(to.clone());
                    draft.brings_otherwise(at, leaves, to, bit, &[], otherwise);
                }
                false => draft.switches_otherwise(at, leaves, on.clone(), bit, otherwise),
            }
        };
        let kept = keeps_alone(views, (asking, draft), vcs, &at, &leaves, &goes)?;
        came.says_of(&self.path, kept.map(|name| Says::Kept(name.to_string())));
        goes(draft);
        came.brought.extend(self.room.brought.clone());
        if is_at != Some(to) {
            let (path, dir) = (self.path.clone(), self.dir.clone());
            came.brings.push((path, dir, role));
        }
        notes(draft, to);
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
    /// Where its declared branch is, by the last fetch where one brought it.
    declared: Option<ResolvedRevisionId>,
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
        let vcs = vcs_for(entry.vcs_type);
        let member = Member {
            path,
            entry,
            dir: &clone,
            vcs: vcs.as_ref(),
        };
        let plan = aligner.plan_at(views, &member, lock, &place)?;
        aligner.refuse_claimed(views, &member, &plan)?;
        let (wanted, is_declared) = aligner.wanted(entry.role, entry);
        if !is_declared {
            let wanted = EphemeralRefName::chosen(wanted.as_str());
            crate::workweave::refuse_names_below(vcs.as_ref(), views, &clone, &wanted)?;
        }
        let branch = RawRefName::new(entry.branch.local_counterpart().as_str());
        let remote = crate::url_remote::present(vcs.as_ref(), views, &clone, &entry.url)?;
        let store = views.store(vcs.as_ref(), &clone)?;
        let fetched = remote.and_then(|remote| store.on_remote(&remote, &branch));
        let declared = match fetched {
            Some(tip) => Some(tip),
            None => match find_e(vcs.as_ref(), views, &clone, entry, &branch)? {
                Found::Local { tip }
                | Found::LocalGivenUpstream { tip, .. }
                | Found::OnRemote { tip, .. } => Some(tip),
                Found::Foreign { .. } | Found::Nowhere => None,
            },
        };
        Ok(Self {
            path: path.clone(),
            entry: entry.clone(),
            clone,
            place,
            vcs,
            plan,
            declared,
        })
    }

    pub(crate) fn path(&self) -> &RepoPath {
        &self.path
    }

    pub(crate) fn place(&self) -> CheckoutAt {
        CheckoutAt(self.place.clone())
    }

    /// Whether its branch is behind the pin, so that the checkout has to be there
    /// before it can go forward with it.
    pub(crate) fn is_behind(&self) -> bool {
        goes_forward(&self.plan)
    }

    fn member(&self) -> Member<'_> {
        Member {
            path: &self.path,
            entry: &self.entry,
            dir: &self.clone,
            vcs: self.vcs.as_ref(),
        }
    }

    /// Why it can be nowhere, where that is so.
    pub(crate) fn held(&self) -> Option<String> {
        let why = match (&self.plan.target, &self.plan.pin, &self.declared) {
            (
                Target::Branch {
                    name,
                    found: Found::Foreign { upstream },
                    ..
                },
                ..,
            ) => {
                return Some(format!(
                    "{name} takes in from {}/{}",
                    upstream.remote, upstream.branch
                ))
            }
            (Target::Branch { .. }, ..) => return None,
            (_, Pin::Unreachable, _) => "its clone lacks the commit that rwv.lock pins it at",
            (Target::AsFound, Pin::None, None) => {
                "it has no pin, and its clone has no branch of the name that rwv.toml declares"
            }
            _ => return None,
        };
        Some(why.to_owned())
    }

    /// Where it comes to be, `None` where it is [`held`](Self::held).
    fn on(
        &self,
        views: &Views,
        draft: &mut Draft<Commit>,
        aligner: &Aligner,
        store: &StoreAt,
    ) -> anyhow::Result<Option<(ResolvedRevisionId, PutOn)>> {
        let plan = &self.plan;
        let on = |name: &RawRefName| BranchAt {
            store: store.clone(),
            branch: name.clone(),
        };
        if let Target::Branch {
            name,
            found: Found::Local { tip } | Found::LocalGivenUpstream { tip, .. },
            fast_forward_to: Some(_),
        } = &plan.target
        {
            return Ok(Some((tip.clone(), PutOn::Standing(on(name)))));
        }
        if let Some(to) = Aligner::destination(views, &self.member(), plan)? {
            let on = put_on(draft, store, plan, to.id());
            return Ok(on.map(|on| (to, on)));
        }
        let to = match (&plan.target, &plan.pin) {
            (Target::AsFound, Pin::At(pin)) => Some(pin),
            (Target::AsFound, Pin::None) => self.declared.as_ref(),
            _ => None,
        };
        Ok(to.map(|to| {
            let on = match plan.unaligned {
                true => PutOn::New(
                    on(&aligner.wanted(self.entry.role, &self.entry).0),
                    to.id().clone(),
                ),
                false => PutOn::None(store.clone(), to.id().clone()),
            };
            (to.clone(), on)
        }))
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
        let (plan, vcs, role) = (&self.plan, self.vcs.as_ref(), self.entry.role);
        let store = StoreAt(views.store_handle(vcs, &self.clone)?.shared_dir().into());
        let Some((at, on)) = self.on(views, draft, aligner, &store)? else {
            return Ok(());
        };
        let branch = match on.head() {
            HeadAt::Branch(at) => Some(at.branch),
            HeadAt::Lone(_) => None,
        };
        let relink = match &on {
            PutOn::Standing(_) => Relink::Attached,
            _ => Relink::Created,
        };
        let recurses = self.entry.recurse_submodules != SubmoduleRecursion::Skip;
        draft.makes_checkout(NewCheckout {
            at: self.place(),
            on,
            bit: crate::settle::bit_of(role),
            submodules: recurses,
        });
        let (facts, notes) = aligner.said_of(views, &self.member(), plan, &self.path)?;
        came.says_of(&self.path, facts.into_iter().map(Says::Fact));
        let notes = notes.into_iter();
        // It is on that branch then.
        let notes = notes.filter(|line| line.state() != State::AlignmentUnaligned);
        notes.for_each(|line| came.notes.add(line));
        let (path, place) = (self.path.clone(), self.place.clone());
        if recurses {
            came.recurses.push((path.clone(), place.clone(), role));
        }
        let made = Materialized {
            at,
            files: None,
            relink,
            branch,
        };
        came.makes.push((path, place, made));
        Ok(())
    }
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
    let restore_point = RefAt::RestorePoint {
        store: store.clone(),
        name: name.clone(),
        mark: None,
    };
    draft.moves(restore_point, Some(Commit::There(alone)));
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
        project_dir: &Path,
        verb: &str,
        ended: Option<&Ended>,
    ) -> anyhow::Result<Vec<PlacementOutput>> {
        if self.leaves_work() {
            crate::exit_status::something_stays();
        }
        let placed = ended.map(|ended| self.shares(views, verb, ended));
        self.follows(views, ctx, project_dir, verb, ended)?;
        Ok(placed.unwrap_or_default())
    }

    /// Share what came with the other checkouts that have the same. Where that can't be,
    /// each file stands there all the same.
    fn shares(&self, views: &Views, verb: &str, ended: &Ended) -> Vec<PlacementOutput> {
        let vcs = crate::vcs::project_vcs();
        let mut placed = Vec::new();
        for (path, dir, made) in &self.makes {
            let files = ended.placed.get(&CheckoutAt(dir.clone())).copied();
            tells_made(verb, path, made, files);
            placed.extend(files.map(|files| PlacementOutput::new(path, dir, files)));
        }
        for (path, dir, role) in &self.brings {
            let Some(rewrote) = ended.moved.get(&CheckoutAt(dir.clone())) else {
                continue;
            };
            let rewrote: Vec<String> = rewrote.iter().map(TreePath::to_lossy).collect();
            let fs = &crate::share::Filesystem;
            match crate::share::reshare(vcs.as_ref(), views, dir, *role, &rewrote, fs) {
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

    fn follows(
        &self,
        views: &Views,
        ctx: &WorkspaceContext,
        project_dir: &Path,
        verb: &str,
        ended: Option<&Ended>,
    ) -> anyhow::Result<()> {
        let prefix = format!("rwv {verb}: ");
        let mut behind = Vec::new();
        for (path, dir, role) in &self.recurses {
            let left = ended.iter().flat_map(|ended| &ended.left);
            let mut left = left.filter(|left| !self.is_of_bits(left));
            if !self.has_all_follow && !left.any(|left| is_in(dir, left)) {
                continue;
            }
            let clone = ctx.primary_path().join(path.as_path());
            let vcs = crate::vcs::project_vcs();
            crate::share::fetch_submodules(vcs.as_ref(), views, &clone, *role)
                .report(&prefix, path);
            let recurse = SubmoduleRecursion::Recurse;
            let filled = crate::workweave::populate_member_submodules(
                vcs.as_ref(),
                views,
                dir,
                path,
                *role,
                recurse,
                &prefix,
            );
            if !filled.left.is_empty() {
                crate::exit_status::something_stays();
            }
            behind.push(path.clone());
        }
        let (root, only) = (ctx.active_path(), MemberSelection::only(&behind));
        let follow = crate::update::follow_member_submodules;
        if !behind.is_empty() && !follow(views, root, project_dir, &only, verb)?.is_empty() {
            crate::exit_status::something_stays();
        }
        Ok(())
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
