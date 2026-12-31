//! Refs, here and at a remote, records, and config values.

use super::change::{
    Change, ConfigAt, ConfigDeed, RecordAt, RecordDeed, RecordText, RefAt, RefDeed, RemoteBranchAt,
    RemoteDeed, RemoteTipAt, StoreAt, Thing,
};
use super::facts::{AtRemote, CommitAt, EverOurs, Landed, LastWrote, Stands, Written};
use super::{Doubt, Found, Hold, List, Noted, Persons};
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
            RefDeed::MovesForward | RefDeed::Rebased => Ok(()),
            RefDeed::Renamed => {
                let on_it = self.on_ref(at)?;
                for checkout in on_it.checkouts.iter().chain(&on_it.bisecting) {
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
            RefDeed::GoesWithItsNote(note) => {
                let note = Change::Record(RecordAt::Note(note.clone()), RecordDeed::Goes);
                if !self.changes.contains(&note) {
                    found.held.push(Hold::NotRwvs(at.clone()));
                }
                Ok(())
            }
            RefDeed::Goes => match at {
                RefAt::Branch(_) => self.branch_goes(found, at),
                RefAt::RestorePoint { mark, .. } => self.restore_point_goes(found, at, *mark),
                RefAt::Head { .. }
                | RefAt::Tag { .. }
                | RefAt::RemoteCopy(_)
                | RefAt::Other { .. } => {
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
        let pinned = &self.on_ref(at)?.pinned_by;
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
        for (lock, commit) in &self.on_ref(at)?.pinned_by {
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
        let on_it = self.on_ref(at)?;
        for branch in &on_it.landing_into_it {
            let goes_too = self.going.iter().any(
                |thing| matches!(thing, Thing::Ref(RefAt::Branch(at)) if at.branch == *branch),
            );
            if !goes_too {
                found.held.push(Hold::LandsIntoIt(branch.clone()));
            }
        }
        for branch in &on_it.of_its_members {
            let at = RefAt::Branch(branch.clone());
            let mut lines = self.changes.iter();
            let goes = lines.any(|change| {
                matches!(change, Change::Ref(gone, RefDeed::Goes) if *gone == at)
                    && !self.verdict(change).holds()
            });
            if !goes {
                found.held.push(Hold::NamesOneThatStays(branch.clone()));
            }
        }
        for checkout in &on_it.checkouts {
            if !self.going.contains(&Thing::Checkout(checkout.clone())) {
                found.held.push(Hold::StandsOnIt(checkout.clone()));
            }
        }
        for checkout in &on_it.bisecting {
            if !self.going.contains(&Thing::Checkout(checkout.clone())) {
                let bisects = Hold::BisectGoesBackToIt(checkout.clone());
                found.held.push(bisects);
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
                let stays = |change: &Change| self.verdict(change).holds();
                let all_go = its_lines.clone().count() > 0 && !its_lines.any(stays);
                if !all_go {
                    found.held.push(Hold::ItsBranchStays(name.clone()));
                }
            }
            (RecordAt::Checkout(checkout), RecordDeed::Goes) => {
                match self.facts.state.of(checkout)?.stands {
                    Stands::Missing { .. } | Stands::Link { .. } => {
                        self.gone_checkouts_record_goes(found, checkout, false)?;
                    }
                    Stands::CloneInstead { .. } => {
                        found.held.push(Hold::Clone(checkout.clone()));
                    }
                    Stands::Linked { .. }
                    | Stands::LinkedElsewhere { .. }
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
        RefAt::Head { store, .. }
        | RefAt::Tag { store, .. }
        | RefAt::RestorePoint { store, .. }
        | RefAt::Other { store, .. } => store,
    }
}

#[cfg(test)]
mod tests {
    use super::super::change::{BranchAt, Region, RegionAt, Words};
    use super::super::facts::{Facts, OnRef, StartedBy, WrittenBy};
    use super::super::fixture::*;
    use super::super::{Kept, Verdict};
    use super::*;
    use crate::manifest::RepoPath;
    use crate::vcs::{BackupName, RawRefName, RemoteHandle, StoppedKind};
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    fn branch(of: &str) -> RefAt {
        RefAt::Branch(BranchAt {
            store: store(),
            branch: name(of),
        })
    }

    fn change(at: &RefAt, deed: RefDeed) -> Change {
        Change::Ref(at.clone(), deed)
    }

    fn word_for_refs<const N: usize>(refs: [RefAt; N]) -> Words {
        Words {
            refs: refs.into(),
            ..Words::default()
        }
    }

    fn tip_of(kind: HeldKind) -> (HeldAlone, CommitId) {
        let name = "it".to_owned();
        (HeldAlone { kind, name }, commit(COMMIT))
    }

    fn only_held_by(at: &RefAt, kind: HeldKind) -> Facts {
        let mut facts = Facts::default();
        facts
            .only_here
            .read(Thing::Ref(at.clone()), tips([tip_of(kind)]));
        facts.on_ref.read(at.clone(), OnRef::default());
        facts
    }

    fn kept_tip(kind: HeldKind) -> Verdict {
        let (held, id) = tip_of(kind);
        keep([Kept::Persons(Persons::Commit(held, id))])
    }

    fn landed(at: &RefAt) -> Facts {
        let mut facts = Facts::default();
        facts.on_ref.read(at.clone(), OnRef::default());
        facts.landed.read(at.clone(), Landed::Into(name("main")));
        facts
    }

    fn went_into_main(gone: &RefAt) -> Verdict {
        named([Noted::RefGoes {
            gone: gone.clone(),
            into: name("main"),
        }])
    }

    fn not_landed() -> Landed {
        Landed::Not {
            target: name("main"),
            commits: vec![commit(COMMIT)],
        }
    }

    fn not_landed_holds() -> Hold {
        Hold::NotLanded {
            target: name("main"),
            commits: vec![commit(COMMIT)],
        }
    }

    #[test]
    fn a_landed_branch_goes_and_one_that_has_not_is_kept_only_by_the_word() {
        let feat = branch("feat");
        let mut facts = landed(&feat);
        assert_eq!(
            one(&facts, change(&feat, RefDeed::Goes), &no_word()),
            went_into_main(&feat)
        );
        facts.landed.read(feat.clone(), not_landed());
        assert_eq!(
            one(&facts, change(&feat, RefDeed::Goes), &no_word()),
            held([not_landed_holds()])
        );
        assert_eq!(
            one(
                &facts,
                change(&feat, RefDeed::Goes),
                &word_for_refs([feat.clone()])
            ),
            keep([Kept::Persons(Persons::Branch(feat))])
        );
    }

    #[test]
    fn a_branch_others_stand_on_stays_whatever_was_said() {
        let feat = branch("feat");
        let mut facts = landed(&feat);
        let on_it = OnRef {
            beside: BTreeSet::new(),
            of_its_members: Vec::new(),
            landing_into_it: vec![name("child")],
            checkouts: vec![app()],
            bisecting: vec![app()],
            pinned_by: vec![("web-app main".to_owned(), commit(COMMIT))],
        };
        facts.on_ref.read(feat.clone(), on_it);
        assert_eq!(
            one(
                &facts,
                change(&feat, RefDeed::Goes),
                &word_for_refs([feat.clone()])
            ),
            held([
                Hold::PinnedBy {
                    lock: "web-app main".to_owned(),
                    commit: commit(COMMIT)
                },
                Hold::LandsIntoIt(name("child")),
                Hold::StandsOnIt(app()),
                Hold::BisectGoesBackToIt(app()),
            ])
        );
        let on_it = OnRef {
            beside: BTreeSet::from([Thing::Ref(branch("child"))]),
            landing_into_it: vec![name("child")],
            ..OnRef::default()
        };
        facts.on_ref.read(feat.clone(), on_it);
        let child_goes_too = [
            change(&feat, RefDeed::Goes),
            change(&branch("child"), RefDeed::Goes),
        ];
        assert_eq!(
            super::super::judge(&facts, &child_goes_too, &no_word())[0],
            went_into_main(&feat)
        );
    }

    #[test]
    fn a_projects_branch_and_its_record_stay_while_a_branch_of_a_member_does() {
        let of = |place: &str| {
            let store = StoreAt(PathBuf::from(place));
            let branch = name("feat");
            BranchAt { store, branch }
        };
        let (own, app, lib) = (
            of("/w/projects/p/.git"),
            of("/w/app/.git"),
            of("/w/lib/.git"),
        );
        let at = |branch: &BranchAt| RefAt::Branch(branch.clone());
        let mut facts = landed(&at(&own));
        let beside = [&own, &app, &lib].map(|branch| Thing::Ref(at(branch)));
        let on_it = OnRef {
            beside: beside.into(),
            ..OnRef::default()
        };
        for member in [&app, &lib] {
            facts.on_ref.read(at(member), on_it.clone());
            let landed = Landed::Into(name("main"));
            facts.landed.read(at(member), landed);
        }
        let of_its_members = vec![app.clone(), lib.clone()];
        let on_it = OnRef {
            of_its_members,
            ..on_it
        };
        facts.on_ref.read(at(&own), on_it);
        let line = |branch| change(&at(branch), RefDeed::Goes);
        let all = [line(&own), line(&app), line(&lib), branch_record("feat")];
        let judged = |facts: &Facts, list: &[Change]| super::super::judge(facts, list, &no_word());
        let gone = [&own, &app, &lib].map(|branch| went_into_main(&at(branch)));
        assert_eq!(judged(&facts, &all)[..3], gone);
        assert_eq!(judged(&facts, &all)[3], Verdict::Free);

        let stays = |branch: &BranchAt| held([Hold::NamesOneThatStays(branch.clone())]);
        assert_eq!(judged(&facts, &[line(&own), line(&lib)])[0], stays(&app));
        facts.landed.read(at(&lib), not_landed());
        let verdicts = judged(&facts, &all);
        assert_eq!(verdicts[0], stays(&lib));
        assert_eq!(verdicts[1], went_into_main(&at(&app)));
        assert_eq!(verdicts[3], held([Hold::ItsBranchStays(name("feat"))]));
    }

    fn remote_branch() -> RemoteBranchAt {
        RemoteBranchAt {
            store: store(),
            remote: RemoteHandle::new("origin"),
            branch: name("feat"),
        }
    }

    fn tag() -> RefAt {
        RefAt::Tag {
            store: store(),
            tag: name("v1"),
        }
    }

    #[test]
    fn a_commit_only_a_moved_or_pruned_ref_held_is_kept_unasked_as_the_persons() {
        let copy = RefAt::RemoteCopy(remote_branch());
        let foreign = RefAt::Other {
            store: store(),
            spelled: "refs/rwv/pre-op/mine".to_owned(),
        };
        for (at, deed, kind) in [
            (branch("feat"), RefDeed::Moves, HeldKind::Branch),
            (tag(), RefDeed::Moves, HeldKind::Tag),
            (copy.clone(), RefDeed::Moves, HeldKind::RemoteCopy),
            (copy, RefDeed::GivesWay, HeldKind::RemoteCopy),
            (foreign, RefDeed::GivesWay, HeldKind::Unclaimed),
        ] {
            let facts = only_held_by(&at, kind);
            assert_eq!(one(&facts, change(&at, deed), &no_word()), kept_tip(kind));
        }
        let mut held_elsewhere = Facts::default();
        held_elsewhere
            .only_here
            .read(Thing::Ref(branch("feat")), tips([]));
        assert_eq!(
            one(
                &held_elsewhere,
                change(&branch("feat"), RefDeed::Moves),
                &no_word()
            ),
            Verdict::Free
        );
    }

    #[test]
    fn a_branch_that_goes_on_or_is_rebased_is_not_kept_as_if_it_lost_its_commits() {
        let facts = only_held_by(&branch("feat"), HeldKind::Branch);
        for deed in [RefDeed::MovesForward, RefDeed::Rebased] {
            assert_eq!(
                one(&facts, change(&branch("feat"), deed), &no_word()),
                Verdict::Free
            );
        }
    }

    #[test]
    fn a_tag_a_live_lock_pins_stays() {
        let mut facts = only_held_by(&tag(), HeldKind::Tag);
        let on_it = OnRef {
            pinned_by: vec![("web-app main".to_owned(), commit(COMMIT))],
            ..OnRef::default()
        };
        facts.on_ref.read(tag(), on_it);
        let verdict = one(&facts, change(&tag(), RefDeed::Moves), &no_word());
        assert!(matches!(verdict, Verdict::Held { .. }), "{verdict:?}");
    }

    #[test]
    fn what_held_a_first_tip_goes_with_the_note_of_its_operation_and_not_without() {
        let held_by_it = RefAt::Other {
            store: store(),
            spelled: "refs/rwv/pre-op/1/ref/feat".to_owned(),
        };
        let facts = only_held_by(&held_by_it, HeldKind::Unclaimed);
        let note = PathBuf::from("/weave/.rwv-op");
        let goes = change(&held_by_it, RefDeed::GoesWithItsNote(note.clone()));
        assert_eq!(
            one(&facts, goes.clone(), &no_word()),
            held([Hold::NotRwvs(held_by_it)])
        );
        let note = Change::Record(RecordAt::Note(note), RecordDeed::Goes);
        let both = super::super::judge(&facts, &[goes, note], &no_word());
        assert_eq!(both, [Verdict::Free, Verdict::Free]);
    }

    #[test]
    fn a_ref_that_is_not_rwvs_goes_only_by_the_word_and_what_it_held_is_kept() {
        let foreign = RefAt::Other {
            store: store(),
            spelled: "refs/rwv/mine".to_owned(),
        };
        let facts = only_held_by(&foreign, HeldKind::Unclaimed);
        assert_eq!(
            one(&facts, change(&foreign, RefDeed::Goes), &no_word()),
            held([Hold::NotRwvs(foreign.clone())])
        );
        assert_eq!(
            one(
                &facts,
                change(&foreign, RefDeed::Goes),
                &word_for_refs([foreign.clone()])
            ),
            kept_tip(HeldKind::Unclaimed)
        );
    }

    fn restore_point(mark: Option<RestorePointMark>) -> RefAt {
        RefAt::RestorePoint {
            store: store(),
            name: BackupName::new("feat/it"),
            mark,
        }
    }

    #[test]
    fn a_prune_takes_the_restore_points_of_generated_files_and_none_that_alone_holds_a_commit() {
        let generated = restore_point(Some(RestorePointMark::Generated));
        let facts = only_held_by(&generated, HeldKind::Backup);
        assert_eq!(
            one(&facts, change(&generated, RefDeed::Goes), &no_word()),
            named([Noted::RestorePointGoes(generated)])
        );
        for mark in [
            None,
            Some(RestorePointMark::Rebased),
            Some(RestorePointMark::Superseded),
            Some(RestorePointMark::Aborted),
            Some(RestorePointMark::KeptBeforeRestore),
        ] {
            let at = restore_point(mark);
            let facts = only_held_by(&at, HeldKind::Backup);
            let (held_there, id) = tip_of(HeldKind::Backup);
            assert_eq!(
                one(&facts, change(&at, RefDeed::Goes), &no_word()),
                held([Hold::Commit(held_there, id)])
            );
            assert_eq!(
                one(
                    &facts,
                    change(&at, RefDeed::Goes),
                    &word_for_refs([at.clone()])
                ),
                named([Noted::RestorePointGoes(at.clone())])
            );
            let mut held_elsewhere = facts;
            held_elsewhere
                .only_here
                .read(Thing::Ref(at.clone()), tips([]));
            assert_eq!(
                one(&held_elsewhere, change(&at, RefDeed::Goes), &no_word()),
                named([Noted::RestorePointGoes(at)])
            );
        }
    }

    #[test]
    fn the_only_home_of_a_kept_version_needs_a_word_of_its_own() {
        for mark in [RestorePointMark::SetAside, RestorePointMark::Carry] {
            let at = restore_point(Some(mark));
            let facts = only_held_by(&at, HeldKind::Backup);
            let word = word_for_refs([at.clone()]);
            assert_eq!(
                one(&facts, change(&at, RefDeed::Goes), &word),
                held([Hold::OnlyHomeOfAKeptVersion(at.clone())])
            );
            let both = Words {
                only_homes: BTreeSet::from([at.clone()]),
                ..word
            };
            assert_eq!(
                one(&facts, change(&at, RefDeed::Goes), &both),
                named([Noted::RestorePointGoes(at)])
            );
        }
    }

    #[test]
    fn a_restore_point_a_live_lock_needs_stays_whatever_was_said() {
        let at = restore_point(Some(RestorePointMark::Rebased));
        let mut facts = only_held_by(&at, HeldKind::Backup);
        assert_eq!(
            one(&facts, change(&at, RefDeed::GoesWithItsBranch), &no_word()),
            named([Noted::RestorePointGoes(at.clone())])
        );
        let on_it = OnRef {
            pinned_by: vec![("web-app main".to_owned(), commit(COMMIT))],
            ..OnRef::default()
        };
        facts.on_ref.read(at.clone(), on_it);
        for deed in [RefDeed::Goes, RefDeed::GoesWithItsBranch] {
            assert_eq!(
                one(&facts, change(&at, deed), &word_for_refs([at.clone()])),
                held([Hold::PinnedBy {
                    lock: "web-app main".to_owned(),
                    commit: commit(COMMIT)
                }])
            );
        }
    }

    #[test]
    fn a_branch_an_operation_stopped_on_is_not_renamed() {
        let feat = branch("feat");
        let on_it = OnRef {
            checkouts: vec![app()],
            ..OnRef::default()
        };
        let bisecting = OnRef {
            bisecting: vec![app()],
            ..OnRef::default()
        };
        for on_it in [on_it, bisecting] {
            let mut facts = nothing_in_it();
            facts.on_ref.read(feat.clone(), on_it);
            assert_eq!(
                one(&facts, change(&feat, RefDeed::Renamed), &no_word()),
                Verdict::Free
            );
            facts.state.read(app(), stopped(StartedBy::ThePerson));
            assert_eq!(
                one(&facts, change(&feat, RefDeed::Renamed), &no_word()),
                held([Hold::Stopped(StoppedKind::Replay)])
            );
        }
    }

    #[test]
    fn a_landing_asks_about_a_commit_nobody_recorded_unless_the_pin_was_set_by_word() {
        let main = branch("main");
        let pin = RegionAt {
            file: at("rwv.lock"),
            region: Region::Pin(RepoPath::new("local/app").unwrap()),
        };
        let written = Written::Region(pin.clone());
        let built_on = || {
            let tip = commit(NEXT);
            let pin = pin.clone();
            change(&main, RefDeed::BuiltOn { tip, pin })
        };
        let mut facts = Facts::default();
        facts.last_wrote.read(written.clone(), LastWrote::NoRecord);
        facts.on_ref.read(main.clone(), OnRef::default());
        let at_remote = |facts: &mut Facts, answer| {
            let commit = CommitAt {
                store: store(),
                commit: commit(NEXT),
            };
            facts.at_remote.read(commit, answer);
        };
        at_remote(&mut facts, AtRemote::None);
        let verdict = one(&facts, built_on(), &no_word());
        assert!(matches!(verdict, Verdict::Held { .. }), "{verdict:?}");

        facts.last_wrote.read(written.clone(), LastWrote::ByWord);
        assert_eq!(one(&facts, built_on(), &no_word()), Verdict::Free);

        facts.last_wrote.read(written, LastWrote::NoRecord);
        let along = named([Noted::TakenAlong(commit(NEXT))]);
        at_remote(&mut facts, AtRemote::Has(RemoteHandle::new("origin")));
        assert_eq!(one(&facts, built_on(), &no_word()), along);

        at_remote(&mut facts, AtRemote::None);
        let on_it = OnRef {
            pinned_by: vec![("web-app feat".to_owned(), commit(NEXT))],
            ..OnRef::default()
        };
        facts.on_ref.read(main.clone(), on_it);
        assert_eq!(one(&facts, built_on(), &no_word()), along);
    }

    fn remote_tip(tip: &str) -> RemoteTipAt {
        RemoteTipAt {
            branch: remote_branch(),
            tip: commit(tip),
        }
    }

    fn word_for_tip(tip: &str) -> Words {
        Words {
            remote_tips: BTreeSet::from([remote_tip(tip)]),
            ..Words::default()
        }
    }

    fn at_the_remote(deed: RemoteDeed) -> Change {
        Change::RemoteBranch(remote_branch(), deed)
    }

    #[test]
    fn a_tip_that_was_never_ours_is_overwritten_only_by_the_word_that_names_it() {
        let overwritten = || {
            let tip = commit(NEXT);
            let declared = false;
            at_the_remote(RemoteDeed::Overwritten { tip, declared })
        };
        let old_tip_is_kept = keep([Kept::Persons(Persons::RemoteTip(commit(NEXT)))]);
        let mut facts = Facts::default();
        facts.ever_ours.read(remote_tip(NEXT), EverOurs::Yes);
        assert_eq!(one(&facts, overwritten(), &no_word()), old_tip_is_kept);

        let theirs = vec![WrittenBy {
            commit: commit(NEXT),
            summary: "theirs".to_owned(),
            author: "a colleague".to_owned(),
        }];
        for (answer, hold) in [
            (
                EverOurs::No {
                    theirs: theirs.clone(),
                },
                Hold::Theirs(theirs),
            ),
            (EverOurs::CannotTell, Hold::MaybeTheirs(commit(NEXT))),
        ] {
            facts.ever_ours.read(remote_tip(NEXT), answer);
            for word in [no_word(), word_for_tip(COMMIT)] {
                assert_eq!(one(&facts, overwritten(), &word), held([hold.clone()]));
            }
            assert_eq!(
                one(&facts, overwritten(), &word_for_tip(NEXT)),
                old_tip_is_kept
            );
        }
    }

    #[test]
    fn a_declared_branch_is_overwritten_by_no_word() {
        let tip = commit(NEXT);
        let declared = true;
        assert_eq!(
            one(
                &Facts::default(),
                at_the_remote(RemoteDeed::Overwritten { tip, declared }),
                &word_for_tip(NEXT)
            ),
            held([Hold::DeclaredBranch])
        );
        assert_eq!(
            one(
                &Facts::default(),
                at_the_remote(RemoteDeed::MovesForward),
                &no_word()
            ),
            Verdict::Free
        );
    }

    #[test]
    fn a_branch_at_a_remote_goes_landed_or_by_the_word_and_is_then_kept() {
        let copy = RefAt::RemoteCopy(remote_branch());
        let gone = || at_the_remote(RemoteDeed::Goes { tip: commit(NEXT) });
        let mut facts = landed(&copy);
        let on_it = OnRef {
            beside: BTreeSet::from([Thing::RemoteBranch(remote_branch())]),
            ..OnRef::default()
        };
        facts.on_ref.read(copy.clone(), on_it);
        assert_eq!(one(&facts, gone(), &no_word()), went_into_main(&copy));
        facts.landed.read(copy.clone(), not_landed());
        assert_eq!(one(&facts, gone(), &no_word()), held([not_landed_holds()]));
        assert_eq!(
            one(&facts, gone(), &word_for_tip(NEXT)),
            keep([Kept::Persons(Persons::RemoteTip(commit(NEXT)))])
        );
    }

    fn branch_record(of: &str) -> Change {
        let record = RecordAt::Branch {
            project: app(),
            name: RawRefName::new(of),
        };
        Change::Record(record, RecordDeed::Goes)
    }

    #[test]
    fn the_record_of_a_branch_goes_only_with_that_branch() {
        let feat = branch("feat");
        let mut facts = landed(&feat);
        let list = [
            branch_record("feat"),
            branch_record("other"),
            change(&feat, RefDeed::Goes),
        ];
        let stays = |of: &str| held([Hold::ItsBranchStays(name(of))]);
        let verdicts = super::super::judge(&facts, &list, &no_word());
        assert_eq!(verdicts[..2], [Verdict::Free, stays("other")]);

        facts.landed.read(feat, not_landed());
        let verdicts = super::super::judge(&facts, &list, &no_word());
        assert_eq!(verdicts[0], stays("feat"));
    }

    #[test]
    fn a_note_of_rwvs_is_made_again_when_it_does_not_read_and_left_to_a_newer_rwv() {
        let note = RecordAt::Note(PathBuf::from("/w/.rwv-active"));
        let anew = |text| {
            let change = Change::Record(note.clone(), RecordDeed::WrittenAnew(text));
            one(&Facts::default(), change, &no_word())
        };
        assert_eq!(anew(RecordText::Reads), Verdict::Free);
        assert_eq!(
            anew(RecordText::Unreadable),
            named([Noted::RecordMadeAgain(note.clone())])
        );
        assert_eq!(
            anew(RecordText::FromANewerRwv),
            held([Hold::FromANewerRwv(note.clone())])
        );
        let goes = Change::Record(note, RecordDeed::Goes);
        assert_eq!(one(&Facts::default(), goes, &no_word()), Verdict::Free);
    }

    #[test]
    fn a_config_value_that_stands_is_changed_only_where_the_verb_was_asked_to() {
        let value = ConfigAt {
            store: store(),
            key: "merge.rwv-lock.driver".to_owned(),
        };
        let with = |deed| {
            one(
                &Facts::default(),
                Change::Config(value.clone(), deed),
                &no_word(),
            )
        };
        let set = |a_value_stands| ConfigDeed::Set { a_value_stands };
        assert_eq!(with(set(true)), held([Hold::ConfigIsSet(value.clone())]));
        assert_eq!(with(set(false)), Verdict::Free);
        assert_eq!(with(ConfigDeed::AskedFor), Verdict::Free);
        assert_eq!(
            with(ConfigDeed::Repaired),
            named([Noted::ConfigRepaired(value.clone())])
        );
    }
}
