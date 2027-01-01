//! What stands in the way of a checkout that is brought from one commit to
//! another.

use super::change::{Change, CheckoutAt, Over, PathAt, PathDeed, Words};
use super::facts::{
    Facts, Folder, Leads, Parts, PathTexts, Staged, Standing, Texts, WouldWrite, Written,
};
use super::parts::ProjectFiles;
use super::{judge, Hold, Seen};
use crate::tree_path::TreePath;
use crate::vcs::{CommitId, Held, HeldWhy, OnTheWay, Vcs, VcsError};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The first place along `path`, from the top, where a file or a link stands
/// in the checkout at `dir`: what lies behind a link is not at `path`.
pub(crate) fn first_non_folder(dir: &Path, path: &str) -> Option<String> {
    let above = path.match_indices('/').map(|(end, _)| &path[..end]);
    let mut places = above.chain([path]);
    places
        .find(|place| {
            let stands = dir.join(place).symlink_metadata();
            stands.is_ok_and(|meta| !meta.is_dir())
        })
        .map(str::to_owned)
}

/// Judge what a move of the checkout at `dir`, whose files stand at `from`,
/// writes over or takes away. `has_edits` is whether it was seen to have any;
/// `files` tells which of them rwv generates, where they are a project's.
/// Where the folder itself leads is not looked at.
pub(crate) fn judged(
    vcs: &dyn Vcs,
    dir: &Path,
    [from, to]: [&CommitId; 2],
    has_edits: bool,
    files: Option<&ProjectFiles>,
) -> Result<OnTheWay, VcsError> {
    if from == to {
        return Ok(OnTheWay::default());
    }
    let at = CheckoutAt(dir.to_path_buf());
    let writes = vcs.untouched().move_writes(&at, from, to)?;
    let standing = vcs.untouched().standing(&at, &writes)?;
    let is_new = |path: &TreePath| matches!(writes.paths.get(path), Some(Parts::Whole(brings)) if brings.from.is_none());
    let is_taken = |(path, stands): (&TreePath, &Standing)| {
        *stands != Standing::Nothing
            && (is_new(path) || matches!(stands, Standing::Folder { .. } | Standing::Repository(_)))
    };
    if !has_edits && !standing.iter().any(is_taken) {
        return Ok(OnTheWay::default());
    }
    let mut paths: BTreeSet<TreePath> = writes.paths.keys().cloned().collect();
    let mut same = Vec::new();
    let mut facts = Facts::default();
    for (path, stands) in standing {
        match &stands {
            Standing::Folder { files, .. } => {
                paths.extend(files.iter().map(|file| path.join(file.as_bytes())));
            }
            Standing::SameBytes => same.push(path.clone()),
            _ => {}
        }
        facts.standing.read(PathAt::new(&at, path), stands);
    }
    let differing = vcs.untouched().differences_at(&at, from, &paths)?;
    let mut as_from = BTreeMap::new();
    let mut unlike_the_commit = BTreeSet::new();
    for (path, texts) in &differing {
        if let PathTexts::Compared {
            versions: Parts::Whole(versions),
            ..
        } = texts
        {
            unlike_the_commit.insert(path.clone());
            if versions.staged == Staged::Unsettled {
                as_from.insert(path.clone(), versions.file == versions.committed);
            }
        }
        if matches!(
            texts,
            PathTexts::Compared { .. } | PathTexts::Ignored { .. }
        ) {
            let of = Written::File(PathAt::new(&at, path));
            match files {
                Some(files) => {
                    facts.would_write.take(of.clone(), files.would_write(&of));
                    facts.last_wrote.take(of.clone(), files.last_wrote(&of));
                }
                None => facts.would_write.read(of, WouldWrite::Nothing),
            }
        }
    }
    let changes: Vec<Change> = writes
        .paths
        .keys()
        .map(|path| Change::Path(PathAt::new(&at, path), PathDeed::WritesOver(Over::Aligned)))
        .collect();
    let mine = writes.paths.keys().map(|path| PathAt::new(&at, path));
    let mine: Vec<PathAt> = mine.collect();
    let leads = Leads::WhereItStands;
    facts.leads.read(Folder(at.0.clone()), leads);
    facts
        .texts
        .read(at.clone(), Texts::of_only(paths, differing));
    facts.writes.read(at, writes);
    let verdicts = judge(&facts, &changes, &Words::default());
    let mut held: Vec<Held> = Vec::new();
    let mut generated = Vec::new();
    let mut unmerged = Vec::new();
    let mut rwvs = Vec::new();
    for (at, verdict) in mine.iter().zip(&verdicts) {
        let is_as_from = as_from.get(&at.path);
        if is_as_from == Some(&true) {
            unmerged.push(at.path.to_lossy());
            continue;
        }
        let by = match (verdict.held(), verdict.kept()) {
            (Some((by, _)), _) => by,
            (None, []) => {
                if files.is_some() && unlike_the_commit.contains(&at.path) {
                    rwvs.push(at.path.to_lossy());
                }
                continue;
            }
            (None, kept) if kept.iter().all(|kept| kept.mark().is_some()) => {
                generated.push(at.path.to_lossy());
                continue;
            }
            // Nothing keeps a person's text before a move.
            (None, _) => &[],
        };
        let changed = match is_as_from {
            Some(_) => HeldWhy::Unresolved,
            None => HeldWhy::EditedAndMoved,
        };
        let told = by.iter().map(|hold| match hold {
            Hold::Edit { at, seen } => match seen {
                Seen::Changed => (at, changed),
                Seen::Untracked => (at, HeldWhy::InTheWay),
                Seen::Hidden => (at, HeldWhy::NotCompared),
            },
            Hold::Unsettled(at) => (at, HeldWhy::Unresolved),
            Hold::Ignored(at) => (at, HeldWhy::Ignored),
            Hold::Clone(_) => (at, HeldWhy::Repository),
            _ => (at, HeldWhy::InTheWay),
        });
        let not_told = by.is_empty().then_some((at, HeldWhy::InTheWay));
        held.extend(told.chain(not_told).map(|(at, why)| Held {
            path: at.path.to_lossy(),
            why,
        }));
    }
    for in_the_way in held.iter_mut().filter(|h| h.why == HeldWhy::InTheWay) {
        let link = first_non_folder(dir, &in_the_way.path).filter(|at| dir.join(at).is_symlink());
        if let Some(link) = link {
            in_the_way.path = link;
        }
    }
    held.sort_by(|a, b| a.path.cmp(&b.path));
    held.dedup_by(|a, b| a.path == b.path);
    Ok(OnTheWay {
        held,
        unmerged,
        generated,
        rwvs,
        same,
    })
}

/// That `held` keeps `what` from being written.
pub(crate) fn in_the_way(held: &[Held], what: &str) -> String {
    let has = if held.len() == 1 { "has" } else { "have" };
    let paths: Vec<_> = held.iter().map(|held| held.path.as_str()).collect();
    let paths = paths.join("`, `");
    format!("`{paths}` {has} changes of yours that {what} would overwrite")
}
