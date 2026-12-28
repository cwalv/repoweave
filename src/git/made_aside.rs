//! Commits made beside a checkout, whose files and index stay as they are. A
//! hook that may refuse sees what will be committed, on disk and in the index.

use super::argv::GitArg;
use super::{topology, GitVcs, Scratch};
use crate::vcs::{
    Authorship, CommitId, FileChange, MakesCommits, MessageFrom, NewCommit, ToMake, TreeFrom,
    TreeId, VcsError,
};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::writer::effects::Numbered;
use std::path::{Path, PathBuf};

impl MakesCommits for GitVcs {
    fn text_in(&self, store: &StoreAt, tree: &TreeId, path: &str) -> Result<Vec<u8>, VcsError> {
        let of = format!("{}:{path}", tree.as_str());
        GitVcs::run_bytes_in(&["cat-file", "blob", &of], &store.0, &[], &[])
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
        Ok(hooks_for(dir, commit)?.iter().any(Option::is_some))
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
        let hooks = hooks_for(&at.0, &commit)?;
        let (source, merging) = match commit.parents.get(1..) {
            None | Some([]) => ("message", None),
            Some(theirs) => ("merge", Some(Merging::of(at, &laid, theirs)?)),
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
        for ((hook, place), about) in asked_about(&commit).into_iter().zip(hooks).zip(about) {
            let Some(place) = place else {
                continue;
            };
            let passes_on = passes_on(folder, hook, &place)?;
            let passes_on = GitArg::from_path(&passes_on, "folder")?;
            let by = format!("core.hooksPath={}", passes_on.as_str());
            let args = [&["-c", &by, "hook", "run", hook], about].concat();
            let shown = match &merging {
                Some(merging) if hook != "pre-merge-commit" => &merging.laid,
                _ => &laid,
            };
            match shown.git(&args, &[]) {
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
        let tree = laid.git(&["write-tree"], &[])?;
        Ok(Ok(ToMake {
            tree: TreeId::from_object_name(&String::from_utf8_lossy(&tree)),
            message: String::from_utf8_lossy(&left).into_owned(),
            ..commit
        }))
    }

    fn make(&self, _: &Numbered, dir: &Path, commit: &ToMake) -> Result<CommitId, VcsError> {
        let commit = commit.clone();
        let new = NewCommit {
            tree: TreeFrom::Tree(commit.tree),
            parents: commit.parents,
            message: MessageFrom::New(commit.message),
            authorship: Authorship::Now,
        };
        super::integrate::write_commit(dir, new)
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

/// Where each of [`asked_about`] stands for the checkout at `dir`, `None` where
/// git would find none to run.
fn hooks_for(dir: &Path, commit: &ToMake) -> Result<[Option<String>; 3], VcsError> {
    let names = asked_about(commit).map(|name| format!("hooks/{name}"));
    let mut args = vec!["rev-parse", "--path-format=absolute"];
    args.extend(names.iter().flat_map(|name| ["--git-path", name]));
    let places = GitVcs::run_trimmed(args.as_slice(), dir)?;
    let mut places = places.lines();
    Ok(names.map(|_| places.next().filter(|at| runs(at)).map(str::to_owned)))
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

/// Make a folder of hooks with one that runs the `hook` at `place`, which a
/// relative path wouldn't lead to from where the commit lies. Any git that the
/// hook starts would take this folder for its own setting if it weren't unset.
fn passes_on(folder: &Path, hook: &str, place: &str) -> Result<PathBuf, VcsError> {
    let hooks = folder.join("hooks");
    let at = hooks.join(hook);
    let place = place.replace('\'', r"'\''");
    let text = format!("#!/bin/sh\nunset GIT_CONFIG_PARAMETERS\nexec '{place}' \"$@\"\n");
    let made = std::fs::create_dir_all(&hooks).and_then(|()| std::fs::write(&at, text));
    #[cfg(unix)]
    let made = made.and_then(|()| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755))
    });
    made.map_err(|e| VcsError::io(format!("failed to make {}", at.display()), e))?;
    Ok(hooks)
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
    fn of(at: &CheckoutAt, laid: &Laid, theirs: &[CommitId]) -> Result<Self, VcsError> {
        let held = Scratch::take(&at.0)?;
        let git_dir = PathBuf::from(held.path("merging"));
        let store = topology::of(&at.0)?.common_dir.clone();
        let store = GitArg::from_path(&store, "store")?;
        let theirs: Vec<_> = theirs.iter().map(|id| format!("{id}\n")).collect();
        let texts = [
            ("commondir", store.as_str()),
            ("HEAD", "ref: refs/heads/.invalid"),
            ("MERGE_HEAD", &theirs.concat()),
            ("MERGE_MODE", ""),
        ];
        let io = |e| VcsError::io(format!("failed to make {}", git_dir.display()), e);
        // Where git keeps a checkout's own refs, in a store that has them in tables.
        std::fs::create_dir_all(git_dir.join("reftable")).map_err(io)?;
        for (name, text) in texts {
            std::fs::write(git_dir.join(name), text).map_err(io)?;
        }
        let [own, shown] = [&laid.git_dir, &git_dir].map(|dir| dir.join("config.worktree"));
        match std::fs::copy(own, shown) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
            _ => {}
        }
        let head = GitVcs::run_trimmed(["symbolic-ref", "HEAD"], &at.0)?;
        let merging = Laid {
            git_dir,
            files: laid.files.clone(),
            index: laid.index.clone(),
        };
        let no_hooks = format!("core.hooksPath={}", merging.git_dir.display());
        merging.git(&["-c", &no_hooks, "symbolic-ref", "HEAD", &head], &[])?;
        Ok(Self {
            laid: merging,
            _held: held,
        })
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
        let git_dir = GitArg::from_path(&self.git_dir, "git directory")?;
        let files = GitArg::from_path(&self.files, "folder")?;
        let index = GitArg::from_path(&self.index, "index")?;
        let env = [
            ("GIT_DIR", git_dir.as_str()),
            ("GIT_WORK_TREE", files.as_str()),
            ("GIT_INDEX_FILE", index.as_str()),
            ("GIT_EDITOR", ":"),
        ];
        GitVcs::run_bytes_in(args, &self.files, input, &env)
    }
}
