use super::{recognize_in, Earlier, Row, Subject};
use crate::manifest::{Manifest, VcsType, WorkweaveId};
use std::path::{Path, PathBuf};

pub(super) fn sites(
    ledger: &'static [Row],
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<(&'static Row, PathBuf)> {
    let mut found = Vec::new();
    for project in reach.projects(primary) {
        let Ok(Some(index)) = crate::workweave_index::read_current(primary, &project) else {
            continue;
        };
        let project_dir = crate::workspace::project_dir(primary, &project);
        let members = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))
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
            for name in index.workweaves.keys() {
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
