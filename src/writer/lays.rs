//! What a run says of itself before it lays a checkout, a clone or a root, for whoever comes
//! after a kill: a note among the entries with where its folders aside lie and which
//! stores get a record of what is in them, claimed for as long as the run lives.
//! It's believed only for where to look. An entry of that run rules over it.

use super::aside::Aside;
use super::entry::Entries;
use super::{claim_failed, disk, Run, CLAIM};
use crate::durable_file::ClaimFile;
use crate::path_spelling::CanonicalPath;
use crate::plan::Left;
use crate::whose::change::{RecordAt, StoreAt, Thing};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;
pub(super) const LAYS: &str = "lays";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    version: u32,
    /// The weave it's of. In a copy, or once that was moved, it says nothing.
    root: PathBuf,
    /// The folders that its folders aside lie in.
    beside: BTreeSet<PathBuf>,
    stores: BTreeSet<PathBuf>,
}

/// The claim on the note of the run `id`, which is this one.
pub(super) struct Laying {
    id: String,
    claim: ClaimFile,
}

impl Entries {
    fn note_of(&self, id: &str) -> PathBuf {
        self.dir().join(format!("{id}.{LAYS}"))
    }

    fn claim_of(&self, id: &str) -> PathBuf {
        self.dir().join(format!("{id}.{CLAIM}"))
    }
}

/// The run that `file`, one among the entries, is the note of or the claim on it.
pub(super) fn laid_by(file: &Path) -> Option<String> {
    let id = file
        .file_stem()?
        .to_str()
        .filter(|id| super::entry::is_id(id));
    let is_its = file.extension().is_some_and(|of| of == LAYS || of == CLAIM);
    id.filter(|_| is_its).map(str::to_owned)
}

impl Run<'_, '_> {
    /// Say what the run `id` is to lay, before the first of it is there.
    pub(super) fn say_it_lays(
        &self,
        id: &str,
        asides: &BTreeSet<Aside>,
        stores: BTreeSet<StoreAt>,
    ) -> Result<(), String> {
        let (dir, file) = (self.entries.dir(), self.entries.note_of(id));
        let above = asides.iter().filter_map(|aside| aside.dir.parent());
        let note = Note {
            version: VERSION,
            root: self.entries.root.clone(),
            beside: above.map(Path::to_path_buf).collect(),
            stores: stores.into_iter().map(|store| store.0).collect(),
        };
        let said = |why: String| format!("{}: {why}", file.display());
        let text = serde_json::to_vec_pretty(&note).map_err(|e| said(format!("{e:#}")))?;
        self.effects
            .make("make the entries' folder", |by| disk::make_folder(by, &dir))
            .map_err(|e| format!("{}: {e:#}", dir.display()))?;
        let claim = self
            .effects
            .make("say that it lays", |by| {
                disk::claim(by, &self.entries.claim_of(id))
            })
            .map_err(|e| said(claim_failed(e)))?;
        let id = id.to_owned();
        self.laying.replace(Some(Laying { id, claim }));
        self.effects
            .make("note what it lays", |by| disk::publish(by, &file, &text))
            .map_err(|e| said(disk::said(&e)))
    }

    /// Let go of what this run said, which had `claimed` those folders. What it
    /// `entered` its entry has taken over, and [`forget_what_was_laid`] is of its end.
    ///
    /// [`forget_what_was_laid`]: Self::forget_what_was_laid
    pub(super) fn lays_no_more(&self, entered: bool, claimed: &[Aside]) {
        let Some(Laying { id, claim }) = self.laying.take() else {
            return;
        };
        if !entered {
            let _ = self.clear_what_was_laid(&id, Some(claimed));
        }
        let _ = self.effects.make("release", |by| disk::release(by, claim));
    }

    /// Clear away what each of `runs` had begun to lay, where it was killed
    /// and has no entry. A note that can't be read is named, and stops nobody.
    pub(super) fn clear_after_the_killed(&self, runs: BTreeSet<String>) {
        for id in runs {
            let is_own = matches!(&*self.laying.borrow(), Some(own) if own.id == id);
            if is_own || self.is_of(&id) {
                continue;
            }
            let claim = self.effects.make("claim what a run had laid", |by| {
                disk::claim_unless_held(by, &self.entries.claim_of(&id))
            });
            let Ok(claim) = claim else { continue };
            // It may have come while its run still held the claim.
            if !self.is_of(&id) {
                if let Err(why) = self.clear_what_was_laid(&id, None) {
                    self.unread_notes.borrow_mut().push(Left {
                        thing: Thing::Record(RecordAt::Note(self.entries.note_of(&id))),
                        why: format!(
                            "a run that was cut short says there what it had begun to lay, and \
                             that can't be read, so all of it stays: {why}. A newer rwv may \
                             read it; else the file can be deleted"
                        ),
                    });
                }
            }
            let _ = self.effects.make("release", |by| disk::release(by, claim));
        }
    }

    /// The note goes once nothing is left of what it tells. A run that lives knows
    /// what it had `claimed`.
    fn clear_what_was_laid(&self, id: &str, claimed: Option<&[Aside]>) -> Result<(), String> {
        let text = match std::fs::read(self.entries.note_of(id)) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("{e:#}")),
        };
        let note: Note = serde_json::from_slice(&text).map_err(|e| format!("{e:#}"))?;
        if note.version != VERSION {
            return Err(format!("it's of version {}", note.version));
        }
        let is_gone = note.root != self.entries.root || self.clear_all_of(id, &note, claimed);
        if is_gone {
            self.forget_what_was_laid(id);
        }
        Ok(())
    }

    /// An entry that ends does so while it still stands: alone, the note would wait for
    /// folders that the entry knows never to come.
    pub(super) fn forget_what_was_laid(&self, id: &str) {
        let file = self.entries.note_of(id);
        if !matches!(disk::exists(&file), Ok(false)) {
            let _ = self
                .effects
                .make("forget what was laid", |by| disk::clear(by, &file));
        }
    }

    /// Whether nothing is left. A folder on a disk that isn't there may come back,
    /// where it isn't known that it was never `claimed`, and in a store that can't be
    /// read may be something, where it isn't known that it was never asked.
    fn clear_all_of(&self, id: &str, note: &Note, claimed: Option<&[Aside]>) -> bool {
        let asides = note.beside.iter().map(|at| Aside::within(at, id));
        let (free, others): (Vec<_>, Vec<_>) =
            asides.partition(|aside| match disk::is_gone(&aside.dir) {
                Ok(is_gone) => is_gone || self.has_claimed(aside),
                Err(_) => claimed.is_some_and(|claimed| !claimed.contains(aside)),
            });
        let places = free
            .iter()
            .map(|aside| CanonicalPath::of(&aside.new_texts()));
        let places: Vec<_> = places.collect();
        let mut is_all = others.is_empty();
        let laid_in = self.laid_in.borrow();
        let may_have =
            |store: &&PathBuf| claimed.is_none() || laid_in.contains(&StoreAt(store.to_path_buf()));
        for store in note.stores.iter().filter(may_have) {
            let at = StoreAt(store.clone());
            if claimed.is_none() {
                is_all &= self.clear_blank_in(&at);
            }
            match self.writer.untouched.waiting_in(&at) {
                Ok(waiting) => {
                    for (record, lies) in waiting {
                        let at = CanonicalPath::of(&lies);
                        if places.iter().any(|place| place.contains(&at)) {
                            let deleted =
                                self.delete_lying("delete the checkout", &lies, Some(&record));
                            is_all &= deleted.is_ok();
                        }
                    }
                }
                Err(_) => is_all &= matches!(disk::is_gone(store), Ok(true)),
            }
        }
        for aside in free {
            if !matches!(disk::exists(&aside.dir), Ok(false)) {
                self.clear_aside(&aside);
                let mut laid = [aside.new_texts(), aside.going()].into_iter();
                is_all &= laid.all(|laid| matches!(disk::exists(&laid), Ok(false)));
            }
        }
        is_all
    }

    /// Whether no record is left there that lost to a power cut all that leads from it.
    /// Nobody can read the store until it's gone, and git leaves it, for it's locked.
    fn clear_blank_in(&self, store: &StoreAt) -> bool {
        let mut is_all = true;
        for record in self.writer.untouched.blank_in(store).unwrap_or_default() {
            let deleted = self
                .effects
                .make("delete the checkout", |by| disk::delete_record(by, &record));
            is_all &= deleted.is_ok();
        }
        is_all
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_spelling::native_relative;
    use crate::plan::back::WhyNotBack;
    use crate::plan::linked::{NewCheckout, On};
    use crate::plan::{Change, Content, FileAt, NoneBack, Plan};
    use crate::vcs::WriteBit;
    use crate::whose::change::{CheckoutAt, EntryAt, PathAt, RootAt};
    use crate::writer::effects::SeesEach;
    use crate::writer::on_disk::sample::{git, made, text, Side, Weave};
    use crate::writer::{Ended, NotWritten, Way, Went, Writer};
    use std::cell::Cell;

    /// Does `deed` before each effect, by its name.
    struct Before<F: Fn(&str)>(F);

    impl<F: Fn(&str)> SeesEach for Before<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {}
    }

    /// A checkout of each of `clones` in the folder `root`.
    fn makes(weave: &Weave, root: &str, clones: &[&str]) -> Plan {
        weave.plan(|draft| {
            for clone in clones {
                let head = git(&weave.dir.join(clone), &["rev-parse", "HEAD"]);
                let head = crate::vcs::CommitId::parse(&head).unwrap();
                draft.makes_checkout(NewCheckout {
                    at: CheckoutAt(weave.dir.join(native_relative(root)).join(clone)),
                    on: On::None(weave.store(clone), head),
                    bit: WriteBit::ReadOnly,
                    submodules: false,
                });
            }
        })
    }

    fn write(weave: &Weave, plan: &Plan) -> (Option<Ended>, Vec<Left>, Vec<Ended>) {
        let Went {
            before, left, this, ..
        } = weave.writer().write(plan, &weave.typed("write"));
        (this.unwrap(), left, before)
    }

    /// Stop `plan` before its `nth` effect of that name, as a kill would.
    fn cut_short(weave: &Weave, plan: &Plan, what: &str, nth: usize) {
        let to_come = Cell::new(nth);
        let dies = Before(|of: &str| {
            to_come.set(to_come.get() - usize::from(of == what));
            if to_come.get() == 0 {
                std::panic::resume_unwind(Box::new("killed"));
            }
        });
        let writer = weave.watched(&dies);
        let write = || writer.write(plan, &weave.typed("write"));
        let write = std::panic::catch_unwind(std::panic::AssertUnwindSafe(write));
        assert!(write.is_err(), "it got through: {what}");
    }

    fn records(weave: &Weave) -> [String; 2] {
        let list = ["worktree", "list", "--porcelain"];
        ["b", "keeps"].map(|clone| git(&weave.dir.join(clone), &list))
    }

    fn waiting(weave: &Weave) -> usize {
        records(weave).concat().matches("/.rwv-").count()
    }

    fn asides_in(folder: &Path) -> Vec<PathBuf> {
        let all = Aside::all_in(folder).into_iter();
        all.map(|(aside, _)| aside.dir).collect()
    }

    /// Written in the store that every other run here writes in too.
    fn a_file_and_a_line(weave: &Weave) -> Plan {
        weave.plan(|draft| {
            draft.writes(weave.file("made"), text("made"));
            draft.excludes(weave.line("a", "made/"), true);
        })
    }

    const MOMENTS: [(&str, usize); 8] = [
        ("note what it lays", 1),
        ("make a folder aside", 1),
        ("have the store keep a new checkout", 1),
        ("write its files", 1),
        ("write its files", 2),
        ("have it whole", 1),
        ("claim", 1),
        ("write the entry", 1),
    ];

    /// A workweave stands beside its primary, and not below it.
    #[test]
    fn what_a_killed_run_had_laid_goes_with_the_next_command_whatever_that_writes() {
        let at_any = MOMENTS.map(|moment| ("../beside", moment, "a file"));
        let laying = ("write its files", 2);
        let by_another = [
            ("fresh", laying, "a file"),
            ("fresh", laying, "elsewhere"),
            ("../beside", laying, "elsewhere"),
            ("../beside", laying, "the same"),
        ];
        for (root, (what, nth), next) in at_any.into_iter().chain(by_another) {
            let (_dir, weave) = made();
            let stood = records(&weave);
            let plan = makes(&weave, root, &["b", "keeps"]);
            cut_short(&weave, &plan, what, nth);
            let next_plan = match next {
                "the same" => plan,
                "a file" => a_file_and_a_line(&weave),
                _ => makes(&weave, "else/where", &["b"]),
            };
            let (_, left, _) = write(&weave, &next_plan);
            let at = format!("{root}, before {what} {nth}, then {next}");
            assert_eq!(left, [], "{at}");
            assert_eq!(waiting(&weave), 0, "{at}: {:?}", records(&weave));
            if next == "a file" {
                assert_eq!(records(&weave), stood, "{at}");
            }
            let beside = weave.dir.join(root);
            let beside = asides_in(beside.parent().unwrap());
            assert_eq!(beside, Vec::<PathBuf>::new(), "{at}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
        }
    }

    /// The first try has the store forget the checkout, and nothing leads to it then.
    #[cfg(unix)]
    #[test]
    fn what_could_not_be_deleted_of_a_killed_run_keeps_its_note_until_it_can() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |at: &Path, mode| {
            std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let (_dir, weave) = made();
        let plan = makes(&weave, "../beside", &["b"]);
        cut_short(&weave, &plan, "have it whole", 1);
        let aside = asides_in(weave.dir.parent().unwrap()).remove(0);
        let going = aside.join("going");
        let closes = Before(|of: &str| {
            if of == "delete the checkout" {
                mode(&going, 0o500);
            }
        });
        let next = a_file_and_a_line(&weave);
        let writer = weave.watched(&closes);
        writer.write(&next, &weave.typed("write")).this.unwrap();
        if !going.exists() {
            return crate::report_skip("this user deletes in a folder closed to writing");
        }
        assert_eq!(waiting(&weave), 0);
        write(&weave, &makes(&weave, "else/where", &["keeps"]));
        assert_eq!(notes(&weave).len(), 1);
        mode(&going, 0o700);
        write(&weave, &makes(&weave, "else/there", &["keeps"]));
        assert_eq!(notes(&weave), Vec::<PathBuf>::new());
        assert!(!aside.exists());
    }

    #[test]
    fn what_a_run_that_lives_lays_stays_while_others_write() {
        for (what, nth) in MOMENTS {
            let (_dir, weave) = made();
            let plan = makes(&weave, "../beside", &["b", "keeps"]);
            let to_come = Cell::new(nth);
            let others = Before(|of: &str| {
                // What is claimed another would wait for.
                if of == what && to_come.replace(to_come.get().saturating_sub(1)) == 1 {
                    let waits = waiting(&weave);
                    if what != "write the entry" {
                        write(&weave, &a_file_and_a_line(&weave));
                    }
                    assert_eq!(waiting(&weave), waits, "{what}");
                }
            });
            let writer = weave.watched(&others);
            writer.write(&plan, &weave.typed("write")).this.unwrap();
            assert_eq!(to_come.get(), 0, "{what}");
            let sides = weave.sides_of(plan.changes());
            assert_eq!(sides, [Side::To, Side::To], "{what}");
            assert_eq!(waiting(&weave), 0);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn what_waits_for_the_entry_of_another_weave_stays_whoever_lays_beside_it() {
        for what in ["write its files", "bring the checkout to its place"] {
            let dir = crate::tempdir().unwrap();
            let [first, other] =
                ["first", "other"].map(|name| Weave::make(&dir.path().join(name), &[]));
            let plan = makes(&first, "../of-first", &["b", "keeps"]);
            cut_short(&first, &plan, what, 1);
            let waits = waiting(&first);
            assert!(waits > 0);
            write(&other, &makes(&other, "../of-other", &["b"]));
            assert_eq!(waiting(&first), waits, "{what}");
            assert_eq!(asides_in(dir.path()).len(), 1, "{what}");
            let (_, _, before) = write(&first, &a_file_and_a_line(&first));
            let has_an_entry = what != "write its files";
            assert_eq!(before.len(), usize::from(has_an_entry), "{what}");
            let side = if has_an_entry { Side::To } else { Side::From };
            assert_eq!(
                first.sides_of(plan.changes()),
                [side.clone(), side],
                "{what}"
            );
            assert_eq!(waiting(&first), 0, "{what}");
            assert_eq!(asides_in(dir.path()), Vec::<PathBuf>::new(), "{what}");
            assert_eq!(first.left_by_rwv(), Vec::<PathBuf>::new(), "{what}");
        }
    }

    /// Whose first command comes while it goes, and who calls it nobody's.
    #[test]
    fn what_goes_aside_in_another_weave_is_left_alone_and_not_named() {
        for what in [
            "make a folder for what goes",
            "move the checkout aside",
            "lead a checkout and its record to each other",
        ] {
            let dir = crate::tempdir().unwrap();
            let [first, other] =
                ["first", "other"].map(|name| Weave::make(&dir.path().join(name), &[]));
            write(&first, &makes(&first, "../of-first", &["b", "keeps"]));
            let kept = first.writer().finished(&first.store("a")).unwrap();
            let undo = first.writer().taking_back(kept[0].as_ref().unwrap());
            let undo = undo.unwrap().unwrap();
            let to_come = Cell::new(true);
            let others = Before(|of: &str| {
                if of == what && to_come.replace(false) {
                    let (ended, ..) = write(&other, &makes(&other, "../of-other", &["b"]));
                    assert_eq!(ended.unwrap().still_aside, Vec::<PathBuf>::new(), "{what}");
                }
            });
            let went = first.watched(&others).write(&undo, &first.typed("undo"));
            assert_eq!(went.this.unwrap().unwrap().way, Way::On, "{what}");
            assert!(!to_come.get());
            assert!(!dir.path().join("of-first").exists(), "{what}");
            assert!(dir.path().join("of-other/b/f").is_file(), "{what}");
            assert_eq!(asides_in(dir.path()), Vec::<PathBuf>::new(), "{what}");
        }
    }

    /// What a kill leaves has either what it's of or nothing in it at all.
    #[test]
    fn beside_the_weave_only_what_says_that_it_is_of_this_one_goes_and_below_it_all() {
        let (dir, weave) = made();
        let writer = weave.writer();
        let ours = writer.root.as_path();
        let of = |root: &Path| format!("# {}\n/*\n", serde_json::to_string(root).unwrap());
        let says = [
            Some(of(ours)),
            Some(of(&ours.with_file_name("another"))),
            Some(of(ours)[..5].to_owned()),
            Some(String::new()),
            None,
        ];
        for (n, says) in says.iter().enumerate() {
            for (folder, root) in [(dir.path(), "../beside"), (&weave.dir, "fresh")] {
                let lies = folder.join(format!(".rwv-000000000000{n}-0badcafe"));
                std::fs::create_dir_all(lies.join("new/x")).unwrap();
                std::fs::write(lies.join("new/x/waits"), "waits").unwrap();
                if let Some(says) = says {
                    std::fs::write(lies.join(".gitignore"), says).unwrap();
                }
                write(&weave, &makes(&weave, &format!("{root}{n}"), &["b"]));
                let goes = folder == weave.dir || n == 0;
                assert_eq!(!lies.exists(), goes, "{says:?} in {}", folder.display());
                assert_eq!(lies.join("new/x/waits").exists(), !goes);
            }
        }
    }

    /// A marker, two links and no checkout but those of `clones`.
    fn a_root(weave: &Weave, root: &str, clones: &[&str]) -> Plan {
        let checkouts = makes(weave, root, clones);
        let root = weave.dir.join(root);
        let marker = crate::workspace::WorkweaveMarker::path_in(&root);
        let marker = FileAt::Own(marker.only_rwv_writes().unwrap());
        weave.plan(|draft| {
            draft.writes(marker.clone(), text("{}"));
            for name in ["link", "in/link"] {
                let at = FileAt::AtRoot(EntryAt {
                    root: RootAt(root.clone()),
                    name: name.to_owned(),
                });
                draft.writes(at, Some(Content::Link("b/f".into())));
            }
            for change in checkouts.changes() {
                let Change::Linked(it) = change else { continue };
                draft.makes_checkout(NewCheckout {
                    at: it.sides.at.clone(),
                    on: On::None(it.store.clone(), it.on().commit.clone()),
                    bit: it.bit,
                    submodules: false,
                });
            }
        })
    }

    /// Whatever a person puts there while it's on its way stays as it is, and so does
    /// a root they made, though all the rest goes again.
    #[test]
    fn nothing_is_written_over_in_a_root_that_came_to_stand_and_it_stays() {
        let moments = [
            "say that it lays",
            "write the entry",
            "put it in its place",
            "bring the checkout to its place",
        ];
        for moment in moments {
            for theirs in [None, Some("theirs"), Some("link")] {
                let (_dir, weave) = made();
                let root = weave.dir.with_file_name("beside");
                let plan = a_root(&weave, "../beside", &["b", "keeps"]);
                let (to_come, is_theirs) = (Cell::new(true), Cell::new(false));
                let person = Before(|what: &str| {
                    if what == moment && to_come.replace(false) {
                        is_theirs.set(std::fs::create_dir(&root).is_ok());
                        if let Some(name) = theirs {
                            let _ = std::fs::remove_file(root.join(name));
                            std::fs::write(root.join(name), "theirs").unwrap();
                        }
                    }
                });
                let went = weave
                    .watched(&person)
                    .write(&plan, &weave.typed("write"))
                    .this;
                let at = format!("before {moment}, {theirs:?}");
                // Once it stands it's a link of rwv's that they put theirs over.
                let in_the_way = theirs == Some("link") && moment != moments[3];
                assert_eq!(went.is_err(), in_the_way, "{at}: {went:?}");
                if went.is_ok() {
                    let kept = weave.writer().finished(&weave.store("a")).unwrap();
                    let undo = weave.writer().taking_back(kept[0].as_ref().unwrap());
                    let undo = undo.unwrap();
                    if theirs == Some("link") {
                        let NoneBack::For(not_back) = undo.unwrap_err() else {
                            panic!("{at}");
                        };
                        assert_eq!(not_back[0].why, WhyNotBack::Changed, "{at}");
                        let text = std::fs::read_to_string(root.join("link")).unwrap();
                        assert_eq!(text, "theirs", "{at}");
                        continue;
                    }
                    let undo = weave.writer().write(&undo.unwrap(), &weave.typed("undo"));
                    undo.this.unwrap();
                }
                let stays = is_theirs.get() || theirs.is_some();
                assert_eq!(root.exists(), stays, "{at}");
                let all = root.read_dir().into_iter().flatten().flatten();
                let all: Vec<_> = all.map(|one| one.file_name()).collect();
                assert_eq!(all, Vec::from_iter(theirs), "{at}");
                if let Some(name) = theirs {
                    let text = std::fs::read_to_string(root.join(name)).unwrap();
                    assert_eq!(text, "theirs", "{at}");
                }
                assert_eq!(waiting(&weave), 0, "{at}");
                let beside = asides_in(root.parent().unwrap());
                assert_eq!(beside, Vec::<PathBuf>::new(), "{at}");
                assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
            }
        }
    }

    /// Git takes an empty folder for a checkout too.
    #[test]
    fn an_empty_root_that_is_there_is_taken_and_outlives_an_undo() {
        let (_dir, weave) = made();
        let root = weave.dir.with_file_name("beside");
        std::fs::create_dir(&root).unwrap();
        write(&weave, &a_root(&weave, "../beside", &["b", "keeps"]));
        assert!(root.join("keeps/f").is_file() || root.join("keeps/.git").is_file());
        assert_eq!(
            std::fs::read_link(root.join("in/link")).unwrap(),
            Path::new("b/f")
        );
        let kept = weave.writer().finished(&weave.store("a")).unwrap();
        let undo = weave.writer().taking_back(kept[0].as_ref().unwrap());
        write(&weave, &undo.unwrap().unwrap());
        assert_eq!(root.read_dir().unwrap().count(), 0);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    /// Whoever types rwv in it from then on is in the weave that has the entry.
    #[test]
    fn a_root_has_its_marker_before_the_first_checkout_comes() {
        let (_dir, weave) = made();
        let marker = weave.dir.with_file_name("beside").join(".rwv-workweave");
        let seen = Cell::new(0);
        let looks = Before(|what: &str| {
            if what == "bring the checkout to its place" {
                assert!(marker.is_file());
                seen.set(seen.get() + 1);
            }
        });
        let plan = a_root(&weave, "../beside", &["b", "keeps"]);
        let went = weave.watched(&looks).write(&plan, &weave.typed("write"));
        went.this.unwrap();
        assert_eq!(seen.get(), 2);
    }

    /// Without a checkout no store has a record that leads there.
    #[test]
    fn a_root_without_a_checkout_that_a_kill_cut_off_goes_with_its_own_weaves_next_command() {
        for what in ["lay a text aside", "have it whole", "put it in its place"] {
            let dir = crate::tempdir().unwrap();
            let [first, other] =
                ["first", "other"].map(|name| Weave::make(&dir.path().join(name), &[]));
            cut_short(&first, &a_root(&first, "../of-first", &[]), what, 1);
            write(&other, &a_root(&other, "../of-other", &[]));
            assert_eq!(asides_in(dir.path()).len(), 1, "{what}");
            write(&first, &a_file_and_a_line(&first));
            assert_eq!(asides_in(dir.path()), Vec::<PathBuf>::new(), "{what}");
            let came = dir.path().join("of-first/in/link").is_symlink();
            assert_eq!(came, what == "put it in its place");
            assert_eq!(dir.path().join("of-first").exists(), came);
            assert_eq!(first.left_by_rwv(), Vec::<PathBuf>::new(), "{what}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_of_a_weave_clears_nothing_by_the_note_of_the_first() {
        let all_below = |dir: &Path| {
            let files = crate::writer::on_disk::sample::below(dir).into_iter();
            let texts = files.map(|at| (at.clone(), std::fs::read(at).ok()));
            texts.collect::<Vec<_>>()
        };
        for root in ["fresh", "../beside"] {
            let dir = crate::tempdir().unwrap();
            let first = Weave::make(&dir.path().join("in/first"), &[]);
            let plan = makes(&first, root, &["b", "keeps"]);
            cut_short(&first, &plan, "claim", 1);
            let copy = Weave {
                dir: dir.path().join("copy"),
            };
            let cp = crate::test_env::command("cp")
                .arg("-Rp")
                .args([&first.dir, &copy.dir])
                .status();
            assert!(cp.unwrap().success());
            copy.link_member();
            let stood = all_below(&dir.path().join("in"));
            let recorded = waiting(&copy);
            write(&copy, &a_file_and_a_line(&copy));
            assert!(all_below(&dir.path().join("in")) == stood, "{root}");
            assert_eq!(waiting(&copy), recorded, "{root}");
            assert_eq!(notes(&copy), Vec::<PathBuf>::new(), "{root}");
            write(&first, &a_file_and_a_line(&first));
            assert_eq!(waiting(&first), 0, "{root}");
        }
    }

    fn notes(weave: &Weave) -> Vec<PathBuf> {
        let dir = weave.dir.join(crate::writer::entry::DIR);
        let mut all = crate::writer::on_disk::sample::below(&dir);
        all.retain(|file| laid_by(file).is_some());
        all
    }

    #[test]
    fn a_note_that_cannot_be_read_is_named_and_stops_nobody() {
        let of_a_newer = |text: &str| text.replace("\"version\": 1", "\"version\": 2");
        let cut_off = |text: &str| text[..text.len() / 2].to_owned();
        let with_more = |text: &str| text.replacen('{', "{ \"more\": 1,", 1);
        for spoilt in [&of_a_newer as &dyn Fn(&str) -> String, &cut_off, &with_more] {
            let (_dir, weave) = made();
            let plan = makes(&weave, "../beside", &["b"]);
            cut_short(&weave, &plan, "write its files", 1);
            let mut note = notes(&weave);
            note.retain(|file| file.extension().is_some_and(|of| of == LAYS));
            let note = note.remove(0);
            let text = std::fs::read_to_string(&note).unwrap();
            assert_ne!(spoilt(&text), text);
            std::fs::write(&note, spoilt(&text)).unwrap();
            for _ in 0..2 {
                let (ended, left, _) = write(&weave, &makes(&weave, "again", &["keeps"]));
                assert_eq!(ended.unwrap().way, Way::On);
                let [left] = &left[..] else {
                    panic!("{left:?}");
                };
                assert!(left.to_string().contains(note.to_str().unwrap()), "{left}");
                assert_eq!(waiting(&weave), 1);
                assert_eq!(std::fs::read_to_string(&note).unwrap(), spoilt(&text));
                std::fs::remove_dir_all(weave.dir.join("again")).unwrap();
            }
            std::fs::write(&note, &text).unwrap();
            let (_, left, _) = write(&weave, &a_file_and_a_line(&weave));
            assert_eq!(left, []);
            assert_eq!(waiting(&weave), 0);
        }
    }

    /// A HEAD may be all that leads to a commit of somebody's.
    #[test]
    fn a_record_that_lost_its_texts_goes_by_a_killed_runs_note_and_only_without_a_head() {
        for (has_note, has_head) in [(true, false), (true, true), (false, false)] {
            let (_dir, weave) = made();
            let plan = makes(&weave, "../beside", &["b"]);
            cut_short(&weave, &plan, "write its files", 1);
            let untouched = weave.writer().untouched;
            let (record, _) = untouched.waiting_in(&weave.store("b")).unwrap().remove(0);
            for name in ["gitdir", "HEAD", "commondir", "locked"] {
                if name != "HEAD" || !has_head {
                    std::fs::write(record.join(name), "").unwrap();
                }
            }
            if !has_note {
                notes(&weave)
                    .iter()
                    .for_each(|note| std::fs::remove_file(note).unwrap());
            }
            let is_gone = has_note && !has_head;
            let into_the_store = weave.plan(|draft| {
                draft.moves(weave.branch("b", "next"), Some(weave.commit("b", "two")));
            });
            let went = weave.writer().write(&into_the_store, &weave.typed("write"));
            assert_eq!(
                went.this.is_ok(),
                is_gone,
                "{has_note} {has_head}: {went:?}"
            );
            assert_eq!(record.exists(), !is_gone, "{has_note} {has_head}");
        }
    }

    /// A process that got the number of the one that was killed, as this one here,
    /// has no lock on it.
    #[test]
    fn a_run_lives_by_its_lock_and_not_by_its_number() {
        let (_dir, weave) = made();
        let plan = makes(&weave, "../beside", &["b"]);
        cut_short(&weave, &plan, "write its files", 1);
        let mut note = notes(&weave);
        note.retain(|file| file.extension().is_some_and(|of| of == LAYS));
        let claim = note[0].with_extension(CLAIM);
        std::fs::write(&claim, crate::liveness::holder_body()).unwrap();
        let held = crate::durable_file::claim(&claim).unwrap();
        write(&weave, &a_file_and_a_line(&weave));
        assert_eq!((waiting(&weave), notes(&weave).len()), (1, 2));
        held.release().unwrap();
        std::fs::write(&claim, crate::liveness::holder_body()).unwrap();
        write(&weave, &a_file_and_a_line(&weave));
        assert_eq!((waiting(&weave), notes(&weave).len()), (0, 0));
    }

    /// From the entry on there are both, until the run has let go of all.
    #[test]
    fn where_an_entry_stands_too_it_alone_says_what_becomes_of_what_was_laid() {
        for what in ["bring the checkout to its place", "forget what was laid"] {
            let (_dir, weave) = made();
            let plan = makes(&weave, "../beside", &["b", "keeps"]);
            cut_short(&weave, &plan, what, 1);
            assert_eq!(weave.entry_files().len(), 1);
            assert!(!notes(&weave).is_empty());
            let (_, left, before) = write(&weave, &a_file_and_a_line(&weave));
            assert_eq!((left, before.len()), (Vec::new(), 1), "{what}");
            let sides = weave.sides_of(plan.changes());
            assert_eq!(sides, [Side::To, Side::To], "{what}");
            assert_eq!(waiting(&weave), 0, "{what}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{what}");
        }
    }

    #[test]
    fn the_note_of_a_run_goes_with_its_entry_where_a_folder_it_was_to_lay_in_never_comes() {
        for by_word in [false, true] {
            let (_dir, weave) = made();
            let plan = makes(&weave, "far/off", &["b"]);
            cut_short(&weave, &plan, "bring the checkout to its place", 1);
            std::fs::remove_dir_all(weave.dir.join("b")).unwrap();
            if by_word {
                let id = weave.entry_files().remove(0);
                let id = id.file_stem().unwrap().to_str().unwrap().to_owned();
                weave.writer().end_by_word(&id).unwrap();
            } else {
                write(&weave, &a_file_and_a_line(&weave));
            }
            assert_eq!(notes(&weave), Vec::<PathBuf>::new(), "by word: {by_word}");
        }
    }

    /// A killed run may have had it on a disk that is away.
    #[test]
    fn a_folder_that_cannot_be_reached_keeps_the_note_of_a_killed_run_and_not_of_one_that_lives() {
        for is_killed in [false, true] {
            let (_dir, weave) = made();
            let away = weave.dir.join("not-there");
            let head = git(&weave.dir.join("b"), &["rev-parse", "HEAD"]);
            let plan = weave.plan(|draft| {
                draft.makes_checkout(NewCheckout {
                    at: CheckoutAt(weave.dir.join("beside")),
                    on: On::None(
                        weave.store("b"),
                        crate::vcs::CommitId::parse(&head).unwrap(),
                    ),
                    bit: WriteBit::ReadOnly,
                    submodules: false,
                });
                let at = PathAt {
                    checkout: CheckoutAt(away.clone()),
                    path: "note".into(),
                };
                draft.writes(FileAt::InCheckout(at), text("x"));
            });
            if is_killed {
                cut_short(&weave, &plan, "make a folder aside", 1);
                write(&weave, &a_file_and_a_line(&weave));
                let left = weave.left_by_rwv();
                assert!(left.len() == 1 && laid_by(&left[0]).is_some(), "{left:?}");
                std::fs::create_dir(&away).unwrap();
                write(&weave, &a_file_and_a_line(&weave));
            } else {
                let went = weave.writer().write(&plan, &weave.typed("write"));
                assert!(matches!(went.this, Err(NotWritten::Refused(_))));
            }
            let left = weave.left_by_rwv();
            assert_eq!(left, Vec::<PathBuf>::new(), "killed: {is_killed}");
        }
    }

    #[test]
    fn a_store_that_cannot_be_read_keeps_the_note_of_a_killed_run_and_not_of_one_that_lives() {
        for is_killed in [false, true] {
            let (_dir, weave) = made();
            let plan = makes(&weave, "../beside", &["b", "keeps"]);
            let record = weave.store("b").0.join("worktrees/unreadable");
            let garbles = Before(|what: &str| {
                if what == "make a folder aside" {
                    std::fs::create_dir_all(&record).unwrap();
                    std::fs::write(record.join("gitdir"), [0xff, 0, b'\n']).unwrap();
                    if is_killed {
                        std::panic::resume_unwind(Box::new("killed"));
                    }
                }
            });
            let stops = || record.exists();
            let writer = Writer {
                stopped: &stops,
                ..weave.watched(&garbles)
            };
            let write_it = || writer.write(&plan, &weave.typed("write")).this;
            let went = std::panic::catch_unwind(std::panic::AssertUnwindSafe(write_it));
            assert_eq!(went.is_err(), is_killed);
            assert!(!matches!(went, Ok(Ok(_))), "{went:?}");
            assert!(weave
                .writer()
                .untouched
                .waiting_in(&weave.store("b"))
                .is_err());
            write(&weave, &a_file_and_a_line(&weave));
            assert_eq!(notes(&weave).len(), usize::from(is_killed));
        }
    }

    /// Its claims are free as well.
    #[test]
    fn what_waits_for_an_entry_that_cannot_end_yet_stays_while_others_write() {
        let (_dir, weave) = made();
        let plan = makes(&weave, "../beside", &["b", "keeps"]);
        cut_short(&weave, &plan, "bring the checkout to its place", 1);
        let (store, away) = (weave.store("b").0, weave.dir.join("away"));
        std::fs::rename(&store, &away).unwrap();
        std::fs::write(&store, "leads nowhere").unwrap();
        let elsewhere = weave.plan(|draft| {
            draft.moves(weave.branch("c", "moves"), Some(weave.commit("c", "two")));
        });
        let mut typed = weave.typed("elsewhere");
        typed.kept_in = Some(weave.store("c"));
        let went = weave.writer().write(&elsewhere, &typed);
        std::fs::remove_file(&store).unwrap();
        std::fs::rename(&away, &store).unwrap();
        assert_eq!(went.this.unwrap().unwrap().way, Way::On);
        assert_eq!((went.before.len(), went.left), (0, Vec::new()));
        assert_eq!(waiting(&weave), 2);
        let (_, _, before) = write(&weave, &a_file_and_a_line(&weave));
        assert_eq!(before.len(), 1);
        assert_eq!(weave.sides_of(plan.changes()), [Side::To, Side::To]);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }
}
