//! The project repo's store: the records branch, and the lock's merge driver,
//! which only a git user's own `git merge` runs.

use super::present::{config, head};
use super::{gix_at, integrate, not_built, JjVcs, OrFailed};
use crate::git::shared::{
    self, declare_lock_driver_in, ATTRIBUTES_FILE, PROJECT_URL_REMOTE_KEY,
    RWV_MERGE_DRIVER_COMMAND, RWV_MERGE_DRIVER_CONFIG_KEY, RWV_MERGE_DRIVER_NAME,
    SUPERSEDED_LOCK_DRIVERS,
};
use crate::vcs::{
    Checkout, CommitId, Declaration, DeclareIn, Effect, FileChange, LockDriverPart,
    LockDriverSetup, MergeDriver, ProjectStore, RawRefName, RecordsAdvance, RecordsPublish,
    RecordsSite, RemoteHandle, Store, StoreView, VcsError,
};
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
        let session =
            super::engine::Session::open(&super::engine::home_of(&gix_at(s.shared_dir())?)?)?;
        let tree = integrate::changed_tree(&session.git, parents.first(), changes)?;
        integrate::write(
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
        let mut session =
            super::engine::Session::open(&super::engine::home_of(&gix_at(s.shared_dir())?)?)?;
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
        shared::publish_records(s.shared_dir(), remote, commit)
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
        let declared = match head::on(&repo)?.commit() {
            Some(at) => c.store().history().text(at, ATTRIBUTES_FILE)?,
            None => std::fs::read_to_string(c.dir().join(ATTRIBUTES_FILE)).ok(),
        };
        let lock = crate::manifest::LockFile::FILE_NAME;
        let driver = declared.unwrap_or_default().lines().rev().find_map(|line| {
            let mut words = line.split_whitespace();
            (words.next()? == lock).then_some(())?;
            words
                .find_map(|w| w.strip_prefix("merge="))
                .map(str::to_owned)
        });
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
                Some(RWV_MERGE_DRIVER_COMMAND) => LockDriverPart::Current,
                Some(_) => LockDriverPart::Superseded,
                None => LockDriverPart::Absent,
            },
        })
    }

    fn install(&self, c: &Checkout) -> Result<(), VcsError> {
        config::set_local(
            c.store().shared_dir(),
            RWV_MERGE_DRIVER_CONFIG_KEY,
            RWV_MERGE_DRIVER_COMMAND,
        )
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

    fn merging_commits(&self, _c: &Checkout) -> Option<(CommitId, CommitId)> {
        let _ = not_built("MergeDriver::merging_commits");
        None
    }
}
