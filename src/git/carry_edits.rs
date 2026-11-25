//! Reads of the edits standing in a checkout that a carry or a set-aside of
//! them needs: what is staged, the VCS's own mark on the index, and what
//! the VCS does not compare.

use super::{git_command, Argv};
use crate::path_spelling::printed_path;
use crate::vcs::{UncomparedPaths, VcsError};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};

fn git(args: impl Into<Argv>, repo: &Path) -> Result<Output, VcsError> {
    let args = args.into();
    git_command()
        .args(&args)
        .current_dir(repo)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| VcsError::Io {
            ctx: format!("failed to run git {args:?}"),
            source: e,
        })
}

fn succeeded(args: impl Into<Argv>, repo: &Path) -> Result<Vec<u8>, VcsError> {
    let args = args.into();
    let output = git(args.clone(), repo)?;
    if !output.status.success() {
        return Err(VcsError::CommandFailed {
            args: args.into_words(),
            repo: repo.to_path_buf(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    Ok(output.stdout)
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

fn fields(listing: &[u8]) -> impl Iterator<Item = String> + '_ {
    listing
        .split(|b| *b == 0)
        .filter(|l| !l.is_empty())
        .map(|l| String::from_utf8_lossy(l).into_owned())
}

pub(super) fn staged_against_head(repo: &Path, ita: &str) -> Result<Vec<String>, VcsError> {
    Ok(fields(&succeeded(
        [
            "diff",
            "--cached",
            ita,
            "--name-only",
            "--no-renames",
            "--ignore-submodules=all",
            "-z",
            "HEAD",
            "--",
        ],
        repo,
    )?)
    .collect())
}

pub(super) fn index_lock(repo: &Path) -> Result<Option<PathBuf>, VcsError> {
    let lock = printed_path(text(succeeded(
        [
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "index.lock",
        ],
        repo,
    )?));
    Ok(lock.exists().then_some(lock))
}

/// The paths of `paths` git does not compare with what the index records:
/// ignored files the index lacks, and entries marked assume-unchanged or
/// skip-worktree.
pub(super) fn uncompared(repo: &Path, paths: &[String]) -> Result<UncomparedPaths, VcsError> {
    let mut flagged = Argv::from(["--literal-pathspecs", "ls-files", "-v", "-z", "--"]);
    let mut ignored = Argv::from([
        "--literal-pathspecs",
        "ls-files",
        "-z",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--",
    ]);
    for path in paths {
        flagged = flagged.text(path);
        ignored = ignored.text(path);
    }
    let mut assumed = Vec::new();
    let mut skipped = Vec::new();
    for record in fields(&succeeded(flagged, repo)?) {
        let Some((tag, path)) = record.split_once(' ') else {
            continue;
        };
        if !paths.iter().any(|p| p == path) {
            continue;
        }
        if tag.chars().any(|c| c.is_ascii_lowercase()) {
            assumed.push(path.to_owned());
        }
        if tag.eq_ignore_ascii_case("s") {
            skipped.push(path.to_owned());
        }
    }
    let ignored: Vec<String> = fields(&succeeded(ignored, repo)?)
        .filter(|path| paths.contains(path))
        .collect();
    Ok(UncomparedPaths {
        ignored,
        assumed,
        skipped,
    })
}
