//! A clone's record of a checkout whose folder is gone, on its way out. It is
//! asked first, which writes nothing. Where it may go, what only it holds is
//! kept in restore points, and then it is dropped.

use crate::deletion::RemoteDeletes;
use crate::manifest::ProjectName;
use crate::path_spelling::CanonicalPath;
use crate::refusal::RefusalKind;
use crate::vcs::{Action, Backup, CommitId, RegistrationRepair, Repaired, StoppedKind};
use crate::vcs::{Vcs, VcsError, Why};
use crate::views::Views;
use crate::whose::change::{Change, CheckoutAt, RecordAt, RecordDeed, RootAt, Words};
use crate::whose::facts::GoneRecord;
use crate::whose::removal::{store_at, Asked, CheckoutGoes, Removal};
use crate::whose::{judge, said, Doubt, Hold};
use crate::workspace::{quoted, rwv_line};
use anyhow::Context;
use std::path::{Path, PathBuf};

/// The records of the clones in the weave at `primary`.
#[derive(Clone, Copy)]
pub(crate) struct Records<'a> {
    vcs: &'a dyn Vcs,
    views: &'a Views,
    primary: &'a Path,
    project: &'a ProjectName,
    forgotten: bool,
}

pub(crate) enum Answer {
    NoRecord,
    Goes(Goes),
    /// Why, and what ends that.
    Stays(String),
}

pub(crate) struct Goes {
    clone: PathBuf,
    at: PathBuf,
    record: GoneRecord,
}

/// A restore point of what one record held.
pub(crate) struct Kept {
    pub(crate) backup: Backup,
    pub(crate) staged: Option<String>,
    pub(crate) commits: Vec<(String, CommitId)>,
}

impl Kept {
    fn line(&self, at: &Path) -> String {
        let commits = self
            .commits
            .iter()
            .map(|(name, commit)| match commit.short() {
                short if short == name => format!("commit {short}"),
                short => format!("{name} ({short})"),
            });
        let holds: Vec<String> = commits.chain(self.staged.clone()).collect();
        format!(
            "what only the record of {} held is kept as restore point {} (`rwv restore-point \
             list`): {}",
            at.display(),
            self.backup.name,
            holds.join(", ")
        )
    }
}

impl Goes {
    /// As a caller that judged it itself has it.
    pub(crate) fn judged(clone: PathBuf, at: PathBuf, record: GoneRecord) -> Self {
        Self { clone, at, record }
    }

    /// Each restore point is in `kept` before the next step, which may fail.
    pub(crate) fn keep_and_drop(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
        kept: &mut Vec<Kept>,
    ) -> Result<(), VcsError> {
        let Goes { clone, at, record } = self;
        let moved = || VcsError::refused(at, Why::Moved);
        let mut kept_with_files = None;
        if !record.staged.is_empty() {
            let view = views.store(vcs, clone)?;
            kept_with_files = view.registration(at).and_then(|record| record.at.clone());
            let backup = views.linked(vcs, clone, |linked| linked.keep_of_gone(at))?;
            kept.push(Kept {
                backup: backup.ok_or_else(moved)?,
                staged: Some(said::staged(record)),
                commits: Vec::new(),
            });
        }
        let commits = record.commits.iter();
        let commits = commits.map(|commit| (commit.short().to_owned(), commit));
        let own = record.own_refs.iter();
        let own = own.map(|(name, commit)| (name.clone(), commit));
        for (name, commit) in commits.chain(own) {
            let named = (name, commit.clone());
            if kept_with_files.as_ref() == Some(commit) {
                kept[0].commits.push(named);
                continue;
            }
            kept.push(Kept {
                backup: keep_commit(vcs, views, clone, commit)?,
                staged: None,
                commits: vec![named],
            });
        }
        let dropped = RegistrationRepair::DropGone { checkout: at };
        match views.repair_registrations(vcs, clone, dropped)? {
            Repaired::Done => Ok(()),
            Repaired::NoRecord | Repaired::Left(_) => Err(moved()),
        }
    }
}

pub(crate) fn keep_commit(
    vcs: &dyn Vcs,
    views: &Views,
    clone: &Path,
    commit: &CommitId,
) -> Result<Backup, VcsError> {
    let source = crate::vcs::BackupSource::DetachedHead;
    let kept = views.store_write(vcs, clone, |store, _| store.keep(&source, commit, None))?;
    Ok(kept.backup().clone())
}

/// Whether `err` says no more than that a record stays.
pub(crate) fn stays(err: &anyhow::Error) -> bool {
    crate::refusal::kind_of(err) == Some(RefusalKind::WorkweaveDrift)
}

impl<'a> Records<'a> {
    pub(crate) fn of(
        vcs: &'a dyn Vcs,
        views: &'a Views,
        primary: &'a Path,
        project: &'a ProjectName,
    ) -> Self {
        Self {
            vcs,
            views,
            primary,
            project,
            forgotten: false,
        }
    }

    /// Those of checkouts the person said are gone for good.
    pub(crate) fn with_what_stopped(self) -> Self {
        Self {
            forgotten: true,
            ..self
        }
    }

    pub(crate) fn ask(&self, clone: &Path, gone: &Path) -> Result<Answer, VcsError> {
        let (vcs, view) = (self.vcs, self.views.store(self.vcs, clone)?);
        let Some(registered) = view.registration(gone) else {
            return Ok(Answer::NoRecord);
        };
        let Some(of) = store_at(vcs, clone)? else {
            return Ok(Answer::NoRecord);
        };
        let at = CheckoutAt(registered.dir.clone());
        let record = RecordAt::Checkout(at.clone());
        let plan = Removal {
            checkouts: vec![CheckoutGoes { at: at.clone(), of }],
            records: vec![record.clone()],
            ..Removal::default()
        };
        let facts = plan.facts(
            self.views,
            &Asked {
                vcs,
                primary: &RootAt(CanonicalPath::of(self.primary).into_path_buf()),
                project: self.project,
                workweave: None,
                feature: None,
                remote_deletes: &RemoteDeletes::default(),
                goes_as_fetched: true,
            },
        );
        let mut words = Words::default();
        words.forgotten.extend(self.forgotten.then(|| at.clone()));
        let verdicts = judge(&facts, &[Change::Record(record, RecordDeed::Goes)], &words);
        if let Some((by, unknown)) = verdicts[0].held() {
            return Ok(Answer::Stays(self.why_it_stays(clone, &at.0, by, unknown)));
        }
        Ok(Answer::Goes(Goes {
            clone: clone.to_path_buf(),
            record: facts.gone_record.of(&at).cloned().unwrap_or_default(),
            at: at.0,
        }))
    }

    /// Refuse where one of `all`, each a clone and a checkout, stays.
    pub(crate) fn refuse_held(&self, all: &[(PathBuf, PathBuf)]) -> anyhow::Result<()> {
        let mut held = Vec::new();
        for (clone, gone) in all {
            if let Answer::Stays(why) = self.ask(clone, gone)? {
                held.push(why);
            }
        }
        if !held.is_empty() {
            crate::refuse!(RefusalKind::WorkweaveDrift, "{}", held.join("\n"));
        }
        Ok(())
    }

    /// Drop `clone`'s record of `gone`, where it has one, or refuse; a line for
    /// each restore point made of it.
    pub(crate) fn let_go(&self, clone: &Path, gone: &Path) -> anyhow::Result<Vec<String>> {
        match self.ask(clone, gone)? {
            Answer::NoRecord => Ok(Vec::new()),
            Answer::Stays(why) => crate::refuse!(RefusalKind::WorkweaveDrift, "{why}"),
            Answer::Goes(goes) => {
                let kept = self.keep_and_drop(&goes).with_context(|| {
                    let clone = clone.display();
                    format!(
                        "could not drop the record {clone} has of {}",
                        gone.display()
                    )
                })?;
                Ok(kept.iter().map(|kept| kept.line(&goes.at)).collect())
            }
        }
    }

    pub(crate) fn keep_and_drop(&self, goes: &Goes) -> Result<Vec<Kept>, VcsError> {
        let mut kept = Vec::new();
        goes.keep_and_drop(self.vcs, self.views, &mut kept)?;
        Ok(kept)
    }

    fn why_it_stays(&self, clone: &Path, at: &Path, by: &[Hold], unknown: &[Doubt]) -> String {
        let mut why = said::holds(at, by);
        why.extend(said::doubts(unknown));
        let ends = match by.iter().find(|hold| matches!(hold, Hold::Locked { .. })) {
            Some(_) => {
                let unlock = Action::UnlockCheckout("<worktree>");
                let unlock = crate::vcs::spelled_in(self.vcs, unlock, clone)
                    .replace("<worktree>", &quoted(at));
                format!("`{unlock}` unlocks it, where nothing else uses it; then run this again")
            }
            None if by.is_empty() => "Move the record out of the clone, where it is kept with all \
                                      it holds, then run this again"
                .to_owned(),
            None => self.goes_on(clone, at, by),
        };
        format!(
            "the folder {} is gone, and the record {} has of that checkout stays: {}. {ends}",
            at.display(),
            clone.display(),
            why.join(", ")
        )
    }

    /// How the person goes on with what stopped there, or with the commits of a
    /// submodule, and the word that lets the first go.
    pub(crate) fn goes_on(&self, clone: &Path, at: &Path, by: &[Hold]) -> String {
        let [home, dir] = [clone, at].map(quoted);
        let mut steps = format!(
            "To go on with it, make the folder {} again, then run `git -C {home} worktree repair` \
             and `git -C {dir} restore --merge .`",
            at.display()
        );
        let stopped = by.iter().find_map(|hold| match hold {
            Hold::Stopped(kind) => Some(*kind),
            _ => None,
        });
        if by.iter().any(|hold| matches!(hold, Hold::Inside(..))) {
            steps.push_str(&format!(
                ", and `git -C {dir} submodule update --init`, and push from the submodule what \
                 only it has"
            ));
        }
        if let Some(kind) = stopped {
            let ends = self.ends(kind, at);
            if !ends.is_empty() {
                steps.push_str(&format!(". There {} ends it", ends.join(" or ")));
            }
            let forget = format!("doctor --fix --forget-gone-workspace {dir}");
            steps.push_str(&format!(
                ". Where it is meant to be gone, `{}` drops the record, and keeps what else only \
                 it holds in a restore point",
                rwv_line(self.primary, &forget)
            ));
        }
        steps
    }

    fn ends(&self, kind: StoppedKind, at: &Path) -> Vec<String> {
        let all = [Action::ContinueStopped(kind), Action::CancelStopped(kind)];
        let spelled = all.iter().filter_map(|action| self.vcs.advice(action));
        let line = |of: crate::vcs::Spelling| of.0.replace("<checkout>", &quoted(at));
        spelled.map(|of| format!("`{}`", line(of))).collect()
    }
}
