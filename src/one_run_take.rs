//! What a weave branch shares with another weave branch by a run that named it
//! for that run alone: what it took in, by `rwv sync --target <b>`, and what it
//! landed, by `rwv land --target <b>`. It is kept apart from what the branch
//! took in from the one its record lands it into, which stays a record of that
//! branch alone.
//!
//! The record is kept with the project clone, in the directory its worktrees
//! share, so it outlives the workspaces of both branches: the landing of the
//! other branch stamps it there, and the holding branch's next sync reads it
//! wherever that branch is checked out. It is machine-local. Every write is a
//! read-modify-write under [`StateFile::OneRunTakesClaim`]; reads take no
//! claim.

use crate::diagnosis::{ChoiceId, Form, Judging, Report};
use crate::manifest::ProjectName;
use crate::refusal::RefusalKind;
use crate::state_file::{StateFile, StatePath};
use crate::vcs::{CommitId, CommitSummary, History, Range, RawRefName, Store, Vcs, VcsError};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(crate) const TAKES_FILE: &str = "rwv-one-run-takes";

pub(crate) const TAKES_CLAIM_FILE: &str = "rwv-one-run-takes.lock";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Takes {
    /// For each branch, each branch it took in, or landed into, for one run.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    held: BTreeMap<String, BTreeMap<String, Take>>,
}

/// A commit of each repo, keyed by the operand naming the repo.
pub(crate) type Tips = BTreeMap<String, CommitId>;

/// The work a branch held as one landing left it: that commit, and every
/// commit a replay made of it since, on whichever branch. A branch holds the
/// work where it reaches one of them; one a replay later undone made is
/// reached by none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Work {
    copies: BTreeSet<CommitId>,
    /// Commits whose history is another branch's: what the work was put on.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    onto: BTreeSet<CommitId>,
}

impl Work {
    fn at(commit: CommitId, onto: BTreeSet<CommitId>) -> Self {
        Self {
            copies: BTreeSet::from([commit]),
            onto,
        }
    }

    fn held_by(&self, history: &dyn History, at: &CommitId) -> Result<bool, VcsError> {
        for copy in &self.copies {
            if reaches(history, at, copy)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The commits of it that `head` reaches and `onto` lacks.
    fn bounding<'a>(
        &'a self,
        history: &dyn History,
        head: &CommitId,
        onto: &CommitId,
    ) -> Result<Vec<&'a CommitId>, VcsError> {
        let mut bounding = Vec::new();
        for copy in &self.copies {
            if bounds(history, copy, head, onto)? {
                bounding.push(copy);
            }
        }
        Ok(bounding)
    }

    /// The commits `head` holds of it that `onto` lacks, but for what it was
    /// put on.
    fn commits(
        &self,
        history: &dyn History,
        head: &CommitId,
        onto: &CommitId,
    ) -> Result<Vec<CommitId>, VcsError> {
        let to: Vec<CommitId> = self
            .bounding(history, head, onto)?
            .into_iter()
            .cloned()
            .collect();
        if to.is_empty() {
            return Ok(to);
        }
        let asked: Vec<CommitId> = self.onto.iter().cloned().collect();
        let held = history.held(&asked)?;
        let mut excluding = vec![onto.clone()];
        excluding.extend(asked.into_iter().filter(|commit| held.contains(commit)));
        let commits = history.commits(&Range {
            to,
            excluding,
            ..Range::default()
        })?;
        Ok(commits.into_iter().map(|commit| commit.id).collect())
    }
}

/// Each repo's work of each landing recorded.
type Works = BTreeMap<String, Vec<Work>>;

/// What one branch holds of another by runs that named it for one run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Take {
    /// Each repo's commit it took in: the other branch's work, up to there.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) tips: Tips,
    /// Each repo's base of `tips`, as the lineage rule read it against the
    /// record's target when they were taken: no work of the other branch's.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    bases: Tips,
    /// Each repo's work it landed: its own still, until the branch it moves
    /// onto holds it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    given: Works,
    /// Each repo's work of those above stated the branch's own: another
    /// branch holding it bounds nothing, nor does a lock of the other
    /// branch's that pins it. It is shared as `given` again once the branch
    /// takes the other in again, and is part of what it lands into it next.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    own: Works,
    /// Each branch the other branch landed into since `tips` were taken, with
    /// the tip of that branch's project repo the landing left.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) landed: BTreeMap<String, CommitId>,
}

impl Take {
    fn is_empty(&self) -> bool {
        !self.shares() && self.own.is_empty()
    }

    /// Whether the two branches share a commit an operator can state of.
    fn shares(&self) -> bool {
        !self.tips.is_empty() || !self.given.is_empty()
    }

    /// The commits of the repo keyed `repo` the two branches share.
    fn shared<'a>(&'a self, repo: &'a str) -> impl Iterator<Item = &'a CommitId> {
        let given = self.works(repo).iter().flat_map(|work| &work.copies);
        self.tips.get(repo).into_iter().chain(given)
    }

    /// What it landed of the repo keyed `repo`.
    fn works(&self, repo: &str) -> &[Work] {
        self.given.get(repo).map(Vec::as_slice).unwrap_or_default()
    }

    /// The work the other branch's commit it took in of the repo keyed `repo`
    /// holds.
    fn taken_work(&self, repo: &str) -> Option<Work> {
        let tip = self.tips.get(repo)?.clone();
        Some(Work::at(
            tip,
            self.bases.get(repo).cloned().into_iter().collect(),
        ))
    }

    /// The commits of the repo keyed `repo` it knows to be neither branch's
    /// work.
    fn known_bases<'a>(&'a self, repo: &str) -> impl Iterator<Item = &'a CommitId> {
        let own = self.own.get(repo).into_iter().flatten();
        let onto = self
            .works(repo)
            .iter()
            .chain(own)
            .flat_map(|work| &work.onto);
        self.bases.get(repo).into_iter().chain(onto)
    }

    /// How the holding branch came by what it shares, before the other's name.
    fn how(&self) -> &'static str {
        match (self.tips.is_empty(), self.given.is_empty()) {
            (_, true) => "took in of",
            (true, false) => "landed into",
            (false, false) => "took in of, or landed into,",
        }
    }
}

/// What the operator states of branches taken in, or landed into, for one run,
/// where rwv holds no record that decides it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stated {
    /// Each branch whose commits the holding branch shares are its own now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub own: Vec<String>,
    /// Each branch that landed in the branch taken in by a way rwv did not
    /// see.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub landed: Vec<String>,
}

pub(crate) const OWN_FLAG: &str = "--taken-own";
pub(crate) const LANDED_FLAG: &str = "--taken-landed";

impl Stated {
    pub fn is_empty(&self) -> bool {
        self.own.is_empty() && self.landed.is_empty()
    }

    fn named(&self) -> impl Iterator<Item = (&'static str, &String)> {
        let own = self.own.iter().map(|b| (OWN_FLAG, b));
        own.chain(self.landed.iter().map(|b| (LANDED_FLAG, b)))
    }

    /// What a completed run says of each branch stated, once its take is let
    /// go.
    fn settled_lines(
        &self,
        held: &BTreeMap<String, Take>,
        branch: &str,
        onto: &str,
    ) -> Vec<String> {
        let how = |taken: &String| held.get(taken).map_or("took in of", Take::how);
        let own = self.own.iter().map(|taken| {
            format!(
                "what '{branch}' {} '{taken}' is its own now, as stated",
                how(taken)
            )
        });
        let landed = self.landed.iter().map(|taken| {
            format!(
                "'{taken}' has landed in '{onto}', as stated: what '{branch}' {} '{taken}' is \
                 let go",
                how(taken)
            )
        });
        own.chain(landed).collect()
    }

    /// The flags as typed.
    pub(crate) fn words(&self) -> Vec<String> {
        self.named()
            .flat_map(|(flag, taken)| [flag.to_owned(), taken.clone()])
            .collect()
    }

    /// Refuse a branch `branch` shares nothing with, and one stated both ways.
    pub(crate) fn admit(&self, branch: &str, held: &BTreeMap<String, Take>) -> anyhow::Result<()> {
        if let Some(both) = self.own.iter().find(|taken| self.landed.contains(taken)) {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "`{OWN_FLAG} {both}` and `{LANDED_FLAG} {both}` state two different facts of one \
                 branch; pass the one that is true"
            );
        }
        let sharing: BTreeSet<&String> = held
            .iter()
            .filter(|(_, take)| take.shares())
            .map(|(taken, _)| taken)
            .collect();
        let Some((flag, unknown)) = self.named().find(|(_, taken)| !sharing.contains(taken)) else {
            return Ok(());
        };
        let holds = match sharing.is_empty() {
            true => "it holds none".to_owned(),
            false => format!(
                "it holds {}",
                sharing
                    .iter()
                    .map(|taken| format!("'{taken}'"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`{flag} {unknown}` names no branch '{branch}' took in (`rwv sync --target`) or \
             landed into (`rwv land --target`) for one run and has not let go; {holds}"
        );
    }
}

/// What an operation does to the takes of the branch it runs on, as its
/// record keeps it: `--continue` reads what was stated, and `rwv abort` puts
/// back what was held.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recorded {
    pub(crate) branch: String,
    #[serde(default, skip_serializing_if = "Stated::is_empty")]
    pub(crate) stated: Stated,
    /// Each take the branch held as the operation began.
    pub(crate) held: BTreeMap<String, Take>,
}

impl Recorded {
    /// What `stated` says of the takes `branch` holds now; refuses where it
    /// names none of them.
    pub(crate) fn of(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        project_dir: &Path,
        branch: &str,
        stated: Stated,
    ) -> anyhow::Result<Self> {
        let held = held_by(vcs, views, project_dir, branch)?;
        stated.admit(branch, &held)?;
        Ok(Self {
            branch: branch.to_owned(),
            stated,
            held,
        })
    }

    /// What a completed run says of each branch stated, once what `branch`
    /// shared with it is let go.
    pub(crate) fn settled_lines(&self, onto: &str) -> Vec<String> {
        self.stated.settled_lines(&self.held, &self.branch, onto)
    }

    /// Each branch stated landed whose commits, as shared in the repo keyed
    /// `repo`, `head` reaches and `onto` lacks: what a carry from `head` onto
    /// `onto` leaves behind on the operator's word alone.
    pub(crate) fn left_behind_as_landed(
        &self,
        repo: &str,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        head: &CommitId,
        onto: &CommitId,
    ) -> anyhow::Result<Vec<String>> {
        let mut left = Vec::new();
        for taken in &self.stated.landed {
            let store = views.store_handle(vcs, dir)?;
            let history = store.history();
            for tip in self
                .held
                .get(taken)
                .iter()
                .flat_map(|take| take.shared(repo))
            {
                if bounds(history, tip, head, onto)? {
                    left.push(taken.clone());
                    break;
                }
            }
        }
        Ok(left)
    }
}

/// Whether `head` reaches `commit`. No ref keeps a commit a take names, so one
/// this store no longer holds is one no branch reaches.
pub(crate) fn reaches(
    history: &dyn History,
    head: &CommitId,
    commit: &CommitId,
) -> Result<bool, VcsError> {
    Ok(history.held(std::slice::from_ref(commit))?.contains(commit)
        && history.is_ancestor(commit, head)?)
}

/// Whether `head` reaches `commit` and `onto` lacks it.
fn bounds(
    history: &dyn History,
    commit: &CommitId,
    head: &CommitId,
    onto: &CommitId,
) -> Result<bool, VcsError> {
    Ok(reaches(history, head, commit)? && !history.is_ancestor(commit, onto)?)
}

fn store_dir(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
) -> anyhow::Result<PathBuf> {
    Ok(views
        .store_handle(vcs, project_dir)?
        .shared_dir()
        .to_path_buf())
}

fn read_at(path: &StatePath) -> anyhow::Result<Takes> {
    match path.read() {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("the record of one-run take-ins at {path} does not parse")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Takes::default()),
        Err(e) => Err(anyhow::Error::new(e).context(format!(
            "failed to read the record of one-run take-ins at {path}"
        ))),
    }
}

/// Each take the branch `branch` of the project clone at `project_dir` holds,
/// by the branch it took in or landed into.
pub(crate) fn held_by(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    branch: &str,
) -> anyhow::Result<BTreeMap<String, Take>> {
    let store = store_dir(vcs, views, project_dir)?;
    Ok(read_at(&StateFile::OneRunTakes.in_dir(&store))?
        .held
        .remove(branch)
        .unwrap_or_default())
}

/// Run `edit` on the record under its claim and publish what it leaves, where
/// that differs; the file goes with its last take.
fn edit(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    edit: impl FnOnce(&mut Takes) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let store = store_dir(vcs, views, project_dir)?;
    let claim_path = StateFile::OneRunTakesClaim.in_dir(&store);
    let claim = match claim_path.claim() {
        Ok(claim) => claim,
        Err(crate::durable_file::ClaimError::Held(held_by)) => crate::refuse!(
            RefusalKind::StateClaimHeld,
            "another rwv still holds the record of one-run take-ins at {store} ({held_by}). \
             {advice}",
            store = store.display(),
            advice = crate::durable_file::held_advice(&claim_path.reported()),
        ),
        Err(crate::durable_file::ClaimError::Refused(e)) => return Err(e),
        Err(crate::durable_file::ClaimError::Io(e)) => {
            return Err(anyhow::Error::new(e).context(format!(
                "failed to claim the record of one-run take-ins at {claim_path}"
            )))
        }
    };
    let path = StateFile::OneRunTakes.in_dir(&store);
    let outcome = read_at(&path).and_then(|held| {
        let mut next = held.clone();
        edit(&mut next)?;
        next.held.retain(|_, takes| !takes.is_empty());
        if next == held {
            return Ok(());
        }
        if next.held.is_empty() {
            return path.remove().or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(anyhow::Error::new(e).context(format!(
                    "failed to remove the record of one-run take-ins at {path}"
                ))),
            });
        }
        let bytes = serde_json::to_vec_pretty(&next)
            .context("failed to render the record of one-run take-ins")?;
        path.publish(&bytes)
    });
    let released = claim.release().with_context(|| {
        format!(
            "failed to remove the claim on the record of one-run take-ins at {claim_path}; the \
             next write to it takes it over once this process has ended"
        )
    });
    crate::durable_file::after_release(outcome, released)
}

/// What a completed run leaves of its branch's takes.
#[derive(Debug, Default)]
pub(crate) struct Settling {
    /// The branches whose takes are let go whole.
    pub(crate) let_go: BTreeSet<String>,
    /// Each other take the run moved or spent a commit of, as it stands now.
    pub(crate) now: BTreeMap<String, Bounds>,
    /// The branch the run took in for one run, and what it took in of it.
    pub(crate) took: Option<(String, Took)>,
    /// The branch the run landed into for one run, and what it did there.
    pub(crate) gave: Option<(String, Gave)>,
}

/// Each repo's commit a run left on a branch it landed into for one run, with
/// the one it found there.
pub(crate) type Gave = BTreeMap<String, (CommitId, CommitId)>;

/// What a run took in of a branch for one run.
#[derive(Debug, Default)]
pub(crate) struct Took {
    /// Each repo's commit.
    pub(crate) tips: Tips,
    /// Each repo's base of it.
    pub(crate) bases: Tips,
}

/// A [`Take`]'s commits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Bounds {
    tips: Tips,
    given: Works,
    own: Works,
}

/// A repo of a branch once a run of it is done.
pub(crate) enum Stood {
    /// The project no longer lists it.
    Unlisted,
    /// Its checkout does not read, so nothing is known of its commits.
    Unread,
    At {
        store: Store,
        head: CommitId,
        /// The tip the run took in of the branch its record lands it into;
        /// none where it took in another.
        target: Option<CommitId>,
    },
}

impl Bounds {
    /// Each take of `takes` a run left otherwise than it held it, `stood`
    /// saying where a repo stands now. What it took in of a branch in
    /// `landed` is let go; what it shares with one in `own` is its own; and a
    /// commit that bounds no work any more goes: the branch no longer reaches
    /// it, or the target holds it.
    pub(crate) fn changed(
        takes: &BTreeMap<String, Take>,
        landed: &BTreeSet<String>,
        own: &[String],
        stood: impl Fn(&str) -> anyhow::Result<Stood>,
    ) -> anyhow::Result<BTreeMap<String, Self>> {
        let mut changed = BTreeMap::new();
        for (taken, take) in takes {
            let mut now = Self {
                tips: take.tips.clone(),
                given: take.given.clone(),
                own: take.own.clone(),
            };
            if own.contains(taken) {
                let tips = std::mem::take(&mut now.tips).into_keys();
                let tips = tips.filter_map(|repo| {
                    let work = take.taken_work(&repo)?;
                    Some((repo, vec![work]))
                });
                for (repo, works) in tips.chain(std::mem::take(&mut now.given)) {
                    now.own.entry(repo).or_default().extend(works);
                }
            } else if landed.contains(taken) {
                now.tips.clear();
            }
            let repos: BTreeSet<String> = now
                .tips
                .keys()
                .chain(now.given.keys())
                .chain(now.own.keys())
                .cloned()
                .collect();
            for repo in &repos {
                let (store, head, target) = match stood(repo)? {
                    Stood::Unread => continue,
                    Stood::Unlisted => {
                        now.tips.remove(repo);
                        now.given.remove(repo);
                        now.own.remove(repo);
                        continue;
                    }
                    Stood::At {
                        store,
                        head,
                        target,
                    } => (store, head, target),
                };
                let history = store.history();
                if let (Some(tip), Some(target)) = (take.tips.get(repo), &target) {
                    if !bounds(history, tip, &head, target)? {
                        now.tips.remove(repo);
                    }
                }
                if let Some(given) = now.given.get_mut(repo) {
                    let mut standing = Vec::new();
                    for work in std::mem::take(given) {
                        let landed = match &target {
                            Some(target) => work.held_by(history, target)?,
                            None => false,
                        };
                        if !landed && work.held_by(history, &head)? {
                            standing.push(work);
                        }
                    }
                    *given = standing;
                }
                if let Some(own) = now.own.get_mut(repo) {
                    let mut standing = Vec::new();
                    for work in std::mem::take(own) {
                        let stands = match &target {
                            Some(target) => !work.bounding(history, &head, target)?.is_empty(),
                            None => work.held_by(history, &head)?,
                        };
                        if stands {
                            standing.push(work);
                        }
                    }
                    *own = standing;
                }
            }
            now.given.retain(|_, works| !works.is_empty());
            now.own.retain(|_, works| !works.is_empty());
            if now.tips != take.tips || now.given != take.given || now.own != take.own {
                changed.insert(taken.clone(), now);
            }
        }
        Ok(changed)
    }
}

/// Add to every take what the replays and carries the operation of `owner`
/// made did with what the take's branch landed: whichever branch they
/// rewrote, a commit they made of a copy is one.
pub(crate) fn follow(
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    owner: &crate::op_state::OwnerRecord,
    root: &Path,
) -> anyhow::Result<()> {
    let store = store_dir(project_vcs, views, project_dir)?;
    let held = read_at(&StateFile::OneRunTakes.in_dir(&store))?;
    let mut made: BTreeMap<String, Vec<crate::remap::MemberReplay>> = BTreeMap::new();
    for (rebasing, key) in crate::take_in::replays(views, owner, root) {
        let repo = crate::alignment::took_in_key(&rebasing.repo, &owner.project);
        let records = |take: &Take| take.given.contains_key(&repo) || take.own.contains_key(&repo);
        if !held.held.values().flat_map(BTreeMap::values).any(records) {
            continue;
        }
        let dir = crate::take_in::carry_dir(owner, root, &rebasing.repo);
        let vcs = owner.backend(&rebasing.repo)?;
        if let Some(done) = crate::take_in::integrated(vcs.as_ref(), views, &dir, &key)? {
            made.entry(repo)
                .or_default()
                .push(crate::remap::MemberReplay {
                    replayed: crate::vcs::Replayed {
                        images: done.rewrites.map,
                        written: done.rewrites.written,
                    },
                    onto: rebasing.onto,
                });
        }
    }
    if made.is_empty() {
        return Ok(());
    }
    edit(project_vcs, views, project_dir, |held| {
        for take in held.held.values_mut().flat_map(BTreeMap::values_mut) {
            for (repo, works) in take.given.iter_mut().chain(&mut take.own) {
                for replay in made.get(repo).into_iter().flatten() {
                    for Work { copies, .. } in works.iter_mut() {
                        let images: Vec<CommitId> = copies
                            .iter()
                            .filter_map(|copy| replay.image_of(copy))
                            .filter(|image| *image != replay.onto)
                            .collect();
                        copies.extend(images);
                    }
                }
            }
        }
        Ok(())
    })
}

/// Settle `branch`'s takes as `settling` says. A repo the run took nothing
/// into, or landed nothing of, keeps the commit an earlier run recorded; what
/// the other branch had landed is forgotten where the run took in a new commit
/// of it, which that landing may not hold.
pub(crate) fn settle(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    branch: &str,
    settling: Settling,
) -> anyhow::Result<()> {
    let Settling {
        let_go,
        now,
        took,
        gave,
    } = settling;
    let took = took.filter(|(_, took)| !took.tips.is_empty());
    let gave = gave.filter(|(_, landed)| !landed.is_empty());
    if let_go.is_empty() && now.is_empty() && took.is_none() && gave.is_none() {
        return Ok(());
    }
    edit(vcs, views, project_dir, |held| {
        let takes = held.held.entry(branch.to_owned()).or_default();
        takes.retain(|taken, _| !let_go.contains(taken));
        for (taken, Bounds { tips, given, own }) in now {
            if let Some(take) = takes.get_mut(&taken) {
                take.bases.retain(|repo, _| tips.contains_key(repo));
                take.tips = tips;
                take.given = given;
                take.own = own;
            }
        }
        if let Some((taken, Took { tips, bases })) = took {
            let take = takes.entry(taken).or_default();
            for repo in tips.keys() {
                if let Some(own) = take.own.remove(repo) {
                    take.given.entry(repo.clone()).or_default().extend(own);
                }
            }
            let was = take.tips.clone();
            for repo in tips.keys() {
                take.bases.remove(repo);
            }
            take.bases.extend(bases);
            take.tips.extend(tips);
            if take.tips != was {
                take.landed.clear();
            }
        }
        if let Some((into, landed)) = gave {
            for (repo, (at, found)) in landed {
                let known = takes.values().flat_map(|take| take.known_bases(&repo));
                let onto = known.cloned().chain([found]).collect();
                let landed = Work::at(at, onto);
                let take = takes.entry(into.clone()).or_default();
                take.own.remove(&repo);
                let works = take.given.entry(repo).or_default();
                if !works.iter().any(|work| work.copies == landed.copies) {
                    works.push(landed);
                }
            }
        }
        takes.retain(|_, take| !take.is_empty());
        Ok(())
    })?;
    crate::test_pause::point("takes-settled");
    Ok(())
}

/// Put back the takes `recorded`'s branch held as the operation began, each
/// with every landing of its branch stamped on it since, and every copy a
/// replay has made since of what it landed.
pub(crate) fn put_back(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    recorded: &Recorded,
) -> anyhow::Result<()> {
    let back = |now: &BTreeMap<String, Take>| {
        let mut back = recorded.held.clone();
        for (taken, take) in &mut back {
            if let Some(since) = now.get(taken) {
                take.landed.extend(since.landed.clone());
                for (repo, works) in take.given.iter_mut().chain(&mut take.own) {
                    let now = [&since.given, &since.own];
                    let now: Vec<&Work> = now
                        .into_iter()
                        .filter_map(|works| works.get(repo))
                        .flatten()
                        .collect();
                    for work in works {
                        if let Some(now) =
                            now.iter().find(|now| now.copies.is_superset(&work.copies))
                        {
                            work.clone_from(now);
                        }
                    }
                }
            }
        }
        back
    };
    let now = held_by(vcs, views, project_dir, &recorded.branch)?;
    if back(&now) == now {
        return Ok(());
    }
    edit(vcs, views, project_dir, |held| {
        let now = held.held.remove(&recorded.branch).unwrap_or_default();
        held.held.insert(recorded.branch.clone(), back(&now));
        Ok(())
    })?;
    crate::test_pause::point("abort-takes-back");
    Ok(())
}

/// Stamp every take of `landed` as landed into `into`, whose project repo the
/// landing left at `tip`. A stamp of an earlier landing into it that `tip`
/// still holds stands: that landing holds all the take names, and an abort of
/// this one leaves it true. A take held by a branch the project repo no longer
/// has is dropped.
pub(crate) fn landed(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    landed: &str,
    into: &str,
    tip: &CommitId,
) -> anyhow::Result<()> {
    let store = store_dir(vcs, views, project_dir)?;
    let held = read_at(&StateFile::OneRunTakes.in_dir(&store))?;
    if !held.held.values().any(|takes| takes.contains_key(landed)) {
        return Ok(());
    }
    let view = views.store(vcs, project_dir)?;
    let handle = views.store_handle(vcs, project_dir)?;
    let history = handle.history();
    edit(vcs, views, project_dir, |held| {
        held.held
            .retain(|holder, _| view.resolved_tip(&RawRefName::new(holder)).is_some());
        for take in held
            .held
            .values_mut()
            .filter_map(|takes| takes.get_mut(landed))
        {
            let stands = match take.landed.get(into) {
                Some(earlier) => reaches(history, tip, earlier)?,
                None => false,
            };
            if !stands {
                take.landed.insert(into.to_owned(), tip.clone());
            }
        }
        Ok(())
    })
}

/// Carry the takes held by, and of, the branch `from` to the branch `to`.
pub(crate) fn rename(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    from: &str,
    to: &str,
) -> anyhow::Result<()> {
    let store = store_dir(vcs, views, project_dir)?;
    let held = read_at(&StateFile::OneRunTakes.in_dir(&store))?;
    let named = held.held.contains_key(from)
        || held.held.values().any(|takes| {
            takes.contains_key(from) || takes.values().any(|t| t.landed.contains_key(from))
        });
    if !named {
        return Ok(());
    }
    edit(vcs, views, project_dir, |held| {
        if let Some(takes) = held.held.remove(from) {
            held.held.insert(to.to_owned(), takes);
        }
        for takes in held.held.values_mut() {
            if let Some(take) = takes.remove(from) {
                takes.insert(to.to_owned(), take);
            }
            for take in takes.values_mut() {
                if let Some(tip) = take.landed.remove(from) {
                    take.landed.insert(to.to_owned(), tip);
                }
            }
        }
        Ok(())
    })
}

/// The branches of `takes` whose landing `onto`, the project tip of the branch
/// a run takes in or lands into, holds: a landing of theirs left a tip it
/// still holds, into it or into a branch it took in since.
pub(crate) fn landed_on(
    takes: &BTreeMap<String, Take>,
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    onto: &CommitId,
) -> anyhow::Result<BTreeSet<String>> {
    let store = views.store_handle(project_vcs, project_dir)?;
    let mut landed = BTreeSet::new();
    for (taken, take) in takes {
        for tip in take.landed.values() {
            if reaches(store.history(), onto, tip)? {
                landed.insert(taken.clone());
                break;
            }
        }
    }
    Ok(landed)
}

/// A take of `taken`, which has not landed where the work would move,
/// recorded `tip`: `commits` are what the work holds of it that the branch it
/// would move onto lacks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unlanded {
    pub(crate) taken: String,
    pub(crate) tip: CommitId,
    pub(crate) commits: Vec<CommitSummary>,
}

/// What a branch's one-run takes say of one repo's work, at `head`, against
/// the tip `onto` of the branch it lands into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Standing {
    /// No take names a commit of the repo that `head` reaches and `onto`
    /// lacks, but for one it landed that `onto` does not hold.
    Clear,
    /// Each other take that does is of a branch whose landing `onto`'s branch
    /// holds, or names work it landed that `onto` holds: `base`, the newest
    /// commit of `head`'s first-parent chain such a commit is or contains,
    /// bounds the work's own commits, and `shared` says how it came to share
    /// them with which branches.
    Landed { base: CommitId, shared: String },
    /// These took in commits of branches that have not landed there.
    Unlanded(Vec<Unlanded>),
}

/// A branch's takes as one run judges its repos by them.
pub(crate) struct Reading {
    takes: BTreeMap<String, Take>,
    /// The branches whose landing the branch moved onto holds, as stamped or
    /// as stated.
    landed: BTreeSet<String>,
    stated: Stated,
}

impl Reading {
    /// Read `takes` against `onto`, the project tip of the branch taken in or
    /// landed into, and what the operator stated of them. `None` where none
    /// is left to judge by.
    pub(crate) fn of(
        takes: &BTreeMap<String, Take>,
        stated: &Stated,
        project_vcs: &dyn Vcs,
        views: &crate::views::Views,
        project_dir: &Path,
        onto: &CommitId,
    ) -> anyhow::Result<Option<Self>> {
        if takes.is_empty() {
            return Ok(None);
        }
        let mut landed = landed_on(takes, project_vcs, views, project_dir, onto)?;
        landed.extend(stated.landed.iter().cloned());
        Ok(Some(Self {
            takes: takes.clone(),
            landed,
            stated: stated.clone(),
        }))
    }

    /// Whether `work`, which this branch landed into `into`, is still its own
    /// beside `onto`, which does not hold it.
    fn is_own(
        &self,
        into: &String,
        work: &Work,
        history: &dyn History,
        onto: &CommitId,
    ) -> Result<bool, VcsError> {
        Ok(self.stated.own.contains(into)
            || !self.stated.landed.contains(into) && !work.held_by(history, onto)?)
    }

    /// The commits of the repo keyed `repo`, at `head`, that a take shows to
    /// be this branch's own though a lock may have pinned them on another
    /// branch: what it landed there that `onto` does not hold, and what it
    /// shares with a branch stated its own.
    pub(crate) fn own_beside(
        &self,
        repo: &str,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        head: &CommitId,
        onto: &CommitId,
    ) -> anyhow::Result<BTreeSet<CommitId>> {
        let store = views.store_handle(vcs, dir)?;
        let history = store.history();
        let mut own = BTreeSet::new();
        for (into, take) in &self.takes {
            let taken = take.taken_work(repo);
            let taken = taken.filter(|_| self.stated.own.contains(into));
            let settled = take.own.get(repo).into_iter().flatten();
            for work in settled.chain(&taken) {
                own.extend(work.commits(history, head, onto)?);
            }
            for work in take.works(repo) {
                if self.is_own(into, work, history, onto)? {
                    own.extend(work.commits(history, head, onto)?);
                }
            }
        }
        Ok(own)
    }

    /// What they say of the repo keyed `repo`.
    pub(crate) fn standing(
        &self,
        repo: &str,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        head: &CommitId,
        onto: &CommitId,
    ) -> anyhow::Result<Standing> {
        let store = views.store_handle(vcs, dir)?;
        let history = store.history();
        let mut bases = Vec::new();
        let mut shared = Vec::new();
        let mut unlanded = Vec::new();
        for (taken, take) in &self.takes {
            if self.stated.own.contains(taken) {
                continue;
            }
            let known = bases.len();
            let mut own = Vec::new();
            for work in take.works(repo) {
                let bounding = work.bounding(history, head, onto)?.into_iter().cloned();
                match self.is_own(taken, work, history, onto)? {
                    true => own.extend(bounding),
                    false => bases.extend(bounding),
                }
            }
            let tip = match take.tips.get(repo) {
                Some(tip) if bounds(history, tip, head, onto)? => Some(tip),
                _ => None,
            };
            if let Some(tip) = tip.filter(|_| self.landed.contains(taken)) {
                let mut holds_own = false;
                for copy in &own {
                    holds_own |= history.is_ancestor(copy, tip)?;
                }
                if !holds_own {
                    bases.push(tip.clone());
                }
            }
            if bases.len() > known {
                shared.push(format!("{} '{taken}'", take.how()));
            }
            let Some(tip) = tip.filter(|_| !self.landed.contains(taken)) else {
                continue;
            };
            unlanded.push(Unlanded {
                taken: taken.clone(),
                tip: tip.clone(),
                commits: history
                    .commits(&Range::beyond(tip, onto))?
                    .into_iter()
                    .map(CommitSummary::from)
                    .collect(),
            });
        }
        if !unlanded.is_empty() {
            return Ok(Standing::Unlanded(unlanded));
        }
        Ok(
            match crate::lineage::base_of(vcs, views, dir, head, &bases)? {
                Some(base) => Standing::Landed {
                    base,
                    shared: shared.join(" and "),
                },
                None => Standing::Clear,
            },
        )
    }

    /// Each branch this one landed into for one run, where `onto` does not
    /// hold what it landed there and that is in what moves onto it: the
    /// commits of `head` that neither `onto` nor `base` reaches.
    pub(crate) fn moves_as_own(
        &self,
        repo: &str,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
        head: &CommitId,
        (onto, base): (&CommitId, Option<&CommitId>),
    ) -> anyhow::Result<BTreeSet<String>> {
        let store = views.store_handle(vcs, dir)?;
        let history = store.history();
        let mut own = BTreeSet::new();
        for (into, take) in &self.takes {
            if self.stated.own.contains(into) {
                continue;
            }
            for work in take.works(repo) {
                if !self.is_own(into, work, history, onto)? {
                    continue;
                }
                for copy in work.bounding(history, head, onto)? {
                    let carried_past = match base {
                        Some(base) => reaches(history, base, copy)?,
                        None => false,
                    };
                    if !carried_past {
                        own.insert(into.clone());
                    }
                }
            }
        }
        Ok(own)
    }
}

/// The line saying that what `branch` landed into `into` for one run moves
/// onto `onto` as its own, and what to run where that is not so.
pub(crate) fn as_own_line(branch: &str, into: &str, onto: &str) -> String {
    format!(
        "what '{branch}' landed into '{into}' for one run moves as its own: rwv has seen no \
         landing of it in '{onto}'. Where '{into}' landed it there another way, `rwv sync \
         {LANDED_FLAG} {into}` leaves it behind, after `rwv abort` where this run stops"
    )
}

/// The takes a run refuses over, gathered over its repos before any is
/// judged: each line's choices state every one of them, so a choice settles
/// the run and not one repo of it.
#[derive(Default)]
pub(crate) struct Refusing {
    lines: Vec<(Judging, Unlanded)>,
}

/// The run that refuses over takes, as its choices spell it.
pub(crate) struct Run<'a> {
    pub(crate) verb: &'static str,
    pub(crate) project: &'a ProjectName,
    pub(crate) project_dir: &'a Path,
    /// The branch taken in, or landed into.
    pub(crate) onto: &'a str,
    /// The `rwv sync` that takes that branch in, as this run was asked to
    /// read the takes.
    pub(crate) syncing: Vec<String>,
    /// The `rwv land` typed, where the run is one.
    pub(crate) landing: Option<&'a [String]>,
}

impl Refusing {
    /// Refuse `judging`'s repo over each of `unlanded`.
    pub(crate) fn add(&mut self, judging: impl Fn() -> Judging, unlanded: Vec<Unlanded>) {
        self.lines
            .extend(unlanded.into_iter().map(|take| (judging(), take)));
    }

    pub(crate) fn judge(
        self,
        project_vcs: &dyn Vcs,
        views: &crate::views::Views,
        run: &Run<'_>,
        report: &mut Report,
    ) -> anyhow::Result<()> {
        let every: BTreeSet<String> = self
            .lines
            .iter()
            .map(|(_, take)| take.taken.clone())
            .collect();
        for (judging, take) in self.lines {
            let mut cannot_run = Vec::new();
            let standing = standing_branch(project_vcs, views, run, &take.taken)?;
            if standing == Branch::Gone || take.taken == run.onto {
                cannot_run.push(ChoiceId::LandTakenFirst);
            }
            if standing != Branch::Recorded || take.taken == run.onto || every.len() > 1 {
                cannot_run.push(ChoiceId::TakeInAgain);
            }
            let mut judging = judging
                .bind("<b>", &take.taken)
                .bind_command_each("<b>", &every)
                .bind("<T>", run.onto)
                .bind_list("<syncing>", &run.syncing)
                .subject(unlanded_subject(&take, run.onto))
                .listing(
                    take.commits
                        .iter()
                        .map(|c| format!("{} {}", c.id.short(), c.subject)),
                )
                .by_verb(run.verb)
                .without(&cannot_run)
                .last(&[Form::C22]);
            if let Some(landing) = run.landing {
                judging = judging.bind_list("<landing>", landing);
            }
            report.add(judging.judge(project_vcs));
        }
        Ok(())
    }
}

/// What the project repo here holds of a branch taken in for one run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Branch {
    /// No local branch and no remote's, as last fetched.
    Gone,
    /// It is here, with no record a `rwv sync --target` can read.
    Unrecorded,
    Recorded,
}

fn standing_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    run: &Run<'_>,
    taken: &str,
) -> anyhow::Result<Branch> {
    let name = RawRefName::new(taken);
    let view = views.store(vcs, run.project_dir)?;
    if view.resolved_tip(&name).is_none() && view.copies_of(&name).is_empty() {
        return Ok(Branch::Gone);
    }
    let recorded =
        crate::branch::named(vcs, run.project, run.project_dir, taken).and_then(|taken| {
            crate::branch::recorded_value_unwritten(
                vcs,
                views,
                run.project,
                run.project_dir,
                &taken,
            )
        });
    Ok(match recorded {
        Ok(_) => Branch::Recorded,
        Err(_) => Branch::Unrecorded,
    })
}

/// The line saying what of `taken`, stated landed, a carry left behind, and
/// where it is kept.
pub(crate) fn kept_line(
    repo: &dyn std::fmt::Display,
    taken: &str,
    was: &CommitId,
    backup: &str,
) -> String {
    format!(
        "{repo}: the commits it shares with '{taken}' are left behind, '{taken}' having landed as \
         stated; the tip that held them, {}, is kept in restore point {backup}",
        was.short()
    )
}

fn unlanded_subject(take: &Unlanded, onto: &str) -> String {
    let Unlanded {
        taken,
        tip,
        commits,
    } = take;
    let held = format!(
        "it holds {} commit(s) it took in for one run from '{taken}', up to {}",
        commits.len(),
        tip.short()
    );
    if taken == onto {
        return format!("{held}, which '{taken}' no longer holds");
    }
    format!("{held}, which '{onto}' lacks, and '{taken}' has not landed into '{onto}'")
}
