//! Whose a thing is, and what becomes of it when a verb is about to change it
//! or take it away.
//!
//! [`judge`] works on what was read beforehand and does nothing itself: no
//! file, no process, no network, no clock. Whether a verb then stops over a
//! thing that is held, or leaves that one thing and goes on, is the verb's to
//! say.

pub mod change;
pub mod facts;
mod files;
pub(crate) mod moves;
mod names;
pub(crate) mod notes;
#[cfg(test)]
mod on_disk;
pub mod parts;
pub(crate) mod pins;
pub mod readers;
pub(crate) mod regions;
pub mod removal;
mod repositories;
pub(crate) mod said;
pub mod stores;
pub(crate) mod tools;
pub(crate) mod turned_off;
pub mod weave;

use crate::vcs::{CommitId, HeldAlone, RawRefName, RestorePointMark, StoppedKind};
use change::{
    BranchAt, Change, CheckoutAt, ConfigAt, EntryAt, PathAt, RefAt, RegionAt, StoreAt, Thing, Words,
};
use facts::{
    unread, Fact, Facts, GoneRecord, ListedBy, OnRef, OnlyHere, OwnInStore, PlaceOf, RootEntry,
    Silent, Unread, WhyUnread, WrittenBy,
};
use std::collections::BTreeSet;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// rwv's own, or held by a commit, or nothing there.
    Free,
    /// It goes on, and the output says so.
    Named(Vec<Noted>),
    /// What is in `kept` goes into a restore point first.
    Keep { kept: Vec<Kept>, named: Vec<Noted> },
    /// A person's, and nobody said the word for it.
    Held { by: Vec<Hold>, unknown: Vec<Doubt> },
    /// As held, for nothing says it isn't a person's.
    Unknown(Vec<Doubt>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Doubt {
    Unread(Unread),
    /// This can be left alone by itself, and the list has no line for it.
    NotListed(Thing),
}

/// What the output has to say although nothing is kept or held for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Noted {
    IgnoredGoes(PathAt),
    CloneGoes(CheckoutAt),
    LinkGoes {
        at: PathBuf,
        to: PathBuf,
    },
    EntryGoes(EntryAt),
    OwnInStoreGoes(OwnInStore),
    /// Commits only the log of a store that goes names.
    LoggedGo(Vec<CommitId>),
    /// Names of its own that a store that goes had for what another keeps.
    TagsGo(Vec<String>),
    /// So many tags of a store that goes that a remote may have which was not
    /// asked.
    UnaskedTagsGo(usize),
    /// The clone whose checkout goes, and which keeps its record of it.
    CloneElsewhere(StoreAt),
    /// By the person's word, and no store stays that could keep it.
    GoesForGood(Persons),
    EntryGoesForGood(EntryAt),
    RecordGoes(CheckoutAt),
    RefGoes {
        gone: RefAt,
        into: RawRefName,
    },
    RestorePointGoes(RefAt),
    StaysUncommitted(PathAt),
    StaysWritable(PathAt),
    RegionStays(RegionAt),
    SubmoduleStays(CheckoutAt),
    FolderMissing(CheckoutAt),
    PinGoes(RegionAt),
    PinFollows {
        pin: RegionAt,
        to: CommitId,
    },
    TakenAlong(CommitId),
    RecordMadeAgain(change::RecordAt),
    ConfigRepaired(ConfigAt),
}

/// What a restore point takes in before it goes. A clone is no variant of it:
/// a restore point can't hold one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    GeneratedFile(PathAt),
    Region(RegionAt),
    Persons(Persons),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Persons {
    Edit(PathAt),
    /// A staged text that neither the commit nor the file has.
    StagedText(PathAt),
    Ignored(PathAt),
    Commit(HeldAlone, CommitId),
    Branch(RefAt),
    RemoteTip(CommitId),
    /// What the record of a checkout holds whose folder is gone.
    Record(CheckoutAt),
}

impl Verdict {
    /// Whether the thing stays as it is.
    pub(crate) fn holds(&self) -> bool {
        self.held().is_some()
    }

    /// What holds it, and what nobody can say, where it stays as it is.
    pub(crate) fn held(&self) -> Option<(&[Hold], &[Doubt])> {
        match self {
            Self::Held { by, unknown } => Some((by, unknown)),
            Self::Unknown(unknown) => Some((&[], unknown)),
            Self::Free | Self::Named(_) | Self::Keep { .. } => None,
        }
    }

    pub(crate) fn kept(&self) -> &[Kept] {
        match self {
            Self::Keep { kept, .. } => kept,
            _ => &[],
        }
    }

    pub(crate) fn named(&self) -> &[Noted] {
        match self {
            Self::Named(named) | Self::Keep { named, .. } => named,
            _ => &[],
        }
    }
}

impl Kept {
    /// The mark of its restore point, which lets a prune take it. A region is
    /// changed by a person, never by a tool.
    pub fn mark(&self) -> Option<RestorePointMark> {
        match self {
            Self::GeneratedFile(_) => Some(RestorePointMark::Generated),
            Self::Region(_) | Self::Persons(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hold {
    Edit {
        at: PathAt,
        seen: Seen,
    },
    Ignored(PathAt),
    Region(RegionAt),
    /// A person set it to a commit, by a verb or by hand.
    Pin(RegionAt),
    /// It has both sides of a conflict.
    Unsettled(PathAt),
    /// A tool's file that rwv didn't write in this run, or that was changed
    /// before it did.
    ChangedBefore(PathAt),
    Entry(EntryAt, RootEntry),
    Clone(CheckoutAt),
    /// It belongs to this other clone, in which rwv writes nothing.
    LinkedElsewhere {
        at: CheckoutAt,
        store: StoreAt,
    },
    Link {
        at: CheckoutAt,
        to: PathBuf,
    },
    NoRepository(CheckoutAt),
    StoreGone(StoreAt),
    FolderMissing(CheckoutAt),
    StillStands(CheckoutAt),
    Commit(HeldAlone, CommitId),
    /// What only this repository inside the thing holds.
    Inside(CheckoutAt, Vec<Hold>),
    /// Nobody can say whether these remotes have it.
    Unconfirmed {
        held: HeldAlone,
        commit: CommitId,
        no_answer: Vec<Silent>,
    },
    PlaceOf(PlaceOf),
    Locked {
        reason: String,
    },
    Stopped(StoppedKind),
    UsedByAnotherProcess,
    OwnInStore(OwnInStore),
    /// The verb was typed for something else, and this store goes only by one
    /// that names it.
    StoreNotNamed(StoreAt),
    StandsOnIt(CheckoutAt),
    BisectGoesBackToIt(CheckoutAt),
    BorrowsFromIt(PathBuf),
    ListedBy(ListedBy),
    /// Git itself says the files stand where the person put them.
    MovedByThePerson,
    /// No log says where the files stand.
    NoLog,
    OnABranch(RawRefName),
    NotLanded {
        target: RawRefName,
        commits: Vec<CommitId>,
    },
    LandsIntoIt(RawRefName),
    /// This branch of a member stays, and only the project's names it.
    NamesOneThatStays(BranchAt),
    PinnedBy {
        lock: String,
        commit: CommitId,
    },
    OnlyHomeOfAKeptVersion(RefAt),
    NotRwvs(RefAt),
    DeclaredBranch,
    Theirs(Vec<WrittenBy>),
    /// No log or restore point says whether it was ever ours.
    MaybeTheirs(CommitId),
    /// The branch it's the record of stays, or isn't in the list.
    ItsBranchStays(RawRefName),
    FromANewerRwv(change::RecordAt),
    ConfigIsSet(ConfigAt),
}

/// How git sees an edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    Changed,
    Untracked,
    Hidden,
}

/// One verdict for each change, in order.
pub fn judge(facts: &Facts, changes: &[Change], words: &Words) -> Vec<Verdict> {
    let list = List {
        facts,
        words,
        changes,
        listed: changes.iter().map(Change::thing).collect(),
        going: changes
            .iter()
            .filter(|c| c.lets_go())
            .map(Change::thing)
            .collect(),
    };
    changes.iter().map(|change| list.verdict(change)).collect()
}

impl From<Unread> for Doubt {
    fn from(unread: Unread) -> Self {
        Self::Unread(unread)
    }
}

#[derive(Debug, Default)]
struct Found {
    unknown: Vec<Doubt>,
    held: Vec<Hold>,
    kept: Vec<Kept>,
    named: Vec<Noted>,
}

impl Found {
    fn verdict(self) -> Verdict {
        if !self.held.is_empty() {
            Verdict::Held {
                by: self.held,
                unknown: self.unknown,
            }
        } else if !self.unknown.is_empty() {
            Verdict::Unknown(self.unknown)
        } else if !self.kept.is_empty() {
            Verdict::Keep {
                kept: self.kept,
                named: self.named,
            }
        } else if !self.named.is_empty() {
            Verdict::Named(self.named)
        } else {
            Verdict::Free
        }
    }

    /// One part that can't be read doesn't hide what the others say.
    fn note(&mut self, part: Result<(), Doubt>) {
        self.unknown.extend(part.err());
    }

    /// What was found of the repository `at` inside this thing.
    fn note_inside(&mut self, at: &CheckoutAt, its: Found) {
        self.unknown.extend(its.unknown);
        self.kept.extend(its.kept);
        self.named.extend(its.named);
        if !its.held.is_empty() {
            self.held.push(Hold::Inside(at.clone(), its.held));
        }
    }

    fn keep(&mut self, persons: Persons) {
        self.kept.push(Kept::Persons(persons));
    }

    fn persons(&mut self, let_go: bool, kept: Persons, held: Hold) {
        if let_go {
            self.keep(kept);
        } else {
            self.held.push(held);
        }
    }

    /// As [`Self::persons`], where no store stays that could keep it.
    fn persons_for_good(&mut self, let_go: bool, gone: Persons, held: Hold) {
        if let_go {
            self.named.push(Noted::GoesForGood(gone));
        } else {
            self.held.push(held);
        }
    }
}

struct List<'a> {
    facts: &'a Facts,
    words: &'a Words,
    changes: &'a [Change],
    listed: BTreeSet<Thing>,
    going: BTreeSet<Thing>,
}

impl List<'_> {
    fn verdict(&self, change: &Change) -> Verdict {
        let mut found = Found::default();
        let whole = match change {
            Change::Path(at, deed) => self.path(&mut found, at, deed),
            Change::Region(at, deed) => self.region(&mut found, at, deed),
            Change::Entry(at, deed) => self.entry(&mut found, at, *deed),
            Change::Checkout(at, deed) => self.checkout(&mut found, at, deed),
            Change::Store(at, deed) => self.store(&mut found, at, deed),
            Change::Inside(at, deed) => self.inside(&mut found, at, deed),
            Change::Ref(at, deed) => self.reference(&mut found, at, deed),
            Change::RemoteBranch(at, deed) => self.remote_branch(&mut found, at, deed),
            Change::Record(at, deed) => self.record(&mut found, at, *deed),
            Change::Config(at, deed) => {
                self.config(&mut found, at, *deed);
                Ok(())
            }
        };
        found.note(whole);
        found.verdict()
    }

    fn needs_a_line(&self, found: &mut Found, thing: Thing) {
        if !self.listed.contains(&thing) {
            found.unknown.push(Doubt::NotListed(thing));
        }
    }

    /// What only `this` holds, read with everything in mind that goes with it.
    fn only_here(&self, this: &Thing) -> Result<&OnlyHere, Doubt> {
        let only_here = self.facts.only_here.of(this)?;
        self.asked_beside_all::<OnlyHere>(this, this, &only_here.beside)?;
        Ok(only_here)
    }

    fn gone_record(&self, at: &CheckoutAt) -> Result<&GoneRecord, Doubt> {
        let record = self.facts.gone_record.of(at)?;
        let its_record = Thing::Record(change::RecordAt::Checkout(at.clone()));
        let mut beside = record.beside.clone();
        beside.insert(its_record);
        self.asked_beside_all::<GoneRecord>(at, &Thing::Checkout(at.clone()), &beside)?;
        Ok(record)
    }

    fn on_ref(&self, at: &RefAt) -> Result<&OnRef, Doubt> {
        let on_it = self.facts.on_ref.of(at)?;
        self.asked_beside_all::<OnRef>(at, &Thing::Ref(at.clone()), &on_it.beside)?;
        Ok(on_it)
    }

    fn asked_beside_all<F: Fact>(
        &self,
        of: &F::Of,
        this: &Thing,
        beside: &BTreeSet<Thing>,
    ) -> Result<(), Doubt> {
        let not_counted_on = |thing: &&Thing| *thing != this && !beside.contains(*thing);
        match self.going.iter().find(not_counted_on) {
            Some(thing) => {
                let why = WhyUnread::AskedWithout(thing.clone());
                Err(unread::<F>(of, why).into())
            }
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod fixture {
    use super::change::*;
    use super::facts::*;
    use super::*;
    use crate::tree_path::TreePath;
    use std::collections::BTreeMap;

    pub(super) const COMMIT: &str = "1111111111111111111111111111111111111111";
    pub(super) const NEXT: &str = "2222222222222222222222222222222222222222";

    pub(super) fn commit(id: &str) -> CommitId {
        CommitId::parse(id).unwrap()
    }

    pub(super) fn name(name: &str) -> RawRefName {
        RawRefName::new(name)
    }

    /// The checkout most tests ask about, linked to [`store`].
    pub(super) fn app() -> CheckoutAt {
        CheckoutAt(PathBuf::from("/w/feat/app"))
    }

    pub(super) fn store() -> StoreAt {
        StoreAt(PathBuf::from("/w/app/.git"))
    }

    pub(super) fn at(path: &str) -> PathAt {
        PathAt::new(&app(), TreePath::of_text(path))
    }

    pub(super) fn part(path: &str, region: Region) -> RegionAt {
        RegionAt {
            file: at(path),
            region,
        }
    }

    pub(super) fn members() -> Region {
        Region::Managed("members".to_owned())
    }

    pub(super) fn text(content: &str) -> Text {
        Text {
            kind: TextKind::File,
            digest: Digest::of(content.as_bytes()),
        }
    }

    /// `""` where nothing stands.
    pub(super) fn versions(committed: &str, staged: &str, file: &str) -> Versions {
        let some = |content: &str| (!content.is_empty()).then(|| text(content));
        Versions {
            committed: some(committed),
            staged: some(staged).map_or(Staged::Nothing, Staged::Text),
            file: some(file),
        }
    }

    pub(super) fn whole(committed: &str, staged: &str, file: &str) -> PathTexts {
        PathTexts::Compared {
            hidden: false,
            versions: Parts::Whole(versions(committed, staged, file)),
        }
    }

    pub(super) fn split(region: Region, rwvs: Versions, rest: Versions) -> PathTexts {
        PathTexts::Compared {
            hidden: false,
            versions: Parts::Split {
                rwvs: BTreeMap::from([(region, rwvs)]),
                rest,
            },
        }
    }

    pub(super) fn ignored() -> PathTexts {
        PathTexts::Ignored { tool_output: false }
    }

    pub(super) fn differing<const N: usize>(paths: [(&str, PathTexts); N]) -> Texts {
        Texts::of_the_whole_checkout(paths.map(|(p, t)| (TreePath::of_text(p), t)).into())
    }

    pub(super) fn state(stands: Stands) -> CheckoutState {
        CheckoutState {
            stands,
            locked: None,
            stopped: None,
            on: Some(name("feat")),
            used_by_another_process: false,
        }
    }

    pub(super) fn linked() -> CheckoutState {
        state(Stands::Linked { store: store() })
    }

    pub(super) fn stopped(started_by: StartedBy) -> CheckoutState {
        CheckoutState {
            stopped: Some(StoppedIn {
                operation: StoppedKind::Replay,
                started_by,
                branches_held: vec![name("feat")],
                is_of_the_checkout: false,
            }),
            ..linked()
        }
    }

    pub(super) fn folder(at: &CheckoutAt) -> Folder {
        Folder(at.0.clone())
    }

    /// Every question a linked checkout is asked when it goes, each answered
    /// with nothing there.
    pub(super) fn nothing_in_it() -> Facts {
        let mut facts = Facts::default();
        facts.leads.read(folder(&app()), Leads::WhereItStands);
        facts.state.read(app(), linked());
        facts.texts.read(app(), differing([]));
        facts.branch_moved.read(app(), BranchMoved::No);
        facts
            .inside
            .read(folder(&app()), RepositoriesInside::default());
        facts
            .only_here
            .read(Thing::Checkout(app()), OnlyHere::default());
        facts
    }

    pub(super) fn holding<const N: usize>(paths: [(&str, PathTexts); N]) -> Facts {
        let mut facts = nothing_in_it();
        for (path, _) in &paths {
            nobody_generates(&mut facts, path);
        }
        facts.texts.read(app(), differing(paths));
        facts
    }

    pub(super) fn nobody_generates(facts: &mut Facts, path: &str) {
        let file = Written::File(at(path));
        facts.would_write.read(file, WouldWrite::Nothing);
    }

    /// rwv last wrote `last` there, and only the tool can say what it would
    /// write now.
    pub(super) fn generates(
        facts: &mut Facts,
        what: Written,
        integration: Integration,
        last: Option<&str>,
    ) {
        let would = WouldWrite::Generated {
            integration,
            now: None,
        };
        facts.would_write.read(what.clone(), would);
        let last = last.map_or(LastWrote::NoRecord, |last| {
            LastWrote::Content(Digest::of(last.as_bytes()))
        });
        facts.last_wrote.read(what, last);
    }

    pub(super) fn brings(from: &str, to: &str) -> Brings {
        let some = |content: &str| (!content.is_empty()).then(|| text(content));
        Brings {
            from: some(from),
            to: some(to),
        }
    }

    pub(super) fn writes(facts: &mut Facts, path: &str, parts: Parts<Brings>, stands: Standing) {
        writes_in(facts, &app(), [(path, parts)], []);
        facts.standing.read(at(path), stands);
    }

    pub(super) fn writes_in<const N: usize, const S: usize>(
        facts: &mut Facts,
        checkout: &CheckoutAt,
        paths: [(&str, Parts<Brings>); N],
        submodules: [&str; S],
    ) {
        facts.writes.read(
            checkout.clone(),
            Writes {
                from: commit(COMMIT),
                to: commit(NEXT),
                paths: paths.map(|(p, b)| (TreePath::of_text(p), b)).into(),
                submodules: submodules.map(TreePath::of_text).into(),
            },
        );
    }

    pub(super) fn no_word() -> Words {
        Words::default()
    }

    pub(super) fn word_for_edits() -> Words {
        Words {
            edits_in: BTreeSet::from([app()]),
            ..Words::default()
        }
    }

    pub(super) fn every_word() -> Words {
        let clone = app().inside("clone");
        Words {
            edits_in: BTreeSet::from([app(), clone.clone()]),
            commits_on_no_branch_in: BTreeSet::from([app(), clone.clone()]),
            paths: BTreeSet::from([at("clone")]),
            repositories_inside: BTreeSet::from([clone]),
            ..Words::default()
        }
    }

    pub(super) fn one(facts: &Facts, change: Change, words: &Words) -> Verdict {
        let mut verdicts = judge(facts, &[change], words);
        assert_eq!(verdicts.len(), 1);
        verdicts.remove(0)
    }

    pub(super) fn goes(leaving: Leaving) -> Change {
        Change::Checkout(app(), CheckoutDeed::Goes(leaving))
    }

    pub(super) fn moves(over: Over) -> Change {
        Change::Checkout(app(), CheckoutDeed::Moves(over))
    }

    pub(super) fn path(path: &str, deed: PathDeed) -> Change {
        Change::Path(at(path), deed)
    }

    pub(super) fn held<const N: usize>(by: [Hold; N]) -> Verdict {
        Verdict::Held {
            by: by.into(),
            unknown: vec![],
        }
    }

    pub(super) fn keep<const N: usize>(kept: [Kept; N]) -> Verdict {
        Verdict::Keep {
            kept: kept.into(),
            named: vec![],
        }
    }

    pub(super) fn named<const N: usize>(noted: [Noted; N]) -> Verdict {
        Verdict::Named(noted.into())
    }

    pub(super) fn edit(path: &str, seen: Seen) -> Hold {
        Hold::Edit { at: at(path), seen }
    }

    pub(super) fn persons_edit(path: &str) -> Kept {
        Kept::Persons(Persons::Edit(at(path)))
    }

    pub(super) fn staged_text(path: &str) -> Kept {
        Kept::Persons(Persons::StagedText(at(path)))
    }

    pub(super) fn on_no_branch(id: &str) -> (HeldAlone, CommitId) {
        let kind = crate::vcs::HeldKind::CheckedOut;
        let name = String::new();
        (HeldAlone { kind, name }, commit(id))
    }

    pub(super) fn tips<const N: usize>(tips: [(HeldAlone, CommitId); N]) -> OnlyHere {
        OnlyHere {
            beside: BTreeSet::new(),
            tips: tips.into(),
            ..OnlyHere::default()
        }
    }

    pub(super) fn doubts(verdict: Verdict) -> Vec<Doubt> {
        match verdict {
            Verdict::Unknown(doubts) => doubts,
            other => panic!("expected unknown, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::change::{
        BranchAt, CheckoutDeed, EntryDeed, InsideDeed, Leaving, Over, PathDeed, RecordAt,
        RecordDeed, RefDeed, Region, RegionDeed, RemoteBranchAt, RemoteDeed, RootAt, StoreDeed,
        Takes,
    };
    use super::facts::{
        AtRemote, BranchMoved, CheckoutState, CommitAt, Landed, LastWrote, MovedBy, OnStore,
        Question, RootEntries, Stands, Texts, WouldWrite, Written,
    };
    use super::fixture::*;
    use super::*;
    use crate::vcs::RemoteHandle;
    use std::collections::BTreeMap;

    #[test]
    fn only_a_generated_file_carries_the_mark_and_neither_a_region_nor_a_persons_thing() {
        assert_eq!(
            Kept::GeneratedFile(at("Cargo.lock")).mark(),
            Some(RestorePointMark::Generated)
        );
        assert_eq!(Kept::Region(part("Cargo.toml", members())).mark(), None);
        let (held, id) = on_no_branch(COMMIT);
        let branch = RefAt::Branch(BranchAt {
            store: store(),
            branch: name("feat"),
        });
        for persons in [
            Persons::Edit(at("a")),
            Persons::StagedText(at("a")),
            Persons::Ignored(at("a")),
            Persons::Commit(held, id.clone()),
            Persons::Branch(branch),
            Persons::RemoteTip(id),
            Persons::Record(app()),
        ] {
            assert_eq!(Kept::Persons(persons.clone()).mark(), None, "{persons:?}");
        }
    }

    #[test]
    fn a_question_nobody_asked_and_one_that_could_not_be_read_are_told_apart_and_never_free() {
        let mut unreadable = nothing_in_it();
        unreadable
            .texts
            .could_not_read(app(), "the index is damaged");
        let mut unasked = nothing_in_it();
        unasked.texts = Default::default();
        let mut half_asked = nothing_in_it();
        half_asked.texts.read(
            app(),
            Texts::of_only(BTreeSet::from(["src/a.rs".into()]), BTreeMap::new()),
        );
        let why = |facts: &Facts| {
            let verdict = one(facts, goes(Leaving::WithItsWorkweave), &no_word());
            match doubts(verdict).as_slice() {
                [Doubt::Unread(unread)] => unread.why.clone(),
                other => panic!("expected one unread fact, got {other:?}"),
            }
        };
        assert_eq!(
            why(&unreadable),
            WhyUnread::CouldNotRead("the index is damaged".to_owned())
        );
        assert_eq!(why(&unasked), WhyUnread::NotAsked);
        assert_eq!(why(&half_asked), WhyUnread::NotAsked);
    }

    fn every_deed_that_asks_a_fact() -> Vec<Change> {
        let pin = Region::Pin(crate::manifest::RepoPath::new("local/app").unwrap());
        let mut changes = vec![];
        for takes in [
            Takes::AsItStands,
            Takes::OwnChange,
            Takes::ToolOutput {
                ran_in_this_run: true,
            },
        ] {
            changes.push(path("a", PathDeed::IntoCommit(takes)));
        }
        for deed in [PathDeed::ToolWrites, PathDeed::Goes, PathDeed::Repaired] {
            changes.push(path("a", deed));
        }
        for over in [
            Over::Aligned,
            Over::FastForward,
            Over::Replay,
            Over::WayBack,
        ] {
            changes.push(path("a", PathDeed::WritesOver(over)));
            changes.push(moves(over));
            changes.push(Change::Inside(app(), InsideDeed::Follows(over)));
        }
        for deed in [
            RegionDeed::WritesOver,
            RegionDeed::Goes,
            RegionDeed::IntoCommit,
            RegionDeed::Repaired,
        ] {
            changes.push(Change::Region(part("a", members()), deed));
        }
        changes.push(Change::Region(
            part("rwv.lock", pin.clone()),
            RegionDeed::WritesOver,
        ));
        let entry = EntryAt {
            root: RootAt(PathBuf::from("/w/feat")),
            name: "notes".to_owned(),
        };
        for deed in [
            EntryDeed::WritesOver,
            EntryDeed::TakenIn,
            EntryDeed::Goes,
            EntryDeed::GoesWithItsRoot,
        ] {
            changes.push(Change::Entry(entry.clone(), deed));
        }
        for leaving in [
            Leaving::WithItsWorkweave,
            Leaving::MemberDeleted,
            Leaving::MemberDropped,
        ] {
            changes.push(goes(leaving));
        }
        for leaving in [Leaving::WithItsWorkweave, Leaving::MemberDeleted] {
            let home = app();
            changes.push(Change::Store(store(), StoreDeed::Goes { home, leaving }));
        }
        changes.push(Change::Store(store(), StoreDeed::MovesWhole));
        for deed in [
            CheckoutDeed::CatchesUp,
            CheckoutDeed::HandedToGit,
            CheckoutDeed::LeavesItsBranch,
            CheckoutDeed::LeavesItsCommit,
            CheckoutDeed::CommitTaken,
            CheckoutDeed::Repaired,
            CheckoutDeed::MovesWhole,
            CheckoutDeed::WriteBitsSet,
        ] {
            changes.push(Change::Checkout(app(), deed));
        }
        let branch = RefAt::Branch(BranchAt {
            store: store(),
            branch: name("feat"),
        });
        for deed in [
            RefDeed::Moves,
            RefDeed::GivesWay,
            RefDeed::Renamed,
            RefDeed::BuiltOn {
                tip: commit(NEXT),
                pin: part("rwv.lock", pin),
            },
            RefDeed::Goes,
            RefDeed::GoesWithItsBranch,
        ] {
            changes.push(Change::Ref(branch.clone(), deed));
        }
        let at_remote = RemoteBranchAt {
            store: store(),
            remote: RemoteHandle::new("origin"),
            branch: name("feat"),
        };
        let tip = commit(NEXT);
        for deed in [
            RemoteDeed::Overwritten {
                tip: tip.clone(),
                declared: false,
            },
            RemoteDeed::Goes { tip },
        ] {
            changes.push(Change::RemoteBranch(at_remote.clone(), deed));
        }
        changes.push(Change::Record(RecordAt::Checkout(app()), RecordDeed::Goes));
        changes
    }

    #[test]
    fn with_nothing_read_no_deed_that_asks_a_fact_is_free() {
        for change in every_deed_that_asks_a_fact() {
            let verdict = one(&Facts::default(), change.clone(), &no_word());
            assert!(
                matches!(verdict, Verdict::Unknown(_)),
                "{change:?} is {verdict:?}"
            );
        }
    }

    /// Every question answered, with nothing there, but for what a move writes,
    /// what stands in its way, and whether a remote's tip was ever ours.
    fn all_but_the_questions_of_moves() -> Facts {
        let mut facts = holding([]);
        nobody_generates(&mut facts, "a");
        let branch = RefAt::Branch(BranchAt {
            store: store(),
            branch: name("feat"),
        });
        let at_remote = RemoteBranchAt {
            store: store(),
            remote: RemoteHandle::new("origin"),
            branch: name("feat"),
        };
        for thing in [
            Thing::Store(store()),
            Thing::Inside(app()),
            Thing::Ref(branch.clone()),
        ] {
            facts.only_here.read(thing, OnlyHere::default());
        }
        let beside = BTreeSet::from([Thing::RemoteBranch(at_remote.clone())]);
        for at in [branch, RefAt::RemoteCopy(at_remote)] {
            let on_it = OnRef {
                beside: beside.clone(),
                ..OnRef::default()
            };
            facts.on_ref.read(at.clone(), on_it);
            facts.landed.read(at, Landed::Into(name("main")));
        }
        let moved = BranchMoved::Yes {
            by: MovedBy::Elsewhere,
            files_at: commit(COMMIT),
            contains_files_at: true,
        };
        let mut texts = differing([("a", whole("old", "old", "old"))]);
        texts.files_at = moved.files_go_along().cloned();
        facts.texts.read(app(), texts);
        facts.branch_moved.read(app(), moved);
        facts.on_store.read(store(), OnStore::default());
        facts.own_in_store.read(store(), OwnInStore::default());
        let tip = CommitAt {
            store: store(),
            commit: commit(NEXT),
        };
        facts.at_remote.read(tip, AtRemote::None);
        let root = RootAt(PathBuf::from("/w/feat"));
        facts.root_entries.read(root, RootEntries::default());
        let pin = Region::Pin(crate::manifest::RepoPath::new("local/app").unwrap());
        for region in [part("a", members()), part("rwv.lock", pin)] {
            let region = Written::Region(region);
            facts.would_write.read(region.clone(), WouldWrite::Nothing);
            facts.last_wrote.read(region, LastWrote::NoRecord);
        }
        facts
    }

    #[test]
    fn a_deed_is_unknown_while_nobody_asked_what_it_writes_what_is_in_its_way_or_whose_tip_it_was()
    {
        let needs = |change: &Change| match change {
            Change::Path(_, deed) => !matches!(deed, PathDeed::IntoCommit(_)),
            Change::Checkout(_, deed) => {
                matches!(deed, CheckoutDeed::Moves(_) | CheckoutDeed::CatchesUp)
            }
            Change::Inside(_, deed) => matches!(deed, InsideDeed::Follows(_)),
            Change::RemoteBranch(_, deed) => matches!(deed, RemoteDeed::Overwritten { .. }),
            _ => false,
        };
        for change in every_deed_that_asks_a_fact() {
            let mut facts = all_but_the_questions_of_moves();
            if matches!(change, Change::Inside(..)) {
                facts.state.read(
                    app(),
                    CheckoutState {
                        on: None,
                        ..linked()
                    },
                );
            }
            let verdict = one(&facts, change.clone(), &no_word());
            let doubts = match &verdict {
                Verdict::Unknown(doubts) => doubts.as_slice(),
                _ => &[],
            };
            let asked = doubts.iter().map(|doubt| match doubt {
                Doubt::Unread(unread) => (unread.question, unread.why.clone()),
                Doubt::NotListed(thing) => panic!("{change:?} has no line for {thing}"),
            });
            let of_moves = [
                Question::WhatTheMoveWrites,
                Question::WhatStandsInTheWay,
                Question::WhetherTheTipWasEverOurs,
            ];
            let asked: Vec<_> = asked.collect();
            let is_of_moves = |(question, why): &(Question, WhyUnread)| {
                of_moves.contains(question) && *why == WhyUnread::NotAsked
            };
            assert!(asked.iter().all(is_of_moves), "{change:?} is {verdict:?}");
            assert_eq!(
                !asked.is_empty(),
                needs(&change),
                "{change:?} is {verdict:?}"
            );
        }
    }

    #[test]
    fn what_cannot_be_read_does_not_hide_the_edit_beside_it() {
        let mut facts = holding([("src/a.rs", whole("old", "old", "mine"))]);
        facts
            .inside
            .could_not_read(folder(&app()), "permission denied");
        let verdict = one(&facts, goes(Leaving::WithItsWorkweave), &no_word());
        let Verdict::Held { by, unknown } = verdict else {
            panic!("the edit holds it");
        };
        assert_eq!(by, [edit("src/a.rs", Seen::Changed)]);
        assert_eq!(unknown.len(), 1);
    }

    #[test]
    fn what_can_be_left_alone_by_itself_needs_a_line_of_its_own() {
        let pin = Region::Pin(crate::manifest::RepoPath::new("local/app").unwrap());
        let mut facts = holding([(
            "rwv.lock",
            split(
                pin.clone(),
                versions("old", "old", "mine"),
                versions("", "", ""),
            ),
        )]);
        writes_in(&mut facts, &app(), [], ["vendor/sub"]);
        let submodule = app().inside("vendor/sub");
        assert_eq!(
            doubts(one(&facts, moves(Over::FastForward), &no_word())),
            [Doubt::NotListed(Thing::Inside(submodule.clone()))]
        );
        let follows = Change::Inside(submodule, InsideDeed::Follows(Over::FastForward));
        assert_eq!(
            judge(&facts, &[moves(Over::FastForward), follows], &no_word())[0],
            Verdict::Free
        );

        let brought = facts::Parts::Split {
            rwvs: BTreeMap::from([(pin.clone(), brings("old", "new"))]),
            rest: brings("", ""),
        };
        writes(&mut facts, "rwv.lock", brought, facts::Standing::File);
        assert_eq!(
            doubts(one(&facts, moves(Over::Replay), &no_word())),
            [Doubt::NotListed(Thing::Region(part("rwv.lock", pin)))]
        );
        assert_eq!(
            doubts(one(&facts, moves(Over::WayBack), &no_word())),
            [Doubt::NotListed(Thing::Path(at("rwv.lock")))]
        );
    }

    #[test]
    fn who_else_holds_a_commit_counts_only_if_asked_beside_all_that_goes() {
        let branch = RefAt::Branch(BranchAt {
            store: store(),
            branch: name("feat"),
        });
        let list = [
            goes(Leaving::WithItsWorkweave),
            Change::Ref(branch.clone(), RefDeed::Goes),
        ];
        let mut facts = nothing_in_it();
        let first = |facts: &Facts| judge(facts, &list, &no_word()).remove(0);
        match doubts(first(&facts)).as_slice() {
            [Doubt::Unread(unread)] => assert_eq!(
                unread.why,
                WhyUnread::AskedWithout(Thing::Ref(branch.clone()))
            ),
            other => panic!("expected one unread fact, got {other:?}"),
        }
        facts.only_here.read(
            Thing::Checkout(app()),
            OnlyHere {
                beside: BTreeSet::from([Thing::Ref(branch.clone())]),
                ..OnlyHere::default()
            },
        );
        assert_eq!(first(&facts), Verdict::Free);

        let without = |thing: Thing, question| Unread {
            question,
            of: String::new(),
            why: WhyUnread::AskedWithout(thing),
        };
        let asked =
            |facts: &Facts, n: usize| match doubts(judge(facts, &list, &no_word()).remove(n))
                .as_slice()
            {
                [Doubt::Unread(unread)] => Unread {
                    of: String::new(),
                    ..unread.clone()
                },
                other => panic!("expected one unread fact, got {other:?}"),
            };
        facts.on_ref.read(branch.clone(), OnRef::default());
        let its_checkout = Thing::Checkout(app());
        let of_the_pins = without(its_checkout, Question::WhatStandsOnIt);
        assert_eq!(asked(&facts, 1), of_the_pins);

        let missing = state(Stands::Missing { its_root_too: true });
        facts.state.read(app(), missing);
        facts.gone_record.read(app(), GoneRecord::default());
        let of_the_record = without(Thing::Ref(branch), Question::WhatTheRecordHolds);
        assert_eq!(asked(&facts, 0), of_the_record);
    }

    #[test]
    fn there_is_one_verdict_for_each_change_in_the_order_of_the_list() {
        let out = |file: &str| path(file, PathDeed::OutOfCommits);
        assert_eq!(
            judge(&Facts::default(), &[out("a"), out("b")], &no_word()),
            ["a", "b"].map(|file| named([Noted::StaysUncommitted(at(file))]))
        );
    }
}
