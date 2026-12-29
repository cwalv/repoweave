//! What has to be on the disk, and when, so that a power cut is no more than a
//! kill: all that an entry needs before it stands, all that it moved before it
//! ends, and in between each text before it gets its name.

use super::aside::Aside;
use super::checkouts::pieces_of;
use super::clones;
use super::entry::Entry;
use super::{aside_of_file, checkout_of, disk, Piece, Run};
use crate::plan::clones::OfClone;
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

    /// The objects of what `entry` leads to in `store` that git wrote each to a file
    /// of its own, which it doesn't flush. Linux flushes a file system whole.
    fn new_objects(&self, store: &StoreAt, entry: &Entry) -> Result<Vec<PathBuf>, String> {
        if cfg!(target_os = "linux") {
            return Ok(Vec::new());
        }
        let pieces = entry.pieces();
        let leads = pieces.iter().filter_map(Piece::leads);
        let leads = leads.filter(|(at, _)| at.store() == store);
        let to: BTreeSet<_> = leads.filter_map(|(_, to)| to.cloned()).collect();
        let from = pieces.iter().filter_map(|piece| match piece {
            Piece::Ref(it, _) if it.at.store() == store => it.from.clone(),
            Piece::Head(it, _) if it.at.store() == store => Some(it.from.commit.clone()),
            _ => None,
        });
        let new = self
            .writer
            .refs
            .new_object_files(store, &to, &from.collect());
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
                    let root = &it.of.sides.at.0;
                    let bits = self.writer.files.bits(&it.of.sides.at);
                    for path in bits.iter().flat_map(|bits| bits.files.keys()) {
                        if let Ok(name) = path.on_disk() {
                            all.extend(up_to(&root.join(name), root));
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

    fn moved_with_clone(&self, it: &OfClone) -> BTreeSet<PathBuf> {
        let mut all = BTreeSet::new();
        let untouched = self.writer.untouched;
        all.extend(it.makes.iter().flat_map(|folder| with_folder(folder)));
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
        Piece::Clone(it) => clones::aside_of(it, id),
        Piece::Linked(it) => Some(Run::aside_of_linked(it, id)),
        Piece::Bits(it) => Some(it.aside(id)),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use crate::durable_file::SEES_FLUSHES;
    use crate::plan::{Change, OfCheckout, Plan};
    use crate::writer::effects::Watch;
    use crate::writer::entry::DIR;
    use crate::writer::heads::tests::{Stage, Way as Turn};
    use crate::writer::on_disk::sample::{made, Kind, Weave};
    use crate::writer::CLAIM;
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
    enum Cut {
        BeforeAnyMove,
        /// With all of it moved, and none of that on the disk.
        BeforeItsEnd,
    }

    /// Every flush and every change of the weave, in one order. What stood at first
    /// counts as on the disk, but for what git may have written a moment ago.
    struct InOrder {
        root: PathBuf,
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
        let is_lock = has(at, "refs") || ["HEAD.lock", "packed-refs.lock"].contains(&&*name(at));
        let waits = is_aside(at) && !has(at, "old") || at.ends_with("old/index");
        is_gits || waits || is_lock && at.extension().is_some_and(|end| end == "lock")
    }

    impl InOrder {
        fn new(weave: &Weave, plan: &Plan) -> Rc<Self> {
            let mut last = Tree::new();
            walk(&weave.dir, &mut last);
            let mut safe: BTreeMap<u64, Is> =
                last.values().map(|is| (is.inode, is.clone())).collect();
            for at in Self::goes(plan) {
                if let Ok(meta) = at.symlink_metadata() {
                    safe.remove(&meta.ino());
                }
            }
            Rc::new(Self {
                root: weave.dir.clone(),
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
            differ.all(|(name, _)| is_passing(Path::new(name)))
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
                        if !is_passing(at) && !is.is_folder() && !self.is_safe_text(is) {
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
                if !is_passing(at) && !is_ignores(at) && !folder_of_locks && !self.is_safe(is) {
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
            assert_ne!(self.stands.get(), Stands::NotYet, "no entry was seen");
            self.faults.take().into_iter().collect()
        }
    }

    impl Watch for InOrder {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            self.look();
            let is_there = match self.cut.get() {
                Some(Cut::BeforeAnyMove) => true,
                Some(Cut::BeforeItsEnd) => what == "make what holds the commits",
                None => false,
            };
            if is_there && self.stands.get() == Stands::Entry {
                self.cut.take();
                std::panic::resume_unwind(Box::new("cut"));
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

        fn after(&self, _: usize) {
            self.look();
        }
    }

    fn written(weave: &Weave, plan: &Plan, verb: &str) -> Vec<String> {
        let sees = InOrder::new(weave, plan);
        sees.during(|watch| {
            let went = weave.watched(watch).write(plan, &weave.typed(verb));
            went.this.unwrap().unwrap();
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

    fn none(mut faults: BTreeMap<String, Vec<String>>) {
        faults.retain(|_, faults| !faults.is_empty());
        assert!(faults.is_empty(), "{faults:#?}");
    }

    #[test]
    fn an_entry_stands_once_all_it_needs_is_on_the_disk_and_ends_once_all_it_moved_is() {
        let mut faults = BTreeMap::new();
        for kind in Kind::ALL {
            let (_dir, weave) = made();
            let on = written(&weave, &weave.plan_of_all(&[*kind]), "write");
            faults.insert(format!("{kind:?}"), on);
            faults.insert(format!("{kind:?}, taken back"), undone(&weave));
        }
        none(faults);
    }

    #[test]
    fn a_kill_leaves_the_order_of_what_is_on_the_disk_to_the_next_command() {
        let mut faults = BTreeMap::new();
        for cut in [Cut::BeforeAnyMove, Cut::BeforeItsEnd] {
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
