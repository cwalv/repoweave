//! The merges git makes and jj does not: a file whose attributes name a merge
//! driver or none, binary content, and a file renamed on one side. gix, which
//! jj-lib already carries, runs the drivers and finds the renames in-process;
//! a text is always jj's to merge, and so are the trees.

use super::blobs::Changed;
use super::index::{self, Stages, Version};
use super::unsupported;
use crate::git::shared::{RWV_MERGE_DRIVER_NAME, RWV_MERGE_DRIVER_PREFIX};
use crate::jj::{oid, whole_trees, OrFailed};
use crate::lock_driver::{self, DriverOutcome};
use crate::vcs::{CommitId, IntegratedSide, Renamed, VcsError};
use gix::attrs::StateRef;
use gix::index::entry::Mode;
use gix::merge::blob::builtin_driver::text::Labels;
use gix::merge::blob::platform::{builtin_merge::Pick, DriverChoice, ResourceRef};
use gix::merge::blob::{BuiltinDriver, Platform, PlatformRef, Resolution, ResourceKind};
use gix::merge::plumbing::tree::Options;
use gix::object::tree::diff::ChangeDetached as Change;
use jj_lib::conflict_labels::ConflictLabels;
use jj_lib::conflicts::{
    choose_materialized_conflict_marker_len, materialize_merge_result_to_bytes,
    ConflictMarkerStyle, ConflictMaterializeOptions, MIN_CONFLICT_MARKER_LEN,
};
use jj_lib::files::{merge_hunks, try_merge, MergeOptions, MergeResult};
use jj_lib::merge::Merge;
use std::collections::{BTreeMap, BTreeSet};

const WHAT: &str = "merge as git does";

type Entry = (Mode, gix::ObjectId);

/// The file git leaves where it stops, if any, and what it calls the conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::jj) struct Left {
    pub(in crate::jj) file: Option<Entry>,
    pub(in crate::jj) kind: &'static str,
}

#[derive(Debug, Clone)]
pub(in crate::jj) struct Stop {
    /// Holds each path that is not in conflict as git merges it.
    pub(in crate::jj) tree: gix::ObjectId,
    pub(in crate::jj) stages: BTreeMap<String, Stages>,
    /// What stands at a path in conflict where it is not what jj writes there.
    pub(in crate::jj) left: BTreeMap<String, Left>,
}

/// What git calls a conflict of these versions.
pub(in crate::jj) fn kind(
    git: &gix::Repository,
    stages @ [_, ours, theirs]: &Stages,
) -> Result<&'static str, VcsError> {
    if ours.is_none() || theirs.is_none() {
        return Ok("modify/delete");
    }
    let held = || stages.iter().flatten();
    if !held().all(|(mode, _)| is_regular(*mode)) {
        return Ok("distinct types");
    }
    for (_, id) in held() {
        if is_binary(&index::text(git, *id)?) {
            return Ok("binary");
        }
    }
    Ok("contents")
}

/// Whether what jj writes for a conflict in contents is what git's own tools
/// read: jj lengthens its markers beside a line that looks like one, and
/// writes none where it can merge.
pub(in crate::jj) fn reads_as_gits(
    git: &gix::Repository,
    stages: &Stages,
    options: &MergeOptions,
) -> Result<bool, VcsError> {
    let texts = texts_of(git, stages)?;
    Ok(
        choose_materialized_conflict_marker_len(&texts) == MIN_CONFLICT_MARKER_LEN
            && matches!(merge_hunks(&texts, options), MergeResult::Conflict(_)),
    )
}

pub(in crate::jj) enum Merged {
    Clean(Entry),
    Stopped(Left),
}

pub(in crate::jj) struct Merger<'r> {
    git: &'r gix::Repository,
    platform: Platform,
    options: Options,
    texts: MergeOptions,
    on_windows: bool,
    /// What a driver said, or how it failed.
    said: String,
    /// The drivers a merge asked for and none ran, with the paths of each.
    not_run: BTreeMap<String, Vec<String>>,
}

/// What merges a file whose attribute names a configured driver.
#[derive(Debug, PartialEq, Eq)]
enum MergedBy {
    ItsProgram,
    ThisProcess,
    Nothing,
}

/// gix puts the paths of the three versions into a driver's command unquoted,
/// and the shell that runs it takes the backslashes of a Windows path away: the
/// driver then writes to a file of another name, and calls the merge clean.
fn merged_by(driver: &str, on_windows: bool) -> MergedBy {
    match (on_windows, driver) {
        (false, _) => MergedBy::ItsProgram,
        (true, RWV_MERGE_DRIVER_NAME) => MergedBy::ThisProcess,
        (true, _) => MergedBy::Nothing,
    }
}

/// The attributes the tree of `commit` declares.
pub(in crate::jj) fn attributes_of<'r>(
    git: &'r gix::Repository,
    commit: &CommitId,
) -> Result<gix::AttributeStack<'r>, VcsError> {
    attributes_in(git, tree_of(git, commit)?)
}

fn tree_of(git: &gix::Repository, commit: &CommitId) -> Result<gix::ObjectId, VcsError> {
    let commit = git.find_commit(oid(commit)).or_failed("read a commit")?;
    Ok(commit.tree_id().or_failed("read a commit")?.detach())
}

/// The attributes `tree` declares.
pub(in crate::jj) fn attributes_in(
    git: &gix::Repository,
    tree: gix::ObjectId,
) -> Result<gix::AttributeStack<'_>, VcsError> {
    let state = match tree == gix::ObjectId::empty_tree(git.object_hash()) {
        true => gix::index::State::new(git.object_hash()),
        false => whole_trees::list(git, tree, "read a tree")?.into_parts().0,
    };
    git.attributes_only(
        &state,
        gix::worktree::stack::state::attributes::Source::IdMapping,
    )
    .or_failed("read attributes")
}

/// The merge driver `stack` assigns to `path`; `found` selects `merge` alone.
pub(in crate::jj) fn driver_of(
    stack: &mut gix::AttributeStack<'_>,
    found: &mut gix::attrs::search::Outcome,
    path: &str,
) -> Result<Option<String>, VcsError> {
    Ok(match assigned(stack, found, path)? {
        Some(StateRef::Value(v)) => Some(v.as_bstr().to_string()),
        _ => None,
    })
}

/// Whether `stack` assigns `path` a merge other than that of its lines; `found`
/// selects `merge` alone. A driver nobody configured is none.
pub(in crate::jj) fn has_merge_of_its_own(
    git: &gix::Repository,
    stack: &mut gix::AttributeStack<'_>,
    found: &mut gix::attrs::search::Outcome,
    path: &str,
) -> Result<bool, VcsError> {
    Ok(match assigned(stack, found, path)? {
        Some(StateRef::Unset) => true,
        Some(StateRef::Value(name)) => {
            let name = name.as_bstr().to_string();
            let driver = format!("merge.{name}.driver");
            matches!(&*name, "union" | "binary")
                || name.starts_with(RWV_MERGE_DRIVER_PREFIX)
                || git.config_snapshot().string(driver.as_str()).is_some()
        }
        _ => false,
    })
}

fn assigned<'f>(
    stack: &mut gix::AttributeStack<'_>,
    found: &'f mut gix::attrs::search::Outcome,
    path: &str,
) -> Result<Option<StateRef<'f>>, VcsError> {
    let at = stack.at_entry(path, None).or_failed("read attributes")?;
    if !at.matching_attributes(found) {
        return Ok(None);
    }
    let first = found.iter_selected().next();
    Ok(first.map(|m| m.assignment.state))
}

pub(in crate::jj) fn is_regular(mode: Mode) -> bool {
    mode == Mode::FILE || mode == Mode::FILE_EXECUTABLE
}

pub(in crate::jj) fn is_binary(text: &[u8]) -> bool {
    text.iter().take(8000).any(|b| *b == 0)
}

/// How gix merges what is no text for jj. `merge=union` diffs too, always with
/// the histogram git's merge takes: gix's Myers, even where the config names
/// it, can put a change of one entry on another that reads alike.
fn options(git: &gix::Repository) -> Result<Options, VcsError> {
    let mut options: Options = git.tree_merge_options().or_failed(WHAT)?.into();
    options.blob_merge.text.diff_algorithm = gix::diff::blob::Algorithm::Histogram;
    Ok(options)
}

impl<'r> Merger<'r> {
    /// `declared_in`: the commit whose attributes choose the drivers.
    pub(in crate::jj) fn new(
        git: &'r gix::Repository,
        declared_in: &CommitId,
        texts: &MergeOptions,
    ) -> Result<Self, VcsError> {
        Self::by_attributes_in(git, tree_of(git, declared_in)?, texts)
    }

    /// The attributes `tree` declares choose the drivers.
    pub(in crate::jj) fn by_attributes_in(
        git: &'r gix::Repository,
        tree: gix::ObjectId,
        texts: &MergeOptions,
    ) -> Result<Self, VcsError> {
        let mut platform = git
            .merge_resource_cache(Default::default())
            .or_failed(WHAT)?;
        platform.attr_stack = attributes_in(git, tree)?.detach();
        Ok(Self {
            git,
            platform,
            options: options(git)?,
            texts: texts.clone(),
            on_windows: cfg!(windows),
            said: String::new(),
            not_run: BTreeMap::new(),
        })
    }

    /// What was said of the merges made; a refusal where one asked for a driver
    /// that did not run.
    pub(in crate::jj) fn said(self) -> Result<String, VcsError> {
        unsupported::merge_drivers(self.git, &self.not_run)?;
        Ok(self.said)
    }

    /// The merge of a file both sides changed; `None` where git merges it line
    /// by line, or there are no three texts to merge. A file whose driver cannot
    /// be run stops with ours, and [`Self::said`] refuses.
    pub(in crate::jj) fn file(
        &mut self,
        path: &str,
        [base, ours, theirs]: Stages,
    ) -> Result<Option<Merged>, VcsError> {
        let (Some(ours), Some(theirs)) = (ours, theirs) else {
            return Ok(None);
        };
        let base = base.filter(|(mode, _)| is_regular(*mode));
        let base_id = base.map(|(_, id)| id);
        if !is_regular(ours.0)
            || !is_regular(theirs.0)
            || ours.1 == theirs.1
            || [ours.1, theirs.1].map(Some).contains(&base_id)
        {
            return Ok(None);
        }
        let absent = (Mode::FILE, gix::ObjectId::null(self.git.object_hash()));
        let sides = [base.unwrap_or(absent), ours, theirs];
        let set = prepared(self.git, &mut self.platform, &self.options, path, sides)?;
        if is_text(&set) {
            return Ok(None);
        }
        let mut text = Vec::new();
        let by = |driver: &gix::merge::blob::Driver| {
            let name = driver.name.to_string();
            let by = merged_by(&name, self.on_windows);
            (name, driver.command.clone(), by)
        };
        let (made, clean, kind) = match set.configured_driver().map(by) {
            Err(builtin) => {
                let mut input = gix::diff::blob::InternedInput::default();
                let (pick, resolution) =
                    set.builtin_merge(builtin, &mut text, &mut input, Labels::default());
                let clean = resolution != Resolution::Conflict;
                match pick {
                    Pick::Buffer => (Some(text), clean, "contents"),
                    Pick::Ancestor | Pick::Ours | Pick::Theirs => (None, clean, "binary"),
                }
            }
            Ok((name, _, MergedBy::Nothing)) => {
                self.not_run.entry(name).or_default().push(path.to_owned());
                (None, false, "contents")
            }
            Ok((_, _, MergedBy::ThisProcess)) => {
                let text = |side: ResourceRef<'_>| {
                    String::from_utf8_lossy(side.data.as_slice().unwrap_or_default()).into_owned()
                };
                let texts = [set.ancestor, set.current, set.other].map(text);
                let dir = self.git.workdir().unwrap_or(self.git.git_dir());
                let (merged, outcome, said) =
                    lock_driver::merge_texts(dir, texts.each_ref().map(String::as_str));
                for line in said {
                    self.said.push_str(&format!("{path}: {line}\n"));
                }
                let clean = outcome == DriverOutcome::Merged;
                (Some(merged.into_bytes()), clean, "contents")
            }
            Ok((name, command, MergedBy::ItsProgram)) => {
                let context = self.options.blob_merge_command_ctx.clone();
                let mut run = set
                    .prepare_external_driver(command, Labels::default(), context)
                    .or_failed(WHAT)?;
                if let Some(top) = self.git.workdir() {
                    run.current_dir(top);
                }
                run.stdout(std::process::Stdio::piped());
                run.stderr(std::process::Stdio::piped());
                let ended = run.output();
                let code = ended.as_ref().ok().and_then(|out| out.status.code());
                if let Ok(out) = &ended {
                    self.said.push_str(&String::from_utf8_lossy(&out.stdout));
                    self.said.push_str(&String::from_utf8_lossy(&out.stderr));
                }
                if code != Some(0) {
                    let how = match &ended {
                        Ok(out) => out.status.to_string(),
                        Err(e) => format!("{e:#}"),
                    };
                    let said = format!("{path}: merge driver {name} failed: {how}\n");
                    self.said.push_str(&said);
                }
                // git takes what a driver wrote up to the exit status a shell
                // gives one a signal ended.
                let made = match code {
                    Some(0..=128) => {
                        let mut written = run.open_result_file().or_failed(WHAT)?;
                        std::io::Read::read_to_end(&mut written, &mut text).or_failed(WHAT)?;
                        Some(text)
                    }
                    _ => None,
                };
                (made, code == Some(0), "contents")
            }
        };
        let id = match made {
            Some(text) => self.git.write_blob(text).or_failed(WHAT)?.detach(),
            None => ours.1,
        };
        let (mode, modes_agree) = match base {
            Some(base) => merged_mode([base, ours, theirs]),
            None => (ours.0, ours.0 == theirs.0),
        };
        let file = (mode, id);
        Ok(Some(match clean && modes_agree {
            true => Merged::Clean(file),
            false => Merged::Stopped(Left {
                file: Some(file),
                kind,
            }),
        }))
    }

    /// What each side gave another name.
    pub(in crate::jj) fn renames(
        &self,
        [base, ours, theirs]: [gix::ObjectId; 3],
    ) -> Result<Renames, VcsError> {
        Ok(Renames {
            by_ours: self.renames_of(base, ours)?,
            by_theirs: self.renames_of(base, theirs)?,
        })
    }

    /// [`Self::renames`], or none, and why, where it needs content the store
    /// lacks: a partial clone.
    pub(in crate::jj) fn renames_or_say(&mut self, trees: [gix::ObjectId; 3]) -> Renames {
        self.renames(trees).unwrap_or_else(|e| {
            let said = format!("a renamed file is not looked for: {e:#}\n");
            self.said.push_str(&said);
            Renames::default()
        })
    }

    /// The files of `base` that `side` holds under another name, with that name.
    fn renames_of(
        &self,
        base: gix::ObjectId,
        side: gix::ObjectId,
    ) -> Result<BTreeMap<String, String>, VcsError> {
        let tree = |id| self.git.find_tree(id).or_failed(WHAT);
        let (base, side) = (tree(base)?, tree(side)?);
        let rewrites = self.options.rewrites.map(|how| gix::diff::Rewrites {
            copies: None,
            ..how
        });
        let how = gix::diff::Options::default().with_rewrites(rewrites);
        let changes = self.git.diff_tree_to_tree(&base, &side, how);
        let names = |change| match change {
            Change::Rewrite {
                source_location,
                location,
                copy: false,
                ..
            } => Some((source_location.to_string(), location.to_string())),
            _ => None,
        };
        Ok(changes
            .or_failed(WHAT)?
            .into_iter()
            .filter_map(names)
            .collect())
    }

    /// `pair` merged; `None` where jj stops on its text.
    pub(in crate::jj) fn pair(&mut self, pair: &Pair) -> Result<Option<Merged>, VcsError> {
        let versions @ [base, ours, theirs] = pair.versions;
        if base == ours || base == theirs {
            let changed = if base == ours { theirs } else { ours };
            return Ok(Some(Merged::Clean(changed)));
        }
        if let Some(made) = self.file(&pair.to, versions.map(Some))? {
            return Ok(Some(made));
        }
        let texts = [ours, base, theirs].map(|(_, id)| index::text(self.git, id));
        let texts = texts.into_iter().collect::<Result<Vec<_>, _>>()?;
        let Some(text) = try_merge(&Merge::from_vec(texts), &self.texts) else {
            return Ok(None);
        };
        let id = self.git.write_blob(text).or_failed(WHAT)?.detach();
        Ok(Some(Merged::Clean((merged_mode(versions).0, id))))
    }
}

/// The files of the base each side holds under another name, with that name.
#[derive(Debug, Default)]
pub(in crate::jj) struct Renames {
    by_ours: BTreeMap<String, String>,
    by_theirs: BTreeMap<String, String>,
}

impl Renames {
    /// The files one side gave another name and the other changed, or that both
    /// gave the same: each has three versions to merge, at its new name.
    pub(in crate::jj) fn pairs(&self, [was, our, their]: [&index::Entries; 3]) -> Vec<Pair> {
        let pair = |(from, &base): (&String, &Entry)| {
            let (to, ours, theirs) = match (self.by_ours.get(from), self.by_theirs.get(from)) {
                (Some(to), Some(other)) if to == other => (to, our[to], their[to]),
                (Some(to), None) if is_free(their, to) => (to, our[to], *their.get(from)?),
                (None, Some(to)) if is_free(our, to) => (to, *our.get(from)?, their[to]),
                _ => return None,
            };
            let texts = [base, ours, theirs]
                .iter()
                .all(|(mode, _)| is_regular(*mode));
            (texts || base == ours || base == theirs).then(|| Pair {
                from: from.clone(),
                to: to.clone(),
                versions: [base, ours, theirs],
            })
        };
        was.iter().filter_map(pair).collect()
    }

    /// The files that stand, though git stops on them, where one side's rename
    /// met more than a change; `ours` is here.
    pub(in crate::jj) fn placed(&self, [was, our, their]: [&index::Entries; 3]) -> Vec<Renamed> {
        let mut placed = Vec::new();
        for path in was.keys() {
            let named = (self.by_ours.get(path), self.by_theirs.get(path));
            let deleted_by = |side| match side {
                IntegratedSide::Here => !our.contains_key(path),
                IntegratedSide::Incoming => !their.contains_key(path),
            };
            let (to, deleted) = match named {
                (Some(here), Some(incoming)) if here != incoming => {
                    placed.push(Renamed::TwoWays {
                        path: path.clone(),
                        here: here.clone(),
                        incoming: incoming.clone(),
                    });
                    continue;
                }
                (Some(to), None) => (to, IntegratedSide::Incoming),
                (None, Some(to)) => (to, IntegratedSide::Here),
                _ => continue,
            };
            if deleted_by(deleted) {
                placed.push(Renamed::Deleted {
                    path: path.clone(),
                    to: to.clone(),
                    deleted,
                });
            }
        }
        for (added, by_other, other, moved) in [
            (our, &self.by_theirs, their, IntegratedSide::Incoming),
            (their, &self.by_ours, our, IntegratedSide::Here),
        ] {
            for (path, dir) in left_behind(was, added, other) {
                if let Some(moved_to) = moved_to(dir, by_other) {
                    placed.push(Renamed::LeftBehind {
                        path: path.clone(),
                        dir: dir.to_owned(),
                        moved_to,
                        moved,
                    });
                }
            }
        }
        placed
    }
}

/// Whether [`Renames::placed`] can find anything, told from the paths alone.
pub(in crate::jj) fn may_meet_a_rename([was, our, their]: [&index::Entries; 3]) -> bool {
    let gone = |path: &String| !our.contains_key(path) && !their.contains_key(path);
    was.keys().any(gone)
        || left_behind(was, our, their).next().is_some()
        || left_behind(was, their, our).next().is_some()
}

/// Whether [`may_meet_a_rename`] has to be asked, told from what each side
/// changed, so that no tree is listed where not: both took a file away, or one
/// added a file below a directory the other took one from.
pub(in crate::jj) fn may_have_moved(by_us: &[Changed], by_them: &[Changed]) -> bool {
    fn above(path: &str) -> impl Iterator<Item = &str> {
        path.match_indices('/').map(|(at, _)| &path[..at])
    }
    let gone = |by: &'_ [Changed]| -> BTreeSet<String> {
        let gone = by.iter().filter(|(_, _, now)| now.is_none());
        gone.map(|(path, ..)| path.clone()).collect()
    };
    let (our_gone, their_gone) = (gone(by_us), gone(by_them));
    let adds_beside = |by: &[Changed], gone: &BTreeSet<String>| {
        let dirs: BTreeSet<&str> = gone.iter().flat_map(|path| above(path)).collect();
        let mut added = by.iter().filter(|(_, was, _)| was.is_none());
        added.any(|(path, ..)| above(path).any(|dir| dirs.contains(dir)))
    };
    !our_gone.is_disjoint(&their_gone)
        || adds_beside(by_us, &their_gone)
        || adds_beside(by_them, &our_gone)
}

/// Each path `side` added below a directory nothing is left of in `other`, with
/// that directory, the nearest.
fn left_behind<'e>(
    was: &'e index::Entries,
    side: &'e index::Entries,
    other: &'e index::Entries,
) -> impl Iterator<Item = (&'e String, &'e str)> {
    let added = side
        .keys()
        .filter(|p| !was.contains_key(*p) && !other.contains_key(*p));
    added.filter_map(|path| {
        let mut above = path.rmatch_indices('/').map(|(at, _)| &path[..at]);
        let dir = above.find(|dir| below(was, dir).next().is_some())?;
        below(other, dir).next().is_none().then_some((path, dir))
    })
}

/// The directory most files of `dir` were renamed into; `None` where no one
/// has the most.
fn moved_to(dir: &str, renames: &BTreeMap<String, String>) -> Option<String> {
    let mut into: BTreeMap<&str, usize> = BTreeMap::new();
    for (from, to) in renames {
        let (Some((mut old, _)), mut new) = (from.rsplit_once('/'), parent(to)) else {
            continue;
        };
        while old != dir && old.len() > dir.len() {
            let (Some((up, name)), Some((new_up, same))) = (old.rsplit_once('/'), split(new))
            else {
                break;
            };
            if name != same {
                break;
            }
            (old, new) = (up, new_up);
        }
        if old == dir {
            *into.entry(new).or_default() += 1;
        }
    }
    let most = into.values().max()?;
    let mut with_most = into.iter().filter(|(_, count)| *count == most);
    match (with_most.next(), with_most.next()) {
        (Some((to, _)), None) => Some(match to.is_empty() {
            true => ".".to_owned(),
            false => (*to).to_owned(),
        }),
        _ => None,
    }
}

/// The directory of `path`, empty at the top.
fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn split(dir: &str) -> Option<(&str, &str)> {
    match dir {
        "" => None,
        _ => Some(dir.rsplit_once('/').unwrap_or(("", dir))),
    }
}

/// One file both sides hold, under a name of `base`'s or not.
#[derive(Debug)]
pub(in crate::jj) struct Pair {
    pub(in crate::jj) from: String,
    pub(in crate::jj) to: String,
    /// The base's, ours, theirs.
    pub(in crate::jj) versions: [Entry; 3],
}

/// Whether a file can be put at `path` of `held` with nothing there giving way.
fn is_free(held: &index::Entries, path: &str) -> bool {
    let mut above = path.match_indices('/').map(|(at, _)| &path[..at]);
    !held.contains_key(path)
        && above.all(|dir| !held.contains_key(dir))
        && below(held, path).next().is_none()
}

fn below<'e>(
    held: &'e index::Entries,
    path: &str,
) -> impl Iterator<Item = (&'e String, &'e Entry)> {
    let dir = format!("{path}/");
    held.range(dir.clone()..)
        .take_while(move |(path, _)| path.starts_with(&dir))
}

/// What git's tools are to read where jj stops on a text: jj's own merge, with
/// markers of the length they know.
pub(in crate::jj) fn marked(
    git: &gix::Repository,
    stages @ [base, ours, theirs]: &Stages,
    [our_label, base_label, their_label]: [&str; 3],
    options: &MergeOptions,
) -> Result<Version, VcsError> {
    let labels = [our_label, base_label, their_label].map(str::to_owned);
    let shown = ConflictMaterializeOptions {
        marker_style: ConflictMarkerStyle::Git,
        marker_len: Some(MIN_CONFLICT_MARKER_LEN),
        merge: options.clone(),
    };
    let labels = ConflictLabels::from_vec(labels.into());
    let text = materialize_merge_result_to_bytes(&texts_of(git, stages)?, &labels, &shown);
    let id = git.write_blob(text).or_failed(WHAT)?.detach();
    let mode = match (base, ours, theirs) {
        (Some(base), Some(ours), Some(theirs)) => merged_mode([*base, *ours, *theirs]).0,
        _ => ours.or(*theirs).map_or(Mode::FILE, |(mode, _)| mode),
    };
    Ok(Some((mode, id)))
}

fn texts_of(
    git: &gix::Repository,
    [base, ours, theirs]: &Stages,
) -> Result<Merge<Vec<u8>>, VcsError> {
    let texts = [ours, base, theirs].map(|side| match side {
        Some((_, id)) => index::text(git, *id),
        None => Ok(Vec::new()),
    });
    let texts: Vec<_> = texts.into_iter().collect::<Result<_, _>>()?;
    Ok(Merge::from_vec(texts))
}

/// The mode the merged file has, and whether the sides agree on one.
fn merged_mode([base, ours, theirs]: [Entry; 3]) -> (Mode, bool) {
    match ours.0 == theirs.0 || base.0 == ours.0 {
        true => (theirs.0, true),
        false => (ours.0, base.0 == theirs.0),
    }
}

fn prepared<'p>(
    git: &gix::Repository,
    platform: &'p mut Platform,
    options: &Options,
    path: &str,
    [base, ours, theirs]: [Entry; 3],
) -> Result<PlatformRef<'p>, VcsError> {
    for (kind, (mode, id)) in [
        (ResourceKind::CommonAncestorOrBase, base),
        (ResourceKind::CurrentOrOurs, ours),
        (ResourceKind::OtherOrTheirs, theirs),
    ] {
        let mode = match mode == Mode::FILE_EXECUTABLE {
            true => gix::objs::tree::EntryKind::BlobExecutable,
            false => gix::objs::tree::EntryKind::Blob,
        };
        platform
            .set_resource(id, mode, path.into(), kind, &git.objects)
            .or_failed(WHAT)?;
    }
    platform
        .prepare_merge(&git.objects, options.blob_merge)
        .or_failed(WHAT)
}

/// Whether git merges `set` line by line.
fn is_text(set: &PlatformRef<'_>) -> bool {
    let plain = |side: ResourceRef<'_>| side.data.as_slice().is_some_and(|t| !is_binary(t));
    set.driver == DriverChoice::BuiltIn(BuiltinDriver::Text)
        && [set.ancestor, set.current, set.other]
            .into_iter()
            .all(plain)
}

/// A merge jj stopped on, as git leaves it.
pub(in crate::jj) struct OfTrees {
    pub(in crate::jj) tree: gix::ObjectId,
    pub(in crate::jj) stages: BTreeMap<String, Stages>,
    /// The paths of `stages` where a file met a link.
    pub(in crate::jj) of_two_types: BTreeSet<String>,
}

/// `held`, the paths jj merged, with what git leaves at each of `stages`. A
/// file gives way to a link or a directory at its path: it stands beside it
/// under the name of its side.
pub(in crate::jj) fn apart(
    git: &gix::Repository,
    mut held: index::Entries,
    mut stages: BTreeMap<String, Stages>,
    sides: [&index::Entries; 2],
    [our_label, their_label]: [&str; 2],
) -> Result<OfTrees, VcsError> {
    let mut of_two_types = BTreeSet::new();
    for path in stages.keys() {
        held.extend(sides.iter().flat_map(|side| below(side, path)).map(owned));
    }
    let named = |held: &index::Entries, path: &str, label: &str| {
        free_name(held, &format!("{path}~{}", label.replace('/', "_")))
    };
    for (path, versions @ [base, ours, theirs]) in stages.clone() {
        if below(&held, &path).next().is_some() {
            let label = if ours.is_some() {
                our_label
            } else {
                their_label
            };
            let beside = named(&held, &path, label);
            index::set(&mut held, &beside, ours.or(theirs));
            stages.remove(&path);
            stages.insert(beside, versions);
            continue;
        }
        index::set(&mut held, &path, ours.or(theirs));
        let (Some(our), Some(their)) = (ours, theirs) else {
            continue;
        };
        let (label, file, link) = match (our.0, their.0) {
            (mode, Mode::SYMLINK) if is_regular(mode) => (our_label, [ours, None], [None, theirs]),
            (Mode::SYMLINK, mode) if is_regular(mode) => {
                (their_label, [None, theirs], [ours, None])
            }
            _ => continue,
        };
        let beside = named(&held, &path, label);
        let base_of = |link: bool| base.filter(|(mode, _)| (*mode == Mode::SYMLINK) == link);
        index::set(&mut held, &path, link[0].or(link[1]));
        index::set(&mut held, &beside, file[0].or(file[1]));
        stages.insert(path.clone(), [base_of(true), link[0], link[1]]);
        stages.insert(beside.clone(), [base_of(false), file[0], file[1]]);
        of_two_types.extend([path, beside]);
    }
    Ok(OfTrees {
        tree: index::write_tree(git, &held)?,
        stages,
        of_two_types,
    })
}

fn owned((path, entry): (&String, &Entry)) -> (String, Entry) {
    (path.clone(), *entry)
}

fn free_name(held: &index::Entries, name: &str) -> String {
    let taken = |name: &str| {
        let below = format!("{name}/");
        held.keys()
            .any(|path| path == name || path.starts_with(&below))
    };
    let numbered = (0..).map(|n| format!("{name}_{n}"));
    std::iter::once(name.to_owned())
        .chain(numbered)
        .find(|name| !taken(name))
        .expect("a name is free")
}

#[cfg(test)]
mod tests;
