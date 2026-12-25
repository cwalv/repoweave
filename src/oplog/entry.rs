use crate::refusal::RefusalKind;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// It goes up where what an entry already says comes to mean something else, or
/// a struct in it gets another field. A kind of change or of end is added
/// without that: a release that does not know the kind cannot read an entry
/// that holds one, and says so.
pub(crate) const VERSION: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub(crate) head: Head,
    pub(crate) verb: String,
    pub(crate) args: Vec<String>,
    pub(crate) who: Who,
    pub(crate) seen: Vec<Seen>,
    /// Each is one run of the verb, up to its return, or one that was planned
    /// whole. A verb that goes on after a stop adds one.
    pub(crate) rounds: Vec<Round>,
    /// How many of `rounds` are written whole: all that is kept of progress.
    pub(crate) written: usize,
    pub(crate) notes: Vec<Note>,
}

/// What an entry's file begins with, and each repo's part of it. Its shape is
/// the one thing no version may change: by it a release judges the entries of
/// every other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Head {
    pub(crate) version: u32,
    /// The rwv release that wrote it.
    pub(crate) release: String,
    pub(crate) id: String,
    pub(crate) created_ms: u64,
    /// Every workspace its verb still holds, the one it was typed for first.
    /// Each has at most one open entry.
    pub(crate) workspaces: Vec<String>,
    /// The entry this one takes back, when it is an undo or an abort.
    pub(crate) takes_back: Option<String>,
    /// What the rounds say, for a release that cannot read them.
    pub(crate) stands: Stands,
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
#[serde(rename_all = "kebab-case")]
pub(crate) enum How {
    /// Every change was in it before the first was made.
    Planned,
    /// Each change was added just before it was made. Cut short, it does not
    /// say what was still to come.
    Recorded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "kebab-case")]
pub(crate) enum Ends {
    Whole,
    /// `waits_on` is what a person is to settle before the verb goes on.
    AtAStop {
        waits_on: Vec<String>,
    },
    /// The verb changed something that no change here says, and is not undone.
    /// It is written before the first of it.
    NotUndone {
        why: String,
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
    /// The branch it is on, where it is on one.
    pub(crate) branch: Option<String>,
    pub(crate) tip: String,
    /// Each remote's copy of a branch here, as last fetched, that stands at
    /// another commit than the branch, by its ref.
    pub(crate) upstream: BTreeMap<String, String>,
}

/// For a person reading the log; nothing reads it to decide. `repo` is empty
/// where it is of the entry's workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Note {
    pub(crate) repo: String,
    pub(crate) text: String,
}

/// An absent `old` or `new` is a thing made or deleted. Which of a change's
/// two sides the world shows says whether it is done; [`Change::Rewritten`]
/// has no such side, and its effect is read from the changes that move refs
/// and checkouts beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "kebab-case")]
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
        /// Its directory, where the change makes it or removes it.
        dir: Option<String>,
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
    /// All that the files and the index of a checkout hold, as the commit a
    /// restore point keeps it as: `old` where a stop or the end of the checkout
    /// takes it away, `new` where it is put back, which is the caller's to do.
    WorkingCopy {
        repo: String,
        checkout: String,
        old: Option<String>,
        new: Option<String>,
    },
    /// A move that took the edits of a checkout along, by the commits that keep
    /// all its files and its index as they were found and as they were left.
    EditsMoved {
        repo: String,
        checkout: String,
        found: String,
        left: String,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Stands {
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
            | Change::WorkingCopy { repo, .. }
            | Change::EditsMoved { repo, .. } => Some(repo),
            Change::File { .. } => None,
        }
    }

    /// Whether this and `other` say what one checkout held, or is to hold.
    pub(crate) fn holds_what_the_same_checkout_held(&self, other: &Change) -> bool {
        let of = |change: &Change| match change {
            Change::WorkingCopy { repo, checkout, .. } => Some((repo.clone(), checkout.clone())),
            _ => None,
        };
        of(self).is_some() && of(self) == of(other)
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
                dir,
                branch,
                old,
                new,
            } => Change::Checkout {
                repo,
                checkout,
                dir,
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
            Change::WorkingCopy {
                repo,
                checkout,
                old,
                new,
            } => Change::WorkingCopy {
                repo,
                checkout,
                old: new,
                new: old,
            },
            Change::EditsMoved {
                repo,
                checkout,
                found,
                left,
            } => Change::EditsMoved {
                repo,
                checkout,
                found: left,
                left: found,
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
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "for the verbs that read the log")
    )]
    pub(crate) fn holder_gone(&self) -> bool {
        crate::liveness::holder_is_gone(&crate::liveness::body_of(self.who.pid, &self.who.host))
    }

    /// Every change of every round, in the order they were planned.
    pub(crate) fn changes(&self) -> Vec<Change> {
        let changes = self.rounds.iter().flat_map(|round| &round.changes);
        changes.cloned().collect()
    }

    /// Why its verb is not undone, where it is one that cannot be.
    pub(crate) fn not_undone(&self) -> Option<&str> {
        self.rounds.iter().find_map(|round| match &round.ends {
            Some(Ends::NotUndone { why }) => Some(why.as_str()),
            _ => None,
        })
    }

    pub(crate) fn reads(&self) -> Stands {
        match self.rounds.last() {
            Some(last) if self.written == self.rounds.len() => match last.ends {
                Some(Ends::AtAStop { .. }) => Stands::Stopped,
                _ => Stands::Ended,
            },
            _ => Stands::Open,
        }
    }

    /// Whether the rounds, their count and the head can be of one entry.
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
        let counted = self.written <= self.rounds.len() && written_end && planned_end;
        counted && self.head.stands == self.reads()
    }

    /// The rounds still to be written, for a run that goes on from the entry
    /// alone. A recorded one does not say what was still to come.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "for the verbs that read the log")
    )]
    pub(crate) fn to_do(&self) -> anyhow::Result<&[Round]> {
        match self.rounds.last() {
            Some(last) if last.how == How::Recorded => crate::refuse!(
                RefusalKind::ContinueGoesOn,
                "log entry {} lists what `rwv {verb}` did, not what is left to do: `rwv {verb} \
                 --continue` goes on with it",
                self.head.id,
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
        let head = match &self {
            Read::Entry(entry) => Some(&entry.head),
            Read::Unreadable(why) => why.head.as_deref(),
        };
        match head.filter(|head| file.file_stem() != Some(OsStr::new(&head.id))) {
            Some(head) => Read::Unreadable(Why {
                head: None,
                release: Some(head.release.clone()),
                detail: format!("it holds entry {}", head.id),
            }),
            None => self,
        }
    }
}

/// Why a file is no entry this release can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Why {
    /// The head, where that can be read and believed.
    pub(crate) head: Option<Box<Head>>,
    /// The release that wrote it, where it says so.
    pub(crate) release: Option<String>,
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

impl Unreadable {
    /// Whether it counts as open in `workspace`, going by `states`: in every
    /// one where not even its head can be read.
    pub(crate) fn open_in(&self, workspace: &str, states: &BTreeMap<String, State>) -> bool {
        match &self.why.head {
            Some(head) => {
                is_open(&states[&head.id]) && head.workspaces.iter().any(|w| w == workspace)
            }
            None => true,
        }
    }
}

pub(crate) fn is_open(state: &State) -> bool {
    matches!(state, State::Open | State::Stopped)
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.release {
            Some(release) => write!(f, "rwv {release} wrote it, ")?,
            None => f.write_str("an rwv release that records no version in it wrote it, ")?,
        }
        match &self.head {
            Some(head) if head.version != VERSION => write!(
                f,
                "in version {}, and this release cannot read that",
                head.version
            ),
            Some(_) => write!(f, "and it holds what this one cannot read: {}", self.detail),
            None => write!(f, "and it is not whole: {}", self.detail),
        }
    }
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}. ", self.file.display(), self.why)?;
        match &self.why.head {
            Some(head) if head.stands == Stands::Ended => {
                f.write_str("Only a release that reads it can take it back")
            }
            head => {
                f.write_str(
                    "The verb it is of is not finished, and has to be ended with the rwv that \
                     wrote it: `rwv abort`, or the verb's own `--continue`. Where that rwv is \
                     gone, this drops the entry, and leaves everything as that verb left it:\n  ",
                )?;
                let head = head.iter();
                let mut workspaces = head.flat_map(|h| &h.workspaces).map(Path::new);
                f.write_str(&match workspaces.find(|w| w.is_dir()) {
                    Some(at) => crate::op_state::discard_unreadable_record_at(at),
                    None => "rwv abort --discard-unreadable-record".to_owned(),
                })
            }
        }
    }
}

/// One of this version, or why it is not.
fn versioned<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, Why> {
    let torn = |e: serde_json::Error| Why {
        head: None,
        release: None,
        detail: format!("{e:#}"),
    };
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(torn)?;
    let head = value.get("head").cloned().unwrap_or_default();
    let release = head
        .get("release")
        .and_then(|r| r.as_str())
        .map(str::to_owned);
    let why = |head: Option<Head>, detail| Why {
        head: head.map(Box::new),
        release: release.clone(),
        detail,
    };
    let head: Head =
        serde_json::from_value(head).map_err(|e| why(None, format!("its head: {e:#}")))?;
    if head.version != VERSION {
        return Err(why(Some(head), "another version's".to_owned()));
    }
    serde_json::from_value(value).map_err(|e| why(Some(head), format!("{e:#}")))
}

pub(crate) fn parse(bytes: &[u8]) -> Read {
    match versioned::<Entry>(bytes) {
        Ok(entry) if entry.holds_together() => Read::Entry(Box::new(entry)),
        Ok(entry) => Read::Unreadable(Why {
            head: None,
            release: Some(entry.head.release),
            detail: DISAGREE.to_owned(),
        }),
        Err(why) => Read::Unreadable(why),
    }
}

const DISAGREE: &str = "its head, its rounds and their count disagree";

/// What one repo keeps of an entry: the changes made in it and those made in
/// no repo, and the repo of every change, so that all repos' parts make the
/// entry again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Part {
    #[serde(flatten)]
    entry: Entry,
    repo: String,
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

    /// The changes made in this repo, and those made in none.
    pub(crate) fn changes(&self) -> Vec<Change> {
        self.entry.changes()
    }

    /// A part written later says more: a change more, or a round more ended.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "for the verbs that read the log")
    )]
    fn age(&self) -> (usize, usize, usize) {
        let changes = self.order.iter().map(Vec::len).sum();
        (changes, self.order.len(), self.entry.written)
    }
}

/// The entry `parts` are of, or what is missing from it.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "for the verbs that read the log")
)]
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
        false => Err(DISAGREE.to_owned()),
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
            repo: repo.to_owned(),
            order: order.collect(),
            entry,
        }
    }
}

/// The entries that take each one back.
fn takers<'a>(heads: &[&'a Head]) -> BTreeMap<&'a str, Vec<&'a Head>> {
    let mut found: BTreeMap<&str, Vec<&Head>> = BTreeMap::new();
    for head in heads {
        if let Some(target) = &head.takes_back {
            found.entry(target.as_str()).or_default().push(head);
        }
    }
    found
}

/// What each entry reads as. One that takes another back stands when it has
/// ended and none that stands takes it back in turn.
pub(crate) fn states(heads: &[&Head]) -> BTreeMap<String, State> {
    let takers = takers(heads);
    fn taker<'a>(
        of: &'a Head,
        takers: &BTreeMap<&str, Vec<&'a Head>>,
        visiting: &mut BTreeSet<&'a str>,
        ended: bool,
    ) -> Option<&'a Head> {
        visiting.insert(of.id.as_str());
        let by = takers.get(of.id.as_str()).into_iter().flatten().copied();
        let found = by
            .filter(|by| (by.stands == Stands::Ended) == ended)
            .filter(|by| !visiting.contains(by.id.as_str()))
            .collect::<Vec<_>>()
            .into_iter()
            .find(|by| taker(by, takers, visiting, true).is_none());
        visiting.remove(of.id.as_str());
        found
    }
    let state = |head: &Head| {
        let by = |ended| taker(head, &takers, &mut BTreeSet::new(), ended).map(|by| by.id.clone());
        match (by(true), head.stands) {
            (Some(by), _) => State::TakenBack { by },
            (None, Stands::Ended) => State::Ended,
            (None, unfinished) => match (by(false), unfinished) {
                (Some(by), _) => State::GoingBack { by },
                (None, Stands::Stopped) => State::Stopped,
                (None, _) => State::Open,
            },
        }
    };
    let states = heads.iter().map(|head| (head.id.clone(), state(head)));
    states.collect()
}
