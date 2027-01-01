//! What a power cut left without its text and no command could go on with. The
//! writer never waits for the disk, and nor does git by default, so what was just
//! written may be empty then.

use super::entry::Entry;
use super::{refused, Outcome, Piece, Run};
use crate::vcs::OnCommit;
use crate::whose::change::StoreAt;
use std::path::Path;

impl Run<'_, '_> {
    /// Git takes a checkout whose HEAD is empty for none, and a store with it. No
    /// person leaves it empty.
    pub(super) fn fill_heads(&self, entry: &Entry) -> Outcome<()> {
        let refs = self.writer.refs;
        for (_, piece) in entry.pieces_but_paths() {
            let (at, stood) = match &piece {
                Piece::Head(it, at, _) => (at, it.from.clone()),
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
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use crate::durable_file::SYNCS;
    use crate::writer::effects::SeesEach;
    use crate::writer::heads::tests::{Stage, Way as Turn};
    use crate::writer::making::tests::Project;
    use crate::writer::on_disk::sample::{git, made, Kind, Weave};
    use crate::writer::Way;
    use std::cell::{Cell, RefCell};
    use std::path::{Path, PathBuf};

    fn empty(at: &Path) {
        assert!(!std::fs::read(at).unwrap().is_empty(), "{at:?}");
        std::fs::write(at, "").unwrap();
    }

    /// Ends the run once a checkout was put on its branch.
    #[derive(Default)]
    struct EndsWithTheHead(Cell<bool>);

    impl SeesEach for EndsWithTheHead {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            self.0
                .set(what == "have a checkout on its branch or commit");
        }

        fn after(&self, _: usize) {
            if self.0.get() {
                std::panic::resume_unwind(Box::new("killed"));
            }
        }
    }

    /// A checkout on its way to another branch, killed once its HEAD was written,
    /// which has no text.
    fn with_an_empty_head(weave: &Weave, is_linked: bool) -> Stage {
        let stage = Stage::of(weave, is_linked);
        stage.set(Turn::ToAnother);
        let plan = weave.plan(|draft| stage.switches(Turn::ToAnother, draft));
        let ends = EndsWithTheHead::default();
        let writer = weave.watched(&ends);
        let write = || writer.write(&plan, &weave.typed("write"));
        let write = std::panic::catch_unwind(std::panic::AssertUnwindSafe(write));
        assert!(write.is_err(), "it got through");
        empty(&match is_linked {
            true => weave.store("a").0.join("worktrees/member/HEAD"),
            false => weave.store("b").0.join("HEAD"),
        });
        stage
    }

    fn log_of_entries(weave: &Weave, clone: &str) -> PathBuf {
        weave.store(clone).0.join("refs/rwv/entries/log")
    }

    #[test]
    fn a_checkout_whose_head_was_emptied_is_put_on_its_branch_all_the_same() {
        for is_linked in [false, true] {
            let (_dir, weave) = made();
            let stage = with_an_empty_head(&weave, is_linked);
            let entry = weave.writer().open().unwrap().entries.remove(0);
            let ended = weave.writer().end_open_in(&entry.head.needs).unwrap();
            assert_eq!(ended[0].way, Way::On, "{ended:?}");
            assert_eq!(stage.name(), "other");
        }
    }

    /// Before an entry stands nothing leads back to this ref but its own log.
    #[test]
    fn a_store_stays_open_where_the_ref_that_holds_what_entries_need_was_emptied() {
        for has_its_log in [true, false] {
            let (_dir, weave) = made();
            weave.next(&weave.writer()).this.unwrap();
            let store = weave.store("a").0;
            let held = std::fs::read(log_of_entries(&weave, "a")).unwrap();
            empty(&log_of_entries(&weave, "a"));
            if !has_its_log {
                std::fs::remove_file(store.join("logs/refs/rwv/entries/log")).unwrap();
            }
            let went = weave.next(&weave.writer()).this.unwrap().unwrap();
            assert!(went.kept.is_ok(), "{went:?}");
            assert_ne!(std::fs::read(log_of_entries(&weave, "a")).unwrap(), held);
            let kept = weave.writer().finished(&weave.store("a")).unwrap();
            assert_eq!(kept.len(), if has_its_log { 2 } else { 1 });
            git(&store, &["fsck", "--strict"]);
        }
    }

    /// The effects made, and those of them that asked for something to be on the disk.
    #[derive(Default)]
    struct Flushes {
        made: RefCell<Vec<String>>,
        asked: RefCell<Vec<String>>,
        before: Cell<u32>,
    }

    impl SeesEach for Flushes {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            self.made.borrow_mut().push(what.to_owned());
            self.before.set(SYNCS.with(|n| n.get()));
        }

        fn after(&self, _: usize) {
            if SYNCS.with(|n| n.get()) != self.before.get() {
                let last = self.made.borrow().last().cloned();
                self.asked.borrow_mut().extend(last);
            }
        }
    }

    #[test]
    fn the_writer_asks_for_no_flush_whatever_it_writes_fills_or_takes_back() {
        let sees = Flushes::default();
        // What a sample is made with may ask for some.
        let asks_for_none = |deed: &dyn Fn()| {
            let before = SYNCS.with(|n| n.get());
            deed();
            assert_eq!(*sees.asked.borrow(), Vec::<String>::new());
            assert_eq!(SYNCS.with(|n| n.get()), before, "outside of any effect");
        };
        let (_dir, weave) = made();
        let writer = weave.watched(&sees);
        let plan = weave.plan_of_all(Kind::ALL);
        asks_for_none(&|| {
            let went = writer.write(&plan, &weave.typed("write"));
            went.this.unwrap().unwrap();
        });
        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        asks_for_none(&|| {
            let went = writer.write(&undo, &weave.typed("undo"));
            went.this.unwrap().unwrap();
        });

        let (_dir, weave) = made();
        let project = Project::made(&weave);
        asks_for_none(&|| {
            let went = project.write_with(&weave.watched(&sees), &weave, &Default::default());
            assert!(went.this.is_ok(), "{went:?}");
        });

        for (is_linked, clone) in [(false, "b"), (true, "a")] {
            let (_dir, weave) = made();
            with_an_empty_head(&weave, is_linked);
            empty(&log_of_entries(&weave, clone));
            let writer = weave.watched(&sees);
            let needs = writer.open().unwrap().entries.remove(0).head.needs;
            asks_for_none(&|| assert_eq!(writer.end_open_in(&needs).unwrap().len(), 1));
        }

        let made = sees.made.borrow();
        for filler in [
            "fill a HEAD that was emptied",
            "mend what holds the commits",
        ] {
            assert!(made.iter().any(|it| it == filler), "{filler}: {made:?}");
        }
    }
}
