//! What a checkout holds beyond the commit it stands on: the operator's edits,
//! the drift a move of its branch left there, and an operation stopped in it;
//! and whether that holds back a verb about to move it.

use crate::diagnosis::{ChoiceId, Form, Judged, Judging, Report, State};
use crate::vcs::{CommitId, Holds, LeftBehind, PathStanding, Vcs, VcsError};
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

/// What may be done with one path of a checkout that differs from its HEAD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathDrift {
    /// The branch moved under the checkout changed this path, and its index
    /// entry and file both still hold the moved-from tip's content: both take
    /// HEAD's, and nothing is lost that a commit does not hold.
    Stale,
    /// As [`PathDrift::Stale`], but the file already holds HEAD's content:
    /// only the index entry takes HEAD's.
    StaleRecord,
    /// The move changed this path and so did something else. Left as it
    /// stands.
    MovedAndEdited,
    /// A change to a path the move did not touch, or any change in a checkout
    /// no move under it is evidenced for: an uncommitted edit.
    Edited,
}

/// One checkout's differences from its HEAD, each path classified.
#[derive(Debug, Clone, Default)]
pub struct DriftReading {
    /// Where the checkout's branch moved from, when it moved under it.
    pub left: Option<CommitId>,
    /// Where the branch moved to, when it moved under the checkout.
    pub head: Option<CommitId>,
    /// The commits the branch moved forward by, when it moved under the
    /// checkout.
    pub commits: Option<usize>,
    pub paths: Vec<(PathStanding, PathDrift)>,
}

/// How a checkout's branch moved without its files: forward from `from`,
/// which its files still hold, to `to`, by `ahead` commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
pub struct MovedUnder {
    /// The commit the branch moved from, which the files still hold.
    pub from: CommitId,
    /// The commit the branch moved to.
    pub to: CommitId,
    /// How many commits `to` is ahead of `from`.
    pub ahead: usize,
}

impl std::fmt::Display for MovedUnder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "its branch moved without its files from {}, where they stand, to {}, {} ahead",
            self.from.short(),
            self.to.short(),
            self.ahead
        )
    }
}

impl DriftReading {
    fn named(&self, drift: PathDrift) -> Vec<String> {
        self.paths
            .iter()
            .filter(|(_, d)| *d == drift)
            .map(|(p, _)| p.path.clone())
            .collect()
    }

    /// The paths whose index entry and file a refresh replaces.
    pub fn stale_files(&self) -> Vec<String> {
        self.named(PathDrift::Stale)
    }

    /// The paths whose index entry alone a refresh replaces.
    pub fn stale_records(&self) -> Vec<String> {
        self.named(PathDrift::StaleRecord)
    }

    /// The paths both the move and an edit here changed, of those the VCS
    /// compares with their recorded entries.
    pub fn moved_and_edited(&self) -> Vec<String> {
        self.paths
            .iter()
            .filter(|(_, d)| *d == PathDrift::MovedAndEdited)
            .map(|(p, _)| p.path.clone())
            .collect()
    }

    /// Of the paths both moved and edited, those where something stands in
    /// the way of what the moved tip puts there: a directory or an untracked
    /// file at its name, or a link or file in place of one of its leading
    /// directories.
    pub fn in_the_way(&self, repo: &Path) -> Vec<String> {
        self.paths
            .iter()
            .filter(|(p, d)| {
                *d == PathDrift::MovedAndEdited
                    && (!p.compared || behind_non_directory(repo, &p.path))
            })
            .map(|(p, _)| p.path.clone())
            .collect()
    }

    /// Where the checkout's branch moved, when it moved under it.
    pub fn moved_under(&self) -> Option<MovedUnder> {
        Some(MovedUnder {
            from: self.left.clone()?,
            to: self.head.clone()?,
            ahead: self.commits?,
        })
    }

    /// Where the checkout's branch moved, as a refusal's subject says it.
    pub fn moved(&self) -> String {
        self.moved_under()
            .map(|moved| moved.to_string())
            .unwrap_or_default()
    }

    pub fn is_refreshable(&self) -> bool {
        self.paths
            .iter()
            .any(|(_, d)| matches!(d, PathDrift::Stale | PathDrift::StaleRecord))
    }

    /// The paths a refresh leaves differing from HEAD.
    pub fn kept(&self) -> impl Iterator<Item = &PathStanding> {
        self.paths
            .iter()
            .filter(|(_, d)| matches!(d, PathDrift::MovedAndEdited | PathDrift::Edited))
            .map(|(p, _)| p)
    }

    /// Whether a refresh replaces `path` in index or working tree.
    pub fn refreshes(&self, path: &str) -> bool {
        self.paths
            .iter()
            .any(|(p, d)| p.path == path && matches!(d, PathDrift::Stale | PathDrift::StaleRecord))
    }
}

/// Where `view`'s branch moved from, when it moved under the checkout:
/// forward, or to a commit that does not contain where the files stood. A
/// checkout on no branch is not behind.
pub(crate) fn left_behind(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    view: &crate::vcs::CheckoutView,
) -> Result<LeftBehind, VcsError> {
    let (
        crate::vcs::On::Branch {
            tip: Some(head), ..
        },
        crate::vcs::Standing::Behind { files_at },
    ) = (&view.on, &view.standing)
    else {
        return Ok(LeftBehind::No);
    };
    Ok(
        match views
            .store_handle(vcs, repo)?
            .history()
            .is_ancestor(files_at, head)?
        {
            true => LeftBehind::At(files_at.clone()),
            false => LeftBehind::Rewritten(files_at.clone()),
        },
    )
}

/// Read `repo`'s checkout: where its branch moved from, when it moved under
/// it, and each differing path classified against that.
///
/// A path is drift only where both are shown: the branch moved under the
/// checkout, and the path still holds what the moved-from tip held. Without
/// that every difference is an edit, as it is in a checkout stopped in an
/// operation. A checkout that differs from HEAD and holds no record of where
/// it stood, or whose branch was moved to a commit that does not contain
/// where it stood, cannot be read, since its differences may be the move's
/// reverse. In a checkout whose index already holds HEAD's entry for a path
/// the move changed, a checkout left behind holds the old tip at every such
/// path it has not edited, so one that took part of the move has had it
/// taken by something its history does not show: there a path whose index
/// entry is the old tip's and whose file is HEAD's is all a refresh stopped
/// between its two writes leaves, a path still holding the old tip in both
/// cannot be told from a return to it, so the checkout cannot be read, and
/// every other difference is an edit.
pub fn read_drift(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
) -> Result<DriftReading, crate::cause::Cause> {
    // Refreshing an index entry ends a merge, cherry-pick or revert in
    // progress, so a checkout stopped in one has no drift to refresh.
    let view = views.checkout(vcs, repo)?;
    let behind = match view.stopped {
        Some(_) => LeftBehind::No,
        None => left_behind(vcs, views, repo, &view)?,
    };
    let left = match &behind {
        LeftBehind::At(left) => Some(left.clone()),
        LeftBehind::No | LeftBehind::Rewritten(_) => None,
    };
    let standings = view.path_standings(left.is_some())?;
    let differs = standings
        .iter()
        .any(|standing| (standing.index, standing.file) != (Holds::Head, Holds::Head));
    if differs {
        if let LeftBehind::Rewritten(stood_at) = behind {
            return Err(crate::cause::Cause::Rewritten {
                repo: repo.to_path_buf(),
                stood_at,
                head: views.head(vcs, repo)?.id().clone(),
            });
        }
    }
    let attached = matches!(view.on, crate::vcs::On::Branch { tip: Some(_), .. });
    if left.is_none() && view.stopped.is_none() && differs && attached {
        let why = match view.standing {
            crate::vcs::Standing::Unknown(why) => Some(why),
            crate::vcs::Standing::Current { recorded: false } => {
                Some(crate::vcs::Unknown::RecordLost)
            }
            _ => None,
        };
        if let Some(why) = why {
            return Err(crate::cause::Cause::Unrecorded {
                repo: repo.to_path_buf(),
                turn_on: (why == crate::vcs::Unknown::RecordingOff).then(|| {
                    format!(
                        "VCS action ({}: `{}`)",
                        vcs.identity().name,
                        crate::vcs::spelled(vcs, crate::vcs::Action::TurnOnRecording)
                            .replace("<checkout>", &crate::workspace::quoted(repo))
                    )
                }),
            });
        }
    }
    let partial_take = standings
        .iter()
        .any(|standing| standing.moved && standing.index == Holds::Head);
    if left.is_some() && partial_take {
        let returned: Vec<String> = standings
            .iter()
            .filter(|standing| {
                standing.moved
                    && (standing.index, standing.file) == (Holds::LeftTip, Holds::LeftTip)
            })
            .map(|standing| standing.path.clone())
            .collect();
        if !returned.is_empty() {
            return Err(crate::cause::Cause::TakenInPart {
                repo: repo.to_path_buf(),
                paths: returned,
            });
        }
    }
    let head = match left {
        Some(_) => Some(views.head(vcs, repo)?.id().clone()),
        None => None,
    };
    let commits = match (&left, &head) {
        (Some(left), Some(head)) => Some(
            views
                .store_handle(vcs, repo)?
                .history()
                .ahead_behind(left, head)?
                .0,
        ),
        _ => None,
    };
    let paths = standings
        .into_iter()
        .filter(|standing| (standing.index, standing.file) != (Holds::Head, Holds::Head))
        .map(|standing| {
            let drift = match (
                left.is_some() && standing.moved,
                standing.index,
                standing.file,
            ) {
                (false, _, _) => PathDrift::Edited,
                (true, Holds::LeftTip, Holds::Head) => PathDrift::StaleRecord,
                (true, _, _) if partial_take => PathDrift::Edited,
                (true, Holds::LeftTip, Holds::LeftTip) => PathDrift::Stale,
                (true, _, _) => PathDrift::MovedAndEdited,
            };
            (standing, drift)
        })
        .collect();
    Ok(DriftReading {
        left,
        head,
        commits,
        paths,
    })
}

/// What [`refresh_drift`] replaced in one checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refreshed {
    pub moved_from: CommitId,
    pub moved_to: CommitId,
    pub wrote: Vec<String>,
}

impl Refreshed {
    /// The report line, after the checkout's label.
    pub fn describe(&self) -> String {
        let mut said = format!(
            "refreshed drift: its branch moved from {} to {} without its files",
            self.moved_from.short(),
            self.moved_to.short()
        );
        if !self.wrote.is_empty() {
            said.push_str(&format!(
                "; these paths held {}'s content and now hold {}'s: {}",
                self.moved_from.short(),
                self.moved_to.short(),
                self.wrote.join(", ")
            ));
        }
        said
    }

    /// Whether `path`'s index entry or file was replaced.
    pub fn replaced(&self, path: &str) -> bool {
        self.wrote.iter().any(|p| p == path)
    }
}

/// Why [`refresh_drift`] left stale paths as they stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeftWhy {
    /// A path no longer held what it was read holding, or something on disk
    /// stood in the way of the write.
    Changed,
    /// The branch moved again after the checkout was read.
    MovedAgain,
    /// The index holds unresolved conflicts.
    Unresolved,
    /// The VCS could not write; its own account.
    Failed(String),
    /// A refresh a kill cut short there can no longer be finished: the
    /// checkout or its branch moved since.
    Unfinishable,
    /// A set-aside a kill cut short stands there.
    SetAsideInterrupted,
}

impl LeftWhy {
    pub fn describe(&self, checkout: &Path) -> String {
        match self {
            Self::Changed => "a path changed after it was read, or something on disk is \
                              in the way of the write"
                .to_owned(),
            Self::MovedAgain => "the branch moved again after the checkout was read".to_owned(),
            Self::Unresolved => "the checkout holds unresolved conflicts".to_owned(),
            Self::SetAsideInterrupted => format!(
                "a set-aside a kill cut short stands there; `{}` finishes it, keeping the \
                 edits in its restore point",
                crate::consent_lines::set_aside_edited_drift(checkout)
            ),
            Self::Unfinishable => "a refresh a kill cut short there can no longer be finished, \
                                   since the checkout or its branch moved after it; \
                                   `rwv doctor --fix --abandon-interrupted` ends it, keeping \
                                   everything the checkout holds as a restore point"
                .to_owned(),
            Self::Failed(said) => format!(
                "the write failed: {}",
                said.lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("")
            ),
        }
    }
}

/// The stale paths a refresh did not write, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftInPlace {
    pub paths: Vec<String>,
    pub why: LeftWhy,
}

impl LeftInPlace {
    /// What the paths still hold, and why: the subject of the line naming them.
    pub fn describe(&self, checkout: &Path) -> String {
        self.why.describe(checkout)
    }
}

/// What [`refresh_drift`] did in one checkout: what it replaced, the stale
/// paths it left as they stand, and a record of the refresh that could not be
/// written.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DriftRefresh {
    pub refreshed: Option<Refreshed>,
    pub left_in_place: Option<LeftInPlace>,
    pub unrecorded: Option<String>,
    /// Files both moved and edited, for which nothing in the checkout was
    /// written.
    pub held: Vec<String>,
}

impl DriftRefresh {
    /// The line naming what was left in place in the checkout at `dir`, after
    /// its label, with the route that clears it: `again`, the command that
    /// reads the checkout afresh, once nothing else is changing it.
    pub fn describe_left_in_place(
        &self,
        vcs: &dyn crate::vcs::Vcs,
        dir: &Path,
        again: &str,
    ) -> Option<String> {
        let left = self.left_in_place.as_ref()?;
        let route = match left.why {
            LeftWhy::Unresolved => format!(
                "resolve the conflicted paths `{}` lists, then run `{again}`",
                crate::vcs::spelled(vcs, crate::vcs::Action::ShowEdits)
                    .replace("<checkout>", &crate::workspace::quoted(dir))
            ),
            _ => format!("run `{again}`, which reads them afresh"),
        };
        Some(format!(
            "drift left in place ({}): these paths still hold the old tip's content, and \
             committing them would record the move's reverse; {route}: {}",
            left.describe(dir),
            left.paths.join(", ")
        ))
    }

    /// The line naming the files both moved and edited that held the whole
    /// checkout back, after its label, with the choices that clear it.
    pub fn describe_held(&self, checkout: &Path) -> Option<String> {
        if self.held.is_empty() {
            return None;
        }
        Some(format!(
            "drift held: these files were changed both by the branch's move and by an edit \
             here, so nothing in this checkout is refreshed; merge each edit onto the moved \
             tip with `{}`, or set the edits aside in a restore point with `{}`: {}",
            crate::consent_lines::merge_edited_drift(checkout),
            crate::consent_lines::set_aside_edited_drift(checkout),
            self.held.join(", ")
        ))
    }

    /// The line saying the refresh went unrecorded, after the checkout's label.
    pub fn describe_unrecorded(&self) -> Option<String> {
        self.unrecorded.as_ref().map(|said| {
            format!("the refresh was written but could not be recorded in the checkout: {said}")
        })
    }
}

/// Replace what `reading` found stale, writing only what a second reading,
/// taken immediately before, agrees on, each write made only where every path
/// in it still holds the moved-from tip's content; and, once nothing stale is
/// left, record that the checkout stands at its HEAD. The files are written
/// first and every index entry after them in one write, so a run stopped or
/// declined between the two leaves each path's index entry at the moved-from
/// tip, absent where that tip lacks the path, beside what HEAD puts on disk
/// there, which reads as drift again.
pub fn refresh_drift(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    reading: &DriftReading,
) -> Result<DriftRefresh, VcsError> {
    if let Some(finished) = finish_an_interrupted_bring_up(vcs, views, repo, reading)? {
        return Ok(finished);
    }
    let (Some(moved_from), Some(moved_to)) = (&reading.left, &reading.head) else {
        return Ok(DriftRefresh::default());
    };
    let held = reading.moved_and_edited();
    if !held.is_empty() {
        return Ok(DriftRefresh {
            held,
            ..DriftRefresh::default()
        });
    }
    if !reading.is_refreshable() {
        return Ok(DriftRefresh::default());
    }
    let stale: Vec<String> = reading
        .stale_files()
        .into_iter()
        .chain(reading.stale_records())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();
    let left_in_place = |why: LeftWhy| DriftRefresh {
        left_in_place: Some(LeftInPlace {
            paths: stale.clone(),
            why,
        }),
        ..DriftRefresh::default()
    };
    crate::test_pause::point("drift-read");
    let brought = views.bring_to(
        vcs,
        repo,
        crate::vcs::BringTo::BranchTip {
            edits: crate::vcs::EditsPolicy::Refuse,
        },
        None,
    );
    match brought {
        Ok(brought) => Ok(DriftRefresh {
            refreshed: Some(Refreshed {
                moved_from: moved_from.clone(),
                moved_to: moved_to.clone(),
                wrote: brought.wrote,
            }),
            ..DriftRefresh::default()
        }),
        Err(VcsError::Refused { refusal, .. }) => Ok(match refusal.why {
            crate::vcs::Why::EditsHeld(held)
                if held
                    .iter()
                    .all(|h| h.why == crate::vcs::HeldWhy::Unresolved) =>
            {
                left_in_place(LeftWhy::Unresolved)
            }
            crate::vcs::Why::EditsHeld(held)
                if held
                    .iter()
                    .any(|h| h.why == crate::vcs::HeldWhy::TakenInPart) =>
            {
                left_in_place(LeftWhy::Changed)
            }
            crate::vcs::Why::EditsHeld(held) => DriftRefresh {
                held: held.into_iter().map(|h| h.path).collect(),
                ..DriftRefresh::default()
            },
            crate::vcs::Why::Interrupted => {
                let interrupted = views
                    .checkout(vcs, repo)
                    .ok()
                    .and_then(|v| v.interrupted.clone());
                match interrupted {
                    Some(i) if i.operation == crate::vcs::Operation::SetAside => {
                        left_in_place(LeftWhy::SetAsideInterrupted)
                    }
                    i => left_in_place(LeftWhy::Failed(
                        i.and_then(|i| i.failed)
                            .map(|f| f.vcs_said)
                            .unwrap_or_default(),
                    )),
                }
            }
            _ => match views.head(vcs, repo)?.id() == moved_to {
                true => left_in_place(LeftWhy::Changed),
                false => left_in_place(LeftWhy::MovedAgain),
            },
        }),
        Err(e) if e.in_the_way().is_some() => Ok(left_in_place(LeftWhy::Changed)),
        Err(VcsError::Failed {
            detail, ran: true, ..
        }) => Ok(left_in_place(LeftWhy::Failed(detail))),
        Err(e) => Err(e),
    }
}

/// A keyless bring-up a kill or a failed step cut short in `repo` is
/// finished by the next refresh there, as its own: every path still at the
/// moved-from tip is written, and one holding anything else is left and
/// kept in a reported restore point.
fn finish_an_interrupted_bring_up(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    reading: &DriftReading,
) -> Result<Option<DriftRefresh>, VcsError> {
    let now = views.checkout(vcs, repo)?;
    let Some(interrupted) = &now.interrupted else {
        return Ok(None);
    };
    if interrupted.key.is_some() || interrupted.operation != crate::vcs::Operation::BringUp {
        return Ok(None);
    }
    let recovered = match views.recover(vcs, repo, crate::vcs::RecoverHow::Resolve) {
        Ok(recovered) => recovered,
        Err(VcsError::Refused { .. }) => {
            return Ok(Some(DriftRefresh {
                left_in_place: Some(LeftInPlace {
                    paths: reading.stale_files(),
                    why: LeftWhy::Unfinishable,
                }),
                ..DriftRefresh::default()
            }))
        }
        Err(e) => return Err(e),
    };
    let crate::vcs::Recovered::Finished { view, kept, .. } = recovered else {
        return Ok(Some(DriftRefresh::default()));
    };
    for backup in &kept {
        eprintln!(
            "rwv: {}: a refresh cut short there is finished; what it found changed is kept as \
             restore point {} (`rwv restore-point list`)",
            repo.display(),
            backup.backup().name
        );
    }
    let moved_to = view.on.commit().cloned();
    let moved_from = reading.left.clone();
    Ok(Some(DriftRefresh {
        refreshed: moved_from
            .zip(moved_to)
            .map(|(moved_from, moved_to)| Refreshed {
                moved_from,
                moved_to,
                wrote: reading
                    .stale_files()
                    .into_iter()
                    .chain(reading.stale_records())
                    .collect::<BTreeSet<String>>()
                    .into_iter()
                    .collect(),
            }),
        ..DriftRefresh::default()
    }))
}

/// Whether something other than a directory stands in place of one of
/// `path`'s leading directories under `repo`.
fn behind_non_directory(repo: &Path, path: &str) -> bool {
    let mut at = repo.to_path_buf();
    let components: Vec<&str> = path.split('/').collect();
    for component in &components[..components.len().saturating_sub(1)] {
        at.push(component);
        match std::fs::symlink_metadata(&at) {
            Err(_) => return false,
            Ok(meta) if !meta.is_dir() => return true,
            Ok(_) => {}
        }
    }
    false
}

/// What [`merge_edited_drift`] or [`carry_set_back`] did in one checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditedDriftMerge {
    /// No move of the checkout's branch under it is shown, so there is no
    /// tip it was at to merge from.
    NoMove,
    /// The checkout holds no file both moved and edited.
    NothingHeld,
    /// The edits were carried onto the branch, each carry with its restore point,
    /// or the chain stopped where `held` says.
    Carry {
        carries: Vec<crate::vcs::Carried>,
        held: Option<crate::vcs::Hold>,
        record: Option<crate::vcs::RecordKey>,
    },
    Carried {
        backup: Option<String>,
        moved_from: CommitId,
        moved_to: CommitId,
        clean: Vec<String>,
        took_incoming: Vec<String>,
        conflicted: Vec<String>,
        /// The set-aside restore point's name.
        set_aside: Option<String>,
        held: Vec<String>,
    },
}

/// The words naming `restore_point`, or that none was needed.
pub fn backup_named(backup: Option<&str>) -> String {
    match backup {
        Some(backup) => format!("restore point {backup} (`rwv restore-point list`)"),
        None => "no restore point, the checkout holding no edit to keep".to_owned(),
    }
}

impl EditedDriftMerge {
    /// The report line of a carried merge or set-aside, after the checkout's
    /// label.
    pub fn describe_carried(
        &self,
        vcs: &dyn crate::vcs::Vcs,
        dir: &Path,
        repo: &str,
    ) -> Option<String> {
        let Self::Carried {
            backup,
            moved_from,
            moved_to,
            clean,
            took_incoming,
            conflicted,
            set_aside,
            ..
        } = self
        else {
            return self.describe_carry(repo);
        };
        let mut said = String::new();
        if let Some(backup) = backup {
            said.push_str(&format!(
                "its working copy and the VCS's record of it are kept as restore point {backup} (`rwv restore-point list`); "
            ));
        }
        said.push_str(&format!(
            "its branch moved from {} to {} without its files, and the checkout now stands \
             at {}",
            moved_from.short(),
            moved_to.short(),
            moved_to.short()
        ));
        if !clean.is_empty() {
            said.push_str(&format!(
                "; these edits were merged onto {}'s content and stand as edits: {}",
                moved_to.short(),
                clean.join(", ")
            ));
        }
        let mut shown = Vec::new();
        if let Some(name) = set_aside {
            said.push_str(&format!(
                "; these files' edits were set aside as restore point {name}, so each holds {}'s \
                 content: {}",
                moved_to.short(),
                took_incoming.join(", ")
            ));
            shown.push((
                "\nthe set-aside edits merge back onto the checkout with:",
                format!("rwv restore-point restore {repo} {name} --merge"),
            ));
        }
        if set_aside.is_none() && !took_incoming.is_empty() {
            said.push_str(&format!(
                "; these files now hold {}'s content, a declared derived file's or one whose \
                 edit the move already made, and the version edited here is kept only in {}: {}",
                moved_to.short(),
                backup_named(backup.as_deref()),
                took_incoming.join(", ")
            ));
        }
        if !conflicted.is_empty() {
            said.push_str(&format!(
                "; these did not merge and are left conflicted, holding both versions: \
                 resolve each, then `{}`: {}",
                crate::vcs::spelled(vcs, crate::vcs::Action::MarkResolved(&["<paths>"]))
                    .replace("<checkout>", &crate::workspace::quoted(dir))
                    .replace("<paths>", &conflicted.join(" ")),
                conflicted.join(", ")
            ));
        }
        let mut headed = None;
        for (heading, line) in shown {
            if headed != Some(heading) {
                said.push_str(heading);
                headed = Some(heading);
            }
            said.push_str(&format!("\n    {line}"));
        }
        Some(said)
    }
}

impl EditedDriftMerge {
    /// The report of a carry: each carry with its restore point, its conflicts by
    /// kind, the versions kept only in a restore point, and the hold it stopped on.
    pub(crate) fn describe_carry(&self, repo: &str) -> Option<String> {
        let Self::Carry { carries, held, .. } = self else {
            return None;
        };
        let mut said = Vec::new();
        for carry in carries {
            let k = carry.backup.as_str();
            said.push(format!(
                "the edits were carried onto {} at {}; the files and next-commit versions as \
                 they stood are kept as restore point {k} (`rwv restore-point show {repo} {k}`; everything \
                 back with `rwv restore-point restore {repo} {k} --whole`)",
                carry.branch,
                carry.stands_on.short()
            ));
            for conflict in &carry.conflicts {
                let p = &conflict.path;
                let line = match &conflict.kind {
                    crate::vcs::ConflictKind::Nested => format!("choose the commit for {p}"),
                    crate::vcs::ConflictKind::DeletedByYou => format!(
                        "you deleted {p}; the incoming side changed it (to keep the deletion, \
                         remove it)"
                    ),
                    crate::vcs::ConflictKind::DeletedByIncoming => format!(
                        "the incoming side deleted {p}; you changed it; your version is the \
                         file, and it is also in restore point {k}"
                    ),
                    crate::vcs::ConflictKind::NextCommitOnly => format!(
                        "{p}: the next-commit version is in the conflict; taking the file drops \
                         it (it is also in restore point {k})"
                    ),
                    crate::vcs::ConflictKind::ChangedAfterStop => format!(
                        "{p} changed after the carry stopped, or was left part-written by the \
                         stop; left as a conflict between the carried version and the file as \
                         it stands, both kept{}",
                        carry
                            .finish_backup
                            .as_ref()
                            .map(|k2| format!(" (and in restore point {})", k2.as_str()))
                            .unwrap_or_default()
                    ),
                    crate::vcs::ConflictKind::Binary => {
                        format!("{p}: both sides changed it, and its content does not merge line by line")
                    }
                    crate::vcs::ConflictKind::DeletedBoth => {
                        format!("{p}: both sides removed it, one of them by renaming it")
                    }
                    crate::vcs::ConflictKind::AddedByYou => format!(
                        "{p}: this side added it where the incoming side renamed or removed what \
                         stood there"
                    ),
                    crate::vcs::ConflictKind::AddedByIncoming => format!(
                        "{p}: the incoming side added it where this side renamed or removed what \
                         stood there"
                    ),
                    crate::vcs::ConflictKind::Renamed => format!(
                        "{p}: one side renamed it and the other changed, renamed or removed it"
                    ),
                    crate::vcs::ConflictKind::KindChanged => {
                        format!("{p}: the two sides hold different kinds of thing there")
                    }
                    crate::vcs::ConflictKind::Content | crate::vcs::ConflictKind::AddedBoth => {
                        format!("{p} did not merge")
                    }
                };
                said.push(format!("{line}; resolve it, then mark it resolved"));
            }
            if let Some(words) =
                crate::vcs::said_beside(&carry.vcs_said).filter(|_| !carry.conflicts.is_empty())
            {
                said.push(format!(
                    "what the merge said: {}",
                    words.replace('\n', "\n    ")
                ));
            }
            for kept in &carry.kept_in_backup {
                let (version, flag) = match kept.version {
                    crate::vcs::Version::Working => ("working", ""),
                    crate::vcs::Version::NextCommit => ("next-commit", " --next-commit"),
                };
                let p = &kept.path;
                let conflicted = carry.conflicts.iter().any(|c| &c.path == p);
                said.push(format!(
                    "the {version} version of {p} is kept only in restore point {k}{}; it is shown \
                     by:\n    rwv restore-point show {repo} {k}{flag} -- {p}\nand brought back onto \
                     what stands{} by:\n    rwv restore-point restore {repo} {k} --merge{flag} -- {p}",
                    match kept.derived {
                        true =>
                            ", the branch regenerating this derived file; restoring brings \
                                 back the edited version as an edit",
                        false => "",
                    },
                    match conflicted {
                        true => ", once resolved,",
                        false => "",
                    },
                ));
            }
        }
        if let Some(hold) = held {
            let branch = carries
                .last()
                .map(|c| c.branch.to_string())
                .unwrap_or_default();
            said.push(match hold {
                crate::vcs::Hold::ConflictsBeforeMovingOn { to } => format!(
                    "{branch} moved again, to {}; resolve the conflicts, then run the same \
                     command to carry on",
                    to.short()
                ),
                crate::vcs::Hold::BranchGone => format!(
                    "{branch} no longer exists; create it at {}, then run the same command",
                    carries
                        .last()
                        .map(|c| c.stands_on.short())
                        .unwrap_or_default()
                ),
                crate::vcs::Hold::BranchElsewhere(other) => format!(
                    "{branch} is checked out in {}; take it out of there, then run the same \
                     command",
                    other.display()
                ),
                crate::vcs::Hold::SetBack => format!(
                    "the checkout stands set back, off {branch}; run the same command to carry \
                     its edits"
                ),
            });
        }
        Some(said.join("\n"))
    }
}

/// The edits standing over a moved branch, carried onto its tip under
/// `--merge-edited-drift`.
fn carry_drift(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
) -> Result<EditedDriftMerge, VcsError> {
    abandon_an_unfinishable_refresh(vcs, views, repo)?;
    let brought = views.bring_to(
        vcs,
        repo,
        crate::vcs::BringTo::BranchTip {
            edits: crate::vcs::EditsPolicy::Carry,
        },
        None,
    )?;
    Ok(carry_outcome(brought.edits, &brought.effect))
}

/// A keyless refresh cut short in `repo` whose branch has since moved
/// again can no longer finish; a carry or set-aside, which takes the whole
/// state along, abandons it first, printing the restore point that keeps what it
/// left. One that can still finish is finished.
fn abandon_an_unfinishable_refresh(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
) -> Result<(), VcsError> {
    let now = views.checkout(vcs, repo)?;
    let refresh = now
        .interrupted
        .as_ref()
        .is_some_and(|i| i.key.is_none() && i.operation == crate::vcs::Operation::BringUp);
    if !refresh {
        return Ok(());
    }
    let kept = match views.recover(vcs, repo, crate::vcs::RecoverHow::Resolve) {
        Ok(crate::vcs::Recovered::Finished { kept, .. }) => {
            for backup in &kept {
                eprintln!(
                    "rwv: {}: a refresh cut short there is finished; what it found changed is \
                     kept as restore point {} (`rwv restore-point list`)",
                    repo.display(),
                    backup.backup().name
                );
            }
            return Ok(());
        }
        Ok(_) => return Ok(()),
        Err(VcsError::Refused { refusal, .. }) if refusal.why == crate::vcs::Why::Moved => {
            match views.recover(vcs, repo, crate::vcs::RecoverHow::Abandon)? {
                crate::vcs::Recovered::Abandoned { kept, .. } => kept,
                _ => Vec::new(),
            }
        }
        Err(e) => return Err(e),
    };
    eprintln!(
        "rwv: {}: a refresh cut short there can no longer finish, its branch having moved \
         again, so it is abandoned; the whole state it left is kept as {}",
        repo.display(),
        match kept.is_empty() {
            true => "it stands".to_owned(),
            false => kept
                .iter()
                .map(|w| format!("restore point {}", w.backup().name))
                .collect::<Vec<_>>()
                .join(", "),
        }
    );
    Ok(())
}

pub(crate) fn carry_outcome(
    edits: crate::vcs::EditsOutcome,
    effect: &crate::vcs::Effect,
) -> EditedDriftMerge {
    let record = effect.record_kept().cloned();
    match edits {
        crate::vcs::EditsOutcome::Carried { carries, held } => EditedDriftMerge::Carry {
            carries,
            held,
            record,
        },
        crate::vcs::EditsOutcome::None | crate::vcs::EditsOutcome::SetAside { .. } => {
            EditedDriftMerge::NothingHeld
        }
    }
}

/// Carry each edit in a checkout whose branch moved under it onto the tip
/// it moved to: with `Merge`, the working copy and index are kept as a
/// restore point first, and the VCS merges the edits; with `SetAside`, the VCS sets
/// the edits to the files `reading` found both moved and edited aside. Both
/// first point the checkout at the tip its files hold, so the VCS sees the
/// edits alone; where it then refuses, the checkout stays there, set back.
pub fn merge_edited_drift(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    reading: &DriftReading,
    resolution: crate::vcs::EditResolution,
) -> Result<EditedDriftMerge, VcsError> {
    let Some(moved_from) = &reading.left else {
        return Ok(EditedDriftMerge::NoMove);
    };
    let held = reading.moved_and_edited();
    if held.is_empty() {
        return Ok(EditedDriftMerge::NothingHeld);
    }
    match resolution {
        crate::vcs::EditResolution::Merge => carry_drift(vcs, views, repo),
        crate::vcs::EditResolution::SetAside => {
            set_aside_drift(vcs, views, repo, moved_from, &held)
        }
    }
}

/// Set the edits on `held` aside in a restore point and bring the checkout to its
/// branch's tip.
fn set_aside_drift(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    moved_from: &CommitId,
    held: &[String],
) -> Result<EditedDriftMerge, VcsError> {
    abandon_an_unfinishable_refresh(vcs, views, repo)?;
    let brought = views.bring_to(
        vcs,
        repo,
        crate::vcs::BringTo::BranchTip {
            edits: crate::vcs::EditsPolicy::SetAside,
        },
        None,
    )?;
    let set_aside = match &brought.edits {
        crate::vcs::EditsOutcome::SetAside { backup } => Some(backup.as_str().to_owned()),
        _ => None,
    };
    Ok(EditedDriftMerge::Carried {
        backup: None,
        moved_from: moved_from.clone(),
        moved_to: brought
            .view
            .on
            .commit()
            .cloned()
            .unwrap_or_else(|| moved_from.clone()),
        clean: Vec::new(),
        took_incoming: held.to_vec(),
        conflicted: Vec::new(),
        set_aside,
        held: held.to_vec(),
    })
}

/// A keyless set-aside a kill cut short in `repo`, finished by the flag that
/// starts one: `None` where none stands there.
pub(crate) fn finish_an_interrupted_set_aside(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
) -> Option<Result<EditedDriftMerge, VcsError>> {
    let now = views.checkout(vcs, repo).ok()?;
    let interrupted = now.interrupted.as_ref()?;
    if interrupted.key.is_some() || interrupted.operation != crate::vcs::Operation::SetAside {
        return None;
    }
    let from = match &now.standing {
        crate::vcs::Standing::Behind { files_at } => files_at.clone(),
        _ => now.on.commit().cloned()?,
    };
    Some(
        views
            .recover(vcs, repo, crate::vcs::RecoverHow::Resolve)
            .and_then(|recovered| {
                let crate::vcs::Recovered::Finished { view, outcome, .. } = recovered else {
                    return Err(VcsError::Refused {
                        repo: repo.to_path_buf(),
                        refusal: Box::new(crate::vcs::Refusal {
                            why: crate::vcs::Why::Moved,
                            now: None,
                            effect: None,
                        }),
                    });
                };
                let set_aside = match outcome {
                    Some(crate::vcs::EditsOutcome::SetAside { backup }) => {
                        Some(backup.as_str().to_owned())
                    }
                    _ => None,
                };
                Ok(EditedDriftMerge::Carried {
                    backup: None,
                    moved_from: from.clone(),
                    moved_to: view.on.commit().cloned().unwrap_or(from),
                    clean: Vec::new(),
                    took_incoming: Vec::new(),
                    conflicted: Vec::new(),
                    set_aside,
                    held: Vec::new(),
                })
            }),
    )
}

/// [`merge_edited_drift`] resumed in a checkout left set back: every edit
/// standing there is carried, or set aside, onto wherever the branch is now.
pub fn carry_set_back(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    repo: &Path,
    back: &crate::vcs::SetBack,
    resolution: crate::vcs::EditResolution,
) -> Result<EditedDriftMerge, VcsError> {
    match resolution {
        crate::vcs::EditResolution::Merge => carry_drift(vcs, views, repo),
        crate::vcs::EditResolution::SetAside => {
            let edits = views.checkout(vcs, repo)?.tracked_paths();
            set_aside_drift(vcs, views, repo, &back.at, &edits)
        }
    }
}

/// `dir`'s edits, judged: an operation in progress is the state whether or
/// not it left files dirty, since only its own continue or abort ends it;
/// otherwise `dirty`'s files, when there are any. `elsewhere` is the
/// workspace `dir` is in when the verb runs in another.
pub fn judge_edits(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
    dirty: Vec<String>,
    elsewhere: Option<&Path>,
) -> Option<Judged> {
    judge_edits_settling(vcs, views, repo, dir, dirty, elsewhere, true)
}

/// [`judge_edits`], with any drift judged as the dirt it looks like and
/// nothing refreshed, for a landing that settles drift itself.
pub fn judge_edits_as_found(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
    dirty: Vec<String>,
    elsewhere: Option<&Path>,
) -> Option<Judged> {
    judge_edits_settling(vcs, views, repo, dir, dirty, elsewhere, false)
}

fn judge_edits_settling(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
    dirty: Vec<String>,
    elsewhere: Option<&Path>,
    settle: bool,
) -> Option<Judged> {
    let mut judging = match views.mid_operation(vcs, dir) {
        Some(op) => {
            let said = views.checkout(vcs, dir).ok().and_then(|view| {
                view.stopped
                    .as_ref()
                    .and_then(|s| crate::vcs::said_beside(&s.vcs_said))
            });
            State::EditsMidOperation.of(repo).subject(match said {
                Some(said) => format!("{}; the VCS said: {said}", op.operation()),
                None => op.operation().to_string(),
            })
        }
        None if crate::vcs::carry_interrupted(vcs, views, dir) => {
            interrupted_carry(vcs, views, repo, dir)
        }
        None => match crate::vcs::set_back_in(vcs, views, dir) {
            Ok(Some(back)) => set_back(vcs, views, repo, dir, &back, None, None),
            _ if dirty.is_empty() => return None,
            _ if settle => dirty_beside_drift(vcs, views, repo, dir, dirty)?,
            _ => self::dirty(vcs, views, repo, dir, dirty),
        },
    };
    if let Some(workspace) = elsewhere {
        judging = judging.elsewhere(workspace);
    }
    Some(judging.checkout(dir).judge(vcs))
}

/// `dir`'s uncommitted `files`, judged by what else the checkout holds,
/// since no commit clears any of these: a merge of edits onto a moved tip
/// left set back, conflicted files, or files both a move of its branch
/// under it and an edit here changed. Otherwise `dirty`, listing `files`.
pub fn dirty(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
    files: Vec<String>,
) -> Judging {
    if crate::vcs::carry_interrupted(vcs, views, dir) {
        return interrupted_carry(vcs, views, repo, dir);
    }
    if let Ok(Some(back)) = crate::vcs::set_back_in(vcs, views, dir) {
        return set_back(vcs, views, repo, dir, &back, None, None);
    }
    if let Ok(conflicted) = views.checkout(vcs, dir).map(|view| view.unresolved_paths()) {
        if !conflicted.is_empty() {
            return unresolved(repo, conflicted);
        }
    }
    if let Ok(reading) = read_drift(vcs, views, dir) {
        if !reading.moved_and_edited().is_empty() {
            return held(vcs, views, repo, dir, &reading);
        }
    }
    let behind = submodules_behind(vcs, views, dir);
    if !files.is_empty() && files.iter().all(|file| behind.contains(file)) {
        return State::EditsSubmoduleBehind
            .of(repo)
            .bind_list("<paths>", &files)
            .listing(files);
    }
    let tracked = views
        .checkout(vcs, dir)
        .map(|view| view.tracked_paths())
        .unwrap_or_default();
    let reference = crate::settle::Listing::of(dir).is_reference();
    let mut judging = State::EditsDirty.of(&repo);
    if reference {
        judging = judging.bind("<m>", &repo);
    }
    judging = judging
        .reference_files(reference)
        .untracked_files(files.iter().any(|file| !tracked.contains(file)));
    judging.listing(files)
}

/// The paths of `dir`'s submodules whose checkout stands at a commit other
/// than the one `dir` records and holds no edits of its own.
fn submodules_behind(vcs: &dyn Vcs, views: &crate::views::Views, dir: &Path) -> Vec<String> {
    let Ok(store) = views.store_handle(vcs, dir) else {
        return Vec::new();
    };
    let Some(nested) = store.nested() else {
        return Vec::new();
    };
    nested
        .recorded(dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|submodule| {
            let checkout = dir.join(&submodule.path);
            views.handle(vcs, &checkout).is_ok()
                && views
                    .head(vcs, &checkout)
                    .is_ok_and(|head| *head.id() != submodule.commit)
                && views
                    .checkout(vcs, &checkout)
                    .map(|view| view.reported_paths())
                    .is_ok_and(|edits| edits.is_empty())
        })
        .map(|submodule| submodule.path)
        .collect()
}

/// [`dirty`] for a verb about to refuse on or write to `dir`: drift its
/// branch's move left there is refreshed first, replacing only what still
/// holds the old tip's content, and what is left of `files` is judged; none
/// when nothing is. A refresh left in place is judged as that, whose one
/// choice reads the checkout afresh.
pub fn dirty_beside_drift(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
    files: Vec<String>,
) -> Option<Judging> {
    let repo = repo.to_string();
    let held = crate::vcs::carry_holds(vcs, views, dir)
        || views
            .checkout(vcs, dir)
            .map(|view| view.unresolved_paths())
            .is_ok_and(|u| !u.is_empty());
    let reading = match read_drift(vcs, views, dir) {
        Ok(reading) if !held && reading.moved_and_edited().is_empty() => reading,
        Err(e) if !held && views.handle(vcs, dir).is_ok() => {
            return Some(drift_unread(vcs, views, repo, dir, &e))
        }
        _ => return Some(dirty(vcs, views, repo, dir, files)),
    };
    if !reading.is_refreshable() {
        return (!files.is_empty()).then(|| dirty(vcs, views, repo, dir, files));
    }
    let outcome = match refresh_drift(vcs, views, dir, &reading) {
        Ok(outcome) => outcome,
        Err(e) => DriftRefresh {
            left_in_place: Some(LeftInPlace {
                paths: reading
                    .stale_files()
                    .into_iter()
                    .chain(reading.stale_records())
                    .collect(),
                why: LeftWhy::Failed(format!("{e:#}")),
            }),
            ..DriftRefresh::default()
        },
    };
    if let Some(refreshed) = &outcome.refreshed {
        eprintln!("rwv: {repo}: {}", refreshed.describe());
    }
    if let Some(unrecorded) = outcome.describe_unrecorded() {
        eprintln!("warning: rwv: {repo}: {unrecorded}");
    }
    if let Some(left) = &outcome.left_in_place {
        return Some(
            State::EditsDriftLeftInPlace
                .of(repo)
                .subject(left.describe(dir))
                .listing(&left.paths)
                .only_forms(&[Form::DriftRefreshAgain]),
        );
    }
    if !outcome.held.is_empty() {
        return Some(dirty(vcs, views, repo, dir, files));
    }
    let left: Vec<String> = files
        .into_iter()
        .filter(|file| {
            !outcome
                .refreshed
                .as_ref()
                .is_some_and(|refreshed| refreshed.replaced(file))
        })
        .collect();
    (!left.is_empty()).then(|| dirty(vcs, views, repo, dir, left))
}

/// `dir` given [`dirty_beside_drift`]'s judgment before a verb reads, stages,
/// commits or moves anything there: drift its branch's move left is refreshed,
/// and the checkout is held where that move's content cannot be told from what
/// the verb would carry or commit, or where a file is conflicted. Edits of the
/// operator's own are the verb's to handle.
pub fn drift_held(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
) -> Option<Judging> {
    if !views.handle(vcs, dir).is_ok() || views.head(vcs, dir).is_err() {
        return None;
    }
    let files = views
        .checkout(vcs, dir)
        .map(|view| view.tracked_paths())
        .unwrap_or_default();
    dirty_beside_drift(vcs, views, repo, dir, files).filter(|judging| {
        matches!(
            judging.judged_state(),
            State::EditsMovedAndEdited
                | State::EditsDriftLeftInPlace
                | State::EditsSetBack
                | State::EditsUnresolved
        )
    })
}

/// [`drift_held`] for the project repo at `dir`, refused.
pub fn settle_project_drift(
    views: &crate::views::Views,
    project: &crate::manifest::ProjectName,
    dir: &Path,
) -> anyhow::Result<()> {
    let vcs = crate::vcs::project_vcs();
    let repo = crate::workspace::project_rel_path(project);
    let Some(judging) = drift_held(vcs.as_ref(), views, &repo, dir) else {
        return Ok(());
    };
    let mut report = Report::default();
    report.add(judging.project_repo().checkout(dir).judge(vcs.as_ref()));
    report.into_result()
}

/// A checkout whose drift could not be read: nothing it holds is judged an
/// edit, since any of it may be the move's reverse, so the one choice is a
/// set-aside, which keeps every difference without recording any. The VCS
/// refuses to set aside a path marked to be added with no content, so those
/// are unmarked first.
pub fn drift_unread(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
    e: &crate::cause::Cause,
) -> Judging {
    let judging = State::EditsDriftLeftInPlace
        .of(repo)
        .subject(format!("its drift could not be read: {e:#}"));
    let take = matches!(e, crate::cause::Cause::Unrecorded { .. });
    let marked = marked_to_add(vcs, views, dir);
    if marked.is_empty() {
        return match take {
            true => judging.only_forms(&[Form::StashUnreadDrift, Form::TakeFilesAsEdits]),
            false => judging.only_forms(&[Form::StashUnreadDrift]),
        };
    }
    let judging = judging.listing(&marked).bind_list("<paths>", &marked);
    match take {
        true => judging.only_forms(&[Form::UnmarkThenStashUnreadDrift, Form::TakeFilesAsEdits]),
        false => judging.only_forms(&[Form::UnmarkThenStashUnreadDrift]),
    }
}

/// The paths `dir`'s index marks to be added with no content recorded.
pub fn marked_to_add(vcs: &dyn Vcs, views: &crate::views::Views, dir: &Path) -> Vec<String> {
    views
        .checkout(vcs, dir)
        .map(|view| view.marked_to_add())
        .unwrap_or_default()
}

/// Edits beside drift a verb refuses before refreshing: each listed, with
/// the refresh as the one choice, after which they are judged as edits.
pub fn edits_beside_unrefreshed_drift(
    repo: impl fmt::Display,
    reading: &DriftReading,
    edits: &[String],
) -> Judging {
    State::EditsDriftLeftInPlace
        .of(repo)
        .subject(format!(
            "{}; it is not refreshed before this refusal, so these edits beside it get no \
             choice of their own until it is",
            reading.moved()
        ))
        .listing(edits)
        .only_forms(&[Form::DriftRefreshAgain])
}

fn unresolved(repo: impl fmt::Display, conflicted: Vec<String>) -> Judging {
    State::EditsUnresolved
        .of(repo)
        .bind_list("<paths>", &conflicted)
        .listing(conflicted)
}

/// The project repo's `rwv.toml`, judged `unresolved` while a check's stop
/// at it stands in the operation record.
pub fn judge_settle_stop(vcs: &dyn Vcs, repo: impl fmt::Display, dir: &Path) -> Judged {
    unresolved(repo, vec![crate::manifest::Manifest::FILE_NAME.to_owned()])
        .checkout(dir)
        .judge(vcs)
}

/// `dir`'s conflicted files, judged `unresolved` whatever else it holds.
pub fn judge_unresolved(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
    elsewhere: Option<&Path>,
) -> Judged {
    let mut judging = unresolved(
        repo,
        views
            .checkout(vcs, dir)
            .map(|view| view.unresolved_paths())
            .unwrap_or_default(),
    );
    if let Some(workspace) = elsewhere {
        judging = judging.elsewhere(workspace);
    }
    judging.checkout(dir).judge(vcs)
}

/// A checkout holding files both its branch's move and an edit changed,
/// listed, whose merge is not refused by what stands above them.
pub fn moved_and_edited(repo: impl fmt::Display) -> Judging {
    State::EditsMovedAndEdited.of(repo).without(&[
        ChoiceId::ReplaceThenMerge,
        ChoiceId::CompareMarked,
        ChoiceId::CompareSkipped,
        ChoiceId::ClearRefusalThenMerge,
    ])
}

/// `dir`'s files both moved and edited, as `reading` found them, judged.
/// Where the VCS does not compare some of them, so no restore point would keep
/// them, the choices are those that have it compare them.
pub fn held(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
    reading: &DriftReading,
) -> Judging {
    let held = reading.moved_and_edited();
    let judging = State::EditsMovedAndEdited
        .of(repo)
        .subject(reading.moved())
        .listing(&held);
    if !reading.in_the_way(dir).is_empty() {
        return judging.only_forms(&[Form::ReplaceThenMerge]);
    }
    let uncompared = match views.uncompared(vcs, dir, &held) {
        Ok(uncompared) => uncompared,
        Err(e) => {
            return judging
                .subject(format!(
                    "{}; the files the VCS does not compare could not be listed, so no \
                     restore point is known to keep them: {e:#}",
                    reading.moved()
                ))
                .only_forms(&[Form::ClearRefusalThenMerge])
        }
    };
    if uncompared.is_empty() {
        return judging.without(&[
            ChoiceId::ReplaceThenMerge,
            ChoiceId::CompareMarked,
            ChoiceId::CompareSkipped,
            ChoiceId::ClearRefusalThenMerge,
        ]);
    }
    let mut forms = Vec::new();
    let mut judging = judging;
    if !uncompared.ignored.is_empty() {
        judging = judging.subject(format!(
            "{}; ignored files no restore point keeps stand where the moved tip puts its own: {}",
            reading.moved(),
            uncompared.ignored.join(", ")
        ));
        forms.push(Form::ReplaceThenMerge);
    }
    if !uncompared.assumed.is_empty() {
        forms.push(Form::CompareMarked);
    }
    if !uncompared.skipped.is_empty() {
        forms.push(Form::CompareSkipped);
    }
    judging
        .bind_list("<assumed>", &uncompared.assumed)
        .bind_list("<skipped>", &uncompared.skipped)
        .only_forms(&forms)
}

/// A restore point kept before a merge of edits, and its tip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptBackup {
    pub name: String,
    pub tip: String,
}

/// A checkout the merge or set-aside of edits left set back, judged: its
/// edits listed, and the choices that carry them on from what stands there.
/// `refused` is the VCS's own account of the step it refused.
/// An interrupted carry in `dir`, named by its restore point and the step that
/// failed, if one did.
pub fn interrupted_carry(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
) -> Judging {
    let backup = crate::vcs::carry_backup_in(vcs, views, dir)
        .ok()
        .flatten()
        .map(|b| b.as_str().to_owned())
        .unwrap_or_default();
    let failed = views
        .checkout(vcs, dir)
        .ok()
        .and_then(|view| view.interrupted.clone())
        .and_then(|i| i.failed);
    let mut subject = format!("the carry's restore point is {backup}");
    if let Some(failed) = failed {
        let said: Vec<&str> = failed
            .vcs_said
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        subject.push_str(&format!(
            "; a step failed, the VCS said: {}",
            said.join(" ")
        ));
    }
    let repo = repo.to_string();
    State::EditsCarryInterrupted
        .of(&repo)
        .subject(subject)
        .bind("<m>", &repo)
        .bind("<restore-point>", &backup)
}

pub fn set_back(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
    back: &crate::vcs::SetBack,
    refused: Option<&str>,
    backup: Option<&KeptBackup>,
) -> Judging {
    let repo_name = repo.to_string();
    let mut subject = format!(
        "pointed at {}, the tip its files hold, off branch {}",
        back.at.short(),
        back.branch
    );
    if let Some(backup) = backup {
        subject.push_str(&format!(
            "; the edits are kept as {}",
            backup_named(Some(&backup.name))
        ));
    }
    if let Some(said) = refused {
        let said: Vec<&str> = said
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        subject.push_str(&format!("; the VCS refused: {}", said.join(" ")));
    }
    let gone = !views
        .store(vcs, dir)
        .map(|view| view.resolved_tip(&crate::vcs::RawRefName::new(back.branch.clone())))
        .is_ok_and(|tip| tip.is_some());
    let elsewhere: Vec<PathBuf> = views
        .store(vcs, dir)
        .map(|view| view.holders(&crate::vcs::RawRefName::new(back.branch.clone())))
        .unwrap_or_default()
        .into_iter()
        .filter(|other| {
            crate::path_spelling::CanonicalPath::of(other)
                != crate::path_spelling::CanonicalPath::of(dir)
        })
        .collect();
    if gone {
        subject.push_str(&format!("; branch {} no longer exists", back.branch));
    }
    if let Some(other) = elsewhere.first() {
        subject.push_str(&format!(
            "; branch {} is checked out at {}",
            back.branch,
            other.display()
        ));
    }
    let lock = views
        .checkout(vcs, dir)
        .ok()
        .and_then(|view| view.busy.as_ref()?.mark.clone());
    if let Some(lock) = &lock {
        if refused.is_none() {
            subject.push_str(&format!(
                "; the VCS's record of the checkout is locked by {}",
                lock.display()
            ));
        }
    }
    let mut edits: Vec<String> = views
        .checkout(vcs, dir)
        .map(|view| view.tracked_paths())
        .unwrap_or_default();
    edits.sort();
    edits.dedup();
    let staged = views
        .checkout(vcs, dir)
        .map(|view| view.marked_for_next_commit())
        .unwrap_or_default();
    let all_kept = set_asides_against(vcs, views, dir, back).unwrap_or_default();
    if !all_kept.is_empty() {
        subject.push_str(&format!(
            "; edits set aside here are kept as {}",
            all_kept
                .iter()
                .map(|b| b.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let kept = all_kept.last();
    let carried = match gone {
        true => Ok(crate::vcs::UncomparedPaths::default()),
        false => carried_over(vcs, views, dir, back, &edits),
    };
    if let Ok(uncompared) = &carried {
        if !uncompared.ignored.is_empty() {
            subject.push_str(&format!(
                "; ignored files no restore point keeps stand where the branch's tip puts its own: {}",
                uncompared.ignored.join(", ")
            ));
        }
    }
    if let Err(e) = &carried {
        subject.push_str(&format!(
            "; the files the VCS does not compare could not be listed, so no restore point is known \
             to keep them: {e:#}"
        ));
    }
    let judging = State::EditsSetBack
        .of(&repo_name)
        .subject(subject)
        .listing(&edits)
        .bind("<m>", &repo_name)
        .bind("<set-aside>", kept.map(|b| b.as_str()).unwrap_or_default());
    let forms = |first: &[Form]| -> Vec<Form> {
        first
            .iter()
            .copied()
            .chain(kept.map(|_| Form::TakeBackSetAside))
            .collect()
    };
    if lock.is_some() {
        return judging.only_forms(&forms(&[Form::RemoveLockThenMerge]));
    }
    if !staged.is_empty() {
        return judging
            .bind_list("<paths>", &staged)
            .only_forms(&forms(&[Form::UnstageThenMerge]));
    }
    match carried {
        Err(_) => return judging.only_forms(&forms(&[Form::ClearRefusalThenMerge])),
        Ok(uncompared) if !uncompared.is_empty() => {
            let mut held = Vec::new();
            if !uncompared.ignored.is_empty() {
                held.push(Form::ReplaceThenMerge);
            }
            if !uncompared.assumed.is_empty() {
                held.push(Form::CompareMarked);
            }
            if !uncompared.skipped.is_empty() {
                held.push(Form::CompareSkipped);
            }
            return judging
                .listing(uncompared.ignored.iter().filter(|p| !edits.contains(p)))
                .bind_list("<assumed>", &uncompared.assumed)
                .bind_list("<skipped>", &uncompared.skipped)
                .only_forms(&forms(&held));
        }
        Ok(_) => {}
    }
    if gone {
        return judging.only_forms(&forms(&[Form::RecreateBranchThenMerge]));
    }
    if !elsewhere.is_empty() {
        return judging.only_forms(&forms(&[Form::FreeBranchThenMerge]));
    }
    match refused {
        Some(_) => judging.only_forms(&forms(&[Form::ClearRefusalThenMerge])),
        None => judging.only_forms(&forms(&[Form::MergeEditedDrift, Form::SetEditsAside])),
    }
}

/// The set-aside restore points of `back`'s branch made against the tip its files
/// hold, oldest first.
fn set_asides_against(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    back: &crate::vcs::SetBack,
) -> Result<Vec<crate::vcs::BackupName>, crate::vcs::VcsError> {
    let store = views.store_handle(vcs, dir)?;
    let history = store.history();
    let mut kept = Vec::new();
    for backup in views.store(vcs, dir)?.kept.backups.iter().cloned() {
        let ours = backup.mark == Some(crate::vcs::RestorePointMark::SetAside)
            && backup.source
                == crate::vcs::BackupSource::Branch(crate::vcs::RawRefName::new(
                    back.branch.clone(),
                ));
        if !ours {
            continue;
        }
        let made_on = history
            .commit(backup.tip.id())?
            .and_then(|c| c.parents.first().cloned());
        if made_on.as_ref() == Some(&back.at) {
            kept.push(backup.name);
        }
    }
    Ok(kept)
}

/// Of the paths a rerun from `back` writes, those the VCS does not compare
/// with what it records, so no restore point would keep them: each the branch's
/// tip changes from the tip the files hold, and each edit standing there.
pub fn carried_over(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    back: &crate::vcs::SetBack,
    edits: &[String],
) -> anyhow::Result<crate::vcs::UncomparedPaths> {
    let tip = views
        .store(vcs, dir)
        .map(|view| view.resolved_tip(&crate::vcs::RawRefName::new(back.branch.clone())))?
        .ok_or_else(|| crate::refusal::revision_not_found(dir, &back.branch))?;
    let mut paths = views
        .store_handle(vcs, dir)?
        .history()
        .changed_paths(&back.at, tip.id())?;
    paths.extend(edits.iter().cloned());
    paths.sort();
    paths.dedup();
    Ok(views.uncompared(vcs, dir, &paths)?)
}
