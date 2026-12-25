//! What a checkout holds beyond the commit it stands on: the operator's edits,
//! the drift a move of its branch left there, and an operation stopped in it;
//! and whether that holds back a verb about to move it.

use crate::diagnosis::{ChoiceId, Form, Judged, Judging, Report, Repositories, State};
use crate::vcs::{
    CheckoutView, CommitId, Edit, Held, Holds, LeftBehind, NestedStanding, PathStanding, SetBack,
    Vcs, VcsError,
};
use crate::views::Views;
use schemars::JsonSchema;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
    /// Where the next write there first brings the checkout, its edits along,
    /// as [`CheckoutView::waits`] reads.
    pub waits: Option<crate::vcs::On>,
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

    /// The paths a refresh replaces, sorted.
    fn stale(&self) -> Vec<String> {
        self.stale_files()
            .into_iter()
            .chain(self.stale_records())
            .collect::<BTreeSet<String>>()
            .into_iter()
            .collect()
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
                    && (!p.compared
                        || !p.in_the_way.is_empty()
                        || behind_non_directory(repo, &p.path))
            })
            .map(|(p, _)| p.path.clone())
            .collect()
    }

    /// What the operator is to move away before anything in the checkout is
    /// refreshed, where the VCS names it.
    fn to_move_away(&self) -> Vec<String> {
        let named = self.paths.iter().flat_map(|(p, _)| &p.in_the_way);
        named
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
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
        if let Some(moved) = self.moved_under() {
            return moved.to_string();
        }
        let what = match &self.waits {
            None => return String::new(),
            Some(crate::vcs::On::Detached { .. }) => "what it stands on",
            Some(crate::vcs::On::Branch { .. }) => "its branch",
        };
        format!(
            "{what} moved without its files from {}, where they stand, to {}",
            self.left.as_ref().map(CommitId::short).unwrap_or_default(),
            self.head.as_ref().map(CommitId::short).unwrap_or_default()
        )
    }

    /// What a verb that writes nothing says of drift a refresh would replace.
    pub fn waits_in(&self, checkout: &Path) -> String {
        let (at, moved) = (checkout.display(), self.moved());
        let fix = crate::workspace::rwv_line_for(checkout, "doctor --fix");
        let in_the_way = self.to_move_away();
        if !in_the_way.is_empty() {
            return format!("{at}: {moved}; {}", move_away(&in_the_way, &fix));
        }
        format!(
            "{at}: {moved}; its files still stand on the old one, which counts as no edit; \
             `{fix}` brings them along, as does the next verb that writes there"
        )
    }

    pub fn is_refreshable(&self) -> bool {
        self.waits.is_some()
            || self
                .paths
                .iter()
                .any(|(_, d)| matches!(d, PathDrift::Stale | PathDrift::StaleRecord))
    }

    pub fn is_drifted(&self) -> bool {
        self.is_refreshable() || !self.moved_and_edited().is_empty()
    }

    /// Whether what is recorded for the next commit at `path`, which an edit
    /// also changed, is only what the move left there.
    pub fn left_recorded(&self, path: &str) -> bool {
        self.paths
            .iter()
            .any(|(p, _)| p.path == path && p.moved && p.index == Holds::Head)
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

/// What a checkout whose branch moved without its files waits for, and then
/// what brings them.
fn move_away(in_the_way: &[String], then: &str) -> String {
    format!(
        "none of its files are brought along while these stand where the move puts its own: {}; \
         move them out of the way, then run `{then}`",
        in_the_way.join(", ")
    )
}

/// Where `view`'s branch moved from, when it moved under the checkout:
/// forward, or to a commit that does not contain where the files stood. A
/// checkout on no branch is not behind.
pub(crate) fn left_behind(
    vcs: &dyn Vcs,
    views: &Views,
    repo: &Path,
    view: &CheckoutView,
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

/// A checkout the next write there first brings to `to`: what still holds the
/// old commit's content comes along with it, and all else is an edit, read as
/// it will stand then.
fn waiting(view: &CheckoutView, to: &crate::vcs::On) -> Result<DriftReading, VcsError> {
    let left = match &view.standing {
        crate::vcs::Standing::Behind { files_at } => Some(files_at.clone()),
        _ => view.on.commit().cloned(),
    };
    let paths = view
        .path_standings(true)?
        .into_iter()
        .filter(|path| (path.index, path.file) != (Holds::Head, Holds::Head))
        .map(|mut path| {
            if !path.in_the_way.is_empty() {
                return (path, PathDrift::MovedAndEdited);
            }
            if path.moved && path.index == Holds::LeftTip {
                if path.file == Holds::LeftTip {
                    return (path, PathDrift::Stale);
                }
                path.index = Holds::Head;
            }
            (path, PathDrift::Edited)
        })
        .collect();
    Ok(DriftReading {
        left,
        head: to.commit().cloned(),
        commits: None,
        paths,
        waits: Some(to.clone()),
    })
}

/// What the checkout at `dir` waits on, for a verb that writes nothing there
/// and shows no more of it.
pub(crate) fn what_waits(dir: &Path, view: &CheckoutView) -> Option<String> {
    let to = view.waits.as_ref()?;
    Some(match &view.interrupted {
        Some(left) => {
            let restore = left.restoring.as_ref();
            let restore = restore.map(|name| format!(" (a restore of restore point {name})"));
            format!(
                "{}: an rwv write{} was cut short there; {}",
                dir.display(),
                restore.unwrap_or_default(),
                match left.put_back {
                    true => "the next verb that writes there puts it back first",
                    false => "the next verb that writes there finishes it first",
                }
            )
        }
        None => waiting(view, to).unwrap_or_default().waits_in(dir),
    })
}

/// Read `repo`'s checkout and classify each path of it that differs: where its
/// branch moved from, when it moved under it, and each differing path classified against that.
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
    vcs: &dyn Vcs,
    views: &Views,
    repo: &Path,
) -> Result<DriftReading, crate::cause::Cause> {
    let view = views.checkout(vcs, repo)?;
    drift_in(vcs, views, repo, &view)
}

/// [`read_drift`] of `view`, `repo`'s checkout as already read: its error is
/// never that the checkout did not read.
fn drift_in(
    vcs: &dyn Vcs,
    views: &Views,
    repo: &Path,
    view: &CheckoutView,
) -> Result<DriftReading, crate::cause::Cause> {
    if let Some(to) = &view.waits {
        let mut reading = waiting(view, to)?;
        if let (Some(left), Some(head)) = (&reading.left, &reading.head) {
            let store = views.store_handle(vcs, repo)?;
            if store.history().is_ancestor(left, head)? {
                reading.commits = Some(store.history().ahead_behind(left, head)?.0);
            }
        }
        return Ok(reading);
    }
    // Refreshing an index entry ends a merge, cherry-pick or revert in
    // progress, so a checkout stopped in one has no drift to refresh.
    let behind = match view.stopped {
        Some(_) => LeftBehind::No,
        None => left_behind(vcs, views, repo, view)?,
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
        waits: None,
    })
}

/// The edits `view`, read of the checkout at `dir`, reports, but those that only
/// say its branch moved under it: a commit already has their content.
pub(crate) fn edits_beside_drift(vcs: &dyn Vcs, dir: &Path, view: &CheckoutView) -> Vec<Edit> {
    let drift = drift_in(vcs, &Views::new(), dir, view);
    less_drift(view, &drift)
}

fn less_drift(view: &CheckoutView, drift: &Result<DriftReading, crate::cause::Cause>) -> Vec<Edit> {
    view.reported()
        .filter(|edit| !drift.as_ref().is_ok_and(|d| d.refreshes(&edit.path)))
        .cloned()
        .collect()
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
    /// What stands in the way of the files the refresh would write, where the
    /// VCS names it.
    pub in_the_way: Vec<String>,
}

impl DriftRefresh {
    fn left(reading: &DriftReading, why: LeftWhy) -> Self {
        Self {
            left_in_place: Some(LeftInPlace {
                paths: reading.stale(),
                why,
            }),
            ..Self::default()
        }
    }

    /// Whether it says why nothing was refreshed.
    pub fn is_held_back(&self) -> bool {
        self.left_in_place.is_some() || !self.held.is_empty()
    }

    /// The line naming what was left in place in the checkout at `dir`, after
    /// its label, with the route that clears it: `again`, the command that
    /// reads the checkout afresh, once nothing else is changing it.
    pub fn describe_left_in_place(&self, vcs: &dyn Vcs, dir: &Path, again: &str) -> Option<String> {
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
        if !self.in_the_way.is_empty() {
            let fix = crate::workspace::rwv_line_for(checkout, "doctor --fix");
            return Some(format!("drift held: {}", move_away(&self.in_the_way, &fix)));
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
    vcs: &dyn Vcs,
    views: &Views,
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
            in_the_way: reading.to_move_away(),
            ..DriftRefresh::default()
        });
    }
    if !reading.is_refreshable() {
        return Ok(DriftRefresh::default());
    }
    let left_in_place = |why: LeftWhy| DriftRefresh::left(reading, why);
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
                in_the_way: held
                    .iter()
                    .filter(|h| h.is_in_the_way())
                    .filter(|h| repo.join(&h.path).symlink_metadata().is_ok())
                    .map(Held::to_string)
                    .collect(),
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
    vcs: &dyn Vcs,
    views: &Views,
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
                wrote: reading.stale(),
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
    pub fn describe_carried(&self, vcs: &dyn Vcs, dir: &Path, repo: &str) -> Option<String> {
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
fn carry_drift(vcs: &dyn Vcs, views: &Views, repo: &Path) -> Result<EditedDriftMerge, VcsError> {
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
    vcs: &dyn Vcs,
    views: &Views,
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
    vcs: &dyn Vcs,
    views: &Views,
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
    vcs: &dyn Vcs,
    views: &Views,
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
    vcs: &dyn Vcs,
    views: &Views,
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
    vcs: &dyn Vcs,
    views: &Views,
    repo: &Path,
    back: &SetBack,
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

/// A checkout a verb judges, by the name its line gives it.
#[derive(Debug, Clone)]
pub struct JudgedCheckout {
    pub repo: String,
    pub dir: PathBuf,
    /// The workspace it is in when the verb runs in another: its choices run
    /// there.
    pub elsewhere: Option<PathBuf>,
    /// A manifest lists it, so `rwv doctor --fix` refreshes its drift.
    listed: bool,
}

/// The drift of a checkout, to a verb that writes nothing there.
pub enum DriftAsFound {
    /// It holds every verb that writes there.
    Held(Box<Judging>),
    /// The next verb that writes there refreshes it.
    Refreshable(DriftReading),
}

/// Whether what `held` judges stops a verb reading, staging, committing or
/// moving the checkout, whatever it does with the operator's own edits.
fn holds_every_write(held: &Judging) -> bool {
    matches!(
        held.judged_state(),
        State::EditsMovedAndEdited
            | State::EditsDriftLeftInPlace
            | State::EditsSetBack
            | State::EditsUnresolved
    )
}

/// Which of the edits a checkout reports hold the verb back.
#[derive(Clone, Copy)]
pub enum Counting<'a> {
    /// Every one but untracked files.
    Tracked,
    /// Every one, untracked files included: for a verb that would overwrite
    /// or remove them.
    Reported,
    Where(&'a dyn Fn(&Edit) -> bool),
}

impl Counting<'_> {
    fn counts(&self, edit: &Edit) -> bool {
        match self {
            Self::Tracked => edit.is_tracked(),
            Self::Reported => true,
            Self::Where(counts) => counts(edit),
        }
    }
}

/// Each question answers with the state that holds the verb back, `None`
/// where nothing does. An error is a read that failed, never a state: a
/// checkout that does not read is neither clean nor dirty.
impl JudgedCheckout {
    pub fn here(repo: impl fmt::Display, dir: &Path) -> Self {
        Self {
            repo: repo.to_string(),
            dir: dir.to_path_buf(),
            elsewhere: None,
            listed: true,
        }
    }

    /// A checkout no manifest lists.
    pub fn unlisted(self) -> Self {
        Self {
            listed: false,
            ..self
        }
    }

    /// In `workspace`, `None` where that is the one the verb runs in.
    pub fn elsewhere(self, workspace: Option<&Path>) -> Self {
        Self {
            elsewhere: workspace.map(Path::to_path_buf),
            ..self
        }
    }

    /// Whether an operation stopped or cut short there holds it, whatever
    /// edits it left: only its own continue or abort ends it. Writes nothing.
    pub fn held_by_operation(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
    ) -> Result<Option<Judging>, VcsError> {
        let view = views.checkout(vcs, &self.dir)?;
        self.operation(vcs, views, &view)
    }

    /// Whether the edits `counting` counts, or an operation, hold it. Where
    /// any edit counts, drift is refreshed first, and what that leaves is
    /// judged.
    pub fn held_by_edits(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
        counting: Counting<'_>,
    ) -> Result<Option<Judging>, VcsError> {
        let view = views.checkout(vcs, &self.dir)?;
        if let Some(held) = self.operation(vcs, views, &view)? {
            return Ok(Some(held));
        }
        if !view.reported().any(|edit| counting.counts(edit)) {
            return Ok(None);
        }
        self.held_after_refresh(vcs, views, &view, counting)
    }

    /// [`JudgedCheckout::held_by_edits`] for a verb a VCS operation in progress
    /// does not stop, since it moves nothing the operation needs: only the
    /// edits hold it, the operation's own among them.
    pub fn held_by_edits_alone(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
        counting: Counting<'_>,
    ) -> Result<Option<Judging>, VcsError> {
        let view = views.checkout(vcs, &self.dir)?;
        if !view.reported().any(|edit| counting.counts(edit)) {
            return Ok(None);
        }
        match view.mid_operation() {
            Some(_) => self
                .read(vcs, views, counting)?
                .held_by_its_edits(vcs, views),
            None => self.held_by_edits(vcs, views, counting),
        }
    }

    /// Whether anything stands there that a verb reading, staging, committing
    /// or moving it would record as an edit and is not one: drift, refreshed
    /// here where it can be, or a conflicted file. The operator's own edits
    /// are the verb's to handle.
    pub fn held_by_drift(&self, vcs: &dyn Vcs, views: &Views) -> Result<Option<Judging>, VcsError> {
        let view = views.checkout(vcs, &self.dir)?;
        if view.on.commit().is_none() {
            return Ok(None);
        }
        let held = match self.operation(vcs, views, &view)? {
            Some(held) if held.judged_state() != State::EditsMidOperation => Some(held),
            _ => self.held_after_refresh(vcs, views, &view, Counting::Tracked)?,
        };
        Ok(held.filter(holds_every_write))
    }

    /// [`JudgedCheckout::held_by_drift`] for a verb that writes nothing: drift
    /// a refresh would replace is left there and returned.
    pub fn drift_as_found(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
    ) -> Result<Option<DriftAsFound>, VcsError> {
        let view = views.checkout(vcs, &self.dir)?;
        if view.on.commit().is_none() {
            return Ok(None);
        }
        let conflicted = view.unresolved_paths();
        let held = match self.operation(vcs, views, &view)? {
            Some(held) if held.judged_state() != State::EditsMidOperation => Some(held),
            _ if !conflicted.is_empty() => Some(self.placed(unresolved(&self.repo, conflicted))),
            _ => {
                let found = self.read(vcs, views, Counting::Tracked)?;
                if found.refreshable().is_some() {
                    return Ok(found.drift.ok().map(DriftAsFound::Refreshable));
                }
                found.held_once_refreshed(vcs, views)?
            }
        };
        Ok(held
            .filter(holds_every_write)
            .map(|held| DriftAsFound::Held(Box::new(held))))
    }

    /// What it holds, for a verb that judges many checkouts before it writes
    /// to any. Writes nothing.
    pub fn read(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
        counting: Counting<'_>,
    ) -> Result<Uncommitted, VcsError> {
        let view = views.checkout(vcs, &self.dir)?;
        let drift = drift_in(vcs, views, &self.dir, &view);
        let mut counted = less_drift(&view, &drift);
        counted.retain(|edit| counting.counts(edit));
        Ok(Uncommitted {
            at: self.clone(),
            view,
            drift,
            counted,
        })
    }

    fn held_after_refresh(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
        view: &CheckoutView,
        counting: Counting<'_>,
    ) -> Result<Option<Judging>, VcsError> {
        let conflicted = view.unresolved_paths();
        if !conflicted.is_empty() {
            return Ok(Some(self.placed(unresolved(&self.repo, conflicted))));
        }
        let settled = self.read(vcs, views, counting)?.settle(vcs, views)?;
        if let Some(refreshed) = &settled.refreshed {
            eprintln!("rwv: {}: {}", self.repo, refreshed.describe());
        }
        if let Some(unrecorded) = &settled.unrecorded {
            eprintln!("warning: rwv: {}: {unrecorded}", self.repo);
        }
        Ok(settled.held)
    }

    fn operation(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
        view: &CheckoutView,
    ) -> Result<Option<Judging>, VcsError> {
        let judging = if let Some(op) = view.mid_operation() {
            let said = view
                .stopped
                .as_ref()
                .and_then(|stopped| crate::vcs::said_beside(&stopped.vcs_said));
            State::EditsMidOperation
                .of(&self.repo)
                .stopped_in(op.stopped())
                .subject(match said {
                    Some(said) => format!("{}; the VCS said: {said}", op.operation()),
                    None => op.operation().to_string(),
                })
        } else if view.carry_cut_short() {
            interrupted_carry(vcs, views, &self.repo, &self.dir, view)?
        } else if let Some(back) = SetBack::of(view) {
            set_back(vcs, views, &self.repo, &self.dir, view, &back)?
        } else {
            return Ok(None);
        };
        Ok(Some(self.placed(judging)))
    }

    /// `judging`, whose choices run in this checkout.
    pub fn placed(&self, judging: Judging) -> Judging {
        let judging = judging.checkout(&self.dir);
        match &self.elsewhere {
            Some(workspace) => judging.elsewhere(workspace),
            None => judging,
        }
    }
}

/// What one reading of a checkout found it to hold beyond its commit. Only a
/// checkout that read has one, and settling its drift uses it up, since the
/// refresh makes it stale.
#[must_use]
pub struct Uncommitted {
    at: JudgedCheckout,
    view: Arc<CheckoutView>,
    drift: Result<DriftReading, crate::cause::Cause>,
    /// The counted edits no refresh replaces.
    counted: Vec<Edit>,
}

/// What settling a checkout's drift did, and what holds the verb after it.
#[must_use]
pub struct Settled {
    pub refreshed: Option<Refreshed>,
    pub unrecorded: Option<String>,
    pub left: Option<LeftInPlace>,
    pub held: Option<Judging>,
    /// The counted edits `held` does not list, where it is no judgment of
    /// them.
    pub beside: Vec<String>,
}

impl Uncommitted {
    pub fn at(&self) -> &JudgedCheckout {
        &self.at
    }

    /// The counted edits, less what drift explains.
    pub fn edits(&self) -> Vec<String> {
        self.counted.iter().map(|edit| edit.path.clone()).collect()
    }

    /// Whether [`Uncommitted::settle`] does more than judge.
    pub fn drifted(&self) -> bool {
        self.drift.as_ref().is_ok_and(|drift| {
            let both = !drift.moved_and_edited().is_empty();
            (both || drift.is_refreshable()) && !(both && !self.view.unresolved_paths().is_empty())
        })
    }

    /// What holds the verb, judged with nothing written: drift holds nothing,
    /// since a commit already has its content.
    pub fn held(&self, vcs: &dyn Vcs, views: &Views) -> Result<Option<Judging>, VcsError> {
        match self.at.operation(vcs, views, &self.view)? {
            Some(held) => Ok(Some(held)),
            None => self.held_by_its_edits(vcs, views),
        }
    }

    fn held_by_its_edits(&self, vcs: &dyn Vcs, views: &Views) -> Result<Option<Judging>, VcsError> {
        let (repo, dir) = (&self.at.repo, &self.at.dir);
        let judging = match &self.drift {
            Err(why) => self.drift_unread(why),
            Ok(_) if self.counted.is_empty() => return Ok(None),
            Ok(drift) => {
                let conflicted = self.view.unresolved_paths();
                if self.refreshable().is_some() {
                    self.edits_beside_unrefreshed_drift(drift)
                } else if !conflicted.is_empty() {
                    unresolved(repo, conflicted)
                } else if !drift.moved_and_edited().is_empty() {
                    return Ok(Some(self.moved_and_edited(vcs, views, drift)));
                } else {
                    dirty(vcs, views, repo, dir, &self.counted)
                }
            }
        };
        Ok(Some(self.at.placed(judging)))
    }

    /// Refresh the drift, and judge what is left. A file both moved and edited
    /// keeps every path of the checkout as it stands. Where one is there, or
    /// the refresh was left in place, that is the state, and the other counted
    /// edits are `beside` it: committing them there would commit the move's
    /// reverse with them.
    pub fn settle(self, vcs: &dyn Vcs, views: &Views) -> Result<Settled, VcsError> {
        let mut settled = Settled {
            refreshed: None,
            unrecorded: None,
            left: None,
            held: None,
            beside: Vec::new(),
        };
        let counted = self.edits();
        let beside = |listed: &[String]| {
            counted
                .iter()
                .filter(|path| !listed.contains(path))
                .cloned()
                .collect()
        };
        let mut now = self;
        if let Some(drift) = now.refreshable() {
            let at = now.at.clone();
            let outcome = refresh_drift(vcs, views, &at.dir, drift)
                .unwrap_or_else(|e| DriftRefresh::left(drift, LeftWhy::Failed(format!("{e:#}"))));
            settled.unrecorded = outcome.describe_unrecorded();
            settled.refreshed = outcome.refreshed;
            if let Some(left) = outcome.left_in_place {
                settled.beside = beside(&left.paths);
                settled.held = Some(at.placed(left_in_place(&at, &left)));
                settled.left = Some(left);
                return Ok(settled);
            }
            now = at.read(
                vcs,
                views,
                Counting::Where(&|edit| counted.contains(&edit.path)),
            )?;
        }
        if let Some(drift) = now.edited_over_a_move() {
            settled.beside = beside(&drift.moved_and_edited());
        }
        settled.held = now.held_once_refreshed(vcs, views)?;
        Ok(settled)
    }

    /// What holds a checkout whose drift a refresh has nothing left to
    /// replace in.
    fn held_once_refreshed(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
    ) -> Result<Option<Judging>, VcsError> {
        match self.edited_over_a_move() {
            Some(drift) => Ok(Some(self.moved_and_edited(vcs, views, drift))),
            None => self.held(vcs, views),
        }
    }

    /// The drift, where it holds a file both moved and edited and no conflict
    /// stands beside it.
    fn edited_over_a_move(&self) -> Option<&DriftReading> {
        let drift = self.drift.as_ref().ok()?;
        (self.drifted() && !drift.moved_and_edited().is_empty()).then_some(drift)
    }

    /// The drift, where a refresh can replace all of it.
    fn refreshable(&self) -> Option<&DriftReading> {
        self.drift
            .as_ref()
            .ok()
            .filter(|drift| drift.is_refreshable() && drift.moved_and_edited().is_empty())
    }

    fn moved_and_edited(&self, vcs: &dyn Vcs, views: &Views, drift: &DriftReading) -> Judging {
        self.at.placed(moved_and_edited(
            vcs,
            views,
            &self.at.repo,
            &self.at.dir,
            drift,
        ))
    }

    /// A checkout whose drift could not be read: nothing it holds is judged
    /// an edit, since any of it may be the move's reverse, so a commit is no
    /// choice.
    fn drift_unread(&self, why: &crate::cause::Cause) -> Judging {
        let judging = State::EditsDriftLeftInPlace
            .of(&self.at.repo)
            .subject(format!("its drift could not be read: {why:#}"));
        let marked = self.view.marked_to_add();
        let judging = match marked.is_empty() {
            true => judging,
            false => judging.listing(&marked),
        };
        match why {
            crate::cause::Cause::Unrecorded { .. } => {
                self.set_aside_or(judging, &[Form::TakeFilesAsEdits])
            }
            _ => self.set_aside_or(judging, &[]),
        }
    }

    /// Edits beside drift a verb refuses before refreshing: each listed, with
    /// the refresh as the one choice, after which they are judged as edits.
    fn edits_beside_unrefreshed_drift(&self, drift: &DriftReading) -> Judging {
        let judging = State::EditsDriftLeftInPlace
            .of(&self.at.repo)
            .listing(self.edits());
        match self.at.listed {
            true => judging
                .subject(format!(
                    "{}; it is not refreshed before this refusal, so these edits beside it get \
                     no choice of their own until it is",
                    drift.moved()
                ))
                .only_forms(&[Form::DriftRefreshAgain]),
            false => self.set_aside_or(
                judging.subject(format!(
                    "{}; nothing refreshes a checkout no manifest lists, so these edits get no \
                     choice apart from it",
                    drift.moved()
                )),
                &[],
            ),
        }
    }

    /// `judging` with the choice that sets every difference aside, which keeps
    /// each without recording any, then `others`. The VCS refuses to set aside
    /// a path marked to be added with no content, so those are unmarked first.
    fn set_aside_or(&self, judging: Judging, others: &[Form]) -> Judging {
        let marked = self.view.marked_to_add();
        let (judging, set_aside) = match marked.is_empty() {
            true => (judging, Form::StashUnreadDrift),
            false => (
                judging.bind_list("<paths>", &marked),
                Form::UnmarkThenStashUnreadDrift,
            ),
        };
        judging.only_forms(&[&[set_aside], others].concat())
    }
}

/// A checkout whose refresh was left in place: the choice reads it afresh.
fn left_in_place(at: &JudgedCheckout, left: &LeftInPlace) -> Judging {
    State::EditsDriftLeftInPlace
        .of(&at.repo)
        .subject(left.describe(&at.dir))
        .listing(&left.paths)
        .only_forms(match at.listed {
            true => &[Form::DriftRefreshAgain],
            false => &[Form::StashUnreadDrift],
        })
}

/// [`JudgedCheckout::held_by_drift`] for the project repo at `dir`, refused.
/// A project directory no VCS tracks has no branch to have moved.
pub fn settle_project_drift(
    views: &Views,
    project: &crate::manifest::ProjectName,
    dir: &Path,
) -> anyhow::Result<()> {
    let vcs = crate::vcs::project_vcs();
    let repo = crate::workspace::project_rel_path(project);
    let held = match JudgedCheckout::here(repo, dir).held_by_drift(vcs.as_ref(), views) {
        Err(VcsError::Open {
            failure: crate::vcs::OpenFailure::NotACheckout,
            ..
        }) => return Ok(()),
        held => held?,
    };
    let mut report = Report::default();
    report.extend(held.map(|judging| judging.project_repo().judge(vcs.as_ref())));
    report.into_result()
}

/// Whether `edit` is a repository somebody put into the checkout at `dir`,
/// which the VCS lists as one untracked path.
pub(crate) fn is_repository(dir: &Path, edit: &Edit) -> bool {
    !edit.is_tracked() && crate::git::store_path_in(&dir.join(&edit.path)).exists()
}

/// Which of `edits`, in `dir`, are repositories somebody put there.
fn repositories_in(dir: &Path, edits: &[Edit]) -> Repositories {
    let is_one = |edit: &Edit| is_repository(dir, edit);
    match (edits.iter().all(is_one), edits.iter().any(is_one)) {
        (true, _) => Repositories::All,
        (false, true) => Repositories::Some,
        (false, false) => Repositories::None,
    }
}

/// Edits nothing else the checkout holds keeps from a commit: a submodule
/// that only stands at another commit, or the files a commit or a set-aside
/// takes.
fn dirty(vcs: &dyn Vcs, views: &Views, repo: &str, dir: &Path, edits: &[Edit]) -> Judging {
    let files: Vec<&str> = edits.iter().map(|edit| edit.path.as_str()).collect();
    let reference = crate::settle::Listing::of(dir).is_reference();
    let apart = submodules_apart(vcs, views, dir, &files);
    if apart.len() == files.len() {
        return submodules(vcs, views, repo, dir, &apart, reference);
    }
    let mut judging = State::EditsDirty.of(repo);
    if reference {
        judging = judging.bind("<m>", repo);
    }
    judging
        .reference_files(reference)
        .untracked_files(edits.iter().any(|edit| !edit.is_tracked()))
        .repositories(repositories_in(dir, edits))
        .listing(files)
}

/// The submodules of `dir` that `apart` holds, each at a commit other than the
/// one `dir` records: moving one there is offered only where that leaves none
/// of its commits without a name, and before recording where it stands, which
/// undoes the move where it was the member that moved. While an operation is
/// in progress in one, ending it is all that is offered.
fn submodules(
    vcs: &dyn Vcs,
    views: &Views,
    repo: &str,
    dir: &Path,
    apart: &[(String, NestedStanding)],
    reference: bool,
) -> Judging {
    let listed = apart
        .iter()
        .map(|(path, stands)| format!("{path}: {stands}"));
    let paths_where = |is: fn(&NestedStanding) -> bool| -> Vec<&String> {
        let found = apart.iter().filter(|(_, stands)| is(stands));
        found.map(|(path, _)| path).collect()
    };
    if let Some((path, _)) = apart.iter().find(|(_, stands)| stands.stopped.is_some()) {
        return State::EditsSubmoduleElsewhere
            .of(repo)
            .bind_path("<submodule>", &dir.join(path))
            .listing(listed)
            .only_forms(&[Form::EndSubmoduleOperation]);
    }
    let movable = paths_where(|stands| !stands.would_lose_commits());
    let ahead = paths_where(|stands| !stands.is_behind());
    if ahead.is_empty() {
        return State::EditsSubmoduleBehind
            .of(repo)
            .bind_list("<paths>", movable)
            .listing(listed);
    }
    let mut judging = State::EditsSubmoduleElsewhere
        .of(repo)
        .bind_list("<ahead>", ahead)
        .listing(listed);
    let mut forms = Vec::new();
    match apart.iter().find(|(_, stands)| stands.would_lose_commits()) {
        Some((path, stands)) => {
            let checkout = dir.join(path);
            judging = judging
                .bind_path("<submodule>", &checkout)
                .bind("<sha>", &stands.at);
            let seen = views.store(vcs, &checkout);
            if let Some([remote]) = seen.as_ref().ok().map(|seen| seen.remotes.as_slice()) {
                judging = judging.bind("<remote>", &remote.handle);
            }
            forms.push(Form::BranchSubmodule);
        }
        None => forms.push(Form::C13WorkweaveDelete),
    }
    if !movable.is_empty() {
        judging = judging.bind_list("<paths>", movable);
        forms.push(Form::FollowSubmodule);
    }
    if !reference {
        forms.push(Form::RecordSubmodule);
    }
    judging.only_forms(&forms)
}

/// Of `files`, the submodules of `dir` whose checkout stands at a commit other
/// than the one `dir` records and holds no edits of its own, or is stopped in
/// an operation.
fn submodules_apart(
    vcs: &dyn Vcs,
    views: &Views,
    dir: &Path,
    files: &[&str],
) -> Vec<(String, NestedStanding)> {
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
        .filter(|submodule| files.contains(&submodule.path.as_str()))
        .filter(|submodule| {
            let checkout = dir.join(&submodule.path);
            views.handle(vcs, &checkout).is_ok()
                && views.checkout(vcs, &checkout).is_ok_and(|view| {
                    view.mid_operation().is_some() || view.reported_paths().is_empty()
                })
        })
        .filter_map(|submodule| {
            let standing = nested.standing(dir, &submodule).ok()??;
            Some((submodule.path, standing))
        })
        .collect()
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

/// `dir`'s files both moved and edited, as `reading` found them, judged.
/// Where the VCS does not compare some of them, so no restore point would keep
/// them, the choices are those that have it compare them.
fn moved_and_edited(
    vcs: &dyn Vcs,
    views: &Views,
    repo: &str,
    dir: &Path,
    reading: &DriftReading,
) -> Judging {
    let held = reading.moved_and_edited();
    let judging = State::EditsMovedAndEdited
        .of(repo)
        .subject(reading.moved())
        .listing(&held);
    if !reading.in_the_way(dir).is_empty() {
        let named = reading.to_move_away();
        let judging = match named.is_empty() {
            true => judging,
            false => judging.subject(format!(
                "{}; these stand where the moved tip puts its own: {}",
                reading.moved(),
                named.join(", ")
            )),
        };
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

/// An interrupted carry in `dir`, named by its restore point and the step that
/// failed, if one did.
fn interrupted_carry(
    vcs: &dyn Vcs,
    views: &Views,
    repo: &str,
    dir: &Path,
    view: &CheckoutView,
) -> Result<Judging, VcsError> {
    let backup = carry_backup(vcs, views, dir)?.map(|b| b.as_str().to_owned());
    let failed = view
        .interrupted
        .as_ref()
        .and_then(|interrupted| interrupted.failed.as_ref());
    let mut said_of: Vec<String> = Vec::new();
    if let Some(backup) = &backup {
        said_of.push(format!("the carry's restore point is {backup}"));
    }
    if let Some(failed) = failed {
        let said: Vec<&str> = failed
            .vcs_said
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        said_of.push(format!("a step failed, the VCS said: {}", said.join(" ")));
    }
    let mut judging = State::EditsCarryInterrupted.of(repo).bind("<m>", repo);
    if !said_of.is_empty() {
        judging = judging.subject(said_of.join("; "));
    }
    Ok(match backup {
        Some(backup) => judging.bind("<restore-point>", backup),
        None => judging.only_forms(&[Form::MergeEditedDrift]),
    })
}

/// The restore point the interrupted carry in the checkout at `dir` names.
fn carry_backup(
    vcs: &dyn Vcs,
    views: &Views,
    dir: &Path,
) -> Result<Option<crate::vcs::BackupName>, VcsError> {
    let store = views.store_handle(vcs, dir)?;
    let names: Vec<crate::vcs::BackupName> = views
        .store(vcs, dir)?
        .kept
        .backups
        .iter()
        .map(|b| b.name.clone())
        .collect();
    let here = crate::path_spelling::CanonicalPath::of(dir);
    Ok(store
        .guard_backups(&names)?
        .into_iter()
        .find(|g| {
            g.held.as_ref().is_some_and(|h| {
                h.state == crate::vcs::HeldState::Interrupted(crate::vcs::Operation::Carry)
                    && here.same_directory(&h.by)
            })
        })
        .map(|g| g.name))
}

/// A checkout the merge or set-aside of edits left set back, judged: its
/// edits listed, and the choices that carry them on from what stands there.
fn set_back(
    vcs: &dyn Vcs,
    views: &Views,
    repo: &str,
    dir: &Path,
    view: &CheckoutView,
    back: &SetBack,
) -> Result<Judging, VcsError> {
    let mut subject = format!(
        "pointed at {}, the tip its files hold, off branch {}",
        back.at.short(),
        back.branch
    );
    let branch = crate::vcs::RawRefName::new(back.branch.clone());
    let store = views.store(vcs, dir)?;
    let gone = store.resolved_tip(&branch).is_none();
    let elsewhere: Vec<PathBuf> = store
        .holders(&branch)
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
    let lock = view.busy.as_ref().and_then(|busy| busy.mark.clone());
    if let Some(lock) = &lock {
        subject.push_str(&format!(
            "; the VCS's record of the checkout is locked by {}",
            lock.display()
        ));
    }
    let mut edits = view.tracked_paths();
    edits.sort();
    edits.dedup();
    let staged = view.marked_for_next_commit();
    let all_kept = set_asides_against(vcs, views, dir, back)?;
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
        .of(repo)
        .subject(subject)
        .listing(&edits)
        .bind("<m>", repo)
        .bind("<set-aside>", kept.map(|b| b.as_str()).unwrap_or_default());
    let forms = |first: &[Form]| -> Vec<Form> {
        first
            .iter()
            .copied()
            .chain(kept.map(|_| Form::TakeBackSetAside))
            .collect()
    };
    if lock.is_some() {
        return Ok(judging.only_forms(&forms(&[Form::RemoveLockThenMerge])));
    }
    if !staged.is_empty() {
        return Ok(judging
            .bind_list("<paths>", &staged)
            .only_forms(&forms(&[Form::UnstageThenMerge])));
    }
    match carried {
        Err(_) => return Ok(judging.only_forms(&forms(&[Form::ClearRefusalThenMerge]))),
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
            return Ok(judging
                .listing(uncompared.ignored.iter().filter(|p| !edits.contains(p)))
                .bind_list("<assumed>", &uncompared.assumed)
                .bind_list("<skipped>", &uncompared.skipped)
                .only_forms(&forms(&held)));
        }
        Ok(_) => {}
    }
    if gone {
        return Ok(judging.only_forms(&forms(&[Form::RecreateBranchThenMerge])));
    }
    if !elsewhere.is_empty() {
        return Ok(judging.only_forms(&forms(&[Form::FreeBranchThenMerge])));
    }
    Ok(judging.only_forms(&forms(&[Form::MergeEditedDrift, Form::SetEditsAside])))
}

/// The set-aside restore points of `back`'s branch made against the tip its files
/// hold, oldest first.
fn set_asides_against(
    vcs: &dyn Vcs,
    views: &Views,
    dir: &Path,
    back: &SetBack,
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
pub(crate) fn carried_over(
    vcs: &dyn Vcs,
    views: &Views,
    dir: &Path,
    back: &SetBack,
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
