//! The merges git makes and jj does not: a file whose attributes name a merge
//! driver or none, binary content, and a file renamed on one side. gix, which
//! jj-lib already carries, makes them in-process.

use super::index::{self, Stages};
use crate::jj::{oid, OrFailed};
use crate::vcs::{CommitId, VcsError};
use gix::attrs::StateRef;
use gix::index::entry::Mode;
use gix::merge::blob::builtin_driver::text::Labels;
use gix::merge::blob::platform::{builtin_merge::Pick, DriverChoice, ResourceRef};
use gix::merge::blob::{BuiltinDriver, Platform, Resolution, ResourceKind};
use gix::merge::plumbing::tree::{
    apply_index_entries, apply_index_entries::RemovalMode, Conflict, Options, ResolutionFailure,
    TreatAsUnresolved,
};
use jj_lib::conflicts::{choose_materialized_conflict_marker_len, MIN_CONFLICT_MARKER_LEN};
use jj_lib::files::{merge_hunks, MergeOptions, MergeResult};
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
    let [base, ours, theirs] = stages.map(|side| match side {
        Some((_, id)) => index::text(git, id),
        None => Ok(Vec::new()),
    });
    let texts = Merge::from_vec(vec![ours?, base?, theirs?]);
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
    /// What a driver said, or how it failed.
    pub(in crate::jj) said: String,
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
        false => {
            git.index_from_tree(&tree)
                .or_failed("read a tree")?
                .into_parts()
                .0
        }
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

/// Whether `stack` assigns `path` a driver, or `-merge`; `found` selects
/// `merge` alone.
pub(in crate::jj) fn has_merge_of_its_own(
    stack: &mut gix::AttributeStack<'_>,
    found: &mut gix::attrs::search::Outcome,
    path: &str,
) -> Result<bool, VcsError> {
    let assigned = assigned(stack, found, path)?;
    Ok(matches!(
        assigned,
        Some(StateRef::Value(_) | StateRef::Unset)
    ))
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

/// How `git` merges, with git's own choice of diff where its config names
/// none: gix takes Myers then, which can put a change of one entry on another
/// that reads alike and call the merge clean.
fn options(git: &gix::Repository) -> Result<Options, VcsError> {
    let mut options: Options = git.tree_merge_options().or_failed(WHAT)?.into();
    if git.config_snapshot().string("diff.algorithm").is_none() {
        options.blob_merge.text.diff_algorithm = gix::diff::blob::Algorithm::Histogram;
    }
    Ok(options)
}

impl<'r> Merger<'r> {
    /// `declared_in`: the commit whose attributes choose the drivers.
    pub(in crate::jj) fn new(
        git: &'r gix::Repository,
        declared_in: &CommitId,
    ) -> Result<Self, VcsError> {
        Self::by_attributes_in(git, tree_of(git, declared_in)?)
    }

    /// The attributes `tree` declares choose the drivers.
    pub(in crate::jj) fn by_attributes_in(
        git: &'r gix::Repository,
        tree: gix::ObjectId,
    ) -> Result<Self, VcsError> {
        let mut platform = git
            .merge_resource_cache(Default::default())
            .or_failed(WHAT)?;
        platform.attr_stack = attributes_in(git, tree)?.detach();
        Ok(Self {
            git,
            platform,
            options: options(git)?,
            said: String::new(),
        })
    }

    /// The merge of a file both sides changed; `None` where git merges it line
    /// by line, or there are no three texts to merge.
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
        for (kind, (mode, id)) in [
            (ResourceKind::CommonAncestorOrBase, base.unwrap_or(absent)),
            (ResourceKind::CurrentOrOurs, ours),
            (ResourceKind::OtherOrTheirs, theirs),
        ] {
            let mode = match mode == Mode::FILE_EXECUTABLE {
                true => gix::objs::tree::EntryKind::BlobExecutable,
                false => gix::objs::tree::EntryKind::Blob,
            };
            self.platform
                .set_resource(id, mode, path.into(), kind, &self.git.objects)
                .or_failed(WHAT)?;
        }
        let set = self
            .platform
            .prepare_merge(&self.git.objects, self.options.blob_merge)
            .or_failed(WHAT)?;
        let plain = |side: ResourceRef<'_>| side.data.as_slice().is_some_and(|t| !is_binary(t));
        if set.driver == DriverChoice::BuiltIn(BuiltinDriver::Text)
            && [set.ancestor, set.current, set.other]
                .into_iter()
                .all(plain)
        {
            return Ok(None);
        }
        let mut text = Vec::new();
        let (made, clean, kind) = match set.configured_driver() {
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
            Ok(driver) => {
                let command = driver.command.clone();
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
                        Err(e) => e.to_string(),
                    };
                    let said = format!("{path}: merge driver {} failed: {how}\n", driver.name);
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
        let base_mode = base.map(|(mode, _)| mode);
        let (mode, modes_agree) = match ours.0 == theirs.0 || base_mode == Some(ours.0) {
            true => (theirs.0, true),
            false => (ours.0, base_mode == Some(theirs.0)),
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

    /// The tree of `theirs` merged into `ours` from `base`, and the versions
    /// of each path git stops on, what it leaves there in the tree.
    pub(in crate::jj) fn trees(
        &mut self,
        [base, ours, theirs]: [gix::ObjectId; 3],
        [our_label, base_label, their_label]: [&str; 3],
    ) -> Result<OfTrees, VcsError> {
        use gix::objs::Write as _;
        let git = self.git;
        let mut diffs = git.diff_resource_cache_for_tree_diff().or_failed(WHAT)?;
        let labels = Labels {
            ancestor: Some(base_label.into()),
            current: Some(our_label.into()),
            other: Some(their_label.into()),
        };
        let mut merged = gix::merge::plumbing::tree(
            &base,
            &ours,
            &theirs,
            labels,
            git,
            |text| git.write_buf(gix::objs::Kind::Blob, text),
            &mut Default::default(),
            &mut diffs,
            &mut self.platform,
            self.options.clone(),
        )
        .or_failed(WHAT)?;
        let tree = merged.tree.write(|tree| git.write(tree)).or_failed(WHAT)?;
        let how = TreatAsUnresolved::git();
        if !merged.has_unresolved_conflicts(how) {
            return Ok(OfTrees {
                tree,
                stages: BTreeMap::new(),
                of_two_types: BTreeSet::new(),
                unshown: false,
            });
        }
        let mut state = git.index_from_tree(&tree).or_failed(WHAT)?;
        let mut left = merged.conflicts.iter().filter(|c| c.is_unresolved(how));
        let unshown = left.any(|conflict| {
            let mut alone = gix::index::State::clone(&state);
            let one = std::slice::from_ref(conflict);
            is_marked(conflict) || !apply_index_entries(one, how, &mut alone, RemovalMode::Mark)
        });
        merged.index_changed_after_applying_conflicts(&mut state, how, RemovalMode::Prune);
        let stages = index::unmerged(&state);
        let made = apart(git, tree, stages, [our_label, their_label])?;
        Ok(OfTrees { unshown, ..made })
    }
}

/// A merge of whole trees: each path git stops on, with what it leaves there
/// in `tree`.
pub(in crate::jj) struct OfTrees {
    pub(in crate::jj) tree: gix::ObjectId,
    pub(in crate::jj) stages: BTreeMap<String, Stages>,
    /// The paths of `stages` where a file met a link.
    pub(in crate::jj) of_two_types: BTreeSet<String>,
    /// Whether gix tells of a conflict that is at none of `stages`, or that
    /// they have only as text with its markers.
    pub(in crate::jj) unshown: bool,
}

/// A file each side gave another name, whose changes clash: gix gives both
/// names the one text with markers in it, not each side's own.
fn is_marked(conflict: &Conflict) -> bool {
    matches!(
        &conflict.resolution,
        Err(ResolutionFailure::OursRenamedTheirsRenamedDifferently { merged_blob: Some(made) })
            if made.resolution == Resolution::Conflict
    )
}

/// A file and a link at one path, set apart as git does: the link keeps the
/// path, and the file stands beside it under the name of its side.
fn apart(
    git: &gix::Repository,
    tree: gix::ObjectId,
    mut stages: BTreeMap<String, Stages>,
    [our_label, their_label]: [&str; 2],
) -> Result<OfTrees, VcsError> {
    let mut of_two_types = BTreeSet::new();
    let mut held = index::entries_of_tree(git, tree)?;
    for (path, [base, ours, theirs]) in stages.clone() {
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
        let beside = free_name(&held, &format!("{path}~{}", label.replace('/', "_")));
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
        unshown: false,
    })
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
