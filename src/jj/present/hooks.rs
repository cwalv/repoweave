//! The commit hooks a git user installed, run for the commits rwv makes: jj
//! runs none.

use crate::check::shell_word;
use crate::jj::{failed, OrFailed};
use crate::path_spelling::slashed;
use crate::vcs::{CommitId, VcsError, Why};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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

/// Hook `name` in `dir`, where one is there that runs. Git for Windows runs one
/// named with `.exe` where the bare name is no file.
fn find(dir: &Path, name: &str, on_windows: bool) -> Option<PathBuf> {
    let program = on_windows.then(|| dir.join(format!("{name}.exe")));
    let mut hooks = std::iter::once(dir.join(name)).chain(program);
    hooks.find(|hook| runs(hook))
}

fn names_an_interpreter(hook: &Path) -> bool {
    let mut first = [0; 2];
    let read = std::fs::File::open(hook).and_then(|mut file| file.read_exact(&mut first));
    read.is_ok() && first == *b"#!"
}

const NO_SHELL: &str = "On Windows git's sh starts a hook that is a script: install Git for \
                        Windows, or put the directory of its sh.exe on PATH";
const NO_INTERPRETER: &str = "It has no `#!` line, and Windows starts such a hook only if it is a \
                              program: name a script's interpreter in its first line, as in \
                              `#!/bin/sh`";

/// The command that starts `hook`, and what to do on Windows if it does not
/// start. Windows itself starts only programs, so git's sh starts a script
/// there, by its path, and the interpreter its `#!` line names runs it. The
/// shell gets path and arguments in one word: that word holds a space, so it
/// stands quoted on the command line, and the shell of Git for Windows expands
/// `'`, `{` and `[` in each word that does not.
fn start(hook: &Path, args: &[&Path], on_windows: bool) -> (Command, Option<&'static str>) {
    let args = args.iter().map(|arg| slashed(arg, on_windows));
    if !on_windows || !names_an_interpreter(hook) {
        let mut command = Command::new(hook);
        command.args(args);
        return (command, on_windows.then_some(NO_INTERPRETER));
    }
    let mut script = "exec".to_owned();
    for word in std::iter::once(slashed(hook, on_windows)).chain(args) {
        script.push(' ');
        script.push_str(&shell_word(&word.to_string_lossy()));
    }
    let mut command = gix::path::env::shell_command();
    command.args(["-c", &script]);
    (command, Some(NO_SHELL))
}

/// Whether a start failed with `ENOEXEC`: the file runs, and has no `#!` line to
/// say by what. git then has sh read it, on every system but Windows.
fn is_no_program(e: &std::io::Error) -> bool {
    const ENOEXEC: i32 = 8;
    e.raw_os_error() == Some(ENOEXEC)
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

struct Hooks<'r> {
    repo: &'r gix::Repository,
    dir: &'r Path,
    on_windows: bool,
}

impl<'r> Hooks<'r> {
    fn of(repo: &'r gix::Repository, dir: &'r Path) -> Self {
        Self {
            repo,
            dir,
            on_windows: cfg!(windows),
        }
    }

    /// Run hook `name`, if there is one, against `index`: how it ended, or why it
    /// did not start.
    fn end_of(
        &self,
        name: &str,
        args: &[&Path],
        index: &Path,
        input: &[u8],
    ) -> Result<Option<Output>, VcsError> {
        let Some(hook) = find(&hooks_dir(self.repo), name, self.on_windows) else {
            return Ok(None);
        };
        let (mut command, way_out) = start(&hook, args, self.on_windows);
        let spawn = |command: &mut Command| {
            command
                .current_dir(self.dir)
                .env("GIT_DIR", slashed(self.repo.git_dir(), self.on_windows))
                .env("GIT_INDEX_FILE", slashed(index, self.on_windows))
                .env("GIT_EDITOR", ":")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
        };
        let mut started = spawn(&mut command);
        if !self.on_windows && started.as_ref().is_err_and(is_no_program) {
            command = gix::path::env::shell_command();
            started = spawn(command.arg(&hook).args(args));
        }
        let what = format!("run the {name} hook {}", hook.display());
        let mut child = started.map_err(|e| match way_out {
            Some(way_out) => {
                let program = Path::new(command.get_program()).display();
                failed(&what, format!("{program} did not start ({e:#}). {way_out}"))
            }
            None => failed(&what, e),
        })?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = std::io::Write::write_all(&mut stdin, input);
        }
        child.wait_with_output().or_failed(&what).map(Some)
    }

    /// Run hook `name`, if there is one, against `index`; a hook that fails
    /// refuses the commit with what it said.
    fn run(&self, name: &str, args: &[&Path], index: &Path, input: &[u8]) -> Result<(), VcsError> {
        match self.end_of(name, args, index, input)? {
            Some(out) if !out.status.success() => {
                let said = said(&out);
                Err(VcsError::refused(self.dir, Why::HookRefused { said }))
            }
            _ => Ok(()),
        }
    }

    /// Run hook `name` of what is done, which it cannot change: why it did not
    /// run, if it did not. One that ran and failed is passed over.
    fn run_after(&self, name: &str, args: &[&Path], index: &Path, input: &[u8]) -> Option<String> {
        let why = match self.end_of(name, args, index, input) {
            Err(e) => format!("{e:#}"),
            Ok(Some(out)) if self.on_windows && no_program_found(&out) => said(&out),
            Ok(_) => return None,
        };
        let (dir, why) = (self.dir.display(), why.trim());
        Some(format!(
            "rwv: the {name} hook in {dir} did not run, which changes nothing: {why}"
        ))
    }
}

/// How a shell ends that cannot start the program it was given; a script whose
/// last command is not found ends so too.
fn no_program_found(out: &Output) -> bool {
    matches!(out.status.code(), Some(126 | 127))
}

fn say(of_a_hook: Option<String>) {
    if let Some(line) = of_a_hook {
        eprintln!("{line}");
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
    .any(|name| find(&dir, name, cfg!(windows)).is_some())
}

/// What runs before a commit of `index` with `message`: the message as the
/// hooks leave it.
pub(in crate::jj) fn before_commit(
    repo: &gix::Repository,
    dir: &Path,
    index: &Path,
    message: &str,
) -> Result<String, VcsError> {
    let hooks = Hooks::of(repo, dir);
    hooks.run("pre-commit", &[], index, &[])?;
    let file = repo.git_dir().join("COMMIT_EDITMSG");
    std::fs::write(&file, message).or_failed("write the commit message")?;
    hooks.run(
        "prepare-commit-msg",
        &[&file, Path::new("message")],
        index,
        &[],
    )?;
    hooks.run("commit-msg", &[&file], index, &[])?;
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
    Hooks::of(repo, dir).run("post-checkout", &args, &repo.index_path(), &[])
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
    say(Hooks::of(repo, dir).run_after(name, &args, &index, &[]));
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
    say(Hooks::of(repo, dir).run_after(
        "post-rewrite",
        &[Path::new("rebase")],
        &index,
        told.as_bytes(),
    ));
}

/// A failing `post-commit` changes nothing, as for git.
pub(in crate::jj) fn after_commit(repo: &gix::Repository, dir: &Path, index: &Path) {
    say(Hooks::of(repo, dir).run_after("post-commit", &[], index, &[]));
}

#[cfg(test)]
mod tests;
