//! What rwv makes of a merge where jj asks: a project's two files by meaning,
//! each path as its merge attribute says, and the rest as jj does, with gix
//! there to say which file was renamed on one side.

use super::blobs;
use super::index::{self, Changes, Entries, Stages, Version};
use super::merges::{self, Left, Merged, Merger};
use super::unsettled;
use crate::git::shared::RWV_MERGE_DRIVER_PREFIX;
use crate::jj::engine::index_entry;
use crate::jj::integrate::Side;
use crate::jj::{failed, OrFailed};
use crate::manifest::{LockFile, Manifest, RepoPath};
use crate::vcs::{CommitId, VcsError};
use crate::verbs::meaning::{self, Reach, Terms, Why};
use gix::bstr::ByteSlice as _;
use jj_lib::backend::{BackendError, TreeId};
use jj_lib::diff::{ContentDiff, DiffHunkKind};
use jj_lib::files::MergeOptions;
use jj_lib::git_backend::GitBackend;
use jj_lib::merge::{Merge, SameChange};
use jj_lib::merged_tree::MergedTree;
use jj_lib::object_id::ObjectId as _;
use jj_lib::repo_path::RepoPath as JjPath;
use jj_lib::store::{SecondOpinion, Store};
use pollster::FutureExt as _;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};

const WHAT: &str = "ask about a merge in conflict";

type SideKept = Box<dyn Fn(&str) -> Option<Side> + Send + Sync>;

/// What goes before gix.
pub(in crate::jj) struct First {
    /// The side a path both changed keeps, by the driver of rwv's it names.
    /// Where there is none the path stays in conflict: rwv's drivers are not
    /// run from here.
    pub(in crate::jj) side_kept: SideKept,
    /// The members' histories, where the store is a project's: its `rwv.toml`
    /// and `rwv.lock` then merge by meaning, before any driver is looked at.
    pub(in crate::jj) members: Option<Box<dyn Reach + Send + Sync>>,
}

/// What rwv decides of the merges made in a store.
pub(in crate::jj) enum Decides {
    /// `rwv.toml` alone, where whoever merges sees to the other paths.
    Manifest,
    #[cfg_attr(not(test), expect(dead_code, reason = "no verb merges so yet"))]
    Every(First),
}

/// From here on every merge made in `store`, those of jj's own rebases too,
/// asks, if it is `git`'s store. Of a file both sides changed that merges by
/// meaning or as its attribute says, jj merges nothing itself.
pub(in crate::jj) fn ask(
    store: &Store,
    git: &gix::Repository,
    decides: Decides,
) -> Result<(), VcsError> {
    if store.backend_impl::<GitBackend>().is_none() {
        return Ok(());
    }
    let texts = store.merge_options().clone();
    let whose = std::sync::Arc::new((git.clone().into_sync(), decides));
    let asked = whose.clone();
    let declared = Mutex::new(None);
    let opinion = SecondOpinion {
        leaves: Box::new(move |merge, path| {
            let (git, decides) = &*whose;
            leaves(
                git,
                decides,
                &declared,
                merge,
                path.as_internal_file_string(),
            )
            .map_err(|e| BackendError::Other(e.into()))
        }),
        about: Box::new(move |_, merge, conflicted| {
            let (git, decides) = &*asked;
            opinion(&git.to_thread_local(), (merge, conflicted), decides, &texts)
                .map_err(|e| BackendError::Other(e.into()))
        }),
    };
    store
        .set_second_opinion(opinion)
        .map_err(|_| failed(WHAT, "the store asks already"))
}

/// The attributes a tree declares, kept for the next path of the same merge.
type Declared = Mutex<Option<(gix::ObjectId, gix::worktree::Stack)>>;

fn leaves(
    git: &gix::ThreadSafeRepository,
    decides: &Decides,
    declared: &Declared,
    merge: &Merge<TreeId>,
    path: &str,
) -> Result<bool, VcsError> {
    let git = git.to_thread_local();
    let trees: Vec<_> = merge
        .iter()
        .map(|id| gix::ObjectId::from_bytes_or_panic(id.as_bytes()))
        .collect();
    let read = |with_lock| {
        let sides = sides(&git, &trees, with_lock)?;
        Ok::<_, VcsError>(sides.is_some_and(|sides| meaning::reads(&sides)))
    };
    if path == Manifest::FILE_NAME {
        return read(false);
    }
    let Decides::Every(first) = decides else {
        return Ok(false);
    };
    if path == LockFile::FILE_NAME && first.members.is_some() && read(true)? {
        return Ok(true);
    }
    let tree = gix::ObjectId::from_bytes_or_panic(merge.first().as_bytes());
    let mut declared = declared.lock().unwrap_or_else(PoisonError::into_inner);
    let mut attributes = match declared.take() {
        Some((of, stack)) if of == tree => gix::AttributeStack::new(stack, &git),
        _ => merges::attributes_in(&git, tree)?,
    };
    let mut found = attributes.selected_attribute_matches(["merge"]);
    let leaves = merges::has_merge_of_its_own(&git, &mut attributes, &mut found, path)?;
    *declared = Some((tree, attributes.detach()));
    Ok(leaves)
}

struct Term {
    tree: gix::ObjectId,
    entries: Entries,
}

impl Term {
    fn read(git: &gix::Repository, tree: gix::ObjectId) -> Result<Self, VcsError> {
        let entries = index::entries_of_tree(git, tree)?;
        Ok(Self { tree, entries })
    }

    /// This tree with `changes` made to it; `None` where a file would stand
    /// in the place of another's directory.
    fn with(
        &self,
        git: &gix::Repository,
        changes: &Changes,
    ) -> Result<Option<gix::ObjectId>, VcsError> {
        let holds = |path: &str| match changes.get(path) {
            Some(to) => to.is_some(),
            None => self.entries.contains_key(path),
        };
        let clash = changes
            .iter()
            .filter(|(_, to)| to.is_some())
            .any(|(path, _)| {
                let below = format!("{path}/");
                let mut beneath = self
                    .entries
                    .range(below.clone()..)
                    .take_while(|(other, _)| other.starts_with(&below));
                path.match_indices('/').any(|(at, _)| holds(&path[..at]))
                    || beneath.any(|(other, _)| holds(other))
            });
        match clash {
            true => Ok(None),
            false => index::changed_tree(git, self.tree, changes).map(Some),
        }
    }
}

fn terms_of(git: &gix::Repository, merge: &Merge<TreeId>) -> Result<Vec<Term>, VcsError> {
    let read = |id: &TreeId| Term::read(git, gix::ObjectId::from_bytes_or_panic(id.as_bytes()));
    merge.iter().map(read).collect()
}

/// Those paths of a merge where one of the trees it is made of is in conflict,
/// or at a folder over or under. The sides and the base of that conflict are
/// terms of the merge like any other, and it could settle there to a text no
/// commit holds: nobody is asked.
fn shut(
    git: &gix::Repository,
    of: &Differing,
    conflicted: &[Merge<TreeId>],
) -> Result<BTreeSet<String>, VcsError> {
    let mut open = BTreeSet::new();
    for tree in conflicted {
        open.extend(differing(&terms_of(git, tree)?).into_keys());
    }
    let mut shut = unsettled::meeting(of.keys(), &open);
    shut.append(&mut open);
    Ok(shut)
}

/// The terms of `merge`, each with what could be merged merged in it.
fn opinion(
    git: &gix::Repository,
    (merge, conflicted): (&Merge<TreeId>, &[Merge<TreeId>]),
    decides: &Decides,
    texts: &MergeOptions,
) -> Result<Option<Merge<TreeId>>, VcsError> {
    let terms = terms_of(git, merge)?;
    let mut differing = differing(&terms);
    let shut = shut(git, &differing, conflicted)?;
    differing.retain(|path, _| !shut.contains(path));
    let pins_merge = !shut.contains(Manifest::FILE_NAME) && !shut.contains(LockFile::FILE_NAME);
    let members = match decides {
        Decides::Every(first) => first.members.as_deref().filter(|_| pins_merge),
        Decides::Manifest => None,
    };
    let (mut settled, mut held) = by_meaning(git, &terms, &differing, members)?;
    let mut merger = Merger::by_attributes_in(git, terms[0].tree, texts)?;
    match decides {
        Decides::Every(first) => by_attribute(
            git,
            &mut merger,
            &differing,
            first,
            (&mut settled, &mut held),
            terms[0].tree,
        )?,
        Decides::Manifest => {
            let others = differing.keys().filter(|path| *path != Manifest::FILE_NAME);
            held.extend(others.cloned());
        }
    }
    let open = |path: &String| !settled.contains_key(path) && !held.contains(path);
    let (three, apart) = three_way(&differing, terms.len(), &open);
    let trees = [three.base, three.ours, three.theirs].map(|n| &terms[n]);
    let pairs = match decides {
        Decides::Every(_) => merger
            .renames(trees.map(|t| t.tree))
            .map(|renames| renames.pairs(trees.map(|t| &t.entries))),
        Decides::Manifest => Ok(Vec::new()),
    };
    let mut pairs = pairs.unwrap_or_default();
    pairs.retain(|pair| {
        let mut names = [&pair.from, &pair.to].into_iter();
        names.all(|path| !shut.contains(path) && open(path) && !apart.contains(path))
    });
    let mut renamed = Vec::new();
    for pair in pairs {
        settled.insert(pair.from.clone(), None);
        match merger.pair(&pair) {
            Ok(Some(Merged::Clean(file))) => drop(settled.insert(pair.to, Some(file))),
            _ => renamed.push((pair.to, pair.versions.map(Some))),
        }
    }
    if settled.is_empty() {
        return Ok(None);
    }
    let mut answer = Vec::new();
    for (n, term) in terms.iter().enumerate() {
        let left = renamed.iter().map(|(to, s)| (to.clone(), three.at(n, s)));
        let Some(tree) = term.with(git, &settled.clone().into_iter().chain(left).collect())? else {
            return Ok(None);
        };
        answer.push(TreeId::from_bytes(tree.as_bytes()));
    }
    Ok(Some(Merge::from_vec(answer)))
}

/// Settle each path in conflict that merges by a driver, rwv's or another, or
/// hold it as it is.
fn by_attribute(
    git: &gix::Repository,
    merger: &mut Merger<'_>,
    differing: &Differing,
    first: &First,
    (settled, held): (&mut Changes, &mut BTreeSet<String>),
    declared_in: gix::ObjectId,
) -> Result<(), VcsError> {
    let mut attributes = merges::attributes_in(git, declared_in)?;
    let mut found = attributes.selected_attribute_matches(["merge"]);
    for (path, versions) in differing {
        if settled.contains_key(path) || held.contains(path) || !contested(versions) {
            continue;
        }
        let left = Merge::from_vec(versions.clone()).simplify();
        let sides = left.as_slice();
        let driver = merges::driver_of(&mut attributes, &mut found, path)?;
        let to = match driver.filter(|name| name.starts_with(RWV_MERGE_DRIVER_PREFIX)) {
            Some(driver) => (first.side_kept)(&driver).map(|side| match side {
                Side::Ours => sides[0],
                Side::Theirs => sides[sides.len() - 1],
            }),
            None => {
                let [ours, base, theirs] = *sides else {
                    continue;
                };
                match merger.file(path, [base, ours, theirs]) {
                    Ok(None) => continue,
                    Ok(Some(Merged::Clean(file))) => Some(Some(file)),
                    Ok(Some(Merged::Stopped(_))) | Err(_) => None,
                }
            }
        };
        match to {
            Some(to) => drop(settled.insert(path.clone(), to)),
            None => drop(held.insert(path.clone())),
        }
    }
    Ok(())
}

/// The terms of a merge that are the base and the sides of a three-way one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ThreeWay {
    base: usize,
    ours: usize,
    theirs: usize,
}

impl ThreeWay {
    /// What of `stages` stands in term `n`.
    fn at(self, n: usize, stages: &Stages) -> Version {
        let places = [self.base, self.ours, self.theirs];
        places
            .iter()
            .position(|of| *of == n)
            .and_then(|at| stages[at])
    }
}

/// The version each term has of a path, where they are not all one.
type Differing = BTreeMap<String, Vec<Version>>;

fn differing(terms: &[Term]) -> Differing {
    let first = &terms[0].entries;
    let paths = terms[1..]
        .iter()
        .flat_map(|term| index::differing(first, &term.entries));
    paths
        .map(|path| {
            let versions = terms.iter().map(|t| t.entries.get(&path).copied());
            let versions = versions.collect();
            (path, versions)
        })
        .collect()
}

/// Whether `versions` are not one once those that cancel out are gone.
fn contested(versions: &[Version]) -> bool {
    let merge = Merge::from_vec(versions.iter().map(comparable).collect::<Vec<_>>());
    merge.resolve_trivial(SameChange::Accept).is_none()
}

/// A merge of more than three terms has a side in conflict already. Away from
/// the paths of that conflict all terms but three cancel out; the paths of
/// `open` where they do not are given beside those three. A path that is gone
/// from some term is kept among those that cancel before any other, since only
/// there can the three show a rename.
fn three_way(
    differing: &Differing,
    terms: usize,
    open: &dyn Fn(&String) -> bool,
) -> (ThreeWay, BTreeSet<String>) {
    let sides = || (0..terms).step_by(2);
    let mut best = None;
    for ours in sides() {
        for theirs in sides().filter(|n| *n > ours) {
            for base in (1..terms).step_by(2) {
                let three = ThreeWay { base, ours, theirs };
                let apart: BTreeSet<String> = differing
                    .iter()
                    .filter(|(path, versions)| open(path) && !rest_cancels(versions, three))
                    .map(|(path, _)| path.clone())
                    .collect();
                let gone = |path: &&String| differing[*path].contains(&None);
                let lost = (apart.iter().filter(gone).count(), apart.len());
                if best.as_ref().is_none_or(|(_, _, least)| lost < *least) {
                    best = Some((three, apart, lost));
                }
            }
        }
    }
    let (three, apart, _) = best.expect("a merge in conflict has two sides");
    (three, apart)
}

fn comparable(version: &Version) -> Option<(u32, gix::ObjectId)> {
    version.map(|(mode, id)| (mode.bits(), id))
}

fn rest_cancels(versions: &[Version], three: ThreeWay) -> bool {
    let rest = |from: usize| {
        let mut rest: Vec<_> = (from..versions.len())
            .step_by(2)
            .filter(|n| ![three.base, three.ours, three.theirs].contains(n))
            .map(|n| comparable(&versions[n]))
            .collect();
        rest.sort();
        rest
    };
    rest(0) == rest(1)
}

/// A lock that pins nothing.
const NO_PINS: &str = "{\"repositories\": {}}";

/// A project's two files as they merge by meaning, and those of them a person
/// must be asked about; neither where a side has none that reads. `rwv.toml`
/// alone where the members' histories are not at hand, or a side's lock does
/// not read.
fn by_meaning(
    git: &gix::Repository,
    terms: &[Term],
    differing: &Differing,
    members: Option<&(dyn Reach + Send + Sync)>,
) -> Result<(Changes, BTreeSet<String>), VcsError> {
    let mut made = (Changes::new(), BTreeSet::new());
    let (manifest, lock) = (Manifest::FILE_NAME, LockFile::FILE_NAME);
    let contested = |path: &&str| differing.get(*path).is_some_and(|v| contested(v));
    let ours = [Some(manifest), members.map(|_| lock)];
    let ours: Vec<&str> = ours.into_iter().flatten().filter(contested).collect();
    if ours.is_empty() {
        return Ok(made);
    }
    let unread = |made| match members {
        Some(_) => by_meaning(git, terms, differing, None),
        None => Ok(made),
    };
    let trees: Vec<_> = terms.iter().map(|term| term.tree).collect();
    let Some(sides) = sides(git, &trees, members.is_some())? else {
        return unread(made);
    };
    let Ok(merged) = meaning::merge(&sides, members.unwrap_or(&Nowhere)) else {
        return unread(made);
    };
    let of_pins = |why| matches!(why, Why::TakenBack | Why::Apart | Why::Unseen);
    for path in ours {
        let (text, asks) = match path == manifest {
            true => (
                merged.manifest.clone(),
                merged.questions.iter().any(|q| !of_pins(q.why)),
            ),
            false => (
                Some(merged.lock.clone()),
                merged.questions.iter().any(|q| q.member().is_some()),
            ),
        };
        match text.filter(|_| !asks) {
            Some(text) => {
                let blob = git.write_blob(text).or_failed(WHAT)?.detach();
                let mode = terms[0].entries[path].0;
                made.0.insert(path.to_owned(), Some((mode, blob)));
            }
            None => drop(made.1.insert(path.to_owned())),
        }
    }
    Ok(made)
}

/// The two files in each tree of a merge, the lock as one that pins nothing
/// where it is not asked for; `None` where a tree lacks one.
fn sides(
    git: &gix::Repository,
    trees: &[gix::ObjectId],
    with_lock: bool,
) -> Result<Option<Terms<meaning::Side>>, VcsError> {
    let (mut sides, mut bases) = (Vec::new(), Vec::new());
    for (n, tree) in trees.iter().enumerate() {
        let text = |path| text_of(git, blobs::version_at(git, Some(*tree), path)?);
        let lock = match with_lock {
            true => text(LockFile::FILE_NAME)?,
            false => Some(NO_PINS.to_owned()),
        };
        let (Some(manifest), Some(lock)) = (text(Manifest::FILE_NAME)?, lock) else {
            return Ok(None);
        };
        let side = meaning::Side {
            manifest: Some(manifest),
            lock,
        };
        match n % 2 {
            0 => sides.push(side),
            _ => bases.push(side),
        }
    }
    Ok(Some(Terms::new(sides, bases)))
}

/// The history of no member.
struct Nowhere;

impl Reach for Nowhere {
    fn reaches(&self, _: &RepoPath, _: &CommitId, _: &CommitId) -> Option<bool> {
        None
    }
}

fn text_of(git: &gix::Repository, version: Version) -> Result<Option<String>, VcsError> {
    let Some((_, id)) = version else {
        return Ok(None);
    };
    Ok(String::from_utf8(index::text(git, id)?).ok())
}

/// What `merged` has at `path`: one version, or those in conflict there.
pub(in crate::jj) fn held_at(merged: &MergedTree, path: &str) -> Result<Merge<Version>, VcsError> {
    let path = JjPath::from_internal_string(path).or_failed(WHAT)?;
    let held = merged.path_value(path).block_on().or_failed(WHAT)?;
    Ok(held.simplify().map(|v| v.as_ref().and_then(index_entry)))
}

/// [`manifest`] of a merge jj has made.
pub(in crate::jj) fn manifest_in(
    git: &gix::Repository,
    merged: &MergedTree,
    stages: Stages,
    labels: [&str; 2],
) -> Result<Option<Merged>, VcsError> {
    let held = held_at(merged, Manifest::FILE_NAME)?;
    match held.as_resolved() {
        Some(merged) => {
            let [base, ours, theirs] = stages;
            let reads = manifest(git, &Merge::from_vec(vec![ours, base, theirs]), labels)?;
            Ok(merged.filter(|_| reads.is_some()).map(Merged::Clean))
        }
        None => manifest(git, &held, labels),
    }
}

/// The merge by meaning of `held`, the versions of an `rwv.toml`; `None` where
/// one of them does not read. Where a person must be asked, what is left there
/// is that merge with only what is asked between markers.
fn manifest(
    git: &gix::Repository,
    held: &Merge<Version>,
    [our_label, their_label]: [&str; 2],
) -> Result<Option<Merged>, VcsError> {
    let (mut sides, mut bases) = (Vec::new(), Vec::new());
    for (n, version) in held.iter().enumerate() {
        let Some(manifest) = text_of(git, *version)? else {
            return Ok(None);
        };
        let side = meaning::Side {
            manifest: Some(manifest),
            lock: NO_PINS.to_owned(),
        };
        match n % 2 {
            0 => sides.push(side),
            _ => bases.push(side),
        }
    }
    let Ok(merged) = meaning::merge(&Terms::new(sides, bases), &Nowhere) else {
        return Ok(None);
    };
    let (Some((mode, _)), Some(text)) = (*held.first(), merged.manifest) else {
        return Ok(None);
    };
    let entry = |text: String| -> Result<_, VcsError> {
        Ok((mode, git.write_blob(text).or_failed(WHAT)?.detach()))
    };
    let Some((ours, others)) = merged.answered.split_first() else {
        return Ok(Some(Merged::Clean(entry(text)?)));
    };
    let theirs = others.iter().rfind(|theirs| *theirs != ours);
    let theirs = theirs.unwrap_or(ours);
    Ok(Some(Merged::Stopped(Left {
        file: Some(entry(marked([(our_label, ours), (their_label, theirs)]))?),
        kind: "contents",
    })))
}

/// The two texts as one, with git's markers where they differ.
fn marked([(our_label, ours), (their_label, theirs)]: [(&str, &str); 2]) -> String {
    let mut out = String::new();
    let mut put = |text: &str| {
        out.push_str(text);
        if !text.is_empty() && !text.ends_with('\n') {
            out.push('\n');
        }
    };
    for hunk in ContentDiff::by_line([ours, theirs]).hunks() {
        let texts = hunk.contents.iter().map(|text| text.to_str_lossy());
        let texts: Vec<_> = texts.collect();
        match hunk.kind {
            DiffHunkKind::Matching => put(&texts[0]),
            DiffHunkKind::Different => {
                put(&format!("<<<<<<< {our_label}"));
                put(&texts[0]);
                put("=======");
                put(&texts[1]);
                put(&format!(">>>>>>> {their_label}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests;
