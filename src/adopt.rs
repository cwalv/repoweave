//! `rwv adopt`: move projects of another weave, with their member clones, into
//! this one, and re-point their workweaves at it.
//!
//! Every step of [`carry_out`] reads where things stand before it acts, so
//! running it again over a plan a kill interrupted finishes that plan.

use crate::manifest::{LockFile, Manifest, ProjectName, RepoPath};
use crate::path_spelling::CanonicalPath;
use crate::refusal::RefusalKind;
use crate::state_file::{StateFile, StatePath};
use crate::workspace::{project_dir, projects_dir, WorkspaceContext, WorkweaveMarker};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const VERB: &str = "adopt";

pub(crate) const ADOPTION_FILE: &str = ".rwv-adopt";

fn resume_command() -> String {
    format!("rwv {VERB} --continue")
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    source: PathBuf,
    projects: Vec<ProjectName>,
    moves: BTreeMap<RepoPath, crate::manifest::VcsType>,
    left: Vec<RepoPath>,
}

pub fn run_adopt(origin_dir: &Path, sources: &[PathBuf], resume: bool) -> anyhow::Result<()> {
    let ctx = WorkspaceContext::resolve_unbound(origin_dir)?;
    let dest = ctx.primary_path().to_path_buf();
    let record = StateFile::Adoption.in_dir(&dest);
    let plan = if resume {
        read_plan(&record)?
    } else {
        if record.exists() {
            crate::refuse!(
                RefusalKind::AdoptionInProgress,
                "rwv {VERB}: an adoption into {} has not finished; run `{}` to finish it before \
                 adopting more",
                dest.display(),
                resume_command()
            );
        }
        let plan = judge(&dest, sources)?;
        let bytes = serde_json::to_vec_pretty(&plan).context("failed to render the adoption")?;
        if record.create(&bytes).is_err() {
            crate::refuse!(
                RefusalKind::AdoptionInProgress,
                "rwv {VERB}: another adoption into {} began meanwhile; run `{}` once it stops",
                dest.display(),
                resume_command()
            );
        }
        plan
    };
    carry_out(&dest, &plan)?;
    record
        .remove()
        .with_context(|| format!("failed to remove {record}"))?;
    Ok(())
}

fn read_plan(record: &StatePath) -> anyhow::Result<Plan> {
    let bytes = match record.read() {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => crate::refuse!(
            RefusalKind::NoAdoptionToContinue,
            "{}: no adoption into {} is under way",
            resume_command(),
            record.dir().display()
        ),
        Err(e) => return Err(e).with_context(|| format!("failed to read {record}")),
    };
    serde_json::from_slice(&bytes).with_context(|| {
        format!("{record} does not read as an adoption; remove it once nothing is mid-move")
    })
}

/// The project a source argument names, and the weave it is a project of.
struct Source {
    root: PathBuf,
    project: ProjectName,
}

fn source_of(arg: &Path) -> anyhow::Result<Source> {
    let refuse = |why: &str| -> anyhow::Result<Source> {
        crate::refuse!(
            RefusalKind::AdoptSourceNotAProject,
            "rwv {VERB}: {} {why}; name a project directory of another weave, \
             `<weave>/projects/<name>`",
            arg.display()
        )
    };
    let Ok(dir) = crate::path_spelling::resolve(arg) else {
        return refuse("does not exist");
    };
    if !dir.join(Manifest::FILE_NAME).is_file() {
        return refuse("holds no rwv.toml");
    }
    for root in dir.ancestors().skip(1) {
        let Ok(name) = dir.strip_prefix(projects_dir(root)) else {
            continue;
        };
        if !crate::workspace::is_workspace_root(root) {
            continue;
        }
        if !matches!(
            crate::workspace::observe_root(root),
            Some(crate::workspace::RootObservation::Primary { .. })
        ) {
            return refuse("is a workweave's checkout of a project, not the project");
        }
        let Some(name) = name.to_str() else {
            return refuse("names a project whose name is not UTF-8");
        };
        let project = ProjectName::new(name.replace(std::path::MAIN_SEPARATOR, "/"))?;
        return Ok(Source {
            root: root.to_path_buf(),
            project,
        });
    }
    refuse("is not under a weave's projects/")
}

fn manifest_of(dir: &Path) -> anyhow::Result<Manifest> {
    Manifest::from_path(&dir.join(Manifest::FILE_NAME))
}

fn judge(dest: &Path, args: &[PathBuf]) -> anyhow::Result<Plan> {
    let sources = args
        .iter()
        .map(|arg| source_of(arg))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let Some(first) = sources.first() else {
        crate::refuse!(
            RefusalKind::AdoptSourceNotAProject,
            "rwv {VERB}: name the project directories to adopt, or pass --continue"
        );
    };
    let source = first.root.clone();
    if let Some(other) = sources.iter().find(|s| s.root != source) {
        crate::refuse!(
            RefusalKind::AdoptSourceNotAProject,
            "rwv {VERB}: {} and {} are projects of different weaves; adopt from one weave per run",
            project_dir(&source, &first.project).display(),
            project_dir(&other.root, &other.project).display()
        );
    }
    if CanonicalPath::of(&source).same_directory(dest) {
        crate::refuse!(
            RefusalKind::AdoptSourceNotAProject,
            "rwv {VERB}: {} is a project of this weave already",
            project_dir(&source, &first.project).display()
        );
    }
    let projects: Vec<ProjectName> = sources.into_iter().map(|s| s.project).collect();
    for project in &projects {
        let here = project_dir(dest, project);
        if here.symlink_metadata().is_ok() {
            crate::refuse!(
                RefusalKind::ProjectDirOccupied,
                "rwv {VERB}: this weave has {} already; a weave holds one project of a name",
                here.display()
            );
        }
    }

    let mut workweaves = Vec::new();
    for project in &projects {
        let Some(index) = crate::workweave_index::read(&source, project)? else {
            continue;
        };
        for (name, entry) in &index.workweaves {
            let validation = crate::workweave::validate_registry_entry(
                &CanonicalPath::of(&source),
                project,
                entry.path.as_path(),
            );
            if !matches!(validation, crate::workweave::RegistryEntryValidation::Valid) {
                crate::refuse!(
                    RefusalKind::AdoptWorkweaveUnverified,
                    "rwv {VERB}: workweave `{name}` of project {project} is registered at {}, \
                     which does not verify as it ({validation:?}); run `rwv -C {} doctor --fix`, \
                     then adopt again",
                    entry.path.as_path().display(),
                    crate::workspace::quoted(&source)
                );
            }
            workweaves.push(entry.path.as_path().to_path_buf());
        }
    }
    let mut held: Vec<&Path> = vec![&source, dest];
    held.extend(workweaves.iter().map(PathBuf::as_path));
    crate::op_state::check_no_op_in_progress(&held)?;

    let staying: BTreeMap<ProjectName, Manifest> = crate::workspace::discover_projects(&source)
        .into_iter()
        .filter(|p| !projects.contains(p))
        .filter_map(|p| Some((p.clone(), manifest_of(&project_dir(&source, &p)).ok()?)))
        .collect();
    let here: BTreeMap<ProjectName, Manifest> = crate::workspace::discover_projects(dest)
        .into_iter()
        .filter_map(|p| Some((p.clone(), manifest_of(&project_dir(dest, &p)).ok()?)))
        .collect();

    let mut moves = BTreeMap::new();
    let mut left = BTreeSet::new();
    for project in &projects {
        let dir = project_dir(&source, project);
        let manifest = manifest_of(&dir)?;
        let lock_path = LockFile::path_in(&dir);
        let lock = lock_path
            .exists()
            .then(|| LockFile::from_state(&lock_path))
            .transpose()?;
        for (path, entry) in manifest.iter_entries() {
            if let Some((other, _)) = staying.iter().find(|(_, m)| m.contains_repo(path)) {
                crate::refuse!(
                    RefusalKind::AdoptSharedMember,
                    "rwv {VERB}: {path} is a member of {other} too, which stays in {}; moving the \
                     clone would take it from that project. Adopt both in one run: \
                     `rwv adopt {} {}`",
                    source.display(),
                    crate::workspace::quoted(&dir),
                    crate::workspace::quoted(&project_dir(&source, other))
                );
            }
            let at = dest.join(path.as_path());
            if at.symlink_metadata().is_err() {
                if source.join(path.as_path()).exists() {
                    moves.insert(path.clone(), entry.vcs_type);
                }
                continue;
            }
            let declared = registry_url(&entry.url)?;
            let pooled = here.iter().find_map(|(other, m)| {
                let theirs = m.get_entry(path)?;
                Some((other, registry_url(&theirs.url).ok()?))
            });
            match pooled {
                Some((_, url)) if url.names_same_remote(&declared) => {}
                Some((other, url)) => crate::refuse!(
                    RefusalKind::AdoptPoolOccupied,
                    "rwv {VERB}: {path} is {other}'s member here, a clone of {url}, while \
                     {project} declares {declared}; one path cannot hold both"
                ),
                None => crate::refuse!(
                    RefusalKind::AdoptPoolOccupied,
                    "rwv {VERB}: {} stands where {project} puts {path}, and no project of this \
                     weave declares it; move it aside, then adopt again",
                    at.display()
                ),
            }
            if let Some(pin) = lock.as_ref().and_then(|l| l.get_entry(path)) {
                let vcs = crate::vcs::vcs_for(entry.vcs_type);
                let views = crate::views::Views::new();
                let found = views
                    .handle(vcs.as_ref(), &at)
                    .and_then(|h| h.resolve(&crate::vcs::Spelled::in_lock(pin.version.as_str())));
                if !matches!(found, Ok(Some(_))) {
                    crate::refuse!(
                        RefusalKind::AdoptPoolLacksPin,
                        "rwv {VERB}: this weave's clone at {} does not hold {}, which {project}'s \
                         lock pins for {path}; the incoming clone at {} is where it is. Bring \
                         that commit into {}, then adopt again",
                        at.display(),
                        pin.version.as_str(),
                        source.join(path.as_path()).display(),
                        at.display()
                    );
                }
            }
            left.insert(path.clone());
        }
    }
    let moved_dirs: Vec<PathBuf> = moves
        .keys()
        .map(|p| source.join(p.as_path()))
        .chain(projects.iter().map(|p| project_dir(&source, p)))
        .collect();
    for from in &moved_dirs {
        if !same_filesystem(from, dest) {
            crate::refuse!(
                RefusalKind::AdoptAcrossFilesystems,
                "rwv {VERB}: {} and {} are on different filesystems, and a clone moves by \
                 rename; put the two weaves on one filesystem",
                from.display(),
                dest.display()
            );
        }
    }
    Ok(Plan {
        source,
        projects,
        moves,
        left: left.into_iter().collect(),
    })
}

fn registry_url(url: &crate::manifest::RepoUrl) -> anyhow::Result<crate::registry::CloneUrl> {
    Ok(crate::registry::resolve_to_clone_info(url)?.url)
}

#[cfg(unix)]
fn same_filesystem(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(a), std::fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev(),
        _ => true,
    }
}

#[cfg(not(unix))]
fn same_filesystem(_a: &Path, _b: &Path) -> bool {
    true
}

fn carry_out(dest: &Path, plan: &Plan) -> anyhow::Result<()> {
    let source = &plan.source;
    let project_vcs = crate::vcs::project_vcs();
    for project in &plan.projects {
        let from = project_dir(source, project);
        if !from.exists() {
            continue;
        }
        let manifest = manifest_of(&from)?;
        crate::activate::unsurface_project(source, project, &manifest)?;
        let selected = matches!(
            crate::workspace::observe_root(source),
            Some(crate::workspace::RootObservation::Primary { pointer, .. })
                if pointer.selection().ok().flatten() == Some(project)
        );
        if selected {
            crate::workspace::clear_active_project(source)?;
        }
    }

    for path in plan.moves.keys() {
        move_whole(
            &source.join(path.as_path()),
            &dest.join(path.as_path()),
            source,
        )?;
    }
    std::fs::create_dir_all(projects_dir(dest))
        .with_context(|| format!("failed to create {}", projects_dir(dest).display()))?;
    for project in &plan.projects {
        move_whole(
            &project_dir(source, project),
            &project_dir(dest, project),
            &projects_dir(source),
        )?;
    }

    let views = crate::views::Views::new();
    for (path, vcs_type) in &plan.moves {
        let vcs = crate::vcs::vcs_for(*vcs_type);
        let store = dest.join(path.as_path());
        views
            .repair_registrations(
                vcs.as_ref(),
                &store,
                crate::vcs::RegistrationRepair::StoreMoved,
            )
            .with_context(|| format!("failed to relink the checkouts of {}", store.display()))?;
    }
    for project in &plan.projects {
        views
            .repair_registrations(
                project_vcs.as_ref(),
                &project_dir(dest, project),
                crate::vcs::RegistrationRepair::StoreMoved,
            )
            .with_context(|| format!("failed to relink the checkouts of project {project}"))?;
        repoint_workweaves(source, dest, project)?;
    }

    let selected = match crate::workspace::observe_root(dest) {
        Some(crate::workspace::RootObservation::Primary { pointer, .. }) => pointer
            .selection()
            .ok()
            .flatten()
            .filter(|active| project_dir(dest, active).is_dir())
            .cloned(),
        _ => None,
    };
    for path in plan.moves.keys() {
        outln!(
            "rwv {VERB}: {path}: moved from {}",
            source.join(path.as_path()).display()
        );
    }
    for path in &plan.left {
        outln!(
            "rwv {VERB}: {path}: this weave's clone serves it; the incoming clone stays at {}",
            source.join(path.as_path()).display()
        );
    }
    for project in &plan.projects {
        outln!(
            "rwv {VERB}: project {project}: moved from {}",
            project_dir(source, project).display()
        );
    }
    let mut first = true;
    for project in &plan.projects {
        if selected.is_none() && first {
            let ctx = WorkspaceContext::resolve_unbound(dest)?;
            crate::activate::activate_with_options(
                &views,
                project,
                &ctx,
                crate::activate::ActivateOptions::default(),
            )?;
            outln!("rwv {VERB}: {project} is the active project");
        } else {
            let manifest = manifest_of(&project_dir(dest, project))?;
            crate::activate::surface_symlinks(
                project_vcs.as_ref(),
                dest,
                project,
                &manifest,
                crate::activate::SurfacingMode::Repair,
            )?;
        }
        first = false;
    }
    Ok(())
}

/// Rename `from` to `to` unless that is done already, creating `to`'s
/// parents and pruning the directories the move empties below `root`.
fn move_whole(from: &Path, to: &Path, root: &Path) -> anyhow::Result<()> {
    match (
        from.symlink_metadata().is_ok(),
        to.symlink_metadata().is_ok(),
    ) {
        (false, true) => return Ok(()),
        (true, false) => {}
        (true, true) => crate::refuse!(
            RefusalKind::AdoptPoolOccupied,
            "rwv {VERB}: both {} and {} stand; move one aside, then run `{}`",
            from.display(),
            to.display(),
            resume_command()
        ),
        (false, false) => {
            return Err(crate::untokened!(
                InternalInvariant,
                "rwv {VERB}: neither {} nor {} stands",
                from.display(),
                to.display()
            ))
        }
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    std::fs::rename(from, to).map_err(|e| {
        crate::untokened!(
            EnvironmentPassthrough,
            "rwv {VERB}: could not move {} to {}: {e:#}",
            from.display(),
            to.display()
        )
    })?;
    if let Ok(relative) = from.strip_prefix(root) {
        for parent in relative.ancestors().skip(1) {
            if parent.as_os_str().is_empty() || std::fs::remove_dir(root.join(parent)).is_err() {
                break;
            }
        }
    }
    Ok(())
}

fn repoint_workweaves(source: &Path, dest: &Path, project: &ProjectName) -> anyhow::Result<()> {
    let from = CanonicalPath::of(source);
    let to = CanonicalPath::of(dest);
    let Some(index) = crate::workweave_index::read(dest, project)? else {
        return Ok(());
    };
    for (name, entry) in &index.workweaves {
        let dir = entry.path.as_path();
        let Some(marker) = WorkweaveMarker::read(dir)? else {
            continue;
        };
        let parent = if *marker.parent() == from {
            dest.to_path_buf()
        } else {
            marker.parent().as_path().to_path_buf()
        };
        WorkweaveMarker::new(dest, project.clone(), name.clone(), &parent).write(dir)?;
    }
    crate::workweave_index::IndexClaim::hold(dest, project, |claim| {
        let Some(mut index) = crate::workweave_index::read_for_edit(claim)? else {
            return Ok(());
        };
        for entry in index.workweaves.values_mut() {
            if entry.parent == from {
                entry.parent = to.clone();
            }
        }
        crate::workweave_index::write(claim, &index)
    })
}
