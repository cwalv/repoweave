//! The commit hooks a git user installed, run for the commits rwv makes: jj
//! runs none.

use crate::jj::OrFailed;
use crate::vcs::{CommitId, VcsError, Why};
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
    input: &[u8],
) -> Result<(), VcsError> {
    let hook = hooks_dir(repo).join(name);
    if !runs(&hook) {
        return Ok(());
    }
    let mut child = std::process::Command::new(&hook)
        .args(args)
        .current_dir(dir)
        .env("GIT_DIR", repo.git_dir())
        .env("GIT_INDEX_FILE", index)
        .env("GIT_EDITOR", ":")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .or_failed(&format!("run the {name} hook"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = std::io::Write::write_all(&mut stdin, input);
    }
    let out = child
        .wait_with_output()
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

/// Whether a hook is there that is shown the index of a commit.
pub(in crate::jj) fn see_a_commit(repo: &gix::Repository) -> bool {
    let dir = hooks_dir(repo);
    [
        "pre-commit",
        "prepare-commit-msg",
        "commit-msg",
        "post-commit",
    ]
    .iter()
    .any(|name| runs(&dir.join(name)))
}

/// What runs before a commit of `index` with `message`: the message as the
/// hooks leave it.
pub(in crate::jj) fn before_commit(
    repo: &gix::Repository,
    dir: &Path,
    index: &Path,
    message: &str,
) -> Result<String, VcsError> {
    run(repo, dir, "pre-commit", &[], index, &[])?;
    let file = repo.git_dir().join("COMMIT_EDITMSG");
    std::fs::write(&file, message).or_failed("write the commit message")?;
    run(
        repo,
        dir,
        "prepare-commit-msg",
        &[&file, Path::new("message")],
        index,
        &[],
    )?;
    run(repo, dir, "commit-msg", &[&file], index, &[])?;
    std::fs::read_to_string(&file).or_failed("read the commit message")
}

fn moved_head(from: Option<&CommitId>, at: &CommitId) -> [String; 3] {
    let from = from.map_or_else(|| "0".repeat(at.as_str().len()), ToString::to_string);
    [from, at.to_string(), "1".to_owned()]
}

/// `post-checkout` in a checkout just made, as `git worktree add` runs it: one
/// that fails refuses the checkout.
pub(in crate::jj) fn after_birth(
    repo: &gix::Repository,
    dir: &Path,
    at: &CommitId,
) -> Result<(), VcsError> {
    let args = moved_head(None, at);
    let args: Vec<&Path> = args.iter().map(Path::new).collect();
    run(repo, dir, "post-checkout", &args, &repo.index_path(), &[])
}

/// What git's own command for the move would have run after it; a hook that
/// fails changes nothing.
pub(in crate::jj) fn after_move(
    repo: &gix::Repository,
    dir: &Path,
    to: &crate::vcs::BringTo,
    from: Option<&CommitId>,
    at: &CommitId,
) {
    use crate::vcs::BringTo;
    let index = repo.index_path();
    let (name, args) = match to {
        BringTo::Advance { .. } => ("post-merge", vec!["0".to_owned()]),
        BringTo::Switch { .. } | BringTo::Detach { .. } => {
            ("post-checkout", moved_head(from, at).to_vec())
        }
        _ => return,
    };
    let args: Vec<&Path> = args.iter().map(Path::new).collect();
    let _ = run(repo, dir, name, &args, &index, &[]);
}

/// `post-rewrite rebase`, told each commit and what it became.
pub(in crate::jj) fn after_replay(
    repo: &gix::Repository,
    dir: &Path,
    rewritten: &[(CommitId, CommitId)],
) {
    let told: String = rewritten
        .iter()
        .map(|(was, now)| format!("{was} {now}\n"))
        .collect();
    let index = repo.index_path();
    let _ = run(
        repo,
        dir,
        "post-rewrite",
        &[Path::new("rebase")],
        &index,
        told.as_bytes(),
    );
}

/// A failing `post-commit` changes nothing, as for git.
pub(in crate::jj) fn after_commit(repo: &gix::Repository, dir: &Path, index: &Path) {
    let _ = run(repo, dir, "post-commit", &[], index, &[]);
}
