//! Workweave operations: create, delete, list, and sync workweaves.
//!
//! A workweave is a parallel working directory containing worktrees for each
//! repo in a project, including the project repo itself. Placement and
//! discovery are **recorded**, not computed: each `(primary, project)` carries
//! a workweave index (see [`crate::workweave_index`]) that names the
//! basedir `workweave create` places new workweaves under and the
//! `name → {path, parent}` inverted index every `find`-direction verb consults.
//! Each workweave still carries its own `.rwv-workweave` marker, so it is
//! self-describing without the index. The marker is its ONLY identity file:
//! `.rwv-active` is the primary root's project-selection pointer, and the two
//! are mutually exclusive.
//!
//! ## Correctness vs hygiene split
//!
//! The registry is an **advisory** index. Correctness never depends on the
//! index being uncommitted, up-to-date, or even present:
//!
//! - Every consumed entry is validated against the workweave's `.rwv-workweave`
//!   marker (round-trip: `marker.primary` canonicalizes to this primary and
//!   `marker.project` matches the queried project). A foreign or stale entry
//!   degrades to `None` — doctor prunes it as a finding.
//! - Destructive ops ([`delete_workweave`], retire) hard-require the round-trip
//!   before touching the directory. A committed / hand-edited registry cannot
//!   direct a deletion at the wrong tree.
//! - Missing index at the primary is not fatal: read paths treat it as empty,
//!   doctor's container-scoped scan reports on-disk workweaves as adoptable
//!   orphans. Silent auto-adoption in read paths is deliberately not done —
//!   adoption is a doctor act with the operator's consent.

use crate::cli::consent::{
    DiscardUncommittedConsent, DiscardUnlandedConsent, DiscardUnpublishedConsent,
    DiscardUnrecognizedConsent,
};
use crate::manifest::{
    LockFile, Manifest, ProjectName, RepoPath, Role, SubmoduleRecursion, WorkweaveId, WorkweaveName,
};
use crate::path_spelling::{resolve, CanonicalPath};
use crate::placement::PlacementOutput;
use crate::refusal::RefusalKind;
use crate::share::{FilePlacement, FilePrimitives, Filesystem};
use crate::symlink::LinkTarget;
use crate::uncommitted::{Counting, JudgedCheckout};
use crate::vcs::{
    project_vcs, vcs_for, DestroyProof, EphemeralRefName, FoundBranch, RawRefName, RefOrigin,
    RegistrationPrune, ResolvedRevisionId, Site, Vcs, VcsError,
};
use crate::whose::facts::RootEntry;
use crate::workspace::{project_dir, project_rel_dir, project_rel_path, WorkweaveMarker};
use crate::workweave_index;
use anyhow::Context;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Whether the checkout at `path` is a worktree whose link names a git
/// directory that is not there: git cannot open it, though its files stand.
pub fn is_dangling_link(path: &Path) -> bool {
    matches!(
        crate::git::git_dir_link(path),
        Some(crate::git::GitDirLink::Linked(git_dir)) if !git_dir.exists()
    )
}

/// Determine the workweave basedir for `(primary_root, project)`.
///
/// The basedir is the directory `workweave create` places new workweaves
/// under when no per-workweave `--dir` override is passed. Resolution
/// priority:
///
///   1. The `basedir` of the recorded workweave index.
///   2. `<parent-of-primary>/.workweaves` (compiled-in default).
///
/// Prefer using this in the `create` direction only. The `find` direction
/// (list, delete, sync targets, etc.) resolves via the recorded name → path
/// entries, so it does not consult this at all.
pub fn workweave_basedir(primary_root: &Path, project: &ProjectName) -> anyhow::Result<PathBuf> {
    workweave_index::resolve_basedir(primary_root, project).map(CanonicalPath::into_path_buf)
}

/// Result of validating a registry entry against its on-disk marker.
///
/// The validated variants are the only ones a destructive op or a `list`
/// entry ever consumes. The stale variants degrade to `None` at the API
/// boundary (see [`resolve_registered_workweave`]) — a foreign or stale
/// index cannot direct action; doctor is the one channel that surfaces
/// these as findings.
#[derive(Debug)]
pub enum RegistryEntryValidation {
    /// The recorded path has a `.rwv-workweave` marker whose `primary`
    /// canonicalizes to the queried primary AND whose `project` matches the
    /// queried project. Safe to act on.
    Valid,
    /// The recorded path does not exist on disk.
    MissingDirectory,
    /// The recorded path exists but has no `.rwv-workweave` marker.
    MissingMarker,
    /// The marker's `primary` does not canonicalize to the queried primary.
    ForeignPrimary,
    /// The marker's `project` differs from the queried project.
    ProjectMismatch { actual: ProjectName },
    /// Reading or parsing the marker failed. Retained separately from
    /// `MissingMarker` so callers can distinguish "file absent" from
    /// "file present but broken".
    MarkerUnreadable { detail: String },
    /// The marker names a field or a value this rwv does not know: a newer
    /// rwv wrote it, and nothing restores it from the index.
    MarkerNewer { detail: String },
}

/// Validate a registry entry against its on-disk `.rwv-workweave` marker.
///
/// This is the single chokepoint every consumer routes through before acting
/// on a registered path. Correctness against a stale/foreign index depends on
/// this check running.
pub fn validate_registry_entry(
    primary: &CanonicalPath,
    project: &ProjectName,
    path: &Path,
) -> RegistryEntryValidation {
    if !path.exists() {
        return RegistryEntryValidation::MissingDirectory;
    }
    let marker = match WorkweaveMarker::read(path) {
        Ok(Some(m)) => m,
        Ok(None) => return RegistryEntryValidation::MissingMarker,
        Err(e) if crate::known_schema::is_written_by_newer(&e) => {
            return RegistryEntryValidation::MarkerNewer {
                detail: format!("{e:#}"),
            }
        }
        Err(e) => {
            return RegistryEntryValidation::MarkerUnreadable {
                detail: format!("{e:#}"),
            }
        }
    };
    if !marker.names_primary(primary) {
        return RegistryEntryValidation::ForeignPrimary;
    }
    if marker.project() != project {
        return RegistryEntryValidation::ProjectMismatch {
            actual: marker.project().clone(),
        };
    }
    RegistryEntryValidation::Valid
}

/// The directory the index records for `(project, name)`, unvalidated.
pub fn recorded_workweave_dir(
    primary_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
) -> anyhow::Result<Option<PathBuf>> {
    Ok(workweave_index::lookup_raw(primary_root, project, name)?.map(CanonicalPath::into_path_buf))
}

/// Look up a workweave by `(project, name)` via the recorded registry,
/// validating the marker round-trip before returning the path.
///
/// Returns `Ok(Some(path))` only when the entry exists AND its marker
/// round-trips. Any failure mode — missing index, missing entry, stale entry,
/// foreign primary, project mismatch — returns `Ok(None)`. Callers wanting a
/// destructive-op guardrail should also call [`ensure_registered_workweave`],
/// which surfaces the failure mode as an actionable error instead of silently
/// treating it as "not found".
pub fn resolve_registered_workweave(
    primary_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
) -> anyhow::Result<Option<PathBuf>> {
    let raw = match workweave_index::lookup_raw(primary_root, project, name)? {
        Some(p) => p,
        None => return Ok(None),
    };
    refuse_another_in_its_place(primary_root, project, name)?;
    match validate_registry_entry(&CanonicalPath::of(primary_root), project, raw.as_path()) {
        RegistryEntryValidation::Valid => Ok(Some(raw.into_path_buf())),
        _ => Ok(None),
    }
}

/// A link in the place a workweave is recorded at.
pub(crate) struct LinkedPlace {
    link: PathBuf,
    id: WorkweaveId,
    /// What the marker behind the link says stands there, and its primary.
    leads_to: Option<(WorkweaveId, CanonicalPath)>,
    primary: CanonicalPath,
}

impl LinkedPlace {
    pub(crate) fn of(
        primary_root: &Path,
        project: &ProjectName,
        name: &WorkweaveName,
    ) -> anyhow::Result<Option<Self>> {
        let index = workweave_index::read(primary_root, project)?;
        let entry = index.as_ref().and_then(|index| index.workweaves.get(name));
        let Some((entry, link)) = entry.and_then(|entry| Some((entry, entry.link()?))) else {
            return Ok(None);
        };
        let marker = WorkweaveMarker::read(entry.path.as_path()).ok().flatten();
        Ok(Some(Self {
            link: link.to_path_buf(),
            id: WorkweaveId {
                project: project.clone(),
                name: name.clone(),
            },
            leads_to: marker.map(|marker| {
                let (project, name) = (marker.project().clone(), marker.name().clone());
                (WorkweaveId { project, name }, marker.primary().clone())
            }),
            primary: CanonicalPath::of(primary_root),
        }))
    }

    pub(crate) fn leads_home(&self) -> bool {
        let there = self.leads_to.as_ref();
        there.is_some_and(|(id, primary)| *id == self.id && *primary == self.primary)
    }

    pub(crate) fn describe(&self) -> String {
        let stands = format!(
            "{}, in the place of workweave `{}`",
            crate::vcs::a_link_stands(&self.link),
            self.id
        );
        match &self.leads_to {
            Some(_) if self.leads_home() => format!("{stands}, which was moved there"),
            Some((other, primary)) => format!(
                "{stands}; workweave `{other}` of the weave at {} stands there and is not touched",
                primary.as_path().display()
            ),
            None => format!("{stands}; what is there is not touched"),
        }
    }

    pub(crate) fn refuse(&self) -> anyhow::Error {
        let link = self.link.display();
        let way_on = match self.leads_home() {
            true => format!(
                "Take the link at {link} away, put the workweave at {} back there and run this \
                 again",
                CanonicalPath::of(&self.link).as_path().display()
            ),
            false => format!(
                "Take the link at {link} away, and put `{}` back there if you moved it",
                self.id
            ),
        };
        crate::refusal::refusal(
            RefusalKind::StaleRegistryEntry,
            format!("{}.\n{way_on}", self.describe()),
        )
    }
}

/// Refuse where workweave `name` is recorded at one directory with another.
fn refuse_a_shared_place(
    primary_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
) -> anyhow::Result<()> {
    let index = workweave_index::read(primary_root, project)?.unwrap_or_default();
    let sharing = index.sharing_with(name);
    if sharing.is_empty() {
        return Ok(());
    }
    let sharing: Vec<String> = sharing
        .into_iter()
        .map(|name| {
            let (project, name) = (project.clone(), name.clone());
            format!("`{}`", WorkweaveId { project, name })
        })
        .collect();
    crate::refuse!(
        RefusalKind::StaleRegistryEntry,
        "workweaves {} are recorded at one directory, {}, and nothing there was touched. This \
         keeps the record of the one it is, and records any other where its own checkouts are \
         registered, or drops its record:\n  {}",
        sharing.join(" and "),
        index.workweaves[name].path.as_path().display(),
        crate::workspace::rwv_line(primary_root, "doctor --fix")
    )
}

/// The directory the clones of `project` and its members register checkouts on
/// the branch of workweave `name` in, whatever stands there.
pub(crate) fn registered_place(
    views: &crate::views::Views,
    ws_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
) -> anyhow::Result<Option<PathBuf>> {
    let id = WorkweaveId {
        project: project.clone(),
        name: name.clone(),
    };
    let branch = EphemeralRefName::mint(&id.flat()).to_raw();
    let mut clones = vec![(project_vcs(), project_rel_dir(project))];
    for (path, entry) in load_manifest(ws_root, project)?.iter_entries() {
        clones.push((vcs_for(entry.vcs_type), path.as_path().to_path_buf()));
    }
    Ok(clones.into_iter().find_map(|(vcs, rel)| {
        let view = views.store(vcs.as_ref(), &ws_root.join(&rel)).ok()?;
        let registered = [view.holders(&branch), view.gone_holders(&branch)].concat();
        registered.into_iter().find_map(|dir| {
            let root = dir.ancestors().nth(rel.components().count())?;
            (root.join(&rel) == dir).then(|| root.to_path_buf())
        })
    }))
}

fn shared_places_owner(
    primary_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
) -> anyhow::Result<Option<WorkweaveName>> {
    let index = workweave_index::read(primary_root, project)?.unwrap_or_default();
    Ok(index.owner_among_sharing(project, name).cloned())
}

/// Refuse to remove from workweave `name` where a link stands in its place, or
/// where another workweave is recorded there too.
pub(crate) fn refuse_a_linked_workweave(
    primary_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
) -> anyhow::Result<()> {
    match LinkedPlace::of(primary_root, project, name)? {
        Some(linked) => Err(linked.refuse()),
        None => refuse_a_shared_place(primary_root, project, name),
    }
}

/// [`refuse_a_linked_workweave`] for the workweave a verb was entered in.
pub(crate) fn refuse_in_a_linked_workweave(
    ctx: &crate::workspace::WorkspaceContext,
) -> anyhow::Result<()> {
    match WorkweaveMarker::read(ctx.active_path())? {
        Some(marker) => {
            refuse_a_linked_workweave(ctx.primary_path(), marker.project(), marker.name())
        }
        None => Ok(()),
    }
}

/// Refuse a deletion from the workspace at `root` where `typed`, the way there
/// as the operator spelled it, goes through a link that stands in the place of
/// another workweave. `rerun` is the command that deletes there all the same.
pub(crate) fn refuse_in_the_place_of_another(
    typed: &Path,
    root: &Path,
    rerun: &str,
) -> anyhow::Result<()> {
    let there = CanonicalPath::of(root);
    let mut way = PathBuf::new();
    for part in typed.components() {
        match part {
            std::path::Component::ParentDir => {
                way.pop();
            }
            part => way.push(part),
        }
    }
    let link = way
        .ancestors()
        .filter_map(|at| Some((CanonicalPath::of(at.parent()?), at.file_name()?)))
        .filter(|(folder, _)| !there.contains(folder))
        .map(|(folder, name)| folder.as_path().join(name))
        .find(|at| crate::vcs::is_a_link(at) && there.contains(&CanonicalPath::of(at)));
    let Some(link) = link else { return Ok(()) };
    if !is_anothers_place(&link, WorkweaveMarker::read(root).ok().flatten())? {
        return Ok(());
    }
    crate::refuse!(
        RefusalKind::StaleRegistryEntry,
        "{}, in the place of another workweave. Nothing was changed. To delete from the workspace \
         it leads to:\n  {rerun}\nTo delete from the workweave whose place it is, take the link \
         away and put that workweave back first",
        crate::vcs::a_link_stands(&link),
    )
}

/// Whether another workweave than the one `behind` marks was put at `link`. The
/// index of that one's weave says so; of another weave's, the name does, or for
/// two of one name the folder.
fn is_anothers_place(link: &Path, behind: Option<WorkweaveMarker>) -> anyhow::Result<bool> {
    let name = link.file_name().unwrap_or_default().to_string_lossy();
    let mut same_name = false;
    if let Some(behind) = behind {
        let primary = behind.primary().as_path();
        for id in registered_workweaves(primary) {
            match LinkedPlace::of(primary, &id.project, &id.name)? {
                Some(linked) if linked.link == link => return Ok(!linked.leads_home()),
                _ => {}
            }
        }
        let (project, own) = (behind.project().clone(), behind.name().clone());
        same_name = WorkweaveId { project, name: own }.flat().as_str() == name;
    }
    let folder = link.parent().unwrap_or(link);
    let beside = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let keeps_workweaves = folder.ends_with(".workweaves")
        || beside
            .map(|at| at.path())
            .any(|at| !crate::vcs::is_a_link(&at) && WorkweaveMarker::path_in(&at).exists());
    Ok(crate::naming::has_flat_address_shape(&name) && (!same_name || keeps_workweaves))
}

/// Refuse to act on what a link in the place of workweave `name` leads to,
/// where that is not the workweave itself.
pub(crate) fn refuse_another_in_its_place(
    primary_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
) -> anyhow::Result<()> {
    match LinkedPlace::of(primary_root, project, name)? {
        Some(linked) if !linked.leads_home() => Err(linked.refuse()),
        _ => match shared_places_owner(primary_root, project, name)? {
            Some(owner) if owner != *name => refuse_a_shared_place(primary_root, project, name),
            _ => Ok(()),
        },
    }
}

/// The reverse of [`resolve_registered_workweave`]: given `path`, the name
/// `project`'s registry has recorded for it, found by matching filesystem
/// identity against every recorded entry.
///
/// For a caller that holds a path and needs the identity the registry gave
/// it. A caller with no entry to find has
/// [`crate::workspace::workweave_name_in`], which reads the basename against
/// the project it already holds — a syntax question, not a registry one.
pub fn workweave_name_for_path(
    primary_root: &Path,
    project: &ProjectName,
    path: &Path,
) -> anyhow::Result<Option<WorkweaveName>> {
    Ok(workweave_index::read(primary_root, project)?
        .and_then(|index| index.entry_at(path).map(|(name, _)| name.clone())))
}

/// Every `(project, name)` pair any project's registry records, sorted.
///
/// The population a `-w` address is resolved against: rwv renders these and
/// keeps the ones that spell what the operator typed, so an address resolves
/// to a workweave that is recorded or to none at all. Weave-wide rather than
/// per-project because the address does not say which project it names until
/// it has matched one.
///
/// Recorded, not validated: whether the matched entry still round-trips
/// through its marker is [`resolve_registered_workweave`]'s question, asked
/// once a pair is in hand.
pub fn registered_workweaves(primary_root: &Path) -> Vec<WorkweaveId> {
    let mut out = Vec::new();
    for project in crate::workspace::discover_projects(primary_root) {
        let Ok(Some(index)) = workweave_index::read(primary_root, &project) else {
            continue;
        };
        for name in index.workweaves.into_keys() {
            out.push(WorkweaveId {
                project: project.clone(),
                name,
            });
        }
    }
    out.sort();
    // A project reached twice by the walk would otherwise present one
    // workweave as two, and two matches is how a caller is told an address
    // names more than one workweave.
    out.dedup();
    out
}

/// Return the registered path for a workweave AND require the marker
/// round-trip to succeed, or the directory to be gone: what is left of a
/// workweave whose directory is gone is its entry and its registrations,
/// which a delete removes. Used by destructive ops (`delete`, retire).
///
/// A missing entry surfaces as an actionable "no such workweave" error
/// rather than falling back to any computed path — the reconstruction
/// code path is intentionally deleted from this module, so an unknown name
/// simply has no on-disk address rwv is willing to invent.
///
/// A stale-or-foreign entry (found in the index but round-trip fails)
/// surfaces as a *distinct* error naming the specific validation failure,
/// so the operator sees the right remediation ("run `rwv doctor --fix`,
/// then retry", not "did you make a typo in the name").
pub fn ensure_registered_workweave(
    views: &crate::views::Views,
    primary_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
) -> anyhow::Result<PathBuf> {
    let raw = match workweave_index::lookup_raw(primary_root, project, name)? {
        Some(p) => p,
        None => crate::refuse!(
            RefusalKind::NoSuchWorkweave,
            "no workweave named `{}` is recorded for project `{}` — either it \
             was never created, was already deleted, or exists on disk without \
             a registry entry (run `rwv doctor` to detect and adopt orphans)",
            name.as_str(),
            project.as_str()
        ),
    };
    refuse_a_linked_workweave(primary_root, project, name)?;
    match validate_registry_entry(&CanonicalPath::of(primary_root), project, raw.as_path()) {
        RegistryEntryValidation::Valid => {
            crate::workspace::require_agreement(
                views,
                &CanonicalPath::of(primary_root),
                project,
                raw.as_path(),
            )?;
            Ok(raw.into_path_buf())
        }
        RegistryEntryValidation::MissingDirectory => Ok(raw.into_path_buf()),
        RegistryEntryValidation::MissingMarker => crate::refuse!(
            RefusalKind::StaleRegistryEntry,
            "workweave `{}` is recorded at {} but the directory has no \
             `.rwv-workweave` marker — refusing to touch it. Run `rwv doctor --fix`, \
             which restores the marker from the index and the checkout relation, \
             then retry.",
            name.as_str(),
            raw.as_path().display()
        ),
        RegistryEntryValidation::ForeignPrimary => crate::refuse!(
            RefusalKind::StaleRegistryEntry,
            "workweave `{}` is recorded at {} but the marker's `primary` \
             does not match this workspace — refusing to touch a foreign \
             workweave. This can arise from a hand-edited registry; run \
             `rwv doctor --fix` to restore the marker from the index and the \
             checkout relation, then retry.",
            name.as_str(),
            raw.as_path().display()
        ),
        RegistryEntryValidation::ProjectMismatch { actual } => crate::refuse!(
            RefusalKind::StaleRegistryEntry,
            "workweave `{}` is recorded at {} but the marker records project \
             `{}`, not `{}` — refusing to touch it; run `rwv doctor --fix` to \
             restore the marker from the index and the checkout relation, then retry",
            name.as_str(),
            raw.as_path().display(),
            actual.as_str(),
            project.as_str()
        ),
        RegistryEntryValidation::MarkerNewer { detail } => {
            crate::refuse!(RefusalKind::UnreadableMarker, "{detail}")
        }
        RegistryEntryValidation::MarkerUnreadable { detail } => crate::refuse!(
            RefusalKind::StaleRegistryEntry,
            "workweave `{}` is recorded at {} but its marker could not be \
             read ({detail}); refusing to touch it. Run `rwv doctor --fix` to \
             restore it from the index and the checkout relation, then retry.",
            name.as_str(),
            raw.as_path().display()
        ),
    }
}

/// Whether `observed` is a branch this workweave's namespace could have
/// produced: the flat name itself, or a legacy `{flat}/{segment}` name from
/// before the segment was dropped.
///
/// A plain `starts_with(flat)` is wrong in the direction that matters for a
/// report: deleting workweave `feat` would list project `p`'s unrelated
/// `p--feat2` as a leftover of `p--feat`. The `/` is what makes the legacy
/// form a *sub*-namespace rather than a longer sibling name.
///
/// The minted side is brought to the parse boundary with
/// [`EphemeralRefName::to_raw`], not with `to_string()`.
fn is_this_workweaves_namespace(observed: &RawRefName, flat: &EphemeralRefName) -> bool {
    let flat = flat.to_raw();
    observed == &flat
        || observed
            .as_str()
            .starts_with(&format!("{}/", flat.as_str()))
}

/// Copy `src` over `dst`, a file or a directory, below `root`. Nothing is
/// written at a link or through one: it stays, and one line names it. A link
/// the source holds too, leading to the same words, is what a copy would make.
fn copy_over(root: &Path, entry: &str, src: &Path, dst: &Path) -> anyhow::Result<()> {
    if let Some(link) = crate::workspace::link_below(root, dst) {
        let same = link == dst && std::fs::read_link(src).ok() == std::fs::read_link(dst).ok();
        if !same {
            eprintln!(
                "rwv workweave create: {entry}: {}; the primary's was not copied",
                crate::vcs::a_link_stands(&link)
            );
        }
        return Ok(());
    }
    let standing = std::fs::metadata(src);
    if standing.is_ok_and(|standing| !standing.is_dir() && !standing.is_file()) {
        eprintln!(
            "rwv workweave create: {entry}: {} is no file, folder or link, and was not copied",
            src.display()
        );
        return Ok(());
    }
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for child in std::fs::read_dir(src)?.flatten() {
            copy_over(root, entry, &child.path(), &dst.join(child.file_name()))?;
        }
    } else {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(src, dst)?;
    }
    Ok(())
}

/// Remove orphan worktree registrations from a list of repos.
///
/// For each `(repo_abs, worktree_path)` pair, attempts `git worktree remove
/// --force <worktree_path>` first (cleans up both the on-disk directory and
/// the `.git/worktrees/` registration). If `remove` fails because the
/// on-disk directory is already gone, falls back to dropping that path's
/// stale administrative entry.
///
/// `create_workweave` clears any orphan registrations a previous partial
/// create left with it, before it makes anything.
///
/// # API contract for callers
///
/// ```text
/// prune_orphan_worktrees_for(&[
///     (repo_abs_path, worktree_dest_path),
///     ...
/// ]);
/// ```
///
/// The function is best-effort: errors are logged to stderr but do not
/// propagate, so a single prune failure does not block cleanup of subsequent
/// repos. This matches `delete_workweave`'s existing "continue on error, collect
/// at the end" pattern — orphan refs in a secondary repo should not prevent
/// the workweave dir from being removed.
/// `remove_dir_all` that outlasts a just-exited child's file handles.
///
/// On Windows a process that exited can hold its handles open for a beat
/// while the OS releases them, and the git children this module runs finish
/// immediately before their repo trees are removed — deletion then fails
/// with `ERROR_SHARING_VIOLATION` (os error 32), an error that resolves
/// itself when the handle closes. A bounded retry outlasts the release
/// without masking a tree something genuinely holds; every other error, and
/// every error elsewhere, returns on first sight.
pub(crate) fn remove_tree_outlasting_child_handles(dir: &Path) -> std::io::Result<()> {
    outlasting_child_handles(|| std::fs::remove_dir_all(dir))
}

/// `remove`, retried as [`remove_tree_outlasting_child_handles`] is.
pub(crate) fn outlasting_child_handles(
    remove: impl Fn() -> std::io::Result<()>,
) -> std::io::Result<()> {
    let mut last: Option<std::io::Error> = None;
    for _ in 0..10 {
        match remove() {
            Ok(()) => return Ok(()),
            Err(e) if cfg!(windows) && e.raw_os_error() == Some(32) => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.expect("loop exits early unless a retryable error was seen"))
}

/// Make every directory under `dir` one this process can empty, and return
/// the ones it cannot, outermost only.
///
/// An entry is removed through the directory holding it, so a directory
/// without owner write stops a recursive removal partway: Go's module cache is
/// read-only by design. Granting the owner bits on a directory this process
/// owns outlives nothing, since the tree is about to go. A directory another
/// user owns cannot be granted them (a container's root-owned cache, say), and
/// is returned unentered when it denies this process read, write or search.
#[cfg(unix)]
fn grant_removal_under(dir: &Path) -> Vec<PathBuf> {
    grant_removal_as(dir, crate::test_pause::effective_uid())
}

/// On Windows an entry carrying the read-only attribute refuses deletion, and
/// a directory whose ACL denies this process `DELETE` or listing cannot be
/// emptied and removed. The attribute is cleared wherever this process may
/// clear it; a directory it cannot open for removal is returned unentered.
#[cfg(windows)]
fn grant_removal_under(dir: &Path) -> Vec<PathBuf> {
    let mut denied = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        if !opens_for_removal(&current) {
            denied.push(current);
            continue;
        }
        clear_read_only(&current);
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => pending.push(entry.path()),
                Ok(_) => clear_read_only(&entry.path()),
                Err(_) => {}
            }
        }
    }
    denied.sort();
    denied
}

#[cfg(windows)]
fn clear_read_only(path: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return;
    };
    let mut permissions = meta.permissions();
    if permissions.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        let _ = std::fs::set_permissions(path, permissions);
    }
}

/// Whether this process may open `dir` to list and delete it: refused only
/// where the system denies the access, so a directory gone or in use is left
/// to the removal to report.
#[cfg(windows)]
fn opens_for_removal(dir: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let opened = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (DELETE | FILE_LIST_DIRECTORY).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    };
    match opened {
        Ok(handle) => {
            let _ = unsafe { CloseHandle(handle) };
            true
        }
        Err(e) => e.code() != ERROR_ACCESS_DENIED.to_hresult(),
    }
}

#[cfg(not(any(unix, windows)))]
fn grant_removal_under(_dir: &Path) -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(unix)]
fn grant_removal_as(dir: &Path, euid: u32) -> Vec<PathBuf> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    const OWNER_RWX: u32 = 0o700;
    let mut denied = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&current) else {
            continue;
        };
        let mode = meta.permissions().mode();
        if meta.uid() == euid {
            if mode & OWNER_RWX != OWNER_RWX {
                let _ = std::fs::set_permissions(
                    &current,
                    std::fs::Permissions::from_mode(mode | OWNER_RWX),
                );
            }
        } else if nix::unistd::access(
            &current,
            nix::unistd::AccessFlags::R_OK
                | nix::unistd::AccessFlags::W_OK
                | nix::unistd::AccessFlags::X_OK,
        )
        .is_err()
        {
            denied.push(current);
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        pending.extend(
            entries
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path()),
        );
    }
    denied.sort();
    denied
}

/// Open what under `dir` is closed to its removal, and refuse, having removed
/// nothing of `what`, where another user's directory stays closed.
pub(crate) fn open_for_removal(dir: &Path, what: &str, rerun: &str) -> anyhow::Result<()> {
    const SHOWN: usize = 5;
    let denied = grant_removal_under(dir);
    if denied.is_empty() {
        return Ok(());
    }
    let more = match denied.len().saturating_sub(SHOWN) {
        0 => String::new(),
        more => format!("\n  and {more} more"),
    };
    crate::refuse!(
        RefusalKind::UnremovableEntries,
        "cannot remove {what}: {} director(ies) in it belong to another \
         user and deny this one the write it needs to empty them:\n  {}{more}\n\
         Nothing was removed. Remove them, or give them to this user, then run \
         `{rerun}`.",
        denied.len(),
        denied
            .iter()
            .take(SHOWN)
            .map(|dir| dir.display().to_string())
            .collect::<Vec<_>>()
            .join("\n  "),
    );
}

pub fn prune_orphan_worktrees_for(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    pairs: &[(PathBuf, PathBuf)],
) {
    for (repo_abs, worktree_path) in pairs {
        if worktree_path.exists() {
            // Directory still on disk — use `remove --force` which handles
            // both the on-disk tree and the `.git/worktrees/` registration.
            if let Err(e) = remove_linked(vcs, views, repo_abs, worktree_path, None) {
                eprintln!(
                    "rwv workweave rollback: warning: could not remove the linked checkout {}: {e:#}",
                    worktree_path.display()
                );
            }
        }
        // Always prune stale entries regardless of remove outcome.
        if let Err(e) = prune_registrations_under(vcs, views, repo_abs, worktree_path) {
            eprintln!(
                "rwv workweave rollback: warning: pruning the records of gone checkouts failed in {}: {e:#}",
                repo_abs.display()
            );
        }
    }
}

/// Build the `(repo_abs, worktree_dest)` pairs that
/// [`prune_orphan_worktrees_for`] operates on: `repo_abs =
/// source_root/<repo_path>`, `worktree_dest = workweave_dir/<repo_path>`.
fn orphan_prune_pairs(
    manifest: &Manifest,
    source_root: &Path,
    workweave_dir: &Path,
) -> Vec<(PathBuf, PathBuf)> {
    manifest
        .iter_repo_paths()
        .map(|repo_path| {
            (
                source_root.join(repo_path.as_path()),
                workweave_dir.join(repo_path.as_path()),
            )
        })
        .collect()
}

/// What one create attempt did to the branch it was placed on.
///
/// Rollback must not destroy a branch this create merely **adopted**:
/// deleting one takes a unique commit with it. The distinction is
/// [`crate::vcs::create_on`]'s answer, and this enum is where the call site
/// parks it.
enum RefBirth {
    /// `create_on` answered [`RefOrigin::Authored`]: this call wrote
    /// the ref.
    Authored,
    /// The birth call returned `Err`. `git worktree add -b` writes the branch
    /// *before* it runs post-checkout hooks, so a hook-rejected add leaves the
    /// ref behind; whatever stands at the name now is at the start point or
    /// absent.
    AuthoredOrAbsent,
    /// A branch of that name was already there. **Never** this create's to
    /// destroy.
    Adopted,
}

impl From<RefOrigin> for RefBirth {
    fn from(authorship: RefOrigin) -> Self {
        match authorship {
            RefOrigin::Authored => Self::Authored,
            RefOrigin::Adopted => Self::Adopted,
        }
    }
}

/// One repo's branch state for rollback: the branch the create placed the
/// checkout on, and what the birth call did with it.
struct RefAttempt {
    found: FoundBranch,
    birth: RefBirth,
}

/// Takes back a workweave create that did not finish: by [`Self::roll_back`],
/// whose lines the caller adds to its error, else on drop, which prints them.
///
/// It takes back what the create made and nothing else. A person takes no lock
/// and may be at work anywhere in the workweave, so each thing is looked at as
/// it stands right before it goes, a checkout goes only by the engine's own
/// removal, and what cannot be looked at stays.
struct CreateRollbackGuard<'v> {
    /// The handle the create ran through, used again to undo it. One create
    /// spans every repo in the manifest, so this is the backend of the
    /// workweave rather than of any one repo: a manifest whose entries
    /// declared different backends would need one handle per recorded
    /// worktree, not one per guard.
    vcs: Box<dyn Vcs>,
    views: &'v crate::views::Views,
    workweave_dir: PathBuf,
    project: &'v ProjectName,
    manifest: &'v Manifest,
    /// `(store, checkout)` of each checkout whose making was begun.
    checkouts: Vec<(PathBuf, PathBuf)>,
    /// Every branch this attempt placed a checkout on, with what the birth
    /// call then did.
    ref_attempts: Vec<RefAttempt>,
    /// `(path under the root, source)` of each `[workweave]` copy or link
    /// whose writing was begun.
    copied: Vec<(PathBuf, PathBuf)>,
    linked: Vec<(PathBuf, PathBuf)>,
    /// Whether the integrations' hooks may have run.
    activating: bool,
    defused: bool,
}

impl<'v> CreateRollbackGuard<'v> {
    fn new(
        vcs: Box<dyn Vcs>,
        views: &'v crate::views::Views,
        workweave_dir: PathBuf,
        project: &'v ProjectName,
        manifest: &'v Manifest,
    ) -> Self {
        Self {
            vcs,
            views,
            workweave_dir,
            project,
            manifest,
            checkouts: Vec::new(),
            ref_attempts: Vec::new(),
            copied: Vec::new(),
            linked: Vec::new(),
            activating: false,
            defused: false,
        }
    }

    /// Record a checkout about to be made. Before the birth call: one that
    /// fails can leave a checkout behind.
    fn record_checkout(&mut self, store: PathBuf, dest: PathBuf) {
        self.checkouts.push((store, dest));
    }

    /// Record what the birth call did with the branch.
    ///
    /// Call this AFTER `create_on` returns, with whatever it
    /// returned — including on the `Err` path, where
    /// [`RefBirth::AuthoredOrAbsent`] is the honest verdict.
    fn record_ref_attempt(&mut self, found: FoundBranch, birth: RefBirth) {
        self.ref_attempts.push(RefAttempt { found, birth });
    }

    /// Commit the create — disable rollback. Call this only after
    /// `create_workweave` has fully succeeded.
    fn defuse(&mut self) {
        self.defused = true;
    }

    /// Take the create back, and return a line for each thing that stays, with
    /// why and the way on, and for each restore point made.
    fn roll_back(&mut self) -> Vec<String> {
        self.defused = true;
        let root = self.workweave_dir.clone();
        let generated = match self.activating {
            true => generated_names(&root, self.manifest),
            false => Vec::new(),
        };
        let link_at_root = crate::vcs::link_on_the_way(&root);
        let mut said: Vec<String> = Vec::new();
        if let Some(link) = &link_at_root {
            said.push(stays(&root, crate::vcs::a_link_stands(link)));
            said.push(take_link_away(link));
        } else if let Err(e) =
            crate::activate::unsurface_project(&root, self.project, self.manifest)
        {
            eprintln!("rwv workweave rollback: warning: {e:#}");
        }
        let mut standing: Vec<&(PathBuf, PathBuf)> = Vec::new();
        let mut half_deleted: Vec<&Path> = Vec::new();
        for checkout in &self.checkouts {
            let (store, dest) = checkout;
            let Err(e) = self.take_out(store, dest, &mut said) else {
                continue;
            };
            if is_absent(dest) {
                eprintln!(
                    "rwv workweave rollback: warning: {}: {e:#}",
                    store.display()
                );
                half_deleted.push(dest);
                continue;
            }
            said.push(self.checkout_stays(store, dest, &e));
            standing.push(checkout);
        }
        let before = said.len();
        self.take_back(Path::new(""), &generated, &standing, &mut said);
        for dest in half_deleted {
            if let Some(trash) = crate::trash::beside(dest).filter(|trash| !is_absent(trash)) {
                said.push(format!(
                    "what is left of {} is in {}, and is not whole",
                    dest.display(),
                    trash.display()
                ));
            }
        }
        let mut made_again = false;
        for (store, dest) in &self.checkouts {
            let begun = self
                .views
                .store(self.vcs.as_ref(), store)
                .is_ok_and(|view| {
                    let mut writes = view.linked_writes.iter();
                    writes.any(|write| write.dir == *dest)
                });
            if let (true, Some(link)) = (begun, crate::vcs::link_on_the_way(dest)) {
                let line = take_link_away(&link);
                if !said.contains(&line) {
                    said.push(line);
                }
                said.push(format!(
                    "`rwv doctor --fix` then ends what rwv had begun at {}, which may make the \
                     checkout there again",
                    dest.display()
                ));
                made_again = true;
            }
        }
        if link_at_root.is_some() {
            let first = match made_again {
                true => format!("where it does, delete {}; ", root.display()),
                false => String::new(),
            };
            said.push(format!("{first}this workweave can be created again"));
        }
        let went = std::fs::remove_dir(&root);
        if let (Err(e), false, None) = (went, is_absent(&root), &link_at_root) {
            if said.len() == before && standing.is_empty() {
                said.push(stays(&root, e));
            }
            let first = match standing.is_empty() {
                true => "",
                false => "once no checkout stands there, ",
            };
            said.push(format!(
                "{first}move what you want to keep out of {}, then delete what is left of it, \
                 and this workweave can be created again",
                root.display(),
            ));
        }
        self.views.waited();
        said.extend(self.undo_ref_births());
        said
    }

    /// Remove the checkout of `store` at `dest` as it stands now, where there
    /// is one, naming in `said` each restore point that keeps what it held,
    /// also where the removal then failed.
    fn take_out(&self, store: &Path, dest: &Path, said: &mut Vec<String>) -> Result<(), VcsError> {
        let (vcs, views) = (self.vcs.as_ref(), self.views);
        let before = views.store(vcs, store)?.kept.backups.clone();
        let mut kept = Vec::new();
        let taken = self.take_out_keeping(store, dest, &mut kept);
        views.waited();
        if let (Err(_), Ok(now)) = (&taken, views.store(vcs, store)) {
            let since = now.kept.backups.iter();
            kept.extend(since.filter(|backup| !before.contains(backup)).cloned());
        }
        for (n, backup) in kept.iter().enumerate() {
            if kept[..n].iter().all(|named| named.name != backup.name) {
                said.push(format!(
                    "what {} held that no branch does is kept as restore point {} \
                     (`rwv restore-point list`)",
                    dest.display(),
                    backup.name
                ));
            }
        }
        taken
    }

    /// [`Self::take_out`], its restore points put in `kept` as they are made.
    fn take_out_keeping(
        &self,
        store: &Path,
        dest: &Path,
        kept: &mut Vec<crate::vcs::Backup>,
    ) -> Result<(), VcsError> {
        let (vcs, views) = (self.vcs.as_ref(), self.views);
        if crate::vcs::link_on_the_way(dest).is_none() {
            let how = crate::vcs::RecoverHow::Resolve;
            if let crate::vcs::LinkedRecovered::Finished { kept: backup, .. } =
                views.recover_linked(vcs, store, dest, how)?
            {
                kept.extend(backup);
            }
            views.waited();
            let view = views.store(vcs, store)?;
            let mut standing = view.checkouts.iter().filter(|reg| !reg.gone);
            if standing.any(|reg| CanonicalPath::of(&reg.dir).same_directory(dest)) {
                kept.extend(remove_linked(vcs, views, store, dest, None)?.kept);
            }
        }
        for reg in &views.store(vcs, store)?.checkouts {
            if !reg.dir.ancestors().any(|dir| dir == dest) {
                continue;
            }
            if let Some(at) = &reg.at {
                let counted = crate::vcs::RemoteTracking::Counted;
                if !views
                    .reached_by_no_branch(vcs, store, at, counted)?
                    .is_empty()
                {
                    kept.push(views.store_write(vcs, store, |store, _| {
                        let source = crate::vcs::BackupSource::DetachedHead;
                        let (witness, effect) = store.keep(&source, at, None)?;
                        Ok((witness.backup().clone(), effect))
                    })?);
                }
            }
            drop_gone(vcs, views, store, &reg.dir)?;
        }
        Ok(())
    }

    /// The line for the checkout at `dest`, whose removal answered `why`.
    fn checkout_stays(&self, store: &Path, dest: &Path, why: &VcsError) -> String {
        if let Some(link) = crate::vcs::link_on_the_way(dest) {
            return format!("{}; {}", stays(dest, why), take_link_away(&link));
        }
        let vcs = self.vcs.as_ref();
        let spelled = |action, checkout: &Path| {
            crate::vcs::spelled(vcs, action)
                .replace("<checkout>", &crate::workspace::quoted(checkout))
                .replace("<worktree>", &crate::workspace::quoted(dest))
        };
        let at = CanonicalPath::of(dest);
        let view = self.views.store(vcs, store).ok();
        let registered = view.as_ref().and_then(|view| {
            let mut checkouts = view.checkouts.iter();
            checkouts.find(|reg| CanonicalPath::of(&reg.dir) == at)
        });
        let on_no_branch = registered.is_none_or(|reg| reg.holds.is_none());
        let begun = view.as_ref().and_then(|view| {
            let mut writes = view.linked_writes.iter();
            writes.find(|write| CanonicalPath::of(&write.dir) == at)
        });
        let half_removed = begun
            .and_then(|write| write.interrupted.as_ref())
            .is_some_and(|write| write.operation == crate::vcs::Operation::RemoveCheckout);
        let mut steps = vec![match half_removed {
            true => "its removal had begun, so what is left there is not whole".to_owned(),
            false => "take out of it what you want to keep".to_owned(),
        }];
        if on_no_branch {
            let keep = crate::vcs::Action::CreateBranch {
                name: "<branch>",
                at: "HEAD",
            };
            steps.push(format!("`{}` keeps its commits", spelled(keep, dest)));
        }
        if registered.is_some_and(is_locked) {
            let unlock = crate::vcs::Action::UnlockCheckout("<worktree>");
            steps.push(format!("`{}` unlocks it", spelled(unlock, store)));
        }
        if !half_removed {
            let remove = crate::vcs::Action::RemoveCheckout("<worktree>");
            steps.push(format!("`{}` removes it", spelled(remove, store)));
        }
        if begun.is_some() {
            steps.push("`rwv doctor --fix` ends what rwv had begun there".to_owned());
        }
        format!("{}; {}", stays(dest, why), steps.join("; "))
    }

    /// Whether what stands at `rel` under the root is as this create wrote it.
    fn made(&self, rel: &Path, generated: &[String]) -> bool {
        let name = rel.file_name().unwrap_or_default().to_string_lossy();
        if name.starts_with(".rwv") || generated.iter().any(|made| Path::new(made) == rel) {
            return true;
        }
        let at = self.workweave_dir.join(rel);
        let of = |written: &[(PathBuf, PathBuf)], is_as: &dyn Fn(&Path) -> bool| {
            let mut sources = written.iter().filter(|(entry, _)| entry == rel);
            sources.any(|(_, source)| is_as(source))
        };
        match at.is_symlink() {
            true => of(&self.linked, &|source| {
                resolve(&at).is_ok_and(|to| resolve(source).is_ok_and(|from| to == from))
            }),
            false => of(&self.copied, &|source| {
                same_tree(&at, source, Copied::SoFar)
            }),
        }
    }

    /// Whether this create makes the directory `rel` to hold what it writes.
    fn holds_made(&self, rel: &Path) -> bool {
        let checkouts = self.checkouts.iter().map(|(_, dest)| dest.as_path());
        let written = self.copied.iter().chain(&self.linked);
        let written = written.filter_map(|(entry, _)| entry.parent());
        checkouts
            .filter_map(|dest| dest.strip_prefix(&self.workweave_dir).ok())
            .chain(written)
            .any(|path| path.ancestors().any(|dir| dir == rel))
    }

    /// Remove what this create made under `rel` and the directories that
    /// leaves empty, passing by the checkouts in `standing`; `said` takes a
    /// line for what else stays.
    fn take_back(
        &self,
        rel: &Path,
        generated: &[String],
        standing: &[&(PathBuf, PathBuf)],
        said: &mut Vec<String>,
    ) {
        let dir = self.workweave_dir.join(rel);
        if crate::vcs::link_on_the_way(&dir).is_some() {
            return;
        }
        let entries: std::io::Result<Vec<std::fs::DirEntry>> =
            std::fs::read_dir(&dir).and_then(|entries| entries.collect());
        let entries = match entries {
            Ok(entries) => entries,
            Err(_) if is_absent(&dir) => return,
            Err(e) => return said.push(stays(&dir, e)),
        };
        for entry in entries {
            let (rel, at) = (rel.join(entry.file_name()), entry.path());
            if standing.iter().any(|(_, checkout)| *checkout == at) {
                continue;
            }
            let is_dir = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if self.made(&rel, generated) {
                let removed = match is_dir {
                    true => remove_tree_outlasting_child_handles(&at),
                    false if at.is_symlink() => crate::symlink::remove(&at),
                    false => std::fs::remove_file(&at),
                };
                if let Err(e) = removed {
                    said.push(stays(&at, e));
                }
            } else if is_dir && self.holds_made(&rel) {
                self.take_back(&rel, generated, standing, said);
                let _ = std::fs::remove_dir(&at);
            } else {
                let mut written = self.copied.iter().chain(&self.linked);
                said.push(match written.find(|(entry, _)| *entry == rel) {
                    None => stays(&at, "this create did not make it"),
                    Some((_, source)) => {
                        stays(&at, format!("it differs from {} now", source.display()))
                    }
                });
            }
        }
    }

    /// Destroy the refs **this create authored**.
    ///
    /// Every destroy here holds a landed proof against the revision the
    /// create started the branch at, which [`DestroyProof::landed`] checks by
    /// ancestry. So the three ways this attempt's ref can look at rollback
    /// time are separated rather than collapsed:
    ///
    /// - present and reached by the start point → destroy it;
    /// - absent (the birth never reached the ref write) → nothing to destroy;
    /// - present and carrying a commit the start point does not reach →
    ///   something has committed on it since. Leave it and tell the operator.
    ///
    /// An [`RefBirth::Adopted`] ref is never destroyed at all, whatever its
    /// tip: this create did not write it. Nor is one a checkout still stands on.
    fn undo_ref_births(&self) -> Vec<String> {
        let vcs = self.vcs.as_ref();
        let mut failures: Vec<String> = Vec::new();

        for attempt in &self.ref_attempts {
            if matches!(attempt.birth, RefBirth::Adopted) {
                continue;
            }
            let found = &attempt.found;
            let store = found.store().to_path_buf();
            let held = self.views.store(vcs, &store).is_ok_and(|view| {
                let mut checkouts = view.checkouts.iter();
                checkouts.any(|reg| !reg.gone && reg.holds.as_ref() == Some(found.name()))
            });
            let rename = format!(
                "`git -C {word} branch -m {found} <branch>` keeps it under a name of yours, so \
                 this workweave can be created again",
                word = crate::workspace::quoted(&store),
            );
            if held {
                failures.push(format!(
                    "branch {found} in {} stays with the checkout that stands on it; {rename}",
                    store.display()
                ));
                continue;
            }
            match DestroyProof::landed(
                vcs,
                &store,
                Site::Local,
                found.name(),
                std::slice::from_ref(found.start()),
            ) {
                Ok(Some(proof)) => {
                    if let Err(e) = self.views.store_write(vcs, &store, |_, _| {
                        Ok(((), crate::vcs::destroy(vcs, proof)?))
                    }) {
                        eprintln!(
                            "rwv workweave rollback: warning: could not delete ephemeral \
                             branch {found} in {}: {e:#}",
                            store.display()
                        );
                        failures.push(format!(
                            "branch {found} in {repo} — delete manually with: \
                             git -C {word} branch -D {found}",
                            repo = store.display(),
                            word = crate::workspace::quoted(&store),
                        ));
                    }
                }
                Ok(None) => match self
                    .views
                    .store(vcs, &store)
                    .map(|view| view.resolved_tip(found.name()))
                {
                    Ok(None) => {}
                    _ => failures.push(format!(
                        "branch {found} in {repo} holds commits past the revision rwv created \
                         it at ({at}); left in place — inspect it with \
                         `git -C {word} log {found}`; {rename}",
                        repo = store.display(),
                        word = crate::workspace::quoted(&store),
                        at = found.start().display_str(),
                    )),
                },
                Err(e) => failures.push(format!(
                    "branch {found} in {repo} could not be checked: {e:#}",
                    repo = store.display(),
                )),
            }
        }

        failures
    }
}

impl Drop for CreateRollbackGuard<'_> {
    fn drop(&mut self) {
        if self.defused {
            return;
        }
        for line in self.roll_back() {
            eprintln!("rwv workweave rollback: {line}");
        }
    }
}

fn take_link_away(link: &Path) -> String {
    format!("take the link at {} away", link.display())
}

fn stays(at: &Path, why: impl std::fmt::Display) -> String {
    format!("{} stays: {why:#}", at.display())
}

/// Whether a person locked `checkout` so that nothing removes it.
fn is_locked(checkout: &crate::vcs::Registered) -> bool {
    let private = checkout.private_dir.as_ref();
    private.is_some_and(|private| private.join("locked").exists())
}

fn is_absent(path: &Path) -> bool {
    matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

/// What [`CreateRollbackGuard::roll_back`] says, as the end of an error.
fn rolled_back_note(said: &[String]) -> String {
    match said.is_empty() {
        true => String::new(),
        false => format!(
            "\n\nThe rollback took back what this create made. What it kept or left, and the way \
             on:\n  {}",
            said.join("\n  ")
        ),
    }
}

/// Pre-flight check: verify that every git repo involved in a workweave create
/// has at least one commit (i.e., HEAD resolves).
///
/// Checks:
/// - The project repo at `source_root/projects/<project>/` (if it is a git repo).
/// - Every repo listed in `manifest.repositories` at `source_root/<repo_path>/`.
///
/// Returns `Ok(())` when all repos are commit-bearing. Returns a structured
/// error naming every missing-HEAD path and the suggested fix for each.
///
/// Designed to be called BEFORE any disk mutation so that a fresh-project
/// failure leaves no partial workweave directory on disk.
pub fn preflight_check_heads(
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    source_root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> anyhow::Result<()> {
    let mut missing: Vec<String> = Vec::new();

    // Check project repo.
    let project_dir = project_dir(source_root, project);
    if views.handle(project_vcs, &project_dir).is_ok()
        && views.head(project_vcs, &project_dir).is_err()
    {
        missing.push(format!(
            "project {name} has no commits yet — commit its files \
             (`git -C {dir} add -A`, then \
             `git -C {dir} commit -m init`) before creating a workweave.",
            name = project.as_str(),
            dir = crate::workspace::quoted(&project_dir),
        ));
    }

    // Check each manifest repo.
    for (repo_path, entry) in &manifest.repositories {
        let vcs = vcs_for(entry.vcs_type);
        let repo_abs = source_root.join(repo_path.as_path());
        if views.handle(vcs.as_ref(), &repo_abs).is_ok()
            && views.head(vcs.as_ref(), &repo_abs).is_err()
        {
            missing.push(format!(
                "repo {path} has no commits yet — run \
                 `git -C {dir} commit --allow-empty -m init` to create an initial \
                 commit before creating a workweave.",
                path = repo_path.as_str(),
                dir = crate::workspace::quoted(&repo_abs),
            ));
        }
    }

    if missing.is_empty() {
        return Ok(());
    }

    crate::refuse!(
        RefusalKind::RepoWithoutCommits,
        "rwv workweave create: cannot create workweave — the following repos \
         have no commits yet:\n  {}",
        missing.join("\n  ")
    )
}

/// Refuse a create whose source workspace lacks the checkout of a member it
/// would fork, before any disk is touched.
fn preflight_check_sources(
    source_root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> anyhow::Result<()> {
    let absent: Vec<String> = manifest
        .repositories
        .keys()
        .filter(|repo_path| {
            source_root
                .join(repo_path.as_path())
                .symlink_metadata()
                .is_err()
        })
        .map(|repo_path| repo_path.as_str().to_owned())
        .collect();
    if absent.is_empty() {
        return Ok(());
    }
    crate::refuse!(
        RefusalKind::MissingCanonicalClone,
        "rwv workweave create: no checkout in {} to fork the workweave from for: {}; run \
         `rwv update --project {project}` there first to materialize them",
        source_root.display(),
        absent.join(", ")
    )
}

/// [`crate::share::populate_submodules`] for a member whose manifest entry
/// asks for `recurse-submodules`, reporting each under `prefix`; the count left
/// uninitialized.
pub(crate) fn populate_member_submodules(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    member: &Path,
    repo_path: &RepoPath,
    role: Role,
    recurse_submodules: SubmoduleRecursion,
    prefix: &str,
) -> crate::share::SubmodulePopulation {
    if recurse_submodules == SubmoduleRecursion::Skip
        || scan_uninitialized_submodules(member).is_empty()
    {
        return crate::share::SubmodulePopulation::default();
    }
    let populated = crate::share::populate_submodules(vcs, views, member, role, &Filesystem);
    populated.report(prefix, repo_path);
    populated
}

/// [`crate::share::fetch_submodules`] for the canonical clone of a member
/// whose manifest entry asks for `recurse-submodules`, reporting each under `prefix`.
pub(crate) fn fetch_member_submodules(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    canonical: &Path,
    repo_path: &RepoPath,
    role: Role,
    recurse_submodules: SubmoduleRecursion,
    prefix: &str,
) {
    if recurse_submodules == SubmoduleRecursion::Skip {
        return;
    }
    crate::share::fetch_submodules(vcs, views, canonical, role).report(prefix, repo_path);
}

/// Scan `.gitmodules` in `worktree_path` and return the submodule `path =`
/// values whose on-disk directory is empty (or absent), indicating that
/// submodules were never initialized.
///
/// Returns an empty `Vec` when:
/// - `.gitmodules` does not exist (no submodules declared), or
/// - all listed submodule paths are non-empty directories on disk.
///
/// This is a **local-only** check (stat the path; no network). A non-empty
/// submodule directory is assumed to be correctly initialized; this scanner
/// does not verify the content against any remote.
pub fn scan_uninitialized_submodules(worktree_path: &Path) -> Vec<String> {
    let gitmodules = worktree_path.join(".gitmodules");
    if !gitmodules.exists() {
        return Vec::new();
    }
    let content = match std::fs::read_to_string(&gitmodules) {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    // Parse `path = <value>` lines from .gitmodules. We don't need a full INI
    // parser — just extract the `path =` values.
    let mut empty_paths = Vec::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("path") {
            let rest = rest.trim();
            if let Some(value) = rest.strip_prefix('=') {
                let sub_path = value.trim();
                if sub_path.is_empty() {
                    continue;
                }
                let sub_dir = worktree_path.join(sub_path);
                // A submodule dir should be a non-empty directory. An absent
                // dir or an empty dir means submodule init has not run.
                let is_empty = if sub_dir.is_dir() {
                    std::fs::read_dir(&sub_dir)
                        .map(|mut rd| rd.next().is_none())
                        .unwrap_or(true)
                } else {
                    true
                };
                if is_empty {
                    empty_paths.push(sub_path.to_string());
                }
            }
        }
    }
    empty_paths
}

/// One repo's ephemeral-ref birth: what the rollback guard must be told, and
/// whether the birth call itself failed.
///
/// The two are separate because they fail at different moments. Anything that
/// goes wrong *before* the branch is placed is a plain `Err` from
/// [`birth_ephemeral_worktree`] — nothing was claimed, so there is nothing to
/// roll back. Once the birth is attempted the attempt is always reportable,
/// and a failed birth rides back inside `failure` rather than losing the
/// branch with it.
pub(crate) struct BirthOutcome {
    found: FoundBranch,
    birth: RefBirth,
    pub(crate) failure: Option<anyhow::Error>,
    /// How the born worktree's files were placed, when they were shared and
    /// the backend could say.
    pub(crate) placement: Option<FilePlacement>,
}

/// What a birth does with a branch of its name that already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BranchPolicy {
    /// A workweave being created: a leftover branch standing at the start
    /// point is the create's own partial result and is taken; one anywhere
    /// else is refused.
    Fresh,
    /// A workweave's own member being restored: the branch is checked out
    /// where it stands, never moved or deleted.
    Restore,
}

/// Where a born worktree's tracked files come from.
pub(crate) enum WorktreeFiles<'a> {
    /// The VCS writes every one.
    Written,
    /// Placed from the repository's other workspaces wherever the filesystem
    /// and the member's role allow; the VCS writes the rest.
    Shared(&'a dyn FilePrimitives, Role),
}

impl BirthOutcome {
    /// The birth's failure, when it had one.
    pub(crate) fn into_result(self) -> anyhow::Result<()> {
        match self.failure {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

/// The canonical store a checkout's refs actually live in.
///
/// `create` sees the *fork source* (`source_root/<repo>`, which is a linked
/// worktree when forking from another workweave) and `delete` sees the
/// workweave's own checkout; both must resolve to the same store, or a branch
/// a create made is invisible to the delete that has to judge it. Resolving
/// through git's common-dir is what makes that true — the path each verb
/// happens to hold is not.
pub(crate) fn store_behind(vcs: &dyn Vcs, views: &crate::views::Views, checkout: &Path) -> PathBuf {
    resolved_worktree_parent(vcs, views, checkout, checkout).into_path_buf()
}

/// A member worktree [`materialize_member`] gave a workweave.
pub(crate) struct Materialized {
    /// The revision its HEAD stands at.
    pub(crate) at: ResolvedRevisionId,
    /// How its files were placed, when the backend could say.
    pub(crate) files: Option<FilePlacement>,
    /// What survived in the canonical clone for it, and so what was done.
    pub(crate) relink: Relink,
    pub(crate) branch: Option<RawRefName>,
}

/// How [`materialize_member`] gave a workweave its member's worktree, decided
/// by what the canonical clone still held for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Relink {
    /// The clone still registered the checkout: HEAD and index are as they
    /// were, and the files too, or where none stood, those the index has.
    Repaired,
    /// The workweave's branch survived and the checkout was put on it where
    /// it stands.
    Attached,
    /// Neither survived: the branch was created at the revision asked for.
    Created,
}

impl Materialized {
    /// What was done, for a line naming the checkout before it.
    pub(crate) fn summary(&self) -> String {
        let at = self.at.id().short();
        let on = match &self.branch {
            Some(branch) => format!("on `{branch}`"),
            None => "detached".to_owned(),
        };
        match (self.relink, &self.branch) {
            (Relink::Repaired, _) => format!(
                "brought back from the record the canonical clone kept of it, {on} at {at}, with \
                 the changes marked for its next commit (`git diff --cached` there shows them)"
            ),
            (_, None) => format!("detached at {at}"),
            (Relink::Attached, Some(branch)) => {
                format!("attached to its branch `{branch}` at its own tip {at}")
            }
            (Relink::Created, Some(branch)) => format!("on branch `{branch}`, created at {at}"),
        }
    }
}

/// Give the workweave at `workweave_dir` the workspace it lacks for
/// `repo_path`: nothing at the slot, a symlink there (unlinked first; what it
/// pointed at is never touched), or a checkout whose link to the canonical
/// clone under `primary_root` dangles.
///
/// What the canonical clone still holds decides how, and no ref is moved or
/// deleted to get there:
/// - a registration of the slot: the link is repaired, or the directory made
///   again as recorded;
/// - the workweave's ephemeral branch: the worktree is attached to it at its
///   own tip, which may hold commits the lock does not;
/// - neither: the branch is created at `start`.
///
/// A registration that does not read and whose directory is gone is dropped
/// first, unless it is locked. A dangling checkout keeps its files: they are registered in place.
/// A link standing at the slot holds no checkout: it is removed first, and
/// what it points at is left as it is.
///
/// With [`BranchPolicy::Fresh`] a surviving branch is not attached: the
/// worktree must stand at `start`, so a branch standing elsewhere is refused
/// as a workweave create refuses it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn materialize_member(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    primary_root: &Path,
    workweave_dir: &Path,
    project: &ProjectName,
    workweave: &WorkweaveName,
    repo_path: &RepoPath,
    role: Role,
    recurse_submodules: SubmoduleRecursion,
    start: &str,
    policy: BranchPolicy,
    key: Option<&crate::vcs::RecordKey>,
) -> anyhow::Result<Materialized> {
    let canonical = primary_root.join(repo_path.as_path());
    if !canonical.exists() {
        crate::refuse!(
            RefusalKind::MissingCanonicalClone,
            "canonical clone for {repo_path} missing at {}; \
             run `rwv update --project {project}` at the primary weave first to materialize it \
             there",
            canonical.display()
        );
    }
    let dest = workweave_dir.join(repo_path.as_path());
    if dest.is_symlink() {
        let target = std::fs::read_link(&dest)
            .map(|t| t.display().to_string())
            .unwrap_or_else(|_| "an unreadable target".to_owned());
        crate::symlink::remove(&dest)
            .with_context(|| format!("failed to remove the link at {}", dest.display()))?;
        eprintln!(
            "{}: removed a link to {target}; creating the checkout in its place",
            dest.display()
        );
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    let branch = EphemeralRefName::mint(
        &WorkweaveId {
            project: project.clone(),
            name: workweave.clone(),
        }
        .flat(),
    );
    let in_place = is_dangling_link(&dest);
    let made = |at, files, relink, branch| {
        crate::settle::settle(vcs, &dest, role)?;
        let recurse = recurse_submodules;
        populate_member_submodules(vcs, views, &dest, repo_path, role, recurse, "rwv: ");
        Ok(Materialized {
            at,
            files,
            relink,
            branch,
        })
    };
    if in_place || policy == BranchPolicy::Restore && dest.symlink_metadata().is_err() {
        let recorded = crate::vcs::RegistrationRepair::Reattach { checkout: &dest };
        let reattached = views.repair_registrations(vcs, &canonical, recorded);
        if reattached.with_context(|| format!("cannot relink {repo_path}"))?
            == crate::vcs::Repaired::Done
        {
            let branch = views.on(vcs, &dest)?.branch().cloned();
            return made(views.head(vcs, &dest)?, None, Relink::Repaired, branch);
        }
    }
    if !in_place {
        drop_gone_unlocked(vcs, views, MEMBER_CLONE, &canonical, &dest)
            .with_context(|| repo_path.to_string())?;
    }

    let resolve_start = || -> anyhow::Result<ResolvedRevisionId> {
        views
            .handle(vcs, &canonical)?
            .resolve_spelled(&crate::vcs::Spelled::in_lock(start))?
            .ok_or_else(|| crate::refusal::revision_not_found(&canonical, start))
            .with_context(|| format!("failed to resolve {start} in canonical clone"))
    };
    if !in_place && matches!(role, Role::Dependency | Role::Reference) {
        let at = resolve_start()?;
        let files = crate::share::create_detached_populated(
            vcs,
            views,
            &canonical,
            &dest,
            &at,
            role,
            &Filesystem,
            key,
        )
        .with_context(|| format!("cannot materialize {repo_path}"))?;
        return made(at, files, Relink::Created, None);
    }

    let store = store_behind(vcs, views, &canonical);
    let raw = branch.to_raw();
    let surviving = match policy {
        BranchPolicy::Restore => views
            .store(vcs, &store)
            .map(|view| view.resolved_tip(&raw))?,
        BranchPolicy::Fresh => None,
    };
    let (at, relink) = match surviving {
        Some(tip) => (tip, Relink::Attached),
        None => (resolve_start()?, Relink::Created),
    };
    let files = if in_place {
        attach_in_place(vcs, views, &canonical, &dest, &branch, &at, relink)
            .with_context(|| format!("cannot relink {repo_path}"))?;
        None
    } else {
        let outcome = birth_ephemeral_worktree(
            vcs,
            views,
            &canonical,
            &dest,
            &branch,
            at.clone(),
            WorktreeFiles::Shared(&Filesystem, role),
            policy,
            key,
        )
        .with_context(|| format!("cannot materialize {repo_path}"))?;
        let files = outcome.placement;
        outcome
            .into_result()
            .with_context(|| format!("creating the linked checkout of {repo_path} failed"))?;
        files
    };
    made(at, files, relink, Some(raw))
}

/// Register the files standing at `dest` as a worktree on `branch`: attached
/// at `at`, its tip, when it exists, created there otherwise.
fn attach_in_place(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    canonical: &Path,
    dest: &Path,
    branch: &EphemeralRefName,
    at: &ResolvedRevisionId,
    relink: Relink,
) -> anyhow::Result<()> {
    let raw = branch.to_raw();
    let create_at = match relink {
        Relink::Attached => None,
        Relink::Created | Relink::Repaired => Some(at),
    };
    views.repair_registrations(
        vcs,
        canonical,
        crate::vcs::RegistrationRepair::RegisterInPlace {
            checkout: dest,
            branch: &raw,
            create_at,
        },
    )?;
    Ok(())
}

/// Whether `store`, the store the VCS resolved for `checkout`, is the one
/// `checkout` holds itself — a full clone, not a workspace linked into a store
/// elsewhere.
pub(crate) fn is_own_store(store: &Path, checkout: &Path) -> bool {
    CanonicalPath::of(store) == CanonicalPath::of(&crate::git::store_path_in(checkout))
}

/// Delete the workweave's branch in `canonical`'s store when everything on it
/// is reached by `start`, so the worktree that replaces a standalone clone is
/// born on a branch at the commit the clone had checked out. A branch holding
/// anything `start` lacks stays, and the birth refuses it.
fn release_branch_the_clone_reaches(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    canonical: &Path,
    project: &ProjectName,
    workweave: &WorkweaveName,
    start: &ResolvedRevisionId,
) -> anyhow::Result<()> {
    let store = store_behind(vcs, views, canonical);
    let branch = EphemeralRefName::mint(
        &WorkweaveId {
            project: project.clone(),
            name: workweave.clone(),
        }
        .flat(),
    )
    .to_raw();
    if let Some(proof) = DestroyProof::landed(
        vcs,
        &store,
        Site::Local,
        &branch,
        std::slice::from_ref(start),
    )? {
        views.store_write(vcs, &store, |_, _| {
            Ok(((), crate::vcs::destroy(vcs, proof)?))
        })?;
    }
    Ok(())
}

const REPLACED: &str = ".rwv-replaced";

/// Where, below a workweave's root, [`replace_standalone_member`] leaves the
/// clone it replaces at `repo_path`.
fn replaced_beside(repo_path: &RepoPath) -> PathBuf {
    let leaf = repo_path
        .as_str()
        .rsplit_once('/')
        .map_or(repo_path.as_str(), |(_, leaf)| leaf);
    repo_path
        .as_path()
        .with_file_name(format!(".{leaf}{REPLACED}"))
}

/// Replace the full clone at `repo_path` in the workweave at `workweave_dir`
/// with the worktree [`materialize_member`] gives a member the workweave
/// lacks, born at the revision the clone has checked out so the files on disk
/// read as they did.
///
/// [`refuse_unless_replaceable`] runs first. The clone is renamed aside, never
/// copied and never removed, and stands at the path returned; a birth that
/// fails before anything stands at the slot renames it back.
#[allow(clippy::too_many_arguments)]
pub(crate) fn replace_standalone_member(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    primary_root: &Path,
    workweave_dir: &Path,
    project: &ProjectName,
    workweave: &WorkweaveName,
    repo_path: &RepoPath,
    role: Role,
    recurse_submodules: SubmoduleRecursion,
) -> anyhow::Result<(Materialized, PathBuf)> {
    let slot = workweave_dir.join(repo_path.as_path());
    let canonical = primary_root.join(repo_path.as_path());
    let aside = workweave_dir.join(replaced_beside(repo_path));
    let at = refuse_unless_replaceable(vcs, views, project, &slot, &canonical, &aside)?;

    let moved_aside = std::fs::rename(&slot, &aside).with_context(|| {
        format!(
            "failed to move the full clone at {} aside to {}",
            slot.display(),
            aside.display()
        )
    });
    views.deleted(&slot);
    moved_aside?;

    // A worktree once registered at the slot is stale now that the slot is
    // empty, and git refuses to add one where a registration stands.
    let born = prune_registrations_under(vcs, views, &canonical, &slot)
        .map_err(anyhow::Error::from)
        .and_then(|()| {
            release_branch_the_clone_reaches(vcs, views, &canonical, project, workweave, &at)?;
            materialize_member(
                vcs,
                views,
                primary_root,
                workweave_dir,
                project,
                workweave,
                repo_path,
                role,
                recurse_submodules,
                at.id().as_str(),
                BranchPolicy::Fresh,
                None,
            )
        });
    match born {
        Ok(born) => Ok((born, aside)),
        Err(e) if slot.symlink_metadata().is_err() => match std::fs::rename(&aside, &slot) {
            Ok(()) => Err(e),
            Err(restore) => Err(e.context(format!(
                "the full clone of {repo_path} is left at {} (moving it back failed: {restore})",
                aside.display()
            ))),
        },
        Err(e) => Err(e.context(format!(
            "the full clone of {repo_path} is left at {}",
            aside.display()
        ))),
    }
}

/// Refuse to replace the full clone at `standalone` where a link leads to it,
/// while it holds anything the canonical clone at `canonical` would not give
/// back, while there is no full clone at `canonical` to link a worktree into,
/// or while something already stands at `aside`, where the clone is to be
/// moved. Every reason but the link is reported, not just the first. Returns the revision `standalone` has
/// checked out.
fn refuse_unless_replaceable(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    standalone: &Path,
    canonical: &Path,
    aside: &Path,
) -> anyhow::Result<ResolvedRevisionId> {
    let listed = |items: &[String]| format!("\n      {}", items.join("\n      "));
    let mut reasons: Vec<String> = Vec::new();

    if let Some(link) = crate::vcs::link_on_the_way(standalone) {
        crate::refuse!(
            RefusalKind::StandaloneInWorkweave,
            "not replacing the full clone at {}: {}. Nothing behind it was touched. Take the \
             link away; `rwv doctor --fix` then creates the linked checkout.",
            standalone.display(),
            crate::vcs::a_link_stands(&link),
        );
    }

    if aside.symlink_metadata().is_ok() {
        reasons.push(format!(
            "{} already exists, and the clone would be moved there. An earlier repair leaves \
             the clone it replaced under that name: once you need nothing in it, delete it.",
            aside.display(),
        ));
    }

    let canonical_is_clone = match views
        .store_handle(vcs, canonical)
        .ok()
        .map(|store| store.shared_dir().to_path_buf())
    {
        None => {
            reasons.push(format!(
                "there is no canonical clone at {} to link a checkout into; \
                 `rwv update --project {project}` in the primary weave materializes it.",
                canonical.display()
            ));
            false
        }
        Some(store) if !is_own_store(&store, canonical) => {
            reasons.push(format!(
                "the canonical slot {} is itself a linked checkout of {}, not a full clone to link \
                 a checkout into; `rwv doctor` reports it as clone-topology.",
                canonical.display(),
                store.display()
            ));
            false
        }
        Some(_) => true,
    };

    let own = CanonicalPath::of(standalone);
    let dependents: Vec<String> = views
        .store(vcs, standalone)
        .map(|view| view.checkout_dirs())?
        .into_iter()
        .filter(|wt| CanonicalPath::of(wt) != own)
        .map(|wt| wt.display().to_string())
        .collect();
    if !dependents.is_empty() {
        reasons.push(format!(
            "other checkouts link into its store, and moving it would cut them off; \
             remove them first:{}",
            listed(&dependents)
        ));
    }

    let dirty = views
        .checkout(vcs, standalone)
        .map(|view| view.reported_paths())?;
    if !dirty.is_empty() {
        reasons.push(format!(
            "it holds uncommitted or untracked files; commit, move or delete them:{}",
            listed(&dirty)
        ));
    }

    let ignored = views.handle(vcs, standalone)?.ignored()?;
    if !ignored.is_empty() {
        reasons.push(format!(
            "it holds ignored files, which no commit records either. Move out any you \
             need; if the rest are regenerable, such as build output or installed \
             dependencies, `{}` lists what would go, and `{}` deletes it:{}",
            crate::vcs::spelled_in(vcs, crate::vcs::Action::ListIgnored, standalone),
            crate::vcs::spelled_in(vcs, crate::vcs::Action::RemoveIgnored, standalone),
            listed(&ignored)
        ));
    }

    if canonical_is_clone {
        let unreached: Vec<String> = views
            .refs_unreachable_from(vcs, standalone, canonical)?
            .iter()
            .map(ToString::to_string)
            .collect();
        if !unreached.is_empty() {
            reasons.push(format!(
                "these refs hold commits no ref of the canonical clone at {} reaches; land \
                 those commits there, or delete the refs:{}",
                canonical.display(),
                listed(&unreached)
            ));
        }
    }

    let view = views.checkout(vcs, standalone)?;
    let at = match view.on.commit() {
        None => {
            reasons.push(
                "its checkout stands on no commit to create the linked checkout at.".to_owned(),
            );
            None
        }
        Some(at) => Some(ResolvedRevisionId::from(at.clone())),
    };

    match at {
        Some(at) if reasons.is_empty() => Ok(at),
        _ => crate::refuse!(
            RefusalKind::StandaloneInWorkweave,
            "not replacing the full clone at {} with a linked checkout of the canonical clone:\n  - {}\n\n\
             Nothing was changed. Re-run `rwv doctor --fix` once each of these is resolved.",
            standalone.display(),
            reasons.join("\n  - "),
        ),
    }
}

/// Whether a hook refused the operation this error reports.
///
/// The birth path converts its [`VcsError`] to `anyhow::Error` before a caller
/// sees it, so the variant is reached by downcast. anyhow sees through
/// `context` layers; an intermediate that reformats the error into a fresh
/// message does not, and would silently answer `false` here.
fn is_hook_rejection(e: &anyhow::Error) -> bool {
    matches!(
        e.downcast_ref::<VcsError>(),
        Some(e) if e.hook_said().is_some()
    )
}

/// Materialize a worktree at `dest` on this workweave's ephemeral ref in the
/// store behind `source_repo`.
///
/// The name is minted flat ([`EphemeralRefName::mint`]) and nothing observed
/// feeds into it, so there is no third component for two call sites to
/// derive differently.
///
/// The ref begins at `start`. It is the caller's because callers differ on
/// it — a create forks the source checkout's HEAD, while a member a workweave
/// lacks starts at the revision the verb giving it one aims it at.
///
/// # The states of the ref, and why none of them deletes it
///
/// The shipped retry ran `git branch -D` on "already exists" and tried again,
/// which destroyed a branch on nothing but a name match. A birth destroys
/// nothing: it classifies first.
///
/// - **absent** — the ordinary create.
/// - **present at `start`** — the create's own partial result, left by an
///   interrupted run of the same verb; taken, so re-running completes it.
/// - **present anywhere else** — a branch holding commits this create did not
///   put there. Refused under [`BranchPolicy::Fresh`], naming its tip; under
///   [`BranchPolicy::Restore`] it is the branch the workweave's member was
///   on, and the worktree is put on it where it stands.
#[allow(clippy::too_many_arguments)]
pub(crate) fn birth_ephemeral_worktree(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    source_repo: &Path,
    dest: &Path,
    ephemeral: &EphemeralRefName,
    start: ResolvedRevisionId,
    files: WorktreeFiles<'_>,
    policy: BranchPolicy,
    key: Option<&crate::vcs::RecordKey>,
) -> anyhow::Result<BirthOutcome> {
    let store = store_behind(vcs, views, source_repo);
    let raw = ephemeral.to_raw();

    // git cannot hold both `refs/heads/p--ww` and `refs/heads/p--ww/x`, so a
    // branch of the shape an earlier release gave a workweave blocks the flat
    // one; it is refused before git answers `fatal: cannot lock ref`.
    let view = views.store(vcs, &store)?;
    let occupied: Vec<RawRefName> = view
        .names_starting(raw.as_str())
        .into_iter()
        .filter(|b| is_this_workweaves_namespace(b, ephemeral) && b != &raw)
        .collect();
    let occupying: Vec<&str> = occupied.iter().map(RawRefName::as_str).collect();
    if let Some(refusal) = crate::migrate::pre_flat_refusal(&store, raw.as_str(), &occupying) {
        return Err(refusal);
    }
    if policy == BranchPolicy::Fresh {
        if let Some(tip) = view.resolved_tip(&raw) {
            if tip != start {
                return Err(crate::diagnosis::State::NameExists
                    .of(store.display())
                    .subject(ephemeral)
                    .listing([format!(
                        "at {}; this create would have started it at {}",
                        tip.display_str(),
                        start.display_str()
                    )])
                    .judge(vcs)
                    .refused());
            }
        }
    }

    let found = FoundBranch::minted(store, ephemeral, start);
    let populated = match files {
        WorktreeFiles::Written => crate::share::Populated {
            created: crate::vcs::create_on(
                vcs,
                views,
                &found,
                dest,
                crate::vcs::CheckoutFiles::Written,
                key,
            ),
            filled: Ok(None),
        },
        WorktreeFiles::Shared(fs, role) => {
            crate::share::create_worktree_populated(vcs, views, &found, dest, role, fs, key)
        }
    };
    let (placement, filling_failed) = match populated.filled {
        Ok(placement) => (placement, None),
        Err(e) => (None, Some(e)),
    };
    let (birth, failure) = match populated.created {
        Ok(authorship) => (RefBirth::from(authorship), filling_failed),
        Err(e) => (RefBirth::AuthoredOrAbsent, Some(e.into())),
    };
    Ok(BirthOutcome {
        found,
        birth,
        failure,
        placement,
    })
}

/// Where a detached member of a new workweave starts: the commit the source's
/// lock pins for it where this clone holds it, else the source's HEAD.
fn pinned_start(
    lock: &Option<LockFile>,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    repo_path: &RepoPath,
) -> anyhow::Result<ResolvedRevisionId> {
    if let Some(entry) = lock.as_ref().and_then(|lock| lock.get_entry(repo_path)) {
        if let Ok(Some(at)) = views.handle(vcs, repo).and_then(|checkout| {
            checkout.resolve_spelled(&crate::vcs::Spelled::in_lock(entry.version.as_str()))
        }) {
            return Ok(at);
        }
    }
    Ok(views.head(vcs, repo)?)
}

/// Copy, byte for byte, an enabled integration's managed or generated file
/// that the project worktree checkout above cannot carry: the checkout is a
/// git worktree, so it holds only what `source_project_dir`'s git tracks, and
/// a file like cargo-workspace's gitignored `.cargo/config.toml` is deliberately
/// never tracked.
///
/// Three conditions per declared path, all required:
/// - `dest_project_dir` lacks the file — a context verb authors nothing, so a
///   file already there (carried by an earlier step, or genuinely tracked and
///   checked out) is left exactly as it is.
/// - the source has it as a regular file. Never a symlink: a symlink at this
///   path is a weave-root surfacing link or operator content, neither of
///   which this is the carry for.
/// - the seat's project VCS does not track the path — a tracked file is the
///   worktree's own checkout of it, authoritative there on its own terms.
///
/// A source that also lacks the file carries nothing, so the seat lacks it
/// too and the verify pass that follows reports it there exactly as it does
/// at the source. This moves bytes a VCS fork drops; it is not authoring —
/// nothing here is `Integration::activate()`, and nothing here runs for a
/// path the source itself never materialized.
fn carry_untracked_managed_files(
    vcs: &dyn Vcs,
    source_root: &Path,
    project: &ProjectName,
    manifest: &Manifest,
    source_project_dir: &Path,
    dest_project_dir: &Path,
) -> anyhow::Result<Vec<String>> {
    let mut carried = Vec::new();
    let dest_tracked = crate::views::Views::new()
        .tracked(vcs, dest_project_dir)
        .ok();
    for name in crate::activate::own_copy_owned_paths(source_root, project, manifest) {
        let dest_file = dest_project_dir.join(crate::path_spelling::native_relative(&name));
        refuse_symlinked_component(dest_project_dir, Path::new(&name))?;
        if dest_file.exists() {
            continue;
        }
        let source_file = source_project_dir.join(crate::path_spelling::native_relative(&name));
        let Ok(source_meta) = std::fs::symlink_metadata(&source_file) else {
            continue;
        };
        if !source_meta.file_type().is_file() {
            continue;
        }
        if dest_tracked
            .as_ref()
            .is_none_or(|tracked| tracked.holds(&name))
        {
            continue;
        }
        if let Some(parent) = dest_file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&source_file, &dest_file).with_context(|| {
            format!(
                "carrying {} into {}",
                source_file.display(),
                dest_file.display()
            )
        })?;
        carried.push(name);
    }
    Ok(carried)
}

/// Fails if any component of `rel` under `root` is a symlink, dangling or not.
/// A copy through one would land outside `root`; `symlink_metadata` needs no
/// privilege and answers the same on every platform.
fn refuse_symlinked_component(root: &Path, rel: &Path) -> anyhow::Result<()> {
    let mut walked = root.to_path_buf();
    for component in rel.components() {
        walked.push(component);
        match std::fs::symlink_metadata(&walked) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(crate::untokened!(
                    Owed,
                    "refusing to carry {}: {} is a symlink",
                    rel.display(),
                    walked.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// Which branch the new workweave's project repo is on, and how it came to
/// be there.
#[derive(Debug, Clone)]
pub enum BranchChoice {
    /// A feature under the name minted from the workweave's identity.
    Minted,
    /// A new branch of this name, created as `branch create` creates one.
    New(String),
    /// An existing branch, opened by its record.
    Open(String),
    /// No branch: a detached workspace at this revision.
    Detach(String),
}

/// Where `rwv workweave create` puts the workweave. Every path is already
/// absolute.
pub enum Placement {
    /// At `<basedir>/<project>--<name>`, the basedir the project records
    /// ([`workweave_basedir`]).
    DefaultBasedir,
    /// At `<basedir>/<project>--<name>` for this run, in place of the
    /// recorded one.
    Basedir(PathBuf),
    /// At exactly this path.
    Dir(PathBuf),
}

/// What `rwv workweave create` is asked to make. The two roots play different
/// roles, so each is named where it is given.
pub struct CreateWorkweave<'a> {
    /// The surrounding weave: where new workweaves live
    /// (`<primary_parent>/.workweaves/`), and the primary recorded in the
    /// `.rwv-workweave` marker.
    pub primary_root: &'a Path,
    /// The workspace forked from: the manifest, per-repo HEADs,
    /// `projects/<project>/` worktree, and `workweave:` copy/link sources are
    /// all read from it. The primary itself when forking from primary; when an
    /// agent forks a peer from inside its own workweave, that workweave.
    pub source_root: &'a Path,
    pub project: &'a ProjectName,
    pub name: &'a WorkweaveName,
    pub branch: BranchChoice,
    /// How a created or opened branch is used, where its record does not say.
    pub spelling: Option<crate::switch::Spelling>,
    /// The revision a created branch starts at.
    pub at: Option<String>,
    /// The member entries the branch's first commit sets.
    pub entries: Vec<crate::member_branch::BranchEntry>,
    /// Where the workweave lands. Whichever way it is chosen, the resulting
    /// absolute path is recorded in the registry, so a per-workweave placement
    /// is as visible to a later `list` / `delete` / doctor as a default one.
    pub placement: &'a Placement,
    /// What the workweave's activation runs with; its `no_materialize` skips
    /// the install hooks.
    pub activation: crate::activate::ActivateOptions,
}

const CREATE: &str = "workweave create";

/// What a create decided before it changed anything on disk.
struct Intent {
    start: ResolvedRevisionId,
    head: ResolvedRevisionId,
    branch: Option<crate::records::BranchName>,
    creating: Option<crate::records::Record>,
    opening: Option<crate::switch::Opening>,
    steps: Vec<crate::member_branch::EntryStep>,
}

impl Intent {
    fn feature(&self) -> bool {
        matches!(self.creating, Some(crate::records::Record::Feature { .. }))
    }
}

#[allow(clippy::too_many_arguments)]
fn judge_intent(
    ctx: &crate::workspace::WorkspaceContext,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    source_project: &Path,
    flat: &crate::naming::FlatAddress,
    branch: &BranchChoice,
    spelling: Option<&crate::switch::Spelling>,
    at: Option<&str>,
    entries: &[crate::member_branch::BranchEntry],
    report: &mut crate::diagnosis::Report,
) -> anyhow::Result<Option<Intent>> {
    let head = views.head(vcs, source_project)?;
    let mut intent = match branch {
        BranchChoice::Minted | BranchChoice::New(_) => {
            let text = match branch {
                BranchChoice::New(text) => text.clone(),
                _ => EphemeralRefName::mint(flat).to_string(),
            };
            let Some(planned) = crate::switch::judge_creation(
                ctx,
                vcs,
                views,
                project,
                source_project,
                &text,
                spelling,
                at,
                CREATE,
                true,
                report,
            )?
            else {
                return Ok(None);
            };
            Intent {
                start: planned.start,
                head,
                branch: Some(planned.new),
                creating: planned.record,
                opening: None,
                steps: Vec::new(),
            }
        }
        BranchChoice::Open(text) => {
            let opening = crate::switch::judge_opening(
                ctx,
                vcs,
                views,
                project,
                source_project,
                text,
                CREATE,
                crate::switch::Checkouts::All,
                report,
            )?;
            Intent {
                start: opening.destination.clone(),
                head,
                branch: Some(opening.branch.clone()),
                creating: None,
                opening: Some(opening),
                steps: Vec::new(),
            }
        }
        BranchChoice::Detach(rev) => {
            let Some(start) = views
                .handle(vcs, source_project)?
                .resolve_spelled(&crate::vcs::Spelled::by_operator(rev.as_str()))?
            else {
                report.add(crate::switch::no_such_branch(
                    vcs,
                    project,
                    source_project,
                    rev,
                    CREATE,
                ));
                return Ok(None);
            };
            Intent {
                start,
                head,
                branch: None,
                creating: None,
                opening: None,
                steps: Vec::new(),
            }
        }
    };
    if let (Some(branch), Some(record)) = (&intent.branch, &intent.creating) {
        let (manifest, lock) =
            crate::switch::committed_files(vcs, views, source_project, &intent.start)?;
        if let Ok(manifest) = manifest {
            intent.steps = crate::member_branch::judge_entries(
                views,
                ctx,
                CREATE,
                (manifest, lock),
                (branch, record),
                entries,
                false,
                report,
            )?;
        }
    }
    Ok(Some(intent))
}

/// Create a workweave from the workspace `source_root`, which is its parent
/// and nothing more: the new workweave starts from commits, so the parent
/// does not switch and what it holds uncommitted stays there, reported.
///
/// The project repo is on a branch the create makes (the minted
/// `{project}--{workweave}` unless `branch` names one), on a branch opened by
/// its record, or detached. Each member repo is a worktree at the pin of the
/// project commit the workweave starts from, on the same branch where the
/// branch is a feature and the member is `owned` or `fork`. Also processes
/// `workweave:` artifacts, writes the marker file, and runs activate. No
/// `.rwv-active` is written: the marker names the project, and the two files
/// are mutually exclusive.
///
/// Returns the absolute path of the created workweave directory.
/// A workweave `create_workweave` made, and how each checkout's files were
/// placed in it.
#[derive(Debug)]
pub struct CreatedWorkweave {
    pub path: PathBuf,
    pub placements: Vec<PlacementOutput>,
}

pub fn create_workweave(request: CreateWorkweave<'_>) -> anyhow::Result<CreatedWorkweave> {
    let CreateWorkweave {
        primary_root,
        source_root,
        project,
        name,
        branch,
        spelling,
        at,
        entries,
        placement,
        activation,
    } = request;
    let views = &crate::views::Views::new();
    let project_vcs = project_vcs();
    workweave_index::require_clone(primary_root, project)?;
    crate::owned_state::require_readable_ledger(&project_dir(source_root, project))?;
    let flat = WorkweaveId {
        project: project.clone(),
        name: name.clone(),
    }
    .flat();
    let workweave_dir = match placement {
        Placement::Dir(dir) => dir.clone(),
        Placement::Basedir(basedir) => basedir.join(&flat),
        Placement::DefaultBasedir => workweave_basedir(primary_root, project)?.join(&flat),
    };
    workweave_index::refuse_without_exclusive_publish(primary_root, project)?;
    if let Some(existing) = workweave_dir.ancestors().find(|dir| dir.is_dir()) {
        crate::durable_file::refuse_without_exclusive_publish(existing)?;
    }

    // Name uniqueness is checked against the workweave INDEX, not just the
    // container directory: the directory check below sees only the slot this
    // invocation picked, so `--dir` walks straight past it, and the index
    // insert is a silent last-writer-wins.
    if let Some(recorded) = workweave_index::lookup_raw(primary_root, project, name)? {
        if recorded != CanonicalPath::of(&workweave_dir) {
            let mut listed = vec![format!("recorded at {}", recorded.as_path().display())];
            if recorded.as_path().symlink_metadata().is_err() {
                listed.push(
                    "that path no longer exists; `rwv doctor --fix` prunes the stale entry"
                        .to_owned(),
                );
            }
            return Err(name_taken(project, name, listed, Exit::AnotherName)
                .bind("<project>", project)
                .bind("<ww>", name)
                .in_primary(primary_root, source_root)
                .judge(project_vcs.as_ref())
                .refused());
        }
    }

    let source_project = project_dir(source_root, project);
    let ctx = crate::workspace::WorkspaceContext::resolve_for_project(source_root, project)?;

    if workweave_dir.exists() {
        // Whatever is there may not be this workweave. On a filesystem that
        // folds case the lookup above answers for a directory spelled another
        // way, and the reuse below would adopt someone else's seat.
        if crate::workspace::diverged_occupant(&workweave_dir).is_some() {
            return Err(occupied_by_another_workweave(
                project,
                name,
                primary_root,
                source_root,
                crate::workspace::describe_existing(&workweave_dir),
                recorded_name_at(primary_root, project, &workweave_dir)?.as_ref(),
                Exit::from_directory(placement),
            )
            .judge(project_vcs.as_ref())
            .refused());
        }
        if let Some(marker) = adopt_in_place(
            views,
            primary_root,
            source_root,
            project,
            name,
            &workweave_dir,
            placement,
        )? {
            workweave_index::record_workweave(
                primary_root,
                project,
                name,
                CanonicalPath::of(&workweave_dir),
                marker.parent().clone(),
            )?;
            eprintln!(
                "rwv workweave create: recorded {} as workweave `{name}` of project `{project}`, \
                 and returned it as it is",
                workweave_dir.display()
            );
            return Ok(CreatedWorkweave {
                path: workweave_dir,
                placements: Vec::new(),
            });
        }
        return reuse_existing_workweave(
            views,
            &ReuseRequest {
                primary_root,
                source_root,
                project,
                name,
                flat: &flat,
                branch: &branch,
                spelling: spelling.as_ref(),
                at: at.as_deref(),
                entries: &entries,
                way_out: Exit::from_directory(placement),
            },
            &workweave_dir,
        )
        .map(|path| CreatedWorkweave {
            path,
            placements: Vec::new(),
        });
    }

    let mut report = crate::diagnosis::Report::default();
    let Some(intent) = judge_intent(
        &ctx,
        project_vcs.as_ref(),
        views,
        project,
        &source_project,
        &flat,
        &branch,
        spelling.as_ref(),
        at.as_deref(),
        &entries,
        &mut report,
    )?
    else {
        return Err(report
            .into_result()
            .expect_err("a create with no start reports why"));
    };
    report.into_result()?;
    let (manifest, workspace_lock) = crate::switch::committed_files(
        project_vcs.as_ref(),
        views,
        &source_project,
        &intent.start,
    )?;
    let manifest = crate::cherry_pick::refuse_unparseable_at(
        project_vcs.as_ref(),
        crate::workspace::project_rel_path(project),
        &source_project,
        intent.start.id(),
        manifest,
    )??;
    if let Some(opening) = &intent.opening {
        crate::switch::localize_opened(project_vcs.as_ref(), views, &source_project, opening)?;
    }

    // Pre-flight: verify every repo we are about to worktree has at least one
    // commit. `git worktree add` requires a resolvable HEAD; without this check
    // the user gets a raw "fatal: ambiguous argument 'HEAD'" from git, which
    // names no path and suggests no fix. We run this BEFORE any disk mutation
    // so a missing-HEAD failure leaves no partial workweave directory behind.
    preflight_check_sources(source_root, project, &manifest)?;
    preflight_check_heads(project_vcs.as_ref(), views, source_root, project, &manifest)?;
    let leftovers = parent_leftovers(
        project_vcs.as_ref(),
        views,
        source_root,
        project,
        &source_project,
        &manifest,
    );

    // Clear any orphaned `.git/worktrees/<name>` registrations left over from
    // a previous (failed or manually-deleted) create attempt. Without this
    // prune, `git worktree add` fails with "a missing but already registered
    // worktree". `prune_orphan_worktrees_for` only removes a registration
    // whose directory is absent, so a live workweave's files are never touched.
    prune_orphan_worktrees_for(
        project_vcs.as_ref(),
        views,
        &orphan_prune_pairs(&manifest, source_root, &workweave_dir),
    );

    if let crate::workspace::MintedDir::Occupied(occupant) =
        crate::workspace::create_identity_dir(&workweave_dir)?
    {
        crate::refuse!(
            RefusalKind::TargetDirOccupied,
            "cannot create workweave `{}` for project `{}`: {}.",
            name.as_str(),
            project.as_str(),
            occupant.describe()
        );
    }
    let workweave_dir = CanonicalPath::of(&workweave_dir).into_path_buf();

    let mut rollback = CreateRollbackGuard::new(
        crate::vcs::project_vcs(),
        views,
        workweave_dir.clone(),
        project,
        &manifest,
    );

    let ephemeral = intent
        .branch
        .as_ref()
        .map(|branch| EphemeralRefName::chosen(branch.as_str()));

    let mut errors: Vec<String> = Vec::new();
    let mut error_kinds: Vec<Option<RefusalKind>> = Vec::new();
    let mut submodule_warnings: Vec<String> = Vec::new();
    let mut placements: Vec<PlacementOutput> = Vec::new();
    let mut member_files: Vec<FilePlacement> = Vec::new();

    // Materialize each repo in the manifest. Forks come from source_root so
    // peer workweaves rooted in another workweave's HEADs diverge cleanly from
    // that parent rather than from primary.
    for (repo_path, entry) in manifest.iter_entries() {
        let vcs = vcs_for(entry.vcs_type);
        let repo_abs = source_root.join(repo_path.as_path());
        let worktree_dest = workweave_dir.join(repo_path.as_path());

        let clear =
            drop_gone_unlocked(vcs.as_ref(), views, MEMBER_CLONE, &repo_abs, &worktree_dest);
        let mut result = clear.and_then(|()| match worktree_dest.parent() {
            Some(parent) => std::fs::create_dir_all(parent).map_err(anyhow::Error::from),
            None => Ok(()),
        });
        let mut placement: Option<FilePlacement> = None;

        if result.is_ok() {
            rollback.record_checkout(repo_abs.clone(), worktree_dest.clone());

            // `birth_ephemeral_worktree` hands back the branch it placed the
            // checkout on even when the birth call failed, which is the
            // hook-failure case: the rollback needs it to clear what the
            // failed add left.
            let on_branch = intent.feature()
                && matches!(entry.role, Role::Owned | Role::Fork)
                && ephemeral.is_some();
            let started = pinned_start(&workspace_lock, vcs.as_ref(), views, &repo_abs, repo_path);
            match (&ephemeral, on_branch) {
                (Some(ephemeral), true) => match started.and_then(|start| {
                    birth_ephemeral_worktree(
                        vcs.as_ref(),
                        views,
                        &repo_abs,
                        &worktree_dest,
                        ephemeral,
                        start,
                        WorktreeFiles::Shared(&Filesystem, entry.role),
                        BranchPolicy::Fresh,
                        None,
                    )
                }) {
                    Ok(outcome) => {
                        placement = outcome.placement;
                        rollback.record_ref_attempt(outcome.found, outcome.birth);
                        if let Some(e) = outcome.failure {
                            result = Err(e);
                        }
                    }
                    // Failed before a branch was found: nothing was placed, so
                    // there is nothing for the guard to undo in this repo.
                    Err(e) => result = Err(e),
                },
                _ => match started.and_then(|at| {
                    crate::share::create_detached_populated(
                        vcs.as_ref(),
                        views,
                        &repo_abs,
                        &worktree_dest,
                        &at,
                        entry.role,
                        &Filesystem,
                        None,
                    )
                }) {
                    Ok(files) => placement = files,
                    Err(e) => result = Err(e),
                },
            }
        }

        if result.is_ok() {
            result = crate::settle::settle(vcs.as_ref(), &worktree_dest, entry.role).map(|_| ());
        }
        match result {
            Ok(()) => {
                if let Some(placement) = placement {
                    member_files.push(placement);
                    placements.push(PlacementOutput::new(repo_path, &worktree_dest, placement));
                }
                let submodules = populate_member_submodules(
                    vcs.as_ref(),
                    views,
                    &worktree_dest,
                    repo_path,
                    entry.role,
                    entry.recurse_submodules,
                    "rwv workweave create: ",
                );
                for (sub, files) in submodules.populated {
                    placements.push(PlacementOutput {
                        path: format!("{repo_path}/{sub}"),
                        absolute_path: crate::path_spelling::WirePath::of(
                            &worktree_dest.join(&sub),
                        ),
                        files,
                    });
                }
                if !submodules.left.is_empty() {
                    submodule_warnings.push(repo_path.as_str().to_string());
                }
            }
            Err(e) => {
                let hook_hint = if is_hook_rejection(&e) {
                    "\n  note: a hook in this repo refused the checkout's creation; \
                     check the repo's .git/hooks/ directory or core.hooksPath config"
                } else {
                    ""
                };
                let msg = format!("{}: {e:#}{hook_hint}", repo_path.as_str());
                eprintln!("rwv workweave create: error: {msg}");
                error_kinds.push(crate::refusal::kind_of(&e));
                errors.push(msg);
            }
        }
    }

    if !errors.is_empty() {
        let total = manifest.len();
        let failed = errors.len();
        let cleanup_note = rolled_back_note(&rollback.roll_back());
        let tally =
            format!("workweave create completed with {failed} failure(s) out of {total} repo(s){cleanup_note}");
        return Err(match crate::refusal::shared_kind(&error_kinds) {
            Some(kind) => crate::refusal::refusal(kind, tally),
            None => crate::untokened!(Tally, "{tally}"),
        });
    }

    if let Some(line) = placed_files_line(&member_files) {
        eprintln!("rwv workweave create: {line}");
    }

    if !submodule_warnings.is_empty() {
        let advised: Vec<String> = submodule_warnings
            .iter()
            .map(|repo| format!("`rwv update --repo {repo}`"))
            .collect();
        eprintln!(
            "rwv workweave create: warning: submodules not initialized in {} repo(s): {}; \
             run {} in {} to fetch what they record and check them out",
            submodule_warnings.len(),
            submodule_warnings.join(", "),
            advised.join(" and "),
            workweave_dir.display(),
        );
    }

    let project_wt_dest = project_dir(&workweave_dir, project);
    let project_dir = project_dir(source_root, project);
    {
        std::fs::create_dir_all(project_wt_dest.parent().unwrap())?;
        let vcs = project_vcs.as_ref();
        drop_gone_unlocked(vcs, views, PROJECT_CLONE, &project_dir, &project_wt_dest)?;
        rollback.record_checkout(project_dir.clone(), project_wt_dest.clone());
        let birth = match &ephemeral {
            Some(ephemeral) => birth_ephemeral_worktree(
                project_vcs.as_ref(),
                views,
                &project_dir,
                &project_wt_dest,
                ephemeral,
                intent.start.clone(),
                WorktreeFiles::Written,
                BranchPolicy::Fresh,
                None,
            )
            .and_then(|outcome| {
                let failure = outcome.failure;
                let birth = if intent.opening.is_some() {
                    RefBirth::Adopted
                } else {
                    outcome.birth
                };
                rollback.record_ref_attempt(outcome.found, birth);
                match failure {
                    Some(e) => Err(e),
                    None => Ok(()),
                }
            }),
            None => crate::share::create_detached_populated(
                project_vcs.as_ref(),
                views,
                &project_dir,
                &project_wt_dest,
                &intent.start,
                Role::Owned,
                &Filesystem,
                None,
            )
            .map(|_| ()),
        };
        match birth {
            Ok(()) => {}
            Err(e) => {
                let hook_hint = if is_hook_rejection(&e) {
                    "; a hook in the project repo refused the checkout's creation — \
                     check .git/hooks/ or core.hooksPath config"
                } else {
                    ""
                };
                let cleanup_note = rolled_back_note(&rollback.roll_back());
                return Err(crate::untokened!(
                    EnvironmentPassthrough,
                    "could not create the project's checkout projects/{}: {e:#}{hook_hint}{cleanup_note}",
                    project.as_str()
                ));
            }
        }
    }

    // Managed/generated files the project's enabled integrations declare but
    // git does not track (cargo-workspace's `.cargo/config.toml` under
    // `rustc-wrapper`, chief among them) arrive at neither the worktree
    // checkout above nor the attested-ledger carry below, which only knows
    // about files the ledger has an entry for. Carry those bytes here, before
    // the activation pass that follows verifies against them.
    let mut carried = Vec::new();
    if project_dir.exists() && project_wt_dest.exists() {
        match carry_untracked_managed_files(
            project_vcs.as_ref(),
            source_root,
            project,
            &manifest,
            &project_dir,
            &project_wt_dest,
        ) {
            Ok(names) => carried.extend(names),
            Err(e) => eprintln!(
                "rwv workweave create: warning: could not carry untracked managed files \
                 into projects/{}: {e:#}",
                project.as_str()
            ),
        }
    }

    // rwv-owned generated files are gitignore-eligible, so the worktree
    // checkout above arrives without the source's. Regenerating them here
    // would run an ecosystem resolver against a registry that has moved since
    // the source resolved, giving the fork a different dependency set than the
    // workspace it forked from; copying is what makes the two agree.
    if project_dir.exists() && project_wt_dest.exists() && intent.start == intent.head {
        match crate::owned_state::carry_attested_owned_files(&project_dir, &project_wt_dest) {
            Ok(names) => carried.extend(names),
            Err(e) => eprintln!(
                "rwv workweave create: warning: could not carry rwv-owned generated files \
                 into projects/{}: {e:#}",
                project.as_str()
            ),
        }
    }
    if !carried.is_empty() {
        let session = crate::workspace::WorkspaceSession::new(&workweave_dir);
        let files = crate::whose::parts::ProjectFiles::new(
            project_vcs.as_ref(),
            &session,
            project,
            &manifest,
            &manifest,
        );
        crate::whose::notes::carried(&files, &carried)?;
    }

    if let Some(link) = crate::vcs::link_on_the_way(&workweave_dir) {
        return Err(std::io::Error::other(crate::vcs::a_link_stands(&link)))
            .with_context(|| format!("cannot write in {}", workweave_dir.display()));
    }

    // Process WorkweaveConfig artifacts. Sources resolve against source_root
    // so artifacts follow the workspace being forked from.
    if let Some(ref ww_config) = manifest.workweave {
        // Copy entries.
        let mut copied = BTreeMap::new();
        for entry in &ww_config.copy {
            let source = source_root.join(entry);
            let dest = workweave_dir.join(entry);
            if source.exists() {
                rollback.copied.push((entry.into(), source.clone()));
                copy_over(&workweave_dir, entry, &source, &dest)?;
                let is_copied = dest.symlink_metadata().is_ok();
                if is_copied && crate::workspace::link_below(&workweave_dir, &dest).is_none() {
                    copied.insert(entry.clone(), digest_of_copy(&dest)?.0);
                }
            }
        }

        if !copied.is_empty() && project_wt_dest.exists() {
            crate::owned_state::edit_own_texts(&project_wt_dest, |own| own.copies.extend(copied))?;
        }

        // Link entries — absolute symlinks to the source's canonical paths.
        for entry in &ww_config.link {
            let source =
                resolve(&source_root.join(entry)).unwrap_or_else(|_| source_root.join(entry));
            let dest = workweave_dir.join(entry);
            if source.exists() {
                rollback.linked.push((entry.into(), source.clone()));
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                crate::symlink::create(&source, &dest, LinkTarget::on_disk(&source))?;
            }
        }
    }

    // Write .rwv-workweave marker file. The marker records the primary so
    // workweaves always know how to find their parent weave regardless of
    // where they were forked from. `parent` records the workspace this
    // workweave was forked from (= source_root) so a bare `rwv land` knows
    // where to land. For workweaves forked directly from primary, parent
    // == primary; for workweaves forked from another workweave, parent is
    // that workweave's directory.
    let marker = WorkweaveMarker::new(primary_root, project.clone(), name.clone(), source_root);
    // The marker is the ONLY identity file a workweave root gets: it and
    // `.rwv-active` name the same fact and are mutually exclusive, occupying
    // one tier of the resolution chain rather than two. A pointer beside it
    // would be a second copy of this workweave's identity that nothing reads
    // and nothing keeps in agreement with the marker.
    marker.write(&workweave_dir)?;

    // Run activate in the workweave context. The project SELECTION step is
    // skipped for a workweave root (see `activate_at`). A failure before the
    // hooks leaves a seat nothing can use, so the guard rolls it back; one at
    // the hooks leaves a usable seat whose install state is incomplete, which
    // is kept, as `add` keeps a manifest change whose hooks failed.
    rollback.activating = true;
    let hooks_failed =
        match crate::activate::activate_workweave(project, &workweave_dir, activation) {
            Ok(_) => None,
            Err(crate::activate::ActivationFailure::BeforeHooks(e)) => return Err(e),
            Err(crate::activate::ActivationFailure::AtHooks(e)) => Some(e),
        };

    // Record the workweave in the primary-side registry so `list`, `delete`,
    // and doctor find it without re-scanning. Absolute path so per-workweave
    // `--dir` overrides are as first-class as default-container placements.
    // Failure to record is surfaced (not swallowed): a workweave without a
    // registry entry becomes an on-disk orphan that consumers cannot address
    // by name, and silent auto-adoption in read paths is deliberately not
    // provided (see module docs).
    let waited_for_a_peer = workweave_index::record_workweave_waiting(
        primary_root,
        project,
        name,
        CanonicalPath::of(&workweave_dir),
        CanonicalPath::of(source_root),
    )
    .context("failed to record workweave in the primary-side registry")?;
    if waited_for_a_peer {
        views.waited();
    }

    let vcs = project_vcs.as_ref();
    if let (Some(branch), Some(record)) = (&intent.branch, &intent.creating) {
        if let Some(line) =
            crate::switch::write_created_record(vcs, views, project, &project_dir, branch, record)?
        {
            eprintln!("rwv workweave create: {line}");
        }
        if let crate::records::Record::Feature { target, as_mode } = record {
            for line in crate::branch::target_recorded_lines(
                vcs,
                views,
                &project_dir,
                branch,
                target,
                *as_mode,
            )? {
                eprintln!("rwv workweave create: {line}");
            }
        }
    }
    let seat = crate::workspace::WorkspaceContext::resolve_for_project(&workweave_dir, project)?;
    crate::member_branch::apply_entries(views, &seat, CREATE, &intent.steps, activation)?;
    align_new_workweave(views, &seat, project, primary_root, intent.branch.is_none())?;
    if let (Some(branch), None) = (&intent.branch, &intent.creating) {
        let kept = crate::alignment::took_in(
            vcs,
            views,
            &crate::workspace::project_dir(primary_root, project),
            &branch.to_string(),
        )?;
        crate::alignment::record_took_in(
            vcs,
            views,
            &crate::workspace::project_dir(&workweave_dir, project),
            &branch.to_string(),
            &kept,
        )?;
    }
    if let (Some(branch), Some(_)) = (&intent.branch, &intent.creating) {
        record_forked_at(
            views,
            &workweave_dir,
            project,
            &crate::workspace::project_dir(&workweave_dir, project),
            &branch.to_string(),
        )?;
    }

    rollback.defuse();

    report_parent_leftovers(&leftovers, source_root, &workweave_dir);

    if let Some(cause) = hooks_failed {
        return Err(HooksIncomplete {
            dir: workweave_dir,
            cause,
        }
        .into());
    }

    Ok(CreatedWorkweave {
        path: workweave_dir,
        placements,
    })
}

/// One line totaling how the members' files were placed, or none where no
/// backend could say.
fn placed_files_line(members: &[FilePlacement]) -> Option<String> {
    if members.is_empty() {
        return None;
    }
    let total = members
        .iter()
        .fold(FilePlacement::default(), |sum, files| FilePlacement {
            reflinked: sum.reflinked + files.reflinked,
            hardlinked: sum.hardlinked + files.hardlinked,
            written: sum.written + files.written,
        });
    Some(format!("files of {} member(s): {total}", members.len()))
}

/// Put the members of a new workweave where `rwv update` would, and record
/// the workspace as aligned for what its project repo has checked out.
fn align_new_workweave(
    views: &crate::views::Views,
    seat: &crate::workspace::WorkspaceContext,
    project: &ProjectName,
    primary_root: &Path,
    detached: bool,
) -> anyhow::Result<()> {
    let root = seat.active_path();
    let project_dir = project_dir(root, project);
    let vcs = project_vcs();
    if detached {
        let aligner = crate::alignment::Aligner::open(
            views,
            root,
            project,
            crate::alignment::Accounting::default(),
        )?;
        let mut state = aligner.state.clone();
        state.aligned = Some(crate::alignment::Aligned::Detached);
        crate::alignment::store_state(vcs.as_ref(), views, &project_dir, &state)?;
        return Ok(());
    }
    let manifest = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
    let lock_path = LockFile::path_in(&project_dir);
    let lock = lock_path
        .exists()
        .then(|| LockFile::from_state(&lock_path).ok())
        .flatten();
    let aligner = crate::alignment::Aligner::open(
        views,
        root,
        project,
        crate::alignment::Accounting::scan_sharing(views, primary_root, root, project)?,
    )?;
    for (path, entry) in manifest.iter_entries() {
        let dir = root.join(path.as_path());
        let member_vcs = vcs_for(entry.vcs_type);
        if is_dangling_link(&dir) || !views.handle(member_vcs.as_ref(), &dir).is_ok() {
            continue;
        }
        let member = crate::alignment::Member {
            path,
            entry,
            dir: &dir,
            vcs: member_vcs.as_ref(),
        };
        let plan = aligner.plan(views, &member, lock.as_ref())?;
        match aligner.apply(views, &member, &plan, path)? {
            crate::alignment::Applied::Aligned { .. } => {}
            crate::alignment::Applied::Left { judged } => {
                let mut report = crate::diagnosis::Report::default();
                for line in judged {
                    report.add(line);
                }
                eprint!("{}", report.render(CREATE));
            }
        }
    }
    crate::alignment::record(views, root, project)?;
    Ok(())
}

/// Record each repo's commit as the workweave of a branch it creates starts as
/// what that branch took in: the base its own work begins after. An existing
/// branch opened here records nothing: its own work may already lie below
/// its tip.
fn record_forked_at(
    views: &crate::views::Views,
    root: &Path,
    project: &ProjectName,
    project_dir: &Path,
    branch: &str,
) -> anyhow::Result<()> {
    let manifest = Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?;
    let mut tips = std::collections::BTreeMap::new();
    let project_head = views.head(project_vcs().as_ref(), project_dir)?;
    tips.insert(
        crate::alignment::took_in_key(&crate::manifest::RepoKey::Project, project),
        project_head.id().clone(),
    );
    for (path, entry) in manifest.iter_entries() {
        let dir = root.join(path.as_path());
        let member_vcs = vcs_for(entry.vcs_type);
        if let Ok(head) = views.head(member_vcs.as_ref(), &dir) {
            tips.insert(path.as_str().to_owned(), head.id().clone());
        }
    }
    crate::alignment::record_took_in(project_vcs().as_ref(), views, project_dir, branch, &tips)
}

/// What the parent holds uncommitted, which the new workweave does not carry:
/// it starts from commits. A checkout that does not read is named too, since
/// it may hold some.
fn parent_leftovers(
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    source_root: &Path,
    project: &ProjectName,
    source_project: &Path,
    manifest: &Manifest,
) -> Vec<String> {
    let unread = |path: &dyn std::fmt::Display, e: VcsError| {
        format!("{path} (what it holds could not be read: {e:#})")
    };
    let project_path = project_rel_path(project);
    let mut held: Vec<String> = match views.checkout(project_vcs, source_project) {
        Ok(seen) => seen
            .reported()
            .map(|edit| format!("{project_path}/{}", edit.path))
            .collect(),
        Err(e) => vec![unread(&project_path, e)],
    };
    for (path, entry) in manifest.iter_entries() {
        let vcs = vcs_for(entry.vcs_type);
        let dir = source_root.join(path.as_path());
        if views.handle(vcs.as_ref(), &dir).is_err() {
            continue;
        }
        match views.checkout(vcs.as_ref(), &dir) {
            Ok(seen) if seen.reports_edits() => {
                held.push(format!("{path} (uncommitted changes)"));
            }
            Ok(_) => {}
            Err(e) => held.push(unread(path, e)),
        }
    }
    held
}

fn report_parent_leftovers(held: &[String], source_root: &Path, workweave_dir: &Path) {
    if !held.is_empty() {
        eprintln!(
            "rwv workweave create: {} holds uncommitted changes that stay there, as {} starts \
             from commits: {}",
            source_root.display(),
            workweave_dir.display(),
            held.join(", ")
        );
    }
}

/// [`create_workweave`]'s error when the workweave was created and registered
/// and only its install hooks failed: the seat is usable and kept, so an agent
/// runtime's create hook can hand it over and leave the hooks to `rwv
/// materialize`.
#[derive(Debug)]
pub struct HooksIncomplete {
    pub dir: PathBuf,
    pub cause: anyhow::Error,
}

impl HooksIncomplete {
    /// The failure as a warning on stderr, for a caller that hands the seat
    /// over instead of failing.
    pub fn warn(&self) {
        eprintln!("rwv workweave create: warning: {self}: {:#}", self.cause);
    }
}

impl std::fmt::Display for HooksIncomplete {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "workweave created at {}; only its install hooks did not complete. Fix \
             the cause, then run `rwv materialize` inside it",
            self.dir.display()
        )
    }
}

impl std::error::Error for HooksIncomplete {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.cause.as_ref())
    }
}

/// What an agent runtime's create hook gets from [`create_workweave`]'s
/// result: the seat even when only its install hooks failed, that failure
/// turned into a warning, and every other error unchanged.
pub fn hand_over_seat(created: anyhow::Result<PathBuf>) -> anyhow::Result<PathBuf> {
    match created {
        Err(e) => match e.downcast::<HooksIncomplete>() {
            Ok(incomplete) => {
                incomplete.warn();
                Ok(incomplete.dir)
            }
            Err(e) => Err(e),
        },
        created => created,
    }
}

/// Write a current marker naming `name` into `dir`, which already exists, and
/// return it; `None` where `dir` is no workweave of `project` this create may
/// record, so the caller judges it as an existing workweave.
///
/// `dir` is recorded when `--dir` named it, its project checkout is a linked
/// checkout of `project`'s clone in `primary_root` and its marker is not usable
/// (absent, damaged, an earlier shape), or when its marker is usable and names a workweave another
/// directory's marker claims too, with the index recording `dir` under none.
/// A newer release's marker and a usable one naming another workweave are
/// refused, and nothing is written.
fn adopt_in_place(
    views: &crate::views::Views,
    primary_root: &Path,
    source_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
    dir: &Path,
    placement: &Placement,
) -> anyhow::Result<Option<WorkweaveMarker>> {
    let named_by_dir = matches!(placement, Placement::Dir(_));
    let way_out = Exit::from_directory(placement);
    let primary = CanonicalPath::of(primary_root);
    let in_this_clone =
        crate::workspace::relation_primary(dir, project)?.as_ref() == Some(&primary);
    let recorded = recorded_name_at(primary_root, project, dir)?;
    let taken_by = |held: &WorkweaveName| {
        occupied_by_another_workweave(
            project,
            name,
            primary_root,
            source_root,
            crate::workspace::describe_existing(dir),
            Some(held),
            way_out,
        )
        .judge(project_vcs().as_ref())
        .refused()
    };
    match crate::workspace::marker_held(dir) {
        crate::workspace::MarkerHeld::Newer => {
            WorkweaveMarker::read(dir)?;
            Ok(None)
        }
        crate::workspace::MarkerHeld::Unusable => {
            if !named_by_dir || !in_this_clone {
                return Ok(None);
            }
            if let Some(held) = recorded.as_ref().filter(|held| *held != name) {
                return Err(taken_by(held));
            }
            let marker =
                WorkweaveMarker::new(primary_root, project.clone(), name.clone(), source_root);
            marker.write(dir)?;
            Ok(Some(marker))
        }
        crate::workspace::MarkerHeld::Usable(marker) => {
            if marker.name() == name
                || marker.project() != project
                || !marker.names_primary(&primary)
            {
                return Ok(None);
            }
            let duplicate = in_this_clone
                && recorded.is_none()
                && crate::check::workweave_claimants(views, primary_root, project, marker.name())
                    .len()
                    > 1;
            if !duplicate {
                return Err(taken_by(marker.name()));
            }
            let renamed = WorkweaveMarker::new(
                primary_root,
                project.clone(),
                name.clone(),
                marker.parent().as_path(),
            );
            renamed.write(dir)?;
            Ok(Some(renamed))
        }
    }
}

/// The spelling of a create, as an existing workweave is compared against it.
struct ReuseRequest<'a> {
    primary_root: &'a Path,
    source_root: &'a Path,
    project: &'a ProjectName,
    name: &'a WorkweaveName,
    flat: &'a crate::naming::FlatAddress,
    branch: &'a BranchChoice,
    spelling: Option<&'a crate::switch::Spelling>,
    at: Option<&'a str>,
    entries: &'a [crate::member_branch::BranchEntry],
    way_out: Exit,
}

/// Return the workweave at `workweave_dir` when it is clean, its marker names
/// this primary, project and parent, and it holds what the same spelling
/// would make; anything else is refused as `name` taken, listing what
/// differs. Nothing changes either way, so non-git state an agent wrote
/// between invocations survives.
fn reuse_existing_workweave(
    views: &crate::views::Views,
    request: &ReuseRequest<'_>,
    workweave_dir: &Path,
) -> anyhow::Result<PathBuf> {
    let ReuseRequest {
        primary_root,
        source_root,
        project,
        name,
        way_out,
        ..
    } = *request;
    let recorded_as = recorded_name_at(primary_root, project, workweave_dir)?;
    let taken_holding = |held_by: Vec<String>, edits: bool| {
        let judging = deletable_as(
            name_taken(project, name, held_by, way_out)
                .bind("<project>", project)
                .in_primary(primary_root, source_root),
            recorded_as.as_ref(),
        );
        match edits {
            true => judging.without(&[crate::diagnosis::ChoiceId::C9]),
            false => judging,
        }
        .judge(project_vcs().as_ref())
        .refused()
    };
    let taken = |held_by: Vec<String>| taken_holding(held_by, false);
    let Some(marker) = WorkweaveMarker::read(workweave_dir)? else {
        let exit = match way_out {
            Exit::AnotherName => "another name, or another directory with `--dir`",
            Exit::AnotherDir => "another directory with `--dir`",
        };
        crate::refuse!(
            RefusalKind::TargetDirOccupied,
            "cannot create workweave `{}` for project `{}`: {} holds no .rwv-workweave marker, \
             so it is no workweave rwv can address. Clear it yourself, or create the workweave \
             under {exit}.",
            name.as_str(),
            project.as_str(),
            workweave_dir.display()
        );
    };
    if marker.project() != project {
        return Err(taken(vec![format!(
            "{} is project `{}`'s workweave",
            workweave_dir.display(),
            marker.project()
        )]));
    }
    if !marker.names_primary(&CanonicalPath::of(primary_root)) {
        return Err(taken(vec![format!(
            "{} is a workweave of the primary at {}",
            workweave_dir.display(),
            marker.primary().as_path().display()
        )]));
    }
    if *marker.parent() != CanonicalPath::of(source_root) {
        return Err(taken(vec![format!(
            "{} was created from {}, not from {}",
            workweave_dir.display(),
            marker.parent().as_path().display(),
            source_root.display()
        )]));
    }

    let manifest =
        Manifest::from_path(&project_dir(workweave_dir, project).join(Manifest::FILE_NAME))?;
    let mut differing: Vec<String> = Vec::new();
    for (repo_path, entry) in manifest.iter_entries() {
        let vcs = vcs_for(entry.vcs_type);
        let dest = workweave_dir.join(repo_path.as_path());
        if dest.exists()
            && views
                .checkout(vcs.as_ref(), &dest)
                .map(|view| view.reports_edits())?
        {
            differing.push(format!("{}: uncommitted changes", repo_path.as_str()));
        }
    }
    let project_vcs = project_vcs();
    let seat_project = project_dir(workweave_dir, project);
    if views.handle(project_vcs.as_ref(), &seat_project).is_ok()
        && views
            .checkout(project_vcs.as_ref(), &seat_project)
            .map(|view| view.reports_edits())?
    {
        differing.push(format!(
            "{}: uncommitted changes",
            project_rel_path(project)
        ));
    }
    let edits = !differing.is_empty();
    differing.extend(spelling_differences(
        request,
        project_vcs.as_ref(),
        views,
        &seat_project,
        &manifest,
    )?);
    if !differing.is_empty() {
        return Err(taken_holding(differing, edits));
    }
    record_what_a_stopped_create_left(request, project_vcs.as_ref(), views)?;
    eprintln!(
        "rwv workweave create: {name} already exists at {} and holds what this create would \
         make; returned as it is",
        workweave_dir.display()
    );
    Ok(workweave_dir.to_path_buf())
}

/// A create that stopped before it recorded its branch left the workweave
/// without a record: the same spelling, run again, writes the one it would
/// have written.
fn record_what_a_stopped_create_left(
    request: &ReuseRequest<'_>,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
) -> anyhow::Result<()> {
    let text = match request.branch {
        BranchChoice::Minted => EphemeralRefName::mint(request.flat).to_string(),
        BranchChoice::New(text) => text.clone(),
        BranchChoice::Open(_) | BranchChoice::Detach(_) => return Ok(()),
    };
    let project = request.project;
    let source_project = project_dir(request.source_root, project);
    let branch = crate::switch::named(vcs, project, &source_project, &text, CREATE)?;
    let store = crate::records::Store::open(vcs, views, &source_project)?;
    let view = store.view()?;
    if !matches!(view.lookup(&branch), crate::records::Lookup::Unrecorded) {
        return Ok(());
    }
    let record = match request.spelling {
        Some(crate::switch::Spelling::Declared) => crate::records::Record::Declared,
        Some(crate::switch::Spelling::Target(target)) => {
            let target = crate::switch::named(vcs, project, &source_project, target, CREATE)?;
            crate::branch::feature_record(&view, &branch, &target).map_err(|e| {
                crate::branch::write_refusal(
                    vcs,
                    views,
                    &store,
                    project,
                    &source_project,
                    &branch,
                    e,
                )
            })?
        }
        None => {
            let Some(parent) = crate::branch::workweave_parent(views, &source_project, project)?
            else {
                return Ok(());
            };
            crate::branch::feature_record(&view, &branch, &parent).map_err(|e| {
                crate::branch::write_refusal(
                    vcs,
                    views,
                    &store,
                    project,
                    &source_project,
                    &branch,
                    e,
                )
            })?
        }
    };
    if let Some(line) =
        crate::switch::write_created_record(vcs, views, project, &source_project, &branch, &record)?
    {
        eprintln!("rwv workweave create: {line}");
    }
    if let crate::records::Record::Feature { target, as_mode } = &record {
        for line in crate::branch::target_recorded_lines(
            vcs,
            views,
            &source_project,
            &branch,
            target,
            *as_mode,
        )? {
            eprintln!("rwv workweave create: {line}");
        }
    }
    Ok(())
}

/// What the workweave's project repo holds that the create's spelling would
/// not have made.
fn spelling_differences(
    request: &ReuseRequest<'_>,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    seat_project: &Path,
    seat_manifest: &Manifest,
) -> anyhow::Result<Vec<String>> {
    let source_project = project_dir(request.source_root, request.project);
    let on = crate::branch::checked_out(vcs, views, seat_project)?;
    let mut differing = Vec::new();
    let wanted = match request.branch {
        BranchChoice::Minted => Some(EphemeralRefName::mint(request.flat).to_string()),
        BranchChoice::New(text) | BranchChoice::Open(text) => Some(text.clone()),
        BranchChoice::Detach(rev) => {
            let head = views.head(vcs, seat_project)?;
            let wanted = views
                .handle(vcs, &source_project)
                .and_then(|checkout| {
                    checkout.resolve_spelled(&crate::vcs::Spelled::by_operator(rev.as_str()))
                })
                .ok()
                .flatten();
            if on.is_some() || wanted.as_ref() != Some(&head) {
                differing.push(format!("it is not a detached workspace at {rev}"));
            }
            return Ok(differing);
        }
    };
    if on != wanted {
        differing.push(format!(
            "its project repo is on {}, not {}",
            on.as_deref().unwrap_or("no branch"),
            wanted.as_deref().unwrap_or("no branch")
        ));
        return Ok(differing);
    }
    let branch = crate::switch::named(
        vcs,
        request.project,
        &source_project,
        wanted.as_deref().expect("a branch choice names a branch"),
        CREATE,
    )?;
    if let Some(spelling) = request.spelling {
        let store = crate::records::Store::open(vcs, views, &source_project)?;
        let view = store.view()?;
        let agrees = match view.lookup(&branch) {
            crate::records::Lookup::Value(record) => crate::switch::spelling_agrees(
                &view,
                &branch,
                spelling,
                &record,
                vcs,
                (request.project, &source_project, CREATE),
            )?,
            _ => false,
        };
        if !agrees {
            differing.push(format!(
                "the record of {branch} is not the one this spelling gives"
            ));
        }
    }
    if let Some(at) = request.at {
        let seat_head = views.head(vcs, seat_project)?;
        let reaches = views
            .handle(vcs, &source_project)
            .and_then(|checkout| checkout.resolve(&crate::vcs::Spelled::by_operator(at)))
            .ok()
            .flatten()
            .is_some_and(|at| {
                views
                    .store_handle(vcs, seat_project)
                    .and_then(|store| store.history().is_ancestor(&at, seat_head.id()))
                    .unwrap_or(false)
            });
        if !reaches {
            differing.push(format!("it does not start at {at}"));
        }
    }
    for entry in request.entries {
        let declared = seat_manifest
            .get_entry(&entry.member)
            .map(|held| held.branch.local_counterpart().as_str().to_owned());
        if declared.as_deref() != Some(entry.branch.as_str()) {
            differing.push(format!(
                "{} does not declare {}",
                entry.member, entry.branch
            ));
        }
    }
    Ok(differing)
}

/// `name` judged taken for a new workweave of `project`, with what holds it.
fn name_taken(
    project: &ProjectName,
    name: &WorkweaveName,
    held_by: impl IntoIterator<Item = String>,
    way_out: Exit,
) -> crate::diagnosis::Judging {
    let dead = match way_out {
        Exit::AnotherName => crate::diagnosis::ChoiceId::AnotherDir,
        Exit::AnotherDir => crate::diagnosis::ChoiceId::AnotherName,
    };
    crate::diagnosis::State::NameTaken
        .of(project_rel_path(project))
        .subject(name)
        .by_verb("workweave create")
        .listing(held_by)
        .without(&[dead])
}

/// What frees a create from what holds its slot: a name the project records
/// elsewhere, or a directory named by the name, is left by another name; a
/// directory `--dir` named stays whatever name is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Exit {
    AnotherName,
    AnotherDir,
}

impl Exit {
    fn from_directory(placement: &Placement) -> Self {
        match placement {
            Placement::Dir(_) => Self::AnotherDir,
            Placement::Basedir(_) | Placement::DefaultBasedir => Self::AnotherName,
        }
    }
}

/// What a refusal over a directory some other workweave holds offers: deleting
/// that workweave only where the project records it, under the name it
/// records.
fn occupied_by_another_workweave(
    project: &ProjectName,
    name: &WorkweaveName,
    primary_root: &Path,
    source_root: &Path,
    occupant: String,
    recorded_as: Option<&WorkweaveName>,
    way_out: Exit,
) -> crate::diagnosis::Judging {
    let judging = name_taken(
        project,
        name,
        [format!("{occupant}, a different workweave's directory")],
        way_out,
    )
    .bind("<project>", project)
    .in_primary(primary_root, source_root);
    deletable_as(judging, recorded_as)
}

fn deletable_as(
    judging: crate::diagnosis::Judging,
    recorded_as: Option<&WorkweaveName>,
) -> crate::diagnosis::Judging {
    match recorded_as {
        Some(recorded) => judging.bind("<ww>", recorded),
        None => judging.without(&[crate::diagnosis::ChoiceId::C9]),
    }
}

fn recorded_name_at(
    primary_root: &Path,
    project: &ProjectName,
    dir: &Path,
) -> anyhow::Result<Option<WorkweaveName>> {
    Ok(workweave_index::read(primary_root, project)?
        .and_then(|index| index.entry_at(dir).map(|(recorded, _)| recorded.clone())))
}

/// Every checkout in a workweave that holds anything uncommitted, judged into
/// `report`: the project repo, every manifest member, and every checkout at
/// member depth the manifest does not name. The error is the first checkout
/// whose status could not be read, after every other one is judged.
/// `deleting` is the workweave `rwv workweave delete` refuses to delete, whose
/// refusal also offers deleting it past the edits; without it nothing is
/// refreshed there.
pub fn judge_dirty_checkouts(
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    workweave_dir: &Path,
    project: &ProjectName,
    manifest: &Manifest,
    deleting: Option<(&WorkweaveName, &[&'static str])>,
    report: &mut crate::diagnosis::Report,
) -> anyhow::Result<()> {
    let mut read = Ok(());
    for checkout in checkouts_in(project_vcs, views, workweave_dir, project, manifest)? {
        let vcs = checkout.vcs.as_deref().unwrap_or(project_vcs);
        let at = &checkout.at;
        let held = match at.held_by_operation(vcs, views) {
            Ok(Some(stopped)) => {
                let stopped = match deleting {
                    Some((_, given)) => stopped.by_verb("workweave delete").given(given),
                    None => stopped,
                };
                report.add(stopped.judge(vcs));
                continue;
            }
            Ok(None) => match deleting {
                Some(_) => at.held_by_edits(vcs, views, Counting::Reported),
                None => at
                    .read(vcs, views, Counting::Reported)
                    .and_then(|found| found.held(vcs, views)),
            },
            Err(why) => Err(why),
        };
        let mut judging = match held {
            Ok(Some(judging)) => judging,
            Ok(None) => continue,
            Err(why) => {
                read = read.and(Err(why.into()));
                continue;
            }
        };
        let says_nothing_more = matches!(
            judging.judged_state(),
            crate::diagnosis::State::EditsDirty
                | crate::diagnosis::State::EditsUnresolved
                | crate::diagnosis::State::EditsSubmoduleBehind
                | crate::diagnosis::State::EditsSubmoduleElsewhere
        );
        if at.dir.to_string_lossy().ends_with(REPLACED) {
            judging = judging.removing_store();
        }
        if !checkout.in_manifest && says_nothing_more {
            judging = judging.subject("not a manifest member");
        }
        if let Some((name, given)) = deleting {
            judging = judging
                .by_verb("workweave delete")
                .given(given)
                .bind("<ww>", name)
                .bind("<project>", project);
            if matches!(
                judging.judged_state(),
                crate::diagnosis::State::EditsMovedAndEdited
                    | crate::diagnosis::State::EditsSetBack
                    | crate::diagnosis::State::EditsDriftLeftInPlace
            ) {
                judging = judging.elsewhere(workweave_dir);
            }
        }
        report.add(judging.judge(vcs));
    }
    read
}

/// Each checkout in a workweave stopped in a VCS operation, judged: only that
/// operation's own continue or abort ends it, so no discard flag lifts it.
/// `by_operator` where `rwv workweave delete` refuses, which then offers
/// ending each operation and running it again.
pub fn judge_mid_operation_checkouts(
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    workweave_dir: &Path,
    project: &ProjectName,
    manifest: &Manifest,
    by_operator: bool,
    given: &[&'static str],
) -> anyhow::Result<Vec<crate::diagnosis::Judged>> {
    let mut busy = Vec::new();
    for checkout in checkouts_in(project_vcs, views, workweave_dir, project, manifest)? {
        let vcs = checkout.vcs.as_deref().unwrap_or(project_vcs);
        if views.handle(vcs, &checkout.at.dir).is_ok() {
            let stopped = checkout.at.held_by_operation(vcs, views)?;
            busy.extend(stopped.map(|stopped| match by_operator {
                true => stopped.by_verb("workweave delete").given(given).judge(vcs),
                false => stopped.judge(vcs),
            }));
        }
    }
    Ok(busy)
}

fn operation_lost_its_project_checkout(
    workweave_dir: &Path,
) -> anyhow::Result<Option<crate::op_state::OwnerRecord>> {
    Ok(crate::op_state::read_owner(workweave_dir)?
        .filter(|record| !project_dir(workweave_dir, &record.project).exists()))
}

/// A checkout in a workweave: whether the manifest names it, and its backend,
/// none for the project repo, whose backend the caller holds.
struct CheckoutIn {
    at: JudgedCheckout,
    in_manifest: bool,
    vcs: Option<Box<dyn Vcs>>,
}

fn checkouts_in(
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    workweave_dir: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> anyhow::Result<Vec<CheckoutIn>> {
    let mut found = Vec::new();
    let project_wt = project_dir(workweave_dir, project);
    if views.handle(project_vcs, &project_wt).is_ok() {
        found.push(CheckoutIn {
            at: JudgedCheckout::here(project_rel_path(project), &project_wt),
            in_manifest: true,
            vcs: None,
        });
    }
    for checkout in member_depth_checkouts(workweave_dir, manifest)? {
        let wt = workweave_dir.join(checkout.repo_path.as_path());
        if wt.exists() {
            let at = JudgedCheckout::here(&checkout.repo_path, &wt);
            found.push(CheckoutIn {
                at: match checkout.in_manifest {
                    true => at,
                    false => at.unlisted(),
                },
                in_manifest: checkout.in_manifest,
                vcs: Some(checkout.vcs),
            });
        }
    }
    Ok(found)
}

/// A slot at member depth in a workweave that removing the workweave would
/// take with it.
struct MemberDepthCheckout {
    repo_path: RepoPath,
    vcs: Box<dyn Vcs>,
    in_manifest: bool,
}

impl MemberDepthCheckout {
    fn label(&self) -> String {
        if self.in_manifest {
            self.repo_path.as_str().to_string()
        } else {
            format!("{} (not a manifest member)", self.repo_path)
        }
    }

    /// A clone [`replace_standalone_member`] left beside the checkout it made.
    fn is_moved_aside(&self) -> bool {
        !self.in_manifest && self.repo_path.as_str().ends_with(REPLACED)
    }
}

/// Every member the manifest names, whether or not it is on disk, then every
/// checkout at member depth it does not name: a member replay dropped but
/// could not prune, or one this workweave added that the manifest has not
/// taken. Removing the workweave directory takes the latter with it, so every
/// check and cleanup of a removal treats them as it treats members. A
/// symlinked slot is not a checkout of this workweave and is left out.
fn member_depth_checkouts(
    workweave_dir: &Path,
    manifest: &Manifest,
) -> anyhow::Result<Vec<MemberDepthCheckout>> {
    let mut checkouts: Vec<MemberDepthCheckout> = manifest
        .iter_entries()
        .map(|(repo_path, entry)| MemberDepthCheckout {
            repo_path: repo_path.clone(),
            vcs: vcs_for(entry.vcs_type),
            in_manifest: true,
        })
        .collect();
    for repo_path in crate::workspace::scan_member_depth_repos(workweave_dir)
        .into_iter()
        .filter(|repo_path| !manifest.contains_repo(repo_path))
    {
        let Some(vcs_type) =
            crate::manifest::VcsType::opening(&workweave_dir.join(repo_path.as_path()))?
        else {
            continue;
        };
        checkouts.push(MemberDepthCheckout {
            repo_path,
            vcs: vcs_for(vcs_type),
            in_manifest: false,
        });
    }
    Ok(checkouts)
}

/// Merge baselines for a workweave: workspace roots whose lineage counts as
/// "this work has landed". The recorded parent (the workspace the workweave
/// was forked from, and the default land target) comes first when the
/// marker is readable and the path still exists; then `landed_into`, the
/// workspace the op deleting this workweave has just synced it into; the
/// primary weave root is always included, last. With stacked workweaves a
/// child workweave's work lands in its parent workweave and may reach primary
/// only after further land hops — checking primary alone would refuse
/// every child retire. Each workspace is listed once, however it is spelled.
fn merge_baselines(
    workweave_dir: &Path,
    ws_root: &CanonicalPath,
    landed_into: Option<&CanonicalPath>,
) -> Vec<PathBuf> {
    let parent = WorkweaveMarker::read(workweave_dir)
        .ok()
        .flatten()
        .map(|marker| marker.parent().clone())
        .filter(|parent| parent.as_path().exists());
    let mut baselines: Vec<CanonicalPath> = Vec::new();
    for held in parent.into_iter().chain(landed_into.cloned()) {
        if held != *ws_root && !baselines.contains(&held) {
            baselines.push(held);
        }
    }
    baselines.push(ws_root.clone());
    baselines
        .into_iter()
        .map(CanonicalPath::into_path_buf)
        .collect()
}

/// Resolve the canonical store path that owns a workweave checkout, for the
/// worktree removals and registration drops below — and for any caller that
/// needs to tell a linked workspace apart from a store that merely sits where
/// one was expected (sync's prune of a dropped repo asks exactly that before
/// it deletes a directory).
///
/// Under the clone-topology invariants (see
/// `docs/explanation/joints/clone-topology.md`) every workweave checkout is a
/// linked workspace whose `.git/` resolves into a canonical store somewhere
/// in the weave. `git worktree remove` and a registration drop only know
/// about the worktree they're invoked from when called in that canonical
/// store — running them in some other "looks like a clone of the same repo"
/// directory either silently no-ops (the registration stays stale) or fails
/// loudly with "is not a working tree".
///
/// Resolution order:
/// - If the checkout doesn't exist on disk, fall back to `fallback`. Nothing
///   to remove anyway; this just keeps the prune/branch-cleanup loop simple.
/// - Otherwise ask the VCS for the checkout's actual canonical store. If
///   that query fails (the checkout is a plain dir, not a repo), fall back
///   to `fallback`.
///
/// The fallback path is the `<ws_root>/<repo_path>` slot the legacy code
/// used unconditionally — preserving behavior for the (now-explicit)
/// "checkout is gone" branch while making the canonical resolution
/// authoritative for the live case.
pub(crate) fn resolved_worktree_parent(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    checkout: &Path,
    fallback: &Path,
) -> CanonicalPath {
    if !checkout.exists() {
        return CanonicalPath::of(fallback);
    }
    match views
        .store(vcs, checkout)
        .ok()
        .and_then(|view| view.home().map(CanonicalPath::of))
    {
        Some(p) => p,
        None => CanonicalPath::of(fallback),
    }
}

/// Refuse `rwv workweave delete` when a checkout under `workweave_dir`
/// holds the canonical store that OTHER worktrees link into — the
/// catastrophic case the clone-topology joint flags as inverted topology.
///
/// The precondition: each per-repo workweave checkout MUST be a linked
/// workspace, not a canonical store with foreign dependents. Deleting a
/// canonical store while other worktrees still link into it would orphan
/// every dependent worktree on disk.
///
/// Returns `Err` pointing the operator at
/// `rwv doctor` (where the topology check lives, per the joint). This refusal
/// is NOT bypassable by the discard flags — they consent to losing this
/// workweave's work, not to corrupting other workweaves whose object DAG we
/// happen to be hosting. The operator must repair topology first (operator
/// work, out of scope for this verb).
///
/// Returns `Ok(())` when no per-repo checkout is a canonical store with
/// foreign dependents, OR when the only worktree the canonical store knows
/// about is the workweave's own checkout (the topology is fine — git just
/// records the checkout as its own worktree).
fn refuse_if_checkouts_host_foreign_worktrees(
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    ws_root: &Path,
    workweave_dir: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> anyhow::Result<()> {
    let mut hazards: Vec<String> = Vec::new();
    let mut stranded: Vec<String> = Vec::new();
    let mut bring_in: Vec<String> = Vec::new();
    let mut unnamed_stranded = false;

    let mut check = |vcs: &dyn Vcs,
                     checkout: &Path,
                     label: String,
                     in_manifest: bool,
                     is_moved_aside: bool| {
        if !checkout.exists() {
            return;
        }
        let canonical = match views
            .store(vcs, checkout)
            .ok()
            .and_then(|view| view.home().map(CanonicalPath::of))
        {
            Some(p) => p,
            None => return, // not a repo; nothing to host
        };
        let checkout_canonical = CanonicalPath::of(checkout);
        if canonical != checkout_canonical {
            // Linked workspace — the canonical store lives elsewhere; this
            // checkout cannot have foreign dependents.
            return;
        }
        // checkout IS the canonical store. Enumerate every worktree this
        // store knows about and flag any whose path is NOT under our
        // workweave_dir (foreign — would be orphaned by delete).
        let worktrees = match views.store(vcs, checkout).map(|view| view.checkout_dirs()) {
            Ok(ws) => ws,
            Err(_) => return,
        };
        let ww_canonical = CanonicalPath::of(workweave_dir);
        let mut foreign: Vec<PathBuf> = Vec::new();
        for wt in worktrees {
            let wt_canon = CanonicalPath::of(&wt);
            if wt_canon == checkout_canonical {
                continue; // the canonical store's own "main" entry
            }
            if !ww_canonical.contains(&wt_canon) {
                foreign.push(wt);
            }
        }
        if !foreign.is_empty() {
            let mut lines = vec![format!(
                "{label}: checkout is itself a canonical store with {} dependent linked checkout(s):",
                foreign.len()
            )];
            for wt in &foreign {
                lines.push(format!("    - {}", wt.display()));
            }
            hazards.push(lines.join("\n"));
            return;
        }
        // Its commits are asked about with everything else only it holds.
        if is_moved_aside {
            return;
        }
        let held_in = crate::workspace::quoted(checkout);
        let detached_stray = match views.checkout(vcs, checkout).map(|view| view.on.clone()) {
            Ok(crate::vcs::On::Detached { at }) => views
                .reached_by_no_branch(vcs, checkout, &at, crate::vcs::RemoteTracking::Counted)
                .map(|stray| (at, stray.len()))
                .ok()
                .filter(|(_, count)| *count > 0),
            _ => None,
        };
        let mut holding = match views
            .store(vcs, checkout)
            .and_then(|view| Ok((view, views.store_handle(vcs, checkout)?)))
        {
            Ok((view, store)) => view
                .branches
                .iter()
                .filter_map(|(branch, facts)| {
                    match store.history().commits(&view.unpushed(&facts.tip)) {
                        Ok(commits) if commits.is_empty() => None,
                        Ok(commits) => {
                            if in_manifest {
                                let weave_clone = crate::workspace::quoted(&ws_root.join(&label));
                                bring_in.push(format!(
                                    "git -C {weave_clone} fetch {held_in} {branch}:{branch}"
                                ));
                            } else {
                                unnamed_stranded = true;
                            }
                            Some(format!("{branch} ({} commit(s))", commits.len()))
                        }
                        Err(_) => Some(format!("{branch} (could not be read)")),
                    }
                })
                .collect::<Vec<_>>(),
            Err(_) => vec!["its branches could not be listed".to_owned()],
        };
        if let Some((at, count)) = detached_stray {
            holding.push(format!(
                "detached HEAD ({count} commit(s)); keep them with `git -C {held_in} branch \
                 <name> {}`, then retry",
                at.short()
            ));
        }
        if !holding.is_empty() {
            stranded.push(format!("{label}: {}", holding.join(", ")));
        }
    };

    // Project worktree.
    let project_wt = project_dir(workweave_dir, project);
    check(
        project_vcs,
        &project_wt,
        project_rel_path(project),
        true,
        false,
    );

    for checkout in member_depth_checkouts(workweave_dir, manifest)? {
        check(
            checkout.vcs.as_ref(),
            &workweave_dir.join(checkout.repo_path.as_path()),
            checkout.label(),
            checkout.in_manifest,
            checkout.is_moved_aside(),
        );
    }

    let workweave_label = workweave_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| workweave_dir.display().to_string());

    if !hazards.is_empty() {
        crate::refuse!(
            RefusalKind::StandaloneInWorkweave,
            "rwv workweave delete: refusing — inverted clone topology detected.\n\
             The following checkout(s) inside workweave {} are themselves canonical \
             stores that other checkouts link into; deleting this workweave would orphan \
             those dependents:\n  {}\n\n\
             Run `rwv doctor` for a full topology audit and remediation guidance. \
             No discard flag waives this refusal: those consent to losing this workweave's \
             work, not to corrupting unrelated checkouts whose object store we happen to be \
             hosting.",
            workweave_label,
            hazards.join("\n  "),
        )
    }
    if !stranded.is_empty() {
        let repair = if bring_in.is_empty() {
            String::new()
        } else {
            format!(
                "Bring those commits into the weave's own clone of each repo the manifest \
                 names, so that `rwv doctor --fix` run in the workweave makes the checkout a \
                 worktree of it and moves the clone aside; remove the clone it names, then \
                 delete:\n  {}\n  rwv -C {} doctor --fix\n",
                bring_in.join("\n  "),
                crate::workspace::quoted(workweave_dir),
            )
        };
        let exits = match (repair.is_empty(), unnamed_stranded) {
            (_, true) if !repair.is_empty() => {
                "A checkout the manifest does not name has no weave clone to bring its commits \
                 into: move it out of the workweave, or remove it, then delete. "
            }
            (_, true) => {
                "A checkout the manifest does not name has no weave clone to bring its commits \
                 into. Move it out of the workweave, or remove it, then delete. "
            }
            _ => "Or move the clone out of the workweave, then delete. ",
        };
        crate::refuse!(
            RefusalKind::StandaloneInWorkweave,
            "rwv workweave delete: refusing — the following checkout(s) inside workweave {} \
             are themselves canonical stores holding commits no remote has, and a restore point \
             written there would go with them:\n  {}\n\n\
             {repair}{exits}\
             `rwv doctor` reports the clone as `standalone-in-workweave`. \
             No discard flag waives this refusal.",
            workweave_label,
            stranded.join("\n  "),
        )
    }
    Ok(())
}

/// Resolve the parent that children of the workweave at `retiree_dir` should
/// be adopted by when the retiree is retired or deleted.
///
/// Children re-point to the RETIREE'S OWN recorded parent
/// (the grandparent), so the lineage stays transitive by construction — the
/// retiree's unique commits have just landed in that grandparent. If the
/// retiree's marker is unreadable, records no parent, or records a parent that
/// no longer exists on disk (itself already retired), fall back to `primary`,
/// which always exists.
fn adoptive_parent_for_children(retiree_dir: &Path, primary_root: &Path) -> PathBuf {
    let grandparent = match WorkweaveMarker::read(retiree_dir) {
        Ok(Some(marker)) if marker.parent().as_path().exists() => Some(marker.parent().clone()),
        _ => None,
    };
    grandparent
        .unwrap_or_else(|| CanonicalPath::of(primary_root))
        .into_path_buf()
}

/// Enumerate the live children of the workweave at `retiree_dir` and re-point
/// each child's `.rwv-workweave` `parent:` to `new_parent`, printing one loud
/// line per adopted child.
///
/// A "child" is any workweave under the same primary whose marker's `parent`
/// field canonically resolves to `retiree_dir`. Branch names are creation-time
/// namespaces, NOT lineage records, so they are deliberately left untouched —
/// this is exactly why consumers must read parent from the marker, never from
/// the branch name.
///
/// Shared by both the retire (`land --retire`) and `workweave delete` paths
/// so the adoption semantics live in exactly one place. Runs BEFORE the retiree
/// directory is removed (the enumeration reads on-disk markers, but the
/// grandparent resolution in [`adoptive_parent_for_children`] must see the
/// retiree's own marker while it still exists).
///
/// Best-effort per child: a marker that can't be rewritten is reported to
/// stderr but does not abort the retire/delete (the alternative — leaving the
/// retiree in place — is strictly worse, and `rwv doctor --fix` re-points any
/// child left dangling by a partial failure).
fn adopt_children_of(
    views: &crate::views::Views,
    retiree_dir: &Path,
    primary_root: &Path,
    project: &ProjectName,
) {
    let new_parent = adoptive_parent_for_children(retiree_dir, primary_root);

    let retiree_canonical = CanonicalPath::of(retiree_dir);

    // A retiree that IS its own adoptive parent (should not happen — the
    // grandparent is a different workspace) would create a self-loop; guard
    // against it defensively.
    let new_parent_canonical = CanonicalPath::of(&new_parent);

    for (child, child_dir) in
        list_workweave_dirs_of(views, primary_root, std::slice::from_ref(project))
    {
        let child_canonical = CanonicalPath::of(&child_dir);
        // Never re-point the retiree's own marker.
        if child_canonical == retiree_canonical {
            continue;
        }
        let marker = match WorkweaveMarker::read(&child_dir) {
            Ok(Some(m)) => m,
            _ => continue,
        };
        if *marker.parent() != retiree_canonical {
            continue;
        }
        // Defensive: don't create a self-parent marker.
        if new_parent_canonical == child_canonical {
            eprintln!(
                "warning: not adopting child workweave {child}: adoptive parent \
                 {} is the child itself; run `rwv doctor --fix` to re-point to primary",
                new_parent.display()
            );
            continue;
        }
        if let Err(e) = crate::workspace::reparent(primary_root, &child_dir, marker, &new_parent) {
            eprintln!(
                "warning: failed to adopt child workweave {child}: could not rewrite \
                 marker ({e:#}); run `rwv doctor --fix` to re-point its parent"
            );
            continue;
        }
        eprintln!(
            "adopted child workweave {child}: parent now {}",
            new_parent.display()
        );
    }
}

/// The baselines the branch a workweave left in a store may be measured
/// against, as tips, restricted to the ones sharing `store`'s object DAG.
///
/// An `is_ancestor` query whose operands live in different object DAGs is
/// silently unsound (docs/explanation/joints/clone-topology.md), so a baseline
/// whose canonical store differs is simply not a baseline here.
fn baseline_tips_in_store(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Path,
    baselines: &[PathBuf],
    rel: &Path,
) -> Vec<ResolvedRevisionId> {
    let mut tips = Vec::new();
    for base in baselines {
        let candidate = base.join(rel);
        if !views.handle(vcs, &candidate).is_ok() || store_behind(vcs, views, &candidate) != store {
            continue;
        }
        if let Ok(tip) = views.head(vcs, &candidate) {
            tips.push(tip);
        }
    }
    tips
}

/// Delete the branch a workweave was given in `store` when the baselines'
/// checkouts reach it, and say so when they do not. Restore points, pins and the
/// branch it lands into are the deletion rule's; this is the lineage judgment
/// of the verbs that take a checkout out of a store without having a weave
/// branch to judge it by.
fn retire_lineage_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Path,
    ephemeral: &EphemeralRefName,
    label: &str,
    baseline_tips: &[ResolvedRevisionId],
    releaser: Releaser,
) {
    let say = releaser.prefix();
    let raw = ephemeral.to_raw();
    match DestroyProof::landed(vcs, store, Site::Local, &raw, baseline_tips) {
        Ok(Some(proof)) => {
            let why = proof.describe();
            if let Err(e) = views.store_write(vcs, store, |_, _| {
                Ok(((), crate::vcs::destroy(vcs, proof)?))
            }) {
                eprintln!("{say}warning: {label}: could not delete branch {raw} ({why}): {e:#}");
            }
        }
        Ok(None) => {
            if matches!(
                views.store(vcs, store).map(|view| view.resolved_tip(&raw)),
                Ok(Some(_))
            ) {
                eprintln!(
                    "{say}left: {label}: branch {raw} holds commits no baseline contains; \
                     left in place"
                );
            }
        }
        Err(e) => eprintln!("{say}warning: {label}: could not judge branch {raw}: {e:#}"),
    }
}

/// The verb taking a workweave's checkout out of its store, as the lines about
/// the branch it retires there say it.
#[derive(Clone, Copy)]
pub(crate) enum Releaser {
    Prune,
    Remove,
}

impl Releaser {
    fn prefix(self) -> &'static str {
        match self {
            Self::Prune => "  ",
            Self::Remove => "",
        }
    }
}

/// A workweave's checkout of one repo, on its way out of the store it links
/// into, with the branch the workweave was given there and the tips that
/// count as having landed that branch.
pub(crate) struct WorkweaveCheckout {
    store: PathBuf,
    path: PathBuf,
    ephemeral: EphemeralRefName,
    baseline_tips: Vec<ResolvedRevisionId>,
    let_go: Vec<crate::vcs::NestedHolds>,
}

impl WorkweaveCheckout {
    pub(crate) fn store(&self) -> &Path {
        &self.store
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// `baselines` are the workspaces whose checkout of `rel` counts as
    /// landed work ([`merge_baselines`]); only those sharing `store` vouch.
    fn new(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        store: PathBuf,
        path: PathBuf,
        workweave: &WorkweaveId,
        baselines: &[PathBuf],
        rel: &Path,
    ) -> Self {
        Self {
            baseline_tips: baseline_tips_in_store(vcs, views, &store, baselines, rel),
            ephemeral: EphemeralRefName::mint(&workweave.flat()),
            store,
            path,
            let_go: Vec::new(),
        }
    }

    /// With what the stores nested in it held as they were judged
    /// ([`crate::vcs::LinkedCheckouts::remove_checkout_letting_go`]).
    pub(crate) fn letting_go(self, stores: Vec<crate::vcs::NestedHolds>) -> Self {
        Self {
            let_go: stores,
            ..self
        }
    }

    /// For a workweave that stays: what lands its work is its parent's
    /// lineage and the primary weave's.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn of_live_workweave(
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        primary_root: &Path,
        workweave_dir: &Path,
        workweave: &WorkweaveId,
        store: PathBuf,
        path: PathBuf,
        rel: &Path,
    ) -> Self {
        let baselines = merge_baselines(workweave_dir, &CanonicalPath::of(primary_root), None);
        Self::new(vcs, views, store, path, workweave, &baselines, rel)
    }
}

/// Take one of a workweave's checkouts out of the store it links into: remove
/// the worktree, drop its registration, and delete the branch the workweave
/// was given in that store when its baselines reach it.
///
/// The branch pass runs whatever the removal did: a branch still held by a
/// checkout that would not come off is reported, not skipped. The removal's
/// own failure is what returns.
pub(crate) fn release_checkout(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    checkout: &WorkweaveCheckout,
    label: &str,
    releaser: Releaser,
    key: Option<&crate::vcs::RecordKey>,
) -> Result<Option<String>, VcsError> {
    let removed = remove_checkout(
        vcs,
        views,
        &checkout.store,
        &checkout.path,
        &checkout.let_go,
        key,
    );
    retire_lineage_branch(
        vcs,
        views,
        &checkout.store,
        &checkout.ephemeral,
        label,
        &checkout.baseline_tips,
        releaser,
    );
    removed
}

/// Remove the worktree at `path` from `store` as the operation step `key`,
/// with what the stores `let_go` in it hold, and drop its registration.
fn remove_checkout(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Path,
    path: &Path,
    let_go: &[crate::vcs::NestedHolds],
    key: Option<&crate::vcs::RecordKey>,
) -> Result<Option<String>, VcsError> {
    let removed = if path.exists() {
        // Of a removal cut short, what stands is not all its restore point holds.
        let is_whole = cut_short_at(vcs, views, store, path).is_ok_and(|cut| cut.is_none());
        let held_only_repositories = is_whole
            && views.checkout(vcs, path).is_ok_and(|view| {
                let repositories = repositories_among(&view, path).len();
                view.on.branch().is_some()
                    && repositories > 0
                    && view.reported().count() == repositories
            });
        remove_linked_letting_go(vcs, views, store, path, let_go, key).map(|removed| {
            removed.kept.map(|kept| {
                let (name, path) = (&kept.name, path.display());
                match held_only_repositories {
                    true => eprintln!(
                        "rwv: restore point {name} names the commit each repository inside {path} \
                         stood on, and holds none of their files"
                    ),
                    false => eprintln!(
                        "rwv: what {path} held that no branch does is kept as restore point \
                         {name} (`rwv restore-point list`)"
                    ),
                }
                kept.name.to_string()
            })
        })
    } else {
        Ok(None)
    };
    let _ = prune_registrations_under(vcs, views, store, path);
    removed
}

/// Remove the checkout at `path` from `store` as the operation step `key`,
/// first finishing a create or remove of it a kill interrupted where that
/// step's marker names it, or a remove no operation began where `key` is
/// `None`; any other refuses `Interrupted`. What it held that no branch does is
/// kept in the restore point the answer names.
pub(crate) fn remove_linked(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Path,
    path: &Path,
    key: Option<&crate::vcs::RecordKey>,
) -> Result<crate::vcs::Removed, VcsError> {
    remove_linked_letting_go(vcs, views, store, path, &[], key)
}

/// [`remove_linked`], with consent to lose what the stores `let_go`, nested in
/// the checkout, hold that no remote has.
fn remove_linked_letting_go(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Path,
    path: &Path,
    let_go: &[crate::vcs::NestedHolds],
    key: Option<&crate::vcs::RecordKey>,
) -> Result<crate::vcs::Removed, VcsError> {
    let standing = cut_short_at(vcs, views, store, path)?;
    let seen = match path.exists() {
        true => Some((views.handle(vcs, path)?, views.checkout(vcs, path)?)),
        false => None,
    };
    let removed = views.linked(vcs, store, |linked| {
        let removed = remove_through(linked, standing, seen, path, let_go, key)?;
        let effect = removed.effect.clone();
        Ok((removed, effect))
    });
    views.removed_checkout(path);
    removed
}

/// The create or remove of the checkout at `path` that a kill interrupted.
fn cut_short_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Path,
    path: &Path,
) -> Result<Option<crate::vcs::Interrupted>, VcsError> {
    let at = CanonicalPath::of(path);
    let view = views.store(vcs, store)?;
    let mut writes = view.linked_writes.iter();
    Ok(writes
        .find(|write| CanonicalPath::of(&write.dir) == at)
        .and_then(|write| write.interrupted.clone()))
}

fn remove_through(
    linked: &dyn crate::vcs::LinkedCheckouts,
    standing: Option<crate::vcs::Interrupted>,
    seen: Option<(
        crate::vcs::Checkout,
        std::sync::Arc<crate::vcs::CheckoutView>,
    )>,
    path: &Path,
    let_go: &[crate::vcs::NestedHolds],
    key: Option<&crate::vcs::RecordKey>,
) -> Result<crate::vcs::Removed, VcsError> {
    {
        if let Some(stopped) = standing {
            let is_removal = stopped.operation == crate::vcs::Operation::RemoveCheckout;
            let is_nobodys = stopped.key.is_none() && key.is_none() && is_removal;
            if !is_nobodys && !same_op(stopped.key.as_ref(), key) {
                return Err(VcsError::Refused {
                    repo: path.to_path_buf(),
                    refusal: Box::new(crate::vcs::Refusal {
                        why: crate::vcs::Why::Interrupted,
                        now: None,
                        effect: None,
                    }),
                });
            }
            let (ended, recovered) = linked.recover_letting_go(path, let_go)?;
            if let (true, crate::vcs::LinkedRecovered::Finished { kept, held }) =
                (is_removal, ended)
            {
                return Ok(crate::vcs::Removed {
                    kept: kept.or(held.map(|backup| *backup)),
                    effect: recovered,
                });
            }
            let Some((checkout, seen)) = seen else {
                return Ok(crate::vcs::Removed {
                    kept: None,
                    effect: recovered,
                });
            };
            let removed = linked.remove_checkout_letting_go(checkout, &seen, let_go, key)?;
            return Ok(crate::vcs::Removed {
                kept: removed.kept,
                effect: crate::vcs::Effect::Many(vec![recovered, removed.effect]),
            });
        }
        let Some((checkout, seen)) = seen else {
            return Ok(crate::vcs::Removed {
                kept: None,
                effect: crate::vcs::Effect::none(),
            });
        };
        linked.remove_checkout_letting_go(checkout, &seen, let_go, key)
    }
}

/// A checkout an operation removed as a step: where it stood, the store it was
/// linked to, and the restore points its removal kept.
pub(crate) struct RemovedCheckout {
    dir: PathBuf,
    store: PathBuf,
    kept: Vec<String>,
}

/// Make again each checkout the operation `ctx` runs inside had removed as a
/// step, for its abort; return those it cannot make yet, which the abort
/// makes once it has restored what they are made from.
pub(crate) fn remake_own_removed(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    verb: &str,
) -> anyhow::Result<Vec<RemovedCheckout>> {
    let Some(owner) = crate::op_state::resolve_to_owner(ctx.active_path())? else {
        return Ok(Vec::new());
    };
    let owner_workspace = owner.owner_workspace.as_path().to_path_buf();
    let writes: Vec<crate::op_state::LinkedWrite> = crate::op_state::read_owner(&owner_workspace)?
        .and_then(|record| {
            let id = record.id.clone();
            record.take_in.map(|take_in| {
                take_in
                    .linked_writes(&id)
                    .filter(|(_, write)| {
                        write.done && write.kind == crate::op_state::LinkedKind::Remove
                    })
                    .map(|(_, write)| write.clone())
                    .collect()
            })
        })
        .unwrap_or_default();
    let mut removed: Vec<RemovedCheckout> = Vec::new();
    for write in writes {
        match removed.iter_mut().find(|r| r.dir == write.dir) {
            Some(seen) => seen.kept.extend(write.kept),
            None => removed.push(RemovedCheckout {
                dir: write.dir,
                store: write.store,
                kept: write.kept,
            }),
        }
    }
    let mut pending = Vec::new();
    for RemovedCheckout { dir, .. } in &removed {
        if !dir.exists()
            && remake_project_checkout(views, ctx.primary_path(), ctx.active_path(), dir)?
        {
            eprintln!(
                "rwv {verb}: made again the checkout {} this operation had removed",
                dir.display()
            );
        }
    }
    for checkout in removed {
        let dir = &checkout.dir;
        if dir.exists() {
            continue;
        }
        match crate::check::remake_member(views, ctx, dir, true)? {
            true => eprintln!(
                "rwv {verb}: made again the checkout {} this operation had removed",
                dir.display()
            ),
            false => pending.push(checkout),
        }
    }
    Ok(pending)
}

/// Make again the project checkout of the workweave at `seat`, where `dir` is
/// it, as the project's clone in the weave at `primary` records it, else on the
/// workweave's branch where it stands; whether it was.
pub(crate) fn remake_project_checkout(
    views: &crate::views::Views,
    primary: &Path,
    seat: &Path,
    dir: &Path,
) -> anyhow::Result<bool> {
    let Some(marker) = crate::workspace::WorkweaveMarker::read(seat)? else {
        return Ok(false);
    };
    let project = marker.project().clone();
    if CanonicalPath::of(&project_dir(seat, &project)) != CanonicalPath::of(dir) {
        return Ok(false);
    }
    let Some(name) = workweave_name_for_path(primary, &project, seat)? else {
        return Ok(false);
    };
    let vcs = project_vcs();
    let store = project_dir(primary, &project);
    let recorded = crate::vcs::RegistrationRepair::Reattach { checkout: dir };
    let repaired = views.repair_registrations(vcs.as_ref(), &store, recorded)?;
    if repaired == crate::vcs::Repaired::Done {
        return Ok(true);
    }
    refuse_locked_gone(vcs.as_ref(), repaired, PROJECT_CLONE, &store, dir)?;
    let branch = EphemeralRefName::mint(
        &WorkweaveId {
            project: project.clone(),
            name,
        }
        .flat(),
    );
    let Some(tip) = views
        .store(vcs.as_ref(), &store)
        .map(|view| view.resolved_tip(&branch.to_raw()))?
    else {
        return Ok(false);
    };
    let _ = prune_registrations_under(vcs.as_ref(), views, &store, dir);
    birth_ephemeral_worktree(
        vcs.as_ref(),
        views,
        &store,
        dir,
        &branch,
        tip,
        WorktreeFiles::Written,
        BranchPolicy::Restore,
        None,
    )?
    .into_result()?;
    Ok(true)
}

/// Make again each checkout in `removed` an aborted operation had removed,
/// once the abort has restored the manifest that lists it, and name each it
/// cannot make, with the restore points holding what it held.
pub(crate) fn remake_removed(
    views: &crate::views::Views,
    ctx: &crate::workspace::WorkspaceContext,
    removed: &[RemovedCheckout],
) -> anyhow::Result<()> {
    for RemovedCheckout { dir, store, kept } in removed {
        if dir.exists() {
            continue;
        }
        if crate::check::remake_member(views, ctx, dir, false)? {
            eprintln!(
                "rwv abort: made again the checkout {} the operation had removed",
                dir.display()
            );
            continue;
        }
        eprintln!(
            "rwv abort: did not make again the checkout {} the operation had removed",
            dir.display()
        );
        for name in kept {
            eprintln!(
                "  what it held is kept as restore point {name}; {}",
                shows_kept(ctx, store, name)
            );
        }
    }
    Ok(())
}

/// Where restore point `name` of the repo at `store` is read from.
fn shows_kept(ctx: &crate::workspace::WorkspaceContext, store: &Path, name: &str) -> String {
    let at = CanonicalPath::of(store);
    let primary = CanonicalPath::of(ctx.primary_path());
    let operand = at
        .as_path()
        .strip_prefix(primary.as_path())
        .ok()
        .and_then(|rel| rel.to_str())
        .and_then(|rel| rel.parse::<crate::manifest::RepoOperand>().ok());
    match operand {
        Some(operand) => format!(
            "this shows it: {}",
            crate::sync::backup_show(&operand, store, &name)
        ),
        None => format!("it is in the repo at {}", store.display()),
    }
}

/// Refuse a removal of the checkout at `dir` as a step `key` of an
/// operation that filed no starting state of it: its abort would have nothing to
/// put back.
pub(crate) fn require_saved(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    key: Option<&crate::vcs::RecordKey>,
) -> anyhow::Result<()> {
    let Some(crate::vcs::RecordKey::Op { op, .. }) = key else {
        return Ok(());
    };
    let on = views.checkout(vcs, dir)?.on.clone();
    let saved = match views
        .store(vcs, dir)?
        .saved_checkout(&crate::op_state::SavepointKey::Op(op.clone()))
    {
        Some((Some(branch), _)) => on.branch() == Some(branch),
        Some((None, _)) => on.branch().is_none(),
        None => false,
    };
    if !saved {
        return Err(crate::untokened!(
            InternalInvariant,
            "operation {op} would remove the checkout {} it filed no starting state of, leaving its \
             abort nothing to put back",
            dir.display()
        ));
    }
    Ok(())
}

/// Whether the marker's `standing` key and `key` name steps of one
/// operation.
pub(crate) fn same_op(
    standing: Option<&crate::vcs::RecordKey>,
    key: Option<&crate::vcs::RecordKey>,
) -> bool {
    matches!(
        (standing, key),
        (
            Some(crate::vcs::RecordKey::Op { op: a, .. }),
            Some(crate::vcs::RecordKey::Op { op: b, .. }),
        ) if a == b
    )
}

/// Refuse the removal of the full clone at `dir` over what it, or a store
/// nested in it, holds that no remote has and `judged` did not read there.
fn refuse_full_clone_since(
    vcs: &dyn Vcs,
    dir: &Path,
    judged: &[crate::vcs::NestedHolds],
) -> Result<(), VcsError> {
    let store = vcs.open_store(dir)?;
    let Some(nested) = store.nested() else {
        return Ok(());
    };
    let mut stores = vec![nested.itself(dir)];
    stores.extend(nested.removed_with(dir)?);
    crate::vcs::refuse_over_nested(vcs, dir, &stores, judged).map(|_| ())
}

fn not_removed(repo: impl std::fmt::Display, why: &VcsError) -> String {
    match why.why() {
        Some(crate::vcs::Why::Moved) => format!(
            "{repo} {}, so nothing of it was removed",
            crate::sync::CHANGED_AFTER_JUDGED
        ),
        _ => format!("{repo}: {why:#}"),
    }
}

/// The step of the retiring operation a removal of `dir` is, journaled
/// before it; `None` for a delete no operation makes.
fn removal_step(
    deleter: &Deleter,
    workweave_dir: &Path,
    repo: crate::manifest::RepoKey,
    store: &Path,
    dir: &Path,
) -> anyhow::Result<Option<crate::vcs::RecordKey>> {
    match deleter {
        Deleter::RetiringOp { .. } => crate::op_state::journal_linked(
            workweave_dir,
            crate::op_state::LinkedWrite {
                repo,
                store: store.to_path_buf(),
                dir: dir.to_path_buf(),
                kind: crate::op_state::LinkedKind::Remove,
                done: false,
                kept: Vec::new(),
            },
        ),
        _ => Ok(None),
    }
}

/// [`crate::vcs::RegistrationRepair::DropGone`] of `checkout` in `store`.
fn drop_gone(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Path,
    checkout: &Path,
) -> Result<crate::vcs::Repaired, VcsError> {
    views.repair_registrations(
        vcs,
        store,
        crate::vcs::RegistrationRepair::DropGone { checkout },
    )
}

const PROJECT_CLONE: &str = "the project clone";
const MEMBER_CLONE: &str = "the canonical clone";

/// [`drop_gone`], refusing where a lock keeps the record.
fn drop_gone_unlocked(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    clone: &str,
    store: &Path,
    gone: &Path,
) -> anyhow::Result<()> {
    if views.store(vcs, store)?.registration(gone).is_none() {
        return Ok(());
    }
    refuse_locked_gone(vcs, drop_gone(vcs, views, store, gone)?, clone, store, gone)
}

/// Refuse to make the checkout at `gone` where `left` says a lock keeps
/// `store`'s record of it.
fn refuse_locked_gone(
    vcs: &dyn Vcs,
    left: crate::vcs::Repaired,
    clone: &str,
    store: &Path,
    gone: &Path,
) -> anyhow::Result<()> {
    if left != crate::vcs::Repaired::Left(RegistrationPrune::Locked) {
        return Ok(());
    }
    let unlock =
        crate::vcs::spelled_in(vcs, crate::vcs::Action::UnlockCheckout("<worktree>"), store)
            .replace("<worktree>", &crate::workspace::quoted(gone));
    crate::refuse!(
        RefusalKind::WorkweaveDrift,
        "{clone} at {} holds a locked registration of {}, whose directory is gone, so no linked \
         checkout can be made there. Unlock it with `{unlock}` if nothing else uses it, then re-run.",
        store.display(),
        gone.display(),
    )
}

/// Drop each of `repo`'s registrations of a worktree at or inside `dir`
/// whose directory is gone. A registration elsewhere is another checkout's,
/// which may only have moved, so it stays.
pub(crate) fn prune_registrations_under(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    dir: &Path,
) -> Result<(), VcsError> {
    let dir = CanonicalPath::of(dir);
    for registered in views.store(vcs, repo).map(|view| view.gone_checkouts())? {
        if dir.contains(&CanonicalPath::of(&registered)) {
            drop_gone(vcs, views, repo, &registered)?;
        }
    }
    Ok(())
}

/// What a workweave delete discarded, by kind. Each is kept as a restore point first.
#[derive(Debug, Clone, Default, serde::Serialize, schemars::JsonSchema)]
pub struct Discarded {
    /// Uncommitted edits, by repo.
    pub edits: Vec<KeptWork>,
    /// What a detached HEAD held that no branch reaches, by repo.
    pub detached_commits: Vec<KeptWork>,
}

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct KeptWork {
    pub path: String,
    /// The name `rwv restore-point drop` takes.
    #[serde(rename = "restore_point")]
    pub backup: String,
}

/// What `rwv workweave delete` did.
#[derive(Debug, Clone, Default)]
pub struct WorkweaveDeletion {
    pub discarded: Discarded,
    /// The deletion rule's outcome, when the workweave's aligned branch is a
    /// feature.
    pub rule: Option<crate::deletion::Outcome>,
}

impl WorkweaveDeletion {
    pub fn left_something(&self) -> bool {
        self.rule.as_ref().is_some_and(|r| r.left_something())
    }

    /// The branches the rule deleted after backing them up first.
    pub fn unlanded_branches(&self) -> Vec<&crate::deletion::Deleted> {
        self.rule
            .iter()
            .flat_map(crate::deletion::Outcome::backed_up)
            .collect()
    }

    pub fn print(&self) {
        for kept in &self.discarded.edits {
            eprintln!(
                "discarded edits: {} kept as restore point {} (`rwv restore-point list`)",
                kept.path, kept.backup
            );
        }
        for kept in &self.discarded.detached_commits {
            eprintln!(
                "discarded detached commits: {} kept as restore point {} (`rwv restore-point list`)",
                kept.path, kept.backup
            );
        }
        if let Some(rule) = &self.rule {
            for deleted in self.unlanded_branches() {
                eprintln!(
                    "discarded unlanded branch: {} {} kept as restore point {} (`rwv restore-point list`)",
                    deleted.path,
                    deleted.branch,
                    deleted.backup.as_deref().unwrap_or_default()
                );
            }
            rule.print();
        }
    }
}

/// Delete a workweave: remove worktrees (including project repo), delete the
/// workweave directory, and apply the deletion rule to its aligned branch when
/// that is a feature.
///
/// Refuses to delete a workweave with uncommitted changes (in the project
/// worktree or any manifest-repo worktree) unless `discard_uncommitted` carries
/// the operator's consent, and one with a detached HEAD holding commits no
/// branch reaches unless `discard_unlanded` does; each is kept as a restore point
/// first. A branch of the workweave that has not landed is not a refusal: the
/// rule keeps it, and `discard_unlanded` backs it up and deletes it. Only CLI
/// dispatch can mint either token, so no other caller can waive either refusal.
///
/// Independently of both waivers, refuses when any per-repo checkout in the
/// workweave is itself a canonical store with foreign worktrees linked into
/// it. This is the tier-0 invariant the clone-topology joint defines; delete
/// cannot safely proceed because the destructive worktree-remove + dir
/// removal would orphan the dependents. The operator must repair topology
/// via `rwv doctor` first.
///
/// The directory comes from the registry, and a missing, stale or foreign
/// entry refuses (see [`ensure_registered_workweave`]) rather than guessing
/// where the workweave lives. That round-trip witnesses that the victim is a
/// legitimate workweave of `project`, never that it is the one the caller
/// meant. `expected_dir` witnesses the latter: a caller that reached this
/// workweave through a path passes the directory it believes `name` denotes,
/// and a disagreement with the registry refuses instead of deleting somewhere
/// else. A caller holding nothing but a name passes `None`.
#[allow(clippy::too_many_arguments)]
pub fn delete_workweave(
    ws_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
    expected_dir: Option<&Path>,
    discard_uncommitted: Option<DiscardUncommittedConsent>,
    discard_unlanded: Option<DiscardUnlandedConsent>,
    discard_unpublished: Option<DiscardUnpublishedConsent>,
    discard_unrecognized: Option<DiscardUnrecognizedConsent>,
    remote_deletes: &crate::deletion::RemoteDeletes,
) -> anyhow::Result<WorkweaveDeletion> {
    let views = &crate::views::Views::new();
    let workweave_dir = ensure_registered_workweave(views, ws_root, project, name)?;
    let claimants = crate::check::workweave_claimants(views, ws_root, project, name);
    if claimants.len() > 1 {
        crate::refuse!(
            RefusalKind::RegistryPathDisagreement,
            "the markers of {count} directories claim workweave `{name}` of project \
             `{project}`: {listed}. A delete by that name could remove any of them, so it \
             removes nothing. This names the others:\n  {settle}",
            count = claimants.len(),
            listed = claimants
                .iter()
                .map(|dir| dir.display().to_string())
                .collect::<Vec<_>>()
                .join(", "),
            settle = crate::check::settle_duplicate_name(views, ws_root, project, name, &claimants)
                .join("\n  "),
        );
    }
    if let Some(expected) = expected_dir {
        let expected = CanonicalPath::of(expected);
        if CanonicalPath::of(&workweave_dir) != expected {
            crate::refuse!(
                RefusalKind::RegistryPathDisagreement,
                "workweave `{name}` of project `{project}` is registered at {registered}, \
                 but the caller reached it through {expected} — refusing to delete either.\n\n\
                 Two directories cannot both be this workweave. Run `rwv doctor` to find \
                 out which of them the registry should name.",
                name = name.as_str(),
                project = project.as_str(),
                registered = workweave_dir.display(),
                expected = expected.as_path().display(),
            );
        }
    }
    let delete = || {
        delete_workweave_inner_at(
            views,
            ws_root,
            project,
            name,
            &workweave_dir,
            discard_uncommitted,
            discard_unlanded,
            discard_unpublished,
            discard_unrecognized,
            remote_deletes,
            Deleter::Operator,
        )
    };
    #[cfg(feature = "test-pause")]
    let delete = || {
        let said = crate::whose::removal::Said {
            edits: discard_uncommitted.is_some(),
            commits: discard_unlanded.is_some(),
            repositories_inside: discard_unpublished.is_some(),
            entries: discard_unrecognized.is_some(),
        };
        compared::a_workweave(
            ws_root,
            project,
            &workweave_dir,
            remote_deletes,
            said,
            delete,
        )
    };
    delete()
}

#[cfg(feature = "test-pause")]
pub(crate) mod compared {
    use super::*;
    use crate::whose::change::RootAt;
    use crate::whose::compared::{beside, Beside, Did};
    use crate::whose::removal::{Asked, Said};

    /// Take away the workweave at `dir` with `delete`, compared.
    pub(super) fn a_workweave(
        ws_root: &Path,
        project: &ProjectName,
        dir: &Path,
        remote_deletes: &crate::deletion::RemoteDeletes,
        said: Said,
        delete: impl FnOnce() -> anyhow::Result<WorkweaveDeletion>,
    ) -> anyhow::Result<WorkweaveDeletion> {
        a_workweave_into(
            ws_root,
            project,
            dir,
            None,
            remote_deletes,
            said,
            delete,
            |done| done,
        )
    }

    /// As [`a_workweave`], judged against the branch it has just landed into.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn a_workweave_into<T>(
        ws_root: &Path,
        project: &ProjectName,
        dir: &Path,
        landed_into: Option<&crate::records::BranchName>,
        remote_deletes: &crate::deletion::RemoteDeletes,
        said: Said,
        delete: impl FnOnce() -> anyhow::Result<T>,
        done: impl Fn(&T) -> &WorkweaveDeletion,
    ) -> anyhow::Result<T> {
        let vcs = project_vcs();
        let (primary, root) = (RootAt(ws_root.into()), RootAt(dir.into()));
        let asked = |views: &crate::views::Views| {
            let feature = standing_feature_of(views, ws_root, project, dir)?;
            Ok(Beside {
                asked: Asked {
                    vcs: vcs.as_ref(),
                    primary: &primary,
                    project,
                    workweave: Some(&root),
                    feature: feature.map(|(branch, recorded)| {
                        (branch, landed_into.cloned().unwrap_or(recorded))
                    }),
                    remote_deletes,
                    goes_as_fetched: said.repositories_inside,
                },
                said,
            })
        };
        beside(asked, delete, |answer| {
            let done = done(answer);
            Did {
                discarded: Some(&done.discarded),
                branches: done.rule.as_ref(),
            }
        })
    }

    /// Take away with `delete` the branch of a feature that landed, compared.
    pub(crate) fn a_branch(
        ws_root: &Path,
        project: &ProjectName,
        branch: &crate::records::BranchName,
        target: &crate::records::BranchName,
        delete: impl FnOnce() -> anyhow::Result<crate::deletion::Outcome>,
    ) -> anyhow::Result<crate::deletion::Outcome> {
        let vcs = project_vcs();
        let primary = RootAt(ws_root.into());
        let remote_deletes = crate::deletion::RemoteDeletes::default();
        let asked = |_: &crate::views::Views| {
            Ok(Beside {
                asked: Asked {
                    vcs: vcs.as_ref(),
                    primary: &primary,
                    project,
                    workweave: None,
                    feature: Some((branch.clone(), target.clone())),
                    remote_deletes: &remote_deletes,
                    goes_as_fetched: false,
                },
                said: Said::default(),
            })
        };
        beside(asked, delete, |outcome| Did {
            discarded: None,
            branches: Some(outcome),
        })
    }
}

/// Keep, as restore points, the work in `workweave_dir`'s checkouts that the discard
/// flags consent to losing and nothing else preserves: each linked checkout's
/// uncommitted edits, and what a detached HEAD holds that no branch reaches. A
/// checkout that is its own store is removed with its refs, so a restore point
/// written there would keep nothing.
fn keep_work_before_discarding(
    views: &crate::views::Views,
    ws_root: &Path,
    workweave_dir: &Path,
    project: &ProjectName,
    manifest: &Manifest,
    discard_uncommitted: bool,
    discard_unlanded: bool,
) -> anyhow::Result<Vec<DiscardPlan>> {
    let mut discarded = Vec::new();
    if !discard_uncommitted && !discard_unlanded {
        return Ok(discarded);
    }
    let project_vcs = project_vcs();
    let project_rel = project_rel_dir(project);
    let mut checkouts: Vec<(String, PathBuf, PathBuf, Box<dyn Vcs>)> = Vec::new();
    let project_worktree = workweave_dir.join(&project_rel);
    if project_worktree.exists() && crate::git::is_linked_worktree(&project_worktree) {
        checkouts.push((
            project_rel_path(project),
            project_worktree,
            ws_root.join(&project_rel),
            project_vcs,
        ));
    }
    for checkout in member_depth_checkouts(workweave_dir, manifest)? {
        let worktree = workweave_dir.join(checkout.repo_path.as_path());
        if worktree.exists() {
            checkouts.push((
                checkout.label(),
                worktree,
                ws_root.join(checkout.repo_path.as_path()),
                checkout.vcs,
            ));
        }
    }
    for (label, worktree, fallback, vcs) in checkouts {
        if resolved_worktree_parent(vcs.as_ref(), views, &worktree, &fallback)
            == CanonicalPath::of(&worktree)
        {
            continue;
        }
        let view = views.checkout(vcs.as_ref(), &worktree)?;
        let clones = match discard_uncommitted {
            true => repositories_among(&view, &worktree),
            false => Vec::new(),
        };
        let edits = discard_uncommitted && view.edits.len() > clones.len();
        let detached = discard_unlanded
            && match &view.on {
                crate::vcs::On::Detached { at } => !crate::vcs::reached_by_no_branch(
                    &views.store_handle(vcs.as_ref(), &worktree)?,
                    &*views.store(vcs.as_ref(), &worktree)?,
                    at,
                    crate::vcs::RemoteTracking::Counted,
                )?
                .is_empty(),
                crate::vcs::On::Branch { .. } => false,
            };
        if edits || detached || !clones.is_empty() {
            discarded.push(DiscardPlan {
                label,
                clones,
                worktree,
                edits,
                detached,
            });
        }
    }
    Ok(discarded)
}

fn repositories_among(view: &crate::vcs::CheckoutView, worktree: &Path) -> Vec<String> {
    view.reported()
        .filter(|edit| !edit.is_tracked())
        .map(|edit| edit.path.clone())
        .filter(|path| crate::git::store_path_in(&worktree.join(path)).exists())
        .collect()
}

/// A checkout whose removal discards what its delete consented to: its
/// edits, the commits its detached HEAD holds that no branch reaches, or
/// both, which the removal keeps first in one restore point.
struct DiscardPlan {
    label: String,
    worktree: PathBuf,
    /// The repositories put into it that its edits count.
    clones: Vec<String>,
    edits: bool,
    detached: bool,
}

/// What each of `plans` discarded, named by the restore point its removal kept.
fn discarded_as_kept(plans: &[DiscardPlan], kept: &[(PathBuf, String)]) -> Discarded {
    let mut discarded = Discarded::default();
    for plan in plans {
        let Some((_, backup)) = kept.iter().find(|(dir, _)| dir == &plan.worktree) else {
            continue;
        };
        let work = KeptWork {
            path: plan.label.clone(),
            backup: backup.clone(),
        };
        if plan.edits {
            discarded.edits.push(work.clone());
        }
        if plan.detached {
            discarded.detached_commits.push(work);
        }
    }
    discarded
}

/// The checkout at `worktree` where its HEAD is detached holding commits no
/// branch or remote-tracking branch reaches, judged on the `alignment` axis.
fn judge_detached(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    label: String,
    worktree: &Path,
) -> anyhow::Result<Option<crate::diagnosis::Judged>> {
    if !worktree.exists() || !views.handle(vcs, worktree).is_ok() {
        return Ok(None);
    }
    let crate::vcs::On::Detached { at } = views.checkout(vcs, worktree)?.on.clone() else {
        return Ok(None);
    };
    let stray =
        views.reached_by_no_branch(vcs, worktree, &at, crate::vcs::RemoteTracking::Counted)?;
    if stray.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        crate::diagnosis::State::AlignmentDetachedUnpushed
            .of(label)
            .listing(
                stray
                    .iter()
                    .map(|c| format!("{} {}", c.id.short(), c.subject)),
            )
            .checkout(worktree)
            .judge(vcs),
    ))
}

/// Refuse to remove the workweave at `seat`, of members `listed` in the weave at
/// `primary`, where the folder of a checkout is gone and git still records it.
pub(crate) fn refuse_gone(
    (primary, seat): (&Path, &Path),
    project: &ProjectName,
    listed: &Manifest,
    is_retiring: bool,
) -> anyhow::Result<()> {
    let own = PathBuf::from(project_rel_path(project));
    let here = Manifest::from_path(&seat.join(&own).join(Manifest::FILE_NAME));
    let places = |m: &Manifest| m.iter_repo_paths().map(|p| p.as_path()).collect();
    let here: Vec<PathBuf> = here.map_or_else(|_| Vec::new(), |m| places(&m));
    for place in [vec![own], here.clone(), places(listed)].concat() {
        let (gone, store) = (seat.join(&place), primary.join(&place));
        if gone.symlink_metadata().is_err() && crate::git::record_of_gone(&store, &gone).is_some() {
            let [dir, clone] = [&gone, &store].map(|path| crate::workspace::quoted(path));
            let back = match here.contains(&place) && !is_retiring {
                true => format!(
                    "Have it back with `{}`",
                    crate::workspace::rwv_line(seat, "update")
                ),
                false => format!(
                    "Make the folder {} again, then run `git -C {clone} worktree repair` and `git \
                     -C {dir} restore .`",
                    gone.display()
                ),
            };
            crate::refuse!(
                RefusalKind::WorkweaveDrift,
                "{}: its folder is gone, but its clone still has the commit and the changes marked \
                 for the next one. {back}, then run this again",
                crate::path_spelling::weave_relative(&place)
            );
        }
    }
    Ok(())
}

/// Refuse to remove `checkout`, one the store in `home` registered, where a
/// link stands on the way to it. The way on ends with that registration gone,
/// and with it what alone keeps the commits of a detached HEAD, so those are
/// named beside it.
pub(crate) fn refuse_linked_checkout(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    label: String,
    checkout: &Path,
    home: &Path,
    then: &str,
) -> anyhow::Result<()> {
    let Err(link) = crate::vcs::refuse_behind_a_link(checkout, home) else {
        return Ok(());
    };
    let Some(detached) = judge_detached(vcs, views, label.clone(), checkout)? else {
        return Err(anyhow::Error::new(link).context(format!(
            "{label}: nothing was removed; once the link is gone, {then}"
        )));
    };
    let mut report = crate::diagnosis::Report::default();
    report.add(detached);
    report.note(format!(
        "{link}, and these commits with it unless a branch keeps them; once the link is gone, \
         {then}"
    ));
    report.into_result()
}

/// Refuse to remove `checkout`, one the store in `home` registered, while a
/// person's lock holds it.
pub(crate) fn refuse_locked_checkout(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    member: &RepoPath,
    checkout: &Path,
    home: &Path,
    then: &str,
) -> anyhow::Result<()> {
    let store = views.store(vcs, home)?;
    if !store.registration(checkout).is_some_and(is_locked) {
        return Ok(());
    }
    let unlock =
        crate::vcs::spelled_in(vcs, crate::vcs::Action::UnlockCheckout("<worktree>"), home)
            .replace("<worktree>", &crate::workspace::quoted(checkout));
    Err(anyhow::Error::new(VcsError::Failed {
        what: format!("remove the checkout at {}", checkout.display()),
        detail: format!("it is locked in its store. `{unlock}` unlocks it"),
        ran: false,
    })
    .context(format!(
        "{member}: nothing was removed; once the checkout is unlocked, {then}"
    )))
}

/// The checkouts of `workweave_dir` whose HEAD is detached holding commits no
/// branch or remote-tracking branch reaches.
fn judge_detached_commits(
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    workweave_dir: &Path,
    project: &ProjectName,
    manifest: &Manifest,
) -> anyhow::Result<crate::diagnosis::Report> {
    let mut report = crate::diagnosis::Report::default();
    let mut judge = |vcs: &dyn Vcs, label: String, worktree: PathBuf| -> anyhow::Result<()> {
        report.extend(judge_detached(vcs, views, label, &worktree)?);
        Ok(())
    };
    judge(
        project_vcs,
        project_rel_path(project),
        workweave_dir.join(project_rel_dir(project)),
    )?;
    for checkout in member_depth_checkouts(workweave_dir, manifest)? {
        judge(
            checkout.vcs.as_ref(),
            checkout.label(),
            workweave_dir.join(checkout.repo_path.as_path()),
        )?;
    }
    Ok(report)
}

/// The feature branch a workweave's deletion judges, and the branch it lands
/// into: the branch its project checkout is aligned for, or, where the
/// checkout no longer stands, the branch its registration has checked out,
/// when its record is a feature's. A detached or declared workspace has none.
/// The file a workweave delete writes in the workweave before it removes
/// anything: the feature branch and its target where there is one, which a rerun
/// reads once the project checkout that named them is gone. It goes with the
/// marker, last, so a workweave without it is none a delete began on.
pub(crate) const DELETING_FILE: &str = ".rwv-deleting";

/// The feature branch and target a cut-short delete journaled in
/// `workweave_dir`.
fn journaled_feature(
    vcs: &dyn crate::vcs::Vcs,
    workweave_dir: &Path,
) -> Option<(crate::records::BranchName, crate::records::BranchName)> {
    let journal = crate::state_file::StateFile::DeleteJournal
        .in_dir(workweave_dir)
        .read_to_string()
        .ok()?;
    let mut lines = journal.lines();
    let branch = crate::records::BranchName::parse(vcs, lines.next()?).ok()?;
    let target = crate::records::BranchName::parse(vcs, lines.next()?).ok()?;
    Some((branch, target))
}

fn feature_of(
    views: &crate::views::Views,
    ws_root: &Path,
    project: &ProjectName,
    workweave_dir: &Path,
) -> anyhow::Result<Option<(crate::records::BranchName, crate::records::BranchName)>> {
    let vcs = project_vcs();
    let checkout = project_dir(workweave_dir, project);
    let primary_project = project_dir(ws_root, project);
    let aligned = if checkout.symlink_metadata().is_err() {
        match views
            .store(vcs.as_ref(), &primary_project)?
            .registration(&checkout)
            .and_then(|registration| registration.holds.clone())
        {
            Some(branch) => branch.as_str().to_owned(),
            None => return Ok(journaled_feature(vcs.as_ref(), workweave_dir)),
        }
    } else {
        if !views.handle(vcs.as_ref(), &checkout).is_ok() {
            return Ok(None);
        }
        let crate::alignment::WorkspaceState {
            aligned: Some(crate::alignment::Aligned::Branch(aligned)),
            ..
        } = crate::alignment::read_state(vcs.as_ref(), views, &checkout)?.state
        else {
            return Ok(None);
        };
        aligned
    };
    let branch = match crate::records::BranchName::parse(vcs.as_ref(), &aligned) {
        Ok(branch) => branch,
        Err(_) => return Ok(None),
    };
    let store = crate::records::Store::open(vcs.as_ref(), views, &primary_project)?;
    let view = store.view()?;
    match view.lookup(&branch) {
        crate::records::Lookup::Value(crate::records::Record::Feature { target, .. }) => {
            Ok(Some((branch, target)))
        }
        crate::records::Lookup::Value(crate::records::Record::Declared) => Ok(None),
        lookup => Err(crate::branch::judge_lookup(
            vcs.as_ref(),
            views,
            &store,
            project,
            &primary_project,
            &branch,
            lookup,
        )?
        .refused()),
    }
}

/// [`feature_of`], where the project still has that branch.
fn standing_feature_of(
    views: &crate::views::Views,
    ws_root: &Path,
    project: &ProjectName,
    workweave_dir: &Path,
) -> anyhow::Result<Option<(crate::records::BranchName, crate::records::BranchName)>> {
    let vcs = project_vcs();
    let feature = feature_of(views, ws_root, project, workweave_dir)?;
    Ok(feature.filter(|(branch, _)| {
        views
            .store(vcs.as_ref(), &project_dir(ws_root, project))
            .is_ok_and(|store| {
                let branch = crate::vcs::RawRefName::new(branch.as_str().to_owned());
                store.tip(&branch).is_some()
            })
    }))
}

/// The envelope `rwv workweave delete --json` prints.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct WorkweaveDeleteJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    pub project: String,
    pub discarded: DiscardedOutput,
    /// The deletion rule's outcome; empty when the workweave's aligned
    /// branch is not a feature.
    #[serde(flatten)]
    pub outcome: crate::deletion::Outcome,
}

/// What a workweave delete discarded, by kind.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct DiscardedOutput {
    pub edits: Vec<KeptWork>,
    pub detached_commits: Vec<KeptWork>,
    /// Branches that had not landed, each deleted after the restore point named.
    pub unlanded_branches: Vec<UnlandedBranch>,
}

#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct UnlandedBranch {
    pub path: String,
    pub branch: String,
    #[serde(rename = "restore_point")]
    pub backup: String,
}

pub const WORKWEAVE_SCHEMA_URL: &str = crate::schema_url::schema_url!("workweave");

/// Print what a workweave delete did: by kind what it discarded, then the
/// deletion rule's outcome.
pub fn report_deletion(
    deletion: &WorkweaveDeletion,
    project: &ProjectName,
    output: crate::parallel::OutputMode,
) -> anyhow::Result<()> {
    if output.is_json() {
        let envelope = WorkweaveDeleteJsonOutput {
            schema_url: WORKWEAVE_SCHEMA_URL.to_owned(),
            project: project.to_string(),
            discarded: DiscardedOutput {
                edits: deletion.discarded.edits.clone(),
                detached_commits: deletion.discarded.detached_commits.clone(),
                unlanded_branches: deletion
                    .unlanded_branches()
                    .into_iter()
                    .map(|d| UnlandedBranch {
                        path: d.path.clone(),
                        branch: d.branch.clone(),
                        backup: d.backup.clone().unwrap_or_default(),
                    })
                    .collect(),
            },
            outcome: deletion.rule.clone().unwrap_or_default(),
        };
        outln!("{}", serde_json::to_string_pretty(&envelope)?);
    } else {
        deletion.print();
    }
    Ok(())
}

/// Delete a workweave as the terminal step of the op that owns it (`land
/// --retire`).
///
/// `workweave_dir` is the on-disk path resolved by the sync engine at op
/// start, so no name is looked up; the marker, the index and the worktree
/// relation must still agree on it, as for `workweave delete`, however long
/// the op was parked.
///
/// `--retire` holds no consent to lose uncommitted work: it refuses over it.
/// A detached HEAD holding unlanded commits refuses unless `discard_unlanded`
/// consents, and a branch that has not landed survives the rule unless it does.
#[allow(clippy::too_many_arguments)]
pub(crate) fn delete_workweave_for_retire(
    views: &crate::views::Views,
    ws_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
    workweave_dir: &Path,
    landed_into: crate::records::BranchName,
    discard_unlanded: Option<DiscardUnlandedConsent>,
    discard_unpublished: Option<DiscardUnpublishedConsent>,
    discard_unrecognized: Option<DiscardUnrecognizedConsent>,
) -> anyhow::Result<WorkweaveDeletion> {
    refuse_a_linked_workweave(ws_root, project, name)?;
    crate::workspace::require_agreement(
        views,
        &CanonicalPath::of(ws_root),
        project,
        workweave_dir,
    )?;
    delete_workweave_inner_at(
        views,
        ws_root,
        project,
        name,
        workweave_dir,
        None,
        discard_unlanded,
        discard_unpublished,
        discard_unrecognized,
        &crate::deletion::RemoteDeletes::default(),
        Deleter::RetiringOp { landed_into },
    )
}

/// Refuse the delete while a store nested in one of `workweave_dir`'s
/// checkouts holds what no remote has, the way every removal of a checkout
/// judges the stores it removes. A checkout no longer standing is judged by
/// the stores its record keeps, which go with the record. Gives each checkout
/// with the stores in it that `discard` lets go.
fn judge_nested_stores(
    views: &crate::views::Views,
    ws_root: &Path,
    workweave_dir: &Path,
    project: &ProjectName,
    manifest: &Manifest,
    cause: crate::sync::RemovalCause,
    discard: Option<DiscardUnpublishedConsent>,
) -> anyhow::Result<HashMap<PathBuf, Vec<crate::vcs::NestedHolds>>> {
    let line_from = match cause {
        crate::sync::RemovalCause::Retire(_) => workweave_dir,
        _ => ws_root,
    };
    let mut checkouts: Vec<(String, PathBuf, PathBuf, Box<dyn Vcs>)> = vec![(
        project_rel_path(project),
        workweave_dir.join(project_rel_dir(project)),
        ws_root.join(project_rel_dir(project)),
        project_vcs(),
    )];
    checkouts.extend(
        member_depth_checkouts(workweave_dir, manifest)?
            .into_iter()
            .map(|checkout| {
                (
                    checkout.label(),
                    workweave_dir.join(checkout.repo_path.as_path()),
                    ws_root.join(checkout.repo_path.as_path()),
                    checkout.vcs,
                )
            }),
    );
    let by = crate::sync::Removing {
        cause,
        workspace: line_from,
        discard,
    };
    let mut leaving = Vec::new();
    let mut standing = Vec::new();
    for (label, checkout, canonical, vcs) in &checkouts {
        let vcs = vcs.as_ref();
        if checkout.symlink_metadata().is_err() {
            if views.handle(vcs, canonical).is_ok() {
                leaving.push(crate::sync::Leaving::gone(
                    vcs, views, canonical, checkout, label, by,
                )?);
                standing.push(None);
            }
            continue;
        }
        if !views.handle(vcs, checkout).is_ok() {
            continue;
        }
        let nested = crate::sync::StoresRemoved::Nested;
        leaving.push(crate::sync::Leaving::standing(
            vcs, views, checkout, nested, label, by,
        )?);
        standing.push(Some(checkout.clone()));
    }
    let run = crate::sync::RemovalRun::of(leaving, &[workweave_dir]);
    let mut let_go = HashMap::new();
    for (checkout, named) in standing.into_iter().zip(run.judged(views, by)) {
        let named = named?;
        if let Some(checkout) = checkout {
            let_go.insert(checkout, named);
        }
    }
    Ok(let_go)
}

/// Who deletes a workweave: whether an in-flight op record refuses the delete.
enum Deleter {
    /// `rwv workweave delete`, which an op record in the workweave refuses.
    Operator,
    /// The `land --retire` op that has just landed the workweave's branch
    /// into `landed_into`, which the deletion rule judges it against. It
    /// holds its record there until its own cleanup phase, after the delete.
    RetiringOp {
        landed_into: crate::records::BranchName,
    },
}

/// What deleting a workweave's root removes that nothing declares disposable.
#[derive(Default)]
struct RootJudgment {
    /// The entries of the root, sorted, that no declaration covers.
    unrecognized: Vec<String>,
    /// The clones [`replace_standalone_member`] left, below the root.
    replaced: std::collections::BTreeSet<PathBuf>,
}

impl RootJudgment {
    fn is_empty(&self) -> bool {
        self.unrecognized.is_empty() && self.replaced.is_empty()
    }
}

/// Judge each entry of the workweave's root by declaration alone, as
/// [`what_stands_at_root`] tells them.
fn judge_root_entries(
    workweave_dir: &Path,
    project: &ProjectName,
    primary: &Manifest,
) -> anyhow::Result<RootJudgment> {
    let own = load_manifest(workweave_dir, project).ok();
    let manifests: Vec<&Manifest> = [Some(primary), own.as_ref()]
        .into_iter()
        .flatten()
        .collect();
    let source = crate::workspace::WorkweaveMarker::read(workweave_dir)
        .ok()
        .flatten()
        .map(|marker| marker.parent().as_path().to_path_buf());
    let mut beside = Vec::new();
    for manifest in &manifests {
        let checkouts = member_depth_checkouts(workweave_dir, manifest)?.into_iter();
        beside.extend(checkouts.map(|c| c.repo_path.as_path().to_path_buf()));
    }
    let source = source.as_deref();
    let stands = what_stands_at_root(workweave_dir, project, &manifests, &beside, source)?;
    let unrecognized = stands.into_iter().filter(|at| !at.is_declared);
    let mut judged = RootJudgment {
        unrecognized: unrecognized.map(|at| at.name).collect(),
        ..RootJudgment::default()
    };
    for manifest in manifests {
        for beside in manifest.iter_repo_paths().map(replaced_beside) {
            if metadata_at(&workweave_dir.join(&beside))?.is_some() {
                judged.replaced.insert(beside);
            }
        }
        let checkouts = member_depth_checkouts(workweave_dir, manifest)?.into_iter();
        let moved_aside = checkouts.filter(MemberDepthCheckout::is_moved_aside);
        judged
            .replaced
            .extend(moved_aside.map(|c| c.repo_path.as_path().to_path_buf()));
    }
    Ok(judged)
}

/// What stands at `at`, a link for itself, `None` where nothing does.
fn metadata_at(at: &Path) -> anyhow::Result<Option<std::fs::Metadata>> {
    match at.symlink_metadata() {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("failed to read {}", at.display())),
    }
}

/// The names of what stands in `dir`, all of them.
fn names_in(dir: &Path) -> anyhow::Result<Vec<String>> {
    std::fs::read_dir(dir)
        .and_then(|entries| {
            let names = entries.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()));
            names.collect()
        })
        .with_context(|| format!("failed to list {}", dir.display()))
}

/// One entry of a workweave's root, or one below it where something else in
/// the same folder is declared.
pub(crate) struct AtRoot {
    pub(crate) name: String,
    pub(crate) entry: RootEntry,
    pub(crate) is_declared: bool,
}

/// What stands at the workweave's root, sorted, by declaration alone: the
/// project itself, a member's first path component, a file an integration owns,
/// a link rwv surfaced, what an enabled integration's tools generate at the
/// root, rwv's own state, a `[workweave]` `link` or `disposable` entry, and a
/// `copy` entry still identical to the copy of it `source` holds. `beside` are
/// the checkouts told as a member's though no manifest lists them. Nothing is
/// judged by age, size or name. A file Finder writes again is left out.
pub(crate) fn what_stands_at_root(
    workweave_dir: &Path,
    project: &ProjectName,
    manifests: &[&Manifest],
    beside: &[PathBuf],
    source: Option<&Path>,
) -> anyhow::Result<Vec<AtRoot>> {
    let mut made: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut declared = vec![(project_rel_dir(project), Declared::Checkout)];
    for manifest in manifests {
        made.extend(generated_names(workweave_dir, manifest));
        declared.extend(
            manifest
                .iter_entries()
                .map(|(path, _)| (path.as_path().to_path_buf(), Declared::Checkout)),
        );
    }
    declared.extend(beside.iter().map(|at| (at.clone(), Declared::Checkout)));
    for config in manifests.iter().filter_map(|m| m.workweave.as_ref()) {
        for path in &config.link {
            let to = source.map(|source| source.join(path));
            declared.push((PathBuf::from(path), Declared::Link(to)));
        }
        for path in &config.disposable {
            declared.push((PathBuf::from(path), Declared::Disposable));
        }
        if let Some(source) = source {
            declared.extend(
                config
                    .copy
                    .iter()
                    .map(|path| (PathBuf::from(path), Declared::CopyOf(source.join(path)))),
            );
        }
    }
    let names = names_in(workweave_dir)?;
    let surfaced = crate::activate::surfaced_names(workweave_dir, &names);
    let mut found = Vec::new();
    for name in names {
        let entry = if surfaced.contains(&name) || crate::state_file::is_rwvs_own(&name) {
            RootEntry::Rwvs
        } else if made.contains(&name) {
            RootEntry::ToolOutput
        } else {
            found.extend(by_declaration(workweave_dir, &name, &declared)?);
            continue;
        };
        found.push(AtRoot {
            name,
            entry,
            is_declared: true,
        });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

/// The names the tools of `manifest`'s integrations generate at the root of the
/// workweave.
fn generated_names(workweave_dir: &Path, manifest: &Manifest) -> Vec<String> {
    let builtin = crate::integrations::builtin_integrations();
    let integrations: Vec<&dyn crate::integration::Integration> =
        builtin.iter().map(|b| b.as_ref()).collect();
    let default_config = crate::manifest::IntegrationConfig::default();
    crate::integration_runner::enabled_integrations(&integrations, manifest, &default_config)
        .filter(|(integration, _)| {
            crate::integration_runner::build_detection_cache(
                &[*integration],
                workweave_dir,
                manifest.iter_entries(),
            )
            .values()
            .any(|members| !members.is_empty())
        })
        .flat_map(|(integration, _)| integration.tool_outputs().iter())
        .map(|name| (*name).to_owned())
        .collect()
}

/// What stands where a declaration says a removal may take it.
enum Declared {
    Checkout,
    Disposable,
    /// Only a link goes, made to lead there: what it leads to stays.
    Link(Option<PathBuf>),
    /// Only while it is still the same as this.
    CopyOf(PathBuf),
}

/// Whether `at` is the file macOS writes in each folder its Finder shows, and
/// writes again.
fn is_finders_own(at: &Path) -> bool {
    at.file_name().is_some_and(|name| name == ".DS_Store")
        && at.symlink_metadata().is_ok_and(|m| m.is_file())
}

/// What `rel` below `root` is by `declared`, or, where only something below it
/// is declared, what each entry in it is. What holds no file but links rwv
/// surfaced is rwv's.
fn by_declaration(
    root: &Path,
    rel: &str,
    declared: &[(PathBuf, Declared)],
) -> anyhow::Result<Vec<AtRoot>> {
    let at = root.join(rel);
    let stands = metadata_at(&at)?;
    let Some(stands) = stands.filter(|_| !is_finders_own(&at)) else {
        return Ok(Vec::new());
    };
    let one = |entry, is_declared| {
        let name = rel.to_owned();
        Ok(vec![AtRoot {
            name,
            entry,
            is_declared,
        }])
    };
    let link = std::fs::read_link(&at).ok();
    let found = declared.iter().find(|(path, _)| path == Path::new(rel));
    match (found, link) {
        (Some((_, Declared::Checkout)), _) => return one(RootEntry::Rwvs, true),
        (Some((_, Declared::Disposable)), _) => return one(RootEntry::Disposable, true),
        (Some((_, Declared::Link(made))), Some(to)) => {
            let leads_there = made
                .as_ref()
                .is_some_and(|made| CanonicalPath::of(&root.join(&to)) == CanonicalPath::of(made));
            return match leads_there {
                true => one(RootEntry::LinkAsMade { to }, true),
                false => one(RootEntry::PersonsLink { to }, true),
            };
        }
        (Some((_, Declared::CopyOf(source))), _) if same_tree(&at, source, Copied::Whole) => {
            return one(RootEntry::CopyAsMade, true);
        }
        _ if holds_only_surfaced(root, rel) => return one(RootEntry::Rwvs, true),
        (Some((_, Declared::CopyOf(_))), _) => return one(RootEntry::CopyChanged, false),
        (_, Some(_)) if is_surfaced(root, rel) => return one(RootEntry::Rwvs, false),
        (_, Some(to)) => return one(RootEntry::PersonsLink { to }, false),
        (Some((_, Declared::Link(_))), None) => return one(RootEntry::Undeclared, false),
        (None, None) => {}
    }
    let depth = Path::new(rel).components().count();
    let is_above = declared.iter().any(|(path, _)| {
        let same = path.components().zip(Path::new(rel).components());
        same.filter(|(a, b)| a == b).count() == depth
    });
    if !is_above || !stands.is_dir() {
        return one(RootEntry::Undeclared, false);
    }
    let mut found = Vec::new();
    for name in names_in(&at)? {
        found.extend(by_declaration(root, &format!("{rel}/{name}"), declared)?);
    }
    Ok(found)
}

fn is_surfaced(root: &Path, rel: &str) -> bool {
    !crate::activate::surfaced_names(root, &[rel.to_owned()]).is_empty()
}

/// How much of its source a copy must hold.
#[derive(Clone, Copy)]
enum Copied {
    Whole,
    /// What a copy cut short holds: nothing its source does not.
    SoFar,
}

/// Whether `a` holds the bytes of `b` at every path, link targets included. A
/// copy cut short may have been taken through a link, which copying follows.
fn same_tree(a: &Path, b: &Path, copied: Copied) -> bool {
    let of_source = match copied {
        Copied::SoFar if !a.is_symlink() => std::fs::metadata(b),
        _ => std::fs::symlink_metadata(b),
    };
    let (Ok(ma), Ok(mb)) = (std::fs::symlink_metadata(a), of_source) else {
        return false;
    };
    if ma.is_dir() && mb.is_dir() {
        let names = |dir: &Path| -> Option<std::collections::BTreeSet<std::ffi::OsString>> {
            Some(
                std::fs::read_dir(dir)
                    .ok()?
                    .flatten()
                    .filter(|e| !is_finders_own(&e.path()))
                    .map(|e| e.file_name())
                    .collect(),
            )
        };
        return match (names(a), names(b)) {
            (Some(left), Some(right)) => {
                (left == right || matches!(copied, Copied::SoFar) && left.is_subset(&right))
                    && left
                        .iter()
                        .all(|name| same_tree(&a.join(name), &b.join(name), copied))
            }
            _ => false,
        };
    }
    if ma.is_symlink() || mb.is_symlink() {
        return ma.is_symlink()
            && mb.is_symlink()
            && std::fs::read_link(a).ok() == std::fs::read_link(b).ok();
    }
    if !ma.is_file() || !mb.is_file() {
        return false;
    }
    let (Ok(held), Ok(source)) = (std::fs::read(a), std::fs::read(b)) else {
        return false;
    };
    held == source || matches!(copied, Copied::SoFar) && source.starts_with(&held)
}

/// All there is of a copy: the name, the kind and the bytes of everything in
/// it, and beside that the paths of what is no file, folder or link. Those are
/// left out: opening a pipe would wait for whoever writes to it.
pub(crate) fn digest_of_copy(at: &Path) -> std::io::Result<(String, Vec<PathBuf>)> {
    fn listed(
        at: &Path,
        name: &Path,
        into: &mut Vec<u8>,
        left_out: &mut Vec<PathBuf>,
    ) -> std::io::Result<()> {
        let meta = at.symlink_metadata()?;
        let (kind, content) = if meta.is_symlink() {
            let to = std::fs::read_link(at)?;
            ("link", to.as_os_str().as_encoded_bytes().to_vec())
        } else if meta.is_dir() {
            ("folder", Vec::new())
        } else if !meta.is_file() {
            left_out.push(at.to_path_buf());
            return Ok(());
        } else {
            let mut file = std::fs::File::open(at)?;
            let (_, exact) = crate::owned_state::digests_of(&mut file)?;
            ("file", exact.into_bytes())
        };
        for field in [
            kind.as_bytes(),
            name.as_os_str().as_encoded_bytes(),
            &content,
        ] {
            into.extend_from_slice(&field.len().to_le_bytes());
            into.extend_from_slice(field);
        }
        if meta.is_dir() {
            let mut names = std::fs::read_dir(at)?
                .map(|child| Ok(child?.file_name()))
                .collect::<std::io::Result<Vec<_>>>()?;
            names.sort();
            for child in names.iter().filter(|name| !is_finders_own(&at.join(name))) {
                listed(&at.join(child), &name.join(child), into, left_out)?;
            }
        }
        Ok(())
    }
    let (mut all, mut left_out) = (Vec::new(), Vec::new());
    listed(at, Path::new(""), &mut all, &mut left_out)?;
    Ok((crate::owned_state::owned_digest(&all), left_out))
}

const ENTRIES_SHOWN: usize = 20;

fn entry_count(n: usize) -> String {
    match n {
        1 => "1 entry".to_owned(),
        n => format!("{n} entries"),
    }
}

fn listed_entries(entries: &[String]) -> String {
    let more = match entries.len().saturating_sub(ENTRIES_SHOWN) {
        0 => String::new(),
        more => format!(", and {more} more"),
    };
    format!(
        "{}{more}",
        entries
            .iter()
            .take(ENTRIES_SHOWN)
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// The line that deletes workweave `name` of `project`, `flags` added,
/// spelled to run from where this invocation was typed whatever project the
/// weave presents by then.
pub(crate) fn delete_line(
    ws_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
    flags: &str,
) -> String {
    crate::workspace::rwv_line(
        ws_root,
        &format!("workweave delete {name} --project {project}{flags}"),
    )
}

/// The refusal for entries of a workweave's root that nothing declares
/// disposable, and for clones a repair left: it removes nothing, and names
/// each way forward.
fn refuse_unrecognized_entries(
    workweave_dir: &Path,
    name: &WorkweaveName,
    root: &RootJudgment,
    deleter: &Deleter,
    rerun: impl Fn(&[&'static str]) -> String,
) -> anyhow::Error {
    let mut holds = Vec::new();
    let mut declare = "";
    if !root.unrecognized.is_empty() {
        holds.push(format!(
            "workweave `{}` ({}) holds {} that nothing declares disposable: {}.",
            name.as_str(),
            workweave_dir.display(),
            entry_count(root.unrecognized.len()),
            listed_entries(&root.unrecognized),
        ));
        declare = "\n  - `rwv workweave set-disposable <path>...` declares paths this project's \
                   workweaves lose without asking";
    }
    for left in &root.replaced {
        let at = workweave_dir.join(left);
        if let Some(link) = crate::workspace::link_below(workweave_dir, &at) {
            holds.push(format!(
                "A full clone `rwv doctor --fix` moved aside stands at {}, and {}: it is not \
                 this workweave's to remove.",
                at.display(),
                crate::vcs::a_link_stands(&link)
            ));
            continue;
        }
        holds.push(format!(
            "`rwv doctor --fix` moved a full clone aside to {}. Once you need nothing in it, \
             delete it.",
            at.display(),
        ));
    }
    let consequence = match deleter {
        Deleter::Operator => "Nothing was removed.",
        Deleter::RetiringOp { .. } => {
            "--retire: the landing is done and the workweave was not deleted."
        }
    };
    let (resume, flagged) = (rerun(&[]), rerun(&["--discard-unrecognized"]));
    crate::refusal::refusal(
        RefusalKind::UnrecognizedRootEntries,
        format!(
            "{}\n{consequence} Either:\n  - move what you want to keep, then `{resume}`\n  - \
             `{flagged}` removes them, with no backup{declare}",
            holds.join("\n"),
        ),
    )
}

/// Whether `name` at `root` is a directory holding no file, at any depth, but
/// a link rwv surfaced, Finder's own, or what a removal cut short had moved
/// out to delete: one rwv made only to hold them, or one holding nothing to
/// lose.
fn holds_only_surfaced(root: &Path, name: &str) -> bool {
    let top = root.join(name);
    if !std::fs::symlink_metadata(&top).is_ok_and(|m| m.is_dir()) {
        return false;
    }
    let mut files = Vec::new();
    let mut pending = vec![name.to_owned()];
    while let Some(rel) = pending.pop() {
        let at = root.join(&rel);
        if crate::trash::is_left_by_removals(&at) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&at) else {
            return false;
        };
        for entry in entries {
            let Ok(entry) = entry else { return false };
            let child = format!("{rel}/{}", entry.file_name().to_string_lossy());
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => pending.push(child),
                Ok(_) if is_finders_own(&entry.path()) => {}
                Ok(_) => files.push(child),
                Err(_) => return false,
            }
        }
    }
    crate::activate::surfaced_names(root, &files).len() == files.len()
}

/// Delete a workweave whose on-disk path is already known.
///
/// The path is validated by the caller (retire has already round-tripped
/// the marker via workspace resolution). This bypasses the
/// registry lookup so an unrecorded workweave (crash-matrix scaffolding,
/// bootstrap workspace) is still delete-able by callers that already hold
/// the resolved path. Callers arriving through a name route through
/// [`delete_workweave`], which enforces the registry lookup first.
///
/// The registry entry is still removed at the end (best effort), so a
/// mid-crash resume that finds a pre-crash entry keeps the index in sync.
#[allow(clippy::too_many_arguments)]
fn delete_workweave_inner_at(
    views: &crate::views::Views,
    ws_root: &Path,
    project: &ProjectName,
    name: &WorkweaveName,
    workweave_dir: &Path,
    discard_uncommitted: Option<DiscardUncommittedConsent>,
    discard_unlanded: Option<DiscardUnlandedConsent>,
    discard_unpublished: Option<DiscardUnpublishedConsent>,
    discard_unrecognized: Option<DiscardUnrecognizedConsent>,
    remote_deletes: &crate::deletion::RemoteDeletes,
    deleter: Deleter,
) -> anyhow::Result<WorkweaveDeletion> {
    #[cfg(feature = "test-pause")]
    crate::whose::compared::removes();
    let project_vcs = project_vcs();
    if let Some(trash) = crate::trash::beside(workweave_dir) {
        crate::trash::empty(&trash)
            .with_context(|| format!("failed to empty {}", trash.display()))?;
    }
    let manifest = load_manifest(ws_root, project)?;
    let workweave_dir = workweave_dir.to_path_buf();
    let given = crate::sync::given_flags(&[
        ("--discard-uncommitted", discard_uncommitted.is_some()),
        ("--discard-unlanded", discard_unlanded.is_some()),
        ("--discard-unpublished", discard_unpublished.is_some()),
        ("--discard-unrecognized", discard_unrecognized.is_some()),
    ]);
    let cause = match &deleter {
        Deleter::Operator => crate::sync::RemovalCause::WorkweaveDelete(project, name, &given),
        Deleter::RetiringOp { .. } => crate::sync::RemovalCause::Retire(&given),
    };
    let run_from = match &deleter {
        Deleter::Operator => ws_root,
        Deleter::RetiringOp { .. } => workweave_dir.as_path(),
    };
    let rerun = |adding: &[&'static str]| cause.line(run_from, "", adding);

    // A landing cannot go on without its project's checkout; a delete can.
    let delete = crate::sync::RemovalCause::WorkweaveDelete(project, name, &given);
    let delete = delete.line(ws_root, "", &[]);
    let project_checkout = (
        project_rel_path(project),
        project_rel_dir(project),
        crate::vcs::project_vcs(),
        format!("`{delete}` removes the workweave"),
    );
    let members = member_depth_checkouts(&workweave_dir, &manifest)?
        .into_iter()
        .map(|c| {
            let place = c.repo_path.as_path().to_path_buf();
            (c.label(), place, c.vcs, cause.rerun(run_from, ""))
        });
    for (label, place, vcs, then) in std::iter::once(project_checkout).chain(members) {
        let (checkout, home) = (workweave_dir.join(&place), ws_root.join(&place));
        if checkout.exists() {
            refuse_linked_checkout(vcs.as_ref(), views, label, &checkout, &home, &then)?;
        }
    }

    // Tier-0 topology precondition: refuse when a per-repo checkout inside
    // the workweave is itself a canonical store with foreign dependents.
    // Runs before the dirty / unlanded checks (and is not bypassable by any
    // override flag) because the hazard is to OTHER workspaces, not the
    // workweave's own work. See docs/explanation/joints/clone-topology.md and
    // docs/explanation/destructive-operations.md (precondition-or-stop).
    if workweave_dir.exists() {
        refuse_if_checkouts_host_foreign_worktrees(
            project_vcs.as_ref(),
            views,
            ws_root,
            &workweave_dir,
            project,
            &manifest,
        )?;
    }

    // Refuse before the dirty/unlanded checks so a mid-op delete reports the
    // in-flight op. No override, except an operation whose project checkout is
    // gone: abort cannot restore that, so the workweave's end is its end.
    let lost_operation = match workweave_dir.exists() && matches!(deleter, Deleter::Operator) {
        true => operation_lost_its_project_checkout(&workweave_dir)?,
        false => None,
    };
    if lost_operation.is_none() && workweave_dir.exists() && matches!(deleter, Deleter::Operator) {
        crate::op_state::check_no_op_in_progress(&[workweave_dir.as_path()])?;
    }

    // Every refusal is judged before anything changes.
    let mut refusals = crate::diagnosis::Report::default();
    if discard_uncommitted.is_some() && workweave_dir.exists() {
        for line in judge_mid_operation_checkouts(
            project_vcs.as_ref(),
            views,
            &workweave_dir,
            project,
            &manifest,
            matches!(deleter, Deleter::Operator),
            &given,
        )? {
            refusals.add(line);
        }
    }
    let mut read = Ok(());
    if discard_uncommitted.is_none() && workweave_dir.exists() {
        read = judge_dirty_checkouts(
            project_vcs.as_ref(),
            views,
            &workweave_dir,
            project,
            &manifest,
            matches!(deleter, Deleter::Operator).then_some((name, &given)),
            &mut refusals,
        );
    }
    if discard_unlanded.is_none() && workweave_dir.exists() {
        let detached = judge_detached_commits(
            project_vcs.as_ref(),
            views,
            &workweave_dir,
            project,
            &manifest,
        )?;
        if !detached.is_empty() {
            for line in detached.lines() {
                refusals.add(line.clone());
            }
            refusals.note(format!(
                "`{}` keeps these commits as a restore point and removes the workweave",
                rerun(&["--discard-unlanded"])
            ));
        }
    }
    refusals.into_result_beside(read)?;
    let judged_root = || {
        let root = match workweave_dir.exists() {
            true => judge_root_entries(&workweave_dir, project, &manifest)?,
            false => RootJudgment::default(),
        };
        if discard_unrecognized.is_some() || root.is_empty() {
            return Ok(root);
        }
        Err(refuse_unrecognized_entries(
            &workweave_dir,
            name,
            &root,
            &deleter,
            rerun,
        ))
    };
    judged_root()?;
    let let_go = judge_nested_stores(
        views,
        ws_root,
        &workweave_dir,
        project,
        &manifest,
        cause,
        discard_unpublished,
    )?;
    if lost_operation.is_none() && workweave_dir.exists() {
        let is_retiring = !matches!(deleter, Deleter::Operator);
        refuse_gone((ws_root, &workweave_dir), project, &manifest, is_retiring)?;
    }

    let feature = standing_feature_of(views, ws_root, project, &workweave_dir)?;
    if let (Some((branch, _)), true) = (&feature, workweave_dir.exists()) {
        let took_in = crate::alignment::took_in(
            project_vcs.as_ref(),
            views,
            &project_dir(&workweave_dir, project),
            branch.as_str(),
        )?;
        crate::alignment::record_took_in(
            project_vcs.as_ref(),
            views,
            &project_dir(ws_root, project),
            branch.as_str(),
            &took_in,
        )?;
    }
    if workweave_dir.exists() {
        let named = feature.as_ref().map(|(b, t)| format!("{b}\n{t}\n"));
        crate::state_file::StateFile::DeleteJournal
            .in_dir(&workweave_dir)
            .publish(named.unwrap_or_default().as_bytes())?;
    }
    let rule = match feature {
        Some((branch, recorded)) => Some(crate::deletion::Rule::open(
            views,
            crate::deletion::Request {
                primary: ws_root,
                project,
                branch,
                target: match &deleter {
                    Deleter::Operator => recorded,
                    Deleter::RetiringOp { landed_into } => landed_into.clone(),
                },
                discard_unlanded,
                remote_deletes,
                leaving: Some(&workweave_dir),
                verb: match &deleter {
                    Deleter::Operator => "workweave delete",
                    Deleter::RetiringOp { .. } => "land",
                },
            },
        )?),
        None => None,
    };

    if workweave_dir.exists() {
        let what = format!("workweave `{name}`");
        open_for_removal(&workweave_dir, &what, &rerun(&[]))?;
    }

    // A discard flag consents to losing work, never to losing it with no
    // way back: what each consents to is kept as a backup before anything is
    // removed, and a backup that cannot be written stops the delete here.
    let discards = if workweave_dir.exists() {
        keep_work_before_discarding(
            views,
            ws_root,
            &workweave_dir,
            project,
            &manifest,
            discard_uncommitted.is_some(),
            discard_unlanded.is_some(),
        )?
    } else {
        Vec::new()
    };
    // What came while remotes were asked is judged too.
    let root = judged_root()?;
    for plan in &discards {
        for clone in &plan.clones {
            eprintln!(
                "rwv: {}: {clone} is a repository of its own, and goes: the restore point names the \
                 commit it stands on and holds none of its files",
                plan.label
            );
        }
    }
    let mut kept: Vec<(PathBuf, String)> = Vec::new();

    // Adopt any living children BEFORE destroying the retiree. This re-points
    // each child's recorded parent to the retiree's own recorded parent (the
    // grandparent; fall back to primary) so a bare `rwv land` from a child
    // does not later die on a dangling parent. Runs while the retiree's marker
    // still exists (it names the grandparent). Shared by delete and retire.
    if workweave_dir.exists() {
        adopt_children_of(views, &workweave_dir, ws_root, project);
    }

    let let_go_in = |checkout: &Path| let_go.get(checkout).map_or(&[][..], Vec::as_slice);

    // Remove worktrees for each repo, collecting errors.
    let mut errors: Vec<String> = Vec::new();

    for checkout in member_depth_checkouts(&workweave_dir, &manifest)? {
        let (repo_path, vcs) = (&checkout.repo_path, &checkout.vcs);
        let worktree_path = workweave_dir.join(repo_path.as_path());

        // Resolve the worktree's ACTUAL canonical store on disk rather than
        // assuming `ws_root.join(repo_path)` is the parent. Under
        // tier-0-correct topology these match; under inverted topology
        // the canonical store lives in another workweave and
        // `ws_root.join(repo_path)` is a disconnected clone that doesn't
        // know about this checkout — running `worktree remove` there leaves
        // a stale registration. See docs/explanation/joints/clone-topology.md.
        let fallback_repo_abs = ws_root.join(repo_path.as_path());
        let repo_store =
            resolved_worktree_parent(vcs.as_ref(), views, &worktree_path, &fallback_repo_abs);

        // A checkout that is its own canonical store has no parent to
        // unregister from, and nothing else can know about its refs once the
        // directory is gone. `refuse_if_checkouts_host_foreign_worktrees`
        // above has already refused one with dependents, so removing the
        // workweave directory is all this one needs.
        if worktree_path.exists() && repo_store == CanonicalPath::of(&worktree_path) {
            let let_go = let_go_in(&worktree_path);
            if let Err(e) = refuse_full_clone_since(vcs.as_ref(), &worktree_path, let_go) {
                let msg = not_removed(checkout.label(), &e);
                eprintln!("rwv workweave delete: error: {msg}");
                errors.push(msg);
            }
            continue;
        }

        let step = removal_step(
            &deleter,
            &workweave_dir,
            crate::manifest::RepoKey::Member(repo_path.clone()),
            repo_store.as_path(),
            &worktree_path,
        )?;
        views.recover_linked_letting_go(
            vcs.as_ref(),
            repo_store.as_path(),
            &worktree_path,
            let_go_in(&worktree_path),
        )?;
        if worktree_path.exists() && checkout.in_manifest {
            require_saved(vcs.as_ref(), views, &worktree_path, step.as_ref())?;
        }
        match remove_checkout(
            vcs.as_ref(),
            views,
            repo_store.as_path(),
            &worktree_path,
            let_go_in(&worktree_path),
            step.as_ref(),
        ) {
            Ok(backup) => {
                if let Some(step) = &step {
                    crate::op_state::linked_done(&workweave_dir, step, backup.as_slice())?;
                }
                kept.extend(backup.map(|name| (worktree_path.clone(), name)));
            }
            Err(e) => {
                let msg = not_removed(checkout.label(), &e);
                eprintln!("rwv workweave delete: error: {msg}");
                errors.push(msg);
            }
        }
    }

    // Remove the project repo worktree.
    // Only call remove_linked if the workweave copy is actually a git worktree,
    // indicated by .git being a FILE (not a directory). If .git is a directory
    // (or absent), the workweave copy was a plain directory copy — just let
    // remove_dir_all below handle it.
    let project_rel = project_rel_dir(project);
    let project_dir_fallback = ws_root.join(&project_rel);
    let project_worktree = workweave_dir.join(&project_rel);
    // Resolve the project worktree's actual canonical store, same as for
    // manifest repos above. Resolved before the removal, while the checkout
    // is still there to be asked.
    let project_store = resolved_worktree_parent(
        project_vcs.as_ref(),
        views,
        &project_worktree,
        &project_dir_fallback,
    )
    .into_path_buf();
    // A retire goes on from what the project's checkout holds, so that one stays
    // while a member's does.
    if errors.is_empty()
        && (!project_worktree.exists() || crate::git::is_linked_worktree(&project_worktree))
    {
        let step = removal_step(
            &deleter,
            &workweave_dir,
            crate::manifest::RepoKey::Project,
            &project_store,
            &project_worktree,
        )?;
        if project_worktree.exists() {
            require_saved(
                project_vcs.as_ref(),
                views,
                &project_worktree,
                step.as_ref(),
            )?;
        }
        match remove_checkout(
            project_vcs.as_ref(),
            views,
            &project_store,
            &project_worktree,
            let_go_in(&project_worktree),
            step.as_ref(),
        ) {
            Ok(backup) => {
                if let Some(step) = &step {
                    crate::op_state::linked_done(&workweave_dir, step, backup.as_slice())?;
                }
                kept.extend(backup.map(|name| (project_worktree.clone(), name)));
            }
            Err(e) => {
                let msg = not_removed(project_rel_path(project), &e);
                eprintln!("rwv workweave delete: error: {msg}");
                errors.push(msg);
            }
        }
    }

    if !errors.is_empty() {
        let total = manifest.len() + 1;
        let failed = errors.len();
        let resume = rerun(&[]);
        return Err(crate::untokened!(
            Tally,
            "workweave delete completed with {failed} failure(s) out of {total} repo(s); the \
             workweave directory and its record are kept, with every checkout whose removal \
             failed; `{resume}` judges what is left as it stands and goes on"
        ));
    }

    if let Some(record) = &lost_operation {
        for leased in record
            .target
            .iter()
            .map(|t| t.as_path().to_path_buf())
            .chain(
                record
                    .take_in
                    .iter()
                    .flat_map(crate::op_state::TakeInRecord::in_place_workspaces),
            )
        {
            crate::op_state::clear_lease_owned_by(&leased, &workweave_dir);
        }
    }

    // Remove the workweave directory itself. A process's working directory
    // is an open handle on Windows, and `land --retire` drives this
    // delete standing inside the workweave — the removal then fails with a
    // sharing violation whose holder is the deleting process itself. Step
    // out to the parent first, but only when the current directory sits
    // under the tree being removed: the hosting process may not be rwv's
    // own (a test harness shares one working directory across every
    // concurrent thread), so a directory this delete does not hold hostage
    // stays where it is. A working directory that cannot be read or resolved
    // cannot be proven outside, and stepping out of it is harmless. The live cwd — not the resolved origin — is the subject on
    // purpose: `-C` points the origin elsewhere while the handle stays put.
    if workweave_dir.exists() {
        if !root.unrecognized.is_empty() {
            eprintln!(
                "rwv: discarding {} of {} that nothing declares disposable, with no \
                 backup: {}",
                entry_count(root.unrecognized.len()),
                workweave_dir.display(),
                listed_entries(&root.unrecognized)
            );
        }
        let cwd_inside = match (
            std::env::current_dir().and_then(|d| CanonicalPath::existing(&d)),
            CanonicalPath::existing(&workweave_dir),
        ) {
            (Ok(cwd), Ok(ww)) => ww.contains(&cwd),
            _ => true,
        };
        if cwd_inside {
            if let Some(parent) = workweave_dir.parent() {
                let _ = std::env::set_current_dir(parent);
            }
        }
        crate::trash::move_entries_out(
            &workweave_dir,
            &[crate::workspace::WORKWEAVE_MARKER_FILE, DELETING_FILE],
        )?;
    }

    let rule = rule.map(|rule| rule.apply(views)).transpose()?;

    if workweave_dir.exists() {
        remove_tree_outlasting_child_handles(&workweave_dir)?;
    }

    if matches!(deleter, Deleter::Operator) {
        crate::test_pause::point("workweave-delete-folder-removed");
        crate::landing_claim::LandingClaim::release_owned_by(
            project_vcs.as_ref(),
            views,
            &project_dir(ws_root, project),
            &workweave_dir,
        )?;
        crate::test_pause::point("workweave-delete-claim-released");
    }

    // Retire the registry entry. Best-effort: a delete that removes the
    // on-disk directory but fails to update the index leaves a stale entry
    // that doctor will prune on the next round; that is strictly worse than
    // silently succeeding on a locked / read-only registry but strictly
    // better than the disk-and-registry drifting silently. We warn but do
    // not bail because the primary destructive act already succeeded.
    if let Err(e) = workweave_index::forget_workweave(ws_root, project, name) {
        eprintln!(
            "rwv workweave delete: warning: workweave directory removed but registry \
             entry for `{}` could not be updated ({e:#}); run `rwv doctor --fix` to \
             prune the stale entry",
            name.as_str()
        );
    }
    views.waited();

    Ok(WorkweaveDeletion {
        discarded: discarded_as_kept(&discards, &kept),
        rule,
    })
}

/// List workweaves for `project` under `ws_root`'s primary.
///
/// Registry-backed: reads the recorded `name → path` entries and returns
/// those whose marker round-trips (`marker.primary` == this primary AND
/// `marker.project` == this project). Stale / foreign entries are silently
/// omitted here; doctor is the channel that flags them.
///
/// **Missing index is not fatal.** A workspace that predates the registry
/// (or that has never been touched by `workweave create` since the index
/// landed) has no workweave index. List returns an empty vector in
/// that case; `rwv doctor --fix` scans the container and adopts on-disk
/// workweaves into the registry with the operator's consent.
pub fn list_workweaves(
    ws_root: &Path,
    project: &ProjectName,
) -> anyhow::Result<Vec<ListedWorkweave>> {
    let views = &crate::views::Views::new();
    Ok(list_workweave_dirs_for_project(ws_root, project)?
        .into_iter()
        .map(|(name, path)| ListedWorkweave {
            name: name.to_string(),
            branch: project_branch_of(views, &path, project),
            path: crate::path_spelling::WirePath::of(&path),
        })
        .collect())
}

/// The branch the project repo of the workspace at `workspace` is on, absent
/// when it is detached or cannot be read.
fn project_branch_of(
    views: &crate::views::Views,
    workspace: &Path,
    project: &ProjectName,
) -> Option<String> {
    let vcs = project_vcs();
    match views.on(&*vcs, &project_dir(workspace, project)) {
        Ok(crate::vcs::On::Branch { name, .. }) => Some(name.as_str().to_owned()),
        Ok(crate::vcs::On::Detached { .. }) | Err(_) => None,
    }
}

/// The envelope `rwv workweave create --json` prints: the workweave created,
/// or the one an identical spelling returned, by identity and where it is.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct WorkweaveCreateJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    pub project: String,
    /// The workweave's identity, `<project>--<name>`: the `-w` address.
    pub workweave: WorkweaveId,
    pub name: String,
    /// The directory the workweave is in.
    pub path: crate::path_spelling::WirePath,
    /// The branch its project repo is on; absent when detached.
    pub branch: Option<String>,
    /// How each member's files, and each submodule's checked out with it,
    /// were placed, where the backend could say.
    pub placements: Vec<PlacementOutput>,
}

impl WorkweaveCreateJsonOutput {
    pub fn of(project: &ProjectName, name: &WorkweaveName, created: CreatedWorkweave) -> Self {
        let path = created.path.as_path();
        Self {
            schema_url: WORKWEAVE_CREATE_SCHEMA_URL.to_owned(),
            project: project.to_string(),
            workweave: WorkweaveId {
                project: project.clone(),
                name: name.clone(),
            },
            name: name.to_string(),
            path: crate::path_spelling::WirePath::of(path),
            branch: project_branch_of(&crate::views::Views::new(), path, project),
            placements: created.placements,
        }
    }
}

pub const WORKWEAVE_CREATE_SCHEMA_URL: &str = crate::schema_url::schema_url!("workweave-create");

/// One workweave `rwv workweave list` names: where it is, and the branch its
/// project repo is on, absent when that repo is detached or cannot be read.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct ListedWorkweave {
    pub name: String,
    pub path: crate::path_spelling::WirePath,
    pub branch: Option<String>,
}

/// The envelope `rwv workweave list --json` prints.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct WorkweaveListJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    pub project: String,
    pub workweaves: Vec<ListedWorkweave>,
}

pub const WORKWEAVE_LIST_SCHEMA_URL: &str = crate::schema_url::schema_url!("workweave-list");

/// Return `(name, path)` pairs for workweaves of `project` under `ws_root`'s
/// primary. Registry-backed with marker round-trip validation.
///
/// An entry that fails validation (missing dir, missing / foreign marker,
/// project mismatch) is silently omitted so a stale registry does not
/// pollute the operator-facing list. Doctor surfaces those cases separately
/// as [`crate::check::WorkweaveTreeIntegrityKind`] findings.
fn list_workweave_dirs_for_project(
    ws_root: &Path,
    project: &ProjectName,
) -> anyhow::Result<Vec<(WorkweaveName, PathBuf)>> {
    let index = match workweave_index::read(ws_root, project)? {
        Some(idx) => idx,
        None => return Ok(Vec::new()),
    };
    let primary = CanonicalPath::of(ws_root);
    let mut result: Vec<(WorkweaveName, PathBuf)> = index
        .workweaves
        .into_iter()
        .filter(|(_, entry)| {
            matches!(
                validate_registry_entry(&primary, project, entry.path.as_path()),
                RegistryEntryValidation::Valid
            )
        })
        .map(|(name, entry)| (name, entry.path.into_path_buf()))
        .collect();
    result.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(result)
}

/// Every workweave of `ws_root`'s primary, with its identity: each directory
/// a project's index records, wherever it is, and each workspace a checkout
/// of a project's clone is registered in, whose marker names this primary and
/// that project (and, for a recorded one, the name recorded).
///
/// **Record-backed.** The index and the clones' registered checkouts are what
/// a weave records of its workweaves; a directory in a container that neither
/// names is reported by doctor's `unregistered-workweave` finding, which
/// scans the containers. A project whose index cannot be read contributes
/// only its registered checkouts: [`unreadable_indexes`] names it.
pub fn list_workweave_dirs(
    views: &crate::views::Views,
    ws_root: &Path,
) -> Vec<(WorkweaveId, PathBuf)> {
    list_workweave_dirs_of(
        views,
        ws_root,
        &crate::workspace::discover_projects(ws_root),
    )
}

/// [`list_workweave_dirs`] for the workweaves of `projects` only: no other
/// project's index or checkouts are read.
pub fn list_workweave_dirs_of(
    views: &crate::views::Views,
    ws_root: &Path,
    projects: &[ProjectName],
) -> Vec<(WorkweaveId, PathBuf)> {
    let primary = CanonicalPath::of(ws_root);
    let mut seen = std::collections::HashSet::new();
    let mut result: Vec<(WorkweaveId, PathBuf)> = Vec::new();
    for project in projects {
        let recorded = workweave_index::read(ws_root, project)
            .ok()
            .flatten()
            .map(|index| {
                index
                    .workweaves
                    .into_iter()
                    .map(|(name, entry)| (Some(name), entry.path.as_path().to_path_buf()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let registered = linked_workspace_roots(views, ws_root, project)
            .into_iter()
            .map(|dir| (None, dir));
        for (name, dir) in recorded.into_iter().chain(registered) {
            let Ok(Some(marker)) = WorkweaveMarker::read(&dir) else {
                continue;
            };
            let agrees = marker.names_primary(&primary)
                && marker.project() == project
                && name.as_ref().is_none_or(|name| marker.name() == name);
            if agrees && seen.insert(CanonicalPath::of(&dir)) {
                result.push((
                    WorkweaveId {
                        project: project.clone(),
                        name: marker.name().clone(),
                    },
                    dir,
                ));
            }
        }
    }
    result.sort_by(|a, b| a.0.cmp(&b.0));
    result
}

/// The workspace roots, other than `ws_root`, that a checkout of the
/// project clone of `project` is registered in, standing or not.
pub fn linked_workspace_roots(
    views: &crate::views::Views,
    ws_root: &Path,
    project: &ProjectName,
) -> Vec<PathBuf> {
    let primary = CanonicalPath::of(ws_root);
    let depth = project_rel_dir(project).components().count();
    views
        .store(project_vcs().as_ref(), &project_dir(ws_root, project))
        .map(|view| view.checkout_dirs())
        .unwrap_or_default()
        .iter()
        .filter_map(|checkout| checkout.ancestors().nth(depth))
        .filter(|root| CanonicalPath::of(root) != primary)
        .map(Path::to_path_buf)
        .collect()
}

/// Each project of `ws_root`'s primary whose workweave index cannot be read,
/// with why: the workweaves it records are unknown.
pub fn unreadable_indexes(ws_root: &Path) -> Vec<(ProjectName, String)> {
    crate::workspace::discover_projects(ws_root)
        .into_iter()
        .filter_map(|project| {
            workweave_index::read(ws_root, &project)
                .err()
                .map(|e| (project, format!("{e:#}")))
        })
        .collect()
}

/// Container-scoped scan used ONLY by doctor for reconciliation.
///
/// Enumerates directories on disk under `container` that carry a valid
/// `.rwv-workweave` marker whose `primary` resolves to `ws_root`, each with
/// its identity.
///
/// **Identity is by record, never by name shape.** The project and the name
/// come from the marker, the record the directory itself carries. The
/// basename is discovery, not identity: a hand-renamed directory keeps its
/// recorded identity.
///
/// This is the ONLY surviving on-disk scan (the pre-registry list/delete
/// scan was deleted). Every other code path resolves via the registry.
pub fn doctor_scan_container(ws_root: &Path, container: &Path) -> Vec<(WorkweaveId, PathBuf)> {
    let primary = CanonicalPath::of(ws_root);
    let mut result = Vec::new();
    let entries = match std::fs::read_dir(container) {
        Ok(e) => e,
        Err(_) => return result,
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let marker = match WorkweaveMarker::read(&dir) {
            Ok(Some(m)) => m,
            _ => continue,
        };
        if !marker.names_primary(&primary) {
            continue;
        }
        result.push((
            WorkweaveId {
                project: marker.project().clone(),
                name: marker.name().clone(),
            },
            dir,
        ));
    }
    result.sort_by(|a, b| a.0.cmp(&b.0));
    result
}

/// Load the project manifest from the workspace.
fn load_manifest(ws_root: &Path, project: &ProjectName) -> anyhow::Result<Manifest> {
    let manifest_path = project_dir(ws_root, project).join(Manifest::FILE_NAME);
    Manifest::from_path(&manifest_path)
}

// ---------------------------------------------------------------------------
// Claude Code hook mode
// ---------------------------------------------------------------------------

/// Input JSON sent by Claude Code for WorktreeCreate / WorktreeRemove hooks.
#[derive(serde::Deserialize)]
struct ClaudeHookInput {
    cwd: Option<String>,
    branch_name: Option<String>,
    session_id: Option<String>,
    hook_event_name: Option<crate::setup::HookEvent>,
    worktree_path: Option<String>,
}

/// Derive a workweave name from the hook payload.
///
/// Priority: branch_name → timestamp+nanos fallback.
/// Session ID is not used — it's constant within a session, causing
/// collisions when multiple workweaves are created concurrently in one
/// session.
/// Slashes are replaced with dashes for filesystem safety.
fn derive_workweave_name(branch_name: Option<&str>, _session_id: Option<&str>) -> String {
    let raw = match branch_name {
        Some(b) if !b.is_empty() && b != "null" => b.to_string(),
        _ => {
            let d = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            // Mix seconds and nanos into a short hex suffix for uniqueness
            let hash = d.as_secs() ^ (d.subsec_nanos() as u64);
            format!("workweave-{:08x}", hash)
        }
    };
    raw.replace('/', "-")
}

/// Handle a Claude Code hook invocation.
///
/// Reads JSON from stdin, dispatches on `hook_event_name`:
/// - `WorktreeCreate` — creates a workweave and prints its path to stdout.
/// - `WorktreeRemove` — deletes the workweave (fire-and-forget; always exits 0).
pub fn handle_claude_hook() -> anyhow::Result<()> {
    let input: ClaudeHookInput = serde_json::from_reader(std::io::stdin())
        .context("failed to parse hook JSON from stdin")?;

    use crate::setup::HookEvent;

    match input.hook_event_name {
        Some(HookEvent::WorktreeCreate) => {
            let cwd = input
                .cwd
                .ok_or_else(|| crate::untokened!(HookInput, "missing cwd in hook input"))?;

            let ws_ctx =
                crate::workspace::WorkspaceContext::resolve_invocation(Path::new(&cwd), None)?;
            let primary_root = ws_ctx.primary_path();
            let source_root = ws_ctx.active_path();

            let project = ws_ctx
                .active_project()
                .ok_or_else(|| {
                    crate::refusal::refusal(
                        RefusalKind::NoActiveProject,
                        format!("no .rwv-active found in {}", primary_root.display()),
                    )
                })?
                .clone();

            let name =
                derive_workweave_name(input.branch_name.as_deref(), input.session_id.as_deref());

            let path = hand_over_seat(
                create_workweave(CreateWorkweave {
                    primary_root,
                    source_root,
                    project: &project,
                    name: &WorkweaveName::new(&name)?,
                    branch: BranchChoice::Minted,
                    spelling: None,
                    at: None,
                    entries: Vec::new(),
                    placement: &Placement::DefaultBasedir,
                    activation: crate::activate::ActivateOptions::default(),
                })
                .map(|created| created.path),
            )?;
            outln!("{}", path.display());
        }
        Some(HookEvent::WorktreeRemove) => {
            let worktree_path = input.worktree_path.ok_or_else(|| {
                crate::untokened!(HookInput, "missing worktree_path in hook input")
            })?;

            // Fire-and-forget: log errors but always succeed.
            if let Ok(Some(marker)) = WorkweaveMarker::read(Path::new(&worktree_path)) {
                let outcome = workweave_name_for_path(
                    marker.primary().as_path(),
                    marker.project(),
                    Path::new(&worktree_path),
                )
                .and_then(|found| {
                    found.ok_or_else(|| {
                        crate::refusal::refusal(
                            RefusalKind::UnregisteredWorkweave,
                            format!(
                                "{worktree_path} carries a workweave marker but is not \
                                 registered for project `{}` — refusing to delete rather \
                                 than guess its name",
                                marker.project()
                            ),
                        )
                    })
                })
                .and_then(|name| {
                    // "Claude moved on" is not the operator consenting to lose
                    // work: dirty or unmerged work refuses on stderr.
                    delete_workweave(
                        marker.primary().as_path(),
                        marker.project(),
                        &name,
                        Some(Path::new(&worktree_path)),
                        None,
                        None,
                        None,
                        None,
                        &crate::deletion::RemoteDeletes::default(),
                    )
                    .map(|deletion| deletion.print())
                });
                if let Err(e) = outcome {
                    eprintln!("rwv workweave --claude-hook WorktreeRemove: warning: {e:#}");
                }
            }
            // Always exit 0.
        }
        Some(other) => {
            return Err(crate::untokened!(HookInput, "`{other}` is not a workweave hook event: `rwv workweave --claude-hook` handles {} and {}",
                HookEvent::WORKWEAVE[0],
                HookEvent::WORKWEAVE[1]
            ));
        }
        None => {
            return Err(crate::untokened!(
                HookInput,
                "missing hook_event_name in hook input"
            ))
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::git_vcs;

    #[test]
    fn a_copy_is_told_by_every_name_kind_and_byte_in_it() {
        let tmp = crate::tempdir().unwrap();
        let made = |name: &str, files: &[(&str, &str)]| {
            let at = tmp.path().join(name);
            for (file, text) in files {
                let file = at.join(file);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, text).unwrap();
            }
            digest_of_copy(&at).unwrap().0
        };
        let one = made("one", &[("a", "x"), ("in/b", "y")]);
        assert_eq!(made("same", &[("in/b", "y"), ("a", "x")]), one);
        let others = [
            made("text", &[("a", "x"), ("in/b", "y\n")]),
            made("name", &[("a", "x"), ("in/c", "y")]),
            made("place", &[("a", "x"), ("b", "y")]),
            made("more", &[("a", "x"), ("in/b", "y"), ("c", "")]),
            made("crlf", &[("a", "x\r\n"), ("in/b", "y")]),
            made("lf", &[("a", "x\n"), ("in/b", "y")]),
        ];
        let distinct: std::collections::BTreeSet<_> = others.iter().chain([&one]).collect();
        assert_eq!(distinct.len(), others.len() + 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_is_told_by_the_rest_where_a_pipe_is_in_it() {
        let tmp = crate::tempdir().unwrap();
        std::fs::write(tmp.path().join("a"), "x").unwrap();
        let (without, left_out) = digest_of_copy(tmp.path()).unwrap();
        assert!(left_out.is_empty());
        let pipe = tmp.path().join("pipe");
        nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
        assert_eq!(digest_of_copy(tmp.path()).unwrap(), (without, vec![pipe]));
    }

    /// A directory another user owns that denies this one write is named,
    /// and the walk does not enter it; one this user owns is granted the
    /// access instead. Ownership is read against a stand-in uid, since a test
    /// cannot make a directory another user owns.
    #[cfg(unix)]
    #[test]
    fn removal_names_a_foreign_read_only_directory_and_grants_an_owned_one() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = crate::tempdir().unwrap();
        let locked = tmp.path().join("cache");
        std::fs::create_dir_all(locked.join("inner")).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();

        let me = nix::unistd::geteuid().as_raw();
        assert_eq!(
            grant_removal_as(tmp.path(), me.wrapping_add(1)),
            vec![locked.clone()],
            "a read-only directory owned by someone else must be named, alone"
        );

        assert!(grant_removal_as(tmp.path(), me).is_empty());
        let mode = std::fs::metadata(&locked).unwrap().permissions().mode();
        assert_eq!(
            mode & 0o700,
            0o700,
            "an owned directory is granted owner access"
        );
    }

    /// A tree holding a read-only file and a read-only directory is made
    /// removable: nothing is named, each attribute is cleared, and the whole
    /// tree then goes.
    #[cfg(windows)]
    #[test]
    fn removal_clears_the_read_only_attribute_through_the_tree() {
        let tmp = crate::tempdir().unwrap();
        let tree = tmp.path().join("cache");
        let inner = tree.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        let file = inner.join("module.zip");
        std::fs::write(&file, "pinned").unwrap();
        for path in [&file, &inner] {
            let mut permissions = std::fs::metadata(path).unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(path, permissions).unwrap();
        }

        assert_eq!(grant_removal_under(&tree), Vec::<PathBuf>::new());
        for path in [&file, &inner] {
            assert!(
                !std::fs::metadata(path).unwrap().permissions().readonly(),
                "{path:?}"
            );
        }
        std::fs::remove_dir_all(&tree).unwrap();
    }

    // -----------------------------------------------------------------------
    // Create rollback
    //
    // These drive the guard directly because the distinction it keys on —
    // `create_on` answering authored or adopted — is not observable
    // from the CLI once create refuses a name held by commits it did not make.
    // -----------------------------------------------------------------------

    /// Run git in `dir`, panicking on failure.
    fn git(dir: &Path, args: &[&str]) -> String {
        let out = crate::git::git_command_in_test()
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    /// A primary weave holding one project and one repo with a commit.
    /// Returns `(tempdir, primary_root, project, store)`.
    fn weave() -> (tempfile::TempDir, PathBuf, ProjectName, PathBuf) {
        weave_named("ws")
    }

    fn weave_named(primary_dir: &str) -> (tempfile::TempDir, PathBuf, ProjectName, PathBuf) {
        let tmp = crate::tempdir().unwrap();
        let primary = tmp.path().join(primary_dir);
        let project = ProjectName::new("web-app").unwrap();
        std::fs::create_dir_all(primary.join("projects/web-app")).unwrap();
        let store = primary.join("github/org/repo");
        std::fs::create_dir_all(&store).unwrap();
        git(&store, &["init", "-b", "main"]);
        git(&store, &["config", "user.email", "t@t"]);
        git(&store, &["config", "user.name", "T"]);
        std::fs::write(store.join("f"), "1").unwrap();
        git(&store, &["add", "."]);
        git(&store, &["commit", "-m", "one"]);
        (tmp, primary, project, store)
    }

    fn no_members() -> Manifest {
        Manifest::from_toml_str("[repositories]\n").unwrap()
    }

    /// A guard with nothing but the ref attempt under test recorded.
    fn guard_for<'v>(
        primary: &'v Path,
        views: &'v crate::views::Views,
        project: &'v ProjectName,
        manifest: &'v Manifest,
    ) -> CreateRollbackGuard<'v> {
        let dir = primary.join("never-created");
        let mut g = CreateRollbackGuard::new(git_vcs(), views, dir, project, manifest);
        g.defuse(); // Drop must not re-run what the test drives explicitly.
        g
    }

    #[test]
    fn a_copy_edited_since_is_named_as_differing_from_its_source() {
        let (_tmp, primary, project, _store) = weave();
        let (views, manifest) = (&crate::views::Views::new(), no_members());
        let mut g = guard_for(&primary, views, &project, &manifest);
        std::fs::create_dir(&g.workweave_dir).unwrap();
        let (source, copy) = (primary.join("env"), g.workweave_dir.join("env"));
        std::fs::write(&source, "copied").unwrap();
        g.copied.push(("env".into(), source.clone()));
        std::fs::write(&copy, "copied, then edited").unwrap();

        let said = g.roll_back().join("\n");

        assert!(copy.exists(), "{said}");
        assert!(
            said.contains(&format!("{} stays", copy.display())),
            "{said}"
        );
        assert!(said.contains("differs from"), "{said}");
        assert!(!said.contains("did not make"), "{said}");
    }

    #[test]
    fn the_checkout_a_store_lives_in_is_not_removed() {
        let (_tmp, _primary, _project, store) = weave();
        std::fs::write(store.join("unsaved"), "typed").unwrap();

        let views = crate::views::Views::new();
        let removed = remove_linked(git_vcs().as_ref(), &views, &store, &store, None);

        let said = removed.expect_err("removed the store's home").to_string();
        assert!(store.join("unsaved").exists(), "{said}");
        assert!(store.join("f").exists(), "{said}");
        assert!(said.contains("not the checkout registered there"), "{said}");
    }

    fn minted(project: &ProjectName) -> EphemeralRefName {
        EphemeralRefName::mint(
            &crate::manifest::WorkweaveId {
                project: project.clone(),
                name: WorkweaveName::new("ww").unwrap(),
            }
            .flat(),
        )
    }

    #[test]
    fn missing_canonical_clone_names_the_fetch_of_its_own_project_at_primary() {
        let (_tmp, primary, project, _store) = weave();
        let err = materialize_member(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &primary,
            &primary.join("ww"),
            &project,
            &WorkweaveName::new("ww").unwrap(),
            &RepoPath::new("github/org/absent").unwrap(),
            Role::Owned,
            SubmoduleRecursion::Recurse,
            "main",
            BranchPolicy::Restore,
            None,
        )
        .err()
        .expect("a member with no canonical clone is refused");
        let message = format!("{err:#}");
        assert!(
            message.contains("run `rwv update --project web-app` at the primary weave first"),
            "{message}"
        );
        assert!(
            !message.contains("rwv sync"),
            "sync takes a source and is not the repair: {message}"
        );
    }

    #[test]
    fn rollback_destroys_a_ref_this_create_authored() {
        let (_tmp, primary, project, store) = weave();
        let name = minted(&project);
        let at = crate::views::Views::new()
            .head(&*git_vcs(), &store)
            .unwrap();
        let found = FoundBranch::minted(store.clone(), &name, at);

        let dest = primary.join("wt");
        let origin = crate::vcs::create_on(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &found,
            &dest,
            crate::vcs::CheckoutFiles::Written,
            None,
        )
        .unwrap();
        assert_eq!(
            origin,
            RefOrigin::Authored,
            "a fresh name must be AUTHORED, not adopted"
        );
        remove_linked(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &store,
            &dest,
            None,
        )
        .unwrap();

        let views = &crate::views::Views::new();
        let manifest = no_members();
        let mut g = guard_for(&primary, views, &project, &manifest);
        g.record_ref_attempt(found, RefBirth::from(origin));
        assert!(g.undo_ref_births().is_empty(), "the destroy should succeed");

        assert!(
            crate::views::Views::new()
                .store(&*git_vcs(), &store)
                .map(|view| view.resolved_tip(&name.to_raw()))
                .unwrap()
                .is_none(),
            "an authored ref must be destroyed on rollback"
        );
    }

    #[test]
    fn rollback_leaves_an_adopted_ref_alone() {
        let (_tmp, primary, project, store) = weave();
        let name = minted(&project);

        // A branch that was already there, carrying a commit of its own.
        git(&store, &["checkout", "-b", &name.to_string()]);
        std::fs::write(store.join("theirs"), "operator work").unwrap();
        git(&store, &["add", "."]);
        git(&store, &["commit", "-m", "theirs"]);
        let their_tip = git(&store, &["rev-parse", &name.to_string()]);
        git(&store, &["checkout", "main"]);

        let found = FoundBranch::minted(
            store.clone(),
            &name,
            crate::views::Views::new()
                .head(&*git_vcs(), &store)
                .unwrap(),
        );
        let dest = primary.join("wt");
        let origin = crate::vcs::create_on(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &found,
            &dest,
            crate::vcs::CheckoutFiles::Written,
            None,
        )
        .unwrap();
        assert_eq!(
            origin,
            RefOrigin::Adopted,
            "fixture: a name already in the store must be ADOPTED, not authored"
        );
        remove_linked(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &store,
            &dest,
            None,
        )
        .unwrap();

        let views = &crate::views::Views::new();
        let manifest = no_members();
        let mut g = guard_for(&primary, views, &project, &manifest);
        g.record_ref_attempt(found, RefBirth::from(origin));
        assert!(g.undo_ref_births().is_empty());

        assert_eq!(
            git(&store, &["rev-parse", &name.to_string()]),
            their_tip,
            "a create that ADOPTED a branch must not destroy it on rollback"
        );
    }

    #[test]
    fn rollback_reports_a_ref_that_moved_instead_of_destroying_it() {
        let (_tmp, primary, project, store) = weave();
        let name = minted(&project);
        let at = crate::views::Views::new()
            .head(&*git_vcs(), &store)
            .unwrap();
        let found = FoundBranch::minted(store.clone(), &name, at);

        let dest = primary.join("wt");
        let origin = crate::vcs::create_on(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &found,
            &dest,
            crate::vcs::CheckoutFiles::Written,
            None,
        )
        .unwrap();
        assert_eq!(origin, RefOrigin::Authored);

        // A commit lands on the ephemeral branch after its birth, so no
        // landed proof against the start point can be made for it.
        std::fs::write(dest.join("later"), "committed after the birth").unwrap();
        git(&dest, &["add", "."]);
        git(&dest, &["commit", "-m", "later"]);
        let moved_tip = git(&store, &["rev-parse", &name.to_string()]);
        remove_linked(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &store,
            &dest,
            None,
        )
        .unwrap();

        let views = &crate::views::Views::new();
        let manifest = no_members();
        let mut g = guard_for(&primary, views, &project, &manifest);
        g.record_ref_attempt(found, RefBirth::from(origin));
        let failures = g.undo_ref_births();

        assert_eq!(
            failures.len(),
            1,
            "the moved ref must be reported: {failures:?}"
        );
        assert!(
            failures[0].contains(&name.to_string()) && failures[0].contains("holds commits past"),
            "the report must name the branch and why it was kept: {failures:?}"
        );
        assert_eq!(
            git(&store, &["rev-parse", &name.to_string()]),
            moved_tip,
            "a ref that moved since its birth must survive rollback"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_rollback_line_for_a_moved_ref_runs_as_printed_for_a_store_path_with_a_space() {
        let (_tmp, primary, project, store) = weave_named("ws with space");
        let name = minted(&project);
        let at = crate::views::Views::new()
            .head(&*git_vcs(), &store)
            .unwrap();
        let found = FoundBranch::minted(store.clone(), &name, at);

        let dest = primary.join("wt");
        let origin = crate::vcs::create_on(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &found,
            &dest,
            crate::vcs::CheckoutFiles::Written,
            None,
        )
        .unwrap();
        std::fs::write(dest.join("later"), "committed after the birth").unwrap();
        git(&dest, &["add", "."]);
        git(&dest, &["commit", "-m", "later"]);
        remove_linked(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &store,
            &dest,
            None,
        )
        .unwrap();

        let views = &crate::views::Views::new();
        let manifest = no_members();
        let mut g = guard_for(&primary, views, &project, &manifest);
        g.record_ref_attempt(found, RefBirth::from(origin));
        let failures = g.undo_ref_births();

        let line = failures[0]
            .split('`')
            .nth(1)
            .unwrap_or_else(|| panic!("no command is printed in {failures:?}"));
        assert!(line.starts_with("git -C "), "{line}");
        let ran = crate::test_env::command("sh")
            .args(["-c", line])
            .output()
            .unwrap();
        assert!(
            ran.status.success() && !ran.stdout.is_empty(),
            "`{line}` did not run as printed: {}",
            String::from_utf8_lossy(&ran.stderr)
        );
    }

    // -----------------------------------------------------------------------
    // derive_workweave_name
    // -----------------------------------------------------------------------

    #[test]
    fn derive_name_uses_branch_name() {
        assert_eq!(
            derive_workweave_name(Some("feat/my-branch"), None),
            "feat-my-branch"
        );
    }

    #[test]
    fn derive_name_null_branch_uses_timestamp() {
        let name = derive_workweave_name(Some("null"), Some("abc-session-123"));
        assert!(
            name.starts_with("workweave-"),
            "session_id ignored, expected ww-<timestamp>, got {name}"
        );
    }

    #[test]
    fn derive_name_empty_branch_uses_timestamp() {
        let name = derive_workweave_name(Some(""), Some("sess-xyz"));
        assert!(
            name.starts_with("workweave-"),
            "session_id ignored, expected ww-<timestamp>, got {name}"
        );
    }

    #[test]
    fn derive_name_timestamps_are_unique() {
        let a = derive_workweave_name(None, None);
        std::thread::sleep(std::time::Duration::from_millis(1));
        let b = derive_workweave_name(None, None);
        assert_ne!(a, b, "sequential calls should produce different names");
    }

    #[test]
    fn derive_name_all_none_produces_timestamp() {
        let name = derive_workweave_name(None, None);
        assert!(
            name.starts_with("workweave-"),
            "expected ww-<timestamp>, got {name}"
        );
    }

    #[test]
    fn derive_name_replaces_slashes() {
        assert_eq!(derive_workweave_name(Some("a/b/c"), None), "a-b-c");
    }

    // -----------------------------------------------------------------------
    // is_hook_rejection — classification by variant, never by text
    // -----------------------------------------------------------------------

    #[test]
    fn a_hook_rejection_is_recognized_through_the_anyhow_conversion() {
        let e = anyhow::Error::from(VcsError::refused(
            PathBuf::from("/store"),
            crate::vcs::Why::HookRefused {
                said: "denied by policy".to_owned(),
            },
        ));
        assert!(is_hook_rejection(&e));
    }

    #[test]
    fn a_hook_rejection_survives_added_context() {
        let e = anyhow::Error::from(VcsError::refused(
            PathBuf::from("/store"),
            crate::vcs::Why::HookRefused {
                said: "denied by policy".to_owned(),
            },
        ))
        .context("could not create workweave");
        assert!(
            is_hook_rejection(&e),
            "a caller that adds context must not lose the classification"
        );
    }

    /// Everything a text matcher keys on is present here and no hook was
    /// involved: the word appears in the repo path, in the args, and in
    /// git's stderr.
    #[test]
    fn a_command_failure_that_merely_says_hook_is_not_a_hook_rejection() {
        let e = anyhow::Error::from(VcsError::command_failed(
            vec!["worktree".to_owned(), "add".to_owned()],
            PathBuf::from("/srv/webhook-service"),
            "fatal: '/srv/webhook-service/hooks/wt' already exists".to_owned(),
        ));
        assert!(
            e.to_string().contains("hook"),
            "fixture must say the word, or it does not test what it claims: {e}"
        );
        assert!(
            !is_hook_rejection(&e),
            "classification must read the variant, not the message"
        );
    }

    // -----------------------------------------------------------------------
    // handle_claude_hook — JSON parsing via serde
    // -----------------------------------------------------------------------

    #[test]
    fn claude_hook_unknown_event_does_not_parse() {
        let json = r#"{"hook_event_name":"UnknownEvent"}"#;
        let err = serde_json::from_str::<ClaudeHookInput>(json)
            .err()
            .expect("an event Claude Code does not define is not an input");
        assert!(err.to_string().contains("UnknownEvent"), "{err}");
    }

    #[test]
    fn claude_hook_null_branch_uses_timestamp_not_session() {
        let name = derive_workweave_name(Some("null"), Some("my-session-id"));
        assert!(
            name.starts_with("workweave-"),
            "session_id ignored, expected ww-*, got {name}"
        );
    }

    #[test]
    fn claude_hook_input_deserializes_fully() {
        let wt_path = std::env::temp_dir().join("wt");
        let wt_str = wt_path.to_str().unwrap();
        let json = serde_json::json!({
            "cwd": "/home/user/ws",
            "branch_name": "feat/new-thing",
            "session_id": "sess-001",
            "hook_event_name": "WorktreeCreate",
            "worktree_path": wt_str,
        })
        .to_string();
        let input: ClaudeHookInput = serde_json::from_str(&json).unwrap();
        assert_eq!(input.cwd.as_deref(), Some("/home/user/ws"));
        assert_eq!(input.branch_name.as_deref(), Some("feat/new-thing"));
        assert_eq!(input.session_id.as_deref(), Some("sess-001"));
        assert_eq!(
            input.hook_event_name,
            Some(crate::setup::HookEvent::WorktreeCreate)
        );
        assert_eq!(input.worktree_path.as_deref(), Some(wt_str));
    }

    #[test]
    fn claude_hook_input_all_optional_fields_missing() {
        let json = r#"{}"#;
        let input: ClaudeHookInput = serde_json::from_str(json).unwrap();
        assert!(input.cwd.is_none());
        assert!(input.branch_name.is_none());
        assert!(input.session_id.is_none());
        assert!(input.hook_event_name.is_none());
        assert!(input.worktree_path.is_none());
    }

    // -----------------------------------------------------------------------
    // A birth and a retire across the Vcs seam's failure arms
    //
    // Each of these turns on something a real repo will not do on request: a
    // ref appearing inside the interval between classification and birth, and
    // a destroy that fails.
    //
    // Every scenario is paired with the setup that reaches a different arm
    // from the same double, so a fake that ignored its ref store would fail
    // one of the pair rather than pass both.
    // -----------------------------------------------------------------------

    use crate::vcs::testing::{FakeVcs, VcsCall};
    use crate::vcs::VcsError;

    /// A distinct canonical revision per `hex` character.
    fn fake_rev(hex: char) -> ResolvedRevisionId {
        ResolvedRevisionId::from_canonical(
            crate::vcs::CommitId::parse(&hex.to_string().repeat(40)).unwrap(),
            None,
        )
    }

    /// A weave whose store is a plain directory, canonicalized: [`FakeVcs`]
    /// keys refs on the path it is handed.
    fn fake_weave() -> (tempfile::TempDir, PathBuf, ProjectName, PathBuf) {
        let tmp = crate::tempdir().unwrap();
        let primary = tmp.path().join("ws");
        let project = ProjectName::new("web-app").unwrap();
        std::fs::create_dir_all(primary.join("projects/web-app")).unwrap();
        let store = primary.join("github/org/repo");
        std::fs::create_dir_all(&store).unwrap();
        let store = resolve(&store).unwrap();
        (tmp, primary, project, store)
    }

    #[test]
    fn a_ref_born_inside_the_window_is_adopted() {
        let (_tmp, primary, project, store) = fake_weave();
        let ephemeral = minted(&project);
        let raw = ephemeral.to_raw();

        let fake = FakeVcs::new();
        fake.before_next(VcsCall::CreateCheckout, {
            let (store, raw) = (store.clone(), raw.clone());
            move |vcs| vcs.put_branch(&store, &raw, fake_rev('c'))
        });

        let outcome = birth_ephemeral_worktree(
            &fake,
            &crate::views::Views::new(),
            &store,
            &primary.join("wt"),
            &ephemeral,
            fake_rev('a'),
            WorktreeFiles::Written,
            BranchPolicy::Fresh,
            None,
        )
        .unwrap();

        assert_eq!(
            fake.calls(),
            vec![VcsCall::ReadStore, VcsCall::CreateCheckout],
            "no destroy and no refusal: classification ran first and found the name free"
        );
        assert!(
            matches!(outcome.birth, RefBirth::Adopted),
            "a ref that appeared inside the window is not this create's to destroy"
        );
        assert!(outcome.failure.is_none());
    }

    #[test]
    fn the_same_ref_standing_before_classification_refuses_instead() {
        let (_tmp, primary, project, store) = fake_weave();
        let ephemeral = minted(&project);

        let fake = FakeVcs::new();
        fake.put_branch(&store, &ephemeral.to_raw(), fake_rev('c'));

        let err = match birth_ephemeral_worktree(
            &fake,
            &crate::views::Views::new(),
            &store,
            &primary.join("wt"),
            &ephemeral,
            fake_rev('a'),
            WorktreeFiles::Written,
            BranchPolicy::Fresh,
            None,
        ) {
            Err(e) => e,
            Ok(_) => panic!("a branch holding commits the create did not make must refuse"),
        };

        let report = crate::diagnosis::refused_output(&err);
        assert_eq!(report.len(), 1, "{err:#}");
        assert_eq!(
            fake.calls(),
            vec![VcsCall::ReadStore],
            "the refusal must land before anything is written"
        );
        assert_eq!(
            fake.branch_tip(&store, &ephemeral.to_raw()),
            Some(fake_rev('c')),
            "the branch is untouched"
        );
    }

    #[test]
    fn a_create_over_its_own_partial_result_takes_it() {
        let (_tmp, primary, project, store) = fake_weave();
        let ephemeral = minted(&project);
        let fake = FakeVcs::new();
        fake.put_branch(&store, &ephemeral.to_raw(), fake_rev('a'));

        let outcome = birth_ephemeral_worktree(
            &fake,
            &crate::views::Views::new(),
            &store,
            &primary.join("wt"),
            &ephemeral,
            fake_rev('a'),
            WorktreeFiles::Written,
            BranchPolicy::Fresh,
            None,
        )
        .unwrap();

        assert!(matches!(outcome.birth, RefBirth::Adopted));
        assert!(outcome.failure.is_none());
        assert!(
            !fake.calls().contains(&VcsCall::DeleteBranch),
            "taking the partial result deletes nothing"
        );
    }

    #[test]
    fn restoring_a_member_attaches_its_branch_where_it_stands() {
        let (_tmp, primary, project, store) = fake_weave();
        let ephemeral = minted(&project);
        let raw = ephemeral.to_raw();
        let fake = FakeVcs::new();
        fake.put_branch(&store, &raw, fake_rev('c'));

        let outcome = birth_ephemeral_worktree(
            &fake,
            &crate::views::Views::new(),
            &store,
            &primary.join("wt"),
            &ephemeral,
            fake_rev('c'),
            WorktreeFiles::Written,
            BranchPolicy::Restore,
            None,
        )
        .unwrap();
        outcome.into_result().unwrap();

        assert!(
            !fake.calls().contains(&VcsCall::DeleteBranch),
            "restoring never deletes the branch"
        );
        assert_eq!(
            crate::views::Views::new()
                .store(&fake, &store)
                .map(|view| view.resolved_tip(&raw))
                .unwrap(),
            Some(fake_rev('c'))
        );
    }

    #[test]
    fn a_birth_that_failed_reports_its_failure_and_leaves_the_branch_to_rollback() {
        let (_tmp, primary, project, store) = fake_weave();
        let ephemeral = minted(&project);

        let fake = FakeVcs::new();
        fake.fail_next(
            VcsCall::CreateCheckout,
            VcsError::not_a_checkout(store.clone()),
        );

        let outcome = birth_ephemeral_worktree(
            &fake,
            &crate::views::Views::new(),
            &store,
            &primary.join("wt"),
            &ephemeral,
            fake_rev('a'),
            WorktreeFiles::Written,
            BranchPolicy::Fresh,
            None,
        )
        .unwrap();
        assert!(outcome.failure.is_some());
        assert!(matches!(outcome.birth, RefBirth::AuthoredOrAbsent));

        let err = outcome.into_result().unwrap_err();
        assert!(
            err.to_string().contains("is not a vcs repository"),
            "the birth's own failure must be what surfaces: {err}"
        );
    }

    #[test]
    fn a_lineage_branch_whose_delete_failed_is_left() {
        let (_tmp, _primary, project, store) = fake_weave();
        let ephemeral = minted(&project);
        let raw = ephemeral.to_raw();

        let fake = FakeVcs::new();
        fake.put_branch(&store, &raw, fake_rev('a'));
        fake.declare_ancestor(&fake_rev('a'), &fake_rev('b'));
        fake.fail_next(
            VcsCall::DeleteBranch,
            VcsError::not_a_checkout(store.clone()),
        );

        retire_lineage_branch(
            &fake,
            &crate::views::Views::new(),
            &store,
            &ephemeral,
            "github/org/repo",
            &[fake_rev('b')],
            Releaser::Remove,
        );

        assert!(
            fake.branch_tip(&store, &raw).is_some(),
            "the destroy failed, so the ref is still there"
        );
    }

    #[test]
    fn a_lineage_branch_the_baselines_reach_is_deleted() {
        let (_tmp, _primary, project, store) = fake_weave();
        let ephemeral = minted(&project);
        let raw = ephemeral.to_raw();

        let fake = FakeVcs::new();
        fake.put_branch(&store, &raw, fake_rev('a'));
        fake.declare_ancestor(&fake_rev('a'), &fake_rev('b'));

        retire_lineage_branch(
            &fake,
            &crate::views::Views::new(),
            &store,
            &ephemeral,
            "github/org/repo",
            &[fake_rev('b')],
            Releaser::Remove,
        );

        assert!(fake.branch_tip(&store, &raw).is_none());
    }

    #[test]
    fn a_lineage_branch_that_moves_after_its_proof_is_kept() {
        let (_tmp, _primary, project, store) = fake_weave();
        let ephemeral = minted(&project);
        let raw = ephemeral.to_raw();

        let fake = FakeVcs::new();
        fake.put_branch(&store, &raw, fake_rev('a'));
        fake.declare_ancestor(&fake_rev('a'), &fake_rev('b'));
        let (moved_store, moved_raw) = (store.clone(), raw.clone());
        fake.before_next(VcsCall::DeleteBranch, move |fake| {
            fake.put_branch(&moved_store, &moved_raw, fake_rev('c'));
        });

        retire_lineage_branch(
            &fake,
            &crate::views::Views::new(),
            &store,
            &ephemeral,
            "github/org/repo",
            &[fake_rev('b')],
            Releaser::Remove,
        );

        assert!(fake.calls().contains(&VcsCall::DeleteBranch));
        assert_eq!(fake.branch_tip(&store, &raw), Some(fake_rev('c')));
    }

    #[test]
    fn a_lineage_branch_the_baselines_do_not_reach_is_kept() {
        let (_tmp, _primary, project, store) = fake_weave();
        let ephemeral = minted(&project);
        let raw = ephemeral.to_raw();

        let fake = FakeVcs::new();
        fake.put_branch(&store, &raw, fake_rev('a'));

        retire_lineage_branch(
            &fake,
            &crate::views::Views::new(),
            &store,
            &ephemeral,
            "github/org/repo",
            &[fake_rev('b')],
            Releaser::Remove,
        );

        assert!(fake.branch_tip(&store, &raw).is_some());
        assert!(!fake.calls().contains(&VcsCall::DeleteBranch));
    }

    // -----------------------------------------------------------------------
    // Merge baselines: one directory must not appear twice
    //
    // `merge_baselines` returns the workspaces whose lineage counts as "this
    // work has landed", and `delete_workweave` names them in its refusal.
    // Whether the recorded parent IS the workspace already being appended is
    // a comparison of two identities, however the caller spelled its root.
    // -----------------------------------------------------------------------

    /// A primary and a workweave whose marker records that primary as its
    /// parent. Returns `(tempdir, primary, workweave_dir)`.
    fn forked_from_primary() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = crate::tempdir().unwrap();
        let primary = tmp.path().join("ws");
        let workweave_dir = tmp.path().join(".workweaves").join("web-app--feat");
        std::fs::create_dir_all(&primary).unwrap();
        std::fs::create_dir_all(&workweave_dir).unwrap();
        WorkweaveMarker::new(
            &primary,
            ProjectName::new("web-app").unwrap(),
            crate::manifest::WorkweaveName::new("ww").unwrap(),
            &primary,
        )
        .write(&workweave_dir)
        .unwrap();
        (tmp, primary, workweave_dir)
    }

    #[test]
    fn merge_baselines_recognizes_an_unresolved_spelling_of_the_parent() {
        let (_tmp, primary, workweave_dir) = forked_from_primary();
        let detoured = primary.join("..").join("ws");
        assert_eq!(
            resolve(&detoured).unwrap(),
            resolve(&primary).unwrap(),
            "precondition: the detoured spelling resolves to the primary"
        );

        let baselines = merge_baselines(&workweave_dir, &CanonicalPath::of(&detoured), None);

        assert_eq!(
            baselines,
            vec![resolve(&primary).unwrap()],
            "the recorded parent IS this workspace, so it must not be listed a second \
             time under another spelling"
        );
    }

    /// The macOS `/var` geometry: the root the caller holds and the parent the
    /// marker records name one directory through a symlink.
    #[test]
    fn merge_baselines_recognizes_a_symlinked_spelling_of_the_parent() {
        let (tmp, primary, workweave_dir) = forked_from_primary();
        let link = tmp.path().join("link");
        crate::symlink::create(tmp.path(), &link, crate::symlink::LinkTarget::Directory).unwrap();
        let symlinked = link.join(primary.file_name().unwrap());

        let baselines = merge_baselines(&workweave_dir, &CanonicalPath::of(&symlinked), None);

        assert_eq!(
            baselines,
            vec![resolve(&primary).unwrap()],
            "the recorded parent IS this workspace, so it must not be listed a second \
             time under another spelling"
        );
    }

    #[test]
    fn merge_baselines_lists_a_retiring_op_s_target_once() {
        let (tmp, primary, workweave_dir) = forked_from_primary();
        let root = CanonicalPath::of(&primary);
        assert_eq!(
            merge_baselines(&workweave_dir, &root, Some(&root)),
            merge_baselines(&workweave_dir, &root, None),
            "a bare retire's target is the recorded parent, so it adds nothing"
        );

        let elsewhere = tmp.path().join("p2");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let target = CanonicalPath::of(&elsewhere);
        assert_eq!(
            merge_baselines(&workweave_dir, &root, Some(&target)),
            vec![target.as_path().to_path_buf(), root.as_path().to_path_buf()],
        );

        // Seen from a primary that is not the recorded parent, the parent is a
        // baseline of its own; a target that is that parent is not a second one.
        assert_eq!(
            merge_baselines(&workweave_dir, &target, Some(&root)),
            merge_baselines(&workweave_dir, &target, None),
            "a target that is the recorded parent is listed once"
        );
    }

    #[test]
    fn merge_baselines_keeps_a_parent_that_is_a_different_workspace() {
        let (tmp, _primary, workweave_dir) = forked_from_primary();
        let elsewhere = tmp.path().join("other");
        std::fs::create_dir_all(&elsewhere).unwrap();

        let baselines = merge_baselines(&workweave_dir, &CanonicalPath::of(&elsewhere), None);

        assert_eq!(
            baselines.len(),
            2,
            "a parent that is not this workspace is a baseline in its own right, got \
             {baselines:?}"
        );
    }

    fn refusal_over_a_twin_spelling(recorded_as: Option<&str>) -> String {
        let tmp = crate::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("web-app--Feat")).unwrap();
        let listed = std::fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .map(|entry| crate::workspace::ListedName::of(&entry))
            .next()
            .unwrap();
        let occupant =
            crate::workspace::occupant_sentence(&tmp.path().join("web-app--feat"), Some(&listed));
        let recorded_as = recorded_as.map(|n| WorkweaveName::new(n).unwrap());
        let judging = occupied_by_another_workweave(
            &ProjectName::new("web-app").unwrap(),
            &WorkweaveName::new("feat").unwrap(),
            tmp.path(),
            tmp.path(),
            occupant,
            recorded_as.as_ref(),
            Exit::AnotherName,
        );
        let mut report = crate::diagnosis::Report::default();
        report.add(judging.judge(git_vcs().as_ref()));
        report.render("workweave create")
    }

    #[test]
    fn a_twin_spelling_refusal_says_whose_directory_it_is_and_what_the_filesystem_does() {
        let text = refusal_over_a_twin_spelling(Some("Feat"));
        assert!(
            text.contains("the filesystem lists it as `web-app--Feat` and treats the two spellings as one name, a different workweave's directory"),
            "{text}"
        );
    }

    #[test]
    fn a_twin_spelling_refusal_offers_deleting_the_workweave_by_the_name_recorded() {
        let text = refusal_over_a_twin_spelling(Some("Feat"));
        assert!(
            text.contains("rwv workweave delete Feat --project web-app"),
            "{text}"
        );
        assert!(!text.contains("<ww>"), "{text}");
    }

    #[test]
    fn a_twin_spelling_nothing_records_offers_no_delete_to_run() {
        let text = refusal_over_a_twin_spelling(None);
        assert!(!text.contains("workweave delete"), "{text}");
        assert!(!text.contains("<ww>"), "{text}");
        assert!(text.contains("use another name"), "{text}");
    }
}
