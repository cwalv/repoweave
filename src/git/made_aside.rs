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
        let names = asked_about(commit).map(|name| format!("hooks/{name}"));
        let mut args = vec!["rev-parse", "--path-format=absolute"];
        args.extend(names.iter().flat_map(|name| ["--git-path", name]));
        let places = GitVcs::run_trimmed(args.as_slice(), dir)?;
        Ok(places.lines().any(|place| Path::new(place).exists()))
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
        let [first, prepares, last] = asked_about(&commit);
        let message = folder.join("COMMIT_EDITMSG");
        let io = |e| VcsError::io(format!("failed to pass on {}", message.display()), e);
        std::fs::write(&message, format!("{}\n", commit.message.trim_end())).map_err(io)?;
        let named = GitArg::from_path(&message, "message")?;
        let named = named.as_str();
        let source = match commit.parents.len() {
            0 | 1 => "message",
            _ => "merge",
        };
        let asks: [(&str, &[&str]); 3] = [
            (first, &[]),
            (prepares, &["--", named, source]),
            (last, &["--", named]),
        ];
        for (hook, about) in asks {
            let args = [&["hook", "run", "--ignore-missing", hook], about].concat();
            match laid.git(&args, &[]) {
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

/// The files and the index of a commit that isn't made yet, which git takes for
/// those of the checkout they lie in.
struct Laid {
    git_dir: PathBuf,
    files: PathBuf,
    index: PathBuf,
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
