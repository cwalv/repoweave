//! The carry's read-only engine: edits standing over a branch that moved
//! under the checkout, merged onto the branch's tip as trees, never in the
//! checkout. Planning snapshots the next-commit record and the files into two
//! commits on the tip the files hold, merges each onto the branch's tip with
//! `merge-tree`, decides per path what each component must end holding, and
//! records that as the plan commit. The write rule reads the checkout against
//! a plan and says, per planned path, what a write may still do there.
//!
//! Nothing here writes the checkout, its index, HEAD or any ref: only objects
//! no ref names, and files in the call's own scratch.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the carry's writes are the only caller, and they are built on this"
    )
)]

use super::records::{commit_id, FALLBACK_IDENTITY};
use super::scratch::Scratch;
use super::{git_command, GitVcs, DERIVED_CONTENT_DRIVER_CONFIG_KEY, DERIVED_CONTENT_DRIVER_NAME};
use crate::path_spelling::{printed_path, resolve};
use crate::vcs::{CommitId, VcsError};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;

const GITLINK: &str = "160000";
const PLAN_SUBJECT: &str = "rwv carry plan";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) mode: String,
    pub(super) oid: String,
}

impl Entry {
    fn is_gitlink(&self) -> bool {
        self.mode == GITLINK
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Staged {
    pub(super) stage: u8,
    pub(super) entry: Entry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum IndexTarget {
    Absent,
    Merged(Entry),
    Conflicted(Vec<Staged>),
}

impl IndexTarget {
    fn entries(&self) -> Vec<Staged> {
        match self {
            IndexTarget::Absent => Vec::new(),
            IndexTarget::Merged(entry) => vec![Staged {
                stage: 0,
                entry: entry.clone(),
            }],
            IndexTarget::Conflicted(stages) => stages.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ConflictKind {
    Content,
    AddedBoth,
    DeletedByYou,
    DeletedByIncoming,
    NextCommitOnly,
    Nested,
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Version {
    Working,
    NextCommit,
}

/// One path the carry changes. `before_*` are the snapshots' entries,
/// `file_target` the merged files' entry; `None` is no entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PlannedPath {
    pub(super) path: String,
    pub(super) has_file: bool,
    pub(super) before_file: Option<Entry>,
    pub(super) before_index: Option<Entry>,
    pub(super) file_target: Option<Entry>,
    pub(super) index_target: IndexTarget,
    pub(super) conflict: Option<ConflictKind>,
    pub(super) kept_only_in_backup: Vec<Version>,
    pub(super) derived: bool,
}

impl PlannedPath {
    fn expected_skip_worktree(&self) -> bool {
        !self.has_file && !self.is_gitlink()
    }

    fn is_gitlink(&self) -> bool {
        [&self.before_file, &self.file_target]
            .into_iter()
            .flatten()
            .chain(self.index_target.entries().iter().map(|s| &s.entry))
            .any(Entry::is_gitlink)
    }
}

/// What the plan commit records. `work_snapshot` and `index_snapshot` are its
/// first two parents, `onto` its third.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) id: CommitId,
    pub(super) from: CommitId,
    pub(super) branch: String,
    pub(super) onto: CommitId,
    pub(super) work_snapshot: CommitId,
    pub(super) index_snapshot: CommitId,
    pub(super) paths: Vec<PlannedPath>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeldWhy {
    InTheWay,
    NotCompared,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Held {
    pub(super) path: String,
    pub(super) why: HeldWhy,
}

/// A plan, with what planning saw that the plan commit does not hold: the
/// paths a write would refuse on, the intent-to-add entries of the
/// next-commit record, and the tree of the working copy as it stood
/// (untracked files included, ignored ones not).
#[derive(Debug, Clone)]
pub(super) struct Planned {
    pub(super) plan: Plan,
    pub(super) held: Vec<Held>,
    pub(super) intent_to_add: Vec<String>,
    pub(super) working_copy: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Refusal {
    Unresolved(Vec<String>),
    BranchGone,
    BranchElsewhere(PathBuf),
    Locked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Standing {
    AtTarget,
    AtInput,
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Rule {
    /// Every component is at its input or its target: a write takes the ones
    /// at input to their target.
    Write,
    /// The operator resolved a planned conflict: nothing more is written.
    Resolved,
    /// Changed after the carry stopped, or left part-written by the stop:
    /// the file stays as it stands and the record takes these stages.
    ChangedAfterStop {
        before: Option<Entry>,
        carried: Option<Entry>,
        standing: Option<Entry>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Classified {
    pub(super) path: String,
    pub(super) file: Option<Standing>,
    pub(super) index: Standing,
    pub(super) rule: Rule,
}

/// Plan carrying the edits standing in `checkout`, whose files stand on
/// `from`, onto the tip of `branch`.
pub(super) fn plan(
    checkout: &Path,
    branch: &str,
    from: &CommitId,
) -> Result<Result<Planned, Refusal>, VcsError> {
    let index = IndexListing::read(checkout, &["ls-files", "-s", "-v", "-z"], &[])?;
    let unresolved = index.unresolved();
    if !unresolved.is_empty() {
        return Ok(Err(Refusal::Unresolved(unresolved)));
    }
    let Some(onto) = branch_tip(checkout, branch)? else {
        return Ok(Err(Refusal::BranchGone));
    };
    if let Some(elsewhere) = branch_in_use_elsewhere(checkout, branch)? {
        return Ok(Err(Refusal::BranchElsewhere(elsewhere)));
    }
    if git_path(checkout, "index.lock")?.exists() {
        return Ok(Err(Refusal::Locked));
    }

    let scratch = Scratch::take(checkout)?;
    let private = Private::new(checkout, &scratch)?;
    let snapshots = private.snapshots()?;
    let identity = identity(checkout)?;
    let index_snapshot = commit_tree(
        checkout,
        &snapshots.index_tree,
        &[from],
        "rwv carry: next-commit record",
        identity,
    )?;
    let work_snapshot = commit_tree(
        checkout,
        &snapshots.work_tree,
        &[from],
        "rwv carry: files",
        identity,
    )?;

    let work_merge = merge(checkout, from, &onto, &work_snapshot)?;
    let index_merge = merge(checkout, from, &onto, &index_snapshot)?;

    let trees = Trees {
        from: tree_listing(checkout, from.as_str())?,
        onto: tree_listing(checkout, onto.as_str())?,
        index: tree_listing(checkout, &snapshots.index_tree)?,
        work: tree_listing(checkout, &snapshots.work_tree)?,
        merged_index: tree_listing(checkout, &index_merge.tree)?,
        merged_work: tree_listing(checkout, &work_merge.tree)?,
    };
    let mut paths = plan_paths(&trees, &work_merge, &index_merge);
    let derived = derived_paths(checkout, &onto, &paths)?;
    let outside_cone = outside_sparse_rules(checkout, &paths, &index)?;
    for planned in &mut paths {
        planned.derived = derived.contains(&planned.path);
        planned.has_file = has_file(checkout, planned, &index, &outside_cone);
        planned.kept_only_in_backup = kept_only_in_backup(planned, &trees);
    }

    let held = held(checkout, &paths, &index)?;
    let id = record_plan(
        checkout,
        &private,
        &PlanHeader {
            from,
            branch,
            onto: &onto,
            work_snapshot: &work_snapshot,
            index_snapshot: &index_snapshot,
        },
        &snapshots.index_tree,
        &work_merge.tree,
        &paths,
        identity,
    )?;
    let intent_to_add = index
        .entries
        .iter()
        .filter(|e| e.stage == 0 && !trees.index.contains_key(&e.path))
        .map(|e| e.path.clone())
        .collect();
    Ok(Ok(Planned {
        plan: Plan {
            id,
            from: from.clone(),
            branch: branch.to_owned(),
            onto,
            work_snapshot,
            index_snapshot,
            paths,
        },
        held,
        intent_to_add,
        working_copy: snapshots.working_copy_tree,
    }))
}

/// The plan commit `id`, as [`plan`] recorded it.
pub(super) fn read_plan(checkout: &Path, id: &CommitId) -> Result<Plan, VcsError> {
    let raw = run(checkout, &["cat-file", "commit", id.as_str()], &[], None)?;
    let (headers, message) = raw
        .split_once("\n\n")
        .ok_or_else(|| unreadable(id, "no message"))?;
    let parents: Vec<&str> = headers
        .lines()
        .filter_map(|line| line.strip_prefix("parent "))
        .collect();
    let [work_snapshot, index_snapshot, _onto] = parents[..] else {
        return Err(unreadable(id, "not three parents"));
    };
    let mut lines = message.lines();
    if lines.next() != Some(PLAN_SUBJECT) || lines.next() != Some("") {
        return Err(unreadable(id, "not a carry plan"));
    }
    let mut field = |name: &str| {
        lines
            .next()
            .and_then(|line| line.strip_prefix(name))
            .and_then(|rest| rest.strip_prefix(' '))
            .map(str::to_owned)
            .ok_or_else(|| unreadable(id, &format!("no `{name}` line")))
    };
    let from = parse_commit(&field("from")?, id)?;
    let branch = field("branch")?;
    let onto = parse_commit(&field("onto")?, id)?;
    let mut paths = Vec::new();
    for line in lines {
        paths.push(parse_path_line(line).ok_or_else(|| unreadable(id, line))?);
    }
    let before_work = tree_listing(checkout, &format!("{work_snapshot}^{{tree}}"))?;
    let before_index = tree_listing(checkout, &format!("{index_snapshot}^{{tree}}"))?;
    let merged_work = tree_listing(checkout, &format!("{}:work", id.as_str()))?;
    for planned in &mut paths {
        planned.before_file = before_work.get(&planned.path).cloned();
        planned.before_index = before_index.get(&planned.path).cloned();
        planned.file_target = merged_work.get(&planned.path).cloned();
    }
    Ok(Plan {
        id: id.clone(),
        from,
        branch,
        onto,
        work_snapshot: parse_commit(work_snapshot, id)?,
        index_snapshot: parse_commit(index_snapshot, id)?,
        paths,
    })
}

/// Each planned path of `plan` as the checkout stands now, and what the write
/// rule makes of it. `intent_to_add` is the next-commit record's
/// intent-to-add entries when the plan was made.
pub(super) fn classify(
    checkout: &Path,
    plan: &Plan,
    intent_to_add: &BTreeSet<String>,
) -> Result<Vec<Classified>, VcsError> {
    let index = IndexListing::read(checkout, &["ls-files", "-s", "-v", "-z"], &[])?;
    let scratch = Scratch::take(checkout)?;
    let private = Private::new(checkout, &scratch)?;
    let on_disk = private.files_as_recorded(plan)?;
    let filemode = config_bool(checkout, "core.filemode")?.unwrap_or(true);
    let empty_blob = empty_blob(checkout)?;
    let same = |a: &Option<Entry>, b: &Option<Entry>| match (a, b) {
        (Some(a), Some(b)) => same_entry(a, b, filemode),
        (None, None) => true,
        _ => false,
    };
    let mut classified = Vec::new();
    for planned in &plan.paths {
        let standing = on_disk.get(&planned.path).cloned().flatten();
        let file = planned.has_file.then(|| {
            if same(&standing, &planned.before_file) {
                Standing::AtInput
            } else if same(&standing, &planned.file_target) {
                Standing::AtTarget
            } else {
                Standing::Changed
            }
        });
        let recorded = index.of(&planned.path);
        let entries: Vec<Staged> = recorded
            .iter()
            .map(|e| Staged {
                stage: e.stage,
                entry: e.entry.clone(),
            })
            .collect();
        let only_stage_zero = match entries.as_slice() {
            [Staged { stage: 0, entry }] => Some(entry),
            _ => None,
        };
        let at_input = match (&planned.before_index, only_stage_zero) {
            (Some(before), Some(entry)) => before == entry,
            (None, None) => entries.is_empty(),
            (None, Some(entry)) => intent_to_add.contains(&planned.path) && entry.oid == empty_blob,
            (Some(_), None) => false,
        } || matches!(
            (&planned.index_target, only_stage_zero, &planned.file_target),
            (IndexTarget::Conflicted(_), Some(entry), Some(marker)) if entry == marker
        );
        let skip_worktree = recorded.iter().any(|e| e.skip_worktree);
        let at_target = entries == planned.index_target.entries()
            && skip_worktree == planned.expected_skip_worktree();
        let index_standing = if at_input {
            Standing::AtInput
        } else if at_target {
            Standing::AtTarget
        } else {
            Standing::Changed
        };
        let rule = if file != Some(Standing::Changed) && index_standing != Standing::Changed {
            Rule::Write
        } else if matches!(planned.index_target, IndexTarget::Conflicted(_))
            && file.is_some_and(|f| f != Standing::AtInput)
            && only_stage_zero.is_some_and(|entry| {
                standing.as_ref() == Some(entry) && planned.file_target.as_ref() != Some(entry)
            })
        {
            Rule::Resolved
        } else if file == Some(Standing::Changed) {
            Rule::ChangedAfterStop {
                before: planned.before_file.clone(),
                carried: planned.file_target.clone(),
                standing,
            }
        } else {
            Rule::ChangedAfterStop {
                before: planned.before_index.clone(),
                carried: planned.file_target.clone(),
                standing: only_stage_zero.cloned().or_else(|| {
                    entries
                        .iter()
                        .find(|s| s.stage == 3)
                        .map(|s| s.entry.clone())
                }),
            }
        };
        classified.push(Classified {
            path: planned.path.clone(),
            file,
            index: index_standing,
            rule,
        });
    }
    Ok(classified)
}

fn same_entry(a: &Entry, b: &Entry, filemode: bool) -> bool {
    let regular = |mode: &str| mode == "100644" || mode == "100755";
    a.oid == b.oid && (a.mode == b.mode || (!filemode && regular(&a.mode) && regular(&b.mode)))
}

// ---------------------------------------------------------------------------
// Running git
// ---------------------------------------------------------------------------

fn run_bytes(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    input: Option<&[u8]>,
) -> Result<Vec<u8>, VcsError> {
    let (code, stdout, stderr) = run_status(dir, args, env, input)?;
    if code != Some(0) {
        return Err(failed(args, dir, stderr));
    }
    Ok(stdout)
}

fn run_status(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    input: Option<&[u8]>,
) -> Result<(Option<i32>, Vec<u8>, String), VcsError> {
    let mut command = git_command();
    command
        .args(args.iter().copied())
        .current_dir(dir)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    let spawn_failed = |e| VcsError::Io {
        ctx: format!("failed to spawn git {args:?}"),
        source: e,
    };
    let mut child = command.spawn().map_err(spawn_failed)?;
    let stdin = child.stdin.take();
    let (written, output) = std::thread::scope(|s| {
        let writer = s.spawn(move || match (stdin, input) {
            (Some(mut stdin), Some(input)) => std::io::Write::write_all(&mut stdin, input),
            _ => Ok(()),
        });
        let output = child.wait_with_output();
        (writer.join().expect("stdin writer panicked"), output)
    });
    let output = output.map_err(spawn_failed)?;
    if let Err(e) = written {
        if e.kind() != std::io::ErrorKind::BrokenPipe {
            return Err(spawn_failed(e));
        }
    }
    Ok((
        output.status.code(),
        output.stdout,
        String::from_utf8_lossy(&output.stderr).into_owned(),
    ))
}

fn run(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    input: Option<&[u8]>,
) -> Result<String, VcsError> {
    let bytes = run_bytes(dir, args, env, input)?;
    String::from_utf8(bytes).map_err(|_| failed(args, dir, "git output is not UTF-8".to_owned()))
}

fn failed(args: &[&str], dir: &Path, stderr: String) -> VcsError {
    VcsError::CommandFailed {
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        repo: dir.to_path_buf(),
        stderr,
    }
}

fn unreadable(id: &CommitId, what: &str) -> VcsError {
    VcsError::Io {
        ctx: format!("reading the carry plan {}", id.as_str()),
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_owned()),
    }
}

fn parse_commit(text: &str, plan: &CommitId) -> Result<CommitId, VcsError> {
    CommitId::parse(text).map_err(|_| unreadable(plan, text))
}

fn nul_fields(bytes: &[u8]) -> Result<Vec<String>, VcsError> {
    bytes
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .map(|f| {
            String::from_utf8(f.to_vec()).map_err(|_| VcsError::Io {
                ctx: "reading a path git listed".to_owned(),
                source: std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("not UTF-8: {}", String::from_utf8_lossy(f)),
                ),
            })
        })
        .collect()
}

fn nul_list(paths: impl IntoIterator<Item = impl AsRef<str>>) -> Vec<u8> {
    let mut out = Vec::new();
    for path in paths {
        out.extend_from_slice(path.as_ref().as_bytes());
        out.push(0);
    }
    out
}

fn git_path(checkout: &Path, name: &str) -> Result<PathBuf, VcsError> {
    let printed = run(
        checkout,
        &["rev-parse", "--path-format=absolute", "--git-path", name],
        &[],
        None,
    )?;
    Ok(printed_path(printed.trim()))
}

fn config_bool(checkout: &Path, key: &str) -> Result<Option<bool>, VcsError> {
    let args = ["config", "--type=bool", "--get", key];
    let (code, stdout, stderr) = run_status(checkout, &args, &[], None)?;
    match code {
        Some(0) => Ok(Some(String::from_utf8_lossy(&stdout).trim() == "true")),
        Some(1) => Ok(None),
        _ => Err(failed(&args, checkout, stderr)),
    }
}

fn empty_blob(checkout: &Path) -> Result<String, VcsError> {
    Ok(run(
        checkout,
        &["hash-object", "-t", "blob", "--stdin"],
        &[],
        Some(&[]),
    )?
    .trim()
    .to_owned())
}

fn identity(checkout: &Path) -> Result<&'static [(&'static str, &'static str)], VcsError> {
    Ok(if GitVcs::has_identity(checkout)? {
        &[]
    } else {
        &FALLBACK_IDENTITY
    })
}

fn commit_tree(
    checkout: &Path,
    tree: &str,
    parents: &[&CommitId],
    message: &str,
    identity: &[(&str, &str)],
) -> Result<CommitId, VcsError> {
    let mut args = vec!["commit-tree", tree];
    for parent in parents {
        args.extend(["-p", parent.as_str()]);
    }
    args.extend(["-m", message]);
    let made = run(checkout, &args, identity, None)?;
    commit_id(made.trim(), &["commit-tree"], checkout)
}

// ---------------------------------------------------------------------------
// Reads of the checkout
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct IndexEntry {
    path: String,
    stage: u8,
    entry: Entry,
    skip_worktree: bool,
    assume_unchanged: bool,
}

struct IndexListing {
    entries: Vec<IndexEntry>,
}

impl IndexListing {
    /// `ls-files -s -v -z`, each record `<tag> <mode> <oid> <stage>\t<path>`.
    fn read(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<Self, VcsError> {
        let bytes = run_bytes(dir, args, env, None)?;
        let mut entries = Vec::new();
        for record in nul_fields(&bytes)? {
            let (meta, path) = record
                .split_once('\t')
                .ok_or_else(|| failed(args, dir, format!("unexpected record {record:?}")))?;
            let words: Vec<&str> = meta.split(' ').collect();
            let [tag, mode, oid, stage] = words[..] else {
                return Err(failed(args, dir, format!("unexpected record {record:?}")));
            };
            entries.push(IndexEntry {
                path: path.to_owned(),
                stage: stage
                    .parse()
                    .map_err(|_| failed(args, dir, format!("unexpected stage {stage:?}")))?,
                entry: Entry {
                    mode: mode.to_owned(),
                    oid: oid.to_owned(),
                },
                skip_worktree: tag.eq_ignore_ascii_case("s"),
                assume_unchanged: tag.chars().any(|c| c.is_ascii_lowercase()),
            });
        }
        Ok(Self { entries })
    }

    fn unresolved(&self) -> Vec<String> {
        let mut paths: Vec<String> = self
            .entries
            .iter()
            .filter(|e| e.stage != 0)
            .map(|e| e.path.clone())
            .collect();
        paths.dedup();
        paths
    }

    fn of(&self, path: &str) -> Vec<&IndexEntry> {
        self.entries.iter().filter(|e| e.path == path).collect()
    }

    fn tracks(&self, path: &str) -> bool {
        self.entries.iter().any(|e| e.path == path)
    }
}

fn branch_tip(checkout: &Path, branch: &str) -> Result<Option<CommitId>, VcsError> {
    let spelled = format!("refs/heads/{branch}^{{commit}}");
    let args = ["rev-parse", "--verify", "-q", spelled.as_str()];
    let (code, stdout, stderr) = run_status(checkout, &args, &[], None)?;
    match code {
        Some(0) => Ok(Some(commit_id(
            String::from_utf8_lossy(&stdout).trim(),
            &args,
            checkout,
        )?)),
        Some(1) => Ok(None),
        _ => Err(failed(&args, checkout, stderr)),
    }
}

/// Another checkout of the store holding `branch` as git reads it before it
/// lets a branch be checked out or moved: its HEAD names the branch, or it
/// is rebasing or bisecting it, which `worktree list` shows as detached.
fn branch_in_use_elsewhere(checkout: &Path, branch: &str) -> Result<Option<PathBuf>, VcsError> {
    let own_top = rev_parse_path(checkout, "--show-toplevel")?;
    let own_dir = rev_parse_path(checkout, "--absolute-git-dir")?;
    let common = rev_parse_path(checkout, "--git-common-dir")?;
    let full = format!("refs/heads/{branch}");
    let listing = run(
        checkout,
        &["worktree", "list", "--porcelain", "-z"],
        &[],
        None,
    )?;
    for block in listing.split("\0\0") {
        let mut path = None;
        let mut on = None;
        for line in block.split('\0') {
            if let Some(p) = line.strip_prefix("worktree ") {
                path = Some(printed_path(p));
            } else if let Some(b) = line.strip_prefix("branch ") {
                on = Some(b);
            }
        }
        if let (Some(path), Some(on)) = (path, on) {
            if on == full && !same_dir(&path, &own_top) {
                return Ok(Some(path));
            }
        }
    }
    let mut git_dirs = vec![common.clone()];
    if let Ok(entries) = std::fs::read_dir(common.join("worktrees")) {
        git_dirs.extend(entries.flatten().map(|e| e.path()));
    }
    for dir in git_dirs.into_iter().filter(|dir| !same_dir(dir, &own_dir)) {
        let read = |name: &str| std::fs::read_to_string(dir.join(name)).ok();
        let rebasing = ["rebase-merge/head-name", "rebase-apply/head-name"]
            .into_iter()
            .filter_map(read)
            .any(|name| name.trim() == full);
        let bisecting =
            read("BISECT_START").is_some_and(|name| name.trim() == branch || name.trim() == full);
        if rebasing || bisecting {
            return Ok(Some(checkout_of_git_dir(&dir, &common).unwrap_or(dir)));
        }
    }
    Ok(None)
}

fn rev_parse_path(checkout: &Path, which: &str) -> Result<PathBuf, VcsError> {
    let printed = run(
        checkout,
        &["rev-parse", "--path-format=absolute", which],
        &[],
        None,
    )?;
    Ok(printed_path(printed.trim()))
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (resolve(a), resolve(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

fn checkout_of_git_dir(dir: &Path, common: &Path) -> Option<PathBuf> {
    if same_dir(dir, common) {
        return common.parent().map(Path::to_path_buf);
    }
    let pointer = std::fs::read_to_string(dir.join("gitdir")).ok()?;
    printed_path(pointer.trim()).parent().map(Path::to_path_buf)
}

fn tree_listing(checkout: &Path, tree: &str) -> Result<BTreeMap<String, Entry>, VcsError> {
    let args = ["ls-tree", "-r", "-z", "--full-tree", tree];
    let bytes = run_bytes(checkout, &args, &[], None)?;
    let mut listing = BTreeMap::new();
    for record in nul_fields(&bytes)? {
        let (meta, path) = record
            .split_once('\t')
            .ok_or_else(|| failed(&args, checkout, format!("unexpected record {record:?}")))?;
        let words: Vec<&str> = meta.split(' ').collect();
        let [mode, _kind, oid] = words[..] else {
            return Err(failed(
                &args,
                checkout,
                format!("unexpected record {record:?}"),
            ));
        };
        listing.insert(
            path.to_owned(),
            Entry {
                mode: mode.to_owned(),
                oid: oid.to_owned(),
            },
        );
    }
    Ok(listing)
}

// ---------------------------------------------------------------------------
// Private indexes
// ---------------------------------------------------------------------------

struct Snapshots {
    index_tree: String,
    work_tree: String,
    working_copy_tree: String,
}

/// Byte copies of the checkout's index in the call's scratch, and the
/// environment every command on one runs in: C's attributes and filters
/// apply, its hooks do not run, and no shared index is written.
struct Private<'a> {
    checkout: &'a Path,
    scratch: &'a Scratch,
    hooks: String,
}

impl<'a> Private<'a> {
    fn new(checkout: &'a Path, scratch: &'a Scratch) -> Result<Self, VcsError> {
        let hooks = scratch.path("hooks");
        std::fs::create_dir_all(&hooks).map_err(|e| VcsError::Io {
            ctx: format!("creating {hooks}"),
            source: e,
        })?;
        Ok(Self {
            checkout,
            scratch,
            hooks,
        })
    }

    fn copy_of_index(&self, name: &str) -> Result<String, VcsError> {
        let index = git_path(self.checkout, "index")?;
        let copy = self.scratch.path(name);
        match std::fs::copy(&index, &copy) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(VcsError::Io {
                    ctx: format!("copying {}", index.display()),
                    source: e,
                })
            }
        }
        Ok(copy)
    }

    fn fresh(&self, name: &str) -> String {
        let path = self.scratch.path(name);
        let _ = std::fs::remove_file(&path);
        path
    }

    fn run(&self, index: &str, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, VcsError> {
        let hooks = format!("core.hooksPath={}", self.hooks);
        let mut full = vec![
            "-c",
            "core.splitIndex=false",
            "-c",
            "submodule.recurse=false",
            "-c",
            hooks.as_str(),
        ];
        full.extend_from_slice(args);
        run_bytes(self.checkout, &full, &[("GIT_INDEX_FILE", index)], input)
    }

    fn write_tree(&self, index: &str) -> Result<String, VcsError> {
        Ok(
            String::from_utf8_lossy(&self.run(index, &["write-tree"], None)?)
                .trim()
                .to_owned(),
        )
    }

    fn snapshots(&self) -> Result<Snapshots, VcsError> {
        let index_copy = self.copy_of_index("carry-index")?;
        let index_tree = self.write_tree(&index_copy)?;

        let work_copy = self.copy_of_index("carry-work")?;
        let recorded = IndexListing::read(
            self.checkout,
            &["ls-files", "-s", "-v", "-z"],
            &[("GIT_INDEX_FILE", work_copy.as_str())],
        )?;
        self.run(&work_copy, &["add", "-u"], None)?;
        let gitlinks: Vec<u8> = recorded
            .entries
            .iter()
            .filter(|e| e.entry.is_gitlink())
            .flat_map(|e| {
                let mut line = format!("{} {}\t{}", e.entry.mode, e.entry.oid, e.path).into_bytes();
                line.push(0);
                line
            })
            .collect();
        if !gitlinks.is_empty() {
            self.run(
                &work_copy,
                &["update-index", "-z", "--index-info"],
                Some(&gitlinks),
            )?;
        }
        let work_tree = self.write_tree(&work_copy)?;

        let whole_copy = self.copy_of_index("carry-whole")?;
        self.run(&whole_copy, &["add", "-A"], None)?;
        let working_copy_tree = self.write_tree(&whole_copy)?;

        Ok(Snapshots {
            index_tree,
            work_tree,
            working_copy_tree,
        })
    }

    /// Each planned path's file as `git add` would record it now, `None`
    /// where no file of that exact name stands.
    fn files_as_recorded(&self, plan: &Plan) -> Result<BTreeMap<String, Option<Entry>>, VcsError> {
        let index = self.fresh("carry-classify");
        let tree = format!("{}^{{tree}}", plan.work_snapshot.as_str());
        self.run(&index, &["read-tree", tree.as_str()], None)?;
        let mut on_disk = BTreeMap::new();
        let mut to_add = Vec::new();
        for planned in plan.paths.iter().filter(|p| p.has_file) {
            if exists_exact(self.checkout, &planned.path) || planned.before_file.is_some() {
                to_add.push(planned.path.as_str());
            }
            on_disk.insert(planned.path.clone(), None);
        }
        if !to_add.is_empty() {
            self.run(
                &index,
                &[
                    "--literal-pathspecs",
                    "add",
                    "-A",
                    "-f",
                    "--sparse",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ],
                Some(&nul_list(&to_add)),
            )?;
            let listing = IndexListing::read(
                self.checkout,
                &["ls-files", "-s", "-v", "-z"],
                &[("GIT_INDEX_FILE", index.as_str())],
            )?;
            for path in to_add {
                if !exists_exact(self.checkout, path) {
                    continue;
                }
                let recorded = listing
                    .of(path)
                    .into_iter()
                    .find(|e| e.stage == 0)
                    .map(|e| e.entry.clone());
                on_disk.insert(path.to_owned(), recorded);
            }
        }
        Ok(on_disk)
    }
}

/// Whether the directory listing of `path`'s parent holds `path`'s own name,
/// compared exactly whatever the filesystem folds.
fn exists_exact(checkout: &Path, path: &str) -> bool {
    let full = on_disk(checkout, path);
    let (Some(parent), Some(name)) = (full.parent(), full.file_name()) else {
        return false;
    };
    std::fs::read_dir(parent).is_ok_and(|entries| entries.flatten().any(|e| e.file_name() == name))
}

fn on_disk(checkout: &Path, path: &str) -> PathBuf {
    path.split('/')
        .fold(checkout.to_path_buf(), |at, part| at.join(part))
}

// ---------------------------------------------------------------------------
// The merges
// ---------------------------------------------------------------------------

struct Merged {
    tree: String,
    stages: BTreeMap<String, Vec<Staged>>,
    conflict_types: BTreeMap<String, Vec<String>>,
}

/// `edits` merged onto `onto`, `from` the base: the branch is the first side,
/// so a derived path keeps its version, and the attributes are the branch's.
/// Run at the checkout's top level, as `checkout -m` runs its merge.
fn merge(
    checkout: &Path,
    from: &CommitId,
    onto: &CommitId,
    edits: &CommitId,
) -> Result<Merged, VcsError> {
    let attributes = format!("--attr-source={}", onto.as_str());
    let derived = format!("{DERIVED_CONTENT_DRIVER_CONFIG_KEY}=true");
    let base = format!("--merge-base={}", from.as_str());
    let args = [
        attributes.as_str(),
        "-c",
        derived.as_str(),
        "merge-tree",
        "--write-tree",
        "-z",
        base.as_str(),
        onto.as_str(),
        edits.as_str(),
    ];
    let (code, stdout, stderr) = run_status(checkout, &args, &[], None)?;
    if !matches!(code, Some(0 | 1)) {
        return Err(failed(&args, checkout, stderr));
    }
    let fields: Vec<&[u8]> = stdout.split(|b| *b == 0).collect();
    let text = |f: &[u8]| {
        String::from_utf8(f.to_vec()).map_err(|_| {
            failed(
                &args,
                checkout,
                "merge-tree printed a path that is not UTF-8".to_owned(),
            )
        })
    };
    let mut fields = fields.into_iter();
    let tree = text(fields.next().unwrap_or_default())?;
    if tree.is_empty() {
        return Err(failed(
            &args,
            checkout,
            "merge-tree printed no tree".to_owned(),
        ));
    }
    let mut stages: BTreeMap<String, Vec<Staged>> = BTreeMap::new();
    let mut conflict_types: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if code == Some(1) {
        for field in fields.by_ref() {
            if field.is_empty() {
                break;
            }
            let record = text(field)?;
            let (meta, path) = record
                .split_once('\t')
                .ok_or_else(|| failed(&args, checkout, format!("unexpected record {record:?}")))?;
            let words: Vec<&str> = meta.split(' ').collect();
            let [mode, oid, stage] = words[..] else {
                return Err(failed(
                    &args,
                    checkout,
                    format!("unexpected record {record:?}"),
                ));
            };
            stages.entry(path.to_owned()).or_default().push(Staged {
                stage: stage
                    .parse()
                    .map_err(|_| failed(&args, checkout, format!("unexpected stage {stage:?}")))?,
                entry: Entry {
                    mode: mode.to_owned(),
                    oid: oid.to_owned(),
                },
            });
        }
        while let Some(count) = fields.next() {
            if count.is_empty() {
                break;
            }
            let count: usize = text(count)?
                .parse()
                .map_err(|_| failed(&args, checkout, "unexpected message count".to_owned()))?;
            let mut named = Vec::with_capacity(count);
            for _ in 0..count {
                named.push(text(fields.next().unwrap_or_default())?);
            }
            let kind = text(fields.next().unwrap_or_default())?;
            let _message = fields.next();
            if kind.starts_with("CONFLICT") {
                for path in named {
                    conflict_types.entry(path).or_default().push(kind.clone());
                }
            }
        }
    }
    Ok(Merged {
        tree,
        stages,
        conflict_types,
    })
}

fn conflict_kind(stages: &[Staged], types: &[String]) -> ConflictKind {
    let has = |n: u8| stages.iter().any(|s| s.stage == n);
    let typed = |t: &str| types.iter().any(|k| k == t);
    if typed("CONFLICT (binary)") {
        return ConflictKind::Other("binary".to_owned());
    }
    if typed("CONFLICT (modify/delete)") {
        match (has(1), has(2), has(3)) {
            (true, true, false) => return ConflictKind::DeletedByYou,
            (true, false, true) => return ConflictKind::DeletedByIncoming,
            _ => {}
        }
    }
    if stages.iter().any(|s| s.entry.is_gitlink()) {
        return ConflictKind::Nested;
    }
    if typed("CONFLICT (contents)") {
        match (has(1), has(2), has(3)) {
            (true, true, true) => return ConflictKind::Content,
            (false, true, true) => return ConflictKind::AddedBoth,
            _ => {}
        }
    }
    let word = types.first().map_or("conflict", |t| {
        t.strip_prefix("CONFLICT (")
            .and_then(|t| t.strip_suffix(')'))
            .unwrap_or(t)
    });
    ConflictKind::Other(word.to_owned())
}

// ---------------------------------------------------------------------------
// The plan, per path
// ---------------------------------------------------------------------------

struct Trees {
    from: BTreeMap<String, Entry>,
    onto: BTreeMap<String, Entry>,
    index: BTreeMap<String, Entry>,
    work: BTreeMap<String, Entry>,
    merged_index: BTreeMap<String, Entry>,
    merged_work: BTreeMap<String, Entry>,
}

fn plan_paths(trees: &Trees, work: &Merged, index: &Merged) -> Vec<PlannedPath> {
    let candidates: BTreeSet<&String> = trees
        .work
        .keys()
        .chain(trees.merged_work.keys())
        .chain(trees.index.keys())
        .chain(trees.merged_index.keys())
        .chain(work.stages.keys())
        .chain(index.stages.keys())
        .collect();
    let mut planned = Vec::new();
    for path in candidates {
        let work_conflict = work.stages.get(path);
        let index_conflict = index.stages.get(path);
        let changed = trees.merged_work.get(path) != trees.work.get(path)
            || trees.merged_index.get(path) != trees.index.get(path);
        if !changed && work_conflict.is_none() && index_conflict.is_none() {
            continue;
        }
        let no_types = Vec::new();
        let (index_target, conflict) = match (work_conflict, index_conflict) {
            (Some(stages), _) => (
                IndexTarget::Conflicted(stages.clone()),
                Some(conflict_kind(
                    stages,
                    work.conflict_types.get(path).unwrap_or(&no_types),
                )),
            ),
            (None, Some(stages)) => (
                IndexTarget::Conflicted(stages.clone()),
                Some(ConflictKind::NextCommitOnly),
            ),
            (None, None) => (
                trees
                    .merged_index
                    .get(path)
                    .map_or(IndexTarget::Absent, |e| IndexTarget::Merged(e.clone())),
                None,
            ),
        };
        planned.push(PlannedPath {
            path: path.clone(),
            has_file: true,
            before_file: trees.work.get(path).cloned(),
            before_index: trees.index.get(path).cloned(),
            file_target: trees.merged_work.get(path).cloned(),
            index_target,
            conflict,
            kept_only_in_backup: Vec::new(),
            derived: false,
        });
    }
    planned
}

fn kept_only_in_backup(planned: &PlannedPath, trees: &Trees) -> Vec<Version> {
    let from = trees.from.get(&planned.path);
    let onto = trees.onto.get(&planned.path);
    let staged = planned.before_index.as_ref() != from;
    let mut kept = Vec::new();
    if matches!(planned.conflict, Some(ref k) if *k != ConflictKind::NextCommitOnly)
        && staged
        && planned.before_index != planned.before_file
    {
        kept.push(Version::NextCommit);
    }
    if planned.derived && planned.file_target.as_ref() == onto {
        let edited = |version: &Option<Entry>| version.as_ref() != from && version.as_ref() != onto;
        if edited(&planned.before_file) {
            kept.push(Version::Working);
        }
        if staged && edited(&planned.before_index) && !kept.contains(&Version::NextCommit) {
            kept.push(Version::NextCommit);
        }
    }
    kept.sort();
    kept
}

fn derived_paths(
    checkout: &Path,
    onto: &CommitId,
    paths: &[PlannedPath],
) -> Result<BTreeSet<String>, VcsError> {
    if paths.is_empty() {
        return Ok(BTreeSet::new());
    }
    let attributes = format!("--attr-source={}", onto.as_str());
    let listing = run_bytes(
        checkout,
        &[attributes.as_str(), "check-attr", "-z", "--stdin", "merge"],
        &[],
        Some(&nul_list(paths.iter().map(|p| &p.path))),
    )?;
    let fields = nul_fields(&listing)?;
    Ok(fields
        .chunks(3)
        .filter_map(|record| match record {
            [path, _, value] if value == DERIVED_CONTENT_DRIVER_NAME => Some(path.clone()),
            _ => None,
        })
        .collect())
}

/// The planned paths outside the checkout's sparse rules, which git never
/// writes a file for: from the rules when the checkout is sparse, and
/// nothing otherwise.
fn outside_sparse_rules(
    checkout: &Path,
    paths: &[PlannedPath],
    index: &IndexListing,
) -> Result<BTreeSet<String>, VcsError> {
    if config_bool(checkout, "core.sparseCheckout")? != Some(true) {
        return Ok(BTreeSet::new());
    }
    let new: Vec<&str> = paths
        .iter()
        .map(|p| p.path.as_str())
        .filter(|p| !index.tracks(p))
        .collect();
    if new.is_empty() {
        return Ok(BTreeSet::new());
    }
    let inside: BTreeSet<String> = nul_fields(&run_bytes(
        checkout,
        &["sparse-checkout", "check-rules", "-z"],
        &[],
        Some(&nul_list(&new)),
    )?)?
    .into_iter()
    .collect();
    Ok(new
        .into_iter()
        .filter(|p| !inside.contains(*p))
        .map(str::to_owned)
        .collect())
}

fn has_file(
    checkout: &Path,
    planned: &PlannedPath,
    index: &IndexListing,
    outside_cone: &BTreeSet<String>,
) -> bool {
    if planned.is_gitlink() || outside_cone.contains(&planned.path) {
        return false;
    }
    let skipped = index.of(&planned.path).iter().any(|e| e.skip_worktree);
    !(skipped && !exists_exact(checkout, &planned.path))
}

fn held(
    checkout: &Path,
    paths: &[PlannedPath],
    index: &IndexListing,
) -> Result<Vec<Held>, VcsError> {
    let ignorecase = config_bool(checkout, "core.ignorecase")?.unwrap_or(false);
    let removed: BTreeSet<&str> = paths
        .iter()
        .filter(|p| p.has_file && p.file_target.is_none())
        .map(|p| p.path.as_str())
        .collect();
    let mut held = Vec::new();
    for planned in paths {
        let recorded = index.of(&planned.path);
        let uncompared = recorded.iter().any(|e| {
            e.assume_unchanged || (e.skip_worktree && exists_exact(checkout, &planned.path))
        });
        if uncompared {
            held.push(Held {
                path: planned.path.clone(),
                why: HeldWhy::NotCompared,
            });
            continue;
        }
        if planned.has_file
            && planned.file_target.is_some()
            && in_the_way(checkout, &planned.path, index, &removed, ignorecase)
        {
            held.push(Held {
                path: planned.path.clone(),
                why: HeldWhy::InTheWay,
            });
        }
    }
    Ok(held)
}

/// Whether something the write would replace stands at `path` or where its
/// directories go, read from the disk and the index alone: ignore rules do
/// not matter, since git's write overwrites an ignored file.
fn in_the_way(
    checkout: &Path,
    path: &str,
    index: &IndexListing,
    removed: &BTreeSet<&str>,
    ignorecase: bool,
) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    let mut dir = checkout.to_path_buf();
    let mut spelled = String::new();
    for (depth, part) in parts.iter().enumerate() {
        let last = depth + 1 == parts.len();
        let Ok(listing) = std::fs::read_dir(&dir) else {
            return false;
        };
        let mut descend = None;
        for entry in listing.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let named = if ignorecase {
                name.eq_ignore_ascii_case(part)
            } else {
                name == *part
            };
            if !named {
                continue;
            }
            let at = if spelled.is_empty() {
                name.clone()
            } else {
                format!("{spelled}/{name}")
            };
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            let blocks = match (last, is_dir) {
                (true, true) => !only_removed_under(&entry.path(), &at, index, removed),
                (true, false) => !index.tracks(&at),
                (false, true) => {
                    descend = Some((entry.path(), at));
                    false
                }
                (false, false) => !removed.contains(at.as_str()),
            };
            if blocks {
                return true;
            }
        }
        let Some((next, at)) = descend else {
            return false;
        };
        dir = next;
        spelled = at;
    }
    false
}

fn only_removed_under(
    dir: &Path,
    spelled: &str,
    index: &IndexListing,
    removed: &BTreeSet<&str>,
) -> bool {
    let Ok(listing) = std::fs::read_dir(dir) else {
        return false;
    };
    listing.flatten().all(|entry| {
        let Ok(name) = entry.file_name().into_string() else {
            return false;
        };
        let at = format!("{spelled}/{name}");
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => only_removed_under(&entry.path(), &at, index, removed),
            Ok(_) => index.tracks(&at) && removed.contains(at.as_str()),
            Err(_) => false,
        }
    })
}

// ---------------------------------------------------------------------------
// The plan commit
// ---------------------------------------------------------------------------

struct PlanHeader<'a> {
    from: &'a CommitId,
    branch: &'a str,
    onto: &'a CommitId,
    work_snapshot: &'a CommitId,
    index_snapshot: &'a CommitId,
}

fn record_plan(
    checkout: &Path,
    private: &Private<'_>,
    header: &PlanHeader<'_>,
    index_tree: &str,
    merged_work: &str,
    paths: &[PlannedPath],
    identity: &[(&str, &str)],
) -> Result<CommitId, VcsError> {
    let index = private.fresh("carry-plan-index");
    private.run(&index, &["read-tree", index_tree], None)?;
    let zero = "0".repeat(header.from.as_str().len());
    let mut info = Vec::new();
    for planned in paths {
        let line = match &planned.index_target {
            IndexTarget::Merged(entry) => format!("{} {}\t{}", entry.mode, entry.oid, planned.path),
            IndexTarget::Absent => format!("0 {zero}\t{}", planned.path),
            IndexTarget::Conflicted(_) => continue,
        };
        info.extend_from_slice(line.as_bytes());
        info.push(0);
    }
    if !info.is_empty() {
        private.run(&index, &["update-index", "-z", "--index-info"], Some(&info))?;
    }
    let planned_index = private.write_tree(&index)?;
    let listing = format!("040000 tree {planned_index}\tindex\n040000 tree {merged_work}\twork\n");
    let tree = run(checkout, &["mktree"], &[], Some(listing.as_bytes()))?;
    let mut message = format!(
        "{PLAN_SUBJECT}\n\nfrom {}\nbranch {}\nonto {}\n",
        header.from.as_str(),
        header.branch,
        header.onto.as_str()
    );
    for planned in paths {
        message.push_str(&path_line(planned));
        message.push('\n');
    }
    commit_tree(
        checkout,
        tree.trim(),
        &[header.work_snapshot, header.index_snapshot, header.onto],
        &message,
        identity,
    )
}

fn path_line(planned: &PlannedPath) -> String {
    let index = match &planned.index_target {
        IndexTarget::Absent => "-".to_owned(),
        IndexTarget::Merged(entry) => format!("0:{}:{}", entry.mode, entry.oid),
        IndexTarget::Conflicted(stages) => stages
            .iter()
            .map(|s| format!("{}:{}:{}", s.stage, s.entry.mode, s.entry.oid))
            .collect::<Vec<_>>()
            .join(" "),
    };
    let kind = match &planned.conflict {
        None => "-".to_owned(),
        Some(ConflictKind::Other(word)) => format!("Other:{}", quoted(word)),
        Some(kind) => format!("{kind:?}"),
    };
    let kept = if planned.kept_only_in_backup.is_empty() {
        "-".to_owned()
    } else {
        planned
            .kept_only_in_backup
            .iter()
            .map(|v| format!("{v:?}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    format!(
        "{}\t{index}\t{kind}\t{kept}\t{}\t{}",
        if planned.has_file { "file" } else { "no-file" },
        if planned.derived { "derived" } else { "-" },
        quoted(&planned.path)
    )
}

fn parse_path_line(line: &str) -> Option<PlannedPath> {
    let fields: Vec<&str> = line.split('\t').collect();
    let [file, index, kind, kept, derived, path] = fields[..] else {
        return None;
    };
    let entry = |text: &str| -> Option<Staged> {
        let mut parts = text.split(':');
        let stage = parts.next()?.parse().ok()?;
        let mode = parts.next()?.to_owned();
        let oid = parts.next()?.to_owned();
        parts.next().is_none().then_some(Staged {
            stage,
            entry: Entry { mode, oid },
        })
    };
    let index_target = match index {
        "-" => IndexTarget::Absent,
        _ => {
            let stages: Vec<Staged> = index.split(' ').map(entry).collect::<Option<_>>()?;
            match &stages[..] {
                [Staged { stage: 0, entry }] => IndexTarget::Merged(entry.clone()),
                _ if stages.iter().all(|s| s.stage != 0) => IndexTarget::Conflicted(stages),
                _ => return None,
            }
        }
    };
    let conflict = match kind {
        "-" => None,
        "Content" => Some(ConflictKind::Content),
        "AddedBoth" => Some(ConflictKind::AddedBoth),
        "DeletedByYou" => Some(ConflictKind::DeletedByYou),
        "DeletedByIncoming" => Some(ConflictKind::DeletedByIncoming),
        "NextCommitOnly" => Some(ConflictKind::NextCommitOnly),
        "Nested" => Some(ConflictKind::Nested),
        other => Some(ConflictKind::Other(unquoted(
            other.strip_prefix("Other:")?,
        )?)),
    };
    let kept_only_in_backup = match kept {
        "-" => Vec::new(),
        _ => kept
            .split(',')
            .map(|v| match v {
                "Working" => Some(Version::Working),
                "NextCommit" => Some(Version::NextCommit),
                _ => None,
            })
            .collect::<Option<_>>()?,
    };
    Some(PlannedPath {
        path: unquoted(path)?,
        has_file: match file {
            "file" => true,
            "no-file" => false,
            _ => return None,
        },
        before_file: None,
        before_index: None,
        file_target: None,
        index_target,
        conflict,
        kept_only_in_backup,
        derived: match derived {
            "derived" => true,
            "-" => false,
            _ => return None,
        },
    })
}

/// `text` as git quotes a path under `core.quotePath`: verbatim unless it
/// holds a byte git escapes, else in double quotes with C escapes and every
/// other byte outside printable ASCII in octal.
fn quoted(text: &str) -> String {
    let needs = |b: u8| !(0x20..0x7f).contains(&b) || b == b'"' || b == b'\\';
    if !text.bytes().any(needs) {
        return text.to_owned();
    }
    let mut out = String::from("\"");
    for b in text.bytes() {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\t' => out.push_str("\\t"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            0x07 => out.push_str("\\a"),
            0x08 => out.push_str("\\b"),
            0x0b => out.push_str("\\v"),
            0x0c => out.push_str("\\f"),
            b if needs(b) => out.push_str(&format!("\\{b:03o}")),
            b => out.push(char::from(b)),
        }
    }
    out.push('"');
    out
}

fn unquoted(text: &str) -> Option<String> {
    let Some(inner) = text.strip_prefix('"') else {
        return Some(text.to_owned());
    };
    let inner = inner.strip_suffix('"')?;
    let mut bytes = Vec::new();
    let mut chars = inner.bytes();
    while let Some(b) = chars.next() {
        if b != b'\\' {
            bytes.push(b);
            continue;
        }
        let escaped = chars.next()?;
        bytes.push(match escaped {
            b'"' => b'"',
            b'\\' => b'\\',
            b't' => b'\t',
            b'n' => b'\n',
            b'r' => b'\r',
            b'a' => 0x07,
            b'b' => 0x08,
            b'v' => 0x0b,
            b'f' => 0x0c,
            b'0'..=b'7' => {
                let digits = [escaped, chars.next()?, chars.next()?];
                let text = std::str::from_utf8(&digits).ok()?;
                u8::from_str_radix(text, 8).ok()?
            }
            _ => return None,
        });
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
#[path = "carry_plan_tests.rs"]
mod tests;
