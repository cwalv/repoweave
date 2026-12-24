//! A jj store left beside a repository that was put back from an older copy.
//! Its operator moves it aside by hand, told here how, and each checkout then
//! gets a new one.

use super::present::dotjj;
use super::{engine, gix_at, listed, pending, refit, JjVcs};
use crate::vcs::{spelled_in, Action, CommitId, VcsError};
use crate::workspace::quoted;
use jj_lib::repo::RepoLoader;
use std::path::{Path, PathBuf};

/// Beside `.jj`, where git's repository put back once more does not take it
/// away. The `.gitignore` in it hides it from git and from jj.
const ASIDE: &str = ".jj-set-aside-";

fn free_place(home: &Path) -> PathBuf {
    (1u32..)
        .map(|n| home.join(format!("{ASIDE}{n}")))
        .find(|at| at.symlink_metadata().is_err())
        .expect("some number is free")
}

/// Each store moved aside in `home`.
pub(super) fn standing_in(home: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(home).into_iter().flatten();
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(ASIDE))
        .map(|entry| entry.path())
        .collect()
}

fn is_set_aside_in(home: &Path) -> bool {
    !standing_in(home).is_empty()
}

fn branch_keeping(home: &Path, id: &CommitId) -> String {
    let (name, at) = ("<name>", "<commit>");
    spelled_in(&JjVcs, Action::CreateBranch { name, at }, home)
        .replace(name, &format!("kept-{}", id.short()))
        .replace(at, id.short())
}

fn on_no_bookmark(jj: &RepoLoader, git: &gix::Repository, home: &Path) -> String {
    let listed = match listed::still_held(jj, git, home) {
        Ok(listed) => listed,
        Err(why) => {
            return format!(
                "The commits only jj lists, on no bookmark, could not be read ({why:#}). The \
                 repository keeps what it holds of them, among others, and this shows it:\n  {}",
                dotjj::shown_by(home)
            )
        }
    };
    if listed.is_empty() {
        return "The repository holds no commit that only jj lists.".to_owned();
    }
    let mut said = "Only jj lists these commits, on no bookmark, and its new store will not. Keep \
                    each you want on a branch first:"
        .to_owned();
    for commit in &listed {
        said.push_str(&format!(
            "\n  {commit}\n    {}",
            branch_keeping(home, &commit.id)
        ));
    }
    said
}

/// What to do about the store of `jj` in `home`, which names commits that
/// `git` lacks.
pub(super) fn way_out(jj: &RepoLoader, git: &gix::Repository, home: &Path) -> String {
    format!(
        "{}\nThen move jj's store aside. It keeps jj's log of operations and holds none of your \
         files:\n  mv {} {}\nThen run this in the primary and in each workweave. It makes jj's \
         store again from the repository, and until then `jj` does not work there:\n  \
         rwv doctor --fix",
        on_no_bookmark(jj, git, home),
        quoted(&home.join(".jj")),
        quoted(&free_place(home)),
    )
}

/// Whether the checkout at `dir` had a jj store that is gone from its home, or
/// was made again since without it.
pub(super) fn lost_its_store(dir: &Path) -> Result<bool, VcsError> {
    let git = gix_at(dir)?;
    let git_dirs = [git.common_dir(), git.git_dir()];
    if git_dirs.into_iter().any(pending::is_half_made) {
        return Ok(false);
    }
    let Some(home) = engine::home_unless_bare(&git)? else {
        return Ok(false);
    };
    let is_jjs = dir.join(".jj").exists();
    if !home.join(".jj").exists() {
        return Ok(is_jjs || is_set_aside_in(&home));
    }
    if !is_jjs {
        return Ok(false);
    }
    match engine::load(&engine::settings(&git)?, dir) {
        Ok(ws) => Ok(!refit::holds(
            ws.repo_loader(),
            ws.working_copy().operation_id(),
        )?),
        Err(_) => Ok(false),
    }
}

/// What a verb that only reads says of the checkout at `dir`, where the next
/// that may write makes its store again.
pub(super) fn store_to_make(dir: &Path) -> Result<Option<String>, VcsError> {
    Ok(lost_its_store(dir)?.then(|| {
        format!(
            "jj's store no longer has the checkout at {}, as after `.jj` was moved aside, so `jj` \
             does not work there. Run `rwv doctor --fix` in the workspace that holds it, which \
             makes it again from the repository",
            dir.display()
        )
    }))
}
