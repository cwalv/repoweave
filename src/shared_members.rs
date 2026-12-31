//! The members two projects list, and what a verb for one of them may do to
//! those members while the weave root presents the other.
//!
//! A member has one checkout. A project that is not the presented one has no
//! claim on it: activating the project leaves it where it is, and a verb run
//! for the project with `--project` judges it where it stands. What each of
//! them refuses is stated against the project's own expectations, as
//! alignment states them, and every refusal names `rwv activate <project>
//! --update`, the one spelling that aligns the project's members before it
//! presents the project.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::alignment::{Accounting, Aligner, Member};
use crate::diagnosis::Report;
use crate::manifest::{LockFile, Manifest, ProjectName, RepoEntry, RepoPath, Role};
use crate::uncommitted::{Counting, JudgedCheckout};
use crate::vcs::{vcs_for, Vcs};
use crate::workspace::{observe_root, project_dir, RootObservation, WorkspaceContext};

/// The projects a judgment for `project` acting in `workspace` reads:
/// `project`, and every other project whose `rwv.toml` in the weave at
/// `primary` lists a member `project` lists, in `workspace` or at `primary`.
/// A project whose manifest cannot be read is read too: it is not known to
/// share nothing.
pub(crate) fn projects_sharing(
    primary: &Path,
    workspace: &Path,
    project: &ProjectName,
) -> Vec<ProjectName> {
    let ours = members_listed(workspace, project)
        .zip(members_listed(primary, project))
        .map(|(here, there)| here.union(&there).cloned().collect::<BTreeSet<_>>());
    let mut reading = vec![project.clone()];
    for other in crate::workspace::discover_projects(primary) {
        if other == *project {
            continue;
        }
        let shares = match (&ours, members_listed(primary, &other)) {
            (Some(ours), Some(theirs)) => !ours.is_disjoint(&theirs),
            _ => true,
        };
        if shares {
            reading.push(other);
        }
    }
    reading
}

/// The other projects whose `rwv.toml` lists `member`, unreadable ones
/// included.
pub(crate) fn others_listing(
    primary: &Path,
    project: &ProjectName,
    member: &RepoPath,
) -> Vec<ProjectName> {
    crate::workspace::discover_projects(primary)
        .into_iter()
        .filter(|other| other != project)
        .filter(|other| members_listed(primary, other).is_none_or(|listed| listed.contains(member)))
        .collect()
}

fn members_listed(root: &Path, project: &ProjectName) -> Option<BTreeSet<RepoPath>> {
    let manifest =
        Manifest::from_path(&project_dir(root, project).join(Manifest::FILE_NAME)).ok()?;
    Some(
        manifest
            .iter_entries()
            .map(|(path, _)| path.clone())
            .collect(),
    )
}

/// What a refusal over shared members judges them on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rule {
    /// Edits alone: the check made before anything is aligned.
    Edits,
    /// What an activation refuses: a member holding edits, else one not
    /// aligned for the incoming project.
    Activation,
    /// What a verb that would move members refuses: a member not aligned for
    /// the project, held by edits or not.
    Movement,
}

/// The project the weave root at `root` presents, when it is not `project`.
pub(crate) fn outgoing(root: &Path, project: &ProjectName) -> Option<ProjectName> {
    observe_root(root)
        .as_ref()
        .and_then(RootObservation::presented_project)
        .filter(|presented| *presented != project)
        .cloned()
}

/// The members of `project` that the project the weave root at `root`
/// presents, when it is not `project`, lists too: their checkouts there are
/// that project's.
pub(crate) fn held_by_presented(
    views: &crate::views::Views,
    root: &Path,
    project: &ProjectName,
) -> Vec<RepoPath> {
    let Some(outgoing) = outgoing(root, project) else {
        return Vec::new();
    };
    shared_members(views, root, project, &outgoing, &|_, _| true)
        .map(|held| held.into_iter().map(|held| held.path).collect())
        .unwrap_or_default()
}

/// [`held_by_presented`] for a `project` that comes to list what `manifest` does.
pub(crate) fn held_by_presented_of(
    root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> BTreeSet<RepoPath> {
    let theirs = outgoing(root, project).and_then(|other| members_listed(root, &other));
    let mut theirs = theirs.unwrap_or_default();
    theirs.retain(|path| manifest.contains_repo(path));
    theirs
}

/// Refuse an activation of `project` over a member it shares with the project
/// the root presents that holds edits or is not aligned for `project`.
pub(crate) fn refuse_for_activation(
    views: &crate::views::Views,
    root: &Path,
    project: &ProjectName,
) -> anyhow::Result<()> {
    refuse(views, root, project, Rule::Activation, &|_, _| true)
}

/// Refuse an activation of `project` over a member it shares with the project
/// the root presents that holds edits, before anything is aligned.
pub(crate) fn refuse_edits(
    views: &crate::views::Views,
    root: &Path,
    project: &ProjectName,
) -> anyhow::Result<()> {
    refuse(views, root, project, Rule::Edits, &|_, _| true)
}

/// Refuse a verb run for `project`, which the root does not present, that
/// would move a member `project` shares with the project the root presents:
/// one `covers` names that is not aligned for `project`.
pub(crate) fn refuse_moving(
    views: &crate::views::Views,
    root: &Path,
    project: &ProjectName,
    covers: &dyn Fn(&RepoPath, Role) -> bool,
) -> anyhow::Result<()> {
    refuse(views, root, project, Rule::Movement, covers)
}

struct Held {
    path: RepoPath,
    entry: RepoEntry,
    vcs: Box<dyn Vcs>,
    dir: PathBuf,
}

fn refuse(
    views: &crate::views::Views,
    root: &Path,
    project: &ProjectName,
    rule: Rule,
    covers: &dyn Fn(&RepoPath, Role) -> bool,
) -> anyhow::Result<()> {
    let Some(outgoing) = outgoing(root, project) else {
        return Ok(());
    };
    let shared = shared_members(views, root, project, &outgoing, covers)?;
    if shared.is_empty() {
        return Ok(());
    }
    let mut report = Report::default();
    if rule == Rule::Activation {
        crate::branch::require_recorded(
            views,
            &WorkspaceContext::resolve_for_project(root, project)?,
        )?;
    }
    let aligner = match rule {
        Rule::Edits => None,
        Rule::Activation | Rule::Movement => Some(Aligner::open(
            views,
            root,
            project,
            Accounting::scan_sharing(views, root, root, project)?,
        )?),
    };
    let lock = lock_of(root, project)?;
    for held in &shared {
        let member = Member {
            path: &held.path,
            entry: &held.entry,
            dir: &held.dir,
            vcs: held.vcs.as_ref(),
        };
        let off = match &aligner {
            Some(aligner) => aligner.activation_line(views, &member, lock.as_ref(), &held.path)?,
            None => None,
        };
        let edits = || -> anyhow::Result<_> {
            Ok(JudgedCheckout::here(&held.path, &held.dir)
                .held_by_edits(held.vcs.as_ref(), views, Counting::Tracked)?
                .map(|judging| judging.judge(held.vcs.as_ref())))
        };
        match rule {
            Rule::Edits => report.extend(edits()?),
            Rule::Activation => match edits()? {
                Some(held_by_edits) => report.add(held_by_edits),
                None => report.extend(off),
            },
            Rule::Movement => {
                if let Some(off) = off {
                    match edits()? {
                        Some(held_by_edits) => report.add(held_by_edits),
                        None => report.add(off),
                    }
                }
            }
        }
    }
    report.into_result()
}

fn shared_members(
    views: &crate::views::Views,
    root: &Path,
    project: &ProjectName,
    outgoing: &ProjectName,
    covers: &dyn Fn(&RepoPath, Role) -> bool,
) -> anyhow::Result<Vec<Held>> {
    let ours_path = project_dir(root, project).join(Manifest::FILE_NAME);
    let theirs_path = project_dir(root, outgoing).join(Manifest::FILE_NAME);
    if !ours_path.exists() || !theirs_path.exists() {
        return Ok(Vec::new());
    }
    let ours = Manifest::from_path(&ours_path)?;
    let theirs = Manifest::from_path(&theirs_path)?;
    Ok(ours
        .iter_entries()
        .filter(|(path, entry)| theirs.contains_repo(path) && covers(path, entry.role))
        .map(|(path, entry)| Held {
            path: path.clone(),
            entry: entry.clone(),
            vcs: vcs_for(entry.vcs_type),
            dir: root.join(path.as_path()),
        })
        .filter(|held| {
            views.handle(held.vcs.as_ref(), &held.dir).is_ok()
                && !crate::workweave::is_dangling_link(&held.dir)
        })
        .collect())
}

fn lock_of(root: &Path, project: &ProjectName) -> anyhow::Result<Option<LockFile>> {
    let path = LockFile::path_in(&project_dir(root, project));
    if path.exists() {
        Ok(Some(LockFile::from_state(&path)?))
    } else {
        Ok(None)
    }
}
