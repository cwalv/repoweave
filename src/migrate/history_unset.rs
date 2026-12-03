use super::{content, hold, Arm, Earlier, Standing, Unmigrated};
use crate::manifest::{Manifest, ProjectName};
use crate::records::{BranchName, Store};
use std::path::{Path, PathBuf};

const LINE: &str = "branch set-history <linear|merge|ff-only>";

struct Site {
    workspace: PathBuf,
    dir: PathBuf,
}

fn workspaces(primary: &Path, project: &ProjectName) -> Vec<PathBuf> {
    let mut found = vec![primary.to_path_buf()];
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

fn sites(views: &crate::views::Views, primary: &Path) -> Vec<Site> {
    let vcs = crate::vcs::project_vcs();
    let mut found = Vec::new();
    for project in crate::workspace::discover_projects(primary) {
        let store_dir = crate::workspace::project_dir(primary, &project);
        let Ok(store) = Store::open(vcs.as_ref(), views, &store_dir) else {
            continue;
        };
        let Ok(view) = store.view() else { continue };
        for workspace in workspaces(primary, &project) {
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
                found.push(Site { workspace, dir });
            }
        }
    }
    found
}

fn line(workspace: &Path) -> String {
    format!("rwv -C {} {LINE}", crate::workspace::quoted(workspace))
}

pub(super) fn sites_found(views: &crate::views::Views, primary: &Path) -> Vec<Unmigrated> {
    sites(views, primary)
        .into_iter()
        .map(|site| {
            Unmigrated::at(
                Earlier::Arm(Arm::HistoryUnset),
                &site.dir.join(Manifest::FILE_NAME),
                Standing::Choice {
                    line: line(&site.workspace),
                },
            )
        })
        .collect()
}

pub(super) fn migrate(views: &crate::views::Views, primary: &Path) -> anyhow::Result<()> {
    for site in sites(views, primary) {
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
            line(&site.workspace)
        );
    }
    Ok(())
}
