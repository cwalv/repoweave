//! A linked checkout made whole in a folder of its own, where it holds no branch
//! and stays locked until it's led to its place.

use super::argv::{Argv, GitArg};
use super::checkouts::{entries_in, is_sparse, mark_left_out, outside_the_rules, Noted};
use super::{git_command, ref_writes, FileMode, GitVcs, IndexEntry, UNWRITTEN_REGISTRATION_WAIT};
use crate::share::{self, FilePlacement, Filesystem, Other};
use crate::tree_path::TreePath;
use crate::vcs::{
    Bit, CommitId, OnCommit, Placed, Placer, Placing, StoreSeen, ToKeep, VcsError, Which,
    WholeCheckouts, WriteBit, WritesWholeCheckouts,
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

/// Every other checkout of `store`, the one it lives in first.
fn others_of(store: &Path) -> Vec<Other> {
    let all = GitVcs::worktree_records(&GitVcs::work_dir_for_store(store)).unwrap_or_default();
    let all = all.into_iter().enumerate();
    all.map(|(n, one)| Other {
        dir: one.path,
        at: one.head,
        is_home: n == 0,
    })
    .collect()
}

type GivesBit<'a> = dyn Fn(&Path) -> std::io::Result<()> + 'a;

/// Whether the file at `path` lacked `bit`, which it has then.
fn lacked_bit(
    lies: &Path,
    path: &TreePath,
    bit: WriteBit,
    gives: &GivesBit<'_>,
) -> Result<bool, VcsError> {
    let Ok(name) = path.on_disk() else {
        return Ok(false);
    };
    let file = lies.join(name);
    let given = Bit::of(&file).and_then(|has| match has.is_some_and(|has| !has.holds(bit)) {
        true => gives(&file).map(|()| true),
        false => Ok(false),
    });
    given.map_err(|e| VcsError::unreadable(&file, format!("{e:#}")))
}

/// Have all files of its HEAD in `lies` with that `bit`, those that `placer` can place
/// by it, but for what the rules that git gave its `record` leave out. None is where a
/// name isn't text: git writes all of them then.
fn write_files(
    lies: &Path,
    record: &Path,
    placer: &mut dyn Placer,
    bit: WriteBit,
    gives: &GivesBit<'_>,
) -> Result<Option<Placed>, VcsError> {
    GitVcs::run(["read-tree", "HEAD"], lies)?;
    let mut entries = entries_in(lies, None)?;
    if is_sparse(lies, record)? {
        let left_out = outside_the_rules(lies, &entries.keys().cloned().collect())?;
        mark_left_out(lies, left_out.iter(), &record.join("index"))?;
        entries.retain(|path, _| !left_out.contains(path));
    }
    let as_text = |(path, noted): (&TreePath, &Noted)| {
        let entry = noted.entry.as_ref()?;
        Some(IndexEntry {
            mode: FileMode::parse(&entry.mode)?,
            blob: entry.id.clone(),
            path: path.as_text()?.to_owned(),
        })
    };
    let text: Option<Vec<IndexEntry>> = entries.iter().map(as_text).collect();
    let files = text.iter().flatten();
    let files: Vec<_> = files.filter(|it| it.mode != FileMode::Gitlink).collect();
    let wanted = GitVcs::shareable(lies, &files)?;
    let wanted: Vec<_> = wanted.iter().collect();
    placer.plan(lies, &wanted, Placing::IntoEmpty, &|at, wanted| {
        GitVcs::holding_wanted(at, wanted)
    });
    let mut kept: Vec<String> = wanted.iter().map(|file| file.path.clone()).collect();
    kept.retain(|path| placer.place(lies, path, Placing::IntoEmpty));
    for path in &kept {
        lacked_bit(lies, &TreePath::of_text(path), bit, gives)?;
    }
    // Without -q it fails where anything is missing or isn't as recorded.
    let is_whole = !kept.is_empty() && GitVcs::run(["update-index", "--refresh"], lies).is_ok();
    if !is_whole {
        if !kept.is_empty() {
            let missing = GitVcs::run(["diff-files", "--name-only", "-z"], lies)?;
            let missing: BTreeSet<&str> = missing.split_terminator('\0').collect();
            kept.retain(|path| !missing.contains(path.as_str()));
        }
        GitVcs::run(["checkout-index", "-a", "-f", "-u", "-q"], lies)?;
        let mut changed = false;
        for path in entries.keys() {
            changed |= lacked_bit(lies, path, bit, gives)?;
        }
        if changed {
            GitVcs::run(["update-index", "-q", "--refresh"], lies)?;
        }
    }
    let written = files.len() - kept.len();
    Ok(text.is_some().then_some(Placed {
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
        let others = others_of(&store.0);
        let mut placer = share::placer(self, others, lies, commit, role_of(bit), &Filesystem);
        let gives = |file: &Path| set_write_bit(by, file, bit);
        let record = self.record_of(lies)?;
        let record = record.ok_or_else(|| VcsError::unreadable(lies, "it has no record"))?;
        let placed = write_files(lies, &record, &mut placer, bit, &gives)?;
        // No sooner on the disk than the rest that is laid.
        let (note, text) = crate::settle::as_settled(&record, commit, role_of(bit));
        note.lay(&text)
            .map_err(|e| VcsError::unreadable(&record, format!("{e:#}")))?;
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

    fn commit_of_gone(
        &self,
        _: &Numbered,
        store: &StoreAt,
        at: &CheckoutAt,
    ) -> Result<Option<ToKeep>, VcsError> {
        let Some((source, tip)) = super::linked::commit_of_gone(&store.0, &at.0)? else {
            return Ok(None);
        };
        let run_in = Self::work_dir_for_store(&store.0);
        let (name, _) = Self::name_for(&run_in, &source, &tip, None)?;
        let commit = tip.id().clone();
        Ok(Some(ToKeep { name, commit }))
    }

    fn keep(&self, _: &Numbered, store: &StoreAt, it: &ToKeep) -> Result<(), VcsError> {
        let run_in = Self::work_dir_for_store(&store.0);
        let stands = Self::ref_tip(&run_in, &super::backup::backup_ref(&it.name))?;
        match stands.is_some_and(|tip| *tip.id() == it.commit) {
            true => Ok(()),
            false => Self::keep_as(&run_in, &it.name, &it.commit),
        }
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
        let record = GitVcs.record_of(&lies).unwrap().unwrap();
        let placer = &mut FromOneThatIsEdited;
        let placed = write_files(&lies, &record, placer, WriteBit::Writable, &|_| Ok(()));
        let placed = placed.unwrap();
        let (kept, written) = placed.map(|placed| (placed.kept, placed.written)).unwrap();
        assert_eq!((kept, written), (vec!["same".to_owned()], 1));
        let text = std::fs::read_to_string(lies.join("edited")).unwrap();
        assert_eq!(text, "as recorded");
    }
}
