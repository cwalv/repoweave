//! What a weave branch took in for one run from another weave branch, by
//! `rwv sync --target <b>`: kept apart from what it took in from the branch
//! its record lands it into, which stays a record of that branch alone.
//!
//! The record is kept with the project clone, in the directory its worktrees
//! share, so it outlives the workspaces of both branches: the landing of the
//! taken branch stamps it there, and the taking branch's next sync reads it
//! wherever that branch is checked out. It is machine-local. Every write is a
//! read-modify-write under [`StateFile::OneRunTakesClaim`]; reads take no
//! claim.

use crate::diagnosis::{ChoiceId, Form, Judging, Report};
use crate::manifest::ProjectName;
use crate::refusal::RefusalKind;
use crate::state_file::{StateFile, StatePath};
use crate::vcs::{CommitId, CommitSummary, Range, RawRefName, Vcs};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(crate) const TAKES_FILE: &str = "rwv-one-run-takes";

pub(crate) const TAKES_CLAIM_FILE: &str = "rwv-one-run-takes.lock";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Takes {
    /// For each branch, each branch it took in for one run.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    held: BTreeMap<String, BTreeMap<String, Take>>,
}

/// One branch's take of another for one run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Take {
    /// Each repo's commit it took in, keyed by the operand naming the repo.
    pub(crate) tips: BTreeMap<String, CommitId>,
    /// Each branch the taken branch landed into since, with the tip of that
    /// branch's project repo the landing left.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) landed: BTreeMap<String, CommitId>,
}

/// What the operator states of branches taken in for one run, where rwv holds
/// no record that decides it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stated {
    /// Each branch whose commits the taking branch holds are its own now.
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
    pub(crate) fn settled_lines(&self, branch: &str, onto: &str) -> Vec<String> {
        let own = self
            .own
            .iter()
            .map(|taken| format!("what '{branch}' took in of '{taken}' is its own now, as stated"));
        let landed = self.landed.iter().map(|taken| {
            format!(
                "'{taken}' has landed in '{onto}', as stated: what '{branch}' took in of it is \
                 let go"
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

    /// Refuse a branch `branch` holds no take of, and one stated both ways.
    pub(crate) fn admit(&self, branch: &str, held: &BTreeMap<String, Take>) -> anyhow::Result<()> {
        if let Some(both) = self.own.iter().find(|taken| self.landed.contains(taken)) {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "`{OWN_FLAG} {both}` and `{LANDED_FLAG} {both}` state two different facts of one \
                 branch; pass the one that is true"
            );
        }
        let Some((flag, unknown)) = self.named().find(|(_, taken)| !held.contains_key(*taken))
        else {
            return Ok(());
        };
        let holds = match held.is_empty() {
            true => "it holds none".to_owned(),
            false => format!(
                "it holds {}",
                held.keys()
                    .map(|taken| format!("'{taken}'"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        };
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "`{flag} {unknown}` names no branch '{branch}' took in for one run (`rwv sync \
             --target`) and has not let go; {holds}"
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

    /// Each branch stated landed whose commits, as taken into the repo keyed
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
            let Some(tip) = self.held.get(taken).and_then(|take| take.tips.get(repo)) else {
                continue;
            };
            let store = views.store_handle(vcs, dir)?;
            let history = store.history();
            if history.is_ancestor(tip, head)? && !history.is_ancestor(tip, onto)? {
                left.push(taken.clone());
            }
        }
        Ok(left)
    }
}

fn store_dir(vcs: &dyn Vcs, views: &crate::views::Views, project_dir: &Path) -> Option<PathBuf> {
    views
        .store_handle(vcs, project_dir)
        .ok()
        .map(|store| store.shared_dir().to_path_buf())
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
/// by the branch it took in.
pub(crate) fn held_by(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    branch: &str,
) -> anyhow::Result<BTreeMap<String, Take>> {
    let Some(store) = store_dir(vcs, views, project_dir) else {
        return Ok(BTreeMap::new());
    };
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
    let Some(store) = store_dir(vcs, views, project_dir) else {
        return Ok(());
    };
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
    /// The repos of each other take whose recorded commit bounds nothing now.
    pub(crate) spent: BTreeMap<String, BTreeSet<String>>,
    /// The branch the run took in for one run, and each repo's commit it took
    /// in of it.
    pub(crate) took: Option<(String, BTreeMap<String, CommitId>)>,
}

/// Settle `branch`'s takes as `settling` says. A repo the run took nothing
/// into keeps the commit an earlier take recorded; what the taken branch had
/// landed is forgotten where the run took a new commit of it, which may not
/// have.
pub(crate) fn settle(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    branch: &str,
    settling: Settling,
) -> anyhow::Result<()> {
    let Settling {
        let_go,
        spent,
        took,
    } = settling;
    let took = took.filter(|(_, tips)| !tips.is_empty());
    if let_go.is_empty() && spent.values().all(BTreeSet::is_empty) && took.is_none() {
        return Ok(());
    }
    edit(vcs, views, project_dir, |held| {
        let takes = held.held.entry(branch.to_owned()).or_default();
        takes.retain(|taken, _| !let_go.contains(taken));
        for (taken, repos) in &spent {
            if let Some(take) = takes.get_mut(taken) {
                take.tips.retain(|repo, _| !repos.contains(repo));
            }
        }
        if let Some((taken, tips)) = took {
            let take = takes.entry(taken).or_default();
            let known = take.tips.clone();
            take.tips.extend(tips);
            if take.tips != known {
                take.landed.clear();
            }
        }
        takes.retain(|_, take| !take.tips.is_empty());
        Ok(())
    })?;
    crate::test_pause::point("takes-settled");
    Ok(())
}

/// Put back the takes `recorded`'s branch held as the operation began, each
/// with every landing of its branch stamped on it since.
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
/// landing left at `tip`. A take held by a branch the project repo no longer
/// has is dropped.
pub(crate) fn landed(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    landed: &str,
    into: &str,
    tip: &CommitId,
) -> anyhow::Result<()> {
    let Some(store) = store_dir(vcs, views, project_dir) else {
        return Ok(());
    };
    let held = read_at(&StateFile::OneRunTakes.in_dir(&store))?;
    if !held.held.values().any(|takes| takes.contains_key(landed)) {
        return Ok(());
    }
    let view = views.store(vcs, project_dir)?;
    edit(vcs, views, project_dir, |held| {
        held.held
            .retain(|holder, _| view.resolved_tip(&RawRefName::new(holder)).is_some());
        for take in held
            .held
            .values_mut()
            .filter_map(|takes| takes.get_mut(landed))
        {
            take.landed.insert(into.to_owned(), tip.clone());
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
    let Some(store) = store_dir(vcs, views, project_dir) else {
        return Ok(());
    };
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

/// The branches of `takes` whose work `onto`, the project tip of the branch
/// taken in or landed into, holds: a landing of theirs left a tip it still
/// holds, into it or into a branch it took in since.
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
            if store.history().is_ancestor(tip, onto)? {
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
    /// No take recorded a commit of the repo that `head` reaches and `onto`
    /// lacks.
    Clear,
    /// Each take that did is of a branch whose landing `onto`'s branch holds:
    /// `base`, the newest commit of `head`'s first-parent chain such a commit
    /// is or contains, bounds the work's own commits.
    Landed { base: CommitId },
    /// These takes that did are of branches that have not landed there.
    Unlanded(Vec<Unlanded>),
}

/// A branch's takes as one run judges its repos by them.
pub(crate) struct Reading {
    takes: BTreeMap<String, Take>,
    landed: BTreeSet<String>,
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
        let mut takes = takes.clone();
        takes.retain(|taken, _| !stated.own.contains(taken));
        if takes.is_empty() {
            return Ok(None);
        }
        let mut landed = landed_on(&takes, project_vcs, views, project_dir, onto)?;
        landed.extend(stated.landed.iter().cloned());
        Ok(Some(Self { takes, landed }))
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
        let mut unlanded = Vec::new();
        for (taken, take) in &self.takes {
            let Some(tip) = take.tips.get(repo) else {
                continue;
            };
            if !history.is_ancestor(tip, head)? || history.is_ancestor(tip, onto)? {
                continue;
            }
            if self.landed.contains(taken) {
                bases.push(tip.clone());
                continue;
            }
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
                Some(base) => Standing::Landed { base },
                None => Standing::Clear,
            },
        )
    }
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

/// The repos of each take of `takes` whose recorded commit `still` says no
/// longer bounds anything: the repo's branch no longer reaches it, or its
/// target holds it.
pub(crate) fn spent(
    takes: &BTreeMap<String, Take>,
    mut still: impl FnMut(&str, &CommitId) -> anyhow::Result<bool>,
) -> anyhow::Result<BTreeMap<String, BTreeSet<String>>> {
    let mut spent: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (taken, take) in takes {
        for (repo, tip) in &take.tips {
            if !still(repo, tip)? {
                spent.entry(taken.clone()).or_default().insert(repo.clone());
            }
        }
    }
    Ok(spent)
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
        "{repo}: the commits it took in of '{taken}' are left behind, '{taken}' having landed as \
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
