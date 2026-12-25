//! The cross-repo operation log: one JSON file per entry, kept beside the
//! primary's other state. It names neither an engine nor a version control
//! tool; ids, ref names, branch records and markers are plain values to it.

pub(crate) mod entry;
pub(crate) mod running;

use crate::durable_file::{self, CreateNewError};
use crate::liveness::{beside, Running, Runs};
use crate::refusal::RefusalKind;
use anyhow::Context;
use entry::{
    is_open, parse, whole, Ends, Head, How, Listed, Note, OpenEntry, Part, Read, Round, Seen,
    Stands, State, Unreadable, Who, Why,
};
pub(crate) use entry::{Change, Entry};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const RETENTION_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const SUFFIX_TRIES: usize = 8;

pub(crate) struct Log {
    dir: PathBuf,
}

#[derive(Clone)]
pub(crate) struct New {
    pub(crate) verb: String,
    pub(crate) args: Vec<String>,
    pub(crate) who: Who,
    pub(crate) workspaces: Vec<String>,
    pub(crate) takes_back: Option<String>,
    pub(crate) seen: Vec<Seen>,
}

/// An entry this process is writing. Every change is published whole before
/// the call returns. One that has ended takes no more.
pub(crate) struct Writing {
    path: PathBuf,
    entry: Entry,
    running: Option<Held>,
}

/// Says that the verb writing the entry at `path` runs, until dropped.
struct Held {
    path: PathBuf,
    lock: Option<Running>,
}

impl Held {
    fn of(path: &Path) -> anyhow::Result<Held> {
        let lock =
            Running::hold_beside(path).with_context(|| format!("holding {}", path.display()))?;
        Ok(Held {
            path: path.to_path_buf(),
            lock,
        })
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.lock = None;
        let _ = durable_file::remove_named(&beside(&self.path));
    }
}

/// The log as it stands.
pub(crate) struct Seeing {
    pub(crate) entries: Vec<Entry>,
    pub(crate) unreadable: Vec<Unreadable>,
    /// By id, of every entry whose head can be read.
    pub(crate) states: BTreeMap<String, State>,
}

/// What [`Log::write_again`] made of the parts it was given.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "for the verbs that read the log")
)]
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct WrittenAgain {
    pub(crate) ids: Vec<String>,
    /// Each entry not written, with why.
    pub(crate) not: BTreeMap<String, String>,
}

impl Log {
    pub(crate) fn at(dir: PathBuf) -> Log {
        Log { dir }
    }

    pub(crate) fn in_primary(primary: &Path) -> Log {
        Log::at(primary.join(".rwv").join("log"))
    }

    /// Every file in the log, oldest name first. A file that cannot be read
    /// as an entry is listed as what is wrong with it.
    pub(crate) fn list(&self) -> anyhow::Result<Vec<Listed>> {
        let names = match std::fs::read_dir(&self.dir) {
            Ok(names) => names,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", self.dir.display())),
        };
        let mut files: Vec<PathBuf> = names
            .map(|n| n.map(|n| n.path()))
            .collect::<Result<_, _>>()
            .with_context(|| format!("reading {}", self.dir.display()))?;
        files.retain(|f| f.extension().is_some_and(|e| e == "json"));
        files.sort();
        let mut listed = Vec::new();
        for file in files {
            match std::fs::read(&file) {
                Ok(bytes) => listed.push(Listed {
                    read: parse(&bytes).named(&file),
                    file,
                }),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
            }
        }
        Ok(listed)
    }

    /// The id of every entry with a file here, readable or not.
    pub(crate) fn ids(&self) -> anyhow::Result<BTreeSet<String>> {
        let stem = |l: &Listed| Some(l.file.file_stem()?.to_str()?.to_owned());
        Ok(self.list()?.iter().filter_map(stem).collect())
    }

    /// The entries, and apart from them the files that cannot be read as one.
    pub(crate) fn entries(&self) -> anyhow::Result<(Vec<Entry>, Vec<Unreadable>)> {
        let (mut entries, mut unreadable) = (Vec::new(), Vec::new());
        for Listed { file, read } in self.list()? {
            match read {
                Read::Entry(entry) => entries.push(*entry),
                Read::Unreadable(why) => unreadable.push(Unreadable { file, why }),
            }
        }
        Ok((entries, unreadable))
    }

    pub(crate) fn see(&self) -> anyhow::Result<Seeing> {
        let (entries, unreadable) = self.entries()?;
        let states = entry::states(&heads(&entries, &unreadable));
        Ok(Seeing {
            entries,
            unreadable,
            states,
        })
    }

    pub(crate) fn entry(&self, id: &str) -> anyhow::Result<Entry> {
        let file = self.file_of(id);
        let bytes = std::fs::read(&file).with_context(|| format!("no log entry {id}"))?;
        match parse(&bytes).named(&file) {
            Read::Entry(entry) => Ok(*entry),
            Read::Unreadable(why) => crate::refuse!(
                RefusalKind::UnreadableLogEntry,
                "{}",
                Unreadable { file, why }
            ),
        }
    }

    /// Refuse where the entry `id` has a file here that cannot be read.
    pub(crate) fn refuse_unreadable(&self, id: &str) -> anyhow::Result<()> {
        match self.ids()?.contains(id) {
            true => self.entry(id).map(drop),
            false => Ok(()),
        }
    }

    /// What each entry whose head can be read reads as.
    pub(crate) fn states(&self) -> anyhow::Result<BTreeMap<String, State>> {
        Ok(self.see()?.states)
    }

    /// Entries open or stopped, however their process fares: whether it is
    /// gone is [`Entry::holder_gone`]'s to say, never this list's. One that an
    /// unfinished abort is taking back is not among them, since that abort is.
    /// A file whose head cannot be read is.
    pub(crate) fn open_entries(&self) -> anyhow::Result<Vec<OpenEntry>> {
        let seeing = self.see()?;
        let open = |head: &Head| is_open(&seeing.states[&head.id]);
        let entries = seeing.entries.into_iter().filter(|e| open(&e.head));
        let entries = entries.map(|e| OpenEntry::Entry(Box::new(e)));
        let unreadable = seeing.unreadable.into_iter();
        let unreadable = unreadable.filter(|u| u.why.head.as_deref().is_none_or(open));
        Ok(entries
            .chain(unreadable.map(OpenEntry::Unreadable))
            .collect())
    }

    /// Delete each file that cannot be read and counts as open in `workspace`,
    /// and give their names. What such an abort was taking back is looked at
    /// in its turn.
    pub(crate) fn discard_unreadable(&self, workspace: &str) -> anyhow::Result<Vec<PathBuf>> {
        let mut discarded = Vec::new();
        loop {
            let Seeing {
                mut unreadable,
                states,
                ..
            } = self.see()?;
            unreadable.retain(|u| u.open_in(workspace, &states));
            if unreadable.is_empty() {
                return Ok(discarded);
            }
            for Unreadable { file, .. } in unreadable {
                durable_file::remove_named(&file)
                    .with_context(|| format!("removing {}", file.display()))?;
                discarded.push(file);
            }
        }
    }

    /// Write each entry again that has no file, from what the repos keep of
    /// it: the text of an [`Entry::part`], under the entry's id.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "for the verbs that read the log")
    )]
    pub(crate) fn write_again(&self, kept: &[(String, String)]) -> anyhow::Result<WrittenAgain> {
        let here = self.ids()?;
        let mut parts: BTreeMap<&str, Vec<Result<Part, Why>>> = BTreeMap::new();
        for (id, text) in kept.iter().filter(|(id, _)| !here.contains(id)) {
            parts.entry(id).or_default().push(Part::parse(text));
        }
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let mut done = WrittenAgain::default();
        for (id, parts) in parts {
            let parts: Result<Vec<Part>, Why> = parts.into_iter().collect();
            let made = parts.map_err(|why| why.to_string());
            let entry = match made.and_then(|parts| whole(&parts)) {
                Ok(entry) if entry.head.id == id => entry,
                Ok(entry) => {
                    let why = format!("what is kept under it is entry {}", entry.head.id);
                    done.not.insert(id.to_owned(), why);
                    continue;
                }
                Err(why) => {
                    done.not.insert(id.to_owned(), why);
                    continue;
                }
            };
            let path = self.file_of(id);
            match durable_file::create_new(&path, &to_bytes(&entry)?) {
                Ok(()) => done.ids.push(id.to_owned()),
                Err(CreateNewError::AlreadyExists) => {}
                Err(CreateNewError::Io(e)) => {
                    return Err(e).with_context(|| format!("writing {}", path.display()))
                }
                Err(CreateNewError::NoExclusivePublish(e)) => return Err(e),
            }
        }
        Ok(done)
    }

    /// Refuse where one of `workspaces` has an open entry that is none of
    /// `but`.
    pub(crate) fn refuse_beside(
        &self,
        workspaces: &[String],
        but: &[Option<&str>],
    ) -> anyhow::Result<()> {
        let seeing = self.see()?;
        for workspace in workspaces {
            let mut unreadable = seeing.unreadable.iter();
            if let Some(open) = unreadable.find(|u| u.open_in(workspace, &seeing.states)) {
                crate::refuse!(RefusalKind::UnreadableLogEntry, "{open}");
            }
            let open = seeing.entries.iter().find(|e| {
                is_open(&seeing.states[&e.head.id])
                    && e.head.workspaces.contains(workspace)
                    && !but.contains(&Some(e.head.id.as_str()))
            });
            if let Some(Entry { verb, head, .. }) = open {
                crate::refuse!(
                    RefusalKind::UnfinishedVerb,
                    "`rwv {verb}` is not finished in {workspace} (log entry {}). If it still \
                     runs, wait for it, then run this again.",
                    head.id
                );
            }
        }
        Ok(())
    }

    /// Write a new open entry. No lock is taken on the log: the caller holds
    /// each of the entry's workspaces. Old entries are then pruned, as
    /// [`Log::prune`] does.
    pub(crate) fn begin(
        &self,
        new: New,
        may_go: &dyn Fn(&Head) -> bool,
    ) -> anyhow::Result<Writing> {
        let writing = self.begin_at(now_ms(), new, Vec::new())?;
        let _ = self.prune_at(now_ms(), may_go);
        Ok(writing)
    }

    /// [`Log::begin`] with one round planned whole, so that no kill leaves an
    /// entry that does not say what it was to do. Two that begin at once in
    /// one workspace may both be refused, never neither.
    pub(crate) fn begin_planned(&self, new: New, changes: Vec<Change>) -> anyhow::Result<Writing> {
        let round = Round {
            how: How::Planned,
            changes,
            ends: Some(Ends::Whole),
        };
        let writing = self.begin_at(now_ms(), new.clone(), vec![round])?;
        let but = [
            new.takes_back.as_deref(),
            Some(writing.entry.head.id.as_str()),
        ];
        if let Err(e) = self.refuse_beside(&new.workspaces, &but) {
            durable_file::remove_named(&writing.path)
                .with_context(|| format!("removing {}", writing.path.display()))?;
            return Err(e);
        }
        let _ = self.prune_at(now_ms(), &|_| true);
        Ok(writing)
    }

    /// Write that a verb runs which is not undone, and `why`. The entry has
    /// ended as it is written, so it holds none of its workspaces.
    pub(crate) fn add_not_undone(&self, new: New, why: &str) -> anyhow::Result<()> {
        let round = Round {
            how: How::Recorded,
            changes: Vec::new(),
            ends: Some(Ends::NotUndone {
                why: why.to_owned(),
            }),
        };
        self.publish(now_ms(), new, (vec![round], 1))?;
        let _ = self.prune_at(now_ms(), &|_| true);
        Ok(())
    }

    /// Take back that `verb` ran in `workspace`, at `since_ms` or later, and is
    /// not undone: an abort has put back all it did.
    pub(crate) fn drop_not_undone(
        &self,
        (verb, workspace): (&str, &str),
        since_ms: u64,
    ) -> anyhow::Result<()> {
        let (entries, _) = self.entries()?;
        let of_it = |e: &&Entry| {
            let ran_there = e.verb == verb && e.who.workspace == workspace;
            e.not_undone().is_some() && ran_there && e.head.created_ms >= since_ms
        };
        for entry in entries.iter().filter(of_it) {
            let file = self.file_of(&entry.head.id);
            durable_file::remove_named(&file)
                .with_context(|| format!("removing {}", file.display()))?;
        }
        Ok(())
    }

    fn begin_at(&self, now: u64, new: New, rounds: Vec<Round>) -> anyhow::Result<Writing> {
        if let Some(target) = &new.takes_back {
            self.entry(target)?;
        }
        self.refuse_beside(&new.workspaces, &[new.takes_back.as_deref()])?;
        self.publish(now, new, (rounds, 0))
    }

    /// Write an entry of `rounds`, the first `written` of them whole.
    fn publish(
        &self,
        now: u64,
        new: New,
        (rounds, written): (Vec<Round>, usize),
    ) -> anyhow::Result<Writing> {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        for attempt in 0..SUFFIX_TRIES {
            let id = format!("{now:013}-{}", suffix(attempt));
            let mut entry = Entry {
                head: Head {
                    version: entry::VERSION,
                    release: env!("CARGO_PKG_VERSION").to_owned(),
                    id,
                    created_ms: now,
                    workspaces: new.workspaces.clone(),
                    takes_back: new.takes_back.clone(),
                    stands: Stands::Open,
                },
                verb: new.verb.clone(),
                args: new.args.clone(),
                who: new.who.clone(),
                seen: new.seen.clone(),
                rounds: rounds.clone(),
                written,
                notes: Vec::new(),
            };
            entry.head.stands = entry.reads();
            let path = self.file_of(&entry.head.id);
            // Held first: an open entry nobody holds is one a kill left.
            let running = Some(Held::of(&path)?);
            match durable_file::create_new(&path, &to_bytes(&entry)?) {
                Ok(()) => {
                    return Ok(Writing {
                        path,
                        entry,
                        running,
                    })
                }
                Err(CreateNewError::AlreadyExists) => continue,
                Err(CreateNewError::Io(e)) => {
                    return Err(e).with_context(|| format!("writing {}", path.display()))
                }
                Err(CreateNewError::NoExclusivePublish(e)) => return Err(e),
            }
        }
        Err(crate::untokened!(
            EnvironmentPassthrough,
            "no free name for a log entry in {}",
            self.dir.display()
        ))
    }

    /// Take up an open or stopped entry again, to add to it.
    pub(crate) fn resume(&self, id: &str) -> anyhow::Result<Writing> {
        let entry = self.entry(id)?;
        match self.states()?.get(id) {
            Some(State::Open | State::Stopped) => Ok(Writing {
                path: self.file_of(id),
                entry,
                running: None,
            }),
            Some(State::GoingBack { by }) => crate::refuse!(
                RefusalKind::ResumeContradictsRecord,
                "`rwv {}` (log entry {id}) is being taken back by log entry {by}, which is not \
                 finished; run `rwv abort` to finish it",
                entry.verb
            ),
            _ => Err(crate::untokened!(
                InternalInvariant,
                "log entry {id} is not open"
            )),
        }
    }

    /// Whether the verb that writes the entry `id` runs.
    pub(crate) fn runs(&self, id: &str) -> Runs {
        Running::asks_beside(&self.file_of(id))
    }

    /// Remove entries older than the retention, except those open, stopped or
    /// going back, and what an unfinished entry takes back. A file whose head
    /// cannot be read is never removed. Returns the ids removed.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "for the verbs that read the log")
    )]
    pub(crate) fn prune(&self, may_go: &dyn Fn(&Head) -> bool) -> anyhow::Result<Vec<String>> {
        self.prune_at(now_ms(), may_go)
    }

    /// One that takes an entry back goes only with it, or after it, or that
    /// entry would read as not taken back. `may_go` is asked about what would
    /// otherwise go, and a refusal keeps the entry.
    fn prune_at(&self, now: u64, may_go: &dyn Fn(&Head) -> bool) -> anyhow::Result<Vec<String>> {
        let seeing = self.see()?;
        let heads = heads(&seeing.entries, &seeing.unreadable);
        let ended = |head: &&&Head| {
            matches!(
                seeing.states[&head.id],
                State::Ended | State::TakenBack { .. }
            )
        };
        let kept: BTreeSet<&str> = heads
            .iter()
            .filter(|head| !ended(head))
            .flat_map(|head| [Some(head.id.as_str()), head.takes_back.as_deref()])
            .flatten()
            .collect();
        let cutoff = now.saturating_sub(RETENTION_MS);
        let mut going: BTreeSet<&str> = heads
            .iter()
            .filter(|h| h.created_ms < cutoff && !kept.contains(h.id.as_str()) && may_go(h))
            .map(|h| h.id.as_str())
            .collect();
        loop {
            let stays = |id: &str| seeing.states.contains_key(id) && !going.contains(id);
            let held: Vec<&str> = heads
                .iter()
                .filter(|h| going.contains(h.id.as_str()))
                .filter(|h| h.takes_back.as_deref().is_some_and(stays))
                .map(|h| h.id.as_str())
                .collect();
            if held.is_empty() {
                break;
            }
            for id in held {
                going.remove(id);
            }
        }
        let mut removed = Vec::new();
        for id in going {
            let file = self.file_of(id);
            durable_file::remove_named(&file)
                .with_context(|| format!("removing {}", file.display()))?;
            let _ = durable_file::remove_named(&beside(&file));
            removed.push(id.to_owned());
        }
        Ok(removed)
    }

    /// Remove all of the log but what belongs to an open entry, and answer
    /// whether that was all there is.
    pub(crate) fn clear(&self) -> anyhow::Result<bool> {
        let names = match std::fs::read_dir(&self.dir) {
            Ok(names) => names,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(e) => return Err(e).with_context(|| format!("reading {}", self.dir.display())),
        };
        // Listed before the entries are read: one begun after that is not here.
        let files: Vec<PathBuf> = names
            .map(|n| n.map(|n| n.path()))
            .collect::<Result<_, _>>()
            .with_context(|| format!("reading {}", self.dir.display()))?;
        let open = self.open_entries()?.into_iter().map(|open| match open {
            OpenEntry::Entry(entry) => self.file_of(&entry.head.id),
            OpenEntry::Unreadable(unreadable) => unreadable.file,
        });
        let open: Vec<PathBuf> = open.collect();
        for file in files {
            let is_open = open
                .iter()
                .any(|entry| file == *entry || file == beside(entry));
            if !durable_file::swept_as_temp(&file) && !is_open {
                durable_file::remove_named(&file)
                    .with_context(|| format!("removing {}", file.display()))?;
            }
        }
        Ok(std::fs::remove_dir(&self.dir).is_ok())
    }

    fn file_of(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }
}

impl Writing {
    pub(crate) fn entry(&self) -> &Entry {
        &self.entry
    }

    /// Say that this process goes on with an entry taken up again. It fails
    /// where another does.
    pub(crate) fn go_on(&mut self) -> anyhow::Result<()> {
        if self.running.is_none() {
            self.running = Some(Held::of(&self.path)?);
        }
        Ok(())
    }

    /// Take the entry out of the log: nothing of it was made.
    pub(crate) fn withdraw(self) -> anyhow::Result<()> {
        durable_file::remove_named(&self.path)
            .with_context(|| format!("removing {}", self.path.display()))
    }

    /// Name the workspaces no other verb may write in until the entry ends.
    pub(crate) fn stand_in(&mut self, workspaces: Vec<String>) -> anyhow::Result<()> {
        match self.entry.head.workspaces == workspaces {
            true => Ok(()),
            false => self.change(|entry| {
                entry.head.workspaces = workspaces;
                Ok(())
            }),
        }
    }

    /// Add a round whole, before the first of its changes is made.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "for the verbs that read the log")
    )]
    pub(crate) fn plan(&mut self, changes: Vec<Change>, ends: Ends) -> anyhow::Result<()> {
        self.change(|entry| {
            let begun = entry.rounds.get(entry.written);
            if begun.is_some_and(|round| round.how == How::Recorded) {
                return Err(crate::untokened!(
                    InternalInvariant,
                    "log entry {} has a round begun and not ended",
                    entry.head.id
                ));
            }
            entry.rounds.push(Round {
                how: How::Planned,
                changes,
                ends: Some(ends),
            });
            Ok(())
        })
    }

    /// Count the next planned round as written whole.
    pub(crate) fn wrote_round(&mut self) -> anyhow::Result<()> {
        self.change(|entry| {
            match entry.rounds.get(entry.written) {
                Some(round) if round.how == How::Planned => entry.written += 1,
                _ => {
                    return Err(crate::untokened!(
                        InternalInvariant,
                        "log entry {} has no planned round to write",
                        entry.head.id
                    ))
                }
            }
            Ok(())
        })
    }

    /// Add `changes` to the round this run of the verb is, before the first of
    /// them is made.
    pub(crate) fn record(&mut self, changes: Vec<Change>) -> anyhow::Result<()> {
        self.change(|entry| {
            being_recorded(entry)?.changes.extend(changes);
            Ok(())
        })
    }

    /// Say that the checkout `goes` is of holds what it says, in place of what
    /// the round said of that, before the checkout goes.
    pub(crate) fn takes(&mut self, goes: Change) -> anyhow::Result<()> {
        self.change(|entry| {
            let written = entry.written;
            let changes = match entry.rounds.get_mut(written) {
                Some(round) => &mut round.changes,
                None => &mut being_recorded(entry)?.changes,
            };
            changes.retain(|change| !change.holds_what_the_same_checkout_held(&goes));
            changes.insert(0, goes);
            Ok(())
        })
    }

    /// The verb returns, and all it recorded is made: the round is whole.
    pub(crate) fn end_round(&mut self, ends: Ends) -> anyhow::Result<()> {
        self.change(|entry| {
            being_recorded(entry)?.ends = Some(ends);
            entry.written += 1;
            Ok(())
        })
    }

    pub(crate) fn add_note(&mut self, repo: &str, text: &str) -> anyhow::Result<()> {
        self.change(|entry| {
            let note = Note {
                repo: repo.to_owned(),
                text: text.to_owned(),
            };
            if !entry.notes.contains(&note) {
                entry.notes.push(note);
            }
            Ok(())
        })
    }

    fn change(
        &mut self,
        edit: impl FnOnce(&mut Entry) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        if self.entry.reads() == Stands::Ended {
            return Err(crate::untokened!(
                InternalInvariant,
                "log entry {} has ended, and is not changed any more",
                self.entry.head.id
            ));
        }
        let stands = std::fs::read(&self.path)
            .with_context(|| format!("reading {}", self.path.display()))?;
        if stands != to_bytes(&self.entry)? {
            return Err(crate::untokened!(
                InternalInvariant,
                "log entry {} was changed by another process",
                self.entry.head.id
            ));
        }
        let mut next = self.entry.clone();
        edit(&mut next)?;
        next.head.stands = next.reads();
        durable_file::replace(&self.path, &to_bytes(&next)?)?;
        self.entry = next;
        Ok(())
    }
}

fn heads<'a>(entries: &'a [Entry], unreadable: &'a [Unreadable]) -> Vec<&'a Head> {
    let foreign = unreadable.iter().filter_map(|u| u.why.head.as_deref());
    entries.iter().map(|e| &e.head).chain(foreign).collect()
}

/// The round being recorded, begun where none is.
fn being_recorded(entry: &mut Entry) -> anyhow::Result<&mut Round> {
    match entry.rounds.get(entry.written) {
        Some(round) if round.how == How::Planned => {
            return Err(crate::untokened!(
                InternalInvariant,
                "log entry {} has a planned round not yet written",
                entry.head.id
            ))
        }
        Some(_) => {}
        None => entry.rounds.push(Round {
            how: How::Recorded,
            changes: Vec::new(),
            ends: None,
        }),
    }
    Ok(&mut entry.rounds[entry.written])
}

fn to_bytes(entry: &Entry) -> anyhow::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec_pretty(entry)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn suffix(attempt: usize) -> String {
    static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let digest = Sha256::digest(format!(
        "{} {serial} {nanos} {attempt} {:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    digest[..4].iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests;
