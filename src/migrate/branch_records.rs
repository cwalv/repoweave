use super::{hold, Arm, Earlier, Standing, Unmigrated};
use crate::manifest::ProjectName;
use crate::records::{BranchName, Lookup, Record, Store, Write};
use std::path::{Path, PathBuf};

/// A branch some workspace stands on that holds no record, and what it is
/// recorded as.
struct Site {
    project: ProjectName,
    workspace: PathBuf,
    branch: BranchName,
    onto: Option<BranchName>,
    depth: usize,
}

fn standing_on(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    workspace: &Path,
) -> Option<(PathBuf, BranchName)> {
    let dir = crate::workspace::project_dir(workspace, project);
    let name = crate::branch::checked_out(vcs, views, &dir).ok()??;
    let exists = views
        .store(vcs, &dir)
        .ok()?
        .named_branches()
        .iter()
        .any(|branch| branch.name == name);
    if !exists {
        return None;
    }
    let branch = crate::branch::named(vcs, project, &dir, &name).ok()?;
    Some((dir, branch))
}

/// Every site: the branch each project's primary checkout stands on, declared;
/// and the branch of each workweave the index records, a feature onto the
/// branch its recorded parent workspace stands on. Parents come before the
/// branches that name them.
fn sites(views: &crate::views::Views, primary: &Path, reach: &crate::reach::Reach) -> Vec<Site> {
    let vcs = crate::vcs::project_vcs();
    let mut found = Vec::new();
    for project in reach.projects(primary) {
        let Some((dir, root)) = standing_on(vcs.as_ref(), views, &project, primary) else {
            continue;
        };
        let index = crate::workweave_index::read(primary, &project)
            .ok()
            .flatten();
        let mut standing: Vec<(PathBuf, BranchName)> = vec![(primary.to_path_buf(), root.clone())];
        let mut entries = Vec::new();
        let seat = match reach {
            crate::reach::Reach::Seat { dir, .. } => index
                .iter()
                .flat_map(|index| index.workweaves.values())
                .find(|entry| entry.path.same_directory(dir)),
            _ => None,
        };
        let reads = |entry: &crate::workweave_index::IndexedWorkweave| match reach {
            crate::reach::Reach::Seat { .. } => seat.is_some_and(|seat| {
                std::ptr::eq(seat, entry) || seat.parent.same_directory(entry.path.as_path())
            }),
            crate::reach::Reach::Project(_) => false,
            crate::reach::Reach::Weave => true,
        };
        for entry in index
            .iter()
            .flat_map(|index| index.workweaves.values())
            .filter(|entry| reads(entry))
        {
            if let Some((_, branch)) =
                standing_on(vcs.as_ref(), views, &project, entry.path.as_path())
            {
                standing.push((entry.path.as_path().to_path_buf(), branch));
                entries.push(entry);
            }
        }
        let branch_of = |workspace: &Path| {
            standing
                .iter()
                .find(|(path, _)| {
                    crate::path_spelling::CanonicalPath::of(path).same_directory(workspace)
                })
                .map(|(_, branch)| branch.clone())
        };
        if unrecorded(vcs.as_ref(), views, &dir, &root) {
            found.push(Site {
                project: project.clone(),
                workspace: primary.to_path_buf(),
                branch: root.clone(),
                onto: None,
                depth: 0,
            });
        }
        for entry in entries.into_iter().filter(|entry| {
            matches!(reach, crate::reach::Reach::Weave)
                || seat.is_some_and(|seat| std::ptr::eq(seat, *entry))
        }) {
            let Some(branch) = branch_of(entry.path.as_path()) else {
                continue;
            };
            let Some(parent) = branch_of(entry.parent.as_path()) else {
                continue;
            };
            let own = crate::workspace::project_dir(entry.path.as_path(), &project);
            if unrecorded(vcs.as_ref(), views, &own, &branch) {
                let depth = chain_depth(&index, entry.path.as_path(), primary);
                found.push(Site {
                    project: project.clone(),
                    workspace: entry.path.as_path().to_path_buf(),
                    branch,
                    onto: Some(parent),
                    depth,
                });
            }
        }
    }
    found.sort_by_key(|site| site.depth);
    found
}

/// Whether the store the checkout at `dir` shares holds no record of `branch`.
fn unrecorded(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &BranchName,
) -> bool {
    Store::open(vcs, views, dir)
        .ok()
        .and_then(|store| store.view().ok())
        .is_some_and(|view| matches!(view.lookup(branch), Lookup::Unrecorded))
}

fn chain_depth(
    index: &Option<crate::workweave_index::WorkweaveIndex>,
    workspace: &Path,
    primary: &Path,
) -> usize {
    let mut depth = 1;
    let mut at = workspace.to_path_buf();
    while let Some(entry) = index
        .iter()
        .flat_map(|index| index.workweaves.values())
        .find(|entry| entry.path.same_directory(&at))
    {
        if entry.parent.same_directory(primary) || depth > 64 {
            break;
        }
        at = entry.parent.as_path().to_path_buf();
        depth += 1;
    }
    depth
}

pub(super) fn recognizes(dir: &Path, branch: &str) -> bool {
    let Ok(primary) = super::locate::primary_of(dir) else {
        return false;
    };
    let views = crate::views::Views::new();
    sites(&views, &primary, &crate::reach::Reach::Weave)
        .iter()
        .any(|site| site.branch.as_str() == branch)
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
                Earlier::Arm(Arm::BranchRecords),
                &crate::workspace::project_dir(&site.workspace, &site.project),
                Standing::ToDo,
            )
        })
        .collect()
}

pub(super) fn migrate(views: &crate::views::Views, primary: &Path) -> anyhow::Result<()> {
    let vcs = crate::vcs::project_vcs();
    for site in sites(views, primary, &crate::reach::Reach::Weave) {
        let dir = crate::workspace::project_dir(&site.workspace, &site.project);
        if let Some(clear) = hold::ending(&site.workspace) {
            super::withheld(
                Arm::BranchRecords,
                &dir,
                "an operation holds this workspace",
                &clear,
            );
            continue;
        }
        let store = Store::open(vcs.as_ref(), views, &dir)?;
        crate::test_pause::point("migrate:branch-records:record");
        let written = store.write(|view| {
            if !matches!(view.lookup(&site.branch), Lookup::Unrecorded) {
                return Ok(Vec::new());
            }
            let record = match &site.onto {
                None => Record::Declared,
                Some(parent) => crate::branch::feature_record(view, &site.branch, parent)?,
            };
            Ok(vec![Write {
                branch: site.branch.clone(),
                record,
            }])
        });
        match written {
            Ok(_) => outln!(
                "[migrated] branch-records: {}: recorded `{}` as {}",
                dir.display(),
                site.branch,
                match &site.onto {
                    None => "declared".to_owned(),
                    Some(parent) => format!("a feature onto `{parent}`"),
                }
            ),
            Err(e) => super::withheld(
                Arm::BranchRecords,
                &dir,
                &format!("`{}` was not recorded: {e:#}", site.branch),
                &["feature --target <branch>", "declared"]
                    .map(|mode| {
                        let (branch, project) = (&site.branch, &site.project);
                        let set = format!("branch set-mode {branch} {mode} --project {project}");
                        crate::workspace::rwv_line(&site.workspace, &set)
                    })
                    .join("\n  or\n  "),
            ),
        }
    }
    Ok(())
}
