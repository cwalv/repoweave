//! The argument vector of a `git` invocation, and the one `Command` that
//! carries it.
//!
//! git's argv is text, and a location is not: `&Path` converts to text in one
//! function, [`GitArg::from_path`]. [`GitCommand`] keeps its `Command` private
//! and takes arguments only as an [`Argv`], whose slots take text
//! (`AsRef<str>`, which a `&Path` is not) or a [`GitArg`]. A path handed to
//! either slot without the conversion is a type error.
//!
//! This module names nothing outside `std`, so a compile probe can include the
//! file on its own.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};

/// `GIT_*` environment variables that git itself sets for hooks (and that
/// other tooling sometimes sets) which silently misdirect any subprocess
/// `git` invocation if inherited.
const GIT_ENV_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_PREFIX",
    "GIT_OBJECT_DIRECTORY",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
];

/// The locale every git runs in. Nothing the backend decides rests on git's
/// wording, which changes between releases as well as between languages;
/// the untranslated messages are what an operator reading a failure rwv
/// carries can search for.
const MESSAGE_LOCALE: &str = "C";

/// The commands `submodule.recurse` bids bring or publish submodules' commits,
/// which they do as the operator set it. Every other git runs with it off:
/// where it is on, git moves a submodule along with its repository's files,
/// over the edits, ignored files and unnamed commits in it.
const BRINGS_OR_PUBLISHES: &[&str] = &["clone", "fetch", "push"];

/// The commands rwv records its own files and keeps a person's edits with.
/// `core.safecrlf` would have them fail over a line ending git then converts
/// anyway, and rwv could neither commit its lock nor keep the edits.
const WRITES_RWV_OWN_FILES_OR_KEEPS_EDITS: &[&str] = &["add", "hash-object", "update-index"];

/// What every rebase rwv starts or continues is held at, whatever the
/// operator's config says: each of these would otherwise move refs the rebase
/// was not asked to move (`updateRefs`), reorder or squash what it replays
/// (`autoSquash`, `rebaseMerges`), stash and re-apply edits rwv judged absent
/// (`autoStash`), take a backend that cannot record what it replayed
/// (`backend`), or stop on a failed record step and retry it
/// (`rescheduleFailedExec`). A key a git release does not know is ignored
/// there.
const HELD_FOR_A_REBASE: [(&str, &str); 6] = [
    ("rebase.updateRefs", "false"),
    ("rebase.autoSquash", "false"),
    ("rebase.autoStash", "false"),
    ("rebase.rebaseMerges", "false"),
    ("rebase.backend", "merge"),
    ("rebase.rescheduleFailedExec", "false"),
];

/// Has git, and what it starts, fetch nothing: no text either that a partial
/// clone lacks. Git before 2.45 fetches in spite of the first, but by no protocol.
pub(super) const FETCHES_NOTHING: [(&str, &str); 2] =
    [("GIT_NO_LAZY_FETCH", "1"), ("GIT_ALLOW_PROTOCOL", "")];

/// `text` in single quotes, as git writes a `-c` key and value into
/// `GIT_CONFIG_PARAMETERS`: a key that holds `=` (a branch named `a=b`) is
/// whole only that way.
fn shell_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The `git` Apple's command line tools install: a go-between that looks up
/// the selected developer directory at every start, then runs the git there.
#[cfg(target_os = "macos")]
const APPLE_GO_BETWEEN: &str = "/usr/bin/git";

/// The program every git starts from: `git` as `PATH` finds it, unless that
/// is Apple's go-between, which is asked once for the git it runs.
#[cfg(target_os = "macos")]
fn program(on_start: fn(&Command)) -> &'static OsStr {
    static FOUND: std::sync::OnceLock<std::ffi::OsString> = std::sync::OnceLock::new();
    FOUND.get_or_init(|| {
        past_the_go_between(
            std::env::var_os("PATH").as_deref(),
            Path::new(APPLE_GO_BETWEEN),
            on_start,
        )
    })
}

#[cfg(not(target_os = "macos"))]
fn program(_: fn(&Command)) -> &'static OsStr {
    OsStr::new("git")
}

/// `git`, or, where the first `git` on `search` is `go_between` itself, the
/// `git` in the directory `go_between --exec-path` names, by its absolute
/// path: the program the go-between would have run, with nothing added to
/// `PATH`. A link to the go-between is a git someone put there, and stays.
///
/// The real git finds its own directory from the path it is started by, so
/// it is never started through a link or a copy placed elsewhere.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn past_the_go_between(
    search: Option<&OsStr>,
    go_between: &Path,
    on_start: fn(&Command),
) -> std::ffi::OsString {
    let first = search.and_then(|search| {
        std::env::split_paths(search)
            .map(|dir| dir.join("git"))
            .find(|candidate| is_executable(candidate))
    });
    if first.as_deref() != Some(go_between) {
        return "git".into();
    }
    run_by(go_between, on_start).map_or_else(|| "git".into(), PathBuf::into_os_string)
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn run_by(go_between: &Path, on_start: fn(&Command)) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut asked = started_from(go_between.as_os_str());
    asked
        .arg("--exec-path")
        .env_remove("GIT_EXEC_PATH")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    on_start(&asked);
    let answer = asked.output().ok().filter(|out| out.status.success())?;
    let dir = PathBuf::from(std::ffi::OsString::from_vec(
        answer.stdout.trim_ascii_end().to_vec(),
    ));
    let git = dir.join("git");
    (dir.is_absolute() && is_executable(&git)).then_some(git)
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(test))]
fn started_from(program: &OsStr) -> Command {
    Command::new(program)
}

#[cfg(test)]
fn started_from(program: &OsStr) -> Command {
    crate::test_env::command(program)
}

/// A path in the form git is told it: its UTF-8 text, unchanged.
///
/// Only [`GitArg::from_path`] makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct GitArg {
    text: String,
}

/// A path that has no UTF-8 spelling for git to be told.
#[derive(Debug)]
pub(super) struct NotUtf8 {
    subject: String,
    path: PathBuf,
}

impl NotUtf8 {
    pub(super) fn subject(&self) -> &str {
        &self.subject
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }
}

impl GitArg {
    /// The one conversion from a path to text for git: a path that is not
    /// valid UTF-8 is refused, naming it as `subject`, rather than handed to
    /// git in a lossy spelling that names some other path.
    pub(super) fn from_path(path: &Path, subject: &str) -> Result<GitArg, NotUtf8> {
        path.to_str()
            .map(|text| GitArg {
                text: text.to_owned(),
            })
            .ok_or_else(|| NotUtf8 {
                subject: subject.to_owned(),
                path: path.to_path_buf(),
            })
    }

    pub(super) fn as_str(&self) -> &str {
        &self.text
    }
}

/// The words after `git`, in order.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct Argv {
    words: Vec<OsString>,
}

impl Argv {
    pub(super) fn text(mut self, word: impl AsRef<str>) -> Argv {
        self.words.push(word.as_ref().into());
        self
    }

    pub(super) fn path(mut self, path: &GitArg) -> Argv {
        self.words.push(path.text.clone().into());
        self
    }

    /// `name`, which ends on its `=`, with a path as git records it in the same
    /// word: `None` where a program here can't be told those bytes.
    pub(super) fn recorded(mut self, name: &str, path: &[u8]) -> Option<Argv> {
        #[cfg(unix)]
        let path: &OsStr = std::os::unix::ffi::OsStrExt::from_bytes(path);
        #[cfg(not(unix))]
        let path = OsStr::new(std::str::from_utf8(path).ok()?);
        let mut word = OsString::from(name);
        word.push(path);
        self.words.push(word);
        Some(self)
    }

    pub(super) fn words(&self) -> &[OsString] {
        &self.words
    }

    /// As text for an operator's message.
    pub(super) fn into_words(self) -> Vec<String> {
        let words = self.words.into_iter();
        words
            .map(|word| word.to_string_lossy().into_owned())
            .collect()
    }
}

impl fmt::Debug for Argv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.words.fmt(f)
    }
}

impl<I> From<I> for Argv
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    fn from(words: I) -> Argv {
        Argv {
            words: words.into_iter().map(|word| word.as_ref().into()).collect(),
        }
    }
}

impl From<&Argv> for Argv {
    fn from(argv: &Argv) -> Argv {
        argv.clone()
    }
}

/// A `git` process to be run, with the `GIT_*` environment that would
/// redirect it removed.
///
/// rwv resolves its own paths; inheriting those variables from the
/// surrounding process (a `pre-push` hook, another git invocation) makes
/// `git` operate on the wrong repository regardless of the working directory
/// set here.
/// Whether `dir` is a repository's own directory whose `core.worktree` names
/// a directory that is gone. A submodule's store keeps naming its checkout
/// after the checkout is removed, and git refuses to run in it then; with the
/// store standing in as its own work tree, what reads only refs and objects
/// runs there.
fn names_a_gone_work_tree(dir: &Path) -> bool {
    if !dir.join("HEAD").is_file() || !dir.join("objects").is_dir() {
        return false;
    }
    let Ok(config) = std::fs::read_to_string(dir.join("config")) else {
        return false;
    };
    let mut in_core = false;
    config.lines().map(str::trim).any(|line| {
        if line.starts_with('[') {
            in_core = line.eq_ignore_ascii_case("[core]");
            return false;
        }
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        in_core
            && key.trim().eq_ignore_ascii_case("worktree")
            && !dir.join(value.trim().trim_matches('"')).exists()
    })
}

/// Whether `dir` is what git keeps of a repository or of a linked checkout. Under
/// `safe.bareRepository = explicit` git that runs in one goes by it only where it is named:
/// a bare one in every release, a `.git` in older ones.
fn is_a_repositorys_own(dir: &Path) -> bool {
    dir.join("HEAD").is_file()
        && (dir.join("objects").is_dir() || dir.join("commondir").is_file())
        && dir.join(".git").symlink_metadata().is_err()
}

pub(super) struct GitCommand {
    on_start: fn(&Command),
    set_aside: Vec<(String, &'static str)>,
    stdin_set: bool,
    stdout_set: bool,
    stderr_set: bool,
    command: Command,
}

impl GitCommand {
    /// A git command whose start, and the one start that finds which git
    /// to run, `on_start` sees just before each happens.
    pub(super) fn new(on_start: fn(&Command)) -> GitCommand {
        let mut command = GitCommand::over(started_from(program(on_start)));
        command.on_start = on_start;
        command
    }

    fn over(mut command: Command) -> GitCommand {
        for var in GIT_ENV_VARS {
            command.env_remove(var);
        }
        #[cfg(test)]
        if speech::translated() {
            speech::translate(&mut command);
            return GitCommand::of(command);
        }
        command.env("LC_ALL", MESSAGE_LOCALE);
        GitCommand::of(command)
    }

    fn of(command: Command) -> GitCommand {
        GitCommand {
            command,
            on_start: |_| {},
            set_aside: Vec::new(),
            stdin_set: false,
            stdout_set: false,
            stderr_set: false,
        }
    }

    /// The arguments given so far, as text for an operator's message.
    pub(super) fn words(&self) -> Vec<String> {
        self.command
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    pub(super) fn args(&mut self, args: impl Into<Argv>) -> &mut GitCommand {
        self.command.args(args.into().words());
        self
    }

    pub(super) fn env(&mut self, key: &str, value: &str) -> &mut GitCommand {
        self.command.env(key, value);
        self
    }

    pub(super) fn env_remove(&mut self, key: &str) -> &mut GitCommand {
        self.command.env_remove(key);
        self
    }

    /// Hold the setting `key` at `value` for this git and those it starts,
    /// whatever the operator's config says.
    pub(super) fn set_aside(&mut self, key: String, value: &'static str) {
        self.set_aside.push((key, value));
    }

    pub(super) fn current_dir(&mut self, dir: impl AsRef<Path>) -> &mut GitCommand {
        let dir = dir.as_ref();
        let mut envs = self.command.get_envs();
        let is_named = envs.any(|(key, value)| key == "GIT_DIR" && value.is_some());
        if names_a_gone_work_tree(dir) {
            self.command.env("GIT_DIR", dir).env("GIT_WORK_TREE", dir);
        } else if !is_named && is_a_repositorys_own(dir) {
            // As git itself has it for what it starts from there: else the folder is its
            // work tree, in which a file `HEAD` stands.
            self.command
                .env("GIT_DIR", ".")
                .env("GIT_IMPLICIT_WORK_TREE", "0");
        }
        self.command.current_dir(dir);
        self
    }

    pub(super) fn stdin(&mut self, stdin: Stdio) -> &mut GitCommand {
        self.command.stdin(stdin);
        self.stdin_set = true;
        self
    }

    pub(super) fn stdout(&mut self, stdout: Stdio) -> &mut GitCommand {
        self.command.stdout(stdout);
        self.stdout_set = true;
        self
    }

    pub(super) fn stderr(&mut self, stderr: Stdio) -> &mut GitCommand {
        self.command.stderr(stderr);
        self.stderr_set = true;
        self
    }

    /// Run to the end with what the child writes collected, standard input
    /// closed unless given, as `Command::output` runs it.
    pub(super) fn output(&mut self) -> io::Result<Output> {
        if !self.stdin_set {
            self.command.stdin(Stdio::null());
        }
        if !self.stdout_set {
            self.command.stdout(Stdio::piped());
        }
        if !self.stderr_set {
            self.command.stderr(Stdio::piped());
        }
        self.spawn()?.wait_with_output()
    }

    pub(super) fn status(&mut self) -> io::Result<ExitStatus> {
        self.spawn()?.wait()
    }

    pub(super) fn spawn(&mut self) -> io::Result<Child> {
        self.starting();
        self.command.spawn()
    }

    /// What every start goes through, once its arguments are all given.
    ///
    /// The settings are appended to `GIT_CONFIG_PARAMETERS`, where git keeps
    /// the `-c` it was given and hands it to the gits it starts. Git reads it
    /// after the config files and after `GIT_CONFIG_COUNT`, and the last
    /// entry of a key counts, so a setting appended here wins over the
    /// operator's `-c` as well.
    fn starting(&mut self) {
        let mut words = self.command.get_args().filter_map(OsStr::to_str);
        let mut verb = words.next();
        while verb.is_some_and(|word| word.starts_with('-')) {
            verb = words.nth(usize::from(verb == Some("-c")));
        }
        let verb_in = |these: &[&str]| verb.is_some_and(|verb| these.contains(&verb));
        let (brings, writes, rebases) = (
            verb_in(BRINGS_OR_PUBLISHES),
            verb_in(WRITES_RWV_OWN_FILES_OR_KEEPS_EDITS),
            verb_in(&["rebase"]),
        );
        if !brings {
            self.set_aside("submodule.recurse".to_owned(), "false");
        }
        if writes {
            self.set_aside("core.safecrlf".to_owned(), "false");
        }
        if rebases {
            for (key, value) in HELD_FOR_A_REBASE {
                self.set_aside(key.to_owned(), value);
            }
        }
        let mut parameters = std::env::var_os("GIT_CONFIG_PARAMETERS")
            .filter(|_| !cfg!(test))
            .unwrap_or_default();
        for (key, value) in std::mem::take(&mut self.set_aside) {
            if !parameters.is_empty() {
                parameters.push(" ");
            }
            parameters.push(format!("{}={}", shell_quoted(&key), shell_quoted(value)));
            self.command.env("GIT_CONFIG_PARAMETERS", &parameters);
        }
        (self.on_start)(&self.command);
    }

    /// The command run by `/bin/sh -c script <git> <args>`, in the same
    /// directory and environment, so `script` decides when and whether git
    /// runs, which it does as `"$0" "$@"`.
    #[cfg(unix)]
    pub(super) fn into_wrapped(mut self, script: &str) -> Command {
        self.starting();
        let mut sh = Command::new("/bin/sh");
        #[cfg(test)]
        sh.env_clear();
        sh.arg("-c")
            .arg(script)
            .arg(self.command.get_program())
            .args(self.command.get_args());
        for (key, value) in self.command.get_envs() {
            match value {
                Some(value) => sh.env(key, value),
                None => sh.env_remove(key),
            };
        }
        if let Some(dir) = self.command.get_current_dir() {
            sh.current_dir(dir);
        }
        sh
    }

    /// The command, created with its first thread suspended.
    #[cfg(windows)]
    pub(super) fn into_suspended(mut self) -> Command {
        use std::os::windows::process::CommandExt;
        const CREATE_SUSPENDED: u32 = 0x0000_0004;
        self.starting();
        self.command.creation_flags(CREATE_SUSPENDED);
        self.command
    }

    /// The `Command` itself, which takes any argument. Only a test fixture
    /// that builds the state the code under test reads has a use for it.
    #[cfg(test)]
    pub(super) fn into_command(self) -> Command {
        self.command
    }
}

/// The language a test has git speak. Every git a thread spawns while
/// [`speech::in_translated_git`] runs is spawned without the locale pin and
/// asked for German, so a decision that rests on git's wording fails there.
#[cfg(test)]
pub(crate) mod speech {
    use std::cell::Cell;
    use std::process::Command;

    const LANGUAGE: &str = "de";

    /// glibc ignores `LANGUAGE` while the messages locale is `C`.
    const MESSAGES_LOCALE: &str = "en_US.UTF-8";

    thread_local! {
        static TRANSLATED: Cell<bool> = const { Cell::new(false) };
    }

    pub(super) fn translated() -> bool {
        TRANSLATED.with(Cell::get)
    }

    pub(super) fn translate(command: &mut Command) {
        command
            .env_remove("LC_ALL")
            .env("LANGUAGE", LANGUAGE)
            .env("LC_MESSAGES", MESSAGES_LOCALE);
    }

    /// Run `body` with every git this thread spawns unpinned and asked for
    /// German. A host whose git has no German says so on stderr, and `body`
    /// still runs without the pin.
    pub(crate) fn in_translated_git<T>(body: impl FnOnce() -> T) -> T {
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                TRANSLATED.with(|t| t.set(false));
            }
        }
        TRANSLATED.with(|t| t.set(true));
        let _restore = Restore;
        if !speaks_german() {
            eprintln!("this host's git has no German: the run is unpinned but untranslated");
        }
        body()
    }

    fn speaks_german() -> bool {
        let mut probe = crate::test_env::command("git");
        translate(&mut probe);
        probe
            .args(["rev-parse", "--verify", "no-such-revision-here"])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .is_ok_and(|out| !out.stderr.starts_with(b"fatal:"))
    }
}

#[cfg(test)]
mod tests {
    //! A path handed to git is the path that was handed in, not a resolved
    //! one, and a path that is not valid UTF-8 is refused rather than
    //! respelled.

    use super::*;

    fn told(path: &str) -> String {
        GitArg::from_path(Path::new(path), "path")
            .unwrap()
            .as_str()
            .to_owned()
    }

    #[test]
    fn a_path_is_handed_over_unchanged() {
        let absolute = if cfg!(windows) {
            r"C:\weave\member"
        } else {
            "/weave/member"
        };
        assert_eq!(told(absolute), absolute);
        assert_eq!(told("nested/entry"), "nested/entry");
    }

    #[test]
    fn every_variable_that_redirects_git_is_removed_from_its_environment() {
        let mut redirected = crate::test_env::command("git");
        for var in GIT_ENV_VARS {
            redirected.env(var, "elsewhere");
        }
        let command = GitCommand::over(redirected).into_command();
        assert!(!GIT_ENV_VARS.is_empty());
        for var in GIT_ENV_VARS {
            assert!(
                !command
                    .get_envs()
                    .any(|(name, value)| name == *var && value.is_some()),
                "{var} reaches the git this command spawns"
            );
        }
    }

    #[test]
    fn a_git_moves_no_submodule_by_itself_unless_it_brings_or_publishes_commits() {
        let read_by = |args: &[&str]| {
            let mut command = GitCommand::new(|_| {});
            command.args(args.iter().copied()).starting();
            let set = command.command.get_envs();
            set.filter_map(|(key, value)| Some((key.to_str()?, value?.to_str()?)))
                .filter(|(key, _)| *key == "GIT_CONFIG_PARAMETERS")
                .map(|(key, value)| format!("{key}={value}"))
                .collect::<Vec<_>>()
        };
        for verb in ["checkout", "switch", "reset", "read-tree", "merge"] {
            for before in [&[][..], &["-c", "core.splitIndex=false"], &["-c", "fetch"]] {
                assert_eq!(
                    read_by(&[before, &[verb, "fetch"]].concat()),
                    ["GIT_CONFIG_PARAMETERS='submodule.recurse'='false'"],
                    "git {before:?} {verb}"
                );
            }
        }
        let rebase = read_by(&["rebase"]);
        assert_eq!(rebase.len(), 1);
        for held in [
            "'submodule.recurse'='false'",
            "'rebase.updateRefs'='false'",
            "'rebase.backend'='merge'",
        ] {
            assert!(rebase[0].contains(held), "{held}: {rebase:?}");
        }
        for verb in ["clone", "fetch", "push"] {
            for before in [&[][..], &["-c", "a.b=c"]] {
                assert_eq!(
                    read_by(&[before, &[verb]].concat()),
                    [""; 0],
                    "git {before:?} {verb}"
                );
            }
        }
    }

    #[test]
    fn a_setting_held_aside_is_whole_where_its_key_holds_an_equals_sign_or_a_quote() {
        let mut command = GitCommand::new(|_| {});
        command.args(["merge"]);
        command.set_aside("branch.a=b'c.mergeOptions".to_owned(), "");
        command.starting();
        let given = command.command.get_envs().find_map(|(key, value)| {
            (key == "GIT_CONFIG_PARAMETERS").then(|| value.unwrap().to_str().unwrap().to_owned())
        });
        assert_eq!(
            given.as_deref(),
            Some("'branch.a=b'\\''c.mergeOptions'='' 'submodule.recurse'='false'")
        );
    }

    fn under_explicit(dir: &Path, args: &[&str]) -> Output {
        GitCommand::new(|_| {})
            .args(args.to_vec())
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "safe.bareRepository")
            .env("GIT_CONFIG_VALUE_0", "explicit")
            .current_dir(dir)
            .output()
            .unwrap()
    }

    #[test]
    fn git_runs_in_a_repositorys_own_folder_whatever_safe_bare_repository_says() {
        let tmp = tempfile::tempdir().unwrap();
        for of_it in [&["--bare", "bare"][..], &["files"]] {
            let made = under_explicit(tmp.path(), &[&["init", "-q"], of_it].concat());
            assert!(made.status.success(), "{made:?}");
        }
        let (bare, store) = (tmp.path().join("bare"), tmp.path().join("files/.git"));

        for dir in [&bare, &store] {
            let asked = under_explicit(dir, &["rev-parse", "--is-inside-work-tree"]);
            assert_eq!(asked.stdout, b"false\n", "{asked:?}");
        }

        let below = under_explicit(&bare.join("refs"), &["for-each-ref"]);
        assert!(!below.status.success(), "the setting stands: {below:?}");
    }

    #[test]
    fn a_checkout_with_files_named_as_a_repository_has_them_is_one_still() {
        let tmp = tempfile::tempdir().unwrap();
        let made = under_explicit(tmp.path(), &["init", "-q"]);
        assert!(made.status.success(), "{made:?}");
        std::fs::write(tmp.path().join("HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir(tmp.path().join("objects")).unwrap();

        let asked = under_explicit(tmp.path(), &["status", "--porcelain"]);

        assert_eq!(asked.stdout, b"?? HEAD\n", "{asked:?}");
    }

    #[test]
    fn git_speaks_untranslated_whatever_language_the_operator_asks_for() {
        let out = GitCommand::new(|_| {})
            .args(["rev-parse", "--verify", "no-such-revision-here"])
            .env("LANGUAGE", "de")
            .env("LC_MESSAGES", "en_US.UTF-8")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success());
        assert!(stderr.starts_with("fatal: "), "{stderr}");
    }

    #[cfg(unix)]
    mod go_between {
        use super::super::past_the_go_between;
        use std::cell::Cell;
        use std::ffi::{OsStr, OsString};
        use std::path::{Path, PathBuf};
        use std::process::Command;

        thread_local! {
            static SEEN: Cell<usize> = const { Cell::new(0) };
        }

        fn seen(_: &Command) {
            SEEN.with(|seen| seen.set(seen.get() + 1));
        }

        struct Host {
            _tmp: tempfile::TempDir,
            root: PathBuf,
        }

        impl Host {
            fn new() -> Host {
                let tmp = crate::tempdir().unwrap();
                let root = crate::path_spelling::resolve(tmp.path()).unwrap();
                Host { _tmp: tmp, root }
            }

            fn program(&self, dir: &str, body: &str) -> PathBuf {
                let dir = self.root.join(dir);
                std::fs::create_dir_all(&dir).unwrap();
                let git = dir.join("git");
                crate::write_executable(&git, format!("#!/bin/sh\n{body}\n"));
                git
            }

            fn go_between(&self, answer: &str) -> PathBuf {
                let ran = self.root.join("go-between-ran");
                self.program(
                    "usr-bin",
                    &format!("echo ran >> '{}'\n{answer}", ran.display()),
                )
            }

            fn runs_of_go_between(&self) -> usize {
                std::fs::read_to_string(self.root.join("go-between-ran"))
                    .map_or(0, |ran| ran.lines().count())
            }

            fn search(&self, dirs: &[&str]) -> OsString {
                std::env::join_paths(dirs.iter().map(|dir| self.root.join(dir))).unwrap()
            }
        }

        fn chosen(search: &OsStr, go_between: &Path) -> (OsString, usize) {
            SEEN.with(|seen| seen.set(0));
            let program = past_the_go_between(Some(search), go_between, seen);
            (program, SEEN.with(Cell::get))
        }

        #[test]
        fn the_go_between_first_on_path_gives_way_to_the_git_its_exec_path_holds() {
            let host = Host::new();
            let real = host.program("libexec/git-core", "exit 0");
            let exec_path = real.parent().unwrap().display().to_string();
            let go_between = host.go_between(&format!("echo '{exec_path}'"));
            assert_eq!(
                chosen(&host.search(&["empty", "usr-bin"]), &go_between),
                (real.into_os_string(), 1)
            );
            assert_eq!(host.runs_of_go_between(), 1);
        }

        #[test]
        fn another_git_first_on_path_is_kept_and_the_go_between_never_asked() {
            let host = Host::new();
            host.program("own", "exit 0");
            let go_between = host.go_between("echo /anywhere");
            assert_eq!(
                chosen(&host.search(&["own", "usr-bin"]), &go_between),
                (OsString::from("git"), 0)
            );
            assert_eq!(host.runs_of_go_between(), 0);
        }

        #[test]
        fn a_link_to_the_go_between_first_on_path_is_kept_as_it_stands() {
            let host = Host::new();
            host.program("libexec/git-core", "exit 0");
            let exec_path = host.root.join("libexec/git-core");
            let go_between = host.go_between(&format!("echo '{}'", exec_path.display()));
            let linked = host.root.join("linked");
            std::fs::create_dir_all(&linked).unwrap();
            std::os::unix::fs::symlink(&go_between, linked.join("git")).unwrap();
            assert_eq!(
                chosen(&host.search(&["linked", "usr-bin"]), &go_between),
                (OsString::from("git"), 0)
            );
            assert_eq!(host.runs_of_go_between(), 0);
        }

        #[test]
        fn an_answer_that_names_no_git_leaves_the_go_between_in_place() {
            let host = Host::new();
            let without_git = host.root.join("libexec/empty");
            std::fs::create_dir_all(&without_git).unwrap();
            let not_executable = host.root.join("libexec/plain");
            std::fs::create_dir_all(&not_executable).unwrap();
            std::fs::write(not_executable.join("git"), "").unwrap();
            for answer in [
                format!("echo '{}'", without_git.display()),
                format!("echo '{}'", not_executable.display()),
                "echo libexec/git-core".to_owned(),
                "exit 1".to_owned(),
            ] {
                host.program("libexec/git-core", "exit 0");
                let go_between = host.go_between(&answer);
                assert_eq!(
                    chosen(&host.search(&["usr-bin"]), &go_between),
                    (OsString::from("git"), 1),
                    "answered by `{answer}`"
                );
            }
        }

        #[test]
        fn no_git_on_path_leaves_the_name_for_the_start_to_refuse() {
            let host = Host::new();
            let go_between = host.go_between("echo /anywhere");
            assert_eq!(
                chosen(&host.search(&["empty"]), &go_between),
                (OsString::from("git"), 0)
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_utf8_is_refused_by_name() {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(std::ffi::OsStr::from_bytes(b"/weave/\xff"));
        let refused = GitArg::from_path(path, "worktree path").unwrap_err();
        assert_eq!(refused.subject(), "worktree path");
        assert_eq!(refused.path(), path);
    }
}
