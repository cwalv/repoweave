//! A workspace onto another branch of its project in one plan: the project's
//! checkout, each member's, and what the workspace notes of them.

use crate::alignment::{
    pin_of, Accounting, Aligner, Found, Member, Pin, Plan, SeenRecord, Target, WorkspaceState,
};
use crate::diagnosis::{Judged, Report};
use crate::manifest::{
    LockFile, Manifest, ProjectName, RepoEntry, RepoPath, Role, SubmoduleRecursion,
};
use crate::member_selection::MemberSelection;
use crate::plan::linked::On as PutOn;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Bytes, Commit, Content, Draft, FileAt, HeadAt};
use crate::records::{BranchName, Record};
use crate::refusal::RefusalKind;
use crate::setter::Written;
use crate::state_file::StatePath;
use crate::uncommitted::JudgedCheckout;
use crate::vcs::{
    recovers_keyless, refuse_interrupted, vcs_for, BackupSource, CommitId, On, Operation, Upstream,
    Vcs, WriteBit,
};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, ConfigAt, PathAt, RefAt, StoreAt, Thing};
use crate::workspace::{Checkout, WorkspaceContext};
use crate::writer::effects::Unwatched;
use crate::writer::{Ended, Typed};
use std::path::{Path, PathBuf};

/// What is to be done before there can be a plan.
#[derive(Default)]
pub(super) struct Owed {
    /// Members whose clone has no commit that the lock pins them at.
    pins: Vec<(RepoPath, RepoEntry, CommitId)>,
    /// Checkouts where an earlier command of rwv's was killed in its move.
    cut_short: Vec<PathBuf>,
}

impl Owed {
    /// Note the move that was cut short in the checkout at `dir`; one that no
    /// other move may finish is refused.
    pub(super) fn finishes(
        &mut self,
        vcs: &dyn Vcs,
        views: &Views,
        dir: &Path,
    ) -> anyhow::Result<()> {
        let seen = views.checkout(vcs, dir)?;
        let Some(met) = &seen.interrupted else {
            return Ok(());
        };
        if met.key.is_some() || !recovers_keyless(met.operation, Operation::Switch) {
            refuse_interrupted(dir, (*seen).clone())?;
        }
        self.cut_short.push(dir.to_path_buf());
        Ok(())
    }
}

pub(super) type Look<'l, T> =
    dyn Fn(&Snapshot<'_>, &mut Draft<Commit>, &mut Owed) -> anyhow::Result<T> + 'l;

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
}

/// What there is to say and to do once the plan is written.
#[derive(Default)]
pub(super) struct Came {
    says: Vec<String>,
    notes: Report,
    stay: Vec<String>,
    foreign: bool,
    missing: Vec<RepoPath>,
    stand: Vec<(RepoPath, PathBuf, Role, SubmoduleRecursion)>,
    /// Whether a member comes to another commit.
    brings: bool,
}

impl Came {
    fn is_whole(&self) -> bool {
        self.stay.is_empty() && self.missing.is_empty() && !self.foreign
    }
}

impl Stands<'_> {
    fn member(&self) -> Member<'_> {
        Member {
            path: self.path,
            entry: self.entry,
            dir: &self.dir,
            vcs: self.vcs.as_ref(),
        }
    }
}

impl Moves<'_> {
    /// Have what `look` plans written for the verb as it was typed. What it finds
    /// lacking is fetched, and it looks once more.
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
        let first = std::cell::RefCell::new(Owed::default());
        let asks = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            let mut owed = Owed::default();
            let came = look(asking, draft, &mut owed);
            if came.is_err() || owed.pins.is_empty() && owed.cut_short.is_empty() {
                return came;
            }
            first.replace(owed);
            Err(crate::untokened!(Owed, "something is to be done first"))
        };
        let mut written = crate::setter::written(&writer, &typed, &asks);
        let Owed { pins, cut_short } = first.take();
        if !(pins.is_empty() && cut_short.is_empty()) {
            let views = &Views::new();
            if !pins.is_empty() {
                crate::update::brings_pins(views, self.verb, self.ctx.primary_path(), &pins)?;
            }
            for dir in cut_short {
                views.finish_keyless(self.vcs, &dir, Operation::Switch)?;
            }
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
            let _ = asking.content_of(&own(state));
        }
        Ok(())
    }

    /// Judge the move of every member. What keeps one from it goes into `report`.
    pub(super) fn judges<'m>(
        &self,
        views: &Views,
        onto: &Onto<'m>,
        report: &mut Report,
        owed: &mut Owed,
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
                    owed.pins
                        .push((path.clone(), entry.clone(), pin.version.clone()));
                }
            };
            let member = Member {
                path,
                entry,
                dir: &dir,
                vcs,
            };
            if let Some(why) = aligner.stand_in(views, &member) {
                came.stay
                    .push(format!("left without a checkout: {path}: {why}"));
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
                came.stay
                    .push(format!("left as it stands: {path}: {why:#}"));
                continue;
            }
            let plan = aligner.plan(views, &member, onto.lock)?;
            lacks_its_pin(&plan.pin);
            aligner.refuse_claimed(views, &member, &plan)?;
            let is_shared = shared.contains(path);
            let to = (&plan, onto.lock);
            for line in held(views, &aligner, &member, to, is_shared, owed)? {
                report.add(line);
            }
            stand.push(Stands {
                path,
                entry,
                dir,
                vcs: boxed,
                plan,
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
        draft: &mut Draft<Commit>,
        onto: &Onto<'_>,
        members: Members<'_>,
    ) -> anyhow::Result<Came> {
        let Members {
            aligner,
            stand,
            mut came,
        } = members;
        self.keeps_what_only_head_holds(views, draft, onto)?;
        let at = CheckoutAt(self.dir.to_path_buf());
        let leaves = leaves(self.vcs, views, self.dir, &self.store)?;
        draft.switches(at, leaves, onto.on.clone(), WriteBit::Writable);
        for of in &stand {
            self.leads_member(views, draft, &aligner, of, &mut came)?;
            let (path, dir) = (of.path.clone(), of.dir.clone());
            let submodules = of.entry.recurse_submodules;
            came.stand.push((path, dir, of.entry.role, submodules));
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
                draft.writes(own(path), Some(Content::Text(Bytes(text))));
            }
        }
        Ok(came)
    }

    /// A commit that is on no branch gets a restore point where the project repo
    /// leaves it.
    fn keeps_what_only_head_holds(
        &self,
        views: &Views,
        draft: &mut Draft<Commit>,
        onto: &Onto<'_>,
    ) -> anyhow::Result<()> {
        let Some(at) = views.unpreserved_head(self.vcs, self.dir)? else {
            return Ok(());
        };
        let of = views.store_handle(self.vcs, self.dir)?;
        let to = match &onto.on {
            PutOn::New(_, to) | PutOn::Forward(_, to) | PutOn::None(_, to) => Some(to.clone()),
            PutOn::Standing(branch) => {
                let seen = views.store(self.vcs, self.dir)?;
                seen.resolved_tip(&branch.branch)
                    .map(|tip| tip.id().clone())
            }
        };
        if let Some(to) = to {
            if of.history().is_ancestor(&at, &to)? {
                return Ok(());
            }
        }
        let restore_point = RefAt::RestorePoint {
            store: self.store.clone(),
            name: of.name_kept_as(&BackupSource::DetachedHead, &at, None)?,
            mark: None,
        };
        draft.moves(restore_point, Some(Commit::There(at)));
        Ok(())
    }

    fn leads_member(
        &self,
        views: &Views,
        draft: &mut Draft<Commit>,
        aligner: &Aligner,
        of: &Stands<'_>,
        came: &mut Came,
    ) -> anyhow::Result<()> {
        let (member, plan) = (&of.member(), &of.plan);
        let vcs = member.vcs;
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
        let store = views.store_handle(vcs, &of.dir)?.shared_dir().to_path_buf();
        let store = StoreAt(store);
        let to = Aligner::destination(views, member, plan)?;
        let (Some(to), true) = (to, !is_foreign) else {
            return Ok(());
        };
        let to = to.id();
        let Some(on) = put_on(draft, &store, plan, to) else {
            return Ok(());
        };
        let is_aligned = aligner.is_aligned(views, member, plan)?;
        let role = crate::settle::role_held_beside(&of.dir, of.entry.role, Some(self.project));
        let bit = match role {
            Role::Reference => WriteBit::ReadOnly,
            Role::Owned | Role::Fork | Role::Dependency => WriteBit::Writable,
        };
        let at = CheckoutAt(of.dir.clone());
        match on {
            PutOn::Forward(branch, to) if is_aligned => {
                draft.brings(at, branch, Commit::There(to), bit, &[]);
            }
            _ if is_aligned => return Ok(()),
            on => {
                if let On::Branch { name, .. } = views.on(vcs, &of.dir)? {
                    if aligner.is_unexplained(member, name.as_str()) {
                        came.says.push(format!("{}: moved from {name}", of.path));
                    }
                }
                draft.switches(at, leaves(vcs, views, &of.dir, &store)?, on, bit);
            }
        }
        came.brings |= views.head(vcs, &of.dir)?.id() != to;
        let checkout = views.handle(vcs, &of.dir)?;
        let (note, text) = crate::settle::as_settled(checkout.private_dir()?, to, role);
        draft.writes(own(note), Some(Content::Text(Bytes(text))));
        Ok(())
    }

    /// Say what came of the members, bring those that weren't there, and have
    /// submodules follow whose commit has to be fetched.
    pub(super) fn finishes(&self, views: &Views, came: Came, ended: &Ended) -> anyhow::Result<()> {
        let verb = self.verb;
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
        self.follows(views, &came, ended)?;
        if !came.missing.is_empty() {
            crate::update::align_alone(views, self.ctx, verb, &came.missing)?;
        }
        let ready = came.stand.len() + came.missing.len();
        outln!("rwv {verb}: done ({ready} repo(s) ready)");
        if came.brings {
            crate::update::says_no_hook_ran(self.ctx, self.project);
        }
        Ok(())
    }

    fn follows(&self, views: &Views, came: &Came, ended: &Ended) -> anyhow::Result<()> {
        let prefix = format!("rwv {}: ", self.verb);
        let mut behind = Vec::new();
        for left in &ended.left {
            let at = match &left.thing {
                Thing::Path(at) => Some(at.as_told()),
                Thing::Checkout(at) => Some(at.0.clone()),
                _ => None,
            };
            let its = came.stand.iter().find(|(_, dir, _, submodules)| {
                *submodules != SubmoduleRecursion::Skip
                    && at
                        .as_ref()
                        .is_some_and(|at| at.ancestors().any(|above| above == dir))
            });
            match its {
                Some((path, ..)) if behind.contains(path) => {}
                Some((path, _, role, submodules)) => {
                    let vcs = crate::vcs::project_vcs();
                    let clone = self.ctx.primary_path().join(path.as_path());
                    crate::workweave::fetch_member_submodules(
                        vcs.as_ref(),
                        views,
                        &clone,
                        path,
                        *role,
                        *submodules,
                        &prefix,
                    );
                    behind.push(path.clone());
                }
                None => {
                    eprintln!("{prefix}{left}");
                    crate::exit_status::something_stays();
                }
            }
        }
        if behind.is_empty() {
            return Ok(());
        }
        let left = crate::update::follow_member_submodules(
            views,
            self.ctx.active_path(),
            self.dir,
            &MemberSelection::only(&behind),
            self.verb,
        )?;
        if !left.is_empty() {
            crate::exit_status::something_stays();
        }
        Ok(())
    }
}

/// What keeps a member from going where `plan` puts it: also that it's the presented
/// project's, where it `is_shared` with that.
fn held(
    views: &Views,
    aligner: &Aligner,
    member: &Member<'_>,
    (plan, lock): (&Plan, Option<&LockFile>),
    is_shared: bool,
    owed: &mut Owed,
) -> anyhow::Result<Vec<Judged>> {
    let is_aligned = aligner.is_aligned(views, member, plan)?;
    let goes_forward = matches!(
        &plan.target,
        Target::Branch {
            fast_forward_to: Some(_),
            ..
        }
    );
    if is_aligned && !goes_forward {
        return Ok(Vec::new());
    }
    if is_shared && !is_aligned {
        let line = aligner.activation_line(views, member, lock, member.path)?;
        return Ok(Vec::from_iter(line));
    }
    let at = JudgedCheckout::here(member.path, member.dir);
    if let Some(drifted) = at.standing_drift(member.vcs, views)? {
        return Ok(vec![drifted.judge(member.vcs)]);
    }
    owed.finishes(member.vcs, views, member.dir)?;
    aligner.blocked(views, member, plan, member.path)
}

fn own(file: StatePath) -> FileAt {
    FileAt::Own(file.only_rwv_writes().expect("only rwv writes it"))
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

/// What the checkout at `dir` leaves.
fn leaves(vcs: &dyn Vcs, views: &Views, dir: &Path, store: &StoreAt) -> anyhow::Result<HeadAt> {
    match views.on(vcs, dir)? {
        On::Branch { name, tip: Some(_) } => Ok(HeadAt::Branch(BranchAt {
            store: store.clone(),
            branch: name,
        })),
        On::Detached { .. } => Ok(HeadAt::Lone(store.clone())),
        On::Branch { name, tip: None } => crate::refuse!(
            RefusalKind::RepoWithoutCommits,
            "{} is on {name}, which has no commit yet: make one there, and run this again",
            dir.display()
        ),
    }
}

/// Where the member comes to be by `plan`, at `to`, with what its branch takes in
/// from where that is to be set. `None` where it stays.
fn put_on(draft: &mut Draft<Commit>, store: &StoreAt, plan: &Plan, to: &CommitId) -> Option<PutOn> {
    let (name, found, goes_forward) = match &plan.target {
        Target::AsFound => return None,
        Target::Detached { .. } => return Some(PutOn::None(store.clone(), to.clone())),
        Target::Branch {
            name,
            found,
            fast_forward_to,
        } => (name, found, fast_forward_to.is_some()),
    };
    let branch = BranchAt {
        store: store.clone(),
        branch: name.clone(),
    };
    if let Found::LocalGivenUpstream { upstream, .. } | Found::OnRemote { upstream, .. } = found {
        takes_in_from(draft, &branch, upstream);
    }
    match found {
        Found::Local { .. } | Found::LocalGivenUpstream { .. } if goes_forward => {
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
