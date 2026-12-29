//! A linked checkout on its way: made whole in the folder aside, where its store
//! keeps a locked record of it, and brought to its place by one move, after
//! which the two are led to each other. One that is taken away goes the same way
//! back, and is deleted once nothing leads back.

use super::aside::Aside;
use super::effects::Numbered;
use super::entry::Entry;
use super::{disk, Became, Ended, Laid, Piece, Run, Stands, Way};
use crate::durable_file::CreateNewError;
use crate::path_spelling::CanonicalPath;
use crate::plan::linked::{own_in, OfLinked};
use crate::plan::snapshot::checkout_named;
use crate::plan::{Change, Left};
use crate::share::FilePlacement;
use crate::tree_path::TreePath;
use crate::vcs::{AtCheckout, OnCommit, RefMove, StoreSeen, VcsError, Which, WritesCheckouts};
use crate::whose::change::{CheckoutAt, PathAt, RefAt, StoreAt, Thing};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const CHANGED: &str =
    "something in it changed in between, which the look of another program at it \
                       can do; the same command again finds it as it is now";
const LOCKED: &str =
    "rwv is making, moving or taking away this checkout, and removes this lock itself, \
                      at the latest with its next command here";
const LOCKED_BY_SOMEBODY: &str = "somebody locked it";

pub(super) fn linked_of(change: &Change) -> Option<&OfLinked> {
    match change {
        Change::Linked(it) => Some(it),
        Change::Ref(_)
        | Change::File(_)
        | Change::Checkout(_)
        | Change::Part(_)
        | Change::Clone(_)
        | Change::Bits(_) => None,
    }
}

pub(super) fn aside_of(it: &OfLinked, id: &str) -> Aside {
    Aside::beside(it.makes.first().unwrap_or(&it.sides.at.0), id)
}

/// Where it lies while it isn't at its place.
fn lies(it: &OfLinked, id: &str) -> PathBuf {
    let aside = aside_of(it, id);
    let folder = match it.is_taken_away() {
        true => aside.old_texts(),
        false => aside.new_texts(),
    };
    let beside = aside.dir.parent().unwrap_or(Path::new(""));
    let at = &it.sides.at.0;
    folder.join(at.strip_prefix(beside).unwrap_or(at))
}

/// What is still to do for an entry that went on.
pub(super) enum Rest {
    Delete(OfLinked, PathBuf),
    /// The record that a checkout which is gone left.
    Forget(PathBuf),
    Fill(OfLinked),
}

/// Which one was made, and how its files came.
type Came = (Which, Option<FilePlacement>);

struct ToLay<'l> {
    it: &'l OfLinked,
    store: StoreAt,
    lies: PathBuf,
}

impl ToLay<'_> {
    fn named(&self, e: VcsError) -> String {
        format!("{}: {e:#}", self.it.sides.at)
    }

    fn kept(&self, files: &dyn WritesCheckouts, by: &Numbered) -> Result<Which, String> {
        let commit = &self.it.on().commit;
        let kept = files.add_checkout(by, &self.store, &self.lies, commit, LOCKED);
        kept.map_err(|e| self.named(e))
    }

    fn filled(
        &self,
        files: &dyn WritesCheckouts,
        by: &Numbered,
    ) -> Result<Option<FilePlacement>, String> {
        let commit = &self.it.on().commit;
        let filled = files.fill_checkout(by, &self.store, &self.lies, commit, self.it.bit);
        filled.map_err(|e| self.named(e))
    }
}

fn failed(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

fn is(which: &Which, folder: &Path) -> Result<bool, String> {
    match &which.folder {
        Some(_) => Ok(StoreSeen::at(folder).map_err(failed)? == which.folder),
        None => disk::exists(&crate::git::store_path_in(folder)).map_err(failed),
    }
}

impl Run<'_, '_> {
    /// Where the store of `it` is now: its clone may come in the same run, or go.
    pub(super) fn store_now(&self, it: &OfLinked, id: &str) -> StoreAt {
        let taken = it.store.0.parent().and_then(|clone| {
            let lies = Aside::beside(clone, id)
                .old_texts()
                .join(clone.file_name()?);
            Some(StoreAt(crate::git::store_path_in(&lies)))
        });
        let places = [Some(&it.store), it.waits_in.as_ref(), taken.as_ref()];
        let mut places = places.into_iter().flatten();
        let stands = places.find(|store| store.0.is_dir());
        stands.unwrap_or(&it.store).clone()
    }

    pub(super) fn has_a_store(&self, it: &OfLinked, id: &str) -> bool {
        self.store_now(it, id).0.is_dir()
    }

    /// Why nothing is done with what stands there: in a copy of a weave it leads
    /// to the store of the first, and git run in it works there.
    pub(super) fn leads_elsewhere(
        &self,
        it: &OfLinked,
        id: &str,
    ) -> Result<Option<String>, String> {
        let Some(which) = &it.which else {
            return Ok(None);
        };
        let untouched = self.writer.untouched;
        let lies = lies(it, id);
        for folder in [&it.sides.at.0, &lies] {
            if !is(which, folder)? {
                continue;
            }
            let Some(leads) = untouched.leads_to(folder).map_err(failed)? else {
                continue;
            };
            let of = |store: &StoreAt| {
                let lock = untouched.lock_of(store, &which.id);
                let record = lock.parent().unwrap_or(Path::new(""));
                CanonicalPath::of(record) == CanonicalPath::of(&leads)
            };
            // Its clone may have come or gone since it was led there.
            let now = self.store_now(it, id);
            let stores = [Some(&now), Some(&it.store), it.waits_in.as_ref()];
            // Nothing stands there any more where the weave was moved.
            let stands = || disk::exists(&leads).map_err(failed);
            if !stores.into_iter().flatten().any(of) && stands()? {
                return Ok(Some(format!(
                    "{} is linked to another store, by {}",
                    folder.display(),
                    leads.display()
                )));
            }
        }
        Ok(None)
    }

    /// Whether it's of this weave with its store, so that both may be written in. A
    /// copy of a weave may share a store with the first.
    fn is_of_this_weave(&self, it: &OfLinked, entry: &Entry) -> bool {
        let root = &self.entries.root;
        let mut places = [&it.store.0, &it.sides.at.0].into_iter();
        places.all(|at| !entry.head.is_elsewhere(at, root))
            && matches!(self.leads_elsewhere(it, entry.id()), Ok(None))
    }

    pub(super) fn recorded_elsewhere(&self, it: &OfLinked) -> Option<CheckoutAt> {
        let which = it.which.as_ref()?;
        let at = self.writer.untouched.recorded_at(&it.store, &which.id);
        Some(checkout_named(&CheckoutAt(at.ok()??)))
    }

    /// Make each aside, whole but for its branch, and say how its files came. Those
    /// of one store are made one after the other.
    pub(super) fn lay_linked(&self, laid: &Laid) -> Result<Vec<Came>, String> {
        let files = self.writer.files;
        let to_lay = laid.linked.iter().map(|it| ToLay {
            it,
            store: self.store_now(it, &laid.id),
            lies: lies(it, &laid.id),
        });
        let to_lay: Vec<ToLay<'_>> = to_lay.collect();
        let goes_on = || !(self.writer.stopped)();
        let stopped = || "it was stopped".to_owned();
        if self.effects.sees_each() {
            let one_by_one = to_lay.iter().map(|one| {
                goes_on().then_some(()).ok_or_else(stopped)?;
                self.laid_in.borrow_mut().insert(one.store.clone());
                let which = self
                    .effects
                    .make("have the store keep a new checkout", |by| {
                        one.kept(files, by)
                    })?;
                let came = self
                    .effects
                    .make("write its files", |by| one.filled(files, by))?;
                Ok((which, came))
            });
            return one_by_one.collect();
        }
        let laid = self.effects.make("lay the checkouts", |by| {
            let lay = |one: &ToLay<'_>| Ok((one.kept(files, by)?, one.filled(files, by)?));
            let jobs = crate::parallel::resolve_jobs(None);
            crate::parallel::side_by_side(&to_lay, jobs, |one| &one.store, goes_on, lay)
        });
        let begun = to_lay.iter().zip(&laid).filter(|(_, did)| did.is_some());
        let begun = begun.map(|(one, _)| one.store.clone());
        self.laid_in.borrow_mut().extend(begun);
        // Whichever of several fails first, the first in the plan is told.
        let failed = |one: &Option<Result<_, _>>| matches!(one, Some(Err(_)));
        let (failed, others): (Vec<_>, Vec<_>) = laid.into_iter().partition(failed);
        let first = failed.into_iter().chain(others);
        first.map(|one| one.ok_or_else(stopped)?).collect()
    }

    /// Have the clones that wait to come in have the branches of the checkouts that
    /// come with them, and note of each what is in it then.
    pub(super) fn ready_the_waiting(&self, entry: &mut Entry) -> Result<(), String> {
        let linked = entry.changes.iter().filter_map(linked_of);
        let linked = linked.filter(|it| it.waits_in.is_some());
        let mut readied = BTreeSet::new();
        for it in linked {
            let store = self.store_now(it, entry.id());
            readied.insert(store.clone());
            let Some(mut branch) = it.branch() else {
                continue;
            };
            branch.store = store.clone();
            let at = RefAt::Branch(branch);
            let refs = self.writer.refs;
            if refs.stands(&at).map_err(failed)?.is_some() {
                continue;
            }
            let to = Some(it.on().commit.clone());
            let moves = vec![(RefMove { at, from: None, to }, None)];
            let why = format!("rwv {}, {}", entry.head.verb, entry.id());
            let ready = self.prepared("prepare the branch of a new clone", |by| {
                refs.prepare(by, &store, &moves, &why)
            });
            self.commit("make it", ready.map_err(failed)?)
                .map_err(failed)?;
        }
        for change in &mut entry.changes {
            let Change::Clone(it) = change else { continue };
            let waits = it.waits.as_ref();
            let waits =
                waits.filter(|at| readied.contains(&StoreAt(crate::git::store_path_in(at))));
            if let Some(waits) = waits {
                let holds = self.writer.untouched.holds(waits, &BTreeSet::new());
                it.holds = Some(holds.map_err(failed)?);
            }
        }
        Ok(())
    }

    /// Have a restore point keep what only the records of checkouts that are gone
    /// lead to, which new ones take the place of.
    pub(super) fn keep_what_is_gone(&self, entry: &Entry) -> Result<(), String> {
        let (files, untouched) = (self.writer.files, self.writer.untouched);
        let linked = entry.changes.iter().filter_map(linked_of);
        for it in linked.filter(|it| it.gone.is_some()) {
            let found = untouched.checkout_at(&it.sides.at, &it.store);
            let found = found.map_err(failed)?;
            if matches!(found, AtCheckout::Nothing(Some(gone)) if gone.keeps.is_some()) {
                self.effects
                    .make("keep what a checkout that is gone left", |by| {
                        files.keep_of_gone(by, &it.store, &it.sides.at)
                    })
                    .map_err(failed)?;
            }
        }
        Ok(())
    }

    pub(super) fn linked_stands(&self, it: &OfLinked, id: &str) -> Result<Stands, String> {
        let Some(which) = &it.which else {
            return Ok(Stands::From);
        };
        let (at, lies) = (&it.sides.at.0, lies(it, id));
        let store = self.store_now(it, id);
        let leads = |folder: &Path| {
            let write = self.writer.untouched.to_lead(&store, &which.id, folder);
            Ok::<_, String>(write.map_err(failed)?.is_empty())
        };
        let (at_place, aside) = match it.is_taken_away() {
            true => (Stands::From, Stands::To { ours: true }),
            false => (Stands::To { ours: true }, Stands::From),
        };
        if is(which, at)? {
            let is_whole = leads(at)?
                && !self.is_locked_by_us(&store, &which.id)?
                && self.has_its_commit(it)?;
            return Ok(if is_whole { at_place } else { Stands::Between });
        }
        if is(which, &lies)? {
            return Ok(if leads(&lies)? {
                aside
            } else {
                Stands::Between
            });
        }
        let (at, lies) = (at.display(), lies.display());
        let why = format!("it stands neither at {at} nor at {lies}");
        // Of one that comes nothing is lost with all of it taken back.
        Ok(match it.is_taken_away() {
            true => Stands::OutOfReach(why),
            false => Stands::Theirs(why),
        })
    }

    /// Whether it's on what it's to be on, and that is there: a new branch is made
    /// after its checkout has come.
    fn has_its_commit(&self, it: &OfLinked) -> Result<bool, String> {
        let head = self.writer.untouched.head_in(&it.sides.at.0);
        let (_, head) = head.map_err(failed)?;
        Ok(head.is_some() && self.still_to_put_on(it)?.is_none())
    }

    pub(super) fn is_locked_by_us(&self, store: &StoreAt, id: &str) -> Result<bool, String> {
        let lock = self.writer.untouched.lock_of(store, id);
        match std::fs::read(&lock) {
            Ok(why) => Ok(why.trim_ascii_end() == LOCKED.as_bytes()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("{}: {e:#}", lock.display())),
        }
    }

    /// Have the store keep the record `id` whatever git is asked to clear away.
    pub(super) fn lock_record(&self, store: &StoreAt, id: &str) -> Result<(), CreateNewError> {
        let lock = self.writer.untouched.lock_of(store, id);
        self.effects.make("lock the checkout", |by| {
            disk::publish(by, &lock, format!("{LOCKED}\n").as_bytes())
        })
    }

    pub(super) fn unlock_record(&self, store: &StoreAt, id: &str) -> Result<(), String> {
        if self.is_locked_by_us(store, id)? {
            let lock = self.writer.untouched.lock_of(store, id);
            self.effects
                .make("unlock the checkout", |by| disk::clear(by, &lock))
                .map_err(|e| format!("{}: {e:#}", lock.display()))?;
        }
        Ok(())
    }

    /// What it's still to be put on where it stands: its branch, or, where that
    /// went for good, its commit by itself.
    fn still_to_put_on(&self, it: &OfLinked) -> Result<Option<OnCommit>, String> {
        let (on, head) = self
            .writer
            .untouched
            .head_in(&it.sides.at.0)
            .map_err(failed)?;
        let was = it.on();
        let is_as_laid = on.is_none() && head.as_ref() == Some(&was.commit);
        Ok((is_as_laid && was.branch.is_some() && !it.is_taken_away()).then(|| was.clone()))
    }

    /// Have one that stays where its branch is no more be on its commit alone.
    fn put_on_its_commit(&self, it: &OfLinked, id: &str) -> Result<bool, String> {
        let at = &it.sides.at.0;
        let (on, head) = self.writer.untouched.head_in(at).map_err(failed)?;
        let has_none = on.is_some() && head.is_none();
        if has_none {
            let alone = OnCommit {
                branch: None,
                commit: it.on().commit.clone(),
            };
            self.put_on(at, &alone, id)?;
        }
        Ok(on.is_none() || has_none)
    }

    fn put_on(&self, folder: &Path, on: &OnCommit, id: &str) -> Result<(), String> {
        let (files, why) = (self.writer.files, format!("rwv, {id}"));
        self.effects
            .make("have a checkout on its branch or commit", |by| {
                files.put_on(by, folder, on, &why)
            })
            .map_err(failed)
    }

    pub(super) fn carry_linked(&self, it: &OfLinked, id: &str, way: Way) -> Result<(), String> {
        match it.is_taken_away() == (way == Way::On) {
            true => self.put_checkout_aside(it, id),
            false => self.bring_checkout(it, id),
        }
    }

    fn which<'i>(&self, it: &'i OfLinked) -> Result<&'i Which, String> {
        it.which
            .as_ref()
            .ok_or_else(|| "nothing says which one it is".to_owned())
    }

    fn bring_checkout(&self, it: &OfLinked, id: &str) -> Result<(), String> {
        let (which, at) = (self.which(it)?, &it.sides.at.0);
        if !is(which, at)? {
            self.bring_folders(at, &aside_of(it, id), it.folders)?;
            let lies = lies(it, id);
            self.move_folder("bring the checkout to its place", &lies, at)
                .map_err(|why| format!("it lies at {}: {why}", lies.display()))?;
        }
        self.have_it_stand(it, id)?;
        let Some(on) = self.still_to_put_on(it)? else {
            return Ok(());
        };
        self.put_on(at, &on, id)?;
        // The branch is made later, if it's a new one.
        let (_, head) = self.writer.untouched.head_in(at).map_err(failed)?;
        match head.filter(|head| *head != on.commit) {
            None => Ok(()),
            Some(head) => Err(format!(
                "its branch was moved to {} in between",
                head.short()
            )),
        }
    }

    /// Lead its record and it, where it stands now, to each other, and have it be
    /// one like any other.
    fn have_it_stand(&self, it: &OfLinked, id: &str) -> Result<(), String> {
        let (which, store) = (self.which(it)?, self.store_now(it, id));
        self.lead(&store, which, &it.sides.at.0, id)?;
        self.unlock_record(&store, &which.id)
    }

    fn unlock_it(&self, it: &OfLinked, id: &str) {
        if let Some(which) = &it.which {
            let _ = self.unlock_record(&self.store_now(it, id), &which.id);
        }
    }

    /// Lay beside the record of `it`, which comes for the entry `id`, what is to lead
    /// from there to its place.
    pub(super) fn lay_its_link(&self, it: &OfLinked, id: &str) -> Result<(), String> {
        let (which, store) = (self.which(it)?, self.store_now(it, id));
        let record = self.record(&store, which);
        let links = self
            .writer
            .untouched
            .to_lead(&store, &which.id, &it.sides.at.0);
        let links = links.map_err(failed)?.into_iter();
        for link in links.filter(|link| link.file.parent() == Some(&record)) {
            let waits = disk::with_end(&link.file, &format!(".{id}"));
            self.effects
                .make("lay the way to its place aside", |by| {
                    disk::write_copy(by, &waits, link.text.as_bytes())
                })
                .map_err(|e| format!("{}: {e:#}", waits.display()))?;
        }
        Ok(())
    }

    pub(super) fn record(&self, store: &StoreAt, which: &Which) -> PathBuf {
        let lock = self.writer.untouched.lock_of(store, &which.id);
        lock.parent().unwrap_or(Path::new("")).to_path_buf()
    }

    fn lead(&self, store: &StoreAt, which: &Which, folder: &Path, id: &str) -> Result<(), String> {
        let links = self.writer.untouched.to_lead(store, &which.id, folder);
        for link in links.map_err(failed)? {
            let waits = disk::with_end(&link.file, &format!(".{id}"));
            let is_laid = std::fs::read(&waits).is_ok_and(|text| text == link.text.as_bytes());
            self.effects
                .make(
                    "lead a checkout and its record to each other",
                    |by| match is_laid {
                        true => Ok(disk::put_over(by, &waits, &link.file)?),
                        false => disk::publish_again(by, &link.file, link.text.as_bytes()),
                    },
                )
                .map_err(|e| format!("{}: {e:#}", link.file.display()))?;
        }
        Ok(())
    }

    fn is_as_seen(&self, it: &OfLinked, folder: &Path, id: &str) -> Result<bool, String> {
        let (Some(holds), which) = (&it.holds, self.which(it)?) else {
            return Ok(true);
        };
        let store = self.store_now(it, id);
        let untouched = self.writer.untouched;
        let now = untouched.checkout_holds(folder, &store, &which.id);
        Ok(now.map_err(failed)? == *holds)
    }

    fn put_checkout_aside(&self, it: &OfLinked, id: &str) -> Result<(), String> {
        let (which, store) = (self.which(it)?, self.store_now(it, id));
        let (at, lies) = (&it.sides.at.0, lies(it, id));
        if !is(which, at)? {
            return self.lead(&store, which, &lies, id);
        }
        let lock = self.writer.untouched.lock_of(&store, &which.id);
        let is_ours = self.is_locked_by_us(&store, &which.id)?;
        if !is_ours && disk::exists(&lock).map_err(failed)? {
            return Err(LOCKED_BY_SOMEBODY.to_owned());
        }
        match it.is_taken_away() {
            true if !self.is_as_seen(it, at, id)? => {
                self.have_it_stand(it, id)?;
                return Err(CHANGED.to_owned());
            }
            true => {}
            false => {
                if let Some(why) = self.own_in_one_made(it, id)? {
                    self.have_it_stand(it, id)?;
                    return Err(why);
                }
            }
        }
        let aside = aside_of(it, id);
        if !aside.is_whole() {
            let (new, old) = (aside.new_texts(), aside.old_texts());
            self.effects
                .make("make a folder for what goes", |by| {
                    disk::fill_aside(by, &aside.dir, &new, &self.entries.root)?;
                    disk::finish_aside(by, &old)
                })
                .map_err(|e| format!("{}: {e:#}", aside.dir.display()))?;
        }
        if !is_ours {
            self.lock_record(&store, &which.id).map_err(|e| match e {
                CreateNewError::AlreadyExists => LOCKED_BY_SOMEBODY.to_owned(),
                e => format!("{}: {}", lock.display(), disk::said(&e)),
            })?;
        }
        if let Some(above) = lies.parent().filter(|above| !above.is_dir()) {
            self.effects
                .make("make the folder it goes to", |by| {
                    disk::make_folder(by, above)
                })
                .map_err(failed)?;
        }
        self.move_folder("move the checkout aside", at, &lies)?;
        self.lead(&store, which, &lies, id)?;
        if it.is_taken_away() && self.is_as_seen(it, &lies, id) != Ok(true) {
            return Err(self.put_checkout_back(it, id));
        }
        Ok(())
    }

    /// What somebody has by now in one that this run made. Where its new branch
    /// went back already it's put on its commit first, so that git can tell.
    fn own_in_one_made(&self, it: &OfLinked, id: &str) -> Result<Option<String>, String> {
        let is_alone = self.put_on_its_commit(it, id)?;
        let mut was = it.on().clone();
        was.branch = was.branch.filter(|_| !is_alone);
        self.own_in_written(&it.sides.at, was)
    }

    /// What somebody has in the checkout in the folder `at`, whose files this run
    /// wrote. A branch that was moved since keeps what they have on it, so only the
    /// files tell then whether they worked here.
    fn own_in_written(&self, at: &CheckoutAt, mut was: OnCommit) -> Result<Option<String>, String> {
        let untouched = self.writer.untouched;
        let (on, head) = untouched.head_in(&at.0).map_err(failed)?;
        let moved = head.filter(|head| on.is_some() && on == was.branch && *head != was.commit);
        let files_at = moved.map(|head| std::mem::replace(&mut was.commit, head));
        own_in(untouched, at, &was, files_at.as_ref()).map_err(failed)
    }

    fn put_checkout_back(&self, it: &OfLinked, id: &str) -> String {
        let back = self.bring_checkout(it, id);
        let back = back.and_then(|()| self.put_on_its_commit(it, id));
        match back {
            Ok(_) => CHANGED.to_owned(),
            Err(why) => format!("{CHANGED}. {why}"),
        }
    }

    /// Put each checkout that `entry`, which went on, took away back to its place
    /// where somebody worked in it since, and have what `became` of it say so.
    pub(super) fn put_changed_checkouts_back(&self, entry: &Entry, became: &mut [Became]) {
        for (piece, became) in entry.pieces().iter().zip(became) {
            let Piece::Linked(it) = piece else { continue };
            let lies = lies(it, entry.id());
            // Where its store is gone nobody can tell, and it stays aside.
            let is_aside = self.has_a_store(it, entry.id())
                && self.is_of_this_weave(it, entry)
                && it.is_taken_away()
                && self.which(it).and_then(|which| is(which, &lies)) == Ok(true);
            if is_aside && self.is_as_seen(it, &lies, entry.id()) != Ok(true) {
                *became = Became::Left(self.put_checkout_back(it, entry.id()));
            }
        }
    }

    /// Where in this weave the checkout lies that is aside for `entry`, or what is
    /// left of it.
    fn checkout_aside(&self, it: &OfLinked, entry: &Entry) -> Option<PathBuf> {
        let lies = lies(it, entry.id());
        let is_here = !entry.head.is_elsewhere(&lies, &self.entries.root);
        let lies_there = || !matches!(disk::exists(&lies), Ok(false));
        (is_here && lies_there()).then_some(lies)
    }

    /// What is still to do now that `entry` has ended.
    pub(super) fn rest_of(&self, entry: &Entry) -> Vec<Rest> {
        let went_on = entry.ended.as_ref().filter(|how| how.way == Way::On);
        let became = went_on.map_or(&[][..], |how| &how.became);
        let mut rest = Vec::new();
        for (piece, became) in entry.pieces().into_iter().zip(became) {
            let (Piece::Linked(it), false) = (piece, matches!(became, Became::Left(_))) else {
                continue;
            };
            let at = &it.sides.at.0;
            if !self.is_of_this_weave(&it, entry) {
                continue;
            }
            if it.is_taken_away() {
                if let Some(lies) = self.checkout_aside(&it, entry) {
                    rest.push(Rest::Delete(it, lies));
                }
                continue;
            }
            rest.extend(self.record_left(&it).map(Rest::Forget));
            if it.submodules && at.join(".gitmodules").is_file() {
                rest.push(Rest::Fill(it));
            }
        }
        rest
    }

    /// The record of the one that stood there before, as long as it isn't that of
    /// the one that stands there.
    fn record_left(&self, it: &OfLinked) -> Option<PathBuf> {
        let gone = it.gone.as_ref()?;
        let lock = self.writer.untouched.lock_of(&it.store, gone);
        let record = lock.parent()?.to_path_buf();
        let own = self.writer.untouched.record_of(&it.sides.at.0).ok()??;
        let is_another = CanonicalPath::of(&own) != CanonicalPath::of(&record);
        let leads = self.writer.untouched.recorded_at(&it.store, gone).ok()??;
        let leads_here = CanonicalPath::of(&leads) == CanonicalPath::of(&it.sides.at.0);
        (is_another && leads_here).then_some(record)
    }

    /// Whole, and with something in it that nobody had when it was taken away.
    pub(super) fn is_a_changed_checkout(&self, it: &OfLinked, lies: &Path, id: &str) -> bool {
        disk::is_clone(lies) && self.is_as_seen(it, lies, id) != Ok(true)
    }

    /// Do it, and have `ended` say what of it stays.
    pub(super) fn do_the_rest(&self, entry: &Entry, ended: &mut Ended) -> Result<(), String> {
        for rest in self.rest_of(entry) {
            match rest {
                Rest::Delete(it, lies) => {
                    if self.is_a_changed_checkout(&it, &lies, entry.id()) {
                        self.unlock_it(&it, entry.id());
                        ended.still_aside.push(lies);
                        continue;
                    }
                    self.delete_checkout(&self.store_now(&it, entry.id()), &lies)
                        .map_err(|why| {
                            let lies = lies.display();
                            format!("what is left of {} lies at {lies}: {why}", it.sides.at)
                        })?;
                    self.remove_if_ours(&aside_of(&it, entry.id()));
                }
                Rest::Forget(record) => self
                    .effects
                    .make("remove the record of a checkout that was gone", |by| {
                        disk::delete_record(by, &record)
                    })
                    .map_err(|e| format!("{}: {e:#}", record.display()))?,
                Rest::Fill(it) => {
                    let files = self.writer.files;
                    let left = self.effects.make("fill its submodules", |by| {
                        files.fill_submodules(by, &it.sides.at, it.bit)
                    });
                    ended.left.extend(left.into_iter().map(|(path, why)| Left {
                        thing: Thing::Path(PathAt {
                            checkout: it.sides.at.clone(),
                            path: TreePath::of_lossy(&path),
                        }),
                        why,
                    }));
                }
            }
        }
        Ok(())
    }

    fn delete_checkout(&self, store: &StoreAt, lies: &Path) -> Result<(), String> {
        let waiting = self.writer.untouched.waiting_in(store).map_err(failed)?;
        let place = CanonicalPath::of(lies);
        let mut its = waiting.into_iter();
        let record = its.find(|(_, at)| CanonicalPath::of(at) == place);
        let record = record.map(|(record, _)| record);
        self.effects
            .make("delete the checkout", |by| {
                disk::delete_checkout(by, lies, record.as_deref())
            })
            .map_err(failed)
    }

    /// Clear away what lies aside of `it` for `entry`, and answer what stays there:
    /// one with something of somebody's in it. Whatever stays, there or in its
    /// place, is nobody's to lock any more.
    pub(super) fn empty_checkout_aside(&self, it: &OfLinked, entry: &Entry) -> Option<PathBuf> {
        let lies = self.checkout_aside(it, entry);
        if !self.is_of_this_weave(it, entry) {
            return lies;
        }
        let deletes =
            |rest: &Rest| matches!(rest, Rest::Delete(_, at) if Some(at) == lies.as_ref());
        if self.rest_of(entry).iter().any(deletes) {
            return None;
        }
        let stays = lies.and_then(|lies| self.clear_or_keep(it, entry, lies));
        self.unlock_it(it, entry.id());
        stays
    }

    fn clear_or_keep(&self, it: &OfLinked, entry: &Entry, lies: PathBuf) -> Option<PathBuf> {
        if it.is_taken_away() {
            return Some(lies);
        }
        let at = CheckoutAt(lies.clone());
        let head = self.writer.untouched.head_in(&lies);
        let was = head.map_err(failed).map(|(branch, _)| OnCommit {
            branch,
            commit: it.on().commit.clone(),
        });
        let own = was.and_then(|was| self.own_in_written(&at, was));
        let store = self.store_now(it, entry.id());
        if matches!(own, Ok(None)) && self.delete_checkout(&store, &lies).is_ok() {
            return None;
        }
        // In `new/` the next run would take it for its own kind's.
        let old = aside_of(it, entry.id()).old_texts();
        let kept = old.join(it.sides.at.0.file_name()?);
        let moved = self.move_folder("keep a checkout of somebody's", &lies, &kept);
        if moved.is_err() {
            return Some(lies);
        }
        if let Some(which) = &it.which {
            let _ = self.lead(&store, which, &kept, entry.id());
        }
        Some(kept)
    }

    pub(super) fn aside_of_linked(it: &OfLinked, id: &str) -> Aside {
        aside_of(it, id)
    }

    /// Of a run whose entry never stood.
    pub(super) fn let_go_of_linked(&self, laid: &Laid) {
        for it in &laid.linked {
            let lies = lies(it, &laid.id);
            let _ = self.delete_checkout(&self.store_now(it, &laid.id), &lies);
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    mod at_once;
    mod held;

    use super::*;
    use crate::path_spelling::native_relative;
    use crate::plan::linked::{NewCheckout, On};
    use crate::plan::{planned, Bytes, Content, Draft, Plan, Planned};
    use crate::vcs::{CommitId, RawRefName, WriteBit};
    use crate::whose::change::BranchAt;
    use crate::writer::effects::Watch;
    use crate::writer::on_disk::sample::{git, made, Kind, Side, Weave};
    use crate::writer::{NotWritten, Outcome};
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    fn at(weave: &Weave, name: &str) -> CheckoutAt {
        CheckoutAt(weave.dir.join(native_relative(name)))
    }

    fn branch(weave: &Weave, clone: &str, name: &str) -> BranchAt {
        BranchAt {
            store: weave.store(clone),
            branch: RawRefName::new(name),
        }
    }

    fn new(at: CheckoutAt, on: On) -> NewCheckout {
        NewCheckout {
            at,
            on,
            bit: WriteBit::Writable,
            submodules: false,
        }
    }

    fn makes(weave: &Weave, new: &NewCheckout) -> Plan {
        weave.plan(|draft| draft.makes_checkout(new.clone()))
    }

    fn takes(weave: &Weave, name: &str, clone: &str) -> Plan {
        weave.plan(|draft| takes_in(weave, draft, name, clone))
    }

    fn takes_in(weave: &Weave, draft: &mut Draft<CommitId>, name: &str, clone: &str) {
        let now = weave.writer().snapshot();
        let goes = now.checkout_that_goes(&at(weave, name), &weave.store(clone));
        draft.takes_checkout_away(goes.unwrap());
    }

    fn why_not(weave: &Weave, draft: impl Fn(&mut Draft<CommitId>)) -> String {
        let now = weave.writer().snapshot();
        let planned = planned::<CommitId>(&now, &|_, mut empty| {
            draft(&mut empty);
            Ok(Planned::Plan(empty))
        });
        match planned.unwrap() {
            Planned::Refused(why) => why,
            other => panic!("{other:?}"),
        }
    }

    fn write(weave: &Weave, plan: &Plan) -> Outcome<Option<Ended>> {
        weave.writer().write(plan, &weave.typed("write")).this
    }

    fn written(weave: &Weave, plan: &Plan) -> Ended {
        let ended = write(weave, plan).unwrap().unwrap();
        let sides = weave.sides_of(plan.changes());
        assert!(sides.iter().all(|side| *side == Side::To), "{sides:?}");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        ended
    }

    fn undo(weave: &Weave) -> Plan {
        let kept = weave.writer().finished(&weave.store("a")).unwrap();
        let last = kept[0].as_ref().unwrap();
        weave.writer().taking_back(last).unwrap()
    }

    fn undone(weave: &Weave) -> Vec<String> {
        let plan = undo(weave);
        let ended = write(weave, &plan).unwrap();
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{ended:?}");
        plan.left().iter().map(ToString::to_string).collect()
    }

    fn records(weave: &Weave, clone: &str) -> String {
        git(&weave.dir.join(clone), &["worktree", "list", "--porcelain"])
    }

    /// Looks at the weave before each effect, by its name.
    struct Before<F: Fn(&str)>(F);

    impl<F: Fn(&str)> Watch for Before<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {}
    }

    #[test]
    fn a_branch_with_work_in_it_is_taken_up_where_it_stands_whatever_a_text_beside_it_pins() {
        let (_dir, weave) = made();
        let stood = weave.stands("b", "refs/heads/joins");
        let pins = weave.commit("b", "one").to_string();
        let plan = weave.plan(|draft| {
            let on = On::Standing(branch(&weave, "b", "joins"));
            draft.makes_checkout(new(at(&weave, "seat/deep/joins"), on));
            let text = Content::Text(Bytes(pins.clone().into_bytes()));
            draft.writes(weave.file("rwv.lock"), Some(text));
        });
        written(&weave, &plan);
        assert_eq!(weave.stands("b", "refs/heads/joins"), stood);
        let there = at(&weave, "seat/deep/joins").0;
        assert_eq!(std::fs::read_to_string(there.join("f")).unwrap(), "three");
        assert_eq!(
            std::fs::read_to_string(weave.note("rwv.lock")).unwrap(),
            pins
        );
    }

    #[test]
    fn a_checkout_on_a_new_branch_on_a_standing_one_or_on_none_comes_and_goes_with_an_undo() {
        let (_dir, weave) = made();
        let before = records(&weave, "b");
        written(&weave, &weave.plan_of_all(&[Kind::Linked]));
        let now = records(&weave, "b");
        for of in ["linked", "deep/again"] {
            assert!(now.contains(&format!("/{of}\n")), "{now}");
        }
        assert!(
            !now.contains("locked") && !now.contains("prunable"),
            "{now}"
        );
        assert!(!weave.dir.join("leaves").exists());
        assert_eq!(undone(&weave), Vec::<String>::new());
        assert!(!weave.dir.join("seat/deep/again").exists());
        assert_eq!(weave.stands("b", "refs/heads/linked"), None);
        let leaves = git(&weave.dir.join("leaves"), &["status", "-sb", "--ignored"]);
        assert_eq!(leaves, "## leaves");
        // All but the one whose folder was gone.
        let stood = before.matches("worktree ").count() - 1;
        assert_eq!(records(&weave, "b").matches("worktree ").count(), stood);
    }

    #[test]
    fn a_reference_members_files_are_read_only_and_any_others_are_not() {
        let (_dir, weave) = made();
        written(&weave, &weave.plan_of_all(&[Kind::Linked]));
        let is_read_only = |name: &str| {
            let file = weave.dir.join(name).join("f");
            file.metadata().unwrap().permissions().readonly()
        };
        assert!(is_read_only("pinned"));
        assert!(!is_read_only("linked"));
    }

    #[test]
    fn what_a_checkout_is_on_is_as_git_says_and_a_head_with_no_text_is_named() {
        for storage in crate::git::ref_storages() {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), storage);
            let b = weave.dir.join("b");
            let linked = weave.dir.join("beside");
            git(&b, &["worktree", "add", "-q", "--detach", "../beside"]);
            let commit = CommitId::parse(&git(&b, &["rev-parse", "HEAD"])).unwrap();
            let writer = weave.writer();
            for at in [&linked, &b] {
                git(at, &["checkout", "-q", "--detach"]);
                let on = writer.untouched.head_in(at).unwrap();
                assert_eq!(on, (None, Some(commit.clone())), "{storage:?}");
                let new = if at == &b { "a/new" } else { "a/newer" };
                let name = Some(RawRefName::new(new));
                git(at, &["checkout", "-q", "-b", new]);
                let on = writer.untouched.head_in(at).unwrap();
                assert_eq!(on, (name.clone(), Some(commit.clone())), "{storage:?}");
                let alias = ["symbolic-ref", "refs/heads/alias"];
                git(at, &[&alias[..], &[&format!("refs/heads/{new}")]].concat());
                git(at, &["checkout", "-q", "alias"]);
                let on = writer.untouched.head_in(at).unwrap();
                assert_eq!(on, (name.clone(), Some(commit.clone())), "{storage:?}");
                git(at, &["checkout", "-q", "--detach"]);
                git(at, &["symbolic-ref", "-d", "refs/heads/alias"]);
                git(at, &["branch", "-q", "-D", new]);
                git(at, &["symbolic-ref", "HEAD", &format!("refs/heads/{new}")]);
                let on = writer.untouched.head_in(at).unwrap();
                assert_eq!(on, (name, None), "{storage:?}");
            }
            let record = writer.untouched.record_of(&linked).unwrap().unwrap();
            std::fs::write(record.join("HEAD"), "").unwrap();
            let unread = writer.untouched.head_in(&linked).unwrap_err().to_string();
            assert!(unread.contains("it's empty"), "{unread}");
        }
    }

    #[test]
    fn a_checkout_that_was_made_is_on_record_as_settled() {
        use crate::manifest::Role;
        use crate::settle::{settle_moved, Moved};
        let (_dir, weave) = made();
        written(&weave, &weave.plan_of_all(&[Kind::Linked]));
        for (name, role, held) in [
            ("pinned", Role::Reference, "read-only"),
            ("linked", Role::Owned, "writable"),
        ] {
            let at = weave.dir.join(name);
            let record = weave.writer().untouched.record_of(&at).unwrap().unwrap();
            let settled = crate::state_file::StateFile::Settled.in_dir(&record);
            let is_noted = format!("{} {held}\n", git(&at, &["rev-parse", "HEAD"]));
            let noted = settled.read().unwrap();
            assert_eq!(String::from_utf8_lossy(&noted), is_noted, "{name}");
            // Whoever finds the note leaves the files alone.
            std::fs::remove_file(at.join("f")).unwrap();
            std::fs::write(at.join("f"), "x").unwrap();
            let (vcs, views) = (crate::git::git_vcs(), crate::views::Views::new());
            let done = settle_moved(vcs.as_ref(), &views, &at, role, Moved::Not).unwrap();
            assert_eq!(done.permissions, 0, "{name}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_whose_name_is_no_text_comes_and_goes_with_its_checkout() {
        use std::os::unix::ffi::OsStrExt;
        let (_dir, weave) = made();
        let b = weave.dir.join("b");
        let name = std::ffi::OsStr::from_bytes(b"odd\xff");
        std::fs::write(b.join(name), "odd").unwrap();
        git(&b, &["add", "-A"]);
        git(&b, &["commit", "-q", "-m", "odd"]);
        let commit = CommitId::parse(&git(&b, &["rev-parse", "HEAD"])).unwrap();
        let new = NewCheckout {
            bit: WriteBit::ReadOnly,
            ..new(at(&weave, "fresh"), On::None(weave.store("b"), commit))
        };
        written(&weave, &makes(&weave, &new));
        let file = weave.dir.join("fresh").join(name);
        assert!(file.metadata().unwrap().permissions().readonly());
        assert_eq!(undone(&weave), Vec::<String>::new());
        assert!(!weave.dir.join("fresh").exists());
    }

    #[test]
    fn what_the_record_of_a_gone_folder_alone_leads_to_is_kept_and_named() {
        for is_staged in [true, false] {
            let (_dir, weave) = made();
            let b = weave.dir.join("b");
            let gone = weave.dir.join("lost");
            git(
                &b,
                &["worktree", "add", "-q", "--detach", "../lost", "refs/x/two"],
            );
            std::fs::write(gone.join("f"), "only here").unwrap();
            git(&gone, &["add", "f"]);
            if !is_staged {
                git(&gone, &["commit", "-q", "-m", "only here"]);
            }
            std::fs::remove_dir_all(&gone).unwrap();
            let on = On::None(weave.store("b"), weave.commit("b", "one"));
            let plan = makes(&weave, &new(at(&weave, "lost"), on));
            let left = plan.left()[0].to_string();
            let what = match is_staged {
                true => "1 paths ready to commit",
                false => "which is on no branch",
            };
            assert!(left.contains(what), "{left}");
            assert!(left.contains("rwv restore-point list"), "{left}");
            written(&weave, &plan);
            let backups = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
            let backups = git(&b, &backups);
            let kept = |of: &str| {
                let args = ["log", "--format=%H", of];
                let all = git(&b, &args);
                all.lines().any(|commit| {
                    let shown = ["show", &format!("{commit}:f")].map(str::to_owned);
                    git(&b, &shown) == "only here"
                })
            };
            let any_parent = |of: &str| {
                let all = git(&b, &["rev-list", of]);
                all.lines().any(kept)
            };
            assert!(backups.lines().any(any_parent), "{backups}");
            assert_eq!(records(&weave, "b").matches("/lost\n").count(), 1);
        }
    }

    #[test]
    fn what_only_an_own_ref_of_a_gone_record_leads_to_is_kept_and_named() {
        for prefix in ["refs/bisect", "refs/worktree", "refs/rewritten"] {
            let (_dir, weave, commit, _) = gone_by_an_own_ref(prefix);
            let on = On::None(weave.store("b"), weave.commit("b", "one"));
            let plan = makes(&weave, &new(at(&weave, "lost"), on));
            let left = plan.left()[0].to_string();
            assert!(
                left.contains(CommitId::parse(&commit).unwrap().short()),
                "{prefix}: {left}"
            );
            assert!(left.contains("rwv restore-point list"), "{prefix}: {left}");
            written(&weave, &plan);
            assert!(is_in_a_restore_point(&weave, &commit), "{prefix}");
        }
    }

    #[test]
    fn of_several_commits_only_a_gone_record_leads_to_all_are_kept_and_the_rest_counted() {
        let (_dir, weave) = made();
        let b = weave.dir.join("b");
        let gone = weave.dir.join("lost");
        git(
            &b,
            &["worktree", "add", "-q", "--detach", "../lost", "refs/x/two"],
        );
        let mut commits = Vec::new();
        for (name, prefix) in [("one", "refs/bisect"), ("two", "refs/worktree")] {
            std::fs::write(gone.join(name), name).unwrap();
            git(&gone, &["add", name]);
            git(&gone, &["commit", "-q", "-m", name]);
            commits.push(git(&gone, &["rev-parse", "HEAD"]));
            git(&gone, &["update-ref", &format!("{prefix}/it"), "HEAD"]);
        }
        git(&gone, &["checkout", "-q", "--detach", "refs/x/two"]);
        std::fs::remove_dir_all(&gone).unwrap();
        let on = On::None(weave.store("b"), weave.commit("b", "one"));
        let plan = makes(&weave, &new(at(&weave, "lost"), on));
        let left = plan.left()[0].to_string();
        assert!(
            left.contains("and 1 more, which are on no branch"),
            "{left}"
        );
        written(&weave, &plan);
        let backups = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
        let backups = git(&b, &backups);
        for commit in &commits {
            let leads = |of: &str| git(&b, &["rev-list", of]).contains(commit);
            assert!(backups.lines().any(leads), "{commit}: {backups}");
        }
    }

    /// A weave in which the folder of a checkout is gone and a commit is led to only
    /// by `prefix`/it in its record. Answer that commit and the place of the record.
    fn gone_by_an_own_ref(prefix: &str) -> (tempfile::TempDir, Weave, String, PathBuf) {
        let (dir, weave) = made();
        let b = weave.dir.join("b");
        let gone = weave.dir.join("lost");
        git(
            &b,
            &["worktree", "add", "-q", "--detach", "../lost", "refs/x/two"],
        );
        std::fs::write(gone.join("f"), "only here").unwrap();
        git(&gone, &["add", "f"]);
        git(&gone, &["commit", "-q", "-m", "only here"]);
        let commit = git(&gone, &["rev-parse", "HEAD"]);
        git(&gone, &["update-ref", &format!("{prefix}/it"), "HEAD"]);
        git(&gone, &["checkout", "-q", "--detach", "refs/x/two"]);
        std::fs::remove_dir_all(&gone).unwrap();
        (dir, weave, commit, b.join(".git/worktrees/lost"))
    }

    fn is_in_a_restore_point(weave: &Weave, commit: &str) -> bool {
        let b = weave.dir.join("b");
        let backups = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
        let leads = |of: &str| git(&b, &["rev-list", of]).contains(commit);
        git(&b, &backups).lines().any(leads)
    }

    /// Of the places a run can die at, how many leave the commit to its ref in the
    /// old record and how many to a restore point.
    #[cfg(unix)]
    #[test]
    fn a_commit_only_an_own_ref_of_a_gone_record_led_to_keeps_a_name_after_a_kill_anywhere() {
        let (mut in_record, mut in_restore_point) = (0, 0);
        for dies_at in 0.. {
            let (_dir, weave, commit, record) = gone_by_an_own_ref("refs/bisect");
            let on = On::None(weave.store("b"), weave.commit("b", "one"));
            let plan = makes(&weave, &new(at(&weave, "lost"), on));
            let seen = Cell::new(0);
            let dies = Before(|_: &str| {
                if seen.replace(seen.get() + 1) == dies_at {
                    std::panic::resume_unwind(Box::new("killed"));
                }
            });
            let writer = weave.watched(&dies);
            let write = std::panic::AssertUnwindSafe(|| writer.write(&plan, &weave.typed("write")));
            if std::panic::catch_unwind(write).is_ok() {
                break;
            }
            while !weave.left_by_git().is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            weave.end_open().unwrap();
            let ref_of_it = std::fs::read_to_string(record.join("refs/bisect/it"));
            let is_in_record = ref_of_it.is_ok_and(|text| text.trim() == commit);
            let is_in_restore_point = is_in_a_restore_point(&weave, &commit);
            let at = format!("killed before effect {dies_at}");
            assert!(is_in_record || is_in_restore_point, "{at}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
            in_record += usize::from(is_in_record);
            in_restore_point += usize::from(is_in_restore_point);
        }
        println!("kept by the old record at {in_record} places, by a restore point at {in_restore_point}");
        assert!(in_record > 0 && in_restore_point > 0);
    }

    #[test]
    fn a_locked_record_is_refused_with_the_line_that_unlocks_it() {
        let (_dir, weave) = made();
        let b = weave.dir.join("b");
        std::fs::create_dir_all(weave.dir.join("seat/deep/again")).unwrap();
        let again = weave.dir.join("seat/deep/again");
        let lock = ["worktree", "lock", "--reason", "on a stick"];
        git(&b, &[&lock[..], &[again.to_str().unwrap()]].concat());
        std::fs::remove_dir(&again).unwrap();
        let on = On::Standing(branch(&weave, "b", "again"));
        let why = why_not(&weave, |draft| {
            draft.makes_checkout(new(at(&weave, "seat/deep/again"), on.clone()));
        });
        assert!(why.contains("on a stick"), "{why}");
        let line = why.split('`').nth(1).unwrap();
        let args: Vec<_> = line.split(' ').skip(1).collect();
        git(&weave.dir, &args);
        written(
            &weave,
            &makes(&weave, &new(at(&weave, "seat/deep/again"), on)),
        );
    }

    #[test]
    fn whatever_stands_in_the_way_is_named_and_stays() {
        let (_dir, weave) = made();
        let on = || On::None(weave.store("b"), weave.commit("b", "one"));
        std::fs::write(weave.dir.join("a-file"), "theirs").unwrap();
        std::fs::create_dir(weave.dir.join("a-folder")).unwrap();
        for (name, what) in [
            ("a-file", "a file stands there"),
            ("a-folder", "a folder stands there"),
            ("a", "a clone stands there"),
            ("leaves", "is at"),
        ] {
            let why = why_not(&weave, |draft| {
                draft.makes_checkout(new(at(&weave, name), on()));
            });
            assert!(why.contains(what) && why.contains(name), "{why}");
        }
        let plan = makes(&weave, &new(at(&weave, "late"), on()));
        std::fs::write(weave.dir.join("late"), "theirs").unwrap();
        let went = write(&weave, &plan);
        assert!(matches!(went, Err(NotWritten::Moved(_))), "{went:?}");
        assert_eq!(std::fs::read(weave.dir.join("late")).unwrap(), b"theirs");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_branch_that_is_in_use_or_there_or_missing_is_named() {
        let (_dir, weave) = made();
        for (on, what) in [
            (On::Standing(branch(&weave, "b", "leaves")), "is in use in"),
            (On::Standing(branch(&weave, "b", "nowhere")), "isn't there"),
            (
                On::New(branch(&weave, "b", "joins"), weave.commit("b", "one")),
                "is there already",
            ),
        ] {
            let why = why_not(&weave, |draft| {
                draft.makes_checkout(new(at(&weave, "x"), on.clone()));
            });
            assert!(why.contains(what), "{why}");
        }
        let why = why_not(&weave, |draft| {
            draft.moves(weave.branch("b", "joins"), Some(weave.commit("b", "one")));
            let on = On::Standing(branch(&weave, "b", "joins"));
            draft.makes_checkout(new(at(&weave, "x"), on));
        });
        assert!(why.contains("two ends"), "{why}");
    }

    /// Each is done once the checkout was looked at and before it's written.
    #[test]
    fn nothing_somebody_has_in_a_checkout_that_goes_is_deleted() {
        type Deed = fn(&Path, &Path);
        let deeds: [(&str, Deed); 7] = [
            ("an edit", |at, _| {
                std::fs::write(at.join("f"), "theirs").unwrap()
            }),
            ("a file", |at, _| {
                std::fs::write(at.join("own"), "theirs").unwrap()
            }),
            ("an ignored file", |at, clone| {
                std::fs::create_dir_all(clone.join(".git/info")).unwrap();
                std::fs::write(clone.join(".git/info/exclude"), "own\n").unwrap();
                std::fs::write(at.join("own"), "theirs").unwrap();
            }),
            ("the index", |at, _| {
                std::fs::write(at.join("f"), "theirs").unwrap();
                git(at, &["add", "f"]);
                std::fs::write(at.join("f"), "two").unwrap();
            }),
            ("a commit on no branch", |at, _| {
                git(at, &["checkout", "-q", "--detach"]);
                git(at, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
            }),
            ("a stopped operation", |at, _| {
                let mut merges = crate::git::git_command_in_test();
                let merges = merges.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
                let args = ["merge", "-q", "--no-commit", "--no-ff", "refs/x/three"];
                assert!(merges
                    .args(args)
                    .current_dir(at)
                    .output()
                    .unwrap()
                    .status
                    .success());
            }),
            ("a lock", |at, clone| {
                git(clone, &["worktree", "lock", at.to_str().unwrap()]);
            }),
        ];
        for (what, deed) in deeds {
            let (_dir, weave) = made();
            let plan = takes(&weave, "leaves", "b");
            let leaves = weave.dir.join("leaves");
            deed(&leaves, &weave.dir.join("b"));
            let all = || {
                let record = weave.store("b").0.join("worktrees/leaves");
                let files = [leaves.clone(), record].into_iter();
                let files = files.flat_map(|at| crate::writer::on_disk::sample::below(&at));
                let read = |at: PathBuf| (std::fs::read(&at).unwrap(), at);
                files.map(read).collect::<Vec<_>>()
            };
            let before = all();
            let went = write(&weave, &plan);
            assert!(
                matches!(went, Err(NotWritten::Moved(_))),
                "{what}: {went:?}"
            );
            assert_eq!(all(), before, "{what}");
        }
    }

    /// As it goes, an editor saves into it: before it's moved and after.
    #[test]
    fn what_comes_into_a_checkout_as_it_goes_has_it_stay_and_is_named() {
        for (when, ways_on) in [("move the checkout aside", false), ("move the refs", true)] {
            let (_dir, weave) = made();
            let plan = weave.plan(|draft| {
                takes_in(&weave, draft, "leaves", "b");
                draft.moves(weave.branch("b", "leaves"), None);
            });
            let saved = Before(|what: &str| {
                if what == when {
                    let aside = weave.asides().into_iter().map(|at| at.join("old/leaves"));
                    let mut places = aside.chain([weave.dir.join("leaves")]);
                    let there = places.find(|at| at.join("f").exists()).unwrap();
                    std::fs::write(there.join("own"), "theirs").unwrap();
                }
            });
            let writer = weave.watched(&saved);
            let went = writer.write(&plan, &weave.typed("write")).this;
            let ended = match went {
                Ok(ended) => ended.unwrap(),
                Err(NotWritten::WentBack(ended)) => *ended,
                other => panic!("{other:?}"),
            };
            assert_eq!(ended.way == Way::On, ways_on, "{ended:?}");
            let leaves = weave.dir.join("leaves");
            assert_eq!(std::fs::read(leaves.join("own")).unwrap(), b"theirs");
            let head = git(&leaves, &["rev-parse", "HEAD"]);
            assert_eq!(head, weave.commit("b", "two").as_str());
            assert_eq!(git(&leaves, &["status", "--porcelain"]), "?? own");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn a_checkout_goes_with_its_branch_and_its_commits_stay_where_the_entry_holds_them() {
        let (_dir, weave) = made();
        let plan = weave.plan(|draft| {
            draft.moves(weave.branch("b", "leaves"), None);
            takes_in(&weave, draft, "leaves", "b");
        });
        written(&weave, &plan);
        assert!(!records(&weave, "b").contains("leaves"));
        assert_eq!(undone(&weave), Vec::<String>::new());
        let leaves = weave.dir.join("leaves");
        assert_eq!(git(&leaves, &["status", "-sb", "--ignored"]), "## leaves");
        let two = weave.commit("b", "two").to_string();
        assert_eq!(weave.stands("b", "refs/heads/leaves"), Some(two));
    }

    #[test]
    fn a_clone_goes_with_the_checkouts_linked_to_it_and_not_without_them() {
        let (_dir, weave) = made();
        let goes = weave.dir.join("goes");
        git(&goes, &["worktree", "add", "-q", "-b", "out", "../of-goes"]);
        let clone = at(&weave, "goes");
        let why = why_not(&weave, |draft| draft.takes_clone_away(clone.clone()));
        assert!(why.contains("of-goes is linked to it"), "{why}");
        let plan = weave.plan(|draft| {
            draft.takes_clone_away(clone.clone());
            takes_in(&weave, draft, "of-goes", "goes");
        });
        written(&weave, &plan);
        assert!(!goes.exists() && !weave.dir.join("of-goes").exists());
    }

    #[test]
    fn a_checkout_neither_comes_nor_goes_in_one_plan_with_a_move_of_its_clone() {
        let (_dir, weave) = made();
        let goes = weave.dir.join("goes");
        git(&goes, &["worktree", "add", "-q", "-b", "out", "../of-goes"]);
        let moves = |draft: &mut Draft<CommitId>| {
            draft.moves_clone(at(&weave, "goes"), at(&weave, "went"));
        };
        let why = why_not(&weave, |draft| {
            moves(draft);
            takes_in(&weave, draft, "of-goes", "goes");
        });
        assert!(why.contains("in one go"), "{why}");
        let why = why_not(&weave, |draft| {
            moves(draft);
            let on = On::New(branch(&weave, "went", "x"), weave.commit("b", "one"));
            draft.makes_checkout(new(at(&weave, "x"), on));
        });
        assert!(
            why.contains("in one go with the move of its clone"),
            "{why}"
        );
    }

    fn brings_both(weave: &Weave) -> Plan {
        let at_head = git(&weave.dir.join("brought/new"), &["rev-parse", "HEAD"]);
        let commit = CommitId::parse(&at_head).unwrap();
        weave.plan(|draft| {
            let on = On::New(branch(weave, "comes", "proj--w"), commit.clone());
            draft.makes_checkout(new(at(weave, "seat/comes"), on));
            draft.puts_clone(weave.dir.join("brought/new"), at(weave, "comes"));
        })
    }

    #[test]
    fn a_checkout_comes_with_its_clone_in_one_plan_and_an_undo_takes_both() {
        let (_dir, weave) = made();
        written(&weave, &brings_both(&weave));
        let there = weave.dir.join("seat/comes");
        assert_eq!(git(&there, &["status", "-sb"]), "## proj--w");
        assert_eq!(git(&weave.dir.join("comes"), &["fsck", "--strict"]), "");
        assert_eq!(undone(&weave), Vec::<String>::new());
        assert!(!there.exists() && !weave.dir.join("comes").exists());
    }

    /// Do `then` for each thing somebody may do in a checkout that a run made, with
    /// its clone and without: the checkout, and what does it.
    fn for_each_deed(then: impl Fn(&Weave, &Path, &dyn Fn())) {
        type Deed = fn(&Path);
        let deeds: [Deed; 5] = [
            |at| {
                let tracked = git(at, &["ls-files"]);
                std::fs::write(at.join(tracked.lines().next().unwrap()), "theirs").unwrap();
            },
            |at| {
                let excluded = git(at, &["rev-parse", "--git-path", "info/exclude"]);
                std::fs::create_dir_all(Path::new(&excluded).parent().unwrap()).unwrap();
                std::fs::write(excluded, "own\n").unwrap();
                std::fs::write(at.join("own"), "theirs").unwrap();
                assert_eq!(git(at, &["status", "--porcelain"]), "");
            },
            |at| std::fs::write(at.join("own"), "theirs").unwrap(),
            |at| drop(git(at, &["commit", "-q", "--allow-empty", "-m", "theirs"])),
            |at| drop(git(at, &["checkout", "-q", "--detach"])),
        ];
        for deed in deeds {
            for has_its_clone in [true, false] {
                let (_dir, weave) = made();
                let (plan, name) = match has_its_clone {
                    true => (brings_both(&weave), "seat/comes"),
                    false => {
                        let on = On::New(branch(&weave, "b", "fresh"), weave.commit("b", "two"));
                        (makes(&weave, &new(at(&weave, "fresh"), on)), "fresh")
                    }
                };
                written(&weave, &plan);
                let name = native_relative(name);
                then(&weave, &name, &|| deed(&weave.dir.join(&name)));
            }
        }
    }

    /// All a person would miss.
    fn all_in(there: &Path) -> (Vec<(Vec<u8>, PathBuf)>, [String; 2]) {
        let files = crate::writer::on_disk::sample::below(there).into_iter();
        let files = files.map(|at| (std::fs::read(&at).unwrap(), at)).collect();
        let git = |args: &[&str]| git(there, args);
        let says = [
            git(&["status", "-sb", "--ignored"]),
            git(&["log", "--format=%H"]),
        ];
        (files, says)
    }

    #[test]
    fn an_undo_leaves_a_checkout_somebody_works_in_and_the_branch_and_the_clone_it_needs() {
        for_each_deed(|weave, name, deed| {
            let there = weave.dir.join(name);
            deed();
            let before = all_in(&there);
            let left = undone(weave);
            assert!(left[0].contains(name.to_str().unwrap()), "{left:?}");
            assert_eq!(left.len(), 2, "{left:?}");
            assert_eq!(all_in(&there), before);
        });
    }

    #[test]
    fn an_undo_is_refused_where_somebody_began_to_work_in_a_checkout_since_it_was_planned() {
        for_each_deed(|weave, name, deed| {
            let there = weave.dir.join(name);
            let undo = undo(weave);
            assert_eq!(undo.left(), []);
            deed();
            let before = all_in(&there);
            let Err(NotWritten::Moved(what)) = write(weave, &undo) else {
                panic!("it was written");
            };
            assert!(
                what.iter()
                    .any(|what| what.contains(name.to_str().unwrap())),
                "{what:?}"
            );
            assert_eq!(all_in(&there), before);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        });
    }

    #[cfg(unix)]
    #[test]
    fn where_somebody_made_its_branch_since_a_kill_the_checkout_goes_unless_they_worked_in_it() {
        for is_worked_in in [false, true] {
            let (_dir, weave) = made();
            let on = On::New(branch(&weave, "b", "fresh"), weave.commit("b", "two"));
            let plan = makes(&weave, &new(at(&weave, "fresh"), on));
            weave.cut_short_before(&plan, "move the refs", 1);
            let there = weave.dir.join("fresh");
            assert!(there.join("f").exists());
            let theirs = weave.commit("b", "three").to_string();
            let b = weave.dir.join("b");
            git(&b, &["update-ref", "refs/heads/fresh", &theirs]);
            if is_worked_in {
                std::fs::write(there.join("own"), "theirs").unwrap();
            }
            let went = weave.next(&weave.writer());
            let ended = &went.before[0];
            assert_eq!(ended.way, Way::Back);
            assert_eq!(weave.stands("b", "refs/heads/fresh"), Some(theirs));
            assert_eq!(there.exists(), is_worked_in);
            let of_it =
                |told: &&crate::writer::Told| told.thing == Thing::Checkout(at(&weave, "fresh"));
            let told = ended.told.iter().find(of_it).unwrap();
            if is_worked_in {
                assert_eq!(std::fs::read(there.join("own")).unwrap(), b"theirs");
                let is_named = |why: &String| why.contains("somebody has own in it");
                assert!(
                    matches!(&told.became, Became::Left(why) if is_named(why)),
                    "{told:?}"
                );
            }
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn a_lock_that_comes_as_a_checkout_goes_has_it_stay_and_keeps_its_reason() {
        let (_dir, weave) = made();
        let leaves = weave.dir.join("leaves");
        let locks = Before(|what: &str| {
            if what == "lock the checkout" {
                let lock = ["worktree", "lock", "--reason", "on a stick"];
                let lock = [&lock[..], &[leaves.to_str().unwrap()]].concat();
                git(&weave.dir.join("b"), &lock);
            }
        });
        let plan = takes(&weave, "leaves", "b");
        let went = weave.watched(&locks).write(&plan, &weave.typed("write"));
        let why = went.this.unwrap_err();
        assert!(matches!(why, NotWritten::WentBack(_)), "{why}");
        assert!(why.to_string().contains("somebody locked it"), "{why}");
        let reason = weave.store("b").0.join("worktrees/leaves/locked");
        assert_eq!(std::fs::read_to_string(reason).unwrap(), "on a stick\n");
        assert_eq!(git(&leaves, &["status", "--porcelain"]), "");
        assert_eq!(weave.asides(), Vec::<PathBuf>::new());
    }

    /// A checkout is laid in its store before anything there is claimed.
    #[test]
    fn a_checkout_on_its_way_outlives_a_prune_at_any_moment_and_a_run_that_lays_beside_it() {
        let (_dir, weave) = made();
        let b = weave.dir.join("b");
        let prune = || drop(git(&b, &["worktree", "prune", "--expire=now"]));
        prune();
        let none = || On::None(weave.store("b"), weave.commit("b", "one"));
        let plan = weave.plan(|draft| {
            draft.makes_checkout(new(at(&weave, "one"), none()));
            draft.makes_checkout(new(at(&weave, "two"), none()));
            takes_in(&weave, draft, "leaves", "b");
        });
        let others = RefCell::new(0);
        let meanwhile = Before(|what: &str| {
            prune();
            let lays = ["have the store keep a new checkout", "write its files"];
            if lays.contains(&what) {
                let n = others.replace_with(|n| *n + 1);
                let other = new(at(&weave, &format!("other-{n}")), none());
                write(&weave, &makes(&weave, &other)).unwrap();
            }
        });
        let went = weave
            .watched(&meanwhile)
            .write(&plan, &weave.typed("write"));
        went.this.unwrap();
        prune();
        assert_eq!(*others.borrow(), 4);
        let mut stand = vec![at(&weave, "one").0, at(&weave, "two").0];
        stand.extend((0..4).map(|n| at(&weave, &format!("other-{n}")).0));
        for there in &stand {
            assert_eq!(git(there, &["status", "--porcelain", "--ignored"]), "");
        }
        let now = records(&weave, "b");
        assert_eq!(now.matches("worktree ").count(), 1 + stand.len(), "{now}");
        assert!(
            !now.contains("locked") && !now.contains("prunable"),
            "{now}"
        );
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    /// Clone "b" at a commit that has the submodule `in/sub`, of which it holds the
    /// first commit alone. Where it came from is gone.
    fn with_a_submodule(weave: &Weave) -> [CommitId; 2] {
        let (b, source) = (weave.dir.join("b"), weave.dir.join("source"));
        std::fs::create_dir(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        std::fs::write(source.join("s"), "sub").unwrap();
        git(&source, &["add", "s"]);
        git(&source, &["commit", "-q", "-m", "one"]);
        let from = source.to_str().unwrap();
        let allow = ["-c", "protocol.file.allow=always"];
        git(
            &b,
            &[&allow[..], &["submodule", "-q", "add", from, "in/sub"]].concat(),
        );
        git(&b, &["commit", "-q", "-m", "held"]);
        let held = git(&b, &["rev-parse", "HEAD"]);
        let entry = format!("160000,{},in/sub", "1".repeat(40));
        git(&b, &["update-index", "--cacheinfo", &entry]);
        git(&b, &["commit", "-q", "-m", "not held"]);
        let not_held = git(&b, &["rev-parse", "HEAD"]);
        std::fs::remove_dir_all(source).unwrap();
        [held, not_held].map(|id| CommitId::parse(&id).unwrap())
    }

    fn with_submodules(weave: &Weave, commit: &CommitId) -> Plan {
        let on = On::New(branch(weave, "b", "fresh"), commit.clone());
        let new = NewCheckout {
            submodules: true,
            ..new(at(weave, "fresh"), on)
        };
        makes(weave, &new)
    }

    #[test]
    fn submodules_come_after_the_plan_with_no_network_and_an_undo_takes_them_along() {
        let (_dir, weave) = made();
        let [held, not_held] = with_a_submodule(&weave);
        let sub = weave.dir.join("fresh/in/sub");
        let ended = written(&weave, &with_submodules(&weave, &held));
        assert_eq!(ended.left, Vec::new());
        assert_eq!(std::fs::read_to_string(sub.join("s")).unwrap(), "sub");
        let own = sub.join("own");
        std::fs::write(&own, "theirs").unwrap();
        let left = undone(&weave);
        assert!(left[0].contains("fresh"), "{left:?}");
        assert_eq!(std::fs::read(&own).unwrap(), b"theirs");
        std::fs::remove_file(own).unwrap();
        assert_eq!(undone(&weave), Vec::<String>::new());
        assert!(!weave.dir.join("fresh").exists());
        let ended = written(&weave, &with_submodules(&weave, &not_held));
        let left = ended.left[0].to_string();
        assert!(
            left.starts_with("in/sub in ") && left.contains("the submodule isn't filled"),
            "{left}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_submodule_whose_hook_says_no_stands_and_is_named_with_the_line_that_runs_it_again() {
        let (dir, weave) = made();
        let [held, _] = with_a_submodule(&weave);
        let hook = dir.path().join("hooks/post-checkout");
        std::fs::create_dir(hook.parent().unwrap()).unwrap();
        let said = dir.path().join("said");
        let script = format!(
            "#!/bin/sh\ncase $PWD in */sub) echo \"$*\" >> '{}'; exit 7;; esac\n",
            said.display()
        );
        crate::write_executable(&hook, script);
        let hooks = hook.parent().unwrap().to_str().unwrap();
        git(
            &weave.dir.join("b"),
            &["config", "--global", "core.hooksPath", hooks],
        );
        let ended = written(&weave, &with_submodules(&weave, &held));
        let fresh = weave.dir.join("fresh");
        let sub = fresh.join("in/sub");
        assert_eq!(std::fs::read_to_string(sub.join("s")).unwrap(), "sub");
        assert_eq!(git(&fresh, &["status", "--porcelain"]), "");
        let [left] = &ended.left[..] else {
            panic!("{:?}", ended.left);
        };
        assert!(left
            .why
            .starts_with("the submodule is filled, and its post-checkout hook failed"));
        let line = left.why.split("To run it again: ").nth(1).unwrap();
        let mut typed = crate::test_env::command("sh");
        assert_eq!(typed.args(["-c", line]).status().unwrap().code(), Some(7));
        let head = git(&sub, &["rev-parse", "HEAD"]);
        let call = format!("{} {head} 1\n", "0".repeat(head.len()));
        assert_eq!(std::fs::read_to_string(said).unwrap(), call.repeat(2));
    }

    #[test]
    fn submodules_are_filled_before_a_command_goes_on_and_keep_no_entry_once_it_is_through() {
        let (_dir, weave) = made();
        let [held, _] = with_a_submodule(&weave);
        let on = On::New(branch(&weave, "b", "fresh"), held);
        let new = NewCheckout {
            submodules: true,
            ..new(at(&weave, "fresh"), on)
        };
        let plan = weave.plan(|draft| {
            draft.goes_on("type it");
            draft.makes_checkout(new.clone());
        });
        let writer = weave.writer();
        let went = writer.write(&plan, &weave.typed("write"));
        let file = weave.dir.join("fresh/in/sub/s");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "sub");
        writer.through(went.goes_on.unwrap()).unwrap();
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_run_killed_before_it_filled_submodules_has_the_next_one_fill_them() {
        let (_dir, weave) = made();
        let [held, _] = with_a_submodule(&weave);
        let plan = with_submodules(&weave, &held);
        let dies = Before(|what: &str| {
            if what == "fill its submodules" {
                std::panic::resume_unwind(Box::new("killed"));
            }
        });
        let writer = weave.watched(&dies);
        let write = std::panic::AssertUnwindSafe(|| writer.write(&plan, &weave.typed("write")));
        assert!(std::panic::catch_unwind(write).is_err(), "it got through");
        let file = weave.dir.join("fresh/in/sub/s");
        assert!(!file.exists());
        weave.next(&weave.writer()).this.unwrap();
        assert_eq!(std::fs::read_to_string(file).unwrap(), "sub");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    /// One declared `reference` may share its files by hard links where the disk
    /// copies none. A copy is told by its time, which git doesn't set.
    #[cfg(unix)]
    #[test]
    fn a_reference_members_files_are_those_of_another_checkout_of_it() {
        use std::os::unix::fs::MetadataExt;
        let (_dir, weave) = made();
        let on = || On::None(weave.store("b"), weave.commit("b", "one"));
        let project = weave.dir.join("projects/p");
        std::fs::create_dir_all(&project).unwrap();
        let listed = "[repositories.\"github/o/first\"]\ntype = \"git\"\n\
                      url = \"https://example.com/first\"\nbranch = \"main\"\n\
                      role = \"reference\"\n";
        std::fs::write(project.join("rwv.toml"), listed).unwrap();
        let made = ["github/o/first", "second"].map(|name| {
            let new = NewCheckout {
                bit: WriteBit::ReadOnly,
                ..new(at(&weave, name), on())
            };
            written(&weave, &makes(&weave, &new));
            weave.dir.join(name).join("f").metadata().unwrap()
        });
        let [first, second] = made;
        let is_one_file = first.ino() == second.ino();
        let is_a_copy = first.modified().unwrap() == second.modified().unwrap();
        assert!(is_one_file || is_a_copy);
    }

    /// At every effect of a run that makes and takes some.
    #[test]
    fn whoever_reads_the_store_meanwhile_sees_no_checkout_of_the_writers() {
        let (_dir, weave) = made();
        let plan = weave.plan_of_all(&[Kind::Linked]);
        let (seen, reasons) = (RefCell::new(0), RefCell::new(String::new()));
        let looks = Before(|_: &str| {
            let listed = records(&weave, "b");
            if listed.contains("/.rwv-") {
                *seen.borrow_mut() += 1;
                let why = listed.lines().find_map(|line| line.strip_prefix("locked "));
                reasons.replace(why.unwrap_or_default().to_owned());
            }
            let vcs = crate::git::git_vcs();
            let views = crate::views::Views::new();
            let view = views.store(&*vcs, &weave.dir.join("b")).unwrap();
            let is_ours = |at: &Path| {
                let mut names = at.iter().map(|name| name.to_string_lossy());
                names.any(|name| name.starts_with(".rwv-"))
            };
            let mut all = view.missing_checkouts();
            all.extend(view.checkout_dirs());
            let holds = vcs.untouched().store_holds(&weave.store("b")).unwrap();
            all.extend(holds.checkouts.into_iter().map(|one| one.dir));
            assert!(!all.iter().any(|at| is_ours(at)), "{all:?}");
        });
        let went = weave.watched(&looks).write(&plan, &weave.typed("write"));
        went.this.unwrap();
        assert!(*seen.borrow() > 5);
        assert!(reasons.borrow().contains("removes this lock itself"));
    }

    /// Whoever makes a folder where one is to come keeps it, with what is in it,
    /// and all others go again.
    #[test]
    fn a_folder_above_it_goes_only_where_this_run_made_it_and_nobody_uses_it() {
        let moments = [
            "have the store keep a new checkout",
            "lay the folders it comes in aside",
            "put the folders it comes in in their place",
            "bring the checkout to its place",
        ];
        for (moment, theirs) in moments.into_iter().flat_map(|of| [(of, false), (of, true)]) {
            for stops in [false, true] {
                let (_dir, weave) = made();
                let root = weave.dir.with_file_name("beside");
                let on = On::None(weave.store("b"), weave.commit("b", "one"));
                let plan = makes(&weave, &new(at(&weave, "../beside/deep/in"), on));
                let (is_theirs, came) = (Cell::new(false), Cell::new(false));
                let watch = Before(|what: &str| {
                    if what == moment && !came.replace(true) {
                        is_theirs.set(std::fs::create_dir(&root).is_ok());
                        if theirs {
                            std::fs::write(root.join("theirs"), "theirs").unwrap();
                        }
                    }
                });
                let stopped = || stops && came.get();
                let writer = crate::writer::Writer {
                    stopped: &stopped,
                    ..weave.watched(&watch)
                };
                let went = writer.write(&plan, &weave.typed("write")).this;
                let at = format!("before {moment}, stops: {stops}, a file: {theirs}");
                // It had looked already whether something stands there.
                let is_late = moment == "put the folders it comes in in their place";
                assert_eq!(went.is_err(), stops || is_late, "{at}: {went:?}");
                if went.is_ok() {
                    assert!(root.join("deep/in/f").is_file(), "{at}");
                    assert_eq!(undone(&weave), Vec::<String>::new(), "{at}");
                }
                assert_eq!(root.exists(), is_theirs.get() || theirs, "{at}");
                assert!(!root.join("deep").exists(), "{at}");
                let text = std::fs::read_to_string(root.join("theirs")).ok();
                assert_eq!(text.as_deref(), theirs.then_some("theirs"), "{at}");
                assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
            }
        }
    }

    #[test]
    fn a_file_at_a_root_that_isnt_there_comes_with_the_first_checkout_below_it() {
        let (_dir, weave) = made();
        let on = On::None(weave.store("b"), weave.commit("b", "one"));
        let marker = crate::state_file::StateFile::WorkweaveMarker.in_dir(&weave.dir.join("fresh"));
        let marker = crate::plan::FileAt::Own(marker.only_rwv_writes().unwrap());
        let text = Content::Text(Bytes(b"{}".to_vec()));
        let plan = weave.plan(|draft| {
            draft.makes_checkout(new(at(&weave, "fresh/in"), on.clone()));
            draft.writes(marker.clone(), Some(text.clone()));
        });
        written(&weave, &plan);
        assert!(weave.dir.join("fresh/in/f").is_file());
    }

    #[test]
    fn a_run_says_of_each_checkout_it_made_how_its_files_came_and_no_other_run_does() {
        let (_dir, weave) = made();
        let clone = weave.dir.join("b");
        std::fs::write(clone.join("runs"), "runs").unwrap();
        git(&clone, &["add", "runs"]);
        let link = format!(
            "120000,{},leads",
            git(&clone, &["hash-object", "-w", "runs"])
        );
        git(&clone, &["update-index", "--add", "--cacheinfo", &link]);
        git(&clone, &["update-index", "--chmod=+x", "runs"]);
        git(&clone, &["commit", "-q", "-m", "more"]);
        let head = CommitId::parse(&git(&clone, &["rev-parse", "HEAD"])).unwrap();
        let made = [WriteBit::Writable, WriteBit::ReadOnly].map(|bit| NewCheckout {
            bit,
            ..new(
                at(&weave, &format!("new-{bit:?}")),
                On::None(weave.store("b"), head.clone()),
            )
        });
        let plan = weave.plan(|draft| {
            for new in &made {
                draft.makes_checkout(new.clone());
            }
        });
        let ended = written(&weave, &plan);
        let all: Vec<_> = ended.placed.keys().cloned().collect();
        assert_eq!(
            all,
            BTreeSet::from(made.map(|new| new.at))
                .into_iter()
                .collect::<Vec<_>>()
        );
        for (at, came) in &ended.placed {
            let files = git(&at.0, &["ls-files"]);
            let is_shared = |name: &&str| {
                let bit = crate::vcs::Bit::of(&at.0.join(name)).unwrap();
                bit.is_some_and(|bit| bit.shared)
            };
            assert_eq!(came.hardlinked, files.lines().filter(is_shared).count());
            let came_all = came.reflinked + came.hardlinked + came.written;
            assert_eq!(came_all, files.lines().count(), "{at}: {came}");
            assert!(came.written > 0, "a link is never shared: {came}");
        }
        let back = written(&weave, &undo(&weave));
        assert_eq!(back.placed, BTreeMap::new());
    }
}
