//! Parts of a file that a person writes in too. All that a run changes in one
//! file is one writing of it: the text that stands is taken aside, and one that
//! differs from it in those parts alone is put in its place. What a person
//! wrote in the rest of it before that is in what was taken, and so in the new
//! one.
//!
//! A file of git's own goes git's way, and is never taken from its place.
//!
//! While the new text still lies aside and nothing stands, what was taken a
//! moment ago goes back before anything else is done. Else `old/` has the text
//! from before the run's own writing, by which that is told from anybody
//! else's, so what the way back takes lies apart from it.

use super::aside::Aside;
use super::gits_file::GitsFile;
use super::{disk, Became, Run, Stands, Way};
use crate::plan::part::{part_in, text_at, with_line, FileThen, OfPart, PartAt};
use crate::plan::region::with_region;
use crate::plan::Bytes;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// How often a file that is written while it's being changed is looked at anew.
const TRIES: usize = 5;

/// One file with what is to change in it.
pub(super) struct Whole<'c> {
    at: PathBuf,
    new: PathBuf,
    old: PathBuf,
    /// The text the new one was made from.
    was: PathBuf,
    /// What the way back took.
    back: PathBuf,
    of_git: Option<GitsFile>,
    parts: Vec<(usize, &'c OfPart)>,
}

struct Laid {
    made_from: Option<Vec<u8>>,
    text: Vec<u8>,
}

impl<'c> Whole<'c> {
    fn of(first: &(usize, &'c OfPart), at: PathBuf, id: &str) -> Self {
        let aside = Aside::beside(&at, id);
        let name = at.file_name().unwrap_or_default();
        let was = aside.texts_before().join(name);
        Self {
            back: disk::with_end(&was, ".back"),
            new: aside.new_texts().join(name),
            old: aside.old_texts().join(name),
            was,
            of_git: GitsFile::config(&first.1.sides.at, id),
            at,
            parts: Vec::new(),
        }
    }

    /// Each file once, with every part in it.
    pub(super) fn all(parts: &[(usize, &'c OfPart)], id: &str) -> Vec<Self> {
        let mut all: BTreeMap<PathBuf, Self> = BTreeMap::new();
        for one in parts {
            let at = one.1.sides.at.file();
            let whole = all
                .entry(at.clone())
                .or_insert_with(|| Self::of(one, at, id));
            whole.parts.push(*one);
        }
        all.into_values().collect()
    }

    /// Which of the entry's changes are in it.
    pub(super) fn changes(&self) -> impl Iterator<Item = usize> + '_ {
        self.parts.iter().map(|(n, _)| *n)
    }

    pub(super) fn each(&self) -> impl Iterator<Item = (usize, &'c OfPart)> + '_ {
        self.parts.iter().copied()
    }

    pub(super) fn aside(&self, id: &str) -> Aside {
        Aside::beside(&self.at, id)
    }

    fn named(&self, why: impl std::fmt::Display) -> String {
        format!("{}: {why}", self.at.display())
    }

    /// Whether an empty text at `taken` says that nothing stood.
    fn says_none_stood(&self, taken: &Path) -> Result<bool, String> {
        Ok(self.no_file_stood() && text_at(taken)?.is_none_or(|text| text.is_empty()))
    }

    fn no_file_stood(&self) -> bool {
        self.parts
            .iter()
            .any(|(_, it)| it.file == FileThen::WasNone)
    }
}

fn stands(at: &Path) -> Result<bool, String> {
    disk::exists(at).map_err(|e| format!("{e:#}"))
}

impl Run<'_, '_> {
    fn part_in(&self, file: &Path, at: &PartAt) -> Result<Option<Vec<Bytes>>, String> {
        part_in(self.writer.config, file, at)
    }

    /// Where what was taken lies that the new text has not come to stand for yet,
    /// whatever somebody put there meanwhile. A deletion of a person's after it came
    /// to stand leaves none.
    fn taken<'w>(&self, whole: &'w Whole<'_>) -> Result<Option<&'w Path>, String> {
        let is_empty = !stands(&whole.at)?;
        if !stands(&whole.new)? || (whole.of_git.is_some() && !is_empty) {
            return Ok(None);
        }
        if stands(&whole.back)? {
            return Ok(Some(&whole.back));
        }
        if !stands(&whole.old)? {
            return Ok(None);
        }
        // The way back lays its new text while `old/` is still full.
        let mut goes_on = is_empty;
        for (_, it) in &whole.parts {
            goes_on = goes_on || self.is_from(it, &whole.was)?;
        }
        Ok(goes_on.then_some(&whole.old))
    }

    pub(super) fn part_taken_to(&self, it: &OfPart, id: &str) -> Option<PathBuf> {
        let whole = Whole::all(&[(0, it)], id).remove(0);
        let taken = self.taken(&whole).ok().flatten()?;
        let is_one = whole.says_none_stood(taken) == Ok(false);
        is_one.then(|| taken.to_path_buf())
    }

    fn is_from(&self, it: &OfPart, text: &Path) -> Result<bool, String> {
        let part = self.part_in(text, &it.sides.at)?;
        Ok(part.as_ref() == Some(&it.sides.from))
    }

    pub(super) fn part_stands(&self, it: &OfPart, id: &str) -> Result<Stands, String> {
        let sides = &it.sides;
        let whole = Whole::all(&[(0, it)], id).remove(0);
        if let Some(taken) = self.taken(&whole)? {
            if !stands(&whole.at)? {
                return Ok(Stands::Between);
            }
            if !whole.says_none_stood(taken)? {
                return Ok(Stands::Theirs("something came to stand there".to_owned()));
            }
        }
        let now = self.part_in(&whole.at, &sides.at)?;
        // Git's file is copied to `old/` before the new one moves over it. The
        // way back lays a new one too, but makes that from the run's own.
        let waits = stands(&whole.new)? && stands(&whole.was)? && self.is_from(it, &whole.was)?;
        let ours = !waits && stands(&whole.old)? && self.is_from(it, &whole.old)?;
        let is_put = ours && !stands(&whole.new)? && !stands(&whole.back)?;
        Ok(match now {
            Some(now) if now == sides.to => Stands::To { ours },
            Some(now) if now == sides.from && !is_put => Stands::From,
            _ if ours => Stands::Beyond,
            _ => Stands::Theirs("it was changed".to_owned()),
        })
    }

    /// A clone made from a template that has none has no `info/`.
    pub(super) fn make_its_folder(&self, whole: &Whole<'_>) -> Result<(), String> {
        let folder = whole.at.parent().unwrap_or(Path::new(""));
        if stands(folder)? {
            return Ok(());
        }
        let made = self.effects.make("make the folder it is in", |by| {
            disk::make_folder(by, folder)
        });
        made.map_err(|e| whole.named(format!("{e:#}")))
    }

    /// Lay what `whole` would be as it stands now, so that a full disk or a
    /// text git can't read says so before anything is claimed.
    pub(super) fn try_parts(&self, whole: &Whole<'_>) -> Result<(), String> {
        let text = text_at(&whole.at).map_err(|why| whole.named(why))?;
        let mut parts = Vec::new();
        for one in &whole.parts {
            let sides = &one.1.sides;
            if self.part_in(&whole.at, &sides.at)?.as_ref() == Some(&sides.from) {
                parts.push(*one);
            }
        }
        let laid = self.lay_changed(whole, text, Way::On, &parts);
        laid.map(drop).map_err(|why| whole.named(why))
    }

    /// Bring every part of `whole` to the side `way` leads to. Where one can't
    /// be, that is told of it, and unless `leaves_some` nothing is written.
    pub(super) fn bring_parts(
        &self,
        whole: &Whole<'_>,
        id: &str,
        way: Way,
        leaves_some: bool,
    ) -> Result<Vec<(usize, Became)>, String> {
        let aside = whole.aside(id);
        if !aside.is_whole() {
            self.fill(&aside)
                .and_then(|()| self.finish(&aside))
                .map_err(|why| whole.named(why))?;
        }
        for _ in 0..TRIES {
            self.put_back_what_was_taken(whole)?;
            let stands = text_at(&whole.at).map_err(|why| whole.named(why))?;
            let (mut to_do, mut told) = (Vec::new(), Vec::new());
            for (n, it) in &whole.parts {
                let (goes, comes) = sides(it, way);
                let now = self.part_in(&whole.at, &it.sides.at)?;
                match now {
                    Some(now) if now == *comes => told.push((*n, Became::AlreadySo)),
                    Some(now) if now == *goes => to_do.push((*n, *it)),
                    _ if leaves_some => {
                        let why = format!("{} was changed in between", it.sides.at.thing());
                        told.push((*n, Became::Left(why)));
                    }
                    _ => return Err(format!("{} was changed in between", it.sides.at.thing())),
                }
            }
            if to_do.is_empty() {
                return Ok(told);
            }
            let laid = self
                .lay_changed(whole, stands, way, &to_do)
                .map_err(|why| whole.named(why))?;
            if let Some(file) = &whole.of_git {
                file.lock(&self.effects).map_err(|why| whole.named(why))?;
            }
            let put = self.put_changed(whole, &laid, way);
            if let Some(file) = &whole.of_git {
                file.unlock(&self.effects);
            }
            if put.map_err(|why| whole.named(why))? {
                told.extend(to_do.iter().map(|(n, _)| (*n, Became::Written)));
                return Ok(told);
            }
        }
        Err(whole.named("somebody goes on writing it"))
    }

    /// Lay the text that is to stand, made from `stands`, and `stands` itself.
    fn lay_changed(
        &self,
        whole: &Whole<'_>,
        made_from: Option<Vec<u8>>,
        way: Way,
        parts: &[(usize, &OfPart)],
    ) -> Result<Laid, String> {
        let text = made_from.as_deref();
        self.effects
            .make("lay a copy aside", |by| {
                disk::lay_copy(by, &whole.was, &whole.new, text)
            })
            .map_err(|e| format!("{e:#}"))?;
        for (_, it) in parts {
            let (goes, comes) = sides(it, way);
            match &it.sides.at {
                PartAt::Config(at) => self.effects.make("change a value in the copy", |by| {
                    let config = self.writer.config;
                    let set = config.set_values(by, &whole.new, &at.key, comes);
                    set.map_err(|e| format!("{e:#}"))
                })?,
                PartAt::Excluded(at) => {
                    self.edit_copy(whole, |text| {
                        Ok(with_line(text, &at.line, !comes.is_empty()))
                    })?;
                }
                PartAt::Region(_) => {
                    self.edit_copy(whole, |text| with_region(text, goes, comes))?;
                }
            }
        }
        let text = std::fs::read(&whole.new).map_err(|e| format!("{e:#}"))?;
        Ok(Laid { made_from, text })
    }

    fn edit_copy(
        &self,
        whole: &Whole<'_>,
        edited: impl FnOnce(&[u8]) -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        let text = edited(&text_at(&whole.new)?.unwrap_or_default())?;
        let made = self.effects.make("change lines in the copy", |by| {
            disk::write_copy(by, &whole.new, &text)
        });
        made.map_err(|e| format!("{e:#}"))
    }

    /// Whether the new text stands. Where what was taken isn't what that was
    /// made from it's in its place again, and the new one is out of date. So it
    /// is where a git that outlived its rwv wrote it once more.
    fn put_changed(&self, whole: &Whole<'_>, laid: &Laid, way: Way) -> Result<bool, String> {
        let aside = match way {
            Way::On => &whole.old,
            Way::Back | Way::Neither => &whole.back,
        };
        let said = |e: std::io::Error| format!("{e:#}");
        let new = std::fs::read(&whole.new).map_err(said)?;
        if new != laid.text {
            return Ok(false);
        }
        if let (Some(file), Some(made_from)) = (&whole.of_git, &laid.made_from) {
            let is_still = || Ok(text_at(&whole.at)?.as_ref() == Some(made_from));
            let texts = [&whole.new, &whole.was, aside].map(PathBuf::as_path);
            return file.put_over(&self.effects, is_still, texts);
        }
        self.effects
            .make("take the text aside", |by| {
                disk::take_text(by, &whole.at, aside)
            })
            .map_err(said)?;
        let taken = std::fs::read(aside).map_err(said)?;
        if taken != laid.made_from.as_deref().unwrap_or_default() {
            self.put_back_what_was_taken(whole)?;
            return Ok(false);
        }
        if whole.no_file_stood() && new.is_empty() {
            self.clear_if_there(&whole.new).map_err(said)?;
            return Ok(true);
        }
        let went = laid.made_from.is_some().then_some(aside.as_path());
        self.effects.make("put the text in its place", |by| {
            disk::put(by, &whole.new, &whole.at, went)
        })?;
        Ok(true)
    }

    fn put_back_what_was_taken(&self, whole: &Whole<'_>) -> Result<(), String> {
        let Some(taken) = self.taken(whole)? else {
            return Ok(());
        };
        if whole.says_none_stood(taken)? {
            let cleared = self.clear_if_there(taken);
            return cleared.map_err(|e| whole.named(format!("{e:#}")));
        }
        let back = self.effects.make("put back what was taken", |by| {
            disk::put(by, taken, &whole.at, None)
        });
        back.map_err(|why| whole.named(why))
    }

    /// Remove what lies aside for `whole`, and answer each text that was
    /// taken and didn't go on into the file nor stands there again, and `old/`'s
    /// where it `keeps_old`.
    pub(super) fn empty_parts_aside(&self, whole: &Whole<'_>, keeps_old: bool) -> Vec<PathBuf> {
        if let Some(file) = &whole.of_git {
            file.unlock(&self.effects);
        }
        let is_put = matches!(disk::exists(&whole.new), Ok(false));
        // Git's file was never taken from its place.
        let is_a_copy = whole.of_git.is_some() && !is_put;
        let lies = |at: &Path| !matches!(disk::exists(at), Ok(false));
        let is_as = |aside: &Path, other: &Path| {
            matches!((text_at(aside), text_at(other)),
                (Ok(Some(aside)), Ok(Some(other))) if aside == other)
        };
        let went_on = |aside: &Path| is_put && is_as(aside, &whole.was);
        let stands_again = |aside: &Path| is_as(aside, &whole.at);
        let went_back = lies(&whole.back);
        // The way back begins only once the run's own text has come to stand.
        let old_goes = || {
            is_a_copy
                || (!keeps_old && (went_back || went_on(&whole.old)))
                || whole.says_none_stood(&whole.old) == Ok(true)
                || stands_again(&whole.old)
        };
        if lies(&whole.old) && old_goes() {
            let _ = self.clear_if_there(&whole.old);
        }
        if went_back && (is_a_copy || went_on(&whole.back) || stands_again(&whole.back)) {
            let _ = self.clear_if_there(&whole.back);
        } else if went_back && !lies(&whole.old) {
            // Whoever sweeps leaves only what is there.
            let _ = self.effects.make("keep a text of somebody's", |by| {
                disk::put(by, &whole.back, &whole.old, None)
            });
        }
        let stays = [&whole.back, &whole.old].map(|at| lies(at).then(|| at.clone()));
        let _ = self.effects.make("clear the copies aside", |by| {
            disk::clear_copies(by, &whole.was, &whole.new)
        });
        stays.into_iter().flatten().collect()
    }
}

fn sides(it: &OfPart, way: Way) -> (&Vec<Bytes>, &Vec<Bytes>) {
    match way {
        Way::On => (&it.sides.from, &it.sides.to),
        Way::Back | Way::Neither => (&it.sides.to, &it.sides.from),
    }
}

#[cfg(test)]
mod tests {
    use crate::plan::snapshot::Snapshot;
    use crate::plan::{Bytes, Draft, Planned};
    use crate::vcs::CommitId;
    use crate::whose::change::{ConfigAt, Thing};
    use crate::writer::effects::SeesEach;
    use crate::writer::on_disk::sample::{git, plan_of, Kind, Side, Weave};
    use crate::writer::NotWritten;
    use std::cell::Cell;
    use std::path::PathBuf;

    struct Around<F: Fn(&str)>(F);

    impl<F: Fn(&str)> SeesEach for Around<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {
            (self.0)("");
        }
    }

    fn made(storage: &[&str]) -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), storage);
        (dir, weave)
    }

    const PARTS: [Kind; 4] = [Kind::Ref, Kind::Config, Kind::Excluded, Kind::Region];

    #[test]
    fn a_store_never_misses_its_config_for_a_moment() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let plan = weave.plan_of_all(&PARTS);
            let refs = || git(&weave.dir.join("a"), &["for-each-ref", "refs/x"]);
            let (looks, stood) = (Cell::new(0), refs());
            let watch = Around(|_| {
                looks.set(looks.get() + 1);
                assert_eq!(refs(), stood);
                let first = weave.values("a", "core.repositoryformatversion");
                assert_eq!(first.len(), 1);
            });
            let writer = weave.watched(&watch);
            writer.write(&plan, &weave.typed("write")).this.unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = |at: PathBuf| at.metadata().unwrap().permissions().mode();
                assert_eq!(mode(weave.excluded("a")), mode(weave.excluded("b")));
            }
            let kept = writer.finished(&weave.store("a")).unwrap();
            let undo = writer
                .taking_back(kept[0].as_ref().unwrap())
                .unwrap()
                .unwrap();
            writer.write(&undo, &weave.typed("undo")).this.unwrap();
            assert!(looks.get() > 40);
            let sides = weave.sides_of(plan.changes());
            assert!(sides.iter().all(|side| *side == Side::From), "{sides:?}");
            assert!(!weave.excluded("a").exists());
        }
    }

    #[test]
    fn what_a_person_writes_beside_it_while_it_runs_stays() {
        for (at, heeds_the_lock) in (1..).flat_map(|at| [(at, true), (at, false)]) {
            let (_dir, weave) = made(&[]);
            let plan = weave.plan_of_all(&PARTS);
            let config = weave.store("a").0.join("config");
            let (n, set, added) = (Cell::new(0), Cell::new(false), Cell::new(false));
            let noted = Cell::new(false);
            let watch = Around(|what| {
                n.set(n.get() + usize::from(!what.is_empty()));
                if what.is_empty() || n.get() != at {
                    return;
                }
                if heeds_the_lock {
                    let args = ["config", "person.k", "theirs"];
                    let mut git = crate::git::git_command_in_test();
                    let out = git.args(args).current_dir(weave.dir.join("a")).output();
                    set.set(out.unwrap().status.success());
                } else if what != "put git's file in its place" {
                    let text = std::fs::read_to_string(&config).unwrap();
                    std::fs::write(&config, text + "[person]\n\tk = theirs\n").unwrap();
                    set.set(true);
                }
                if let Ok(text) = std::fs::read_to_string(weave.excluded("b")) {
                    std::fs::write(weave.excluded("b"), format!("# theirs\n{text}")).unwrap();
                    added.set(true);
                }
                if let Ok(text) = std::fs::read_to_string(weave.manifest()) {
                    let text = text.replace("\"mine\"", "\"theirs\"");
                    std::fs::write(weave.manifest(), text).unwrap();
                    noted.set(true);
                }
            });
            let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
            if n.get() < at {
                assert!(at > 20, "{at}");
                break;
            }
            let went = format!("effect {at}: {:?}", went.this);
            assert_eq!(
                weave.values("a", "person.k").len(),
                usize::from(set.get()),
                "{went}"
            );
            let text = std::fs::read_to_string(weave.excluded("b")).unwrap();
            assert_eq!(
                text.starts_with("# theirs\n"),
                added.get(),
                "{went}: {text}"
            );
            let text = std::fs::read_to_string(weave.manifest()).unwrap();
            assert_eq!(text.contains("\"theirs\""), noted.get(), "{went}: {text}");
            let sides = weave.sides_of(plan.changes());
            assert!(
                sides.iter().all(|side| *side == Side::To),
                "{went}: {sides:?}"
            );
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{went}");
        }
    }

    #[test]
    fn a_config_that_somebody_locked_leads_back_and_the_lock_stays() {
        let (_dir, weave) = made(&[]);
        let lock = weave.store("a").0.join("config.lock");
        std::fs::write(&lock, "").unwrap();
        let plan = weave.plan_of_all(&PARTS);
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        let Err(why @ NotWritten::WentBack(_)) = went else {
            panic!("{went:?}");
        };
        assert!(why.to_string().contains(lock.to_str().unwrap()), "{why}");
        assert!(lock.exists());
        let sides = weave.sides_of(plan.changes());
        assert!(sides.iter().all(|side| *side == Side::From), "{sides:?}");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    /// Not even its name is said where that has one in it.
    #[test]
    fn a_setting_that_holds_a_secret_is_in_no_plan() {
        let (_dir, weave) = made(&[]);
        let writer = weave.writer();
        for key in [
            "credential.helper",
            "Credential.https://h/.username",
            "http.extraheader",
            "http.https://h/.extraHeader",
            "url.https://made-up-secret@h/.insteadof",
        ] {
            let at = ConfigAt {
                store: weave.store("a"),
                key: key.to_owned(),
            };
            let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                draft.sets(at.clone(), vec![Bytes(b"v".to_vec())]);
                Ok(Planned::Plan(draft))
            };
            let went = crate::plan::planned(&writer.snapshot(), &planner);
            let Err(unread) = went else {
                panic!("{key}: {went:?}");
            };
            let said = crate::plan::snapshot::said(&unread);
            assert!(said.contains("holds a secret"), "{said}");
            assert!(!said.contains("made-up-secret"), "{said}");
        }
    }

    /// It lies there in full for as long as the run may have to go on with it.
    #[cfg(unix)]
    #[test]
    fn the_file_of_an_entry_with_a_password_in_it_is_open_to_its_owner_alone() {
        use std::os::unix::fs::PermissionsExt;
        let rows = [("https://made-up-secret@h/x", true), ("https://h/x", false)];
        for ((address, is_closed), stops) in
            rows.into_iter().flat_map(|row| [(row, false), (row, true)])
        {
            let (_dir, weave) = made(&[]);
            let plan = plan_of(&weave, |draft| {
                draft.sets(weave.key("a", "url"), vec![Bytes(address.into())]);
            });
            let modes = std::cell::RefCell::new(Vec::new());
            let again = Cell::new(false);
            let watch = Around(|what| {
                again.set(again.get() || what == "write the entry again");
                for file in weave.entry_files() {
                    let mode = file.metadata().unwrap().permissions().mode();
                    let text = std::fs::read_to_string(file).unwrap();
                    assert!(text.contains(address));
                    modes.borrow_mut().push(mode & 0o777 == 0o600);
                }
            });
            let writer = crate::writer::Writer {
                stopped: &|| stops && !weave.entry_files().is_empty(),
                ..weave.watched(&watch)
            };
            let went = writer.write(&plan, &weave.typed("write")).this;
            assert_eq!((went.is_err(), again.get()), (stops, stops), "{went:?}");
            let modes = modes.into_inner();
            assert!(modes.len() > 4, "{modes:?}");
            assert!(modes.iter().all(|closed| *closed == is_closed), "{modes:?}");
        }
    }

    /// Else a run that writes in that store alone wouldn't end this one first.
    #[test]
    fn an_entry_says_that_it_needs_the_store_a_part_is_in() {
        let (_dir, weave) = made(&[]);
        for at in ["config", "line"] {
            let plan = plan_of(&weave, |draft| match at {
                "config" => draft.sets(weave.key("b", "made"), vec![Bytes(b"v".to_vec())]),
                _ => draft.excludes(weave.line("b", "made/"), true),
            });
            let (writes, _) = weave.writer().places(&plan, &weave.typed("write")).unwrap();
            assert!(writes.stores.contains(&weave.store("b").0), "{at}");
            assert!(!writes.weave, "{at}");
        }
    }

    /// Its place says which of the two it was at when somebody came.
    #[test]
    fn a_region_that_somebody_changed_is_left_and_named_and_never_overwritten() {
        for (kinds, at) in [
            (&PARTS[..], "lock what holds them"),
            (&PARTS[3..], "lay a copy aside"),
        ] {
            let (_dir, weave) = made(&[]);
            let plan = weave.plan_of_all(kinds);
            let region = plan
                .changes()
                .iter()
                .find(|it| it.thing() == Thing::Region(weave.region_at("cargo")));
            let region = region.unwrap();
            let done = Cell::new(false);
            let watch = Around(|what| {
                if what == at && !done.replace(true) {
                    assert!(weave.disturb(region));
                }
            });
            let went = weave
                .watched(&watch)
                .write(&plan, &weave.typed("write"))
                .this;
            assert!(done.get(), "{at}");
            let said = format!("{went:?}");
            assert!(
                said.contains("somebody") || said.contains("changed"),
                "{said}"
            );
            let text = std::fs::read_to_string(weave.manifest()).unwrap();
            assert!(text.contains("a person's\","), "{at}: {text}");
            let is_theirs = crate::plan::planned::<crate::vcs::CommitId>(
                &weave.writer().snapshot(),
                &|_, mut draft| {
                    weave.sample(&[Kind::Region], &mut draft);
                    Ok(crate::plan::Planned::Plan(draft))
                },
            );
            let why = format!("{:?}", is_theirs.unwrap_err());
            assert!(why.contains("somebody changed it"), "{why}");
        }
    }

    #[cfg(unix)]
    /// Once between the look and the move, and again while the file is away.
    #[test]
    fn what_a_person_saved_twice_while_it_goes_back_stays_both_times() {
        let (_dir, weave) = made(&[]);
        let plan = weave.plan_of_all(&PARTS[3..]);
        let before = std::fs::read(weave.manifest()).unwrap();
        let (stopped, saved) = (Cell::new(false), Cell::new(0));
        let save = |text: &str| {
            saved.set(saved.get() + 1);
            std::fs::write(weave.manifest(), text).unwrap();
        };
        let watch = Around(|what| match (what, saved.get()) {
            ("take the text aside", 0) if stopped.get() => save("first\n"),
            ("put back what was taken", 1) => save("second\n"),
            _ => {}
        });
        let is_written = || std::fs::read(weave.manifest()).is_ok_and(|text| text != before);
        let asked = || {
            stopped.set(stopped.get() || is_written());
            stopped.get()
        };
        let writer = crate::writer::Writer {
            stopped: &asked,
            ..weave.watched(&watch)
        };
        let went = writer.write(&plan, &weave.typed("write")).this;
        let Err(NotWritten::WentBack(ended)) = went else {
            panic!("{went:?}");
        };
        assert_eq!(std::fs::read(weave.manifest()).unwrap(), b"second\n");
        let aside = ended
            .still_aside
            .iter()
            .map(|at| std::fs::read(at).unwrap());
        // No store keeps what stood there before.
        assert_eq!(Vec::from_iter(aside), [b"first\n".to_vec(), before]);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_is_a_link_is_refused_by_name_before_anything_is_written() {
        let (_dir, weave) = made(&[]);
        let elsewhere = weave.dir.join("elsewhere");
        for file in [weave.store("a").0.join("config"), weave.excluded("b")] {
            std::fs::rename(&file, &elsewhere).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
            let planned = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
                weave.sample(&PARTS, &mut draft);
                Ok(crate::plan::Planned::Plan(draft))
            });
            let why = format!("{:?}", planned.unwrap_err());
            assert!(why.contains(file.to_str().unwrap()), "{why}");
            assert!(why.contains("is a link"), "{why}");
            std::fs::rename(&elsewhere, &file).unwrap();
        }
    }

    #[test]
    fn a_key_goes_from_all_it_said_and_back_to_all_of_it() {
        let (_dir, weave) = made(&[]);
        let a = weave.dir.join("a");
        for value in ["one", "-two", "three = 3 # \"x\""] {
            git(&a, &["config", "--add", "--", "Some.SubSection.Key", value]);
        }
        let key = crate::whose::change::ConfigAt {
            key: "SOME.SubSection.KEY".to_owned(),
            ..weave.key("a", "")
        };
        let plan = plan_of(&weave, |draft| {
            draft.sets(key.clone(), vec![Bytes(b"new".to_vec())]);
        });
        let before = weave.values("a", "some.SubSection.key");
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        assert_eq!(weave.values("a", "some.SubSection.key"), ["new"]);
        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(weave.values("a", "some.SubSection.key"), before);
    }
}
