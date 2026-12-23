//! What rwv makes of a merge jj leaves in conflict: a project's two files by
//! meaning, each path as its merge attribute says, and the rest as gix merges
//! it, which follows a file renamed on one side.

use super::index::{self, Changes, Entries, Stages, Version};
use super::merges::{self, Merged, Merger, OfTrees};
use crate::git::shared::RWV_MERGE_DRIVER_PREFIX;
use crate::jj::integrate::Side;
use crate::jj::{failed, OrFailed};
use crate::manifest::{LockFile, Manifest};
use crate::vcs::VcsError;
use crate::verbs::meaning::{self, Reach, Terms};
use jj_lib::backend::{BackendError, TreeId};
use jj_lib::git_backend::GitBackend;
use jj_lib::merge::{Merge, SameChange};
use jj_lib::object_id::ObjectId as _;
use jj_lib::store::Store;
use std::collections::{BTreeMap, BTreeSet};

const WHAT: &str = "ask about a merge in conflict";

/// What goes before gix.
pub(in crate::jj) struct First {
    /// The side a path both changed keeps, by the driver of rwv's it names.
    /// Where there is none the path stays in conflict: rwv's drivers are not
    /// run from here.
    pub(in crate::jj) side_kept: Box<dyn Fn(&str) -> Option<Side> + Send + Sync>,
    /// The members' histories, where the store is a project's: its `rwv.toml`
    /// and `rwv.lock` then merge by meaning, before any driver is looked at.
    pub(in crate::jj) members: Option<Box<dyn Reach + Send + Sync>>,
}

/// From here on every merge made in `store`, those of jj's own rebases too,
/// asks where jj finds a conflict, if it is `git`'s store. A file jj merges
/// without one is not asked about, whatever its attributes say.
pub(in crate::jj) fn ask(
    store: &Store,
    git: &gix::Repository,
    first: First,
) -> Result<(), VcsError> {
    if store.backend_impl::<GitBackend>().is_none() {
        return Ok(());
    }
    let git = git.clone().into_sync();
    store
        .set_second_opinion(Box::new(move |_, merge| {
            opinion(&git.to_thread_local(), merge, &first)
                .map_err(|e| BackendError::Other(e.into()))
        }))
        .map_err(|_| failed(WHAT, "the store asks already"))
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

/// The terms of `merge`, each with what could be merged merged in it.
fn opinion(
    git: &gix::Repository,
    merge: &Merge<TreeId>,
    first: &First,
) -> Result<Option<Merge<TreeId>>, VcsError> {
    let terms = merge
        .iter()
        .map(|id| Term::read(git, gix::ObjectId::from_bytes_or_panic(id.as_bytes())))
        .collect::<Result<Vec<_>, _>>()?;
    let differing = differing(&terms);
    let mut settled = match &first.members {
        Some(members) => by_meaning(git, &terms, &differing, members.as_ref())?,
        None => Changes::new(),
    };
    let mut merger = Merger::by_attributes_in(git, terms[0].tree)?;
    let mut held = by_attribute(
        git,
        &mut merger,
        &differing,
        first,
        &mut settled,
        terms[0].tree,
    )?;
    let open = |path: &String| !settled.contains_key(path) && !held.contains(path);
    let (three, mut apart) = three_way(&differing, terms.len(), &open);
    apart.append(&mut held);

    let mut alike = settled.clone();
    alike.extend(
        apart
            .iter()
            .map(|path| (path.clone(), differing[path][three.base])),
    );
    let merged = as_git(git, &mut merger, &terms, three, &alike)?;
    let mut answer = Vec::new();
    for (n, term) in terms.iter().enumerate() {
        let tree = match &merged {
            None if settled.is_empty() => return Ok(None),
            None => term.with(git, &settled)?,
            Some((files, stages)) => {
                let kept = apart.iter().map(|path| (path.clone(), differing[path][n]));
                let left = stages
                    .iter()
                    .map(|(path, s)| (path.clone(), three.at(n, s)));
                files.with(git, &kept.chain(left).collect())?
            }
        };
        let Some(tree) = tree else {
            return Ok(None);
        };
        answer.push(TreeId::from_bytes(tree.as_bytes()));
    }
    Ok(Some(Merge::from_vec(answer)))
}

/// Settle each path in conflict that merges by a driver, rwv's or another,
/// and give those that stay in conflict for it.
fn by_attribute(
    git: &gix::Repository,
    merger: &mut Merger<'_>,
    differing: &Differing,
    first: &First,
    settled: &mut Changes,
    declared_in: gix::ObjectId,
) -> Result<BTreeSet<String>, VcsError> {
    let mut attributes = merges::attributes_in(git, declared_in)?;
    let mut found = attributes.selected_attribute_matches(["merge"]);
    let mut held = BTreeSet::new();
    for (path, versions) in differing {
        if settled.contains_key(path) || !contested(versions) {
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
    Ok(held)
}

/// gix's merge of the terms `three` names with the paths of `alike` the same
/// in each, and the versions of the paths it leaves in conflict; `None` where it
/// fails or its conflicts can't be told by paths the terms have.
fn as_git(
    git: &gix::Repository,
    merger: &mut Merger<'_>,
    terms: &[Term],
    three: ThreeWay,
    alike: &Changes,
) -> Result<Option<(Term, BTreeMap<String, Stages>)>, VcsError> {
    let mut trees = Vec::new();
    for n in [three.base, three.ours, three.theirs] {
        let Some(tree) = terms[n].with(git, alike)? else {
            return Ok(None);
        };
        trees.push(tree);
    }
    let Ok(OfTrees {
        tree,
        stages,
        unplaced: false,
        ..
    }) = merger.trees([trees[0], trees[1], trees[2]], ["ours", "base", "theirs"])
    else {
        return Ok(None);
    };
    let named = |path| terms.iter().any(|term| term.entries.contains_key(path));
    if !stages.keys().all(named) {
        return Ok(None);
    }
    Ok(Some((Term::read(git, tree)?, stages)))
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

/// A project's two files as they merge by meaning, but for one a person must
/// be asked about.
fn by_meaning(
    git: &gix::Repository,
    terms: &[Term],
    differing: &Differing,
    members: &dyn Reach,
) -> Result<Changes, VcsError> {
    let contested = |path: &str| differing.get(path).is_some_and(|v| contested(v));
    let (manifest, lock) = (Manifest::FILE_NAME, LockFile::FILE_NAME);
    if !contested(manifest) && !contested(lock) {
        return Ok(Changes::new());
    }
    let (mut sides, mut bases) = (Vec::new(), Vec::new());
    for (n, term) in terms.iter().enumerate() {
        let text = |path: &str| -> Result<Option<String>, VcsError> {
            let Some((_, id)) = term.entries.get(path) else {
                return Ok(None);
            };
            Ok(String::from_utf8(index::text(git, *id)?).ok())
        };
        let (Some(manifest), Some(lock)) = (text(manifest)?, text(lock)?) else {
            return Ok(Changes::new());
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
    let Ok(merged) = meaning::merge(&Terms::new(sides, bases), members) else {
        return Ok(Changes::new());
    };
    let asks_of_members = merged.questions.iter().any(|q| q.member().is_some());
    let new_manifest = merged.manifest.filter(|_| merged.questions.is_empty());
    let new_lock = Some(merged.lock).filter(|_| !asks_of_members);
    let mut settled = Changes::new();
    for (path, text) in [(manifest, new_manifest), (lock, new_lock)] {
        if let Some(text) = text.filter(|_| contested(path)) {
            let blob = git.write_blob(text).or_failed(WHAT)?.detach();
            let mode = terms[0].entries[path].0;
            settled.insert(path.to_owned(), Some((mode, blob)));
        }
    }
    Ok(settled)
}

#[cfg(test)]
mod tests;
