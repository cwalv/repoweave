//! Objects written for a plan, which no ref and no index names.

use super::checkouts::{entries_in, in_index, listed, Noted};
use super::records::failed;
use super::{listed_fields, GitVcs, Scratch};
use crate::tree_path::TreePath;
use crate::vcs::{
    Annotation, BackupName, CheckoutView, CommitId, InTheMiddle, KeepsTexts, OnDisk, Paths, Stands,
    Tracked, TreeId, VcsError,
};
use crate::whose::change::{CheckoutAt, StoreAt};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub fn kept_texts() -> &'static dyn KeepsTexts {
    &GitVcs
}

impl KeepsTexts for GitVcs {
    fn annotated(&self, message: &str, notes: &[Annotation]) -> String {
        super::with_trailers(message, notes)
    }

    fn keep(&self, at: &CheckoutAt, text: &[u8]) -> Result<String, VcsError> {
        let args = ["hash-object", "-w", "--stdin", "--no-filters"];
        Ok(GitVcs::run_with_stdin(args, &at.0, text)?.trim().to_owned())
    }

    fn taken_in(
        &self,
        at: &CheckoutAt,
        path: &str,
        text: &[u8],
    ) -> Result<(String, Vec<u8>), VcsError> {
        let path = format!("--path={path}");
        let args = ["hash-object", "-w", "--stdin", path.as_str()];
        let id = GitVcs::run_with_stdin(args, &at.0, text)?.trim().to_owned();
        let text = GitVcs::run_bytes_in(&["cat-file", "blob", &id], &at.0, &[], &[])?;
        Ok((id, text))
    }

    fn keep_tree(&self, store: &StoreAt, of: &CommitId, paths: &Paths) -> Result<TreeId, VcsError> {
        let scratch = Scratch::take(&store.0)?;
        let index = scratch.path("tree-of-a-plan");
        let in_index = |args: &[&str], input: &[u8]| {
            GitVcs::run_bytes_in(args, &store.0, input, &[("GIT_INDEX_FILE", &index)])
        };
        in_index(&["read-tree", of.as_str()], &[])?;
        let nothing = "0".repeat(of.as_str().len());
        let mut lines = Vec::new();
        for (path, is) in paths {
            let told = match is {
                Some(is) => format!("{} {}\t", is.mode, is.id),
                None => format!("0 {nothing}\t"),
            };
            lines.extend_from_slice(told.as_bytes());
            lines.extend(listed([path].into_iter()));
        }
        if !lines.is_empty() {
            in_index(&["update-index", "-z", "--index-info"], &lines)?;
        }
        let tree = in_index(&["write-tree"], &[])?;
        Ok(TreeId::from_object_name(
            String::from_utf8_lossy(&tree).trim(),
        ))
    }

    fn keep_below(
        &self,
        at: &CheckoutAt,
        of: &CommitId,
        folders: &BTreeSet<TreePath>,
    ) -> Result<BTreeMap<TreePath, Stands>, VcsError> {
        let is_below = |path: &TreePath| path.above().any(|folder| folders.contains(&folder));
        let noted = entries_in(&at.0, None)?;
        let tree = [
            "ls-tree",
            "-r",
            "-z",
            "--name-only",
            "--full-tree",
            of.as_str(),
        ];
        let of_the_commit = listed_fields(&tree, &at.0)?.into_iter();
        let mut paths: BTreeSet<_> = of_the_commit.map(TreePath::of_bytes).collect();
        paths.extend(noted.keys().cloned());
        paths.retain(is_below);
        each_kept(at, &paths, &noted)
    }

    fn keep_each(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<BTreeMap<TreePath, Stands>, VcsError> {
        match paths.is_empty() {
            true => Ok(BTreeMap::new()),
            false => each_kept(at, paths, &entries_in(&at.0, None)?),
        }
    }

    fn keep_as_it_stands(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<InTheMiddle, VcsError> {
        let noted = entries_in(&at.0, None)?;
        let in_conflict = noted.iter().filter(|(_, noted)| noted.stages.is_some());
        let mut paths = paths.clone();
        paths.extend(in_conflict.map(|(path, _)| path.clone()));
        let is_a_file = |path: &TreePath| {
            let at = path.on_disk().map(|path| at.0.join(path));
            at.is_ok_and(|at| at.symlink_metadata().is_ok_and(|there| !there.is_dir()))
        };
        let there = paths.iter().filter(|path| is_a_file(path)).cloned();
        let mut files = files_kept(at, &there.collect())?;
        let (mut stand, mut in_conflict) = InTheMiddle::default();
        for path in paths {
            let file = files.remove(&path);
            let noted = noted.get(&path);
            match noted.and_then(|noted| noted.stages.clone()) {
                Some(stages) => drop(in_conflict.insert(path, (stages, file))),
                None => {
                    let index = noted.and_then(|noted| noted.entry.clone());
                    let file = file.map(OnDisk::Recorded);
                    stand.insert(path, Stands { index, file });
                }
            }
        }
        Ok((stand, in_conflict))
    }

    fn keep_all(
        &self,
        at: &CheckoutAt,
        had: &[&CommitId],
    ) -> Result<Option<(BackupName, CommitId)>, VcsError> {
        let seen = super::bring::view_of(&at.0)?;
        if let Some(state) = super::restore_backup::state_aside(&at.0, &seen, None)? {
            return Ok(Some(state));
        }
        let Some(tip) = seen.on.commit() else {
            return Ok(None);
        };
        let mut args = vec!["rev-list", "-n1", tip.as_str(), "--not"];
        args.extend(had.iter().map(|had| had.as_str()));
        if super::untouched::answered(&args, &at.0)?.is_empty() {
            return Ok(None);
        }
        let source = super::restore_backup::source_of(&seen);
        let (name, _) = GitVcs::name_for(&at.0, &source, &tip.clone().into(), None)?;
        Ok(Some((name, tip.clone())))
    }

    fn keep_state(
        &self,
        at: &CheckoutAt,
        seen: &CheckoutView,
        generated_only: Option<&[String]>,
    ) -> Result<Option<(BackupName, CommitId)>, VcsError> {
        super::restore_backup::state_aside(&at.0, seen, generated_only)
    }

    fn passes_over(&self, at: &CheckoutAt, path: &str) -> Result<bool, VcsError> {
        let args = ["check-ignore", "-q", "--", path];
        let mut asked = super::git_command();
        asked.args(args).current_dir(&at.0);
        let out = asked
            .output()
            .map_err(|e| VcsError::io("failed to run git check-ignore", e))?;
        match out.status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => {
                let said = String::from_utf8_lossy(&out.stderr);
                Err(failed(&args, &at.0, said.trim().to_owned()))
            }
        }
    }
}

/// Each of `paths` as it stands, where the index has what is `noted`.
fn each_kept(
    at: &CheckoutAt,
    paths: &BTreeSet<TreePath>,
    noted: &BTreeMap<TreePath, Noted>,
) -> Result<BTreeMap<TreePath, Stands>, VcsError> {
    let files = files_kept(at, paths)?;
    let stands = |path: &TreePath| {
        let file = files.get(path).cloned().map(OnDisk::Recorded);
        let index = noted.get(path).and_then(|noted| noted.entry.clone());
        (path.clone(), Stands { index, file })
    };
    Ok(paths.iter().map(stands).collect())
}

/// The files at `paths` that are there, with their texts kept.
fn files_kept(
    at: &CheckoutAt,
    paths: &BTreeSet<TreePath>,
) -> Result<BTreeMap<TreePath, Tracked>, VcsError> {
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let scratch = Scratch::take(&at.0)?;
    let index = scratch.path("files-of-a-checkout");
    let index = Path::new(&index);
    let args = ["update-index", "--add", "--remove", "-z", "--stdin"];
    in_index(&args, &at.0, &listed(paths.iter()), index)?;
    let files = entries_in(&at.0, Some(index))?.into_iter();
    Ok(files
        .filter_map(|(path, noted)| Some((path, noted.entry?)))
        .collect())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::writer::on_disk::sample::{git, made, note};

    /// On a disk that can't have such a name it has no file, and is in the index.
    #[test]
    fn what_stands_below_a_folder_is_kept_whatever_its_name() {
        let (_dir, weave) = made();
        let b = weave.dir.join("b");
        let names = [
            &b"made/n\xff"[..],
            b"made/in\xfe/n",
            b"made/tab\t",
            b"made/text",
        ];
        let [noted, others @ ..] = names.map(TreePath::of_bytes);
        for path in &others {
            note(&b, path, Some("committed"));
        }
        git(&b, &["commit", "-q", "-m", "below"]);
        note(&b, &noted, Some("noted"));
        note(&b, &others[0], None);
        for path in others.iter().chain([&noted]) {
            if let Ok(file) = path.on_disk().map(|path| b.join(path)) {
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, "a person's").unwrap();
            }
        }
        let of = CommitId::parse(&git(&b, &["rev-parse", "HEAD"])).unwrap();
        let (at, store) = (CheckoutAt(b.clone()), weave.store("b"));
        let folders = [TreePath::of_text("made")].into();

        let below = GitVcs.keep_below(&at, &of, &folders).unwrap();

        let mut paths = Vec::from_iter(others.iter().chain([&noted]));
        paths.sort();
        assert_eq!(Vec::from_iter(below.keys()), paths);
        for (path, stands) in &below {
            assert_eq!(stands.index.is_some(), *path != others[0], "{path}");
            let text = match &stands.file {
                Some(OnDisk::Recorded(is)) => Some(git(&b, &["cat-file", "blob", &is.id])),
                _ => None,
            };
            let is_there = path.on_disk().is_ok();
            assert_eq!(text.as_deref(), is_there.then_some("a person's"), "{path}");
        }
        let goes = below.keys().map(|path| (path.clone(), None)).collect();
        let tree = GitVcs.keep_tree(&store, &of, &goes).unwrap();
        let left = git(&b, &["ls-tree", "-r", "--name-only", tree.as_str()]);
        assert!(!left.contains("made"), "{left}");
    }
}
