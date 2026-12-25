//! Dependents carried along a rewrite of their target's branches: each one
//! replayed from its target's old tip onto its new one, parents first, all
//! composed before any of their branches moves.

use crate::diagnosis::{ChoiceId, Report, State};
use crate::manifest::{Manifest, ProjectName, RepoKey};
use crate::op_state::{Carrying, Keyed, OpVerb, Rebasing, RefMove};
use crate::records::BranchName;
use crate::refusal::RefusalKind;
use crate::take_in::Composed;
use crate::vcs::{
    vcs_for, BackupSource, CommitId, ConflictOp, DerivedContentPolicy, RawRefName,
    ResolvedRevisionId, RestorePointMark, Vcs, VcsError,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};

fn rev(commit: &CommitId) -> ResolvedRevisionId {
    ResolvedRevisionId::from(commit.clone())
}

/// The repos of one workspace a stack is carried in.
pub(crate) struct Repos<'a> {
    pub(crate) root: &'a Path,
    pub(crate) primary: &'a Path,
    pub(crate) project: &'a ProjectName,
    pub(crate) manifest: &'a Manifest,
}

impl Repos<'_> {
    fn dir(&self, repo: &RepoKey) -> PathBuf {
        match repo {
            RepoKey::Project => crate::records::project_repo(self.root, self.project),
            RepoKey::Member(path) => self.root.join(path.as_path()),
        }
    }

    fn vcs(&self, repo: &RepoKey) -> anyhow::Result<Box<dyn Vcs>> {
        let RepoKey::Member(path) = repo else {
            return Ok(crate::vcs::project_vcs());
        };
        if let Some(entry) = self.manifest.get_entry(path) {
            return Ok(vcs_for(entry.vcs_type));
        }
        match crate::manifest::VcsType::opening(&self.dir(repo))? {
            Some(vcs_type) => Ok(vcs_for(vcs_type)),
            None => Err(crate::untokened!(
                Owed,
                "{} is no checkout, so no dependent of it can be carried",
                self.label(repo)
            )),
        }
    }

    fn label(&self, repo: &RepoKey) -> String {
        crate::manifest::RepoOperand::of(repo, self.project).to_string()
    }
}

/// A dependent carried along, with its branch's tip in each repo its target
/// is rewritten in.
#[derive(Debug, Clone)]
pub(crate) struct Carry {
    pub(crate) dependent: BranchName,
    pub(crate) parent: BranchName,
    pub(crate) tips: Vec<(RepoKey, CommitId)>,
    pub(crate) holds_own: bool,
}

/// Why a dependent cannot be carried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Why {
    /// Its branch in these repos lacks its target's tip there.
    LacksTip(Vec<String>),
    /// Its branch is checked out in these checkouts.
    CheckedOut(Vec<PathBuf>),
    /// Its branch here is only on these remotes.
    OnAnotherMachine(Vec<String>),
}

#[derive(Debug, Clone)]
pub(crate) struct Uncarried {
    pub(crate) dependent: BranchName,
    pub(crate) parent: BranchName,
    pub(crate) why: Why,
    /// It holds commits beyond its parent's tip before the rewrite.
    pub(crate) holds_own: bool,
}

/// A dependent known here only on remotes whose copies its target's tip
/// already holds, in every repo the rewrite moves: nothing to carry.
#[derive(Debug, Clone)]
pub(crate) struct Landed {
    pub(crate) dependent: BranchName,
    pub(crate) parent: BranchName,
    pub(crate) remotes: Vec<String>,
}

impl Landed {
    pub(crate) fn line(&self) -> String {
        format!(
            "'{}' has landed into '{}': nothing to carry; its branch still exists on {}",
            self.dependent,
            self.parent,
            self.remotes.join(", ")
        )
    }
}

/// A dependent left where it stands, in the workspace that has it checked
/// out: that workspace records what it took in, so its next `rwv sync`
/// carries exactly its own commits, `own` of them, onto the new tip.
#[derive(Debug, Clone)]
pub(crate) struct Left {
    pub(crate) dependent: BranchName,
    pub(crate) parent: BranchName,
    pub(crate) workspace: PathBuf,
    pub(crate) own: usize,
}

impl Left {
    pub(crate) fn line(&self) -> String {
        let at = crate::workspace::quoted(&self.workspace);
        match self.own {
            0 => format!(
                "'{}' is left where it stands, at {at}: it holds nothing of its own; `rwv sync \
                 --recurse` here, or `rwv sync` there, moves it onto the new tip of '{}'",
                self.dependent, self.parent
            ),
            own => format!(
                "'{}' is left where it stands, at {at}: it holds {own} commit(s) of its own, which \
                 its next sync carries onto the new tip of '{}' (`rwv sync --recurse` here, or `rwv \
                 sync` there)",
                self.dependent, self.parent
            ),
        }
    }

    /// [`Left::line`] for a landing that retires the workspace it runs in,
    /// and the parent branch with it.
    pub(crate) fn line_under_retire(&self) -> String {
        let at = crate::workspace::quoted(&self.workspace);
        match self.own {
            0 => format!(
                "'{}' is left where it stands, at {at}: it holds nothing of its own; its next `rwv \
                 sync` there moves it onto where '{}' landed",
                self.dependent, self.parent
            ),
            own => format!(
                "'{}' is left where it stands, at {at}: it holds {own} commit(s) of its own, which \
                 its next `rwv sync` there carries onto where '{}' landed",
                self.dependent, self.parent
            ),
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Stack {
    pub(crate) carried: Vec<Carry>,
    pub(crate) uncarried: Vec<Uncarried>,
    pub(crate) landed: Vec<Landed>,
    pub(crate) left: Vec<Left>,
    /// Those not carried since a commit of theirs is in conflict, each said
    /// with the way to settle it.
    pub(crate) unsettled: Vec<String>,
}

/// The dependents a rewrite of `w`'s branches would carry, parents first, and
/// those it could not; `moved` names each repo `w`'s branch is rewritten in,
/// with its tip there before. A dependent's own dependents are walked only
/// where it is carried. A record whose branch exists nowhere is no
/// dependent, and neither is one known only on a remote `w` is not
/// published on; one known only on remotes whose copies `w`'s old tips hold
/// is landed. A dependent's branch at the tip a carry in `carried` composed
/// and moved it to is read at the tip it was carried from, so a rerun judges
/// the stack as the carry first did.
pub(crate) fn walk(
    views: &crate::views::Views,
    repos: &Repos<'_>,
    w: &BranchName,
    moved: &[(RepoKey, CommitId)],
    carried: &[Composed],
) -> anyhow::Result<Stack> {
    let before_carry =
        |repo: &RepoKey, dependent: &BranchName, now: &CommitId| -> anyhow::Result<CommitId> {
            let dir = repos.dir(repo);
            let vcs = repos.vcs(repo)?;
            for c in carried
                .iter()
                .filter(|c| &c.carrying.repo == repo && c.carrying.branch == dependent.as_str())
            {
                if &c.tip == now
                    || views
                        .store_handle(vcs.as_ref(), &dir)?
                        .history()
                        .is_ancestor(&c.tip, now)?
                {
                    return Ok(c.carrying.from.clone());
                }
            }
            Ok(now.clone())
        };
    let mut stack = Stack::default();
    if moved.is_empty() {
        return Ok(stack);
    }
    let project_dir = repos.dir(&RepoKey::Project);
    let project_vcs = repos.vcs(&RepoKey::Project)?;
    let view = crate::records::Store::open(project_vcs.as_ref(), views, &project_dir)?.view()?;
    let mut seen: BTreeSet<String> = BTreeSet::from([w.as_str().to_owned()]);
    let mut queue: VecDeque<(BranchName, Vec<(RepoKey, CommitId)>)> =
        VecDeque::from([(w.clone(), moved.to_vec())]);
    while let Some((parent, parent_moved)) = queue.pop_front() {
        for dependent in view.dependents(&parent) {
            if !seen.insert(dependent.as_str().to_owned()) {
                continue;
            }
            let name = RawRefName::new(dependent.as_str());
            let held = views
                .store(project_vcs.as_ref(), &project_dir)
                .map(|view| view.resolved_tip(&name))?;
            if held.is_none() {
                let copies = views
                    .store(project_vcs.as_ref(), &project_dir)
                    .map(|view| view.copies_of(&name))?;
                let parents = views
                    .store(project_vcs.as_ref(), &project_dir)
                    .map(|view| view.copies_of(&RawRefName::new(parent.as_str())))?;
                let shared: Vec<String> = copies
                    .iter()
                    .filter(|copy| parents.iter().any(|p| p.remote == copy.remote))
                    .map(|copy| copy.remote.name().to_owned())
                    .collect();
                if shared.is_empty() {
                    continue;
                }
                if holds_remote_copies(views, repos, &parent, &parent_moved, &name, &shared)? {
                    stack.landed.push(Landed {
                        dependent,
                        parent: parent.clone(),
                        remotes: shared,
                    });
                } else {
                    stack.uncarried.push(Uncarried {
                        dependent,
                        parent: parent.clone(),
                        why: Why::OnAnotherMachine(shared),
                        holds_own: true,
                    });
                }
                continue;
            }
            let mut lacking = Vec::new();
            let mut checked_out = Vec::new();
            let mut tips = Vec::new();
            let mut beyond_parent = false;
            for (repo, old) in &parent_moved {
                let dir = repos.dir(repo);
                let vcs = repos.vcs(repo)?;
                let Some(now) = views
                    .store(vcs.as_ref(), &dir)
                    .map(|view| view.resolved_tip(&name))?
                else {
                    continue;
                };
                let tip = before_carry(repo, &dependent, now.id())?;
                checked_out.extend(
                    views
                        .store(vcs.as_ref(), &dir)
                        .map(|view| view.holders(&name))?,
                );
                if !views
                    .store_handle(vcs.as_ref(), &dir)?
                    .history()
                    .is_ancestor(old, &tip)?
                {
                    lacking.push(repos.label(repo));
                }
                beyond_parent |= !views
                    .store_handle(vcs.as_ref(), &dir)?
                    .history()
                    .is_ancestor(&tip, old)?;
                tips.push((repo.clone(), tip));
            }
            let project_moved = parent_moved.iter().any(|(r, _)| r == &RepoKey::Project);
            if !tips.is_empty() && !project_moved {
                if let Some(tip) = held.as_ref() {
                    checked_out.extend(
                        views
                            .store(project_vcs.as_ref(), &project_dir)
                            .map(|view| view.holders(&name))?,
                    );
                    let tip = before_carry(&RepoKey::Project, &dependent, tip.id())?;
                    let parent_tip = views
                        .store(project_vcs.as_ref(), &project_dir)
                        .map(|view| view.resolved_tip(&RawRefName::new(parent.as_str())))?;
                    beyond_parent |= match parent_tip {
                        Some(parent_tip) => !views
                            .store_handle(project_vcs.as_ref(), &project_dir)?
                            .history()
                            .is_ancestor(&tip, parent_tip.id())?,
                        None => true,
                    };
                    tips.push((RepoKey::Project, tip));
                }
            }
            if !checked_out.is_empty() {
                if let Some((workspace, own)) =
                    left_in_workspace(views, repos, &dependent, &tips, &checked_out)?
                {
                    stack.left.push(Left {
                        dependent,
                        parent: parent.clone(),
                        workspace,
                        own,
                    });
                    continue;
                }
            }
            let why = if !checked_out.is_empty() {
                Some(match lacking.is_empty() {
                    true => Why::CheckedOut(checked_out),
                    false => Why::LacksTip(lacking),
                })
            } else if !lacking.is_empty() && beyond_parent {
                Some(Why::LacksTip(lacking))
            } else {
                None
            };
            if why.is_none() {
                if let Some(said) = unsettled(views, repos, &parent, &parent_moved, &tips)? {
                    stack.unsettled.push(format!(
                        "'{dependent}' is not carried along: {said}; then {}",
                        carry_it_yourself(repos, &dependent)
                    ));
                    continue;
                }
            }
            match why {
                Some(why) => stack.uncarried.push(Uncarried {
                    dependent,
                    parent: parent.clone(),
                    why,
                    holds_own: beyond_parent,
                }),
                None => {
                    stack.carried.push(Carry {
                        dependent: dependent.clone(),
                        parent: parent.clone(),
                        tips: tips.clone(),
                        holds_own: beyond_parent,
                    });
                    queue.push_back((dependent, tips));
                }
            }
        }
    }
    Ok(stack)
}

/// The first commit a dependent holds at `tips` beyond its parent's that is in
/// conflict, said with its repo.
fn unsettled(
    views: &crate::views::Views,
    repos: &Repos<'_>,
    parent: &BranchName,
    parent_moved: &[(RepoKey, CommitId)],
    tips: &[(RepoKey, CommitId)],
) -> anyhow::Result<Option<String>> {
    for (repo, tip) in tips {
        let (dir, vcs) = (repos.dir(repo), repos.vcs(repo)?);
        let old = parent_moved.iter().find(|(moved, _)| moved == repo);
        let old = match old {
            Some((_, old)) => Some(old.clone()),
            None => views
                .store(vcs.as_ref(), &dir)?
                .resolved_tip(&RawRefName::new(parent.as_str()))
                .map(|tip| tip.id().clone()),
        };
        let Some(old) = old else { continue };
        let store = views.store_handle(vcs.as_ref(), &dir)?;
        let own = store
            .history()
            .commits(&crate::vcs::Range::beyond(tip, &old))?;
        let own = own.into_iter().rev().filter(|c| c.parents.len() <= 1);
        let own: Vec<CommitId> = own.map(|c| c.id).collect();
        if let Some(said) = store.unsettled(&own, None)? {
            return Ok(Some(format!("in {}, {said}", repos.label(repo))));
        }
    }
    Ok(None)
}

fn carry_it_yourself(repos: &Repos<'_>, dependent: &BranchName) -> String {
    let dependent = dependent.as_str();
    let name = dependent
        .strip_prefix(&format!("{}--", repos.project))
        .unwrap_or(dependent);
    format!(
        "open it in a workweave and run `rwv sync` there:\n  rwv workweave create {name} --branch \
         {dependent}"
    )
}

/// Where a dependent checked out in another workspace is left rather than
/// refused, with the number of commits it holds beyond what that workspace
/// recorded taking in: every checkout of it is in the one workspace whose
/// project checkout has it, no operation stands there, and that workspace
/// records what it took in for every repo `tips` names, each tip at, behind
/// or beyond that commit. `None` where any of that does not hold, so the
/// dependent is refused.
fn left_in_workspace(
    views: &crate::views::Views,
    repos: &Repos<'_>,
    dependent: &BranchName,
    tips: &[(RepoKey, CommitId)],
    checked_out: &[PathBuf],
) -> anyhow::Result<Option<(PathBuf, usize)>> {
    use crate::path_spelling::CanonicalPath;
    let project_dir = repos.dir(&RepoKey::Project);
    let project_vcs = repos.vcs(&RepoKey::Project)?;
    let holders = views
        .store(project_vcs.as_ref(), &project_dir)
        .map(|view| view.holders(&RawRefName::new(dependent.as_str())))?;
    let [held_at] = holders.as_slice() else {
        return Ok(None);
    };
    let Some(workspace) =
        crate::workspace::workspace_of_checkout([repos.primary], repos.project, held_at)
    else {
        return Ok(None);
    };
    let inside = CanonicalPath::of(&workspace);
    if !checked_out
        .iter()
        .all(|c| c == held_at || inside.contains(&CanonicalPath::of(c)))
    {
        return Ok(None);
    }
    if crate::op_state::read_owner(&workspace)?.is_some()
        || crate::op_state::read_lease(&workspace)?.is_some()
    {
        return Ok(None);
    }
    let took_in =
        crate::alignment::took_in(project_vcs.as_ref(), views, held_at, dependent.as_str())?;
    let mut own = 0;
    for (repo, tip) in tips {
        let Some(took) = took_in.get(&crate::alignment::took_in_key(repo, repos.project)) else {
            return Ok(None);
        };
        let vcs = repos.vcs(repo)?;
        let store = views.store_handle(vcs.as_ref(), &repos.dir(repo))?;
        let history = store.history();
        if history.is_ancestor(tip, took)? {
            continue;
        }
        if !history.is_ancestor(took, tip)? {
            return Ok(None);
        }
        own += history
            .commits(&crate::vcs::Range::beyond(tip, took))?
            .len();
    }
    Ok(leaves_with(own).then_some((workspace, own)))
}

/// Whether a dependent checked out in another workspace that holds `own`
/// commits beyond what it took in is left where it stands: its next sync
/// carries exactly those, so any count is.
fn leaves_with(_own: usize) -> bool {
    true
}

/// The repos a rewrite of the branch moves, as the op running in `workspace`
/// judges one more of them, `this`: each repo it already rebased, at the tip
/// it rebased from, and `this` at its tip now. A dependent is judged against
/// the branch as it stood before the op, never against a repo the op already
/// rewrote.
pub(crate) fn moved_with_journaled(
    workspace: &Path,
    this: (RepoKey, CommitId),
) -> anyhow::Result<Vec<(RepoKey, CommitId)>> {
    let mut moved: Vec<(RepoKey, CommitId)> = crate::op_state::read_owner(workspace)?
        .and_then(|owner| owner.take_in)
        .map(|take_in| {
            take_in
                .rebases()
                .filter(|r| r.repo != this.0)
                .map(|r| (r.repo.clone(), r.from.clone()))
                .collect()
        })
        .unwrap_or_default();
    moved.push(this);
    Ok(moved)
}

/// Whether `parent`'s tips before the rewrite hold every copy of `dependent`
/// on `remotes`, in each repo `parent_moved` names and in the project repo.
fn holds_remote_copies(
    views: &crate::views::Views,
    repos: &Repos<'_>,
    parent: &BranchName,
    parent_moved: &[(RepoKey, CommitId)],
    dependent: &RawRefName,
    remotes: &[String],
) -> anyhow::Result<bool> {
    let mut tips = parent_moved.to_vec();
    if !tips.iter().any(|(repo, _)| repo == &RepoKey::Project) {
        let dir = repos.dir(&RepoKey::Project);
        let vcs = repos.vcs(&RepoKey::Project)?;
        match views
            .store(vcs.as_ref(), &dir)
            .map(|view| view.resolved_tip(&RawRefName::new(parent.as_str())))?
        {
            Some(tip) => tips.push((RepoKey::Project, tip.id().clone())),
            None => return Ok(false),
        }
    }
    for (repo, old) in &tips {
        let dir = repos.dir(repo);
        let vcs = repos.vcs(repo)?;
        for copy in views
            .store(vcs.as_ref(), &dir)
            .map(|view| view.copies_of(dependent))?
        {
            if remotes.iter().any(|r| r == copy.remote.name())
                && !views
                    .store_handle(vcs.as_ref(), &dir)?
                    .history()
                    .is_ancestor(copy.tip.id(), old)?
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// The root of the workweave a checkout belongs to.
fn workweave_root_of(checkout: &Path, project: &ProjectName) -> Option<PathBuf> {
    let prefix = format!("{project}--");
    checkout
        .ancestors()
        .find(|dir| {
            dir.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&prefix))
        })
        .map(Path::to_path_buf)
}

/// The workweave a checkout belongs to, by its root's name.
fn workweave_of(checkout: &Path, project: &ProjectName) -> Option<String> {
    let prefix = format!("{project}--");
    checkout.ancestors().find_map(|dir| {
        dir.file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix(&prefix))
            .map(str::to_owned)
    })
}

/// One `target` dependents state per dependent `stack` cannot carry, each
/// with its own choices; `t` is the target the rebind names. `held` is
/// `None` where no operation of this workspace stands, and else the branches
/// it holds the landing claim on: a landing into one of those cannot run, and
/// nothing that moves or deletes one can either, so a dependent held leaves
/// only the abort that puts the operation back; the abort is offered only
/// where an operation stands. Merging `t` in instead, which rewrites
/// nothing, is offered where `merge_offered`: a sync taking in a branch other
/// than its record's target, whose setting a merge would not contradict.
#[allow(clippy::too_many_arguments)]
pub(crate) fn judge(
    views: &crate::views::Views,
    stack: &Stack,
    repos: &Repos<'_>,
    t: &str,
    merge_offered: bool,
    verb: &'static str,
    held: Option<&[&str]>,
    report: &mut Report,
) -> anyhow::Result<()> {
    let project_dir = repos.dir(&RepoKey::Project);
    let vcs = repos.vcs(&RepoKey::Project)?;
    let label = repos.label(&RepoKey::Project);
    for uncarried in &stack.uncarried {
        let dependent = uncarried.dependent.as_str();
        let state = match &uncarried.why {
            Why::LacksTip(_) => State::TargetDependentLacksTip,
            Why::CheckedOut(_) => State::TargetDependentCheckedOut,
            Why::OnAnotherMachine(_) => State::TargetDependentOnAnotherMachine,
        };
        let judging = state
            .of(&label)
            .project_repo()
            .subject(format!("{dependent} lands into {}", uncarried.parent));
        let mut judging = match &uncarried.why {
            Why::OnAnotherMachine(_) => judging.bind("<dep>", dependent).bind("<W>", dependent),
            _ => judging.dependent(
                vcs.as_ref(),
                views,
                &project_dir,
                dependent,
                Some(uncarried.parent.as_str()),
            ),
        }
        .bind("<T>", t)
        .bind("<project>", repos.project)
        .bind(
            "<ww>",
            dependent
                .strip_prefix(&format!("{}--", repos.project))
                .unwrap_or(dependent),
        )
        .checkout(&project_dir)
        .by_verb(verb);
        use ChoiceId as Choice;
        if !merge_offered {
            judging = judging.without(&[Choice::MergeTargetIn]);
        }
        match held {
            None => judging = judging.without(&[Choice::LostRace]),
            Some(claimed) => {
                if claimed.contains(&dependent) {
                    judging = judging.without(&[Choice::C35, Choice::C16, Choice::C36]);
                } else if claimed.contains(&uncarried.parent.as_str()) {
                    judging = judging.without(&[Choice::C35]);
                }
            }
        }
        let parent = &uncarried.parent;
        judging = judging.listing([match uncarried.holds_own {
            true => format!(
                "rebasing '{parent}' replays its commits as new ones; '{dependent}' holds work of \
                 its own built on the old ones, which '{parent}' would no longer hold"
            ),
            false => format!(
                "rebasing '{parent}' replays its commits as new ones; '{dependent}' holds nothing \
                 of its own, and stands on the old ones, which '{parent}' would no longer hold"
            ),
        }]);
        judging = match &uncarried.why {
            Why::LacksTip(lacking) => judging.listing(lacking.iter().map(|repo| {
                format!(
                    "'{dependent}' lacks the tip of '{}' in {repo}",
                    uncarried.parent
                )
            })),
            Why::CheckedOut(at) => {
                if let Some(ww) = at.iter().find_map(|p| workweave_of(p, repos.project)) {
                    judging = judging.bind("<ww>", ww);
                }
                if let Some(root) = at.iter().find_map(|p| workweave_root_of(p, repos.project)) {
                    judging = judging.dependents_at(&root);
                }
                judging.listing(at.iter().map(|p| format!("checked out at {}", p.display())))
            }
            Why::OnAnotherMachine(remotes) => judging.listing(
                remotes
                    .iter()
                    .map(|remote| format!("'{dependent}' is only on {remote}")),
            ),
        };
        report.add(judging.judge(vcs.as_ref()));
    }
    judge_protection(views, stack, repos, t, verb, report)
}

/// One `declared` protection state per member branch a carry would rewrite
/// that a live weave branch declares.
fn judge_protection(
    views: &crate::views::Views,
    stack: &Stack,
    repos: &Repos<'_>,
    t: &str,
    verb: &'static str,
    report: &mut Report,
) -> anyhow::Result<()> {
    let members: Vec<_> = stack
        .carried
        .iter()
        .flat_map(|carry| {
            carry.tips.iter().filter_map(move |(repo, _)| match repo {
                RepoKey::Member(path) => Some((path, &carry.dependent)),
                RepoKey::Project => None,
            })
        })
        .collect();
    if members.is_empty() {
        return Ok(());
    }
    let accounting = crate::alignment::Accounting::scan_sharing(
        views,
        repos.primary,
        repos.root,
        repos.project,
    )?;
    for (path, dependent) in members {
        let declarers = accounting.declarers(path, dependent.as_str());
        if declarers.is_empty() {
            continue;
        }
        report.add(
            State::ProtectedDeclared
                .of(path)
                .member()
                .subject(dependent.as_str())
                .listing(declarers)
                .bind("<m>", path)
                .dependent(
                    repos.vcs(&RepoKey::Project)?.as_ref(),
                    views,
                    &repos.dir(&RepoKey::Project),
                    dependent.as_str(),
                    Some(t),
                )
                .bind(
                    "<ww>",
                    dependent
                        .as_str()
                        .strip_prefix(&format!("{}--", repos.project))
                        .unwrap_or(dependent.as_str()),
                )
                .only(&[ChoiceId::C35])
                .by_verb(verb)
                .judge(repos.vcs(&RepoKey::Project)?.as_ref()),
        );
    }
    Ok(())
}

/// Refuse where a carry would write over something a checkout holds that no
/// commit records: a path a carried dependent's tip adds, or a directory
/// above one, standing untracked, ignored or not, where HEAD tracks nothing.
fn refuse_in_the_way(
    views: &crate::views::Views,
    stack: &Stack,
    repos: &Repos<'_>,
    verb: OpVerb,
) -> anyhow::Result<()> {
    let mut in_the_way = Vec::new();
    for carry in &stack.carried {
        for (repo, tip) in &carry.tips {
            let dir = repos.dir(repo);
            let vcs = repos.vcs(repo)?;
            let head = views.head(vcs.as_ref(), &dir)?;
            let tracked = views.tracked(vcs.as_ref(), &dir)?;
            for changed in views
                .store_handle(vcs.as_ref(), &dir)?
                .history()
                .changed_paths(head.id(), tip)?
            {
                let changed = Path::new(&changed);
                let standing = changed
                    .ancestors()
                    .filter(|p| !p.as_os_str().is_empty())
                    .find(|p| match std::fs::symlink_metadata(dir.join(p)) {
                        Ok(meta) => *p == changed || !meta.is_dir(),
                        Err(_) => false,
                    });
                if let Some(path) = standing {
                    if !tracked.holds(&path.to_string_lossy()) {
                        in_the_way.push(format!(
                            "{}: {} ('{}' tracks it)",
                            repos.label(repo),
                            path.display(),
                            carry.dependent
                        ));
                    }
                }
            }
        }
    }
    if in_the_way.is_empty() {
        return Ok(());
    }
    crate::refuse!(
        RefusalKind::UntrackedCollision,
        "carrying a dependent along would write over what these checkouts hold untracked, \
         ignored files included:\n  {}\nmove them aside, then run `{}`",
        in_the_way.join("\n  "),
        crate::op_state::resume_command(verb)
    );
}

/// What carrying one dependent's branch in one repo did.
#[derive(Debug, Clone)]
pub(crate) struct Carried {
    pub(crate) repo: RepoKey,
    pub(crate) label: String,
    pub(crate) branch: String,
    pub(crate) was: CommitId,
    pub(crate) now: CommitId,
    pub(crate) backup: String,
    /// The restore point stays once the operation ends, as its journal entry says.
    pub(crate) outlives_op: bool,
    pub(crate) remapped: Vec<crate::remap::Remapped>,
}

/// The line saying `branch` was carried from `was` to `now`, and where the
/// tip it left is kept, and for how long.
pub(crate) fn carried_line(
    branch: &str,
    was: &CommitId,
    now: &CommitId,
    backup: &str,
    outlives_op: bool,
) -> String {
    let kept = match outlives_op {
        true => "",
        false => " while the operation runs",
    };
    format!(
        "carried '{branch}' along: {} -> {}, the tip it left kept in the rebased restore point \
         {backup}{kept}",
        was.short(),
        now.short()
    )
}

/// What a carry moved, and the dependents it found landed already.
#[derive(Debug, Default)]
pub(crate) struct Carries {
    pub(crate) carried: Vec<Carried>,
    pub(crate) landed: Vec<Landed>,
    /// A line for each dependent left where it was because its replayed
    /// `rwv.toml` differs from the merge of the values.
    pub(crate) held: Vec<String>,
    pub(crate) left: Vec<Left>,
}

/// The op a carry runs under.
pub(crate) struct Carrier<'a> {
    pub(crate) repos: Repos<'a>,
    pub(crate) op: &'a crate::op_state::OpId,
    pub(crate) workspace: &'a Path,
    pub(crate) verb: OpVerb,
    pub(crate) w: &'a BranchName,
    pub(crate) t: &'a str,
}

/// What `from` is replayed above onto `tip`: `tip` itself, so the commits
/// replayed are those `from` holds that no common ancestor of the two holds,
/// however many merge bases they have; none where the two share no history.
fn replay_base(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    tip: &CommitId,
    from: &CommitId,
) -> anyhow::Result<Option<CommitId>> {
    Ok((!views
        .store_handle(vcs, dir)?
        .history()
        .merge_bases(tip, from)?
        .is_empty())
    .then(|| tip.clone()))
}

fn policy(repo: &RepoKey) -> DerivedContentPolicy {
    match repo {
        RepoKey::Project => DerivedContentPolicy::rewritten_after(),
        RepoKey::Member(_) => DerivedContentPolicy::keep_target_side(),
    }
}

fn take_in(workspace: &Path) -> anyhow::Result<crate::op_state::TakeInRecord> {
    Ok(crate::op_state::read_owner(workspace)?
        .and_then(|owner| owner.take_in)
        .unwrap_or_default())
}

impl Carrier<'_> {
    fn stopped(
        &self,
        repo: &RepoKey,
        dependent: &str,
        dir: &Path,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
    ) -> anyhow::Error {
        let resume = crate::op_state::resume_command(self.verb);
        let entries: String = match repo {
            RepoKey::Project => {
                crate::manifest_conflict::enter_stop(vcs, views, dir, self.workspace, &resume)
                    .into_iter()
                    .map(|line| format!("{line}\n"))
                    .collect()
            }
            RepoKey::Member(_) => String::new(),
        };
        let then = match entries.contains(&format!("{resume} --keep")) {
            true => "or ".to_owned(),
            false => format!("then run `{resume}`, or "),
        };
        crate::refusal::refusal(
            RefusalKind::OpParked,
            format!(
                "rwv {verb}: carrying '{dependent}' along in {repo} stopped on a conflict at {}.\n\
                 {}{entries}{then}`rwv abort` to put everything back as it was; no dependent's \
                 branch moves until every one is carried",
                dir.display(),
                crate::manifest_conflict::resolution_hint(
                    vcs,
                    dir,
                    ConflictOp::Rebase,
                    &views
                        .checkout(vcs, dir)
                        .map(|view| view.unresolved_paths())
                        .unwrap_or_default(),
                    &[entries.clone()]
                        .into_iter()
                        .filter(|e| !e.is_empty())
                        .collect::<Vec<_>>()
                ),
                verb = self.verb,
                repo = self.repos.label(repo),
            ),
        )
    }

    fn failed(
        &self,
        repo: &RepoKey,
        dependent: &str,
        dir: &Path,
        error: &VcsError,
    ) -> anyhow::Error {
        crate::refusal::refusal(
            RefusalKind::OpParked,
            format!(
                "rwv {verb}: carrying '{dependent}' along in {repo} failed at {}: {error:#}\n\
                 Nothing moved; fix the cause, then run `{}`, or `rwv abort` to put everything \
                 back as it was",
                dir.display(),
                crate::op_state::resume_command(self.verb),
                verb = self.verb,
                repo = self.repos.label(repo),
            ),
        )
    }

    /// Finish a carry a stop left in a checkout: drive its replay on, or
    /// take the tip the operator's own continue left, and put the checkout
    /// back on `w`'s branch. A checkout is replayed in by one carry at a
    /// time, the last of its repo journaled. Run before anything reads the
    /// checkouts.
    pub(crate) fn finish_stopped(&self, views: &crate::views::Views) -> anyhow::Result<()> {
        let Some(owner) = crate::op_state::read_owner(self.workspace)? else {
            return Ok(());
        };
        let carries = owner.keyed_carries();
        let mut repos: Vec<&RepoKey> = Vec::new();
        for carry in carries.iter().filter(|c| c.intent.reuses.is_none()) {
            if !repos.contains(&&carry.intent.repo) {
                repos.push(&carry.intent.repo);
            }
        }
        for repo in repos {
            let Some(Keyed {
                intent: carrying,
                key,
            }) = carries
                .iter()
                .rfind(|c| &c.intent.repo == repo && c.intent.reuses.is_none())
            else {
                continue;
            };
            let dir = self.repos.dir(repo);
            let vcs = self.repos.vcs(repo)?;
            if crate::take_in::stopped_under(&*views.checkout(vcs.as_ref(), &dir)?, key) {
                self.replay(views, carrying, key.clone())?;
            }
            if views.on(vcs.as_ref(), &dir)?.attached().is_some() {
                continue;
            }
            let head = views.head(vcs.as_ref(), &dir)?.id().clone();
            if views
                .store_handle(vcs.as_ref(), &dir)?
                .history()
                .is_ancestor(&carrying.onto, &head)?
            {
                self.composed(views, carrying, key, head, &owner.keyed_rebases())?;
            }
            self.back_on(views, carrying, key)?;
        }
        Ok(())
    }

    /// Replay `carrying`'s commits in its checkout, detached at their tip, as
    /// the step keyed `step`, or drive on the replay that step stopped.
    fn replay(
        &self,
        views: &crate::views::Views,
        carrying: &Carrying,
        step: crate::vcs::RecordKey,
    ) -> anyhow::Result<()> {
        let dir = self.repos.dir(&carrying.repo);
        let vcs = self.repos.vcs(&carrying.repo)?;
        let taken = crate::take_in::integrate(
            vcs.as_ref(),
            views,
            &dir,
            crate::vcs::Integration::Replay {
                onto: carrying.onto.clone(),
                from: carrying.base.clone(),
                derived: policy(&carrying.repo),
                key: step,
            },
        )
        .map_err(|e| self.failed(&carrying.repo, &carrying.branch, &dir, &e))?;
        match taken {
            crate::take_in::Taken::Done(_) | crate::take_in::Taken::Composed(_) => Ok(()),
            crate::take_in::Taken::Stopped { .. } => {
                Err(self.stopped(&carrying.repo, &carrying.branch, &dir, vcs.as_ref(), views))
            }
        }
    }

    fn back_on(
        &self,
        views: &crate::views::Views,
        carrying: &Carrying,
        key: &crate::vcs::RecordKey,
    ) -> anyhow::Result<()> {
        let dir = self.repos.dir(&carrying.repo);
        let vcs = self.repos.vcs(&carrying.repo)?;
        let branch = carrying.checkout_on.clone();
        if views
            .on(vcs.as_ref(), &dir)?
            .attached()
            .is_some_and(|on| on.as_str() == branch)
        {
            return Ok(());
        }
        let raw = RawRefName::new(branch);
        let tip = views
            .store(vcs.as_ref(), &dir)?
            .resolved_tip(&raw)
            .ok_or_else(|| {
                crate::untokened!(
                    InternalInvariant,
                    "{}: '{raw}' is gone, so the checkout cannot go back on it",
                    dir.display()
                )
            })?;
        let departure = crate::alignment::Departure::of_move_off_recorded(
            vcs.as_ref(),
            views,
            &dir,
            &tip,
            key,
        )?;
        views.switch_to(vcs.as_ref(), &dir, &raw, &tip, departure)?;
        Ok(())
    }

    /// Stand the checkout at `dir` detached on `at`.
    fn detach(
        views: &crate::views::Views,
        vcs: &dyn Vcs,
        dir: &Path,
        at: &CommitId,
        key: &crate::vcs::RecordKey,
    ) -> anyhow::Result<()> {
        let departure =
            crate::alignment::Departure::of_move_off_recorded(vcs, views, dir, &rev(at), key)?;
        views.bring_to(
            vcs,
            dir,
            crate::vcs::BringTo::Detach {
                at: at.clone(),
                departure,
            },
            None,
        )?;
        Ok(())
    }

    /// What carrying `carrying` composed, `head` once the replay's record
    /// describes it: a project carry's re-mapped onto the pins the member
    /// carries made, its record composed with the re-map.
    fn composed(
        &self,
        views: &crate::views::Views,
        carrying: &Carrying,
        key: &crate::vcs::RecordKey,
        head: CommitId,
        rebases: &[Keyed<Rebasing>],
    ) -> anyhow::Result<CommitId> {
        let dir = self.repos.dir(&carrying.repo);
        let vcs = self.repos.vcs(&carrying.repo)?;
        if let Some(done) = crate::take_in::integrated(vcs.as_ref(), views, &dir, key)?
            .filter(|done| done.tip != head && !done.rewrites.written.contains(&head))
        {
            Self::detach(views, vcs.as_ref(), &dir, &done.tip, key)?;
            return Ok(done.tip);
        }
        let replayed = crate::remap::recorded(
            vcs.as_ref(),
            views,
            &dir,
            &self.repos.label(&carrying.repo),
            key,
            &head,
            crate::remap::HeldBy {
                workspace: self.workspace,
            },
            None,
        )?;
        if carrying.repo != RepoKey::Project {
            crate::test_pause::point("carry-journaled");
            return Ok(head);
        }
        let remap = crate::remap::remap_project(
            vcs.as_ref(),
            views,
            &dir,
            &replayed,
            &carrying.onto,
            &self.member_replays(views, rebases)?,
            None,
        )?;
        let Some((rewritten, became)) = remap.rewritten else {
            crate::test_pause::point("carry-journaled");
            return Ok(head);
        };
        views.store_write(vcs.as_ref(), &dir, |store, _| {
            Ok(((), store.compose_rewrites(key, &became, &rewritten)?))
        })?;
        crate::test_pause::point("carry-recorded");
        Self::detach(views, vcs.as_ref(), &dir, &rewritten, key)?;
        crate::test_pause::point("carry-journaled");
        Ok(rewritten)
    }

    fn member_replays(
        &self,
        views: &crate::views::Views,
        rebases: &[Keyed<Rebasing>],
    ) -> anyhow::Result<BTreeMap<crate::manifest::RepoPath, Vec<crate::remap::MemberReplay>>> {
        let carries = match crate::op_state::read_owner(self.workspace)? {
            Some(owner) => crate::take_in::composed_carries(views, &owner, self.repos.root),
            None => Vec::new(),
        };
        crate::remap::member_replays(
            views,
            self.repos.root,
            self.repos.manifest,
            rebases,
            &carries,
            self.workspace,
        )
    }

    /// The pins the project carry `composed` re-mapped, read back from its
    /// record; none for a member's carry.
    fn remapped(
        &self,
        views: &crate::views::Views,
        composed: &Composed,
    ) -> anyhow::Result<Vec<crate::remap::Remapped>> {
        if composed.carrying.repo != RepoKey::Project {
            return Ok(Vec::new());
        }
        let dir = self.repos.dir(&RepoKey::Project);
        let vcs = self.repos.vcs(&RepoKey::Project)?;
        let Some(done) = crate::take_in::integrated(vcs.as_ref(), views, &dir, &composed.record)?
        else {
            return Ok(Vec::new());
        };
        let rebases = crate::op_state::read_owner(self.workspace)?
            .map(|owner| owner.keyed_rebases())
            .unwrap_or_default();
        Ok(crate::remap::remapped(
            vcs.as_ref(),
            views,
            &dir,
            &done.rewrites.map,
            &self.member_replays(views, &rebases)?,
        ))
    }

    fn composed_carries(&self, views: &crate::views::Views) -> anyhow::Result<Vec<Composed>> {
        Ok(match crate::op_state::read_owner(self.workspace)? {
            Some(owner) => crate::take_in::composed_carries(views, &owner, self.repos.root),
            None => Vec::new(),
        })
    }

    /// Journal `carrying` as the carry of its branch, the record of the step
    /// it replaces released first. A member's carry makes the same branch's
    /// project carry, composed over the member tips it pinned, one to compose
    /// again, unless that carry already moved its branch: its record is
    /// released.
    fn journal(
        &self,
        views: &crate::views::Views,
        carrying: Carrying,
    ) -> anyhow::Result<crate::vcs::RecordKey> {
        let Some(owner) = crate::op_state::read_owner(self.workspace)? else {
            return crate::op_state::journal_carrying(self.workspace, carrying);
        };
        let moves: Vec<RefMove> = owner
            .take_in
            .iter()
            .flat_map(|take_in| take_in.ref_moves())
            .cloned()
            .collect();
        let mut releasing: Vec<(RepoKey, crate::vcs::RecordKey)> = owner
            .keyed_carries()
            .into_iter()
            .filter(|c| c.intent.repo == carrying.repo && c.intent.branch == carrying.branch)
            .map(|c| (c.intent.repo, c.key))
            .collect();
        if carrying.repo != RepoKey::Project {
            releasing.extend(
                crate::take_in::composed_carries(views, &owner, self.repos.root)
                    .into_iter()
                    .filter(|c| {
                        c.carrying.repo == RepoKey::Project
                            && c.carrying.branch == carrying.branch
                            && c.carrying.reuses.is_none()
                            && !moves.iter().any(|m| {
                                m.repo == RepoKey::Project
                                    && m.branch == c.carrying.branch
                                    && m.to == c.tip
                            })
                    })
                    .map(|c| (RepoKey::Project, c.step)),
            );
        }
        for (repo, key) in releasing {
            let dir = self.repos.dir(&repo);
            views.release(
                self.repos.vcs(&repo)?.as_ref(),
                &dir,
                &key,
                crate::vcs::RecordRelease::All,
            )?;
        }
        crate::op_state::journal_carrying(self.workspace, carrying)
    }

    /// Carry every dependent of `w` along `w`'s rewrite, as the journaled
    /// rebases record it: claim each as a landing into it would, compose
    /// each in its repo's checkout, parents first, then move every
    /// dependent's branch. A dependent that can no longer be carried refuses
    /// before any of their branches moves. A dependent this op already moved
    /// stays where it moved it. The claims are held until the op ends or is
    /// aborted.
    pub(crate) fn carry(&self, views: &crate::views::Views) -> anyhow::Result<Carries> {
        self.finish_stopped(views)?;
        let record = take_in(self.workspace)?;
        let rebases = crate::op_state::read_owner(self.workspace)?
            .map(|owner| owner.keyed_rebases())
            .unwrap_or_default();
        let mut new_tips: BTreeMap<(String, RepoKey), (CommitId, CommitId)> = BTreeMap::new();
        let mut moved = Vec::new();
        for rebase in record.rebases() {
            let dir = self.repos.dir(&rebase.repo);
            let vcs = self.repos.vcs(&rebase.repo)?;
            let Some(now) = views
                .store(vcs.as_ref(), &dir)
                .map(|view| view.resolved_tip(&RawRefName::new(rebase.branch.clone())))?
            else {
                continue;
            };
            moved.push((rebase.repo.clone(), rebase.from.clone()));
            new_tips.insert(
                (self.w.as_str().to_owned(), rebase.repo.clone()),
                (rebase.from.clone(), now.id().clone()),
            );
        }
        let stack = walk(
            views,
            &self.repos,
            self.w,
            &moved,
            &self.composed_carries(views)?,
        )?;
        let mut report = Report::default();
        let verb = match self.verb {
            OpVerb::Land => "land",
            _ => "sync",
        };
        let claimed: Vec<&str> = record
            .carries()
            .map(|carrying| carrying.branch.as_str())
            .collect();
        judge(
            views,
            &stack,
            &self.repos,
            self.t,
            false,
            verb,
            Some(&claimed),
            &mut report,
        )?;
        report.into_result()?;
        refuse_in_the_way(views, &stack, &self.repos, self.verb)?;
        let project_dir = self.repos.dir(&RepoKey::Project);
        let project_vcs = self.repos.vcs(&RepoKey::Project)?;
        let mut _claims_while_carrying = Vec::with_capacity(stack.carried.len());
        for carry in &stack.carried {
            _claims_while_carrying.push(crate::landing_claim::LandingClaim::take(
                project_vcs.as_ref(),
                views,
                &project_dir,
                self.repos.project,
                carry.dependent.as_str(),
                self.op,
                self.workspace,
            )?);
        }
        let waited_over: Vec<PathBuf> = std::iter::once(RepoKey::Project)
            .chain(
                stack
                    .carried
                    .iter()
                    .flat_map(|carry| carry.tips.iter().map(|(repo, _)| repo.clone())),
            )
            .chain(record.rebases().map(|rebase| rebase.repo.clone()))
            .map(|repo| self.repos.dir(&repo))
            .collect();
        views.waited_over(&waited_over);
        let mut held = stack.unsettled.clone();
        for carry in &stack.carried {
            let mut tips = carry.tips.clone();
            tips.sort_by_key(|(repo, _)| *repo == RepoKey::Project);
            let mut differs = None;
            for (repo, from) in &tips {
                let composed = self.composed_carries(views)?;
                let moved = composed.iter().find_map(|c| {
                    (&c.carrying.repo == repo
                        && c.carrying.branch == carry.dependent.as_str()
                        && record.ref_moves().any(|m| {
                            &m.repo == repo && m.branch == c.carrying.branch && m.to == c.tip
                        }))
                    .then(|| c.tip.clone())
                });
                if let Some(to) = moved {
                    new_tips.insert(
                        (carry.dependent.as_str().to_owned(), repo.clone()),
                        (from.clone(), to),
                    );
                    continue;
                }
                let Some((base, onto)) = new_tips
                    .get(&(carry.parent.as_str().to_owned(), repo.clone()))
                    .map(|(_, new)| new.clone())
                    .map(|new| {
                        let (old, _) = &new_tips[&(carry.parent.as_str().to_owned(), repo.clone())];
                        (old.clone(), new)
                    })
                    .or(self.in_place(views, repo, &carry.parent, from)?)
                else {
                    continue;
                };
                let reused = composed.iter().find(|c| {
                    &c.carrying.repo == repo && c.carrying.branch == carry.dependent.as_str()
                });
                let sibling = composed.iter().find(|c| {
                    &c.carrying.repo == repo
                        && c.carrying.branch != carry.dependent.as_str()
                        && c.carrying.from == *from
                        && c.carrying.base == base
                        && c.carrying.onto == onto
                });
                let tip = match (reused, sibling) {
                    (Some(c), _)
                        if (c.carrying.from == *from || &c.tip == from)
                            && c.carrying.base == base
                            && c.carrying.onto == onto =>
                    {
                        c.tip.clone()
                    }
                    (_, Some(sibling)) => {
                        let crate::vcs::RecordKey::Op { n, .. } = &sibling.record else {
                            unreachable!("a carry's step is keyed by its op")
                        };
                        self.journal(
                            views,
                            Carrying {
                                branch: carry.dependent.as_str().to_owned(),
                                reuses: Some(*n),
                                ..sibling.carrying.clone()
                            },
                        )?;
                        sibling.tip.clone()
                    }
                    _ => {
                        let tip = self.compose(views, repo, carry, from, &base, &onto, &rebases)?;
                        crate::test_pause::point("carry-composed");
                        tip
                    }
                };
                if *repo == RepoKey::Project {
                    differs = self.replayed_tip_differs(views, (&base, from, &onto), &tip)?;
                }
                new_tips.insert(
                    (carry.dependent.as_str().to_owned(), repo.clone()),
                    (from.clone(), tip),
                );
            }
            if let Some(entry) = differs {
                held.push(self.hold(views, carry, &entry)?);
                new_tips.retain(|(dependent, _), _| dependent != carry.dependent.as_str());
            }
        }
        Ok(Carries {
            carried: self.move_carried(views, verb, &stack.carried)?,
            landed: stack.landed,
            held,
            left: stack.left,
        })
    }

    /// The first entry where the carried project tip `tip`, `from` replayed
    /// above `base` onto `onto`, holds an `rwv.toml` that differs from the
    /// merge of the values; `None` where it does not.
    fn replayed_tip_differs(
        &self,
        views: &crate::views::Views,
        (base, from, onto): (&CommitId, &CommitId, &CommitId),
        tip: &CommitId,
    ) -> anyhow::Result<Option<String>> {
        let dir = self.repos.dir(&RepoKey::Project);
        let vcs = self.repos.vcs(&RepoKey::Project)?;
        let sides = if base == onto {
            crate::manifest_conflict::sides_to_check(vcs.as_ref(), views, &dir, from, onto)?
        } else {
            crate::manifest_conflict::sides_at(vcs.as_ref(), views, &dir, Some(base), from, onto)
        };
        let Ok(Some(text)) = views.store_handle(vcs.as_ref(), &dir).and_then(|store| {
            store
                .history()
                .text(tip, crate::manifest::Manifest::FILE_NAME)
        }) else {
            return Ok(None);
        };
        Ok(crate::manifest_conflict::check_tip(&sides, &text)?
            .and_then(|lines| lines.get(1).map(|line| line.trim().to_owned())))
    }

    /// Leave `carry`'s dependent where it is: none of its branches moves.
    /// The line says why and how to carry it by hand.
    fn hold(
        &self,
        views: &crate::views::Views,
        carry: &Carry,
        entry: &str,
    ) -> anyhow::Result<String> {
        for held in self
            .composed_carries(views)?
            .into_iter()
            .filter(|c| c.carrying.branch == carry.dependent.as_str())
        {
            if held.carrying.reuses.is_some() {
                self.journal(
                    views,
                    Carrying {
                        reuses: None,
                        ..held.carrying
                    },
                )?;
                continue;
            }
            let dir = self.repos.dir(&held.carrying.repo);
            views.release(
                self.repos.vcs(&held.carrying.repo)?.as_ref(),
                &dir,
                &held.step,
                crate::vcs::RecordRelease::All,
            )?;
        }
        Ok(format!(
            "{}: '{}' is not carried along: replayed onto '{}', its rwv.toml differs from the \
             merge of the values ({entry}); to carry it yourself, {}",
            self.repos.label(&RepoKey::Project),
            carry.dependent,
            carry.parent,
            carry_it_yourself(&self.repos, &carry.dependent)
        ))
    }

    /// Where a dependent's project branch is replayed when its target's is
    /// not rewritten, so its pins can follow its carried members: its own
    /// commits, those beyond the target's tip where it holds it, else beyond
    /// their merge base, onto the target's tip, whose lock pins what the
    /// members' rewrites made.
    fn in_place(
        &self,
        views: &crate::views::Views,
        repo: &RepoKey,
        parent: &BranchName,
        from: &CommitId,
    ) -> anyhow::Result<Option<(CommitId, CommitId)>> {
        if repo != &RepoKey::Project {
            return Ok(None);
        }
        let dir = self.repos.dir(repo);
        let vcs = self.repos.vcs(repo)?;
        let Some(tip) = views
            .store(vcs.as_ref(), &dir)
            .map(|view| view.resolved_tip(&RawRefName::new(parent.as_str())))?
        else {
            return Ok(None);
        };
        Ok(replay_base(vcs.as_ref(), views, &dir, tip.id(), from)?
            .map(|base| (base, tip.id().clone())))
    }

    #[allow(clippy::too_many_arguments)]
    fn compose(
        &self,
        views: &crate::views::Views,
        repo: &RepoKey,
        carry: &Carry,
        from: &CommitId,
        base: &CommitId,
        onto: &CommitId,
        rebases: &[Keyed<Rebasing>],
    ) -> anyhow::Result<CommitId> {
        let dir = self.repos.dir(repo);
        let vcs = self.repos.vcs(repo)?;
        let Some(on) = views.on(vcs.as_ref(), &dir)?.attached().cloned() else {
            return Err(crate::untokened!(
                EnvironmentPassthrough,
                "{}: is on no branch, so no dependent is carried in it",
                dir.display()
            ));
        };
        let carrying = Carrying {
            repo: repo.clone(),
            branch: carry.dependent.as_str().to_owned(),
            checkout_on: on.to_string(),
            base: base.clone(),
            from: from.clone(),
            onto: onto.clone(),
            reuses: None,
        };
        if *repo == RepoKey::Project {
            self.member_replays(views, rebases)?;
        }
        let step = self.journal(views, carrying.clone())?;
        crate::op_state::journal_attach(self.workspace, &dir, None)?;
        Self::detach(views, vcs.as_ref(), &dir, from, &step)?;
        if let Err(e) = self.replay(views, &carrying, step.clone()) {
            if views.checkout(vcs.as_ref(), &dir)?.stopped.is_none() {
                self.back_on(views, &carrying, &step)?;
            }
            return Err(e);
        }
        let head = views.head(vcs.as_ref(), &dir)?.id().clone();
        let tip = self.composed(views, &carrying, &step, head, rebases)?;
        self.back_on(views, &carrying, &step)?;
        Ok(tip)
    }

    fn moved_before(
        &self,
        views: &crate::views::Views,
        record: &crate::op_state::TakeInRecord,
        composed: &Composed,
    ) -> anyhow::Result<Option<Carried>> {
        let carrying = &composed.carrying;
        if !record
            .ref_moves()
            .any(|m| m.repo == carrying.repo && m.branch == carrying.branch && m.to == composed.tip)
        {
            return Ok(None);
        }
        let Some(owner) = crate::op_state::read_owner(self.workspace)? else {
            return Ok(None);
        };
        let kept = format!("{}/rebased-{}", carrying.branch, carrying.from.short());
        let Some(journaled) = crate::backup::made_by(views, &owner, self.repos.root)
            .into_iter()
            .find(|b| b.repo == carrying.repo && b.name.starts_with(&kept))
        else {
            return Ok(None);
        };
        Ok(Some(Carried {
            repo: carrying.repo.clone(),
            label: self.repos.label(&carrying.repo),
            branch: carrying.branch.clone(),
            was: carrying.from.clone(),
            now: composed.tip.clone(),
            backup: journaled.name.clone(),
            outlives_op: journaled.outlives_op,
            remapped: self.remapped(views, composed)?,
        }))
    }

    /// Each dependent's branch this op's carries already moved and that
    /// stands where they moved it or was built on since, as reported.
    pub(crate) fn already_carried(
        &self,
        views: &crate::views::Views,
    ) -> anyhow::Result<Vec<Carried>> {
        let record = take_in(self.workspace)?;
        let mut carried = Vec::new();
        for composed in self.composed_carries(views)? {
            let dir = self.repos.dir(&composed.carrying.repo);
            let vcs = self.repos.vcs(&composed.carrying.repo)?;
            let branch = RawRefName::new(composed.carrying.branch.clone());
            let Some(now) = views
                .store(vcs.as_ref(), &dir)
                .map(|view| view.resolved_tip(&branch))?
                .map(|n| n.id().clone())
            else {
                continue;
            };
            if now == composed.tip
                || views
                    .store_handle(vcs.as_ref(), &dir)?
                    .history()
                    .is_ancestor(&composed.tip, &now)?
            {
                carried.extend(self.moved_before(views, &record, &composed)?);
            }
        }
        Ok(carried)
    }

    /// Move each dependent's branch to what its carry composed, a `rebased`
    /// restore point kept and the move journaled first; one already there, or built
    /// on since, is left. Where any other moved since the carry read it,
    /// nothing moves.
    fn move_carried(
        &self,
        views: &crate::views::Views,
        verb: &'static str,
        carries: &[Carry],
    ) -> anyhow::Result<Vec<Carried>> {
        crate::test_pause::point("carry-move");
        let record = take_in(self.workspace)?;
        let waited_over: Vec<PathBuf> = std::iter::once(RepoKey::Project)
            .chain(
                carries
                    .iter()
                    .flat_map(|carry| carry.tips.iter().map(|(repo, _)| repo.clone())),
            )
            .chain(record.rebases().map(|rebase| rebase.repo.clone()))
            .chain(record.carries().map(|carrying| carrying.repo.clone()))
            .map(|repo| self.repos.dir(&repo))
            .collect();
        views.waited_over(&waited_over);
        let mut moving = Vec::new();
        let mut carried = Vec::new();
        let mut raced = Vec::new();
        let mut opened = Stack::default();
        let composed = self.composed_carries(views)?;
        for c in &composed {
            let (carrying, to) = (&c.carrying, &c.tip);
            let dir = self.repos.dir(&carrying.repo);
            let vcs = self.repos.vcs(&carrying.repo)?;
            let branch = RawRefName::new(carrying.branch.clone());
            let now = views
                .store(vcs.as_ref(), &dir)
                .map(|view| view.resolved_tip(&branch))?
                .map(|n| n.id().clone());
            match &now {
                Some(now)
                    if now == to
                        || views
                            .store_handle(vcs.as_ref(), &dir)?
                            .history()
                            .is_ancestor(to, now)? =>
                {
                    carried.extend(self.moved_before(views, &record, c)?);
                }
                Some(now) if now == &carrying.from => {
                    let checkouts = views
                        .store(vcs.as_ref(), &dir)
                        .map(|view| view.holders(&branch))?;
                    let carry = carries
                        .iter()
                        .find(|c| c.dependent.as_str() == carrying.branch);
                    match carry {
                        Some(carry) if !checkouts.is_empty() => {
                            if let Some(listed) = opened
                                .uncarried
                                .iter_mut()
                                .find(|u| u.dependent.as_str() == carrying.branch)
                            {
                                if let Why::CheckedOut(at) = &mut listed.why {
                                    at.extend(checkouts);
                                }
                            } else {
                                opened.uncarried.push(Uncarried {
                                    dependent: carry.dependent.clone(),
                                    parent: carry.parent.clone(),
                                    why: Why::CheckedOut(checkouts),
                                    holds_own: carry.holds_own,
                                });
                            }
                        }
                        _ => moving.push(c),
                    }
                }
                _ => raced.push(format!(
                    "'{}' in {} is {}, not at {}, where the carry read it",
                    carrying.branch,
                    self.repos.label(&carrying.repo),
                    now.as_ref()
                        .map_or_else(|| "gone".to_owned(), |now| format!("at {}", now.short())),
                    carrying.from.short()
                )),
            }
        }
        if !opened.uncarried.is_empty() {
            let claimed: Vec<&str> = record.carries().map(|c| c.branch.as_str()).collect();
            let mut report = Report::default();
            judge(
                views,
                &opened,
                &self.repos,
                self.t,
                false,
                verb,
                Some(&claimed),
                &mut report,
            )?;
            report.into_result()?;
        }
        if !raced.is_empty() {
            let mut report = Report::default();
            report.add(
                State::TargetDependentMovedMidOperation
                    .of(self.repos.label(&RepoKey::Project))
                    .project_repo()
                    .subject("a dependent's branch the carry moves moved after the carry read it")
                    .listing(raced)
                    .by_verb(verb)
                    .judge(self.repos.vcs(&RepoKey::Project)?.as_ref()),
            );
            report.into_result()?;
        }
        for c in moving {
            let (carrying, to) = (&c.carrying, &c.tip);
            let dir = self.repos.dir(&carrying.repo);
            let vcs = self.repos.vcs(&carrying.repo)?;
            let branch = RawRefName::new(carrying.branch.clone());
            let kept = views.store_write(vcs.as_ref(), &dir, |store, _| {
                store.keep(
                    &BackupSource::Branch(branch.clone()),
                    rev(&carrying.from).id(),
                    Some(RestorePointMark::Rebased),
                )
            })?;
            let backup = kept.backup().name.as_str().to_owned();
            let store = views.store_handle(vcs.as_ref(), &dir)?;
            let history = store.history();
            let dropped_a_commit = history
                .commits(&crate::vcs::Range::beyond(to, &carrying.onto))?
                .len()
                < history
                    .commits(&crate::vcs::Range::beyond(&carrying.from, &carrying.base))?
                    .len();
            let outlives_op =
                dropped_a_commit || crate::backup::published(vcs.as_ref(), views, &dir, &branch);
            let moved_ref = crate::op_state::move_ref(
                self.workspace,
                vcs.as_ref(),
                views,
                &dir,
                RefMove {
                    repo: carrying.repo.clone(),
                    branch: carrying.branch.clone(),
                    to: to.clone(),
                },
                &carrying.from,
                crate::vcs::MoveWarrant::Kept(kept),
            );
            moved_ref?;
            carried.push(Carried {
                repo: carrying.repo.clone(),
                label: self.repos.label(&carrying.repo),
                branch: carrying.branch.clone(),
                was: carrying.from.clone(),
                now: to.clone(),
                backup,
                outlives_op,
                remapped: self.remapped(views, c)?,
            });
        }
        crate::test_pause::point("carry-moved");
        Ok(carried)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::test_env::command("git")
            .args(["-c", "user.name=T", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn id(dir: &Path, rev: &str) -> CommitId {
        CommitId::parse(&git(dir, &["rev-parse", rev])).unwrap()
    }

    fn history(dir: &Path) {
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "root"]);
        git(dir, &["switch", "-qc", "left"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "left"]);
        git(dir, &["switch", "-qc", "right", "main"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "right"]);
        git(dir, &["switch", "-q", "left"]);
        git(
            dir,
            &["merge", "-q", "--no-ff", "-m", "left takes right", "right"],
        );
        git(dir, &["switch", "-q", "right"]);
        git(dir, &["branch", "-f", "crossed", "right"]);
        git(dir, &["switch", "-q", "crossed"]);
        git(
            dir,
            &["merge", "-q", "--no-ff", "-m", "right takes left", "left~1"],
        );
    }

    #[test]
    fn a_replay_above_the_tip_is_the_same_whichever_of_several_merge_bases_there_are() {
        let dir = crate::tempdir().unwrap();
        history(dir.path());
        let (tip, from) = (id(dir.path(), "left"), id(dir.path(), "crossed"));
        let vcs = crate::vcs::project_vcs();
        let store = crate::views::Views::new()
            .store_handle(vcs.as_ref(), dir.path())
            .unwrap();
        assert_eq!(store.history().merge_bases(&tip, &from).unwrap().len(), 2);

        assert_eq!(
            replay_base(
                vcs.as_ref(),
                &crate::views::Views::new(),
                dir.path(),
                &tip,
                &from
            )
            .unwrap(),
            Some(tip)
        );
    }

    #[test]
    fn no_replay_base_is_chosen_between_histories_sharing_none() {
        let dir = crate::tempdir().unwrap();
        history(dir.path());
        git(dir.path(), &["switch", "-q", "--orphan", "alone"]);
        git(
            dir.path(),
            &["commit", "-q", "--allow-empty", "-m", "alone"],
        );
        let vcs = crate::vcs::project_vcs();

        assert_eq!(
            replay_base(
                vcs.as_ref(),
                &crate::views::Views::new(),
                dir.path(),
                &id(dir.path(), "left"),
                &id(dir.path(), "alone")
            )
            .unwrap(),
            None
        );
    }
}
