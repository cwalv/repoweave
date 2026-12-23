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
pub(crate) struct Take {
    /// Each repo's commit it took in, keyed by the operand naming the repo.
    pub(crate) tips: BTreeMap<String, CommitId>,
    /// Each branch the taken branch landed into since, with the tip of that
    /// branch's project repo the landing left.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) landed: BTreeMap<String, CommitId>,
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

/// Record that `branch` took in `tips` of `taken` for one run. A repo it took
/// nothing into keeps the commit an earlier take recorded; what the taken
/// branch had landed is forgotten, since these tips may not have.
pub(crate) fn record(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    branch: &str,
    taken: &str,
    tips: BTreeMap<String, CommitId>,
) -> anyhow::Result<()> {
    if tips.is_empty() {
        return Ok(());
    }
    edit(vcs, views, project_dir, |held| {
        let take = held
            .held
            .entry(branch.to_owned())
            .or_default()
            .entry(taken.to_owned())
            .or_default();
        take.tips.extend(tips);
        take.landed.clear();
        Ok(())
    })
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

/// Drop, from each of `branch`'s takes named in `released`, the commit it
/// recorded for each repo named with it.
pub(crate) fn release(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    branch: &str,
    released: &BTreeMap<String, BTreeSet<String>>,
) -> anyhow::Result<()> {
    if released.values().all(BTreeSet::is_empty) {
        return Ok(());
    }
    edit(vcs, views, project_dir, |held| {
        if let Some(takes) = held.held.get_mut(branch) {
            for (taken, repos) in released {
                if let Some(take) = takes.get_mut(taken) {
                    take.tips.retain(|repo, _| !repos.contains(repo));
                }
            }
            takes.retain(|_, take| !take.tips.is_empty());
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
    /// A take of `taken`, which has not landed there, recorded `tip`:
    /// `commits` are what `head` holds of it that `onto` lacks.
    Unlanded {
        taken: String,
        tip: CommitId,
        commits: Vec<CommitSummary>,
    },
}

/// Judge the repo keyed `repo` by `takes`, of which `landed` landed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn standing(
    takes: &BTreeMap<String, Take>,
    landed: &BTreeSet<String>,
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
    for (taken, take) in takes {
        let Some(tip) = take.tips.get(repo) else {
            continue;
        };
        if !history.is_ancestor(tip, head)? || history.is_ancestor(tip, onto)? {
            continue;
        }
        if !landed.contains(taken) {
            let commits = history
                .commits(&Range::beyond(tip, onto))?
                .into_iter()
                .map(CommitSummary::from)
                .collect();
            return Ok(Standing::Unlanded {
                taken: taken.clone(),
                tip: tip.clone(),
                commits,
            });
        }
        bases.push(tip.clone());
    }
    Ok(
        match crate::lineage::base_of(vcs, views, dir, head, &bases)? {
            Some(base) => Standing::Landed { base },
            None => Standing::Clear,
        },
    )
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

/// What a refusal says of a repo holding `commits` of `taken`'s, up to `tip`,
/// that `onto`, a branch `taken` has not landed into, lacks.
pub(crate) fn unlanded_subject(
    taken: &str,
    tip: &CommitId,
    onto: &str,
    commits: &[CommitSummary],
) -> String {
    format!(
        "it holds {} commit(s) it took in for one run from '{taken}', up to {}, which '{onto}' \
         lacks, and '{taken}' has not landed into '{onto}'",
        commits.len(),
        tip.short()
    )
}

pub(crate) fn listed(commits: &[CommitSummary]) -> Vec<String> {
    commits
        .iter()
        .map(|c| format!("{} {}", c.id.short(), c.subject))
        .collect()
}
