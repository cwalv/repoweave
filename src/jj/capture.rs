//! What jj holds no version of, kept before a verb replaces or removes it.
//!
//! Untracked files at paths the verb will write, and the index where it
//! differs from both HEAD and the files, are stored as git blobs under one
//! commit that `refs/rwv/log/<entry>` names, one subtree per checkout. Its
//! parents are the commits the entry takes out of reach. Ignored files are not
//! kept; the capture names them. Before the verb writes, the caller states what
//! the verb will leave at each path, and that is stored with the capture, so
//! `put_back` can tell the verb's own result and a later edit apart.

#![cfg_attr(
    not(test),
    expect(dead_code, reason = "the verbs that write an entry are its callers")
)]

use super::present::head::{self, RefMove};
use super::{commit_id, failed, gix_at, records, OrFailed};
use crate::git::shared::{run_bytes, snapshot, Scratch};
use crate::vcs::{Backup, BackupSource, CommitId, StoreId, VcsError};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const LOG_REF_ROOT: &str = "refs/rwv/log";
const FILES: &str = "files";
const INDEX: &str = "index";
const MANIFEST: &str = "manifest";
const CAPTURES: &str = "capture";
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
    Ok(format!("{LOG_REF_ROOT}/{entry}"))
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
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            return Ok(());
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

fn manifest_of(expected: &Expected) -> Vec<u8> {
    let mut out = Vec::new();
    for (kind, list) in [(FILES, &expected.files), (INDEX, &expected.index)] {
        for (path, leave) in list {
            for token in [kind, &leave_text(leave), path] {
                out.extend_from_slice(token.as_bytes());
                out.push(0);
            }
        }
    }
    out
}

type Leaves = BTreeMap<String, Leave>;

fn manifest_read(bytes: &[u8]) -> Result<(Leaves, Leaves), VcsError> {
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
    let (mut files, mut index) = (Leaves::new(), Leaves::new());
    for record in tokens.chunks(3) {
        let [kind, leave, path] = record else {
            return Err(torn());
        };
        let leave = leave_parse(&utf8(leave)?).ok_or_else(torn)?;
        let path = utf8(path)?;
        match utf8(kind)?.as_str() {
            FILES => files.insert(path, leave),
            INDEX => index.insert(path, leave),
            _ => return Err(torn()),
        };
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
    let log_ref = ref_name(entry)?;
    let standing = standing_commit(checkout, &log_ref)?;
    if let Some(commit) = &standing {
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
        &manifest_of(expected),
    )?;
    tree_entries.push((MANIFEST.to_owned(), Mode::Regular, manifest));

    let scratch = Scratch::take(checkout)?;
    let at = scratch.path("log-index");
    let env = [("GIT_INDEX_FILE", at.as_str())];
    let mut parents: Vec<String> = Vec::new();
    if let Some(commit) = &standing {
        run_bytes(&["read-tree", commit], checkout, &[], &env)?;
        parents = parents_of(checkout, commit)?;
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
    let tree = String::from_utf8_lossy(&run_bytes(&["write-tree"], checkout, &[], &env)?)
        .trim()
        .to_owned();
    write_log_commit(checkout, entry, &tree, &parents, standing.as_deref())?;

    Ok(Captured {
        files: files.into_iter().collect(),
        index: index.into_keys().collect(),
        ignored: ignored.into_iter().collect(),
    })
}

fn parents_of(dir: &Path, commit: &str) -> Result<Vec<String>, VcsError> {
    Ok(
        git_text(dir, &["rev-list", "--parents", "-n", "1", commit])?
            .split(' ')
            .skip(1)
            .map(str::to_owned)
            .collect(),
    )
}

/// Move the entry's ref from `standing` to a new commit of `tree`.
fn write_log_commit(
    dir: &Path,
    entry: &str,
    tree: &str,
    parents: &[String],
    standing: Option<&str>,
) -> Result<(), VcsError> {
    let message = format!("rwv log entry {entry}");
    let mut args = vec!["commit-tree", tree];
    for parent in parents {
        args.extend(["-p", parent.as_str()]);
    }
    args.extend(["-m", message.as_str()]);
    let identity = [
        ("GIT_AUTHOR_NAME", "rwv"),
        ("GIT_AUTHOR_EMAIL", "rwv@localhost"),
        ("GIT_COMMITTER_NAME", "rwv"),
        ("GIT_COMMITTER_EMAIL", "rwv@localhost"),
    ];
    let commit = String::from_utf8_lossy(&run_bytes(&args, dir, &[], &identity)?)
        .trim()
        .to_owned();
    let before = standing.unwrap_or("");
    git(dir, &["update-ref", &ref_name(entry)?, &commit, before]).map(drop)
}

/// Keep `commits`, and what they reach, for as long as the entry `entry` is
/// in the log, whatever becomes of jj's store and of every branch.
pub(crate) fn hold(dir: &Path, entry: &str, commits: &[CommitId]) -> Result<(), VcsError> {
    let standing = standing_commit(dir, &ref_name(entry)?)?;
    let (tree, held) = match &standing {
        Some(commit) => (
            git_text(dir, &["rev-parse", &format!("{commit}^{{tree}}")])?,
            parents_of(dir, commit)?,
        ),
        None => (git_text(dir, &["mktree"])?, Vec::new()),
    };
    let mut args = vec!["merge-base", "--independent"];
    args.extend(held.iter().map(String::as_str));
    args.extend(commits.iter().map(CommitId::as_str));
    if args.len() == 2 {
        return Ok(());
    }
    let parents: Vec<String> = git_text(dir, &args)?.lines().map(str::to_owned).collect();
    let same = |a: &[String], b: &[String]| {
        a.iter().collect::<BTreeSet<_>>() == b.iter().collect::<BTreeSet<_>>()
    };
    if same(&parents, &held) {
        return Ok(());
    }
    write_log_commit(dir, entry, &tree, &parents, standing.as_deref())
}

/// Let go of what each entry no longer in the log held. Where its ref is the
/// last thing that reaches a commit or a capture it becomes a restore point,
/// which only the user drops. An entry's file may go before this runs, and
/// need not ask first: the ref outlives it until then.
///
/// `in_log` gives the entries the log has a file for, readable or not. It is
/// asked once the refs are listed: an entry's file is written before its ref,
/// so an entry begun meanwhile is not taken for one that went.
pub(crate) fn let_go(
    id: &StoreId,
    common_dir: &Path,
    in_log: &dyn Fn() -> Result<BTreeSet<String>, VcsError>,
) -> Result<Vec<Backup>, VcsError> {
    let root = format!("{LOG_REF_ROOT}/");
    let refs = records::own_refs(&gix_at(common_dir)?, &root)?;
    let logged = in_log()?;
    let mut kept = Vec::new();
    for (name, held) in refs {
        if logged.contains(&name[root.len()..]) {
            continue;
        }
        if last_to_reach(common_dir, &held)? {
            let source = BackupSource::DetachedHead;
            let (restore_point, _) = records::keep(id, common_dir, &source, &held, None)?;
            kept.push(restore_point.backup().clone());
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

fn last_to_reach(common_dir: &Path, held: &CommitId) -> Result<bool, VcsError> {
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
    for parent in commit.parent_ids() {
        if records::none_reaches(&repo, &commit_id(parent.detach()), holders.clone())? {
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
    file_leaves: Leaves,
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
    let mut after = Expected::default();
    let paths: BTreeSet<&String> = saved.file_leaves.keys().chain(saved.files.keys()).collect();
    for path in paths {
        let leave = match saved.files.get(path).or_else(|| to.get(path)) {
            Some(entry) => blob(entry),
            None if from.contains_key(path) => Leave::Nothing,
            None => match standing(checkout, path)? {
                Standing::Entry(mode, id) => Leave::Blob { mode, id },
                _ => Leave::Nothing,
            },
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
    Ok(after)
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
    for (path, leave) in read_saved(checkout, name, entry)?.file_leaves {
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
    for (path, (mode, id)) in &saved.files {
        let leave = saved.file_leaves.get(path);
        let nothing_left = matches!(leave, None | Some(Leave::Nothing));
        match standing(dir, path)? {
            Standing::Absent if nothing_left => {}
            Standing::Absent if moved_to.is_some_and(|tree| !tree.contains_key(path)) => {}
            Standing::Entry(m, i) if (m, &i) == (*mode, id) || leaves_blob(leave, m, &i) => {}
            Standing::Blocked(above) if nothing_left => match standing(dir, &above)? {
                Standing::Entry(m, i) if leaves_blob(saved.file_leaves.get(&above), m, &i) => {}
                _ => moved(&above, changed),
            },
            Standing::Directory if nothing_left => {
                for inside in files_beneath(dir, path)? {
                    match standing(dir, &inside)? {
                        Standing::Entry(m, i)
                            if leaves_blob(saved.file_leaves.get(&inside), m, &i) => {}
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
fn make_link(target: &[u8], at: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(target), at)
}

#[cfg(not(unix))]
fn make_link(_: &[u8], _: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "this platform makes no symlink here",
    ))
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
    Ok(Due { files, index })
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
    Ok(!due.files.is_empty() || !due.index.is_empty())
}

/// Restore each kept file and index entry of `entry` that does not already
/// stand as it was kept. A path that holds neither the kept version nor what
/// the verb was to leave is refused by name, and then nothing is written. An
/// index entry the verb was to leave alone is left alone.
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
    let Due { files, index: redo } = due(checkout, &saved, moved_to)?;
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
            index: Vec::new(),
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
            index: Vec::new(),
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
            index: Vec::new(),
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
            index: Vec::new(),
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
            files: Vec::new(),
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
            files: Vec::new(),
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
            files: Vec::new(),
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
            files: Vec::new(),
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
            files: Vec::new(),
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
            index: Vec::new(),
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
}
