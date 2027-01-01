//! Commits made beside a checkout, whose files and index stay as they are. A
//! hook that may refuse sees what will be committed, on disk and in the index.

mod below;

use super::argv::{GitArg, FETCHES_NOTHING};
use super::checkouts::{entries_in, git, is_sparse, mark_left_out, outside_the_rules};
use super::partial;
use super::{git_command, topology, Absent, GitVcs, Scratch};
use crate::plan::afterwards::{Hook, HookCall};
use crate::tree_path::TreePath;
use crate::vcs::{
    Authorship, CommitId, FileChange, MakesCommits, MessageFrom, NewCommit, ToMake, TreeFrom,
    TreeId, VcsError,
};
use crate::vcs::{Files, ReadsCheckouts};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::writer::effects::Numbered;
use below::{copy_if_any, Below};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;

impl MakesCommits for GitVcs {
    fn text_in(
        &self,
        store: &StoreAt,
        tree: &TreeId,
        path: &TreePath,
    ) -> Result<Vec<u8>, VcsError> {
        let of = Files::Planned(tree.clone());
        let mut has = GitVcs.has(store, &of, &BTreeSet::from([path]))?;
        let Some(text) = has.remove(path).flatten() else {
            let why = format!("{} has no {path}", tree.as_str());
            return Err(VcsError::unreadable(&store.0, why));
        };
        git(&["cat-file", "blob", &text.id], &store.0, &[])
    }

    fn tree_with(
        &self,
        _: &Numbered,
        store: &StoreAt,
        tree: &TreeId,
        changes: &[FileChange],
    ) -> Result<TreeId, VcsError> {
        let scratch = Scratch::take(&store.0)?;
        let index = scratch.path("tree-with");
        let made = super::records::tree_with(&store.0, &index, Some(tree.as_str()), changes)?;
        Ok(TreeId::from_object_name(&made))
    }

    fn has_hooks_for(&self, dir: &Path, commit: &ToMake) -> Result<bool, VcsError> {
        Ok(hooks_for(dir, commit)?.iter().any(Hooks::are_any))
    }

    fn lay_whole(
        &self,
        _: &Numbered,
        at: &CheckoutAt,
        commit: &ToMake,
        folder: &Path,
    ) -> Result<(), VcsError> {
        let laid = Laid::of(at, folder)?;
        let io = |e| VcsError::io(format!("failed to make {}", laid.files.display()), e);
        std::fs::create_dir(&laid.files).map_err(io)?;
        let tree = commit.tree.as_str();
        // Else git goes by the attributes of the files that are laid so far.
        let attributes = format!("--attr-source={tree}");
        laid.git(&["read-tree", tree], &[])?;
        if is_sparse(&at.0, &laid.git_dir)? {
            let entries = entries_in(&at.0, Some(&laid.index))?;
            let left_out = outside_the_rules(&at.0, &entries.into_keys().collect())?;
            mark_left_out(&at.0, left_out.iter(), &laid.index)?;
        }
        laid.git(&[&attributes, "checkout-index", "-a", "-u"], &[])?;
        Ok(())
    }

    fn ask_hooks(
        &self,
        _: &Numbered,
        at: &CheckoutAt,
        commit: ToMake,
        folder: &Path,
    ) -> Result<Result<ToMake, String>, VcsError> {
        let laid = Laid::of(at, folder)?;
        let below = Below::of(at, &laid, commit.parents.first())?;
        let answered = laid.answered(at, commit, folder, below.as_ref());
        // It would have stayed though a hook refuses, had git run them.
        let left = below.map_or(Ok(Vec::new()), |below| below.bring_back(at))?;
        let answered = answered?;
        if left.is_empty() {
            return Ok(answered);
        }
        let why = answered.err().into_iter().chain(left);
        Ok(Err(why.collect::<Vec<_>>().join("; ")))
    }

    fn folder_of(&self, at: &CheckoutAt) -> Result<PathBuf, VcsError> {
        Ok(topology::of(&at.0)?.git_dir.clone())
    }

    fn has_hook(&self, hook: &Hook) -> Result<bool, VcsError> {
        let (dir, name) = (&hook.at.0, hook.call.name());
        if super::lists_hooks() == Some(true) {
            return Ok(listed_for(dir, name)?.iter().any(|one| one.is_on()));
        }
        let [hooks] = hooks_named(dir, [name])?;
        Ok(hooks.are_any())
    }

    fn run_hook(&self, _: &Numbered, hook: &Hook) -> Result<(), String> {
        let name = hook.call.name();
        let args = hook.call.args();
        let mut git = git_command();
        git.args(["hook", "run", "--ignore-missing"]);
        if let HookCall::PostRewrite { lie_in, .. } = &hook.call {
            let file = lie_in.as_ref().filter(|file| file.exists());
            let Some(file) = file.and_then(|file| file.to_str()) else {
                let what = "the commits that were rewritten, which it reads";
                return Err(format!("{what}, lie in no file that git can be given"));
            };
            git.args([format!("--to-stdin={file}")]);
        }
        git.args([name, "--"])
            .args(args)
            .current_dir(&hook.at.0)
            .stdin(Stdio::null())
            .stdout(crate::stdout::with_the_messages())
            .env_remove("RWV_WRITING");
        if hook.call == HookCall::PostCommit {
            git.env("GIT_EDITOR", ":");
        }
        let ended = git.status();
        let ended = ended.map_err(|e| format!("git can't be run: {e:#}"))?;
        match ended.success() {
            true => Ok(()),
            false => Err(format!("its {name} hook ended with {ended}")),
        }
    }

    fn make(&self, _: &Numbered, dir: &Path, commit: &ToMake) -> Result<CommitId, VcsError> {
        let commit = commit.clone();
        let new = NewCommit {
            tree: TreeFrom::Tree(commit.tree),
            parents: commit.parents,
            message: MessageFrom::New(commit.message),
            authorship: Authorship::Now,
        };
        super::integrate::write_commit(dir, new, !commit.unsigned)
    }
}

/// The hooks that git asks as it makes `commit` itself, in that order.
fn asked_about(commit: &ToMake) -> [&'static str; 3] {
    let first = match commit.parents.len() {
        0 | 1 => "pre-commit",
        _ => "pre-merge-commit",
    };
    [first, "prepare-commit-msg", "commit-msg"]
}

/// What git runs for one hook, in this order.
#[derive(Default)]
struct Hooks {
    /// The names of those that git's configuration defines.
    set: Vec<String>,
    file: Option<String>,
}

/// What git would run for each of [`asked_about`] in the checkout at `dir`.
fn hooks_for(dir: &Path, commit: &ToMake) -> Result<[Hooks; 3], VcsError> {
    hooks_named(dir, asked_about(commit))
}

fn hooks_named<const N: usize>(dir: &Path, asked: [&str; N]) -> Result<[Hooks; N], VcsError> {
    let names = asked.map(|name| format!("hooks/{name}"));
    let mut args = vec!["rev-parse", "--path-format=absolute"];
    args.extend(names.iter().flat_map(|name| ["--git-path", name]));
    let places = GitVcs::run_trimmed(args.as_slice(), dir)?;
    let mut places = places.lines();
    let mut hooks = asked.map(|_| Hooks::default());
    for (hooks, hook) in hooks.iter_mut().zip(asked) {
        hooks.file = places.next().filter(|at| runs(at)).map(str::to_owned);
        hooks.set = set_for(dir, hook)?;
    }
    Ok(hooks)
}

/// One that git lists for a hook.
enum Listed {
    File,
    /// By the name that git's configuration has for it.
    Set(String),
}

impl Listed {
    fn is_on(&self) -> bool {
        let is_off =
            |name: &str| name.starts_with("disabled\t") || name.starts_with("event-disabled\t");
        !matches!(self, Self::Set(name) if is_off(name))
    }
}

fn listed_for(dir: &Path, hook: &str) -> Result<Vec<Listed>, VcsError> {
    let args = ["hook", "list", "-z", "--show-scope", hook];
    let listed = GitVcs::run_or_absent(args, dir, Absent::Hook)?.unwrap_or_default();
    let listed = listed.split_terminator('\0').map(|of| {
        // Only what is set has a scope.
        of.split_once('\t')
            .map_or(Listed::File, |(_, name)| Listed::Set(name.to_owned()))
    });
    Ok(listed.collect())
}

fn set_for(dir: &Path, hook: &str) -> Result<Vec<String>, VcsError> {
    if super::lists_hooks() == Some(false) {
        return Ok(Vec::new());
    }
    let on = listed_for(dir, hook)?.into_iter().filter(Listed::is_on);
    let set = on.filter_map(|one| match one {
        Listed::Set(name) => Some(name),
        Listed::File => None,
    });
    Ok(set.collect())
}

impl Hooks {
    fn are_any(&self) -> bool {
        self.file.is_some() || !self.set.is_empty()
    }

    /// The settings by which git runs them where the commit lies: from there a
    /// relative path wouldn't lead to the file, and an `includeIf` may not hold.
    /// Any git that a hook starts would take them for its own if they weren't
    /// unset.
    fn passed_on(&self, dir: &Path, folder: &Path, hook: &str) -> Result<Vec<String>, VcsError> {
        let files = folder.join("hooks");
        if let Some(place) = &self.file {
            passes_on(&files, hook, place)?;
        }
        let files = GitArg::from_path(&files, "folder")?;
        let mut set = vec![
            format!("core.hooksPath={}", files.as_str()),
            format!("hook.{hook}.jobs=1"),
        ];
        // Git takes what follows the first `=` for the value.
        let named = self.set.iter().filter(|name| !name.contains('='));
        // One that is named again stands elsewhere in git's order, unless all
        // are taken from it first.
        set.extend(named.clone().map(|name| format!("hook.{name}.event=")));
        for name in named {
            let command = format!("hook.{name}.command");
            let runs = GitVcs::run(["config", "-z", "--get", &command], dir)?;
            let runs = runs.trim_end_matches('\0');
            set.extend([
                format!("hook.{name}.event={hook}"),
                format!("hook.{name}.enabled=true"),
                format!("{command}=unset GIT_CONFIG_PARAMETERS; {runs}"),
            ]);
        }
        Ok(set)
    }
}

#[cfg(unix)]
fn runs(hook: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(hook)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runs(hook: &str) -> bool {
    [hook.to_owned(), format!("{hook}.exe")]
        .iter()
        .any(|at| Path::new(at).is_file())
}

/// Make a `hook` in the folder `hooks` that runs the one at `place`.
fn passes_on(hooks: &Path, hook: &str, place: &str) -> Result<(), VcsError> {
    let at = hooks.join(hook);
    let place = place.replace('\'', r"'\''");
    let text = format!("#!/bin/sh\nunset GIT_CONFIG_PARAMETERS\nexec '{place}' \"$@\"\n");
    let made = std::fs::create_dir_all(hooks).and_then(|()| std::fs::write(&at, text));
    #[cfg(unix)]
    let made = made.and_then(|()| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755))
    });
    made.map_err(|e| VcsError::io(format!("failed to make {}", at.display()), e))
}

/// The files and the index of a commit that isn't made yet, which git takes for
/// those of the checkout they lie in.
struct Laid {
    git_dir: PathBuf,
    files: PathBuf,
    index: PathBuf,
}

/// What git shows the hooks it asks about the message of a merge: the checkout
/// with that merge under way. Only here is it so, in a git directory beside the
/// checkout's own.
struct Merging {
    laid: Laid,
    _held: Scratch,
}

impl Merging {
    fn of(
        at: &CheckoutAt,
        shown: &Laid,
        store: &Path,
        theirs: &[CommitId],
    ) -> Result<Self, VcsError> {
        let held = Scratch::take(&at.0)?;
        let laid = shown.shown_by(Path::new(&held.path("merging")));
        laid.be_a_checkout_of(store, &Head::by(shown)?)?;
        let io = |e| VcsError::io(format!("failed to make {}", laid.git_dir.display()), e);
        let theirs: Vec<_> = theirs.iter().map(|id| format!("{id}\n")).collect();
        for (name, text) in [
            ("MERGE_HEAD", theirs.concat()),
            ("MERGE_MODE", String::new()),
        ] {
            std::fs::write(laid.git_dir.join(name), text).map_err(io)?;
        }
        let [own, shown] = [&shown.git_dir, &laid.git_dir].map(|dir| dir.join("config.worktree"));
        copy_if_any(&own, &shown).map_err(io)?;
        Ok(Self { laid, _held: held })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Head {
    /// A branch by its full name.
    On(String),
    /// A commit, and no branch.
    At(String),
}

impl std::fmt::Display for Head {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::On(at) | Self::At(at)) = self;
        f.write_str(at)
    }
}

impl Head {
    fn by(laid: &Laid) -> Result<Self, VcsError> {
        let says = |args: &[&str]| -> Result<String, VcsError> {
            let said = laid.git(args, &[])?;
            Ok(String::from_utf8_lossy(&said).trim_end().to_owned())
        };
        match says(&["symbolic-ref", "-q", "HEAD"]) {
            Err(VcsError::Failed { ran: true, .. }) => says(&["rev-parse", "HEAD"]).map(Self::At),
            branch => branch.map(Self::On),
        }
    }
}

impl Laid {
    fn of(at: &CheckoutAt, folder: &Path) -> Result<Self, VcsError> {
        Ok(Self {
            git_dir: topology::of(&at.0)?.git_dir.clone(),
            files: folder.join("files"),
            index: folder.join("index"),
        })
    }

    fn git(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>, VcsError> {
        self.run(args, input, &FETCHES_NOTHING)
    }

    fn run(&self, args: &[&str], input: &[u8], more: &[(&str, &str)]) -> Result<Vec<u8>, VcsError> {
        let git_dir = GitArg::from_path(&self.git_dir, "git directory")?;
        let files = GitArg::from_path(&self.files, "folder")?;
        let index = GitArg::from_path(&self.index, "index")?;
        let env = [
            ("GIT_DIR", git_dir.as_str()),
            ("GIT_WORK_TREE", files.as_str()),
            ("GIT_INDEX_FILE", index.as_str()),
            ("GIT_EDITOR", ":"),
        ];
        GitVcs::run_bytes_in(args, &self.files, input, &[&env, more].concat())
    }

    /// What the hooks answer about `commit`, asked where it goes on the commit
    /// that its branch stands at, or by what shows them `below`.
    fn answered(
        &self,
        at: &CheckoutAt,
        commit: ToMake,
        folder: &Path,
        below: Option<&Below>,
    ) -> Result<Result<ToMake, String>, VcsError> {
        let hooks = hooks_for(&at.0, &commit)?;
        let shown = below.map_or(self, |below| &below.laid);
        let store = match below {
            Some(below) => below.store.clone(),
            None => topology::of(&at.0)?.common_dir.clone(),
        };
        let (source, merging) = match commit.parents.get(1..) {
            None | Some([]) => ("message", None),
            Some(theirs) => ("merge", Some(Merging::of(at, shown, &store, theirs)?)),
        };
        let message = match &merging {
            Some(merging) => merging.laid.git_dir.join("MERGE_MSG"),
            None => folder.join("COMMIT_EDITMSG"),
        };
        let io = |e| VcsError::io(format!("failed to pass on {}", message.display()), e);
        std::fs::write(&message, format!("{}\n", commit.message.trim_end())).map_err(io)?;
        let named = GitArg::from_path(&message, "message")?;
        let named = named.as_str();
        let about: [&[&str]; 3] = [&[], &["--", named, source], &["--", named]];
        for ((hook, hooks), about) in asked_about(&commit).into_iter().zip(hooks).zip(about) {
            if !hooks.are_any() {
                continue;
            }
            let set = hooks.passed_on(&at.0, folder, hook)?;
            let set = set.iter().flat_map(|set| ["-c", set]);
            let args: Vec<_> = set.chain(["hook", "run", hook]).collect();
            let args = [&args, about].concat();
            let by = match &merging {
                Some(merging) if hook != "pre-merge-commit" => &merging.laid,
                _ => shown,
            };
            // What a person's hook reads may be fetched for it, as git has it.
            match by.run(&args, &[], &[]) {
                Err(VcsError::Failed { detail, .. }) => {
                    return Ok(Err(format!("its {hook} hook refused: {}", detail.trim())));
                }
                asked => drop(asked?),
            }
        }
        let left = std::fs::read(&message).map_err(io)?;
        let left = GitVcs::run_bytes_in(&["stripspace"], &at.0, &left, &[])?;
        if left.is_empty() {
            return Ok(Err("its hooks left no message".to_owned()));
        }
        let common = topology::of(&at.0)?.common_dir.clone();
        let tree = self.git(partial::write_tree(&common)?, &[])?;
        Ok(Ok(ToMake {
            tree: TreeId::from_object_name(&String::from_utf8_lossy(&tree)),
            message: String::from_utf8_lossy(&left).into_owned(),
            ..commit
        }))
    }

    /// The same as another git directory shows it.
    fn shown_by(&self, git_dir: &Path) -> Self {
        Self {
            git_dir: git_dir.to_owned(),
            files: self.files.clone(),
            index: self.index.clone(),
        }
    }

    /// Have git take its git directory for that of a checkout of `store` that
    /// stands at `head`.
    fn be_a_checkout_of(&self, store: &Path, head: &Head) -> Result<(), VcsError> {
        let io = |e| VcsError::io(format!("failed to make {}", self.git_dir.display()), e);
        let store = GitArg::from_path(store, "store")?;
        // Where git keeps a checkout's own refs, in a store that has them in tables.
        std::fs::create_dir_all(self.git_dir.join("reftable")).map_err(io)?;
        for (name, text) in [
            ("commondir", store.as_str()),
            ("HEAD", "ref: refs/heads/.invalid"),
        ] {
            std::fs::write(self.git_dir.join(name), text).map_err(io)?;
        }
        self.stand_at(head)
    }

    fn stand_at(&self, head: &Head) -> Result<(), VcsError> {
        let stands = match head {
            Head::On(branch) => ["symbolic-ref", "HEAD", branch].to_vec(),
            Head::At(commit) => ["update-ref", "--no-deref", "HEAD", commit].to_vec(),
        };
        self.git_unasked(&stands, &[]).map(drop)
    }

    /// The setting by which git finds no hook in a file.
    fn no_hooks(&self) -> String {
        format!("core.hooksPath={}", self.git_dir.display())
    }

    fn git_unasked(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>, VcsError> {
        self.git(&[&["-c", &self.no_hooks()], args].concat(), input)
    }
}
