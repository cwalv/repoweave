//! A member's clone in the primary, or its checkout in a workweave, once the
//! member is off the list. It goes only where nothing is only there; else it
//! stays, and what holds it is told.

use crate::manifest::{ProjectName, RepoKey, RepoPath, WorkweaveId};
use crate::op_state::{journal_linked, LinkedKind, LinkedWrite};
use crate::sync::{JudgedTree, CHANGED_AFTER_JUDGED};
use crate::vcs::{NestedHolds, RunRemoves, Vcs, VcsError, Why};
use crate::views::Views;
use crate::whose::change::{Leaving, RootAt};
use crate::whose::facts::{Facts, Stands};
use crate::whose::removal::{Asked, CheckoutGoes, Removal};
use crate::whose::{judge, said, Hold, Kept, Verdict};
use crate::workspace::{Checkout, WorkspaceContext};
use crate::workweave::{release_checkout, Releaser};
use anyhow::Context;
use std::collections::BTreeSet;
use std::path::Path;

/// What stands in the member's place, judged before the first write.
pub(crate) struct Judged {
    goes: CheckoutGoes,
    stands: Option<Stands>,
    verdict: Verdict,
    /// What holds it, a line for each thing; none where it may go.
    pub(crate) holds: Vec<String>,
    /// What is only in the record of a checkout whose folder is gone.
    recorded: Vec<String>,
    nested: Vec<NestedHolds>,
    is_a_clone: bool,
    tool_outputs: BTreeSet<String>,
    /// As it stood.
    tree: Result<JudgedTree, VcsError>,
}

/// What became of it once its removal was asked for.
pub(crate) enum Taken {
    /// Gone, with these, which are kept nowhere.
    Went(Vec<String>),
    /// It is as it was, for this reason.
    Stays(String),
}

/// What holds the primary's clone of `member`, or a workweave's checkout of it, as
/// it stands now, its remotes told as last fetched. Of its tags those say nothing, so
/// none is told of.
pub(crate) fn holds_as_fetched(
    vcs: &dyn Vcs,
    views: &Views,
    ctx: &WorkspaceContext,
    project: &ProjectName,
    member: &RepoPath,
    leaving: Leaving,
) -> anyhow::Result<Vec<String>> {
    let judged = read(vcs, views, ctx, project, member, leaving, true)?;
    Ok(judged.map(|judged| judged.holds).unwrap_or_default())
}

/// The names of what the tools of the enabled integrations write, which may change in a
/// checkout as it goes.
pub(crate) fn tool_outputs(
    vcs: &dyn Vcs,
    ctx: &WorkspaceContext,
    project: &ProjectName,
) -> BTreeSet<String> {
    let primary = RootAt(ctx.primary_path().to_path_buf());
    let root = RootAt(ctx.active_path().to_path_buf());
    let asked = Asked {
        vcs,
        primary: &primary,
        project,
        workweave: Some(&root),
        feature: None,
        remote_deletes: &Default::default(),
        goes_as_fetched: true,
        answered: None,
    };
    asked.tool_outputs()
}

/// `None` where nothing stands there. Its remotes are asked.
pub(crate) fn judged(
    vcs: &dyn Vcs,
    views: &Views,
    ctx: &WorkspaceContext,
    project: &ProjectName,
    member: &RepoPath,
    leaving: Leaving,
) -> anyhow::Result<Option<Judged>> {
    read(vcs, views, ctx, project, member, leaving, false)
}

fn read(
    vcs: &dyn Vcs,
    views: &Views,
    ctx: &WorkspaceContext,
    project: &ProjectName,
    member: &RepoPath,
    leaving: Leaving,
    as_fetched: bool,
) -> anyhow::Result<Option<Judged>> {
    let primary = RootAt(ctx.primary_path().to_path_buf());
    let root = RootAt(ctx.active_path().to_path_buf());
    let asked = Asked {
        vcs,
        primary: &primary,
        project,
        workweave: matches!(ctx.checkout, Checkout::Workweave { .. }).then_some(&root),
        feature: None,
        remote_deletes: &Default::default(),
        goes_as_fetched: as_fetched,
        answered: None,
    };
    let plan = Removal::of_member(&asked, member, leaving)?;
    let is_a_clone = !plan.clones.is_empty();
    let Some(goes) = plan.clones.iter().chain(&plan.checkouts).next().cloned() else {
        return Ok(None);
    };
    let at = &goes.at.0;
    let tool_outputs = plan.tool_outputs(&asked);
    let store = is_a_clone.then_some(&goes.of);
    let tree = JudgedTree::read(vcs, at, store, &tool_outputs);
    // What cannot be read is told so where it is judged.
    let nested = crate::workweave::stores_in(vcs, at, false)
        .map(|stores| crate::vcs::read_each(vcs, at, &stores))
        .unwrap_or_default();
    let facts = plan.facts(views, &asked);
    let verdict = judge(&facts, &plan.changes(), &Default::default());
    let verdict = verdict
        .into_iter()
        .next()
        .expect("a line for the one thing");
    let record = facts.gone_record.of(&goes.at).ok();
    Ok(Some(Judged {
        holds: holds(&goes, &facts, &verdict),
        stands: facts
            .state
            .of(&goes.at)
            .ok()
            .map(|state| state.stands.clone()),
        verdict,
        recorded: record.map(said::recorded).unwrap_or_default(),
        nested,
        is_a_clone,
        tool_outputs,
        tree,
        goes,
    }))
}

fn holds(goes: &CheckoutGoes, facts: &Facts, verdict: &Verdict) -> Vec<String> {
    let at = &goes.at.0;
    let is_a_persons = |kept: &&Kept| matches!(kept, Kept::Persons(_));
    let persons: Vec<Kept> = verdict
        .kept()
        .iter()
        .filter(is_a_persons)
        .cloned()
        .collect();
    let (by, unknown) = verdict.held().unwrap_or_default();
    let is_inside = |hold: &Hold| matches!(hold, Hold::Inside(..));
    let (inside, of_it): (Vec<Hold>, Vec<Hold>) = by.iter().cloned().partition(is_inside);
    let mut run = RunRemoves::default();
    run.add(at);
    let mut why = said::stays(at, &of_it, unknown);
    why.extend(said::lost(&goes.of, at, &run, &of_it));
    why.extend(said::insides(facts, at, at, &inside));
    why.extend(said::kept(at, &persons));
    why
}

impl Judged {
    /// The line that unlocks it, where it is locked.
    pub(crate) fn unlocks(
        &self,
        vcs: &dyn Vcs,
        ctx: &WorkspaceContext,
        member: &RepoPath,
    ) -> Option<String> {
        let (by, _) = self.verdict.held()?;
        let mut by = by.iter();
        by.find(|hold| matches!(hold, Hold::Locked { .. }))?;
        let clone = ctx.primary_path().join(member.as_path());
        let unlock = crate::vcs::Action::UnlockCheckout("<worktree>");
        let line = crate::vcs::spelled_in(vcs, unlock, &clone);
        let at = crate::path_spelling::shell_word(&self.goes.at.0.to_string_lossy()).into_owned();
        Some(line.replace("<worktree>", &at))
    }

    /// Take away what nothing holds, as a step of the operation whose record is
    /// in `journal_in`.
    pub(crate) fn take(
        self,
        vcs: &dyn Vcs,
        views: &Views,
        ctx: &WorkspaceContext,
        member: &RepoPath,
        journal_in: Option<&Path>,
    ) -> anyhow::Result<Taken> {
        let at = self.goes.at.0.clone();
        let mut went = said::goes(member.as_str(), &at, self.verdict.named());
        match self.stands {
            Some(Stands::Link { .. }) => crate::symlink::remove(&at)
                .with_context(|| format!("failed to remove the link {}", at.display()))?,
            Some(Stands::Missing { .. }) => {
                let holds = match self.recorded.is_empty() {
                    true => String::new(),
                    false => format!(", with {}", self.recorded.join(", ")),
                };
                went.push(format!(
                    "{member}: its folder is gone, and its clone's record of it stays{holds}"
                ));
            }
            _ => {
                let changed = || format!("it {CHANGED_AFTER_JUDGED}");
                let store = self.is_a_clone.then_some(&self.goes.of);
                let now = JudgedTree::read(vcs, &at, store, &self.tool_outputs);
                match (self.tree, now) {
                    (Ok(then), Ok(now)) if then == now => {}
                    (Ok(_), Ok(_)) => return Ok(Taken::Stays(changed())),
                    (Err(e), _) | (_, Err(e)) => {
                        return Ok(Taken::Stays(format!("what could not be read ({e:#})")))
                    }
                }
                let taken = match self.is_a_clone {
                    true => delete(vcs, views, &at, &self.nested),
                    false => release(vcs, views, ctx, member, &at, self.nested, journal_in),
                };
                if let Err(e) = taken {
                    return match e.downcast_ref::<VcsError>().and_then(VcsError::why) {
                        Some(Why::Moved) => Ok(Taken::Stays(changed())),
                        None | Some(Why::Unfinished(_)) => {
                            Err(e.context(format!("removing {} failed", at.display())))
                        }
                        Some(_) => Ok(Taken::Stays(format!("{e:#}"))),
                    };
                }
            }
        }
        Ok(Taken::Went(went))
    }
}

fn delete(vcs: &dyn Vcs, views: &Views, at: &Path, nested: &[NestedHolds]) -> anyhow::Result<()> {
    let stores = crate::workweave::stores_in(vcs, at, false)?;
    crate::vcs::refuse_over_nested(vcs, at, &stores, nested)?;
    let removed = crate::trash::move_out_and_delete(at);
    views.deleted(at);
    Ok(removed?)
}

/// Take the checkout at `at` out of the clone it is linked to, and its
/// workweave's branch there where that has landed.
fn release(
    vcs: &dyn Vcs,
    views: &Views,
    ctx: &WorkspaceContext,
    member: &RepoPath,
    at: &Path,
    nested: Vec<NestedHolds>,
    journal_in: Option<&Path>,
) -> anyhow::Result<()> {
    let store = crate::workweave::store_behind(vcs, views, at);
    let Checkout::Workweave {
        name, dir, project, ..
    } = &ctx.checkout
    else {
        crate::workweave::remove_linked(vcs, views, &store, at, None)?;
        return Ok(());
    };
    let write = || LinkedWrite {
        repo: RepoKey::Member(member.clone()),
        store: store.clone(),
        dir: at.to_path_buf(),
        kind: LinkedKind::Remove,
        done: false,
        kept: Vec::new(),
    };
    let step = journal_in.map(|workspace| journal_linked(workspace, write()));
    let step = step.transpose()?.flatten();
    crate::workweave::require_saved(vcs, views, at, step.as_ref())?;
    let workweave = WorkweaveId {
        project: project.clone(),
        name: name.require(dir.as_path(), project)?.clone(),
    };
    let checkout = crate::workweave::WorkweaveCheckout::of_live_workweave(
        vcs,
        views,
        ctx.primary_path(),
        dir.as_path(),
        &workweave,
        store,
        at.to_path_buf(),
        &member.as_path(),
    )
    .letting_go(nested);
    let releaser = match journal_in {
        Some(_) => Releaser::Prune,
        None => Releaser::Remove,
    };
    let label = member.as_str();
    let kept = release_checkout(vcs, views, &checkout, label, releaser, step.as_ref())?;
    if let (Some(workspace), Some(step)) = (journal_in, &step) {
        crate::op_state::linked_done(workspace, step, kept.as_slice())?;
    }
    Ok(())
}
