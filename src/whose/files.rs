//! Paths in a checkout, rwv's parts of a file, and what stands at a root.

use super::change::{
    CheckoutAt, EntryAt, EntryDeed, Over, PathAt, PathDeed, Region, RegionAt, RegionDeed, Takes,
    Thing,
};
use super::facts::{
    unread, AtPath, Brings, Folder, Integration, LastWrote, Parts, PathTexts, RootEntry, Staged,
    Standing, Texts, Versions, WhyUnread, WouldWrite, Writes, Written,
};
use super::{Doubt, Found, Hold, Kept, List, Noted, Persons, Seen};
use crate::manifest::{LockFile, Manifest};
use std::collections::BTreeMap;

enum Owner {
    AsCommitted,
    Rwvs,
    /// rwv's to write, and changed since: a file by a tool or by hand, a
    /// region by a person.
    RwvsChanged,
    Persons,
}

/// How a path is written over or taken away.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Manner {
    /// A person's text is kept and then goes, without being asked about.
    pub(super) let_go: bool,
    pub(super) ignored_go: bool,
    pub(super) changed_regions_stay: bool,
    /// Everything that stands is what the person has made of it since.
    pub(super) all_is_the_persons: bool,
    /// The files stand at the commit the move comes from, although the branch
    /// doesn't.
    pub(super) files_stand_at_from: bool,
    /// Each pin that is written over has a line of its own.
    pub(super) pins_have_lines: bool,
}

impl Manner {
    pub(super) fn of(over: Over) -> Self {
        Self {
            let_go: over == Over::WayBack,
            ignored_go: over == Over::Replay,
            changed_regions_stay: over == Over::Aligned,
            all_is_the_persons: over == Over::WayBack,
            files_stand_at_from: false,
            pins_have_lines: true,
        }
    }
}

impl List<'_> {
    pub(super) fn path(
        &self,
        found: &mut Found,
        at: &PathAt,
        deed: &PathDeed,
    ) -> Result<(), Doubt> {
        match deed {
            PathDeed::WritesOver(over) => {
                self.place(found, &at.checkout, true)?;
                let writes = self.facts.writes.of(&at.checkout)?;
                let brings = writes
                    .paths
                    .get(&at.path)
                    .ok_or_else(|| unread::<Writes>(&at.checkout, WhyUnread::NotAsked))?;
                self.path_written(found, at, Some(brings), Manner::of(*over))
            }
            PathDeed::ToolWrites => {
                self.place(found, &at.checkout, true)?;
                let would = self.facts.would_write.of(&Written::File(at.clone()))?;
                let was_the_persons = matches!(
                    would,
                    WouldWrite::Nothing
                        | WouldWrite::Generated {
                            integration: Integration::GoesOnInThisRun,
                            ..
                        }
                );
                let manner = Manner {
                    let_go: was_the_persons,
                    ..Manner::default()
                };
                self.path_written(found, at, None, manner)
            }
            PathDeed::Goes => {
                self.place(found, &at.checkout, false)?;
                self.path_written(found, at, None, Manner::default())
            }
            PathDeed::Repaired => {
                self.place(found, &at.checkout, true)?;
                self.path_written(found, at, None, Manner::of(Over::Aligned))
            }
            PathDeed::IntoCommit(takes) => self.path_into_commit(found, at, *takes),
            PathDeed::OutOfCommits => {
                found.named.push(Noted::StaysUncommitted(at.clone()));
                Ok(())
            }
        }
    }

    /// `brings` is `None` where the whole path is written or goes.
    pub(super) fn path_written(
        &self,
        found: &mut Found,
        at: &PathAt,
        brings: Option<&Parts<Brings>>,
        manner: Manner,
    ) -> Result<(), Doubt> {
        match self.facts.standing.of(at)? {
            Standing::SameBytes => self.only_the_index_is_written(found, at, brings, manner),
            Standing::Repository(clone) => self.clone_in_the_way(found, at, clone, manner),
            Standing::Folder {
                files,
                repositories,
            } => {
                for file in files {
                    let below = PathAt::new(&at.checkout, format!("{}/{file}", at.path));
                    let part = self.file_in_the_way(found, &below, None, manner, true);
                    found.note(part);
                }
                for clone in repositories {
                    let part = self.clone_in_the_way(found, at, clone, manner);
                    found.note(part);
                }
                Ok(())
            }
            Standing::Nothing => self.file_in_the_way(found, at, brings, manner, false),
            Standing::File => self.file_in_the_way(found, at, brings, manner, true),
        }
    }

    pub(super) fn text_at(&self, at: &PathAt) -> Result<Option<&PathTexts>, Doubt> {
        match self.facts.texts.of(&at.checkout)?.at(&at.path) {
            AtPath::AsCommitted => Ok(None),
            AtPath::Differs(texts) => Ok(Some(texts)),
            AtPath::NotLookedAt => Err(unread::<Texts>(&at.checkout, WhyUnread::NotAsked).into()),
        }
    }

    /// Everything that differs in a checkout that was looked at whole.
    pub(super) fn all_texts(&self, at: &CheckoutAt) -> Result<&BTreeMap<String, PathTexts>, Doubt> {
        let all = self.facts.texts.of(at)?.all();
        all.ok_or_else(|| unread::<Texts>(at, WhyUnread::NotAsked).into())
    }

    fn only_the_index_is_written(
        &self,
        found: &mut Found,
        at: &PathAt,
        brings: Option<&Parts<Brings>>,
        manner: Manner,
    ) -> Result<(), Doubt> {
        if let Some(PathTexts::Compared { versions, .. }) = self.text_at(at)? {
            let versions = manner.standing_versions(versions, brings);
            if versions.any(&|part| is_written(brings, part), Versions::staged_alone) {
                found.keep(Persons::StagedText(at.clone()));
            }
        }
        Ok(())
    }

    fn clone_in_the_way(
        &self,
        found: &mut Found,
        at: &PathAt,
        clone: &CheckoutAt,
        manner: Manner,
    ) -> Result<(), Doubt> {
        let ignored = matches!(self.text_at(at)?, Some(PathTexts::Ignored { .. }));
        if ignored && manner.ignored_go {
            found.named.push(Noted::CloneGoes(clone.clone()));
        } else {
            found.held.push(Hold::Clone(clone.clone()));
        }
        Ok(())
    }

    fn file_in_the_way(
        &self,
        found: &mut Found,
        at: &PathAt,
        brings: Option<&Parts<Brings>>,
        manner: Manner,
        stands: bool,
    ) -> Result<(), Doubt> {
        let manner = Manner {
            let_go: manner.let_go || self.words.paths.contains(at),
            ..manner
        };
        match self.text_at(at)? {
            None => Ok(()),
            Some(PathTexts::Sparse | PathTexts::Ignored { .. }) if !stands => Ok(()),
            Some(PathTexts::Sparse) => {
                let hold = Hold::Edit {
                    at: at.clone(),
                    seen: Seen::Hidden,
                };
                found.persons(manner.let_go, Persons::Edit(at.clone()), hold);
                Ok(())
            }
            Some(PathTexts::Ignored { tool_output }) => {
                let goes_unasked = manner.ignored_go && !manner.let_go;
                if goes_unasked || *tool_output || self.is_generated_and_was_on(at)? {
                    found.named.push(Noted::IgnoredGoes(at.clone()));
                } else {
                    found.persons(
                        manner.let_go,
                        Persons::Ignored(at.clone()),
                        Hold::Ignored(at.clone()),
                    );
                }
                Ok(())
            }
            Some(PathTexts::Compared { hidden, versions }) => {
                let versions = manner.standing_versions(versions, brings);
                self.versions_go(found, at, &versions, *hidden, manner, &|part| {
                    is_written(brings, part)
                })
            }
        }
    }

    fn is_generated_and_was_on(&self, at: &PathAt) -> Result<bool, Doubt> {
        let would = self.facts.would_write.of(&Written::File(at.clone()))?;
        Ok(would.is_generated_and_was_on())
    }

    /// What becomes of each part of a file that `goes` says is written over
    /// or taken away.
    pub(super) fn versions_go(
        &self,
        found: &mut Found,
        at: &PathAt,
        versions: &Parts<Versions>,
        hidden: bool,
        manner: Manner,
        goes: &dyn Fn(Option<&Region>) -> bool,
    ) -> Result<(), Doubt> {
        match versions {
            Parts::Whole(versions) => {
                let owner = self.owner(&Written::File(at.clone()), versions)?;
                self.part_goes(found, at, versions, hidden, manner, owner);
            }
            Parts::Split { rwvs, rest } => {
                for (region, versions) in rwvs.iter().filter(|(region, _)| goes(Some(region))) {
                    let part = RegionAt {
                        file: at.clone(),
                        region: region.clone(),
                    };
                    if matches!(region, Region::Pin(_)) {
                        let judged = self.pin_goes(found, &part, versions, manner);
                        found.note(judged);
                    } else {
                        let judged = self.region_goes(found, &part, versions, manner);
                        found.note(judged);
                    }
                }
                if goes(None) {
                    let owner = if rest.is_as_committed() {
                        Owner::AsCommitted
                    } else {
                        Owner::Persons
                    };
                    self.part_goes(found, at, rest, hidden, manner, owner);
                }
            }
        }
        Ok(())
    }

    fn pin_goes(
        &self,
        found: &mut Found,
        at: &RegionAt,
        versions: &Versions,
        manner: Manner,
    ) -> Result<(), Doubt> {
        if manner.pins_have_lines {
            self.needs_a_line(found, Thing::Region(at.clone()));
        } else if !versions.is_as_committed() {
            if self.is_set_by_word(at, Some(versions))? {
                let edit = Persons::Edit(at.file.clone());
                found.persons(manner.let_go, edit, Hold::Pin(at.clone()));
            }
            self.staged_text_goes(found, &at.file, versions);
        }
        Ok(())
    }

    fn is_set_by_word(&self, at: &RegionAt, pin: Option<&Versions>) -> Result<bool, Doubt> {
        let last = match self.facts.last_wrote.of(&Written::Region(at.clone()))? {
            LastWrote::ByWord => return Ok(true),
            LastWrote::Content(digest) => Some(digest),
            LastWrote::NoRecord => None,
        };
        Ok(pin.is_some_and(|pin| {
            let file = pin.file.as_ref().map(|text| &text.digest);
            pin.file != pin.committed && file.is_some() && file != last
        }))
    }

    fn region_goes(
        &self,
        found: &mut Found,
        at: &RegionAt,
        versions: &Versions,
        manner: Manner,
    ) -> Result<(), Doubt> {
        let word = manner.let_go || self.words.regions.contains(at);
        match self.owner(&Written::Region(at.clone()), versions)? {
            Owner::RwvsChanged if manner.changed_regions_stay && !word => {
                found.named.push(Noted::RegionStays(at.clone()));
            }
            Owner::RwvsChanged => {
                found.kept.push(Kept::Region(at.clone()));
                self.staged_text_goes(found, &at.file, versions);
            }
            Owner::Persons => {
                let edit = Persons::Edit(at.file.clone());
                found.persons(word, edit, Hold::Region(at.clone()));
            }
            Owner::AsCommitted | Owner::Rwvs => self.staged_text_goes(found, &at.file, versions),
        }
        Ok(())
    }

    /// The whole of a file, or all in it that isn't rwv's.
    fn part_goes(
        &self,
        found: &mut Found,
        at: &PathAt,
        versions: &Versions,
        hidden: bool,
        manner: Manner,
        owner: Owner,
    ) {
        match owner {
            Owner::RwvsChanged if manner.all_is_the_persons => {
                found.keep(Persons::Edit(at.clone()))
            }
            Owner::RwvsChanged => found.kept.push(Kept::GeneratedFile(at.clone())),
            Owner::Persons => {
                let hold = Hold::Edit {
                    at: at.clone(),
                    seen: versions.seen(hidden),
                };
                found.persons(manner.let_go, Persons::Edit(at.clone()), hold);
                if !manner.let_go {
                    return;
                }
            }
            Owner::AsCommitted | Owner::Rwvs => {}
        }
        self.staged_text_goes(found, at, versions);
    }

    fn staged_text_goes(&self, found: &mut Found, at: &PathAt, versions: &Versions) {
        if versions.staged_alone() {
            found.keep(Persons::StagedText(at.clone()));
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
        if now.as_ref() == Some(file) {
            return Ok(Owner::Rwvs);
        }
        Ok(match (self.facts.last_wrote.of(of)?, integration) {
            (LastWrote::Content(digest), _) if digest == file => Owner::Rwvs,
            (LastWrote::ByWord, _) | (_, None | Some(Integration::GoesOnInThisRun)) => {
                Owner::Persons
            }
            (_, Some(Integration::WasOn | Integration::GoesOffInThisRun)) => Owner::RwvsChanged,
        })
    }

    fn path_into_commit(&self, found: &mut Found, at: &PathAt, takes: Takes) -> Result<(), Doubt> {
        let (hidden, versions) = match self.text_at(at)? {
            None | Some(PathTexts::Sparse) => return Ok(()),
            Some(PathTexts::Ignored { .. }) => {
                found.held.push(Hold::Ignored(at.clone()));
                return Ok(());
            }
            Some(PathTexts::Compared { hidden, versions }) => (*hidden, versions),
        };
        if versions.any(&|_| true, |part| part.staged == Staged::Unsettled) {
            found.held.push(Hold::Unsettled(at.clone()));
            return Ok(());
        }
        if versions.any(&|_| true, Versions::staged_alone) {
            found.keep(Persons::StagedText(at.clone()));
        }
        match takes {
            Takes::AsItStands if is_an_input(at) => {}
            Takes::AsItStands => {
                if let Some(seen) = versions.not_as_committed(hidden) {
                    let at = at.clone();
                    found.held.push(Hold::Edit { at, seen });
                }
            }
            Takes::OwnChange => {
                let persons = |part: Option<&Region>| !matches!(part, Some(Region::Managed(_)));
                if versions.any(&persons, |part| !part.is_as_committed()) {
                    found.named.push(Noted::StaysUncommitted(at.clone()));
                }
            }
            Takes::ToolOutput { ran_in_this_run } => {
                let owner = match versions {
                    Parts::Whole(versions) => self.owner(&Written::File(at.clone()), versions)?,
                    Parts::Split { .. } => Owner::Persons,
                };
                let goes_in = match owner {
                    Owner::AsCommitted => true,
                    Owner::Rwvs => ran_in_this_run,
                    Owner::RwvsChanged | Owner::Persons => false,
                };
                if !goes_in {
                    found.held.push(Hold::ChangedBefore(at.clone()));
                }
            }
        }
        Ok(())
    }

    pub(super) fn region(
        &self,
        found: &mut Found,
        at: &RegionAt,
        deed: &RegionDeed,
    ) -> Result<(), Doubt> {
        self.place(found, &at.file.checkout, *deed != RegionDeed::Goes)?;
        if matches!(at.region, Region::Pin(_)) {
            return self.pin(found, at, deed);
        }
        let would = self.facts.would_write.of(&Written::Region(at.clone()))?;
        if *would == WouldWrite::Nothing {
            found.held.push(Hold::Region(at.clone()));
            return Ok(());
        }
        let versions = match self.text_at(&at.file)? {
            None | Some(PathTexts::Sparse) => return Ok(()),
            Some(PathTexts::Ignored { .. }) if would.is_generated_and_was_on() => return Ok(()),
            Some(PathTexts::Ignored { .. }) => None,
            Some(PathTexts::Compared { versions, .. }) => versions.region(&at.region),
        };
        let Some(versions) = versions else {
            found.held.push(Hold::Region(at.clone()));
            return Ok(());
        };
        match deed {
            RegionDeed::IntoCommit => {
                self.staged_text_goes(found, &at.file, versions);
                Ok(())
            }
            RegionDeed::Goes => self.region_goes(found, at, versions, Manner::default()),
            RegionDeed::WritesOver | RegionDeed::Repaired | RegionDeed::FollowsCopy(_) => {
                let word = self.words.regions.contains(at);
                match self.owner(&Written::Region(at.clone()), versions)? {
                    Owner::RwvsChanged if !word => found.held.push(Hold::Region(at.clone())),
                    _ => self.region_goes(found, at, versions, Manner::default())?,
                }
                Ok(())
            }
        }
    }

    fn pin(&self, found: &mut Found, at: &RegionAt, deed: &RegionDeed) -> Result<(), Doubt> {
        match deed {
            RegionDeed::FollowsCopy(to) => {
                found.named.push(Noted::PinFollows {
                    pin: at.clone(),
                    to: to.clone(),
                });
                return Ok(());
            }
            RegionDeed::Goes | RegionDeed::IntoCommit => return Ok(()),
            RegionDeed::WritesOver | RegionDeed::Repaired => {}
        }
        let versions = match self.text_at(&at.file)? {
            Some(PathTexts::Compared { versions, .. }) => versions.region(&at.region),
            _ => None,
        };
        if versions.is_some_and(|pin| pin.staged == Staged::Unsettled) {
            found.held.push(Hold::Unsettled(at.file.clone()));
            return Ok(());
        }
        let by_word = self.is_set_by_word(at, versions)?;
        if by_word && self.words.regions.contains(at) {
            found.named.push(Noted::PinGoes(at.clone()));
        } else if by_word {
            found.held.push(Hold::Pin(at.clone()));
        } else if let Some(pin) = versions {
            self.staged_text_goes(found, &at.file, pin);
        }
        Ok(())
    }

    pub(super) fn entry(
        &self,
        found: &mut Found,
        at: &EntryAt,
        deed: EntryDeed,
    ) -> Result<(), Doubt> {
        let Some(entry) = self.facts.root_entries.of(&at.root)?.0.get(&at.name) else {
            return Ok(());
        };
        let word = self.words.entries.contains(at);
        let hold = Hold::Entry(at.clone(), entry.clone());
        let path = at.root.0.join(&at.name);
        match (entry, deed) {
            (RootEntry::Rwvs | RootEntry::CopyAsMade | RootEntry::LinkAsMade { .. }, _) => {}
            (RootEntry::ToolOutput, EntryDeed::TakenIn) => {}
            (RootEntry::PersonsLink { to }, _) => {
                if word || deed == EntryDeed::GoesWithItsRoot {
                    let to = to.clone();
                    found.named.push(Noted::LinkGoes { at: path, to });
                } else {
                    found.held.push(hold);
                }
            }
            (_, EntryDeed::WritesOver | EntryDeed::TakenIn) => found.held.push(hold),
            (RootEntry::Disposable | RootEntry::ToolOutput, EntryDeed::GoesWithItsRoot) => {
                found.named.push(Noted::EntryGoes(at.clone()));
                self.repositories_go_with_their_workweave(found, &Folder(path))?;
            }
            (_, EntryDeed::Goes | EntryDeed::GoesWithItsRoot) => {
                if word {
                    found.named.push(Noted::EntryGoesForGood(at.clone()));
                } else {
                    found.held.push(hold);
                }
                self.repositories_go_with_their_workweave(found, &Folder(path))?;
            }
        }
        Ok(())
    }
}

/// Whether what is brought changes this part of the file, `None` being all in
/// it that isn't rwv's.
fn is_written(brings: Option<&Parts<Brings>>, part: Option<&Region>) -> bool {
    match (brings, part) {
        (None | Some(Parts::Whole(_)), _) => true,
        (Some(Parts::Split { rest, .. }), None) => rest.changes(),
        (Some(Parts::Split { rwvs, .. }), Some(region)) => {
            rwvs.get(region).is_some_and(Brings::changes)
        }
    }
}

fn is_an_input(at: &PathAt) -> bool {
    [Manifest::FILE_NAME, LockFile::FILE_NAME].contains(&at.path.as_str())
}

impl Manner {
    fn standing_versions(
        self,
        versions: &Parts<Versions>,
        brings: Option<&Parts<Brings>>,
    ) -> Parts<Versions> {
        let from = |versions: &Versions, brings: &Brings| Versions {
            committed: brings.from.clone(),
            ..versions.clone()
        };
        match (versions, brings) {
            _ if !self.files_stand_at_from => versions.clone(),
            (Parts::Whole(versions), Some(Parts::Whole(brings))) => {
                Parts::Whole(from(versions, brings))
            }
            (
                Parts::Split { rwvs, rest },
                Some(Parts::Split {
                    rwvs: brought,
                    rest: rest_brought,
                }),
            ) => Parts::Split {
                rwvs: rwvs
                    .iter()
                    .map(|(region, versions)| {
                        let versions = match brought.get(region) {
                            Some(brings) => from(versions, brings),
                            None => versions.clone(),
                        };
                        (region.clone(), versions)
                    })
                    .collect(),
                rest: from(rest, rest_brought),
            },
            _ => versions.clone(),
        }
    }
}

impl WouldWrite {
    fn is_generated_and_was_on(&self) -> bool {
        matches!(
            self,
            Self::Generated {
                integration: Integration::WasOn | Integration::GoesOffInThisRun,
                ..
            }
        )
    }
}

impl Parts<Versions> {
    fn any(&self, of: &dyn Fn(Option<&Region>) -> bool, is: fn(&Versions) -> bool) -> bool {
        match self {
            Self::Whole(versions) => is(versions),
            Self::Split { rwvs, rest } => {
                (of(None) && is(rest))
                    || rwvs
                        .iter()
                        .any(|(region, versions)| of(Some(region)) && is(versions))
            }
        }
    }

    fn region(&self, region: &Region) -> Option<&Versions> {
        match self {
            Self::Whole(_) => None,
            Self::Split { rwvs, .. } => rwvs.get(region),
        }
    }

    /// How git sees it, where some part isn't as the commit has it.
    pub(super) fn not_as_committed(&self, hidden: bool) -> Option<Seen> {
        match self {
            Self::Whole(versions) => (!versions.is_as_committed()).then(|| versions.seen(hidden)),
            Self::Split { rwvs, rest } => rwvs
                .values()
                .chain([rest])
                .find(|versions| !versions.is_as_committed())
                .map(|versions| versions.seen(hidden)),
        }
    }

    /// Whether git doesn't track it.
    pub(super) fn is_untracked(&self) -> bool {
        !self.any(&|_| true, Versions::is_tracked)
    }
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

    fn is_tracked(&self) -> bool {
        self.committed.is_some() || self.staged != Staged::Nothing
    }

    fn seen(&self, hidden: bool) -> Seen {
        if hidden {
            Seen::Hidden
        } else if self.is_tracked() {
            Seen::Changed
        } else {
            Seen::Untracked
        }
    }
}
