use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

pub(crate) const VERSION: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub(crate) version: u32,
    /// The rwv release that wrote it.
    pub(crate) release: String,
    pub(crate) id: String,
    pub(crate) created_ms: u64,
    pub(crate) verb: String,
    pub(crate) args: Vec<String>,
    pub(crate) who: Who,
    /// Every workspace it touches. Each has at most one open entry.
    pub(crate) workspaces: Vec<String>,
    /// The entry this one takes back, when it is an undo or an abort.
    pub(crate) takes_back: Option<String>,
    pub(crate) seen: Vec<Seen>,
    /// Each is one run of the verb, up to its return, or one that was planned
    /// whole. A verb that goes on after a stop adds one.
    pub(crate) rounds: Vec<Round>,
    /// How many of `rounds` are written whole: all that is kept of progress.
    pub(crate) written: usize,
    pub(crate) notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Round {
    pub(crate) how: How,
    pub(crate) changes: Vec<Change>,
    /// Absent while a recorded round is being written.
    pub(crate) ends: Option<Ends>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum How {
    /// Every change was in it before the first was made.
    Planned,
    /// Each change was added just before it was made. Cut short, it does not
    /// say what was still to come.
    Recorded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
pub(crate) enum Ends {
    Whole,
    /// `waits_on` is what a person is to settle before the verb goes on.
    AtAStop {
        waits_on: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Who {
    pub(crate) workspace: String,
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
    /// A file in no repo, by its absolute path: a workweave's index entry or
    /// marker, a workspace's state.
    File {
        path: String,
        old: Option<Bytes>,
        new: Option<Bytes>,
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
    /// Absent where the commit is back that a replay had dropped.
    pub(crate) original: Option<String>,
    /// Absent where the replay dropped the commit.
    pub(crate) copy: Option<String>,
}

/// A file's bytes, written as text where they are text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Spelled", into = "Spelled")]
pub(crate) struct Bytes(pub(crate) Vec<u8>);

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Spelled {
    Text(String),
    Bytes(Vec<u8>),
}

impl From<Spelled> for Bytes {
    fn from(spelled: Spelled) -> Self {
        match spelled {
            Spelled::Text(text) => Bytes(text.into_bytes()),
            Spelled::Bytes(bytes) => Bytes(bytes),
        }
    }
}

impl From<Bytes> for Spelled {
    fn from(Bytes(bytes): Bytes) -> Self {
        String::from_utf8(bytes).map_or_else(|e| Spelled::Bytes(e.into_bytes()), Spelled::Text)
    }
}

/// How far an entry has come, by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reads {
    /// To be finished or taken back.
    Open,
    Stopped,
    Ended,
}

/// What an entry reads as, given the entries that take one back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum State {
    Open,
    Stopped,
    Ended,
    /// It was open or stopped, and an abort that has not ended is taking it
    /// back. The abort is the one to finish.
    GoingBack {
        by: String,
    },
    TakenBack {
        by: String,
    },
}

impl Change {
    /// The repo it is made in; none for a file in no repo.
    pub(crate) fn repo(&self) -> Option<&str> {
        match self {
            Change::Ref { repo, .. }
            | Change::Rewritten { repo, .. }
            | Change::Checkout { repo, .. }
            | Change::BranchRecord { repo, .. }
            | Change::Capture { repo, .. }
            | Change::PutBack { repo, .. } => Some(repo),
            Change::File { .. } => None,
        }
    }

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
            Change::File { path, old, new } => Change::File {
                path,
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
    pub(crate) fn this_process(workspace: &str) -> Who {
        Who {
            workspace: workspace.to_owned(),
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
        let changes = self.rounds.iter().flat_map(|round| &round.changes);
        changes.cloned().collect()
    }

    pub(crate) fn reads(&self) -> Reads {
        match self.rounds.last() {
            Some(last) if self.written == self.rounds.len() => match last.ends {
                Some(Ends::AtAStop { .. }) => Reads::Stopped,
                _ => Reads::Ended,
            },
            _ => Reads::Open,
        }
    }

    /// Whether the rounds and their count can be of one entry.
    fn holds_together(&self) -> bool {
        let written_end = self
            .rounds
            .iter()
            .take(self.written)
            .all(|r| r.ends.is_some());
        let planned_end = self
            .rounds
            .iter()
            .all(|r| r.how == How::Recorded || r.ends.is_some());
        self.written <= self.rounds.len() && written_end && planned_end
    }

    /// The rounds still to be written, for a run that goes on from the entry
    /// alone. A recorded one does not say what was still to come.
    pub(crate) fn to_do(&self) -> anyhow::Result<&[Round]> {
        match self.rounds.last() {
            Some(last) if last.how == How::Recorded => anyhow::bail!(
                "log entry {} lists what `rwv {verb}` did, not what is left to do: `rwv {verb} \
                 --continue` goes on with it",
                self.id,
                verb = self.verb
            ),
            _ => Ok(&self.rounds[self.written..]),
        }
    }

    /// The changes that take this entry back, newest first over all rounds.
    pub(crate) fn inverse(&self) -> Vec<Change> {
        inverse(&self.changes())
    }
}

#[derive(Debug)]
pub(crate) enum Read {
    Entry(Box<Entry>),
    Unreadable(Why),
}

impl Read {
    /// This, as read from `file`, which is named by the entry's id.
    pub(crate) fn named(self, file: &Path) -> Read {
        match self {
            Read::Entry(entry) if file.file_stem() != Some(OsStr::new(&entry.id)) => {
                Read::Unreadable(Why {
                    release: Some(entry.release),
                    version: None,
                    detail: format!("it holds entry {}", entry.id),
                })
            }
            read => read,
        }
    }
}

/// Why a file is no entry this release can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Why {
    /// The release that wrote it, where it says so.
    pub(crate) release: Option<String>,
    /// The version it gives, where it is not this one.
    pub(crate) version: Option<String>,
    pub(crate) detail: String,
}

#[derive(Debug)]
pub(crate) struct Listed {
    pub(crate) file: PathBuf,
    pub(crate) read: Read,
}

/// An entry that reads as open, or may be: one that cannot be read counts.
#[derive(Debug)]
pub(crate) enum OpenEntry {
    Entry(Box<Entry>),
    Unreadable(Unreadable),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unreadable {
    pub(crate) file: PathBuf,
    pub(crate) why: Why,
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let writer = match &self.release {
            Some(release) => format!("rwv {release}"),
            None => "an rwv release that records no version in it".to_owned(),
        };
        match &self.version {
            Some(version) => write!(
                f,
                "{writer} wrote it, in version {version}, and this release cannot read that"
            ),
            None => write!(f, "{writer} wrote it, and it is not whole: {}", self.detail),
        }
    }
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: {}. It counts as open. The rwv that wrote it finishes or aborts it; `rwv abort \
             --discard-unreadable-record` ends it",
            self.file.display(),
            self.why
        )
    }
}

fn unreadable(value: Option<&serde_json::Value>, detail: impl std::fmt::Display) -> Why {
    let version = value.and_then(|v| v.get("version"));
    Why {
        release: value
            .and_then(|v| v.get("release")?.as_str())
            .map(str::to_owned),
        version: version
            .filter(|v| v.as_u64() != Some(u64::from(VERSION)))
            .map(ToString::to_string),
        detail: detail.to_string(),
    }
}

/// One of this version, or why it is not.
fn versioned<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, Why> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| unreadable(None, e))?;
    if value.get("version").and_then(serde_json::Value::as_u64) != Some(u64::from(VERSION)) {
        return Err(unreadable(
            Some(&value),
            "it gives no version of this release's",
        ));
    }
    serde_json::from_value(value.clone()).map_err(|e| unreadable(Some(&value), e))
}

pub(crate) fn parse(bytes: &[u8]) -> Read {
    match versioned::<Entry>(bytes) {
        Ok(entry) if entry.holds_together() => Read::Entry(Box::new(entry)),
        Ok(entry) => Read::Unreadable(Why {
            release: Some(entry.release),
            version: None,
            detail: "its rounds and their count disagree".to_owned(),
        }),
        Err(why) => Read::Unreadable(why),
    }
}

/// What one repo keeps of an entry: the changes made in it and those made in
/// no repo, and the repo of every change, so that all repos' parts make the
/// entry again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Part {
    version: u32,
    release: String,
    repo: String,
    entry: Entry,
    /// For each round, the repo of each change of it, in order.
    order: Vec<Vec<Option<String>>>,
}

impl Part {
    pub(crate) fn render(&self) -> String {
        serde_json::to_string_pretty(self).expect("a part serializes")
    }

    pub(crate) fn parse(text: &str) -> Result<Part, Why> {
        versioned(text.as_bytes())
    }

    pub(crate) fn id(&self) -> &str {
        &self.entry.id
    }

    /// A part written later says more: a change more, or a round more ended.
    fn age(&self) -> (usize, usize, usize) {
        let changes = self.order.iter().map(Vec::len).sum();
        (changes, self.order.len(), self.entry.written)
    }
}

/// The entry `parts` are of, or what is missing from it.
pub(crate) fn whole(parts: &[Part]) -> Result<Entry, String> {
    let newest = parts.iter().max_by_key(|part| part.age());
    let newest = newest.ok_or("no repo holds a part of it")?;
    let mut entry = newest.entry.clone();
    for (n, order) in newest.order.iter().enumerate() {
        let mut taken: BTreeMap<Option<&str>, usize> = BTreeMap::new();
        let mut changes = Vec::new();
        for repo in order {
            let repo = repo.as_deref();
            let holder = match repo {
                None => Some(newest),
                Some(repo) => parts.iter().find(|part| part.repo == repo),
            };
            let at = taken.entry(repo).or_default();
            let of_repo = |part: &Part| {
                let round = part.entry.rounds.get(n)?;
                let mut own = round.changes.iter().filter(|c| c.repo() == repo);
                own.nth(*at).cloned()
            };
            let Some(change) = holder.and_then(of_repo) else {
                let repo = repo.unwrap_or("no repo");
                return Err(format!("the changes in {repo} are missing from it"));
            };
            changes.push(change);
            *at += 1;
        }
        entry.rounds[n].changes = changes;
    }
    match entry.holds_together() {
        true => Ok(entry),
        false => Err("its rounds and their count disagree".to_owned()),
    }
}

impl Entry {
    /// What `repo` is to keep of this entry.
    pub(crate) fn part(&self, repo: &str) -> Part {
        let repo_of = |change: &Change| change.repo().map(str::to_owned);
        let order = self.rounds.iter();
        let order = order.map(|round| round.changes.iter().map(repo_of).collect());
        let mut entry = self.clone();
        for round in &mut entry.rounds {
            round
                .changes
                .retain(|c| c.repo().is_none_or(|of| of == repo));
        }
        Part {
            version: VERSION,
            release: self.release.clone(),
            repo: repo.to_owned(),
            order: order.collect(),
            entry,
        }
    }
}

/// The entries that take each one back.
fn takers(entries: &[Entry]) -> BTreeMap<&str, Vec<&Entry>> {
    let mut found: BTreeMap<&str, Vec<&Entry>> = BTreeMap::new();
    for e in entries {
        if let Some(target) = &e.takes_back {
            found.entry(target.as_str()).or_default().push(e);
        }
    }
    found
}

/// What each entry reads as. One that takes another back stands when it has
/// ended and none that stands takes it back in turn.
pub(crate) fn states(entries: &[Entry]) -> BTreeMap<String, State> {
    let takers = takers(entries);
    fn taker<'a>(
        e: &'a Entry,
        takers: &BTreeMap<&str, Vec<&'a Entry>>,
        visiting: &mut BTreeSet<&'a str>,
        ended: bool,
    ) -> Option<&'a Entry> {
        visiting.insert(e.id.as_str());
        let of = takers.get(e.id.as_str()).into_iter().flatten().copied();
        let found = of
            .filter(|u| (u.reads() == Reads::Ended) == ended)
            .filter(|u| !visiting.contains(u.id.as_str()))
            .collect::<Vec<_>>()
            .into_iter()
            .find(|u| taker(u, takers, visiting, true).is_none());
        visiting.remove(e.id.as_str());
        found
    }
    let state = |e: &Entry| {
        let by = |ended| taker(e, &takers, &mut BTreeSet::new(), ended).map(|u| u.id.clone());
        match (by(true), e.reads()) {
            (Some(by), _) => State::TakenBack { by },
            (None, Reads::Ended) => State::Ended,
            (None, unfinished) => match (by(false), unfinished) {
                (Some(by), _) => State::GoingBack { by },
                (None, Reads::Stopped) => State::Stopped,
                (None, _) => State::Open,
            },
        }
    };
    entries.iter().map(|e| (e.id.clone(), state(e))).collect()
}
