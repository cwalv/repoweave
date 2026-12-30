//! What has to be on the disk, and when, so that a power cut is no more than a
//! kill: all that an entry needs before it stands, all that it moved before it
//! ends, and in between each text before it gets its name.

use super::aside::Aside;
use super::checkouts::pieces_of;
use super::clones;
use super::entry::Entry;
use super::{aside_of_file, checkout_of, disk, refused, Outcome, Piece, Run};
use crate::plan::clones::OfClone;
use crate::vcs::OnCommit;
use crate::whose::change::{CheckoutAt, RefAt, StoreAt};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(super) fn locks_in(entry: &Entry) -> BTreeSet<PathBuf> {
    let files = entry.git.iter().flat_map(|held| &held.files);
    files.map(|file| file.path.clone()).collect()
}

/// `at` and the folders above it that lie in `root`, with that.
fn up_to<'p>(at: &'p Path, root: &'p Path) -> impl Iterator<Item = PathBuf> + 'p {
    let up = at
        .ancestors()
        .take_while(move |at| at.strip_prefix(root).is_ok());
    up.map(Path::to_path_buf)
}

/// `at` and the folder it's in.
fn with_folder(at: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    at.ancestors().take(2).map(Path::to_path_buf)
}

fn head_of(store: &StoreAt, checkout: &CheckoutAt) -> RefAt {
    RefAt::Head {
        store: store.clone(),
        checkout: checkout.clone(),
    }
}

impl Run<'_, '_> {
    pub(super) fn flush<'p>(&self, all: impl IntoIterator<Item = &'p Path>) -> Result<(), String> {
        let all = all.into_iter().map(Path::to_path_buf).collect();
        self.effects
            .make("have it on the disk", |by| disk::flush(by, &all))
            .map_err(|e| format!("what is written can't be brought to the disk: {e:#}"))
    }

    pub(super) fn flush_asides(&self, asides: &BTreeSet<Aside>) -> Result<(), String> {
        let all = asides.iter().flat_map(Self::lies_in);
        let all: Vec<PathBuf> = all.collect();
        self.flush(all.iter().map(PathBuf::as_path))
    }

    fn lies_in(aside: &Aside) -> Vec<PathBuf> {
        let mut all = disk::all_below(&aside.dir, true);
        all.extend(aside.dir.ancestors().skip(1).take(2).map(Path::to_path_buf));
        all
    }

    /// All that `entry`, which is about to stand, needs to go on or back. A clone or a
    /// checkout that moves as it stands isn't looked into: it's no less whole then
    /// than any that somebody moves.
    pub(super) fn needed(&self, entry: &Entry) -> Result<BTreeSet<PathBuf>, String> {
        let mut all = locks_in(entry);
        all.extend(with_folder(&self.entries.dir()));
        all.extend(self.asides.borrow().keys().flat_map(Self::lies_in));
        for piece in entry.pieces() {
            match &piece {
                Piece::File(it) if it.sides.from.is_some() => {
                    all.insert(it.sides.at.path());
                }
                Piece::Path(it) => {
                    all.insert(it.at.checkout.0.join(it.at.name()));
                }
                Piece::Part(it) => {
                    all.insert(it.sides.at.file());
                }
                Piece::Clone(it) => {
                    let waits = it.waits.iter();
                    all.extend(waits.flat_map(|at| disk::all_below(at, true)));
                }
                Piece::Linked(it) if !it.is_taken_away() => {
                    if let Some(which) = &it.which {
                        let store = self.store_now(it, entry.id());
                        let record = self.record(&store, which);
                        all.extend(disk::all_below(&record, true));
                        all.extend(up_to(&record, &store.0));
                    }
                }
                _ => {}
            }
        }
        for (it, on_disk) in entry
            .changes
            .iter()
            .filter_map(checkout_of)
            .zip(&entry.on_disk)
        {
            all.extend(pieces_of(it, on_disk).1.files());
        }
        for store in &entry.head.needs.stores {
            let store = StoreAt(store.clone());
            all.extend(self.writer.refs.kept_in(&store, &[]));
            all.extend(self.new_objects(&store, entry)?);
        }
        Ok(all)
    }

    /// The objects this run made in `store`, each of which git wrote to a file of its
    /// own and doesn't flush. What lay there before is whoever's that made it. Linux
    /// flushes a file system whole.
    fn new_objects(&self, store: &StoreAt, entry: &Entry) -> Result<Vec<PathBuf>, String> {
        let made_in = self.made_in.borrow();
        let made = made_in.get(store).filter(|_| !cfg!(target_os = "linux"));
        let Some(made) = made else {
            return Ok(Vec::new());
        };
        let pieces = entry.pieces();
        let from = pieces.iter().filter_map(|piece| match piece {
            Piece::Ref(it, _) if it.at.store() == store => it.from.clone(),
            Piece::Head(it, _) if it.at.store() == store => Some(it.from.commit.clone()),
            _ => None,
        });
        let new = self
            .writer
            .refs
            .new_object_files(store, made, &from.collect());
        new.map_err(|e| format!("{e:#}"))
    }

    /// Every place that `entry` changed, whichever run did. One that can't be read any
    /// more is passed by.
    pub(super) fn moved(&self, entry: &Entry) -> BTreeSet<PathBuf> {
        let id = entry.id();
        let mut all = BTreeSet::new();
        let mut refs: Vec<RefAt> = Vec::new();
        for piece in entry.pieces() {
            if let Some(aside) = aside_of(&piece, id) {
                all.extend(disk::all_below(&aside.dir, false));
                all.extend(with_folder(&aside.dir));
            }
            match &piece {
                Piece::Ref(it, checkout) => {
                    refs.push(it.at.clone());
                    refs.extend(checkout.iter().map(|at| head_of(it.at.store(), at)));
                }
                Piece::Head(it, _) => refs.push(it.at.clone()),
                Piece::File(it) => {
                    let aside = aside_of_file(it, id);
                    let root = aside.dir.parent().unwrap_or(Path::new(""));
                    all.extend(up_to(&it.sides.at.path(), root));
                }
                Piece::Path(it) => {
                    let root = &it.at.checkout.0;
                    all.extend(up_to(&root.join(it.at.name()), root));
                }
                Piece::Index(it) => {
                    all.extend(it.files());
                    let aside = Aside::within(&it.checkout().0, id);
                    all.extend(disk::all_below(&aside.dir, false));
                }
                Piece::Part(it) => all.extend(with_folder(&it.sides.at.file())),
                Piece::Bits(it) => {
                    let at = &it.of.sides.at;
                    let turned = self.turned.borrow_mut().remove(at);
                    let bits = turned.or_else(|| self.writer.files.bits(at).ok());
                    for path in bits.iter().flat_map(|bits| bits.files.keys()) {
                        if let Ok(name) = path.on_disk() {
                            all.extend(up_to(&at.0.join(name), &at.0));
                        }
                    }
                }
                Piece::Linked(it) => {
                    let aside = Self::aside_of_linked(it, id);
                    let root = aside.dir.parent().unwrap_or(Path::new(""));
                    let at = &it.sides.at;
                    all.extend(up_to(&crate::git::store_path_in(&at.0), root));
                    if let Some(which) = &it.which {
                        let record = self.record(&self.store_now(it, id), which);
                        all.extend(disk::all_below(&record, true));
                        all.extend(with_folder(&record));
                    }
                    refs.extend(it.branch().map(RefAt::Branch));
                }
                Piece::Clone(it) => all.extend(self.moved_with_clone(it)),
            }
        }
        for store in &entry.head.needs.stores {
            let store = StoreAt(store.clone());
            let of_it = refs.iter().filter(|at| *at.store() == store);
            let of_it: Vec<RefAt> = of_it.cloned().collect();
            all.extend(self.writer.refs.kept_in(&store, &of_it));
        }
        all
    }

    /// Git takes a checkout whose HEAD is empty for none, and a store with it. It writes
    /// that file without a flush, and no person leaves it empty.
    pub(super) fn fill_heads(&self, entry: &Entry) -> Outcome<()> {
        let refs = self.writer.refs;
        for piece in entry.pieces() {
            let (at, stood) = match &piece {
                Piece::Head(it, at) => (at, it.from.clone()),
                Piece::Linked(it) if !it.is_taken_away() => {
                    let commit = it.on().commit.clone();
                    let laid_on = OnCommit {
                        branch: None,
                        commit,
                    };
                    (&it.sides.at, laid_on)
                }
                _ => continue,
            };
            let is_ours = !entry.head.is_elsewhere(&at.0, &self.entries.root);
            if is_ours && refs.has_empty_head(at) {
                let filled = self.effects.make("fill a HEAD that was emptied", |by| {
                    refs.fill_head(by, at, &stood)
                });
                filled.map_err(|e| refused(format!("{at}: {e:#}")))?;
                eprintln!("{at}: what it stood at was lost, as a power cut can do; it's back");
            }
        }
        Ok(())
    }

    /// The ref that holds what entries need is rwv's alone, and no store is closed for
    /// it.
    pub(super) fn mend_logs(&self) -> Outcome<()> {
        let refs = self.writer.refs;
        for claim in &self.held.borrow().0 {
            let store = StoreAt(claim.path().parent().unwrap_or(Path::new("")).to_path_buf());
            if !refs.has_empty_log(&store) {
                continue;
            }
            let mended = self.effects.make("mend what holds the commits", |by| {
                refs.mend_log(by, &store)
            });
            let how = match mended.map_err(|e| refused(format!("{store}: {e:#}")))? {
                true => "it was set from its log",
                false => "it is begun anew, and no run before can be taken back",
            };
            eprintln!("{store}: rwv's own ref there was empty, as a power cut can leave it; {how}");
        }
        Ok(())
    }

    fn moved_with_clone(&self, it: &OfClone) -> BTreeSet<PathBuf> {
        let mut all = BTreeSet::new();
        let untouched = self.writer.untouched;
        for place in it.places() {
            all.extend(with_folder(place));
            let store = it.store.clone();
            let store = store.unwrap_or_else(|| StoreAt(crate::git::store_path_in(place)));
            for one in &it.linked {
                let lock = untouched.lock_of(&store, &one.id);
                let record = lock.parent().unwrap_or(Path::new(""));
                all.extend(disk::all_below(record, true));
                let checkout = untouched.recorded_at(&store, &one.id);
                let link = checkout.ok().flatten();
                let link = link.map(|at| crate::git::store_path_in(&at));
                all.extend(link.iter().flat_map(|link| with_folder(link)));
            }
        }
        all
    }
}

fn aside_of(piece: &Piece, id: &str) -> Option<Aside> {
    match piece {
        Piece::Ref(..) | Piece::Head(..) => None,
        Piece::File(it) => Some(aside_of_file(it, id)),
        Piece::Path(it) => Some(Aside::within(&it.at.checkout.0, id)),
        Piece::Index(it) => Some(it.aside(id)),
        Piece::Part(it) => Some(Aside::beside(&it.sides.at.file(), id)),
        Piece::Clone(it) => clones::aside_of(it, id).or_else(|| clones::aside_of_folders(it, id)),
        Piece::Linked(it) => Some(Run::aside_of_linked(it, id)),
        Piece::Bits(it) => Some(it.aside(id)),
    }
}

#[cfg(test)]
#[cfg(unix)]
pub(super) mod tests {
    use crate::durable_file::{SEES_FLUSHES, SYNCS};
    use crate::plan::linked::{NewCheckout, On};
    use crate::plan::{Change, OfCheckout, Otherwise, Plan, Planned};
    use crate::vcs::{CommitId, WriteBit};
    use crate::whose::change::CheckoutAt;
    use crate::writer::effects::Watch;
    use crate::writer::entry::DIR;
    use crate::writer::heads::tests::{Stage, Way as Turn};
    use crate::writer::lays::LAYS;
    use crate::writer::making::tests::Project;
    use crate::writer::on_disk::sample::{git, made, text, Kind, Side, Weave};
    use crate::writer::{Way, CLAIM};
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, BTreeSet};
    use std::ffi::OsString;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Holds {
        Text(Vec<u8>),
        Names(BTreeMap<OsString, u64>),
    }

    /// A file or a folder at one moment.
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct Is {
        inode: u64,
        mode: u32,
        holds: Holds,
    }

    impl Is {
        fn is_folder(&self) -> bool {
            matches!(self.holds, Holds::Names(_))
        }
    }

    type Tree = BTreeMap<PathBuf, Is>;

    /// A link has no text of its own: it's a name in its folder.
    fn walk(at: &Path, all: &mut Tree) {
        let Ok(meta) = at.symlink_metadata() else {
            return;
        };
        let holds = if meta.is_dir() {
            let names = std::fs::read_dir(at).into_iter().flatten().flatten();
            let names = names.filter_map(|one| {
                let inode = one.path().symlink_metadata().ok()?.ino();
                Some((one.file_name(), inode))
            });
            let names: BTreeMap<_, _> = names.collect();
            names.keys().for_each(|name| walk(&at.join(name), all));
            Holds::Names(names)
        } else {
            Holds::Text(match meta.is_file() {
                true => std::fs::read(at).unwrap_or_default(),
                false => Vec::new(),
            })
        };
        let is = Is {
            inode: meta.ino(),
            mode: meta.mode(),
            holds,
        };
        all.insert(at.to_path_buf(), is);
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Stands {
        NotYet,
        Entry,
        Ended,
    }

    /// Where a kill ends a run whose entry stands.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in crate::writer) enum Cut {
        /// The effect of that name for the so many-th time.
        After(&'static str, usize),
        AfterEffect(usize),
        /// With all of it moved, and none of that on the disk.
        BeforeItsEnd,
    }

    /// Every flush and every change of the weave, in one order. What stood at first
    /// counts as on the disk, but for what git may have written a moment ago.
    struct InOrder {
        root: PathBuf,
        /// What stood before the run, by its inode.
        first: BTreeMap<u64, Is>,
        last: RefCell<Tree>,
        safe: RefCell<BTreeMap<u64, Is>>,
        what: RefCell<String>,
        stands: Cell<Stands>,
        cut: Cell<Option<Cut>>,
        faults: RefCell<BTreeSet<String>>,
    }

    fn name(at: &Path) -> std::borrow::Cow<'_, str> {
        at.file_name().unwrap_or_default().to_string_lossy()
    }

    /// What counts only while its process lives, and what has its text before it has
    /// a name that anybody reads.
    fn is_passing(at: &Path) -> bool {
        let name = name(at);
        name.ends_with(CLAIM) || name.ends_with(".running") || name.contains(".tmp.")
    }

    fn has(at: &Path, part: &str) -> bool {
        at.components().any(|name| name.as_os_str() == part)
    }

    fn is_aside(at: &Path) -> bool {
        at.ancestors().any(|at| name(at).starts_with(".rwv-1"))
    }

    /// It says to the tools of a person that nothing there is theirs, and no more.
    fn is_ignores(at: &Path) -> bool {
        is_aside(at) && name(at) == ".gitignore"
    }

    /// Linux has all of a file system on the disk at once, and nobody asks which
    /// objects are new.
    fn goes_unnamed(at: &Path) -> bool {
        cfg!(target_os = "linux") && has(at, "objects")
    }

    /// Whether `at` is the writer's or git's own to have before an entry stands.
    fn may_come_first(at: &Path) -> bool {
        is_aside(at)
            || at.extension().is_some_and(|end| end == "lock")
            || name(at) == "packed-refs.new"
            || [DIR, "objects", "entries", "worktrees", "reftable"]
                .iter()
                .any(|part| has(at, part))
    }

    /// What may have a text in between that a power cut can take: what git writes by
    /// itself, what waits aside and nothing goes by yet, and the locks and objects of
    /// the end.
    fn may_be_cut(at: &Path) -> bool {
        let is_gits = has(at, "logs") || has(at, "objects") || name(at) == "HEAD";
        let of_refs = ["HEAD.lock", "packed-refs.lock", "packed-refs.new"];
        let is_lock = of_refs.contains(&&*name(at))
            || has(at, "refs") && at.extension().is_some_and(|end| end == "lock");
        let waits = is_aside(at) && !has(at, "old") || at.ends_with("old/index");
        is_gits || waits || is_lock
    }

    impl InOrder {
        fn new(weave: &Weave, plan: &Plan) -> Rc<Self> {
            let mut last = Tree::new();
            walk(&weave.dir, &mut last);
            let mut safe: BTreeMap<u64, Is> =
                last.values().map(|is| (is.inode, is.clone())).collect();
            let first = safe.clone();
            for at in Self::goes(plan) {
                if let Ok(meta) = at.symlink_metadata() {
                    safe.remove(&meta.ino());
                }
            }
            Rc::new(Self {
                root: weave.dir.clone(),
                first,
                last: RefCell::new(last),
                safe: RefCell::new(safe),
                what: RefCell::default(),
                stands: Cell::new(Stands::NotYet),
                cut: Cell::default(),
                faults: RefCell::default(),
            })
        }

        /// The files that a plan has give way to others or to nothing.
        fn goes(plan: &Plan) -> Vec<PathBuf> {
            let of_checkout = |it: &OfCheckout| {
                let paths = it.paths.keys();
                let paths = paths.map(|path| it.at.0.join(path.on_disk().unwrap()));
                paths.collect::<Vec<_>>()
            };
            let goes = plan.changes().iter().flat_map(|change| match change {
                Change::File(it) => vec![it.sides.at.path()],
                Change::Checkout(it) => of_checkout(it),
                _ => Vec::new(),
            });
            goes.collect()
        }

        fn is_safe(&self, is: &Is) -> bool {
            self.safe.borrow().get(&is.inode) == Some(is)
        }

        fn is_safe_text(&self, is: &Is) -> bool {
            matches!(&is.holds, Holds::Text(text) if text.is_empty())
                || self
                    .safe
                    .borrow()
                    .get(&is.inode)
                    .is_some_and(|safe| safe.holds == is.holds)
        }

        fn differs_by_what_passes(&self, is: &Is) -> bool {
            let safe = self.safe.borrow();
            let (Holds::Names(now), Some(Holds::Names(safe))) =
                (&is.holds, safe.get(&is.inode).map(|safe| &safe.holds))
            else {
                return false;
            };
            let all = now.iter().chain(safe);
            let mut differ = all.filter(|(name, inode)| {
                [now, safe]
                    .iter()
                    .any(|names| names.get(*name) != Some(inode))
            });
            // A note that a power cut brings back leads to nothing, and goes again.
            let is_note = |name: &Path| name.extension().is_some_and(|of| of == LAYS);
            differ.all(|(name, _)| is_passing(Path::new(name)) || is_note(Path::new(name)))
        }

        /// The copy of an index is on the disk with its name once the new one comes.
        fn is_kept(&self) {
            for (at, is) in self.last.borrow().iter() {
                let is_copy = at.ends_with("old/index");
                let is_its_folder = at.ends_with("old") && at.join("index").exists();
                if (is_copy || is_its_folder) && !self.is_safe(is) {
                    self.fault(format!(
                        "an index goes, and {} isn't on the disk",
                        at.display()
                    ));
                }
            }
        }

        fn dies(&self) -> ! {
            self.cut.take();
            std::panic::resume_unwind(Box::new("cut"))
        }

        /// Leave each file as it was when it was last on the disk, and one that never
        /// was with no text. One that stood before the run and wasn't changed is as
        /// safe as the person left it.
        fn cut_power(&self) {
            self.look();
            for (at, is) in self.last.borrow().iter() {
                let stood = self.first.get(&is.inode);
                let is_as_it_stood = stood.is_some_and(|stood| stood.holds == is.holds);
                if is.is_folder() || is_as_it_stood || self.is_safe_text(is) {
                    continue;
                }
                let safe = self.safe.borrow();
                let text = match safe.get(&is.inode).map(|safe| &safe.holds) {
                    Some(Holds::Text(text)) => text.clone(),
                    _ => Vec::new(),
                };
                rewrite(at, &text);
            }
        }

        fn fault(&self, why: String) {
            self.faults.borrow_mut().insert(why);
        }

        fn has_an_entry(now: &Tree) -> bool {
            let is_entry = |at: &PathBuf| {
                let is_among = at.parent().is_some_and(|folder| folder.ends_with(DIR));
                is_among && at.extension().is_some_and(|end| end == "json")
            };
            now.keys().any(is_entry)
        }

        fn look(&self) {
            let mut now = Tree::new();
            walk(&self.root, &mut now);
            let last = self.last.replace(now.clone());
            let what = self.what.borrow().clone();
            let named = |at: &Path| at.strip_prefix(&self.root).unwrap().display().to_string();
            let changed: Vec<_> = now
                .iter()
                .filter(|(at, is)| last.get(*at) != Some(is) && !is_passing(at))
                .collect();
            match (self.stands.get(), Self::has_an_entry(&now)) {
                (Stands::NotYet, true) => {
                    self.stands.set(Stands::Entry);
                    for (at, is) in &now {
                        let is_asked = !is_passing(at) && !goes_unnamed(at) && !is.is_folder();
                        if is_asked && !self.is_safe_text(is) {
                            self.fault(format!(
                                "before the entry: {} isn't on the disk",
                                named(at)
                            ));
                        }
                    }
                }
                (Stands::NotYet, false) => {
                    for (at, _) in changed.iter().filter(|(_, is)| !is.is_folder()) {
                        if !may_come_first(at) {
                            self.fault(format!(
                                "{what}: {} changed before the entry stood",
                                named(at)
                            ));
                        }
                    }
                }
                (Stands::Entry, _) => {
                    for (at, is) in changed {
                        if !is.is_folder() && !may_be_cut(at) && !self.is_safe_text(is) {
                            self.fault(format!(
                                "{what}: {} has a text that isn't on the disk",
                                named(at)
                            ));
                        }
                    }
                }
                (Stands::Ended, _) => {}
            }
        }

        /// The entry is about to close.
        fn ends(&self) {
            self.stands.set(Stands::Ended);
            for (at, is) in self.last.borrow().iter() {
                let folder_of_locks = is.is_folder() && self.differs_by_what_passes(is);
                let is_asked = !is_passing(at) && !is_ignores(at) && !goes_unnamed(at);
                if is_asked && !folder_of_locks && !self.is_safe(is) {
                    let at = at.strip_prefix(&self.root).unwrap().display();
                    self.fault(format!("the entry closes, and {at} isn't on the disk"));
                }
            }
        }

        /// What `deed` does wrong, under the eyes of this one.
        fn during(self: &Rc<Self>, deed: impl FnOnce(&dyn Watch)) -> Vec<String> {
            let sees = self.clone();
            let sees = move |inodes: &[u64]| {
                sees.look();
                let last = sees.last.borrow();
                let mut safe = sees.safe.borrow_mut();
                for is in last.values().filter(|is| inodes.contains(&is.inode)) {
                    safe.insert(is.inode, is.clone());
                }
            };
            SEES_FLUSHES.with(|all| all.replace(Some(Rc::new(sees))));
            deed(self.as_ref());
            SEES_FLUSHES.with(|all| all.replace(None));
            self.faults.take().into_iter().collect()
        }
    }

    impl Watch for InOrder {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            self.look();
            let is_its_end = what == "make what holds the commits";
            if self.cut.get() == Some(Cut::BeforeItsEnd)
                && is_its_end
                && self.stands.get() == Stands::Entry
            {
                self.dies();
            }
            let closes = ["hold them", "remove the entry"].contains(&what);
            if closes && self.stands.get() == Stands::Entry {
                self.ends();
            }
            if what == "put git's file in its place" {
                self.is_kept();
            }
            self.what.replace(what.to_owned());
        }

        fn after(&self, n: usize) {
            self.look();
            match self.cut.get() {
                Some(Cut::After(what, nth)) if *self.what.borrow() == what => match nth {
                    1 => self.dies(),
                    _ => self.cut.set(Some(Cut::After(what, nth - 1))),
                },
                Some(Cut::AfterEffect(at)) if at == n => self.dies(),
                _ => {}
            }
        }
    }

    fn written(weave: &Weave, plan: &Plan, verb: &str) -> Vec<String> {
        let sees = InOrder::new(weave, plan);
        sees.during(|watch| {
            let went = weave.watched(watch).write(plan, &weave.typed(verb));
            went.this.unwrap().unwrap();
            assert_ne!(sees.stands.get(), Stands::NotYet, "no entry was seen");
        })
    }

    fn undone(weave: &Weave) -> Vec<String> {
        let kept = weave.writer().finished(&weave.store("a")).unwrap();
        let undo = weave.writer().taking_back(kept[0].as_ref().unwrap());
        written(weave, &undo.unwrap(), "undo")
    }

    /// What a run killed there and the next command, which ends its entry, do wrong.
    fn cut_and_ended(weave: &Weave, plan: &Plan, cut: Cut) -> Vec<String> {
        let sees = InOrder::new(weave, plan);
        sees.cut.set(Some(cut));
        sees.during(|watch| {
            let writer = weave.watched(watch);
            let write = || writer.write(plan, &weave.typed("write"));
            let write = std::panic::catch_unwind(std::panic::AssertUnwindSafe(write));
            assert!(write.is_err(), "it got through");
            while !weave.left_by_git().is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let needs = writer.open().unwrap().entries[0].head.needs.clone();
            assert_eq!(writer.end_open_in(&needs).unwrap().len(), 1);
        })
    }

    fn rewrite(at: &Path, text: &[u8]) {
        use std::os::unix::fs::PermissionsExt;
        let had = at.metadata().unwrap().permissions();
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::write(at, text).unwrap();
        std::fs::set_permissions(at, had).unwrap();
    }

    /// `None` where `plan` got through before the cut. Else the power went, with the
    /// texts at `empties` too, and the next command has brought all to one side. It
    /// answers how many locks a person had to remove for it, which git leaves so too:
    /// only before an entry stands, and each named.
    pub(in crate::writer) fn ends_on_one_side(
        weave: &Weave,
        plan: &Plan,
        cut: Cut,
        empties: &[PathBuf],
    ) -> Option<usize> {
        let sees = InOrder::new(weave, plan);
        sees.cut.set(Some(cut));
        let through = Cell::new(false);
        sees.during(|watch| {
            let writer = weave.watched(watch);
            let write = || writer.write(plan, &weave.typed("write"));
            let write = std::panic::catch_unwind(std::panic::AssertUnwindSafe(write));
            through.set(write.is_ok());
        });
        if through.get() {
            return None;
        }
        while !weave.left_by_git().is_empty() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        sees.cut_power();
        for at in empties {
            assert!(!std::fs::read(at).unwrap().is_empty(), "{cut:?}: {at:?}");
            rewrite(at, b"");
        }
        let mut removed = 0;
        let mut next = weave.next(&weave.writer());
        while let (Stands::NotYet, Err(why)) = (sees.stands.get(), &next.this) {
            let is_named = |lock: &PathBuf| why.to_string().contains(lock.to_str().unwrap());
            let lock = weave.left_by_git().into_iter().find(is_named);
            let lock = lock.unwrap_or_else(|| panic!("{cut:?}: {why}"));
            assert!(
                ["index.lock", "config.lock"].contains(&&*name(&lock)),
                "{lock:?}"
            );
            std::fs::remove_file(lock).unwrap();
            removed += 1;
            next = weave.next(&weave.writer());
        }
        assert!(next.this.is_ok(), "{cut:?}: {next:?}");
        assert_eq!(weave.left_by_git(), Vec::<PathBuf>::new(), "{cut:?}");
        let sides = weave.sides_of(plan.changes());
        let is_one = sides.iter().all(|side| *side == sides[0]);
        assert!(
            is_one && matches!(sides[0], Side::From | Side::To),
            "{cut:?}: {sides:?}"
        );
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{cut:?}");
        Some(removed)
    }

    #[test]
    fn what_was_staged_outlives_a_power_cut_that_empties_the_new_index() {
        let (_dir, weave) = made();
        let member = weave.member().0;
        std::fs::write(member.join("marked"), "marked").unwrap();
        git(&member, &["add", "marked"]);
        let index = weave.store("a").0.join("worktrees/member/index");
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        let cut = Cut::After("put git's file in its place", 1);
        assert_eq!(ends_on_one_side(&weave, &plan, cut, &[index]), Some(0));
        let staged = git(&member, &["diff", "--cached", "--name-only"]);
        assert_eq!(staged, "marked");
    }

    #[test]
    fn a_checkout_whose_head_a_power_cut_empties_is_put_on_its_branch_all_the_same() {
        for is_linked in [false, true] {
            let (_dir, weave) = made();
            let stage = Stage::of(&weave, is_linked);
            stage.set(Turn::ToAnother);
            let plan = weave.plan(|draft| stage.switches(Turn::ToAnother, draft));
            let head = match is_linked {
                true => weave.store("a").0.join("worktrees/member/HEAD"),
                false => weave.store("b").0.join("HEAD"),
            };
            let sees = InOrder::new(&weave, &plan);
            let cut = Cut::After("have a checkout on its branch or commit", 1);
            sees.cut.set(Some(cut));
            sees.during(|watch| {
                let writer = weave.watched(watch);
                let write = || writer.write(&plan, &weave.typed("write"));
                let write = std::panic::catch_unwind(std::panic::AssertUnwindSafe(write));
                assert!(write.is_err(), "it got through");
            });
            sees.cut_power();
            assert_eq!(std::fs::read(&head).unwrap(), b"");
            let entry = weave.writer().open().unwrap().entries.remove(0);
            let ended = weave.writer().end_open_in(&entry.head.needs).unwrap();
            assert_eq!(ended[0].way, Way::On, "{ended:?}");
            assert_eq!(stage.name(), "other");
        }
    }

    /// Before an entry stands nothing leads back to this ref but its own log.
    #[test]
    fn a_store_stays_open_where_a_power_cut_empties_the_ref_that_holds_what_entries_need() {
        for has_its_log in [true, false] {
            let (_dir, weave) = made();
            weave.next(&weave.writer()).this.unwrap();
            let store = weave.store("a").0;
            let [log, ref_itself] =
                ["logs/", ""].map(|of| store.join(format!("{of}refs/rwv/entries/log")));
            let held = std::fs::read(&ref_itself).unwrap();
            rewrite(&ref_itself, b"");
            if !has_its_log {
                std::fs::remove_file(&log).unwrap();
            }
            let went = weave.next(&weave.writer()).this.unwrap().unwrap();
            assert!(went.kept.is_ok(), "{went:?}");
            assert_ne!(std::fs::read(&ref_itself).unwrap(), held);
            let kept = weave.writer().finished(&weave.store("a")).unwrap();
            assert_eq!(kept.len(), if has_its_log { 2 } else { 1 });
            git(&store, &["fsck", "--strict"]);
        }
    }

    /// The others a cut could empty: a branch, the locks, the entry and what holds it.
    #[test]
    fn a_power_cut_at_a_few_effects_leaves_all_on_one_side() {
        for (kind, cut) in [
            (Kind::Ref, Cut::After("hold them", 1)),
            (Kind::Ref, Cut::After("write the entry", 1)),
            (Kind::Ref, Cut::After("move the refs", 1)),
            (Kind::Ref, Cut::After("remove the entry", 1)),
            (Kind::Checkout, Cut::After("write the entry", 1)),
            (Kind::Checkout, Cut::After("have it know the new files", 1)),
            (Kind::Config, Cut::After("lock git's file", 1)),
            (Kind::Config, Cut::After("put git's file in its place", 1)),
            (
                Kind::Linked,
                Cut::After("bring the checkout to its place", 1),
            ),
        ] {
            let (_dir, weave) = made();
            let plan = weave.plan_of_all(&[kind]);
            let removed = ends_on_one_side(&weave, &plan, cut, &[]);
            assert_eq!(removed, Some(0), "{kind:?}: {cut:?}");
        }
    }

    #[test]
    fn a_commit_that_a_run_makes_is_on_the_disk_with_all_in_it_before_its_entry_stands() {
        let (_dir, weave) = made();
        let project = Project::made(&weave);
        let sees = InOrder::new(&weave, &weave.plan(|_| {}));
        let faults = sees.during(|watch| {
            let went = project.write_with(&weave.watched(watch), &weave, &Otherwise::default());
            assert!(matches!(went.this, Ok(Planned::Plan(Some(_)))), "{went:?}");
        });
        let of_objects = faults.iter().filter(|fault| fault.contains("/objects/"));
        assert_eq!(of_objects.collect::<Vec<_>>(), Vec::<&String>::new());
    }

    /// How often the drive is asked, by what a run does and never by how much.
    #[test]
    fn many_files_or_checkouts_ask_for_no_more_flushes_than_one() {
        let asked = |weave: &Weave, plan: &Plan| {
            let before = SYNCS.with(|n| n.get());
            let went = weave.writer().write(plan, &weave.typed("write"));
            went.this.unwrap().unwrap();
            SYNCS.with(|n| n.get()) - before
        };
        let files = |count: usize| {
            let (_dir, weave) = made();
            let plan = weave.plan(|draft| {
                for n in 0..count {
                    draft.writes(weave.file(&format!("new{n}")), text("new"));
                }
            });
            asked(&weave, &plan)
        };
        let checkouts = |count: usize| {
            let (_dir, weave) = made();
            let plan = weave.plan(|draft| {
                for clone in ["b", "keeps", "c"].into_iter().take(count) {
                    draft.makes_checkout(NewCheckout {
                        at: CheckoutAt(weave.dir.join("fresh").join(clone)),
                        on: On::None(weave.store(clone), stands(&weave, clone)),
                        bit: WriteBit::Writable,
                        submodules: false,
                    });
                }
            });
            asked(&weave, &plan)
        };
        let refs = || {
            let (_dir, weave) = made();
            asked(&weave, &weave.plan_of_all(&[Kind::Ref]))
        };
        // All it needs with its text, its name, and all it moved. A checkout has the
        // note of what is laid besides, and so has a file that git doesn't know.
        assert_eq!(refs(), 3);
        assert_eq!([files(1), files(3)], [4, 4]);
        assert_eq!([checkouts(1), checkouts(3)], [4, 4]);
    }

    fn stands(weave: &Weave, clone: &str) -> CommitId {
        let head = git(&weave.dir.join(clone), &["rev-parse", "HEAD"]);
        CommitId::parse(&head).unwrap()
    }

    fn none(mut faults: BTreeMap<String, Vec<String>>) {
        faults.retain(|_, faults| !faults.is_empty());
        assert!(faults.is_empty(), "{faults:#?}");
    }

    #[test]
    fn an_entry_stands_once_all_it_needs_is_on_the_disk_and_ends_once_all_it_moved_is() {
        let mut faults = BTreeMap::new();
        let mut there_and_back = |name: String, plan: &dyn Fn(&Weave) -> Plan| {
            let (_dir, weave) = made();
            let on = written(&weave, &plan(&weave), "write");
            faults.insert(format!("{name}, taken back"), undone(&weave));
            faults.insert(name, on);
        };
        for kind in Kind::ALL {
            there_and_back(format!("{kind:?}"), &|weave| weave.plan_of_all(&[*kind]));
        }
        // Among others, what goes aside beside it has the folder above it flushed.
        there_and_back("A clone by itself".to_owned(), &|weave| {
            let at = |name: &str| CheckoutAt(weave.dir.join(name));
            weave.plan(|draft| draft.moves_clone(at("moves"), at("new/owner/moves")))
        });
        none(faults);
    }

    #[test]
    fn a_kill_leaves_the_order_of_what_is_on_the_disk_to_the_next_command() {
        let mut faults = BTreeMap::new();
        for cut in [Cut::After("write the entry", 1), Cut::BeforeItsEnd] {
            let (_dir, weave) = made();
            let plan = weave.plan_of_all(Kind::ALL);
            faults.insert(format!("{cut:?}"), cut_and_ended(&weave, &plan, cut));
        }
        none(faults);
    }

    #[test]
    fn a_checkout_that_goes_to_another_branch_is_on_the_disk_with_it() {
        let mut faults = BTreeMap::new();
        for way in [Turn::OntoNone, Turn::OntoNew, Turn::ToAnother] {
            for is_linked in [false, true] {
                let (_dir, weave) = made();
                let stage = Stage::of(&weave, is_linked);
                stage.set(way);
                let plan = weave.plan(|draft| stage.switches(way, draft));
                let of = format!("{way:?}, {is_linked}");
                faults.insert(of.clone(), written(&weave, &plan, "write"));
                faults.insert(format!("{of}, taken back"), undone(&weave));
            }
        }
        none(faults);
    }
}
