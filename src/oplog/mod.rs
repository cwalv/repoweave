//! The cross-repo operation log: one JSON file per entry, kept beside the
//! primary's other state. It names neither an engine nor a version control
//! tool; ids, ref names, branch records and markers are plain values to it.
#![expect(dead_code)]

pub(crate) mod entry;

use crate::durable_file::{self, CreateNewError};
use anyhow::{bail, Context};
use entry::{
    parse, whole, Ends, How, Listed, Note, OpenEntry, Part, Read, Reads, Round, Seen, State,
    Unreadable, Who, Why,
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
}

/// What [`Log::write_again`] made of the parts it was given.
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

    pub(crate) fn entry(&self, id: &str) -> anyhow::Result<Entry> {
        let file = self.file_of(id);
        let bytes = std::fs::read(&file).with_context(|| format!("no log entry {id}"))?;
        match parse(&bytes) {
            Read::Entry(entry) => Ok(*entry),
            Read::Unreadable(why) => bail!("{}", Unreadable { file, why }),
        }
    }

    /// What each entry that can be read reads as.
    pub(crate) fn states(&self) -> anyhow::Result<BTreeMap<String, State>> {
        Ok(entry::states(&self.entries()?.0))
    }

    /// Entries open or stopped, however their process fares: whether it is
    /// gone is [`Entry::holder_gone`]'s to say, never this list's. One that an
    /// unfinished abort is taking back is not among them, since that abort is.
    pub(crate) fn open_entries(&self) -> anyhow::Result<Vec<OpenEntry>> {
        let (entries, unreadable) = self.entries()?;
        let states = entry::states(&entries);
        let open = entries
            .into_iter()
            .filter(|e| matches!(states[&e.id], State::Open | State::Stopped))
            .map(|e| OpenEntry::Entry(Box::new(e)));
        let unreadable = unreadable.into_iter().map(OpenEntry::Unreadable);
        Ok(open.chain(unreadable).collect())
    }

    /// Delete each file that cannot be read as an entry, and give their names.
    pub(crate) fn discard_unreadable(&self) -> anyhow::Result<Vec<PathBuf>> {
        let (_, unreadable) = self.entries()?;
        let files = unreadable.into_iter().map(|u| u.file);
        files
            .map(|file| {
                durable_file::remove_named(&file)
                    .with_context(|| format!("removing {}", file.display()))?;
                Ok(file)
            })
            .collect()
    }

    /// Write each entry again that has no file, from what the repos keep of
    /// it: the text of an [`Entry::part`], under the entry's id.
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
                Ok(entry) if entry.id == id => entry,
                Ok(entry) => {
                    let why = format!("what is kept under it is entry {}", entry.id);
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

    /// Refuse where a workspace of `new` has an open entry other than the one
    /// `new` takes back, or where a file cannot be read, since that may be one.
    fn refuse_beside_open(&self, new: &New) -> anyhow::Result<()> {
        for open in self.open_entries()? {
            let entry = match open {
                OpenEntry::Unreadable(unreadable) => bail!("{unreadable}"),
                OpenEntry::Entry(entry) => entry,
            };
            let shared = entry.workspaces.iter().find(|w| new.workspaces.contains(w));
            if let Some(workspace) = shared.filter(|_| new.takes_back.as_ref() != Some(&entry.id)) {
                bail!(
                    "`rwv {}` is not finished in {workspace} (log entry {})",
                    entry.verb,
                    entry.id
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
        may_go: &dyn Fn(&Entry) -> bool,
    ) -> anyhow::Result<Writing> {
        let writing = self.begin_at(now_ms(), new)?;
        let _ = self.prune_at(now_ms(), may_go);
        Ok(writing)
    }

    fn begin_at(&self, now: u64, new: New) -> anyhow::Result<Writing> {
        self.refuse_beside_open(&new)?;
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        for attempt in 0..SUFFIX_TRIES {
            let id = format!("{now:013}-{}", suffix(attempt));
            let entry = Entry {
                version: entry::VERSION,
                release: env!("CARGO_PKG_VERSION").to_owned(),
                id,
                created_ms: now,
                verb: new.verb.clone(),
                args: new.args.clone(),
                who: new.who.clone(),
                workspaces: new.workspaces.clone(),
                takes_back: new.takes_back.clone(),
                seen: new.seen.clone(),
                rounds: Vec::new(),
                written: 0,
                notes: Vec::new(),
            };
            let path = self.file_of(&entry.id);
            match durable_file::create_new(&path, &to_bytes(&entry)?) {
                Ok(()) => return Ok(Writing { path, entry }),
                Err(CreateNewError::AlreadyExists) => continue,
                Err(CreateNewError::Io(e)) => {
                    return Err(e).with_context(|| format!("writing {}", path.display()))
                }
                Err(CreateNewError::NoExclusivePublish(e)) => return Err(e),
            }
        }
        bail!("no free name for a log entry in {}", self.dir.display())
    }

    /// Take up an open or stopped entry again, to add to it.
    pub(crate) fn resume(&self, id: &str) -> anyhow::Result<Writing> {
        let entry = self.entry(id)?;
        match self.states()?.get(id) {
            Some(State::Open | State::Stopped) => Ok(Writing {
                path: self.file_of(id),
                entry,
            }),
            Some(State::GoingBack { by }) => {
                bail!("log entry {id} is being taken back by {by}, which is not finished")
            }
            _ => bail!("log entry {id} is not open"),
        }
    }

    /// Remove entries older than the retention, except those open, stopped or
    /// going back, and what an unfinished entry takes back. A file that is not
    /// a readable entry is never removed. Returns the ids removed.
    pub(crate) fn prune(&self, may_go: &dyn Fn(&Entry) -> bool) -> anyhow::Result<Vec<String>> {
        self.prune_at(now_ms(), may_go)
    }

    /// One that takes an entry back goes only with it, or after it, or that
    /// entry would read as not taken back. `may_go` is asked about what would
    /// otherwise go, and a refusal keeps the entry.
    fn prune_at(&self, now: u64, may_go: &dyn Fn(&Entry) -> bool) -> anyhow::Result<Vec<String>> {
        let (entries, _) = self.entries()?;
        let states = entry::states(&entries);
        let unfinished = |e: &&Entry| {
            matches!(
                states[&e.id],
                State::Open | State::Stopped | State::GoingBack { .. }
            )
        };
        let kept: BTreeSet<&str> = entries
            .iter()
            .filter(unfinished)
            .flat_map(|e| [Some(e.id.as_str()), e.takes_back.as_deref()])
            .flatten()
            .collect();
        let cutoff = now.saturating_sub(RETENTION_MS);
        let mut going: BTreeSet<&str> = entries
            .iter()
            .filter(|e| e.created_ms < cutoff && !kept.contains(e.id.as_str()) && may_go(e))
            .map(|e| e.id.as_str())
            .collect();
        loop {
            let stays = |id: &str| entries.iter().any(|e| e.id == id) && !going.contains(id);
            let held: Vec<&str> = entries
                .iter()
                .filter(|e| going.contains(e.id.as_str()))
                .filter(|e| e.takes_back.as_deref().is_some_and(stays))
                .map(|e| e.id.as_str())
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
            removed.push(id.to_owned());
        }
        Ok(removed)
    }

    fn file_of(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }
}

impl Writing {
    pub(crate) fn entry(&self) -> &Entry {
        &self.entry
    }

    /// Add a round whole, before the first of its changes is made.
    pub(crate) fn plan(&mut self, changes: Vec<Change>, ends: Ends) -> anyhow::Result<()> {
        self.change(|entry| {
            let begun = entry.rounds.get(entry.written);
            if begun.is_some_and(|round| round.how == How::Recorded) {
                bail!("log entry {} has a round begun and not ended", entry.id);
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
                _ => bail!("log entry {} has no planned round to write", entry.id),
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
            entry.notes.push(Note {
                repo: repo.to_owned(),
                text: text.to_owned(),
            });
            Ok(())
        })
    }

    fn change(
        &mut self,
        edit: impl FnOnce(&mut Entry) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        if self.entry.reads() == Reads::Ended {
            bail!(
                "log entry {} has ended, and is not changed any more",
                self.entry.id
            );
        }
        let stands = std::fs::read(&self.path)
            .with_context(|| format!("reading {}", self.path.display()))?;
        if stands != to_bytes(&self.entry)? {
            bail!("log entry {} was changed by another process", self.entry.id);
        }
        let mut next = self.entry.clone();
        edit(&mut next)?;
        durable_file::replace(&self.path, &to_bytes(&next)?)?;
        self.entry = next;
        Ok(())
    }
}

/// The round being recorded, begun where none is.
fn being_recorded(entry: &mut Entry) -> anyhow::Result<&mut Round> {
    match entry.rounds.get(entry.written) {
        Some(round) if round.how == How::Planned => {
            bail!("log entry {} has a planned round not yet written", entry.id)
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
