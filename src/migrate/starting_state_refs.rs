use super::{hold, Arm, Earlier, Standing, Unmigrated};
use crate::manifest::Manifest;
use crate::vcs::{Unclaimed, Vcs};
use std::path::{Path, PathBuf};

/// Every repo of the primary that holds a store: each project's own, then
/// each member its manifest declares.
fn repos(primary: &Path, reach: &crate::reach::Reach) -> Vec<(PathBuf, Box<dyn Vcs>)> {
    let mut found: Vec<(PathBuf, Box<dyn Vcs>)> = Vec::new();
    for project in reach.projects(primary) {
        let dir = crate::workspace::project_dir(primary, &project);
        if !dir.is_dir() {
            continue;
        }
        found.push((dir.clone(), crate::vcs::project_vcs()));
        let Ok(text) = std::fs::read_to_string(dir.join(Manifest::FILE_NAME)) else {
            continue;
        };
        let Some(manifest) = Manifest::reads_at_commit(&text) else {
            continue;
        };
        for (path, entry) in manifest.iter_entries() {
            let member = primary.join(path.as_path());
            if member.is_dir() {
                found.push((member, crate::vcs::vcs_for(entry.vcs_type)));
            }
        }
    }
    found
}

fn earlier_in(views: &crate::views::Views, dir: &Path, vcs: &dyn Vcs) -> Vec<Unclaimed> {
    views
        .store(vcs, dir)
        .map(|store| {
            store
                .kept
                .unclaimed
                .iter()
                .filter(|unclaimed| unclaimed.earlier && unclaimed.tip.is_some())
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn sites(
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<Unmigrated> {
    repos(primary, reach)
        .into_iter()
        .filter(|(dir, vcs)| !earlier_in(views, dir, vcs.as_ref()).is_empty())
        .map(|(dir, _)| Unmigrated::at(Earlier::Arm(Arm::StartingStateRefs), &dir, Standing::ToDo))
        .collect()
}

pub(super) fn migrate(views: &crate::views::Views, primary: &Path) -> anyhow::Result<()> {
    let held = hold::current(primary);
    for (dir, vcs) in repos(primary, &crate::reach::Reach::Weave) {
        let refs = earlier_in(views, &dir, vcs.as_ref());
        if refs.is_empty() {
            continue;
        }
        if let Some(clear) = &held {
            super::withheld(
                Arm::StartingStateRefs,
                &dir,
                "an operation holds this weave's primary",
                clear,
            );
            continue;
        }
        for unclaimed in refs {
            crate::test_pause::point("migrate:starting-state-refs:ref");
            views.store_write(vcs.as_ref(), &dir, |store, _| {
                Ok(((), store.drop_unclaimed(&unclaimed)?))
            })?;
            outln!(
                "[migrated] starting-state-refs: {}: kept {} as a restore point where no branch reaches it (`rwv restore-point list`) and dropped the ref",
                dir.display(),
                unclaimed.spelled
            );
        }
    }
    Ok(())
}
