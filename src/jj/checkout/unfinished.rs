//! A write of a checkout's whole state (a carry, a set-aside, a restore), under
//! the same locks and the same note as every other write.

use super::carry::Onward;
use super::whole;
use crate::git::shared::checkout_record::{self, CheckoutRecord, RecordBody, StoredHold};
use crate::git::shared::restore_backup::{differing, Rec, State, Wrote};
use crate::git::shared::BackupRef;
use crate::jj::change::{CheckoutChange, Edits, NotWritten, Stand, Stop, StoreChange};
use crate::jj::gix_at;
use crate::jj::integrate::At;
use crate::jj::pending::{self, FileWas, Goes, Writes, Writing};
use crate::jj::present::head::{self, RefMove};
use crate::jj::present::index;
use crate::jj::{recording, write};
use crate::test_pause::point;
use crate::vcs::{BackupName, CommitId, On, Operation, RawRefName, VcsError};

#[derive(Debug, Clone)]
pub(super) struct WholeWrite {
    /// The restore point holding what stood before.
    pub(super) kept: CommitId,
    /// What the write leaves, kept the same way.
    pub(super) target: CommitId,
    pub(super) kind: Kind,
    /// The restore point restored, or the one that keeps the edits; for
    /// [`Kind::PutBack`] the commit.
    pub(super) point: BackupName,
    /// Where the files stand once written.
    pub(super) to: Stand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Carry,
    SetAside,
    /// It leaves a path changed since it was kept as it stands, and writes the
    /// rest; the others are put back then.
    Restore,
    /// What a checkout held is brought back from the log entry that holds it.
    PutBack,
    /// The files a killed making never wrote are written around what stands.
    Fill,
}

impl Kind {
    /// What a note says of it, before the restore point's name.
    fn said(self) -> &'static str {
        match self {
            Self::Carry => "rwv: carry the edits kept in restore point ",
            Self::SetAside => "rwv: set the edits aside in restore point ",
            Self::Restore => "rwv: restore restore point ",
            Self::PutBack => "rwv: put back the edits kept as commit ",
            Self::Fill => "rwv: finish a checkout of commit ",
        }
    }
}

/// The operation of a note that says `what`, where it is a whole state's.
pub(in crate::jj) fn operation_of(what: &str) -> Option<Operation> {
    let kinds = [
        (Kind::Carry, Operation::Carry),
        (Kind::SetAside, Operation::SetAside),
        (Kind::Restore, Operation::RestoreBackup),
    ];
    kinds
        .into_iter()
        .find(|(kind, _)| what.starts_with(kind.said()))
        .map(|(_, operation)| operation)
}

/// The restore point the write of a note that says `what` was restoring.
pub(in crate::jj) fn restoring(what: &str) -> Option<BackupName> {
    what.strip_prefix(Kind::Restore.said()).map(BackupName::new)
}

/// Whether the write of a note that says `what` kept edits in a restore point.
pub(in crate::jj) fn keeps_edits(what: &str) -> bool {
    matches!(
        operation_of(what),
        Some(Operation::Carry | Operation::SetAside)
    )
}

/// Where a restore of a whole state leaves HEAD.
#[derive(Debug, Clone)]
pub(super) struct WholeEnd {
    pub(super) was_on: Option<RawRefName>,
    pub(super) detach_at: CommitId,
    pub(super) set_back: Option<RawRefName>,
}

impl WholeWrite {
    /// Write the files and the index, then what `then` records of it, and last
    /// the refs it names. `None` where something changed since the state was
    /// kept, and what was written is put back.
    pub(super) fn run<T>(
        &self,
        at: &At<'_>,
        then: impl FnOnce(&Wrote) -> Result<(T, Vec<RefMove>), VcsError>,
    ) -> Result<Option<(Wrote, T)>, VcsError> {
        let hold = pending::enter(&gix_at(at.dir)?)?;
        let repo = gix_at(at.dir)?;
        let kept = whole::read(&repo, &self.kept)?.state;
        let target = whole::read(&repo, &self.target)?.state;
        let files: Vec<FileWas> = differing(&kept.files, &target.files)
            .into_iter()
            .map(|path| {
                let goes = target.files.get(&path).map(whole::entry).transpose()?;
                let conflict = matches!(target.recs.get(&path), Some(Rec::Stages(_)));
                let stands = index::cut_off_by(at.dir, &path).is_none()
                    && at
                        .dir
                        .join(&path)
                        .symlink_metadata()
                        .is_ok_and(|m| !m.is_dir());
                Ok(FileWas {
                    had: stands,
                    goes: match goes {
                        None if conflict => Goes::Conflict,
                        goes => Goes::to(goes),
                    },
                    path,
                })
            })
            .collect::<Result<_, VcsError>>()?;
        let locks = write::patiently(&hold, || {
            let locks = (
                write::lock_index(&hold, at.dir)?,
                write::try_jj_files(at.dir)?,
            );
            write::refuse_unreplaceable(at.dir, files.iter().map(|file| &file.path))?;
            Ok(locks)
        })?;
        let change = StoreChange {
            checkouts: vec![CheckoutChange {
                dir: at.dir.to_path_buf(),
                from: Stand::of(&head::on(&repo)?),
                to: self.to.clone(),
                edits: Edits::Carried,
                stop: Stop::Stays,
                clears: Vec::new(),
                shows: None,
                takes: None,
                leaves: None,
            }],
            unlogged: true,
            ..StoreChange::default()
        };
        let writes = Writes {
            dir: at.dir.to_path_buf(),
            git_dir: at.private_dir.to_path_buf(),
            files,
            after: None,
        };
        let what = format!("{}{}", self.kind.said(), self.point);
        let keeps = keeps_edits(&what).then(|| BackupRef {
            name: self.point.as_str().to_owned(),
            commit: self.kept.as_str().to_owned(),
        });
        let mut writing = Writing::begin(&hold, change, (&what, None), vec![writes], keeps, None)?;
        let done = self.steps(at, &mut writing, (&kept, &target), then);
        let settled = match done {
            Ok(Some(done)) => {
                writing.end();
                Ok(Some(done))
            }
            Ok(None) => writing.put_back().map(|()| None),
            Err(e) => Err(NotWritten::into(write::taken_back(writing, e))),
        };
        drop(locks);
        settled
    }

    fn steps<T>(
        &self,
        at: &At<'_>,
        writing: &mut Writing<'_>,
        (kept, target): (&State, &State),
        then: impl FnOnce(&Wrote) -> Result<(T, Vec<RefMove>), VcsError>,
    ) -> Result<Option<(Wrote, T)>, VcsError> {
        write::step("store-noted", at.dir)?;
        point(match self.kind {
            Kind::Carry => "carry-marked",
            Kind::SetAside => "setaside-marked",
            Kind::Restore | Kind::PutBack | Kind::Fill => "restorebackup-marked",
        });
        if self.kind == Kind::Carry {
            point("carry-writing");
        }
        let mut out = Wrote::default();
        whole::write(at.dir, (kept, target), &mut out, || {
            if self.kind == Kind::Restore {
                point("restorebackup-files");
            }
            write::step("store-files", at.dir)
        })?;
        write::step("store-index", at.dir)?;
        point(match self.kind {
            Kind::Carry => "carry-written",
            Kind::SetAside => "setaside-moved",
            Kind::Restore | Kind::PutBack | Kind::Fill => "restorebackup-index",
        });
        if !out.left.is_empty() && self.kind != Kind::Restore {
            return Ok(None);
        }
        let (made, refs) = then(&out)?;
        write::step("store-recorded", at.dir)?;
        recording::change(at.common_dir, &StoreChange::of_refs(&refs, &[]))?;
        writing.note.change.refs = refs;
        writing.mark()?;
        write::step("store-marked", at.dir)?;
        writing.move_refs()?;
        write::step("store-refs", at.dir)?;
        if self.kind == Kind::Restore {
            point("restorebackup-renamed");
        }
        Ok(Some((out, made)))
    }
}

/// Stand HEAD where the files of `backup`, restored whole, stood.
pub(super) fn stand_whole(at: &At<'_>, backup: &BackupRef, end: &WholeEnd) -> Result<(), VcsError> {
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
        recording::head_moves(at.dir, &on, &there)?;
        head::attach(&repo, &on, &there, Some(said))?;
        point("restorebackup-head");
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
