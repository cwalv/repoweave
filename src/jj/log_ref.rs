//! What a repo keeps of each log entry, as one commit that
//! `refs/rwv/log/<entry>` names. Its parents are the commits the entry's
//! changes go from and to, so that no collection takes an undo away. Its
//! message is the repo's part of the entry, from which a log that was deleted
//! is written again, and its tree says which commits the verb made copies of.

use super::present::head::{self, RefMove};
use super::{commit_id, failed, gix_at, oid, pending, records, OrFailed};
use crate::git::shared::RwvRef;
use crate::oplog::entry::Part;
use crate::oplog::{Change, Entry};
use crate::vcs::{
    Backup, BackupSource, CommitId, RawRefName, RestorePointMark, StoreOps, StoreView, VcsError,
};
use gix::objs::tree::EntryKind;
use std::collections::BTreeSet;
use std::path::Path;

const REPLAYS: &str = "replays";
const KEEP: &str = "keep what a log entry goes back to";
const READ: &str = "read a log entry's commit";

fn utf8(bytes: &[u8]) -> Result<String, VcsError> {
    String::from_utf8(bytes.to_vec()).map_err(|_| {
        failed(
            KEEP,
            format!(
                "a file name is not UTF-8: {}",
                String::from_utf8_lossy(bytes)
            ),
        )
    })
}

fn plain_name(name: &str, of: &str) -> Result<(), VcsError> {
    let plain = !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        && !name.starts_with('.');
    if plain {
        Ok(())
    } else {
        Err(failed(KEEP, format!("{name:?} cannot name {of}")))
    }
}

fn ref_name(entry: &str) -> Result<String, VcsError> {
    plain_name(entry, "a log entry")?;
    Ok(format!("{}{entry}", RwvRef::Log.prefix()))
}

fn standing_commit(dir: &Path, ref_name: &str) -> Result<Option<CommitId>, VcsError> {
    head::tip(&gix_at(dir)?, ref_name)
}

/// Whether the repo at `dir` still keeps its part of the entry `entry`.
pub(crate) fn keeps(dir: &Path, entry: &str) -> Result<bool, VcsError> {
    Ok(standing_commit(dir, &ref_name(entry)?)?.is_some())
}

/// The commit an entry's ref names, or the one it is to name first.
struct LogCommit {
    id: Option<CommitId>,
    tree: gix::ObjectId,
    parents: BTreeSet<CommitId>,
    message: String,
}

impl LogCommit {
    fn of(git: &gix::Repository, dir: &Path, entry: &str) -> Result<Self, VcsError> {
        let Some(id) = standing_commit(dir, &ref_name(entry)?)? else {
            let tree = git.write_object(gix::objs::Tree::empty()).or_failed(KEEP)?;
            return Ok(Self {
                id: None,
                tree: tree.detach(),
                parents: BTreeSet::new(),
                message: format!("rwv log entry {entry}\n"),
            });
        };
        let commit = git.find_commit(oid(&id)).or_failed(READ)?;
        Ok(Self {
            tree: commit.tree_id().or_failed(READ)?.detach(),
            parents: commit.parent_ids().map(commit_id).collect(),
            message: message_of(&commit)?,
            id: Some(id),
        })
    }

    /// Move the entry's ref from the commit this was read from to one of what
    /// this says now.
    fn write(&self, git: &gix::Repository, entry: &str) -> Result<(), VcsError> {
        let by = gix::actor::Signature {
            name: "rwv".into(),
            email: "rwv@localhost".into(),
            time: gix::date::Time::now_local_or_utc(),
        };
        let commit = gix::objs::Commit {
            tree: self.tree,
            parents: self.parents.iter().map(oid).collect(),
            author: by.clone(),
            committer: by,
            encoding: None,
            message: self.message.as_str().into(),
            extra_headers: Vec::new(),
        };
        let made = git.write_object(commit).or_failed(KEEP)?;
        let to = RefMove {
            name: ref_name(entry)?,
            from: self.id.clone(),
            to: Some(commit_id(made)),
        };
        head::move_refs(&pending::enter(git)?, &[to], "rwv: log entry")
    }
}

fn message_of(commit: &gix::Commit<'_>) -> Result<String, VcsError> {
    utf8(commit.message_raw().or_failed(READ)?)
}

/// Keep `commits`, and what they reach, for as long as the entry `entry` is
/// in the log, whatever becomes of jj's store and of every branch.
pub(crate) fn hold(dir: &Path, entry: &str, commits: &[CommitId]) -> Result<(), VcsError> {
    hold_saying(dir, entry, commits, None)
}

/// Have the repo at `dir`, which the entry calls `repo`, keep its part of
/// `entry`: what the entry says of it, and the commits its changes go from and
/// to. Called once the commits are written and the changes are in the entry's
/// file, before the first of them is made. The last call of a run comes after
/// its round has ended, in at least one repo, or a log written again would
/// have the entry open.
pub(crate) fn hold_part(dir: &Path, entry: &Entry, repo: &str) -> Result<(), VcsError> {
    let mut own = entry.changes();
    own.retain(|change: &Change| change.repo() == Some(repo));
    let commits = super::revert::commits_of(&own)?;
    hold_saying(
        dir,
        &entry.head.id,
        &commits,
        Some(entry.part(repo).render()),
    )
}

fn hold_saying(
    dir: &Path,
    entry: &str,
    commits: &[CommitId],
    part: Option<String>,
) -> Result<(), VcsError> {
    let git = gix_at(dir)?;
    let mut to = LogCommit::of(&git, dir, entry)?;
    let said = part.map(|part| format!("rwv log entry {entry}\n\n{part}\n"));
    let news = said.filter(|said| *said != to.message);
    let mut parents = to.parents.clone();
    parents.extend(commits.iter().cloned());
    if parents != to.parents {
        parents = that_no_other_reaches(&git, &parents)?;
    }
    if parents == to.parents && news.is_none() {
        return Ok(());
    }
    to.parents = parents;
    to.message = news.unwrap_or(to.message);
    to.write(&git, entry)
}

fn that_no_other_reaches(
    git: &gix::Repository,
    commits: &BTreeSet<CommitId>,
) -> Result<BTreeSet<CommitId>, VcsError> {
    let mut found = BTreeSet::new();
    for commit in commits {
        let others = commits.iter().filter(|other| *other != commit).map(oid);
        if records::none_reaches(git, commit, others.collect())? {
            found.insert(commit.clone());
        }
    }
    Ok(found)
}

/// The part of each log entry the repo at `common_dir` keeps, by the entry's
/// id; empty where it keeps commits or files of one and no part.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "for the verbs that read the log")
)]
pub(crate) fn parts(common_dir: &Path) -> Result<Vec<(String, String)>, VcsError> {
    let root = RwvRef::Log.prefix();
    let refs = records::own_refs(&gix_at(common_dir)?, &root)?;
    refs.into_iter()
        .map(|(name, held)| {
            let part = part_in(common_dir, &held)?;
            Ok((name[root.len()..].to_owned(), part))
        })
        .collect()
}

fn part_in(dir: &Path, held: &CommitId) -> Result<String, VcsError> {
    let git = gix_at(dir)?;
    let message = message_of(&git.find_commit(oid(held)).or_failed(READ)?)?;
    let part = message.split_once("\n\n").map(|(_, part)| part.to_owned());
    Ok(part.unwrap_or_default())
}

/// The commits a verb made copies of, and the branches it replayed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Replays {
    copies: BTreeSet<(CommitId, CommitId)>,
    /// Each branch replayed, with the tip it had.
    branches: BTreeSet<(String, CommitId)>,
}

impl Replays {
    /// Add one replay: `map` gives each commit with its copy, or `None` where
    /// the replay dropped it.
    pub(crate) fn add(
        &mut self,
        branch: Option<(&RawRefName, &CommitId)>,
        map: &[(CommitId, Option<CommitId>)],
    ) {
        let copied = |(was, now): &(CommitId, Option<CommitId>)| Some((was.clone(), now.clone()?));
        self.copies.extend(map.iter().filter_map(copied));
        let branch = branch.map(|(name, was)| (name.as_str().to_owned(), was.clone()));
        self.branches.extend(branch);
    }

    fn join(&mut self, other: Replays) {
        self.copies.extend(other.copies);
        self.branches.extend(other.branches);
    }

    fn render(&self) -> String {
        let copies = self.copies.iter().map(|(a, b)| format!("copy {a} {b}\n"));
        let branches = self.branches.iter();
        let branches = branches.map(|(name, was)| format!("branch {was} {name}\n"));
        copies.chain(branches).collect()
    }

    fn parse(text: &str) -> Option<Self> {
        let mut found = Self::default();
        for line in text.lines() {
            let mut words = line.splitn(3, ' ');
            let (kind, was, last) = (words.next()?, words.next()?, words.next()?);
            let was = CommitId::parse(was).ok()?;
            match kind {
                "copy" => {
                    found.copies.insert((was, CommitId::parse(last).ok()?));
                }
                "branch" => {
                    found.branches.insert((last.to_owned(), was));
                }
                _ => return None,
            }
        }
        Some(found)
    }

    fn held_by(dir: &Path, commit: &CommitId) -> Result<Self, VcsError> {
        let what = "read a log entry's replays";
        let git = gix_at(dir)?;
        let tree = git.find_commit(oid(commit)).or_failed(what)?;
        let tree = tree.tree().or_failed(what)?;
        let Some(held) = tree.lookup_entry_by_path(REPLAYS).or_failed(what)? else {
            return Ok(Self::default());
        };
        let text = utf8(&held.object().or_failed(what)?.data)?;
        Self::parse(&text).ok_or_else(|| failed(what, "they are torn"))
    }

    /// Every copy made of `commit`, and of those copies in turn.
    fn copies_of(&self, commit: &CommitId) -> BTreeSet<CommitId> {
        let mut found = BTreeSet::new();
        let mut look = vec![commit.clone()];
        while let Some(at) = look.pop() {
            for (_, copy) in self.copies.iter().filter(|(was, _)| *was == at) {
                if found.insert(copy.clone()) {
                    look.push(copy.clone());
                }
            }
        }
        found
    }
}

/// What `entry` was told of replays, by [`replayed`].
pub(crate) fn replays_of(dir: &Path, entry: &str) -> Result<Replays, VcsError> {
    match standing_commit(dir, &ref_name(entry)?)? {
        Some(commit) => Replays::held_by(dir, &commit),
        None => Ok(Replays::default()),
    }
}

/// Have `entry` know what `replays` says, beside what it knows. A verb calls
/// this once the copies are written and before the first ref moves to one:
/// what is not said by then is taken for work nothing holds a copy of.
pub(crate) fn replayed(dir: &Path, entry: &str, replays: &Replays) -> Result<(), VcsError> {
    let held = replays_of(dir, entry)?;
    let mut all = held.clone();
    all.join(replays.clone());
    if all == held {
        return Ok(());
    }
    let git = gix_at(dir)?;
    let blob = git.write_blob(all.render()).or_failed(KEEP)?;
    let mut to = LogCommit::of(&git, dir, entry)?;
    let tree = git.find_tree(to.tree).or_failed(KEEP)?;
    let mut tree = tree.edit().or_failed(KEEP)?;
    tree.upsert(REPLAYS, EntryKind::Blob, blob)
        .or_failed(KEEP)?;
    to.tree = tree.write().or_failed(KEEP)?.detach();
    to.write(&git, entry)
}

/// Let go of what each entry no longer in the log held. Where its ref is the
/// last thing that reaches a commit it becomes a restore point,
/// which only the user drops. A commit the verb made is no reason for one: what
/// took it away since was not this verb. A commit is no last copy while a copy a verb
/// made of it is reached. The tip of a published branch that was replayed
/// stays as that branch's `rebased` restore point until it is published again.
/// An entry's file may go before this runs, and need not ask first: the ref
/// outlives it until then.
///
/// `in_log` gives the entries the log has a file for, readable or not. It is
/// asked once the refs are listed: an entry's file is written before its ref,
/// so an entry begun meanwhile is not taken for one that went.
pub(crate) fn let_go(
    store: &dyn StoreOps,
    in_log: &dyn Fn() -> Result<BTreeSet<String>, VcsError>,
) -> Result<Vec<Backup>, VcsError> {
    let common_dir = store.shared_dir();
    let root = RwvRef::Log.prefix();
    let mut refs = records::own_refs(&gix_at(common_dir)?, &root)?;
    let logged = in_log()?;
    let mut replays = Replays::default();
    for (_, held) in &refs {
        replays.join(Replays::held_by(common_dir, held)?);
    }
    refs.retain(|(name, _)| !logged.contains(&name[root.len()..]));
    let view = store.view()?;
    let mut kept = Vec::new();
    let mut keep = |source: &BackupSource, tip: &CommitId, mark| -> Result<(), VcsError> {
        let (restore_point, _) = records::keep(store.id(), common_dir, source, tip, mark)?;
        kept.push(restore_point.backup().clone());
        Ok(())
    };
    for (name, held) in refs {
        // A republish drops the `rebased` one, so what only that one would hold
        // is a last copy still.
        let last = last_to_reach(common_dir, &held, &replays)?;
        for (branch, was) in Replays::held_by(common_dir, &held)?.branches {
            let branch = RawRefName::new(branch);
            if awaits_republish(common_dir, &view, &branch, &was)? {
                let source = BackupSource::Branch(branch);
                keep(&source, &was, Some(RestorePointMark::Rebased))?;
            }
        }
        if last {
            keep(&BackupSource::DetachedHead, &held, None)?;
        }
        let gone = RefMove {
            name,
            from: Some(held),
            to: None,
        };
        head::move_refs_marked(common_dir, &[gone], "rwv: log entry expired")?;
    }
    Ok(kept)
}

/// The entries of which this repo keeps a part.
pub(crate) fn kept_in(common_dir: &Path) -> Result<BTreeSet<String>, VcsError> {
    let root = RwvRef::Log.prefix();
    let refs = records::own_refs(&gix_at(common_dir)?, &root)?;
    let ids = refs
        .into_iter()
        .map(|(name, _)| name[root.len()..].to_owned());
    Ok(ids.collect())
}

/// The entries that took away a commit nothing but the log's refs holds here.
pub(crate) fn last_holding(common_dir: &Path) -> Result<BTreeSet<String>, VcsError> {
    let root = RwvRef::Log.prefix();
    let refs = records::own_refs(&gix_at(common_dir)?, &root)?;
    let mut replays = Replays::default();
    for (_, held) in &refs {
        replays.join(Replays::held_by(common_dir, held)?);
    }
    let mut found = BTreeSet::new();
    for (name, held) in refs {
        if last_to_reach(common_dir, &held, &replays)? {
            found.insert(name[root.len()..].to_owned());
        }
    }
    Ok(found)
}

/// Whether the published copy of `branch`, as last fetched, still holds a
/// commit of `was` that the branch itself left behind.
fn awaits_republish(
    common_dir: &Path,
    view: &StoreView,
    branch: &RawRefName,
    was: &CommitId,
) -> Result<bool, VcsError> {
    let Some(now) = view.branches.get(branch).map(|facts| &facts.tip) else {
        return Ok(false);
    };
    let target = view.push_target(branch, None);
    let Some(published) = target.and_then(|remote| view.copy(&remote, branch)) else {
        return Ok(false);
    };
    let repo = gix_at(common_dir)?;
    let left = |tip| records::beyond(&repo, &[oid(tip)], vec![oid(now)]);
    Ok(!left(published)?.is_disjoint(&left(was)?))
}

/// The commits to look for a last copy among, of the entry `held` keeps with
/// `parents`: what its changes go from and do not leave a branch or a checkout
/// at, and what is held beside its changes. All of `parents` where its part
/// cannot be read.
fn taken_away(
    common_dir: &Path,
    held: &CommitId,
    parents: Vec<CommitId>,
) -> Result<Vec<CommitId>, VcsError> {
    let Ok(part) = Part::parse(&part_in(common_dir, held)?) else {
        return Ok(parents);
    };
    let ways = super::revert::ways_of(&part.changes())?;
    let beside = parents.into_iter().filter(|p| !ways.to.contains(p));
    let taken = ways.from.difference(&ways.left).cloned();
    let all: BTreeSet<CommitId> = taken.chain(beside).collect();
    Ok(all.into_iter().collect())
}

fn last_to_reach(common_dir: &Path, held: &CommitId, replays: &Replays) -> Result<bool, VcsError> {
    let repo = gix_at(common_dir)?;
    let holders = records::reached_from(&repo)?;
    let commit = repo
        .find_commit(oid(held))
        .or_failed("read a log entry's commit")?;
    let parents = commit.parent_ids().map(|id| commit_id(id.detach()));
    let parents: Vec<_> = taken_away(common_dir, held, parents.collect())?;
    let parents: Vec<_> = parents.iter().map(super::oid).collect();
    for unreached in records::beyond(&repo, &parents, holders.clone())? {
        let mut held_on = false;
        for copy in replays.copies_of(&unreached) {
            held_on |= repo.find_commit(oid(&copy)).is_ok()
                && !records::none_reaches(&repo, &copy, holders.clone())?;
        }
        if !held_on {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn git_ok(dir: &Path, args: &[&str]) -> String {
        let out = crate::git::git_command_in_test()
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git runs");
        assert!(
            out.status.success() || args[0] == "merge",
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn repo() -> tempfile::TempDir {
        let tmp = crate::tempdir().unwrap();
        let d = tmp.path();
        git_ok(d, &["init", "-b", "main"]);
        git_ok(d, &["config", "user.email", "t@t"]);
        git_ok(d, &["config", "user.name", "T"]);
        std::fs::write(d.join(".gitignore"), "ignored*\n").unwrap();
        std::fs::write(d.join("tracked"), "one\n").unwrap();
        git_ok(d, &["add", "."]);
        git_ok(d, &["commit", "-m", "one"]);
        tmp
    }

    fn head(d: &Path) -> CommitId {
        CommitId::parse(&git_ok(d, &["rev-parse", "HEAD"])).unwrap()
    }

    #[test]
    fn a_deleted_log_is_written_again_from_what_the_repos_keep() {
        use crate::oplog::entry::{Bytes, Ends, Who};
        use crate::oplog::{Log, New};
        let (a, b, tmp) = (repo(), repo(), crate::tempdir().unwrap());
        let log = Log::at(tmp.path().join("log"));
        let new = New {
            verb: "land".to_owned(),
            args: vec!["--message\n\nof two parts".to_owned()],
            who: Who::this_process("w"),
            workspaces: vec!["w".to_owned()],
            takes_back: None,
            seen: Vec::new(),
        };
        let mut writing = log.begin(new, &|_| true).unwrap();
        let ref_made = |repo: &str, dir: &Path, name: &str| Change::Ref {
            repo: repo.to_owned(),
            name: name.to_owned(),
            old: None,
            new: Some(head(dir).to_string()),
        };
        let state = |old: Option<&[u8]>, new: &[u8]| Change::File {
            path: "/w/state".to_owned(),
            old: old.map(|bytes| Bytes(bytes.to_vec())),
            new: Some(Bytes(new.to_vec())),
        };
        for (repo, dir) in [("b", b.path()), ("a", a.path()), ("b", b.path())] {
            let changes = vec![ref_made(repo, dir, "refs/heads/x"), state(None, b"text")];
            writing.record(changes).unwrap();
            hold_part(dir, writing.entry(), repo).unwrap();
        }
        let waits_on = Vec::new();
        writing.end_round(Ends::AtAStop { waits_on }).unwrap();
        writing
            .record(vec![state(Some(b"text"), b"\xff\0")])
            .unwrap();
        hold_part(a.path(), writing.entry(), "a").unwrap();

        let kept = || [parts(a.path()).unwrap(), parts(b.path()).unwrap()].concat();
        let written_again = |kept: &[(String, String)]| {
            std::fs::remove_dir_all(tmp.path().join("log")).unwrap();
            log.write_again(kept).unwrap()
        };
        let id = writing.entry().head.id.clone();
        assert!(
            log.write_again(&kept()).unwrap().ids.is_empty(),
            "it is there"
        );
        assert_eq!(written_again(&kept()).ids, std::slice::from_ref(&id));
        assert_eq!(log.entry(&id).unwrap(), *writing.entry());
        writing.end_round(Ends::Whole).unwrap();
        hold_part(b.path(), writing.entry(), "b").unwrap();
        assert_eq!(written_again(&kept()).ids, std::slice::from_ref(&id));
        assert_eq!(log.entry(&id).unwrap(), *writing.entry());

        let without_b = written_again(&parts(a.path()).unwrap());
        assert!(without_b.ids.is_empty());
        assert!(without_b.not[&id].contains("in b"), "{:?}", without_b.not);
        hold(a.path(), "bare", &[head(a.path())]).unwrap();
        let bare = &written_again(&kept()).not;
        assert_eq!(bare.keys().collect::<Vec<_>>(), ["bare"]);
    }
}
