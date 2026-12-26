//! Refs, here and at a remote, records, and config values.

use super::change::{
    Change, ConfigAt, ConfigDeed, RecordAt, RecordDeed, RecordText, RefAt, RefDeed, Region,
    RemoteBranchAt, RemoteDeed, RemoteTipAt, StoreAt, Thing,
};
use super::facts::{AtRemote, CommitAt, EverOurs, Landed, LastWrote, Stands, Written};
use super::{Doubt, Found, Hold, List, Noted, Persons, Verdict};
use crate::vcs::{CommitId, HeldAlone, HeldKind, RestorePointMark};

impl List<'_> {
    pub(super) fn reference(
        &self,
        found: &mut Found,
        at: &RefAt,
        deed: &RefDeed,
    ) -> Result<(), Doubt> {
        match deed {
            RefDeed::Moves | RefDeed::GivesWay => {
                if matches!(at, RefAt::Tag { .. }) {
                    self.pins_hold(found, at)?;
                }
                self.commits_only_a_ref_holds(found, at, true)
            }
            RefDeed::Renamed => {
                for checkout in &self.facts.on_ref.of(at)?.checkouts {
                    if let Some(stopped) = &self.facts.state.of(checkout)?.stopped {
                        found.held.push(Hold::Stopped(stopped.operation));
                    }
                }
                Ok(())
            }
            RefDeed::BuiltOn { tip, pin } => {
                let pin = Written::Region(pin.clone());
                if *self.facts.last_wrote.of(&pin)? == LastWrote::ByWord {
                    return Ok(());
                }
                self.commit_nobody_recorded(found, at, tip)
            }
            RefDeed::GoesWithItsBranch => {
                self.pins_hold(found, at)?;
                found.named.push(Noted::RestorePointGoes(at.clone()));
                Ok(())
            }
            RefDeed::Goes => match at {
                RefAt::Branch(_) => self.branch_goes(found, at),
                RefAt::RestorePoint { mark, .. } => self.restore_point_goes(found, at, *mark),
                RefAt::Tag { .. } | RefAt::RemoteCopy(_) | RefAt::Other { .. } => {
                    if self.words.refs.contains(at) {
                        self.commits_only_a_ref_holds(found, at, true)
                    } else {
                        found.held.push(Hold::NotRwvs(at.clone()));
                        Ok(())
                    }
                }
            },
        }
    }

    fn commits_only_a_ref_holds(
        &self,
        found: &mut Found,
        at: &RefAt,
        let_go: bool,
    ) -> Result<(), Doubt> {
        for (held, commit) in &self.only_here(&Thing::Ref(at.clone()))?.tips {
            found.persons(
                let_go,
                Persons::Commit(held.clone(), commit.clone()),
                Hold::Commit(held.clone(), commit.clone()),
            );
        }
        Ok(())
    }

    fn commit_nobody_recorded(
        &self,
        found: &mut Found,
        at: &RefAt,
        tip: &CommitId,
    ) -> Result<(), Doubt> {
        let pinned = &self.facts.on_ref.of(at)?.pinned_by;
        if pinned.iter().any(|(_, commit)| commit == tip) {
            found.named.push(Noted::TakenAlong(tip.clone()));
            return Ok(());
        }
        let commit = CommitAt {
            store: store_of(at).clone(),
            commit: tip.clone(),
        };
        let held = HeldAlone {
            kind: HeldKind::Branch,
            name: at.to_string(),
        };
        match self.facts.at_remote.of(&commit)? {
            AtRemote::Has(_) => found.named.push(Noted::TakenAlong(tip.clone())),
            AtRemote::None => found.held.push(Hold::Commit(held, tip.clone())),
            AtRemote::NoAnswer(remotes) => found.held.push(Hold::Unconfirmed {
                held,
                commit: tip.clone(),
                no_answer: remotes.clone(),
            }),
        }
        Ok(())
    }

    fn pins_hold(&self, found: &mut Found, at: &RefAt) -> Result<(), Doubt> {
        for (lock, commit) in &self.facts.on_ref.of(at)?.pinned_by {
            found.held.push(Hold::PinnedBy {
                lock: lock.clone(),
                commit: commit.clone(),
            });
        }
        Ok(())
    }

    /// What others stand on stays whatever was said.
    fn branch_goes(&self, found: &mut Found, at: &RefAt) -> Result<(), Doubt> {
        self.pins_hold(found, at)?;
        let on_it = self.facts.on_ref.of(at)?;
        for branch in &on_it.landing_into_it {
            let goes_too = self.going.iter().any(
                |thing| matches!(thing, Thing::Ref(RefAt::Branch(at)) if at.branch == *branch),
            );
            if !goes_too {
                found.held.push(Hold::LandsIntoIt(branch.clone()));
            }
        }
        for checkout in &on_it.checkouts {
            if !self.going.contains(&Thing::Checkout(checkout.clone())) {
                found.held.push(Hold::StandsOnIt(checkout.clone()));
            }
        }
        match self.facts.landed.of(at)? {
            Landed::Into(into) => found.named.push(Noted::RefGoes {
                gone: at.clone(),
                into: into.clone(),
            }),
            Landed::Not { target, commits } => found.persons(
                self.words.refs.contains(at),
                Persons::Branch(at.clone()),
                Hold::NotLanded {
                    target: target.clone(),
                    commits: commits.clone(),
                },
            ),
        }
        Ok(())
    }

    fn restore_point_goes(
        &self,
        found: &mut Found,
        at: &RefAt,
        mark: Option<RestorePointMark>,
    ) -> Result<(), Doubt> {
        self.pins_hold(found, at)?;
        let is_only_home = matches!(
            mark,
            Some(RestorePointMark::SetAside | RestorePointMark::Carry)
        );
        if is_only_home && !self.words.only_homes.contains(at) {
            found.held.push(Hold::OnlyHomeOfAKeptVersion(at.clone()));
        } else if mark != Some(RestorePointMark::Generated) && !self.words.refs.contains(at) {
            self.commits_only_a_ref_holds(found, at, false)?;
        }
        found.named.push(Noted::RestorePointGoes(at.clone()));
        Ok(())
    }

    pub(super) fn remote_branch(
        &self,
        found: &mut Found,
        at: &RemoteBranchAt,
        deed: &RemoteDeed,
    ) -> Result<(), Doubt> {
        let tip_at = |tip: &CommitId| RemoteTipAt {
            branch: at.clone(),
            tip: tip.clone(),
        };
        match deed {
            RemoteDeed::MovesForward => Ok(()),
            RemoteDeed::Overwritten { declared: true, .. } => {
                found.held.push(Hold::DeclaredBranch);
                Ok(())
            }
            RemoteDeed::Overwritten {
                tip,
                declared: false,
            } => {
                let word = self.words.remote_tips.contains(&tip_at(tip));
                let kept = Persons::RemoteTip(tip.clone());
                match self.facts.ever_ours.of(&tip_at(tip))? {
                    EverOurs::Yes => found.keep(kept),
                    EverOurs::No { theirs } => {
                        found.persons(word, kept, Hold::Theirs(theirs.clone()));
                    }
                    EverOurs::CannotTell => {
                        found.persons(word, kept, Hold::MaybeTheirs(tip.clone()));
                    }
                }
                Ok(())
            }
            RemoteDeed::Goes { tip } => {
                let copy = RefAt::RemoteCopy(at.clone());
                self.pins_hold(found, &copy)?;
                match self.facts.landed.of(&copy)? {
                    Landed::Into(into) => found.named.push(Noted::RefGoes {
                        gone: copy,
                        into: into.clone(),
                    }),
                    Landed::Not { target, commits } => found.persons(
                        self.words.remote_tips.contains(&tip_at(tip)),
                        Persons::RemoteTip(tip.clone()),
                        Hold::NotLanded {
                            target: target.clone(),
                            commits: commits.clone(),
                        },
                    ),
                }
                Ok(())
            }
        }
    }

    pub(super) fn record(
        &self,
        found: &mut Found,
        at: &RecordAt,
        deed: RecordDeed,
    ) -> Result<(), Doubt> {
        match (at, deed) {
            (_, RecordDeed::WrittenAnew(RecordText::Reads)) => {}
            (_, RecordDeed::WrittenAnew(RecordText::Unreadable)) => {
                found.named.push(Noted::RecordMadeAgain(at.clone()));
            }
            (_, RecordDeed::WrittenAnew(RecordText::FromANewerRwv)) => {
                found.held.push(Hold::FromANewerRwv(at.clone()));
            }
            (RecordAt::Note(_), RecordDeed::Goes) => {}
            (RecordAt::Branch { name, .. }, RecordDeed::Goes) => {
                let mut its_lines = self.changes.iter().filter(|change| {
                    matches!(change, Change::Ref(RefAt::Branch(branch), RefDeed::Goes)
                        if branch.branch == *name)
                });
                let stays = |change: &Change| {
                    matches!(
                        self.verdict(change),
                        Verdict::Held { .. } | Verdict::Unknown(_)
                    )
                };
                let all_go = its_lines.clone().count() > 0 && !its_lines.any(stays);
                if !all_go {
                    found.held.push(Hold::ItsBranchStays(name.clone()));
                }
            }
            (RecordAt::Checkout(checkout), RecordDeed::Goes) => {
                match self.facts.state.of(checkout)?.stands {
                    Stands::Missing { .. } | Stands::Link { .. } => {
                        self.gone_checkouts_record_goes(found, checkout)?;
                    }
                    Stands::CloneInstead { .. } => {
                        found.held.push(Hold::Clone(checkout.clone()));
                    }
                    Stands::Linked { .. }
                    | Stands::HomeOf { .. }
                    | Stands::StoreGone { .. }
                    | Stands::NoRepository => {
                        found.held.push(Hold::StillStands(checkout.clone()));
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn config(&self, found: &mut Found, at: &ConfigAt, deed: ConfigDeed) {
        match deed {
            ConfigDeed::Set {
                a_value_stands: true,
            } => found.held.push(Hold::ConfigIsSet(at.clone())),
            ConfigDeed::Set {
                a_value_stands: false,
            }
            | ConfigDeed::AskedFor => {}
            ConfigDeed::Repaired => found.named.push(Noted::ConfigRepaired(at.clone())),
        }
    }
}

fn store_of(at: &RefAt) -> &StoreAt {
    match at {
        RefAt::Branch(branch) => &branch.store,
        RefAt::RemoteCopy(branch) => &branch.store,
        RefAt::Tag { store, .. }
        | RefAt::RestorePoint { store, .. }
        | RefAt::Other { store, .. } => store,
    }
}
