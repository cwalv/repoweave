//! Where a member's checkout stands against the commit a lock pins for it,
//! and the live locks that pin commits of a member.
//!
//! A pin is live when it is in the lock at the tip of any local or
//! remote-tracking branch of any project of the weave. A commit beyond a pin
//! that no remote-tracking branch reaches and no live lock reaches is
//! unpinned: nothing but this checkout holds it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::Context;

use crate::branch_ref::BranchRef;
use crate::diagnosis::{ChoiceId, Fact, FactKind, Form, Judged, State};
use crate::manifest::{LockFile, ProjectName, RepoPath};
use crate::vcs::{
    project_vcs, CommitId, CommitSummary, Relation, ResolvedRevisionId, Spelled, Vcs,
};
use crate::whose::pins::Whose;
use crate::workspace::{discover_projects, project_dir};

const LISTED_COMMITS_CAP: usize = 20;

/// A pin some project's live lock holds, and the lock that holds it.
#[derive(Clone)]
pub(crate) struct LivePin {
    pub(crate) commit: CommitId,
    pub(crate) project: ProjectName,
    /// The project branch whose lock holds it.
    pub(crate) branch: BranchRef,
    /// The project and branch whose lock holds it, as an operator reads them.
    pub(crate) held_by: String,
}

/// Every live pin in the weave, by the member it pins: the commits named by
/// the `rwv.lock` at the tip of each local and remote-tracking branch of each
/// project's repo. A branch with no lock is no weave branch and pins nothing,
/// and a lock that does not parse pins nothing.
pub(crate) fn live_pins(
    views: &crate::views::Views,
    primary: &Path,
) -> anyhow::Result<BTreeMap<RepoPath, Vec<LivePin>>> {
    live_pins_of(views, primary, &discover_projects(primary))
}

/// [`live_pins`] for a verb acting on `project`: only `project` and the
/// projects listing a member it lists are read.
pub(crate) fn live_pins_sharing(
    views: &crate::views::Views,
    primary: &Path,
    workspace: &Path,
    project: &ProjectName,
) -> anyhow::Result<BTreeMap<RepoPath, Vec<LivePin>>> {
    live_pins_of(
        views,
        primary,
        &crate::shared_members::projects_sharing(primary, workspace, project),
    )
}

fn live_pins_of(
    views: &crate::views::Views,
    primary: &Path,
    projects: &[ProjectName],
) -> anyhow::Result<BTreeMap<RepoPath, Vec<LivePin>>> {
    let mut pins: BTreeMap<RepoPath, Vec<LivePin>> = BTreeMap::new();
    let vcs = project_vcs();
    for project in projects {
        let dir = project_dir(primary, project);
        if !views.handle(&*vcs, &dir).is_ok() {
            continue;
        }
        let tips = views
            .store(&*vcs, &dir)
            .map(|view| view.branch_tips())
            .with_context(|| format!("projects/{project}: could not list its branches"))?;
        let at: Vec<crate::vcs::ContentAt<'_>> =
            tips.iter().map(|branch| branch.tip.id().into()).collect();
        let texts = views
            .store_handle(&*vcs, &dir)
            .and_then(|store| store.history().texts_in_each(&at, LockFile::FILE_NAME))
            .with_context(|| format!("projects/{project}: could not read its branches' locks"))?;
        for (branch, text) in tips.iter().zip(texts) {
            let Some(text) = text else {
                continue;
            };
            let Ok(lock) = LockFile::from_json_str(&text) else {
                continue;
            };
            for (path, entry) in lock.iter_entries() {
                pins.entry(path.clone()).or_default().push(LivePin {
                    commit: entry.version.clone(),
                    project: project.clone(),
                    branch: branch.branch.clone(),
                    held_by: format!("{project} {}", branch.label),
                });
            }
        }
    }
    Ok(pins)
}

/// The commits a checkout holds beyond its pin.
pub(crate) struct Beyond {
    /// Unpushed, and reached by no live lock: nothing else holds them.
    pub(crate) unpinned: Vec<CommitSummary>,
    /// The live locks that reach an unpushed commit beyond the pin.
    pub(crate) held_by: Vec<String>,
    /// How many commits the checkout holds beyond the pin, pushed or not.
    pub(crate) count: usize,
    /// Whether any of them is unpushed.
    pub(crate) any_unpushed: bool,
}

/// How a checkout's commit stands to the commit a lock pins.
pub(crate) enum Standing {
    At,
    Behind {
        by: usize,
    },
    Diverged,
    /// Beyond the pin, nothing unpinned.
    Ahead(Beyond),
    /// Beyond the pin by commits nothing else holds.
    Unpinned(Beyond),
}

/// Which commits of `live` contain a commit of `beyond`, and which commits
/// of `beyond` one of them contains. `base` must contain none of `beyond`.
fn holding(
    history: &dyn crate::vcs::History,
    live: &BTreeSet<CommitId>,
    beyond: &BTreeSet<CommitId>,
    base: &CommitId,
) -> Result<(BTreeSet<CommitId>, BTreeSet<CommitId>), crate::vcs::VcsError> {
    if live.is_empty() || beyond.is_empty() {
        return Ok((BTreeSet::new(), BTreeSet::new()));
    }
    let held: Vec<CommitId> = history
        .held(&live.iter().cloned().collect::<Vec<_>>())?
        .into_iter()
        .collect();
    if held.is_empty() {
        return Ok((BTreeSet::new(), BTreeSet::new()));
    }
    let walked = history.commits(&crate::vcs::Range {
        to: held.clone(),
        excluding: vec![base.clone()],
        ..crate::vcs::Range::default()
    })?;
    let mut reaches: BTreeMap<&CommitId, bool> = BTreeMap::new();
    for commit in walked.iter().rev() {
        let through_parent = commit
            .parents
            .iter()
            .any(|parent| reaches.get(parent).copied().unwrap_or(false));
        reaches.insert(&commit.id, beyond.contains(&commit.id) || through_parent);
    }
    let pins = held
        .into_iter()
        .filter(|pin| reaches.get(pin).copied().unwrap_or(false))
        .collect();
    let held_beyond = beyond
        .iter()
        .filter(|commit| reaches.contains_key(commit))
        .cloned()
        .collect();
    Ok((pins, held_beyond))
}

/// Where `head` stands to `pin`, `live` being the live pins of this member.
pub(crate) fn standing(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    head: &ResolvedRevisionId,
    pin: &ResolvedRevisionId,
    live: &[LivePin],
) -> anyhow::Result<Standing> {
    Ok(
        match views
            .store_handle(vcs, dir)?
            .history()
            .relation(head.id(), pin.id())?
        {
            Relation::Same => Standing::At,
            Relation::Behind(by) => Standing::Behind { by: by as usize },
            Relation::Diverged { .. } | Relation::Unrelated => Standing::Diverged,
            Relation::Ahead(count) => {
                let count = count as usize;
                let store = views.store_handle(vcs, dir)?;
                let range = views.store(vcs, dir)?.unpushed_beyond(head.id(), pin.id());
                let unpushed = crate::vcs::summaries(store.history().commits(&range)?);
                let any_unpushed = !unpushed.is_empty();
                let beyond: BTreeSet<CommitId> = unpushed.iter().map(|c| c.id.clone()).collect();
                let pins: BTreeSet<CommitId> = live.iter().map(|p| p.commit.clone()).collect();
                let (holding, pinned) = holding(store.history(), &pins, &beyond, pin.id())?;
                let unpinned: Vec<CommitSummary> = unpushed
                    .into_iter()
                    .filter(|commit| !pinned.contains(&commit.id))
                    .collect();
                let held_by: BTreeSet<String> = live
                    .iter()
                    .filter(|p| holding.contains(&p.commit))
                    .map(|p| p.held_by.clone())
                    .collect();
                let beyond = Beyond {
                    unpinned,
                    held_by: held_by.into_iter().collect(),
                    count,
                    any_unpushed,
                };
                if beyond.unpinned.is_empty() {
                    Standing::Ahead(beyond)
                } else {
                    Standing::Unpinned(beyond)
                }
            }
        },
    )
}

fn commits_text(count: usize) -> String {
    if count == 1 {
        "1 commit".to_owned()
    } else {
        format!("{count} commits")
    }
}

fn listing(commits: &[CommitSummary]) -> Vec<String> {
    let mut lines: Vec<String> = commits
        .iter()
        .take(LISTED_COMMITS_CAP)
        .map(|c| format!("{} {}", c.id.short(), c.subject))
        .collect();
    if commits.len() > LISTED_COMMITS_CAP {
        lines.push(format!(
            "... and {} more",
            commits.len() - LISTED_COMMITS_CAP
        ));
    }
    lines
}

/// The tip of the branch the checkout is on at the remote it publishes to, as
/// last fetched.
fn push_branch_tip(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> Option<ResolvedRevisionId> {
    let attached = views.on(vcs, dir).ok()?.attached()?.clone();
    let store = views.store(vcs, dir).ok()?;
    let target = store.push_target(&attached, None)?;
    store
        .copy(&target, &attached)
        .cloned()
        .map(ResolvedRevisionId::from)
}

/// The line for a member standing `standing` to `pin`, `None` where it is at
/// the pin. `head` is the commit the checkout is at.
pub(crate) fn judge(
    repo: &RepoPath,
    dir: &Path,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    standing: &Standing,
    (head, pin): (&ResolvedRevisionId, &ResolvedRevisionId),
    reset: Option<&crate::feature_sync::ResetOffer>,
) -> Option<Judged> {
    judging(
        repo, dir, vcs, views, standing, head, pin, reset, false, None,
    )
    .map(|judging| judging.judge(vcs))
}

/// [`judge`], splittable or not, for a pin that `rwv lock` leaves, for a person
/// set it or nobody can say that none did.
#[allow(clippy::too_many_arguments)]
pub(crate) fn judge_left(
    repo: &RepoPath,
    dir: &Path,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    standing: &Standing,
    (head, pin): (&ResolvedRevisionId, &ResolvedRevisionId),
    splittable: bool,
    whose: &Whose,
) -> Option<Judged> {
    let whose = Some(whose).filter(|whose| **whose != Whose::Rwvs);
    judging(
        repo, dir, vcs, views, standing, head, pin, None, splittable, whose,
    )
    .map(|judging| judging.judge(vcs))
}

/// [`judge`] for a member `rwv member split-branch` would give a branch of its own.
pub(crate) fn judge_splittable(
    repo: &RepoPath,
    dir: &Path,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    standing: &Standing,
    (head, pin): (&ResolvedRevisionId, &ResolvedRevisionId),
) -> Option<Judged> {
    judging(repo, dir, vcs, views, standing, head, pin, None, true, None)
        .map(|judging| judging.judge(vcs))
}

/// [`judge`] for a checkout of the workspace at `workspace`, which a landing
/// judges from its source: its choices run there.
#[allow(clippy::too_many_arguments)]
pub(crate) fn judge_elsewhere(
    repo: &RepoPath,
    dir: &Path,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    standing: &Standing,
    head: &ResolvedRevisionId,
    pin: &ResolvedRevisionId,
    workspace: &Path,
) -> Option<Judged> {
    judging(
        repo, dir, vcs, views, standing, head, pin, None, false, None,
    )
    .map(|judging| {
        judging
            .elsewhere(workspace)
            .only_forms(&[Form::C5Lock])
            .by_verb("land")
            .judge(vcs)
    })
}

/// A branch `target` declares, checked out nowhere, beyond `target`'s pin by
/// the commits `beyond` lists: refused as `pin` unpinned, recorded by a lock
/// in a workspace on `target`, which the printed `workweave create` opens.
#[allow(clippy::too_many_arguments)]
pub(crate) fn judge_unpinned_branch(
    repo: &RepoPath,
    dir: &Path,
    vcs: &dyn Vcs,
    branch: &str,
    beyond: &Beyond,
    tip: &ResolvedRevisionId,
    pin: &ResolvedRevisionId,
    target: &str,
) -> Judged {
    State::PinUnpinned
        .of(repo)
        .member()
        .checkout(dir)
        .bind("<m>", repo.as_str())
        .bind("<repo>", repo.as_str())
        .bind("<W>", target)
        .bind("<ww>", target.replace('/', "-"))
        .subject(format!(
            "'{branch}', checked out nowhere and moved by this landing, is at {}, {} beyond \
             {target}'s pin {}",
            tip.id().short(),
            commits_text(beyond.count),
            pin.id().short()
        ))
        .listing(listing(&beyond.unpinned))
        .only_forms(&[Form::OpenWorkweave, Form::C5Lock])
        .by_verb("land")
        .judge(vcs)
}

#[allow(clippy::too_many_arguments)]
fn judging(
    repo: &RepoPath,
    dir: &Path,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    standing: &Standing,
    head: &ResolvedRevisionId,
    pin: &ResolvedRevisionId,
    reset: Option<&crate::feature_sync::ResetOffer>,
    splittable: bool,
    left: Option<&Whose>,
) -> Option<crate::diagnosis::Judging> {
    let judging = |state: State| {
        state
            .of(repo)
            .member()
            .checkout(dir)
            .bind("<m>", repo.as_str())
            .bind("<repo>", repo.as_str())
    };
    let push_branch = push_branch_tip(vcs, views, dir);
    let heads = format!(
        "the checkout's commit {} and the pin {}",
        head.id().short(),
        pin.id().short()
    );
    let facts = |beyond: &Beyond| -> Vec<Fact> {
        beyond
            .held_by
            .iter()
            .map(|lock| Fact {
                kind: FactKind::PinnedBy,
                about: Some(lock.clone()),
            })
            .collect()
    };
    let judged = match standing {
        Standing::At => return None,
        Standing::Behind { by } => judging(State::PinBehind).subject(format!(
            "the checkout's commit {} is {} behind the pin {}",
            head.id().short(),
            commits_text(*by),
            pin.id().short()
        )),
        Standing::Diverged => {
            let mut judging = judging(State::PinDiverged).subject(format!(
                "neither the checkout's commit nor the pin is an ancestor of the other: {heads}"
            ));
            let mut only = vec![ChoiceId::C25];
            judging = judging.bind("<rev>", head.id().as_str());
            if push_branch.is_some() {
                only.push(ChoiceId::C3);
            }
            if let Some(reset) = reset.filter(|r| r.landed(vcs, views, dir, pin.id())) {
                judging = judging.fact(Fact {
                    kind: FactKind::PinLanded,
                    about: Some(reset.landing_branch.clone()),
                });
                if let Some(fact) = reset.patch_fact(vcs, views, dir, head.id()) {
                    judging = judging.fact(fact);
                }
                if reset.runs {
                    only.push(ChoiceId::C22);
                }
            }
            judging.only(&only)
        }
        Standing::Ahead(beyond) => {
            let mut judging = judging(State::PinAhead).subject(format!(
                "the checkout's commit {} is {} beyond the pin {}",
                head.id().short(),
                commits_text(beyond.count),
                pin.id().short()
            ));
            for fact in facts(beyond) {
                judging = judging.fact(fact);
            }
            let judging = judging.without(&[match left {
                Some(_) => ChoiceId::C5,
                None => ChoiceId::FollowCheckout,
            }]);
            match beyond.any_unpushed {
                true => judging,
                false => judging.without(&[ChoiceId::C7]),
            }
        }
        Standing::Unpinned(beyond) => {
            let mut judging = judging(State::PinUnpinned)
                .subject(format!(
                    "the checkout's commit {} is {} beyond the pin {}",
                    head.id().short(),
                    commits_text(beyond.count),
                    pin.id().short()
                ))
                .listing(listing(&beyond.unpinned));
            for fact in facts(beyond) {
                judging = judging.fact(fact);
            }
            judging = judging.bind("<rev>", head.id().as_str());
            let mut only = match left {
                Some(_) => vec![ChoiceId::FollowCheckout],
                None => vec![ChoiceId::C5, ChoiceId::C25],
            };
            if splittable {
                only.push(ChoiceId::SplitMemberBranch);
            }
            if push_branch.as_ref() == Some(pin) {
                only.push(ChoiceId::C3);
            }
            judging.only(&only)
        }
    };
    Some(match left {
        None => judged,
        Some(whose) => judged.fact(Fact {
            kind: FactKind::PinSetBy,
            about: Some(match whose {
                Whose::NobodyCanSay(why) => format!("nobody can say: {why}"),
                Whose::Persons | Whose::Rwvs => "name".to_owned(),
            }),
        }),
    })
}

/// How the checked-out branch's lock holds a pin that sits off the remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Holding {
    /// A feature's lock: the pin is this feature's to publish.
    Feature,
    /// A declared branch's lock: the pin is this branch's to move.
    Declared,
    /// No lock this workspace has checked out holds it.
    NotHeld,
}

/// Whether a remote-tracking branch of any remote of the repo reaches
/// `commit`, as last fetched.
fn reached_by_any_remote(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &ResolvedRevisionId,
) -> anyhow::Result<bool> {
    let store = views.store_handle(vcs, dir)?;
    let view = views.store(vcs, dir)?;
    for recorded in view.recorded_urls() {
        if crate::vcs::reached_by_remote(&store, &view, commit.id(), &recorded.remote)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The live pins of `repo` that no remote-tracking branch of its clone
/// reaches, one line each, listing the locks that hold the pin. `holding`
/// says how the checked-out branch's lock holds a pin, given its commit.
pub(crate) fn off_remote(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    repo: &RepoPath,
    live: &[LivePin],
    holding: impl Fn(&CommitId) -> Holding,
    reset: impl Fn() -> Option<crate::feature_sync::ResetOffer>,
) -> anyhow::Result<Vec<Judged>> {
    if views
        .store(vcs, dir)
        .map(|view| view.recorded_urls())?
        .is_empty()
    {
        return Ok(Vec::new());
    }
    let mut by_commit: BTreeMap<&CommitId, Vec<&LivePin>> = BTreeMap::new();
    for pin in live {
        by_commit.entry(&pin.commit).or_default().push(pin);
    }
    let mut lines = Vec::new();
    for (commit, holders) in by_commit {
        let Some(resolved) = views
            .handle(vcs, dir)
            .and_then(|checkout| checkout.resolve_spelled(&Spelled::in_lock(commit.as_str())))
            .ok()
            .flatten()
        else {
            continue;
        };
        if reached_by_any_remote(vcs, views, dir, &resolved)? {
            continue;
        }
        let mut judging = State::PinOffRemote
            .of(repo)
            .member()
            .checkout(dir)
            .bind("<m>", repo.as_str())
            .subject(commit.short())
            .listing(holders.iter().map(|p| p.held_by.clone()));
        let only: &[ChoiceId] = match holding(commit) {
            Holding::Feature => {
                let squashed = reset().and_then(|r| {
                    let fact = r.patch_fact(vcs, views, dir, commit)?;
                    Some((r, fact))
                });
                match squashed {
                    Some((reset, fact)) => {
                        judging = judging.fact(fact);
                        if reset.runs {
                            &[ChoiceId::C22]
                        } else {
                            &[ChoiceId::C7, ChoiceId::C27]
                        }
                    }
                    None => &[ChoiceId::C7, ChoiceId::C27],
                }
            }
            Holding::Declared => {
                let reached_by_head = views
                    .head(vcs, dir)
                    .ok()
                    .and_then(|head| {
                        views
                            .store_handle(vcs, dir)
                            .and_then(|store| store.history().is_ancestor(resolved.id(), head.id()))
                            .ok()
                    })
                    .unwrap_or(false);
                if reached_by_head {
                    &[ChoiceId::C7]
                } else {
                    &[ChoiceId::C25]
                }
            }
            Holding::NotHeld => &[ChoiceId::C19],
        };
        lines.push(judging.only(only).judge(vcs));
    }
    Ok(lines)
}

/// One change to one ref of a member's clone, as the pin rule judges it.
pub(crate) struct RefChange<'a> {
    pub(crate) branch: &'a BranchRef,
    /// The tip the ref held.
    pub(crate) was: &'a ResolvedRevisionId,
    /// The tip it is given, `None` when it is deleted.
    pub(crate) now: Option<&'a ResolvedRevisionId>,
    /// A restore point holds `was` once the change is made.
    pub(crate) was_backed_up: bool,
}

/// A live pin a ref change would leave reached as the pin rule forbids.
pub(crate) struct Stranded {
    pub(crate) commit: CommitId,
    pub(crate) held_by: Vec<String>,
}

impl Stranded {
    pub(crate) fn line(&self, change: &RefChange<'_>) -> String {
        format!(
            "{} is pinned by {}, and only {} reaches it",
            self.commit.short(),
            self.held_by.join(", "),
            change.branch
        )
    }
}

/// The pin rule for one ref change in the clone at `dir`: each live pin `was`
/// reaches that, after the change, no branch, remote-tracking branch or
/// restore point reaches, or, when a remote-tracking lock holds it and the change is
/// to a remote-tracking branch, no remote-tracking branch reaches. Pins held
/// only by locks `exempt` names do not count.
pub(crate) fn stranded_by(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    live: &[LivePin],
    change: &RefChange<'_>,
    exempt: impl Fn(&LivePin) -> bool,
) -> anyhow::Result<Vec<Stranded>> {
    stranded_by_all(vcs, views, dir, live, std::slice::from_ref(change), exempt)
}

/// [`stranded_by`] for `changes` made together to the clone at `dir`.
pub(crate) fn stranded_by_all(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    live: &[LivePin],
    changes: &[RefChange<'_>],
    exempt: impl Fn(&LivePin) -> bool,
) -> anyhow::Result<Vec<Stranded>> {
    let mut remaining: Vec<(bool, ResolvedRevisionId)> = views
        .store(vcs, dir)
        .map(|view| view.branch_tips())?
        .into_iter()
        .filter(|tip| !changes.iter().any(|change| &tip.branch == change.branch))
        .map(|tip| (tip.branch.is_remote(), tip.tip))
        .collect();
    let mut backups: Vec<ResolvedRevisionId> = views
        .listed_backups(vcs, dir, crate::vcs::RemoteTracking::Counted)?
        .into_iter()
        .map(|listed| listed.backup.tip)
        .collect();
    for change in changes {
        if let Some(now) = change.now {
            remaining.push((change.branch.is_remote(), now.clone()));
        }
        if change.was_backed_up {
            backups.push(change.was.clone());
        }
    }
    let was: Vec<ResolvedRevisionId> = changes.iter().map(|change| change.was.clone()).collect();
    let left = Left {
        refs: remaining,
        backups,
        remote_change: changes.iter().any(|change| change.branch.is_remote()),
    };
    stranded(vcs, views, dir, live, &was, &left, exempt)
}

/// The pin rule for dropping the restore points `dropping` from the clone at `dir`:
/// each live pin one of them reaches that no branch, remote-tracking branch
/// or other restore point does.
pub(crate) fn stranded_by_dropping(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    live: &[LivePin],
    dropping: &[&crate::vcs::Backup],
) -> anyhow::Result<Vec<Stranded>> {
    let refs: Vec<(bool, ResolvedRevisionId)> = views
        .store(vcs, dir)
        .map(|view| view.branch_tips())?
        .into_iter()
        .map(|tip| (tip.branch.is_remote(), tip.tip))
        .collect();
    let backups: Vec<ResolvedRevisionId> = views
        .listed_backups(vcs, dir, crate::vcs::RemoteTracking::Counted)?
        .into_iter()
        .filter(|listed| !dropping.iter().any(|d| d.name == listed.backup.name))
        .map(|listed| listed.backup.tip)
        .collect();
    let was: Vec<ResolvedRevisionId> = dropping.iter().map(|d| d.tip.clone()).collect();
    let left = Left {
        refs,
        backups,
        remote_change: false,
    };
    stranded(vcs, views, dir, live, &was, &left, |_| false)
}

fn ids<'a>(tips: impl IntoIterator<Item = &'a ResolvedRevisionId>) -> Vec<CommitId> {
    tips.into_iter().map(|tip| tip.id().clone()).collect()
}

/// What still reaches commits once a change is made.
struct Left {
    /// Each branch's tip, and whether it is remote-tracking.
    refs: Vec<(bool, ResolvedRevisionId)>,
    backups: Vec<ResolvedRevisionId>,
    /// The change is to a remote-tracking branch.
    remote_change: bool,
}

fn stranded(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    live: &[LivePin],
    was: &[ResolvedRevisionId],
    left: &Left,
    exempt: impl Fn(&LivePin) -> bool,
) -> anyhow::Result<Vec<Stranded>> {
    let mut by_commit: BTreeMap<&CommitId, Vec<&LivePin>> = BTreeMap::new();
    for pin in live.iter().filter(|pin| !exempt(pin)) {
        by_commit.entry(&pin.commit).or_default().push(pin);
    }
    if by_commit.is_empty() {
        return Ok(Vec::new());
    }
    let store = views.store_handle(vcs, dir)?;
    let history = store.history();
    let asked: Vec<CommitId> = by_commit.keys().map(|commit| (*commit).clone()).collect();
    let pinned: Vec<CommitId> = history.held(&asked)?.into_iter().collect();
    let judged: Vec<CommitId> = history.contained(&pinned, &ids(was))?.into_iter().collect();
    let by_ref = history.contained(&judged, &ids(left.refs.iter().map(|(_, tip)| tip)))?;
    let by_remote = match left.remote_change {
        true => {
            let remote = left.refs.iter().filter(|(remote, _)| *remote);
            history.contained(&judged, &ids(remote.map(|(_, tip)| tip)))?
        }
        false => BTreeSet::new(),
    };
    let unreferenced: Vec<CommitId> = judged
        .iter()
        .filter(|commit| !by_ref.contains(*commit))
        .cloned()
        .collect();
    let by_backup = history.contained(&unreferenced, &ids(&left.backups))?;
    let mut stranded = Vec::new();
    for (commit, holders) in by_commit {
        if !judged.contains(commit) {
            continue;
        }
        let by_any = by_ref.contains(commit) || by_backup.contains(commit);
        let remote_clause = left.remote_change && holders.iter().any(|pin| pin.branch.is_remote());
        if !by_any || (remote_clause && !by_remote.contains(commit)) {
            let mut held_by: Vec<String> = holders.iter().map(|pin| pin.held_by.clone()).collect();
            held_by.sort();
            held_by.dedup();
            stranded.push(Stranded {
                commit: commit.clone(),
                held_by,
            });
        }
    }
    Ok(stranded)
}
