//! Checkouts, the stores they're linked to, and repositories inside them.

use super::change::{
    BranchAt, CheckoutAt, CheckoutDeed, InsideDeed, Leaving, Over, PathAt, RecordAt, RefAt, Region,
    StoreAt, StoreDeed, Thing,
};
use super::facts::{
    unread, AtPath, AtRemote, BranchMoved, CheckoutState, CommitAt, Folder, Inside, Landed, Leads,
    OwnInStore, Parts, PathTexts, PlaceOf, RepositoriesInside, Standing, Stands, StartedBy,
    Versions, WhyUnread, WorkInside, Writes,
};
use super::files::Manner;
use super::{Doubt, Found, Hold, Kept, List, Noted, Persons};
use crate::vcs::{CommitId, HeldAlone, HeldKind, StoppedKind};

impl List<'_> {
    /// A place only the person's link leads to may be written, and nothing in
    /// it taken away.
    pub(super) fn place(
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

    /// An operation rwv stopped is rwv's to end and to go on with.
    fn in_use(&self, found: &mut Found, state: &CheckoutState, rwv_ends_its_own: bool) {
        if let Some(stopped) = &state.stopped {
            if !(rwv_ends_its_own && stopped.started_by == StartedBy::Rwv) {
                found.held.push(Hold::Stopped(stopped.operation));
            }
        }
        if state.used_by_another_process {
            found.held.push(Hold::UsedByAnotherProcess);
        }
    }

    pub(super) fn checkout(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
        deed: &CheckoutDeed,
    ) -> Result<(), Doubt> {
        match deed {
            CheckoutDeed::Moves(over) => self.checkout_moves(found, at, *over),
            CheckoutDeed::CatchesUp => self.checkout_catches_up(found, at),
            CheckoutDeed::HandedToGit => self.checkout_handed_to_git(found, at),
            CheckoutDeed::LeavesItsBranch => self.checkout_leaves_its_branch(found, at),
            CheckoutDeed::LeavesItsCommit => {
                if self.facts.state.of(at)?.on.is_none() {
                    self.commits_only_here(found, &Thing::Checkout(at.clone()), true)?;
                }
                Ok(())
            }
            CheckoutDeed::CommitTaken => {
                let state = self.facts.state.of(at)?;
                if self.stands_as_it_should(found, at, &state.stands) {
                    self.in_use(found, state, false);
                }
                Ok(())
            }
            CheckoutDeed::Goes(leaving) => self.checkout_goes(found, at, *leaving),
            CheckoutDeed::Repaired => self.checkout_repaired(found, at),
            CheckoutDeed::MovesWhole => self.place(found, at, false),
            CheckoutDeed::WriteBitsSet => {
                for (at, texts) in self.all_texts(found, at)? {
                    if matches!(texts, PathTexts::Compared { hidden, versions }
                        if !versions.is_untracked() && versions.not_as_committed(*hidden).is_some())
                    {
                        found.named.push(Noted::StaysWritable(at));
                    }
                }
                Ok(())
            }
        }
    }

    /// `false` where no checkout of this member stands there to be moved, with
    /// the reason in `found`.
    fn stands_as_it_should(&self, found: &mut Found, at: &CheckoutAt, stands: &Stands) -> bool {
        match stands {
            Stands::Linked { .. } | Stands::HomeOf { .. } => return true,
            Stands::CloneInstead { .. } => found.held.push(Hold::Clone(at.clone())),
            Stands::LinkedElsewhere { store } => found.held.push(Hold::LinkedElsewhere {
                at: at.clone(),
                store: store.clone(),
            }),
            Stands::Link { to } => found.held.push(Hold::Link {
                at: at.clone(),
                to: to.clone(),
            }),
            Stands::Missing { .. } => found.named.push(Noted::FolderMissing(at.clone())),
            Stands::StoreGone { store } => found.held.push(Hold::StoreGone(store.clone())),
            Stands::NoRepository => found.held.push(Hold::NoRepository(at.clone())),
        }
        false
    }

    /// `None` with the reason in `found`, as above: where its place is
    /// another's, that and not what stands there.
    fn to_be_moved(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
    ) -> Result<Option<&CheckoutState>, Doubt> {
        let state = self.facts.state.of(at)?;
        if !matches!(state.stands, Stands::Missing { .. }) {
            self.place(found, at, true)?;
            if !found.held.is_empty() {
                return Ok(None);
            }
        }
        let stands = self.stands_as_it_should(found, at, &state.stands);
        Ok(stands.then_some(state))
    }

    /// The commit a checkout's files stand at and go along from, where its
    /// branch was moved to one that doesn't contain it.
    fn commit_left(&self, at: &CheckoutAt) -> Result<Option<(HeldAlone, CommitId)>, Doubt> {
        let moved = self.facts.branch_moved.of(at)?;
        let contained = matches!(
            moved,
            BranchMoved::Yes {
                contains_files_at: true,
                ..
            }
        );
        Ok(moved
            .files_go_along()
            .filter(|_| !contained)
            .map(|files_at| {
                let held = HeldAlone {
                    kind: HeldKind::CheckedOut,
                    name: files_at.short().to_owned(),
                };
                (held, files_at.clone())
            }))
    }

    fn commit_left_is_kept(&self, found: &mut Found, at: &CheckoutAt) -> Result<(), Doubt> {
        if let Some((held, commit)) = self.commit_left(at)? {
            found.keep(Persons::Commit(held, commit));
        }
        Ok(())
    }

    /// Where nothing can be kept first.
    fn commit_left_holds(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
        word: bool,
    ) -> Result<(), Doubt> {
        if let Some((held, commit)) = self.commit_left(at)? {
            let here = Hold::Commit(held.clone(), commit.clone());
            found.persons_for_good(word, Persons::Commit(held, commit), here);
        }
        Ok(())
    }

    fn checkout_moves(&self, found: &mut Found, at: &CheckoutAt, over: Over) -> Result<(), Doubt> {
        let Some(state) = self.to_be_moved(found, at)? else {
            return Ok(());
        };
        self.in_use(found, state, matches!(over, Over::Replay | Over::WayBack));
        if *self.facts.branch_moved.of(at)? == BranchMoved::NoLog && over != Over::WayBack {
            found.held.push(Hold::NoLog);
        }
        self.commit_left_is_kept(found, at)?;
        self.files_move(found, at, Manner::of(over), over == Over::WayBack)
    }

    fn files_move(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
        manner: Manner,
        each_path_has_a_line: bool,
    ) -> Result<(), Doubt> {
        let writes = self.facts.writes.of(at)?;
        let files_at = self.facts.branch_moved.of(at)?.files_go_along();
        if files_at.is_some_and(|files_at| *files_at != writes.from) {
            return Err(unread::<Writes>(at, WhyUnread::NotAsked).into());
        }
        self.compared_where_they_stand(at, self.facts.texts.of(at)?)?;
        for submodule in &writes.submodules {
            self.needs_a_line(found, Thing::Inside(at.inside(submodule)));
        }
        for (path, brings) in &writes.paths {
            let at = PathAt::new(at, path);
            if each_path_has_a_line {
                self.needs_a_line(found, Thing::Path(at));
            } else {
                let part = self.path_written(found, &at, Some(brings), manner);
                found.note(part);
            }
        }
        Ok(())
    }

    fn checkout_catches_up(&self, found: &mut Found, at: &CheckoutAt) -> Result<(), Doubt> {
        let Some(state) = self.to_be_moved(found, at)? else {
            return Ok(());
        };
        self.in_use(found, state, false);
        let moved = self.facts.branch_moved.of(at)?;
        if moved.files_go_along().is_none() {
            match moved {
                BranchMoved::No => {}
                BranchMoved::NoLog => found.held.push(Hold::NoLog),
                BranchMoved::Yes { .. } => found.held.push(Hold::MovedByThePerson),
            }
            return Ok(());
        }
        self.commit_left_is_kept(found, at)?;
        let manner = Manner {
            let_go: self.words.edits_in.contains(at),
            ..Manner::of(Over::Aligned)
        };
        self.files_move(found, at, manner, false)
    }

    fn checkout_handed_to_git(&self, found: &mut Found, at: &CheckoutAt) -> Result<(), Doubt> {
        let Some(state) = self.to_be_moved(found, at)? else {
            return Ok(());
        };
        self.in_use(found, state, true);
        if *self.facts.branch_moved.of(at)? == BranchMoved::NoLog {
            found.held.push(Hold::NoLog);
            return Ok(());
        }
        self.commit_left_is_kept(found, at)?;
        for (at, texts) in self.all_texts(found, at)? {
            match texts {
                PathTexts::Compared {
                    hidden: false,
                    versions,
                } if !versions.is_untracked() => {
                    let manner = Manner::default();
                    let part = self.versions_go(found, &at, versions, false, manner, &everything);
                    found.note(part);
                }
                PathTexts::Repository {
                    in_a_files_place: true,
                } => found.held.push(Hold::Clone(CheckoutAt(at.as_told()))),
                _ => {}
            }
        }
        Ok(())
    }

    /// A branch is a person's where it holds a commit the member's own hasn't,
    /// or an edit stands on it.
    fn checkout_leaves_its_branch(&self, found: &mut Found, at: &CheckoutAt) -> Result<(), Doubt> {
        let state = self.facts.state.of(at)?;
        if !self.stands_as_it_should(found, at, &state.stands) {
            return Ok(());
        }
        self.in_use(found, state, false);
        match (&state.on, &state.stands) {
            (Some(branch), Stands::Linked { store } | Stands::HomeOf { store }) => {
                let branch = RefAt::Branch(BranchAt {
                    store: store.clone(),
                    branch: branch.clone(),
                });
                if let Landed::Not { target, commits } = self.facts.landed.of(&branch)? {
                    found.held.push(Hold::NotLanded {
                        target: target.clone(),
                        commits: commits.clone(),
                    });
                }
            }
            _ => self.commits_only_here(found, &Thing::Checkout(at.clone()), false)?,
        }
        self.edits_hold(found, at, false)
    }

    fn checkout_repaired(&self, found: &mut Found, at: &CheckoutAt) -> Result<(), Doubt> {
        let state = self.facts.state.of(at)?;
        match &state.stands {
            Stands::Missing { .. } => {
                self.place(found, at, true)?;
                if let Some(reason) = &state.locked {
                    let reason = reason.clone();
                    found.held.push(Hold::Locked { reason });
                }
                self.gone_record(at)?;
            }
            Stands::Link { to } if self.words.links.contains(at) => {
                found.named.push(Noted::LinkGoes {
                    at: at.0.clone(),
                    to: to.clone(),
                });
            }
            stands => {
                self.stands_as_it_should(found, at, stands);
            }
        }
        Ok(())
    }

    fn checkout_goes(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
        leaving: Leaving,
    ) -> Result<(), Doubt> {
        let state = self.facts.state.of(at)?;
        let with_all = leaving == Leaving::WithItsWorkweave;
        match &state.stands {
            Stands::Linked { .. } => {}
            Stands::CloneInstead { store, work } if with_all => {
                self.place(found, at, false)?;
                self.clone_goes(found, at, store, leaving, *work);
                return Ok(());
            }
            Stands::LinkedElsewhere { store } if with_all => {
                return self.anothers_checkout_goes(found, at, store, state);
            }
            Stands::Link { to } if leaving != Leaving::MemberDropped => {
                if let Some(folder) = at.0.parent() {
                    self.place(found, &CheckoutAt(folder.to_path_buf()), false)?;
                }
                found.named.push(Noted::LinkGoes {
                    at: at.0.clone(),
                    to: to.clone(),
                });
                if with_all {
                    let holds_nothing = self.gone_record(at)?.holds_nothing();
                    self.missing_checkout_goes(found, at, holds_nothing)?;
                }
                return Ok(());
            }
            Stands::Missing { its_root_too } if with_all => {
                return self.missing_checkout_goes(found, at, *its_root_too);
            }
            Stands::HomeOf { .. } => {
                found.held.push(Hold::Clone(at.clone()));
                return Ok(());
            }
            stands => {
                self.stands_as_it_should(found, at, stands);
                return Ok(());
            }
        }
        self.place(found, at, false)?;
        let stopped = state.stopped.as_ref();
        let ends_it = stopped.is_some_and(|stopped| stopped.is_of_the_checkout);
        self.in_use(found, state, ends_it);
        if let Some(reason) = &state.locked {
            let reason = reason.clone();
            found.held.push(Hold::Locked { reason });
        }
        let files = self.files_go_with_their_folder(found, at, leaving);
        found.note(files);
        let inside = self.repositories_go(found, &Folder(at.0.clone()), leaving, false);
        found.note(inside);
        let word = self.words.commits_on_no_branch_in.contains(at);
        self.commits_only_here(found, &Thing::Checkout(at.clone()), word)
    }

    /// Nothing is written in the clone it is linked to, so nothing in it can be
    /// kept first, and no word is given for it.
    fn anothers_checkout_goes(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
        store: &StoreAt,
        state: &CheckoutState,
    ) -> Result<(), Doubt> {
        let leaving = Leaving::WithItsWorkweave;
        let folder = Folder(at.0.clone());
        self.place(found, at, false)?;
        if let Some(reason) = &state.locked {
            let reason = reason.clone();
            found.held.push(Hold::Locked { reason });
        }
        self.working_tree_goes(found, &folder, at, leaving, false);
        let inside = self.repositories_go(found, &folder, leaving, false);
        found.note(inside);
        let commits = self.commits_only_here(found, &Thing::Checkout(at.clone()), false);
        found.note(commits);
        let kept = std::mem::take(&mut found.kept);
        let stays = !found.held.is_empty() || !kept.is_empty();
        for kept in kept {
            if let Kept::Persons(Persons::Commit(held, commit)) = kept {
                found.held.push(Hold::Commit(held, commit));
            }
        }
        if stays {
            found.held.push(Hold::LinkedElsewhere {
                at: at.clone(),
                store: store.clone(),
            });
        }
        found.named.push(Noted::CloneElsewhere(store.clone()));
        Ok(())
    }

    /// One folder that is missing may only be away, so its record goes where
    /// `is_meant` or the person's word says it is gone for good.
    fn missing_checkout_goes(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
        is_meant: bool,
    ) -> Result<(), Doubt> {
        let word = RecordAt::Checkout(at.clone());
        if is_meant || self.words.records.contains(&word) {
            return self.gone_checkouts_record_goes(found, at, true);
        }
        found.held.push(Hold::FolderMissing(at.clone()));
        Ok(())
    }

    fn files_go_with_their_folder(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
        leaving: Leaving,
    ) -> Result<(), Doubt> {
        let manner = Manner {
            let_go: self.words.edits_in.contains(at),
            ..Manner::default()
        };
        let folder = Folder(at.0.clone());
        self.commit_left_is_kept(found, at)?;
        for (at, texts) in self.all_texts(found, at)? {
            match texts {
                PathTexts::Sparse | PathTexts::CouldNotRead(_) => {}
                PathTexts::Repository { .. } => self.told_inside(found, &folder, &at),
                PathTexts::Ignored { tool_output } => {
                    self.ignored_goes_with_its_folder(found, at, *tool_output, leaving);
                }
                PathTexts::Compared { hidden, versions } => {
                    let part = self.versions_go(found, &at, versions, *hidden, manner, &everything);
                    found.note(part);
                }
            }
        }
        Ok(())
    }

    fn ignored_goes_with_its_folder(
        &self,
        found: &mut Found,
        at: PathAt,
        tool_output: bool,
        leaving: Leaving,
    ) {
        if tool_output || leaving == Leaving::WithItsWorkweave {
            found.named.push(Noted::IgnoredGoes(at));
        } else {
            found.held.push(Hold::Ignored(at));
        }
    }

    /// An operation of rwv's that stopped there ends with its workweave.
    pub(super) fn gone_checkouts_record_goes(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
        with_its_workweave: bool,
    ) -> Result<(), Doubt> {
        let state = self.facts.state.of(at)?;
        if let Some(reason) = &state.locked {
            let reason = reason.clone();
            found.held.push(Hold::Locked { reason });
        }
        let ends = with_its_workweave
            && state.stopped.as_ref().is_some_and(|stopped| {
                stopped.started_by == StartedBy::Rwv
                    && matches!(
                        stopped.operation,
                        StoppedKind::Replay | StoppedKind::Merge | StoppedKind::Copy
                    )
            });
        let record = self.gone_record(at)?;
        if let Some(stopped) = record.stopped {
            if !(ends || self.words.forgotten.contains(at)) {
                found.held.push(Hold::Stopped(stopped));
            }
        }
        for store in &record.submodule_stores {
            let at = CheckoutAt(store.0.clone());
            let word = self.words.repositories_inside.contains(&at);
            let mut its = Found::default();
            let part = self.stores_commits_go(&mut its, store, word);
            its.note(part);
            found.note_inside(&at, its);
        }
        if record.staged.is_empty() && record.commits.is_empty() && record.own_refs.is_empty() {
            found.named.push(Noted::RecordGoes(at.clone()));
        } else {
            found.keep(Persons::Record(at.clone()));
        }
        Ok(())
    }

    /// What only the refs and the commit of a checkout hold. The refs a tool
    /// keeps in it are no question.
    fn commits_only_here(
        &self,
        found: &mut Found,
        this: &Thing,
        let_go: bool,
    ) -> Result<(), Doubt> {
        for (held, commit) in &self.only_here(this)?.tips {
            found.persons(
                let_go || held.kind == HeldKind::OfOneCheckout,
                Persons::Commit(held.clone(), commit.clone()),
                Hold::Commit(held.clone(), commit.clone()),
            );
        }
        Ok(())
    }

    /// Any edit in it, whoever wrote the file.
    fn edits_hold(&self, found: &mut Found, at: &CheckoutAt, word: bool) -> Result<(), Doubt> {
        for (at, texts) in self.all_texts(found, at)? {
            if let PathTexts::Compared { hidden, versions } = texts {
                edit_holds(found, at, *hidden, versions, word);
            }
        }
        self.commit_left_holds(found, at, word)
    }

    /// Another repository at `at` is judged with everything found inside
    /// `folder`, and is unread where it wasn't found there.
    fn told_inside(&self, found: &mut Found, folder: &Folder, at: &PathAt) {
        let place = CheckoutAt(at.as_told());
        if let Ok(inside) = self.facts.inside.of(folder) {
            if !inside.0.contains_key(&place) {
                let why = WhyUnread::CouldNotRead(format!("it says nothing of {place}"));
                let doubt = unread::<RepositoriesInside>(folder, why);
                found.unknown.push(doubt.into());
            }
        }
    }

    pub(super) fn repositories_go_with_their_workweave(
        &self,
        found: &mut Found,
        folder: &Folder,
        word: bool,
    ) -> Result<(), Doubt> {
        self.repositories_go(found, folder, Leaving::WithItsWorkweave, word)
    }

    fn repositories_go(
        &self,
        found: &mut Found,
        folder: &Folder,
        leaving: Leaving,
        word: bool,
    ) -> Result<(), Doubt> {
        for (at, inside) in &self.facts.inside.of(folder)?.0 {
            let word = word || self.words.repositories_inside.contains(at);
            let mut its = Found::default();
            let with_all = leaving == Leaving::WithItsWorkweave;
            if !with_all && !inside.submodule {
                found.held.push(Hold::Clone(at.clone()));
                continue;
            }
            if with_all && inside.work.is_none() {
                let edits = self.edits_hold(&mut its, at, word);
                its.note(edits);
            } else {
                self.repository_goes_along(&mut its, folder, at, inside, (leaving, word));
            }
            its.named.push(Noted::CloneGoes(at.clone()));
            found.note_inside(at, its);
        }
        Ok(())
    }

    fn repository_goes_along(
        &self,
        found: &mut Found,
        folder: &Folder,
        at: &CheckoutAt,
        inside: &Inside,
        (leaving, word): (Leaving, bool),
    ) {
        if inside.store_is_inside {
            self.clone_goes_alone(found, folder, at, &inside.store, leaving, word);
            if !inside.work.is_none() {
                let commits = self.stores_commits_go(found, &inside.store, word);
                found.note(commits);
            }
        } else {
            self.working_tree_goes(found, folder, at, leaving, word);
            let commits = self.commits_only_here(found, &Thing::Checkout(at.clone()), word);
            found.note(commits);
        }
    }

    /// A clone and every repository inside it, by no word. `work` is what was
    /// done in it.
    fn clone_goes(
        &self,
        found: &mut Found,
        home: &CheckoutAt,
        store: &StoreAt,
        leaving: Leaving,
        work: WorkInside,
    ) {
        let folder = Folder(home.0.clone());
        // What is told ahead of a `CloneGoes` is told of that one.
        let inside = self.repositories_go(found, &folder, leaving, false);
        found.note(inside);
        self.clone_goes_alone(found, &folder, home, store, leaving, false);
        if !work.is_none() {
            let commits = self.stores_commits_go(found, store, false);
            found.note(commits);
        }
    }

    /// But for its commits.
    fn clone_goes_alone(
        &self,
        found: &mut Found,
        folder: &Folder,
        home: &CheckoutAt,
        store: &StoreAt,
        leaving: Leaving,
        word: bool,
    ) {
        self.working_tree_goes(found, folder, home, leaving, word);
        match self.facts.own_in_store.of(store) {
            Ok(own) if *own == OwnInStore::default() => {}
            Ok(own) => {
                let holds = OwnInStore {
                    identity: Vec::new(),
                    ..own.clone()
                };
                match leaving == Leaving::WithItsWorkweave || holds == OwnInStore::default() {
                    true => found.named.push(Noted::OwnInStoreGoes(own.clone())),
                    false => found.held.push(Hold::OwnInStore(holds)),
                }
            }
            Err(unread) => found.unknown.push(unread.into()),
        }
        let standing = self.what_stands_on(found, store, Some(folder));
        found.note(standing);
    }

    /// The files of a clone, or of a checkout that isn't one of rwv's.
    fn working_tree_goes(
        &self,
        found: &mut Found,
        folder: &Folder,
        home: &CheckoutAt,
        leaving: Leaving,
        word: bool,
    ) {
        match self.facts.state.of(home) {
            Ok(state) => self.in_use(found, state, false),
            Err(unread) => found.unknown.push(unread.into()),
        }
        let texts = match self.all_texts(found, home) {
            Ok(texts) => texts,
            Err(doubt) => return found.unknown.push(doubt),
        };
        let left = self.commit_left_holds(found, home, word);
        found.note(left);
        for (at, texts) in texts {
            match texts {
                PathTexts::Sparse | PathTexts::CouldNotRead(_) => {}
                PathTexts::Repository { .. } => self.told_inside(found, folder, &at),
                PathTexts::Ignored { tool_output } => {
                    self.ignored_goes_with_its_folder(found, at, *tool_output, leaving);
                }
                PathTexts::Compared { hidden, versions } => {
                    edit_holds(found, at, *hidden, versions, word);
                }
            }
        }
    }

    fn stores_commits_go(
        &self,
        found: &mut Found,
        store: &StoreAt,
        word: bool,
    ) -> Result<(), Doubt> {
        let only = self.only_here(&Thing::Store(store.clone()))?;
        if !only.logged.is_empty() {
            found.named.push(Noted::LoggedGo(only.logged.clone()));
        }
        let mut told: Vec<&HeldAlone> = Vec::new();
        let tips = only.tips.iter().map(|tip| (tip, false));
        let objects = only.objects.iter().map(|object| (object, true));
        for ((held, commit), is_object) in tips.chain(objects) {
            let gone = Persons::Commit(held.clone(), commit.clone());
            let here = Hold::Commit(held.clone(), commit.clone());
            if matches!(held.kind, HeldKind::Backup | HeldKind::SetAsideEdits) {
                found.persons_for_good(word, gone, here);
                continue;
            }
            let at = CommitAt {
                store: store.clone(),
                commit: commit.clone(),
            };
            let hold = match self.facts.at_remote.of(&at) {
                Ok(AtRemote::Has(_)) => continue,
                _ if is_object && told.contains(&held) => continue,
                Ok(AtRemote::None) => here,
                Ok(AtRemote::NoAnswer(remotes)) => Hold::Unconfirmed {
                    held: held.clone(),
                    commit: commit.clone(),
                    no_answer: remotes.clone(),
                },
                Err(unread) => {
                    found.unknown.push(unread.into());
                    continue;
                }
            };
            told.push(held);
            found.persons_for_good(word, gone, hold);
        }
        let is_told = |name: &String| {
            let mut told = told.iter();
            told.any(|held| held.kind == HeldKind::Tag && held.name == *name)
        };
        let own_tags = only.own_tags.iter().map(|(name, _)| name);
        let own_tags: Vec<String> = own_tags.filter(|tag| !is_told(tag)).cloned().collect();
        if !own_tags.is_empty() {
            found.named.push(Noted::TagsGo(own_tags));
        }
        if only.unasked_tags > 0 {
            found.named.push(Noted::UnaskedTagsGo(only.unasked_tags));
        }
        Ok(())
    }

    /// A checkout found in `folder` goes with it.
    fn what_stands_on(
        &self,
        found: &mut Found,
        store: &StoreAt,
        folder: Option<&Folder>,
    ) -> Result<(), Doubt> {
        let on_it = self.facts.on_store.of(store)?;
        let inside = folder.and_then(|folder| self.facts.inside.of(folder).ok());
        for checkout in &on_it.checkouts {
            let is_inside = inside.is_some_and(|inside| inside.0.contains_key(checkout));
            if !is_inside && !self.going.contains(&Thing::Checkout(checkout.clone())) {
                found.held.push(Hold::StandsOnIt(checkout.clone()));
            }
        }
        self.what_borrows_or_lists(found, store)
    }

    fn what_borrows_or_lists(&self, found: &mut Found, store: &StoreAt) -> Result<(), Doubt> {
        let on_it = self.facts.on_store.of(store)?;
        let borrowers = on_it.borrowers.iter().cloned().map(Hold::BorrowsFromIt);
        let projects = on_it.projects.iter().cloned().map(Hold::ListedBy);
        found.held.extend(borrowers.chain(projects));
        Ok(())
    }

    pub(super) fn store(
        &self,
        found: &mut Found,
        at: &StoreAt,
        deed: &StoreDeed,
    ) -> Result<(), Doubt> {
        match deed {
            StoreDeed::MovesWhole => self.what_borrows_or_lists(found, at),
            StoreDeed::Goes {
                leaving: Leaving::MemberDropped,
                ..
            } => {
                found.held.push(Hold::StoreNotNamed(at.clone()));
                self.what_stands_on(found, at, None)
            }
            StoreDeed::Goes { home, leaving } => {
                self.place(found, home, false)?;
                self.clone_goes(found, home, at, *leaving, WorkInside::Possible);
                Ok(())
            }
        }
    }

    pub(super) fn inside(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
        deed: &InsideDeed,
    ) -> Result<(), Doubt> {
        let over = match deed {
            InsideDeed::StaysBehind => {
                found.named.push(Noted::SubmoduleStays(at.clone()));
                return Ok(());
            }
            InsideDeed::Follows(over) => *over,
        };
        let state = self.facts.state.of(at)?;
        if matches!(state.stands, Stands::Missing { .. }) {
            return Ok(());
        }
        if !self.stands_as_it_should(found, at, &state.stands) {
            return Ok(());
        }
        self.in_use(found, state, false);
        if let Some(branch) = &state.on {
            found.held.push(Hold::OnABranch(branch.clone()));
        }
        self.commits_only_here(found, &Thing::Inside(at.clone()), false)?;
        self.edits_hold(found, at, false)?;
        let writes = self.facts.writes.of(at)?;
        for submodule in &writes.submodules {
            self.needs_a_line(found, Thing::Inside(at.inside(submodule)));
        }
        for (path, brings) in &writes.paths {
            let at = PathAt::new(at, path);
            let texts = self.facts.texts.of(&at.checkout)?.at(&at.path);
            let is_an_edit = matches!(texts, AtPath::Differs(PathTexts::Compared { .. }));
            let is_a_clone = matches!(self.facts.standing.of(&at)?, Standing::Repository(_));
            if !is_an_edit || is_a_clone {
                let part = self.path_written(found, &at, Some(brings), Manner::of(over));
                found.note(part);
            }
        }
        Ok(())
    }
}

/// With the word it goes for good.
fn edit_holds(found: &mut Found, at: PathAt, hidden: bool, versions: &Parts<Versions>, word: bool) {
    if let Some(seen) = versions.not_as_committed(hidden) {
        let hold = Hold::Edit {
            at: at.clone(),
            seen,
        };
        found.persons_for_good(word, Persons::Edit(at), hold);
    }
}

fn everything(_: Option<&Region>) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::super::change::{Change, RecordDeed, RefDeed, Words};
    use super::super::facts::{
        Facts, GoneRecord, ListedBy, MovedBy, OnRef, OnStore, OnlyHere, Question, Silent, Texts,
    };
    use super::super::fixture::*;
    use super::super::{Doubt, Kept, Seen, Verdict};
    use super::*;
    use crate::naming::ProjectName;
    use crate::vcs::RemoteHandle;
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    const LEAVING: [Leaving; 3] = [
        Leaving::WithItsWorkweave,
        Leaving::MemberDeleted,
        Leaving::MemberDropped,
    ];

    fn checkout(deed: CheckoutDeed) -> Change {
        Change::Checkout(app(), deed)
    }

    fn standing(stands: Stands) -> Facts {
        let mut facts = nothing_in_it();
        facts.state.read(app(), state(stands));
        facts
    }

    fn locked(state: CheckoutState) -> CheckoutState {
        CheckoutState {
            locked: Some("on a stick".to_owned()),
            ..state
        }
    }

    fn lock_holds() -> Hold {
        Hold::Locked {
            reason: "on a stick".to_owned(),
        }
    }

    #[test]
    fn a_checkout_with_nothing_of_a_persons_goes_unasked() {
        for leaving in LEAVING {
            assert_eq!(
                one(&nothing_in_it(), goes(leaving), &no_word()),
                Verdict::Free
            );
        }
    }

    #[test]
    fn an_edit_holds_its_folder_until_the_word_and_is_then_kept_as_the_persons() {
        let facts = holding([
            ("changed", whole("old", "old", "mine")),
            ("untracked", whole("", "", "mine")),
        ]);
        for leaving in LEAVING {
            assert_eq!(
                one(&facts, goes(leaving), &no_word()),
                held([
                    edit("changed", Seen::Changed),
                    edit("untracked", Seen::Untracked)
                ])
            );
        }
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &word_for_edits()),
            keep([persons_edit("changed"), persons_edit("untracked")])
        );
        let for_another = Words {
            edits_in: BTreeSet::from([CheckoutAt(PathBuf::from("/w/feat/lib"))]),
            ..Words::default()
        };
        let verdict = one(&facts, goes(Leaving::WithItsWorkweave), &for_another);
        assert!(matches!(verdict, Verdict::Held { .. }), "{verdict:?}");
    }

    #[test]
    fn an_edit_git_was_told_not_to_look_at_holds_its_folder() {
        let hidden = PathTexts::Compared {
            hidden: true,
            versions: Parts::Whole(versions("old", "old", "mine")),
        };
        let facts = holding([("a", hidden)]);
        for leaving in LEAVING {
            assert_eq!(
                one(&facts, goes(leaving), &no_word()),
                held([edit("a", Seen::Hidden)])
            );
        }
    }

    #[test]
    fn ignored_files_hold_a_member_that_goes_alone_and_go_named_with_a_workweave() {
        let output = PathTexts::Ignored { tool_output: true };
        let facts = holding([(".env", ignored()), ("target", output)]);
        for leaving in [Leaving::MemberDeleted, Leaving::MemberDropped] {
            assert_eq!(
                one(&facts, goes(leaving), &no_word()),
                held([Hold::Ignored(at(".env"))])
            );
        }
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &no_word()),
            named([
                Noted::IgnoredGoes(at(".env")),
                Noted::IgnoredGoes(at("target"))
            ])
        );
    }

    #[test]
    fn a_changed_generated_file_goes_with_its_folder_kept_with_the_mark() {
        let mut facts = holding([("Cargo.lock", whole("old", "old", "updated"))]);
        generates(
            &mut facts,
            super::super::facts::Written::File(at("Cargo.lock")),
            super::super::facts::Integration::WasOn,
            None,
        );
        for leaving in LEAVING {
            assert_eq!(
                one(&facts, goes(leaving), &no_word()),
                keep([Kept::GeneratedFile(at("Cargo.lock"))])
            );
        }
    }

    #[test]
    fn a_locked_checkout_goes_nowhere_but_moves_and_is_carried_along() {
        let mut facts = nothing_in_it();
        facts.state.read(app(), locked(linked()));
        writes_in(&mut facts, &app(), [], []);
        for leaving in LEAVING {
            assert_eq!(
                one(&facts, goes(leaving), &every_word()),
                held([lock_holds()])
            );
        }
        for deed in [CheckoutDeed::Moves(Over::Replay), CheckoutDeed::MovesWhole] {
            assert_eq!(one(&facts, checkout(deed), &no_word()), Verdict::Free);
        }
    }

    #[test]
    fn a_persons_stopped_operation_holds_every_deed_but_a_move_of_the_whole_folder() {
        let mut facts = nothing_in_it();
        writes_in(&mut facts, &app(), [], []);
        facts.state.read(app(), stopped(StartedBy::ThePerson));
        let hold = held([Hold::Stopped(StoppedKind::Replay)]);
        let mut deeds = LEAVING.map(CheckoutDeed::Goes).to_vec();
        for over in [
            Over::Aligned,
            Over::FastForward,
            Over::Replay,
            Over::WayBack,
        ] {
            deeds.push(CheckoutDeed::Moves(over));
        }
        deeds.push(CheckoutDeed::HandedToGit);
        deeds.push(CheckoutDeed::CommitTaken);
        for deed in deeds {
            assert_eq!(one(&facts, checkout(deed), &every_word()), hold);
        }
        assert_eq!(
            one(&facts, checkout(CheckoutDeed::MovesWhole), &no_word()),
            Verdict::Free
        );
    }

    #[test]
    fn a_write_of_rwvs_that_was_cut_short_holds_as_an_operation_rwv_stopped() {
        let mut facts = nothing_in_it();
        writes_in(&mut facts, &app(), [], []);
        let mut state = stopped(StartedBy::Rwv);
        state.stopped.as_mut().unwrap().operation = StoppedKind::Other;
        facts.state.read(app(), state);
        for over in [Over::WayBack, Over::Replay] {
            assert_eq!(one(&facts, moves(over), &no_word()), Verdict::Free);
        }
        let cut_short = held([Hold::Stopped(StoppedKind::Other)]);
        for leaving in LEAVING {
            assert_eq!(one(&facts, goes(leaving), &every_word()), cut_short);
        }
        for deed in [
            CheckoutDeed::Moves(Over::Aligned),
            CheckoutDeed::CommitTaken,
        ] {
            assert_eq!(one(&facts, checkout(deed), &every_word()), cut_short);
        }
    }

    #[test]
    fn a_removal_cut_short_does_not_hold_the_removal_that_ends_it() {
        let mut facts = nothing_in_it();
        writes_in(&mut facts, &app(), [], []);
        let mut state = stopped(StartedBy::Rwv);
        let cut_short = state.stopped.as_mut().unwrap();
        cut_short.operation = StoppedKind::Other;
        cut_short.is_of_the_checkout = true;
        facts.state.read(app(), state);
        for leaving in LEAVING {
            assert_eq!(one(&facts, goes(leaving), &no_word()), Verdict::Free);
        }
        assert_eq!(
            one(&facts, checkout(CheckoutDeed::CommitTaken), &every_word()),
            held([Hold::Stopped(StoppedKind::Other)])
        );
    }

    #[test]
    fn an_operation_rwv_stopped_holds_neither_its_way_back_nor_going_on_with_it() {
        let mut facts = nothing_in_it();
        writes_in(&mut facts, &app(), [], []);
        facts.state.read(app(), stopped(StartedBy::Rwv));
        for deed in [
            CheckoutDeed::Moves(Over::WayBack),
            CheckoutDeed::Moves(Over::Replay),
            CheckoutDeed::HandedToGit,
        ] {
            assert_eq!(one(&facts, checkout(deed), &no_word()), Verdict::Free);
        }
        for deed in [
            CheckoutDeed::Moves(Over::Aligned),
            CheckoutDeed::Moves(Over::FastForward),
            CheckoutDeed::Goes(Leaving::WithItsWorkweave),
            CheckoutDeed::CommitTaken,
        ] {
            assert_eq!(
                one(&facts, checkout(deed), &no_word()),
                held([Hold::Stopped(StoppedKind::Replay)])
            );
        }
    }

    #[test]
    fn a_checkout_another_process_is_at_is_held() {
        let mut facts = nothing_in_it();
        writes_in(&mut facts, &app(), [], []);
        let busy = CheckoutState {
            used_by_another_process: true,
            ..linked()
        };
        facts.state.read(app(), busy);
        for change in [moves(Over::Replay), goes(Leaving::WithItsWorkweave)] {
            assert_eq!(
                one(&facts, change, &no_word()),
                held([Hold::UsedByAnotherProcess])
            );
        }
    }

    #[test]
    fn what_a_link_of_the_persons_leads_to_is_written_and_never_taken_away() {
        let mut facts = nothing_in_it();
        writes_in(&mut facts, &app(), [], []);
        let mut through = |whose: PlaceOf| {
            let to = PathBuf::from("/disk/app");
            facts
                .leads
                .read(folder(&app()), Leads::ThroughLink { to, whose });
            [moves(Over::Aligned), goes(Leaving::WithItsWorkweave)]
                .map(|change| one(&facts, change, &no_word()))
        };
        assert_eq!(
            through(PlaceOf::NobodyElse),
            [Verdict::Free, held([Hold::PlaceOf(PlaceOf::NobodyElse)])]
        );
        for whose in [
            PlaceOf::ThePrimary,
            PlaceOf::Workweave(PathBuf::from("/w/other")),
            PlaceOf::OtherWeave(PathBuf::from("/x")),
        ] {
            let hold = || held([Hold::PlaceOf(whose.clone())]);
            assert_eq!(through(whose.clone()), [hold(), hold()]);
        }
    }

    #[test]
    fn a_link_at_a_checkouts_place_goes_with_a_named_delete_and_is_left_by_every_other_deed() {
        let to = PathBuf::from("/home/app");
        let mut facts = standing(Stands::Link { to: to.clone() });
        writes_in(&mut facts, &app(), [], []);
        let around = || Folder(app().0.parent().unwrap().to_path_buf());
        facts.leads.read(around(), Leads::WhereItStands);
        let link = || Noted::LinkGoes {
            at: app().0,
            to: to.clone(),
        };
        let link_goes = named([link()]);
        assert_eq!(
            one(&facts, goes(Leaving::MemberDeleted), &no_word()),
            link_goes
        );
        let with_all = || goes(Leaving::WithItsWorkweave);
        facts.gone_record.read(app(), GoneRecord::default());
        assert_eq!(
            one(&facts, with_all(), &no_word()),
            named([link(), Noted::RecordGoes(app())])
        );
        facts.gone_record.read(app(), something_staged());
        assert_eq!(
            one(&facts, with_all(), &no_word()),
            held([Hold::FolderMissing(app())])
        );
        for deed in [
            CheckoutDeed::Goes(Leaving::MemberDropped),
            CheckoutDeed::Moves(Over::Aligned),
            CheckoutDeed::Repaired,
        ] {
            assert_eq!(
                one(&facts, checkout(deed), &no_word()),
                held([Hold::Link {
                    at: app(),
                    to: to.clone()
                }])
            );
        }
        let word = Words {
            links: BTreeSet::from([app()]),
            ..Words::default()
        };
        assert_eq!(
            one(&facts, checkout(CheckoutDeed::Repaired), &word),
            link_goes
        );
        let whose = || PlaceOf::OtherWeave(PathBuf::from("/x"));
        let anothers = Leads::ThroughLink {
            to: PathBuf::from("/x/local"),
            whose: whose(),
        };
        facts.leads.read(around(), anothers);
        for leaving in [Leaving::MemberDeleted, Leaving::WithItsWorkweave] {
            let verdict = one(&facts, goes(leaving), &no_word());
            let (by, _) = verdict.held().unwrap();
            assert!(by.contains(&Hold::PlaceOf(whose())), "{by:?}");
        }
    }

    #[test]
    fn a_folder_git_no_longer_knows_is_held_by_every_deed_that_wants_a_checkout_there() {
        let gone = StoreAt(PathBuf::from("/gone/.git"));
        for (stands, hold) in [
            (Stands::NoRepository, Hold::NoRepository(app())),
            (
                Stands::StoreGone {
                    store: gone.clone(),
                },
                Hold::StoreGone(gone),
            ),
        ] {
            let facts = standing(stands);
            for deed in [
                CheckoutDeed::Goes(Leaving::WithItsWorkweave),
                CheckoutDeed::Goes(Leaving::MemberDropped),
                CheckoutDeed::Moves(Over::Aligned),
                CheckoutDeed::Repaired,
            ] {
                assert_eq!(
                    one(&facts, checkout(deed), &every_word()),
                    held([hold.clone()])
                );
            }
        }
    }

    fn missing(its_root_too: bool, record: GoneRecord) -> Facts {
        let mut facts = standing(Stands::Missing { its_root_too });
        facts.gone_record.read(app(), record);
        facts
    }

    fn something_staged() -> GoneRecord {
        GoneRecord {
            staged: vec!["a".to_owned()],
            ..GoneRecord::default()
        }
    }

    #[test]
    fn one_missing_folder_holds_a_delete_until_it_is_said_to_be_gone_for_good() {
        let facts = missing(false, something_staged());
        let deleted = || goes(Leaving::WithItsWorkweave);
        assert_eq!(
            one(&facts, deleted(), &no_word()),
            held([Hold::FolderMissing(app())])
        );
        let meant = Words {
            records: BTreeSet::from([RecordAt::Checkout(app())]),
            ..Words::default()
        };
        assert_eq!(
            one(&facts, deleted(), &meant),
            keep([Kept::Persons(Persons::Record(app()))])
        );
    }

    #[test]
    fn with_the_whole_workweave_gone_its_records_are_kept_and_go_but_a_locked_one_is_held() {
        let deleted = || goes(Leaving::WithItsWorkweave);
        let mut facts = missing(true, something_staged());
        assert_eq!(
            one(&facts, deleted(), &no_word()),
            keep([Kept::Persons(Persons::Record(app()))])
        );
        assert_eq!(
            one(&missing(true, GoneRecord::default()), deleted(), &no_word()),
            named([Noted::RecordGoes(app())])
        );
        let away = state(Stands::Missing { its_root_too: true });
        facts.state.read(app(), locked(away));
        assert_eq!(one(&facts, deleted(), &every_word()), held([lock_holds()]));
    }

    #[test]
    fn a_member_taken_off_the_list_leaves_the_record_of_its_missing_folder() {
        for leaving in [Leaving::MemberDeleted, Leaving::MemberDropped] {
            assert_eq!(
                one(
                    &missing(false, something_staged()),
                    goes(leaving),
                    &no_word()
                ),
                named([Noted::FolderMissing(app())])
            );
        }
    }

    #[test]
    fn what_a_record_holds_is_kept_when_it_goes_and_a_locked_one_stays() {
        let record_goes = || Change::Record(RecordAt::Checkout(app()), RecordDeed::Goes);
        let commits = GoneRecord {
            commits: vec![commit(COMMIT)],
            ..GoneRecord::default()
        };
        let own_refs = GoneRecord {
            own_refs: vec![("refs/worktree/mine".to_owned(), commit(COMMIT))],
            ..GoneRecord::default()
        };
        for holds in [something_staged(), commits, own_refs] {
            assert_eq!(
                one(&missing(false, holds), record_goes(), &no_word()),
                keep([Kept::Persons(Persons::Record(app()))])
            );
        }
        assert_eq!(
            one(
                &missing(false, GoneRecord::default()),
                record_goes(),
                &no_word()
            ),
            named([Noted::RecordGoes(app())])
        );
        let mut facts = missing(false, something_staged());
        let away = state(Stands::Missing {
            its_root_too: false,
        });
        facts.state.read(app(), locked(away));
        assert_eq!(
            one(&facts, record_goes(), &every_word()),
            held([lock_holds()])
        );
    }

    #[test]
    fn a_record_with_a_stopped_operation_or_a_submodules_commits_is_held() {
        let submodule = StoreAt(PathBuf::from("/w/app/.git/worktrees/app/modules/sub"));
        let mut facts = missing(
            true,
            GoneRecord {
                stopped: Some(StoppedKind::Search),
                submodule_stores: vec![submodule.clone()],
                ..GoneRecord::default()
            },
        );
        let (mine, id) = on_a_branch(COMMIT);
        facts.only_here.read(
            Thing::Store(submodule.clone()),
            beside_app([(mine.clone(), id.clone())]),
        );
        no_remote_has(&mut facts, &submodule, &id);
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &no_word()),
            held([
                Hold::Stopped(StoppedKind::Search),
                Hold::Inside(
                    CheckoutAt(submodule.0.clone()),
                    vec![Hold::Commit(mine.clone(), id.clone())]
                )
            ])
        );
        let word = Words {
            repositories_inside: BTreeSet::from([CheckoutAt(submodule.0)]),
            ..Words::default()
        };
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &word),
            held([Hold::Stopped(StoppedKind::Search)])
        );
    }

    #[test]
    fn what_rwv_stopped_in_a_gone_checkout_ends_with_the_workweave_and_no_other_way() {
        let deleted = || goes(Leaving::WithItsWorkweave);
        let record_goes = || Change::Record(RecordAt::Checkout(app()), RecordDeed::Goes);
        let its_root_too = true;
        for (started_by, ends) in [(StartedBy::Rwv, true), (StartedBy::ThePerson, false)] {
            let record = GoneRecord {
                stopped: Some(StoppedKind::Replay),
                ..something_staged()
            };
            let mut facts = missing(its_root_too, record);
            let gone = CheckoutState {
                stands: Stands::Missing { its_root_too },
                ..stopped(started_by)
            };
            facts.state.read(app(), gone);
            let stays = one(&facts, deleted(), &every_word());
            assert_eq!(!stays.holds(), ends, "{started_by:?}");
            assert!(one(&facts, record_goes(), &no_word()).holds());
        }
    }

    #[test]
    fn a_record_is_not_dropped_while_a_checkout_or_a_clone_stands_at_its_place() {
        let record_goes = || Change::Record(RecordAt::Checkout(app()), RecordDeed::Goes);
        assert_eq!(
            one(&nothing_in_it(), record_goes(), &no_word()),
            held([Hold::StillStands(app())])
        );
        let clone = Stands::CloneInstead {
            store: clones_store(),
            work: WorkInside::Possible,
        };
        assert_eq!(
            one(&standing(clone), record_goes(), &no_word()),
            held([Hold::Clone(app())])
        );
    }

    #[test]
    fn a_checkout_made_again_under_its_name_takes_back_what_its_record_holds() {
        assert_eq!(
            one(
                &missing(false, something_staged()),
                checkout(CheckoutDeed::Repaired),
                &no_word()
            ),
            Verdict::Free
        );
        let mut facts = missing(false, something_staged());
        let away = state(Stands::Missing {
            its_root_too: false,
        });
        facts.state.read(app(), locked(away));
        assert_eq!(
            one(&facts, checkout(CheckoutDeed::Repaired), &no_word()),
            held([lock_holds()])
        );
    }

    #[test]
    fn a_missing_folder_is_named_by_a_move_of_its_branch() {
        assert_eq!(
            one(
                &missing(false, something_staged()),
                moves(Over::Replay),
                &no_word()
            ),
            named([Noted::FolderMissing(app())])
        );
    }

    #[test]
    fn a_commit_on_no_branch_holds_its_checkout_and_one_in_a_tools_ref_is_kept_unasked() {
        let mut facts = nothing_in_it();
        let (alone, id) = on_no_branch(COMMIT);
        facts
            .only_here
            .read(Thing::Checkout(app()), tips([(alone.clone(), id.clone())]));
        for leaving in LEAVING {
            assert_eq!(
                one(&facts, goes(leaving), &no_word()),
                held([Hold::Commit(alone.clone(), id.clone())])
            );
        }
        let word = Words {
            commits_on_no_branch_in: BTreeSet::from([app()]),
            ..Words::default()
        };
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &word),
            keep([Kept::Persons(Persons::Commit(alone, id.clone()))])
        );

        let bisect = HeldAlone {
            kind: HeldKind::OfOneCheckout,
            name: "refs/bisect/good".to_owned(),
        };
        facts
            .only_here
            .read(Thing::Checkout(app()), tips([(bisect.clone(), id.clone())]));
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &no_word()),
            keep([Kept::Persons(Persons::Commit(bisect, id.clone()))])
        );

        let began = HeldAlone {
            kind: HeldKind::Other,
            name: "where its rebase began".to_owned(),
        };
        facts
            .only_here
            .read(Thing::Checkout(app()), tips([(began.clone(), id.clone())]));
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &no_word()),
            held([Hold::Commit(began, id)])
        );
    }

    fn inside() -> CheckoutAt {
        app().inside("clone")
    }

    fn held_inside<const N: usize>(by: [Hold; N]) -> Verdict {
        held([Hold::Inside(inside(), by.into())])
    }

    fn clones_store() -> StoreAt {
        StoreAt(inside().0.join(".git"))
    }

    fn on_a_branch(id: &str) -> (HeldAlone, CommitId) {
        let held = HeldAlone {
            kind: HeldKind::Branch,
            name: "mine".to_owned(),
        };
        (held, commit(id))
    }

    fn beside_app<const N: usize>(held: [(HeldAlone, CommitId); N]) -> OnlyHere {
        OnlyHere {
            beside: BTreeSet::from([Thing::Checkout(app())]),
            ..tips(held)
        }
    }

    fn no_remote_has(facts: &mut Facts, store: &StoreAt, commit: &CommitId) {
        at_the_remote(facts, store, commit, AtRemote::None);
    }

    fn at_the_remote(facts: &mut Facts, store: &StoreAt, commit: &CommitId, answer: AtRemote) {
        let at = CommitAt {
            store: store.clone(),
            commit: commit.clone(),
        };
        facts.at_remote.read(at, answer);
    }

    /// `home` is a clone with nothing of a person's in it.
    fn empty_clone(facts: &mut Facts, home: &CheckoutAt, store: &StoreAt) {
        let own = Stands::HomeOf {
            store: store.clone(),
        };
        facts.state.read(home.clone(), state(own));
        facts.texts.read(home.clone(), differing([]));
        facts.branch_moved.read(home.clone(), BranchMoved::No);
        facts
            .own_in_store
            .read(store.clone(), OwnInStore::default());
        facts
            .only_here
            .read(Thing::Store(store.clone()), beside_app([]));
        facts.on_store.read(store.clone(), OnStore::default());
    }

    fn with_a_clone_inside(work: WorkInside, submodule: bool) -> Facts {
        let mut facts = nothing_in_it();
        let found = Inside {
            store: clones_store(),
            store_is_inside: true,
            submodule,
            work,
        };
        facts.inside.read(
            folder(&app()),
            RepositoriesInside([(inside(), found)].into()),
        );
        empty_clone(&mut facts, &inside(), &clones_store());
        facts
    }

    fn own_things() -> OwnInStore {
        OwnInStore {
            hooks: vec!["pre-commit".to_owned()],
            config: vec!["my.key".to_owned()],
            excludes: vec!["notes".to_owned()],
            identity: Vec::new(),
        }
    }

    fn word_for_the_clone() -> Words {
        Words {
            repositories_inside: BTreeSet::from([inside()]),
            ..Words::default()
        }
    }

    #[test]
    fn a_clone_somebody_only_fetched_goes_with_its_workweave_unless_its_remote_is_a_folder_here() {
        let from = |from_a_folder_here| {
            with_a_clone_inside(WorkInside::OnlyFetched { from_a_folder_here }, false)
        };
        for leaving in LEAVING {
            let mut facts = from(false);
            facts.only_here = Default::default();
            facts
                .only_here
                .read(Thing::Checkout(app()), OnlyHere::default());
            assert_eq!(
                one(&facts, goes(leaving), &no_word()),
                match leaving {
                    Leaving::WithItsWorkweave => named([Noted::CloneGoes(inside())]),
                    _ => held([Hold::Clone(inside())]),
                }
            );
        }
        assert_eq!(
            one(&from(true), goes(Leaving::MemberDropped), &no_word()),
            held([Hold::Clone(inside())])
        );
    }

    #[test]
    fn a_repository_git_tells_as_one_path_is_judged_by_what_is_inside_it() {
        let there =
            |in_a_files_place| differing([("clone", PathTexts::Repository { in_a_files_place })]);
        for in_a_files_place in [true, false] {
            let mut facts = with_a_clone_inside(WorkInside::Possible, false);
            facts.texts.read(app(), there(in_a_files_place));
            assert_eq!(
                one(&facts, goes(Leaving::WithItsWorkweave), &no_word()),
                named([Noted::CloneGoes(inside())])
            );
            assert_eq!(
                one(&facts, goes(Leaving::MemberDropped), &every_word()),
                held([Hold::Clone(inside())])
            );
            facts
                .inside
                .read(folder(&app()), RepositoriesInside::default());
            let verdict = one(&facts, goes(Leaving::WithItsWorkweave), &every_word());
            assert_eq!(doubts(verdict).len(), 1);
        }
    }

    #[test]
    fn a_repository_holds_what_is_handed_to_git_only_where_git_tracks_a_file() {
        let handed = |in_a_files_place| {
            let there = PathTexts::Repository { in_a_files_place };
            let facts = holding([("clone", there)]);
            one(&facts, checkout(CheckoutDeed::HandedToGit), &every_word())
        };
        assert_eq!(handed(true), held([Hold::Clone(inside())]));
        assert_eq!(handed(false), Verdict::Free);
    }

    #[test]
    fn a_path_that_does_not_read_is_unknown_whatever_was_said_and_hides_no_edit() {
        let unread = || PathTexts::CouldNotRead("permission denied".to_owned());
        let deeds = || {
            let mut deeds = LEAVING.map(CheckoutDeed::Goes).to_vec();
            deeds.push(CheckoutDeed::HandedToGit);
            deeds.push(CheckoutDeed::WriteBitsSet);
            deeds
        };
        let facts = holding([("secret", unread())]);
        for deed in deeds() {
            let verdict = one(&facts, checkout(deed), &every_word());
            assert_eq!(doubts(verdict).len(), 1);
        }
        let facts = holding([("a", whole("old", "old", "mine")), ("secret", unread())]);
        let Verdict::Held { by, unknown } = one(&facts, goes(Leaving::MemberDropped), &no_word())
        else {
            panic!("the edit holds it");
        };
        assert_eq!((by, unknown.len()), (vec![edit("a", Seen::Changed)], 1));
    }

    #[test]
    fn an_edit_in_a_repository_that_was_only_fetched_holds_its_folder() {
        for is_submodule in [true, false] {
            let fetched = WorkInside::OnlyFetched {
                from_a_folder_here: false,
            };
            let mut facts = with_a_clone_inside(fetched, is_submodule);
            facts
                .texts
                .read(inside(), differing([("a", whole("old", "old", "mine"))]));
            assert_eq!(
                one(&facts, goes(Leaving::WithItsWorkweave), &no_word()),
                held_inside([Hold::Edit {
                    at: PathAt::new(&inside(), "a"),
                    seen: Seen::Changed
                }])
            );
        }
    }

    #[test]
    fn a_clone_inside_holds_a_member_that_goes_alone() {
        let facts = with_a_clone_inside(WorkInside::Possible, false);
        for leaving in [Leaving::MemberDeleted, Leaving::MemberDropped] {
            assert_eq!(
                one(&facts, goes(leaving), &every_word()),
                held([Hold::Clone(inside())])
            );
        }
    }

    #[test]
    fn a_clone_inside_a_workweave_goes_with_its_ignored_files_and_hooks_named() {
        let mut facts = with_a_clone_inside(WorkInside::Possible, false);
        facts.texts.read(inside(), differing([(".env", ignored())]));
        facts.own_in_store.read(clones_store(), own_things());
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &no_word()),
            named([
                Noted::IgnoredGoes(PathAt::new(&inside(), ".env")),
                Noted::OwnInStoreGoes(own_things()),
                Noted::CloneGoes(inside()),
            ])
        );
    }

    #[test]
    fn work_in_a_clone_inside_is_held_until_the_word_and_then_goes_for_good() {
        let mut facts = with_a_clone_inside(WorkInside::Possible, false);
        facts
            .texts
            .read(inside(), differing([("a", whole("old", "old", "mine"))]));
        let (mine, id) = on_a_branch(COMMIT);
        let stash = HeldAlone {
            kind: HeldKind::SetAsideEdits,
            name: String::new(),
        };
        let held_there = beside_app([(mine.clone(), id.clone()), (stash.clone(), commit(NEXT))]);
        facts
            .only_here
            .read(Thing::Store(clones_store()), held_there);
        no_remote_has(&mut facts, &clones_store(), &id);
        let edited = PathAt::new(&inside(), "a");
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &no_word()),
            held_inside([
                Hold::Edit {
                    at: edited.clone(),
                    seen: Seen::Changed
                },
                Hold::Commit(mine.clone(), id.clone()),
                Hold::Commit(stash.clone(), commit(NEXT)),
            ])
        );
        assert_eq!(
            one(
                &facts,
                goes(Leaving::WithItsWorkweave),
                &word_for_the_clone()
            ),
            named([
                Noted::GoesForGood(Persons::Edit(edited)),
                Noted::GoesForGood(Persons::Commit(mine, id)),
                Noted::GoesForGood(Persons::Commit(stash, commit(NEXT))),
                Noted::CloneGoes(inside()),
            ])
        );
    }

    #[test]
    fn a_commit_a_remote_has_holds_no_clone_and_one_nobody_answers_for_does() {
        let mut facts = with_a_clone_inside(WorkInside::Possible, false);
        let (mine, id) = on_a_branch(COMMIT);
        let there = beside_app([(mine.clone(), id.clone())]);
        facts.only_here.read(Thing::Store(clones_store()), there);
        let origin = RemoteHandle::new("origin");
        let published = AtRemote::Has(origin.clone());
        at_the_remote(&mut facts, &clones_store(), &id, published);
        let deleted = || goes(Leaving::WithItsWorkweave);
        assert_eq!(
            one(&facts, deleted(), &no_word()),
            named([Noted::CloneGoes(inside())])
        );
        let silent = vec![Silent {
            remote: origin,
            why: "no network".to_owned(),
        }];
        let no_answer = AtRemote::NoAnswer(silent.clone());
        at_the_remote(&mut facts, &clones_store(), &id, no_answer);
        assert_eq!(
            one(&facts, deleted(), &no_word()),
            held_inside([Hold::Unconfirmed {
                held: mine.clone(),
                commit: id.clone(),
                no_answer: silent
            }])
        );
    }

    #[test]
    fn a_checkout_inside_whose_store_is_elsewhere_is_asked_about_its_files_and_its_commit() {
        let mut facts = with_a_clone_inside(WorkInside::Possible, false);
        let elsewhere = Inside {
            store: store(),
            store_is_inside: false,
            submodule: false,
            work: WorkInside::Possible,
        };
        let found = RepositoriesInside([(inside(), elsewhere)].into());
        facts.inside.read(folder(&app()), found);
        facts
            .only_here
            .read(Thing::Checkout(inside()), beside_app([]));
        facts.texts.read(inside(), differing([(".env", ignored())]));
        let deleted = || goes(Leaving::WithItsWorkweave);
        assert_eq!(
            one(&facts, deleted(), &no_word()),
            named([
                Noted::IgnoredGoes(PathAt::new(&inside(), ".env")),
                Noted::CloneGoes(inside()),
            ])
        );
        facts.state.read(inside(), stopped(StartedBy::ThePerson));
        let (alone, id) = on_no_branch(COMMIT);
        facts.only_here.read(
            Thing::Checkout(inside()),
            beside_app([(alone.clone(), id.clone())]),
        );
        assert_eq!(
            one(&facts, deleted(), &no_word()),
            held_inside([Hold::Stopped(StoppedKind::Replay), Hold::Commit(alone, id)])
        );
    }

    #[test]
    fn a_clone_inside_that_cannot_be_read_is_unknown() {
        let mut facts = with_a_clone_inside(WorkInside::Possible, false);
        facts
            .only_here
            .could_not_read(Thing::Store(clones_store()), "bad object HEAD");
        let verdict = one(&facts, goes(Leaving::WithItsWorkweave), &every_word());
        assert!(matches!(
            doubts(verdict).as_slice(),
            [Doubt::Unread(unread)] if unread.of.contains("clone")
        ));
    }

    #[test]
    fn a_stopped_operation_and_a_checkout_that_stands_on_it_hold_a_clone_whatever_was_said() {
        let mut facts = with_a_clone_inside(WorkInside::Possible, false);
        facts.state.read(inside(), stopped(StartedBy::ThePerson));
        let elsewhere = CheckoutAt(PathBuf::from("/home/me/clone"));
        let beside_it = app().inside("beside");
        let mut found = facts.inside.of(&folder(&app())).unwrap().clone();
        let linked = Inside {
            store_is_inside: false,
            ..found.0[&inside()].clone()
        };
        found.0.insert(beside_it.clone(), linked);
        facts.inside.read(folder(&app()), found);
        facts.state.read(
            beside_it.clone(),
            state(Stands::HomeOf {
                store: clones_store(),
            }),
        );
        facts.texts.read(beside_it.clone(), differing([]));
        facts.branch_moved.read(beside_it.clone(), BranchMoved::No);
        facts
            .only_here
            .read(Thing::Checkout(beside_it.clone()), beside_app([]));
        facts.on_store.read(
            clones_store(),
            OnStore {
                checkouts: vec![beside_it, elsewhere.clone()],
                ..OnStore::default()
            },
        );
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &every_word()),
            held_inside([
                Hold::Stopped(StoppedKind::Replay),
                Hold::StandsOnIt(elsewhere)
            ])
        );
    }

    fn linked_elsewhere() -> Facts {
        let mut facts = nothing_in_it();
        let store = clones_store();
        let stands = Stands::LinkedElsewhere { store };
        facts.state.read(app(), state(stands));
        writes_in(&mut facts, &app(), [], []);
        facts
    }

    #[test]
    fn a_checkout_of_another_clone_goes_with_its_workweave_where_nothing_is_a_persons() {
        let mut facts = linked_elsewhere();
        facts.texts.read(app(), differing([(".env", ignored())]));
        assert_eq!(
            one(&facts, goes(Leaving::WithItsWorkweave), &no_word()),
            named([
                Noted::IgnoredGoes(at(".env")),
                Noted::CloneElsewhere(clones_store())
            ])
        );
    }

    #[test]
    fn in_a_checkout_of_another_clone_no_word_covers_anything_and_nothing_is_kept_first() {
        let going = || goes(Leaving::WithItsWorkweave);
        let mut generated = linked_elsewhere();
        let changed = whole("old", "old", "updated");
        let texts = differing([("Cargo.lock", changed), ("mine", whole("", "", "mine"))]);
        generated.texts.read(app(), texts);
        generates(
            &mut generated,
            super::super::facts::Written::File(at("Cargo.lock")),
            super::super::facts::Integration::WasOn,
            None,
        );
        let its_clone = || Hold::LinkedElsewhere {
            at: app(),
            store: clones_store(),
        };
        let edits = [
            edit("Cargo.lock", Seen::Changed),
            edit("mine", Seen::Untracked),
            its_clone(),
        ];

        let mut commits = linked_elsewhere();
        let kinds = [HeldKind::CheckedOut, HeldKind::OfOneCheckout];
        let tips = kinds.map(|kind| {
            let name = "HEAD".to_owned();
            (HeldAlone { kind, name }, commit(COMMIT))
        });
        let only_here = beside_app(tips.clone());
        commits.only_here.read(Thing::Checkout(app()), only_here);
        let [on_none, of_one] = tips.map(|(held, commit)| Hold::Commit(held, commit));
        let tips = [on_none, of_one, its_clone()];

        let mut busy = linked_elsewhere();
        let standing = Stands::LinkedElsewhere {
            store: clones_store(),
        };
        let its_state = CheckoutState {
            stands: standing,
            ..locked(stopped(StartedBy::ThePerson))
        };
        busy.state.read(app(), its_state);
        let stops = [
            lock_holds(),
            Hold::Stopped(StoppedKind::Replay),
            its_clone(),
        ];

        for word in [no_word(), every_word(), word_for_edits()] {
            assert_eq!(one(&generated, going(), &word), held(edits.clone()));
            assert_eq!(one(&commits, going(), &word), held(tips.clone()));
            assert_eq!(one(&busy, going(), &word), held(stops.clone()));
        }
    }

    #[test]
    fn a_checkout_of_another_clone_is_left_by_every_deed_that_moves_or_repairs_it() {
        let facts = linked_elsewhere();
        let hold = held([Hold::LinkedElsewhere {
            at: app(),
            store: clones_store(),
        }]);
        for deed in [
            CheckoutDeed::Goes(Leaving::MemberDeleted),
            CheckoutDeed::Goes(Leaving::MemberDropped),
            CheckoutDeed::Moves(Over::Aligned),
            CheckoutDeed::Moves(Over::Replay),
            CheckoutDeed::CatchesUp,
            CheckoutDeed::HandedToGit,
            CheckoutDeed::LeavesItsBranch,
            CheckoutDeed::Repaired,
        ] {
            assert_eq!(one(&facts, checkout(deed), &every_word()), hold);
        }
        let record = Change::Record(RecordAt::Checkout(app()), RecordDeed::Goes);
        assert_eq!(
            one(&facts, record, &every_word()),
            held([Hold::StillStands(app())])
        );
    }

    fn a_clone_instead() -> Facts {
        let mut facts = nothing_in_it();
        empty_clone(&mut facts, &app(), &clones_store());
        let instead = Stands::CloneInstead {
            store: clones_store(),
            work: WorkInside::Possible,
        };
        facts.state.read(app(), state(instead));
        facts
    }

    #[test]
    fn a_clone_in_a_checkouts_place_is_asked_about_its_work_and_no_word_covers_it() {
        let deleted = || goes(Leaving::WithItsWorkweave);
        let mut facts = a_clone_instead();
        facts.texts.read(app(), differing([(".env", ignored())]));
        facts.own_in_store.read(clones_store(), own_things());
        assert_eq!(
            one(&facts, deleted(), &no_word()),
            named([
                Noted::IgnoredGoes(at(".env")),
                Noted::OwnInStoreGoes(own_things())
            ])
        );
        let (mine, id) = on_a_branch(COMMIT);
        let there = beside_app([(mine.clone(), id.clone())]);
        facts.only_here.read(Thing::Store(clones_store()), there);
        no_remote_has(&mut facts, &clones_store(), &id);
        let elsewhere = CheckoutAt(PathBuf::from("/home/me/clone"));
        let on_it = OnStore {
            checkouts: vec![elsewhere.clone()],
            ..OnStore::default()
        };
        facts.on_store.read(clones_store(), on_it);
        for word in [no_word(), every_word()] {
            assert_eq!(
                one(&facts, deleted(), &word),
                held([
                    Hold::StandsOnIt(elsewhere.clone()),
                    Hold::Commit(mine.clone(), id.clone()),
                ])
            );
        }
    }

    #[test]
    fn a_clone_nobody_worked_in_is_asked_about_no_commit_in_a_checkouts_place_either() {
        let (mine, id) = on_a_branch(COMMIT);
        let with = |work| {
            let mut facts = a_clone_instead();
            let store = clones_store();
            let its_state = state(Stands::CloneInstead { store, work });
            facts.state.read(app(), its_state);
            let there = beside_app([(mine.clone(), id.clone())]);
            facts.only_here.read(Thing::Store(clones_store()), there);
            facts
        };
        let fetched = |from_a_folder_here| WorkInside::OnlyFetched { from_a_folder_here };
        let deleted = || goes(Leaving::WithItsWorkweave);
        let mut edited = with(fetched(false));
        assert_eq!(one(&edited, deleted(), &no_word()), Verdict::Free);
        let unasked = one(&with(fetched(true)), deleted(), &no_word());
        assert_eq!(doubts(unasked).len(), 1);
        let changed = whole("old", "old", "mine");
        edited.texts.read(app(), differing([("a", changed)]));
        assert_eq!(
            one(&edited, deleted(), &every_word()),
            held([edit("a", Seen::Changed)])
        );
    }

    #[test]
    fn a_clone_in_a_checkouts_place_is_left_by_every_deed_but_a_delete_of_the_workweave() {
        let mut facts = a_clone_instead();
        writes_in(&mut facts, &app(), [], []);
        for deed in [
            CheckoutDeed::Goes(Leaving::MemberDeleted),
            CheckoutDeed::Goes(Leaving::MemberDropped),
            CheckoutDeed::Moves(Over::Replay),
            CheckoutDeed::Repaired,
        ] {
            assert_eq!(
                one(&facts, checkout(deed), &every_word()),
                held([Hold::Clone(app())])
            );
        }
    }

    #[test]
    fn a_primarys_own_clone_is_not_let_go_as_a_checkout() {
        let facts = standing(Stands::HomeOf { store: store() });
        for leaving in LEAVING {
            assert_eq!(
                one(&facts, goes(leaving), &every_word()),
                held([Hold::Clone(app())])
            );
        }
    }

    fn primary() -> CheckoutAt {
        CheckoutAt(PathBuf::from("/w/app"))
    }

    fn the_primarys_clone() -> Facts {
        let mut facts = Facts::default();
        facts.leads.read(folder(&primary()), Leads::WhereItStands);
        empty_clone(&mut facts, &primary(), &store());
        facts
            .inside
            .read(folder(&primary()), RepositoriesInside::default());
        facts
    }

    fn store_goes(leaving: Leaving) -> Change {
        let home = primary();
        Change::Store(store(), StoreDeed::Goes { home, leaving })
    }

    #[test]
    fn a_clone_goes_only_by_a_verb_that_names_it() {
        let mut facts = the_primarys_clone();
        assert_eq!(
            one(&facts, store_goes(Leaving::MemberDeleted), &no_word()),
            Verdict::Free
        );
        assert_eq!(
            one(&facts, store_goes(Leaving::MemberDropped), &every_word()),
            held([Hold::StoreNotNamed(store())])
        );
        let on_it = OnStore {
            checkouts: vec![app()],
            ..OnStore::default()
        };
        facts.on_store.read(store(), on_it);
        assert_eq!(
            one(&facts, store_goes(Leaving::MemberDropped), &no_word()),
            held([Hold::StoreNotNamed(store()), Hold::StandsOnIt(app())])
        );
    }

    #[test]
    fn a_named_clone_stays_for_everything_that_is_only_there_whatever_was_said() {
        let in_primary = |path: &'static str| PathAt::new(&primary(), path);
        let mut facts = the_primarys_clone();
        let hidden = PathTexts::Compared {
            hidden: true,
            versions: Parts::Whole(versions("old", "old", "mine")),
        };
        let output = PathTexts::Ignored { tool_output: true };
        facts.texts.read(
            primary(),
            differing([
                (".env", ignored()),
                ("edited", whole("old", "old", "mine")),
                ("hidden", hidden),
                ("target", output),
            ]),
        );
        facts.own_in_store.read(store(), own_things());
        let restore_point = HeldAlone {
            kind: HeldKind::Backup,
            name: "main/1".to_owned(),
        };
        let note = HeldAlone {
            kind: HeldKind::Other,
            name: "refs/notes/mine".to_owned(),
        };
        let there = tips([
            (restore_point.clone(), commit(COMMIT)),
            (note.clone(), commit(NEXT)),
        ]);
        facts.only_here.read(Thing::Store(store()), there);
        no_remote_has(&mut facts, &store(), &commit(NEXT));
        assert_eq!(
            one(&facts, store_goes(Leaving::MemberDeleted), &every_word()),
            held([
                Hold::Ignored(in_primary(".env")),
                Hold::Edit {
                    at: in_primary("edited"),
                    seen: Seen::Changed
                },
                Hold::Edit {
                    at: in_primary("hidden"),
                    seen: Seen::Hidden
                },
                Hold::OwnInStore(own_things()),
                Hold::Commit(restore_point, commit(COMMIT)),
                Hold::Commit(note, commit(NEXT)),
            ])
        );
    }

    #[test]
    fn what_stands_on_a_clone_holds_it_and_a_checkout_that_goes_in_the_same_run_does_not() {
        let mut facts = the_primarys_clone();
        let project = ProjectName::new("web-app").unwrap();
        let other = ProjectName::new("broken").unwrap();
        let borrower = PathBuf::from("/w/borrower");
        facts.on_store.read(
            store(),
            OnStore {
                checkouts: vec![app()],
                borrowers: vec![borrower.clone()],
                projects: vec![
                    ListedBy::Project(project.clone()),
                    ListedBy::MayBe(other.clone()),
                ],
            },
        );
        let lists = [
            Hold::BorrowsFromIt(borrower),
            Hold::ListedBy(ListedBy::Project(project)),
            Hold::ListedBy(ListedBy::MayBe(other)),
        ];
        let deleted = store_goes(Leaving::MemberDeleted);
        let Verdict::Held { by, .. } = one(&facts, deleted.clone(), &no_word()) else {
            panic!("what stands on it holds it");
        };
        assert_eq!(by[0], Hold::StandsOnIt(app()));
        assert_eq!(by[1..], lists);

        facts.only_here.read(Thing::Store(store()), beside_app([]));
        let both = [deleted, goes(Leaving::MemberDeleted)];
        assert_eq!(judge_first(&facts, &both), held(lists.clone()));

        let moved = Change::Store(store(), StoreDeed::MovesWhole);
        assert_eq!(one(&facts, moved, &no_word()), held(lists));
    }

    fn judge_first(facts: &Facts, changes: &[Change]) -> Verdict {
        super::super::judge(facts, changes, &no_word()).remove(0)
    }

    #[test]
    fn a_clone_with_checkouts_linked_to_it_moves_whole_with_all_of_them() {
        let mut facts = the_primarys_clone();
        let on_it = OnStore {
            checkouts: vec![app()],
            ..OnStore::default()
        };
        facts.on_store.read(store(), on_it);
        let moved = Change::Store(store(), StoreDeed::MovesWhole);
        assert_eq!(one(&facts, moved, &no_word()), Verdict::Free);
    }

    /// The branch went from [`COMMIT`] to [`NEXT`], and the files are still
    /// those of the first.
    fn moved_under(by: MovedBy, contains_files_at: bool) -> Facts {
        let moved = BranchMoved::Yes {
            by,
            files_at: commit(COMMIT),
            contains_files_at,
        };
        let mut facts = match moved.files_go_along() {
            Some(_) => holding([]),
            None => holding([("moved", whole("new", "old", "old"))]),
        };
        facts
            .texts
            .read(app(), as_moved(&moved, facts.texts.of(&app()).unwrap()));
        let brought = Parts::Whole(brings("old", "new"));
        writes(&mut facts, "moved", brought, Standing::File);
        nobody_generates(&mut facts, "moved");
        facts.branch_moved.read(app(), moved);
        facts
    }

    fn as_moved(moved: &BranchMoved, texts: &Texts) -> Texts {
        let mut texts = texts.clone();
        texts.files_at = moved.files_go_along().cloned();
        texts
    }

    fn commit_they_stood_at() -> (HeldAlone, CommitId) {
        let left = HeldAlone {
            kind: HeldKind::CheckedOut,
            name: commit(COMMIT).short().to_owned(),
        };
        (left, commit(COMMIT))
    }

    fn catches_up(facts: &Facts, words: &Words) -> Verdict {
        one(facts, checkout(CheckoutDeed::CatchesUp), words)
    }

    #[test]
    fn files_go_along_with_a_branch_moved_forward_from_elsewhere_or_without_a_message() {
        for by in [MovedBy::Elsewhere, MovedBy::HereWithoutMessage] {
            assert_eq!(
                catches_up(&moved_under(by, true), &no_word()),
                Verdict::Free
            );
        }
    }

    #[test]
    fn files_go_along_with_a_branch_moved_sideways_from_elsewhere_and_the_old_commit_is_kept() {
        let (left, id) = commit_they_stood_at();
        assert_eq!(
            catches_up(&moved_under(MovedBy::Elsewhere, false), &no_word()),
            keep([Kept::Persons(Persons::Commit(left, id))])
        );
    }

    #[test]
    fn files_stay_where_the_person_moved_the_branch_here() {
        for (by, contains_files_at) in [
            (MovedBy::HereWithMessage, true),
            (MovedBy::HereWithMessage, false),
            (MovedBy::HereWithoutMessage, false),
        ] {
            assert_eq!(
                catches_up(&moved_under(by, contains_files_at), &every_word()),
                held([Hold::MovedByThePerson])
            );
        }
        let mut no_log = nothing_in_it();
        no_log.branch_moved.read(app(), BranchMoved::NoLog);
        assert_eq!(catches_up(&no_log, &every_word()), held([Hold::NoLog]));
        let mut not_moved = nothing_in_it();
        not_moved.branch_moved.read(app(), BranchMoved::No);
        assert_eq!(catches_up(&not_moved, &no_word()), Verdict::Free);
    }

    #[test]
    fn a_file_both_moved_and_edited_holds_the_whole_checkout_until_the_word() {
        let mut facts = moved_under(MovedBy::Elsewhere, true);
        let mut mine = differing([("moved", whole("old", "old", "mine"))]);
        mine.files_at = Some(commit(COMMIT));
        facts.texts.read(app(), mine);
        assert_eq!(
            catches_up(&facts, &no_word()),
            held([edit("moved", Seen::Changed)])
        );
        assert_eq!(
            catches_up(&facts, &word_for_edits()),
            keep([persons_edit("moved")])
        );
    }

    fn deeds_that_take_the_files_along() -> [Change; 4] {
        [
            goes(Leaving::WithItsWorkweave),
            checkout(CheckoutDeed::HandedToGit),
            moves(Over::Aligned),
            moves(Over::Replay),
        ]
    }

    #[test]
    fn files_left_behind_by_their_branch_are_no_edits_to_a_deed_that_takes_them_along() {
        let (left, id) = commit_they_stood_at();
        for deed in deeds_that_take_the_files_along() {
            for by in [MovedBy::Elsewhere, MovedBy::HereWithoutMessage] {
                let forward = moved_under(by, true);
                assert_eq!(one(&forward, deed.clone(), &no_word()), Verdict::Free);
            }
            assert_eq!(
                one(&moved_under(MovedBy::Elsewhere, false), deed, &no_word()),
                keep([Kept::Persons(Persons::Commit(left.clone(), id.clone()))])
            );
        }
    }

    #[test]
    fn files_the_person_left_behind_are_edits_to_every_deed() {
        for deed in deeds_that_take_the_files_along() {
            for (by, contains_files_at) in [
                (MovedBy::HereWithMessage, true),
                (MovedBy::HereWithoutMessage, false),
            ] {
                assert_eq!(
                    one(
                        &moved_under(by, contains_files_at),
                        deed.clone(),
                        &no_word()
                    ),
                    held([edit("moved", Seen::Changed)]),
                    "{deed:?}"
                );
            }
        }
    }

    #[test]
    fn without_a_log_nothing_is_moved_and_a_removal_takes_what_stands_for_edits() {
        let mut facts = holding([("a", whole("old", "old", "mine"))]);
        writes_in(&mut facts, &app(), [], []);
        facts.branch_moved.read(app(), BranchMoved::NoLog);
        for deed in [checkout(CheckoutDeed::HandedToGit), moves(Over::Aligned)] {
            assert_eq!(one(&facts, deed, &every_word()), held([Hold::NoLog]));
        }
        assert_eq!(one(&facts, moves(Over::WayBack), &no_word()), Verdict::Free);
        let removed = goes(Leaving::WithItsWorkweave);
        assert_eq!(
            one(&facts, removed.clone(), &no_word()),
            held([edit("a", Seen::Changed)])
        );
        assert_eq!(
            one(&facts, removed, &word_for_edits()),
            keep([persons_edit("a")])
        );
    }

    #[test]
    fn texts_or_a_move_told_from_another_commit_than_the_files_stand_at_are_unknown() {
        let moved = || moved_under(MovedBy::Elsewhere, true);
        let question = |facts: &Facts, deed| match doubts(one(facts, deed, &no_word()))[..] {
            [Doubt::Unread(ref unread)] => unread.question,
            ref other => panic!("expected one unread fact, got {other:?}"),
        };
        let mut told_from_the_branch = moved();
        told_from_the_branch.texts.read(app(), differing([]));
        for deed in deeds_that_take_the_files_along() {
            assert_eq!(
                question(&told_from_the_branch, deed),
                Question::WhichTextsStand
            );
        }
        let mut from_the_branch = moved();
        let writes = from_the_branch.writes.of(&app()).unwrap().clone();
        let from = commit(NEXT);
        let from_it = Writes { from, ..writes };
        from_the_branch.writes.read(app(), from_it);
        assert_eq!(
            question(&from_the_branch, moves(Over::Aligned)),
            Question::WhatTheMoveWrites
        );
    }

    #[test]
    fn a_repository_inside_whose_branch_went_back_holds_the_commit_its_files_stand_at() {
        let moved = |contains_files_at| BranchMoved::Yes {
            by: MovedBy::Elsewhere,
            files_at: commit(COMMIT),
            contains_files_at,
        };
        for work in [
            WorkInside::Possible,
            WorkInside::OnlyFetched {
                from_a_folder_here: false,
            },
        ] {
            let with = |moved: BranchMoved| {
                let mut facts = with_a_clone_inside(work, true);
                let texts = as_moved(&moved, &differing([]));
                facts.texts.read(inside(), texts);
                facts.branch_moved.read(inside(), moved);
                facts
            };
            let goes = goes(Leaving::WithItsWorkweave);
            let clone_goes = Noted::CloneGoes(inside());
            assert_eq!(
                one(&with(moved(true)), goes.clone(), &no_word()),
                named([clone_goes.clone()])
            );
            let (left, id) = commit_they_stood_at();
            let hold = Hold::Commit(left.clone(), id.clone());
            assert_eq!(
                one(&with(moved(false)), goes.clone(), &no_word()),
                held([Hold::Inside(inside(), vec![hold])])
            );
            let gone = Noted::GoesForGood(Persons::Commit(left, id));
            let verdict = one(&with(moved(false)), goes, &word_for_the_clone());
            assert_eq!(verdict, named([gone, clone_goes]));
        }
    }

    #[test]
    fn a_missing_folder_is_told_where_its_commit_is_recorded_or_it_would_move() {
        let missing = Stands::Missing {
            its_root_too: false,
        };
        let mut facts = Facts::default();
        facts.state.read(app(), state(missing));
        for deed in [
            CheckoutDeed::CommitTaken,
            CheckoutDeed::Moves(Over::Aligned),
        ] {
            assert_eq!(
                one(&facts, checkout(deed), &no_word()),
                named([Noted::FolderMissing(app())])
            );
        }
    }

    #[test]
    fn what_stands_in_the_primary_behind_a_link_is_told_by_its_place() {
        let mut facts = standing(Stands::CloneInstead {
            store: store(),
            work: WorkInside::Possible,
        });
        let leads = Leads::ThroughLink {
            to: PathBuf::from("/w/app"),
            whose: PlaceOf::ThePrimary,
        };
        facts.leads.read(folder(&app()), leads);
        for deed in [
            CheckoutDeed::Moves(Over::Aligned),
            CheckoutDeed::CatchesUp,
            CheckoutDeed::HandedToGit,
        ] {
            assert_eq!(
                one(&facts, checkout(deed), &no_word()),
                held([Hold::PlaceOf(PlaceOf::ThePrimary)])
            );
        }
    }

    #[test]
    fn a_branch_of_the_persons_is_left_and_one_with_nothing_of_theirs_is_not() {
        let feat = RefAt::Branch(BranchAt {
            store: store(),
            branch: name("feat"),
        });
        let leaves =
            |facts: &Facts| one(facts, checkout(CheckoutDeed::LeavesItsBranch), &no_word());
        let mut facts = holding([(".env", ignored())]);
        facts.landed.read(feat.clone(), Landed::Into(name("main")));
        assert_eq!(leaves(&facts), Verdict::Free);
        let edited = differing([("a", whole("", "", "mine"))]);
        facts.texts.read(app(), edited);
        assert_eq!(leaves(&facts), held([edit("a", Seen::Untracked)]));
        facts.texts.read(app(), differing([]));
        let target = name("main");
        let commits = vec![commit(COMMIT)];
        let not = Landed::Not {
            target: target.clone(),
            commits: commits.clone(),
        };
        facts.landed.read(feat, not);
        assert_eq!(leaves(&facts), held([Hold::NotLanded { target, commits }]));
    }

    #[test]
    fn a_commit_on_no_branch_is_left_by_a_change_of_branch_and_kept_by_a_move_on_from_it() {
        let mut facts = nothing_in_it();
        let (alone, id) = on_no_branch(COMMIT);
        facts
            .only_here
            .read(Thing::Checkout(app()), tips([(alone.clone(), id.clone())]));
        let detached = CheckoutState {
            on: None,
            ..linked()
        };
        facts.state.read(app(), detached);
        assert_eq!(
            one(&facts, checkout(CheckoutDeed::LeavesItsBranch), &no_word()),
            held([Hold::Commit(alone.clone(), id.clone())])
        );
        assert_eq!(
            one(&facts, checkout(CheckoutDeed::LeavesItsCommit), &no_word()),
            keep([Kept::Persons(Persons::Commit(alone, id))])
        );
        assert_eq!(
            one(
                &nothing_in_it(),
                checkout(CheckoutDeed::LeavesItsCommit),
                &no_word()
            ),
            Verdict::Free
        );
    }

    #[test]
    fn write_bits_are_set_on_files_as_committed_and_an_edited_one_stays_writable() {
        let facts = holding([
            ("a", whole("old", "old", "mine")),
            ("notes", whole("", "", "mine")),
            ("target", ignored()),
        ]);
        assert_eq!(
            one(&facts, checkout(CheckoutDeed::WriteBitsSet), &no_word()),
            named([Noted::StaysWritable(at("a"))])
        );
    }

    fn submodule(in_it: impl FnOnce(&mut Facts)) -> Facts {
        let mut facts = Facts::default();
        let own = Stands::HomeOf {
            store: clones_store(),
        };
        let detached = CheckoutState {
            on: None,
            ..state(own)
        };
        facts.state.read(inside(), detached);
        facts.texts.read(inside(), differing([]));
        facts.branch_moved.read(inside(), BranchMoved::No);
        facts.only_here.read(Thing::Inside(inside()), tips([]));
        let brought = Parts::Whole(brings("", "new"));
        writes_in(&mut facts, &inside(), [("new", brought)], []);
        let new = PathAt::new(&inside(), "new");
        facts.standing.read(new, Standing::Nothing);
        in_it(&mut facts);
        facts
    }

    fn follows(facts: &Facts, over: Over) -> Verdict {
        let change = Change::Inside(inside(), InsideDeed::Follows(over));
        one(facts, change, &no_word())
    }

    #[test]
    fn a_submodule_follows_where_it_holds_nothing_of_a_persons() {
        for over in [Over::Aligned, Over::FastForward, Over::Replay] {
            assert_eq!(follows(&submodule(|_| ()), over), Verdict::Free);
        }
        let not_there = submodule(|facts| {
            let missing = Stands::Missing {
                its_root_too: false,
            };
            facts.state.read(inside(), state(missing));
        });
        assert_eq!(follows(&not_there, Over::Aligned), Verdict::Free);
    }

    #[test]
    fn a_submodule_that_brings_one_of_its_own_along_needs_a_line_for_it() {
        let deeper = inside().inside("deeper");
        let facts = submodule(|facts| writes_in(facts, &inside(), [], ["deeper"]));
        assert_eq!(
            doubts(follows(&facts, Over::Aligned)),
            [Doubt::NotListed(Thing::Inside(deeper.clone()))]
        );
        let follow = |at| Change::Inside(at, InsideDeed::Follows(Over::Aligned));
        let both = [follow(inside()), follow(deeper)];
        assert_eq!(judge_first(&facts, &both), Verdict::Free);
    }

    #[test]
    fn a_submodule_stays_for_an_edit_anywhere_a_commit_no_ref_holds_or_a_branch() {
        let in_it = |path| PathAt::new(&inside(), path);
        let edited = submodule(|facts| {
            let mine = differing([
                ("a", whole("old", "old", "mine")),
                ("b", whole("", "", "mine")),
            ]);
            facts.texts.read(inside(), mine);
        });
        assert_eq!(
            follows(&edited, Over::Aligned),
            held([
                Hold::Edit {
                    at: in_it("a"),
                    seen: Seen::Changed
                },
                Hold::Edit {
                    at: in_it("b"),
                    seen: Seen::Untracked
                },
            ])
        );
        let (alone, id) = on_no_branch(COMMIT);
        let tip = tips([(alone.clone(), id.clone())]);
        let commit = submodule(|facts| facts.only_here.read(Thing::Inside(inside()), tip));
        assert_eq!(
            follows(&commit, Over::Replay),
            held([Hold::Commit(alone, id)])
        );
        let on_a_branch = submodule(|facts| facts.state.read(inside(), linked()));
        assert_eq!(
            follows(&on_a_branch, Over::Aligned),
            held([Hold::OnABranch(name("feat"))])
        );
    }

    #[test]
    fn an_ignored_file_in_a_submodules_way_is_held_but_under_a_rebase() {
        let new = PathAt::new(&inside(), "new");
        let facts = submodule(|facts| {
            facts.texts.read(inside(), differing([("new", ignored())]));
            facts.standing.read(new.clone(), Standing::File);
            facts.would_write.read(
                super::super::facts::Written::File(new.clone()),
                super::super::facts::WouldWrite::Nothing,
            );
        });
        for over in [Over::Aligned, Over::FastForward] {
            assert_eq!(follows(&facts, over), held([Hold::Ignored(new.clone())]));
        }
        assert_eq!(
            follows(&facts, Over::Replay),
            named([Noted::IgnoredGoes(new)])
        );
    }

    #[test]
    fn a_submodule_that_is_not_to_follow_stays_and_is_named() {
        let change = Change::Inside(inside(), InsideDeed::StaysBehind);
        assert_eq!(
            one(&Facts::default(), change, &no_word()),
            named([Noted::SubmoduleStays(inside())])
        );
    }

    #[test]
    fn a_checkout_that_goes_does_not_hold_its_own_branch() {
        let feat = RefAt::Branch(BranchAt {
            store: store(),
            branch: name("feat"),
        });
        let mut facts = nothing_in_it();
        facts.on_ref.read(
            feat.clone(),
            OnRef {
                beside: BTreeSet::from([Thing::Checkout(app())]),
                checkouts: vec![app()],
                ..OnRef::default()
            },
        );
        facts.landed.read(feat.clone(), Landed::Into(name("main")));
        let branch_goes = Change::Ref(feat.clone(), RefDeed::Goes);
        let both = [branch_goes.clone(), goes(Leaving::WithItsWorkweave)];
        assert_eq!(
            judge_first(&facts, &both),
            named([Noted::RefGoes {
                gone: feat,
                into: name("main")
            }])
        );
        assert_eq!(
            one(&facts, branch_goes, &no_word()),
            held([Hold::StandsOnIt(app())])
        );
    }
}
