//! What jj holds no version of, kept before a verb replaces or removes it.
//!
//! Untracked files at paths the verb will write, and the index where it
//! differs from both HEAD and the files, are stored as git blobs under one
//! commit that `refs/rwv/log/<entry>` names, one subtree per checkout. Its
//! parents are the commits the entry takes out of reach, and beside the captures
//! it says which commits the verb made copies of. Ignored files are not kept; the
//! capture names them. Before the verb writes, the caller states what the verb
//! will leave at each path. That is stored with what stood there, so `put_back`
//! can tell the verb's own result and a later edit apart, and take away a file
//! the verb made. The commit's message is the repo's part of the entry, from
//! which a log that was deleted is written again.

#![cfg_attr(
    not(test),
    expect(dead_code, reason = "the verbs that write an entry are its callers")
)]

use super::present::head::{self, RefMove};
use super::{failed, gix_at, records, OrFailed};
use crate::git::shared::{run_bytes, snapshot, RwvRef, Scratch};
use crate::oplog::entry::Part;
use crate::oplog::{Change, Entry};
use crate::vcs::{
    Backup, BackupSource, CommitId, RawRefName, RestorePointMark, StoreOps, StoreView, VcsError,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const FILES: &str = "files";
const INDEX: &str = "index";
const MANIFEST: &str = "manifest";
const CAPTURES: &str = "capture";
const REPLAYS: &str = "replays";
const INTENT_TO_ADD: &str = "ita";
const ABSENT: &str = "absent";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Regular,
    Executable,
    Symlink,
    Gitlink,
}

impl Mode {
    fn octal(self) -> &'static str {
        match self {
            Mode::Regular => "100644",
            Mode::Executable => "100755",
            Mode::Symlink => "120000",
            Mode::Gitlink => "160000",
        }
    }

    fn parse(octal: &str) -> Option<Mode> {
        [
            Mode::Regular,
            Mode::Executable,
            Mode::Symlink,
            Mode::Gitlink,
        ]
        .into_iter()
        .find(|m| m.octal() == octal)
    }
}

/// What a verb leaves at a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Leave {
    Nothing,
    Blob { mode: Mode, id: String },
}

/// What the verb will leave, by path relative to the checkout root. A file
/// path names a file the verb writes or removes; an index path names an
/// index entry (stage 0) the verb sets or drops. An index path not listed
/// is one the verb leaves as it stands.
#[derive(Debug, Clone, Default)]
pub(crate) struct Expected {
    pub(crate) files: Vec<(String, Leave)>,
    pub(crate) index: Vec<(String, Leave)>,
    /// Files rwv itself made, which are kept even where they are ignored.
    pub(crate) made: Vec<String>,
}

/// What stood at a path before the verb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stood {
    Nothing,
    Kept,
    /// Something only the capture's names tell of: an ignored file.
    NotKept,
    /// A file of the commit the checkout stood on.
    Committed,
}

impl Stood {
    const ALL: [Stood; 4] = [
        Stood::Nothing,
        Stood::Kept,
        Stood::NotKept,
        Stood::Committed,
    ];

    fn text(self) -> &'static str {
        match self {
            Stood::Nothing => "nothing",
            Stood::Kept => "kept",
            Stood::NotKept => "not-kept",
            Stood::Committed => "committed",
        }
    }
}

/// A path that does not go back to what stood there before the verb.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Left {
    pub(crate) path: String,
    pub(crate) why: WhyLeft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WhyLeft {
    /// The verb made the file, and it is no longer as the verb wrote it, or
    /// has been staged or committed.
    ChangedSince,
    /// An ignored file stood there.
    NotKept,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Captured {
    pub(crate) files: Vec<String>,
    pub(crate) index: Vec<String>,
    pub(crate) ignored: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct Changed {
    pub(crate) path: String,
    pub(crate) what: &'static str,
}

#[derive(Debug)]
pub(crate) enum PutBackError {
    Changed(Vec<Changed>),
    Vcs(VcsError),
}

impl From<VcsError> for PutBackError {
    fn from(e: VcsError) -> Self {
        PutBackError::Vcs(e)
    }
}

type Tree = BTreeMap<String, (Mode, String)>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct IndexEntry {
    stage: u8,
    mode: Mode,
    id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Kept {
    entries: Vec<IndexEntry>,
    intent_to_add: bool,
}

fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, VcsError> {
    run_bytes(args, dir, &[], &[])
}

fn git_text(dir: &Path, args: &[&str]) -> Result<String, VcsError> {
    git(dir, args).map(|out| String::from_utf8_lossy(&out).trim().to_owned())
}

fn utf8(bytes: &[u8]) -> Result<String, VcsError> {
    String::from_utf8(bytes.to_vec()).map_err(|_| {
        failed(
            "keep what jj does not hold",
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
        Err(failed(
            "keep what jj does not hold",
            format!("{name:?} cannot name {of}"),
        ))
    }
}

fn ref_name(entry: &str) -> Result<String, VcsError> {
    plain_name(entry, "a log entry")?;
    Ok(format!("{}{entry}", RwvRef::Log.prefix()))
}

fn standing_commit(dir: &Path, ref_name: &str) -> Result<Option<String>, VcsError> {
    let listed = git_text(dir, &["for-each-ref", "--format=%(objectname)", ref_name])?;
    Ok((!listed.is_empty()).then_some(listed))
}

fn tree_map(dir: &Path, tree: &str) -> Result<Tree, VcsError> {
    let listing = git(dir, &["ls-tree", "-r", "-z", "--full-tree", tree])?;
    let mut map = Tree::new();
    for line in listing.split(|b| *b == 0).filter(|l| !l.is_empty()) {
        let Some(tab) = line.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let head = String::from_utf8_lossy(&line[..tab]).into_owned();
        let mut words = head.split(' ');
        let (Some(mode), Some(_), Some(id)) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        let Some(mode) = Mode::parse(mode) else {
            continue;
        };
        map.insert(utf8(&line[tab + 1..])?, (mode, id.to_owned()));
    }
    Ok(map)
}

fn current_index(dir: &Path) -> Result<BTreeMap<String, Vec<IndexEntry>>, VcsError> {
    let listing = git(dir, &["ls-files", "-s", "-z", "--full-name"])?;
    let mut map: BTreeMap<String, Vec<IndexEntry>> = BTreeMap::new();
    for line in listing.split(|b| *b == 0).filter(|l| !l.is_empty()) {
        let Some(tab) = line.iter().position(|b| *b == b'\t') else {
            continue;
        };
        let head = String::from_utf8_lossy(&line[..tab]).into_owned();
        let mut words = head.split(' ');
        let (Some(mode), Some(id), Some(stage)) = (words.next(), words.next(), words.next()) else {
            continue;
        };
        let (Some(mode), Ok(stage)) = (Mode::parse(mode), stage.parse()) else {
            continue;
        };
        map.entry(utf8(&line[tab + 1..])?)
            .or_default()
            .push(IndexEntry {
                stage,
                mode,
                id: id.to_owned(),
            });
    }
    Ok(map)
}

fn related_paths<'a>(working: &'a Tree, path: &str) -> Vec<&'a String> {
    let mut found: Vec<&String> = Vec::new();
    let mut ancestors: Vec<&str> = path.match_indices('/').map(|(at, _)| &path[..at]).collect();
    ancestors.push(path);
    for candidate in ancestors {
        if let Some((key, _)) = working.get_key_value(candidate) {
            found.push(key);
        }
    }
    let below = format!("{path}/");
    found.extend(
        working
            .range(below.clone()..)
            .take_while(|(k, _)| k.starts_with(&below))
            .map(|(k, _)| k),
    );
    found
}

fn on_disk(dir: &Path, rel: &str) -> Result<Option<(Mode, PathBuf)>, VcsError> {
    let full = dir.join(rel);
    let meta = match std::fs::symlink_metadata(&full) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(VcsError::io(
                format!("failed to read {}", full.display()),
                e,
            ))
        }
    };
    let kind = meta.file_type();
    let mode = if kind.is_symlink() {
        Mode::Symlink
    } else if kind.is_file() {
        file_mode(&meta)
    } else {
        return Ok(None);
    };
    Ok(Some((mode, full)))
}

#[cfg(unix)]
fn file_mode(meta: &std::fs::Metadata) -> Mode {
    use std::os::unix::fs::PermissionsExt;
    if meta.permissions().mode() & 0o111 != 0 {
        Mode::Executable
    } else {
        Mode::Regular
    }
}

#[cfg(not(unix))]
fn file_mode(_: &std::fs::Metadata) -> Mode {
    Mode::Regular
}

#[cfg(unix)]
fn link_bytes(full: &Path) -> std::io::Result<Vec<u8>> {
    use std::os::unix::ffi::OsStrExt;
    Ok(std::fs::read_link(full)?.as_os_str().as_bytes().to_vec())
}

#[cfg(not(unix))]
fn link_bytes(full: &Path) -> std::io::Result<Vec<u8>> {
    Ok(std::fs::read_link(full)?
        .to_string_lossy()
        .into_owned()
        .into_bytes())
}

/// The mode and raw blob of the file or symlink at `rel`, unconverted by any
/// filter; `write` also stores the blob.
fn hash_disk(dir: &Path, rel: &str, write: bool) -> Result<Option<(Mode, String)>, VcsError> {
    let Some((mode, full)) = on_disk(dir, rel)? else {
        return Ok(None);
    };
    let mut args = vec!["hash-object", "--no-filters"];
    if write {
        args.push("-w");
    }
    let id = if mode == Mode::Symlink {
        let target = link_bytes(&full)
            .map_err(|e| VcsError::io(format!("failed to read {}", full.display()), e))?;
        args.extend(["-t", "blob", "--stdin"]);
        String::from_utf8_lossy(&run_bytes(&args, dir, &target, &[])?)
            .trim()
            .to_owned()
    } else {
        args.extend(["--", rel]);
        git_text(dir, &args)?
    };
    Ok(Some((mode, id)))
}

fn files_beneath(dir: &Path, rel: &str) -> Result<Vec<String>, VcsError> {
    let mut found = Vec::new();
    let mut pending = vec![rel.to_owned()];
    while let Some(here) = pending.pop() {
        let full = dir.join(&here);
        let read = std::fs::read_dir(&full)
            .map_err(|e| VcsError::io(format!("failed to read {}", full.display()), e))?;
        for item in read {
            let item =
                item.map_err(|e| VcsError::io(format!("failed to read {}", full.display()), e))?;
            let name = utf8(item.file_name().to_string_lossy().as_bytes())?;
            let child = if here.is_empty() {
                name
            } else {
                format!("{here}/{name}")
            };
            if item.file_type().is_ok_and(|t| t.is_dir()) {
                if child != ".git" {
                    pending.push(child);
                }
            } else {
                found.push(child);
            }
        }
    }
    Ok(found)
}

fn ignored_at(
    dir: &Path,
    path: &str,
    working: &Tree,
    out: &mut BTreeSet<String>,
) -> Result<(), VcsError> {
    let mut walked = String::new();
    for part in path.split('/') {
        if !walked.is_empty() {
            walked.push('/');
        }
        walked.push_str(part);
        let full = dir.join(&walked);
        let meta = match std::fs::symlink_metadata(&full) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                return Err(VcsError::io(
                    format!("failed to read {}", full.display()),
                    e,
                ))
            }
        };
        if !meta.is_dir() {
            if !working.contains_key(&walked) {
                out.insert(walked);
            }
            return Ok(());
        }
        if working
            .get(&walked)
            .is_some_and(|(m, _)| *m == Mode::Gitlink)
        {
            return Ok(());
        }
    }
    for file in files_beneath(dir, path)? {
        if !working.contains_key(&file) {
            out.insert(file);
        }
    }
    Ok(())
}

fn leave_text(leave: &Leave) -> String {
    match leave {
        Leave::Nothing => "-".to_owned(),
        Leave::Blob { mode, id } => format!("{} {id}", mode.octal()),
    }
}

fn leave_parse(text: &str) -> Option<Leave> {
    if text == "-" {
        return Some(Leave::Nothing);
    }
    let (mode, id) = text.split_once(' ')?;
    Some(Leave::Blob {
        mode: Mode::parse(mode)?,
        id: id.to_owned(),
    })
}

type Leaves = BTreeMap<String, Leave>;
type FileLeaves = BTreeMap<String, (Stood, Leave)>;

fn manifest_of(files: &FileLeaves, index: &[(String, Leave)]) -> Vec<u8> {
    let files = files.iter().map(|(p, (stood, l))| (stood.text(), l, p));
    let index = index.iter().map(|(p, l)| (INDEX, l, p));
    let mut out = Vec::new();
    for (kind, leave, path) in files.chain(index) {
        for token in [kind, &leave_text(leave), path] {
            out.extend_from_slice(token.as_bytes());
            out.push(0);
        }
    }
    out
}

fn manifest_read(bytes: &[u8]) -> Result<(FileLeaves, Leaves), VcsError> {
    let torn = || {
        failed(
            "put back what jj does not hold",
            "the entry's manifest is torn",
        )
    };
    let tokens: Vec<&[u8]> = bytes
        .split(|b| *b == 0)
        .collect::<Vec<_>>()
        .split_last()
        .map(|(_, rest)| rest.to_vec())
        .unwrap_or_default();
    let (mut files, mut index) = (FileLeaves::new(), Leaves::new());
    for record in tokens.chunks(3) {
        let [kind, leave, path] = record else {
            return Err(torn());
        };
        let leave = leave_parse(&utf8(leave)?).ok_or_else(torn)?;
        let path = utf8(path)?;
        let kind = utf8(kind)?;
        if kind == INDEX {
            index.insert(path, leave);
            continue;
        }
        let stood = Stood::ALL.into_iter().find(|s| s.text() == kind);
        files.insert(path, (stood.ok_or_else(torn)?, leave));
    }
    Ok((files, index))
}

fn index_info(entries: &[(String, Mode, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (path, mode, id) in entries {
        out.extend_from_slice(format!("{} {id} 0\t{path}", mode.octal()).as_bytes());
        out.push(0);
    }
    out
}

/// Keep what jj does not hold of `checkout`, whose files stand on
/// `files_at`, as the checkout `name` of the log entry `entry`; one entry
/// holds one capture of each checkout, and `name` finds it again where the
/// worktree was made anew. Nothing in the checkout changes.
pub(crate) fn capture(
    checkout: &Path,
    name: &str,
    files_at: Option<&CommitId>,
    entry: &str,
    expected: &Expected,
) -> Result<Captured, VcsError> {
    plain_name(name, "a checkout")?;
    let mut log_commit = LogCommit::of(checkout, entry)?;
    if let Some(commit) = &log_commit.id {
        let held = git(
            checkout,
            &["ls-tree", "-z", commit, &format!("{CAPTURES}/{name}")],
        )?;
        if !held.is_empty() {
            return Err(failed(
                "keep what jj does not hold",
                format!("entry {entry} holds a capture of checkout {name} already"),
            ));
        }
    }
    let now = snapshot(checkout, &[])?;
    let head = match files_at {
        Some(commit) => tree_map(checkout, commit.as_str())?,
        None => Tree::new(),
    };
    let working = tree_map(checkout, &now.working)?;

    let mut files = BTreeSet::new();
    let mut ignored = BTreeSet::new();
    for (path, _) in &expected.files {
        for found in related_paths(&working, path) {
            let embedded = working[found].0 == Mode::Gitlink;
            if !embedded && !head.contains_key(found) {
                files.insert(found.clone());
            }
        }
        ignored_at(checkout, path, &working, &mut ignored)?;
    }
    for path in &expected.made {
        if ignored.remove(path) {
            files.insert(path.clone());
        }
    }
    let stood_at = |path: &String| {
        if head.contains_key(path) {
            Stood::Committed
        } else if files.contains(path) {
            Stood::Kept
        } else if ignored.contains(path) || working.contains_key(path) {
            Stood::NotKept
        } else {
            Stood::Nothing
        }
    };
    let mut leaves: FileLeaves = ignored
        .iter()
        .map(|path| (path.clone(), (Stood::NotKept, Leave::Nothing)))
        .collect();
    for (path, leave) in &expected.files {
        leaves.insert(path.clone(), (stood_at(path), leave.clone()));
    }

    let mut index: BTreeMap<String, (&'static str, Vec<(u8, Mode, String)>)> = BTreeMap::new();
    let staged = tree_map(checkout, &now.next_commit)?;
    for (path, (mode, id)) in &staged {
        let (path, entry) = (path.clone(), (*mode, id.clone()));
        if head.get(&path) != Some(&entry) && working.get(&path) != Some(&entry) {
            index.insert(path, ("0", vec![(0, entry.0, entry.1)]));
        }
    }
    for (n, tree) in now.stages.iter().enumerate() {
        if let Some(tree) = tree {
            for (path, (mode, id)) in tree_map(checkout, tree)? {
                let stage = u8::try_from(n + 1).expect("three stages");
                index
                    .entry(path)
                    .or_insert(("conflict", Vec::new()))
                    .1
                    .push((stage, mode, id));
            }
        }
    }
    if let Some(tree) = &now.intent_to_add {
        for (path, (mode, id)) in tree_map(checkout, tree)? {
            index.insert(path, (INTENT_TO_ADD, vec![(0, mode, id)]));
        }
    }
    for path in head.keys() {
        let held_by_the_index = index.contains_key(path) || staged.contains_key(path);
        if !held_by_the_index && working.contains_key(path) {
            index.insert(path.clone(), (ABSENT, Vec::new()));
        }
    }

    let mut tree_entries: Vec<(String, Mode, String)> = Vec::new();
    for path in &files {
        if let Some((mode, id)) = hash_disk(checkout, path, true)? {
            tree_entries.push((format!("{FILES}/{path}"), mode, id));
        }
    }
    let empty = git_text_with_input(
        checkout,
        &["hash-object", "-w", "-t", "blob", "--stdin"],
        &[],
    )?;
    for (path, (tag, entries)) in &index {
        if *tag == ABSENT {
            tree_entries.push((
                format!("{INDEX}/{ABSENT}/{path}"),
                Mode::Regular,
                empty.clone(),
            ));
        }
        for (stage, mode, id) in entries {
            let dir = if *tag == INTENT_TO_ADD {
                INTENT_TO_ADD.to_owned()
            } else {
                stage.to_string()
            };
            tree_entries.push((format!("{INDEX}/{dir}/{path}"), *mode, id.clone()));
        }
    }
    let manifest = git_text_with_input(
        checkout,
        &["hash-object", "-w", "-t", "blob", "--stdin"],
        &manifest_of(&leaves, &expected.index),
    )?;
    tree_entries.push((MANIFEST.to_owned(), Mode::Regular, manifest));

    let scratch = Scratch::take(checkout)?;
    let at = scratch.path("log-index");
    let env = [("GIT_INDEX_FILE", at.as_str())];
    if let Some(commit) = &log_commit.id {
        run_bytes(&["read-tree", commit], checkout, &[], &env)?;
    }
    let info = index_info(
        &tree_entries
            .iter()
            .map(|(p, m, id)| (format!("{CAPTURES}/{name}/{p}"), *m, id.as_str()))
            .collect::<Vec<_>>(),
    );
    run_bytes(
        &["update-index", "-z", "--index-info"],
        checkout,
        &info,
        &env,
    )?;
    log_commit.tree = String::from_utf8_lossy(&run_bytes(&["write-tree"], checkout, &[], &env)?)
        .trim()
        .to_owned();
    log_commit.write(checkout, entry)?;

    Ok(Captured {
        files: files.into_iter().collect(),
        index: index.into_keys().collect(),
        ignored: ignored.into_iter().collect(),
    })
}

/// The commit an entry's ref names, or the one it is to name first.
struct LogCommit {
    id: Option<String>,
    tree: String,
    parents: BTreeSet<String>,
    message: String,
}

impl LogCommit {
    fn of(dir: &Path, entry: &str) -> Result<Self, VcsError> {
        let Some(id) = standing_commit(dir, &ref_name(entry)?)? else {
            return Ok(Self {
                id: None,
                tree: git_text(dir, &["mktree"])?,
                parents: BTreeSet::new(),
                message: format!("rwv log entry {entry}\n"),
            });
        };
        let text = git_text(dir, &["rev-list", "--parents", "-n", "1", &id])?;
        Ok(Self {
            tree: git_text(dir, &["rev-parse", &format!("{id}^{{tree}}")])?,
            parents: text.split(' ').skip(1).map(str::to_owned).collect(),
            message: message_of(dir, &id)?,
            id: Some(id),
        })
    }

    /// Move the entry's ref from the commit this was read from to one of what
    /// this says now.
    fn write(&self, dir: &Path, entry: &str) -> Result<(), VcsError> {
        let mut args = vec!["commit-tree", self.tree.as_str()];
        for parent in &self.parents {
            args.extend(["-p", parent.as_str()]);
        }
        args.extend(["-F", "-"]);
        let identity = [
            ("GIT_AUTHOR_NAME", "rwv"),
            ("GIT_AUTHOR_EMAIL", "rwv@localhost"),
            ("GIT_COMMITTER_NAME", "rwv"),
            ("GIT_COMMITTER_EMAIL", "rwv@localhost"),
        ];
        let made = run_bytes(&args, dir, self.message.as_bytes(), &identity)?;
        let commit = String::from_utf8_lossy(&made).trim().to_owned();
        let before = self.id.as_deref().unwrap_or("");
        git(dir, &["update-ref", &ref_name(entry)?, &commit, before]).map(drop)
    }
}

fn message_of(dir: &Path, commit: &str) -> Result<String, VcsError> {
    let whole = utf8(&git(dir, &["cat-file", "commit", commit])?)?;
    let (_, message) = whole
        .split_once("\n\n")
        .ok_or_else(|| failed("read a log entry's commit", "it has no message"))?;
    Ok(message.to_owned())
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
    let mut to = LogCommit::of(dir, entry)?;
    let said = part.map(|part| format!("rwv log entry {entry}\n\n{part}\n"));
    let news = said.filter(|said| *said != to.message);
    let mut args = vec!["merge-base", "--independent"];
    args.extend(to.parents.iter().map(String::as_str));
    args.extend(commits.iter().map(CommitId::as_str));
    let parents: BTreeSet<String> = match args.len() {
        2 => BTreeSet::new(),
        _ => git_text(dir, &args)?.lines().map(str::to_owned).collect(),
    };
    if parents == to.parents && news.is_none() {
        return Ok(());
    }
    to.parents = parents;
    to.message = news.unwrap_or(to.message);
    to.write(dir, entry)
}

/// The part of each log entry the repo at `common_dir` keeps, by the entry's
/// id; empty where it keeps commits or files of one and no part.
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
    let message = message_of(dir, held.as_str())?;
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

    fn held_by(dir: &Path, commit: &str) -> Result<Self, VcsError> {
        let listed = git_text(dir, &["ls-tree", "--object-only", commit, REPLAYS])?;
        if listed.is_empty() {
            return Ok(Self::default());
        }
        let text = utf8(&git(dir, &["cat-file", "blob", &listed])?)?;
        Self::parse(&text).ok_or_else(|| failed("read a log entry's replays", "they are torn"))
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
    let blob = git_text_with_input(
        dir,
        &["hash-object", "-w", "-t", "blob", "--stdin"],
        all.render().as_bytes(),
    )?;
    let mut to = LogCommit::of(dir, entry)?;
    let own = format!("\t{REPLAYS}");
    let listed = git(dir, &["ls-tree", "-z", &to.tree])?;
    let others = listed.split_inclusive(|b| *b == 0).filter(|line| {
        !line
            .strip_suffix(&[0])
            .is_some_and(|l| l.ends_with(own.as_bytes()))
    });
    let mut listing: Vec<u8> = others.flatten().copied().collect();
    listing.extend_from_slice(format!("100644 blob {blob}\t{REPLAYS}\0").as_bytes());
    to.tree = git_text_with_input(dir, &["mktree", "-z"], &listing)?;
    to.write(dir, entry)
}

/// Let go of what each entry no longer in the log held. Where its ref is the
/// last thing that reaches a commit or a capture it becomes a restore point,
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
        replays.join(Replays::held_by(common_dir, held.as_str())?);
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
        for (branch, was) in Replays::held_by(common_dir, held.as_str())?.branches {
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
    let left = |tip| records::beyond(&repo, &[super::oid(tip)], vec![super::oid(now)]);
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
    let holds_files = tree_map(common_dir, held.as_str())?.keys().any(|path| {
        let mut parts = path.splitn(4, '/').skip(2);
        matches!(parts.next(), Some(FILES | INDEX)) && parts.next().is_some()
    });
    if holds_files {
        return Ok(true);
    }
    let repo = gix_at(common_dir)?;
    let holders = records::reached_from(&repo)?;
    let commit = repo
        .find_commit(super::oid(held))
        .or_failed("read a log entry's commit")?;
    let parents = commit.parent_ids().map(|id| super::commit_id(id.detach()));
    let parents: Vec<_> = taken_away(common_dir, held, parents.collect())?;
    let parents: Vec<_> = parents.iter().map(super::oid).collect();
    for unreached in records::beyond(&repo, &parents, holders.clone())? {
        let mut held_on = false;
        for copy in replays.copies_of(&unreached) {
            held_on |= repo.find_commit(super::oid(&copy)).is_ok()
                && !records::none_reaches(&repo, &copy, holders.clone())?;
        }
        if !held_on {
            return Ok(true);
        }
    }
    Ok(false)
}

fn git_text_with_input(dir: &Path, args: &[&str], input: &[u8]) -> Result<String, VcsError> {
    run_bytes(args, dir, input, &[]).map(|out| String::from_utf8_lossy(&out).trim().to_owned())
}

struct Saved {
    files: Tree,
    index: BTreeMap<String, Kept>,
    file_leaves: FileLeaves,
    index_leaves: Leaves,
}

fn read_saved(checkout: &Path, name: &str, entry: &str) -> Result<Saved, VcsError> {
    plain_name(name, "a checkout")?;
    let log_ref = ref_name(entry)?;
    let tree = git_text(
        checkout,
        &[
            "rev-parse",
            "--verify",
            &format!("{log_ref}^{{commit}}:{CAPTURES}/{name}"),
        ],
    )?;
    let held = tree_map(checkout, &tree)?;
    let manifest = held.get(MANIFEST).ok_or_else(|| {
        failed(
            "put back what jj does not hold",
            "the entry has no manifest",
        )
    })?;
    let (file_leaves, index_leaves) =
        manifest_read(&git(checkout, &["cat-file", "blob", &manifest.1])?)?;
    let mut files = Tree::new();
    let mut index: BTreeMap<String, Kept> = BTreeMap::new();
    for (path, (mode, id)) in held {
        if let Some(file) = path.strip_prefix(&format!("{FILES}/")) {
            files.insert(file.to_owned(), (mode, id));
        } else if let Some(rest) = path.strip_prefix(&format!("{INDEX}/")) {
            let Some((tag, path)) = rest.split_once('/') else {
                continue;
            };
            let kept = index.entry(path.to_owned()).or_insert(Kept {
                entries: Vec::new(),
                intent_to_add: false,
            });
            kept.intent_to_add |= tag == INTENT_TO_ADD;
            if tag == ABSENT {
                continue;
            }
            kept.entries.push(IndexEntry {
                stage: tag.parse().unwrap_or(0),
                mode,
                id,
            });
        }
    }
    for kept in index.values_mut() {
        kept.entries.sort_by_key(|e| e.stage);
    }
    Ok(Saved {
        files,
        index,
        file_leaves,
        index_leaves,
    })
}

/// Whether `entry` holds a capture of the checkout `name`; `None` where the
/// entry keeps nothing at all here.
pub(crate) fn holds(dir: &Path, name: &str, entry: &str) -> Result<Option<bool>, VcsError> {
    plain_name(name, "a checkout")?;
    let Some(commit) = standing_commit(dir, &ref_name(entry)?)? else {
        return Ok(None);
    };
    let at = format!("{CAPTURES}/{name}");
    Ok(Some(
        !git(dir, &["ls-tree", "-z", &commit, &at])?.is_empty(),
    ))
}

fn tree_at(dir: &Path, treeish: Option<&str>) -> Result<Tree, VcsError> {
    treeish.map_or_else(|| Ok(Tree::new()), |at| tree_map(dir, at))
}

fn blob(entry: &(Mode, String)) -> Leave {
    Leave::Blob {
        mode: entry.0,
        id: entry.1.clone(),
    }
}

/// What stands at each path `entry`'s capture names once the checkout's files
/// went from the tree `from` to the tree `to` and the capture was put back.
pub(crate) fn after_put_back(
    checkout: &Path,
    name: &str,
    entry: &str,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<Expected, VcsError> {
    let saved = read_saved(checkout, name, entry)?;
    let (from, to) = (tree_at(checkout, from)?, tree_at(checkout, to)?);
    let made = verbs_own(checkout, &saved, &current_index(checkout)?, &from, &to)?.made;
    let mut after = Expected::default();
    let paths: BTreeSet<&String> = saved.file_leaves.keys().chain(saved.files.keys()).collect();
    for path in paths {
        let leave = match saved.files.get(path).or_else(|| to.get(path)) {
            Some(entry) => blob(entry),
            None if from.contains_key(path) || made.contains(path) => Leave::Nothing,
            None => continue,
        };
        after.files.push((path.clone(), leave));
    }
    for path in saved.index_leaves.keys() {
        let leave = match saved.index.get(path).map(|kept| kept.entries.as_slice()) {
            None => to.get(path).map_or(Leave::Nothing, blob),
            Some([]) => Leave::Nothing,
            Some([one]) if one.stage == 0 => blob(&(one.mode, one.id.clone())),
            Some(_) => continue,
        };
        after.index.push((path.clone(), leave));
    }
    after.made = made;
    Ok(after)
}

/// The files the verb wrote where it kept none.
struct VerbsOwn {
    /// As the verb wrote them, where nothing stood.
    made: Vec<String>,
    left: Vec<Left>,
}

/// `from` and `to` are the trees the checkout's files go from and to. A file
/// of `from` that `to` lacks goes with the tree.
fn verbs_own(
    checkout: &Path,
    saved: &Saved,
    index: &BTreeMap<String, Vec<IndexEntry>>,
    from: &Tree,
    to: &Tree,
) -> Result<VerbsOwn, VcsError> {
    let (mut made, mut left) = (Vec::new(), Vec::new());
    for (path, (stood, leave)) in &saved.file_leaves {
        let mut leave_it = |why| {
            let path = path.clone();
            left.push(Left { path, why });
        };
        match stood {
            Stood::NotKept => leave_it(WhyLeft::NotKept),
            Stood::Nothing if !from.contains_key(path) || to.contains_key(path) => {
                let taken_up = index.contains_key(path);
                match (leave, standing(checkout, path)?) {
                    (Leave::Nothing, _)
                    | (_, Standing::Absent | Standing::Blocked(_) | Standing::Directory) => {}
                    (_, Standing::Entry(m, i)) if !taken_up && leaves_blob(Some(leave), m, &i) => {
                        made.push(path.clone());
                    }
                    _ => leave_it(WhyLeft::ChangedSince),
                }
            }
            Stood::Nothing | Stood::Kept | Stood::Committed => {}
        }
    }
    Ok(VerbsOwn { made, left })
}

/// What stays in the checkout once its files went from the tree `from` to the
/// tree `to` and `entry`'s capture was put back.
pub(crate) fn left(
    checkout: &Path,
    name: &str,
    entry: &str,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<Vec<Left>, VcsError> {
    let saved = read_saved(checkout, name, entry)?;
    let (from, to) = (tree_at(checkout, from)?, tree_at(checkout, to)?);
    Ok(verbs_own(checkout, &saved, &current_index(checkout)?, &from, &to)?.left)
}

/// The files that stand as `entry` left them, are in no commit, and are where
/// the tree `to` has one of its own.
pub(crate) fn left_in_the_way(
    checkout: &Path,
    name: &str,
    entry: &str,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<Vec<String>, VcsError> {
    let (from, to) = (tree_at(checkout, from)?, tree_at(checkout, to)?);
    let mut found = Vec::new();
    for (path, (_, leave)) in read_saved(checkout, name, entry)?.file_leaves {
        if from.contains_key(&path) || related_paths(&to, &path).is_empty() {
            continue;
        }
        if matches!(standing(checkout, &path)?, Standing::Entry(m, i) if leaves_blob(Some(&leave), m, &i))
        {
            found.push(path);
        }
    }
    Ok(found)
}

/// Whether nothing stands at `path` but `files`.
pub(crate) fn only(checkout: &Path, path: &str, files: &[String]) -> Result<bool, VcsError> {
    Ok(match standing(checkout, path)? {
        Standing::Directory => files_beneath(checkout, path)?
            .iter()
            .all(|file| files.contains(file)),
        _ => files.iter().any(|file| file == path),
    })
}

/// Remove `files`, and the directories that empties. Each is to be held by a
/// capture first.
pub(crate) fn clear(checkout: &Path, files: &[String]) -> Result<(), VcsError> {
    for file in files {
        let full = checkout.join(file);
        std::fs::remove_file(&full)
            .map_err(|e| VcsError::io(format!("failed to clear {}", full.display()), e))?;
        for above in full.ancestors().skip(1).take_while(|dir| *dir != checkout) {
            if std::fs::remove_dir(above).is_err() {
                break;
            }
        }
    }
    Ok(())
}

/// Write back what [`clear`] removed, from the capture `entry` holds.
pub(crate) fn unclear(
    checkout: &Path,
    name: &str,
    entry: &str,
    files: &[String],
) -> Result<(), VcsError> {
    let saved = read_saved(checkout, name, entry)?;
    for file in files {
        if let Some((mode, id)) = saved.files.get(file) {
            write_file(checkout, file, *mode, id)?;
        }
    }
    Ok(())
}

enum Standing {
    Absent,
    Blocked(String),
    Entry(Mode, String),
    Directory,
}

fn standing(dir: &Path, rel: &str) -> Result<Standing, VcsError> {
    let mut walked = String::new();
    let parts: Vec<&str> = rel.split('/').collect();
    for part in &parts[..parts.len() - 1] {
        if !walked.is_empty() {
            walked.push('/');
        }
        walked.push_str(part);
        match std::fs::symlink_metadata(dir.join(&walked)) {
            Ok(m) if !m.is_dir() => return Ok(Standing::Blocked(walked)),
            Ok(_) => {}
            Err(_) => return Ok(Standing::Absent),
        }
    }
    match std::fs::symlink_metadata(dir.join(rel)) {
        Ok(m) if m.is_dir() => Ok(Standing::Directory),
        Ok(_) => Ok(match hash_disk(dir, rel, false)? {
            Some((mode, id)) => Standing::Entry(mode, id),
            None => Standing::Absent,
        }),
        Err(_) => Ok(Standing::Absent),
    }
}

fn leaves_blob(leave: Option<&Leave>, mode: Mode, id: &str) -> bool {
    matches!(leave, Some(Leave::Blob { mode: m, id: i }) if *m == mode && i == id)
}

fn check_files(
    dir: &Path,
    saved: &Saved,
    moved_to: Option<&Tree>,
    changed: &mut Vec<Changed>,
) -> Result<(), VcsError> {
    let moved = |path: &str, changed: &mut Vec<Changed>| {
        changed.push(Changed {
            path: path.to_owned(),
            what: "file",
        });
    };
    let left_at = |path: &str| saved.file_leaves.get(path).map(|(_, leave)| leave);
    for (path, (mode, id)) in &saved.files {
        let leave = left_at(path);
        let nothing_left = matches!(leave, None | Some(Leave::Nothing));
        match standing(dir, path)? {
            Standing::Absent if nothing_left => {}
            Standing::Absent if moved_to.is_some_and(|tree| !tree.contains_key(path)) => {}
            Standing::Entry(m, i) if (m, &i) == (*mode, id) || leaves_blob(leave, m, &i) => {}
            Standing::Blocked(above) if nothing_left => match standing(dir, &above)? {
                Standing::Entry(m, i) if leaves_blob(left_at(&above), m, &i) => {}
                _ => moved(&above, changed),
            },
            Standing::Directory if nothing_left => {
                for inside in files_beneath(dir, path)? {
                    match standing(dir, &inside)? {
                        Standing::Entry(m, i) if leaves_blob(left_at(&inside), m, &i) => {}
                        _ => moved(&inside, changed),
                    }
                }
            }
            _ => moved(path, changed),
        }
    }
    Ok(())
}

fn index_leave(leave: &Leave) -> Vec<(u8, Mode, String)> {
    match leave {
        Leave::Nothing => Vec::new(),
        Leave::Blob { mode, id } => vec![(0, *mode, id.clone())],
    }
}

fn stand(entries: &[IndexEntry]) -> Vec<(u8, Mode, String)> {
    entries
        .iter()
        .map(|e| (e.stage, e.mode, e.id.clone()))
        .collect()
}

fn check_index(
    dir: &Path,
    saved: &Saved,
    moved_to: Option<&Tree>,
    now: &BTreeMap<String, Vec<IndexEntry>>,
    changed: &mut Vec<Changed>,
) -> Result<(), VcsError> {
    for (path, leave) in &saved.index_leaves {
        let Some(kept) = saved.index.get(path) else {
            continue;
        };
        let here = now.get(path).map(|e| stand(e)).unwrap_or_default();
        let ours = stand(&kept.entries);
        let moved = moved_to.map(|tree| index_leave(&tree.get(path).map_or(Leave::Nothing, blob)));
        let ok = here == ours || index_leave(leave) == here || moved.as_ref() == Some(&here);
        if !ok {
            changed.push(Changed {
                path: path.clone(),
                what: "index entry",
            });
        } else if here != ours && kept.intent_to_add {
            let will_exist = saved.files.contains_key(path) || on_disk(dir, path)?.is_some();
            if !will_exist {
                changed.push(Changed {
                    path: path.clone(),
                    what: "file of an intent-to-add entry",
                });
            }
        }
    }
    Ok(())
}

fn clear_obstacle(dir: &Path, rel: &str) -> Result<(), VcsError> {
    let io = |p: &Path, e| VcsError::io(format!("failed to clear {}", p.display()), e);
    match standing(dir, rel)? {
        Standing::Blocked(above) => {
            let full = dir.join(&above);
            std::fs::remove_file(&full).map_err(|e| io(&full, e))
        }
        Standing::Directory => {
            let full = dir.join(rel);
            std::fs::remove_dir_all(&full).map_err(|e| io(&full, e))
        }
        Standing::Entry(..) | Standing::Absent => Ok(()),
    }
}

#[cfg(unix)]
fn link_target(bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

#[cfg(not(unix))]
fn link_target(bytes: &[u8]) -> std::io::Result<PathBuf> {
    String::from_utf8(bytes.to_vec())
        .map(PathBuf::from)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

fn make_link(target: &[u8], at: &Path) -> std::io::Result<()> {
    let target = link_target(target)?;
    let kind = crate::symlink::LinkTarget::on_disk(&at.parent().unwrap_or(at).join(&target));
    crate::symlink::create(&target, at, kind).map_err(std::io::Error::other)
}

#[cfg(unix)]
fn set_executable(at: &Path, on: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let bits = if on { 0o755 } else { 0o644 };
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(bits))
}

#[cfg(not(unix))]
fn set_executable(_: &Path, _: bool) -> std::io::Result<()> {
    Ok(())
}

fn temp_beside(full: &Path) -> PathBuf {
    let name = full.file_name().unwrap_or_default().to_string_lossy();
    full.with_file_name(format!(".{name}.rwv-put-back"))
}

/// The kept bytes and mode at a temporary name beside `rel`, ready to be
/// renamed over it; the target is not touched.
fn stage_file(dir: &Path, rel: &str, mode: Mode, id: &str) -> Result<PathBuf, VcsError> {
    let full = dir.join(rel);
    let temp = temp_beside(&full);
    let io = |e| VcsError::io(format!("failed to write {}", temp.display()), e);
    if let Some(parent) = full.parent() {
        std::fs::create_dir_all(parent).map_err(io)?;
    }
    match std::fs::remove_file(&temp) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
        _ => {}
    }
    let bytes = git(dir, &["cat-file", "blob", id])?;
    if mode == Mode::Symlink {
        make_link(&bytes, &temp).map_err(io)?;
    } else {
        std::fs::write(&temp, &bytes).map_err(io)?;
        set_executable(&temp, mode == Mode::Executable).map_err(io)?;
    }
    Ok(temp)
}

fn write_file(dir: &Path, rel: &str, mode: Mode, id: &str) -> Result<(), VcsError> {
    clear_obstacle(dir, rel)?;
    let temp = stage_file(dir, rel, mode, id)?;
    let full = dir.join(rel);
    std::fs::rename(&temp, &full)
        .map_err(|e| VcsError::io(format!("failed to write {}", full.display()), e))
}

/// What putting a capture back would write.
struct Due<'a> {
    removes: Vec<String>,
    files: Vec<(&'a String, &'a (Mode, String))>,
    index: Vec<&'a String>,
}

fn due<'a>(
    checkout: &Path,
    saved: &'a Saved,
    moved_to: Option<&str>,
) -> Result<Due<'a>, PutBackError> {
    let moved_to = moved_to.map(|at| tree_map(checkout, at)).transpose()?;
    let now = current_index(checkout)?;
    let mut changed = Vec::new();
    check_files(checkout, saved, moved_to.as_ref(), &mut changed)?;
    check_index(checkout, saved, moved_to.as_ref(), &now, &mut changed)?;
    if !changed.is_empty() {
        return Err(PutBackError::Changed(changed));
    }
    let stands_on = moved_to.unwrap_or_default();
    let removes = verbs_own(checkout, saved, &now, &stands_on, &stands_on)?.made;
    let mut files = Vec::new();
    for (path, kept) in &saved.files {
        let stands = matches!(standing(checkout, path)?, Standing::Entry(m, i) if (m, &i) == (kept.0, &kept.1));
        if !stands {
            files.push((path, kept));
        }
    }
    let index = saved
        .index
        .iter()
        .filter(|(path, kept)| {
            let here = now.get(*path).map(|e| stand(e)).unwrap_or_default();
            saved.index_leaves.contains_key(*path) && here != stand(&kept.entries)
        })
        .map(|(path, _)| path)
        .collect();
    Ok(Due {
        removes,
        files,
        index,
    })
}

/// Whether [`put_back`] has anything to write, or its refusal.
pub(crate) fn is_due(
    checkout: &Path,
    name: &str,
    entry: &str,
    moved_to: Option<&str>,
) -> Result<bool, PutBackError> {
    let saved = read_saved(checkout, name, entry)?;
    let due = due(checkout, &saved, moved_to)?;
    Ok(!(due.removes.is_empty() && due.files.is_empty() && due.index.is_empty()))
}

/// Remove each file the verb made where nothing stood, if it is as the verb
/// wrote it; [`left`] names the others. Restore each kept file and index entry of
/// `entry` that does not already stand as it was kept. A path to restore that
/// holds neither the kept version nor what the verb was to leave is refused by
/// name, and then nothing is written. An index entry the verb was to leave alone
/// is left alone.
///
/// `moved_to` is the tree the checkout's files were brought to since the verb,
/// where they were: its version of a path then counts as the verb's does.
pub(crate) fn put_back(
    checkout: &Path,
    name: &str,
    entry: &str,
    moved_to: Option<&str>,
) -> Result<(), PutBackError> {
    let saved = read_saved(checkout, name, entry)?;
    let Due {
        removes,
        files,
        index: redo,
    } = due(checkout, &saved, moved_to)?;
    clear(checkout, &removes)?;
    for (path, (mode, id)) in files {
        write_file(checkout, path, *mode, id)?;
    }
    if redo.is_empty() {
        return Ok(());
    }
    let mut removals = Vec::new();
    let mut entries: Vec<(String, Mode, &str, u8)> = Vec::new();
    let mut intent_to_add = Vec::new();
    for path in &redo {
        removals.extend_from_slice(path.as_bytes());
        removals.push(0);
        let kept = &saved.index[*path];
        if kept.intent_to_add {
            intent_to_add.extend_from_slice(path.as_bytes());
            intent_to_add.push(0);
            continue;
        }
        for e in &kept.entries {
            entries.push(((*path).clone(), e.mode, e.id.as_str(), e.stage));
        }
    }
    run_bytes(
        &["update-index", "--force-remove", "-z", "--stdin"],
        checkout,
        &removals,
        &[],
    )?;
    let mut info = Vec::new();
    for (path, mode, id, stage) in &entries {
        info.extend_from_slice(format!("{} {id} {stage}\t{path}", mode.octal()).as_bytes());
        info.push(0);
    }
    run_bytes(
        &["update-index", "-z", "--index-info"],
        checkout,
        &info,
        &[],
    )?;
    if !intent_to_add.is_empty() {
        run_bytes(
            &["add", "-N", "--pathspec-from-file=-", "--pathspec-file-nul"],
            checkout,
            &intent_to_add,
            &[("GIT_LITERAL_PATHSPECS", "1")],
        )?;
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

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

    fn blob(d: &Path, bytes: &[u8]) -> String {
        run_bytes(&["hash-object", "-w", "--stdin"], d, bytes, &[])
            .map(|o| String::from_utf8_lossy(&o).trim().to_owned())
            .unwrap()
    }

    fn will_remove(paths: &[&str]) -> Expected {
        Expected {
            files: paths
                .iter()
                .map(|p| ((*p).to_owned(), Leave::Nothing))
                .collect(),
            ..Expected::default()
        }
    }

    fn tracked_at_head(d: &Path) -> Leave {
        Leave::Blob {
            mode: Mode::Regular,
            id: git_ok(d, &["rev-parse", "HEAD:tracked"]),
        }
    }

    fn index_state(d: &Path) -> String {
        git_ok(d, &["ls-files", "-s", "--full-name"])
    }

    fn put_back_ok(d: &Path, entry: &str) {
        match put_back(d, "main", entry, None) {
            Ok(()) => {}
            Err(PutBackError::Changed(paths)) => panic!("{paths:?}"),
            Err(PutBackError::Vcs(e)) => panic!("{e:#}"),
        }
    }

    #[test]
    fn untracked_files_come_back_byte_for_byte_with_modes_and_symlinks() {
        let tmp = repo();
        let d = tmp.path();
        let names = [
            "plain",
            "run.sh",
            "link",
            "empty",
            "with space\nand newline",
            "dir/deep",
        ];
        std::fs::create_dir(d.join("dir")).unwrap();
        std::fs::write(d.join("plain"), b"bytes\r\n\0\xff").unwrap();
        std::fs::write(d.join("run.sh"), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(d.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        symlink("plain", d.join("link")).unwrap();
        std::fs::write(d.join("empty"), "").unwrap();
        std::fs::write(d.join("with space\nand newline"), "odd").unwrap();
        std::fs::write(d.join("dir/deep"), "deep").unwrap();

        let got = capture(d, "main", Some(&head(d)), "e1", &will_remove(&names)).unwrap();
        assert_eq!(got.files.len(), names.len());
        for n in names {
            let p = d.join(n);
            std::fs::remove_file(&p).unwrap();
        }
        std::fs::remove_dir(d.join("dir")).unwrap();

        put_back_ok(d, "e1");
        assert_eq!(std::fs::read(d.join("plain")).unwrap(), b"bytes\r\n\0\xff");
        assert_eq!(std::fs::read(d.join("empty")).unwrap(), b"");
        assert_eq!(
            std::fs::read(d.join("with space\nand newline")).unwrap(),
            b"odd"
        );
        assert_eq!(std::fs::read(d.join("dir/deep")).unwrap(), b"deep");
        assert_eq!(
            std::fs::read_link(d.join("link")).unwrap(),
            Path::new("plain")
        );
        let mode = |n: &str| std::fs::metadata(d.join(n)).unwrap().permissions().mode() & 0o111;
        assert_ne!(mode("run.sh"), 0);
        assert_eq!(mode("plain"), 0);
        put_back_ok(d, "e1");
    }

    #[test]
    fn ignored_files_are_not_kept_and_are_named() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::write(d.join("ignored.log"), "secret").unwrap();
        std::fs::write(d.join("plain"), "kept").unwrap();
        let got = capture(
            d,
            "main",
            Some(&head(d)),
            "e2",
            &will_remove(&["ignored.log", "plain"]),
        )
        .unwrap();
        assert_eq!(got.ignored, vec!["ignored.log".to_owned()]);
        assert_eq!(got.files, vec!["plain".to_owned()]);
        let held = git_ok(d, &["ls-tree", "-r", "--name-only", "refs/rwv/log/e2"]);
        assert!(!held.contains("ignored.log"), "{held}");
        assert!(held.contains("capture/main/files/plain"), "{held}");
    }

    #[test]
    fn a_tracked_file_is_not_kept() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::write(d.join("tracked"), "edited\n").unwrap();
        let got = capture(d, "main", Some(&head(d)), "e3", &will_remove(&["tracked"])).unwrap();
        assert!(got.files.is_empty(), "{got:?}");
    }

    #[test]
    fn put_back_accepts_what_the_verb_left_and_a_path_already_back() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::write(d.join("plain"), "mine").unwrap();
        let theirs = blob(d, b"theirs");
        let expected = Expected {
            files: vec![(
                "plain".to_owned(),
                Leave::Blob {
                    mode: Mode::Regular,
                    id: theirs,
                },
            )],
            ..Expected::default()
        };
        capture(d, "main", Some(&head(d)), "e4", &expected).unwrap();
        std::fs::write(d.join("plain"), "theirs").unwrap();
        put_back_ok(d, "e4");
        assert_eq!(std::fs::read(d.join("plain")).unwrap(), b"mine");
        put_back_ok(d, "e4");
    }

    #[test]
    fn a_refused_put_back_names_the_path_and_writes_nothing() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::write(d.join("a"), "a").unwrap();
        std::fs::write(d.join("b"), "b").unwrap();
        capture(d, "main", Some(&head(d)), "e5", &will_remove(&["a", "b"])).unwrap();
        std::fs::remove_file(d.join("a")).unwrap();
        std::fs::remove_file(d.join("b")).unwrap();
        std::fs::write(d.join("b"), "someone else").unwrap();
        let Err(PutBackError::Changed(paths)) = put_back(d, "main", "e5", None) else {
            panic!("expected a refusal");
        };
        let named: Vec<&str> = paths.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(named, vec!["b"]);
        assert!(!d.join("a").exists());
        assert_eq!(std::fs::read(d.join("b")).unwrap(), b"someone else");
    }

    #[test]
    fn a_directory_standing_where_a_kept_file_was_is_replaced_only_if_the_verb_wrote_it() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::write(d.join("x"), "file").unwrap();
        let wrote = blob(d, b"inner");
        let expected = Expected {
            files: vec![
                ("x".to_owned(), Leave::Nothing),
                (
                    "x/inner".to_owned(),
                    Leave::Blob {
                        mode: Mode::Regular,
                        id: wrote,
                    },
                ),
            ],
            ..Expected::default()
        };
        capture(d, "main", Some(&head(d)), "e6", &expected).unwrap();
        std::fs::remove_file(d.join("x")).unwrap();
        std::fs::create_dir(d.join("x")).unwrap();
        std::fs::write(d.join("x/inner"), "inner").unwrap();
        std::fs::write(d.join("x/stray"), "later").unwrap();
        let Err(PutBackError::Changed(paths)) = put_back(d, "main", "e6", None) else {
            panic!("expected a refusal");
        };
        assert_eq!(paths[0].path, "x/stray");
        std::fs::remove_file(d.join("x/stray")).unwrap();
        put_back_ok(d, "e6");
        assert_eq!(std::fs::read(d.join("x")).unwrap(), b"file");
    }

    #[test]
    fn a_file_standing_where_a_kept_one_needs_a_directory_is_replaced_if_the_verb_wrote_it() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::create_dir(d.join("x")).unwrap();
        std::fs::write(d.join("x/inner"), "inner").unwrap();
        let wrote = blob(d, b"flat");
        let expected = Expected {
            files: vec![
                ("x/inner".to_owned(), Leave::Nothing),
                (
                    "x".to_owned(),
                    Leave::Blob {
                        mode: Mode::Regular,
                        id: wrote,
                    },
                ),
            ],
            ..Expected::default()
        };
        capture(d, "main", Some(&head(d)), "e7", &expected).unwrap();
        std::fs::remove_dir_all(d.join("x")).unwrap();
        std::fs::write(d.join("x"), "flat").unwrap();
        put_back_ok(d, "e7");
        assert_eq!(std::fs::read(d.join("x/inner")).unwrap(), b"inner");
    }

    #[test]
    fn the_index_where_it_differs_from_head_and_the_files_is_kept() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::write(d.join("staged"), "v1\n").unwrap();
        git_ok(d, &["add", "staged"]);
        std::fs::write(d.join("staged"), "v2\n").unwrap();
        std::fs::write(d.join("tracked"), "two\n").unwrap();
        git_ok(d, &["add", "tracked"]);
        std::fs::write(d.join("tracked"), "three\n").unwrap();
        std::fs::write(d.join("same"), "same\n").unwrap();
        git_ok(d, &["add", "same"]);
        let before = index_state(d);

        let reset = Expected {
            index: vec![
                ("staged".to_owned(), Leave::Nothing),
                ("tracked".to_owned(), tracked_at_head(d)),
            ],
            ..Expected::default()
        };
        let got = capture(d, "main", Some(&head(d)), "e8", &reset).unwrap();
        assert_eq!(got.index, vec!["staged".to_owned(), "tracked".to_owned()]);
        git_ok(d, &["reset", "-q"]);
        put_back_ok(d, "e8");
        let after = index_state(d);
        assert!(after.contains(
            &before
                .lines()
                .find(|l| l.ends_with("staged"))
                .unwrap()
                .to_owned()
        ));
        assert!(after.contains(
            &before
                .lines()
                .find(|l| l.ends_with("tracked"))
                .unwrap()
                .to_owned()
        ));
    }

    #[test]
    fn a_changed_index_entry_is_refused_and_nothing_is_written() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::write(d.join("staged"), "v1\n").unwrap();
        git_ok(d, &["add", "staged"]);
        std::fs::write(d.join("staged"), "v2\n").unwrap();
        std::fs::write(d.join("file"), "mine").unwrap();
        let expected = Expected {
            index: vec![("staged".to_owned(), Leave::Nothing)],
            ..will_remove(&["file"])
        };
        capture(d, "main", Some(&head(d)), "e9", &expected).unwrap();
        std::fs::remove_file(d.join("file")).unwrap();
        git_ok(d, &["reset", "-q"]);
        std::fs::write(d.join("staged"), "other\n").unwrap();
        git_ok(d, &["add", "staged"]);
        std::fs::write(d.join("staged"), "v2\n").unwrap();
        let before = index_state(d);
        let Err(PutBackError::Changed(paths)) = put_back(d, "main", "e9", None) else {
            panic!("expected a refusal");
        };
        assert_eq!(paths[0].path, "staged");
        assert_eq!(paths[0].what, "index entry");
        assert!(!d.join("file").exists());
        assert_eq!(index_state(d), before);
    }

    #[test]
    fn the_stages_of_a_conflict_come_back() {
        let tmp = repo();
        let d = tmp.path();
        git_ok(d, &["checkout", "-q", "-b", "side"]);
        std::fs::write(d.join("tracked"), "side\n").unwrap();
        git_ok(d, &["commit", "-qam", "side"]);
        git_ok(d, &["checkout", "-q", "main"]);
        std::fs::write(d.join("tracked"), "main\n").unwrap();
        git_ok(d, &["commit", "-qam", "main"]);
        git_ok(d, &["merge", "side"]);
        let before = index_state(d);
        assert!(before.contains("\t"), "{before}");
        assert_eq!(before.lines().count(), 4, "{before}");

        let aborted = Expected {
            index: vec![("tracked".to_owned(), tracked_at_head(d))],
            ..Expected::default()
        };
        let got = capture(d, "main", Some(&head(d)), "e10", &aborted).unwrap();
        assert_eq!(got.index, vec!["tracked".to_owned()]);
        git_ok(d, &["merge", "--abort"]);
        assert_eq!(index_state(d).lines().count(), 2, "{}", index_state(d));
        put_back_ok(d, "e10");
        assert_eq!(index_state(d), before);
    }

    #[test]
    fn intent_to_add_comes_back_as_intent_to_add() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::write(d.join("later"), "content").unwrap();
        git_ok(d, &["add", "-N", "later"]);
        let before = index_state(d);
        let status = git_ok(d, &["status", "--porcelain"]);

        let reset = Expected {
            index: vec![("later".to_owned(), Leave::Nothing)],
            ..Expected::default()
        };
        let got = capture(d, "main", Some(&head(d)), "e11", &reset).unwrap();
        assert_eq!(got.index, vec!["later".to_owned()]);
        git_ok(d, &["reset", "-q"]);
        put_back_ok(d, "e11");
        assert_eq!(index_state(d), before);
        assert_eq!(git_ok(d, &["status", "--porcelain"]), status);
    }

    #[test]
    fn an_entry_is_captured_once() {
        let tmp = repo();
        let d = tmp.path();
        capture(d, "main", Some(&head(d)), "e12", &Expected::default()).unwrap();
        assert!(capture(d, "main", Some(&head(d)), "e12", &Expected::default()).is_err());
        assert_eq!(git_ok(d, &["cat-file", "-t", "refs/rwv/log/e12"]), "commit");
        assert!(capture(d, "main", Some(&head(d)), "../x", &Expected::default()).is_err());
    }

    #[test]
    fn two_worktrees_of_one_store_are_captured_under_one_entry_and_put_back_apart() {
        let tmp = repo();
        let d = tmp.path();
        let other = crate::tempdir().unwrap();
        let second = other.path().join("second");
        git_ok(
            d,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                second.to_str().unwrap(),
            ],
        );
        std::fs::write(d.join("first-only"), "1").unwrap();
        std::fs::write(second.join("second-only"), "2").unwrap();

        capture(
            d,
            "source",
            Some(&head(d)),
            "e13",
            &will_remove(&["first-only"]),
        )
        .unwrap();
        let got = capture(
            &second,
            "target",
            Some(&head(d)),
            "e13",
            &will_remove(&["second-only"]),
        )
        .unwrap();
        assert_eq!(got.files, vec!["second-only".to_owned()]);
        assert!(capture(&second, "target", None, "e13", &Expected::default()).is_err());

        std::fs::remove_file(d.join("first-only")).unwrap();
        std::fs::remove_file(second.join("second-only")).unwrap();
        put_back(d, "source", "e13", None).unwrap_or_else(|e| panic!("{e:?}"));
        assert!(d.join("first-only").exists());
        assert!(!second.join("second-only").exists());
        put_back(&second, "target", "e13", None).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(std::fs::read(second.join("second-only")).unwrap(), b"2");
        assert!(!second.join("first-only").exists());
        assert!(matches!(
            put_back(d, "absent", "e13", None),
            Err(PutBackError::Vcs(_))
        ));
    }

    #[test]
    fn a_staged_removal_is_kept_and_put_back_as_a_removal() {
        let tmp = repo();
        let d = tmp.path();
        git_ok(d, &["rm", "--cached", "-q", "tracked"]);
        let before = index_state(d);
        let status = git_ok(d, &["status", "--porcelain"]);
        let reset = Expected {
            index: vec![("tracked".to_owned(), tracked_at_head(d))],
            ..Expected::default()
        };
        let got = capture(d, "main", Some(&head(d)), "e14", &reset).unwrap();
        assert_eq!(got.index, vec!["tracked".to_owned()]);
        git_ok(d, &["reset", "-q"]);
        put_back_ok(d, "e14");
        assert_eq!(index_state(d), before);
        assert_eq!(git_ok(d, &["status", "--porcelain"]), status);
        put_back_ok(d, "e14");
    }

    #[test]
    fn a_staged_removal_with_another_file_in_its_place_is_kept_and_refused_if_restaged() {
        let tmp = repo();
        let d = tmp.path();
        git_ok(d, &["rm", "--cached", "-q", "tracked"]);
        std::fs::write(d.join("tracked"), "a different file\n").unwrap();
        let reset = Expected {
            index: vec![("tracked".to_owned(), tracked_at_head(d))],
            ..Expected::default()
        };
        let got = capture(d, "main", Some(&head(d)), "e15", &reset).unwrap();
        assert_eq!(got.index, vec!["tracked".to_owned()]);
        git_ok(d, &["reset", "-q"]);
        put_back_ok(d, "e15");
        assert!(!index_state(d).contains("tracked"));

        git_ok(d, &["reset", "-q"]);
        git_ok(d, &["add", "tracked"]);
        let before = index_state(d);
        let Err(PutBackError::Changed(paths)) = put_back(d, "main", "e15", None) else {
            panic!("expected a refusal");
        };
        assert_eq!(paths[0].path, "tracked");
        assert_eq!(index_state(d), before);
    }

    #[test]
    fn a_put_back_stopped_between_its_files_finishes_when_run_again() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::write(d.join("a"), "kept a").unwrap();
        std::fs::write(d.join("b"), "kept b").unwrap();
        let (left_a, left_b) = (blob(d, b"verb a"), blob(d, b"verb b"));
        let left = |id| Leave::Blob {
            mode: Mode::Regular,
            id,
        };
        let expected = Expected {
            files: vec![
                ("a".to_owned(), left(left_a)),
                ("b".to_owned(), left(left_b)),
            ],
            ..Expected::default()
        };
        capture(d, "main", Some(&head(d)), "e16", &expected).unwrap();
        std::fs::write(d.join("a"), "verb a").unwrap();
        std::fs::write(d.join("b"), "verb b").unwrap();

        let saved = read_saved(d, "main", "e16").unwrap();
        let (mode, id) = &saved.files["a"];
        write_file(d, "a", *mode, id).unwrap();
        let (mode, id) = &saved.files["b"];
        let staged = stage_file(d, "b", *mode, id).unwrap();
        assert!(staged.exists());
        assert_eq!(std::fs::read(d.join("b")).unwrap(), b"verb b");

        put_back_ok(d, "e16");
        assert_eq!(std::fs::read(d.join("a")).unwrap(), b"kept a");
        assert_eq!(std::fs::read(d.join("b")).unwrap(), b"kept b");
        assert!(!staged.exists());
    }

    fn leaves(d: &Path, bytes: &[u8]) -> Leave {
        Leave::Blob {
            mode: Mode::Regular,
            id: blob(d, bytes),
        }
    }

    fn all_left(d: &Path, entry: &str) -> Vec<(String, WhyLeft)> {
        let left = left(d, "main", entry, None, None).unwrap();
        left.into_iter().map(|l| (l.path, l.why)).collect()
    }

    #[test]
    fn what_stood_at_each_path_is_said() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::create_dir(d.join("dir")).unwrap();
        for file in ["plain", "ignored.log", "dir/ignored.o"] {
            std::fs::write(d.join(file), file).unwrap();
        }
        let paths = ["absent", "plain", "ignored.log", "tracked", "dir"];
        capture(d, "main", Some(&head(d)), "e17", &will_remove(&paths)).unwrap();
        let saved = read_saved(d, "main", "e17").unwrap();
        let stood: Vec<_> = saved
            .file_leaves
            .iter()
            .map(|(p, (s, _))| (p.as_str(), *s))
            .collect();
        assert_eq!(
            stood,
            [
                ("absent", Stood::Nothing),
                ("dir", Stood::Nothing),
                ("dir/ignored.o", Stood::NotKept),
                ("ignored.log", Stood::NotKept),
                ("plain", Stood::Kept),
                ("tracked", Stood::Committed),
            ]
        );
    }

    #[test]
    fn a_file_the_verb_made_goes_with_the_directories_that_empties() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::create_dir(d.join("held")).unwrap();
        std::fs::write(d.join("held/other"), "the user's").unwrap();
        let made = ["held/new/made", "far/off/made"];
        let expected = Expected {
            files: made.map(|p| (p.to_owned(), leaves(d, b"verb"))).to_vec(),
            ..Expected::default()
        };
        capture(d, "main", Some(&head(d)), "e18", &expected).unwrap();
        for path in made {
            std::fs::create_dir_all(d.join(path).parent().unwrap()).unwrap();
            std::fs::write(d.join(path), "verb").unwrap();
        }
        assert!(is_due(d, "main", "e18", None).unwrap());
        put_back_ok(d, "e18");
        assert!(!d.join("far").exists());
        assert!(!d.join("held/new").exists());
        assert!(d.join("held/other").exists());
        assert!(all_left(d, "e18").is_empty());
        assert!(!is_due(d, "main", "e18", None).unwrap());
    }

    #[test]
    fn a_made_file_the_user_changed_staged_or_replaced_stays_and_is_named() {
        let tmp = repo();
        let d = tmp.path();
        let made = ["dir", "edited", "gone", "run", "staged"];
        let expected = Expected {
            files: made.map(|p| (p.to_owned(), leaves(d, b"verb"))).to_vec(),
            ..Expected::default()
        };
        capture(d, "main", Some(&head(d)), "e19", &expected).unwrap();
        for path in ["run", "staged"] {
            std::fs::write(d.join(path), "verb").unwrap();
        }
        std::fs::create_dir(d.join("dir")).unwrap();
        std::fs::write(d.join("dir/mine"), "mine").unwrap();
        std::fs::write(d.join("edited"), "mine").unwrap();
        std::fs::set_permissions(d.join("run"), std::fs::Permissions::from_mode(0o755)).unwrap();
        git_ok(d, &["add", "staged"]);
        put_back_ok(d, "e19");
        let names = ["edited", "run", "staged"];
        assert_eq!(
            all_left(d, "e19"),
            names.map(|p| (p.to_owned(), WhyLeft::ChangedSince))
        );
        assert_eq!(std::fs::read(d.join("dir/mine")).unwrap(), b"mine");
        assert_eq!(std::fs::read(d.join("edited")).unwrap(), b"mine");
        assert!(d.join("run").exists() && d.join("staged").exists());
    }

    #[test]
    fn a_made_file_gives_way_to_the_directory_or_file_that_stood_there() {
        let tmp = repo();
        let d = tmp.path();
        std::fs::create_dir(d.join("x")).unwrap();
        std::fs::write(d.join("x/inner"), "inner").unwrap();
        std::fs::write(d.join("y"), "flat").unwrap();
        let expected = Expected {
            files: vec![
                ("x".to_owned(), leaves(d, b"verb")),
                ("y".to_owned(), Leave::Nothing),
                ("y/inner".to_owned(), leaves(d, b"verb")),
            ],
            ..Expected::default()
        };
        capture(d, "main", Some(&head(d)), "e20", &expected).unwrap();
        std::fs::remove_dir_all(d.join("x")).unwrap();
        std::fs::write(d.join("x"), "verb").unwrap();
        std::fs::remove_file(d.join("y")).unwrap();
        std::fs::create_dir(d.join("y")).unwrap();
        std::fs::write(d.join("y/inner"), "verb").unwrap();
        put_back_ok(d, "e20");
        assert_eq!(std::fs::read(d.join("x/inner")).unwrap(), b"inner");
        assert_eq!(std::fs::read(d.join("y")).unwrap(), b"flat");
        assert!(all_left(d, "e20").is_empty());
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
        capture(
            b.path(),
            "main",
            None,
            &writing.entry().head.id,
            &will_remove(&[]),
        )
        .unwrap();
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
        assert_eq!(written_again(&kept()).ids, [id.clone()]);
        assert_eq!(log.entry(&id).unwrap(), *writing.entry());
        writing.end_round(Ends::Whole).unwrap();
        hold_part(b.path(), writing.entry(), "b").unwrap();
        assert_eq!(written_again(&kept()).ids, [id.clone()]);
        assert_eq!(log.entry(&id).unwrap(), *writing.entry());

        let without_b = written_again(&parts(a.path()).unwrap());
        assert!(without_b.ids.is_empty());
        assert!(without_b.not[&id].contains("in b"), "{:?}", without_b.not);
        hold(a.path(), "bare", &[head(a.path())]).unwrap();
        let bare = &written_again(&kept()).not;
        assert_eq!(bare.keys().collect::<Vec<_>>(), ["bare"]);
    }
}
