//! A weave directory that moved: every path the weave records of itself, found
//! and carried to where it stands.
//!
//! A workweave's checkouts link to the primary's clones through paths git
//! writes absolutely, and the workweave's marker, the project clone's index
//! and an operation in flight each name directories by absolute path too. A
//! primary moved or renamed leaves the marker and the link of every workweave
//! pointing at a root that is gone, and the index, which moved with the
//! primary's clone, naming where each workweave was.
//!
//! The index is the claim: a workweave it records, at a directory that still
//! bears a marker of that project and name naming the same vanished root, is
//! this primary's. Each such workweave is carried: its checkouts are
//! reattached to the clones that register them, the index is rewritten to the
//! directories and the root where they now stand, its marker is rewritten from
//! the index, and the paths an operation record or lease names under the old
//! root or a workweave directory are rewritten to where they stand. A root
//! that still exists as a weave is another workspace, never a moved one, and
//! is left alone.

use crate::manifest::{Manifest, ProjectName, WorkweaveName};
use crate::path_spelling::CanonicalPath;
use crate::state_file::StatePath;
use crate::workspace::{discover_projects, is_workspace_root, project_dir, WorkweaveMarker};
use anyhow::Context;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One workweave carried to where it stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carried {
    pub project: ProjectName,
    pub name: WorkweaveName,
    pub was: PathBuf,
    pub now: PathBuf,
    pub old_root: PathBuf,
    pub checkouts: usize,
    pub records: usize,
}

/// What one run carried: the workweaves, and the `file://` urls re-pointed
/// from under the old root, and the ones left because they lie outside it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Carry {
    pub workweaves: Vec<Carried>,
    pub urls: Vec<UrlCarried>,
    pub left: Vec<UrlLeft>,
}

/// A `file://` url re-pointed from under the old root to under the new one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlCarried {
    pub project: ProjectName,
    pub repo: String,
    pub was: String,
    pub now: String,
}

/// A `file://` url outside the old root, left as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlLeft {
    pub project: ProjectName,
    pub repo: String,
    pub url: String,
}

struct Located {
    project: ProjectName,
    name: WorkweaveName,
    was: CanonicalPath,
    now: CanonicalPath,
    old_root: CanonicalPath,
    parent: CanonicalPath,
    checkouts: usize,
}

fn old_root_of(
    index: &crate::workweave_index::WorkweaveIndex,
    entry: &crate::workweave_index::IndexedWorkweave,
) -> CanonicalPath {
    let mut at = entry.parent.clone();
    for _ in 0..index.workweaves.len() {
        match index.workweaves.values().find(|other| other.path == at) {
            Some(parent) => at = parent.parent.clone(),
            None => break,
        }
    }
    at
}

fn rebased(
    path: &CanonicalPath,
    from: &CanonicalPath,
    to: &CanonicalPath,
) -> Option<CanonicalPath> {
    if !from.contains(path) {
        return None;
    }
    let rest = path.as_path().strip_prefix(from.as_path()).ok()?;
    Some(CanonicalPath::of(&to.as_path().join(rest)))
}

fn where_it_stands(
    project: &ProjectName,
    name: &WorkweaveName,
    recorded: &CanonicalPath,
    old_root: &CanonicalPath,
    primary: &CanonicalPath,
) -> Option<CanonicalPath> {
    let mut candidates = vec![recorded.clone()];
    candidates.extend(rebased(recorded, old_root, primary));
    if let (Some(old_beside), Some(beside)) = (old_root.parent(), primary.parent()) {
        candidates.extend(rebased(recorded, &old_beside, &beside));
    }
    candidates.into_iter().find(|dir| {
        matches!(WorkweaveMarker::read(dir.as_path()), Ok(Some(marker))
            if marker.project() == project
                && marker.name() == name
                && (marker.names_primary(old_root) || marker.names_primary(primary)))
    })
}

fn checkouts_in(
    dir: &Path,
    project: &ProjectName,
) -> Vec<(PathBuf, PathBuf, Box<dyn crate::vcs::Vcs>)> {
    let project_checkout = project_dir(dir, project);
    let members = Manifest::from_path(&project_checkout.join(Manifest::FILE_NAME))
        .map(|manifest| {
            manifest
                .iter_entries()
                .map(|(path, entry)| {
                    (
                        dir.join(path.as_path()),
                        path.as_path().to_path_buf(),
                        crate::vcs::vcs_for(entry.vcs_type),
                    )
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let project_rel = crate::workspace::project_rel_dir(project);
    std::iter::once((project_checkout, project_rel, crate::vcs::project_vcs()))
        .chain(members)
        .collect()
}

fn reattach(primary: &Path, dir: &Path, project: &ProjectName) -> anyhow::Result<Option<usize>> {
    let views = crate::views::Views::new();
    let mut reattached = 0;
    for (checkout, relative, vcs) in checkouts_in(dir, project) {
        let store = primary.join(relative);
        if !checkout.is_dir() || !store.is_dir() {
            continue;
        }
        let outcome = views
            .repair_registrations(
                &*vcs,
                &store,
                crate::vcs::RegistrationRepair::Reattach {
                    checkout: &checkout,
                },
            )
            .with_context(|| format!("cannot reattach {}", checkout.display()))?;
        match outcome {
            crate::vcs::Repaired::Done => reattached += 1,
            crate::vcs::Repaired::NoRecord | crate::vcs::Repaired::Left(_) => {
                if checkout == project_dir(dir, project) {
                    return Ok(None);
                }
            }
        }
    }
    Ok(Some(reattached))
}

fn rewrite_paths(
    file: &StatePath,
    replacements: &[(CanonicalPath, CanonicalPath)],
) -> anyhow::Result<bool> {
    let Ok(text) = file.read_to_string() else {
        return Ok(false);
    };
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Ok(false);
    };
    fn walk(
        value: &mut serde_json::Value,
        replacements: &[(CanonicalPath, CanonicalPath)],
    ) -> bool {
        match value {
            serde_json::Value::String(text) => {
                for (from, to) in replacements {
                    if let Ok(rest) = Path::new(text.as_str()).strip_prefix(from.as_path()) {
                        *text = to.as_path().join(rest).to_string_lossy().into_owned();
                        return true;
                    }
                }
                false
            }
            serde_json::Value::Array(items) => items
                .iter_mut()
                .fold(false, |changed, item| walk(item, replacements) | changed),
            serde_json::Value::Object(fields) => fields
                .values_mut()
                .fold(false, |changed, item| walk(item, replacements) | changed),
            _ => false,
        }
    }
    if !walk(&mut value, replacements) {
        return Ok(false);
    }
    let mut bytes = serde_json::to_vec_pretty(&value)?;
    bytes.push(b'\n');
    file.publish(&bytes)?;
    Ok(true)
}

/// Carry every workweave of `primary_root`'s projects whose root has moved to
/// where it stands, and say what was carried.
///
/// Idempotent: a workweave whose records already name this root is not
/// touched, and a second run reports nothing.
pub fn carry(primary_root: &Path) -> anyhow::Result<Carry> {
    let primary = CanonicalPath::of(primary_root);
    let mut located: Vec<Located> = Vec::new();
    for project in discover_projects(primary_root) {
        let Ok(Some(index)) = crate::workweave_index::read(primary_root, &project) else {
            continue;
        };
        for (name, entry) in &index.workweaves {
            let old_root = old_root_of(&index, entry);
            if old_root == primary || is_workspace_root(old_root.as_path()) {
                continue;
            }
            let Some(now) = where_it_stands(&project, name, &entry.path, &old_root, &primary)
            else {
                continue;
            };
            let Some(checkouts) = reattach(primary_root, now.as_path(), &project)? else {
                continue;
            };
            located.push(Located {
                project: project.clone(),
                name: name.clone(),
                was: entry.path.clone(),
                now,
                old_root,
                parent: entry.parent.clone(),
                checkouts,
            });
        }
    }

    let moved: BTreeMap<CanonicalPath, CanonicalPath> = located
        .iter()
        .map(|l| (l.was.clone(), l.now.clone()))
        .collect();
    let mut replacements: Vec<(CanonicalPath, CanonicalPath)> = Vec::new();
    let remembered = remembered_roots(primary_root, &primary);
    for old_root in located
        .iter()
        .map(|l| l.old_root.clone())
        .chain(remembered.iter().cloned())
    {
        let pair = (old_root, primary.clone());
        if !replacements.contains(&pair) {
            replacements.push(pair);
        }
    }
    replacements.extend(
        moved
            .iter()
            .filter(|(was, now)| was != now)
            .map(|(w, n)| (w.clone(), n.clone())),
    );

    let mut carried = Vec::new();
    for l in located {
        let parent = if l.parent == l.old_root {
            primary.clone()
        } else {
            moved.get(&l.parent).cloned().unwrap_or(l.parent.clone())
        };
        crate::workweave_index::record_workweave(
            primary_root,
            &l.project,
            &l.name,
            l.now.clone(),
            parent.clone(),
        )?;
        WorkweaveMarker::new(
            primary.as_path(),
            l.project.clone(),
            l.name.clone(),
            parent.as_path(),
        )
        .write(l.now.as_path())?;
        let mut records = 0;
        for dir in [l.now.as_path()] {
            for file in [
                crate::op_state::OwnerRecord::path_in(dir),
                crate::op_state::LeaseRecord::path_in(dir),
            ] {
                records += usize::from(rewrite_paths(&file, &replacements)?);
            }
        }
        carried.push(Carried {
            project: l.project,
            name: l.name,
            was: l.was.into_path_buf(),
            now: l.now.into_path_buf(),
            old_root: l.old_root.into_path_buf(),
            checkouts: l.checkouts,
            records,
        });
    }
    if !replacements.is_empty() {
        for project in discover_projects(primary_root) {
            let project_clone = project_dir(primary_root, &project);
            for file in crate::landing_claim::claim_files(
                &*crate::vcs::project_vcs(),
                &crate::views::Views::new(),
                &project_clone,
            ) {
                rewrite_paths(&file, &replacements)?;
            }
        }
        for file in [
            crate::op_state::OwnerRecord::path_in(primary.as_path()),
            crate::op_state::LeaseRecord::path_in(primary.as_path()),
        ] {
            rewrite_paths(&file, &replacements)?;
        }
    }
    let old_roots: Vec<CanonicalPath> = replacements
        .iter()
        .map(|(from, _)| from.clone())
        .filter(|from| !moved.contains_key(from))
        .collect();
    let (urls, left) = carry_urls(primary_root, &primary, &old_roots)?;
    note_root(primary_root);
    Ok(Carry {
        workweaves: carried,
        urls,
        left,
    })
}

fn url_path(url: &str) -> Option<CanonicalPath> {
    let rest = url.trim().strip_prefix("file://")?;
    let decoded = crate::registry::percent_decode(rest);
    decoded
        .starts_with('/')
        .then(|| CanonicalPath::of(Path::new(&decoded)))
}

fn url_under(
    url: &str,
    old_roots: &[CanonicalPath],
    primary: &CanonicalPath,
) -> Option<Option<String>> {
    let path = url_path(url)?;
    Some(old_roots.iter().find_map(|old| {
        rebased(&path, old, primary)
            .map(|now| crate::path_spelling::mint_file_url(&now.as_path().to_string_lossy()))
    }))
}

fn carry_urls(
    primary_root: &Path,
    primary: &CanonicalPath,
    old_roots: &[CanonicalPath],
) -> anyhow::Result<(Vec<UrlCarried>, Vec<UrlLeft>)> {
    let mut carried = Vec::new();
    let mut left = Vec::new();
    if old_roots.is_empty() {
        return Ok((carried, left));
    }
    for project in discover_projects(primary_root) {
        let project_checkout = project_dir(primary_root, &project);
        let Ok(manifest) = Manifest::from_path(&project_checkout.join(Manifest::FILE_NAME)) else {
            continue;
        };
        let ctx = crate::workspace::WorkspaceContext::resolve_for_project(primary_root, &project)?;
        let options = crate::activate::ActivateOptions {
            no_materialize: true,
            ..Default::default()
        };
        for (path, entry) in manifest.iter_entries() {
            let was = entry.url.to_string();
            match url_under(&was, old_roots, primary) {
                None => {}
                Some(None) => left.push(UrlLeft {
                    project: project.clone(),
                    repo: path.as_str().to_owned(),
                    url: was,
                }),
                Some(Some(now)) => {
                    repoint_remotes_under(
                        &*crate::vcs::vcs_for(entry.vcs_type),
                        &primary_root.join(path.as_path()),
                        old_roots,
                        primary,
                    )?;
                    crate::member_url::run_set_url(path.as_str(), &now, &ctx, options)?;
                    carried.push(UrlCarried {
                        project: project.clone(),
                        repo: path.as_str().to_owned(),
                        was,
                        now,
                    });
                }
            }
        }
        let vcs = crate::vcs::project_vcs();
        let views = crate::views::Views::new();
        let Ok(view) = views.store(vcs.as_ref(), &project_checkout) else {
            continue;
        };
        let recorded = view.project_url_remote().and_then(|remote| {
            view.recorded_urls()
                .into_iter()
                .find(|recorded| recorded.remote == remote)
        });
        if let Some(recorded) = recorded {
            let repo = format!("projects/{project}");
            match url_under(&recorded.url, old_roots, primary) {
                None => {}
                Some(None) => left.push(UrlLeft {
                    project: project.clone(),
                    repo,
                    url: recorded.url,
                }),
                Some(Some(now)) => {
                    repoint_remotes_under(vcs.as_ref(), &project_checkout, old_roots, primary)?;
                    crate::member_url::run_set_url(&repo, &now, &ctx, options)?;
                    carried.push(UrlCarried {
                        project: project.clone(),
                        repo,
                        was: recorded.url,
                        now,
                    });
                }
            }
        }
    }
    Ok((carried, left))
}

fn repoint_remotes_under(
    vcs: &dyn crate::vcs::Vcs,
    dir: &Path,
    old_roots: &[CanonicalPath],
    primary: &CanonicalPath,
) -> anyhow::Result<()> {
    let views = crate::views::Views::new();
    let Ok(view) = views.store(vcs, dir) else {
        return Ok(());
    };
    for recorded in view.recorded_urls() {
        let Some(Some(now)) = url_under(&recorded.url, old_roots, primary) else {
            continue;
        };
        let Some(seen) = view.remote(&recorded.remote) else {
            continue;
        };
        let url =
            crate::registry::resolve_to_clone_info(&now.parse::<crate::manifest::RepoUrl>()?)?.url;
        views.store_write(vcs, dir, |store, _| {
            Ok(((), store.repoint_remote(seen, &url)?))
        })?;
    }
    Ok(())
}

/// The roots the projects' workspace state remembers this weave at, where
/// that is not here and no weave stands there.
fn remembered_roots(primary_root: &Path, primary: &CanonicalPath) -> Vec<CanonicalPath> {
    let vcs = crate::vcs::project_vcs();
    let views = crate::views::Views::new();
    let mut roots = Vec::new();
    for project in discover_projects(primary_root) {
        let Ok(reading) =
            crate::alignment::read_state(&*vcs, &views, &project_dir(primary_root, &project))
        else {
            continue;
        };
        if let Some(root) = reading.state.root {
            if &root != primary && !is_workspace_root(root.as_path()) && !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    roots
}

/// Record this root in each project's workspace state, where it names another.
fn note_root(primary_root: &Path) {
    let vcs = crate::vcs::project_vcs();
    let views = crate::views::Views::new();
    for project in discover_projects(primary_root) {
        let dir = project_dir(primary_root, &project);
        if let Ok(reading) = crate::alignment::read_state(&*vcs, &views, &dir) {
            if reading.corrupt.is_none() {
                let _ = crate::alignment::store_state(&*vcs, &views, &dir, &reading.state);
            }
        }
    }
}
