use super::{Arm, Earlier, Standing, Unmigrated};
use crate::manifest::{ProjectName, WorkweaveName};
use crate::path_spelling::CanonicalPath;
use crate::workspace::WorkweaveMarker;
use std::collections::BTreeSet;
use std::path::Path;

pub(super) fn sites(primary: &Path, reach: &crate::reach::Reach) -> Vec<Unmigrated> {
    reach
        .projects(primary)
        .into_iter()
        .map(|project| crate::workweave_index::old_path_file(primary, &project))
        .filter(|file| file.exists())
        .map(|file| {
            Unmigrated::at(
                Earlier::Arm(Arm::IndexPath),
                &file.reported(),
                Standing::ToDo,
            )
        })
        .collect()
}

pub(super) fn migrate(views: &crate::views::Views, primary: &Path) -> anyhow::Result<()> {
    for project in crate::workspace::discover_projects(primary) {
        let file = crate::workweave_index::old_path_file(primary, &project);
        if !file.exists() {
            continue;
        }
        let found = named_workweaves(views, primary, &project)?;
        let listed: Vec<WorkweaveName> = found.iter().map(|(name, ..)| name.clone()).collect();
        let written = crate::workweave_index::write_from_old_path(primary, &project, &found)?;
        let what = match written {
            crate::workweave_index::FromOldPath::Written { basedir } => {
                let default = CanonicalPath::of(&crate::workweave_index::default_basedir(primary));
                let elsewhere: BTreeSet<CanonicalPath> = found
                    .iter()
                    .filter_map(|(_, path, _)| path.as_path().parent().map(CanonicalPath::of))
                    .filter(|dir| *dir != default)
                    .collect();
                let basedir_text = match basedir {
                    Some(basedir) => {
                        format!("; new workweaves go in {}", basedir.as_path().display())
                    }
                    None => crate::check::rebuilt_basedir_text(primary, &project, &elsewhere),
                };
                format!(
                    "wrote the index the project clone keeps, listing {} workweave(s){}{}; \
                     removed the old file{basedir_text}",
                    listed.len(),
                    if listed.is_empty() { "" } else { ": " },
                    listed
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", "),
                )
            }
            crate::workweave_index::FromOldPath::Kept => {
                "kept the index the project clone already keeps; removed the old file".to_owned()
            }
        };
        outln!("[migrated] index-path: {file}: {what}");
    }
    Ok(())
}

fn named_workweaves(
    views: &crate::views::Views,
    primary: &Path,
    project: &ProjectName,
) -> anyhow::Result<Vec<(WorkweaveName, CanonicalPath, CanonicalPath)>> {
    let primary_dir = CanonicalPath::of(primary);
    let mut found = Vec::new();
    for root in crate::workweave::linked_workspace_roots(views, primary, project) {
        let marker = match WorkweaveMarker::read(&root) {
            Err(e) if crate::known_schema::is_written_by_newer(&e) => return Err(e),
            Ok(Some(marker)) => marker,
            _ => continue,
        };
        if marker.names_primary(&primary_dir) && marker.project() == project {
            found.push((
                marker.name().clone(),
                CanonicalPath::of(&root),
                marker.parent().clone(),
            ));
        }
    }
    found.sort();
    let twice: BTreeSet<WorkweaveName> = found
        .windows(2)
        .filter(|pair| pair[0].0 == pair[1].0)
        .map(|pair| pair[0].0.clone())
        .collect();
    found.retain(|(name, ..)| !twice.contains(name));
    Ok(found)
}
