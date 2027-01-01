//! Reads of a repository that leave every byte of it as it was.

use super::argv::{Argv, GitArg, FETCHES_NOTHING};
use super::view::Layout;
use super::{
    as_stdin_path_line, commondir_target, git_command, nested, printed_path, same_location,
    store_above_worktree_dir, store_path_in, view, GitVcs, LOCAL_BRANCH_NAMESPACE,
};
use crate::io_says::nothing_there as is_absent;
use crate::op_state::OpId;
use crate::path_spelling::CanonicalPath;
use crate::tree_path::TreePath;
use crate::vcs::{
    BranchesHeld, CheckoutHolds, CommitId, HeldAlone, HeldKind, MadeFrom, On, RawRefName,
    RecordHolds, RecordKey, Recorded, Registered, SetBy, StoppedKind, StoreHolds, StoreView,
    Untouched, VcsError,
};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::whose::facts::{
    BranchMoved, Brings, CheckoutState, Digest, Folder, OwnInStore, Parts, PathTexts,
    RepositoriesInside, Staged, Standing, Stands, StartedBy, StoppedIn, Text, TextKind, Versions,
    Writes,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};

mod branches;
mod clone_at;
pub(super) use clone_at::only_there;
pub(super) mod refs;
mod stores;

impl Untouched for GitVcs {
    fn stands(&self, at: &CheckoutAt) -> Result<Stands, VcsError> {
        stands_at(&at.0).map(|(stands, _)| stands)
    }

    fn checkout_state(
        &self,
        at: &CheckoutAt,
        store: Option<&StoreAt>,
    ) -> Result<(CheckoutState, Option<OpId>), VcsError> {
        checkout_state(&at.0, store.map(|store| store.0.as_path()))
    }

    fn every_difference(
        &self,
        at: &CheckoutAt,
        files_at: Option<&CommitId>,
    ) -> Result<BTreeMap<TreePath, PathTexts>, VcsError> {
        every_difference(&at.0, files_at, None).map(by_lossy)
    }

    fn recorded_of_each(
        &self,
        at: &CheckoutAt,
        paths: &[&str],
        files_at: Option<&CommitId>,
    ) -> Result<Vec<Recorded>, VcsError> {
        recorded_of_each(&at.0, paths, files_at)
    }

    fn move_writes(
        &self,
        at: &CheckoutAt,
        from: &CommitId,
        to: &CommitId,
    ) -> Result<Writes, VcsError> {
        move_writes(&at.0, from, to)
    }

    fn standing(
        &self,
        at: &CheckoutAt,
        writes: &Writes,
    ) -> Result<BTreeMap<TreePath, Standing>, VcsError> {
        what_stands(&at.0, writes)
    }

    fn differences_at(
        &self,
        at: &CheckoutAt,
        files_at: &CommitId,
        paths: &BTreeSet<TreePath>,
    ) -> Result<BTreeMap<TreePath, PathTexts>, VcsError> {
        let head = output(&["rev-parse", "--verify", "-q", "HEAD"], &at.0, &[])?;
        let elsewhere =
            head.status.success() && head.printed.trim_ascii() != files_at.as_str().as_bytes();
        let paths = paths.iter().map(TreePath::to_lossy).collect();
        every_difference(&at.0, elsewhere.then_some(files_at), Some(&paths)).map(by_lossy)
    }

    fn store_holds(&self, store: &StoreAt, seen: StoreView) -> Result<StoreHolds, VcsError> {
        store_holds(&store.0, seen)
    }

    fn branches_held(&self, store: &StoreAt) -> Result<BranchesHeld, VcsError> {
        branches::held(&store.0)
    }

    fn repositories_inside(
        &self,
        folder: &Folder,
        itself_too: bool,
    ) -> Result<RepositoriesInside, VcsError> {
        stores::repositories_inside(&folder.0, itself_too)
    }

    fn logged(&self, store: &StoreAt) -> Result<Vec<CommitId>, VcsError> {
        stores::logged(&store.0)
    }

    fn made_from(&self, store: &StoreAt) -> MadeFrom {
        super::fetched_from::made_from(&store.0)
    }

    fn record_holds(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
    ) -> Result<Option<RecordHolds>, VcsError> {
        stores::record_holds(&at.0, &store.0)
    }

    fn own_in_store(&self, store: &StoreAt) -> Result<OwnInStore, VcsError> {
        stores::own_in_store(&store.0)
    }

    fn borrows_from(&self, at: &CheckoutAt, lender: &StoreAt) -> Result<bool, VcsError> {
        stores::borrows_from(&at.0, &lender.0)
    }

    fn branch_moved(&self, at: &CheckoutAt) -> Result<BranchMoved, VcsError> {
        stores::branch_moved(&at.0)
    }

    fn submodule_recorded(&self, at: &CheckoutAt, path: &str) -> Result<Vec<CommitId>, VcsError> {
        stores::submodule_recorded(&at.0, path)
    }

    fn texts_at(
        &self,
        store: &StoreAt,
        commits: &[CommitId],
        path: &str,
    ) -> Result<Vec<Option<Vec<u8>>>, VcsError> {
        stores::texts_at(&store.0, commits, path)
    }

    fn who_set(
        &self,
        at: &CheckoutAt,
        commit: &CommitId,
        path: &str,
        key: &str,
        is_it: &dyn Fn(&[u8]) -> bool,
    ) -> Result<SetBy, VcsError> {
        stores::who_set(&at.0, commit, path, key, is_it)
    }

    fn recorded_under(
        &self,
        at: &CheckoutAt,
        commit: &CommitId,
        key: &str,
    ) -> Result<SetBy, VcsError> {
        stores::recorded_under(&at.0, commit, key)
    }

    fn held(&self, store: &StoreAt, ids: &[CommitId]) -> Result<Vec<CommitId>, VcsError> {
        stores::held(&store.0, ids)
    }
}

/// What git answered on its two outputs, the first as `read` made of it.
struct Answered<T> {
    status: ExitStatus,
    printed: T,
    stderr: Vec<u8>,
}

/// Each place git can be set to trace to, which would be its stderr.
const TRACES: [&str; 13] = [
    "GIT_TRACE",
    "GIT_TRACE_CURL",
    "GIT_TRACE_FSMONITOR",
    "GIT_TRACE_PACKET",
    "GIT_TRACE_PACKFILE",
    "GIT_TRACE_PACK_ACCESS",
    "GIT_TRACE_PERFORMANCE",
    "GIT_TRACE_REFS",
    "GIT_TRACE_SETUP",
    "GIT_TRACE_SHALLOW",
    "GIT_TRACE2",
    "GIT_TRACE2_EVENT",
    "GIT_TRACE2_PERF",
];

/// Run git so that it refreshes no index, starts no file watcher, fetches no
/// object the store lacks, and answers for no repository around a broken one.
fn run<T>(
    args: &[&str],
    dir: &Path,
    input: &[u8],
    read: impl FnOnce(&mut dyn BufRead) -> std::io::Result<T>,
) -> Result<Answered<T>, VcsError> {
    let failed_to_run = |e| VcsError::io(format!("failed to run git {args:?}"), e);
    let ceiling = GitArg::from_path(dir.parent().unwrap_or(dir), "parent directory")?;
    let mut git = git_command();
    for trace in TRACES {
        git.env(trace, "0");
    }
    for (key, value) in FETCHES_NOTHING {
        git.env(key, value);
    }
    let mut child = git
        .args(["-c", "core.fsmonitor=false"])
        .args(Argv::from(args.iter().copied()))
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CEILING_DIRECTORIES", ceiling.as_str())
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed_to_run)?;
    let mut stdin = child.stdin.take().expect("stdin was piped");
    let stdout = child.stdout.take().expect("stdout was piped");
    let mut errors = child.stderr.take().expect("stderr was piped");
    let (written, printed, stderr) = std::thread::scope(|s| {
        let writer = s.spawn(move || stdin.write_all(input));
        let errors = s.spawn(move || {
            let mut stderr = Vec::new();
            errors.read_to_end(&mut stderr).map(|_| stderr)
        });
        // Git ends once this is dropped, read to its end or not.
        let printed = read(&mut BufReader::new(stdout));
        (
            writer.join().expect("stdin writer panicked"),
            printed,
            errors.join().expect("stderr reader panicked"),
        )
    });
    let status = child.wait().map_err(failed_to_run)?;
    if status.success() {
        written.map_err(failed_to_run)?;
    }
    Ok(Answered {
        status,
        printed: printed.map_err(failed_to_run)?,
        stderr: stderr.map_err(failed_to_run)?,
    })
}

fn output(args: &[&str], dir: &Path, input: &[u8]) -> Result<Answered<Vec<u8>>, VcsError> {
    run(args, dir, input, |stdout| {
        let mut printed = Vec::new();
        stdout.read_to_end(&mut printed).map(|_| printed)
    })
}

/// What git answers where it fails rather than leave a thing out. What it
/// says on stderr beside an answer is no part of it.
pub(super) fn answered(args: &[&str], dir: &Path) -> Result<Vec<u8>, VcsError> {
    let out = output(args, dir, &[])?;
    match out.status.success() {
        true => Ok(out.printed),
        false => Err(failed(args, dir, &String::from_utf8_lossy(&out.stderr))),
    }
}

/// What git answers about its refs. A ref it can't read it warns of, leaves
/// out and succeeds, so a warning is a failure here.
fn every_ref(args: &[&str], dir: &Path) -> Result<Vec<u8>, VcsError> {
    let out = output(args, dir, &[])?;
    match out.status.success() && out.stderr.is_empty() {
        true => Ok(out.printed),
        false => Err(failed(args, dir, &String::from_utf8_lossy(&out.stderr))),
    }
}

/// What git lists of its refs for `args`, and what it warned of and left out.
pub(super) fn refs_listed(args: &[&str], dir: &Path) -> Result<(String, Option<String>), VcsError> {
    let out = output(args, dir, &[])?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(failed(args, dir, &stderr));
    }
    let warned = (!out.stderr.is_empty()).then(|| stderr.trim().to_owned());
    let listed = String::from_utf8(out.printed);
    let listed = listed.map_err(|_| failed(args, dir, "git output not valid UTF-8"))?;
    Ok((listed, warned))
}

/// What git's status prints. A folder it may not open it warns of, leaves out
/// and succeeds; it warns as well of settings it passes over, which leaves
/// nothing out. So where it warns, whether everything opens is looked at here.
pub(super) fn whole_status(args: &[&str], dir: &Path) -> Result<Vec<u8>, VcsError> {
    let out = output(args, dir, &[])?;
    if out.status.success() && (out.stderr.is_empty() || every_folder_reads(dir).is_ok()) {
        return Ok(out.printed);
    }
    Err(failed(args, dir, &String::from_utf8_lossy(&out.stderr)))
}

fn failed(args: &[&str], dir: &Path, stderr: &str) -> VcsError {
    let args = args.iter().map(|arg| (*arg).to_owned()).collect();
    VcsError::command_failed(args, dir, stderr)
}

fn read_failed(path: &Path) -> impl Fn(std::io::Error) -> VcsError + '_ {
    move |e| VcsError::io(format!("failed to read {}", path.display()), e)
}

/// The text of a file, `None` only where no such file stands.
pub(super) fn text_of(path: &Path) -> Result<Option<String>, VcsError> {
    let unread = |e| std::io::Error::new(ErrorKind::InvalidData, e);
    let text = bytes_of(path)?.map(String::from_utf8).transpose();
    text.map_err(|e| read_failed(path)(unread(e)))
}

fn bytes_of(path: &Path) -> Result<Option<Vec<u8>>, VcsError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if is_absent(&e) => Ok(None),
        Err(e) => Err(read_failed(path)(e)),
    }
}

fn metadata_of(path: &Path) -> Result<Option<std::fs::Metadata>, VcsError> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if is_absent(&e) => Ok(None),
        Err(e) => Err(read_failed(path)(e)),
    }
}

/// The entries of a folder, none only where there is no such folder.
fn entries_of(folder: &Path) -> Result<Vec<std::fs::DirEntry>, VcsError> {
    match std::fs::read_dir(folder) {
        Ok(entries) => entries
            .collect::<Result<_, _>>()
            .map_err(read_failed(folder)),
        Err(e) if is_absent(&e) => Ok(Vec::new()),
        Err(e) => Err(read_failed(folder)(e)),
    }
}

/// Whether the folder at `at` is a store itself, with no files of its own.
fn is_a_store(at: &Path) -> bool {
    at.join("HEAD").is_file() && at.join("objects").is_dir() && at.join("refs").is_dir()
}

/// Whether jj made the clone at `at`, where git's own folder isn't beside its
/// files.
fn is_jjs(at: &Path) -> Result<bool, VcsError> {
    Ok(metadata_of(&at.join(nested::JJ))?.is_some())
}

/// The outermost clone jj made that `path` below `dir` is in, which git tells
/// file by file.
fn jj_clone_above(dir: &Path, path: &str, known: &mut BTreeMap<PathBuf, bool>) -> Option<String> {
    let above = Path::new(path).ancestors().skip(1);
    let above = above.filter(|at| !at.as_os_str().is_empty());
    let by_jj = above.filter(|at| {
        *known
            .entry(at.to_path_buf())
            .or_insert_with(|| is_jjs(&dir.join(at)).unwrap_or(false))
    });
    by_jj.last().map(|at| at.to_string_lossy().into_owned())
}

fn jj_store(at: &Path) -> Result<PathBuf, VcsError> {
    nested::jj_store_of(at).map_err(|why| VcsError::unreadable(at, why))
}

/// jj tells no staged text, so each is told as a file no commit has.
fn edits_jj_has_not_looked_at(at: &Path) -> Result<BTreeMap<String, PathTexts>, VcsError> {
    let mut found = BTreeMap::new();
    for path in nested::edits_no_commit_has(&jj_store(at)?, at)? {
        let file = at.join(&path);
        let Some(meta) = metadata_of(&file)? else {
            continue;
        };
        let (kind, read) = match meta.is_symlink() {
            true => {
                let to = std::fs::read_link(&file);
                let bytes = to.map(|to| to.into_os_string().into_encoded_bytes());
                (TextKind::Link, bytes)
            }
            false => (TextKind::File, std::fs::read(&file)),
        };
        let digest = Digest::of(&read.map_err(read_failed(&file))?);
        let versions = Versions {
            committed: None,
            staged: Staged::Nothing,
            file: Some(Text { kind, digest }),
        };
        let told = PathTexts::Compared {
            hidden: false,
            versions: Parts::Whole(versions),
        };
        found.insert(path, told);
    }
    Ok(found)
}

fn is_reftable(common_dir: &Path) -> bool {
    common_dir.join("reftable").is_dir()
}

/// How a checkout stands, and the operation of rwv's that started what is
/// stopped in it.
type Told = (CheckoutState, Option<OpId>);

fn checkout_state(at: &Path, store: Option<&Path>) -> Result<Told, VcsError> {
    match (stands_at(at)?, store) {
        ((stands, Some([private_dir, common_dir])), _) => {
            standing(&private_dir, &common_dir, stands)
        }
        ((Stands::Missing { .. }, None), Some(store)) if metadata_of(store)?.is_none() => {
            let store = StoreAt(store.to_path_buf());
            Ok(of_nothing(Stands::StoreGone { store }))
        }
        ((stands, None), store) => match stands {
            Stands::Missing { .. } | Stands::Link { .. } | Stands::NoRepository => {
                from_its_record(at, store, stands)
            }
            stands => Ok(of_nothing(stands)),
        },
    }
}

/// What stands at `at`, by the files alone, and the checkout's own git directory
/// with the one its store shares, where they are there to tell more.
fn stands_at(at: &Path) -> Result<(Stands, Option<[PathBuf; 2]>), VcsError> {
    let Some(meta) = metadata_of(at)? else {
        let its_root_too = false;
        return Ok((Stands::Missing { its_root_too }, None));
    };
    if meta.is_symlink() {
        let to = std::fs::read_link(at).map_err(read_failed(at))?;
        return Ok((Stands::Link { to }, None));
    }
    let entry = store_path_in(at);
    let private_dir = match metadata_of(&entry)? {
        None if is_jjs(at)? => {
            let store = resolved(&jj_store(at)?);
            if CanonicalPath::of(at).contains(&CanonicalPath::of(&store)) {
                let store = StoreAt(store);
                return Ok((Stands::HomeOf { store }, None));
            }
            let why = format!("jj keeps its commits elsewhere, at {}", store.display());
            return Err(VcsError::unreadable(at, why));
        }
        None if is_a_store(at) => at.to_path_buf(),
        None => return Ok((Stands::NoRepository, None)),
        Some(_) if entry.metadata().map_err(read_failed(&entry))?.is_dir() => entry,
        Some(_) => {
            let link = text_of(&entry)?.unwrap_or_default();
            let named = link.lines().find_map(|line| line.strip_prefix("gitdir:"));
            match named.map(str::trim).filter(|named| !named.is_empty()) {
                Some(named) => at.join(printed_path(named)),
                None => {
                    let why = format!("{} names no git directory", entry.display());
                    return Err(VcsError::unreadable(at, why));
                }
            }
        }
    };
    if metadata_of(&private_dir)?.is_none() {
        return no_record_left(at, &private_dir).map(|stands| (stands, None));
    }
    if text_of(&private_dir.join("commondir"))?.is_none() {
        let store = StoreAt(resolved(&private_dir));
        let dirs = [private_dir.clone(), private_dir];
        return Ok((Stands::HomeOf { store }, Some(dirs)));
    }
    let common_dir = commondir_target(&private_dir)
        .ok_or_else(|| VcsError::unreadable(at, "its record names no store"))?;
    let store = StoreAt(resolved(&common_dir));
    if metadata_of(&common_dir)?.is_none() {
        return Ok((Stands::StoreGone { store }, None));
    }
    refuse_a_copy(at, &private_dir)?;
    Ok((Stands::Linked { store }, Some([private_dir, common_dir])))
}

fn resolved(dir: &Path) -> PathBuf {
    CanonicalPath::of(dir).into_path_buf()
}

fn of_nothing(stands: Stands) -> Told {
    let state = CheckoutState {
        stands,
        locked: None,
        stopped: None,
        on: None,
        used_by_another_process: false,
    };
    (state, None)
}

fn no_record_left(at: &Path, private_dir: &Path) -> Result<Stands, VcsError> {
    let is_linked = private_dir
        .parent()
        .and_then(Path::file_name)
        .is_some_and(|name| name == "worktrees");
    let store = match store_above_worktree_dir(private_dir) {
        Some(store) if is_linked => store,
        _ => private_dir.to_path_buf(),
    };
    if metadata_of(&store)?.is_some() {
        let why = format!("{} keeps no record of it any more", store.display());
        return Err(VcsError::unreadable(at, why));
    }
    let store = StoreAt(resolved(&store));
    Ok(Stands::StoreGone { store })
}

/// A folder copied with its link shares the record of the checkout it was
/// copied from: what that says is not of the copy.
fn refuse_a_copy(at: &Path, private_dir: &Path) -> Result<(), VcsError> {
    let recorded = recorded_dir(private_dir)?;
    if CanonicalPath::of(&recorded).same_directory(at) {
        return Ok(());
    }
    let link = text_of(&store_path_in(&recorded)).unwrap_or_default();
    match link.is_some() && link == text_of(&store_path_in(at))? {
        true => Err(VcsError::unreadable(
            at,
            format!("its record is that of {}", recorded.display()),
        )),
        false => Ok(()),
    }
}

/// Where the checkout whose record is `private_dir` was made or last moved.
fn recorded_dir(private_dir: &Path) -> Result<PathBuf, VcsError> {
    let note = private_dir.join("gitdir");
    let named = text_of(&note)?.filter(|named| !named.trim().is_empty());
    let named = named.map(|named| private_dir.join(printed_path(named.trim())));
    let dir = named
        .as_deref()
        .and_then(Path::parent)
        .ok_or_else(|| VcsError::unreadable(private_dir, "it names no checkout"))?;
    // Git on a Mac composes the accents that the disk may keep apart.
    Ok(match crate::vcs::link_on_the_way(dir) {
        None => resolved(dir),
        Some(_) => dir.to_path_buf(),
    })
}

fn from_its_record(at: &Path, store: Option<&Path>, stands: Stands) -> Result<Told, VcsError> {
    let Some(store) = store else {
        return Ok(of_nothing(stands));
    };
    match record_of(at, store)? {
        Some(private_dir) => standing(&private_dir, store, stands),
        None => Ok(of_nothing(stands)),
    }
}

/// The record `store` keeps of the checkout at `at`. A record that doesn't
/// say whose it is may be this one's; one of a place that a link takes, which
/// leads here, is not.
pub(super) fn record_of(at: &Path, store: &Path) -> Result<Option<PathBuf>, VcsError> {
    let is_its = |dir: &Path| {
        dir == at || same_location(dir, at) && crate::vcs::link_on_the_way(dir).is_none()
    };
    let mut unread = Ok(None);
    for entry in entries_of(&store.join("worktrees"))? {
        let private_dir = entry.path();
        match recorded_dir(&private_dir) {
            Ok(dir) if is_its(&dir) => return Ok(Some(private_dir)),
            Ok(_) => {}
            Err(e) => unread = Err(e),
        }
    }
    unread
}

/// What the checkout's own git directory says, whatever stands at its folder.
fn standing(private_dir: &Path, common_dir: &Path, stands: Stands) -> Result<Told, VcsError> {
    let layout = Layout {
        dir: private_dir,
        private_dir,
        common_dir,
    };
    let written = clone_at::head_written(private_dir, common_dir)?;
    let on = clone_at::branch_of(written.as_ref(), private_dir)?;
    // Where these stand and don't read, the calls below see none.
    super::bracket::read_marker(private_dir)?;
    for names_a_branch in [
        "rebase-merge/head-name",
        "rebase-apply/head-name",
        "BISECT_START",
    ] {
        text_of(&private_dir.join(names_a_branch))?;
    }
    let (interrupted, busy) = super::bracket::observe(private_dir);
    let mut stopped = view::stopped(&layout, is_reftable(common_dir))?;
    if stopped.is_none() && on.is_none() {
        let at = match written {
            Some(clone_at::HeadWritten::Lone(at)) => at,
            _ => head_commit(private_dir)?,
        };
        stopped = view::recorded_stop(&layout, &On::Detached { at })?;
    }
    let mut op = None;
    let is_of_the_checkout = stopped.is_none()
        && interrupted.as_ref().is_some_and(|cut| {
            use crate::vcs::Operation;
            matches!(
                cut.operation,
                Operation::CreateCheckout | Operation::RemoveCheckout
            )
        });
    let stopped = match stopped {
        Some(stopped) => {
            let of_this = is_of_this_stop(private_dir, stopped.kind)?;
            let started_by = match stopped.record.filter(|_| of_this) {
                Some(RecordKey::Op { op: by, .. }) => {
                    op = Some(by);
                    StartedBy::ThePerson
                }
                Some(RecordKey::Checkout { .. }) => StartedBy::Rwv,
                None => StartedBy::ThePerson,
            };
            Some((stopped.kind, started_by, stopped.moves_when_done))
        }
        None => interrupted.map(|_| (StoppedKind::Other, StartedBy::Rwv, None)),
    };
    let stopped = match stopped {
        Some((operation, started_by, moves)) => {
            let mut branches_held: Vec<RawRefName> = moves.into_iter().collect();
            branches_held.retain(|branch| Some(branch) != on.as_ref());
            branches_held.extend(branches_a_rebase_takes_along(private_dir)?);
            Some(StoppedIn {
                operation,
                started_by,
                branches_held,
                is_of_the_checkout,
            })
        }
        None => None,
    };
    let state = CheckoutState {
        stands,
        locked: text_of(&private_dir.join("locked"))?.map(|reason| reason.trim().to_owned()),
        stopped,
        on,
        used_by_another_process: busy.is_some() || view::busy(private_dir).is_some(),
    };
    Ok((state, op))
}

/// Whether what rwv noted when it last stopped here is of the stop that stands
/// here now: the person may have ended that one with git, and begun another
/// that takes in the same.
fn is_of_this_stop(private_dir: &Path, kind: StoppedKind) -> Result<bool, VcsError> {
    let Some(noted) = super::integrate::read_state(private_dir)? else {
        return Ok(true);
    };
    let stands_at = |file: &str| text_of(&private_dir.join(file));
    Ok(match (kind, noted.stood) {
        (StoppedKind::Replay, _) => {
            let began = match stands_at("rebase-merge/orig-head")? {
                Some(began) => Some(began),
                None => stands_at("rebase-apply/orig-head")?,
            };
            began.is_none_or(|began| began.trim() == noted.start.as_str())
        }
        (StoppedKind::Merge, Some(stood)) => head_commit(private_dir)? == stood,
        _ => true,
    })
}

fn branch_in(private_dir: &Path) -> Result<Option<RawRefName>, VcsError> {
    let args = ["symbolic-ref", "-q", "HEAD"];
    let out = output(&args, private_dir, &[])?;
    match out.status.code() {
        Some(0) => {
            let full = String::from_utf8_lossy(&out.printed);
            GitVcs::local_branch_name_from_full_ref(full.trim(), private_dir).map(Some)
        }
        Some(1) => Ok(None),
        _ => Err(failed(
            &args,
            private_dir,
            &String::from_utf8_lossy(&out.stderr),
        )),
    }
}

fn head_commit(private_dir: &Path) -> Result<CommitId, VcsError> {
    let args = ["rev-parse", "--verify", "HEAD"];
    let printed = answered(&args, private_dir)?;
    CommitId::parse(String::from_utf8_lossy(&printed).trim())
        .map_err(|e| failed(&args, private_dir, &format!("{e:#}")))
}

/// The branches `rebase --update-refs` moves when it ends, each on a line of
/// its own before the two commits it goes from and to.
fn branches_a_rebase_takes_along(private_dir: &Path) -> Result<Vec<RawRefName>, VcsError> {
    let listed = text_of(&private_dir.join("rebase-merge").join("update-refs"))?;
    Ok(listed
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.strip_prefix(LOCAL_BRANCH_NAMESPACE))
        .map(RawRefName::new)
        .collect())
}

/// A version git records: its mode and object, as git spells them.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) mode: String,
    pub(super) id: String,
}

impl Entry {
    fn new(mode: &[u8], id: &[u8]) -> Option<Self> {
        let of = |bytes| String::from_utf8_lossy(bytes).into_owned();
        (mode != b"000000").then(|| Self {
            mode: of(mode),
            id: of(id),
        })
    }

    fn kind(&self) -> TextKind {
        kind_of(&self.mode)
    }
}

fn kind_of(mode: &str) -> TextKind {
    match mode {
        "100755" => TextKind::Program,
        "120000" => TextKind::Link,
        super::GITLINK => TextKind::Submodule,
        _ => TextKind::File,
    }
}

enum Next {
    Nothing,
    Version(Entry),
    Unsettled,
}

struct Compared {
    hidden: bool,
    /// No file stands there, and none is to: the checkout is a sparse one.
    left_out: bool,
    committed: Option<Entry>,
    /// Where `committed` is of a commit the branch was moved away from: what
    /// the one it was moved to has.
    moved_to: Option<Option<Entry>>,
    next: Next,
    /// The mode git reads the file with, where it looked at the file.
    mode: Option<String>,
    /// Whether the file is what the index records; `None` where git didn't
    /// say.
    file_is_next: Option<bool>,
}

impl Compared {
    fn untracked() -> Self {
        Self {
            hidden: false,
            left_out: false,
            committed: None,
            moved_to: None,
            next: Next::Nothing,
            mode: None,
            file_is_next: None,
        }
    }

    fn next(&self) -> Option<&Entry> {
        match &self.next {
            Next::Version(entry) => Some(entry),
            Next::Nothing | Next::Unsettled => None,
        }
    }
}

fn by_lossy<T>(found: BTreeMap<String, T>) -> BTreeMap<TreePath, T> {
    let found = found.into_iter();
    found
        .map(|(path, it)| (TreePath::of_lossy(&path), it))
        .collect()
}

/// `every_difference` reads one status and one listing of the index: git's
/// status passes over the paths it is told not to look at, and only the
/// listing names those.
fn every_difference(
    dir: &Path,
    files_at: Option<&CommitId>,
    only: Option<&BTreeSet<String>>,
) -> Result<BTreeMap<String, PathTexts>, VcsError> {
    let mut found = BTreeMap::new();
    if metadata_of(&store_path_in(dir))?.is_none() {
        if is_a_store(dir) {
            return Ok(found);
        }
        if is_jjs(dir)? {
            return edits_jj_has_not_looked_at(dir);
        }
    }
    let mut compared = status(dir, &mut found)?;
    let listing = answered(&["ls-files", "-v", "-s", "-z"], dir)?;
    for record in listing.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let unread = || failed(&["ls-files"], dir, &String::from_utf8_lossy(record));
        let tab = record.iter().position(|b| *b == b'\t').ok_or_else(unread)?;
        let (head, path) = (&record[..tab], &record[tab + 1..]);
        let fields: Vec<&[u8]> = head.split(|b| *b == b' ').collect();
        let [tag, mode, id, _] = fields[..] else {
            return Err(unread());
        };
        let is_outside = tag.eq_ignore_ascii_case(b"s");
        if !is_outside && !tag.iter().any(u8::is_ascii_lowercase) {
            continue;
        }
        let path = String::from_utf8_lossy(path).into_owned();
        let stands = metadata_of(&dir.join(&path)).map_or(true, |meta| meta.is_some());
        match compared.get_mut(&path) {
            Some(changed) if is_outside && !stands => changed.left_out = true,
            Some(changed) => {
                changed.hidden = true;
                changed.mode = None;
                changed.file_is_next = None;
            }
            None if is_outside && !stands => {
                found.insert(path, PathTexts::Sparse);
            }
            None => {
                let entry = Entry::new(mode, id).ok_or_else(unread)?;
                let hidden = Compared {
                    hidden: true,
                    left_out: false,
                    committed: Some(entry.clone()),
                    moved_to: None,
                    next: Next::Version(entry),
                    mode: None,
                    file_is_next: None,
                };
                compared.insert(path, hidden);
            }
        }
    }
    if let Some(files_at) = files_at {
        for (path, [left, now]) in changed_between_lossily(dir, files_at.as_str(), "HEAD")? {
            if let Some(at) = compared.get_mut(&path) {
                at.committed = left;
                at.moved_to = Some(now);
            }
        }
    }
    if let Some(only) = only {
        compared.retain(|path, _| only.contains(path));
    }
    let is_unmerged =
        |(path, at): (&String, &Compared)| matches!(at.next, Next::Unsettled).then(|| path.clone());
    let unmerged: Vec<String> = compared.iter().filter_map(is_unmerged).collect();
    if !unmerged.is_empty() {
        let at = files_at.map_or("HEAD", CommitId::as_str);
        let entries = super::bring::entries_at(dir, at, &unmerged)?;
        for (path, at) in &mut compared {
            if matches!(at.next, Next::Unsettled) {
                at.committed = entries.get(path).and_then(|entry| {
                    let [mode, _, id] = entry.split(' ').collect::<Vec<_>>()[..] else {
                        return None;
                    };
                    Entry::new(mode.as_bytes(), id.as_bytes())
                });
            }
        }
    }
    let mut made_by_jj = BTreeMap::new();
    compared.retain(|path, at| {
        let is_untracked = at.committed.is_none() && matches!(at.next, Next::Nothing);
        if let Some(clone) = jj_clone_above(dir, path, &mut made_by_jj).filter(|_| is_untracked) {
            let in_a_files_place = false;
            found.insert(clone, PathTexts::Repository { in_a_files_place });
            return false;
        }
        let is_repository = !at.is_a_submodule() && is_a_repository(&dir.join(path));
        if is_repository {
            let in_a_files_place = true;
            found.insert(path.clone(), PathTexts::Repository { in_a_files_place });
        }
        !is_repository
    });
    let is_ignored = |texts: &PathTexts| matches!(texts, PathTexts::Ignored { .. });
    let ignored = found.iter().filter(|(_, texts)| is_ignored(texts));
    let ignored: Vec<String> = ignored.map(|(path, _)| path.clone()).collect();
    for path in ignored {
        if let Some(clone) = jj_clone_above(dir, &path, &mut made_by_jj) {
            let in_a_files_place = false;
            found.remove(&path);
            found.insert(clone, PathTexts::Repository { in_a_files_place });
        }
    }
    found.extend(texts_of(dir, compared)?);
    Ok(found)
}

/// Each path two commits have otherwise, as the first and as the second has it.
pub(super) fn changed_between(
    dir: &Path,
    from: &str,
    to: &str,
) -> Result<BTreeMap<TreePath, [Option<Entry>; 2]>, VcsError> {
    let args = [
        "diff-tree",
        "-r",
        "-z",
        "--raw",
        "--no-abbrev",
        "--no-renames",
        // A setting may leave them out otherwise.
        "--ignore-submodules=none",
        from,
        to,
    ];
    raw_changes(&args, dir, &answered(&args, dir)?)
}

/// The same with a replacement in each name for what isn't text.
pub(super) fn changed_between_lossily(
    dir: &Path,
    from: &str,
    to: &str,
) -> Result<BTreeMap<String, [Option<Entry>; 2]>, VcsError> {
    let changed = changed_between(dir, from, to)?.into_iter();
    Ok(changed
        .map(|(path, sides)| (path.to_lossy(), sides))
        .collect())
}

/// What `args` had git print as `--raw -z` has it.
pub(super) fn raw_changes(
    args: &[&str],
    dir: &Path,
    printed: &[u8],
) -> Result<BTreeMap<TreePath, [Option<Entry>; 2]>, VcsError> {
    let mut fields = printed.split(|b| *b == 0).filter(|field| !field.is_empty());
    let mut changed = BTreeMap::new();
    while let Some(told) = fields.next() {
        let unread = || failed(args, dir, &String::from_utf8_lossy(told));
        let path = fields.next().ok_or_else(unread)?;
        let told: Vec<&[u8]> = told.split(|b| *b == b' ').collect();
        let [mode, next_mode, id, next_id, _] = told[..] else {
            return Err(unread());
        };
        let mode = mode.strip_prefix(b":").ok_or_else(unread)?;
        let path = TreePath::of_bytes(path);
        changed.insert(path, [Entry::new(mode, id), Entry::new(next_mode, next_id)]);
    }
    Ok(changed)
}

/// The texts are told by the ids git has them under, so none has to be here.
fn move_writes(dir: &Path, from: &CommitId, to: &CommitId) -> Result<Writes, VcsError> {
    let mut writes = Writes {
        from: from.clone(),
        to: to.clone(),
        paths: BTreeMap::new(),
        submodules: BTreeSet::new(),
    };
    let is_submodule = |entry: &Entry| entry.kind() == TextKind::Submodule;
    for (path, sides) in changed_between(dir, from.as_str(), to.as_str())? {
        if sides.iter().flatten().any(is_submodule) {
            writes.submodules.insert(path.clone());
        }
        let [from, to] = sides.map(|entry| {
            entry
                .filter(|entry| !is_submodule(entry))
                .map(|entry| Text {
                    kind: entry.kind(),
                    digest: Digest::recorded(entry.id),
                })
        });
        if from.is_some() || to.is_some() {
            writes.paths.insert(path, Parts::Whole(Brings { from, to }));
        }
    }
    Ok(writes)
}

/// What stands at each path of `writes`. Of the folders on the way to one, what
/// is no folder is told as what stands at the path, but for a file that the
/// same move takes away. A repository is told only where it would lose something.
fn what_stands(dir: &Path, writes: &Writes) -> Result<BTreeMap<TreePath, Standing>, VcsError> {
    let whole = |path: &TreePath| match writes.paths.get(path) {
        Some(Parts::Whole(brings)) => Some(brings),
        _ => None,
    };
    let goes = |path: &TreePath| whole(path).is_some_and(|b| b.from.is_some() && b.to.is_none());
    let mut standing = BTreeMap::new();
    let mut new: Vec<(&TreePath, &Text)> = Vec::new();
    let mut by_a_repository = BTreeSet::new();
    for path in writes.paths.keys() {
        let mut stands = None;
        for place in path.above().chain([path.clone()]) {
            let Ok(named) = place.on_disk() else {
                break;
            };
            let here = dir.join(named);
            let Some(meta) = metadata_of(&here)? else {
                break;
            };
            if meta.is_dir() && (place == *path || is_a_repository(&here)) {
                by_a_repository.insert(path.clone());
            }
            if place != *path && meta.is_dir() {
                continue;
            }
            if place == *path || !goes(&place) {
                stands = Some((meta, (place == *path).then_some(here)));
            }
            break;
        }
        let stands = match stands {
            None => Standing::Nothing,
            Some((meta, Some(here))) if meta.is_dir() => Standing::Folder {
                files: files_below(&here)?,
                repositories: Vec::new(),
            },
            Some((meta, Some(_))) if meta.is_file() => {
                let brings = whole(path).filter(|brings| brings.from.is_none());
                new.extend(brings.and_then(|brings| Some((path, brings.to.as_ref()?))));
                Standing::File
            }
            Some(_) => Standing::File,
        };
        standing.insert(path.clone(), stands);
    }
    for path in by_a_repository {
        if let Some(found) = nested::repository_in_the_way(dir, &BTreeSet::from([path.to_lossy()]))?
        {
            standing.insert(path, Standing::Repository(CheckoutAt(found.at)));
        }
    }
    let names: Vec<String> = new.iter().map(|(path, _)| path.to_lossy()).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    for ((path, brings), id) in new.iter().zip(ids_of(dir, &names)?) {
        let is_link = brings.kind == TextKind::Link;
        if !is_link && id.is_ok_and(|id| Digest::recorded(id) == brings.digest) {
            standing.insert(TreePath::clone(path), Standing::SameBytes);
        }
    }
    Ok(standing)
}

/// Every file in `folder` and the folders in it, by its path from there.
fn files_below(folder: &Path) -> Result<Vec<TreePath>, VcsError> {
    let mut files = Vec::new();
    let mut pending = vec![(folder.to_path_buf(), None::<TreePath>)];
    while let Some((folder, within)) = pending.pop() {
        for entry in entries_of(&folder)? {
            let name = entry.file_name();
            let name = name.as_encoded_bytes();
            let path = within.as_ref().map(|within| within.join(name));
            let path = path.unwrap_or_else(|| TreePath::of_bytes(name));
            let kind = entry.file_type().map_err(read_failed(&entry.path()))?;
            match kind.is_dir() {
                true => pending.push((entry.path(), Some(path))),
                false => files.push(path),
            }
        }
    }
    files.sort();
    Ok(files)
}

fn is_a_repository(at: &Path) -> bool {
    let is_dir = at.symlink_metadata().is_ok_and(|meta| meta.is_dir());
    is_dir && !matches!(metadata_of(&store_path_in(at)), Ok(None))
}

fn is_empty(folder: &Path) -> bool {
    folder
        .read_dir()
        .is_ok_and(|mut in_it| in_it.next().is_none())
}

fn status(
    dir: &Path,
    found: &mut BTreeMap<String, PathTexts>,
) -> Result<BTreeMap<String, Compared>, VcsError> {
    let args = [
        "status",
        "--porcelain=v2",
        "-z",
        "--no-renames",
        "--untracked-files=all",
        "--ignored=matching",
        // Its own files are its own checkout's to tell.
        "--ignore-submodules=dirty",
    ];
    let printed = whole_status(&args, dir)?;
    let mut compared = BTreeMap::new();
    for record in printed.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let unread = || failed(&args, dir, &String::from_utf8_lossy(record));
        let fields = |n| -> Vec<&[u8]> { record.splitn(n, |b| *b == b' ').collect() };
        let path_at = |path: &[u8]| {
            let path = String::from_utf8_lossy(path);
            path.strip_suffix('/').unwrap_or(&path).to_owned()
        };
        let mode = |mode: &[u8]| {
            let mode = String::from_utf8_lossy(mode).into_owned();
            Some(mode).filter(|mode| mode != "000000")
        };
        match record[0] {
            b'1' => {
                let [_, xy, _, head, next, file, head_id, next_id, path] = fields(9)[..] else {
                    return Err(unread());
                };
                let changed = Compared {
                    hidden: false,
                    left_out: false,
                    committed: Entry::new(head, head_id),
                    moved_to: None,
                    next: Entry::new(next, next_id).map_or(Next::Nothing, Next::Version),
                    mode: mode(file),
                    // It says modified of a file whose lines alone end otherwise.
                    file_is_next: (xy.get(1) == Some(&b'.')).then_some(true),
                };
                compared.insert(path_at(path), changed);
            }
            b'u' => {
                let [_, _, _, _, _, _, file, _, _, _, path] = fields(11)[..] else {
                    return Err(unread());
                };
                let conflicted = Compared {
                    hidden: false,
                    left_out: false,
                    committed: None,
                    moved_to: None,
                    next: Next::Unsettled,
                    mode: mode(file),
                    file_is_next: None,
                };
                compared.insert(path_at(path), conflicted);
            }
            b'?' if record.ends_with(b"/") => {
                found.insert(
                    path_at(&record[2..]),
                    PathTexts::Repository {
                        in_a_files_place: false,
                    },
                );
            }
            b'?' => {
                // A path only taken out of the index has a record of its own too.
                let path = path_at(&record[2..]);
                compared.entry(path).or_insert_with(Compared::untracked);
            }
            b'!' if record.ends_with(b"/") && is_empty(&dir.join(path_at(&record[2..]))) => {}
            b'!' => {
                let ignored = PathTexts::Ignored { tool_output: false };
                found.insert(path_at(&record[2..]), ignored);
            }
            _ => return Err(unread()),
        }
    }
    Ok(compared)
}

/// What stands at a path, with what git would store of it where that decides
/// which recorded version it is.
struct OnDisk {
    text: Text,
    /// The digest of the very bytes, where [`Digest::of`] passes over how lines
    /// end.
    exact: Digest,
    stored_as: Option<String>,
}

fn texts_of(
    dir: &Path,
    compared: BTreeMap<String, Compared>,
) -> Result<BTreeMap<String, PathTexts>, VcsError> {
    let mut on_disk: BTreeMap<&str, Result<Option<OnDisk>, String>> = BTreeMap::new();
    let mut settings = Settings::default();
    for (path, at) in &compared {
        on_disk.insert(path, read_at(dir, path, at, &mut settings));
    }
    store_ids(dir, &compared, &mut on_disk)?;
    let is_file = |path: &str, entry: &Entry, is_known: Option<bool>| {
        let Some(Ok(Some(file))) = on_disk.get(path) else {
            return false;
        };
        is_known.unwrap_or_else(|| {
            file.text.kind == entry.kind() && file.stored_as.as_ref() == Some(&entry.id)
        })
    };
    let mut wanted: BTreeSet<&str> = BTreeSet::new();
    for (path, at) in &compared {
        for (entry, is_known) in at.recorded() {
            if entry.kind() != TextKind::Submodule && !is_file(path, entry, is_known) {
                wanted.insert(&entry.id);
            }
        }
    }
    let contents = contents_of(dir, &wanted)?;
    let is_as_moved = |path: &str, at: &Compared| {
        let commits_have = [Some(&at.committed), at.moved_to.as_ref()].into_iter();
        let mut commits_have = commits_have.flatten();
        let staged = match &at.next {
            Next::Nothing => commits_have.clone().any(Option::is_none),
            Next::Version(next) => commits_have.clone().any(|e| e.as_ref() == Some(next)),
            Next::Unsettled => false,
        };
        let file = match &on_disk[path] {
            Ok(None) if !at.left_out => commits_have.any(Option::is_none),
            Ok(None) => true,
            Ok(Some(_)) => commits_have
                .flatten()
                .any(|entry| is_file(path, entry, at.is_file(entry))),
            Err(_) => false,
        };
        at.moved_to.is_some() && staged && file
    };
    let texts = compared.iter().filter_map(|(path, at)| {
        if is_as_moved(path, at) {
            return None;
        }
        let read = match &on_disk[path.as_str()] {
            Ok(read) => read.as_ref(),
            Err(why) => return Some((path.clone(), PathTexts::CouldNotRead(why.clone()))),
        };
        let recorded = |entry: &Entry, is_known| match (entry.kind(), read) {
            (_, Some(file)) if is_file(path, entry, is_known) => Ok(file.text.clone()),
            (kind @ TextKind::Submodule, _) => Ok(Text {
                kind,
                digest: Digest::recorded(entry.id.clone()),
            }),
            (kind, _) => match contents.get(entry.id.as_str()) {
                Some(Some(digest)) => Ok(Text {
                    kind,
                    digest: digest.clone(),
                }),
                _ => Err("this clone lacks the text git records for it".to_owned()),
            },
        };
        let committed = at
            .committed
            .as_ref()
            .map(|entry| recorded(entry, at.is_file(entry)))
            .transpose();
        let staged = match &at.next {
            Next::Nothing => Ok(Staged::Nothing),
            Next::Unsettled => Ok(Staged::Unsettled),
            Next::Version(entry) => recorded(entry, at.file_is_next).map(Staged::Text),
        };
        let (committed, staged) = match (committed, staged) {
            (Ok(committed), Ok(staged)) => (committed, staged),
            (Err(why), _) | (_, Err(why)) => {
                return Some((path.clone(), PathTexts::CouldNotRead(why)))
            }
        };
        let mut file = match (at.left_out, &staged) {
            (true, Staged::Text(staged)) => Some(staged.clone()),
            _ => read.map(|file| file.text.clone()),
        };
        if let (Some(read), Some(text)) = (read, &mut file) {
            let differs_by_line_ends = |text: &Text| {
                at.recorded().any(|(entry, is_known)| {
                    !is_file(path, entry, is_known)
                        && recorded(entry, is_known).is_ok_and(|recorded| recorded == *text)
                })
            };
            if differs_by_line_ends(text) {
                text.digest = read.exact.clone();
            }
        }
        let is_as_committed = file == committed
            && match &staged {
                Staged::Nothing => committed.is_none(),
                Staged::Text(staged) => Some(staged) == committed.as_ref(),
                Staged::Unsettled => false,
            };
        let versions = Parts::Whole(Versions {
            committed,
            staged,
            file,
        });
        let hidden = at.hidden;
        (!is_as_committed).then(|| (path.clone(), PathTexts::Compared { hidden, versions }))
    });
    Ok(texts.collect())
}

impl Compared {
    fn is_a_submodule(&self) -> bool {
        let recorded = self.next().or(self.committed.as_ref());
        recorded.is_some_and(|entry| entry.kind() == TextKind::Submodule)
    }

    /// Whether the file is what `entry` records, as far as git said.
    fn is_file(&self, entry: &Entry) -> Option<bool> {
        match self.next() {
            Some(next) if next == entry => self.file_is_next,
            Some(_) if self.file_is_next == Some(true) => Some(false),
            _ => None,
        }
    }

    fn recorded(&self) -> impl Iterator<Item = (&Entry, Option<bool>)> {
        let of_commits = self.committed.iter().chain(self.moved_to.iter().flatten());
        of_commits
            .chain(self.next())
            .map(|entry| (entry, self.is_file(entry)))
    }
}

/// How git reads files here, asked once and only for a path its status passes
/// over.
#[derive(Default)]
struct Settings {
    exec_bits: Option<bool>,
    links: Option<bool>,
}

fn setting(slot: &mut Option<bool>, key: &str, dir: &Path) -> Result<bool, String> {
    if let Some(known) = slot {
        return Ok(*known);
    }
    let args = ["config", "--type=bool", "--default=true", "--get", key];
    let printed = answered(&args, dir).map_err(|e| format!("{e:#}"))?;
    Ok(*slot.insert(printed.trim_ascii() == b"true"))
}

fn read_at(
    dir: &Path,
    path: &str,
    at: &Compared,
    settings: &mut Settings,
) -> Result<Option<OnDisk>, String> {
    if path.contains(char::REPLACEMENT_CHARACTER) {
        return Err("its name is not UTF-8".to_owned());
    }
    let full = dir.join(path);
    let why = |e: std::io::Error| format!("{e:#}");
    let meta = match full.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if is_absent(&e) => return Ok(None),
        Err(e) => return Err(why(e)),
    };
    let recorded = at.next().or(at.committed.as_ref()).map(Entry::kind);
    if meta.is_dir() {
        return match recorded {
            Some(TextKind::Submodule) => submodule_at(&full, at),
            _ => Ok(None),
        };
    }
    let of = |kind, (digest, exact)| OnDisk {
        text: Text { kind, digest },
        exact,
        stored_as: None,
    };
    if meta.is_symlink() {
        let to = std::fs::read_link(&full).map_err(why)?;
        let mut to = to.as_os_str().as_encoded_bytes();
        let read = Digest::of_all(&mut to).map_err(why)?;
        return Ok(Some(of(TextKind::Link, read)));
    }
    let mut file = std::fs::File::open(&full).map_err(why)?;
    let read = Digest::of_all(&mut file).map_err(why)?;
    let kind = match (&at.mode, recorded) {
        (Some(mode), _) => kind_of(mode),
        (None, Some(TextKind::Link)) if !setting(&mut settings.links, "core.symlinks", dir)? => {
            TextKind::Link
        }
        (None, Some(kind @ (TextKind::File | TextKind::Program)))
            if !setting(&mut settings.exec_bits, "core.fileMode", dir)? =>
        {
            kind
        }
        _ if super::executable_bit_matches(&meta, true) && cfg!(unix) => TextKind::Program,
        _ => TextKind::File,
    };
    Ok(Some(of(kind, read)))
}

/// A submodule nobody checked out is as its parent records it, and one whose
/// branch was moved from under its files is where those stand.
fn submodule_at(full: &Path, at: &Compared) -> Result<Option<OnDisk>, String> {
    let of = |id: String| {
        let digest = Digest::recorded(id.clone());
        OnDisk {
            text: Text {
                kind: TextKind::Submodule,
                digest: digest.clone(),
            },
            exact: digest,
            stored_as: Some(id),
        }
    };
    match metadata_of(&store_path_in(full)) {
        Ok(Some(_)) => {
            let moved = stores::branch_moved(full).ok();
            if let Some(files_at) = moved.as_ref().and_then(BranchMoved::files_go_along) {
                return Ok(Some(of(files_at.as_str().to_owned())));
            }
            answered(&["rev-parse", "--verify", "HEAD"], full)
                .map(|id| Some(of(String::from_utf8_lossy(&id).trim().to_owned())))
                .map_err(|e| format!("{e:#}"))
        }
        Ok(None) => Ok(at.next().map(|entry| of(entry.id.clone()))),
        Err(e) => Err(format!("{e:#}")),
    }
}

/// Ask git what it would store of each file that git's status didn't compare
/// with every version recorded.
fn store_ids(
    dir: &Path,
    compared: &BTreeMap<String, Compared>,
    on_disk: &mut BTreeMap<&str, Result<Option<OnDisk>, String>>,
) -> Result<(), VcsError> {
    let mut files: Vec<&str> = Vec::new();
    let mut links: Vec<&mut OnDisk> = Vec::new();
    let mut link_ids = BTreeSet::new();
    for (path, read) in on_disk.iter_mut() {
        let at = &compared[*path];
        let Ok(Some(read)) = read else { continue };
        if at.recorded().all(|(_, is_known)| is_known.is_some()) {
            continue;
        }
        match read.text.kind {
            TextKind::File | TextKind::Program => files.push(path),
            TextKind::Link => {
                link_ids.extend(at.recorded().map(|(entry, _)| entry.id.as_str()));
                links.push(read);
            }
            TextKind::Submodule | TextKind::Conflicted => {}
        }
    }
    let recorded = contents_of(dir, &link_ids)?;
    for read in links {
        read.stored_as = recorded
            .iter()
            .find(|(_, digest)| digest.as_ref() == Some(&read.text.digest))
            .map(|(id, _)| (*id).to_owned());
    }
    for (path, id) in files.iter().zip(ids_of(dir, &files)?) {
        let read = on_disk.get_mut(path).expect("each was read above");
        match (id, read) {
            (Ok(id), Ok(Some(read))) => read.stored_as = Some(id),
            (Err(why), read) => *read = Err(why),
            (Ok(_), _) => {}
        }
    }
    Ok(())
}

/// What git would store each file as. It ends at the first it can't tell,
/// where a filter it needs is missing, so it's asked again for those after it.
fn ids_of(dir: &Path, paths: &[&str]) -> Result<Vec<Result<String, String>>, VcsError> {
    let args = ["hash-object", "--stdin-paths"];
    let mut ids: Vec<Result<String, String>> = Vec::new();
    while ids.len() < paths.len() {
        let lines = paths[ids.len()..].iter();
        let asked: String = lines
            .map(|path| as_stdin_path_line(path).into_owned() + "\n")
            .collect();
        let out = output(&args, dir, asked.as_bytes())?;
        let printed = String::from_utf8_lossy(&out.printed);
        ids.extend(printed.lines().map(|id| Ok(id.to_owned())));
        if out.status.success() && ids.len() != paths.len() {
            return Err(failed(&args, dir, "it left a file out"));
        }
        if !out.status.success() {
            ids.push(Err(String::from_utf8_lossy(&out.stderr).trim().to_owned()));
        }
    }
    Ok(ids)
}

/// The digest of each object's content, `None` for one the store lacks.
fn contents_of<'a>(
    dir: &Path,
    ids: &BTreeSet<&'a str>,
) -> Result<HashMap<&'a str, Option<Digest>>, VcsError> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let names: Vec<&str> = ids.iter().copied().collect();
    let digests = objects(dir, &names, |_, content| Ok(Digest::of_all(content)?.0))?;
    Ok(names.into_iter().zip(digests).collect())
}

/// What `read` makes of the id and the content of each object, `None` for one
/// the store lacks.
pub(super) fn objects<T>(
    dir: &Path,
    names: &[&str],
    mut read: impl FnMut(&str, &mut dyn Read) -> std::io::Result<T>,
) -> Result<Vec<Option<T>>, VcsError> {
    let args = ["cat-file", "--batch"];
    let asked: String = names.iter().map(|name| format!("{name}\n")).collect();
    let out = run(&args, dir, asked.as_bytes(), |stdout| {
        let each = names.iter().map(|_| next_object(stdout, &mut read));
        Ok(each.collect::<std::io::Result<_>>())
    })?;
    match out.status.success() {
        true => out
            .printed
            .map_err(|e| failed(&args, dir, &format!("{e:#}"))),
        false => Err(failed(&args, dir, &String::from_utf8_lossy(&out.stderr))),
    }
}

fn recorded_of_each(
    dir: &Path,
    paths: &[&str],
    files_at: Option<&CommitId>,
) -> Result<Vec<Recorded>, VcsError> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let committed_in = files_at.map_or("HEAD", CommitId::as_str);
    let mut names = vec!["HEAD^{commit}".to_owned()];
    names.extend(
        paths
            .iter()
            .flat_map(|path| [format!("{committed_in}:{path}"), format!(":0:{path}")]),
    );
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let read = objects(dir, &names, |id, content| {
        let mut text = Vec::new();
        content.read_to_end(&mut text)?;
        Ok((id.to_owned(), text))
    })?;
    let mut read = read.into_iter();
    let commit = read.next().flatten();
    let commit = commit.map(|(id, _)| CommitId::parse(&id)).transpose();
    let commit = commit.map_err(|e| VcsError::unreadable(dir, format!("{e:#}")))?;
    let mut text = || read.next().flatten().map(|(_, text)| text);
    let of_each = paths.iter().map(|_| Recorded {
        commit: commit.clone(),
        committed: text(),
        next: text(),
    });
    Ok(of_each.collect())
}

/// The next object `cat-file --batch` prints.
fn next_object<T>(
    stdout: &mut dyn BufRead,
    read: &mut impl FnMut(&str, &mut dyn Read) -> std::io::Result<T>,
) -> std::io::Result<Option<T>> {
    let mut header = String::new();
    stdout.read_line(&mut header)?;
    if header.ends_with(" missing\n") {
        return Ok(None);
    }
    let mut fields = header.trim_end().split(' ');
    let id = fields.next().unwrap_or_default();
    let size = fields.nth(1);
    let size: u64 = size.and_then(|size| size.parse().ok()).ok_or_else(|| {
        let why = format!("an object is printed as {header:?}");
        std::io::Error::new(ErrorKind::InvalidData, why)
    })?;
    let mut content = stdout.take(size);
    let made = read(id, &mut content)?;
    if content.limit() > 0 {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    stdout.read_exact(&mut [0])?;
    Ok(Some(made))
}

fn store_holds(store: &Path, mut view: StoreView) -> Result<StoreHolds, VcsError> {
    let handle = super::handle::open_store(store)?;
    let common_dir = handle.shared_dir().to_path_buf();
    let standing = branches::standing_in(&common_dir, &view.checkouts)?;
    if standing.iter().any(|one| one.listed.is_err()) {
        // One that came since, or that git is writing still, which this waits for.
        view = handle.view()?;
    }
    if let Some(why) = &view.left_out {
        return Err(VcsError::unreadable(store, why.clone()));
    }
    view.others.retain(|name, _| !is_of_one_checkout(name));
    let checkouts = branches::standing_in(&common_dir, &view.checkouts)?.into_iter();
    let checkouts = checkouts
        .map(|one| CheckoutHolds {
            tips: one.listed.clone().and_then(|listed| {
                tips_of(listed, &one.private_dir, &common_dir).map_err(|e| format!("{e:#}"))
            }),
            branches: one.branches(),
            bisects: branches::bisects_in(&one.private_dir),
            dir: one.dir,
        })
        .collect();
    Ok(StoreHolds {
        checkouts,
        set_aside: set_aside(&common_dir, view.others.contains_key(STASH))?,
        view,
    })
}

/// The folder of the store's own files where its settings name one. Git takes that from
/// the store's own settings alone, and from what they include.
fn work_tree_set(common_dir: &Path) -> Result<Option<PathBuf>, VcsError> {
    let settings = bytes_of(&common_dir.join("config"))?.unwrap_or_default();
    let settings = String::from_utf8_lossy(&settings).to_ascii_lowercase();
    if !["worktree", "include"]
        .iter()
        .any(|of| settings.contains(of))
    {
        return Ok(None);
    }
    let args = [
        "config",
        "--type=path",
        "--default=",
        "--get",
        "core.worktree",
    ];
    let set = answered(&args, common_dir)?;
    let set = String::from_utf8_lossy(set.trim_ascii());
    Ok((!set.is_empty()).then(|| resolved(&common_dir.join(printed_path(set)))))
}

const STASH: &str = "refs/stash";

fn held(kind: HeldKind, name: &str) -> HeldAlone {
    let name = name.to_owned();
    HeldAlone { kind, name }
}

fn is_of_one_checkout(name: &str) -> bool {
    let own = ["refs/bisect/", "refs/worktree/", "refs/rewritten/"];
    own.iter().any(|prefix| name.starts_with(prefix))
}

pub(super) fn every_folder_reads(folder: &Path) -> Result<(), VcsError> {
    for entry in entries_of(folder)? {
        let path = entry.path();
        if entry.metadata().map_err(read_failed(&path))?.is_dir() {
            every_folder_reads(&path)?;
        }
    }
    Ok(())
}

fn ids_logged(log: &Path) -> Result<Vec<CommitId>, VcsError> {
    // One that stands and doesn't read has no entry below.
    bytes_of(log)?;
    let entries = view::logged_newest_first(log).into_iter();
    Ok(entries.filter_map(|entry| entry.to).collect())
}

fn set_aside(common_dir: &Path, any: bool) -> Result<Vec<CommitId>, VcsError> {
    if !any {
        return Ok(Vec::new());
    }
    let log = common_dir.join("logs").join(STASH);
    if !is_reftable(common_dir) {
        return ids_logged(&log);
    }
    let args = [
        "log",
        "-g",
        "--no-show-signature",
        "--format=%H",
        STASH,
        "--",
    ];
    let printed = answered(&args, common_dir)?;
    String::from_utf8_lossy(&printed)
        .lines()
        .map(|id| CommitId::parse(id).map_err(|e| failed(&args, common_dir, &format!("{e:#}"))))
        .collect()
}

/// What only this checkout's own git directory names: the commit it stands on
/// while on no branch, where an operation stopped in it began, the edits that
/// one put aside, and its own refs. `checkout` is `None` for a store without
/// one.
fn tips_of(
    checkout: Option<&Registered>,
    private_dir: &Path,
    common_dir: &Path,
) -> Result<Vec<(HeldAlone, CommitId)>, VcsError> {
    let began = |what| held(HeldKind::Other, what);
    let edits = held(HeldKind::SetAsideEdits, "");
    let named = [
        ("rebase-merge/orig-head", began("where its rebase began")),
        ("rebase-apply/orig-head", began("where its rebase began")),
        ("BISECT_START", began("where its bisect began")),
        ("rebase-merge/autostash", edits.clone()),
        ("rebase-apply/autostash", edits.clone()),
        ("MERGE_AUTOSTASH", edits),
    ];
    let mut tips = Vec::new();
    if let Some(checkout) = checkout {
        // By its file, which may have been written since it was listed.
        let written = clone_at::head_written(private_dir, common_dir)?;
        let lone = |at: &CommitId| (held(HeldKind::CheckedOut, at.short()), at.clone());
        match (&written, &checkout.at, &checkout.holds) {
            (Some(clone_at::HeadWritten::Lone(at)), ..) => tips.push(lone(at)),
            (Some(clone_at::HeadWritten::On(..)), ..) => {}
            (None, Some(at), _) => tips.push(lone(at)),
            (None, None, Some(_)) => {}
            (None, None, None) => {
                return Err(VcsError::unreadable(&checkout.dir, "its HEAD doesn't read"))
            }
        }
    }
    for (file, held) in named {
        let path = private_dir.join(file);
        let Some(text) = text_of(&path)? else {
            continue;
        };
        match CommitId::parse(text.trim()) {
            Ok(commit) => tips.push((held, commit)),
            // A bisect begun on a branch names that branch.
            Err(_) if file == "BISECT_START" => {}
            Err(e) => return Err(VcsError::unreadable(path, format!("{e:#}"))),
        }
    }
    let refs = private_dir.join("refs");
    every_folder_reads(&refs)?;
    let args = [
        "for-each-ref",
        "--format=%(objectname) %(refname)",
        "refs/bisect",
        "refs/worktree",
        "refs/rewritten",
    ];
    // Git packs none of these, so in files each has its folder.
    let has = |own: &str| !matches!(metadata_of(&refs.join(own)), Ok(None));
    if !is_reftable(common_dir) && !["bisect", "worktree", "rewritten"].into_iter().any(has) {
        return Ok(tips);
    }
    for line in String::from_utf8_lossy(&every_ref(&args, private_dir)?).lines() {
        let unread = || failed(&args, private_dir, line);
        let (id, name) = line.split_once(' ').ok_or_else(unread)?;
        let commit = CommitId::parse(id).map_err(|_| unread())?;
        tips.push((held(HeldKind::OfOneCheckout, name), commit));
    }
    Ok(tips)
}

#[cfg(test)]
mod tests {
    use super::super::bracket;
    use super::*;
    use crate::vcs::Operation;

    #[test]
    fn a_write_of_rwvs_that_was_cut_short_is_told_as_stopped() {
        let dir = crate::tempdir().unwrap();
        let init = ["init", "-q", "--initial-branch=main"];
        git_command()
            .args(init)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(checkout_state(dir.path(), None).unwrap().0.stopped, None);

        let private_dir = dir.path().join(".git");
        let start = bracket::Standpoint {
            on: None,
            tip: None,
        };
        let at = CommitId::parse(&"0".repeat(40)).unwrap();
        for (operation, of_the_checkout) in [
            (Operation::Advance, false),
            (Operation::RemoveCheckout, true),
        ] {
            let intent = bracket::Intent::Detach { at: at.clone() };
            let mut cut_short = bracket::Marker::new(operation, None, start.clone(), intent);
            cut_short.holder = "pid 4294967295 host nowhere".to_owned();
            bracket::write_marker(&private_dir, &cut_short, false).unwrap();
            let stopped = checkout_state(dir.path(), None).unwrap().0;
            let stopped = stopped.stopped.unwrap();
            let of_rwvs = (StoppedKind::Other, StartedBy::Rwv);
            assert_eq!((stopped.operation, stopped.started_by), of_rwvs);
            assert_eq!(stopped.is_of_the_checkout, of_the_checkout);
        }
    }
}
