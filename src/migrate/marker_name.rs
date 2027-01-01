use super::{Arm, Earlier, Standing, Unmigrated};
use crate::manifest::{ProjectName, WorkweaveName};
use crate::path_spelling::CanonicalPath;
use crate::workspace::WorkweaveMarker;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nameless {
    primary: PathBuf,
    project: ProjectName,
    parent: PathBuf,
}

pub(super) fn recognizes(text: &str, dir: &Path) -> bool {
    let Ok(held) = serde_json::from_str::<Nameless>(text) else {
        return false;
    };
    name_of(&held.primary, &held.project, dir).is_some()
}

fn name_of(primary: &Path, project: &ProjectName, dir: &Path) -> Option<WorkweaveName> {
    crate::workweave_index::old_path_listing(primary, project)
        .and_then(|old| old.name_at(dir))
        .or_else(|| {
            crate::workweave_index::read_current(primary, project)
                .ok()
                .flatten()
                .and_then(|index| index.entry_at(dir).map(|(name, _)| name.clone()))
        })
}

struct Site {
    dir: PathBuf,
    project: ProjectName,
    parent: PathBuf,
    name: WorkweaveName,
}

/// Each nameless marker of a workweave of `primary` that `reach` covers, at
/// its directory.
fn nameless_of(
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<(PathBuf, Nameless)> {
    let primary_dir = CanonicalPath::of(primary);
    let mut dirs: BTreeSet<CanonicalPath> = BTreeSet::new();
    let mut containers: BTreeSet<CanonicalPath> = BTreeSet::new();
    if let crate::reach::Reach::Seat { dir, .. } = reach {
        dirs.insert(CanonicalPath::of(dir));
    } else {
        containers.insert(CanonicalPath::of(&crate::workweave_index::default_basedir(
            primary,
        )));
    }
    let projects = match reach {
        crate::reach::Reach::Seat { .. } => Vec::new(),
        _ => reach.projects(primary),
    };
    for project in projects {
        dirs.extend(
            crate::workweave::linked_workspace_roots(views, primary, &project)
                .iter()
                .map(|dir| CanonicalPath::of(dir)),
        );
        if let Some(old) = crate::workweave_index::old_path_listing(primary, &project) {
            dirs.extend(old.workweaves.iter().map(|(_, dir)| CanonicalPath::of(dir)));
            containers.extend(old.container);
        }
        if let Ok(Some(index)) = crate::workweave_index::read_current(primary, &project) {
            dirs.extend(index.workweaves.values().map(|entry| entry.path.clone()));
            containers.extend(index.basedir);
        }
    }
    for container in containers {
        for entry in std::fs::read_dir(container.as_path())
            .into_iter()
            .flatten()
            .flatten()
        {
            if entry.path().is_dir() {
                dirs.insert(CanonicalPath::of(&entry.path()));
            }
        }
    }
    dirs.into_iter()
        .filter_map(|dir| {
            let text = WorkweaveMarker::path_in(dir.as_path())
                .read_to_string()
                .ok()?;
            let held: Nameless = serde_json::from_str(&text).ok()?;
            let ours = CanonicalPath::of(&held.primary).same_directory(primary_dir.as_path());
            let listed = reach.projects(primary).contains(&held.project);
            (ours && listed).then(|| (dir.as_path().to_path_buf(), held))
        })
        .collect()
}

fn sites_of(views: &crate::views::Views, primary: &Path, reach: &crate::reach::Reach) -> Vec<Site> {
    nameless_of(views, primary, reach)
        .into_iter()
        .filter_map(|(dir, held)| {
            let name = name_of(&held.primary, &held.project, &dir)?;
            Some(Site {
                dir,
                project: held.project,
                parent: held.parent,
                name,
            })
        })
        .collect()
}

/// Print, as withheld, each nameless marker of the weave whose workweave no
/// index records, with the line that adopts it, run in the parent the marker
/// records, so the adopted workweave keeps that parent; how many there are
/// is returned.
pub(super) fn withhold_unnamed(views: &crate::views::Views, primary: &Path) -> usize {
    let unnamed: Vec<_> = nameless_of(views, primary, &crate::reach::Reach::Weave)
        .into_iter()
        .filter(|(dir, held)| name_of(&held.primary, &held.project, dir).is_none())
        .collect();
    for (dir, held) in &unnamed {
        super::withheld(
            Arm::MarkerName,
            &PathBuf::from(WorkweaveMarker::path_in(dir).to_string()),
            "it names no workweave, and no workweave index records one for its directory; \
             adopting it under a name you choose keeps what it holds",
            &format!(
                "{}\n  or {}",
                crate::workspace::rwv_line(
                    &held.parent,
                    &format!(
                        "workweave create <name> --project {} --dir {}",
                        held.project,
                        crate::workspace::quoted(dir)
                    ),
                ),
                super::moved_away(dir)
            ),
        );
    }
    unnamed.len()
}

pub(super) fn sites(
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<Unmigrated> {
    sites_of(views, primary, reach)
        .into_iter()
        .map(|site| {
            Unmigrated::at(
                Earlier::Arm(Arm::MarkerName),
                &WorkweaveMarker::path_in(&site.dir).reported(),
                Standing::ToDo,
            )
        })
        .collect()
}

pub(super) fn migrate(views: &crate::views::Views, primary: &Path) -> anyhow::Result<()> {
    for site in sites_of(views, primary, &crate::reach::Reach::Weave) {
        let name = site.name.clone();
        let marker =
            WorkweaveMarker::new(primary, site.project.clone(), name.clone(), &site.parent);
        crate::test_pause::point("migrate:marker-name:marker");
        marker.write(&site.dir)?;
        outln!(
            "[migrated] marker-name: {}: wrote it as workweave `{name}` of project `{}`",
            WorkweaveMarker::path_in(&site.dir),
            site.project
        );
    }
    Ok(())
}
