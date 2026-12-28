//! Objects written for a plan, which no ref and no index names.

use super::checkouts::{entries_in, in_index};
use super::records::failed;
use super::{text_fields, GitVcs, Scratch};
use crate::vcs::{
    BackupName, CheckoutView, CommitId, KeepsTexts, OnDisk, Paths, Stands, TreeId, VcsError,
};
use crate::whose::change::{CheckoutAt, StoreAt};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub fn kept_texts() -> &'static dyn KeepsTexts {
    &GitVcs
}

impl KeepsTexts for GitVcs {
    fn keep(&self, at: &CheckoutAt, text: &[u8]) -> Result<String, VcsError> {
        let args = ["hash-object", "-w", "--stdin", "--no-filters"];
        Ok(GitVcs::run_with_stdin(args, &at.0, text)?.trim().to_owned())
    }

    fn keep_tree(&self, store: &StoreAt, of: &CommitId, paths: &Paths) -> Result<TreeId, VcsError> {
        let scratch = Scratch::take(&store.0)?;
        let index = scratch.path("tree-of-a-plan");
        let in_index = |args: &[&str], input: &[u8]| {
            GitVcs::run_bytes_in(args, &store.0, input, &[("GIT_INDEX_FILE", &index)])
        };
        in_index(&["read-tree", of.as_str()], &[])?;
        let nothing = "0".repeat(of.as_str().len());
        let lines = paths.iter().map(|(path, is)| match is {
            Some(is) => format!("{} {}\t{path}\0", is.mode, is.id),
            None => format!("0 {nothing}\t{path}\0"),
        });
        let lines: String = lines.collect();
        if !lines.is_empty() {
            in_index(&["update-index", "-z", "--index-info"], lines.as_bytes())?;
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
        folders: &BTreeSet<String>,
    ) -> Result<BTreeMap<String, Stands>, VcsError> {
        let is_below = |path: &String| {
            let mut above = path.match_indices('/').map(|(end, _)| &path[..end]);
            above.any(|folder| folders.contains(folder))
        };
        let noted = entries_in(&at.0, None)?;
        let tree = [
            "ls-tree",
            "-r",
            "-z",
            "--name-only",
            "--full-tree",
            of.as_str(),
        ];
        let mut paths: BTreeSet<String> = text_fields(&tree, &at.0)?.into_iter().collect();
        paths.extend(noted.keys().cloned());
        paths.retain(is_below);
        if paths.is_empty() {
            return Ok(BTreeMap::new());
        }
        let scratch = Scratch::take(&at.0)?;
        let index = scratch.path("files-below");
        let index = Path::new(&index);
        let named: String = paths.iter().map(|path| format!("{path}\0")).collect();
        let args = ["update-index", "--add", "--remove", "-z", "--stdin"];
        in_index(&args, &at.0, named.as_bytes(), index)?;
        let files = entries_in(&at.0, Some(index))?;
        let entry = |of: &BTreeMap<_, super::checkouts::Noted>, path: &String| {
            of.get(path).and_then(|noted| noted.entry.clone())
        };
        let stands = |path: String| {
            let file = entry(&files, &path).map(OnDisk::Recorded);
            let index = entry(&noted, &path);
            (path, Stands { index, file })
        };
        Ok(paths.into_iter().map(stands).collect())
    }

    fn keep_state(
        &self,
        at: &CheckoutAt,
        seen: &CheckoutView,
    ) -> Result<Option<(BackupName, CommitId)>, VcsError> {
        super::restore_backup::whole_state_aside(&at.0, seen)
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
