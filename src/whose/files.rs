//! Paths in a checkout, rwv's parts of a file, and what stands at a root.

use super::change::{
    CheckoutAt, EntryAt, EntryDeed, Over, PathAt, PathDeed, Region, RegionAt, RegionDeed, Takes,
    Thing,
};
use super::facts::{
    unread, AtPath, Brings, Folder, Integration, LastWrote, Parts, PathTexts, RootEntry, Staged,
    Standing, TextKind, Texts, Versions, WhyUnread, WouldWrite, Writes, Written,
};
use super::{Doubt, Found, Hold, Kept, List, Noted, Persons, Seen};
use crate::manifest::{LockFile, Manifest};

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
            pins_have_lines: over != Over::WayBack,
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
                    let below = PathAt::new(&at.checkout, at.path.join(file.as_bytes()));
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
            Standing::File | Standing::Text(_) => {
                self.file_in_the_way(found, at, brings, manner, true)
            }
        }
    }

    /// Another repository at the path holds it, and leaves nothing else to be
    /// said of it.
    fn text_at(&self, found: &mut Found, at: &PathAt) -> Result<Option<&PathTexts>, Doubt> {
        match self.facts.texts.of(&at.checkout)?.at(&at.path) {
            AtPath::AsCommitted => Ok(None),
            AtPath::InRepository(place) => {
                found.held.push(Hold::Clone(at.checkout.inside(place)));
                Ok(None)
            }
            AtPath::Differs(PathTexts::CouldNotRead(why)) => Err(unread_path(at, why)),
            AtPath::Differs(texts) => Ok(Some(texts)),
            AtPath::NotLookedAt => Err(unread::<Texts>(&at.checkout, WhyUnread::NotAsked).into()),
        }
    }

    /// Everything that differs in a checkout that was looked at whole. What
    /// doesn't read among it is noted.
    pub(super) fn all_texts(
        &self,
        found: &mut Found,
        checkout: &CheckoutAt,
    ) -> Result<Vec<(PathAt, &PathTexts)>, Doubt> {
        let texts = self.facts.texts.of(checkout)?;
        self.compared_where_they_stand(checkout, texts)?;
        let all = texts.all();
        let all = all.ok_or_else(|| unread::<Texts>(checkout, WhyUnread::NotAsked))?;
        let mut read = Vec::new();
        for (path, texts) in all {
            let at = PathAt::new(checkout, path);
            if let PathTexts::CouldNotRead(why) = texts {
                found.unknown.push(unread_path(&at, why));
            } else {
                read.push((at, texts));
            }
        }
        Ok(read)
    }

    /// Texts that were compared with another commit than the one the files
    /// stand at tell nothing.
    pub(super) fn compared_where_they_stand(
        &self,
        at: &CheckoutAt,
        texts: &Texts,
    ) -> Result<(), Doubt> {
        match self.facts.branch_moved.of(at)?.files_go_along() == texts.files_at.as_ref() {
            true => Ok(()),
            false => Err(unread::<Texts>(at, WhyUnread::NotAsked).into()),
        }
    }

    fn only_the_index_is_written(
        &self,
        found: &mut Found,
        at: &PathAt,
        brings: Option<&Parts<Brings>>,
        manner: Manner,
    ) -> Result<(), Doubt> {
        if let Some(PathTexts::Compared { versions, .. }) = self.text_at(found, at)? {
            if is_unsettled_lock(at, versions) && !manner.all_is_the_persons {
                let word = self.words.paths.contains(at);
                let (edit, hold) = (Persons::Edit(at.clone()), Hold::Unsettled(at.clone()));
                found.persons(word, edit, hold);
                return Ok(());
            }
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
        let texts = self.facts.texts.of(&at.checkout)?.at(&at.path);
        let ignored = matches!(texts, AtPath::Differs(PathTexts::Ignored { .. }));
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
        match self.text_at(found, at)? {
            None if stands && found.held.is_empty() && brings.is_some_and(is_new) => {
                let why = "what stands there is no file git tells by this name";
                Err(unread_path(at, why))
            }
            None | Some(PathTexts::Repository { .. } | PathTexts::CouldNotRead(_)) => Ok(()),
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
                if goes_unasked || *tool_output || self.is_generated_and_goes(at)? {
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
                self.versions_go(found, at, versions, *hidden, manner, &|part| {
                    is_written(brings, part)
                })
            }
        }
    }

    /// What git ignores of an integration that is on, or goes off in this run,
    /// and of one that was off before only what rwv last wrote.
    fn is_generated_and_goes(&self, at: &PathAt) -> Result<bool, Doubt> {
        let of = Written::File(at.clone());
        let would = self.facts.would_write.of(&of)?;
        if !would.is_of_one_that_was_off() {
            return Ok(would.is_generated_and_was_on());
        }
        let last = self.facts.last_wrote.of(&of)?;
        let stands = self.facts.standing.of(at)?;
        Ok(matches!((stands, last), (Standing::Text(now), LastWrote::Content(last)) if now == last))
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
        let is_unsettled = is_unsettled_lock(at, versions);
        if is_unsettled && !manner.let_go {
            found.held.push(Hold::Unsettled(at.clone()));
            return Ok(());
        }
        match versions {
            Parts::Whole(versions) => {
                let owner = match is_unsettled {
                    true => Owner::Persons,
                    false => self.owner(&Written::File(at.clone()), versions)?,
                };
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
            (_, Some(_)) => Owner::RwvsChanged,
        })
    }

    fn path_into_commit(&self, found: &mut Found, at: &PathAt, takes: Takes) -> Result<(), Doubt> {
        let (hidden, versions) = match self.text_at(found, at)? {
            None
            | Some(PathTexts::Sparse | PathTexts::Repository { .. } | PathTexts::CouldNotRead(_)) => {
                return Ok(())
            }
            Some(PathTexts::Ignored { .. }) => {
                found.held.push(Hold::Ignored(at.clone()));
                return Ok(());
            }
            Some(PathTexts::Compared { hidden, versions }) => (*hidden, versions),
        };
        if versions.any(&|_| true, Versions::is_unsettled) {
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
        let versions = match self.text_at(found, &at.file)? {
            None
            | Some(PathTexts::Sparse | PathTexts::Repository { .. } | PathTexts::CouldNotRead(_)) => {
                return Ok(())
            }
            Some(PathTexts::Ignored { .. }) if would.is_generated_and_was_on() => return Ok(()),
            Some(PathTexts::Ignored { .. }) if would.is_of_one_that_was_off() => {
                found.held.push(Hold::Ignored(at.file.clone()));
                return Ok(());
            }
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
        let texts = self.text_at(found, &at.file)?;
        if let Some(PathTexts::Compared { versions, .. }) = texts {
            if is_unsettled_lock(&at.file, versions) {
                found.held.push(Hold::Unsettled(at.file.clone()));
                return Ok(());
            }
        }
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
        let versions = match texts {
            Some(PathTexts::Compared {
                hidden,
                versions: Parts::Whole(versions),
            }) => {
                let at = at.file.clone();
                match self.owner(&Written::File(at.clone()), versions)? {
                    Owner::AsCommitted | Owner::Rwvs => {}
                    Owner::RwvsChanged | Owner::Persons => {
                        let seen = versions.seen(*hidden);
                        found.held.push(Hold::Edit { at, seen });
                    }
                }
                None
            }
            Some(PathTexts::Compared { versions, .. }) => versions.region(&at.region),
            _ => None,
        };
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
                self.repositories_go_with_their_workweave(found, &Folder(path), false)?;
            }
            (_, EntryDeed::Goes | EntryDeed::GoesWithItsRoot) => {
                if word {
                    found.named.push(Noted::EntryGoesForGood(at.clone()));
                } else {
                    found.held.push(hold);
                }
                self.repositories_go_with_their_workweave(found, &Folder(path), word)?;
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

/// Whether the move finds none of the file.
fn is_new(brings: &Parts<Brings>) -> bool {
    match brings {
        Parts::Whole(whole) => whole.from.is_none(),
        Parts::Split { rwvs, rest } => rwvs.values().chain([rest]).all(|part| part.from.is_none()),
    }
}

fn unread_path(at: &PathAt, why: &str) -> Doubt {
    let why = WhyUnread::CouldNotRead(format!("{}: {why}", at.path));
    unread::<Texts>(&at.checkout, why).into()
}

fn is_unsettled_lock(at: &PathAt, versions: &Parts<Versions>) -> bool {
    at.path.as_text() == Some(LockFile::FILE_NAME)
        && versions.any(&|_| true, Versions::is_unsettled)
}

fn is_an_input(at: &PathAt) -> bool {
    let inputs = [Manifest::FILE_NAME, LockFile::FILE_NAME];
    at.path.as_text().is_some_and(|path| inputs.contains(&path))
}

impl WouldWrite {
    fn is_of_one_that_was_off(&self) -> bool {
        matches!(
            self,
            Self::Generated {
                integration: Integration::WasOff,
                ..
            }
        )
    }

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
    pub(super) fn is_as_committed(&self) -> bool {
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

    /// It has both sides of a conflict, whether git was told that it's settled
    /// or not.
    fn is_unsettled(&self) -> bool {
        let staged = match &self.staged {
            Staged::Nothing => None,
            Staged::Text(text) => Some(text),
            Staged::Unsettled => return true,
        };
        let mut texts = staged.into_iter().chain(&self.file);
        texts.any(|text| text.kind == TextKind::Conflicted)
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

#[cfg(test)]
mod tests {
    use super::super::change::{Change, CheckoutDeed, Leaving, RootAt, Words};
    use super::super::facts::{Digest, Facts, Question, RepositoriesInside, RootEntries, Text};
    use super::super::fixture::*;
    use super::super::{Kept, Verdict};
    use super::*;
    use crate::manifest::RepoPath;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::PathBuf;

    fn file(path: &str) -> Written {
        Written::File(at(path))
    }

    fn generated_file(path: &str) -> Kept {
        Kept::GeneratedFile(at(path))
    }

    /// One file of each kind, all of them standing where the deed goes.
    fn a_file_of_each_kind() -> Facts {
        let mut facts = holding([
            ("rwvs", whole("old", "old", "from rwv")),
            ("generated", whole("old", "old", "changed")),
            ("edited", whole("old", "old", "mine")),
            ("untracked", whole("", "", "mine")),
            ("ignored", ignored()),
        ]);
        for path in ["rwvs", "generated"] {
            generates(&mut facts, file(path), Integration::WasOn, Some("from rwv"));
        }
        let kinds = ["rwvs", "generated", "edited", "untracked", "ignored"];
        for path in kinds {
            facts.standing.read(at(path), Standing::File);
        }
        let brought = kinds.map(|path| (path, Parts::Whole(brings("old", "new"))));
        writes_in(&mut facts, &app(), brought, []);
        facts
    }

    fn each(deed: PathDeed, words: &Words) -> [Verdict; 5] {
        let facts = a_file_of_each_kind();
        ["rwvs", "generated", "edited", "untracked", "ignored"]
            .map(|file| one(&facts, path(file, deed.clone()), words))
    }

    fn word_for_all_of_them() -> Words {
        Words {
            paths: ["rwvs", "generated", "edited", "untracked", "ignored"]
                .map(at)
                .into(),
            ..Words::default()
        }
    }

    fn asked(ignored: Verdict) -> [Verdict; 5] {
        [
            Verdict::Free,
            keep([generated_file("generated")]),
            held([edit("edited", Seen::Changed)]),
            held([edit("untracked", Seen::Untracked)]),
            ignored,
        ]
    }

    fn all_kept() -> [Verdict; 5] {
        [
            Verdict::Free,
            keep([generated_file("generated")]),
            keep([persons_edit("edited")]),
            keep([persons_edit("untracked")]),
            keep([Kept::Persons(Persons::Ignored(at("ignored")))]),
        ]
    }

    #[test]
    fn written_over_by_a_switch_or_a_fast_forward_an_ignored_file_is_held_like_an_edit() {
        for over in [Over::Aligned, Over::FastForward] {
            assert_eq!(
                each(PathDeed::WritesOver(over), &no_word()),
                asked(held([Hold::Ignored(at("ignored"))]))
            );
        }
    }

    #[test]
    fn written_over_by_a_rebase_or_a_merge_an_ignored_file_goes_named_and_an_edit_is_held() {
        assert_eq!(
            each(PathDeed::WritesOver(Over::Replay), &no_word()),
            asked(named([Noted::IgnoredGoes(at("ignored"))]))
        );
    }

    #[test]
    fn a_path_named_to_be_restored_is_kept_and_written_whatever_stands_there() {
        assert_eq!(
            each(PathDeed::WritesOver(Over::Aligned), &word_for_all_of_them()),
            all_kept()
        );
    }

    #[test]
    fn a_path_that_goes_alone_is_judged_as_one_written_over() {
        let ignored_is_held = held([Hold::Ignored(at("ignored"))]);
        assert_eq!(each(PathDeed::Goes, &no_word()), asked(ignored_is_held));
        assert_eq!(each(PathDeed::Goes, &word_for_all_of_them()), all_kept());
    }

    #[test]
    fn a_repair_leaves_edits_and_ignored_files_until_the_word() {
        let ignored_is_held = held([Hold::Ignored(at("ignored"))]);
        assert_eq!(each(PathDeed::Repaired, &no_word()), asked(ignored_is_held));
        assert_eq!(
            each(PathDeed::Repaired, &word_for_all_of_them()),
            all_kept()
        );
    }

    #[test]
    fn a_tool_goes_on_from_a_file_no_integration_declares_once_that_is_kept_as_the_persons() {
        assert_eq!(each(PathDeed::ToolWrites, &no_word()), all_kept());
    }

    #[test]
    fn out_of_the_commits_every_file_stays_and_is_named() {
        let stays = ["rwvs", "generated", "edited", "untracked", "ignored"]
            .map(|path| named([Noted::StaysUncommitted(at(path))]));
        assert_eq!(each(PathDeed::OutOfCommits, &no_word()), stays);
    }

    #[test]
    fn into_a_commit_as_it_stands_goes_no_file_but_rwvs_inputs() {
        let edits = ["rwvs", "generated", "edited"].map(|path| held([edit(path, Seen::Changed)]));
        let [rwvs, generated, edited] = edits;
        assert_eq!(
            each(PathDeed::IntoCommit(Takes::AsItStands), &no_word()),
            [
                rwvs,
                generated,
                edited,
                held([edit("untracked", Seen::Untracked)]),
                held([Hold::Ignored(at("ignored"))]),
            ]
        );
        let facts = holding([
            ("rwv.toml", whole("old", "old", "mine")),
            ("sub/rwv.toml", whole("old", "old", "mine")),
        ]);
        let deed = || PathDeed::IntoCommit(Takes::AsItStands);
        assert_eq!(
            one(&facts, path("rwv.toml", deed()), &no_word()),
            Verdict::Free
        );
        assert_eq!(
            one(&facts, path("sub/rwv.toml", deed()), &no_word()),
            held([edit("sub/rwv.toml", Seen::Changed)])
        );
    }

    #[test]
    fn a_tools_output_goes_into_a_commit_only_from_this_run_and_over_an_untouched_file() {
        let deed = |ran_in_this_run| PathDeed::IntoCommit(Takes::ToolOutput { ran_in_this_run });
        let left_out = |path| held([Hold::ChangedBefore(at(path))]);
        let ignored_is_held = || held([Hold::Ignored(at("ignored"))]);
        assert_eq!(
            each(deed(true), &no_word()),
            [
                Verdict::Free,
                left_out("generated"),
                left_out("edited"),
                left_out("untracked"),
                ignored_is_held(),
            ]
        );
        assert_eq!(
            each(deed(false), &no_word()),
            [
                left_out("rwvs"),
                left_out("generated"),
                left_out("edited"),
                left_out("untracked"),
                ignored_is_held(),
            ]
        );
        let clean = nothing_in_it();
        assert_eq!(
            one(&clean, path("Cargo.lock", deed(true)), &no_word()),
            Verdict::Free
        );
    }

    #[test]
    fn a_new_lock_file_no_tool_wrote_in_this_run_is_named_and_left_out() {
        let mut facts = holding([("Cargo.lock", whole("", "", "from cargo"))]);
        generates(&mut facts, file("Cargo.lock"), Integration::WasOn, None);
        let deed = |ran_in_this_run| PathDeed::IntoCommit(Takes::ToolOutput { ran_in_this_run });
        assert_eq!(
            one(&facts, path("Cargo.lock", deed(false)), &no_word()),
            held([Hold::ChangedBefore(at("Cargo.lock"))])
        );
    }

    #[test]
    fn a_setter_commits_its_own_change_and_names_every_other_edit() {
        let facts = holding([
            ("rwv.toml", whole("old", "old", "mine")),
            (".gitattributes", whole("old", "old", "mine")),
            ("notes.md", whole("", "", "mine")),
        ]);
        for file in ["rwv.toml", ".gitattributes", "notes.md"] {
            assert_eq!(
                one(
                    &facts,
                    path(file, PathDeed::IntoCommit(Takes::OwnChange)),
                    &no_word()
                ),
                named([Noted::StaysUncommitted(at(file))])
            );
        }
        assert_eq!(
            one(
                &facts,
                path("README.md", PathDeed::IntoCommit(Takes::OwnChange)),
                &no_word()
            ),
            Verdict::Free
        );
    }

    #[test]
    fn a_hidden_manifest_goes_into_the_commit_and_a_hidden_edit_beside_a_setter_is_named() {
        let hidden = |committed: &str, file: &str| PathTexts::Compared {
            hidden: true,
            versions: Parts::Whole(versions(committed, committed, file)),
        };
        let facts = holding([("rwv.toml", hidden("old", "mine"))]);
        assert_eq!(
            one(
                &facts,
                path("rwv.toml", PathDeed::IntoCommit(Takes::AsItStands)),
                &no_word()
            ),
            Verdict::Free
        );
        assert_eq!(
            one(
                &facts,
                path("rwv.toml", PathDeed::IntoCommit(Takes::OwnChange)),
                &no_word()
            ),
            named([Noted::StaysUncommitted(at("rwv.toml"))])
        );
    }

    #[test]
    fn a_staged_text_that_stands_nowhere_else_is_kept_before_its_file_is_committed() {
        for file in ["rwv.toml", "rwv.lock"] {
            let facts = holding([(file, whole("old", "staged", "mine"))]);
            assert_eq!(
                one(
                    &facts,
                    path(file, PathDeed::IntoCommit(Takes::AsItStands)),
                    &no_word()
                ),
                keep([staged_text(file)])
            );
        }
        for file in ["rwv.toml", ".gitattributes"] {
            let facts = holding([(file, whole("old", "staged", "mine"))]);
            assert_eq!(
                one(
                    &facts,
                    path(file, PathDeed::IntoCommit(Takes::OwnChange)),
                    &no_word()
                ),
                Verdict::Keep {
                    kept: vec![staged_text(file)],
                    named: vec![Noted::StaysUncommitted(at(file))],
                }
            );
        }
    }

    #[test]
    fn a_staged_text_that_stands_nowhere_else_is_kept_where_the_file_has_the_incoming_bytes() {
        let mut facts = holding([("a", whole("A", "X", "Y"))]);
        writes(
            &mut facts,
            "a",
            Parts::Whole(brings("A", "Y")),
            Standing::SameBytes,
        );
        for over in [Over::Aligned, Over::FastForward, Over::Replay] {
            assert_eq!(
                one(&facts, moves(over), &no_word()),
                keep([staged_text("a")])
            );
        }
    }

    #[test]
    fn a_staged_text_goes_with_the_edit_it_was_staged_from_and_both_are_kept() {
        let facts = holding([("a", whole("A", "X", "Y"))]);
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &word_for_edits()),
            keep([persons_edit("a"), staged_text("a")])
        );
        let mut facts = holding([("Cargo.lock", whole("A", "X", "Y"))]);
        generates(&mut facts, file("Cargo.lock"), Integration::WasOn, None);
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &no_word()),
            keep([generated_file("Cargo.lock"), staged_text("Cargo.lock")])
        );
    }

    #[test]
    fn both_sides_of_a_conflict_go_into_no_commit() {
        let conflicted = PathTexts::Compared {
            hidden: false,
            versions: Parts::Whole(Versions {
                staged: Staged::Unsettled,
                ..versions("old", "", "marks")
            }),
        };
        let facts = holding([("rwv.toml", conflicted)]);
        for takes in [Takes::AsItStands, Takes::OwnChange] {
            assert_eq!(
                one(
                    &facts,
                    path("rwv.toml", PathDeed::IntoCommit(takes)),
                    &no_word()
                ),
                held([Hold::Unsettled(at("rwv.toml"))])
            );
        }
    }

    #[test]
    fn a_file_with_the_incoming_bytes_is_no_question() {
        let mut facts = holding([("new.rs", whole("", "", "new"))]);
        writes(
            &mut facts,
            "new.rs",
            Parts::Whole(brings("", "new")),
            Standing::SameBytes,
        );
        for over in [Over::Aligned, Over::FastForward, Over::Replay] {
            assert_eq!(one(&facts, moves(over), &no_word()), Verdict::Free);
        }
    }

    #[test]
    fn what_stands_in_the_way_and_git_tells_nothing_of_by_that_name_is_unknown() {
        for (stands, brought) in [("lib", "lib/x"), ("readme", "README")] {
            let mut facts = holding([(stands, whole("", "", "mine"))]);
            let new = || Parts::Whole(brings("", "new"));
            writes(&mut facts, brought, new(), Standing::File);
            for over in [Over::Aligned, Over::FastForward, Over::Replay] {
                match doubts(one(&facts, moves(over), &no_word())).as_slice() {
                    [Doubt::Unread(unread)] => {
                        assert_eq!(unread.question, Question::WhichTextsStand);
                    }
                    other => panic!("expected one unread fact, got {other:?}"),
                }
            }
            writes(&mut facts, brought, new(), Standing::Nothing);
            assert_eq!(
                one(&facts, moves(Over::FastForward), &no_word()),
                Verdict::Free
            );
        }
    }

    #[test]
    fn an_edit_on_a_path_nothing_writes_goes_along_and_holds_only_what_is_handed_to_git() {
        let hidden = PathTexts::Compared {
            hidden: true,
            versions: Parts::Whole(versions("old", "old", "mine")),
        };
        let mut facts = holding([
            ("edited", whole("old", "old", "mine")),
            ("hidden", hidden),
            ("untracked", whole("", "", "mine")),
            (".env", ignored()),
            ("rwv.toml", whole("old", "old", "mine")),
        ]);
        writes_in(
            &mut facts,
            &app(),
            [("other", Parts::Whole(brings("old", "new")))],
            [],
        );
        facts.standing.read(at("other"), Standing::File);
        for over in [Over::Aligned, Over::FastForward, Over::Replay] {
            assert_eq!(one(&facts, moves(over), &no_word()), Verdict::Free);
        }
        assert_eq!(
            one(
                &facts,
                Change::Checkout(app(), CheckoutDeed::HandedToGit),
                &no_word()
            ),
            held([
                edit("edited", Seen::Changed),
                edit("rwv.toml", Seen::Changed)
            ])
        );
    }

    #[test]
    fn a_hidden_path_is_held_where_its_bytes_were_changed_and_only_there() {
        let hidden = |file: &str| {
            let mut facts = holding([(
                "a",
                PathTexts::Compared {
                    hidden: true,
                    versions: Parts::Whole(versions("old", "old", file)),
                },
            )]);
            let brought = Parts::Whole(brings("old", "new"));
            writes(&mut facts, "a", brought, Standing::File);
            one(&facts, moves(Over::FastForward), &no_word())
        };
        assert_eq!(hidden("old"), Verdict::Free);
        assert_eq!(hidden("mine"), held([edit("a", Seen::Hidden)]));
    }

    #[test]
    fn sparse_is_neither_an_edit_nor_a_deletion() {
        let mut facts = holding([("a", PathTexts::Sparse)]);
        let brought = Parts::Whole(brings("old", "new"));
        writes(&mut facts, "a", brought, Standing::Nothing);
        assert_eq!(one(&facts, moves(Over::Replay), &no_word()), Verdict::Free);
        assert_eq!(
            one(&facts, goes(Leaving::MemberDropped), &no_word()),
            Verdict::Free
        );
    }

    #[test]
    fn a_folder_in_the_way_is_held_by_what_a_person_has_in_it() {
        let mut facts = holding([("a/mine", whole("", "", "mine")), ("a/log", ignored())]);
        writes(
            &mut facts,
            "a",
            Parts::Whole(brings("", "new")),
            Standing::Folder {
                files: vec!["mine".to_owned(), "log".to_owned(), "tracked".to_owned()],
                repositories: vec![app().inside("a/clone")],
            },
        );
        assert_eq!(
            one(&facts, moves(Over::FastForward), &no_word()),
            held([
                edit("a/mine", Seen::Untracked),
                Hold::Ignored(at("a/log")),
                Hold::Clone(app().inside("a/clone")),
            ])
        );
    }

    #[test]
    fn a_changed_lock_file_never_holds_a_move_and_is_kept_with_the_mark() {
        let mut facts = holding([("Cargo.lock", whole("old", "old", "updated"))]);
        generates(&mut facts, file("Cargo.lock"), Integration::WasOn, None);
        let brought = Parts::Whole(brings("old", "new"));
        writes(&mut facts, "Cargo.lock", brought, Standing::File);
        for over in [Over::Aligned, Over::FastForward, Over::Replay] {
            assert_eq!(
                one(&facts, moves(over), &no_word()),
                keep([generated_file("Cargo.lock")])
            );
        }
    }

    #[test]
    fn on_the_way_back_everything_that_stands_is_kept_as_the_persons_but_what_is_generated_and_ignored(
    ) {
        let hidden = PathTexts::Compared {
            hidden: true,
            versions: Parts::Whole(versions("old", "old", "mine")),
        };
        let mut facts = holding([
            ("edited", whole("old", "old", "mine")),
            ("hidden", hidden),
            ("Cargo.lock", whole("old", "old", "updated")),
            (".env", ignored()),
            ("package-lock.json", ignored()),
        ]);
        for path in ["Cargo.lock", "package-lock.json"] {
            generates(&mut facts, file(path), Integration::WasOn, None);
        }
        let paths = [
            "edited",
            "hidden",
            "Cargo.lock",
            ".env",
            "package-lock.json",
        ];
        for path in paths {
            facts.standing.read(at(path), Standing::File);
        }
        let brought = paths.map(|path| (path, Parts::Whole(brings("old", "new"))));
        writes_in(&mut facts, &app(), brought, []);
        let verdicts = paths.map(|p| {
            one(
                &facts,
                path(p, PathDeed::WritesOver(Over::WayBack)),
                &no_word(),
            )
        });
        assert_eq!(
            verdicts,
            [
                keep([persons_edit("edited")]),
                keep([persons_edit("hidden")]),
                keep([persons_edit("Cargo.lock")]),
                keep([Kept::Persons(Persons::Ignored(at(".env")))]),
                named([Noted::IgnoredGoes(at("package-lock.json"))]),
            ]
        );
    }

    #[test]
    fn a_clone_on_a_path_to_be_written_is_held_whatever_was_said() {
        let clone = app().inside("clone");
        let mut facts = holding([("clone", whole("old", "old", ""))]);
        writes(
            &mut facts,
            "clone",
            Parts::Whole(brings("old", "new")),
            Standing::Repository(clone.clone()),
        );
        let mut deeds = vec![PathDeed::ToolWrites, PathDeed::Goes, PathDeed::Repaired];
        for over in [
            Over::Aligned,
            Over::FastForward,
            Over::Replay,
            Over::WayBack,
        ] {
            deeds.push(PathDeed::WritesOver(over));
        }
        for deed in deeds {
            for word in [no_word(), every_word()] {
                assert_eq!(
                    one(&facts, path("clone", deed.clone()), &word),
                    held([Hold::Clone(clone.clone())]),
                    "{deed:?}"
                );
            }
        }
    }

    #[test]
    fn a_repository_where_a_path_leads_holds_that_path_whatever_was_said() {
        let clone = app().inside("clone");
        let words = Words {
            edits_in: BTreeSet::from([app()]),
            paths: ["clone", "clone/a"].map(at).into(),
            regions: ["clone", "clone/a"].map(|p| part(p, members())).into(),
            ..every_word()
        };
        for in_a_files_place in [true, false] {
            for stands in [Standing::File, Standing::Nothing, Standing::SameBytes] {
                let there = PathTexts::Repository { in_a_files_place };
                let mut facts = holding([("clone", there)]);
                let paths = ["clone", "clone/a"];
                for path in paths {
                    facts.standing.read(at(path), stands.clone());
                    nobody_generates(&mut facts, path);
                    for of in [members(), pin()] {
                        let would = WouldWrite::RwvsOwn { now: None };
                        let of = Written::Region(part(path, of));
                        facts.would_write.read(of.clone(), would);
                        facts.last_wrote.read(of, LastWrote::NoRecord);
                    }
                }
                let brought = paths.map(|path| (path, Parts::Whole(brings("old", "new"))));
                writes_in(&mut facts, &app(), brought, []);
                for to in paths {
                    let over = |over| path(to, PathDeed::WritesOver(over));
                    for deed in [
                        over(Over::Aligned),
                        over(Over::FastForward),
                        over(Over::Replay),
                        over(Over::WayBack),
                        path(to, PathDeed::ToolWrites),
                        path(to, PathDeed::Goes),
                        path(to, PathDeed::Repaired),
                        path(to, PathDeed::IntoCommit(Takes::AsItStands)),
                        path(to, PathDeed::IntoCommit(Takes::OwnChange)),
                        Change::Region(part(to, members()), RegionDeed::WritesOver),
                        Change::Region(part(to, members()), RegionDeed::Goes),
                        Change::Region(part(to, members()), RegionDeed::IntoCommit),
                        Change::Region(part(to, pin()), RegionDeed::WritesOver),
                    ] {
                        assert_eq!(
                            one(&facts, deed.clone(), &words),
                            held([Hold::Clone(clone.clone())]),
                            "{deed:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn a_clone_in_an_ignored_folder_goes_named_under_a_rebase_and_is_held_everywhere_else() {
        let clone = app().inside("clone");
        let mut facts = holding([("clone", ignored())]);
        writes(
            &mut facts,
            "clone",
            Parts::Whole(brings("", "new")),
            Standing::Repository(clone.clone()),
        );
        assert_eq!(
            one(&facts, moves(Over::Replay), &no_word()),
            named([Noted::CloneGoes(clone.clone())])
        );
        for over in [Over::Aligned, Over::FastForward] {
            assert_eq!(
                one(&facts, moves(over), &no_word()),
                held([Hold::Clone(clone.clone())])
            );
        }
        assert_eq!(
            one(
                &facts,
                path("clone", PathDeed::WritesOver(Over::WayBack)),
                &every_word()
            ),
            held([Hold::Clone(clone)])
        );
    }

    #[test]
    fn a_generated_file_that_git_ignores_goes_named_only_where_its_integration_was_on() {
        let on = |integration| {
            let mut facts = holding([("package-lock.json", ignored())]);
            generates(&mut facts, file("package-lock.json"), integration, None);
            facts.standing.read(at("package-lock.json"), Standing::File);
            facts
        };
        let deeds = [PathDeed::ToolWrites, PathDeed::Goes, PathDeed::Repaired];
        for integration in [Integration::WasOn, Integration::GoesOffInThisRun] {
            for deed in deeds.clone() {
                assert_eq!(
                    one(
                        &on(integration),
                        path("package-lock.json", deed),
                        &no_word()
                    ),
                    named([Noted::IgnoredGoes(at("package-lock.json"))])
                );
            }
        }
        let switched_on = on(Integration::GoesOnInThisRun);
        assert_eq!(
            one(
                &switched_on,
                path("package-lock.json", PathDeed::ToolWrites),
                &no_word()
            ),
            keep([Kept::Persons(Persons::Ignored(at("package-lock.json")))])
        );
    }

    #[test]
    fn an_ignored_file_changed_since_rwv_wrote_it_goes_only_if_its_integration_goes_off_in_this_run(
    ) {
        let goes = || named([Noted::IgnoredGoes(at("Cargo.lock"))]);
        let stays = || held([Hold::Ignored(at("Cargo.lock"))]);
        for (integration, last, verdict) in [
            (Integration::GoesOffInThisRun, Some("old"), goes()),
            (Integration::WasOff, Some("old"), stays()),
            (Integration::WasOff, None, stays()),
            (Integration::WasOff, Some("updated"), goes()),
        ] {
            let mut facts = holding([("Cargo.lock", ignored())]);
            generates(&mut facts, file("Cargo.lock"), integration, last);
            let stands = Standing::Text(super::super::facts::Digest::of(b"updated"));
            facts.standing.read(at("Cargo.lock"), stands);
            assert_eq!(
                one(&facts, path("Cargo.lock", PathDeed::Goes), &no_word()),
                verdict,
                "{integration:?}, {last:?}"
            );
        }
    }

    #[test]
    fn what_stood_at_the_paths_of_an_integration_switched_on_is_kept_as_the_persons() {
        let mut facts = holding([("Cargo.lock", whole("", "", "mine"))]);
        generates(
            &mut facts,
            file("Cargo.lock"),
            Integration::GoesOnInThisRun,
            None,
        );
        facts.standing.read(at("Cargo.lock"), Standing::File);
        assert_eq!(
            one(&facts, path("Cargo.lock", PathDeed::ToolWrites), &no_word()),
            keep([persons_edit("Cargo.lock")])
        );
    }

    #[test]
    fn a_changed_file_of_an_integration_that_goes_off_is_kept_with_the_mark_and_goes() {
        let mut facts = holding([("Cargo.lock", whole("old", "old", "updated"))]);
        generates(
            &mut facts,
            file("Cargo.lock"),
            Integration::GoesOffInThisRun,
            Some("old"),
        );
        facts.standing.read(at("Cargo.lock"), Standing::File);
        assert_eq!(
            one(&facts, path("Cargo.lock", PathDeed::Goes), &no_word()),
            keep([generated_file("Cargo.lock")])
        );
    }

    #[test]
    fn a_changed_generated_file_is_kept_before_its_tool_goes_on_from_it() {
        let mut facts = holding([("Cargo.lock", whole("old", "old", "updated"))]);
        generates(
            &mut facts,
            file("Cargo.lock"),
            Integration::WasOn,
            Some("old"),
        );
        facts.standing.read(at("Cargo.lock"), Standing::File);
        for deed in [PathDeed::ToolWrites, PathDeed::Repaired] {
            assert_eq!(
                one(&facts, path("Cargo.lock", deed), &no_word()),
                keep([generated_file("Cargo.lock")])
            );
        }
    }

    #[test]
    fn a_lock_as_rwv_last_wrote_it_is_written_over_and_any_other_edit_of_it_is_held() {
        let lock = |file_text: &str| {
            let mut facts = holding([("rwv.lock", whole("old", "old", file_text))]);
            facts
                .would_write
                .read(file("rwv.lock"), WouldWrite::RwvsOwn { now: None });
            facts.last_wrote.read(
                file("rwv.lock"),
                LastWrote::Content(Digest::of(b"from rwv")),
            );
            let brought = Parts::Whole(brings("old", "new"));
            writes(&mut facts, "rwv.lock", brought, Standing::File);
            one(&facts, moves(Over::Replay), &no_word())
        };
        assert_eq!(lock("from rwv"), Verdict::Free);
        assert_eq!(lock("mine"), held([edit("rwv.lock", Seen::Changed)]));
    }

    fn with_region(rwvs: Versions, rest: Versions) -> Facts {
        let mut facts = holding([("Cargo.toml", split(members(), rwvs, rest))]);
        generates(
            &mut facts,
            Written::Region(part("Cargo.toml", members())),
            Integration::WasOn,
            Some("rwv's"),
        );
        facts
    }

    fn region(deed: RegionDeed) -> Change {
        Change::Region(part("Cargo.toml", members()), deed)
    }

    fn word_for_the_region() -> Words {
        Words {
            regions: BTreeSet::from([part("Cargo.toml", members())]),
            ..Words::default()
        }
    }

    #[test]
    fn a_line_of_the_persons_in_rwvs_part_leaves_that_part_until_the_word() {
        let theirs = with_region(
            versions("old", "old", "rwv's and mine"),
            versions("rest", "rest", "rest"),
        );
        let changed = part("Cargo.toml", members());
        for deed in [RegionDeed::WritesOver, RegionDeed::Repaired] {
            assert_eq!(
                one(&theirs, region(deed.clone()), &no_word()),
                held([Hold::Region(changed.clone())])
            );
            assert_eq!(
                one(&theirs, region(deed), &word_for_the_region()),
                keep([Kept::Region(changed.clone())])
            );
        }
        let rwvs = with_region(
            versions("old", "old", "rwv's"),
            versions("rest", "rest", "mine"),
        );
        let committed = with_region(
            versions("by hand", "by hand", "by hand"),
            versions("rest", "rest", "mine"),
        );
        for facts in [rwvs, committed] {
            for deed in [RegionDeed::WritesOver, RegionDeed::Repaired] {
                assert_eq!(one(&facts, region(deed), &no_word()), Verdict::Free);
            }
        }
    }

    #[test]
    fn a_changed_part_is_kept_and_goes_when_its_integration_goes_off() {
        let facts = with_region(
            versions("old", "old", "rwv's and mine"),
            versions("rest", "rest", "mine"),
        );
        assert_eq!(
            one(&facts, region(RegionDeed::Goes), &no_word()),
            keep([Kept::Region(part("Cargo.toml", members()))])
        );
    }

    #[test]
    fn with_its_folder_a_changed_part_of_rwvs_is_kept_and_the_persons_part_is_held() {
        let whole_folder = || goes(Leaving::WithItsWorkweave);
        let in_rwvs_part = with_region(
            versions("old", "old", "rwv's and mine"),
            versions("rest", "rest", "rest"),
        );
        assert_eq!(
            one(&in_rwvs_part, whole_folder(), &no_word()),
            keep([Kept::Region(part("Cargo.toml", members()))])
        );
        let in_the_rest = with_region(
            versions("old", "old", "old"),
            versions("rest", "rest", "mine"),
        );
        assert_eq!(
            one(&in_the_rest, whole_folder(), &no_word()),
            held([edit("Cargo.toml", Seen::Changed)])
        );
    }

    #[test]
    fn a_part_nobody_generates_is_the_persons() {
        let mut facts = with_region(
            versions("mine", "mine", "mine"),
            versions("rest", "rest", "rest"),
        );
        let part = part("Cargo.toml", members());
        facts
            .would_write
            .read(Written::Region(part.clone()), WouldWrite::Nothing);
        for deed in [
            RegionDeed::WritesOver,
            RegionDeed::Repaired,
            RegionDeed::Goes,
            RegionDeed::IntoCommit,
        ] {
            assert_eq!(
                one(&facts, region(deed), &no_word()),
                held([Hold::Region(part.clone())])
            );
        }
    }

    #[test]
    fn a_part_that_cannot_be_worked_out_is_unknown_even_where_it_is_as_committed() {
        let mut facts = nothing_in_it();
        facts.would_write.could_not_read(
            Written::Region(part("Cargo.toml", members())),
            "the folder of lib is missing",
        );
        let verdict = one(&facts, region(RegionDeed::WritesOver), &no_word());
        assert_eq!(doubts(verdict).len(), 1);
    }

    #[test]
    fn only_rwvs_part_goes_into_a_commit_and_the_persons_part_stays_out_staged_or_not() {
        for staged in ["rest", "mine"] {
            let facts = with_region(
                versions("old", "old", "rwv's"),
                versions("rest", staged, "mine"),
            );
            assert_eq!(
                one(&facts, region(RegionDeed::IntoCommit), &no_word()),
                Verdict::Free
            );
            assert_eq!(
                one(
                    &facts,
                    path("Cargo.toml", PathDeed::IntoCommit(Takes::OwnChange)),
                    &no_word()
                ),
                named([Noted::StaysUncommitted(at("Cargo.toml"))])
            );
        }
        let only_rwvs = with_region(
            versions("old", "old", "rwv's"),
            versions("rest", "rest", "rest"),
        );
        assert_eq!(
            one(
                &only_rwvs,
                path("Cargo.toml", PathDeed::IntoCommit(Takes::OwnChange)),
                &no_word()
            ),
            Verdict::Free
        );
    }

    fn move_over(rwvs: (&str, &str), rest: (&str, &str), over: Over, facts: Facts) -> Verdict {
        let mut facts = facts;
        let brought = Parts::Split {
            rwvs: BTreeMap::from([(members(), brings(rwvs.0, rwvs.1))]),
            rest: brings(rest.0, rest.1),
        };
        writes(&mut facts, "Cargo.toml", brought, Standing::File);
        one(&facts, moves(over), &no_word())
    }

    #[test]
    fn a_line_in_rwvs_part_is_kept_where_a_composing_move_changes_that_part_and_stays_elsewhere() {
        let theirs = || {
            with_region(
                versions("old", "old", "rwv's and mine"),
                versions("rest", "rest", "rest"),
            )
        };
        let changed = part("Cargo.toml", members());
        for over in [Over::FastForward, Over::Replay] {
            assert_eq!(
                move_over(("old", "new"), ("rest", "rest"), over, theirs()),
                keep([Kept::Region(changed.clone())])
            );
        }
        assert_eq!(
            move_over(("old", "new"), ("rest", "rest"), Over::Aligned, theirs()),
            named([Noted::RegionStays(changed)])
        );
        assert_eq!(
            move_over(("old", "old"), ("rest", "new"), Over::Replay, theirs()),
            Verdict::Free
        );
    }

    #[test]
    fn an_edit_in_the_persons_part_is_held_only_where_the_move_changes_that_part() {
        let theirs = || {
            with_region(
                versions("old", "old", "old"),
                versions("rest", "rest", "mine"),
            )
        };
        for over in [Over::Aligned, Over::FastForward, Over::Replay] {
            assert_eq!(
                move_over(("old", "new"), ("rest", "rest"), over, theirs()),
                Verdict::Free
            );
            assert_eq!(
                move_over(("old", "new"), ("rest", "new"), over, theirs()),
                held([edit("Cargo.toml", Seen::Changed)])
            );
        }
    }

    #[test]
    fn the_word_for_a_checkout_covers_a_persons_text_in_a_part_nobody_generates() {
        let mut facts = with_region(versions("a", "a", "mine"), versions("rest", "rest", "rest"));
        let region = part("Cargo.toml", members());
        facts
            .would_write
            .read(Written::Region(region.clone()), WouldWrite::Nothing);
        let deed = || goes(Leaving::WithItsWorkweave);
        assert_eq!(
            one(&facts, deed(), &no_word()),
            held([Hold::Region(region)])
        );
        assert_eq!(
            one(&facts, deed(), &word_for_edits()),
            keep([persons_edit("Cargo.toml")])
        );
    }

    fn pin() -> Region {
        Region::Pin(RepoPath::new("local/app").unwrap())
    }

    fn pinned(committed: &str, file: &str, last: LastWrote) -> Facts {
        let mut facts = holding([(
            "rwv.lock",
            split(
                pin(),
                versions(committed, committed, file),
                versions("rest", "rest", "rest"),
            ),
        )]);
        facts
            .last_wrote
            .read(Written::Region(part("rwv.lock", pin())), last);
        facts
    }

    fn pin_written(facts: &Facts, words: &Words) -> Verdict {
        let change = Change::Region(part("rwv.lock", pin()), RegionDeed::WritesOver);
        one(facts, change, words)
    }

    #[test]
    fn a_pin_set_by_word_is_moved_by_no_verb_committed_or_typed_in() {
        let by_the_verb = pinned("back", "back", LastWrote::ByWord);
        let typed_in = pinned("old", "back", LastWrote::Content(Digest::of(b"old")));
        let typed_in_with_no_record = pinned("old", "back", LastWrote::NoRecord);
        for facts in [by_the_verb, typed_in, typed_in_with_no_record] {
            assert_eq!(
                pin_written(&facts, &no_word()),
                held([Hold::Pin(part("rwv.lock", pin()))])
            );
        }
        let follow_the_checkout_again = Words {
            regions: BTreeSet::from([part("rwv.lock", pin())]),
            ..Words::default()
        };
        assert_eq!(
            pin_written(
                &pinned("back", "back", LastWrote::ByWord),
                &follow_the_checkout_again
            ),
            named([Noted::PinGoes(part("rwv.lock", pin()))])
        );
    }

    #[test]
    fn a_pin_rwv_recorded_is_moved_whether_it_was_committed_or_not() {
        let recorded = LastWrote::Content(Digest::of(b"recorded"));
        for facts in [
            pinned("recorded", "recorded", LastWrote::NoRecord),
            pinned("old", "recorded", recorded),
        ] {
            assert_eq!(pin_written(&facts, &no_word()), Verdict::Free);
        }
    }

    #[test]
    fn a_lock_whose_entries_cannot_be_told_apart_is_no_pins_to_write() {
        let mut facts = holding([("rwv.lock", whole("old", "old", "no lock"))]);
        facts.last_wrote.read(
            Written::Region(part("rwv.lock", pin())),
            LastWrote::NoRecord,
        );
        assert_eq!(
            pin_written(&facts, &no_word()),
            held([edit("rwv.lock", Seen::Changed)])
        );
        let unsettled = PathTexts::Compared {
            hidden: false,
            versions: Parts::Whole(Versions {
                staged: Staged::Unsettled,
                ..versions("old", "", "marks")
            }),
        };
        facts
            .texts
            .read(app(), differing([("rwv.lock", unsettled)]));
        assert_eq!(
            pin_written(&facts, &no_word()),
            held([Hold::Unsettled(at("rwv.lock"))])
        );
    }

    /// A lock with both sides of a conflict, to be settled yet and handed to
    /// git with its marks.
    fn unsettled_locks() -> [PathTexts; 2] {
        let marks = Text {
            kind: TextKind::Conflicted,
            ..text("marks")
        };
        [Staged::Unsettled, Staged::Text(marks.clone())].map(|staged| PathTexts::Compared {
            hidden: false,
            versions: Parts::Whole(Versions {
                committed: Some(text("old")),
                staged,
                file: Some(marks.clone()),
            }),
        })
    }

    #[test]
    fn an_unsettled_lock_is_held_whatever_is_done_to_it_but_for_the_word_for_edits() {
        let of_a_pin = [
            RegionDeed::WritesOver,
            RegionDeed::Repaired,
            RegionDeed::Goes,
            RegionDeed::IntoCommit,
            RegionDeed::FollowsCopy(commit(NEXT)),
        ]
        .map(|deed| Change::Region(part("rwv.lock", pin()), deed));
        let of_the_file = [
            PathDeed::WritesOver(Over::Aligned),
            PathDeed::WritesOver(Over::FastForward),
            PathDeed::WritesOver(Over::Replay),
            PathDeed::ToolWrites,
            PathDeed::Goes,
            PathDeed::Repaired,
        ]
        .map(|deed| path("rwv.lock", deed));
        let into_a_commit = [
            PathDeed::IntoCommit(Takes::AsItStands),
            PathDeed::IntoCommit(Takes::OwnChange),
            PathDeed::IntoCommit(Takes::ToolOutput {
                ran_in_this_run: true,
            }),
        ]
        .map(|deed| path("rwv.lock", deed));
        let to_git = Change::Checkout(app(), CheckoutDeed::HandedToGit);
        let of_its_checkout = vec![goes(Leaving::WithItsWorkweave)];
        let uncovered = of_a_pin.into_iter().chain(into_a_commit).chain([to_git]);
        let for_the_path = Words {
            paths: BTreeSet::from([at("rwv.lock")]),
            ..no_word()
        };
        let for_the_pin = Words {
            regions: BTreeSet::from([part("rwv.lock", pin())]),
            ..no_word()
        };
        let words = [&no_word(), &for_the_pin, &for_the_path, &word_for_edits()];
        let changes = [
            (uncovered.collect(), None),
            (of_the_file.to_vec(), Some(&for_the_path)),
            (of_its_checkout, Some(&word_for_edits())),
        ];
        let changes: Vec<(Change, Option<&Words>)> = changes
            .into_iter()
            .flat_map(|(changes, word)| changes.into_iter().map(move |change| (change, word)))
            .collect();
        let mut others = Vec::new();
        for lock in unsettled_locks() {
            for standing in [Standing::File, Standing::SameBytes] {
                let mut facts = holding([("rwv.lock", lock.clone())]);
                let brought = Parts::Whole(brings("old", "new"));
                writes(&mut facts, "rwv.lock", brought, standing);
                let file = Written::File(at("rwv.lock"));
                let own = WouldWrite::RwvsOwn { now: None };
                facts.would_write.read(file.clone(), own);
                facts.last_wrote.read(file, LastWrote::NoRecord);
                let region = Written::Region(part("rwv.lock", pin()));
                facts.last_wrote.read(region, LastWrote::NoRecord);
                for (change, covers) in &changes {
                    for words in words {
                        let expected = match *covers == Some(words) {
                            true => keep([persons_edit("rwv.lock")]),
                            false => held([Hold::Unsettled(at("rwv.lock"))]),
                        };
                        let verdict = one(&facts, change.clone(), words);
                        if verdict != expected {
                            others.push(format!("{change:?}: {verdict:?}"));
                        }
                    }
                }
            }
        }
        assert!(others.is_empty(), "{}", others.join("\n"));
    }

    #[test]
    fn on_the_way_back_an_unsettled_lock_is_kept_and_written() {
        for lock in unsettled_locks() {
            let mut facts = holding([("rwv.lock", lock)]);
            let brought = Parts::Whole(brings("old", "new"));
            writes(&mut facts, "rwv.lock", brought, Standing::File);
            let file = Written::File(at("rwv.lock"));
            let own = WouldWrite::RwvsOwn { now: None };
            facts.would_write.read(file.clone(), own);
            let of_the_marks = LastWrote::Content(Digest::of(b"marks"));
            facts.last_wrote.read(file, of_the_marks);
            let back = PathDeed::WritesOver(Over::WayBack);
            assert_eq!(
                one(&facts, path("rwv.lock", back), &no_word()),
                keep([persons_edit("rwv.lock")])
            );
        }
    }

    #[test]
    fn on_the_way_back_a_pin_set_by_word_is_kept_and_its_lock_written() {
        let mut facts = pinned("old", "back", LastWrote::ByWord);
        facts.standing.read(at("rwv.lock"), Standing::File);
        let brought = Parts::Split {
            rwvs: BTreeMap::from([(pin(), brings("old", "older"))]),
            rest: brings("rest", "rest"),
        };
        writes_in(&mut facts, &app(), [("rwv.lock", brought)], []);
        let back = || path("rwv.lock", PathDeed::WritesOver(Over::WayBack));
        assert_eq!(
            one(&facts, back(), &no_word()),
            keep([persons_edit("rwv.lock")])
        );
        let recorded = LastWrote::Content(Digest::of(b"back"));
        facts
            .last_wrote
            .read(Written::Region(part("rwv.lock", pin())), recorded);
        assert_eq!(one(&facts, back(), &no_word()), Verdict::Free);
    }

    #[test]
    fn a_pin_with_both_sides_of_a_conflict_is_held() {
        let mut facts = pinned("old", "marks", LastWrote::NoRecord);
        let unsettled = Versions {
            staged: Staged::Unsettled,
            ..versions("old", "", "marks")
        };
        let lock = split(pin(), unsettled, versions("rest", "rest", "rest"));
        facts.texts.read(app(), differing([("rwv.lock", lock)]));
        assert_eq!(
            pin_written(&facts, &no_word()),
            held([Hold::Unsettled(at("rwv.lock"))])
        );
    }

    #[test]
    fn a_pin_follows_the_copy_a_rebase_made_of_its_commit_and_that_is_said() {
        let facts = pinned("back", "back", LastWrote::ByWord);
        let deed = RegionDeed::FollowsCopy(commit(NEXT));
        assert_eq!(
            one(
                &facts,
                Change::Region(part("rwv.lock", pin()), deed),
                &no_word()
            ),
            named([Noted::PinFollows {
                pin: part("rwv.lock", pin()),
                to: commit(NEXT),
            }])
        );
    }

    #[test]
    fn another_entry_typed_into_the_lock_stays_out_of_a_setters_commit_and_is_named() {
        let facts = pinned("old", "back", LastWrote::NoRecord);
        let deed = PathDeed::IntoCommit(Takes::OwnChange);
        assert_eq!(
            one(&facts, path("rwv.lock", deed), &no_word()),
            named([Noted::StaysUncommitted(at("rwv.lock"))])
        );
    }

    #[test]
    fn a_pin_typed_in_holds_the_folder_it_goes_with_and_one_rwv_recorded_does_not() {
        let recorded = LastWrote::Content(Digest::of(b"recorded"));
        assert_eq!(
            one(
                &pinned("old", "recorded", recorded),
                goes(Leaving::WithItsWorkweave),
                &no_word()
            ),
            Verdict::Free
        );
        assert_eq!(
            one(
                &pinned("old", "back", LastWrote::NoRecord),
                goes(Leaving::WithItsWorkweave),
                &no_word()
            ),
            held([Hold::Pin(part("rwv.lock", pin()))])
        );
    }

    fn root() -> RootAt {
        RootAt(PathBuf::from("/w/feat"))
    }

    fn entry(name: &str) -> EntryAt {
        EntryAt {
            root: root(),
            name: name.to_owned(),
        }
    }

    fn at_the_root(what: RootEntry) -> Facts {
        let mut facts = Facts::default();
        let entries = BTreeMap::from([("it".to_owned(), what)]);
        facts.root_entries.read(root(), RootEntries(entries));
        facts
            .inside
            .read(Folder(root().0.join("it")), RepositoriesInside::default());
        facts
    }

    fn entry_is(what: RootEntry, deed: EntryDeed, words: &Words) -> Verdict {
        one(&at_the_root(what), Change::Entry(entry("it"), deed), words)
    }

    fn word_for_the_entry() -> Words {
        Words {
            entries: BTreeSet::from([entry("it")]),
            ..Words::default()
        }
    }

    fn elsewhere() -> PathBuf {
        PathBuf::from("/home/notes")
    }

    #[test]
    fn with_its_root_goes_what_rwv_made_unsaid_and_what_is_declared_disposable_named() {
        let with = |what| entry_is(what, EntryDeed::GoesWithItsRoot, &no_word());
        let link = RootEntry::LinkAsMade { to: elsewhere() };
        for rwvs in [RootEntry::Rwvs, RootEntry::CopyAsMade, link] {
            assert_eq!(with(rwvs), Verdict::Free);
        }
        for declared in [RootEntry::Disposable, RootEntry::ToolOutput] {
            assert_eq!(with(declared), named([Noted::EntryGoes(entry("it"))]));
        }
    }

    #[test]
    fn a_file_of_the_persons_at_a_root_is_held_and_goes_for_good_by_the_word() {
        for theirs in [RootEntry::CopyChanged, RootEntry::Undeclared] {
            for deed in [EntryDeed::GoesWithItsRoot, EntryDeed::Goes] {
                assert_eq!(
                    entry_is(theirs.clone(), deed, &no_word()),
                    held([Hold::Entry(entry("it"), theirs.clone())])
                );
                assert_eq!(
                    entry_is(theirs.clone(), deed, &word_for_the_entry()),
                    named([Noted::EntryGoesForGood(entry("it"))])
                );
            }
        }
    }

    #[test]
    fn the_word_for_an_entry_covers_a_repository_in_it_that_is_told_without_the_word() {
        use super::super::change::StoreAt;
        use super::super::facts::{BranchMoved, Inside, WorkInside};
        let tools = CheckoutAt(root().0.join("it/tools"));
        let of_the_entry = |what| {
            let mut facts = at_the_root(what);
            let inside = Inside {
                store: StoreAt(tools.0.join(".git")),
                store_is_inside: true,
                submodule: false,
                work: WorkInside::OnlyFetched {
                    from_a_folder_here: false,
                },
            };
            let inside = RepositoriesInside([(tools.clone(), inside)].into());
            facts.inside.read(Folder(root().0.join("it")), inside);
            let mine = differing([("a", whole("", "", "mine"))]);
            facts.texts.read(tools.clone(), mine);
            facts.branch_moved.read(tools.clone(), BranchMoved::No);
            facts
        };
        let edited = PathAt::new(&tools, "a");
        let holds = Hold::Inside(
            tools.clone(),
            vec![Hold::Edit {
                at: edited.clone(),
                seen: Seen::Untracked,
            }],
        );
        let goes = || Change::Entry(entry("it"), EntryDeed::GoesWithItsRoot);
        let undeclared = of_the_entry(RootEntry::Undeclared);
        assert_eq!(
            one(&undeclared, goes(), &no_word()),
            held([
                Hold::Entry(entry("it"), RootEntry::Undeclared),
                holds.clone()
            ])
        );
        assert_eq!(
            one(&undeclared, goes(), &word_for_the_entry()),
            named([
                Noted::EntryGoesForGood(entry("it")),
                Noted::GoesForGood(Persons::Edit(edited)),
                Noted::CloneGoes(tools.clone()),
            ])
        );
        let disposable = of_the_entry(RootEntry::Disposable);
        assert_eq!(
            one(&disposable, goes(), &word_for_the_entry()),
            held([holds])
        );
    }

    #[test]
    fn a_persons_link_goes_with_its_root_or_by_the_word_named_with_where_it_led() {
        let link = || RootEntry::PersonsLink { to: elsewhere() };
        let goes = named([Noted::LinkGoes {
            at: root().0.join("it"),
            to: elsewhere(),
        }]);
        assert_eq!(
            entry_is(link(), EntryDeed::GoesWithItsRoot, &no_word()),
            goes
        );
        assert_eq!(
            entry_is(link(), EntryDeed::Goes, &word_for_the_entry()),
            goes
        );
        for deed in [EntryDeed::Goes, EntryDeed::WritesOver, EntryDeed::TakenIn] {
            assert_eq!(
                entry_is(link(), deed, &no_word()),
                held([Hold::Entry(entry("it"), link())])
            );
        }
    }

    #[test]
    fn where_rwvs_link_belongs_a_real_file_stays_and_only_a_repair_takes_a_tools_in() {
        for real in [RootEntry::Undeclared, RootEntry::ToolOutput] {
            assert_eq!(
                entry_is(real.clone(), EntryDeed::WritesOver, &word_for_the_entry()),
                held([Hold::Entry(entry("it"), real)])
            );
        }
        assert_eq!(
            entry_is(RootEntry::ToolOutput, EntryDeed::TakenIn, &no_word()),
            Verdict::Free
        );
    }

    #[test]
    fn nothing_under_a_name_at_a_root_that_was_read_is_free() {
        let facts = at_the_root(RootEntry::Undeclared);
        let other = Change::Entry(entry("other"), EntryDeed::WritesOver);
        assert_eq!(one(&facts, other, &no_word()), Verdict::Free);
    }
}
