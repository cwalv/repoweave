//! A member with no checkout in its place, which the plan makes: a new one, or one
//! whose folder is gone.

use super::screen::Told;
use super::{why_refused, Became};
use crate::alignment::{Aligner, Member};
use crate::manifest::{Role, SubmoduleRecursion};
use crate::plan::linked::{NewCheckout, On};
use crate::plan::snapshot::{said, Snapshot};
use crate::plan::{Commit, Draft};
use crate::vcs::{AtCheckout, CommitId, WriteBit};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, RefAt};
use crate::whose::removal::store_at;
use crate::works_out::{Repo, WorksOut};
use std::collections::BTreeSet;
use std::path::Path;

pub(super) struct Comes {
    new: NewCheckout,
    /// Where the lock pins it, whose branch stands and has to take in what is new.
    pub(super) waits_at: Option<CommitId>,
}

/// What becomes of `member`, of the clone at `home`, as `pin` has it, or why nothing can
/// be made in its place; `None` where that isn't for a plan to say. The next sync takes
/// in `theirs`, the target's pin, where the branch lacks it.
pub(super) fn planned(
    now: &Snapshot<'_>,
    views: &Views,
    by: &dyn WorksOut,
    aligner: &Aligner,
    member: &Member<'_>,
    home: &Path,
    [pin, theirs]: [&CommitId; 2],
) -> anyhow::Result<Option<Result<Became, String>>> {
    let (vcs, entry) = (member.vcs, member.entry);
    let is_own = matches!(entry.role, Role::Owned | Role::Fork);
    let (branch, is_declared) = aligner.wanted(entry.role, entry);
    let store = store_at(vcs, home)?;
    let Some(store) = store.filter(|_| !(is_own && is_declared)) else {
        return Ok(None);
    };
    if let Some(why) = aligner.stand_in(views, member) {
        return Ok(Some(Err(why)));
    }
    let at = CheckoutAt(member.dir.to_path_buf());
    // The writer replaces no record that holds more than it can keep; the aligning after
    // the plan leads the folder back to it.
    let old = vcs.untouched().checkout_at(&at, &store, &BTreeSet::new())?;
    let is_led_back = match old {
        AtCheckout::Nothing(gone) => gone.is_some_and(|gone| gone.has_more.is_some()),
        // By a record that somebody locked.
        AtCheckout::Stays(_) => at.0.symlink_metadata().is_err(),
        AtCheckout::Linked(_) => false,
    };
    if is_led_back {
        return Ok(None);
    }
    let mut waits_at = None;
    let on = match is_own {
        false => On::None(store, pin.clone()),
        true => {
            let branch = BranchAt { store, branch };
            match now.tip(&RefAt::Branch(branch.clone())) {
                Ok(Some(Commit::There(tip))) => {
                    let repo = Repo {
                        views,
                        vcs,
                        dir: home,
                        label: member.path.as_str(),
                        is_project: false,
                    };
                    let settled = by.pin(repo, &tip, Some(pin))?;
                    let history = views.store_handle(vcs, home)?;
                    // One that the clone doesn't have is in no branch of it.
                    let has = |pin| history.history().is_ancestor(pin, &tip);
                    let has_both = [pin, theirs].map(|pin| has(pin).unwrap_or(false));
                    if has_both != [true; 2] || settled != tip {
                        waits_at = Some(settled);
                    }
                    On::Standing(branch)
                }
                Ok(_) => On::New(branch, pin.clone()),
                Err(unread) => return Ok(Some(Err(said(&unread)))),
            }
        }
    };
    let new = NewCheckout {
        at,
        on,
        bit: match entry.role {
            Role::Reference => WriteBit::ReadOnly,
            _ => WriteBit::Writable,
        },
        submodules: entry.recurse_submodules != SubmoduleRecursion::Skip,
    };
    let comes = Comes { new, waits_at };
    let why = why_refused(now.why_not(&comes.new.at, &|draft| comes.put_in(draft)));
    Ok(Some(why.map_or(Ok(Became::Comes(comes)), Err)))
}

impl Comes {
    pub(super) fn put_in(&self, draft: &mut Draft<Commit>) {
        draft.makes_checkout(self.new.clone());
    }

    pub(super) fn told(&self, told: Told, (was, is): (Option<Role>, Role)) -> String {
        match (&self.new.on, &self.waits_at) {
            (On::Standing(on), Some(_)) => told.brought_back_as_it_was(on.branch.as_str()),
            _ => told.aligned(was, is, true),
        }
    }
}
