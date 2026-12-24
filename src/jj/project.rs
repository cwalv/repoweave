//! The project repo's store: the records branch, and the lock's merge driver,
//! which only a git user's own `git merge` runs.

use super::present::{config, head, index, merges, stops};
use super::{gix_at, integrate, JjVcs, OrFailed};
use crate::git::shared::{
    declare_lock_driver_in, ATTRIBUTES_FILE, PROJECT_URL_REMOTE_KEY, RWV_MERGE_DRIVER_COMMAND,
    RWV_MERGE_DRIVER_CONFIG_KEY, RWV_MERGE_DRIVER_NAME, RWV_MERGE_DRIVER_NAME_DESC,
    RWV_MERGE_DRIVER_NAME_KEY, SUPERSEDED_DRIVER_KEYS, SUPERSEDED_LOCK_DRIVERS,
};
use crate::vcs::{
    Checkout, CommitId, Declaration, DeclareIn, Effect, FileChange, LockDriverPart,
    LockDriverSetup, MergeDriver, ProjectStore, RawRefName, RecordsAdvance, RecordsPublish,
    RecordsSite, RemoteHandle, StoppedKind, Store, StoreView, VcsError,
};
use gix::worktree::stack::state::attributes::Source;
use std::path::PathBuf;

const RECORDS_BRANCH: &str = "rwv-records";

impl ProjectStore for JjVcs {
    fn records_branch(&self) -> &'static str {
        RECORDS_BRANCH
    }

    fn records_tip(&self, seen: &StoreView, site: RecordsSite<'_>) -> Option<CommitId> {
        let branch = RawRefName::new(RECORDS_BRANCH);
        match site {
            RecordsSite::Local => seen.tip(&branch).cloned(),
            RecordsSite::Remote(remote) => seen.copy(remote, &branch).cloned(),
        }
    }

    fn write_records(
        &self,
        s: &Store,
        parents: &[CommitId],
        changes: &[FileChange],
        message: &str,
    ) -> Result<CommitId, VcsError> {
        let session = super::engine::Session::of_store(&super::store::home(s.as_ref())?)?;
        let tree = integrate::changed_tree(&session.git, parents.first(), changes)?;
        integrate::write_unsigned(
            &session,
            integrate::Fresh {
                tree: super::engine::tree_at(&session, tree),
                parents: parents.to_vec(),
                message: message.to_owned(),
                like: None,
                author: None,
            },
        )
    }

    fn advance_records(
        &self,
        s: &Store,
        expected: Option<&CommitId>,
        to: &CommitId,
    ) -> Result<(RecordsAdvance, Effect), VcsError> {
        let name = RawRefName::new(RECORDS_BRANCH);
        let mut session = super::engine::Session::of_store(&super::store::home(s.as_ref())?)?;
        crate::test_pause::point("records-write");
        let moved = session.move_refs(
            "rwv: records",
            &[head::RefMove::branch(&name, expected, Some(to))],
            &[],
        );
        match moved {
            Ok(()) => Ok((
                RecordsAdvance::Advanced,
                Effect::Branch {
                    name,
                    from: expected.cloned(),
                    to: Some(to.clone()),
                },
            )),
            Err(e) if e.why() == Some(&crate::vcs::Why::Moved) => {
                Ok((RecordsAdvance::Lost, Effect::none()))
            }
            Err(e) => Err(e),
        }
    }

    fn publish_records(
        &self,
        s: &Store,
        remote: &RemoteHandle,
        commit: &CommitId,
    ) -> Result<RecordsPublish, VcsError> {
        super::by_git::publish_records(s.shared_dir(), remote, commit)
    }

    fn record_url_remote(&self, s: &Store, remote: &RemoteHandle) -> Result<(), VcsError> {
        config::set_local(s.shared_dir(), PROJECT_URL_REMOTE_KEY, remote.name())
    }

    fn merge_driver(&self) -> Option<&dyn MergeDriver> {
        Some(self)
    }
}

impl MergeDriver for JjVcs {
    fn state(&self, c: &Checkout) -> Result<LockDriverSetup, VcsError> {
        let repo = gix_at(c.dir())?;
        let index = index::open(&repo)?;
        let mut attributes = match head::on(&repo)?.commit() {
            Some(at) => merges::attributes_of(&repo, at)?,
            None => repo
                .attributes_only(&index, Source::WorktreeThenIdMapping)
                .or_failed("read attributes")?,
        };
        let mut merge = attributes.selected_attribute_matches(["merge"]);
        let lock = crate::manifest::LockFile::FILE_NAME;
        let driver = merges::driver_of(&mut attributes, &mut merge, lock)?;
        let superseded = SUPERSEDED_DRIVER_KEYS
            .iter()
            .any(|key| config::is_set_locally(&repo, key));
        let defined = repo
            .config_snapshot()
            .string(RWV_MERGE_DRIVER_CONFIG_KEY)
            .map(|v| v.to_string());
        Ok(LockDriverSetup {
            declaration: match driver.as_deref() {
                Some(RWV_MERGE_DRIVER_NAME) => LockDriverPart::Current,
                Some(name) if SUPERSEDED_LOCK_DRIVERS.contains(&name) => LockDriverPart::Superseded,
                _ => LockDriverPart::Absent,
            },
            definition: match defined.as_deref() {
                _ if superseded => LockDriverPart::Superseded,
                Some(RWV_MERGE_DRIVER_COMMAND) => LockDriverPart::Current,
                Some(_) => LockDriverPart::Superseded,
                None => LockDriverPart::Absent,
            },
        })
    }

    fn install(&self, c: &Checkout) -> Result<(), VcsError> {
        let store = c.store().shared_dir();
        for (key, value) in [
            (RWV_MERGE_DRIVER_CONFIG_KEY, RWV_MERGE_DRIVER_COMMAND),
            (RWV_MERGE_DRIVER_NAME_KEY, RWV_MERGE_DRIVER_NAME_DESC),
        ] {
            config::set_local(store, key, value)?;
        }
        SUPERSEDED_DRIVER_KEYS
            .iter()
            .try_for_each(|key| config::unset_local(store, key))
    }

    fn declare(&self, c: &Checkout, at: DeclareIn<'_>) -> Result<Option<Declaration>, VcsError> {
        let path = c.dir().join(ATTRIBUTES_FILE);
        let current = match at {
            DeclareIn::Commit(commit) => c.store().history().text(commit, ATTRIBUTES_FILE)?,
            DeclareIn::WorkingCopy => std::fs::read_to_string(&path).ok(),
        };
        let Some(text) = declare_lock_driver_in(current.as_deref()) else {
            return Ok(None);
        };
        if let DeclareIn::WorkingCopy = at {
            crate::durable_file::replace(&path, text.as_bytes())
                .or_failed("write .gitattributes")?;
        }
        Ok(Some(Declaration {
            file: PathBuf::from(ATTRIBUTES_FILE),
            text,
        }))
    }

    fn merging_commits(&self, c: &Checkout) -> Option<(CommitId, CommitId)> {
        let repo = gix_at(c.dir()).ok()?;
        if stops::kind(repo.git_dir()).is_some_and(|kind| kind != StoppedKind::Merge) {
            return None;
        }
        let mut heads = std::env::vars_os().filter_map(|(name, _)| {
            name.to_str()?
                .strip_prefix("GITHEAD_")
                .and_then(|id| CommitId::parse(id).ok())
        });
        let theirs = heads.next()?;
        if heads.next().is_some() {
            return None;
        }
        let ours = head::on(&repo).ok()?.commit()?.clone();
        Some((ours, theirs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vcs::Vcs as _;

    fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = crate::git::git_command_in_test()
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn a_merge_driver_run_names_the_checked_out_commit_and_the_one_git_says_it_merges() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let ours = CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap();
        git(dir, &["commit", "-q", "--allow-empty", "-m", "two"]);
        let theirs = CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap();
        git(dir, &["checkout", "-q", ours.as_str()]);
        let checkout = JjVcs.open(dir).unwrap();
        let driver = JjVcs.project_store().unwrap().merge_driver().unwrap();

        assert_eq!(driver.merging_commits(&checkout), None);
        std::env::set_var(format!("GITHEAD_{theirs}"), "theirs");
        assert_eq!(driver.merging_commits(&checkout), Some((ours, theirs)));
    }
}
