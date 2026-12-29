//! A linked checkout made whole in a folder of its own, where it holds no branch
//! and stays locked until it's led to its place.

use super::argv::{Argv, GitArg};
use super::{git_command, ref_writes, GitVcs, UNWRITTEN_REGISTRATION_WAIT};
use crate::share::{self, Filesystem};
use crate::vcs::{
    CommitId, OnCommit, Placer, Placing, ReadsCheckouts, ResolvedRevisionId, StoreSeen, VcsError,
    Which, WholeCheckouts, WriteBit, WritesWholeCheckouts,
};
use crate::views::Views;
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::writer::effects::Numbered;
use crate::writer::set_write_bit;
use std::path::Path;

fn role_of(bit: WriteBit) -> crate::manifest::Role {
    match bit {
        WriteBit::ReadOnly => crate::manifest::Role::Reference,
        WriteBit::Writable => crate::manifest::Role::Owned,
    }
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
    ) -> Result<(), VcsError> {
        Self::run(["read-tree", "HEAD"], lies)?;
        // Where a name isn't text git writes all of them.
        let entries = Self::index_entries(lies).unwrap_or_default();
        let wanted = Self::shareable(lies, &entries.iter().collect::<Vec<_>>())?;
        let wanted: Vec<_> = wanted.iter().collect();
        let (views, at) = (Views::new(), ResolvedRevisionId::from(commit.clone()));
        let mut placer =
            share::placer(self, &views, &store.0, lies, &at, role_of(bit), &Filesystem);
        placer.plan(lies, &wanted, Placing::IntoEmpty, &|at, wanted| {
            Self::holding_wanted(at, wanted)
        });
        for file in &wanted {
            placer.place(lies, &file.path, Placing::IntoEmpty);
        }
        // It ends with 1 where a placed file isn't as recorded, and that one is
        // written like those that are missing.
        let _ = Self::run(["update-index", "-q", "--refresh"], lies);
        Self::run(["checkout-index", "-a", "-f", "-u", "-q"], lies)?;
        for (path, _) in self.bits(&CheckoutAt(lies.to_path_buf()))?.to_bring(bit) {
            let Ok(name) = path.on_disk() else { continue };
            set_write_bit(by, &lies.join(name), bit)
                .map_err(|e| VcsError::unreadable(lies, format!("{path}: {e:#}")))?;
        }
        Self::run(["update-index", "-q", "--refresh"], lies)?;
        Ok(())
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
