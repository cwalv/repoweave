//! The files an op placed by a rename that met more than a change on the other
//! side, read from the records its steps left, so a resumed op tells them all.

use crate::manifest::{RepoKey, RepoPath};
use crate::op_state::{Intent, OwnerRecord, SyncFrom, TakeInRecord};
use crate::vcs::{told, Renamed, RenamedOutput};
use crate::views::Views;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// The files of one repo that stand where a rename met more than a change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RenamedInOutput {
    /// The member's manifest-relative path, or `(project)`.
    pub path: String,
    /// Where each file stands now, and what each side did.
    pub renamed: Vec<RenamedOutput>,
}

/// What the steps `record`'s op ran to their end placed, by repo in the order
/// they first ran, read through `root`'s checkouts.
pub(crate) fn of_op(views: &Views, record: &OwnerRecord, root: &Path) -> Vec<RenamedInOutput> {
    let mut placed = Vec::new();
    let Some(take_in) = &record.take_in else {
        return placed;
    };
    for step in take_in.steps() {
        let (repo, here, incoming) = match &step.intent {
            Intent::Replay(replay) => (
                &replay.repo,
                "here".to_owned(),
                source(take_in, &replay.repo),
            ),
            Intent::Merge(merge) => (&merge.repo, "here".to_owned(), source(take_in, &merge.repo)),
            Intent::Copy(copy) => (&copy.repo, "here".to_owned(), copied(&copy.commits)),
            Intent::Carry(carry) => (
                &carry.repo,
                format!("in {}", carry.branch),
                format!("in {}", carry.onto.short()),
            ),
            _ => continue,
        };
        let Some((dir, vcs)) = crate::backup::op_checkout(record, root, repo) else {
            continue;
        };
        let key = step.key(&record.id);
        let done = crate::take_in::integrated(vcs.as_ref(), views, &dir, &key);
        if let Ok(Some(done)) = done {
            add(&mut placed, repo, done.renamed, &here, &incoming);
        }
    }
    placed
}

/// Where the work a sync, landing, pull or update takes into `repo` is.
fn source(take_in: &TakeInRecord, repo: &RepoKey) -> String {
    let named = match &take_in.sync_from {
        Some(SyncFrom::Target(name) | SyncFrom::From(name)) => Some(name),
        None => take_in.receiving.get(repo).map(|into| &into.branch),
    };
    named.map_or(UPSTREAM.to_owned(), |name| format!("in {name}"))
}

pub(crate) const UPSTREAM: &str = "in the upstream";

fn copied(commits: &[crate::vcs::CommitId]) -> String {
    match commits {
        [commit] => format!("in {}", commit.short()),
        _ => "in the commits copied".to_owned(),
    }
}

/// Say what a merge of the member at `path` on a branch no checkout holds
/// placed, and add it to `placed`. It is said at once, since no record keeps it
/// for a run that goes on after a stop.
pub(crate) fn say_merged_as_refs(
    placed: &mut Vec<RenamedInOutput>,
    verb: &str,
    path: &RepoPath,
    files: Vec<Renamed>,
    incoming: &str,
) {
    let mut now = Vec::new();
    let repo = RepoKey::Member(path.clone());
    add(&mut now, &repo, files, "here", incoming);
    for line in lines(&now) {
        eprintln!("rwv {verb}: {line}");
    }
    placed.extend(now);
}

/// Add `files` of `repo` to `placed`, each told once.
fn add(
    placed: &mut Vec<RenamedInOutput>,
    repo: &RepoKey,
    files: Vec<Renamed>,
    here: &str,
    incoming: &str,
) {
    for file in told(files, here, incoming) {
        let path = repo.as_str();
        let at = placed.iter().position(|of| of.path == path);
        let at = at.unwrap_or_else(|| {
            placed.push(RenamedInOutput {
                path: path.to_owned(),
                renamed: Vec::new(),
            });
            placed.len() - 1
        });
        if !placed[at].renamed.contains(&file) {
            placed[at].renamed.push(file);
        }
    }
}

/// A line for each file, naming its repo.
pub(crate) fn lines(placed: &[RenamedInOutput]) -> impl Iterator<Item = String> + '_ {
    placed.iter().flat_map(|of| {
        let files = of.renamed.iter();
        files.map(|file| format!("{}: {}", of.path, file.message()))
    })
}
