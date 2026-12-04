use super::{recognize_in, Earlier, Row, Subject};
use crate::manifest::{Manifest, VcsType, WorkweaveId, WorkweaveName};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(super) fn sites(
    ledger: &'static [Row],
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<(&'static Row, PathBuf)> {
    let mut found = Vec::new();
    for project in reach.projects(primary) {
        let mut names: BTreeSet<WorkweaveName> =
            match crate::workweave_index::read_current(primary, &project) {
                Ok(Some(index)) => index.workweaves.into_keys().collect(),
                _ => BTreeSet::new(),
            };
        if let Some(old) = crate::workweave_index::old_path_listing(primary, &project) {
            names.extend(old.workweaves.into_iter().map(|(name, _)| name));
        }
        if names.is_empty() {
            continue;
        }
        let project_dir = crate::workspace::project_dir(primary, &project);
        let members = std::fs::read_to_string(project_dir.join(Manifest::FILE_NAME))
            .map_err(anyhow::Error::from)
            .and_then(|text| Manifest::from_toml_str(&super::historical(&text)))
            .map(|manifest| {
                manifest
                    .iter_entries()
                    .map(|(path, entry)| (primary.join(path.as_path()), entry.vcs_type))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let stores = std::iter::once((project_dir, VcsType::Git)).chain(members);
        for (dir, vcs_type) in stores {
            let vcs = crate::vcs::vcs_for(vcs_type);
            let Ok(view) = views.store(&*vcs, &dir) else {
                continue;
            };
            for name in &names {
                let flat = WorkweaveId {
                    project: project.clone(),
                    name: name.clone(),
                }
                .flat();
                for branch in view.names_starting(&format!("{}/", flat.as_str())) {
                    if let Some(Earlier::BelowFloor(row)) = recognize_in(
                        ledger,
                        Subject::WeaveBranch {
                            flat: flat.as_str(),
                            observed: branch.as_str(),
                        },
                    ) {
                        found.push((
                            row,
                            super::branch_place(&dir, project.as_str(), branch.as_str()),
                        ));
                    }
                }
            }
        }
    }
    found.dedup_by(|a, b| std::ptr::eq(a.0, b.0) && a.1 == b.1);
    found
}
