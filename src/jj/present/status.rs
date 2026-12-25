//! What `git status` would say, read in-process: staged against HEAD, files
//! against staged, untracked files, unmerged paths and why.

use super::filters::Converter;
use super::names::Names;
use super::{blobs, head, index, sparse};
use crate::jj::{failed, gix_at, oid, OrFailed};
use crate::vcs::{
    CommitId, ConflictKind, Edit, EditKind, Held, HeldWhy, NotCompared, UncomparedPaths, VcsError,
};
use crate::workspace::quoted;
use gix::bstr::ByteSlice;
use gix::index::entry::{Flags, Mode, Stage};
use gix::submodule::config::Ignore;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Default, Clone, Copy)]
struct Differs {
    next_commit: Option<Way>,
    file: Option<Way>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Changed,
    Added,
    Removed,
}

/// The command that shows what `commit` has at `paths`.
pub(in crate::jj) fn command_showing(commit: &CommitId, paths: &[String]) -> String {
    let paths = paths.iter().map(|path| quoted(Path::new(path)));
    let paths: Vec<String> = paths.collect();
    format!("git show {} -- {}", commit.short(), paths.join(" "))
}

pub(in crate::jj) fn edits(
    repo: &gix::Repository,
    head: Option<&CommitId>,
    replaying: bool,
) -> Result<Vec<Edit>, VcsError> {
    let state = index::open(repo)?;
    let staged = index::staged(&state);
    let unmerged = index::unmerged(&state);
    let mut found: BTreeMap<String, Differs> = BTreeMap::new();
    for (path, way) in staged_against(repo, head, &state, &staged)? {
        if !unmerged.contains_key(&path) {
            found.entry(path).or_default().next_commit = Some(way);
        }
    }
    for entry in state.entries() {
        if entry.flags.contains(Flags::INTENT_TO_ADD) {
            let path = entry.path(&state).to_string();
            let differs = found.entry(path).or_default();
            differs.next_commit = None;
            differs.file = Some(Way::Added);
        }
    }
    let mut untracked = Vec::new();
    let against_index = files_against_index(repo, &state)?;
    let top = repo.workdir().expect("a checkout has files");
    let names = against_index
        .iter()
        .any(|(_, way)| way.is_some())
        .then(|| Names::new(top, staged.keys()));
    let shadowed = |path: &str| names.as_ref().is_some_and(|names| names.is_shadowed(path));
    for (path, way) in against_index {
        match way {
            None => untracked.push(path),
            Some(_) if shadowed(&path) => {}
            Some(way) if !unmerged.contains_key(&path) => {
                let file = &mut found.entry(path).or_default().file;
                *file = file.or(Some(way));
            }
            Some(_) => {}
        }
    }
    untracked.sort();
    let mut edits: Vec<Edit> = found
        .into_iter()
        .map(|(path, differs)| Edit {
            path,
            kind: match (differs.next_commit, differs.file) {
                (Some(Way::Added), _) | (_, Some(Way::Added)) => EditKind::Added,
                (Some(Way::Removed), _) | (_, Some(Way::Removed)) => EditKind::Removed,
                _ => EditKind::Changed,
            },
            next_commit: differs.next_commit.is_some(),
            file: differs.file.is_some(),
            marker_lines: Vec::new(),
        })
        .collect();
    edits.extend(unmerged.iter().map(|(path, stages)| Edit {
        path: path.clone(),
        kind: EditKind::Unresolved(conflict(stages, replaying)),
        next_commit: true,
        file: true,
        marker_lines: Vec::new(),
    }));
    edits.extend(untracked.into_iter().map(|path| Edit {
        path,
        kind: EditKind::Untracked,
        next_commit: false,
        file: true,
        marker_lines: Vec::new(),
    }));
    for (path, why) in not_compared(repo, &state) {
        if !edits.iter().any(|e| e.path == path) {
            edits.push(Edit {
                path,
                kind: EditKind::NotCompared(why),
                next_commit: false,
                file: false,
                marker_lines: Vec::new(),
            });
        }
    }
    Ok(edits)
}

/// Each path at which `staged`, what `state` holds, differs from `head`.
fn staged_against(
    repo: &gix::Repository,
    head: Option<&CommitId>,
    state: &gix::index::File,
    staged: &index::Entries,
) -> Result<Vec<(String, Way)>, VcsError> {
    let head = blobs::tree_or_empty(repo, head)?;
    let differing = index::staged_over(repo, state, staged, head)?.into_iter();
    Ok(differing
        .map(|(path, committed, staged)| {
            let way = match (committed.is_some(), staged.is_some()) {
                (false, _) => Way::Added,
                (_, false) => Way::Removed,
                _ => Way::Changed,
            };
            (path, way)
        })
        .collect())
}

/// As many threads as git takes to look at `entries` files: starting more
/// takes longer than looking.
fn threads_for(entries: usize) -> usize {
    const FILES_A_THREAD_IS_WORTH: usize = 500;
    let cores = std::thread::available_parallelism().map_or(1, Into::into);
    (entries / FILES_A_THREAD_IS_WORTH).clamp(1, cores)
}

/// Each path whose file differs from its entry, and each untracked file
/// (`None`).
fn files_against_index(
    repo: &gix::Repository,
    state: &gix::index::File,
) -> Result<Vec<(String, Option<Way>)>, VcsError> {
    use gix::status::index_worktree::Item;
    use gix::status::plumbing::index_as_worktree::{Change, EntryStatus};
    let mut converter = Converter::beside(repo, state)?;
    let mut misread = Vec::new();
    for entry in state.entries() {
        let path = entry.path(state).to_string();
        if matches!(entry.mode, Mode::FILE | Mode::FILE_EXECUTABLE)
            && converter.gix_misreads(&path)?
        {
            misread.push((path, entry));
        }
    }
    let others = misread
        .iter()
        .map(|(path, _)| format!(":(top,exclude,literal){path}").into())
        .collect::<Vec<_>>();
    // gix walks for no untracked file where `status.showUntrackedFiles` is `no`,
    // unless it is given the walk again.
    let directories = repo.dirwalk_options().or_failed("read the checkout")?;
    let walk = repo
        .status(gix::progress::Discard)
        .or_failed("read the checkout")?
        .index(state.clone().into())
        .index_worktree_options_mut(|options| {
            options.thread_limit = Some(threads_for(state.entries().len()));
            options.dirwalk_options = Some(directories);
        })
        .untracked_files(gix::status::UntrackedFiles::Files)
        .index_worktree_submodules(gix::status::Submodule::Given {
            ignore: Ignore::All,
            check_dirty: true,
        })
        .index_worktree_rewrites(None)
        .into_index_worktree_iter(others)
        .or_failed("read the checkout")?;
    let mut found = changed_submodules(repo, state)?;
    for (path, entry) in misread {
        let unread = Flags::SKIP_WORKTREE | Flags::ASSUME_VALID | Flags::INTENT_TO_ADD;
        if entry.stage() == Stage::Unconflicted && !entry.flags.intersects(unread) {
            found.extend(
                converter
                    .edited(&path, entry)?
                    .map(|gone| match gone {
                        true => Way::Removed,
                        false => Way::Changed,
                    })
                    .map(|way| (path, Some(way))),
            );
        }
    }
    for item in walk {
        match item.or_failed("read the checkout")? {
            Item::Modification {
                rela_path, status, ..
            } => {
                let way = match status {
                    EntryStatus::Change(Change::Removed) => Way::Removed,
                    EntryStatus::Change(_) => Way::Changed,
                    EntryStatus::Conflict { .. }
                    | EntryStatus::NeedsUpdate(_)
                    | EntryStatus::IntentToAdd => continue,
                };
                found.push((rela_path.to_string(), Some(way)));
            }
            Item::DirectoryContents { entry, .. } => {
                if entry.status == gix::dir::entry::Status::Untracked {
                    found.push((entry.rela_path.to_string(), None));
                }
            }
            Item::Rewrite { .. } => {}
        }
    }
    Ok(found)
}

/// Each submodule git calls changed: its own `ignore`, before
/// `diff.ignoreSubmodules`, says what counts. gix asks the two the other way
/// round, and passes over a submodule that `.gitmodules` does not list.
fn changed_submodules(
    repo: &gix::Repository,
    state: &gix::index::File,
) -> Result<Vec<(String, Option<Way>)>, VcsError> {
    const WHAT: &str = "read the submodules";
    let is_compared = |entry: &&gix::index::Entry| {
        entry.mode == Mode::COMMIT
            && entry.stage() == Stage::Unconflicted
            && !entry
                .flags
                .intersects(Flags::SKIP_WORKTREE | Flags::ASSUME_VALID)
    };
    let mut entries = state.entries().iter().filter(is_compared).peekable();
    if entries.peek().is_none() {
        return Ok(Vec::new());
    }
    let mut own = BTreeMap::new();
    for listed in repo.submodules().or_failed(WHAT)?.into_iter().flatten() {
        if let (Ok(path), Ok(Some(ignore))) = (listed.path(), listed.ignore()) {
            own.insert(path.to_string(), ignore);
        }
    }
    let of_all = repo
        .config_snapshot()
        .string("diff.ignoreSubmodules")
        .and_then(|ignore| Ignore::try_from(ignore.as_bstr()).ok())
        .unwrap_or_default();
    let top = repo.workdir().expect("a checkout has files");
    let mut found = Vec::new();
    for entry in entries {
        let path = entry.path(state).to_string();
        let ignore = own.get(&path).copied().unwrap_or(of_all);
        let at = top.join(&path);
        let stands = at.join(".git").exists() && index::cut_off_by(top, &path).is_none();
        if ignore != Ignore::All && stands && is_submodule_changed(&at, entry.id, ignore)? {
            found.push((path, Some(Way::Changed)));
        }
    }
    Ok(found)
}

fn is_submodule_changed(
    at: &Path,
    recorded: gix::ObjectId,
    ignore: Ignore,
) -> Result<bool, VcsError> {
    let submodule = gix_at(at)?;
    let on = head::on(&submodule)?;
    if on.commit().is_some_and(|commit| oid(commit) != recorded) {
        return Ok(true);
    }
    if ignore == Ignore::Dirty {
        return Ok(false);
    }
    let shows_untracked = ignore != Ignore::Untracked
        && submodule
            .config_snapshot()
            .boolean("status.showUntrackedFiles")
            != Some(false);
    let edits = edits(&submodule, on.commit(), false)?;
    Ok(edits.iter().any(|edit| match edit.kind {
        EditKind::Untracked => shows_untracked,
        EditKind::NotCompared(_) => false,
        _ => true,
    }))
}

pub(in crate::jj) fn conflict(stages: &index::Stages, replaying: bool) -> ConflictKind {
    if stages
        .iter()
        .flatten()
        .any(|(mode, _)| *mode == Mode::COMMIT)
    {
        return ConflictKind::Nested;
    }
    let turned = |head: ConflictKind, other: ConflictKind| if replaying { other } else { head };
    match stages.each_ref().map(Option::is_some) {
        [false, true, true] => ConflictKind::AddedBoth,
        [true, false, true] => turned(ConflictKind::DeletedByYou, ConflictKind::DeletedByIncoming),
        [true, true, false] => turned(ConflictKind::DeletedByIncoming, ConflictKind::DeletedByYou),
        [true, false, false] => ConflictKind::DeletedBoth,
        [false, true, false] => turned(ConflictKind::AddedByYou, ConflictKind::AddedByIncoming),
        [false, false, true] => turned(ConflictKind::AddedByIncoming, ConflictKind::AddedByYou),
        _ => ConflictKind::Content,
    }
}

fn not_compared(repo: &gix::Repository, state: &gix::index::File) -> Vec<(String, NotCompared)> {
    let top = repo.workdir().expect("a checkout has files");
    state
        .entries()
        .iter()
        .filter_map(|e| {
            let path = e.path(state).to_string();
            if e.flags.contains(Flags::SKIP_WORKTREE) {
                return top
                    .join(&path)
                    .symlink_metadata()
                    .is_ok()
                    .then_some((path, NotCompared::Skipped));
            }
            e.flags
                .contains(Flags::ASSUME_VALID)
                .then_some((path, NotCompared::Assumed))
        })
        .collect()
}

/// The lines of each staged file, not in HEAD's, that a conflict left.
pub(in crate::jj) fn marker_lines(
    repo: &gix::Repository,
    head: Option<&CommitId>,
    edits: &mut [Edit],
) -> Result<(), VcsError> {
    let staged = index::staged(&index::open(repo)?);
    let head = head.map(|head| blobs::tree_of(repo, head)).transpose()?;
    let paths = || edits.iter().filter(|e| e.next_commit).map(|e| &e.path);
    let mut committed = index::Entries::new();
    for path in paths() {
        index::set(&mut committed, path, blobs::version_at(repo, head, path)?);
    }
    let mut found = markers_brought(repo, &committed, &staged, paths())?;
    for edit in edits {
        edit.marker_lines = found.remove(&edit.path).unwrap_or_default();
    }
    Ok(())
}

/// The lines a conflict left in the files of `now` at `paths`, less those that
/// `before` has there.
pub(in crate::jj) fn markers_brought<'p>(
    repo: &gix::Repository,
    before: &index::Entries,
    now: &index::Entries,
    paths: impl IntoIterator<Item = &'p String>,
) -> Result<BTreeMap<String, Vec<u32>>, VcsError> {
    let top = repo.workdir().expect("a checkout has files");
    let mut converter = Converter::of_checkout(repo)?;
    let never_fetched = |id: gix::ObjectId| !repo.has_object(id) && blobs::is_partial(repo);
    let mut found = BTreeMap::new();
    for path in paths {
        let Some((mode, id)) = now.get(path) else {
            continue;
        };
        if *mode == Mode::COMMIT || never_fetched(*id) {
            continue;
        }
        let old = match before.get(path) {
            Some((_, id)) if !never_fetched(*id) => index::text(repo, *id)?,
            _ => Vec::new(),
        };
        let had: BTreeSet<&[u8]> = old.lines().collect();
        // What a filter stores need not hold the lines the operator wrote.
        let on_disk = *mode != Mode::SYMLINK && converter.runs_a_program(path).unwrap_or(false);
        let text = match on_disk && index::cut_off_by(top, path).is_none() {
            true => std::fs::read(top.join(path)).unwrap_or_default(),
            false => index::text(repo, *id)?,
        };
        let lines: Vec<u32> = text
            .lines()
            .enumerate()
            .filter(|(_, line)| is_marker(line) && !had.contains(line))
            .map(|(n, _)| n as u32 + 1)
            .collect();
        if !lines.is_empty() {
            found.insert(path.clone(), lines);
        }
    }
    Ok(found)
}

fn is_marker(line: &[u8]) -> bool {
    let run = |mark: &u8| line.iter().take_while(|b| *b == mark).count();
    b"<=>|"
        .iter()
        .any(|mark| run(mark) >= 7 && matches!(line.get(run(mark)), None | Some(b' ')))
}

/// What the ignore rules hide, a directory hidden whole as itself with a
/// slash, as `git status --ignored` lists one.
pub(in crate::jj) fn ignored(repo: &gix::Repository) -> Result<Vec<String>, VcsError> {
    use gix::dir::walk::EmissionMode;
    let index = index::open(repo)?;
    let options = repo
        .dirwalk_options()
        .or_failed("read the checkout")?
        .emit_untracked(EmissionMode::Matching)
        .emit_ignored(Some(EmissionMode::Matching));
    let mut walk = repo
        .dirwalk_iter(index, None::<&str>, Default::default(), options)
        .or_failed("read the checkout")?;
    let mut found = Vec::new();
    for item in walk.by_ref() {
        let item = item.or_failed("read the checkout")?;
        let mut path = item.entry.rela_path.to_string();
        let jjs_own = path == ".jj" || path.starts_with(".jj/");
        if item.entry.disk_kind.is_some_and(|kind| kind.is_dir()) {
            path.push('/');
        }
        if matches!(item.entry.status, gix::dir::entry::Status::Ignored(_)) && !jjs_own {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

/// The first few of what the ignore rules hide in the checkout at `dir`, and how
/// many more there are; `None` where they hide nothing.
pub(in crate::jj) fn ignored_in(dir: &std::path::Path) -> Result<Option<String>, VcsError> {
    const SHOWN: usize = 5;
    let all = ignored(&crate::jj::gix_at(dir)?)?;
    let few = all[..all.len().min(SHOWN)].join(", ");
    Ok(match all.len() {
        0 => None,
        n if n > SHOWN => Some(format!("{few} and {} more", n - SHOWN)),
        _ => Some(few),
    })
}

/// `held`, with what is in the way told apart where the ignore rules hide it.
pub(in crate::jj) fn telling_ignored(
    repo: &gix::Repository,
    mut held: Vec<Held>,
) -> Result<Vec<Held>, VcsError> {
    let top = repo.workdir().expect("a checkout has files");
    // A rule may match directories alone, and what lies in one it matches.
    let asked = |path: &String| match top.join(path).join(".git").symlink_metadata() {
        Ok(_) => format!("{path}/.git"),
        Err(_) => path.clone(),
    };
    let in_the_way = held.iter_mut().filter(|h| h.why == HeldWhy::InTheWay);
    let mut in_the_way: Vec<(String, &mut Held)> =
        in_the_way.map(|h| (asked(&h.path), h)).collect();
    if in_the_way.is_empty() {
        return Ok(held);
    }
    let paths: Vec<String> = in_the_way.iter().map(|(path, _)| path.clone()).collect();
    // Rules that cannot be read hide nothing.
    let hidden = uncompared(repo, &paths).map(|uncompared| uncompared.ignored);
    let ignored: BTreeSet<String> = hidden.unwrap_or_default().into_iter().collect();
    for (path, held) in &mut in_the_way {
        if ignored.contains(path) {
            held.why = HeldWhy::IgnoredInTheWay;
        }
    }
    Ok(held)
}

pub(in crate::jj) fn uncompared(
    repo: &gix::Repository,
    paths: &[String],
) -> Result<UncomparedPaths, VcsError> {
    let state = index::open(repo)?;
    let top = repo.workdir().expect("a checkout has files");
    let mut stack = repo
        .excludes(
            &state,
            None,
            gix::worktree::stack::state::ignore::Source::WorktreeThenIdMappingIfNotSkipped,
        )
        .map_err(|e| failed("read the ignore rules", anyhow::Error::from(e)))?;
    let mut out = UncomparedPaths::default();
    for path in paths {
        let entry = state.entry_by_path_and_stage(path.as_str().into(), Stage::Unconflicted);
        match entry {
            Some(e) if e.flags.contains(Flags::SKIP_WORKTREE) => {
                if sparse::stands(top, path) {
                    out.skipped.push(path.clone());
                }
            }
            Some(e) if e.flags.contains(Flags::ASSUME_VALID) => out.assumed.push(path.clone()),
            Some(_) => {}
            None if !sparse::stands(top, path) => {}
            None => {
                let at = stack
                    .at_entry(path.as_str(), None)
                    .map_err(|e| failed("read the ignore rules", e))?;
                if at.is_excluded() {
                    out.ignored.push(path.clone());
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::threads_for;

    #[test]
    fn a_small_checkout_is_looked_at_by_one_thread_and_a_big_one_by_every_core() {
        let cores = std::thread::available_parallelism().unwrap().get();
        assert_eq!([0, 60, 999].map(threads_for), [1; 3]);
        assert_eq!(threads_for(500 * cores), cores);
        assert_eq!(threads_for(1_000_000), cores);
    }
}
