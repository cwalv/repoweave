//! `rwv adopt`: move projects of another weave, with their member clones, into
//! this one, and re-point their workweaves at it.
//!
//! An operation: its plan is the owner record's, its leases hold the other
//! weave and the projects' workweaves, and every step reads where things stand
//! before it acts, so `--continue` finishes a stopped run and `rwv abort` walks
//! the same steps back.

use crate::manifest::{LockFile, Manifest, ProjectName, RepoPath, VcsType};
use crate::op_state::{OpId, OpPhase, OpVerb, OwnerRecord, TouchedWorkspaces};
use crate::path_spelling::CanonicalPath;
use crate::refusal::RefusalKind;
use crate::workspace::{project_dir, projects_dir, WorkspaceContext, WorkweaveMarker};
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const VERB: &str = "adopt";

/// What an adoption moves, and what the two weaves selected before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdoptPlan {
    pub source: PathBuf,
    pub projects: Vec<ProjectName>,
    pub moves: BTreeMap<RepoPath, VcsType>,
    pub left: Vec<RepoPath>,
    pub workweaves: Vec<PathBuf>,
    pub source_selected: Option<ProjectName>,
    pub dest_selected: Option<ProjectName>,
}

pub const ADOPT_SCHEMA_URL: &str = crate::schema_url::schema_url!("adopt");

/// The envelope `rwv adopt --json` prints once the adoption is done.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AdoptJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    /// The primary weave the projects came from.
    pub source: crate::path_spelling::WirePath,
    pub projects: Vec<AdoptedProjectOutput>,
    /// Each member of the adopted projects that has a clone in this weave now.
    pub members: Vec<AdoptedMemberOutput>,
    /// Each workweave of the adopted projects, now re-pointed at this weave.
    pub workweaves: Vec<crate::path_spelling::WirePath>,
    /// The project the adoption made the active one here; absent where a
    /// project was active already.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activated: Option<String>,
}

/// A project an adoption moved into this weave.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AdoptedProjectOutput {
    pub project: String,
    /// Its directory in the weave it came from.
    pub from: crate::path_spelling::WirePath,
    /// Its directory here.
    pub to: crate::path_spelling::WirePath,
}

/// A member of an adopted project, and how this weave came to hold its clone.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AdoptedMemberOutput {
    /// As `rwv.toml` lists it.
    pub path: String,
    pub clone: MemberClone,
    /// Where the incoming clone stood in the weave it came from.
    pub from: crate::path_spelling::WirePath,
}

/// How this weave holds an adopted member's clone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum MemberClone {
    /// The incoming clone moved here.
    Moved,
    /// This weave's clone stood here already and serves the member; the
    /// incoming one stays where it stood.
    Kept,
    /// A link in the weave the project came from leads to this weave's clone,
    /// so the two are one, which stays.
    Shared,
}

impl MemberClone {
    /// What becomes of the clone `source` has at `path`, where this weave has
    /// one there too.
    fn left_behind(dest: &Path, source: &Path, path: &RepoPath) -> Self {
        let here = CanonicalPath::of(&dest.join(path.as_path()));
        match here.same_directory(&source.join(path.as_path())) {
            true => Self::Shared,
            false => Self::Kept,
        }
    }
}

pub fn run_adopt(
    origin_dir: &Path,
    sources: &[PathBuf],
    resume: bool,
    output: crate::parallel::OutputMode,
) -> anyhow::Result<()> {
    let diverted = output.is_json().then(crate::stdout::Diverted::begin);
    let ctx = WorkspaceContext::resolve_unbound(origin_dir)?;
    let dest = ctx.primary_path().to_path_buf();
    let plan = if resume {
        let Some(resolved) = crate::op_state::resolve_to_owner(&dest)? else {
            crate::refuse!(RefusalKind::NoOpRecorded, "no operation in progress");
        };
        match resolved.record.take_in.and_then(|t| t.adopt) {
            Some(plan) if resolved.record.verb == OpVerb::Adopt => plan,
            _ => crate::refuse!(
                RefusalKind::OpInProgress,
                "the operation in progress is not an adoption; run `{}`",
                crate::op_state::resume_command(resolved.record.verb)
            ),
        }
    } else {
        let plan = judge(&dest, sources)?;
        let record = OwnerRecord {
            id: OpId::new_now(),
            verb: OpVerb::Adopt,
            history: None,
            project: plan.projects[0].clone(),
            source: CanonicalPath::of(&plan.source),
            target: None,
            retire: false,
            phase: OpPhase::Move,
            backends: BTreeMap::new(),
            engine: crate::engine::running(),
            started_at: crate::op_state::utc_now_rfc3339(),
            take_in: Some(crate::op_state::TakeInRecord {
                adopt: Some(plan.clone()),
                ..Default::default()
            }),
        };
        let _acquired = crate::op_state::acquire_op(&touched(&dest, &plan), &record)?;
        plan
    };
    carry_out(&dest, &plan)?;
    touched(&dest, &plan).clear();
    let left = plan
        .left
        .iter()
        .map(|path| (path, name_the_one_left(&dest, &plan.source, path)))
        .collect::<Vec<_>>();
    drop(diverted);
    if output.is_json() {
        let envelope = envelope(&dest, &plan, &left);
        outln!("{}", serde_json::to_string_pretty(&envelope)?);
    }
    Ok(())
}

/// Name the clone `source` has at `path`, which adopt never removes, and say
/// how this weave holds the member.
fn name_the_one_left(dest: &Path, source: &Path, path: &RepoPath) -> MemberClone {
    let incoming = source.join(path.as_path());
    let held = MemberClone::left_behind(dest, source, path);
    if held == MemberClone::Shared {
        outln!(
            "rwv {VERB}: {path}: {} leads to this weave's clone, which serves it and stays",
            incoming.display()
        );
        return held;
    }
    let serves = format!("rwv {VERB}: {path}: this weave's clone serves it");
    if incoming.symlink_metadata().is_err() {
        outln!("{serves}");
        return held;
    }
    if let Some(link) = crate::vcs::link_on_the_way(&incoming) {
        outln!(
            "{serves}; the incoming clone stays: {}",
            crate::vcs::a_link_stands(&link)
        );
        return held;
    }
    let stays = format!(
        "{serves}; the incoming clone at {} stays",
        incoming.display()
    );
    match crate::git::borrows_objects(&dest.join(path.as_path()), &incoming) {
        Ok(false) => outln!(
            "{stays}. Once you need nothing in it, `rm -rf {}` removes it",
            crate::workspace::quoted(&incoming)
        ),
        Ok(true) => outln!(
            "{stays}. This weave's clone borrows objects from it, so it must not be removed as it \
             stands: commits here would go with it"
        ),
        Err(e) => outln!(
            "{stays}. Whether this weave's clone borrows objects from it could not be read, so \
             find that out before you remove it: {e:#}"
        ),
    }
    held
}

fn envelope(dest: &Path, plan: &AdoptPlan, left: &[(&RepoPath, MemberClone)]) -> AdoptJsonOutput {
    let wire = crate::path_spelling::WirePath::of;
    let member = |path: &RepoPath, clone: MemberClone| AdoptedMemberOutput {
        path: path.to_string(),
        clone,
        from: wire(&plan.source.join(path.as_path())),
    };
    AdoptJsonOutput {
        schema_url: ADOPT_SCHEMA_URL.to_owned(),
        source: wire(&plan.source),
        projects: plan
            .projects
            .iter()
            .map(|project| AdoptedProjectOutput {
                project: project.to_string(),
                from: wire(&project_dir(&plan.source, project)),
                to: wire(&project_dir(dest, project)),
            })
            .collect(),
        members: plan
            .moves
            .keys()
            .map(|path| member(path, MemberClone::Moved))
            .chain(left.iter().map(|(path, became)| member(path, *became)))
            .collect(),
        workweaves: plan.workweaves.iter().map(|w| wire(w)).collect(),
        activated: plan
            .dest_selected
            .is_none()
            .then(|| plan.projects.first().map(ToString::to_string))
            .flatten(),
    }
}

pub(crate) fn touched(dest: &Path, plan: &AdoptPlan) -> TouchedWorkspaces {
    TouchedWorkspaces::of(OpVerb::Adopt, dest, None)
        .leasing(std::iter::once(plan.source.clone()).chain(plan.workweaves.iter().cloned()))
}

/// The project a source argument names, and the weave it is a project of.
struct Source {
    root: PathBuf,
    project: ProjectName,
}

fn source_of(arg: &Path) -> anyhow::Result<Source> {
    let lone_clone = arg.is_dir() && !arg.join(Manifest::FILE_NAME).exists();
    let refuse = |why: &str| -> anyhow::Result<Source> {
        let lone = if lone_clone {
            format!("`rwv member add --adopt {}`", arg.display())
        } else {
            "`rwv member add --adopt <path>`".to_owned()
        };
        crate::refuse!(
            RefusalKind::AdoptSourceNotAProject,
            "rwv {VERB}: {} {why}; name a project directory of another weave, \
             `<weave>/projects/<name>`. A project on a remote comes from `rwv clone <url>`; \
             a lone clone joins a project with {lone}",
            arg.display()
        )
    };
    let Ok(dir) = crate::path_spelling::resolve(arg) else {
        return refuse("does not exist");
    };
    if !dir.join(Manifest::FILE_NAME).is_file() {
        return refuse("holds no rwv.toml");
    }
    for root in crate::workspace::enclosing_weaves(&dir, crate::workspace::WeaveSearch::AbovePath) {
        let Ok(name) = dir.strip_prefix(projects_dir(root)) else {
            continue;
        };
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

fn selected(root: &Path) -> Option<ProjectName> {
    match crate::workspace::observe_root(root) {
        Some(crate::workspace::RootObservation::Primary { pointer, .. }) => pointer
            .selection()
            .ok()
            .flatten()
            .filter(|active| project_dir(root, active).is_dir())
            .cloned(),
        _ => None,
    }
}

fn judge(dest: &Path, args: &[PathBuf]) -> anyhow::Result<AdoptPlan> {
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
            crate::workweave::refuse_another_in_its_place(&source, project, name)?;
            let validation = crate::workweave::validate_registry_entry(
                &CanonicalPath::of(&source),
                project,
                entry.path.as_path(),
            );
            let at = entry.path.as_path();
            match validation {
                crate::workweave::RegistryEntryValidation::Valid => {}
                crate::workweave::RegistryEntryValidation::MissingDirectory => crate::refuse!(
                    RefusalKind::AdoptWorkweaveUnverified,
                    "rwv {VERB}: workweave `{name}` of project {project} is registered at {}, \
                     which is gone. If it moved, run `rwv doctor --fix` inside it, which records \
                     it where it stands; if it is gone, run `rwv -C {} workweave delete {name} \
                     --project {project}`; then adopt again",
                    at.display(),
                    crate::workspace::quoted(&source)
                ),
                _ => crate::refuse!(
                    RefusalKind::AdoptWorkweaveUnverified,
                    "rwv {VERB}: workweave `{name}` of project {project} is registered at {}, \
                     which does not verify as it ({validation:?}); run `rwv -C {} doctor --fix`, \
                     then adopt again",
                    at.display(),
                    crate::workspace::quoted(&source)
                ),
            }
            workweaves.push(entry.path.as_path().to_path_buf());
        }
    }

    let staying = crate::workspace::every_manifest(&source).map(|mut all| {
        all.retain(|(project, _)| !projects.contains(project));
        all
    });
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
            let mut staying_too = staying.iter().flatten();
            if let Some((other, _)) = staying_too.find(|(_, m)| m.contains_repo(path)) {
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
                let incoming = source.join(path.as_path());
                let stays = match &staying {
                    _ if !incoming.exists() => continue,
                    Err(why) => Some(format!(
                        "whether a project that stays in {} lists it too is not known: {why}. \
                         Nothing was changed. Adopt again once that can be read",
                        source.display()
                    )),
                    Ok(_) => crate::workspace::link_into_another(&source, &incoming).map(|link| {
                        let clone_here = format!("update --project {project}");
                        format!(
                            "{link}. Nothing was changed. Take the link away and adopt again; \
                             `{}` then clones it here",
                            crate::workspace::rwv_line(dest, &clone_here)
                        )
                    }),
                };
                if let Some(why) = stays {
                    crate::refuse!(
                        RefusalKind::AdoptSharedMember,
                        "rwv {VERB}: {path} does not move: {why}"
                    );
                }
                moves.insert(path.clone(), entry.vcs_type);
                continue;
            }
            let shared = MemberClone::left_behind(dest, &source, path) == MemberClone::Shared;
            let declared = registry_url(&entry.url)?;
            let pooled = here.iter().find_map(|(other, m)| {
                let theirs = m.get_entry(path)?;
                Some((other, registry_url(&theirs.url).ok()?))
            });
            match pooled {
                Some((_, url)) if url.names_same_remote(&declared) => {}
                Some((other, url)) => {
                    let route = crate::registry::placement(&entry.url)
                        .filter(|to| {
                            to != path && dest.join(to.as_path()).symlink_metadata().is_err()
                        })
                        .map(|_| {
                            format!(
                                ": `rwv -C {} member place {path} --project {project}` moves the \
                                 incoming one to where its url places it",
                                crate::workspace::quoted(&source)
                            )
                        })
                        .unwrap_or_default();
                    crate::refuse!(
                        RefusalKind::AdoptPoolOccupied,
                        "rwv {VERB}: {path} is {other}'s member here, a clone of {url}, while \
                         {project} declares {declared}; one path cannot hold both. Give one of \
                         the two members another path{route}, then adopt again"
                    )
                }
                None if shared => {}
                None => crate::refuse!(
                    RefusalKind::AdoptPoolOccupied,
                    "rwv {VERB}: {} stands where {project} puts {path}, and no project of this \
                     weave declares it; move it aside, then adopt again",
                    at.display()
                ),
            }
            if shared {
                left.insert(path.clone());
                continue;
            }
            let pin = lock.as_ref().and_then(|l| l.get_entry(path));
            let incoming = source.join(path.as_path());
            let vcs = crate::vcs::vcs_for(entry.vcs_type);
            let seats: BTreeSet<PathBuf> = if incoming.exists() {
                crate::views::Views::new()
                    .store(vcs.as_ref(), &incoming)?
                    .checkouts
                    .iter()
                    .filter(|c| !c.home && !c.gone)
                    .map(|c| {
                        c.dir
                            .ancestors()
                            .find(|dir| WorkweaveMarker::path_in(dir).exists())
                            .unwrap_or(&c.dir)
                            .to_path_buf()
                    })
                    .collect()
            } else {
                BTreeSet::new()
            };
            if !seats.is_empty() {
                crate::refuse!(
                    RefusalKind::CloneTopology,
                    "rwv {VERB}: this weave's clone at {} is the one {project} will use for \
                     {path}, while the checkouts these workweaves hold of it link to the \
                     incoming clone at {}, which stays there. Land and retire each, then adopt \
                     again:\n{}",
                    at.display(),
                    incoming.display(),
                    seats
                        .iter()
                        .map(|seat| format!(
                            "  rwv -C {} land --retire",
                            crate::workspace::quoted(seat)
                        ))
                        .collect::<Vec<_>>()
                        .join("\n")
                );
            }
            if let Some(lacking) = pool_lacks(vcs.as_ref(), &at, &incoming, pin)? {
                crate::refuse!(
                    RefusalKind::AdoptPoolDiffers,
                    "rwv {VERB}: this weave's clone at {} is the one {project} will use for \
                     {path}, and it lacks {lacking}, which {} holds. Bring that into {} or let \
                     it go from {}, then adopt again",
                    at.display(),
                    incoming.display(),
                    at.display(),
                    incoming.display()
                );
            }
            left.insert(path.clone());
        }
    }
    let source_selected = selected(&source).filter(|p| projects.contains(p));
    Ok(AdoptPlan {
        source: source.clone(),
        projects,
        moves,
        left: left.into_iter().collect(),
        workweaves,
        source_selected,
        dest_selected: selected(dest),
    })
}

/// What the clone at `incoming` holds that the clone at `pool` does not, if
/// anything: the commit `pin` names, a commit its HEAD or one of its refs
/// names, an edit, or something rwv kept there.
fn pool_lacks(
    vcs: &dyn crate::vcs::Vcs,
    pool: &Path,
    incoming: &Path,
    pin: Option<&crate::manifest::LockEntry>,
) -> anyhow::Result<Option<String>> {
    let views = crate::views::Views::new();
    let holds = |commit: &str| -> bool {
        views
            .handle(vcs, pool)
            .and_then(|h| h.resolve(&crate::vcs::Spelled::in_lock(commit)))
            .is_ok_and(|found| found.is_some())
    };
    if let Some(pin) = pin {
        if !holds(pin.version.as_str()) {
            return Ok(Some(format!(
                "{}, which the incoming lock pins",
                pin.version.as_str()
            )));
        }
    }
    if !incoming.exists() {
        return Ok(None);
    }
    if views.checkout(vcs, incoming)?.reports_edits() {
        return Ok(Some("uncommitted edits".to_owned()));
    }
    let head = views.head(vcs, incoming)?;
    if !holds(head.id().as_str()) {
        return Ok(Some(format!("{}, the commit it is on", head.id())));
    }
    let store = views.store(vcs, incoming)?;
    for (branch, facts) in &store.branches {
        if !holds(facts.tip.as_str()) {
            return Ok(Some(format!(
                "{}, the tip of {}",
                facts.tip,
                branch.as_str()
            )));
        }
    }
    for other in store.others.values() {
        match &other.names {
            crate::vcs::Named::Commit(commit) if holds(commit.as_str()) => {}
            _ => return Ok(Some(other.name.clone())),
        }
    }
    let kept = &store.kept;
    if !kept.backups.is_empty() || !kept.savepoints.is_empty() || !kept.unclaimed.is_empty() {
        return Ok(Some("restore points rwv kept".to_owned()));
    }
    Ok(None)
}

fn registry_url(url: &crate::manifest::RepoUrl) -> anyhow::Result<crate::registry::CloneUrl> {
    Ok(crate::registry::resolve_to_clone_info(url)?.url)
}

fn carry_out(dest: &Path, plan: &AdoptPlan) -> anyhow::Result<()> {
    crate::undo::changes_something()?;
    let source = &plan.source;
    for project in &plan.projects {
        let from = project_dir(source, project);
        if !from.exists() {
            continue;
        }
        crate::activate::unsurface_project(source, project, &manifest_of(&from)?)?;
        if plan.source_selected.as_ref() == Some(project) {
            crate::workspace::clear_active_project(source)?;
        }
    }
    crate::test_pause::point("adopt-source-left");

    for path in plan.moves.keys() {
        move_whole(
            &source.join(path.as_path()),
            &dest.join(path.as_path()),
            source,
            || crate::test_pause::point("adopt-copied"),
        )?;
        crate::test_pause::point("adopt-member-moved");
    }
    std::fs::create_dir_all(projects_dir(dest))
        .with_context(|| format!("failed to create {}", projects_dir(dest).display()))?;
    for project in &plan.projects {
        move_whole(
            &project_dir(source, project),
            &project_dir(dest, project),
            &projects_dir(source),
            || crate::test_pause::point("adopt-copied"),
        )?;
    }
    crate::test_pause::point("adopt-project-moved");

    relink_under(dest, plan)?;
    crate::test_pause::point("adopt-relinked");
    for project in &plan.projects {
        repoint_workweaves(dest, project, source, dest)?;
    }
    crate::test_pause::point("adopt-repointed");

    for path in plan.moves.keys() {
        outln!(
            "rwv {VERB}: {path}: moved from {}",
            source.join(path.as_path()).display()
        );
    }
    for project in &plan.projects {
        outln!(
            "rwv {VERB}: project {project}: moved from {}",
            project_dir(source, project).display()
        );
    }
    let views = crate::views::Views::new();
    let project_vcs = crate::vcs::project_vcs();
    for (n, project) in plan.projects.iter().enumerate() {
        if plan.dest_selected.is_none() && n == 0 {
            let ctx = WorkspaceContext::resolve_unbound(dest)?;
            crate::activate::activate_with_options(
                &views,
                project,
                &ctx,
                crate::activate::ActivateOptions::default(),
            )?;
            outln!("rwv {VERB}: {project} is the active project");
        } else {
            crate::activate::surface_symlinks(
                project_vcs.as_ref(),
                dest,
                project,
                &manifest_of(&project_dir(dest, project))?,
                crate::activate::SurfacingMode::Repair,
            )?;
        }
    }
    Ok(())
}

/// Point every checkout of each store the plan moves at where the store
/// stands under `root`.
fn relink_under(root: &Path, plan: &AdoptPlan) -> anyhow::Result<()> {
    let views = crate::views::Views::new();
    let stores = plan
        .moves
        .iter()
        .map(|(path, vcs_type)| (root.join(path.as_path()), crate::vcs::vcs_for(*vcs_type)))
        .chain(
            plan.projects
                .iter()
                .map(|p| (project_dir(root, p), crate::vcs::project_vcs())),
        );
    for (store, vcs) in stores {
        if !store.exists() {
            continue;
        }
        views
            .repair_registrations(
                vcs.as_ref(),
                &store,
                crate::vcs::RegistrationRepair::StoreMoved,
            )
            .with_context(|| format!("failed to relink the checkouts of {}", store.display()))?;
    }
    Ok(())
}

/// Re-point each workweave of `project`, whose clone is under `at`, from the
/// primary `from` to the primary `to`.
fn repoint_workweaves(
    at: &Path,
    project: &ProjectName,
    from: &Path,
    to: &Path,
) -> anyhow::Result<()> {
    let old = CanonicalPath::of(from);
    let new = CanonicalPath::of(to);
    let Some(index) = crate::workweave_index::read(at, project)? else {
        return Ok(());
    };
    for (name, entry) in &index.workweaves {
        let dir = entry.path.as_path();
        let Some(marker) = WorkweaveMarker::read(dir)? else {
            continue;
        };
        let parent = if *marker.parent() == old {
            to.to_path_buf()
        } else {
            marker.parent().as_path().to_path_buf()
        };
        WorkweaveMarker::new(to, project.clone(), name.clone(), &parent).write(dir)?;
    }
    crate::workweave_index::IndexClaim::hold(at, project, |claim| {
        let Some(mut index) = crate::workweave_index::read_for_edit(claim)? else {
            return Ok(());
        };
        for entry in index.workweaves.values_mut() {
            if entry.parent == old {
                entry.parent = new.clone();
            }
        }
        crate::workweave_index::write(claim, &index)
    })
}

/// Put back what an adoption moved, from wherever its steps stand: this
/// weave's links, the workweaves' pointers, the clones and then the project
/// repos, as the run moved them in the other order, then the other weave's
/// selection and links.
pub(crate) fn abort(dest: &Path, plan: &AdoptPlan) -> anyhow::Result<()> {
    let source = &plan.source;
    for project in &plan.projects {
        let here = project_dir(dest, project);
        if !here.exists() {
            continue;
        }
        crate::activate::unsurface_project(dest, project, &manifest_of(&here)?)?;
        if plan.dest_selected.is_none() && selected(dest).as_ref() == Some(project) {
            crate::workspace::clear_active_project(dest)?;
        }
    }
    for project in &plan.projects {
        let at = if project_dir(dest, project).exists() {
            dest
        } else {
            source
        };
        repoint_workweaves(at, project, dest, source)?;
    }
    for path in plan.moves.keys() {
        move_whole(
            &dest.join(path.as_path()),
            &source.join(path.as_path()),
            dest,
            || crate::test_pause::point("abort-adopt-copied"),
        )?;
    }
    for project in &plan.projects {
        move_whole(
            &project_dir(dest, project),
            &project_dir(source, project),
            &projects_dir(dest),
            || crate::test_pause::point("abort-adopt-copied"),
        )?;
    }
    relink_under(source, plan)?;
    let views = crate::views::Views::new();
    let project_vcs = crate::vcs::project_vcs();
    for project in &plan.projects {
        if plan.source_selected.as_ref() == Some(project) {
            let ctx = WorkspaceContext::resolve_unbound(source)?;
            crate::activate::activate_with_options(
                &views,
                project,
                &ctx,
                crate::activate::ActivateOptions {
                    no_materialize: true,
                    hooks_never_run: true,
                },
            )?;
        } else {
            crate::activate::surface_symlinks(
                project_vcs.as_ref(),
                source,
                project,
                &manifest_of(&project_dir(source, project))?,
                crate::activate::SurfacingMode::Repair,
            )?;
        }
    }
    outln!(
        "rwv abort: {} put back in {}",
        plan.projects
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", "),
        source.display()
    );
    Ok(())
}

/// Move `from` to `to` unless that is done already: by rename, or where the
/// two are on different filesystems by a copy that is verified before `from`
/// goes, calling `copied` between the two. The directories the move
/// empties below `root` are pruned.
fn move_whole(from: &Path, to: &Path, root: &Path, copied: fn()) -> anyhow::Result<()> {
    let staging = staging_for(to);
    match (
        from.symlink_metadata().is_ok(),
        to.symlink_metadata().is_ok(),
    ) {
        (false, true) => return Ok(()),
        (false, false) => {
            return Err(crate::untokened!(
                InternalInvariant,
                "rwv {VERB}: neither {} nor {} stands",
                from.display(),
                to.display()
            ))
        }
        (true, true) => {
            let one = CanonicalPath::of(to).same_directory(from);
            if one || !same_tree(from, to)? {
                let way_on = match one {
                    true => "are one directory, which a link leads to; take the link away",
                    false => {
                        "stand and differ; keep what you need of the one in the other and move \
                         that one aside"
                    }
                };
                crate::refuse!(
                    RefusalKind::AdoptPoolOccupied,
                    "rwv {VERB}: both {} and {} {way_on}, then run `{}` or `rwv abort` again",
                    from.display(),
                    to.display(),
                    crate::op_state::resume_command(OpVerb::Adopt)
                );
            }
            remove_adopted_dir(from)?;
            prune(from, root);
            return Ok(());
        }
        (true, false) => {}
    }
    if staging.symlink_metadata().is_ok() {
        remove_adopted_dir(&staging)?;
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let renamed = if crate::test_pause::withheld_at("cross-filesystem-rename", from) {
        Err(std::io::Error::from(std::io::ErrorKind::CrossesDevices))
    } else {
        std::fs::rename(from, to)
    };
    match renamed {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            copy_tree(from, &staging).with_context(|| {
                format!(
                    "rwv {VERB}: could not copy {} to {}; {} is left as it was",
                    from.display(),
                    staging.display(),
                    from.display()
                )
            })?;
            if !same_tree(from, &staging)? {
                return Err(crate::untokened!(
                    EnvironmentPassthrough,
                    "rwv {VERB}: the copy of {} at {} does not read back as it; {} is left as it \
                     was",
                    from.display(),
                    staging.display(),
                    from.display()
                ));
            }
            std::fs::rename(&staging, to).with_context(|| {
                format!("failed to move {} to {}", staging.display(), to.display())
            })?;
            copied();
            remove_adopted_dir(from)?;
        }
        Err(e) => {
            return Err(crate::untokened!(
                EnvironmentPassthrough,
                "rwv {VERB}: could not move {} to {}: {e:#}",
                from.display(),
                to.display()
            ))
        }
    }
    prune(from, root);
    Ok(())
}

fn staging_for(to: &Path) -> PathBuf {
    let leaf = to
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    to.with_file_name(format!(".{leaf}.rwv-adopt-copy"))
}

fn prune(from: &Path, root: &Path) {
    if let Ok(relative) = from.strip_prefix(root) {
        for parent in relative.ancestors().skip(1) {
            if parent.as_os_str().is_empty() || std::fs::remove_dir(root.join(parent)).is_err() {
                break;
            }
        }
    }
}

/// Every entry under `root`, keyed by its path relative to `root`, links not
/// followed.
fn entries(root: &Path) -> anyhow::Result<BTreeMap<PathBuf, std::fs::Metadata>> {
    fn walk(
        root: &Path,
        dir: &Path,
        out: &mut BTreeMap<PathBuf, std::fs::Metadata>,
    ) -> anyhow::Result<()> {
        for entry in
            std::fs::read_dir(dir).with_context(|| format!("failed to read {}", dir.display()))?
        {
            let path = entry?.path();
            let meta = path.symlink_metadata()?;
            if meta.is_dir() {
                walk(root, &path, out)?;
            }
            out.insert(path.strip_prefix(root)?.to_path_buf(), meta);
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out)?;
    Ok(out)
}

/// Remove the tree at `dir`, read-only files included: a reference member's
/// files are read-only, which Windows will not unlink.
fn remove_adopted_dir(dir: &Path) -> anyhow::Result<()> {
    if std::fs::remove_dir_all(dir).is_ok() {
        return Ok(());
    }
    for (rel, meta) in entries(dir)? {
        let mut perms = meta.permissions();
        if !meta.is_symlink() && perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = std::fs::set_permissions(dir.join(rel), perms);
        }
    }
    std::fs::remove_dir_all(dir).with_context(|| format!("failed to remove {}", dir.display()))
}

fn copy_tree(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::fs::create_dir(to).with_context(|| format!("failed to create {}", to.display()))?;
    for entry in
        std::fs::read_dir(from).with_context(|| format!("failed to read {}", from.display()))?
    {
        let entry = entry?;
        let (source, target) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let points_at = std::fs::read_link(&source)?;
            let resolved = from.join(&points_at);
            crate::symlink::create(
                &points_at,
                &target,
                crate::symlink::LinkTarget::on_disk(&resolved),
            )?;
        } else if kind.is_dir() {
            copy_tree(&source, &target)?;
        } else if reflink_copy::reflink(&source, &target).is_ok() {
            std::fs::set_permissions(&target, entry.metadata()?.permissions())?;
        } else {
            std::fs::copy(&source, &target).with_context(|| {
                format!(
                    "failed to copy {} to {}",
                    source.display(),
                    target.display()
                )
            })?;
        }
    }
    std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())?;
    Ok(())
}

/// Whether the trees at `a` and `b` hold the same entries: each file with the
/// same bytes and permissions, each link with the same target.
fn same_tree(a: &Path, b: &Path) -> anyhow::Result<bool> {
    let (left, right) = (entries(a)?, entries(b)?);
    if left.keys().ne(right.keys()) {
        return Ok(false);
    }
    for (rel, one) in &left {
        let other = &right[rel];
        if one.is_symlink() != other.is_symlink() || one.is_dir() != other.is_dir() {
            return Ok(false);
        }
        if one.is_symlink() {
            if std::fs::read_link(a.join(rel))? != std::fs::read_link(b.join(rel))? {
                return Ok(false);
            }
            continue;
        }
        if one.permissions() != other.permissions() {
            return Ok(false);
        }
        if one.is_file() && std::fs::read(a.join(rel))? != std::fs::read(b.join(rel))? {
            return Ok(false);
        }
    }
    Ok(true)
}
