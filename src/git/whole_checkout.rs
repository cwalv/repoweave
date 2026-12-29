//! A linked checkout made whole in a folder of its own, where it holds no branch
//! and stays locked until it's led to its place.

use super::argv::{Argv, GitArg};
use super::{git_command, ref_writes, FileMode, GitVcs, UNWRITTEN_REGISTRATION_WAIT};
use crate::share::{self, FilePlacement, Filesystem};
use crate::vcs::{
    CommitId, OnCommit, Placed, Placer, Placing, ReadsCheckouts, ResolvedRevisionId, StoreSeen,
    VcsError, Which, WholeCheckouts, WriteBit, WritesWholeCheckouts,
};
use crate::views::Views;
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::writer::effects::Numbered;
use crate::writer::set_write_bit;
use std::collections::BTreeSet;
use std::path::Path;

fn role_of(bit: WriteBit) -> crate::manifest::Role {
    match bit {
        WriteBit::ReadOnly => crate::manifest::Role::Reference,
        WriteBit::Writable => crate::manifest::Role::Owned,
    }
}

/// Have all files of its HEAD in `lies`, those that `placer` can place by it.
fn write_files(lies: &Path, placer: &mut dyn Placer) -> Result<Option<Placed>, VcsError> {
    GitVcs::run(["read-tree", "HEAD"], lies)?;
    // Where a name isn't text git writes all of them.
    let entries = GitVcs::index_entries(lies).ok();
    let files = entries.iter().flatten();
    let files: Vec<_> = files.filter(|it| it.mode != FileMode::Gitlink).collect();
    let wanted = GitVcs::shareable(lies, &files)?;
    let wanted: Vec<_> = wanted.iter().collect();
    placer.plan(lies, &wanted, Placing::IntoEmpty, &|at, wanted| {
        GitVcs::holding_wanted(at, wanted)
    });
    let mut kept: Vec<String> = wanted.iter().map(|file| file.path.clone()).collect();
    kept.retain(|path| placer.place(lies, path, Placing::IntoEmpty));
    GitVcs::run(["update-index", "-q", "--refresh"], lies)?;
    // None is where a name isn't text, which `run` doesn't read.
    if !kept.is_empty() {
        let missing = GitVcs::run(["diff-files", "--name-only", "-z"], lies)?;
        let missing: BTreeSet<&str> = missing.split_terminator('\0').collect();
        kept.retain(|path| !missing.contains(path.as_str()));
    }
    GitVcs::run(["checkout-index", "-a", "-f", "-u", "-q"], lies)?;
    let written = files.len() - kept.len();
    Ok(entries.is_some().then_some(Placed {
        kept,
        written,
        backup: None,
    }))
}

impl WritesWholeCheckouts for GitVcs {
    fn add_checkout(
        &self,
        _: &Numbered,
        store: &StoreAt,
        lies: &Path,
        commit: &CommitId,
        why: &str,
    ) -> Result<Which, VcsError> {
        let run_in = Self::work_dir_for_store(&store.0);
        let folder = GitArg::from_path(lies, "worktree path")?;
        let add = [
            "worktree",
            "add",
            "--quiet",
            "--detach",
            "--no-checkout",
            "--lock",
            "--reason",
            why,
        ];
        Self::awaiting_peer_registration(&run_in, Some(lies), UNWRITTEN_REGISTRATION_WAIT, || {
            let args = Argv::from(&add[..]).path(&folder).text(commit.as_str());
            Self::run(args, &run_in)
        })?;
        let record = self.record_of(lies)?;
        let id = record.as_deref().and_then(Path::file_name);
        let id = id.and_then(|id| id.to_str());
        let id = id.ok_or_else(|| VcsError::unreadable(lies, "git kept no record of it"))?;
        let seen = StoreSeen::at(lies).map_err(|e| VcsError::unreadable(lies, format!("{e:#}")))?;
        Ok(Which {
            id: id.to_owned(),
            folder: seen,
        })
    }

    fn fill_checkout(
        &self,
        by: &Numbered,
        store: &StoreAt,
        lies: &Path,
        commit: &CommitId,
        bit: WriteBit,
    ) -> Result<Option<FilePlacement>, VcsError> {
        let (views, at) = (Views::new(), ResolvedRevisionId::from(commit.clone()));
        let mut placer =
            share::placer(self, &views, &store.0, lies, &at, role_of(bit), &Filesystem);
        let placed = write_files(lies, &mut placer)?;
        for (path, _) in self.bits(&CheckoutAt(lies.to_path_buf()))?.to_bring(bit) {
            let Ok(name) = path.on_disk() else { continue };
            set_write_bit(by, &lies.join(name), bit)
                .map_err(|e| VcsError::unreadable(lies, format!("{path}: {e:#}")))?;
        }
        Self::run(["update-index", "-q", "--refresh"], lies)?;
        Ok(placed.map(|placed| placer.placement(&placed)))
    }

    fn put_on(
        &self,
        _: &Numbered,
        folder: &Path,
        on: &OnCommit,
        why: &str,
    ) -> Result<(), VcsError> {
        let branch = on.branch.as_ref();
        let branch = branch.map(|branch| format!("{}{branch}", super::LOCAL_BRANCH_NAMESPACE));
        let args = match &branch {
            Some(branch) => ["symbolic-ref", "-m", why, "HEAD", branch].to_vec(),
            None => {
                let commit = on.commit.as_str();
                ["update-ref", "--no-deref", "-m", why, "HEAD", commit].to_vec()
            }
        };
        let mut git = git_command();
        let git = git.args(&args).current_dir(folder);
        let git = ref_writes::by_a_writer(git);
        let out = git
            .output()
            .map_err(|e| VcsError::io(format!("failed to run git {args:?}"), e))?;
        match out.status.success() {
            true => Ok(()),
            false => Err(VcsError::command_failed(
                args.iter().map(ToString::to_string).collect(),
                folder,
                String::from_utf8_lossy(&out.stderr),
            )),
        }
    }

    fn keep_of_gone(&self, _: &Numbered, store: &StoreAt, at: &CheckoutAt) -> Result<(), VcsError> {
        super::linked::keep_of_gone(&store.0, &at.0).map(drop)
    }

    fn fill_submodules(
        &self,
        _: &Numbered,
        at: &CheckoutAt,
        bit: WriteBit,
    ) -> Vec<(String, String)> {
        let views = Views::new();
        let done = share::populate_submodules(self, &views, &at.0, role_of(bit), &Filesystem);
        let left = done.left.into_iter();
        let left = left.map(|(path, why)| (path, format!("the submodule isn't filled: {why}")));
        let noes = done.hooks_noes.into_iter();
        let noes = noes.map(|(path, no)| (path, format!("the submodule is filled, and {no}")));
        left.chain(noes).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vcs::{Holding, ShareableFile};
    use crate::writer::on_disk::sample::{git, made};

    /// Finds each file in the clone, which one of them goes from meanwhile.
    struct FromOneThatIsEdited;

    impl Placer for FromOneThatIsEdited {
        fn plan(&mut self, _: &Path, wanted: &[&ShareableFile], _: Placing, _: &Holding<'_>) {
            assert_eq!(wanted.len(), 2);
        }

        fn place(&mut self, dest: &Path, path: &str, _: Placing) -> bool {
            let text = match path {
                "edited" => "not as recorded",
                _ => "as recorded",
            };
            std::fs::write(dest.join(path), text).is_ok()
        }
    }

    #[test]
    fn a_placed_file_that_is_not_as_recorded_is_written_and_counted_so() {
        let (_dir, weave) = made();
        let clone = weave.dir.join("b");
        for name in ["edited", "same"] {
            std::fs::write(clone.join(name), "as recorded").unwrap();
        }
        git(&clone, &["rm", "-q", "--cached", "f"]);
        git(&clone, &["add", "edited", "same"]);
        git(&clone, &["commit", "-q", "-m", "two"]);
        let lies = weave.dir.join("lies");
        let folder = lies.to_str().unwrap();
        let add = ["worktree", "add", "-q", "--detach", "--no-checkout", folder];
        git(&clone, &add);
        let placed = write_files(&lies, &mut FromOneThatIsEdited).unwrap();
        let (kept, written) = placed.map(|placed| (placed.kept, placed.written)).unwrap();
        assert_eq!((kept, written), (vec!["same".to_owned()], 1));
        let text = std::fs::read_to_string(lies.join("edited")).unwrap();
        assert_eq!(text, "as recorded");
    }
}
