//! A clone on its way: one move of its folder to where nothing stands, and
//! then the files by which linked checkouts and it lead to each other. The way
//! back is the same with the folders changed over. One that is taken away is
//! moved into the folder aside, and deleted once nothing leads back. A linked
//! checkout that moves goes this way too, and never aside.

use super::aside::Aside;
use super::entry::Entry;
use super::{disk, Became, Piece, Run, Stands, Way};
use crate::durable_file::CreateNewError;
use crate::path_spelling::CanonicalPath;
use crate::plan::clones::{Is, OfClone};
use crate::plan::Change;
use crate::vcs::{Goes, HeldBy, LinkText, Outputs, Still, StoreSeen};
use crate::whose::change::StoreAt;
use std::path::{Path, PathBuf};

/// What to say of what is `still` not as it was.
pub(super) fn changed(still: Result<Still, String>) -> String {
    let what = match still {
        Ok(Still::Changed(Some(repository))) => format!("the repository {repository}"),
        _ => "something".to_owned(),
    };
    format!(
        "{what} in it changed in between, which the look of another program at it can do; the \
         same command again finds it as it is now"
    )
}

pub(super) fn clone_of(change: &Change) -> Option<&OfClone> {
    match change {
        Change::Clone(it) => Some(it),
        Change::Ref(_)
        | Change::File(_)
        | Change::Checkout(_)
        | Change::Part(_)
        | Change::Linked(_)
        | Change::Record(_)
        | Change::Bits(_) => None,
    }
}

/// What the folder aside calls what stands at `at`.
pub(super) fn name_in<'a>(aside: &Aside, at: &'a Path) -> &'a Path {
    let beside = aside.dir.parent().unwrap_or(Path::new(""));
    at.strip_prefix(beside).unwrap_or(at)
}

/// The folder aside that one that's taken away goes to.
pub(super) fn aside_of(it: &OfClone, id: &str) -> Option<Aside> {
    let from = it.sides.from.as_ref();
    let taken = from.filter(|_| it.is_taken_away());
    taken.map(|from| Aside::beside(it.makes.first().unwrap_or(&from.0), id))
}

/// The folder aside that the folders come to wait in, where it moves to a place that
/// has some above it that aren't there.
pub(super) fn aside_of_folders(it: &OfClone, id: &str) -> Option<Aside> {
    let to = it.sides.to.as_ref()?;
    Some(Aside::beside(it.makes.first().unwrap_or(&to.0), id))
}

fn stood(it: &OfClone) -> &Path {
    let from = it.sides.from.as_ref().map(|at| at.0.as_path());
    from.or(it.waits.as_deref()).unwrap_or(Path::new(""))
}

/// Where it stands before the run of entry `id`, and after.
fn ends(it: &OfClone, id: &str) -> [PathBuf; 2] {
    let from = stood(it).to_path_buf();
    let to = match (&it.sides.to, aside_of(it, id)) {
        (Some(to), _) => to.0.clone(),
        (None, Some(aside)) => aside.old_texts().join(name_in(&aside, &from)),
        (None, None) => PathBuf::new(),
    };
    [from, to]
}

/// The records of the checkouts linked to one that moves.
fn records_of(it: &OfClone) -> impl Iterator<Item = &str> {
    let moves = it.sides.from.is_some() && it.sides.to.is_some();
    let linked = it.linked.iter().filter(move |_| moves);
    linked.map(|one| one.id.as_str())
}

/// Where its store is as long as it stands at `stands`.
fn store_of(it: &OfClone, stands: &Path) -> StoreAt {
    let stays = it.is.store().cloned();
    stays.unwrap_or_else(|| StoreAt(crate::git::store_path_in(stands)))
}

/// Whether what was taken aside to `lies` is there still, and not about to be deleted.
pub(super) fn is_whole(lies: &Path) -> bool {
    !matches!(disk::exists(lies), Ok(false))
}

/// Whether anything of it is still there.
pub(super) fn is_left(lies: &Path) -> bool {
    is_whole(lies) || Aside::to_go(lies).is_some_and(|going| is_whole(&going))
}

fn failed(e: impl std::fmt::Display) -> String {
    format!("{e:#}")
}

impl Run<'_, '_> {
    /// Whether what `it` is of stands at `at`.
    fn stands_there(&self, it: &OfClone, at: &Path) -> Result<bool, String> {
        let seen = match &it.is {
            Is::Clone => self.writer.untouched.store_at(at).map_err(failed)?,
            // In a copy of a weave no number tells it from any other folder.
            Is::CheckoutOf(_) if !disk::is_clone(at) => None,
            Is::CheckoutOf(_) => StoreSeen::at(at).map_err(failed)?,
            Is::AtRoot(_) => StoreSeen::at_root(at).map_err(failed)?,
        };
        let is_it = |seen| it.sides.at.as_ref().is_none_or(|which| *which == seen);
        Ok(seen.is_some_and(is_it))
    }

    fn is_as_read(&self, it: &OfClone, at: &Path, outputs: Outputs) -> Result<bool, String> {
        Ok(self.still_read(it, at, outputs)? == Still::AsItWas)
    }

    fn still_read(&self, it: &OfClone, at: &Path, outputs: Outputs) -> Result<Still, String> {
        let Some(holds) = &it.holds else {
            return Ok(Still::AsItWas);
        };
        let untouched = self.writer.untouched;
        let (lies, stood) = (at, stood(it));
        let goes = Goes { lies, stood };
        let still = match (&it.is, outputs) {
            // Nothing that is written there tells one from another.
            (Is::AtRoot(HeldBy::Repositories), Outputs::PassedOver) => Ok(Still::AsItWas),
            (Is::AtRoot(held_by), _) => untouched.entry_still_holds(goes, holds, *held_by),
            (Is::Clone | Is::CheckoutOf(_), _) => untouched.still_holds(goes, holds, outputs),
        };
        still.map_err(failed)
    }

    pub(super) fn clone_stands(&self, it: &OfClone, id: &str) -> Result<Stands, String> {
        let [from, to] = ends(it, id);
        for (at, other, stands) in [
            (&from, &to, Stands::From),
            (&to, &from, Stands::To { ours: true }),
        ] {
            if self.stands_there(it, at)? {
                let links = self.links_to_write(it, other, at);
                let is_led = links?.is_empty() && !self.locks_any(it, at)?;
                return Ok(match is_led {
                    true => stands,
                    false => Stands::Between,
                });
            }
        }
        Ok(Stands::OutOfReach(format!(
            "it stands neither at {} nor at {}",
            from.display(),
            to.display()
        )))
    }

    pub(super) fn carry_clone(&self, it: &OfClone, id: &str, way: Way) -> Result<(), String> {
        let [from, to] = ends(it, id);
        if way == Way::Back {
            return self.move_clone(it, way, [&to, &from]);
        }
        match aside_of(it, id) {
            Some(aside) if !aside.is_whole() => {
                let (new, old) = (aside.new_texts(), aside.old_texts());
                self.effects
                    .make("make a folder for what goes", |by| {
                        disk::fill_aside(by, &aside.dir, &new, &self.entries.root)?;
                        disk::finish_aside(by, &old)
                    })
                    .map_err(|e| format!("{}: {e:#}", aside.dir.display()))?;
            }
            _ => {}
        }
        if it.is_taken_away() {
            self.make_folder_above(&to)?;
        }
        if let Some(aside) = aside_of_folders(it, id) {
            self.bring_folders(&to, &aside, it.folders)?;
        }
        self.move_clone(it, way, [&from, &to])
    }

    /// What somebody did in it closes the way on. Back it goes with all of that.
    fn move_clone(&self, it: &OfClone, way: Way, ends: [&Path; 2]) -> Result<(), String> {
        let [from, to] = ends;
        if !self.stands_there(it, to)? {
            self.lock_records(it, from)?;
            self.let_go_in(&crate::git::store_path_in(from));
            let what = match it.is {
                Is::Clone => "move the clone",
                Is::CheckoutOf(_) => "move the checkout",
                Is::AtRoot(_) => "move what stands at a root",
            };
            if let Err(why) = self.move_folder(what, from, to) {
                let Way::Back = way else { return Err(why) };
                let stays = format!(
                    "it stays at {}, for it can't be moved back: {why}",
                    from.display()
                );
                let led = self.lead_to(it, to, from);
                return Err(match led {
                    Ok(()) => stays,
                    Err(why) => format!("{stays}. {why}"),
                });
            }
            let is_ours = || {
                self.stands_there(it, to) == Ok(true)
                    && self.is_as_read(it, to, Outputs::PassedOver) == Ok(true)
            };
            if way == Way::On && !is_ours() {
                return Err(self.put_clone_back(it, to, from));
            }
        }
        self.lead_to(it, from, to)
    }

    /// Lead it, which stood at `stood` and stands at `stands`, and the checkouts
    /// linked to it to each other, and let go of their records.
    fn lead_to(&self, it: &OfClone, stood: &Path, stands: &Path) -> Result<(), String> {
        for link in self.links_to_write(it, stood, stands)? {
            self.effects
                .make("lead a checkout and its clone to each other", |by| {
                    disk::publish_again(by, &link.file, link.text.as_bytes())
                })
                .map_err(|e| format!("{}: {e:#}", link.file.display()))?;
        }
        let store = store_of(it, stands);
        records_of(it).try_for_each(|id| self.unlock_record(&store, id))
    }

    /// Whatever became of the move `it` is, it's on its way no more: nobody but this
    /// takes our locks off a store that stayed while somebody took the rest along.
    pub(super) fn let_go_of_records(&self, it: &OfClone, entry: &Entry) {
        let is_ours = || matches!(self.writer.clone_out_of_reach(entry, it), Ok(None));
        if records_of(it).next().is_none() || !is_ours() {
            return;
        }
        let [from, to] = ends(it, entry.id());
        for (stood, stands) in [(&to, &from), (&from, &to)] {
            if self.stands_there(it, stands) == Ok(true) {
                let _ = self.lead_to(it, stood, stands);
                return;
            }
        }
        for id in records_of(it) {
            let _ = self.unlock_record(&store_of(it, &to), id);
        }
    }

    fn links_to_write(
        &self,
        it: &OfClone,
        stood: &Path,
        stands: &Path,
    ) -> Result<Vec<LinkText>, String> {
        let (untouched, store) = (self.writer.untouched, it.is.store());
        let links = untouched.links_to_write(&it.linked, store, stood, stands);
        links.map_err(failed)
    }

    fn locks_any(&self, it: &OfClone, stands: &Path) -> Result<bool, String> {
        let store = store_of(it, stands);
        for id in records_of(it) {
            if self.is_locked_by_us(&store, id)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Once it has moved a record may name a place where nothing stands, that of a
    /// checkout inside it or one written relative, and git clears such a record
    /// away unless it's locked. By whom is all the same.
    fn lock_records(&self, it: &OfClone, stands: &Path) -> Result<(), String> {
        let store = store_of(it, stands);
        for id in records_of(it) {
            let lock = self.writer.untouched.lock_of(&store, id);
            let has_record = lock.parent().is_some_and(Path::is_dir);
            if !has_record || disk::exists(&lock).map_err(failed)? {
                continue;
            }
            match self.lock_record(&store, id) {
                Ok(()) | Err(CreateNewError::AlreadyExists) => {}
                Err(e) => return Err(format!("{}: {}", lock.display(), disk::said(&e))),
            }
        }
        Ok(())
    }

    /// With a root that goes along it lies as deep aside as it stood.
    pub(super) fn make_folder_above(&self, lies: &Path) -> Result<(), String> {
        match lies.parent().filter(|above| !above.is_dir()) {
            Some(above) => self
                .effects
                .make("make the folder it goes to", |by| {
                    disk::make_folder(by, above)
                })
                .map_err(failed),
            None => Ok(()),
        }
    }

    pub(super) fn move_folder(&self, what: &str, from: &Path, to: &Path) -> Result<(), String> {
        self.effects
            .make(what, |by| disk::move_folder(by, from, to))
    }

    fn put_clone_back(&self, it: &OfClone, lies: &Path, at: &Path) -> String {
        let changed = changed(self.still_read(it, lies, Outputs::PassedOver));
        match self.move_folder("put the clone back", lies, at) {
            Ok(()) => changed,
            Err(why) => format!("{changed}. It lies at {}: {why}", lies.display()),
        }
    }

    /// Put each clone that `entry`, which went on, took away back to its place
    /// where somebody worked in it since, and have what `became` of it say so.
    pub(super) fn put_changed_clones_back(&self, entry: &Entry, became: &mut [Became]) {
        for (n, piece) in &entry.pieces_but_paths() {
            let Piece::Clone(it) = piece else { continue };
            let [from, lies] = ends(it, entry.id());
            let is_aside = it.is_taken_away() && self.stands_there(it, &lies) == Ok(true);
            if is_aside && self.is_as_read(it, &lies, Outputs::PassedOver) != Ok(true) {
                became[*n] = Became::Left(self.put_clone_back(it, &lies, &from));
            }
        }
    }

    /// Where in this weave the clone lies that `entry` took aside, or lay as long as it
    /// was whole.
    pub(super) fn lies_aside(&self, it: &OfClone, entry: &Entry) -> Option<PathBuf> {
        let [_, lies] = ends(it, entry.id());
        let is_here = !entry.head.is_elsewhere(&lies, &self.entries.root);
        (it.is_taken_away() && is_here && is_left(&lies)).then_some(lies)
    }

    /// Each clone that is gone for good now that `entry` has ended, and where it lies.
    pub(super) fn to_delete(&self, entry: &Entry) -> Vec<(OfClone, PathBuf)> {
        let went_on = entry.ended.as_ref().filter(|how| how.way == Way::On);
        let became = went_on.map_or(&[][..], |how| &how.became);
        let of_piece = |(n, piece): (usize, Piece)| match (piece, became.get(n)) {
            (_, None | Some(Became::Left(_))) => None,
            (Piece::Clone(it), _) => self.lies_aside(&it, entry).map(|lies| (it, lies)),
            _ => None,
        };
        let pieces = entry.pieces_but_paths().into_iter();
        pieces.filter_map(of_piece).collect()
    }

    /// Whole, and with something in it that nobody had when it was taken away. It's the
    /// last look, so what tools wrote is gone through too.
    pub(super) fn is_a_changed_clone(&self, it: &OfClone, lies: &Path) -> bool {
        is_whole(lies) && self.is_as_read(it, lies, Outputs::Searched) != Ok(true)
    }

    /// Delete them. One that somebody worked in since is `still_aside`.
    pub(super) fn delete_clones(
        &self,
        entry: &Entry,
        still_aside: &mut Vec<PathBuf>,
    ) -> Result<(), String> {
        for (it, lies) in self.to_delete(entry) {
            if self.is_a_changed_clone(&it, &lies) {
                still_aside.push(lies);
                continue;
            }
            let deletes = match it.is {
                Is::AtRoot(_) => "delete what stood at a root",
                Is::Clone | Is::CheckoutOf(_) => "delete the clone",
            };
            self.delete_lying(deletes, &lies, None)
                .map_err(|why| format!("what is left of {} {why}", it.thing()))?;
        }
        Ok(())
    }

    /// Delete what was taken aside to `lies`, or what is left of it, with the `record`
    /// that a store has of it.
    pub(super) fn delete_lying(
        &self,
        what: &str,
        lies: &Path,
        record: Option<&Path>,
    ) -> Result<(), String> {
        let going = Aside::to_go(lies)
            .ok_or_else(|| format!("lies at {}, which no run made", lies.display()))?;
        self.delete_by_way_of(&going, what, is_whole(lies).then_some(lies), record)
    }

    /// Delete what is moved to `going` from where it `lies`, or was already.
    pub(super) fn delete_by_way_of(
        &self,
        going: &Path,
        what: &str,
        lies: Option<&Path>,
        record: Option<&Path>,
    ) -> Result<(), String> {
        let stays = |at: &Path, e: std::io::Error| format!("lies at {}: {e:#}", at.display());
        if let Some(lies) = lies {
            self.effects
                .make("put it where it's deleted", |by| {
                    disk::put_to_go(by, lies, going)
                })
                .map_err(|e| stays(lies, e))?;
        }
        self.effects
            .make(what, |by| disk::delete_gone(by, going, record))
            .map_err(|e| stays(going, e))
    }

    /// No folder with an open file in it moves on Windows, and what holds an
    /// entry that has a clone in it is the claim on the weave's own files.
    fn let_go_in(&self, store: &Path) {
        let store = CanonicalPath::of(store);
        self.let_go_of_checkouts_in(&store);
        let mut held = self.held.borrow_mut();
        let is_there = |claim: &mut crate::durable_file::ClaimFile| {
            let folder = claim.path().parent().map(CanonicalPath::of);
            folder.as_ref() == Some(&store)
        };
        let there: Vec<_> = held.0.extract_if(.., is_there).collect();
        drop(held);
        self.release(super::Claims(there));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_spelling::resolve;
    use crate::plan::{planned, planned_after, Bytes, Draft, Plan, Planned};
    use crate::vcs::{CommitId, WriteBit};
    use crate::whose::change::CheckoutAt;
    use crate::writer::effects::SeesEach;
    use crate::writer::on_disk::sample::{git, text, Kind, Side, Weave};
    use crate::writer::{Ended, NotWritten, Writer};
    use std::cell::Cell;
    use std::collections::BTreeMap;

    fn made() -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        (dir, weave)
    }

    /// Does `deed` before each effect, by its name.
    struct Before<F: Fn(&str)>(F);

    impl<F: Fn(&str)> SeesEach for Before<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {}
    }

    fn write(weave: &Weave, writer: &Writer<'_>, plan: &Plan) -> Ended {
        let went = writer.write(plan, &weave.typed("write")).this;
        went.unwrap().unwrap()
    }

    fn at(weave: &Weave, name: &str) -> CheckoutAt {
        CheckoutAt(weave.dir.join(name))
    }

    fn moves(weave: &Weave) -> Plan {
        weave.plan(|draft| draft.moves_clone(at(weave, "moves"), at(weave, "new/owner/moves")))
    }

    fn takes(weave: &Weave) -> Plan {
        weave.plan(|draft| weave.takes_clone(draft, &at(weave, "goes")))
    }

    /// Every file of every whole clone, with when it was written.
    fn all_in(weave: &Weave) -> BTreeMap<PathBuf, (std::time::SystemTime, Vec<u8>)> {
        let of = |name: &str| crate::writer::on_disk::sample::below(&weave.dir.join(name));
        let files = ["moves", "brought", "goes", "out", "rel"].into_iter();
        let files = files.flat_map(of);
        let read = |at: PathBuf| {
            let written = at.symlink_metadata().unwrap().modified().unwrap();
            let bytes = std::fs::read(&at).unwrap();
            (at, (written, bytes))
        };
        files.map(read).collect()
    }

    fn undo(weave: &Weave) -> Plan {
        let kept = weave.writer().finished(&weave.store("a")).unwrap();
        let last = kept[0].as_ref().unwrap();
        weave.writer().taking_back(last).unwrap().unwrap()
    }

    #[test]
    fn a_clone_that_moves_and_the_checkouts_linked_to_it_find_each_other_there_and_back() {
        let (_dir, weave) = made();
        let finds = |clone: &str| {
            let clone = weave.dir.join(clone);
            let checkouts = [
                clone.join("in/side"),
                weave.dir.join("out"),
                weave.dir.join("rel"),
            ];
            for checkout in &checkouts {
                let store = git(checkout, &["rev-parse", "--git-common-dir"]);
                let store = resolve(&checkout.join(store)).unwrap();
                assert_eq!(store, resolve(&clone.join(".git")).unwrap());
                assert_eq!(git(checkout, &["status", "--porcelain"]), "");
            }
            for (file, text) in weave.links(&clone) {
                let stands = std::fs::read_to_string(&file).unwrap();
                assert_eq!(stands, text, "{}", file.display());
            }
        };
        finds("moves");
        let ended = write(&weave, &weave.writer(), &moves(&weave));
        assert!(ended.told.iter().all(|it| it.became == Became::Written));
        assert!(!weave.dir.join("moves").exists());
        finds("new/owner/moves");
        write(&weave, &weave.writer(), &undo(&weave));
        assert!(!weave.dir.join("new/owner/moves").exists());
        finds("moves");
    }

    #[test]
    fn a_turn_back_brings_every_file_of_every_clone_where_it_was() {
        let (_dir, weave) = made();
        let before = all_in(&weave);
        let plan = weave.plan_of_all(&[Kind::Clone]);
        let moved = Cell::new(0);
        let watch = Before(|what: &str| {
            moved.set(moved.get() + usize::from(what == "move the clone"));
        });
        let writer = Writer {
            stopped: &|| moved.get() == 3,
            ..weave.watched(&watch)
        };
        let went = writer.write(&plan, &weave.typed("write")).this;
        assert!(matches!(went, Err(NotWritten::WentBack(_))), "{went:?}");
        assert_eq!(moved.get(), 6);
        let after = all_in(&weave);
        assert_eq!(
            before.keys().collect::<Vec<_>>(),
            after.keys().collect::<Vec<_>>()
        );
        let led = weave.links(&weave.dir.join("moves"));
        for (file, was) in &before {
            let is_link = led
                .iter()
                .any(|(link, _)| resolve(link).unwrap() == resolve(file).unwrap());
            let now = &after[file];
            assert_eq!(was.1, now.1, "{}", file.display());
            assert!(is_link || was.0 == now.0, "{}", file.display());
        }
        assert!(!weave.dir.join("new").exists());
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn what_somebody_wrote_in_a_clone_before_it_was_taken_takes_all_of_it_back() {
        let (_dir, weave) = made();
        let theirs = weave.dir.join("goes/theirs");
        let watch = Before(|what: &str| {
            if what == "move the clone" && !theirs.exists() {
                std::fs::write(&theirs, "a person's").unwrap();
            }
        });
        let plan = weave.plan(|draft| {
            draft.writes(weave.file("changes"), text("new"));
            weave.takes_clone(draft, &at(&weave, "goes"));
        });
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        let why = went.this.unwrap_err();
        assert!(matches!(why, NotWritten::WentBack(_)), "{why}");
        assert!(why.to_string().contains("the same command again"), "{why}");
        assert_eq!(std::fs::read(&theirs).unwrap(), b"a person's");
        assert_eq!(
            git(&weave.dir.join("goes"), &["log", "--format=%s"]),
            "goes"
        );
        assert_eq!(std::fs::read(weave.note("changes")).unwrap(), b"old");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_turn_back_brings_what_somebody_did_in_a_taken_clone_back_with_it() {
        let (_dir, weave) = made();
        let taken = Cell::new(false);
        let writer = Writer {
            stopped: &|| {
                let aside = weave.asides().into_iter();
                let lies = aside.map(|at| at.join("old/goes")).find(|at| at.exists());
                if let Some(lies) = lies {
                    std::fs::write(lies.join("theirs"), "a person's").unwrap();
                    taken.set(true);
                }
                taken.get()
            },
            ..weave.writer()
        };
        let went = writer.write(&takes(&weave), &weave.typed("write")).this;
        assert!(matches!(went, Err(NotWritten::WentBack(_))), "{went:?}");
        let theirs = std::fs::read(weave.dir.join("goes/theirs")).unwrap();
        assert_eq!(theirs, b"a person's");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_clone_somebody_worked_in_once_it_was_taken_is_put_back_and_the_rest_stays_written() {
        let (_dir, weave) = made();
        let watch = Before(|what: &str| {
            if what == "move the refs" {
                let aside = weave.asides().into_iter();
                let mut lies = aside.map(|at| at.join("old/goes"));
                let lies = lies.find(|at| at.exists()).unwrap();
                std::fs::write(lies.join("theirs"), "a person's").unwrap();
            }
        });
        let plan = weave.plan(|draft| {
            draft.moves(weave.branch("b", "goes"), None);
            weave.takes_clone(draft, &at(&weave, "goes"));
        });
        let ended = write(&weave, &weave.watched(&watch), &plan);
        let became: Vec<_> = ended.told.iter().map(|told| &told.became).collect();
        let [Became::Written, Became::Left(why)] = became[..] else {
            panic!("{ended:?}");
        };
        assert!(why.contains("the same command again"), "{why}");
        let theirs = std::fs::read(weave.dir.join("goes/theirs")).unwrap();
        assert_eq!(theirs, b"a person's");
        assert_eq!(weave.stands("b", "refs/heads/goes"), None);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn whatever_changes_in_a_clone_after_the_plan_keeps_it_from_being_taken() {
        type Deed = fn(&Path);
        let deeds: [Deed; 5] = [
            |at| drop(git(at, &["commit", "-q", "--allow-empty", "-m", "new"])),
            |at| std::fs::write(at.join("ignored"), "changed").unwrap(),
            |at| std::fs::write(at.join(".git/index.lock"), "").unwrap(),
            |at| std::fs::write(at.join(".git/hooks-of-theirs"), "").unwrap(),
            |at| {
                std::fs::rename(at, at.with_extension("away")).unwrap();
                git(at.parent().unwrap(), &["init", "-q", "goes"]);
            },
        ];
        for (n, deed) in deeds.into_iter().enumerate() {
            let (_dir, weave) = made();
            let plan = takes(&weave);
            deed(&weave.dir.join("goes"));
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            assert!(matches!(went, Err(NotWritten::Moved(_))), "{n}: {went:?}");
            assert!(weave.dir.join("goes/.git").exists(), "{n}");
        }
    }

    /// The rest of it is no clone to anybody, and the next command that meets
    /// the entry deletes it.
    #[cfg(unix)]
    #[test]
    fn a_clone_that_could_not_all_be_deleted_is_named_and_deleted_by_the_next_command() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, weave) = made();
        let mode = |at: &Path, mode| {
            std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let closed = std::cell::RefCell::new(None);
        let watch = Before(|what: &str| {
            if what == "delete the clone" {
                let going = weave.asides().remove(0).join("going");
                mode(&going, 0o500);
                closed.replace(Some(going));
            }
        });
        let ended = write(&weave, &weave.watched(&watch), &takes(&weave));
        let going = closed.take().unwrap();
        mode(&going, 0o700);
        let lies = going.join("goes");
        if !lies.exists() {
            return crate::report_skip("this user deletes in a folder closed to writing");
        }
        assert!(!weave.dir.join("goes").exists());
        let why = ended.file_stays.unwrap();
        assert!(why.contains(lies.to_str().unwrap()), "{why}");
        assert!(!lies.join(".git").exists());

        weave.next(&weave.writer()).this.unwrap();
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_clone_is_deleted_once_nothing_is_claimed_and_another_command_leaves_that_alone() {
        let (_dir, weave) = made();
        let deletes = Cell::new(0);
        let watch = Before(|what: &str| {
            if what == "delete the clone" {
                deletes.set(deletes.get() + 1);
                let went = weave.next(&weave.writer());
                went.this.unwrap();
                assert!(went.before.is_empty(), "{:?}", went.before);
                assert!(weave.asides()[0].join("going/goes/.git").exists());
            }
        });
        let ended = write(&weave, &weave.watched(&watch), &takes(&weave));
        assert_eq!((deletes.get(), ended.file_stays), (1, None));
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    /// Git takes no folder for a store once the empty ones in it are gone.
    #[test]
    fn of_two_clones_taken_from_one_folder_the_one_somebody_worked_in_stays_whole() {
        for worked_in in [None, Some("goes")] {
            let (_dir, weave) = made();
            git(&weave.dir.join("goes"), &["pack-refs", "--all"]);
            let lies = || weave.asides()[0].join("old/goes");
            let watch = Before(|what: &str| {
                if let ("say that it goes on", Some(_)) = (what, worked_in) {
                    std::fs::write(lies().join("ignored"), "a person's").unwrap();
                }
            });
            let plan = weave.plan(|draft| {
                weave.takes_clone(draft, &at(&weave, "c"));
                weave.takes_clone(draft, &at(&weave, "goes"));
            });
            let ended = write(&weave, &weave.watched(&watch), &plan);
            assert!(ended.told.iter().all(|it| it.became == Became::Written));
            assert_eq!(weave.entry_files(), Vec::<PathBuf>::new());
            if worked_in.is_none() {
                assert_eq!(ended.still_aside, Vec::<PathBuf>::new());
                assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
                continue;
            }
            assert_eq!(ended.still_aside, [lies()]);
            assert_eq!(git(&lies(), &["log", "--format=%s"]), "goes");
            assert_eq!(
                std::fs::read(lies().join("ignored")).unwrap(),
                b"a person's"
            );
            assert!(!lies().with_file_name("c").exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn where_nothing_can_note_the_end_the_clone_stays_and_is_named() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, weave) = made();
        let entries = weave.dir.join(crate::writer::entry::DIR);
        let mode = |mode| {
            std::fs::set_permissions(&entries, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let (a, away) = (weave.dir.join("a"), weave.dir.join("away"));
        let opens = Cell::new(false);
        let watch = Before(|what: &str| match what {
            "make what holds the commits" if weave.asides().len() == 1 => {
                std::fs::rename(&a, &away).unwrap();
            }
            "write the entry again" => {
                mode(0o500);
                opens.set(std::fs::write(entries.join("probe"), "").is_ok());
            }
            "say that it's through" | "remove the entry" => mode(0o700),
            _ => {}
        });
        let ended = write(&weave, &weave.watched(&watch), &takes(&weave));
        if opens.get() {
            return crate::report_skip("this user writes in a folder closed to writing");
        }
        assert!(ended.kept.is_err(), "{ended:?}");
        let lies = weave.asides()[0].join("old/goes");
        assert_eq!(ended.still_aside, std::slice::from_ref(&lies));
        assert_eq!((ended.file_stays, weave.entry_files()), (None, Vec::new()));
        assert_eq!(git(&lies, &["log", "--format=%s"]), "goes");
        assert_eq!(std::fs::read(lies.join("ignored")).unwrap(), b"goes");
    }

    #[test]
    fn what_comes_to_stand_where_a_clone_goes_stays_and_the_clone_too() {
        type Puts = fn(&Path);
        let puts: [Puts; 2] = [
            |at| std::fs::create_dir(at).unwrap(),
            |at| std::fs::write(at, "a person's").unwrap(),
        ];
        for puts in puts {
            let (_dir, weave) = made();
            let to = weave.dir.join("new/owner/moves");
            let watch = Before(|what: &str| {
                if what == "move the clone" && !to.exists() {
                    puts(&to);
                }
            });
            let plan = moves(&weave);
            let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
            let why = went.this.unwrap_err();
            assert!(matches!(why, NotWritten::WentBack(_)), "{why}");
            assert!(to.exists() && !to.join(".git").exists());
            assert_eq!(
                git(&weave.dir.join("moves"), &["status", "--porcelain"]),
                ""
            );
        }
    }

    /// Have something ready to commit in the checkout inside the clone `moves`, to
    /// which only its record leads.
    fn ready_in_side(weave: &Weave) {
        let side = weave.dir.join("moves/in/side");
        std::fs::write(side.join("ready"), "only here").unwrap();
        git(&side, &["add", "ready"]);
        weave.lock_what_this_git_cannot_find();
    }

    fn side_is_whole(clone: &Path) {
        let side = git(&clone.join("in/side"), &["status", "--porcelain"]);
        assert_eq!(side, "A  ready");
        let all = git(clone, &["worktree", "list", "--porcelain"]);
        assert_eq!(all.matches("worktree ").count(), 4, "{all}");
        assert!(
            !all.contains("rwv is") && !all.contains("prunable"),
            "{all}"
        );
    }

    #[test]
    fn a_checkout_in_a_clone_that_moves_outlives_a_prune_at_any_moment() {
        let (_dir, weave) = made();
        ready_in_side(&weave);
        let places = ["moves", "new/owner/moves"].map(|name| weave.dir.join(name));
        let prune = |_: &str| {
            let clone = places.iter().find(|at| at.join(".git").exists()).unwrap();
            git(clone, &["worktree", "prune", "--expire=now"]);
        };
        let watch = Before(prune);
        write(&weave, &weave.watched(&watch), &moves(&weave));
        side_is_whole(&places[1]);
        write(&weave, &weave.watched(&watch), &undo(&weave));
        side_is_whole(&places[0]);
    }

    /// One is there before the run, one comes just as it would lay its own.
    #[test]
    fn a_lock_that_somebody_has_on_a_checkout_of_it_stays_with_its_reason() {
        let (_dir, weave) = made();
        let lock = |clone: &str, checkout: &str| {
            let at = weave.dir.join(checkout);
            let args = ["worktree", "lock", "--reason", "on a stick"];
            let args = [&args[..], &[at.to_str().unwrap()]].concat();
            git(&weave.dir.join(clone), &args);
        };
        lock("moves", "moves/in/side");
        let watch = Before(|what: &str| {
            let out = weave.dir.join("moves/.git/worktrees/out");
            if what == "lock the checkout" && out.exists() && !out.join("locked").exists() {
                lock("moves", "out");
            }
        });
        let reasons = |clone: &str| {
            let records = weave.dir.join(clone).join(".git/worktrees");
            let reason = |id| std::fs::read_to_string(records.join(id).join("locked"));
            ["side", "out", "rel"].map(|id| reason(id).ok())
        };
        let theirs = Some("on a stick\n".to_owned());
        let theirs = [theirs.clone(), theirs, None];
        write(&weave, &weave.watched(&watch), &moves(&weave));
        assert_eq!(reasons("new/owner/moves"), theirs);
        write(&weave, &weave.writer(), &undo(&weave));
        assert_eq!(reasons("moves"), theirs);
    }

    #[test]
    fn a_clone_with_no_way_back_is_led_to_where_it_stays() {
        type Puts = fn(&Path);
        let puts: [Puts; 2] = [
            |at| std::fs::create_dir(at).unwrap(),
            |at| std::fs::write(at, "a person's").unwrap(),
        ];
        for puts in puts {
            let (_dir, weave) = made();
            ready_in_side(&weave);
            let [was, now] = ["moves", "new/owner/moves"].map(|name| weave.dir.join(name));
            let writer = Writer {
                stopped: &|| {
                    let has_moved = now.exists();
                    if has_moved && !was.exists() {
                        puts(&was);
                    }
                    has_moved
                },
                ..weave.writer()
            };
            let went = writer.write(&moves(&weave), &weave.typed("write")).this;
            let Err(NotWritten::WentBack(ended)) = went else {
                panic!("{went:?}");
            };
            let Became::Left(why) = &ended.told[0].became else {
                panic!("{ended:?}");
            };
            assert!(why.contains(now.to_str().unwrap()), "{why}");
            assert!(was.exists() && !was.join(".git").exists());
            for (file, text) in weave.links(&now) {
                let stands = std::fs::read_to_string(&file).unwrap();
                assert_eq!(stands, text, "{}", file.display());
            }
            side_is_whole(&now);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn a_checkout_that_somebody_led_elsewhere_stays_as_they_have_it() {
        let (_dir, weave) = made();
        let plan = moves(&weave);
        let link = weave.dir.join("out/.git");
        let theirs = format!("gitdir: {}\n", weave.dir.join("a/.git").display());
        let watch = Before(|what: &str| {
            if what == "move the clone" {
                std::fs::write(&link, &theirs).unwrap();
            }
        });
        write(&weave, &weave.watched(&watch), &plan);
        assert_eq!(std::fs::read_to_string(&link).unwrap(), theirs);
    }

    #[test]
    fn a_clone_that_was_made_is_only_taken_back_as_it_was_made() {
        let puts = |weave: &Weave| {
            weave.plan(|draft| draft.puts_clone(weave.dir.join("brought/new"), at(weave, "made")))
        };
        let (_dir, weave) = made();
        write(&weave, &weave.writer(), &puts(&weave));
        std::fs::write(weave.dir.join("made/ignored"), "a person's").unwrap();
        let plan = undo(&weave);
        assert!(plan.changes().is_empty());
        assert!(plan.left()[0].why.contains("changed"), "{plan}");

        let (_dir, weave) = made();
        write(&weave, &weave.writer(), &puts(&weave));
        write(&weave, &weave.writer(), &undo(&weave));
        assert!(!weave.dir.join("made").exists());
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());

        write(&weave, &weave.writer(), &takes(&weave));
        let plan = undo(&weave);
        assert!(plan.left()[0].why.contains("for good"), "{plan}");
    }

    type Leads = fn(&Weave, &mut Draft<CommitId>);
    #[test]
    fn nothing_in_a_clone_that_a_plan_moves_is_known_to_the_next_one() {
        let (_dir, weave) = made();
        let first = weave.plan(|draft| draft.moves_clone(at(&weave, "c"), at(&weave, "to")));
        let leads: [Leads; 4] = [
            |weave, draft| draft.moves(weave.branch("c", "goes"), None),
            |weave, draft| draft.sets(weave.key("c", "made"), vec![Bytes(b"new".to_vec())]),
            |weave, draft| draft.excludes(weave.line("c", "made/"), true),
            |weave, draft| weave.takes_clone(draft, &at(weave, "c")),
        ];
        for (n, leads) in leads.into_iter().enumerate() {
            let now = weave.writer().snapshot();
            let next = planned_after(&now.after(&first), &|_, mut draft| {
                leads(&weave, &mut draft);
                Ok(Planned::Plan(draft))
            });
            let why = match next {
                Err(why) => format!("{why:?}"),
                Ok(next) => panic!("{n}: {next:?}"),
            };
            assert!(why.contains("a plan before this one"), "{n}: {why}");
        }
    }

    /// As `git clone --shared` has it.
    fn borrows(dir: &Path, one: &str, from: &str) {
        let [list, from] = [
            dir.join(one).join(".git/objects/info/alternates"),
            dir.join(from).join(".git/objects"),
        ];
        std::fs::write(list, format!("{}\n", from.display())).unwrap();
    }

    #[test]
    fn a_repository_in_a_clone_moves_along_unless_another_run_is_at_work_in_it() {
        let (_dir, weave) = made();
        let own = weave.dir.join("goes/tooled/own");
        git(&own, &["commit", "-q", "--allow-empty", "-m", "own"]);
        borrows(&weave.dir, "goes/tooled/own", "a");
        let store = weave.dir.join("goes/tooled/own/.git");
        let moves = || {
            let now = weave.writer().snapshot();
            planned(&now, &|_, mut draft| {
                draft.moves_clone(at(&weave, "goes"), at(&weave, "to"));
                Ok(Planned::Plan(draft))
            })
        };
        let claim = crate::durable_file::claim(&store.join(crate::writer::CLAIM));
        let why = match moves().unwrap() {
            Planned::Refused(why) => why,
            other => panic!("{other:?}"),
        };
        assert!(why.contains("rwv is at work in it"), "{why}");
        drop(claim);
        std::fs::write(store.join(crate::writer::CLAIM), "a killed run's").unwrap();
        let Planned::Plan(plan) = moves().unwrap() else {
            panic!("it stays");
        };

        write(&weave, &weave.writer(), &plan);

        let own = weave.dir.join("to/tooled/own");
        assert_eq!(git(&own, &["log", "--format=%s"]), "own");
    }

    /// What was done to the weave, what is asked then, and what it's refused by.
    type Refused = (fn(&Path), Leads, &'static str);

    #[test]
    fn what_is_not_moved_or_taken_is_refused_by_name_before_anything_is_written() {
        let taken: Leads = |weave, draft| weave.takes_clone(draft, &at(weave, "goes"));
        let moved: Leads = |weave, draft| draft.moves_clone(at(weave, "moves"), at(weave, "to"));
        let to_moves: Leads = |weave, draft| draft.moves_clone(at(weave, "goes"), at(weave, "a"));
        let goes: Leads = |weave, draft| draft.moves_clone(at(weave, "goes"), at(weave, "to"));
        let inside: Leads = |weave, draft| {
            draft.moves_clone(at(weave, "goes"), at(weave, "goes/in"));
        };
        let with_a_ref: Leads = |weave, draft| {
            draft.moves(weave.branch("c", "goes"), None);
            weave.takes_clone(draft, &at(weave, "c"));
        };
        let with_a_checkout: Leads = |weave, draft| {
            draft.moves_clone(at(weave, "a"), at(weave, "to"));
            let after = weave.commit("a", "after");
            draft.brings(
                weave.member(),
                weave.members_branch(),
                after,
                WriteBit::Writable,
                &[],
            );
        };
        let with_a_value: Leads = |weave, draft| {
            draft.sets(weave.key("c", "made"), vec![Bytes(b"new".to_vec())]);
            weave.takes_clone(draft, &at(weave, "c"));
        };
        let with_bits_around: Leads = |weave, draft| {
            draft.has_files(at(weave, "c"), weave.store("c"), WriteBit::ReadOnly);
            weave.takes_clone(draft, &at(weave, "c/inside"));
        };
        let with_a_line: Leads = |weave, draft| {
            draft.moves_clone(at(weave, "c"), at(weave, "to"));
            draft.excludes(weave.line("c", "made/"), true);
        };
        let linked: Leads = |weave, draft| weave.takes_clone(draft, &at(weave, "moves"));
        let nothing: fn(&Path) = |_| {};
        let cases: Vec<Refused> = vec![
            (nothing, linked, "linked to it"),
            (nothing, to_moves, "something stands at"),
            (nothing, inside, "lies in"),
            (
                |dir| {
                    let own = dir.join("goes/tooled/own");
                    git(&own, &["commit", "-q", "--allow-empty", "-m", "own"]);
                    let to = dir.join("out of it");
                    let to = to.to_str().unwrap();
                    git(&own, &["worktree", "add", "-q", "--detach", to]);
                },
                goes,
                "is linked to another repository in it",
            ),
            (
                |dir| {
                    let list = dir.join("goes/tooled/own/.git/objects/info/alternates");
                    std::fs::write(list, "../../../../../a/.git/objects\n").unwrap();
                },
                goes,
                "borrows objects from a path written relative",
            ),
            (
                |dir| borrows(dir, "goes/tooled/own", "goes"),
                goes,
                "tooled/own, borrows objects from",
            ),
            (
                |dir| borrows(dir, "goes", "goes/tooled/own"),
                goes,
                "it borrows objects from",
            ),
            (
                |dir| {
                    let git = dir.join("goes/tooled/own/.git");
                    std::fs::rename(&git, dir.join("store")).unwrap();
                    let leads = format!("gitdir: {}\n", dir.join("store").display());
                    std::fs::write(git, leads).unwrap();
                },
                goes,
                "another repository is in it",
            ),
            (
                |dir| std::fs::write(dir.join("goes/tooled/own/.git/index.lock"), "").unwrap(),
                goes,
                "git is at work in it",
            ),
            (nothing, with_a_ref, "in one go"),
            (nothing, with_a_checkout, "in one go"),
            (nothing, with_a_value, "in one go"),
            (nothing, with_a_line, "in one go"),
            (
                |dir| {
                    let inside = dir.join("c/inside");
                    git(&dir.join("c"), &["init", "-q", "inside"]);
                    git(&inside, &["commit", "-q", "--allow-empty", "-m", "in"]);
                },
                with_bits_around,
                "in one go",
            ),
            (
                |dir| std::fs::write(dir.join("goes/.git/index.lock"), "").unwrap(),
                taken,
                "git is at work in it",
            ),
            (
                |dir| {
                    let git = dir.join("goes/.git");
                    std::fs::rename(&git, dir.join("store")).unwrap();
                    let leads = format!("gitdir: {}\n", dir.join("store").display());
                    std::fs::write(git, leads).unwrap();
                },
                taken,
                "lies elsewhere",
            ),
            (
                |dir| std::fs::remove_dir_all(dir.join("goes/.git")).unwrap(),
                taken,
                "no clone",
            ),
            (
                |dir| {
                    let list = dir.join("moves/.git/objects/info/alternates");
                    std::fs::write(list, "../../../a/.git/objects\n").unwrap();
                },
                moved,
                "borrows",
            ),
            (
                |dir| {
                    let modules = dir.join("moves/.git/worktrees/out/modules");
                    std::fs::create_dir(&modules).unwrap();
                    git(&modules, &["init", "-q", "--bare", "sub"]);
                },
                moved,
                "submodule",
            ),
            #[cfg(unix)]
            (
                |dir| {
                    std::fs::rename(dir.join("goes"), dir.join("there")).unwrap();
                    std::os::unix::fs::symlink("there", dir.join("goes")).unwrap();
                },
                |weave, draft| weave.takes_clone(draft, &at(weave, "goes")),
                "link",
            ),
        ];
        for (before, leads, says) in cases {
            let (_dir, weave) = made();
            before(&weave.dir);
            let plan = planned(&weave.writer().snapshot(), &|_, mut draft| {
                leads(&weave, &mut draft);
                Ok(Planned::<Draft<CommitId>>::Plan(draft))
            });
            let Planned::Refused(why) = plan.unwrap() else {
                panic!("it isn't refused where it {says}");
            };
            assert!(why.contains(says), "{says}: {why}");
        }
    }

    #[test]
    fn a_store_that_goes_or_comes_with_the_plan_keeps_no_entry_of_what_else_changes() {
        let puts_and_moves_a_branch: fn(&Weave) -> Plan = |weave| {
            let one = weave.commit("b", "one");
            weave.plan(|draft| {
                draft.puts_clone(weave.dir.join("brought/new"), at(weave, "made"));
                draft.moves(weave.branch("b", "back"), Some(one.clone()));
            })
        };
        let cases = [
            (takes as fn(&Weave) -> Plan, "goes", "can't go itself"),
            (moves, "moves", "can't go itself"),
            (moves, "new/owner/moves", "can't go itself"),
            (puts_and_moves_a_branch, "made", "only comes with it"),
        ];
        for (plan, named, says) in cases {
            let (_dir, weave) = made();
            let plan = plan(&weave);
            let mut typed = weave.typed("write");
            typed.kept_in = Some(weave.store(named));
            let went = weave.writer().write(&plan, &typed).this;
            let Err(NotWritten::Refused(why)) = went else {
                panic!("{named}: {went:?}");
            };
            assert!(why.contains(says), "{named}: {why}");
            let sides = weave.sides_of(plan.changes());
            assert!(sides.iter().all(|side| *side == Side::From), "{named}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{named}");
        }
    }

    /// Whoever makes a folder where one is to come keeps it, with what is in it,
    /// and all others go again, there and back.
    #[test]
    fn a_folder_above_a_clone_goes_only_where_this_run_made_it_and_nobody_uses_it() {
        let moments = [
            "lay the folders it comes in aside",
            "put the folders it comes in in their place",
            "move the clone",
        ];
        let cases = moments.into_iter().flat_map(|of| [(of, false), (of, true)]);
        for (moment, theirs) in cases.chain([("", false), ("", true)]) {
            for stops in [false, true] {
                let (_dir, weave) = made();
                let root = weave.dir.with_file_name("beside");
                let plan = weave.plan(|draft| {
                    draft.moves_clone(at(&weave, "moves"), CheckoutAt(root.join("deep/moves")))
                });
                let is_theirs = Cell::new(false);
                let came = Cell::new(moment.is_empty());
                if moment.is_empty() {
                    is_theirs.set(std::fs::create_dir(&root).is_ok());
                    if theirs {
                        std::fs::write(root.join("theirs"), "theirs").unwrap();
                    }
                }
                let watch = Before(|what: &str| {
                    if what == moment && !came.replace(true) {
                        is_theirs.set(std::fs::create_dir(&root).is_ok());
                        if theirs {
                            std::fs::write(root.join("theirs"), "theirs").unwrap();
                        }
                    }
                });
                let stopped = || stops && came.get() && !moment.is_empty();
                let writer = Writer {
                    stopped: &stopped,
                    ..weave.watched(&watch)
                };
                let went = writer.write(&plan, &weave.typed("write")).this;
                let at = format!("before {moment}, stops: {stops}, a file: {theirs}");
                let is_late = moment == "put the folders it comes in in their place";
                let is_stopped = stops && !moment.is_empty();
                assert_eq!(went.is_err(), is_stopped || is_late, "{at}: {went:?}");
                if went.is_ok() {
                    assert!(root.join("deep/moves/in/side").is_dir(), "{at}");
                    write(&weave, &weave.writer(), &undo(&weave));
                    assert!(weave.dir.join("moves").is_dir(), "{at}");
                }
                assert_eq!(root.exists(), is_theirs.get() || theirs, "{at}");
                assert!(!root.join("deep").exists(), "{at}");
                let text = std::fs::read_to_string(root.join("theirs")).ok();
                assert_eq!(text.as_deref(), theirs.then_some("theirs"), "{at}");
                assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
            }
        }
    }
}
