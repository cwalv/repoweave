use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub(crate) const VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub(crate) version: u32,
    pub(crate) id: String,
    pub(crate) created_ms: u64,
    pub(crate) verb: String,
    pub(crate) args: Vec<String>,
    pub(crate) who: Who,
    pub(crate) parents: Vec<String>,
    /// The entry this one takes back, when it is an undo or an abort.
    pub(crate) undoes: Option<String>,
    pub(crate) seen: Vec<Seen>,
    /// A verb that stopped adds a round when it goes on. A round is written
    /// before its first change is made.
    pub(crate) rounds: Vec<Vec<Change>>,
    pub(crate) notes: Vec<Note>,
    pub(crate) phase: Phase,
    pub(crate) waits_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Who {
    pub(crate) workweave: String,
    pub(crate) host: String,
    pub(crate) pid: u32,
}

/// The tip of a repo the verb's plan was made from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Seen {
    pub(crate) repo: String,
    pub(crate) tip: String,
}

/// For a person reading the log; nothing reads it to decide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Note {
    pub(crate) repo: String,
    pub(crate) text: String,
}

/// An absent `old` or `new` is a thing made or deleted. Which of a change's
/// two sides the world shows says whether it is done; [`Change::Rewritten`]
/// and [`Change::Capture`] have no such side, and their effects are read from
/// the changes that move refs and checkouts beside them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub(crate) enum Change {
    Ref {
        repo: String,
        name: String,
        old: Option<String>,
        new: Option<String>,
    },
    /// `commits` holds each commit with the copy made of it; an inverse
    /// holds the same pairs the other way round.
    Rewritten { repo: String, commits: Vec<Rewrite> },
    Checkout {
        repo: String,
        checkout: String,
        branch: Option<String>,
        old: Option<String>,
        new: Option<String>,
    },
    BranchRecord {
        repo: String,
        branch: String,
        old: Option<String>,
        new: Option<String>,
    },
    Workweave {
        repo: String,
        old: Option<WorkweaveFiles>,
        new: Option<WorkweaveFiles>,
    },
    /// Files the verb replaces, held under `name` for [`Change::PutBack`].
    Capture {
        repo: String,
        checkout: String,
        name: String,
    },
    PutBack {
        repo: String,
        checkout: String,
        name: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Rewrite {
    pub(crate) original: String,
    pub(crate) copy: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkweaveFiles {
    pub(crate) index_entry: String,
    pub(crate) marker: String,
}

/// What the file says. Whether an entry has been taken back is not in it: see
/// [`State`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Open,
    Done,
}

/// What an entry reads as, given which undo entries stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum State {
    Open,
    Done,
    TakenBack { by: String },
}

impl Change {
    /// The change that takes this one back: old and new exchanged.
    pub(crate) fn inverted(&self) -> Change {
        match self.clone() {
            Change::Ref {
                repo,
                name,
                old,
                new,
            } => Change::Ref {
                repo,
                name,
                old: new,
                new: old,
            },
            Change::Rewritten { repo, commits } => Change::Rewritten {
                repo,
                commits: commits
                    .into_iter()
                    .map(|r| Rewrite {
                        original: r.copy,
                        copy: r.original,
                    })
                    .collect(),
            },
            Change::Checkout {
                repo,
                checkout,
                branch,
                old,
                new,
            } => Change::Checkout {
                repo,
                checkout,
                branch,
                old: new,
                new: old,
            },
            Change::BranchRecord {
                repo,
                branch,
                old,
                new,
            } => Change::BranchRecord {
                repo,
                branch,
                old: new,
                new: old,
            },
            Change::Workweave { repo, old, new } => Change::Workweave {
                repo,
                old: new,
                new: old,
            },
            Change::Capture {
                repo,
                checkout,
                name,
            } => Change::PutBack {
                repo,
                checkout,
                name,
            },
            Change::PutBack {
                repo,
                checkout,
                name,
            } => Change::Capture {
                repo,
                checkout,
                name,
            },
        }
    }
}

/// What takes `changes` back: each inverted, last first.
pub(crate) fn inverse(changes: &[Change]) -> Vec<Change> {
    changes.iter().rev().map(Change::inverted).collect()
}

impl Who {
    pub(crate) fn this_process(workweave: &str) -> Who {
        Who {
            workweave: workweave.to_owned(),
            host: crate::liveness::host(),
            pid: std::process::id(),
        }
    }
}

impl Entry {
    pub(crate) fn holder_gone(&self) -> bool {
        crate::liveness::holder_is_gone(&crate::liveness::body_of(self.who.pid, &self.who.host))
    }

    /// Every change of every round, in the order they were planned.
    pub(crate) fn changes(&self) -> Vec<Change> {
        self.rounds.iter().flatten().cloned().collect()
    }

    /// The changes that take this entry back, newest first over all rounds.
    pub(crate) fn inverse(&self) -> Vec<Change> {
        inverse(&self.changes())
    }
}

#[derive(Debug)]
pub(crate) enum Read {
    Entry(Box<Entry>),
    UnknownVersion(serde_json::Value),
    Torn(String),
}

#[derive(Debug)]
pub(crate) struct Listed {
    pub(crate) file: PathBuf,
    pub(crate) read: Read,
}

pub(crate) fn parse(bytes: &[u8]) -> Read {
    let value: serde_json::Value = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(e) => return Read::Torn(e.to_string()),
    };
    match value.get("version").and_then(serde_json::Value::as_u64) {
        Some(v) if v == u64::from(VERSION) => match serde_json::from_value(value) {
            Ok(entry) => Read::Entry(Box::new(entry)),
            Err(e) => Read::Torn(e.to_string()),
        },
        Some(_) => Read::UnknownVersion(value["version"].clone()),
        None => Read::Torn("no version".to_owned()),
    }
}

/// Which entries stand as taken back, and by which undo. An undo stands when
/// it is done and no standing undo takes it back in turn.
pub(crate) fn states(entries: &[Entry]) -> std::collections::BTreeMap<String, State> {
    use std::collections::{BTreeMap, BTreeSet};
    let by_id: BTreeMap<&str, &Entry> = entries.iter().map(|e| (e.id.as_str(), e)).collect();
    let mut undone_by: BTreeMap<&str, Vec<&Entry>> = BTreeMap::new();
    for e in entries {
        if let Some(target) = &e.undoes {
            undone_by.entry(target.as_str()).or_default().push(e);
        }
    }
    fn standing<'a>(
        e: &'a Entry,
        undone_by: &BTreeMap<&str, Vec<&'a Entry>>,
        visiting: &mut BTreeSet<&'a str>,
    ) -> bool {
        if e.phase != Phase::Done || !visiting.insert(e.id.as_str()) {
            return false;
        }
        let taken_back = undone_by
            .get(e.id.as_str())
            .into_iter()
            .flatten()
            .any(|u| standing(u, undone_by, visiting));
        visiting.remove(e.id.as_str());
        !taken_back
    }
    by_id
        .iter()
        .map(|(id, e)| {
            let by = undone_by
                .get(id)
                .into_iter()
                .flatten()
                .find(|u| standing(u, &undone_by, &mut BTreeSet::from([e.id.as_str()])));
            let state = match (by, e.phase) {
                (Some(u), _) => State::TakenBack { by: u.id.clone() },
                (None, Phase::Open) => State::Open,
                (None, Phase::Done) => State::Done,
            };
            ((*id).to_owned(), state)
        })
        .collect()
}
