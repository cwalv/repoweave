//! A folder beside what a run changes, on the same disk: in `new/` waits what
//! is to stand, and `old/` gets what stood. A name changes by two moves, each to
//! where nothing stands, so nothing is ever written over, and the way back is
//! the same moves. How far a run came is told by what lies there: a text that
//! equals the one a run leads to may be a person's all the same.
//!
//! A file that only rwv writes is replaced by one move over it. No person's text
//! can be under that, and whoever reads such a file holds no claim and takes
//! one that is missing for an answer.
//!
//! What lies in `old/` while no entry names the folder is somebody's. What is to be
//! deleted is moved on to `going/`, whole, so what a kill leaves there is nobody's.

use super::disk;
use super::effects::Effects;
use super::entry::is_id;
use super::Stands;
use crate::plan::snapshot::content_at;
use crate::plan::Content;
use std::path::{Path, PathBuf};

const PREFIX: &str = ".rwv-";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Aside {
    pub(super) dir: PathBuf,
}

impl Aside {
    pub(super) fn beside(at: &Path, id: &str) -> Self {
        Self {
            dir: at.with_file_name(format!("{PREFIX}{id}")),
        }
    }

    /// That of all the files of the checkout or the root at `root`.
    pub(super) fn within(root: &Path, id: &str) -> Self {
        Self::beside(&root.join(PREFIX), id)
    }

    /// The one that `at` is in.
    pub(super) fn around(at: &Path) -> Option<Self> {
        let is_aside = |at: &&Path| {
            let name = at.file_name().and_then(|name| name.to_str());
            name.and_then(|name| name.strip_prefix(PREFIX))
                .is_some_and(is_id)
        };
        let dir = at.ancestors().find(is_aside)?.to_path_buf();
        Some(Self { dir })
    }

    /// The place of what was taken to `text`.
    pub(super) fn stood_at(text: &Path) -> Option<PathBuf> {
        let aside = Self::around(text)?;
        let name = text.strip_prefix(aside.old_texts()).ok()?;
        Some(aside.dir.parent()?.join(name))
    }

    pub(super) fn new_texts(&self) -> PathBuf {
        self.dir.join("new")
    }

    pub(super) fn old_texts(&self) -> PathBuf {
        self.dir.join("old")
    }

    /// Where a file only changes in parts: the text the new one was made from.
    pub(super) fn texts_before(&self) -> PathBuf {
        self.dir.join("was")
    }

    /// The folders that a file comes in and that aren't there, as empty ones.
    pub(super) fn folders(&self) -> PathBuf {
        self.dir.join("folders")
    }

    pub(super) fn going(&self) -> PathBuf {
        self.dir.join("going")
    }

    /// Where what lies aside at `lies` is moved to be deleted.
    pub(super) fn to_go(lies: &Path) -> Option<PathBuf> {
        let aside = Self::around(lies)?;
        let name = [aside.old_texts(), aside.new_texts()];
        let mut name = name
            .iter()
            .filter_map(|folder| lies.strip_prefix(folder).ok());
        Some(aside.going().join(name.next()?))
    }

    /// All that it has. A kill as they go leaves what shows it whole for last.
    pub(super) fn all(&self) -> [PathBuf; 5] {
        [
            self.going(),
            self.new_texts(),
            self.texts_before(),
            self.folders(),
            self.old_texts(),
        ]
    }

    /// Whether every new text was laid: `old/` is made after the last of them.
    pub(super) fn is_whole(&self) -> bool {
        self.old_texts().is_dir()
    }

    /// Every file and every clone that was taken, which is none where the folder
    /// isn't whole.
    pub(super) fn taken(&self) -> std::io::Result<Vec<PathBuf>> {
        Self::below(self.is_whole().then(|| self.old_texts()))
    }

    /// Every text that is still to go to its place.
    pub(super) fn waiting(&self) -> std::io::Result<Vec<PathBuf>> {
        let new = self.new_texts();
        Self::below(new.is_dir().then_some(new))
    }

    fn below(folder: Option<PathBuf>) -> std::io::Result<Vec<PathBuf>> {
        let mut taken = Vec::new();
        let mut folders = Vec::from_iter(folder);
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder)? {
                let entry = entry?;
                let at = entry.path();
                match entry.file_type()?.is_dir() && !disk::is_clone(&at) {
                    true => folders.push(at),
                    false => taken.push(at),
                }
            }
        }
        taken.sort();
        Ok(taken)
    }

    /// Those in `folder`, each with the entry it's of.
    pub(super) fn all_in(folder: &Path) -> Vec<(Self, String)> {
        let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
        let aside = |entry: std::fs::DirEntry| {
            let name = entry.file_name().into_string().ok()?;
            let id = name.strip_prefix(PREFIX).filter(|id| is_id(id))?;
            Some((Self { dir: entry.path() }, id.to_owned()))
        };
        entries.filter_map(aside).collect()
    }
}

/// What a name leads to on one side of a change.
pub(super) trait Side {
    /// An error where what stands at `at` can't be told.
    fn stands_at(&self, at: &Path) -> Result<bool, String>;
}

impl Side for Content {
    fn stands_at(&self, at: &Path) -> Result<bool, String> {
        Ok(content_at(at)?.as_ref() == Some(self))
    }
}

/// Who may write under a name while a run is at it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Writes {
    OnlyRwv,
    APerson,
    /// A person and their VCS, among the files of the checkout at this root.
    InCheckout(PathBuf),
}

/// One name on its way from a side to the other.
pub(super) struct Swap<'s, S> {
    pub(super) at: PathBuf,
    pub(super) from: Option<&'s S>,
    pub(super) to: Option<&'s S>,
    pub(super) new: PathBuf,
    pub(super) old: PathBuf,
    aside: Aside,
    writes: Writes,
}

impl<'s, S: Side> Swap<'s, S> {
    /// `name` is what the folder calls it.
    pub(super) fn of(
        aside: Aside,
        name: &Path,
        writes: Writes,
        at: PathBuf,
        [from, to]: [Option<&'s S>; 2],
    ) -> Self {
        Self {
            writes,
            at,
            from,
            to,
            new: aside.new_texts().join(name),
            old: aside.old_texts().join(name),
            aside,
        }
    }

    /// Both sides, where one is moved over the other.
    pub(super) fn over(&self) -> Option<(&'s S, &'s S)> {
        let own = self.writes == Writes::OnlyRwv;
        own.then(|| self.from.zip(self.to)).flatten()
    }

    /// A second name of what stands in its place is left from a move there.
    fn lies(&self, aside: &Path) -> Result<bool, String> {
        let is_file = disk::is_file(aside).map_err(|e| format!("{e:#}"))?;
        Ok(is_file && self.aside.is_whole() && !disk::is_one_file(aside, &self.at))
    }

    pub(super) fn taken_to(self) -> Option<PathBuf> {
        let is_taken = self.over().is_none() && self.lies(&self.old) == Ok(true);
        is_taken.then_some(self.old)
    }

    pub(super) fn stands(&self) -> Result<Stands, String> {
        if let Some((from, to)) = self.over() {
            return Ok(match (from.stands_at(&self.at)?, to.stands_at(&self.at)?) {
                (true, _) => Stands::From,
                (_, true) => Stands::To { ours: true },
                _ => Stands::Theirs("it was changed".to_owned()),
            });
        }
        let (went, waits) = (self.lies(&self.old)?, self.lies(&self.new)?);
        let exists = match &self.writes {
            Writes::InCheckout(root) => disk::is_file_in(&self.at, root),
            _ => disk::exists(&self.at),
        };
        let empty = !exists.map_err(|e| format!("{e:#}"))?;
        let is = |side: Option<&S>, at: &Path| side.map_or(Ok(false), |side| side.stands_at(at));
        let half = match (went, waits) {
            (true, true) => true,
            (false, true) => self.from.is_none() && !is(self.to, &self.new)?,
            (true, false) => self.to.is_none() && !is(self.from, &self.old)?,
            (false, false) => false,
        };
        if half {
            return Ok(match empty {
                true => Stands::Between,
                false => Stands::Theirs("something came to stand there".to_owned()),
            });
        }
        let at_side = |side: Option<&S>| match side {
            Some(side) => side.stands_at(&self.at),
            None => Ok(empty),
        };
        if went || (self.from.is_none() && !waits && self.aside.is_whole()) {
            return Ok(match at_side(self.to) {
                Ok(true) => Stands::To { ours: true },
                _ => Stands::Beyond,
            });
        }
        Ok(match (at_side(self.from)?, at_side(self.to)?) {
            (true, _) => Stands::From,
            (_, true) => Stands::To { ours: false },
            _ => Stands::Theirs("it was changed".to_owned()),
        })
    }

    /// Whether what is to stand on that side lies aside.
    pub(super) fn waits(&self, on: bool) -> bool {
        let (side, aside) = match on {
            true => (self.to, &self.new),
            false => (self.from, &self.old),
        };
        side.is_some_and(|side| side.stands_at(aside) == Ok(true))
    }

    /// `waits` is what [`waits`](Self::waits) said, or that nobody asked.
    pub(super) fn on(&self, effects: &Effects<'_>, waits: bool) -> Result<(), String> {
        if let Some((from, to)) = self.over() {
            self.is_still(from)?;
            return self.put_over(effects, to, &self.new);
        }
        if let Some(from) = self.from {
            if !self.lies(&self.old)? {
                self.take(effects, &self.old)?;
            }
            self.is_as_taken(effects, from, &self.old)?;
        }
        if let Some(to) = self.to {
            if !waits {
                self.is_as_taken(effects, to, &self.new)?;
            }
            let went = self.from.map(|_| self.old.as_path());
            self.put(effects, &self.new, went)?;
        }
        Ok(())
    }

    /// Where one is moved over the other, `old/` is to have what stood by then.
    pub(super) fn back(&self, effects: &Effects<'_>, waits: bool) -> Result<(), String> {
        if let Some((from, to)) = self.over() {
            self.is_still(to)?;
            return self.put_over(effects, from, &self.old);
        }
        if let Some(to) = self.to {
            if !self.lies(&self.new)? {
                self.take(effects, &self.new)?;
            }
            self.is_as_taken(effects, to, &self.new)?;
        }
        if let Some(from) = self.from {
            if !waits {
                self.is_as_taken(effects, from, &self.old)?;
            }
            self.put(effects, &self.old, None)?;
        }
        Ok(())
    }

    fn is_still(&self, side: &S) -> Result<(), String> {
        match side.stands_at(&self.at)? {
            true => Ok(()),
            false => Err("it was changed in between".to_owned()),
        }
    }

    fn put_over(&self, effects: &Effects<'_>, side: &S, aside: &Path) -> Result<(), String> {
        if !side.stands_at(aside)? {
            return Err(format!("what is to stand isn't at {}", aside.display()));
        }
        effects
            .make("put it over what stood", |by| {
                disk::put_over(by, aside, &self.at)
            })
            .map_err(|e| format!("{e:#}"))
    }

    /// Whether it's still what it was is read once it lies aside, where nobody saves over
    /// it any more. That it's no folder is told before, so that none moves for a moment.
    fn take(&self, effects: &Effects<'_>, aside: &Path) -> Result<(), String> {
        if !disk::is_file(&self.at).map_err(|e| format!("{e:#}"))? {
            return Err("it was changed in between".to_owned());
        }
        let goes_for_good = self.from.is_none() || self.to.is_none();
        effects
            .make("take what stands aside", |by| match &self.writes {
                Writes::InCheckout(root) if goes_for_good => {
                    disk::take_from(by, &self.at, aside, root)
                }
                _ => disk::take(by, &self.at, aside),
            })
            .map_err(|e| format!("{e:#}"))
    }

    /// Whoever wrote between the look and the move finds it in its place again.
    fn is_as_taken(&self, effects: &Effects<'_>, side: &S, aside: &Path) -> Result<(), String> {
        if side.stands_at(aside) == Ok(true) {
            return Ok(());
        }
        let changed = "it was changed in between";
        Err(match self.put(effects, aside, None) {
            Ok(()) => changed.to_owned(),
            Err(why) => format!("{changed} and lies at {}: {why}", aside.display()),
        })
    }

    fn put(&self, effects: &Effects<'_>, aside: &Path, went: Option<&Path>) -> Result<(), String> {
        effects.make("put it in its place", |by| match &self.writes {
            Writes::InCheckout(_) => disk::put_into(by, aside, &self.at),
            _ => disk::put(by, aside, &self.at, went),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::snapshot::Snapshot;
    use crate::plan::{Draft, Planned};
    use crate::vcs::CommitId;
    use crate::writer::effects::SeesEach;
    use crate::writer::on_disk::sample::{git, made, text, Kind, Weave};
    use crate::writer::{Ended, Way, Writer, CLAIM};
    use std::cell::{Cell, RefCell};
    use std::io::{Seek, Write};

    const NO_ENTRYS: &str = "0000000000001-0badcafe";

    struct After<F: Fn(&str)> {
        does: F,
        last: RefCell<String>,
    }

    impl<F: Fn(&str)> SeesEach for After<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            *self.last.borrow_mut() = what.to_owned();
        }

        fn after(&self, _: usize) {
            (self.does)(&self.last.borrow());
        }
    }

    fn after<F: Fn(&str)>(does: F) -> After<F> {
        After {
            does,
            last: RefCell::default(),
        }
    }

    fn write_one(weave: &Weave, writer: &Writer<'_>, to: &str) -> Ended {
        let plan = weave.plan(|draft| draft.writes(weave.file("changes"), text(to)));
        let went = writer.write(&plan, &weave.typed("write")).this;
        went.unwrap().unwrap()
    }

    /// Git loses what such an editor writes.
    #[test]
    fn what_an_editor_writes_into_the_file_it_holds_open_stays_aside_and_is_named() {
        let (_dir, weave) = made();
        let mut editor = std::fs::OpenOptions::new()
            .write(true)
            .open(weave.note("changes"))
            .unwrap();
        let editor = RefCell::new(&mut editor);
        let watch = after(|what: &str| {
            if what == "put it in its place" {
                let mut editor = editor.borrow_mut();
                editor.rewind().unwrap();
                editor.write_all(b"a person's").unwrap();
            }
        });
        let ended = write_one(&weave, &weave.watched(&watch), "new");
        let [theirs] = &ended.still_aside[..] else {
            panic!("{ended:?}");
        };
        assert!(theirs.ends_with("old/changes"), "{theirs:?}");
        assert_eq!(std::fs::read(theirs).unwrap(), b"a person's");
        assert_eq!(std::fs::read(weave.note("changes")).unwrap(), b"new");
        assert!(weave.entry_files().is_empty());

        let next = write_one(&weave, &weave.writer(), "next");
        assert_eq!(next.still_aside, ended.still_aside);
        assert_eq!(std::fs::read(theirs).unwrap(), b"a person's");
    }

    fn laid_for_no_entry(weave: &Weave, names: &[&str]) -> Aside {
        let aside = Aside::beside(&weave.note("changes"), NO_ENTRYS);
        for name in names {
            let at = aside.dir.join(name);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, "old").unwrap();
        }
        aside
    }

    /// With both filled an open entry would call the name in between empty.
    #[test]
    fn what_was_taken_aside_and_no_entry_knows_of_is_named_and_never_removed() {
        let (_dir, weave) = made();
        let aside = laid_for_no_entry(&weave, &["new/changes", "old/changes", "old/in/it"]);
        for to in ["one", "two"] {
            let ended = write_one(&weave, &weave.writer(), to);
            assert_eq!(ended.way, Way::On);
            let old = aside.old_texts();
            assert_eq!(ended.still_aside, [old.join("changes"), old.join("in/it")]);
            for file in &ended.still_aside {
                assert_eq!(std::fs::read(file).unwrap(), b"old");
            }
        }
    }

    #[test]
    fn new_texts_of_a_run_that_never_came_to_its_entry_are_swept_by_the_next_one() {
        let (_dir, weave) = made();
        for names in [&["new/changes"][..], &[".gitignore"], &[CLAIM], &[]] {
            let aside = laid_for_no_entry(&weave, names);
            std::fs::create_dir_all(&aside.dir).unwrap();
            let ended = write_one(&weave, &weave.writer(), &format!("{names:?}"));
            assert_eq!(ended.still_aside, Vec::<PathBuf>::new());
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{names:?}");
        }
    }

    #[test]
    fn what_another_run_lays_right_now_is_not_swept() {
        let (_dir, weave) = made();
        let laying = Cell::new(false);
        let watch = after(|what: &str| {
            if what == "lay a text aside" && !laying.replace(true) {
                write_one(&weave, &weave.writer(), "between");
                assert_eq!(weave.asides().len(), 1);
            }
        });
        let plan = weave.plan(|draft| draft.writes(weave.file("made"), text("made")));
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        went.this.unwrap();
        assert!(laying.get());
        assert_eq!(std::fs::read(weave.note("made")).unwrap(), b"made");
    }

    #[test]
    fn a_command_that_plans_anew_lays_again_only_what_differs() {
        for differs in [false, true] {
            let (_dir, weave) = made();
            let (plans, lays) = (Cell::new(0), Cell::new(0));
            let watch = after(|what: &str| {
                lays.set(lays.get() + usize::from(what == "lay a text aside"));
            });
            let planner = |now: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                now.tip(&weave.branch("b", "goes"))?;
                plans.set(plans.get() + 1);
                if plans.get() == 1 {
                    let b = weave.dir.join("b");
                    git(&b, &["update-ref", "refs/heads/goes", "refs/x/one"]);
                }
                let to = if differs { plans.get() } else { 0 };
                draft.writes(weave.file("changes"), text(&to.to_string()));
                Ok(Planned::Plan(draft))
            };
            let writer = weave.watched(&watch);
            let went = writer.write_planned(&planner, &weave.typed("write"));
            assert!(matches!(went.this, Ok(Planned::Plan(Some(_)))), "{went:?}");
            assert_eq!((plans.get(), lays.get()), (2, 1 + usize::from(differs)));
            let expected = if differs { "2" } else { "0" };
            let stands = std::fs::read_to_string(weave.note("changes")).unwrap();
            assert_eq!(stands, expected);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    /// Whoever looks for the weave's root reads it without a claim.
    #[test]
    fn a_file_of_rwvs_own_that_is_replaced_never_goes_for_a_moment() {
        let (_dir, weave) = made();
        let plan = weave.plan_of_all(&[Kind::File, Kind::Ref]);
        let marker = weave.marker_file().path();
        let texts = RefCell::new(Vec::new());
        struct Looks<F: Fn()>(F);
        impl<F: Fn()> SeesEach for Looks<F> {
            fn before(&self, _: usize, _: &str, _: &[u32]) {
                (self.0)();
            }
            fn after(&self, _: usize) {
                (self.0)();
            }
        }
        let watch = Looks(|| {
            let mut texts = texts.borrow_mut();
            let stands = std::fs::read_to_string(&marker).expect("it stands");
            if texts.last() != Some(&stands) {
                texts.push(stands);
            }
        });
        let writer = weave.watched(&watch);
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        let texts = texts.into_inner();
        assert_eq!(texts.len(), 3, "{texts:?}");
        assert_ne!(texts[0], texts[1]);
        assert_eq!(texts[0], texts[2]);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn what_another_rwv_writes_there_while_this_one_runs_stays() {
        struct Writes<F: Fn(usize, &str)>(F);
        impl<F: Fn(usize, &str)> SeesEach for Writes<F> {
            fn before(&self, n: usize, what: &str, _: &[u32]) {
                (self.0)(n, what);
            }
            fn after(&self, _: usize) {}
        }
        for at in 1.. {
            let (_dir, weave) = made();
            let plan = weave.plan_of_all(&[Kind::File]);
            let (wrote, is_put) = (Cell::new(false), Cell::new(false));
            let watch = Writes(|n, what| {
                is_put.set(is_put.get() || what == "put it over what stood");
                if n == at && !is_put.get() {
                    let other = weave.marker(Path::new("/another"));
                    other.write(&weave.seat()).unwrap();
                    wrote.set(true);
                }
            });
            let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
            if !wrote.get() {
                assert!(at > 10, "{at}");
                break;
            }
            let stands = std::fs::read_to_string(weave.marker_file().path()).unwrap();
            assert!(stands.contains("/another"), "effect {at}: {:?}", went.this);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_was_taken_away_comes_back_with_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, weave) = made();
        let at = weave.note("goes");
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o600)).unwrap();
        let writer = weave.writer();
        let plan = weave.plan_of_all(&[Kind::File, Kind::Ref]);
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        assert!(!at.exists());
        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(at.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let link = std::fs::read_link(weave.note("link")).unwrap();
        assert_eq!(link, Path::new("changes"));
    }
}
