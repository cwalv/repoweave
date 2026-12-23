//! What `git status` would say, read in-process: staged against HEAD, files
//! against staged, untracked files, unmerged paths and why.

use super::filters::Converter;
use super::index;
use crate::jj::{failed, OrFailed};
use crate::vcs::{CommitId, ConflictKind, Edit, EditKind, NotCompared, UncomparedPaths, VcsError};
use gix::bstr::ByteSlice;
use gix::index::entry::{Flags, Mode, Stage};
use std::collections::BTreeMap;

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

pub(in crate::jj) fn edits(
    repo: &gix::Repository,
    head: Option<&CommitId>,
    replaying: bool,
) -> Result<Vec<Edit>, VcsError> {
    let state = index::open(repo)?;
    let committed = match head {
        Some(head) => index::entries_of(repo, head)?,
        None => index::Entries::new(),
    };
    let staged = index::staged(&state);
    let unmerged = index::unmerged(&state);
    let mut found: BTreeMap<String, Differs> = BTreeMap::new();
    for path in index::differing(&committed, &staged) {
        if unmerged.contains_key(&path) {
            continue;
        }
        found.entry(path.clone()).or_default().next_commit = Some(
            match (committed.contains_key(&path), staged.contains_key(&path)) {
                (false, _) => Way::Added,
                (_, false) => Way::Removed,
                _ => Way::Changed,
            },
        );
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
    for (path, way) in files_against_index(repo, &state)? {
        match way {
            None => untracked.push(path),
            Some(way) if !unmerged.contains_key(&path) => {
                let file = &mut found.entry(path).or_default().file;
                *file = file.or(Some(way));
            }
            Some(_) => {}
        }
    }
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
    let walk = repo
        .status(gix::progress::Discard)
        .or_failed("read the checkout")?
        .untracked_files(gix::status::UntrackedFiles::Files)
        .index_worktree_rewrites(None)
        .into_index_worktree_iter(others)
        .or_failed("read the checkout")?;
    let mut found = Vec::new();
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
    let state = index::open(repo)?;
    let staged = index::staged(&state);
    let committed = match head {
        Some(head) => index::entries_of(repo, head)?,
        None => index::Entries::new(),
    };
    let top = repo.workdir().expect("a checkout has files");
    let mut attributes = repo
        .attributes_only(
            &state,
            gix::worktree::stack::state::attributes::Source::WorktreeThenIdMapping,
        )
        .or_failed("read attributes")?;
    let mut filter = attributes.selected_attribute_matches(["filter"]);
    for edit in edits.iter_mut().filter(|e| e.next_commit) {
        let Some((mode, id)) = staged.get(&edit.path) else {
            continue;
        };
        if *mode == Mode::COMMIT {
            continue;
        }
        let before = match committed.get(&edit.path) {
            Some((_, id)) => index::text(repo, *id)?,
            None => Vec::new(),
        };
        let had: std::collections::BTreeSet<&[u8]> = before.lines().collect();
        let at = attributes
            .at_entry(edit.path.as_str(), None)
            .or_failed("read attributes")?;
        let filtered = at.matching_attributes(&mut filter)
            && filter
                .iter_selected()
                .any(|m| matches!(m.assignment.state, gix::attrs::StateRef::Value(_)));
        // What a filter stores need not hold the lines the operator wrote.
        let on_disk = filtered && *mode != Mode::SYMLINK;
        let text = match on_disk && index::cut_off_by(top, &edit.path).is_none() {
            true => std::fs::read(top.join(&edit.path)).unwrap_or_default(),
            false => index::text(repo, *id)?,
        };
        edit.marker_lines =
            text.lines()
                .enumerate()
                .filter(|(_, line)| {
                    let run = |mark: &u8| line.iter().take_while(|b| *b == mark).count();
                    b"<=>|".iter().any(|mark| {
                        run(mark) >= 7 && matches!(line.get(run(mark)), None | Some(b' '))
                    }) && !had.contains(line)
                })
                .map(|(n, _)| n as u32 + 1)
                .collect();
    }
    Ok(())
}

/// The files the ignore rules hide.
pub(in crate::jj) fn ignored(repo: &gix::Repository) -> Result<Vec<String>, VcsError> {
    use gix::dir::walk::EmissionMode;
    let index = repo.index_or_empty().or_failed("read the index")?;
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
        let path = item.entry.rela_path.to_string();
        let jjs_own = path == ".jj" || path.starts_with(".jj/");
        if matches!(item.entry.status, gix::dir::entry::Status::Ignored(_)) && !jjs_own {
            found.push(path);
        }
    }
    found.sort();
    Ok(found)
}

pub(in crate::jj) fn uncompared(
    repo: &gix::Repository,
    paths: &[String],
) -> Result<UncomparedPaths, VcsError> {
    let state = index::open(repo)?;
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
            Some(e) if e.flags.contains(Flags::SKIP_WORKTREE) => out.skipped.push(path.clone()),
            Some(e) if e.flags.contains(Flags::ASSUME_VALID) => out.assumed.push(path.clone()),
            Some(_) => {}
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
