//! The merges git makes and jj does not: a file whose attributes name a merge
//! driver or none, binary content, and a file renamed on one side. gix, which
//! jj-lib already carries, makes them in-process; a text is always jj's to
//! merge.

use super::index::{self, Stages};
use crate::jj::{oid, OrFailed};
use crate::vcs::{CommitId, VcsError};
use gix::attrs::StateRef;
use gix::diff::tree_with_rewrites::Change;
use gix::index::entry::Mode;
use gix::merge::blob::builtin_driver::text::Labels;
use gix::merge::blob::platform::{builtin_merge::Pick, DriverChoice, ResourceRef};
use gix::merge::blob::{BuiltinDriver, Platform, PlatformRef, Resolution, ResourceKind};
use gix::merge::plumbing::tree::{
    apply_index_entries, apply_index_entries::RemovalMode, Conflict, Options, TreatAsUnresolved,
};
use jj_lib::conflict_labels::ConflictLabels;
use jj_lib::conflicts::{
    choose_materialized_conflict_marker_len, materialize_merge_result_to_bytes,
    ConflictMarkerStyle, ConflictMaterializeOptions, MIN_CONFLICT_MARKER_LEN,
};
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
    texts: MergeOptions,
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

/// How gix merges what is no text for jj. `merge=union` diffs too, with git's
/// own choice of diff where the config names none: gix takes Myers then, which
/// can put a change of one entry on another that reads alike.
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
        let sides = [base.unwrap_or(absent), ours, theirs];
        let set = prepared(self.git, &mut self.platform, &self.options, path, sides)?;
        if is_text(&set) {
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

    /// The tree of `theirs` merged into `ours` from `base`, and the versions
    /// of each path git stops on, what it leaves there in the tree. gix says
    /// which files belong together, by name or renamed; the texts of two that
    /// do are merged by jj, and gix is given the outcome.
    pub(in crate::jj) fn trees(
        &mut self,
        trees: [gix::ObjectId; 3],
        labels @ [our_label, _, their_label]: [&str; 3],
    ) -> Result<OfTrees, VcsError> {
        let git = self.git;
        let [base, ours, theirs] = trees;
        let (mut tree, mut conflicts) = self.by_gix(trees, labels)?;
        let sides = [
            index::entries_of_tree(git, ours)?,
            index::entries_of_tree(git, theirs)?,
        ];
        let mut pairs = Vec::new();
        for conflict in &conflicts {
            pairs.extend(self.pair(conflict, &sides, labels)?);
        }
        if !pairs.is_empty() {
            let (mut ours_to, mut theirs_to) = (index::Changes::new(), index::Changes::new());
            for pair in &pairs {
                let [ours_moved, theirs_moved] = pair.moved();
                let [our, their] = pair.at.clone();
                let (made, base) = (Some(pair.made), pair.stages[0]);
                ours_to.insert(our, if ours_moved { made } else { base });
                let changed = theirs_moved || !ours_moved;
                theirs_to.insert(their, if changed { made } else { base });
            }
            let ours = index::changed_tree(git, ours, &ours_to)?;
            let theirs = index::changed_tree(git, theirs, &theirs_to)?;
            (tree, conflicts) = self.by_gix([base, ours, theirs], labels)?;
        }
        let how = TreatAsUnresolved::git();
        let mut state = git.index_from_tree(&tree).or_failed(WHAT)?;
        let mut left = conflicts.iter().filter(|c| c.is_unresolved(how));
        let mut unshown = left.any(|conflict| {
            let mut alone = gix::index::State::clone(&state);
            let one = std::slice::from_ref(conflict);
            !apply_index_entries(one, how, &mut alone, RemovalMode::Mark)
        });
        apply_index_entries(&conflicts, how, &mut state, RemovalMode::Prune);
        let mut stages = index::unmerged(&state);
        let held = index::entries_of_tree(git, tree)?;
        for pair in pairs.into_iter().filter(|pair| !pair.clean) {
            let [ours_moved, theirs_moved] = pair.moved();
            let [our, their] = pair.at;
            if ours_moved && theirs_moved && our != their {
                unshown = true;
                continue;
            }
            let at = if ours_moved { our } else { their };
            let stands = |path: &String| held.get(path) == Some(&pair.made);
            let at = match stands(&at) {
                true => Some(at),
                false => held.keys().find(|path| stands(path)).cloned(),
            };
            match at {
                Some(at) if matches!(stages.get(&at), Some([None, ..])) => {}
                Some(at) => drop(stages.insert(at, pair.stages)),
                None => unshown = true,
            }
        }
        let made = apart(git, tree, stages, [our_label, their_label])?;
        Ok(OfTrees { unshown, ..made })
    }

    fn by_gix(
        &mut self,
        [base, ours, theirs]: [gix::ObjectId; 3],
        [our_label, base_label, their_label]: [&str; 3],
    ) -> Result<(gix::ObjectId, Vec<Conflict>), VcsError> {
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
        Ok((tree, merged.conflicts))
    }

    /// The two files whose contents gix merged at `conflict`, if it did so from
    /// a version both sides had.
    fn pair(
        &mut self,
        conflict: &Conflict,
        [ours, theirs]: &[index::Entries; 2],
        labels: [&str; 3],
    ) -> Result<Option<Pair>, VcsError> {
        let Some(by_gix) = conflict.content_merge() else {
            return Ok(None);
        };
        let (Some(one), Some(other)) = (from_and_to(&conflict.ours), from_and_to(&conflict.theirs))
        else {
            return Ok(None);
        };
        let in_tree = |side: &index::Entries, (_, to): &FromAndTo| side.get(&to.0) == Some(&to.1);
        let (our, their) = match in_tree(ours, &one) {
            true => (one, other),
            false => (other, one),
        };
        if !in_tree(ours, &our) || !in_tree(theirs, &their) || !is_regular(our.0 .1 .0) {
            return Ok(None);
        }
        let ((from, base), (our_path, our)) = our;
        let (_, (their_path, their)) = their;
        let sides = [base, our, their];
        let platform = &mut self.platform;
        let of_text = match sides.iter().all(|(mode, _)| is_regular(*mode)) {
            true => is_text(&prepared(
                self.git,
                platform,
                &self.options,
                &our_path,
                sides,
            )?),
            false => false,
        };
        let (made, clean) = match of_text {
            true => self.text(sides, labels)?,
            false => {
                let made = (merged_mode(sides).0, by_gix.merged_blob_id);
                (made, by_gix.resolution != Resolution::Conflict)
            }
        };
        Ok(Some(Pair {
            from,
            at: [our_path, their_path],
            stages: sides.map(Some),
            made,
            clean,
        }))
    }

    /// The merge jj makes of three texts and whether it is clean; where it is
    /// not, with markers git's tools read.
    pub(in crate::jj) fn text(
        &self,
        sides @ [base, ours, theirs]: [Entry; 3],
        [our_label, base_label, their_label]: [&str; 3],
    ) -> Result<(Entry, bool), VcsError> {
        let texts = [ours, base, theirs].map(|(_, id)| index::text(self.git, id));
        let texts = texts.into_iter().collect::<Result<Vec<_>, _>>()?;
        let texts = Merge::from_vec(texts);
        let labels = [our_label, base_label, their_label].map(str::to_owned);
        let shown = ConflictMaterializeOptions {
            marker_style: ConflictMarkerStyle::Git,
            marker_len: Some(MIN_CONFLICT_MARKER_LEN),
            merge: self.texts.clone(),
        };
        let clean = matches!(merge_hunks(&texts, &self.texts), MergeResult::Resolved(_));
        let labels = ConflictLabels::from_vec(labels.into());
        let text = materialize_merge_result_to_bytes(&texts, &labels, &shown);
        let id = self.git.write_blob(text).or_failed(WHAT)?.detach();
        Ok(((merged_mode(sides).0, id), clean))
    }
}

/// Two files merged as one.
struct Pair {
    from: String,
    at: [String; 2],
    stages: Stages,
    made: Entry,
    clean: bool,
}

impl Pair {
    fn moved(&self) -> [bool; 2] {
        self.at.each_ref().map(|at| *at != self.from)
    }
}

type FromAndTo = ((String, Entry), (String, Entry));

fn from_and_to(change: &Change) -> Option<FromAndTo> {
    let (from, was, base, to, mode, id) = match change {
        Change::Modification {
            location,
            previous_entry_mode,
            previous_id,
            entry_mode,
            id,
        } => (
            location,
            previous_entry_mode,
            previous_id,
            location,
            entry_mode,
            id,
        ),
        Change::Rewrite {
            source_location,
            source_entry_mode,
            source_id,
            entry_mode,
            id,
            location,
            copy: false,
            ..
        } => (
            source_location,
            source_entry_mode,
            source_id,
            location,
            entry_mode,
            id,
        ),
        _ => return None,
    };
    let from = (from.to_string(), ((*was).into(), *base));
    Some((from, (to.to_string(), ((*mode).into(), *id))))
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
