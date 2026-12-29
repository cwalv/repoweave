//! The project repo's store as git keeps it: the records branch and the
//! lock's merge driver.

use super::{
    declare_lock_driver_in, lock_attribute_line, lock_driver_config_part, merging_heads,
    nul_terminated_fields, records, Absent, GitVcs, ATTRIBUTES_FILE, PROJECT_URL_REMOTE_KEY,
    RWV_MERGE_DRIVER_COMMAND, RWV_MERGE_DRIVER_CONFIG_KEY, RWV_MERGE_DRIVER_NAME,
    RWV_MERGE_DRIVER_NAME_DESC, RWV_MERGE_DRIVER_NAME_KEY, SUPERSEDED_DRIVER_KEYS,
    SUPERSEDED_LOCK_DRIVERS,
};
use crate::vcs::{
    Checkout, CommitId, Declaration, DeclareIn, Effect, FileChange, LockDriverPart,
    LockDriverSetup, MergeDriver, ProjectStore, RawRefName, RecordsAdvance, RecordsPublish,
    RecordsSite, RemoteHandle, Store, StoreView, VcsError,
};
use std::path::PathBuf;

fn run_in(s: &Store) -> PathBuf {
    GitVcs::work_dir_for_store(s.shared_dir())
}

impl ProjectStore for GitVcs {
    fn records_branch(&self) -> &'static str {
        records::RECORDS_BRANCH
    }

    fn records_tip(&self, seen: &StoreView, site: RecordsSite<'_>) -> Option<CommitId> {
        let branch = RawRefName::new(records::RECORDS_BRANCH);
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
        Self::write_tree_commit(&run_in(s), parents, changes, message)
    }

    fn advance_records(
        &self,
        s: &Store,
        expected: Option<&CommitId>,
        to: &CommitId,
    ) -> Result<(RecordsAdvance, Effect), VcsError> {
        let advance = Self::advance_records_ref(&run_in(s), expected, to)?;
        let effect = match advance {
            RecordsAdvance::Advanced => Effect::Branch {
                name: RawRefName::new(records::RECORDS_BRANCH),
                from: expected.cloned(),
                to: Some(to.clone()),
            },
            RecordsAdvance::Lost => Effect::none(),
        };
        Ok((advance, effect))
    }

    fn publish_records(
        &self,
        s: &Store,
        remote: &RemoteHandle,
        commit: &CommitId,
    ) -> Result<RecordsPublish, VcsError> {
        Self::publish_records_commit(&run_in(s), remote, commit)
    }

    fn record_url_remote(&self, s: &Store, remote: &RemoteHandle) -> Result<(), VcsError> {
        Self::run(
            ["config", "--local", PROJECT_URL_REMOTE_KEY, remote.name()],
            &run_in(s),
        )?;
        Ok(())
    }

    fn merge_driver(&self) -> Option<&dyn MergeDriver> {
        Some(self)
    }
}

impl MergeDriver for GitVcs {
    fn state(&self, c: &Checkout) -> Result<LockDriverSetup, VcsError> {
        let repo = c.dir();
        let lock = crate::manifest::LockFile::FILE_NAME;
        let of_the_commit = ["check-attr", "-z", "--source", "HEAD", "merge", "--", lock];
        let told = Self::run(of_the_commit, repo).or_else(|why| {
            let head = ["rev-parse", "--verify", "-q", "HEAD^{commit}"];
            match Self::run_or_absent(head, repo, Absent::Revision)? {
                Some(_) => Err(why),
                None => Self::run(["check-attr", "-z", "merge", "--", lock], repo),
            }
        });
        let fields = nul_terminated_fields(&told?);
        Ok(LockDriverSetup {
            declaration: match fields.get(2).map(String::as_str) {
                Some(RWV_MERGE_DRIVER_NAME) => LockDriverPart::Current,
                Some(name) if SUPERSEDED_LOCK_DRIVERS.contains(&name) => LockDriverPart::Superseded,
                _ => LockDriverPart::Absent,
            },
            definition: lock_driver_config_part(repo)?,
        })
    }

    fn install(&self, c: &Checkout) -> Result<(), VcsError> {
        let repo = c.dir();
        Self::run(
            [
                "config",
                RWV_MERGE_DRIVER_CONFIG_KEY,
                RWV_MERGE_DRIVER_COMMAND,
            ],
            repo,
        )?;
        Self::run(
            [
                "config",
                RWV_MERGE_DRIVER_NAME_KEY,
                RWV_MERGE_DRIVER_NAME_DESC,
            ],
            repo,
        )?;
        for key in SUPERSEDED_DRIVER_KEYS {
            let args = ["config", "--local", "--get", key];
            if Self::run_or_absent(args, repo, Absent::ConfigKey)?.is_some() {
                Self::run(["config", "--local", "--unset-all", key], repo)?;
            }
        }
        Ok(())
    }

    fn declare(&self, c: &Checkout, at: DeclareIn<'_>) -> Result<Option<Declaration>, VcsError> {
        let path = c.dir().join(ATTRIBUTES_FILE);
        let current = match at {
            DeclareIn::Commit(commit) => c.store().history().text(commit, ATTRIBUTES_FILE)?,
            DeclareIn::WorkingCopy => match std::fs::read_to_string(&path) {
                Ok(text) => Some(text),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(source) => {
                    return Err(VcsError::io(
                        format!("failed to read {}", path.display()),
                        source,
                    ))
                }
            },
        };
        let Some(text) = declare_lock_driver_in(current.as_deref()) else {
            return Ok(None);
        };
        if let DeclareIn::WorkingCopy = at {
            crate::durable_file::replace(&path, text.as_bytes()).map_err(|e| {
                VcsError::io(
                    format!("failed to write {}", path.display()),
                    std::io::Error::other(format!("{e:#}")),
                )
            })?;
        }
        Ok(Some(Declaration {
            file: PathBuf::from(ATTRIBUTES_FILE),
            text,
        }))
    }

    fn declaration(&self) -> Declaration {
        Declaration {
            file: PathBuf::from(ATTRIBUTES_FILE),
            text: lock_attribute_line(RWV_MERGE_DRIVER_NAME) + "\n",
        }
    }

    fn merging_commits(&self, c: &Checkout) -> Option<(CommitId, CommitId)> {
        merging_heads(c.dir())
    }
}
