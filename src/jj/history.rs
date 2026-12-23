//! Facts about commits. They are read from git's objects through gix, the
//! library jj-lib reads them through: a pin or a restore point names commits
//! no branch reaches, which jj's own index does not list.

use super::engine::{self, Session};
use super::present::index;
use super::{commit_id, gix_at, integrate, oid, OrFailed};
use crate::git::shared::COPIED_FROM;
use crate::vcs::{
    Annotation, CommitId, CommitInfo, CommittedFile, ContentAt, DerivedContentPolicy, History,
    Merged, PatchEquivalents, Range, Relation, TreeId, VcsError,
};
use gix::bstr::ByteSlice;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

#[derive(Debug)]
pub(super) struct JjHistory {
    pub(super) common_dir: PathBuf,
}

impl JjHistory {
    fn repo(&self) -> Result<gix::Repository, VcsError> {
        let mut repo = gix_at(&self.common_dir)?;
        repo.object_cache_size_if_unset(4 * 1024 * 1024);
        Ok(repo)
    }

    fn held_by(&self, repo: &gix::Repository, ids: &[&CommitId]) -> Result<(), VcsError> {
        for id in ids {
            if repo.find_commit(oid(id)).is_err() {
                return Err(VcsError::NotInStore {
                    repo: self.common_dir.clone(),
                    id: id.to_string(),
                });
            }
        }
        Ok(())
    }

    fn beyond(
        &self,
        repo: &gix::Repository,
        to: &[CommitId],
        excluding: &[CommitId],
        first_parent: bool,
    ) -> Result<HashMap<CommitId, Vec<CommitId>>, VcsError> {
        let mut walk = repo
            .rev_walk(to.iter().map(oid))
            .with_hidden(excluding.iter().map(oid));
        if first_parent {
            walk = walk.first_parent_only();
        }
        let mut found = HashMap::new();
        for info in walk.all().or_failed("walk history")? {
            let info = info.or_failed("walk history")?;
            found.insert(
                commit_id(info.id),
                info.parent_ids.iter().map(commit_id).collect(),
            );
        }
        Ok(found)
    }

    fn entries_at(
        &self,
        repo: &gix::Repository,
        at: &ContentAt<'_>,
    ) -> Result<index::Entries, VcsError> {
        match at {
            ContentAt::Commit(commit) => index::entries_of(repo, commit),
            ContentAt::Tree(tree) => index::entries_of_tree(
                repo,
                gix::ObjectId::from_hex(tree.as_str().as_bytes()).or_failed("read a tree")?,
            ),
        }
    }
}

/// `found` newest first, no commit before one it is a parent of, and one line
/// of a merge listed whole before the other, as `git log --topo-order` is.
fn topological(
    found: &HashMap<CommitId, Vec<CommitId>>,
    to: &[CommitId],
    first_parent: bool,
) -> Vec<CommitId> {
    let followed = |id: &CommitId| -> Vec<CommitId> {
        let parents = &found[id];
        let take = if first_parent { 1 } else { parents.len() };
        parents
            .iter()
            .take(take)
            .filter(|p| found.contains_key(p))
            .cloned()
            .collect()
    };
    let mut waiting: HashMap<CommitId, usize> = HashMap::new();
    for id in found.keys() {
        for parent in followed(id) {
            *waiting.entry(parent).or_default() += 1;
        }
    }
    let mut ready: Vec<CommitId> = to
        .iter()
        .rev()
        .filter(|id| found.contains_key(id) && !waiting.contains_key(id))
        .cloned()
        .collect();
    let mut listed = Vec::new();
    let mut seen = BTreeSet::new();
    while let Some(id) = ready.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        for parent in followed(&id) {
            let left = waiting.get_mut(&parent).expect("counted above");
            *left -= 1;
            if *left == 0 {
                ready.push(parent);
            }
        }
        listed.push(id);
    }
    listed
}

/// The trailers of `body`'s last paragraph, where every line of it is one.
fn annotations(body: &str) -> Vec<Annotation> {
    let trimmed = body.trim_end();
    let Some((_, block)) = trimmed.rsplit_once("\n\n") else {
        return Vec::new();
    };
    let mut found: Vec<Annotation> = Vec::new();
    let mut others = 0;
    for line in block.lines() {
        if line.starts_with([' ', '\t']) {
            if let Some(last) = found.last_mut() {
                last.value.push(' ');
                last.value.push_str(line.trim());
            }
            continue;
        }
        let key = line.split_once(':').filter(|(key, _)| {
            !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
        match key {
            Some((key, value)) => found.push(Annotation {
                key: key.to_owned().into(),
                value: value.trim().to_owned(),
            }),
            None if line.starts_with(COPIED_FROM) => others += 0,
            None => others += 1,
        }
    }
    if others > 0 {
        return Vec::new();
    }
    found
}

fn info(repo: &gix::Repository, id: &CommitId) -> Result<CommitInfo, VcsError> {
    let commit = repo.find_commit(oid(id)).or_failed("read a commit")?;
    let body = commit
        .message_raw()
        .or_failed("read a commit")?
        .to_str_lossy()
        .into_owned();
    let annotations = annotations(&body);
    let message = body
        .lines()
        .filter(|line| {
            !annotations
                .iter()
                .any(|a| *line == format!("{}: {}", a.key, a.value))
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_owned();
    Ok(CommitInfo {
        id: id.clone(),
        parents: commit.parent_ids().map(|p| commit_id(p.detach())).collect(),
        summary: body
            .lines()
            .take_while(|line| !line.trim().is_empty())
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join(" "),
        message,
        annotations,
        copied_from: body
            .lines()
            .rev()
            .find_map(|line| line.trim().strip_prefix(COPIED_FROM)?.strip_suffix(')'))
            .and_then(|id| CommitId::parse(id).ok()),
    })
}

/// A commit's change, less where in each file it stands, as `git patch-id`
/// compares changes.
fn patch(
    repo: &gix::Repository,
    from: &index::Entries,
    to: &index::Entries,
) -> Result<Option<String>, VcsError> {
    let paths = index::differing(from, to);
    if paths.is_empty() {
        return Ok(None);
    }
    let mut text = String::new();
    for path in paths {
        let read = |entries: &index::Entries| -> Result<Vec<u8>, VcsError> {
            match entries.get(&path) {
                Some((mode, id)) if *mode != gix::index::entry::Mode::COMMIT => {
                    index::text(repo, *id)
                }
                Some((_, id)) => Ok(id.to_string().into_bytes()),
                None => Ok(Vec::new()),
            }
        };
        let (was, now) = (read(from)?, read(to)?);
        let modes = |e: &index::Entries| e.get(&path).map(|(mode, _)| mode.bits());
        text.push_str(&format!("{path} {:?} {:?}\n", modes(from), modes(to)));
        let input = gix::diff::blob::InternedInput::new(was.as_slice(), now.as_slice());
        let diff = gix::diff::blob::Diff::compute(gix::diff::blob::Algorithm::Myers, &input);
        for hunk in diff.hunks() {
            for (sign, tokens) in [
                (
                    '-',
                    &input.before[hunk.before.start as usize..hunk.before.end as usize],
                ),
                (
                    '+',
                    &input.after[hunk.after.start as usize..hunk.after.end as usize],
                ),
            ] {
                for token in tokens {
                    let line: String = input.interner[*token]
                        .to_str_lossy()
                        .split_whitespace()
                        .collect();
                    text.push(sign);
                    text.push_str(&line);
                    text.push('\n');
                }
            }
        }
    }
    Ok(Some(text))
}

impl History for JjHistory {
    fn relation(&self, a: &CommitId, b: &CommitId) -> Result<Relation, VcsError> {
        if a == b {
            return Ok(Relation::Same);
        }
        let repo = self.repo()?;
        self.held_by(&repo, &[a, b])?;
        let count = |to: &CommitId, less: &CommitId| {
            self.beyond(
                &repo,
                std::slice::from_ref(to),
                std::slice::from_ref(less),
                false,
            )
            .map(|found| found.len() as u32)
        };
        Ok(match (count(a, b)?, count(b, a)?) {
            (ahead, 0) => Relation::Ahead(ahead),
            (0, behind) => Relation::Behind(behind),
            (ahead, behind) => match self.merge_bases(a, b)?.is_empty() {
                true => Relation::Unrelated,
                false => Relation::Diverged { ahead, behind },
            },
        })
    }

    fn merge_bases(&self, a: &CommitId, b: &CommitId) -> Result<Vec<CommitId>, VcsError> {
        let repo = self.repo()?;
        self.held_by(&repo, &[a, b])?;
        Ok(repo
            .merge_bases_many(oid(a), &[oid(b)])
            .or_failed("find a merge base")?
            .into_iter()
            .map(|id| commit_id(id.detach()))
            .collect())
    }

    fn commits(&self, range: &Range) -> Result<Vec<CommitInfo>, VcsError> {
        if range.to.is_empty() {
            return Ok(Vec::new());
        }
        let repo = self.repo()?;
        self.held_by(
            &repo,
            &range.to.iter().chain(&range.excluding).collect::<Vec<_>>(),
        )?;
        let one = range.newest == Some(1)
            && range.to.len() == 1
            && range.excluding.is_empty()
            && range.touching.is_empty();
        if one {
            return Ok(vec![info(&repo, &range.to[0])?]);
        }
        let found = self.beyond(&repo, &range.to, &range.excluding, range.first_parent)?;
        let mut trees: HashMap<CommitId, BTreeMap<String, gix::ObjectId>> = HashMap::new();
        let mut touched = |id: &CommitId| -> Result<BTreeMap<String, gix::ObjectId>, VcsError> {
            if let Some(known) = trees.get(id) {
                return Ok(known.clone());
            }
            let below = |path: &str| {
                range.touching.iter().any(|t| {
                    let t = t.trim_end_matches('/');
                    path == t || path.starts_with(&format!("{t}/"))
                })
            };
            let held: BTreeMap<String, gix::ObjectId> = index::entries_of(&repo, id)?
                .into_iter()
                .filter(|(path, _)| below(path))
                .map(|(path, (_, blob))| (path, blob))
                .collect();
            trees.insert(id.clone(), held.clone());
            Ok(held)
        };
        let mut listed = Vec::new();
        for id in topological(&found, &range.to, range.first_parent) {
            if range.newest.is_some_and(|n| listed.len() >= n) {
                break;
            }
            let commit = info(&repo, &id)?;
            if !range.touching.is_empty() {
                let own = touched(&id)?;
                let mut changed = commit.parents.is_empty() && !own.is_empty();
                for parent in &commit.parents {
                    changed |= touched(parent)? != own;
                }
                if !changed {
                    continue;
                }
            }
            listed.push(commit);
        }
        Ok(listed)
    }

    fn file_in_each(
        &self,
        at: &[ContentAt<'_>],
        path: &str,
    ) -> Result<Vec<Option<Vec<u8>>>, VcsError> {
        let repo = self.repo()?;
        at.iter()
            .map(|at| {
                if let ContentAt::Commit(commit) = at {
                    self.held_by(&repo, &[commit])?;
                }
                let tree = match at {
                    ContentAt::Commit(commit) => repo
                        .find_commit(oid(commit))
                        .or_failed("read a commit")?
                        .tree()
                        .or_failed("read a commit's tree")?,
                    ContentAt::Tree(tree) => repo
                        .find_tree(
                            gix::ObjectId::from_hex(tree.as_str().as_bytes())
                                .or_failed("read a tree")?,
                        )
                        .or_failed("read a tree")?,
                };
                let found = tree
                    .lookup_entry_by_path(path)
                    .or_failed("read a tree")?
                    .filter(|e| e.mode().is_blob_or_symlink());
                found.map(|e| index::text(&repo, e.object_id())).transpose()
            })
            .collect()
    }

    fn held(&self, of: &[CommitId]) -> Result<BTreeSet<CommitId>, VcsError> {
        let repo = self.repo()?;
        Ok(of
            .iter()
            .filter(|id| repo.find_commit(oid(id)).is_ok())
            .cloned()
            .collect())
    }

    fn files(&self, at: &CommitId) -> Result<Vec<CommittedFile>, VcsError> {
        let repo = self.repo()?;
        self.held_by(&repo, &[at])?;
        self.entries_at(&repo, &at.into())?
            .into_iter()
            .filter(|(_, (mode, _))| *mode != gix::index::entry::Mode::COMMIT)
            .map(|(path, (_, id))| {
                Ok(CommittedFile {
                    path,
                    content: index::text(&repo, id)?,
                })
            })
            .collect()
    }

    fn changed_paths(&self, from: &CommitId, to: &CommitId) -> Result<Vec<String>, VcsError> {
        let repo = self.repo()?;
        self.held_by(&repo, &[from, to])?;
        Ok(index::differing(
            &index::entries_of(&repo, from)?,
            &index::entries_of(&repo, to)?,
        ))
    }

    fn diff(&self, _from: &CommitId, _to: &CommitId) -> Result<String, VcsError> {
        Err(super::not_built("History::diff"))
    }

    fn merge(
        &self,
        ours: &CommitId,
        theirs: &CommitId,
        derived: &DerivedContentPolicy,
    ) -> Result<Merged, VcsError> {
        let session = Session::open(&engine::home_of(&self.repo()?)?)?;
        let tree = integrate::merged_tree(&session, ours, theirs, derived)?;
        let (mut merged, conflicts) = engine::split(&session.git, &tree, session.repo.as_ref())?;
        for (path, [_, ours, theirs]) in &conflicts {
            if let Some(entry) = ours.or(*theirs) {
                merged.insert(path.clone(), entry);
            }
        }
        let tree = index::write_tree(&session.git, &merged)?;
        Ok(Merged {
            tree: TreeId::from_object_name(&tree.to_hex().to_string()),
            conflicts: conflicts.into_keys().collect(),
            vcs_said: String::new(),
        })
    }

    fn patch_equivalents(
        &self,
        of: &[CommitId],
        among: &Range,
    ) -> Result<PatchEquivalents, VcsError> {
        let repo = self.repo()?;
        let against_parent = |id: &CommitId| -> Result<Option<String>, VcsError> {
            let commit = info(&repo, id)?;
            if commit.parents.len() > 1 {
                return Ok(None);
            }
            let from = match commit.parents.first() {
                Some(parent) => index::entries_of(&repo, parent)?,
                None => index::Entries::new(),
            };
            patch(&repo, &from, &index::entries_of(&repo, id)?)
        };
        let mut theirs = Vec::new();
        for commit in self.commits(among)? {
            if let Some(text) = against_parent(&commit.id)? {
                theirs.push((text, commit.id));
            }
        }
        let twin = |text: Option<String>| {
            let text = text?;
            theirs
                .iter()
                .find(|(theirs, _)| *theirs == text)
                .map(|(_, id)| id.clone())
        };
        let mut found = PatchEquivalents::default();
        for commit in of {
            match twin(against_parent(commit)?) {
                Some(theirs) => found.matched.push((commit.clone(), theirs)),
                None => found.unmatched.push(commit.clone()),
            }
        }
        let (Some(newest), Some(oldest)) = (of.first(), of.last()) else {
            return Ok(found);
        };
        if let Some(base) = info(&repo, oldest)?.parents.first() {
            found.combined = twin(patch(
                &repo,
                &index::entries_of(&repo, base)?,
                &index::entries_of(&repo, newest)?,
            )?);
        }
        Ok(found)
    }
}
