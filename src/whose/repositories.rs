//! Checkouts, the stores they're linked to, and repositories inside them.

use super::change::{
    BranchAt, CheckoutAt, CheckoutDeed, InsideDeed, Leaving, Over, PathAt, RecordAt, RefAt, Region,
    StoreAt, StoreDeed, Thing,
};
use super::facts::{
    AtRemote, BranchMoved, CheckoutState, CommitAt, Folder, Inside, Landed, Leads, MovedBy,
    OwnInStore, PathTexts, PlaceOf, Standing, Stands, StartedBy, WorkInside,
};
use super::files::Manner;
use super::{Doubt, Found, Hold, List, Noted, Persons};
use crate::vcs::{HeldAlone, HeldKind};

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
                self.in_use(found, self.facts.state.of(at)?, false);
                Ok(())
            }
            CheckoutDeed::Goes(leaving) => self.checkout_goes(found, at, *leaving),
            CheckoutDeed::Repaired => self.checkout_repaired(found, at),
            CheckoutDeed::MovesWhole => self.place(found, at, false),
            CheckoutDeed::WriteBitsSet => {
                for (path, texts) in self.all_texts(at)? {
                    if matches!(texts, PathTexts::Compared { hidden, versions }
                        if versions.not_as_committed(*hidden).is_some())
                    {
                        let path = PathAt::new(at, path);
                        found.named.push(Noted::StaysWritable(path));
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

    fn checkout_moves(&self, found: &mut Found, at: &CheckoutAt, over: Over) -> Result<(), Doubt> {
        let state = self.facts.state.of(at)?;
        if !self.stands_as_it_should(found, at, &state.stands) {
            return Ok(());
        }
        self.place(found, at, true)?;
        self.in_use(found, state, matches!(over, Over::Replay | Over::WayBack));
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
        let state = self.facts.state.of(at)?;
        if !self.stands_as_it_should(found, at, &state.stands) {
            return Ok(());
        }
        self.place(found, at, true)?;
        self.in_use(found, state, false);
        match self.facts.branch_moved.of(at)? {
            BranchMoved::No => return Ok(()),
            BranchMoved::NoLog => {
                found.held.push(Hold::NoLog);
                return Ok(());
            }
            BranchMoved::Yes {
                by: MovedBy::HereWithMessage,
                ..
            }
            | BranchMoved::Yes {
                by: MovedBy::HereWithoutMessage,
                contains_files_at: false,
                ..
            } => {
                found.held.push(Hold::MovedByThePerson);
                return Ok(());
            }
            BranchMoved::Yes {
                files_at,
                contains_files_at,
                ..
            } => {
                if !contains_files_at {
                    let stood_on = HeldAlone {
                        kind: HeldKind::CheckedOut,
                        name: files_at.short().to_owned(),
                    };
                    found.keep(Persons::Commit(stood_on, files_at.clone()));
                }
            }
        }
        let manner = Manner {
            let_go: self.words.edits_in.contains(at),
            files_stand_at_from: true,
            ..Manner::of(Over::Aligned)
        };
        self.files_move(found, at, manner, false)
    }

    fn checkout_handed_to_git(&self, found: &mut Found, at: &CheckoutAt) -> Result<(), Doubt> {
        let state = self.facts.state.of(at)?;
        if !self.stands_as_it_should(found, at, &state.stands) {
            return Ok(());
        }
        self.place(found, at, true)?;
        self.in_use(found, state, true);
        for (path, texts) in self.all_texts(at)? {
            if let PathTexts::Compared {
                hidden: false,
                versions,
            } = texts
            {
                if !versions.is_untracked() {
                    let at = PathAt::new(at, path);
                    let manner = Manner::default();
                    let part = self.versions_go(found, &at, versions, false, manner, &everything);
                    found.note(part);
                }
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
                self.facts.gone_record.of(at)?;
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
            Stands::CloneInstead { store } if with_all => {
                self.place(found, at, false)?;
                self.clone_goes(found, at, store, leaving, false);
                return Ok(());
            }
            Stands::Link { to } if leaving != Leaving::MemberDropped => {
                found.named.push(Noted::LinkGoes {
                    at: at.0.clone(),
                    to: to.clone(),
                });
                return Ok(());
            }
            Stands::Missing { its_root_too } if with_all => {
                let meant = self.words.records.contains(&RecordAt::Checkout(at.clone()));
                if *its_root_too || meant {
                    return self.gone_checkouts_record_goes(found, at);
                }
                found.held.push(Hold::FolderMissing(at.clone()));
                return Ok(());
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
        self.in_use(found, state, false);
        if let Some(reason) = &state.locked {
            let reason = reason.clone();
            found.held.push(Hold::Locked { reason });
        }
        let files = self.files_go_with_their_folder(found, at, leaving);
        found.note(files);
        let inside = self.repositories_go(found, &Folder(at.0.clone()), leaving);
        found.note(inside);
        let word = self.words.commits_on_no_branch_in.contains(at);
        self.commits_only_here(found, &Thing::Checkout(at.clone()), word)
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
        for (path, texts) in self.all_texts(at)? {
            let at = PathAt::new(at, path);
            match texts {
                PathTexts::Sparse => {}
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

    pub(super) fn gone_checkouts_record_goes(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
    ) -> Result<(), Doubt> {
        if let Some(reason) = &self.facts.state.of(at)?.locked {
            let reason = reason.clone();
            found.held.push(Hold::Locked { reason });
        }
        let record = self.facts.gone_record.of(at)?;
        if let Some(stopped) = record.stopped {
            found.held.push(Hold::Stopped(stopped));
        }
        for store in &record.submodule_stores {
            let part = self.stores_commits_go(found, store, false);
            found.note(part);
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
                let_go || held.kind != HeldKind::CheckedOut,
                Persons::Commit(held.clone(), commit.clone()),
                Hold::Commit(held.clone(), commit.clone()),
            );
        }
        Ok(())
    }

    /// Any edit in it, whoever wrote the file; with the word it goes for good.
    fn edits_hold(&self, found: &mut Found, at: &CheckoutAt, word: bool) -> Result<(), Doubt> {
        for (path, texts) in self.all_texts(at)? {
            let PathTexts::Compared { hidden, versions } = texts else {
                continue;
            };
            if let Some(seen) = versions.not_as_committed(*hidden) {
                let at = PathAt::new(at, path);
                let hold = Hold::Edit {
                    at: at.clone(),
                    seen,
                };
                found.persons_for_good(word, Persons::Edit(at), hold);
            }
        }
        Ok(())
    }

    pub(super) fn repositories_go_with_their_workweave(
        &self,
        found: &mut Found,
        folder: &Folder,
    ) -> Result<(), Doubt> {
        self.repositories_go(found, folder, Leaving::WithItsWorkweave)
    }

    fn repositories_go(
        &self,
        found: &mut Found,
        folder: &Folder,
        leaving: Leaving,
    ) -> Result<(), Doubt> {
        for (at, inside) in &self.facts.inside.of(folder)?.0 {
            let only_fetched = inside.work
                == WorkInside::OnlyFetched {
                    from_a_folder_here: false,
                };
            if only_fetched {
                if inside.submodule {
                    let word = self.words.repositories_inside.contains(at);
                    let edits = self.edits_hold(found, at, word);
                    found.note(edits);
                }
                found.named.push(Noted::CloneGoes(at.clone()));
            } else if leaving == Leaving::WithItsWorkweave {
                self.repository_goes_with_its_workweave(found, at, inside);
            } else {
                found.held.push(Hold::Clone(at.clone()));
            }
        }
        Ok(())
    }

    fn repository_goes_with_its_workweave(
        &self,
        found: &mut Found,
        at: &CheckoutAt,
        inside: &Inside,
    ) {
        let word = self.words.repositories_inside.contains(at);
        if inside.store_is_inside {
            self.clone_goes_alone(found, at, &inside.store, Leaving::WithItsWorkweave, word);
            found.named.push(Noted::CloneGoes(at.clone()));
        } else {
            let edits = self.edits_hold(found, at, word);
            found.note(edits);
            let commits = self.commits_only_here(found, &Thing::Checkout(at.clone()), word);
            found.note(commits);
        }
    }

    /// A clone and every repository inside it.
    fn clone_goes(
        &self,
        found: &mut Found,
        home: &CheckoutAt,
        store: &StoreAt,
        leaving: Leaving,
        word: bool,
    ) {
        self.clone_goes_alone(found, home, store, leaving, word);
        let inside = self.repositories_go(found, &Folder(home.0.clone()), leaving);
        found.note(inside);
    }

    fn clone_goes_alone(
        &self,
        found: &mut Found,
        home: &CheckoutAt,
        store: &StoreAt,
        leaving: Leaving,
        word: bool,
    ) {
        match self.facts.state.of(home) {
            Ok(state) => self.in_use(found, state, false),
            Err(unread) => found.unknown.push(unread.into()),
        }
        let edits = self.edits_hold(found, home, word);
        found.note(edits);
        if let Ok(all) = self.all_texts(home) {
            for (path, texts) in all {
                if let PathTexts::Ignored { tool_output } = texts {
                    let at = PathAt::new(home, path);
                    self.ignored_goes_with_its_folder(found, at, *tool_output, leaving);
                }
            }
        }
        match self.facts.own_in_store.of(store) {
            Ok(own) if *own == OwnInStore::default() => {}
            Ok(own) if leaving == Leaving::WithItsWorkweave => {
                found.named.push(Noted::OwnInStoreGoes(own.clone()));
            }
            Ok(own) => found.held.push(Hold::OwnInStore(own.clone())),
            Err(unread) => found.unknown.push(unread.into()),
        }
        let commits = self.stores_commits_go(found, store, word);
        found.note(commits);
        let standing = self.what_stands_on(found, store);
        found.note(standing);
    }

    fn stores_commits_go(
        &self,
        found: &mut Found,
        store: &StoreAt,
        word: bool,
    ) -> Result<(), Doubt> {
        for (held, commit) in &self.only_here(&Thing::Store(store.clone()))?.tips {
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
            match self.facts.at_remote.of(&at) {
                Ok(AtRemote::Has(_)) => {}
                Ok(AtRemote::None) => found.persons_for_good(word, gone, here),
                Ok(AtRemote::NoAnswer(remotes)) => {
                    let hold = Hold::Unconfirmed {
                        held: held.clone(),
                        commit: commit.clone(),
                        no_answer: remotes.clone(),
                    };
                    found.persons_for_good(word, gone, hold);
                }
                Err(unread) => found.unknown.push(unread.into()),
            }
        }
        Ok(())
    }

    fn what_stands_on(&self, found: &mut Found, store: &StoreAt) -> Result<(), Doubt> {
        let on_it = self.facts.on_store.of(store)?;
        for checkout in &on_it.checkouts {
            if !self.going.contains(&Thing::Checkout(checkout.clone())) {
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
                self.what_stands_on(found, at)
            }
            StoreDeed::Goes { home, leaving } => {
                self.place(found, home, false)?;
                self.clone_goes(found, home, at, *leaving, false);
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
        for (path, brings) in &self.facts.writes.of(at)?.paths {
            let at = PathAt::new(at, path);
            let is_an_edit = matches!(self.text_at(&at)?, Some(PathTexts::Compared { .. }));
            let is_a_clone = matches!(self.facts.standing.of(&at)?, Standing::Repository(_));
            if !is_an_edit || is_a_clone {
                let part = self.path_written(found, &at, Some(brings), Manner::of(over));
                found.note(part);
            }
        }
        Ok(())
    }
}

fn everything(_: Option<&Region>) -> bool {
    true
}
