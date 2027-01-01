//! A file of git's own, which a run changes as git does: `<file>.lock` is made
//! where none stands, what stands is looked at under it, and the new one moves
//! over that. No git writes the file while its lock stands, and none ever finds
//! it missing, which for a config can make the store unreadable, the refs an
//! entry's own end needs with it.

use super::aside::Aside;
use super::effects::{Effects, Makes};
use super::{disk, Run, Writer};
use crate::liveness;
use crate::plan::part::PartAt;
use crate::vcs::{BusyBy, Holder};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Made for a store's config and a checkout's index alone, so that no other file
/// is written over.
pub(super) struct GitsFile {
    at: PathBuf,
    lock: PathBuf,
    /// Where the lock waits, by a name that locks nothing: a kill may leave it.
    laid: PathBuf,
    /// The entry it's of, by which it's told from anybody else's.
    id: String,
}

impl GitsFile {
    pub(super) fn config(part: &PartAt, id: &str) -> Option<Self> {
        matches!(part, PartAt::Config(_)).then(|| Self::new(part.file(), id))
    }

    pub(super) fn index(at: &Path, id: &str) -> Self {
        Self::new(at.to_path_buf(), id)
    }

    fn new(at: PathBuf, id: &str) -> Self {
        let was = Aside::beside(&at, id).texts_before();
        Self {
            laid: disk::with_end(&was.join(at.file_name().unwrap_or_default()), ".held"),
            id: id.to_owned(),
            lock: disk::with_end(&at, ".lock"),
            at,
        }
    }

    pub(super) fn is_locked_by_us(&self) -> bool {
        holder(&self.lock).is_some_and(|(id, _)| id == self.id)
    }

    /// A lock of anybody else's stays.
    pub(super) fn unlock(&self, effects: &Effects<'_>) {
        if self.is_locked_by_us() {
            let _ = effects.make("unlock git's file", |by| disk::clear(by, &self.lock));
        }
    }

    /// Whether `new` stands, with a copy of what stood at `old`, made at `was`:
    /// `false` where what stands `is_still` what it was made from no more. What
    /// somebody who heeds no lock saves between that look and the move is lost, as
    /// it is with git's own.
    pub(super) fn put_over(
        &self,
        effects: &impl Makes,
        is_still: impl FnOnce() -> Result<bool, String>,
        [new, was, old]: [&Path; 3],
    ) -> Result<bool, String> {
        effects
            .make("keep a copy aside", |by| {
                disk::keep_over(by, &self.at, [was, old])
            })
            .map_err(|e| format!("{e:#}"))?;
        if !is_still()? {
            return Ok(false);
        }
        self.put(effects, new)?;
        Ok(true)
    }

    pub(super) fn put(&self, effects: &impl Makes, aside: &Path) -> Result<(), String> {
        effects
            .make("put git's file in its place", |by| {
                disk::put_over(by, aside, &self.at)
            })
            .map_err(|e| format!("{e:#}"))
    }

    /// One that a killed run of the same entry left counts as taken.
    pub(super) fn lock(&self, effects: &impl Makes) -> Result<(), String> {
        if self.is_locked_by_us() {
            return Ok(());
        }
        let text = format!("rwv {}\n{}", self.id, liveness::holder_body());
        effects
            .make("lay a lock", |by| {
                disk::lay_lock(by, &self.laid, text.as_bytes())
            })
            .map_err(|e| format!("{}: {e:#}", self.laid.display()))?;
        let locked = effects.make("lock git's file", |by| {
            disk::put(by, &self.laid, &self.lock, None)
        });
        let lock = self.lock.display();
        locked.map_err(|why| match disk::exists(&self.lock) {
            Ok(true) => match holder(&self.lock) {
                Some((_, process)) => format!(
                    "{lock} stands there, of another rwv command ({}); run this again once \
                     that has ended",
                    process.trim()
                ),
                None => format!("{lock} stands there, which can be removed once no git runs there"),
            },
            _ => format!("{lock}: {why}"),
        })
    }
}

/// The entry that `lock` is of and its process, `None` where it's no run's.
fn holder(lock: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(lock).ok()?;
    let (id, process) = text.strip_prefix("rwv ")?.split_once('\n')?;
    Some((id.to_owned(), process.to_owned()))
}

/// The run that laid `lock`, `None` where it's the VCS's own.
pub(crate) fn run_that_laid(lock: &Path) -> Option<BusyBy> {
    let (_, process) = holder(lock)?;
    let who = liveness::who(&process)?;
    Some(BusyBy::Run {
        holder: Holder {
            pid: who.pid,
            host: who.host,
            reachable: liveness::names_this_host(&process),
        },
        cut_short: liveness::holder_is_gone(&process),
    })
}

impl Run<'_, '_> {
    /// Remove each of [`nobodys_locks`](Writer::nobodys_locks) in the stores this
    /// run has claimed, where no other puts its own in that place.
    pub(super) fn clear_nobodys_locks(&self) {
        for claim in &self.held.borrow().0 {
            let store = claim.path().parent().unwrap_or(Path::new(""));
            for lock in self.writer.nobodys_locks(store) {
                let _ = self.clear_if_there(&lock);
            }
        }
    }
}

impl Writer<'_> {
    /// Those of `stores` where a run that was killed before its entry came left a
    /// lock, which [`end_open_in`](Self::end_open_in) removes there. One that can't
    /// be read is left out.
    pub fn left_locked<'s>(&self, stores: impl IntoIterator<Item = &'s Path>) -> BTreeSet<PathBuf> {
        let stores = stores.into_iter();
        let locked = stores.filter(|store| self.nobodys_locks(store).next().is_some());
        locked.map(Path::to_path_buf).collect()
    }

    /// Each lock in `store` of a run that was killed before its entry came.
    fn nobodys_locks(&self, store: &Path) -> impl Iterator<Item = PathBuf> {
        let linked = std::fs::read_dir(store.join("worktrees"));
        let linked = linked.into_iter().flatten().flatten();
        let linked = linked.map(|it| it.path().join("index.lock"));
        let locks = linked.chain(["index.lock", "config.lock"].map(|name| store.join(name)));
        let entries = self.entries();
        locks.filter(move |lock| {
            holder(lock).is_some_and(|(of, process)| {
                let entry = disk::exists(&entries.file_of(&of));
                liveness::holder_is_gone(&process) && matches!(entry, Ok(false))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::liveness::{body_of, host};
    use crate::writer::effects::SeesEach;
    use crate::writer::entry::{Needs, DIR};
    use crate::writer::on_disk::sample::{below, Weave};

    const NO_ENTRYS: &str = "0000000000001-0badcafe";

    #[test]
    fn a_lock_of_a_runs_is_told_from_gits_and_nobody_is_sent_to_remove_it() {
        let mut gone = crate::test_env::command("git");
        let gone = gone.arg("--version").stdout(std::process::Stdio::null());
        let mut gone = gone.spawn().unwrap();
        gone.wait().unwrap();
        let (me, gone) = (std::process::id(), gone.id());
        let of = |process: u32, host: &str| format!("rwv {NO_ENTRYS}\n{}", body_of(process, host));
        let dir = crate::tempdir().unwrap();
        let lock = dir.path().join("index.lock");
        for (text, says) in [
            (
                String::new(),
                "remove it once no VCS command runs there".to_owned(),
            ),
            (
                of(gone, &host()),
                "leave that to the next rwv command".to_owned(),
            ),
            (of(me, &host()), format!("by process {me} is running in")),
            (
                of(gone, "far"),
                format!("by process {gone} on far is running in"),
            ),
        ] {
            std::fs::write(&lock, &text).unwrap();
            let by = run_that_laid(&lock);
            assert_eq!(by.is_none(), text.is_empty(), "{by:?}");
            let said = crate::check::busy_by_text(dir.path(), &by.unwrap_or(BusyBy::VcsMark));
            assert!(said.contains(&says), "{said}");
            assert_eq!(said.contains("remove"), text.is_empty(), "{said}");
        }
    }

    struct NothingIsDone;

    impl SeesEach for NothingIsDone {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            panic!("it asks and does this: {what}");
        }

        fn after(&self, _: usize) {}
    }

    fn all_files(weave: &Weave) -> Vec<(PathBuf, Vec<u8>)> {
        let read = |file: PathBuf| (file.clone(), std::fs::read(file).unwrap_or_default());
        below(&weave.dir).into_iter().map(read).collect()
    }

    #[test]
    fn a_store_is_named_where_a_run_killed_before_its_entry_left_a_lock_and_no_other() {
        let mut gone = crate::test_env::command("git");
        let gone = gone.arg("--version").stdout(std::process::Stdio::null());
        let mut gone = gone.spawn().unwrap();
        gone.wait().unwrap();
        let of = |process: u32, host: &str| format!("rwv {NO_ENTRYS}\n{}", body_of(process, host));
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let store = |clone: &str| {
            let store = weave.dir.join(clone).join(".git");
            crate::path_spelling::resolve(&store).unwrap()
        };
        let stores = [store("a"), store("b"), dir.path().join("no-store")];
        let entry = weave.dir.join(DIR).join(format!("{NO_ENTRYS}.json"));
        std::fs::create_dir_all(weave.dir.join(DIR)).unwrap();
        let left = of(gone.id(), &host());
        for (whose, text, entry_stands) in [
            ("nobody's", left.clone(), false),
            ("an open entry's", left, true),
            ("git's", String::new(), false),
            ("a live run's", of(std::process::id(), &host()), false),
            ("another host's", of(gone.id(), "another-host"), false),
        ] {
            for (clone, lock) in [
                ("a", "worktrees/member/index.lock"),
                ("b", "index.lock"),
                ("a", "config.lock"),
            ] {
                let at = store(clone).join(lock);
                std::fs::write(&at, &text).unwrap();
                if entry_stands {
                    std::fs::write(&entry, "{}").unwrap();
                }
                let before = all_files(&weave);
                let writer = weave.watched(&NothingIsDone);
                let named = writer.left_locked(stores.iter().map(PathBuf::as_path));
                assert_eq!(all_files(&weave), before, "{whose} {lock}");
                if whose != "nobody's" {
                    assert_eq!(named, BTreeSet::new(), "{whose} {lock}");
                    std::fs::remove_file(&at).unwrap();
                    let _ = std::fs::remove_file(&entry);
                    continue;
                }
                assert_eq!(named, BTreeSet::from([store(clone)]), "{lock}");
                let needs = Needs {
                    weave: false,
                    stores: named,
                };
                weave.writer().end_open_in(&needs).unwrap();
                let named = writer.left_locked(stores.iter().map(PathBuf::as_path));
                assert_eq!(named, BTreeSet::new(), "{lock}");
            }
        }
    }
}
