//! Whose a thing is, and what becomes of it when a verb is about to change it
//! or take it away.
//!
//! [`judge`] works on what was read beforehand and does nothing itself: no
//! file, no process, no network, no clock. Whether a verb then stops over a
//! thing that is held, or leaves that one thing and goes on, is the verb's to
//! say.

pub mod change;
pub mod facts;
pub mod readers;

use crate::vcs::{CommitId, HeldAlone, StoppedKind};
use change::{
    Change, CheckoutAt, CheckoutDeed, Leaving, Over, PathAt, PathDeed, Region, RegionAt, Thing,
    Words,
};
use facts::{
    unread, AtPath, Brings, CheckoutState, Digest, Facts, Folder, Integration, LastWrote, Leads,
    OnlyHere, Parts, PathTexts, PlaceOf, Staged, Standing, Stands, Texts, Unread, Versions,
    WhyUnread, WouldWrite, Writes, Written,
};
use std::collections::BTreeSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// rwv's own, or held by a commit, or nothing there.
    Free,
    /// It goes, and the output says so.
    Named(Vec<Gone>),
    /// What is in `kept` goes into a restore point first.
    Keep { kept: Vec<Kept>, named: Vec<Gone> },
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
    NoRuleYet,
}

/// What goes without being kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Gone {
    Ignored(PathAt),
    Clone(CheckoutAt),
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
}

impl Kept {
    /// Whether its restore point is one that a prune may take.
    pub fn is_rwvs(&self) -> bool {
        match self {
            Self::GeneratedFile(_) | Self::Region(_) => true,
            Self::Persons(_) => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hold {
    Edit { at: PathAt, seen: Seen },
    Ignored(PathAt),
    Region(RegionAt),
    Clone(CheckoutAt),
    Commit(HeldAlone, CommitId),
    PlaceOf(PlaceOf),
    Locked { reason: String },
    Stopped(StoppedKind),
    UsedByAnotherProcess,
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
        listed: changes.iter().map(Change::thing).collect(),
        going: changes
            .iter()
            .filter(|c| c.lets_go())
            .map(Change::thing)
            .collect(),
    };
    changes
        .iter()
        .map(|change| match list.found(change) {
            Ok(found) => found.verdict(),
            Err(doubt) => Verdict::Unknown(vec![doubt]),
        })
        .collect()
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
    named: Vec<Gone>,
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

    fn persons(&mut self, let_go: bool, kept: Persons, held: Hold) {
        if let_go {
            self.kept.push(Kept::Persons(kept));
        } else {
            self.held.push(held);
        }
    }
}

enum Owner {
    AsCommitted,
    Rwvs,
    /// rwv's to write, and changed since by a tool or by hand.
    RwvsChanged,
    Persons,
}

struct List<'a> {
    facts: &'a Facts,
    words: &'a Words,
    listed: BTreeSet<Thing>,
    going: BTreeSet<Thing>,
}

impl List<'_> {
    fn found(&self, change: &Change) -> Result<Found, Doubt> {
        let mut found = Found::default();
        match change {
            Change::Checkout(at, CheckoutDeed::Goes(leaving)) => {
                self.checkout_goes(&mut found, at, *leaving)?
            }
            Change::Checkout(at, CheckoutDeed::Moves(over)) => {
                self.checkout_moves(&mut found, at, *over)?
            }
            Change::Path(at, PathDeed::WritesOver(over)) => {
                self.place(&mut found, &at.checkout, true)?;
                let writes = self.facts.writes.of(&at.checkout)?;
                let brings = writes
                    .paths
                    .get(&at.path)
                    .ok_or_else(|| unread::<Writes>(&at.checkout, WhyUnread::NotAsked))?;
                self.path_written(&mut found, at, brings, *over)?;
            }
            _ => return Err(Doubt::NoRuleYet),
        }
        Ok(found)
    }

    /// A place only the person's link leads to may be written, and nothing in
    /// it taken away.
    fn place(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
        may_be_behind_a_link: bool,
    ) -> Result<(), Doubt> {
        match self.facts.leads.of(&Folder(at.0.clone()))? {
            Leads::WhereItStands => {}
            Leads::ThroughLink {
                whose: PlaceOf::NobodyElse,
                ..
            } if may_be_behind_a_link => {}
            Leads::ThroughLink { whose, .. } => found.held.push(Hold::PlaceOf(whose.clone())),
        }
        Ok(())
    }

    /// The state of a checkout that stands as it should, with what holds it
    /// whatever is done to it.
    fn state(&self, found: &mut Found, at: &CheckoutAt) -> Result<&CheckoutState, Doubt> {
        let state = self.facts.state.of(at)?;
        if let Some(stopped) = &state.stopped {
            found.held.push(Hold::Stopped(stopped.operation));
        }
        if state.used_by_another_process {
            found.held.push(Hold::UsedByAnotherProcess);
        }
        Ok(state)
    }

    fn checkout_goes(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
        leaving: Leaving,
    ) -> Result<(), Doubt> {
        self.place(found, at, false)?;
        let state = self.state(found, at)?;
        if let Some(reason) = &state.locked {
            found.held.push(Hold::Locked {
                reason: reason.clone(),
            });
        }
        if !matches!(state.stands, Stands::Linked { .. }) {
            found.unknown.push(Doubt::NoRuleYet);
            return Ok(());
        }
        let texts = self.texts(at).and_then(|texts| {
            texts
                .all()
                .ok_or_else(|| unread::<Texts>(at, WhyUnread::NotAsked).into())
        });
        match texts {
            Ok(texts) => {
                for (path, texts) in texts {
                    let at = PathAt::new(at, path);
                    let part = self.path_goes_with_its_folder(found, &at, texts, leaving);
                    found.note(part);
                }
            }
            Err(doubt) => found.unknown.push(doubt),
        }
        let inside = self.facts.inside.of(&Folder(at.0.clone()));
        found.note(match inside {
            Ok(inside) if inside.0.is_empty() => Ok(()),
            Ok(_) => Err(Doubt::NoRuleYet),
            Err(unread) => Err(unread.into()),
        });
        let commits = self.commits_only_here(found, at);
        found.note(commits);
        Ok(())
    }

    fn commits_only_here(&self, found: &mut Found, at: &CheckoutAt) -> Result<(), Doubt> {
        let this = Thing::Checkout(at.clone());
        let only_here = self.facts.only_here.of(&this)?;
        let counted_on = |thing: &&Thing| **thing != this && !only_here.beside.contains(*thing);
        if let Some(thing) = self.going.iter().find(counted_on) {
            let why = WhyUnread::AskedWithout(thing.clone());
            return Err(unread::<OnlyHere>(&this, why).into());
        }
        for (held, commit) in &only_here.tips {
            found.persons(
                self.words.commits_on_no_branch_in.contains(at),
                Persons::Commit(held.clone(), commit.clone()),
                Hold::Commit(held.clone(), commit.clone()),
            );
        }
        Ok(())
    }

    fn path_goes_with_its_folder(
        &self,
        found: &mut Found,
        at: &PathAt,
        texts: &PathTexts,
        leaving: Leaving,
    ) -> Result<(), Doubt> {
        match texts {
            PathTexts::Sparse => Ok(()),
            PathTexts::Ignored { tool_output } => {
                if *tool_output || leaving == Leaving::WithItsWorkweave {
                    found.named.push(Gone::Ignored(at.clone()));
                } else {
                    found.held.push(Hold::Ignored(at.clone()));
                }
                Ok(())
            }
            PathTexts::Repository => Err(Doubt::NoRuleYet),
            PathTexts::CouldNotRead(why) => Err(unread_path(at, why)),
            PathTexts::Compared { hidden, versions } => {
                let let_go = self.words.edits_in.contains(&at.checkout);
                self.versions_go(found, at, versions, *hidden, let_go, |_| true)
            }
        }
    }

    fn checkout_moves(&self, found: &mut Found, at: &CheckoutAt, over: Over) -> Result<(), Doubt> {
        self.place(found, at, true)?;
        let state = self.state(found, at)?;
        match &state.stands {
            Stands::Linked { .. } | Stands::HomeOf { .. } => {}
            Stands::CloneInstead { .. } => {
                found.held.push(Hold::Clone(at.clone()));
                return Ok(());
            }
            Stands::Link { .. }
            | Stands::Missing
            | Stands::StoreGone { .. }
            | Stands::NoRepository => {
                found.unknown.push(Doubt::NoRuleYet);
                return Ok(());
            }
        }
        let writes = self.facts.writes.of(at)?;
        for submodule in &writes.submodules {
            self.needs_a_line(found, Thing::Inside(at.inside(submodule)));
        }
        for (path, brings) in &writes.paths {
            let at = PathAt::new(at, path);
            if over == Over::WayBack {
                self.needs_a_line(found, Thing::Path(at));
            } else {
                let part = self.path_written(found, &at, brings, over);
                found.note(part);
            }
        }
        Ok(())
    }

    fn needs_a_line(&self, found: &mut Found, thing: Thing) {
        if !self.listed.contains(&thing) {
            found.unknown.push(Doubt::NotListed(thing));
        }
    }

    fn texts(&self, at: &CheckoutAt) -> Result<&Texts, Doubt> {
        Ok(self.facts.texts.of(at)?)
    }

    fn path_written(
        &self,
        found: &mut Found,
        at: &PathAt,
        brings: &Parts<Brings>,
        over: Over,
    ) -> Result<(), Doubt> {
        let standing = self.facts.standing.of(at)?;
        match standing {
            Standing::SameBytes => Ok(()),
            Standing::Repository(clone) => self.clone_in_the_way(found, at, clone, over),
            Standing::Folder {
                files,
                repositories,
            } => {
                for file in files {
                    let below = PathAt::new(&at.checkout, format!("{}/{file}", at.path));
                    let part = self.file_in_the_way(found, &below, brings, over, true);
                    found.note(part);
                }
                for clone in repositories {
                    let part = self.clone_in_the_way(found, at, clone, over);
                    found.note(part);
                }
                Ok(())
            }
            Standing::Nothing => self.file_in_the_way(found, at, brings, over, false),
            Standing::File => self.file_in_the_way(found, at, brings, over, true),
        }
    }

    fn text_at(&self, at: &PathAt) -> Result<Option<&PathTexts>, Doubt> {
        match self.texts(&at.checkout)?.at(&at.path) {
            AtPath::AsCommitted => Ok(None),
            AtPath::Differs(texts) => Ok(Some(texts)),
            AtPath::NotLookedAt => Err(unread::<Texts>(&at.checkout, WhyUnread::NotAsked).into()),
        }
    }

    fn clone_in_the_way(
        &self,
        found: &mut Found,
        at: &PathAt,
        clone: &CheckoutAt,
        over: Over,
    ) -> Result<(), Doubt> {
        let ignored = matches!(self.text_at(at)?, Some(PathTexts::Ignored { .. }));
        if ignored && over == Over::Replay {
            found.named.push(Gone::Clone(clone.clone()));
        } else {
            found.held.push(Hold::Clone(clone.clone()));
        }
        Ok(())
    }

    fn file_in_the_way(
        &self,
        found: &mut Found,
        at: &PathAt,
        brings: &Parts<Brings>,
        over: Over,
        stands: bool,
    ) -> Result<(), Doubt> {
        let let_go = over == Over::WayBack || self.words.paths.contains(at);
        match self.text_at(at)? {
            None => Ok(()),
            Some(PathTexts::Sparse | PathTexts::Ignored { .. }) if !stands => Ok(()),
            Some(PathTexts::Sparse) => {
                let seen = Seen::Hidden;
                let at = at.clone();
                found.persons(let_go, Persons::Edit(at.clone()), Hold::Edit { at, seen });
                Ok(())
            }
            Some(PathTexts::Ignored { .. }) => {
                if let_go {
                    found.kept.push(Kept::Persons(Persons::Ignored(at.clone())));
                } else if over == Over::Replay || self.is_generated_and_was_on(at)? {
                    found.named.push(Gone::Ignored(at.clone()));
                } else {
                    found.held.push(Hold::Ignored(at.clone()));
                }
                Ok(())
            }
            Some(PathTexts::Repository) => Err(Doubt::NoRuleYet),
            Some(PathTexts::CouldNotRead(why)) => Err(unread_path(at, why)),
            Some(PathTexts::Compared { hidden, versions }) => {
                let written = |part: Option<&Region>| match (brings, part) {
                    (Parts::Whole(_), _) => true,
                    (Parts::Split { rest, .. }, None) => rest.changes(),
                    (Parts::Split { rwvs, .. }, Some(region)) => {
                        rwvs.get(region).is_some_and(Brings::changes)
                    }
                };
                self.versions_go(found, at, versions, *hidden, let_go, written)
            }
        }
    }

    fn is_generated_and_was_on(&self, at: &PathAt) -> Result<bool, Doubt> {
        let would = self.facts.would_write.of(&Written::File(at.clone()))?;
        Ok(matches!(
            would,
            WouldWrite::Generated {
                integration: Integration::WasOn | Integration::GoesOffInThisRun,
                ..
            }
        ))
    }

    /// What becomes of each part of a file that `goes` says is written over
    /// or taken away.
    fn versions_go(
        &self,
        found: &mut Found,
        at: &PathAt,
        versions: &Parts<Versions>,
        hidden: bool,
        let_go: bool,
        goes: impl Fn(Option<&Region>) -> bool,
    ) -> Result<(), Doubt> {
        match versions {
            Parts::Whole(versions) => {
                let owner = self.owner(&Written::File(at.clone()), versions)?;
                if matches!(owner, Owner::RwvsChanged) {
                    found.kept.push(Kept::GeneratedFile(at.clone()));
                }
                self.persons_part(found, at, versions, hidden, let_go, &owner);
            }
            Parts::Split { rwvs, rest } => {
                for (region, versions) in rwvs {
                    if !goes(Some(region)) {
                        continue;
                    }
                    let part = RegionAt {
                        file: at.clone(),
                        region: region.clone(),
                    };
                    if matches!(region, Region::Pin(_)) {
                        self.needs_a_line(found, Thing::Region(part));
                        continue;
                    }
                    match self.owner(&Written::Region(part.clone()), versions) {
                        Ok(Owner::RwvsChanged) => found.kept.push(Kept::Region(part)),
                        Ok(Owner::Persons) => found.persons(
                            let_go || self.words.regions.contains(&part),
                            Persons::Edit(at.clone()),
                            Hold::Region(part),
                        ),
                        Ok(Owner::AsCommitted | Owner::Rwvs) => {}
                        Err(doubt) => found.unknown.push(doubt),
                    }
                }
                if goes(None) {
                    let owner = if rest.is_as_committed() {
                        Owner::AsCommitted
                    } else {
                        Owner::Persons
                    };
                    self.persons_part(found, at, rest, hidden, let_go, &owner);
                }
            }
        }
        Ok(())
    }

    fn persons_part(
        &self,
        found: &mut Found,
        at: &PathAt,
        versions: &Versions,
        hidden: bool,
        let_go: bool,
        owner: &Owner,
    ) {
        if matches!(owner, Owner::Persons) {
            let seen = if hidden {
                Seen::Hidden
            } else if versions.committed.is_none() && versions.staged == Staged::Nothing {
                Seen::Untracked
            } else {
                Seen::Changed
            };
            let at = at.clone();
            found.persons(let_go, Persons::Edit(at.clone()), Hold::Edit { at, seen });
        } else if versions.staged_alone() {
            found
                .kept
                .push(Kept::Persons(Persons::StagedText(at.clone())));
        }
    }

    fn owner(&self, of: &Written, versions: &Versions) -> Result<Owner, Doubt> {
        if versions.is_as_committed() {
            return Ok(Owner::AsCommitted);
        }
        let (now, integration) = match self.facts.would_write.of(of)? {
            WouldWrite::Nothing => return Ok(Owner::Persons),
            WouldWrite::RwvsOwn { now } => (now, None),
            WouldWrite::Generated { integration, now } => (now, Some(*integration)),
        };
        let Some(file) = versions.file.as_ref().map(|text| &text.digest) else {
            return Ok(match integration {
                Some(_) => Owner::Rwvs,
                None => Owner::Persons,
            });
        };
        let is_rwvs = |digest: &Digest| digest == file;
        if now.as_ref().is_some_and(is_rwvs) {
            return Ok(Owner::Rwvs);
        }
        match (self.facts.last_wrote.of(of)?, integration) {
            (LastWrote::Content(digest), _) if is_rwvs(digest) => Ok(Owner::Rwvs),
            (LastWrote::ByWord, _) | (_, None) => Ok(Owner::Persons),
            (_, Some(Integration::GoesOnInThisRun)) => Err(Doubt::NoRuleYet),
            (_, Some(Integration::WasOn | Integration::GoesOffInThisRun)) => Ok(Owner::RwvsChanged),
        }
    }
}

fn unread_path(at: &PathAt, why: &str) -> Doubt {
    let why = WhyUnread::CouldNotRead(format!("{}: {why}", at.path));
    unread::<Texts>(&at.checkout, why).into()
}

impl Versions {
    fn is_as_committed(&self) -> bool {
        let staged_as_committed = match &self.staged {
            Staged::Nothing => self.committed.is_none(),
            Staged::Text(text) => self.committed.as_ref() == Some(text),
            Staged::Unsettled => false,
        };
        staged_as_committed && self.file == self.committed
    }

    /// Git's index is the only place that has the text.
    fn staged_alone(&self) -> bool {
        match &self.staged {
            Staged::Text(text) => {
                self.committed.as_ref() != Some(text) && self.file.as_ref() != Some(text)
            }
            Staged::Nothing | Staged::Unsettled => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::change::{BranchAt, InsideDeed, RefAt, RefDeed, StoreAt};
    use super::facts::{RepositoriesInside, Text, TextKind, WouldWrite};
    use super::*;
    use crate::vcs::RawRefName;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    const COMMIT: &str = "1111111111111111111111111111111111111111";
    const NEXT: &str = "2222222222222222222222222222222222222222";

    fn commit(id: &str) -> CommitId {
        CommitId::parse(id).unwrap()
    }

    fn app() -> CheckoutAt {
        CheckoutAt(PathBuf::from("/w/feat/app"))
    }

    fn text(content: &str) -> Text {
        Text {
            kind: TextKind::File,
            digest: Digest::of(content.as_bytes()),
        }
    }

    fn changed(committed: &str, file: &str) -> PathTexts {
        PathTexts::Compared {
            hidden: false,
            versions: Parts::Whole(versions(committed, file)),
        }
    }

    fn versions(committed: &str, file: &str) -> Versions {
        Versions {
            committed: Some(text(committed)),
            staged: Staged::Text(text(committed)),
            file: Some(text(file)),
        }
    }

    fn differing<const N: usize>(paths: [(&str, PathTexts); N]) -> Texts {
        Texts::of_the_whole_checkout(paths.map(|(p, t)| (p.to_owned(), t)).into())
    }

    /// Every question a linked checkout is asked when it goes, each answered
    /// with nothing there.
    fn nothing_in_it() -> Facts {
        let mut facts = Facts::default();
        facts.leads.read(Folder(app().0), Leads::WhereItStands);
        facts.state.read(
            app(),
            CheckoutState {
                stands: Stands::Linked {
                    store: StoreAt(PathBuf::from("/w/app/.git")),
                },
                locked: None,
                stopped: None,
                on: Some(RawRefName::new("feat")),
                used_by_another_process: false,
            },
        );
        facts.texts.read(app(), differing([]));
        facts
            .inside
            .read(Folder(app().0), RepositoriesInside::default());
        facts
            .only_here
            .read(Thing::Checkout(app()), OnlyHere::default());
        facts
    }

    fn moving(path: &str, brings: Parts<Brings>, standing: Standing) -> Facts {
        let mut facts = nothing_in_it();
        facts.writes.read(
            app(),
            Writes {
                from: commit(COMMIT),
                to: commit(NEXT),
                paths: BTreeMap::from([(path.to_owned(), brings)]),
                submodules: BTreeSet::new(),
            },
        );
        facts.standing.read(PathAt::new(&app(), path), standing);
        facts
    }

    fn brings(from: &str, to: &str) -> Brings {
        Brings {
            from: Some(text(from)),
            to: Some(text(to)),
        }
    }

    fn one(facts: &Facts, change: Change, words: &Words) -> Verdict {
        let mut verdicts = judge(facts, &[change], words);
        assert_eq!(verdicts.len(), 1);
        verdicts.remove(0)
    }

    fn goes(leaving: Leaving) -> Change {
        Change::Checkout(app(), CheckoutDeed::Goes(leaving))
    }

    fn nobody_said_a_word() -> Words {
        Words::default()
    }

    fn doubts(verdict: Verdict) -> Vec<Doubt> {
        match verdict {
            Verdict::Unknown(doubts) => doubts,
            other => panic!("expected unknown, got {other:?}"),
        }
    }

    #[test]
    fn a_checkout_with_nothing_of_a_persons_goes_unasked() {
        let verdict = one(
            &nothing_in_it(),
            goes(Leaving::WithItsWorkweave),
            &nobody_said_a_word(),
        );
        assert_eq!(verdict, Verdict::Free);
    }

    #[test]
    fn a_path_that_does_not_read_and_a_repository_there_are_unknown_whatever_the_word() {
        for unread in [
            PathTexts::CouldNotRead("permission denied".to_owned()),
            PathTexts::Repository,
        ] {
            let mut facts = nothing_in_it();
            facts.texts.read(app(), differing([("secret", unread)]));
            let words = Words {
                edits_in: BTreeSet::from([app()]),
                ..Words::default()
            };
            let verdict = one(&facts, goes(Leaving::WithItsWorkweave), &words);
            assert_eq!(doubts(verdict).len(), 1);
        }
    }

    #[test]
    fn an_edit_holds_its_folder_until_the_word_and_is_then_kept_as_the_persons() {
        let mut facts = nothing_in_it();
        facts
            .texts
            .read(app(), differing([("src/a.rs", changed("old", "mine"))]));
        facts.would_write.read(
            Written::File(PathAt::new(&app(), "src/a.rs")),
            WouldWrite::Nothing,
        );
        let at = PathAt::new(&app(), "src/a.rs");

        let unasked = one(
            &facts,
            goes(Leaving::WithItsWorkweave),
            &nobody_said_a_word(),
        );
        assert_eq!(
            unasked,
            Verdict::Held {
                by: vec![Hold::Edit {
                    at: at.clone(),
                    seen: Seen::Changed
                }],
                unknown: vec![],
            }
        );

        let word = Words {
            edits_in: BTreeSet::from([app()]),
            ..Words::default()
        };
        let Verdict::Keep { kept, named } = one(&facts, goes(Leaving::WithItsWorkweave), &word)
        else {
            panic!("the word lets the edit go, kept");
        };
        assert_eq!(kept, [Kept::Persons(Persons::Edit(at))]);
        assert!(!kept[0].is_rwvs());
        assert!(named.is_empty());
    }

    #[test]
    fn a_word_for_another_checkout_does_not_cover_this_one() {
        let mut facts = nothing_in_it();
        facts
            .texts
            .read(app(), differing([("src/a.rs", changed("old", "mine"))]));
        facts.would_write.read(
            Written::File(PathAt::new(&app(), "src/a.rs")),
            WouldWrite::Nothing,
        );
        let word = Words {
            edits_in: BTreeSet::from([CheckoutAt(PathBuf::from("/w/feat/lib"))]),
            ..Words::default()
        };
        let verdict = one(&facts, goes(Leaving::WithItsWorkweave), &word);
        assert!(matches!(verdict, Verdict::Held { .. }), "{verdict:?}");
    }

    #[test]
    fn an_ignored_file_holds_a_dropped_members_checkout_and_goes_named_with_a_workweave() {
        let mut facts = nothing_in_it();
        let ignored = |tool_output| PathTexts::Ignored { tool_output };
        facts.texts.read(
            app(),
            differing([(".env", ignored(false)), ("target", ignored(true))]),
        );
        let env = PathAt::new(&app(), ".env");
        let target = PathAt::new(&app(), "target");
        let word = nobody_said_a_word();

        let dropped = one(&facts, goes(Leaving::MemberDropped), &word);
        assert_eq!(
            dropped,
            Verdict::Held {
                by: vec![Hold::Ignored(env.clone())],
                unknown: vec![],
            }
        );
        let deleted = one(&facts, goes(Leaving::WithItsWorkweave), &word);
        assert_eq!(
            deleted,
            Verdict::Named(vec![Gone::Ignored(env), Gone::Ignored(target)])
        );
    }

    #[test]
    fn a_changed_lock_file_of_a_tool_is_kept_as_rwvs_and_then_written() {
        let mut facts = moving(
            "Cargo.lock",
            Parts::Whole(brings("old", "new")),
            Standing::File,
        );
        facts.texts.read(
            app(),
            differing([("Cargo.lock", changed("old", "updated"))]),
        );
        let at = PathAt::new(&app(), "Cargo.lock");
        facts.would_write.read(
            Written::File(at.clone()),
            WouldWrite::Generated {
                integration: Integration::WasOn,
                now: None,
            },
        );
        facts
            .last_wrote
            .read(Written::File(at.clone()), LastWrote::NoRecord);
        for over in [Over::Forward, Over::Replay] {
            let moves = Change::Checkout(app(), CheckoutDeed::Moves(over));
            let Verdict::Keep { kept, .. } = one(&facts, moves, &nobody_said_a_word()) else {
                panic!("a generated file never holds a move");
            };
            assert_eq!(kept, [Kept::GeneratedFile(at.clone())]);
            assert!(kept[0].is_rwvs());
        }
    }

    #[test]
    fn what_a_link_of_the_persons_leads_to_is_written_and_never_taken_away() {
        let mut facts = nothing_in_it();
        facts.writes.read(
            app(),
            Writes {
                from: commit(COMMIT),
                to: commit(NEXT),
                paths: BTreeMap::new(),
                submodules: BTreeSet::new(),
            },
        );
        let moves = || Change::Checkout(app(), CheckoutDeed::Moves(Over::Forward));
        let mut through = |whose: PlaceOf| {
            let to = PathBuf::from("/disk/app");
            facts
                .leads
                .read(Folder(app().0), Leads::ThroughLink { to, whose });
            [moves(), goes(Leaving::WithItsWorkweave)]
                .map(|change| one(&facts, change, &nobody_said_a_word()))
        };
        let held = |whose| Verdict::Held {
            by: vec![Hold::PlaceOf(whose)],
            unknown: vec![],
        };
        assert_eq!(
            through(PlaceOf::NobodyElse),
            [Verdict::Free, held(PlaceOf::NobodyElse)]
        );
        assert_eq!(
            through(PlaceOf::ThePrimary),
            [held(PlaceOf::ThePrimary), held(PlaceOf::ThePrimary)]
        );
    }

    #[test]
    fn a_line_in_rwvs_part_is_kept_where_the_move_changes_that_part_and_stays_where_not() {
        let part = Region::Managed("members".to_owned());
        let at = PathAt::new(&app(), "Cargo.toml");
        let region = RegionAt {
            file: at.clone(),
            region: part.clone(),
        };
        let with = |incoming: Brings| {
            let mut facts = moving(
                "Cargo.toml",
                Parts::Split {
                    rwvs: BTreeMap::from([(part.clone(), incoming)]),
                    rest: brings("profile", "profile two"),
                },
                Standing::File,
            );
            facts.texts.read(
                app(),
                differing([(
                    "Cargo.toml",
                    PathTexts::Compared {
                        hidden: false,
                        versions: Parts::Split {
                            rwvs: BTreeMap::from([(part.clone(), versions("a", "a and mine"))]),
                            rest: versions("profile", "profile"),
                        },
                    },
                )]),
            );
            facts.would_write.read(
                Written::Region(region.clone()),
                WouldWrite::Generated {
                    integration: Integration::WasOn,
                    now: Some(Digest::of(b"a")),
                },
            );
            facts.last_wrote.read(
                Written::Region(region.clone()),
                LastWrote::Content(Digest::of(b"a")),
            );
            one(
                &facts,
                Change::Checkout(app(), CheckoutDeed::Moves(Over::Replay)),
                &nobody_said_a_word(),
            )
        };
        assert_eq!(
            with(brings("a", "a and b")),
            Verdict::Keep {
                kept: vec![Kept::Region(region.clone())],
                named: vec![],
            }
        );
        assert_eq!(with(brings("a", "a")), Verdict::Free);
    }

    #[test]
    fn a_clone_on_a_path_to_be_written_is_held_whatever_was_said() {
        let at = PathAt::new(&app(), "config.txt");
        let clone = app().inside("config.txt");
        let mut facts = moving(
            "config.txt",
            Parts::Whole(brings("old", "new")),
            Standing::Repository(clone.clone()),
        );
        facts
            .texts
            .read(app(), differing([("config.txt", changed("old", "x"))]));
        let every_word = Words {
            edits_in: BTreeSet::from([app()]),
            commits_on_no_branch_in: BTreeSet::from([app()]),
            paths: BTreeSet::from([at.clone()]),
            repositories_inside: BTreeSet::from([clone.clone()]),
            ..Words::default()
        };
        for over in [Over::Forward, Over::Replay, Over::WayBack] {
            for word in [&nobody_said_a_word(), &every_word] {
                let change = Change::Path(at.clone(), PathDeed::WritesOver(over));
                assert_eq!(
                    one(&facts, change, word),
                    Verdict::Held {
                        by: vec![Hold::Clone(clone.clone())],
                        unknown: vec![],
                    }
                );
            }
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
            Texts::of_only(BTreeSet::from(["src/a.rs".to_owned()]), BTreeMap::new()),
        );
        let why = |facts: &Facts| {
            let verdict = one(
                facts,
                goes(Leaving::WithItsWorkweave),
                &nobody_said_a_word(),
            );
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

    #[test]
    fn with_nothing_read_no_deed_is_free() {
        let at = PathAt::new(&app(), "a");
        let mut changes = vec![Change::Path(at, PathDeed::Goes)];
        for over in [Over::Forward, Over::Replay, Over::WayBack] {
            let at = PathAt::new(&app(), "a");
            changes.push(Change::Path(at, PathDeed::WritesOver(over)));
            changes.push(Change::Checkout(app(), CheckoutDeed::Moves(over)));
        }
        for leaving in [
            Leaving::WithItsWorkweave,
            Leaving::MemberDeleted,
            Leaving::MemberDropped,
        ] {
            changes.push(goes(leaving));
        }
        let verdicts = judge(&Facts::default(), &changes, &nobody_said_a_word());
        assert_eq!(verdicts.len(), changes.len());
        for (change, verdict) in changes.iter().zip(verdicts) {
            assert!(
                matches!(verdict, Verdict::Unknown(_)),
                "{change:?} is {verdict:?}"
            );
        }
    }

    #[test]
    fn the_word_for_a_checkout_covers_a_persons_text_in_a_part_nobody_generates() {
        let part = Region::Managed("members".to_owned());
        let at = PathAt::new(&app(), "Cargo.toml");
        let region = RegionAt {
            file: at.clone(),
            region: part.clone(),
        };
        let mut facts = nothing_in_it();
        facts.texts.read(
            app(),
            differing([(
                "Cargo.toml",
                PathTexts::Compared {
                    hidden: false,
                    versions: Parts::Split {
                        rwvs: BTreeMap::from([(part, versions("a", "mine"))]),
                        rest: versions("profile", "profile"),
                    },
                },
            )]),
        );
        facts
            .would_write
            .read(Written::Region(region.clone()), WouldWrite::Nothing);
        let deed = || goes(Leaving::WithItsWorkweave);
        assert_eq!(
            one(&facts, deed(), &nobody_said_a_word()),
            Verdict::Held {
                by: vec![Hold::Region(region)],
                unknown: vec![],
            }
        );
        let word = Words {
            edits_in: BTreeSet::from([app()]),
            ..Words::default()
        };
        assert_eq!(
            one(&facts, deed(), &word),
            Verdict::Keep {
                kept: vec![Kept::Persons(Persons::Edit(at))],
                named: vec![],
            }
        );
    }

    #[test]
    fn what_cannot_be_read_does_not_hide_the_edit_beside_it() {
        let mut facts = nothing_in_it();
        facts
            .texts
            .read(app(), differing([("src/a.rs", changed("old", "mine"))]));
        facts.would_write.read(
            Written::File(PathAt::new(&app(), "src/a.rs")),
            WouldWrite::Nothing,
        );
        facts
            .inside
            .could_not_read(Folder(app().0), "permission denied");
        let verdict = one(
            &facts,
            goes(Leaving::WithItsWorkweave),
            &nobody_said_a_word(),
        );
        let Verdict::Held { by, unknown } = verdict else {
            panic!("the edit holds it");
        };
        assert_eq!((by.len(), unknown.len()), (1, 1));
    }

    #[test]
    fn a_move_whose_submodule_has_no_line_of_its_own_is_unknown() {
        let mut facts = nothing_in_it();
        facts.writes.read(
            app(),
            Writes {
                from: commit(COMMIT),
                to: commit(NEXT),
                paths: BTreeMap::new(),
                submodules: BTreeSet::from(["vendor/sub".to_owned()]),
            },
        );
        let moves = Change::Checkout(app(), CheckoutDeed::Moves(Over::Forward));
        let submodule = app().inside("vendor/sub");
        assert_eq!(
            doubts(one(&facts, moves.clone(), &nobody_said_a_word())),
            [Doubt::NotListed(Thing::Inside(submodule.clone()))]
        );
        let follows = Change::Inside(submodule, InsideDeed::Follows(Over::Forward));
        assert_eq!(
            judge(&facts, &[moves, follows], &nobody_said_a_word())[0],
            Verdict::Free
        );
    }

    #[test]
    fn who_else_holds_a_commit_counts_only_if_asked_beside_all_that_goes() {
        let branch = RefAt::Branch(BranchAt {
            store: StoreAt(PathBuf::from("/w/app/.git")),
            branch: RawRefName::new("feat"),
        });
        let list = [
            goes(Leaving::WithItsWorkweave),
            Change::Ref(branch.clone(), RefDeed::Goes),
        ];
        let mut facts = nothing_in_it();
        let first = |facts: &Facts| judge(facts, &list, &nobody_said_a_word()).remove(0);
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
                beside: BTreeSet::from([Thing::Ref(branch)]),
                tips: vec![],
            },
        );
        assert_eq!(first(&facts), Verdict::Free);
    }
}
