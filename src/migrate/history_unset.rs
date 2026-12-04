use super::{content, hold, Arm, Earlier, Standing, Unmigrated};
use crate::manifest::{Manifest, ProjectName};
use crate::records::{BranchName, Store};
use std::path::{Path, PathBuf};

struct Site {
    project: ProjectName,
    workspace: PathBuf,
    dir: PathBuf,
}

fn workspaces(primary: &Path, project: &ProjectName, reach: &crate::reach::Reach) -> Vec<PathBuf> {
    if let crate::reach::Reach::Seat { dir, .. } = reach {
        return vec![dir.clone()];
    }
    let mut found = vec![primary.to_path_buf()];
    if !reach.reads_workweave_checkouts() {
        return found;
    }
    if let Ok(Some(index)) = crate::workweave_index::read(primary, project) {
        found.extend(
            index
                .workweaves
                .values()
                .map(|entry| entry.path.as_path().to_path_buf()),
        );
    }
    found
}

fn unset_at(text: &str) -> bool {
    text.parse::<toml::Table>()
        .is_ok_and(|table| !table.contains_key("history"))
}

fn sites(views: &crate::views::Views, primary: &Path, reach: &crate::reach::Reach) -> Vec<Site> {
    let vcs = crate::vcs::project_vcs();
    let mut found = Vec::new();
    for project in reach.projects(primary) {
        let store_dir = crate::workspace::project_dir(primary, &project);
        let Ok(store) = Store::open(vcs.as_ref(), views, &store_dir) else {
            continue;
        };
        let Ok(view) = store.view() else { continue };
        for workspace in workspaces(primary, &project, reach) {
            let dir = crate::workspace::project_dir(&workspace, &project);
            let Ok(Some(name)) = crate::branch::checked_out(vcs.as_ref(), views, &dir) else {
                continue;
            };
            let Ok(branch) = BranchName::parse(vcs.as_ref(), &name) else {
                continue;
            };
            let landed_into = !view.dependents(&branch).is_empty();
            let unset = content::committed(views, &dir).is_some_and(|text| unset_at(&text));
            if landed_into && unset {
                found.push(Site {
                    project: project.clone(),
                    workspace,
                    dir,
                });
            }
        }
    }
    found
}

fn line(site: &Site) -> String {
    format!(
        "rwv -C {} branch set-history --project {} <linear|merge|ff-only>",
        crate::workspace::quoted(&site.workspace),
        site.project
    )
}

pub(super) fn sites_found(
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<Unmigrated> {
    sites(views, primary, reach)
        .into_iter()
        .map(|site| {
            Unmigrated::at(
                Earlier::Arm(Arm::HistoryUnset),
                &site.dir.join(Manifest::FILE_NAME),
                Standing::Choice { line: line(&site) },
            )
        })
        .collect()
}

pub(super) fn migrate(views: &crate::views::Views, primary: &Path) -> anyhow::Result<()> {
    for site in sites(views, primary, &crate::reach::Reach::Weave) {
        let place = site.dir.join(Manifest::FILE_NAME);
        if let Some(clear) = hold::current(&site.workspace) {
            super::withheld(
                Arm::HistoryUnset,
                &place,
                "an operation holds this workspace",
                &clear,
            );
            continue;
        }
        outln!(
            "[choice] history-unset: {}\n  {}",
            place.display(),
            line(&site)
        );
    }
    Ok(())
}
