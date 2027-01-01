//! A member that no take-in moves, taken to where its role has it: one that is only
//! read to the commit the lock pins it at, one that's owned again to its branch.

use super::screen::Told;
use super::{in_the_way, why_refused, Became, Own};
use crate::alignment::{Aligner, Found, Member, Off, Pin, Plan, Target};
use crate::manifest::{LockFile, Role};
use crate::plan::afterwards::By;
use crate::plan::linked;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft, HeadAt};
use crate::vcs::{spelled_in, Action, CommitId, On, RawRefName, WriteBit};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, RefAt, StoreAt};
use crate::whose::moves;
use crate::whose::removal::store_at;
use crate::works_out::{Repo, WorksOut};
use std::collections::BTreeSet;

enum Goes {
    /// With its branch, or on none as it is.
    Along,
    Over(linked::On),
    /// Only its files change, in whether they can be written.
    Nowhere,
}

pub(super) struct Pinned {
    at: CheckoutAt,
    store: StoreAt,
    head: HeadAt,
    goes: Goes,
    to: CommitId,
    role: Role,
    /// The one it had, where that is another.
    was: Option<Role>,
    /// The branch it leaves with commits that only that has.
    leaves: Option<String>,
    /// Where the lock pins it, as it comes to a branch that isn't at main's pin yet.
    pub(super) is_older: Option<CommitId>,
}

pub(super) fn is_read(role: Role) -> bool {
    !matches!(role, Role::Owned | Role::Fork)
}

fn bit_of(role: Role) -> WriteBit {
    match role {
        Role::Reference => WriteBit::ReadOnly,
        _ => WriteBit::Writable,
    }
}

impl Pinned {
    pub(super) fn put_in(&self, draft: &mut Draft<Commit>) {
        let (at, bit) = (self.at.clone(), bit_of(self.role));
        match &self.goes {
            Goes::Along => {
                let to = Commit::There(self.to.clone());
                let by = match &self.head {
                    HeadAt::Lone(_) => By::Checkout,
                    HeadAt::Branch(_) => By::Merge,
                };
                draft.brings(at.clone(), self.head.clone(), to, bit, &[by]);
            }
            Goes::Over(on) => draft.switches(at.clone(), self.head.clone(), on.clone(), bit),
            Goes::Nowhere => {}
        }
        if self.was.is_some_and(|was| bit_of(was) != bit) {
            draft.has_files(at, self.store.clone(), bit);
        }
    }

    pub(super) fn told(&self, told: Told) -> String {
        let was = self.was.or(Some(self.role));
        let is = told.aligned(was, self.role, false);
        match (&self.leaves, &self.goes) {
            (Some(branch), _) => format!("{is}; your commits stay on branch {branch}"),
            (None, Goes::Over(linked::On::Standing(on))) if self.is_older.is_some() => {
                format!("{is}, {}", told.as_it_was(on.branch.as_str()))
            }
            _ => is,
        }
    }
}

/// What becomes of `member` as `locked` pins it, `None` where a plan has nothing to
/// move. `was` is the role it had, and `had` the commit it was pinned at. Whether an
/// edit is in the way is not the aligner's to say here: it settles what a moved branch
/// left behind before it answers, and a plan writes nothing.
pub(super) fn planned(
    now: &Snapshot<'_>,
    views: &Views,
    by: &dyn WorksOut,
    aligner: &Aligner,
    member: &Member<'_>,
    locked: &LockFile,
    (was, had): (Option<Role>, Option<&CommitId>),
) -> anyhow::Result<Option<Became>> {
    let role = member.entry.role;
    let was = was.filter(|was| *was != role);
    let changes_files = was.is_some_and(|was| bit_of(was) != bit_of(role));
    let on = views.on(member.vcs, member.dir);
    let pin = locked.get_entry(member.path).map(|pin| &pin.version);
    let own = aligner.checked_out();
    let is_there = match &on {
        Err(_) => false,
        Ok(On::Detached { at }) => is_read(role) && pin.is_none_or(|pin| at == pin),
        Ok(On::Branch { name, tip }) => match is_read(role) {
            true => own != Some(name.as_str()) && pin.is_none_or(|pin| tip.as_ref() == Some(pin)),
            false => true,
        },
    };
    if is_there && !changes_files {
        return Ok(None);
    }
    let left = |why: String| {
        let own = Own::default();
        let pins = had.filter(|_| !is_read(role)).cloned();
        Ok(Some(Became::Left { why, pins, own }))
    };
    if let Some(why) = aligner.stand_in(views, member) {
        return left(why);
    }
    let at = CheckoutAt(member.dir.to_path_buf());
    let Some(store) = store_at(member.vcs, member.dir)? else {
        return Ok(None);
    };
    let on = on?;
    let plan = aligner.plan(views, member, Some(locked))?;
    let branch = |name: &RawRefName| BranchAt {
        store: store.clone(),
        branch: name.clone(),
    };
    let (head, stood) = match &on {
        On::Branch { tip: None, .. } => return Ok(None),
        On::Branch {
            name,
            tip: Some(tip),
        } => (HeadAt::from(branch(name)), tip.clone()),
        On::Detached { at } => (HeadAt::Lone(store.clone()), at.clone()),
    };
    let is_on = |name: &str| matches!(&on, On::Branch { name: on, .. } if on.as_str() == name);
    let is_on_own = own.is_some_and(is_on);
    let (goes, to) = match &plan.target {
        _ if is_there => (Goes::Nowhere, stood.clone()),
        Target::Detached { at: pin, .. } if is_on_own => {
            let on = linked::On::None(store.clone(), pin.id().clone());
            (Goes::Over(on), pin.id().clone())
        }
        Target::Detached { at: pin, .. } if matches!(on, On::Detached { .. }) => {
            (Goes::Along, pin.id().clone())
        }
        Target::Branch {
            name,
            fast_forward_to: Some(pin),
            ..
        } if is_on(name.as_str()) => (Goes::Along, pin.id().clone()),
        Target::Branch { name, .. } if is_on_own != (own == Some(name.as_str())) => {
            match comes_onto(branch(name), &plan) {
                Some((on, to)) => (Goes::Over(on), to),
                None => return Ok(None),
            }
        }
        _ => return Ok(None),
    };
    let mut leaves = None;
    if !matches!(goes, Goes::Nowhere) {
        match aligner.standing_of(views, member, &plan)? {
            Off::DetachedUnpushed { commits } => {
                let name = Action::CreateBranch {
                    name: "<name>",
                    at: "<id>",
                };
                let name = spelled_in(member.vcs, name, member.dir);
                return left(format!(
                    "it's on no branch, and no branch has {} of its commits. To keep what is \
                     there, then sync again:\n        {}",
                    commits.len(),
                    name.replace("<id>", stood.as_str())
                ));
            }
            Off::OnBranch { stray, .. } if is_on_own && !stray.is_empty() => {
                leaves = own.map(str::to_owned);
            }
            Off::OnBranch { .. } | Off::DetachedElsewhere => {}
        }
    }
    let has_edits = !views.checkout(member.vcs, member.dir)?.edits.is_empty();
    let on_the_way = moves::judged(member.vcs, member.dir, [&stood, &to], has_edits, None)?;
    if let Some(why) = in_the_way(on_the_way.held, &BTreeSet::new()) {
        return left(why);
    }
    let mut is_older = None;
    if let (Goes::Over(linked::On::Standing(_)), Some(pin)) = (&goes, pin) {
        let store = views.store_handle(member.vcs, member.dir)?;
        if !store.history().is_ancestor(pin, &to)? {
            let repo = Repo {
                views,
                vcs: member.vcs,
                dir: member.dir,
                label: member.path.as_str(),
                is_project: false,
            };
            is_older = Some(by.pin(repo, &to, Some(pin))?);
        }
    }
    // The commits judged above are those the writer holds the checkout to.
    let mut judged = vec![(head.of(&at), stood)];
    if let Goes::Over(linked::On::Standing(branch)) = &goes {
        judged.push((RefAt::Branch(branch.clone()), to.clone()));
    }
    let was = match &goes {
        Goes::Over(_) if is_read(role) => Some(Role::Owned),
        Goes::Over(_) => Some(Role::Reference),
        _ => was,
    };
    let pinned = Pinned {
        at,
        store,
        head,
        goes,
        to,
        role,
        was,
        leaves,
        is_older,
    };
    if let Some(why) = why_refused(now.why_not(&pinned.at, &|draft| pinned.put_in(draft))) {
        return left(why);
    }
    let is_still = |(at, was): &(RefAt, CommitId)| matches!(now.tip(at), Ok(Some(Commit::There(tip))) if tip == *was);
    if !judged.iter().all(is_still) {
        return left("it moved while rwv looked at it".to_owned());
    }
    Ok(Some(Became::Pinned(Box::new(pinned))))
}

/// What a checkout comes to be on that belongs on the branch `at`, and the commit it
/// comes to; `None` where the branch is to come from a remote, or takes in from one of
/// another name.
fn comes_onto(at: BranchAt, plan: &Plan) -> Option<(linked::On, CommitId)> {
    let Target::Branch {
        found,
        fast_forward_to,
        ..
    } = &plan.target
    else {
        return None;
    };
    Some(match (found, fast_forward_to, &plan.pin) {
        (_, Some(pin), _) => {
            let pin = pin.id().clone();
            (linked::On::Forward(at, pin.clone()), pin)
        }
        (Found::Local { tip } | Found::LocalGivenUpstream { tip, .. }, None, _) => {
            (linked::On::Standing(at), tip.id().clone())
        }
        (Found::Nowhere, None, Pin::At(pin)) => {
            let pin = pin.id().clone();
            (linked::On::New(at, pin.clone()), pin)
        }
        _ => return None,
    })
}
