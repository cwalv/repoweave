//! A checkout's whole state kept as one commit, and read back.
//!
//! The commit's tree is the working copy (tracked and untracked files, the
//! ignored paths a caller forces, never other ignored ones; an
//! assume-unchanged or skip-worktree entry as indexed, since git reads its
//! file as unchanged; a repository inside, with or without a commit, not at
//! all, unless it took the place of a tracked path). Its parents, by position: the commit the files
//! stand on (absent before the first commit, which the message says), the next-commit record, and a carry's
//! plan where one is given, or what a restore wrote, which the message names
//! and no verb writes any more. The next-commit record's tree is the index's
//! stage-0 entries; each of its parents is named by its message: one per
//! conflict stage present, and one whose tree holds the intent-to-add
//! entries, which a tree written from the index omits.

use super::nested::is_repository_folder;
use super::records::FALLBACK_IDENTITY;
use super::{scratch::copy_index, GitVcs, Scratch, GITLINK};
use crate::vcs::{Backup, BackupSource, CommitId, ResolvedRevisionId, RestorePointMark, VcsError};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const WHOLE_STATE: &str = "rwv restore-point of the working copy";
const UNBORN: &str = "unborn";
const RESTORE_TARGET: &str = "restore target ";
const NEXT_COMMIT: &str = "rwv next-commit record";
const STAGE: [&str; 3] = ["rwv stage 1", "rwv stage 2", "rwv stage 3"];
const INTENT_TO_ADD: &str = "rwv intent-to-add";

/// A whole state just kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Kept {
    pub(super) commit: CommitId,
}

/// What a restore point holds, read back. A restore point that is a plain commit (a tip
/// kept before a rewrite) holds its tree as both versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Held {
    pub(super) files_at: Option<CommitId>,
    pub(super) working: String,
    pub(super) next_commit: String,
    pub(super) stages: [Option<String>; 3],
    pub(super) intent_to_add: Option<String>,
    pub(super) plan: Option<CommitId>,
}

struct Entry {
    mode: String,
    id: String,
    stage: u8,
    path: Vec<u8>,
}

fn entries(listing: &[u8]) -> Vec<Entry> {
    listing
        .split(|b| *b == 0)
        .filter_map(|line| {
            let tab = line.iter().position(|b| *b == b'\t')?;
            let head = String::from_utf8_lossy(&line[..tab]);
            let mut words = head.split(' ');
            Some(Entry {
                mode: words.next()?.to_owned(),
                id: words.next()?.to_owned(),
                stage: words.next()?.parse().ok()?,
                path: line[tab + 1..].to_vec(),
            })
        })
        .collect()
}

fn index_info(entries: &[&Entry]) -> Vec<u8> {
    let mut out = Vec::new();
    for e in entries {
        out.extend_from_slice(format!("{} {} 0\t", e.mode, e.id).as_bytes());
        out.extend_from_slice(&e.path);
        out.push(0);
    }
    out
}

fn commit_id(store: &Path, s: &str) -> Result<CommitId, VcsError> {
    CommitId::parse(s).map_err(|_| {
        VcsError::command_failed(
            vec!["cat-file".into()],
            store,
            format!("{s} is not a commit id"),
        )
    })
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

fn commit_tree(
    checkout: &Path,
    tree: &str,
    parents: &[String],
    message: &str,
) -> Result<String, VcsError> {
    let mut args = vec!["commit-tree", tree];
    for p in parents {
        args.extend(["-p", p.as_str()]);
    }
    args.extend(["-m", message]);
    let identity: &[(&str, &str)] = if GitVcs::has_identity(checkout)? {
        &[]
    } else {
        &FALLBACK_IDENTITY
    };
    GitVcs::run_bytes_in(&args, checkout, &[], identity).map(text)
}

/// A tree of exactly `entries`, written through a fresh index at `index`.
fn tree_of(
    checkout: &Path,
    index: &str,
    entries: &[&Entry],
    write_tree: &[&str],
) -> Result<String, VcsError> {
    let env = [("GIT_INDEX_FILE", index)];
    GitVcs::run_bytes_in(
        &["update-index", "-z", "--index-info"],
        checkout,
        &index_info(entries),
        &env,
    )?;
    GitVcs::run_bytes_in(write_tree, checkout, &[], &env).map(text)
}

/// A checkout's whole state as trees, before any commit holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Snapshot {
    pub(super) working: String,
    pub(super) next_commit: String,
    pub(super) stages: [Option<String>; 3],
    pub(super) intent_to_add: Option<String>,
}

/// Pathspecs, each ended by NUL, that leave out the repositories in `checkout`
/// that the index doesn't record, one in the place of an `indexed` file too.
fn but_repositories(checkout: &Path, indexed: &[Entry]) -> Result<Vec<u8>, VcsError> {
    let list = [
        "ls-files",
        "--others",
        "--exclude-standard",
        "-z",
        "--full-name",
        ":/",
    ];
    let untracked = GitVcs::run_bytes_in(&list, checkout, &[], &[])?;
    let paths = untracked.split(|b| *b == 0);
    let in_place = indexed.iter().filter(|entry| {
        let at = checkout.join(&*String::from_utf8_lossy(&entry.path));
        entry.mode != GITLINK && is_repository_folder(&at)
    });
    let in_place = in_place.map(|entry| entry.path.as_slice());
    let repositories = paths.filter_map(|path| path.strip_suffix(b"/"));
    let repositories = repositories.chain(in_place);
    let left_out = repositories.map(|path| [b":(top,exclude,literal)", path, b"\0"].concat());
    Ok(left_out.flatten().collect())
}

/// Read `checkout`'s working copy and next-commit record into trees,
/// writing nothing the checkout reads: each from its own byte copy of the
/// index. `forced` names ignored paths to take as well.
pub(super) fn snapshot(checkout: &Path, forced: &[String]) -> Result<Snapshot, VcsError> {
    snapshot_with(checkout, forced, &[] as &[String])
}

/// [`snapshot`] with each of `hidden`, paths git is told not to look at, as its
/// file stands.
pub(super) fn snapshot_with(
    checkout: &Path,
    forced: &[impl AsRef<[u8]>],
    hidden: &[impl AsRef<[u8]>],
) -> Result<Snapshot, VcsError> {
    let scratch = Scratch::take(checkout)?;
    let real = index_of(checkout)?;
    let work = scratch.path("work-index");
    if real.exists() {
        copy_index(&real, Path::new(&work)).map_err(uncopied(checkout))?;
    }
    let (record, listed) = next_commit_of(checkout, &scratch, &real, &WRITE_TREE)?;
    let in_work = [("GIT_INDEX_FILE", work.as_str())];
    super::watch_again(checkout, hidden, &in_work)?;
    let mut but_repositories = but_repositories(checkout, &listed)?;
    let mut all = vec!["add", "-A", "--sparse"];
    if !but_repositories.is_empty() {
        all.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
        but_repositories.splice(0..0, *b":/\0");
    }
    GitVcs::run_bytes_in(all.as_slice(), checkout, &but_repositories, &in_work)?;
    if !forced.is_empty() {
        let add = "--literal-pathspecs add -f --sparse --pathspec-from-file=- --pathspec-file-nul";
        let add: Vec<&str> = add.split(' ').collect();
        let forced: Vec<&[u8]> = forced.iter().map(AsRef::as_ref).collect();
        GitVcs::run_bytes_in(&add, checkout, &forced.join(&0), &in_work)?;
    }
    let working = GitVcs::run_bytes_in(&["write-tree"], checkout, &[], &in_work).map(text)?;
    Ok(Snapshot { working, ..record })
}

fn index_of(checkout: &Path) -> Result<PathBuf, VcsError> {
    let index = ["rev-parse", "--path-format=absolute", "--git-path", "index"];
    GitVcs::run_trimmed(index, checkout).map(PathBuf::from)
}

fn uncopied(checkout: &Path) -> impl Fn(std::io::Error) -> VcsError + '_ {
    move |e| {
        VcsError::io(
            format!("failed to copy the index of {}", checkout.display()),
            e,
        )
    }
}

const WRITE_TREE: [&str; 1] = ["write-tree"];

/// What the record of a checkout at `git_dir`, whose folder is gone, has marked
/// for the next commit: the files as they stand there too. A text that a partial
/// clone lacks isn't only there, and the tree names it without a fetch.
pub(super) fn snapshot_of_record(git_dir: &Path) -> Result<Snapshot, VcsError> {
    let scratch = Scratch::take(git_dir)?;
    let write_tree = ["write-tree", "--missing-ok"];
    let index = git_dir.join("index");
    let (record, _) = next_commit_of(git_dir, &scratch, &index, &write_tree)?;
    Ok(record)
}

/// The next-commit record of the index `real` alone, and what the index lists.
fn next_commit_of(
    checkout: &Path,
    scratch: &Scratch,
    real: &Path,
    write_tree: &[&str],
) -> Result<(Snapshot, Vec<Entry>), VcsError> {
    let record = scratch.path("record-index");
    if real.exists() {
        copy_index(real, Path::new(&record)).map_err(uncopied(checkout))?;
    }

    let in_record = [("GIT_INDEX_FILE", record.as_str())];
    let listed = entries(&GitVcs::run_bytes_in(
        &["ls-files", "-s", "-z", "--full-name"],
        checkout,
        &[],
        &in_record,
    )?);
    let unmerged: BTreeSet<&[u8]> = listed
        .iter()
        .filter(|e| e.stage > 0)
        .map(|e| e.path.as_slice())
        .collect();
    if !unmerged.is_empty() {
        // The one form of it that runs where no files stand.
        let no_entry = format!("0 {}\t", "0".repeat(listed[0].id.len()));
        let mut removed = Vec::new();
        for p in &unmerged {
            removed.extend_from_slice(no_entry.as_bytes());
            removed.extend_from_slice(p);
            removed.push(0);
        }
        GitVcs::run_bytes_in(
            &["update-index", "-z", "--index-info"],
            checkout,
            &removed,
            &in_record,
        )?;
    }
    let next_commit = GitVcs::run_bytes_in(write_tree, checkout, &[], &in_record).map(text)?;
    let mut stages = [None, None, None];
    for (n, stage) in stages.iter_mut().enumerate() {
        let of_stage: Vec<&Entry> = listed
            .iter()
            .filter(|e| e.stage as usize == n + 1)
            .collect();
        if !of_stage.is_empty() {
            *stage = Some(tree_of(
                checkout,
                &scratch.path(&format!("stage{}", n + 1)),
                &of_stage,
                write_tree,
            )?);
        }
    }
    let in_tree: BTreeSet<Vec<u8>> = GitVcs::run_bytes_in(
        &["ls-tree", "-r", "-z", "--name-only", &next_commit],
        checkout,
        &[],
        &[],
    )?
    .split(|b| *b == 0)
    .filter(|p| !p.is_empty())
    .map(<[u8]>::to_vec)
    .collect();
    let intent_to_add: Vec<&Entry> = listed
        .iter()
        .filter(|e| e.stage == 0 && !in_tree.contains(&e.path))
        .collect();
    let intent_to_add = if intent_to_add.is_empty() {
        None
    } else {
        Some(tree_of(
            checkout,
            &scratch.path("intent-to-add"),
            &intent_to_add,
            write_tree,
        )?)
    };
    let record = Snapshot {
        working: next_commit.clone(),
        next_commit,
        stages,
        intent_to_add,
    };
    Ok((record, listed))
}

/// The files of `files_at` with what stands at `paths` in place of theirs, and
/// nothing taken for the next commit.
pub(super) fn snapshot_of(
    checkout: &Path,
    files_at: Option<&CommitId>,
    paths: &[String],
) -> Result<Snapshot, VcsError> {
    let scratch = Scratch::take(checkout)?;
    let index = scratch.path("generated-index");
    let env = [("GIT_INDEX_FILE", index.as_str())];
    let run = |args: &[&str]| GitVcs::run_bytes_in(args, checkout, &[], &env).map(text);
    match files_at {
        Some(commit) => run(&["read-tree", commit.as_str()])?,
        None => run(&["read-tree", "--empty"])?,
    };
    let base = run(&["write-tree"])?;
    let mut add = vec!["--literal-pathspecs", "add", "-f", "--"];
    add.extend(paths.iter().map(String::as_str));
    run(&add)?;
    Ok(Snapshot {
        working: run(&["write-tree"])?,
        next_commit: base,
        stages: [None, None, None],
        intent_to_add: None,
    })
}

/// What a whole state keeps beside the checkout's own state, as its third
/// parent: a carry's plan.
#[derive(Debug, Clone, Copy)]
pub(super) enum Beside<'a> {
    Nothing,
    /// Commits that nothing else leads to, which whoever reads it back passes by.
    Commits(&'a [CommitId]),
    Plan(&'a CommitId),
}

/// `snapshot` as a commit no ref names: `files_at` is the commit the files
/// stand on (`None` before the first commit).
pub(super) fn commit(
    checkout: &Path,
    files_at: Option<&CommitId>,
    snapshot: &Snapshot,
    beside: Beside<'_>,
) -> Result<Kept, VcsError> {
    let mut record_parents = Vec::new();
    for (tree, label) in snapshot.stages.iter().zip(STAGE) {
        if let Some(tree) = tree {
            record_parents.push(commit_tree(checkout, tree, &[], label)?);
        }
    }
    if let Some(tree) = &snapshot.intent_to_add {
        record_parents.push(commit_tree(checkout, tree, &[], INTENT_TO_ADD)?);
    }
    if let Beside::Commits(commits) = beside {
        record_parents.extend(commits.iter().map(ToString::to_string));
    }
    let record = commit_tree(
        checkout,
        &snapshot.next_commit,
        &record_parents,
        NEXT_COMMIT,
    )?;
    let mut parents: Vec<String> = files_at.iter().map(|c| c.as_str().to_owned()).collect();
    parents.push(record);
    let mut trailers = Vec::new();
    if files_at.is_none() {
        trailers.push(UNBORN.to_owned());
    }
    match beside {
        Beside::Nothing | Beside::Commits(_) => {}
        Beside::Plan(plan) => parents.push(plan.as_str().to_owned()),
    }
    let message = if trailers.is_empty() {
        WHOLE_STATE.to_owned()
    } else {
        format!("{WHOLE_STATE}\n\n{}", trailers.join("\n"))
    };
    let commit = commit_tree(checkout, &snapshot.working, &parents, &message)?;
    Ok(Kept {
        commit: commit_id(checkout, &commit)?,
    })
}

impl Snapshot {
    /// Nothing differs from `files_at`: no edit, no next-commit change, no
    /// conflict, no intent-to-add entry. Writes no object.
    pub(super) fn is_clean(
        &self,
        checkout: &Path,
        files_at: Option<&CommitId>,
    ) -> Result<bool, VcsError> {
        let base_tree = match files_at {
            Some(c) => {
                GitVcs::run_trimmed(["rev-parse", &format!("{}^{{tree}}", c.as_str())], checkout)?
            }
            None => GitVcs::run_bytes_in(
                &["hash-object", "-t", "tree", "--stdin"],
                checkout,
                &[],
                &[],
            )
            .map(text)?,
        };
        Ok(self.stages.iter().all(Option::is_none)
            && self.intent_to_add.is_none()
            && self.next_commit == base_tree
            && self.working == base_tree)
    }
}

/// Keep `snapshot` as a restore point of `source` marked `mark`, its files standing
/// on `files_at`, `beside` what it keeps beside them.
/// The restore point of `source` marked `mark` that already holds exactly
/// `snapshot` over `files_at`, beside no plan: what a run cut short before
/// its marker kept, which the run again reuses.
pub(super) fn already_kept(
    checkout: &Path,
    source: &BackupSource,
    mark: RestorePointMark,
    files_at: &CommitId,
    snapshot: &Snapshot,
) -> Result<Option<(Backup, CommitId)>, VcsError> {
    let component = match source {
        BackupSource::Branch(b) => b.as_str().to_owned(),
        BackupSource::DetachedHead => "HEAD".to_owned(),
    };
    let prefix = format!("{}/{component}/", super::RwvRef::Backup.namespace());
    let listed = GitVcs::run_trimmed(
        [
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            prefix.as_str(),
        ],
        checkout,
    )?;
    for line in listed.lines() {
        let Some((refname, tip)) = line.split_once(' ') else {
            continue;
        };
        let name = &refname[super::RwvRef::Backup.namespace().len() + 1..];
        if super::backup::mark_of_name(&crate::vcs::BackupName::new(name)) != Some(mark) {
            continue;
        }
        let tip = commit_id(checkout, tip)?;
        let held = read(checkout, &tip)?;
        let same = held.files_at.as_ref() == Some(files_at)
            && held.plan.is_none()
            && held.working == snapshot.working
            && held.next_commit == snapshot.next_commit
            && held.stages == snapshot.stages
            && held.intent_to_add == snapshot.intent_to_add;
        if same {
            return Ok(Some((GitVcs::backup_named(name, tip.clone()), tip)));
        }
    }
    Ok(None)
}

pub(super) fn keep_whole_state(
    checkout: &Path,
    source: &BackupSource,
    mark: Option<RestorePointMark>,
    files_at: Option<&CommitId>,
    snapshot: &Snapshot,
    beside: Beside<'_>,
) -> Result<(Backup, Kept), VcsError> {
    let kept = commit(checkout, files_at, snapshot, beside)?;
    let tip = ResolvedRevisionId::from(kept.commit.clone());
    let backup = GitVcs::write_backup_ref(checkout, source, &tip, mark)?;
    Ok((backup, kept))
}

/// Snapshot `checkout` now and keep it: the caller holds the checkout.
pub(super) fn keep_whole_state_now(
    checkout: &Path,
    source: &BackupSource,
    mark: Option<RestorePointMark>,
    files_at: Option<&CommitId>,
    forced: &[String],
) -> Result<(Backup, Kept), VcsError> {
    let now = snapshot(checkout, forced)?;
    keep_whole_state(checkout, source, mark, files_at, &now, Beside::Nothing)
}

struct RawCommit {
    tree: String,
    parents: Vec<String>,
    message: String,
}

fn raw(store: &Path, id: &str) -> Result<RawCommit, VcsError> {
    let body = GitVcs::run(["cat-file", "commit", id], store)?;
    let (header, message) = body.split_once("\n\n").unwrap_or((&body, ""));
    let mut tree = String::new();
    let mut parents = Vec::new();
    for line in header.lines() {
        if let Some(t) = line.strip_prefix("tree ") {
            tree = t.to_owned();
        } else if let Some(p) = line.strip_prefix("parent ") {
            parents.push(p.to_owned());
        }
    }
    Ok(RawCommit {
        tree,
        parents,
        message: message.trim_end().to_owned(),
    })
}

/// What the restore point at `commit` holds.
pub(super) fn read(store: &Path, commit: &CommitId) -> Result<Held, VcsError> {
    let k = raw(store, commit.as_str())?;
    let mut lines = k.message.lines();
    if lines.next() != Some(WHOLE_STATE) {
        return Ok(Held {
            files_at: k.parents.first().map(|p| commit_id(store, p)).transpose()?,
            working: k.tree.clone(),
            next_commit: k.tree,
            stages: [None, None, None],
            intent_to_add: None,
            plan: None,
        });
    }
    let unborn = k.message.lines().any(|l| l == UNBORN);
    let mut parents = k.parents.into_iter();
    let files_at = if unborn { None } else { parents.next() };
    let record_id = parents.next().ok_or_else(|| {
        VcsError::command_failed(
            vec![
                "cat-file".into(),
                "commit".into(),
                commit.as_str().to_owned(),
            ],
            store,
            "a whole-state restore point names no next-commit record",
        )
    })?;
    let third = parents.next().map(|p| commit_id(store, &p)).transpose()?;
    let named_target = k
        .message
        .lines()
        .find_map(|l| l.strip_prefix(RESTORE_TARGET))
        .map(str::to_owned);
    let plan = match named_target {
        Some(named) if third.as_ref().is_some_and(|t| t.as_str() == named) => None,
        Some(_) => {
            return Err(VcsError::command_failed(
                vec![
                    "cat-file".into(),
                    "commit".into(),
                    commit.as_str().to_owned(),
                ],
                store,
                "a whole-state restore point names a restore target it does not hold",
            ))
        }
        None => third,
    };
    let record = raw(store, &record_id)?;
    let mut stages = [None, None, None];
    let mut intent_to_add = None;
    for p in &record.parents {
        let part = raw(store, p)?;
        if let Some(n) = STAGE.iter().position(|s| *s == part.message) {
            stages[n] = Some(part.tree);
        } else if part.message == INTENT_TO_ADD {
            intent_to_add = Some(part.tree);
        }
    }
    Ok(Held {
        files_at: files_at.map(|p| commit_id(store, &p)).transpose()?,
        working: k.tree,
        next_commit: record.tree,
        stages,
        intent_to_add,
        plan,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = super::super::git_command_in_test()
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn repo() -> tempfile::TempDir {
        let d = crate::tempdir().unwrap();
        git(d.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(d.path().join("a"), "a\n").unwrap();
        std::fs::write(d.path().join("b"), "b\n").unwrap();
        git(d.path(), &["add", "."]);
        git(d.path(), &["commit", "-q", "-m", "base"]);
        d
    }

    #[test]
    fn commits_that_go_along_are_led_to_and_read_back_as_nothing() {
        let d = repo();
        let p = d.path();
        let base = GitVcs::ref_tip(p, "HEAD").unwrap().unwrap().id().clone();
        git(p, &["commit", "-q", "--allow-empty", "-m", "alone"]);
        let alone = commit_id(p, &git(p, &["rev-parse", "HEAD"])).unwrap();
        git(p, &["reset", "-q", "--hard", base.as_str()]);
        std::fs::write(p.join("a"), "staged").unwrap();
        git(p, &["add", "a"]);
        let now = snapshot(p, &[]).unwrap();
        let kept = commit(
            p,
            Some(&base),
            &now,
            Beside::Commits(std::slice::from_ref(&alone)),
        );
        let kept = kept.unwrap().commit;
        assert!(git(p, &["rev-list", kept.as_str()]).contains(alone.as_str()));
        let without = commit(p, Some(&base), &now, Beside::Nothing).unwrap();
        let without = read(p, &without.commit).unwrap();
        assert_eq!(read(p, &kept).unwrap(), without);
    }

    fn keep(p: &Path, plan: Option<&CommitId>) -> Kept {
        let head = GitVcs::ref_tip(p, "HEAD").unwrap().map(|h| h.id().clone());
        let beside = plan.map_or(Beside::Nothing, Beside::Plan);
        commit(p, head.as_ref(), &snapshot(p, &[]).unwrap(), beside).unwrap()
    }

    fn is_clean(p: &Path) -> bool {
        let head = GitVcs::ref_tip(p, "HEAD").unwrap().map(|h| h.id().clone());
        snapshot(p, &[])
            .unwrap()
            .is_clean(p, head.as_ref())
            .unwrap()
    }

    fn blob(dir: &Path, tree: &str, path: &str) -> String {
        git(dir, &["cat-file", "-p", &format!("{tree}:{path}")])
    }

    #[test]
    fn the_working_and_next_commit_versions_read_back_apart() {
        let d = repo();
        let p = d.path();
        std::fs::write(p.join("a"), "staged\n").unwrap();
        git(p, &["add", "a"]);
        std::fs::write(p.join("a"), "working\n").unwrap();
        std::fs::write(p.join("new"), "untracked\n").unwrap();
        assert!(!is_clean(p));
        let kept = keep(p, None);
        let held = read(p, &kept.commit).unwrap();
        assert_eq!(blob(p, &held.working, "a"), "working");
        assert_eq!(blob(p, &held.next_commit, "a"), "staged");
        assert_eq!(blob(p, &held.working, "new"), "untracked");
        assert_eq!(
            held.files_at.unwrap().as_str(),
            git(p, &["rev-parse", "HEAD"])
        );
        assert_eq!(
            git(p, &["status", "--porcelain"]),
            "MM a\n?? new".to_owned()
        );
    }

    #[test]
    fn a_record_staged_as_head_is_told_from_one_staged_as_the_file() {
        let d = repo();
        let p = d.path();
        std::fs::write(p.join("a"), "edit\n").unwrap();
        let unstaged = read(p, &keep(p, None).commit).unwrap();
        git(p, &["add", "a"]);
        let staged = read(p, &keep(p, None).commit).unwrap();
        assert_eq!(blob(p, &unstaged.next_commit, "a"), "a");
        assert_eq!(blob(p, &staged.next_commit, "a"), "edit");
        assert_eq!(unstaged.working, staged.working);
    }

    #[test]
    fn conflict_stages_and_intent_to_add_entries_are_kept() {
        let d = repo();
        let p = d.path();
        git(p, &["checkout", "-q", "-b", "side"]);
        std::fs::write(p.join("a"), "side\n").unwrap();
        git(p, &["commit", "-qam", "side"]);
        git(p, &["checkout", "-q", "main"]);
        std::fs::write(p.join("a"), "main\n").unwrap();
        git(p, &["commit", "-qam", "main"]);
        let _ = super::super::git_command_in_test()
            .args(["merge", "-q", "side"])
            .current_dir(p)
            .output()
            .unwrap();
        std::fs::write(p.join("ita"), "later\n").unwrap();
        git(p, &["add", "-N", "ita"]);
        let held = read(p, &keep(p, None).commit).unwrap();
        assert_eq!(blob(p, held.stages[1].as_ref().unwrap(), "a"), "main");
        assert_eq!(blob(p, held.stages[2].as_ref().unwrap(), "a"), "side");
        assert_eq!(blob(p, held.stages[0].as_ref().unwrap(), "a"), "a");
        assert!(git(p, &["ls-tree", "--name-only", &held.next_commit])
            .lines()
            .all(|l| l != "a" && l != "ita"));
        assert_eq!(
            git(
                p,
                &[
                    "ls-tree",
                    "--name-only",
                    held.intent_to_add.as_ref().unwrap()
                ]
            ),
            "ita"
        );
        assert_eq!(blob(p, &held.working, "ita"), "later");
    }

    #[test]
    fn a_clean_checkout_is_clean_and_each_kind_of_difference_is_not() {
        let d = repo();
        let p = d.path();
        assert!(is_clean(p));
        std::fs::write(p.join(".gitignore"), "ign\n").unwrap();
        git(p, &["add", ".gitignore"]);
        git(p, &["commit", "-q", "-m", "ignore"]);
        std::fs::write(p.join("ign"), "x\n").unwrap();
        assert!(is_clean(p), "an ignored file is not kept");
        std::fs::write(p.join("new"), "n\n").unwrap();
        assert!(!is_clean(p), "an untracked file");
        std::fs::remove_file(p.join("new")).unwrap();
        std::fs::write(p.join("a"), "edit\n").unwrap();
        assert!(!is_clean(p), "a working edit");
        git(p, &["add", "a"]);
        std::fs::write(p.join("a"), "a\n").unwrap();
        assert!(!is_clean(p), "a staged change the working copy undid");
        git(p, &["checkout", "-q", "HEAD", "--", "a"]);
        assert!(is_clean(p));
        std::fs::write(p.join("ita"), "later\n").unwrap();
        git(p, &["add", "-N", "ita"]);
        std::fs::remove_file(p.join("ita")).unwrap();
        assert!(!is_clean(p), "an intent-to-add entry");
    }

    /// A repository at `at` with a file of its own, and a commit of it where
    /// `has_commit`.
    fn repository_inside(at: &Path, has_commit: bool) {
        std::fs::create_dir_all(at).unwrap();
        git(at, &["init", "-q", "-b", "main"]);
        std::fs::write(at.join("mine"), "mine\n").unwrap();
        if has_commit {
            git(at, &["add", "mine"]);
            git(at, &["commit", "-q", "-m", "mine"]);
        }
    }

    fn paths_of(dir: &Path, tree: &str) -> Vec<String> {
        let listed = git(dir, &["ls-tree", "-r", "--name-only", tree]);
        listed.lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_repository_inside_is_no_part_of_it_with_or_without_a_commit() {
        for has_commit in [false, true] {
            let d = repo();
            repository_inside(&d.path().join("nest"), has_commit);
            repository_inside(&d.path().join("new/nest"), has_commit);
            std::fs::write(d.path().join("new/beside"), "beside\n").unwrap();
            std::fs::write(d.path().join("a"), "edited\n").unwrap();
            let working = snapshot(d.path(), &[]).unwrap().working;
            assert_eq!(paths_of(d.path(), &working), ["a", "b", "new/beside"]);
            assert_eq!(blob(d.path(), &working, "a"), "edited");
        }
    }

    #[test]
    fn a_checkout_with_only_a_repository_inside_is_clean() {
        let d = repo();
        repository_inside(&d.path().join("nest"), true);
        assert!(is_clean(d.path()));

        let unborn = crate::tempdir().unwrap();
        git(unborn.path(), &["init", "-q", "-b", "main"]);
        repository_inside(&unborn.path().join("nest"), false);
        assert!(is_clean(unborn.path()));
    }

    #[test]
    fn a_repository_inside_is_left_out_where_every_tracked_file_is_hidden_or_not_checked_out() {
        let d = repo();
        git(d.path(), &["update-index", "--skip-worktree", "a", "b"]);
        std::fs::write(d.path().join("a"), "hidden\n").unwrap();
        repository_inside(&d.path().join("nest"), false);
        assert!(is_clean(d.path()));

        let d = repo();
        std::fs::create_dir(d.path().join("out")).unwrap();
        std::fs::write(d.path().join("out/c"), "c\n").unwrap();
        git(d.path(), &["add", "out/c"]);
        git(d.path(), &["commit", "-q", "-m", "out"]);
        git(d.path(), &["sparse-checkout", "set", "--cone"]);
        assert!(!d.path().join("out").exists());
        repository_inside(&d.path().join("nest"), false);
        assert!(is_clean(d.path()));
    }

    #[test]
    fn a_repository_whose_name_reads_as_a_pattern_takes_nothing_else_out() {
        let d = repo();
        repository_inside(&d.path().join("[ab]"), false);
        std::fs::write(d.path().join("a"), "edited\n").unwrap();
        std::fs::remove_file(d.path().join("b")).unwrap();
        let working = snapshot(d.path(), &[]).unwrap().working;
        assert_eq!(paths_of(d.path(), &working), ["a"]);
        assert_eq!(blob(d.path(), &working, "a"), "edited");
    }

    #[test]
    fn a_submodule_is_still_kept_by_its_commit() {
        let d = repo();
        let inside = d.path().join("sub");
        repository_inside(&inside, true);
        git(d.path(), &["add", "sub"]);
        git(d.path(), &["commit", "-q", "-m", "sub"]);
        git(&inside, &["commit", "-q", "--allow-empty", "-m", "on"]);
        let working = snapshot(d.path(), &[]).unwrap().working;
        let at = git(d.path(), &["rev-parse", &format!("{working}:sub")]);
        assert_eq!(at, git(&inside, &["rev-parse", "HEAD"]));
    }

    #[test]
    fn a_repository_in_the_place_of_a_tracked_file_leaves_what_the_index_has_of_it() {
        let places = [("a", "a", false), ("a", "a", true), ("a", "a/nest", false)];
        for (tracked, at, is_out_of_the_index) in places {
            let d = repo();
            if is_out_of_the_index {
                git(d.path(), &["rm", "-q", "--cached", tracked]);
            }
            std::fs::remove_file(d.path().join(tracked)).unwrap();
            repository_inside(&d.path().join(at), false);
            let held = snapshot(d.path(), &[]).unwrap();
            let held = git(d.path(), &["ls-tree", "-r", "--name-only", &held.working]);
            let is_held = at == tracked && !is_out_of_the_index;
            assert_eq!(held.lines().any(|path| path == tracked), is_held, "{at}");
            assert!(!held.contains("nest"), "{held}");
        }
    }

    #[test]
    fn an_unborn_checkout_is_clean_only_while_empty() {
        let d = crate::tempdir().unwrap();
        let p = d.path();
        git(p, &["init", "-q"]);
        assert!(is_clean(p));
        std::fs::write(p.join("a"), "a\n").unwrap();
        assert!(!is_clean(p));
    }

    #[test]
    fn an_unborn_head_is_said_and_no_parent_stands_for_it() {
        let d = crate::tempdir().unwrap();
        let p = d.path();
        git(p, &["init", "-q"]);
        std::fs::write(p.join("a"), "a\n").unwrap();
        git(p, &["add", "a"]);
        let kept = keep(p, None);
        let held = read(p, &kept.commit).unwrap();
        assert_eq!(held.files_at, None);
        assert_eq!(blob(p, &held.next_commit, "a"), "a");
    }

    #[test]
    fn a_plain_commit_backup_holds_its_tree_as_both_versions() {
        let d = repo();
        let p = d.path();
        let head = CommitId::parse(&git(p, &["rev-parse", "HEAD"])).unwrap();
        let held = read(p, &head).unwrap();
        assert_eq!(held.working, held.next_commit);
        assert_eq!(held.files_at, None);
    }

    #[test]
    fn a_kept_whole_state_is_a_listed_backup_of_its_source() {
        let d = repo();
        let p = d.path();
        std::fs::write(p.join("a"), "edit\n").unwrap();
        let source = BackupSource::Branch(crate::vcs::RawRefName::new("main"));
        let (backup, kept) = keep_whole_state_now(p, &source, None, None, &[]).unwrap();
        assert_eq!(backup.tip.id(), &kept.commit);
        assert_eq!(
            git(
                p,
                &["rev-parse", &format!("refs/rwv/backup/{}", backup.name)]
            ),
            kept.commit.as_str()
        );
    }

    #[test]
    fn a_plan_is_the_third_parent() {
        let d = repo();
        let p = d.path();
        std::fs::write(p.join("a"), "edit\n").unwrap();
        let plan = CommitId::parse(&git(p, &["commit-tree", "HEAD^{tree}", "-m", "plan"])).unwrap();
        let held = read(p, &keep(p, Some(&plan)).commit).unwrap();
        assert_eq!(held.plan, Some(plan));
    }

    /// rwv 0.28 and earlier made such restore points.
    #[test]
    fn a_restore_target_never_reads_as_a_plan() {
        let d = repo();
        let p = d.path();
        std::fs::write(p.join("a"), "edit\n").unwrap();
        let target = CommitId::parse(&git(p, &["commit-tree", "HEAD^{tree}", "-m", "t"])).unwrap();
        let record = git(p, &["commit-tree", "HEAD^{tree}", "-m", NEXT_COMMIT]);
        let named = format!("{WHOLE_STATE}\n\n{RESTORE_TARGET}{target}");
        let parents = ["-p", "HEAD", "-p", &record, "-p", target.as_str()];
        let kept = [&["commit-tree", "HEAD^{tree}", "-m", &named][..], &parents].concat();
        let held = read(p, &CommitId::parse(&git(p, &kept)).unwrap()).unwrap();
        assert_eq!(held.plan, None);
        assert_eq!(blob(p, &held.working, "a"), "a");
    }
}
