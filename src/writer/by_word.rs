//! The end of one entry by a person's word, where it can go neither on nor
//! back: everything stays where it stands, all of it is named, and what the
//! entry held stays held.

use super::afterwards::After;
use super::aside::Aside;
use super::entry::{Entry, HeldByGit, How, Needs, TextToKeep, Unreadable};
use super::folders::swap;
use super::{disk, listed_paths, records, refused, stuck, Became, Ended, NotWritten, Outcome, Run};
use super::{Piece, Stands, Told, Way, Writer};
use crate::address;
use crate::plan::Left;
use crate::vcs::VcsError;
use crate::whose::change::StoreAt;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// As it works from wherever a person types it.
pub(crate) fn command_that_ends(root: &Path, id: &str) -> String {
    let root = crate::workspace::quoted(root);
    format!("rwv -C {root} doctor --end-where-it-stands {id}")
}

/// What stands in the way of a thing that was left, as a person decides by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InTheWay {
    /// Nothing can be done there, on or back, until something else is put right.
    OutOfReach,
    /// Something stands there that isn't this run's.
    Theirs,
    /// It stands as the run left it.
    Nothing,
    /// How it stands can't be read, so neither can whether it's done.
    Unread,
}

/// A thing that was left, with the two sides it was to go between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocked {
    pub from: String,
    pub to: String,
    pub why: String,
    pub by: InTheWay,
}

/// How the text begins that a store keeps of an entry this release can't read
/// and a person ended. An entry's own text begins otherwise.
const ENDED: &str = "ended by a person's word, with everything where it stood:";

#[derive(Debug)]
pub enum ByWord {
    /// It could go on or back, or had ended before, so the word wasn't needed.
    Whole(Ended),
    Stays(Stays),
}

/// An entry that ended with everything where it stood.
#[derive(Debug)]
pub struct Stays {
    pub id: String,
    /// What it did, `None` where the entry can't be read.
    pub was: Option<Was>,
    /// Why it could go neither on nor back, or can't be read.
    pub why: Vec<String>,
    /// What git had locked for it and still stands, `None` where the entry
    /// can't be read so far.
    pub locked: Option<Vec<PathBuf>>,
    pub kept: Kept,
    /// What a file held before, and lies in the folder aside of the entry.
    pub still_aside: Vec<PathBuf>,
}

#[derive(Debug)]
pub struct Was {
    pub verb: String,
    pub told: Vec<Told>,
    pub records: Vec<Left>,
    /// What was to come once it was written, none of which ran.
    pub never_ran: Vec<After>,
}

/// Where the entry's text is.
#[derive(Debug)]
pub enum Kept {
    InStore {
        store: StoreAt,
        /// Why its file stands beside that, which keeps nobody from anything.
        file_stays: Option<String>,
    },
    /// No store took it.
    AsFile { file: PathBuf, why: String },
}

enum Found {
    Entry(Box<Entry>),
    Unreadable(Unreadable),
}

impl Found {
    fn needs(&self) -> Needs {
        match self {
            Self::Entry(entry) => entry.head.needs.clone(),
            Self::Unreadable(it) => {
                let head = it.why.head.as_ref();
                head.map(|head| head.needs.clone()).unwrap_or_default()
            }
        }
    }
}

impl Writer<'_> {
    /// End the open entry `id`, and no other, by the person's word. It's tried
    /// on and back first, as the next command would, and the word counts only
    /// where both are closed or the entry can't be read.
    pub fn end_by_word(&self, id: &str) -> Outcome<ByWord> {
        let run = self.run();
        run.no_hook_of_ours()?;
        let mut needs = run.found(id)?.needs();
        needs.weave = true;
        run.held.replace(run.claim(&Needs::default(), &needs)?);
        let done = run.end_by_word(id);
        run.release(run.held.take());
        run.clear_after_the_killed([id.to_owned()].into());
        done
    }
}

impl Run<'_, '_> {
    fn found(&self, id: &str) -> Outcome<Found> {
        let open = self.entries.open().map_err(refused)?;
        if let Some(entry) = open.entries.into_iter().find(|entry| entry.id() == id) {
            return Ok(Found::Entry(Box::new(entry)));
        }
        let mut unreadable = open.unreadable.into_iter();
        match unreadable.find(|it| it.id() == id) {
            Some(it) => Ok(Found::Unreadable(it)),
            None => Err(refused(format!("no entry {id} stands open"))),
        }
    }

    fn end_by_word(&self, id: &str) -> Outcome<ByWord> {
        let entry = match self.found(id)? {
            Found::Entry(entry) => *entry,
            Found::Unreadable(it) => return self.end_unread(it).map(ByWord::Stays),
        };
        let mut ended = Vec::new();
        let why = match self.end_all(vec![entry], &mut ended) {
            Ok(()) => {
                self.delete_left(&mut ended);
                return self.whole(id, ended.pop());
            }
            Err(NotWritten::Stuck { why, .. }) => why,
            Err(other) => return Err(other),
        };
        // Trying may have written it again.
        match self.found(id)? {
            Found::Entry(entry) => self.end_where_it_stands(*entry, why).map(ByWord::Stays),
            Found::Unreadable(it) => self.end_unread(it).map(ByWord::Stays),
        }
    }

    /// The person's word lets go of what an entry lists too, where nobody can
    /// tell whether its run still works on it: [`Writer::told`] then removes it.
    fn whole(&self, id: &str, ended: Option<Ended>) -> Outcome<ByWord> {
        let Some(mut ended) = ended else {
            return Err(refused(format!(
                "entry {id} has ended, and its run still works on what comes after it"
            )));
        };
        if ended.owed().next().is_some() {
            ended.file_stays = None;
        }
        Ok(ByWord::Whole(ended))
    }

    fn end_where_it_stands(&self, entry: Entry, why: Vec<String>) -> Outcome<Stays> {
        let told = self.told_where_it_stands(&entry);
        let became: Vec<_> = told.iter().map(|told| told.became.clone()).collect();
        let locked = still_locked(&entry.git);
        let entry = Entry {
            ended: Some(How {
                way: Way::Neither,
                why: why.clone(),
                became: became.clone(),
                others_on_it: Vec::new(),
            }),
            afterwards: self.owed_of(&entry, &became),
            ..entry
        };
        let file = self.entries.file_of(entry.id());
        self.forget_what_was_laid(entry.id());
        let kept = self.keep(&entry);
        let kept = kept.and_then(|store| store.ok_or("it changed nothing in one".to_owned()));
        let kept = self.put_away(&file, kept);
        let kept = kept.map_err(|e| stuck(&entry, &self.entries.root, vec![e], told.clone()))?;
        let still_aside = self.empty_asides(&entry, &became, true);
        Ok(Stays {
            id: entry.id().to_owned(),
            was: Some(Was {
                never_ran: entry.never_ran(),
                records: records::all_stay(&entry),
                verb: entry.head.verb,
                told,
            }),
            why,
            locked: Some(locked),
            kept,
            still_aside,
        })
    }

    fn end_unread(&self, unreadable: Unreadable) -> Outcome<Stays> {
        let text = std::fs::read_to_string(&unreadable.file);
        let value = text.as_ref().ok();
        let value: serde_json::Value = value
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or_default();
        let kept = text.map_err(|e| format!("it can't be read: {e:#}"));
        let kept = kept.and_then(|_| self.keep_unread(&unreadable, &value));
        let kept = self.put_away(&unreadable.file, kept).map_err(refused)?;
        let git: Option<Vec<HeldByGit>> = value
            .get("git")
            .and_then(|git| serde_json::from_value(git.clone()).ok());
        let at_root = |mut held: HeldByGit| {
            for file in &mut held.files {
                file.path = self.entries.root.join(&file.path);
            }
            held
        };
        let git = git.map(|git| git.into_iter().map(at_root).collect::<Vec<_>>());
        Ok(Stays {
            id: unreadable.id().to_owned(),
            was: None,
            why: vec![unreadable.unread()],
            locked: git.as_deref().map(still_locked),
            kept,
            still_aside: Vec::new(),
        })
    }

    /// The store that keeps its text: the one it names itself, or another of those
    /// its head says it needs, which is where [`ended_unread`](Self::ended_unread)
    /// looks for it.
    fn keep_unread(
        &self,
        unreadable: &Unreadable,
        value: &serde_json::Value,
    ) -> Result<StoreAt, String> {
        let Some(head) = &unreadable.why.head else {
            return Err("it doesn't say which store it is of".to_owned());
        };
        let own = value.get("kept_in").and_then(|at| at.as_str());
        let own = own.map(|at| self.entries.root.join(at));
        let own = own.filter(|own| head.needs.stores.contains(own));
        let begins = format!("{ENDED} {}\n\n", unreadable.id());
        let text = TextToKeep::unread(value.clone(), &begins).map_err(|e| format!("{e:#}"))?;
        let mut why = Vec::new();
        for store in own.iter().chain(&head.needs.stores) {
            match self.hold_a_text(store, &text) {
                Ok(()) => return Ok(StoreAt(store.clone())),
                Err(e) => why.push(format!("{}: {e:#}", store.display())),
            }
        }
        match why.is_empty() {
            true => Err("it needs no store of this weave".to_owned()),
            false => Err(why.join("; ")),
        }
    }

    fn hold_a_text(&self, store: &Path, text: &TextToKeep) -> Result<(), String> {
        let said = |e: VcsError| format!("{e:#}");
        let nothing = (BTreeSet::new(), BTreeSet::new());
        let ready = self.ready_to_hold(store, &nothing.0, &nothing.1, text);
        self.commit("hold them", ready.map_err(said)?).map_err(said)
    }

    /// Whether a person ended this one, whose file a kill left. A store that
    /// can't be read says no.
    pub(super) fn ended_unread(&self, unreadable: &Unreadable) -> bool {
        let Some(head) = &unreadable.why.head else {
            return false;
        };
        let begins = format!("{ENDED} {}\n", head.id);
        head.needs.stores.iter().any(|store| {
            let texts = self.writer.refs.held_texts(&StoreAt(store.clone()));
            texts.is_ok_and(|texts| texts.iter().any(|text| text.starts_with(&begins)))
        })
    }

    /// Take `file` out of everybody's way: it goes where a store keeps its text,
    /// and else gets a name that no release takes for an open entry's.
    fn put_away(&self, file: &Path, kept: Result<StoreAt, String>) -> Result<Kept, String> {
        let why = match kept {
            Ok(store) => {
                let removed = self
                    .effects
                    .make("remove the entry", |by| disk::clear(by, file));
                let file_stays = removed.err().map(|e| format!("{}: {e:#}", file.display()));
                return Ok(Kept::InStore { store, file_stays });
            }
            Err(why) => why,
        };
        let to = file.with_extension("ended");
        let renamed = self
            .effects
            .make("rename the entry", |by| disk::rename(by, file, &to));
        match renamed {
            Ok(()) => Ok(Kept::AsFile { file: to, why }),
            Err(e) => Err(format!(
                "no store keeps its text ({why}), and {} can't be renamed: {e:#}",
                file.display()
            )),
        }
    }

    /// Where everything of `entry` stands, for a person who is to know what was
    /// done and what wasn't.
    pub(super) fn told_where_it_stands(&self, entry: &Entry) -> Vec<Told> {
        let pieces = entry.pieces();
        let standing = pieces.iter().zip(self.standing(entry));
        let told = standing.map(|(piece, stands)| {
            let (why, by) = match stands {
                Ok(Stands::To { .. } | Stands::Beyond) => {
                    return told_as(piece, Became::AlreadySo, None)
                }
                Ok(Stands::From) => ("it wasn't moved".to_owned(), InTheWay::Nothing),
                Ok(Stands::Between) => {
                    let why = match piece {
                        Piece::Bits(_) => "some of them stand on either side",
                        Piece::Linked(_) => "it and its record don't all say so yet",
                        Piece::Clone(_) => "not every checkout linked to it leads there",
                        _ => "it was taken away and nothing was put there",
                    };
                    (why.to_owned(), InTheWay::Nothing)
                }
                Ok(Stands::Theirs(why)) => (why, InTheWay::Theirs),
                Ok(Stands::OutOfReach(why)) => (why, InTheWay::OutOfReach),
                Ok(Stands::Unread(why)) | Err(why) => (why, InTheWay::Unread),
            };
            let (from, to) = piece.sides();
            let why = match self.taken_to(piece, entry.id()) {
                Some(lies) => format!("{why}; what stood there lies at {}", lies.display()),
                None => why,
            };
            let blocked = Blocked {
                from: from.to_string(),
                to: to.to_string(),
                why: why.clone(),
                by,
            };
            told_as(piece, Became::Left(was_to_go(piece, &why)), Some(blocked))
        });
        told.collect()
    }

    /// Where the text lies that was taken from a name and that nothing was put for.
    fn taken_to(&self, piece: &Piece, id: &str) -> Option<PathBuf> {
        match piece {
            Piece::File(it) => swap(it, id).taken_to(),
            Piece::Path(it) => it.swap(id).taken_to(),
            Piece::Part(it) => self.part_taken_to(it, id),
            _ => None,
        }
    }
}

fn told_as(piece: &Piece, became: Became, blocked: Option<Blocked>) -> Told {
    Told {
        thing: piece.thing(),
        became,
        blocked,
    }
}

fn was_to_go(piece: &Piece, why: &str) -> String {
    let (from, to) = piece.sides();
    format!("{why}, and it was to go from {from} to {to}")
}

fn still_locked(git: &[HeldByGit]) -> Vec<PathBuf> {
    let files = git.iter().flat_map(|held| &held.files);
    let still = files.filter(|file| file.stands());
    still.map(|file| file.path.clone()).collect()
}

/// How many are done, and each that isn't, a line each.
pub(super) fn write_not_done(f: &mut impl fmt::Write, told: &[Told]) -> fmt::Result {
    let is_left = |told: &&Told| matches!(told.became, Became::Left(_));
    let is_unread = |told: &&Told| {
        let blocked = told.blocked.as_ref();
        blocked.is_some_and(|b| b.by == InTheWay::Unread)
    };
    let (unread, left): (Vec<&Told>, Vec<_>) = told.iter().filter(is_left).partition(is_unread);
    let done = told.len() - left.len() - unread.len();
    writeln!(f, "{done} of {} done.", told.len())?;
    for (said, those) in [
        ("Not done:", left),
        ("Whether these are done can't be read:", unread),
    ] {
        if !those.is_empty() {
            writeln!(f, "{said}")?;
        }
        write_each(f, &those)?;
    }
    Ok(())
}

fn write_each(f: &mut impl fmt::Write, those: &[&Told]) -> fmt::Result {
    for told in those {
        match (&told.blocked, &told.became) {
            (Some(b), _) => writeln!(
                f,
                "  {}: from {} to {} ({})",
                told.thing, b.from, b.to, b.why
            )?,
            (None, Became::Left(why)) => writeln!(f, "  {}: {why}", told.thing)?,
            (None, _) => {}
        }
    }
    Ok(())
}

/// What a person can do about what stands in the way, and what then happens by
/// itself.
pub(super) fn write_way_on(f: &mut impl fmt::Write, told: &[Told]) -> fmt::Result {
    let blocked = told
        .iter()
        .filter_map(|told| Some((&told.thing, told.blocked.as_ref()?)));
    let blocked: Vec<_> = blocked.collect();
    if blocked.iter().any(|(_, b)| b.by == InTheWay::OutOfReach) {
        writeln!(
            f,
            "Once that is out of the way, the next rwv command that writes here carries it on."
        )?;
    }
    if blocked.iter().all(|(_, b)| b.by == InTheWay::Nothing) {
        writeln!(
            f,
            "Once that is out of the way, the next rwv command that writes here ends the run by \
             itself."
        )?;
    }
    let unread = blocked.iter().filter(|(_, b)| b.by == InTheWay::Unread);
    let unread: Vec<_> = unread.map(|(thing, _)| thing.to_string()).collect();
    if !unread.is_empty() {
        writeln!(
            f,
            "Once {} can be read again, the next rwv command that writes here carries it on.",
            unread.join(", ")
        )?;
    }
    let theirs: Vec<_> = blocked
        .iter()
        .filter(|(_, b)| b.by == InTheWay::Theirs)
        .collect();
    for (thing, b) in &theirs {
        writeln!(f, "Put {thing} back to {}, or on to {}.", b.from, b.to)?;
    }
    if !theirs.is_empty() {
        writeln!(
            f,
            "Then the next rwv command that writes here ends the run by itself."
        )?;
    }
    Ok(())
}

impl fmt::Display for Stays {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut said = String::new();
        self.say(&mut said)?;
        f.write_str(&address::hidden(&said))
    }
}

impl Stays {
    fn say(&self, f: &mut impl fmt::Write) -> fmt::Result {
        let (id, why) = (&self.id, self.why.join("; "));
        writeln!(f, "Entry {id} was ended with everything where it stands.")?;
        match &self.was {
            Some(was) => {
                writeln!(f, "`rwv {}` could go neither on nor back: {why}.", was.verb)?;
                write_not_done(f, &was.told)?;
                for record in &was.records {
                    writeln!(f, "{record}.")?;
                }
                for after in &was.never_ran {
                    writeln!(f, "Never ran: {after}")?;
                }
            }
            None => writeln!(f, "{why}.\nWhat it did and didn't do isn't known.")?,
        }
        match self.locked.as_deref() {
            Some([]) => {}
            Some(files) => writeln!(
                f,
                "git had locked {} for it, which can be removed once no git runs there.",
                listed_paths(files)
            )?,
            None => writeln!(f, "Whether git left a lock for it isn't known.")?,
        }
        match &self.kept {
            Kept::InStore { store, file_stays } => {
                write!(f, "{store} keeps its text.")?;
                if let Some(why) = file_stays {
                    write!(f, "\nIts file stays and is in nobody's way: {why}")?;
                }
            }
            Kept::AsFile { file, why } => write!(
                f,
                "No store keeps its text ({why}), so it lies in {}.",
                file.display()
            )?,
        }
        for text in &self.still_aside {
            let was = Aside::stood_at(text).unwrap_or_else(|| text.clone());
            let (text, was) = (text.display(), was.display());
            write!(f, "\n{text} is what stood at {was}")?;
        }
        Ok(())
    }
}
