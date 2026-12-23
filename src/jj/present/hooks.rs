//! The commit hooks a git user installed, run for the commits rwv makes: jj
//! runs none.

use crate::jj::OrFailed;
use crate::vcs::{VcsError, Why};
use std::path::{Path, PathBuf};

fn hooks_dir(repo: &gix::Repository) -> PathBuf {
    match repo.config_snapshot().trusted_path("core.hooksPath") {
        Ok(Some(path)) => match repo.workdir() {
            Some(top) => top.join(path),
            None => path,
        },
        _ => repo.common_dir().join("hooks"),
    }
}

#[cfg(unix)]
fn runs(hook: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    hook.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runs(hook: &Path) -> bool {
    hook.is_file()
}

/// Run hook `name`, if there is one, against `index`; a hook that fails
/// refuses the commit with what it said.
fn run(
    repo: &gix::Repository,
    dir: &Path,
    name: &str,
    args: &[&Path],
    index: &Path,
) -> Result<(), VcsError> {
    let hook = hooks_dir(repo).join(name);
    if !runs(&hook) {
        return Ok(());
    }
    let out = std::process::Command::new(&hook)
        .args(args)
        .current_dir(dir)
        .env("GIT_DIR", repo.git_dir())
        .env("GIT_INDEX_FILE", index)
        .env("GIT_EDITOR", ":")
        .output()
        .or_failed(&format!("run the {name} hook"))?;
    match out.status.success() {
        true => Ok(()),
        false => Err(VcsError::refused(
            dir,
            Why::HookRefused {
                said: format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                ),
            },
        )),
    }
}

/// What runs before a commit of `index` with `message`: the message as the
/// hooks leave it.
pub(in crate::jj) fn before_commit(
    repo: &gix::Repository,
    dir: &Path,
    index: &Path,
    message: &str,
) -> Result<String, VcsError> {
    run(repo, dir, "pre-commit", &[], index)?;
    let file = repo.git_dir().join("COMMIT_EDITMSG");
    std::fs::write(&file, message).or_failed("write the commit message")?;
    run(
        repo,
        dir,
        "prepare-commit-msg",
        &[&file, Path::new("message")],
        index,
    )?;
    run(repo, dir, "commit-msg", &[&file], index)?;
    std::fs::read_to_string(&file).or_failed("read the commit message")
}

/// A failing `post-commit` changes nothing, as for git.
pub(in crate::jj) fn after_commit(repo: &gix::Repository, dir: &Path, index: &Path) {
    let _ = run(repo, dir, "post-commit", &[], index);
}
