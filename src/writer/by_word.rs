//! The end of one entry by a person's word, where it can go neither on nor
//! back: everything stays where it stands, all of it is named, and what the
//! entry held stays held.

use super::afterwards::After;
use super::aside::Aside;
use super::entry::{Entry, HeldByGit, How, Needs, Unreadable};
use super::{disk, listed_paths, refused, stuck, Became, Ended, NotWritten, Outcome, Run};
use super::{Piece, Stands, Told, Way, Writer};
use crate::whose::change::StoreAt;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// What a person types before an entry's id to end it where it stands. No
/// command takes one yet, and until one does no message names a line.
const TYPED_BEFORE_ITS_ID: Option<&str> = None;

pub(super) fn line_that_ends(id: &str) -> String {
    let line = |typed| format!("; to end it with everything where it stands: `{typed} {id}`");
    TYPED_BEFORE_ITS_ID.map(line).unwrap_or_default()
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
        let locked = still_locked(&entry.git);
        let entry = Entry {
            ended: Some(How {
                way: Way::Neither,
                why: why.clone(),
                became: told.iter().map(|told| told.became.clone()).collect(),
                others_on_it: Vec::new(),
            }),
            ..entry
        };
        let file = self.entries.file_of(entry.id());
        let kept = self.keep(&entry).map(|()| StoreAt(entry.kept_in.clone()));
        let kept = self.put_away(&file, kept);
        let kept = kept.map_err(|e| stuck(&entry, vec![e], told.clone()))?;
        let became: Vec<_> = told.iter().map(|told| told.became.clone()).collect();
        let still_aside = self.empty_asides(&entry, &became, true);
        Ok(Stays {
            id: entry.id().to_owned(),
            was: Some(Was {
                never_ran: entry.never_ran(),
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
        let kept = kept.and_then(|text| self.keep_unread(&unreadable, &text, &value));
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
            why: vec![unreadable.why.to_string()],
            locked: git.as_deref().map(still_locked),
            kept,
            still_aside: Vec::new(),
        })
    }

    /// The store that keeps `text`: the one it names itself, or another of those
    /// its head says it needs, which is where [`ended_unread`](Self::ended_unread)
    /// looks for it.
    fn keep_unread(
        &self,
        unreadable: &Unreadable,
        text: &str,
        value: &serde_json::Value,
    ) -> Result<StoreAt, String> {
        let Some(head) = &unreadable.why.head else {
            return Err("it doesn't say which store it is of".to_owned());
        };
        let own = value.get("kept_in").and_then(|at| at.as_str());
        let own = own.map(|at| self.entries.root.join(at));
        let own = own.filter(|own| head.needs.stores.contains(own));
        let text = format!("{ENDED} {}\n\n{text}", unreadable.id());
        let mut why = Vec::new();
        for store in own.iter().chain(&head.needs.stores) {
            match self.hold_these(store, &BTreeSet::new(), &BTreeSet::new(), &text) {
                Ok(()) => return Ok(StoreAt(store.clone())),
                Err(e) => why.push(format!("{}: {e:#}", store.display())),
            }
        }
        match why.is_empty() {
            true => Err("it needs no store of this weave".to_owned()),
            false => Err(why.join("; ")),
        }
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
        let told = standing.map(|(piece, stands)| Told {
            thing: piece.thing(),
            became: match stands {
                Ok(Stands::To { .. } | Stands::Beyond) => Became::AlreadySo,
                Ok(Stands::From) => Became::Left(was_to_go(piece, "it wasn't moved")),
                Ok(Stands::Between) => {
                    let why = match piece {
                        Piece::Bits(_) => "some of them stand on either side",
                        Piece::Clone(_) => "not every checkout linked to it leads there",
                        _ => "it was taken away and nothing was put there",
                    };
                    Became::Left(was_to_go(piece, why))
                }
                Ok(Stands::Theirs(why) | Stands::OutOfReach(why)) | Err(why) => {
                    Became::Left(was_to_go(piece, &why))
                }
            },
        });
        told.collect()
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

/// What was done and what wasn't, in one sentence.
pub(super) fn done_and_not(told: &[Told]) -> String {
    let left = told.iter().filter_map(|told| match &told.became {
        Became::Left(why) => Some(format!("{}: {why}", told.thing)),
        Became::Written | Became::AlreadySo => None,
    });
    let left: Vec<String> = left.collect();
    let done = told.len() - left.len();
    let mut said = format!("{done} of {} done", told.len());
    if !left.is_empty() {
        said.push_str(&format!("; not done: {}", left.join("; ")));
    }
    said
}

impl fmt::Display for Stays {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (id, why) = (&self.id, self.why.join("; "));
        write!(f, "entry {id} was ended with everything where it stands: ")?;
        match &self.was {
            Some(was) => {
                write!(
                    f,
                    "`rwv {}` could go neither on nor back: {why}; {}",
                    was.verb,
                    done_and_not(&was.told)
                )?;
                for after in &was.never_ran {
                    write!(f, "; {after}")?;
                }
            }
            None => write!(f, "{why}; what it did and didn't do isn't known")?,
        }
        match self.locked.as_deref() {
            Some([]) => {}
            Some(files) => write!(
                f,
                "; git had locked {} for it, which can be removed once no git runs there",
                listed_paths(files)
            )?,
            None => f.write_str("; whether git left a lock for it isn't known")?,
        }
        match &self.kept {
            Kept::InStore { store, file_stays } => {
                write!(f, "; {store} keeps its text")?;
                if let Some(why) = file_stays {
                    write!(f, "; its file stays and is in nobody's way: {why}")?;
                }
            }
            Kept::AsFile { file, why } => write!(
                f,
                "; no store keeps its text ({why}), so it lies in {}",
                file.display()
            )?,
        }
        for text in &self.still_aside {
            let was = Aside::stood_at(text).unwrap_or_else(|| text.clone());
            let (text, was) = (text.display(), was.display());
            write!(f, "; {text} is what stood at {was}")?;
        }
        Ok(())
    }
}
