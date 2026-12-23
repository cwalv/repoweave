//! A write of a checkout's whole state (a carry, a set-aside, a restore):
//! written down first, so that whoever opens the checkout after a kill
//! finishes it, and put back where it cannot be.

use super::carry::{self, Onward};
use super::whole;
use crate::git::shared::carry_plan::CarryDone;
use crate::git::shared::checkout_record::{self, CheckoutRecord, RecordBody, StoredHold};
use crate::git::shared::restore_backup::Wrote;
use crate::git::shared::{BackupRef, RwvRef};
use crate::jj::integrate::At;
use crate::jj::present::head::{self, RefMove};
use crate::jj::records::{self, Stored};
use crate::jj::{gix_at, pending};
use crate::vcs::{BackupName, CommitId, On, Operation, RawRefName, RecordKey, VcsError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::jj) struct WholeWrite {
    /// The restore point holding what stood before.
    pub(super) kept: CommitId,
    /// What the write leaves, kept the same way.
    pub(super) target: CommitId,
    pub(super) then: Then,
}

/// What is left to do once the files and the index are written.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum Then {
    Carried {
        branch: RawRefName,
        from: CommitId,
        onto: CommitId,
        carries: Vec<CarryDone>,
    },
    SetAside {
        from: CommitId,
        onto: CommitId,
        backup: BackupRef,
        wrote: Vec<String>,
        key: Option<RecordKey>,
    },
    Restored {
        backup: BackupRef,
        taken_back: Option<String>,
        whole: Option<WholeEnd>,
    },
}

/// Where a restore of a whole state leaves HEAD.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WholeEnd {
    pub(super) was_on: Option<RawRefName>,
    pub(super) detach_at: CommitId,
    pub(super) set_back: Option<RawRefName>,
}

impl WholeWrite {
    pub(super) fn operation(&self) -> Operation {
        match self.then {
            Then::Carried { .. } => Operation::Carry,
            Then::SetAside { .. } => Operation::SetAside,
            Then::Restored { .. } => Operation::RestoreBackup,
        }
    }

    /// Whether finishing this write reads or names the restore point `name`,
    /// now at `tip`.
    pub(super) fn needs(&self, name: &str, tip: Option<&CommitId>) -> bool {
        let names = |backup: &BackupRef| backup.name == name;
        let then = match &self.then {
            Then::Carried { carries, .. } => carries.iter().any(|carry| {
                names(&carry.backup) || carry.finish_backup.as_ref().is_some_and(names)
            }),
            Then::SetAside { backup, .. } => names(backup),
            Then::Restored {
                backup, taken_back, ..
            } => names(backup) || taken_back.as_deref() == Some(name),
        };
        then || tip == Some(&self.kept) || tip == Some(&self.target)
    }

    /// Write the files and the index; `None` where something changed since it
    /// was kept, and what was written is put back. A restore leaves such a
    /// path as it stands and writes the rest.
    pub(super) fn run(&self, at: &At<'_>) -> Result<Option<Wrote>, VcsError> {
        pending::begin_whole(at.private_dir, self)?;
        crate::test_pause::point(match self.then {
            Then::Carried { .. } => "carry-marked",
            Then::SetAside { .. } => "setaside-marked",
            Then::Restored { .. } => "restorebackup-marked",
        });
        self.write(at)
    }

    fn write(&self, at: &At<'_>) -> Result<Option<Wrote>, VcsError> {
        let (kept, target) = {
            let repo = gix_at(at.dir)?;
            (
                whole::read(&repo, &self.kept)?.state,
                whole::read(&repo, &self.target)?.state,
            )
        };
        let mut out = Wrote::default();
        let restores = matches!(self.then, Then::Restored { .. });
        let written = whole::write(at.dir, (&kept, &target), &mut out, || {
            if restores {
                crate::test_pause::point("restorebackup-files");
            }
        });
        crate::test_pause::point(match self.then {
            Then::Carried { .. } => "carry-written",
            Then::SetAside { .. } => "setaside-moved",
            Then::Restored { .. } => "restorebackup-index",
        });
        let whole = out.left.is_empty() || restores;
        if written.is_ok() && whole {
            return Ok(Some(out));
        }
        whole::write(at.dir, (&target, &kept), &mut Wrote::default(), || {})?;
        pending::end(at.private_dir);
        written.map(|()| None)
    }

    /// Finish what a killed call left of this write.
    pub(in crate::jj) fn finish(&self, at: &At<'_>) -> Result<(), VcsError> {
        let readable = {
            let repo = gix_at(at.dir)?;
            whole::read(&repo, &self.kept).is_ok() && whole::read(&repo, &self.target).is_ok()
        };
        if !readable {
            return Ok(());
        }
        let Some(out) = self.write(at)? else {
            return Ok(());
        };
        match &self.then {
            Then::Carried {
                branch,
                from,
                onto,
                carries,
            } => {
                let onward = carry::stand_on(at, branch, (from, onto))?;
                carry::record(at, branch, onto, carries, onward.hold())
            }
            Then::SetAside { .. } => self.set_aside(at),
            Then::Restored { .. } => self.restored(at, &out).map(drop),
        }
    }

    /// Record a set-aside whose files are written.
    pub(super) fn set_aside(&self, at: &At<'_>) -> Result<(), VcsError> {
        let Then::SetAside {
            from,
            onto,
            backup,
            wrote,
            key,
        } = &self.then
        else {
            unreachable!("a set-aside's write");
        };
        brought_to(at, from, onto, "rwv: set aside and brought up")?;
        match key {
            Some(key) => records::write_stored(
                at.common_dir,
                key,
                &Stored::Brought {
                    stands_on: onto.clone(),
                    wrote: wrote.clone(),
                    set_aside: Some(backup.name.clone()),
                },
            ),
            None => checkout_record::write(
                at.private_dir,
                &CheckoutRecord {
                    id: checkout_record::fresh_id(),
                    stop: None,
                    body: RecordBody::SetAside {
                        backup: backup.clone(),
                        stands_on: onto.clone(),
                    },
                },
            ),
        }
    }

    /// Name the restored set-aside taken back where every edit it holds is,
    /// and stand HEAD where a whole restore's files stood. The name taken.
    pub(super) fn restored(
        &self,
        at: &At<'_>,
        out: &Wrote,
    ) -> Result<Option<BackupName>, VcsError> {
        let Then::Restored {
            backup,
            taken_back,
            whole,
        } = &self.then
        else {
            unreachable!("a restore's write");
        };
        let mut renamed = None;
        if let (Some(name), true) = (taken_back, out.left.is_empty()) {
            let named = |name: &str| format!("{}{name}", RwvRef::Backup.prefix());
            let tip = CommitId::parse(&backup.commit).ok();
            if head::tip(&gix_at(at.dir)?, &named(&backup.name))? == tip {
                let step = |name: &str, from: &Option<CommitId>, to: &Option<CommitId>| RefMove {
                    name: named(name),
                    from: from.clone(),
                    to: to.clone(),
                };
                head::move_refs_marked(
                    at.common_dir,
                    &[step(name, &None, &tip), step(&backup.name, &tip, &None)],
                    "rwv: taken back",
                )?;
            }
            crate::test_pause::point("restorebackup-renamed");
            renamed = Some(BackupName::new(name.as_str()));
        }
        if let Some(end) = whole {
            stand_whole(at, backup, end)?;
            crate::test_pause::point("restorebackup-recorded");
        }
        Ok(renamed)
    }
}

fn stand_whole(at: &At<'_>, backup: &BackupRef, end: &WholeEnd) -> Result<(), VcsError> {
    let repo = gix_at(at.dir)?;
    let on = head::on(&repo)?;
    let there = On::Detached {
        at: end.detach_at.clone(),
    };
    if on.branch() != end.was_on.as_ref() && on != there {
        return Ok(());
    }
    if on != there || head::last_brought_to(repo.git_dir()).as_ref() != Some(&end.detach_at) {
        let said = "rwv: restored a restore point whole";
        head::attach(&repo, &on, &there, Some(said))?;
    }
    match &end.set_back {
        Some(branch) => checkout_record::write(
            at.private_dir,
            &CheckoutRecord {
                id: checkout_record::fresh_id(),
                stop: Some(StoredHold::SetBack {
                    branch: branch.clone(),
                }),
                body: RecordBody::RestoredBackup {
                    backup: backup.clone(),
                    at: end.detach_at.clone(),
                    branch: branch.clone(),
                },
            },
        ),
        None => release_record(at),
    }
}

pub(super) fn release_record(at: &At<'_>) -> Result<(), VcsError> {
    if let Some(standing) = checkout_record::read(at.private_dir)? {
        checkout_record::release(at.private_dir, standing.id)?;
    }
    Ok(())
}

/// Log that the files, which stood on `from`, stand on `onto`.
pub(super) fn brought_to(
    at: &At<'_>,
    from: &CommitId,
    onto: &CommitId,
    message: &str,
) -> Result<(), VcsError> {
    let repo = gix_at(at.dir)?;
    match head::last_brought_to(repo.git_dir()).as_ref() == Some(onto) {
        true => Ok(()),
        false => head::log_head(&repo, Some(from), Some(onto), message),
    }
}

impl Onward {
    pub(super) fn hold(&self) -> Option<StoredHold> {
        match self {
            Onward::Done | Onward::MovedOn => None,
            Onward::Held(hold) => Some(hold.clone()),
        }
    }
}
