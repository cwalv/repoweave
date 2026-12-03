//! The three records of a workweave root: its marker, the project clone's
//! index, and the checkout relation between the root's project checkout and
//! that clone. Where two of them agree and the third does not, the third is
//! restored from the two.
//!
//! The marker keeps `primary`, `project`, the workweave's `name` and
//! `parent`; the index keeps each name's directory and the same `parent`. Together with the relation
//! they restore a lost or edited marker whole, and a root the marker and the
//! relation agree on is listed again when the index lacks it.

use super::{
    discover_projects, is_workspace_root, observe_marker, project_dir, project_rel_dir,
    read_active_pointer, walk_to_weave_root, ActivePointer, MarkerDefect, MarkerPresence,
    WorkweaveMarker,
};
use crate::manifest::{ProjectName, WorkweaveName};
use crate::path_spelling::CanonicalPath;
use crate::refusal::RefusalKind;
use crate::vcs::project_vcs;
use std::path::Path;

/// What a verb does with a disagreement it finds at the root it runs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    /// Repair the record that is out of step, and say so.
    Restore,
    /// Repair nothing: a verb that destroys the workweave acts on one
    /// consistent record or none.
    Refuse,
}

/// The primary whose project clone `root`'s checkout of `project` is a linked
/// worktree of, when it is one.
///
/// `None` when the project directory is its own clone, is not a repository,
/// or is not registered by the clone it links to. A registration that cannot
/// be read is an error, never "not registered".
pub(crate) fn relation_primary(
    root: &Path,
    project: &ProjectName,
) -> anyhow::Result<Option<CanonicalPath>> {
    let vcs = project_vcs();
    let checkout = project_dir(root, project);
    let Ok(opened) = vcs.open(&checkout) else {
        return Ok(None);
    };
    let view = opened.store().view()?;
    let Some(clone) = view
        .home()
        .and_then(|clone| CanonicalPath::existing(clone).ok())
    else {
        return Ok(None);
    };
    if clone.same_directory(&checkout) || view.registration(&checkout).is_none() {
        return Ok(None);
    }
    let depth = project_rel_dir(project).components().count();
    let Some(primary) = clone.as_path().ancestors().nth(depth) else {
        return Ok(None);
    };
    let sits_at = CanonicalPath::existing(&primary.join(project_rel_dir(project))).ok();
    Ok(
        (sits_at.as_ref() == Some(&clone) && is_workspace_root(primary))
            .then(|| CanonicalPath::of(primary)),
    )
}

/// How the marker at a root fails to say what the index and the relation say.
#[derive(Debug)]
pub struct Disagreement {
    root: CanonicalPath,
    project: ProjectName,
    primary: CanonicalPath,
    repair: Repair,
}

#[derive(Debug)]
enum Repair {
    RestoreMarker {
        expected: WorkweaveMarker,
        found: String,
    },
    ListRoot {
        name: WorkweaveName,
        parent: CanonicalPath,
    },
}

impl Disagreement {
    pub fn project(&self) -> &ProjectName {
        &self.project
    }

    pub fn what(&self) -> String {
        match &self.repair {
            Repair::RestoreMarker { found, .. } => format!(
                "the project clone's index lists {} and its project checkout is a linked checkout of \
                 that clone, but the marker {found}",
                self.root.as_path().display()
            ),
            Repair::ListRoot { name, .. } => format!(
                "the marker and the project checkout agree that {} is workweave `{name}` of \
                 project `{}`, but the project clone's index does not list it",
                self.root.as_path().display(),
                self.project
            ),
        }
    }

    /// Repair the record that is out of step. Returns the line that reports
    /// what was done.
    pub fn apply(&self) -> anyhow::Result<String> {
        match &self.repair {
            Repair::RestoreMarker { expected, .. } => {
                expected.write(self.root.as_path())?;
                Ok(format!(
                    "restored {} from the project clone's index and the checkout relation",
                    WorkweaveMarker::path_in(self.root.as_path())
                ))
            }
            Repair::ListRoot { name, parent } => {
                crate::workweave_index::record_workweave(
                    self.primary.as_path(),
                    &self.project,
                    name,
                    self.root.clone(),
                    parent.clone(),
                )?;
                Ok(format!(
                    "listed workweave `{name}` at {} in the project clone's index",
                    self.root.as_path().display()
                ))
            }
        }
    }

    pub fn refusal(&self) -> anyhow::Error {
        crate::refusal::refusal(
            RefusalKind::StaleRegistryEntry,
            format!(
                "the marker, the index and the checkout relation disagree about {}: {}. A \
                 verb that destroys a workweave acts on records that agree, so it restores \
                 nothing and deletes nothing. Run `rwv doctor --fix`, then retry.",
                self.root.as_path().display(),
                self.what()
            ),
        )
    }
}

fn describe_found(presence: &MarkerPresence) -> String {
    match presence {
        MarkerPresence::Absent => "is missing".to_owned(),
        MarkerPresence::Usable(marker) => format!(
            "names primary {}, project `{}`, workweave `{}` and parent {}",
            marker.primary().as_path().display(),
            marker.project(),
            marker.name(),
            marker.parent().as_path().display()
        ),
        MarkerPresence::Defective { .. } => "cannot be read".to_owned(),
    }
}

fn candidate_projects(root: &Path, presence: &MarkerPresence) -> anyhow::Result<Vec<ProjectName>> {
    match presence {
        MarkerPresence::Usable(marker) => Ok(vec![marker.project().clone()]),
        MarkerPresence::Defective {
            defect: MarkerDefect::Unmigrated { .. },
            project_hint,
            ..
        } => Ok(project_hint.iter().cloned().collect()),
        MarkerPresence::Defective {
            defect: MarkerDefect::DanglingPrimary { .. },
            ..
        } => Ok(Vec::new()),
        MarkerPresence::Absent | MarkerPresence::Defective { .. } => {
            if matches!(read_active_pointer(root), ActivePointer::Present(_)) {
                return Ok(Vec::new());
            }
            let mut related = Vec::new();
            for project in discover_projects(root) {
                if relation_primary(root, &project)?.is_some() {
                    related.push(project);
                }
            }
            Ok(related)
        }
    }
}

/// Where the records at `root` disagree, if they do.
///
/// None while the marker is one an arm of `rwv doctor --migrate` migrates, or
/// the index the other two are judged against is at the old path: nothing
/// restores either, and the verbs that read them refuse.
pub fn disagreement_at(
    views: &crate::views::Views,
    root: &Path,
) -> anyhow::Result<Option<Disagreement>> {
    let presence = observe_marker(&WorkweaveMarker::path_in(root));
    if let MarkerPresence::Defective {
        defect: MarkerDefect::Newer { .. } | MarkerDefect::Unmigrated { .. },
        ..
    } = presence
    {
        return Ok(None);
    }
    for project in candidate_projects(root, &presence)? {
        let Some(primary) = relation_primary(root, &project)? else {
            continue;
        };
        if crate::workweave_index::old_path_file(primary.as_path(), &project).exists() {
            continue;
        }
        let root = CanonicalPath::of(root);
        let index = crate::workweave_index::read(primary.as_path(), &project)?;
        let entry = index
            .as_ref()
            .and_then(|index| index.entry_at(root.as_path()));
        let repair = match (entry, &presence) {
            (Some((name, entry)), _) => {
                let expected = WorkweaveMarker::new(
                    primary.as_path(),
                    project.clone(),
                    name.clone(),
                    entry.parent.as_path(),
                );
                let agrees = matches!(&presence, MarkerPresence::Usable(found)
                    if found.names_primary(&primary)
                        && found.project() == &project
                        && found.name() == name
                        && found.parent() == &entry.parent);
                if agrees {
                    continue;
                }
                Repair::RestoreMarker {
                    expected,
                    found: describe_found(&presence),
                }
            }
            (None, MarkerPresence::Usable(marker))
                if marker.names_primary(&primary)
                    && marker.project() == &project
                    && crate::check::workweave_claimants(
                        views,
                        primary.as_path(),
                        &project,
                        marker.name(),
                    )
                    .len()
                        <= 1 =>
            {
                Repair::ListRoot {
                    name: marker.name().clone(),
                    parent: marker.parent().clone(),
                }
            }
            (None, _) => continue,
        };
        return Ok(Some(Disagreement {
            root,
            project,
            primary,
            repair,
        }));
    }
    Ok(None)
}

/// Reconcile the root `cwd` runs in, before the verb resolves it.
///
/// A directory that is no weave root, or whose records agree, is left alone.
/// `policy` decides from the root what the verb will do there.
pub fn reconcile_invocation(
    cwd: &Path,
    policy: impl FnOnce(&Path) -> anyhow::Result<Policy>,
) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let Ok((site, _)) = walk_to_weave_root(cwd) else {
        return Ok(());
    };
    let Some(disagreement) = disagreement_at(views, site.dir.as_path())? else {
        return Ok(());
    };
    match policy(site.dir.as_path())? {
        Policy::Restore => {
            eprintln!("rwv: {}", disagreement.apply()?);
            Ok(())
        }
        Policy::Refuse => Err(disagreement.refusal()),
    }
}

/// Refuse unless the marker, the index entry at `dir` and the worktree
/// relation agree that `dir` is a workweave of `primary`'s `project`. A
/// workweave whose project checkout is gone, as a delete cut short after
/// removing its checkouts leaves it, has no relation left to disagree: the
/// marker and the index decide.
pub fn require_agreement(
    views: &crate::views::Views,
    primary: &CanonicalPath,
    project: &ProjectName,
    dir: &Path,
) -> anyhow::Result<()> {
    let checkout_gone = crate::workspace::project_dir(dir, project)
        .symlink_metadata()
        .is_err();
    if !checkout_gone && relation_primary(dir, project)?.as_ref() != Some(primary) {
        return Err(crate::refusal::refusal(
            RefusalKind::StaleRegistryEntry,
            format!(
                "the marker, the index and the checkout relation disagree about {}: its \
                 project checkout is not a linked checkout of the project clone this workspace \
                 keeps for `{project}`. A verb that destroys a workweave acts on records \
                 that agree, so it deletes nothing. Run `rwv doctor --fix`, then retry.",
                dir.display()
            ),
        ));
    }
    match disagreement_at(views, dir)? {
        Some(disagreement) => Err(disagreement.refusal()),
        None => Ok(()),
    }
}

/// Point the recorded parent of the workweave at `dir`, whose marker is
/// `marker`, at `parent`.
///
/// The index is written before the marker: reconcile restores the marker from
/// the index, so a stop between the two writes is carried forward to `parent`
/// by the next verb run there, never back.
pub fn reparent(
    primary: &Path,
    dir: &Path,
    mut marker: WorkweaveMarker,
    parent: &Path,
) -> anyhow::Result<()> {
    crate::workweave_index::set_parent_of(
        primary,
        marker.project(),
        dir,
        CanonicalPath::of(parent),
    )?;
    crate::test_pause::point("reparent");
    marker.repoint_parent(parent);
    marker.write(dir)
}

/// Restore the marker of the workweave `name` the index records at `entry`,
/// when its project checkout is still a worktree of `primary`'s clone.
/// Whether it was restored is returned: `false` leaves the entry for the
/// caller to judge stale.
pub fn restore_marker_of_entry(
    primary: &CanonicalPath,
    project: &ProjectName,
    name: &WorkweaveName,
    entry: &crate::workweave_index::IndexedWorkweave,
) -> anyhow::Result<bool> {
    if !entry.path.as_path().is_dir()
        || relation_primary(entry.path.as_path(), project)?.as_ref() != Some(primary)
    {
        return Ok(false);
    }
    WorkweaveMarker::new(
        primary.as_path(),
        project.clone(),
        name.clone(),
        entry.parent.as_path(),
    )
    .write(entry.path.as_path())?;
    Ok(true)
}
