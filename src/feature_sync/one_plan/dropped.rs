//! A member that `rwv.toml` lists no more. In a workweave its checkout goes, but for one
//! in which something is that nothing else has.

use super::screen::{listed, Told};
use super::why_refused;
use crate::feature_sync::Sync;
use crate::git::only_logged;
use crate::left_clone::LeftClone;
use crate::manifest::RepoPath;
use crate::member_removal::{holds_as_fetched, tool_outputs};
use crate::plan::linked::Going;
use crate::plan::snapshot::{checkout_named, Snapshot};
use crate::plan::{Commit, Draft};
use crate::vcs::{RawRefName, Vcs};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, Leaving, RefAt, StoreAt};
use crate::whose::removal::store_at;
use crate::whose::said::only_its_log;
use crate::workspace::WorkspaceContext;
use crate::workweave::landed_in_its_lineage;
use crate::writer::NotWritten;

pub(super) enum Dropped {
    Goes(Goes),
    Stays {
        /// As the sentence about its folder goes on.
        why: String,
        /// The line that removes it all the same.
        removes: Option<String>,
    },
}

pub(super) struct Goes {
    at: CheckoutAt,
    going: Going,
    /// The branch the workweave has of it, and whether that goes too.
    branch: Option<(BranchAt, bool)>,
}

/// What becomes of `member` in the workweave that `sync` runs in.
pub(super) fn planned(
    now: &Snapshot<'_>,
    vcs: &dyn Vcs,
    sync: &Sync<'_>,
    member: &RepoPath,
) -> Dropped {
    let went = goes(now, vcs, sync, member);
    match went.unwrap_or_else(|e| Err(format!(": {e:#}"))) {
        Ok(goes) => Dropped::Goes(goes),
        Err(why) => Dropped::stays(sync.ctx, member, why),
    }
}

fn goes(
    now: &Snapshot<'_>,
    vcs: &dyn Vcs,
    sync: &Sync<'_>,
    member: &RepoPath,
) -> anyhow::Result<Result<Goes, String>> {
    let (ctx, project) = (sync.ctx, &sync.project);
    let home = ctx.primary_path().join(member.as_path());
    let store = store_at(vcs, &home)?.unwrap_or(StoreAt(home));
    let at = CheckoutAt(ctx.active_path().join(member.as_path()));
    // The writer takes what is there as it looks now, so all of it is judged after that.
    let going = now.checkout_that_goes(&at, &store, &tool_outputs(vcs, ctx, project));
    let going = going.map_err(NotWritten::Unread)?;
    crate::test_pause::point("dropped-judged");
    let views = &Views::new();
    let leaving = Leaving::MemberDropped;
    let holds = holds_as_fetched(vcs, views, ctx, project, member, leaving)?;
    let only_there = |holds: &[String]| {
        let holds = listed(holds);
        Ok(Err(format!(", for this is only there: {holds}")))
    };
    if !holds.is_empty() {
        return only_there(&holds);
    }
    // A sync is a feature's, whose branch bears one name in every repo.
    let branch = RawRefName::new(sync.branch.as_str());
    let own = BranchAt { store, branch };
    let of = RefAt::Branch(own.clone());
    let branch = match now.tip(&of).map_err(NotWritten::Unread)? {
        Some(Commit::There(tip)) => {
            let on_it = now.in_use(&of).map_err(NotWritten::Unread)?;
            let mut on_it = on_it.iter().map(checkout_named);
            let is_its_alone = on_it.all(|other| other == checkout_named(&at));
            let has_landed = landed_in_its_lineage(vcs, views, ctx, &member.as_path(), &tip)?;
            Some((own, has_landed && is_its_alone))
        }
        _ => None,
    };
    let goes = Goes { at, going, branch };
    if let Some(why) = why_refused(now.why_not(&goes.at, &|draft| goes.put_in(draft))) {
        return Ok(Err(format!(": {why}")));
    }
    let logged = only_logged(&goes.at.0)?;
    match logged.is_empty() {
        true => Ok(Ok(goes)),
        false => only_there(&[only_its_log("names", &logged)]),
    }
}

impl Goes {
    fn put_in(&self, draft: &mut Draft<Commit>) {
        draft.takes_checkout_away(self.going.clone());
        if let Some((branch, true)) = &self.branch {
            draft.moves(RefAt::Branch(branch.clone()), None);
        }
    }
}

impl Dropped {
    pub(super) fn stays(ctx: &WorkspaceContext, member: &RepoPath, why: String) -> Self {
        let dir = ctx.active_path().join(member.as_path());
        let removes = LeftClone::holding(ctx, member, &dir, Vec::new()).remove;
        Self::Stays { why, removes }
    }

    /// The checkout that goes, `None` for one that stays.
    pub(super) fn goes(&self) -> Option<&CheckoutAt> {
        match self {
            Self::Goes(goes) => Some(&goes.at),
            Self::Stays { .. } => None,
        }
    }

    pub(super) fn put_in(&self, draft: &mut Draft<Commit>) {
        if let Self::Goes(goes) = self {
            goes.put_in(draft);
        }
    }

    pub(super) fn told(&self, told: Told) -> String {
        let (be, stay, stays) = match told.is_done {
            true => ("", "stay", "stays"),
            false => ("would be ", "would stay", "would stay"),
        };
        match self {
            Self::Goes(goes) => {
                let removed = format!("{be}removed: the project no longer lists it");
                match &goes.branch {
                    Some((own, false)) => {
                        format!("{removed}; your commits {stay} on branch {}", own.branch)
                    }
                    _ => removed,
                }
            }
            Self::Stays { why, .. } => {
                format!("the project no longer lists it; its folder {stays}{why}")
            }
        }
    }
}
