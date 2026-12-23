//! Facts about commits. They are read from git's objects through gix, the
//! library jj-lib reads them through: a pin or a restore point names commits
//! no branch reaches, which jj's own index does not list.

use super::engine::{self, Session};
use super::present::{blobs, index};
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
    pub(super) opened_at: PathBuf,
}

impl JjHistory {
    fn repo(&self) -> Result<gix::Repository, VcsError> {
        let mut repo = gix_at(&self.opened_at)?;
        repo.object_cache_size_if_unset(4 * 1024 * 1024);
        Ok(repo)
    }

    fn held_by(&self, repo: &gix::Repository, ids: &[&CommitId]) -> Result<(), VcsError> {
        for id in ids {
            if repo.find_commit(oid(id)).is_err() {
                return Err(VcsError::NotInStore {
                    repo: self.opened_at.clone(),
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

/// Git's hunks: a length of one is left out of a header, and an empty side
/// starts one line before.
struct Hunks<'a> {
    text: String,
    before: &'a [u8],
}

impl Hunks<'_> {
    /// The nearest line above the hunk that starts like a function, as git
    /// shows beside a hunk's header.
    fn heading(&self, hunk_start: u32) -> Option<String> {
        let above = hunk_start.checked_sub(1)? as usize;
        self.before
            .lines_with_terminator()
            .take(above)
            .filter(|line| {
                line.first()
                    .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'$'))
            })
            .last()
            .map(|line| line.trim_end().to_str_lossy().chars().take(80).collect())
    }

    fn range(start: u32, len: u32) -> String {
        match len {
            1 => start.to_string(),
            0 => format!("{},0", start - 1),
            _ => format!("{start},{len}"),
        }
    }
}

impl gix::diff::blob::unified_diff::ConsumeHunk for Hunks<'_> {
    type Out = String;

    fn consume_hunk(
        &mut self,
        header: gix::diff::blob::unified_diff::HunkHeader,
        lines: &[(gix::diff::blob::unified_diff::DiffLineKind, &[u8])],
    ) -> std::io::Result<()> {
        let heading = self
            .heading(header.before_hunk_start)
            .map(|line| format!(" {line}"))
            .unwrap_or_default();
        self.text.push_str(&format!(
            "@@ -{} +{} @@{heading}\n",
            Self::range(header.before_hunk_start, header.before_hunk_len),
            Self::range(header.after_hunk_start, header.after_hunk_len),
        ));
        for (kind, line) in lines {
            self.text.push(kind.to_prefix());
            self.text.push_str(&line.to_str_lossy());
            if !line.ends_with(b"\n") {
                self.text.push_str("\n\\ No newline at end of file\n");
            }
        }
        Ok(())
    }

    fn finish(self) -> String {
        self.text
    }
}

/// One path's part of `git diff`: its header lines, then its hunks.
fn file_diff(
    repo: &gix::Repository,
    path: &str,
    was: Option<&(gix::index::entry::Mode, gix::ObjectId)>,
    now: Option<&(gix::index::entry::Mode, gix::ObjectId)>,
    out: &mut String,
) -> Result<(), VcsError> {
    let read = |side: Option<&(gix::index::entry::Mode, gix::ObjectId)>| match side {
        Some((mode, id)) if *mode == gix::index::entry::Mode::COMMIT => {
            Ok(format!("Subproject commit {id}\n").into_bytes())
        }
        Some((_, id)) => index::text(repo, *id),
        None => Ok(Vec::new()),
    };
    let (before, after) = (read(was)?, read(now)?);
    let octal = |side: Option<&(gix::index::entry::Mode, gix::ObjectId)>| {
        side.map(|(mode, _)| format!("{:06o}", mode.bits()))
    };
    let abbrev = |side: Option<&(gix::index::entry::Mode, gix::ObjectId)>| match side {
        Some((_, id)) => id.to_hex_with_len(7).to_string(),
        None => "0".repeat(7),
    };
    out.push_str(&format!("diff --git a/{path} b/{path}\n"));
    match (octal(was), octal(now)) {
        (None, Some(mode)) => out.push_str(&format!("new file mode {mode}\n")),
        (Some(mode), None) => out.push_str(&format!("deleted file mode {mode}\n")),
        (Some(a), Some(b)) if a != b => {
            out.push_str(&format!("old mode {a}\nnew mode {b}\n"));
        }
        _ => {}
    }
    if was.map(|(_, id)| id) != now.map(|(_, id)| id) {
        out.push_str(&format!("index {}..{}", abbrev(was), abbrev(now)));
        if let (Some(a), Some(b)) = (octal(was), octal(now)) {
            if a == b {
                out.push_str(&format!(" {a}"));
            }
        }
        out.push('\n');
    }
    if before == after {
        return Ok(());
    }
    let side = |present: bool, prefix: &str| match present {
        true => format!("{prefix}/{path}"),
        false => "/dev/null".to_owned(),
    };
    let (old, new) = (side(was.is_some(), "a"), side(now.is_some(), "b"));
    let binary = |bytes: &[u8]| bytes.iter().take(8000).any(|b| *b == 0);
    if binary(&before) || binary(&after) {
        out.push_str(&format!("Binary files {old} and {new} differ\n"));
        return Ok(());
    }
    out.push_str(&format!("--- {old}\n+++ {new}\n"));
    let input = gix::diff::blob::InternedInput::new(before.as_slice(), after.as_slice());
    let diff = gix::diff::blob::Diff::compute(gix::diff::blob::Algorithm::Myers, &input);
    out.push_str(
        &gix::diff::blob::UnifiedDiff::new(
            &diff,
            &input,
            Hunks {
                text: String::new(),
                before: &before,
            },
            gix::diff::blob::unified_diff::ContextSize::symmetrical(3),
        )
        .consume()
        .or_failed("diff two commits")?,
    );
    Ok(())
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

    fn diff(&self, from: &CommitId, to: &CommitId) -> Result<String, VcsError> {
        let repo = self.repo()?;
        self.held_by(&repo, &[from, to])?;
        let (was, now) = (
            index::entries_of(&repo, from)?,
            index::entries_of(&repo, to)?,
        );
        let mut text = String::new();
        for path in index::differing(&was, &now) {
            file_diff(&repo, &path, was.get(&path), now.get(&path), &mut text)?;
        }
        Ok(text.trim_end().to_owned())
    }

    fn merge(
        &self,
        ours: &CommitId,
        theirs: &CommitId,
        derived: &DerivedContentPolicy,
    ) -> Result<Merged, VcsError> {
        let git = self.repo()?;
        blobs::before_a_merge(&git, ours, theirs)?;
        let session = Session::open(&engine::home_of(&git)?)?;
        let made = integrate::merged_tree(&session, ours, theirs, derived)?;
        let (tree, stages) = match made.stop {
            Some(stop) => (stop.tree, stop.stages),
            None => (
                engine::tree_id(&made.tree).expect("a clean merge is one tree"),
                Default::default(),
            ),
        };
        let mut merged = index::entries_of_tree(&session.git, tree)?;
        for (path, [_, ours, theirs]) in &stages {
            if let Some(entry) = ours.or(*theirs) {
                merged.insert(path.clone(), entry);
            }
        }
        let tree = index::write_tree(&session.git, &merged)?;
        Ok(Merged {
            tree: TreeId::from_object_name(&tree.to_hex().to_string()),
            conflicts: stages.into_keys().collect(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = crate::git::git_command_in_test()
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn a_diff_reads_as_gits_does_for_edits_adds_removals_modes_binaries_and_missing_newlines() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        let numbered = (1..=20).map(|n| format!("line {n}\n")).collect::<String>();
        std::fs::write(dir.join("edited"), &numbered).unwrap();
        std::fs::write(dir.join("gone"), "bye\n").unwrap();
        std::fs::write(dir.join("script"), "#!/bin/sh\n").unwrap();
        std::fs::write(dir.join("tail"), "no newline").unwrap();
        std::fs::write(dir.join("emptied"), "x\n").unwrap();
        std::fs::write(dir.join("binary-gone"), b"\0a").unwrap();
        std::fs::write(dir.join("binary-edited"), b"\0a").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-q", "-m", "one"]);
        let one = git(dir, &["rev-parse", "HEAD"]).trim().to_owned();
        std::fs::write(
            dir.join("edited"),
            numbered
                .replace("line 2\n", "two\n")
                .replace("line 18\n", "eighteen\nand more\n"),
        )
        .unwrap();
        std::fs::remove_file(dir.join("gone")).unwrap();
        std::fs::remove_file(dir.join("binary-gone")).unwrap();
        std::fs::write(dir.join("binary-edited"), b"\0b").unwrap();
        std::fs::write(dir.join("binary-fresh"), b"\0c").unwrap();
        std::fs::write(dir.join("fresh"), "new\nfile\n").unwrap();
        std::fs::write(dir.join("tail"), "no newline, edited").unwrap();
        std::fs::write(dir.join("emptied"), "").unwrap();
        git(dir, &["add", "-A"]);
        git(dir, &["update-index", "--chmod=+x", "script"]);
        git(dir, &["commit", "-q", "-m", "two"]);
        let two = git(dir, &["rev-parse", "HEAD"]).trim().to_owned();

        let history = JjHistory {
            opened_at: dir.join(".git"),
        };
        let said = history
            .diff(
                &CommitId::parse(&one).unwrap(),
                &CommitId::parse(&two).unwrap(),
            )
            .unwrap();
        let expected = git(dir, &["-c", "diff.renames=false", "diff", &one, &two, "--"]);
        assert_eq!(said, expected.trim_end());
    }
}
