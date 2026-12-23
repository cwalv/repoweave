//! The cross-repo operation log: one JSON file per entry, kept beside the
//! primary's other state. It names neither an engine nor a version control
//! tool; ids, ref names, branch records and markers are plain values to it.
#![expect(dead_code)]

mod entry;

use crate::durable_file::{self, CreateNewError};
use anyhow::{bail, Context};
pub(crate) use entry::{
    inverse, Change, Entry, Note, Phase, Rewrite, Seen, State, Who, WorkweaveFiles,
};
use entry::{parse, Listed, Read};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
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
    pub(crate) undoes: Option<String>,
    pub(crate) seen: Vec<Seen>,
    pub(crate) waits_on: Vec<String>,
}

/// An entry this process is writing. Every change is published whole before
/// the call returns.
pub(crate) struct Writing {
    path: PathBuf,
    entry: Entry,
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
                    read: parse(&bytes),
                    file,
                }),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("reading {}", file.display())),
            }
        }
        Ok(listed)
    }

    /// The id of every entry with a file here, readable or not.
    pub(crate) fn ids(&self) -> anyhow::Result<std::collections::BTreeSet<String>> {
        let stem = |l: &Listed| Some(l.file.file_stem()?.to_str()?.to_owned());
        Ok(self.list()?.iter().filter_map(stem).collect())
    }

    pub(crate) fn entries(&self) -> anyhow::Result<Vec<Entry>> {
        Ok(self
            .list()?
            .into_iter()
            .filter_map(|l| match l.read {
                Read::Entry(entry) => Some(*entry),
                _ => None,
            })
            .collect())
    }

    pub(crate) fn entry(&self, id: &str) -> anyhow::Result<Entry> {
        let file = self.file_of(id);
        let bytes = std::fs::read(&file).with_context(|| format!("no log entry {id}"))?;
        match parse(&bytes) {
            Read::Entry(entry) => Ok(*entry),
            Read::UnknownVersion(v) => bail!(
                "{} has version {v}, which this rwv cannot read",
                file.display()
            ),
            Read::Torn(why) => bail!("{} is unreadable: {why}", file.display()),
        }
    }

    /// The entries no other entry names as a parent.
    pub(crate) fn heads(&self) -> anyhow::Result<Vec<String>> {
        Ok(heads_of(&self.entries()?))
    }

    pub(crate) fn states(&self) -> anyhow::Result<std::collections::BTreeMap<String, State>> {
        Ok(entry::states(&self.entries()?))
    }

    /// Entries still open, however their process fares: whether it is gone is
    /// [`Entry::holder_gone`]'s to say, never this list's.
    pub(crate) fn open_entries(&self) -> anyhow::Result<Vec<Entry>> {
        let entries = self.entries()?;
        let states = entry::states(&entries);
        Ok(entries
            .into_iter()
            .filter(|e| states[&e.id] == State::Open)
            .collect())
    }

    /// Write a new open entry on top of the heads seen now. Nothing is locked:
    /// two entries made at once are two heads. Old entries are then pruned, as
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
        let parents = self.heads()?;
        self.begin_on(now, parents, new)
    }

    fn begin_on(&self, now: u64, parents: Vec<String>, new: New) -> anyhow::Result<Writing> {
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        for attempt in 0..SUFFIX_TRIES {
            let id = format!("{now:013}-{}", suffix(attempt));
            let entry = Entry {
                version: entry::VERSION,
                id,
                created_ms: now,
                verb: new.verb.clone(),
                args: new.args.clone(),
                who: new.who.clone(),
                parents: parents.clone(),
                undoes: new.undoes.clone(),
                seen: new.seen.clone(),
                rounds: Vec::new(),
                notes: Vec::new(),
                phase: Phase::Open,
                waits_on: new.waits_on.clone(),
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

    /// Take up an open entry again, as whoever finishes it or takes it back.
    pub(crate) fn resume(&self, id: &str) -> anyhow::Result<Writing> {
        let entry = self.entry(id)?;
        if self.states()?.get(id) != Some(&State::Open) {
            bail!("log entry {id} is not open");
        }
        Ok(Writing {
            path: self.file_of(id),
            entry,
        })
    }

    /// Remove entries older than the retention, except open ones and the
    /// entries they were written on top of, back to the last finished one. A
    /// file that is not a readable entry is never removed. Returns the ids
    /// removed.
    pub(crate) fn prune(&self, may_go: &dyn Fn(&Entry) -> bool) -> anyhow::Result<Vec<String>> {
        self.prune_at(now_ms(), may_go)
    }

    /// An undo goes only with, or after, the entry it takes back, or that
    /// entry would read as not taken back. `may_go` is asked about what would
    /// otherwise go, and a refusal keeps the entry.
    fn prune_at(&self, now: u64, may_go: &dyn Fn(&Entry) -> bool) -> anyhow::Result<Vec<String>> {
        let listed = self.list()?;
        let mut readable: BTreeMap<&str, (&Entry, &Path)> = BTreeMap::new();
        let mut all = Vec::new();
        for l in &listed {
            match &l.read {
                Read::Entry(entry) => {
                    readable.insert(&entry.id, (entry, &l.file));
                    all.push((**entry).clone());
                }
                Read::UnknownVersion(_) | Read::Torn(_) => {}
            }
        }
        let states = entry::states(&all);
        let mut kept: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        let mut walk: Vec<&str> = readable
            .keys()
            .copied()
            .filter(|id| states[*id] == State::Open)
            .collect();
        while let Some(id) = walk.pop() {
            if !kept.insert(id) {
                continue;
            }
            let (entry, _) = readable[id];
            if states[id] != State::Open {
                continue;
            }
            walk.extend(
                entry
                    .parents
                    .iter()
                    .map(String::as_str)
                    .filter(|p| readable.contains_key(p)),
            );
        }
        let cutoff = now.saturating_sub(RETENTION_MS);
        let mut going: std::collections::BTreeSet<&str> = readable
            .iter()
            .filter(|(id, (entry, _))| {
                entry.created_ms < cutoff && !kept.contains(*id) && may_go(entry)
            })
            .map(|(id, _)| *id)
            .collect();
        loop {
            let held: Vec<&str> = going
                .iter()
                .copied()
                .filter(|id| {
                    readable[id].0.undoes.as_deref().is_some_and(|target| {
                        readable.contains_key(target) && !going.contains(target)
                    })
                })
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
            let file = readable[id].1;
            durable_file::remove_named(file)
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

    /// Write the changes of a round before the first of them is made.
    pub(crate) fn add_round(&mut self, changes: Vec<Change>) -> anyhow::Result<()> {
        self.entry.rounds.push(changes);
        self.publish()
    }

    pub(crate) fn add_note(&mut self, repo: &str, text: &str) -> anyhow::Result<()> {
        self.entry.notes.push(Note {
            repo: repo.to_owned(),
            text: text.to_owned(),
        });
        self.publish()
    }

    pub(crate) fn wait_on(&mut self, waits_on: Vec<String>) -> anyhow::Result<()> {
        self.entry.waits_on = waits_on;
        self.publish()
    }

    pub(crate) fn finish(mut self) -> anyhow::Result<Entry> {
        self.entry.phase = Phase::Done;
        self.entry.waits_on.clear();
        self.publish()?;
        Ok(self.entry)
    }

    fn publish(&self) -> anyhow::Result<()> {
        durable_file::replace(&self.path, &to_bytes(&self.entry)?)
    }
}

fn heads_of(entries: &[Entry]) -> Vec<String> {
    let named: std::collections::BTreeSet<&str> = entries
        .iter()
        .flat_map(|e| e.parents.iter().map(String::as_str))
        .collect();
    entries
        .iter()
        .filter(|e| !named.contains(e.id.as_str()))
        .map(|e| e.id.clone())
        .collect()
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
