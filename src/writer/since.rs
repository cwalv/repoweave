//! A checkout that somebody committed in, or whose index somebody wrote, while a run
//! that is now led back stood half done there. What their commit took in of the run's
//! stays as they committed it, and the index keeps nothing of the run's beside that.

use super::checkouts::OfIndex;
use super::heads::head_now;
use super::{Became, Entry, Piece, Run, Stands};
use crate::path_spelling::shell_word;
use crate::plan::Change;
use crate::tree_path::TreePath;
use crate::vcs::{counted, first_few, CommitId, Files, Paths, Place, VcsError};
use crate::whose::change::CheckoutAt;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Since {
    index: OfIndex,
    /// Where the index is among the pieces of its entry, and what is told of it where
    /// there is nothing else to say.
    n: usize,
    otherwise: Became,
    commit: CommitId,
    has: Paths,
    /// Those that it has as gone, for they lay aside just then.
    missed: Vec<TreePath>,
}

fn text_of(place: &Place) -> Option<&crate::vcs::Tracked> {
    place.file().or(place.index())
}

impl Since {
    fn before(&self) -> &CommitId {
        &self.index.of().head.from.commit
    }

    fn sides(&self, path: &TreePath) -> Option<[Option<&crate::vcs::Tracked>; 2]> {
        let sides = self.index.of().paths.get(path)?;
        Some(sides.each_ref().map(text_of))
    }

    /// Whether the commit that stands there took `path` in as the run was to have it.
    pub(super) fn took_in(&self, path: &TreePath) -> bool {
        let has = self.has.get(path).map(Option::as_ref);
        self.commit != *self.before()
            && self
                .sides(path)
                .is_some_and(|[from, to]| from != to && has == Some(to))
    }

    /// Whether the commit that stands there has another text than before at any path
    /// of the run's.
    fn says_something_new(&self) -> bool {
        let is_new = |path: &TreePath| {
            let has = self.has.get(path).map(Option::as_ref);
            self.sides(path).is_some_and(|[from, _]| has != Some(from))
        };
        self.index.of().paths.keys().any(is_new)
    }

    /// `path` lies aside, and its older text comes back.
    pub(super) fn comes_back(&mut self, path: &TreePath) {
        let is_gone = matches!(self.has.get(path), Some(None));
        if is_gone && matches!(self.sides(path), Some([Some(_), Some(_)])) {
            self.missed.push(path.clone());
        }
    }
}

fn names<'p>(paths: impl IntoIterator<Item = &'p TreePath>) -> Vec<String> {
    paths.into_iter().map(ToString::to_string).collect()
}

impl Run<'_, '_> {
    /// Of each checkout where a commit stands that the run knows nothing of, or an index
    /// that it didn't leave. One in which something was stopped is none of them.
    pub(super) fn written_since(
        &self,
        pieces: &[Piece],
        standing: &[Stands],
    ) -> Result<BTreeMap<CheckoutAt, Since>, String> {
        let each = || pieces.iter().zip(standing);
        let moved = each().filter_map(|(piece, stands)| match piece {
            Piece::Ref(_, Some(at)) | Piece::Head(_, at, _) if stands.moved_by_us() => Some(at),
            _ => None,
        });
        let moved: BTreeSet<&CheckoutAt> = moved.collect();
        let mut since = BTreeMap::new();
        for (n, (piece, stands)) in each().enumerate() {
            let Piece::Index(it) = piece else { continue };
            let (of, at) = (it.of(), it.checkout());
            if of.ends.is_some() || matches!(stands, Stands::OutOfReach(_)) {
                continue;
            }
            let before = &of.head.from.commit;
            let commit = match moved.contains(at) {
                true => Some(before.clone()),
                false => head_now(self.writer.untouched, at)?.map(|now| now.commit),
            };
            let Some(commit) = commit else { continue };
            let is_the_runs = matches!(stands, Stands::From | Stands::To { ours: true });
            if commit == *before && is_the_runs {
                continue;
            }
            let paths = of.paths.keys().collect();
            let has = self
                .writer
                .files
                .has(it.store(), &Files::Of(commit.clone()), &paths);
            let otherwise = match stands {
                Stands::From => Became::AlreadySo,
                Stands::Theirs(why) | Stands::Unread(why) => Became::Left(why.clone()),
                _ => Became::Left("somebody changed it since".to_owned()),
            };
            let it = Since {
                index: it.clone(),
                n,
                otherwise,
                commit,
                has: has.map_err(|e| format!("{at}: {e:#}"))?,
                missed: Vec::new(),
            };
            since.insert(at.clone(), it);
        }
        Ok(since)
    }

    /// Have each index as the commit beside it, once the files are back, and tell what
    /// was taken in.
    pub(super) fn settle_since(
        &self,
        since: BTreeMap<CheckoutAt, Since>,
        entry: &Entry,
        told: &mut [Became],
    ) {
        for (at, it) in since {
            let taken_out = it.index.gives_back(self, entry.id(), &it.has);
            told[it.n] = match self.said_of(&at, &it, entry, taken_out) {
                said if said.is_empty() => it.otherwise,
                said => Became::Left(said),
            };
        }
    }

    fn said_of(
        &self,
        at: &CheckoutAt,
        it: &Since,
        entry: &Entry,
        taken_out: Result<Vec<TreePath>, String>,
    ) -> String {
        let (verb, commit) = (&entry.head.verb, it.commit.short());
        let dir = shell_word(&at.0.to_string_lossy()).into_owned();
        let mut said = Vec::new();
        let paths = it.index.of().paths.keys();
        let took_in = names(paths.filter(|path| it.took_in(path)));
        let (what, them, they_are) = match &took_in[..] {
            [one] => (one.clone(), "it", "it's"),
            all => {
                let what = format!("{} ({})", counted(all.len(), "file"), first_few(all));
                (what, "them", "they're")
            }
        };
        if !took_in.is_empty() {
            said.push(format!(
                "your commit {commit} took in {what} as `rwv {verb}` had just written {them}; \
                 {they_are} left as you committed {them}"
            ));
        }
        for path in names(&it.missed) {
            let word = shell_word(&path).into_owned();
            said.push(format!(
                "your commit {commit} has {path} as deleted, for it lay aside just then; its \
                 older text stands there again, untracked. To take it in again: git -C {dir} add \
                 -- {word}"
            ));
        }
        if !took_in.is_empty() && it.index.is_of_a_switch() {
            let once = match it.missed.is_empty() {
                true => "",
                false => ", once what was deleted is committed again",
            };
            said.push(match self.that_undoes(it) {
                Ok(line) => format!("To undo that commit{once}: git -C {dir} {line}"),
                Err(why) => format!("How to undo that can't be told: {why}"),
            });
        }
        match taken_out {
            Ok(paths) if paths.is_empty() => {}
            Ok(paths) => said.push(format!(
                "the next commit would have taken in {} as `rwv {verb}` had just written it, \
                 which {commit} hasn't; that is out of the index again",
                first_few(&names(&paths))
            )),
            Err(why) => said.push(format!(
                "what `rwv {verb}` wrote into its index may still be there: {why}"
            )),
        }
        let brings_a_clone =
            |change: &Change| matches!(change, Change::Clone(it) if it.sides.from.is_none());
        if it.says_something_new() && entry.changes.iter().any(brings_a_clone) {
            let update = crate::workspace::rwv_line(&entry.head.who.workspace, "update");
            said.push(format!(
                "The rest of it was taken back. To have each member that rwv.toml lists: {update}"
            ));
        }
        said.join("\n")
    }

    /// What git is given to undo what was committed since, and no more.
    fn that_undoes(&self, it: &Since) -> Result<String, VcsError> {
        let (store, before, commit) = (it.index.store(), it.before(), &it.commit);
        Ok(match self.writer.refs.is_built_on(store, commit, before)? {
            true => format!("revert --no-edit {before}..{commit}"),
            false => format!("reset --keep {before}"),
        })
    }
}
