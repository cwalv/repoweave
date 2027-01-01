//! Placing a member's tracked files from the repository's other workspaces,
//! so a workspace costs disk only where its files differ from one that
//! already holds them: by copy-on-write clone for any member, and by hard
//! link for a `reference` member's read-only files.
//!
//! The backend says what a checkout writes, which source files still hold
//! exactly that, and writes whatever was not placed; nothing here knows how a
//! VCS stores content. Nothing records how a file was placed: a later
//! operation asks the backend again.

use crate::manifest::{RepoPath, Role};
use crate::path_spelling::{shell_word, CanonicalPath};
use crate::plan::afterwards::{Act, Hook, HookCall};
use crate::plan::Left;
use crate::tree_path::TreePath;
use crate::vcs::{spelled_in, Action};
use crate::vcs::{Birth, CheckoutFiles, Holding, Placed, Placer, Placing};
use crate::vcs::{
    CommitId, FoundBranch, NestedCheckouts, NestedFrom, NoCopy, RecordedSubmodule, RefOrigin,
    ResolvedRevisionId, ShareableFile, SubmoduleBirth, SubmoduleCheckout, SubmoduleFollow, Vcs,
    VcsError,
};
use crate::whose::change::{CheckoutAt, PathAt, Thing};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// How a member's tracked files reached a workspace.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FilePlacement {
    /// Cloned from another workspace's copy, sharing its storage until either
    /// is written.
    pub reflinked: usize,
    /// Linked to another workspace's read-only copy.
    pub hardlinked: usize,
    /// Written by the version control system.
    pub written: usize,
}

impl fmt::Display for FilePlacement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} reflinked, {} hardlinked, {} written",
            self.reflinked, self.hardlinked, self.written
        )
    }
}

/// ` (N reflinked, N hardlinked, N written)` for a line naming a member, or
/// nothing where the backend could not say.
pub(crate) fn files_note(placement: Option<FilePlacement>) -> String {
    placement.map(|p| format!(" ({p})")).unwrap_or_default()
}

/// The filesystem operations placement needs, apart from the logic choosing
/// them so a test can fail them on demand.
pub(crate) trait FilePrimitives: Sync {
    /// Make `to`, which must not exist, a copy-on-write clone of `from`.
    fn reflink(&self, from: &Path, to: &Path) -> io::Result<()>;

    /// Make `to`, which must not exist, another name for `from`.
    fn hardlink(&self, from: &Path, to: &Path) -> io::Result<()>;
}

/// The filesystem this process runs on.
pub(crate) struct Filesystem;

impl FilePrimitives for Filesystem {
    fn reflink(&self, from: &Path, to: &Path) -> io::Result<()> {
        if crate::test_pause::withheld_at("reflink", to) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        reflink_copy::reflink(from, to)
    }

    fn hardlink(&self, from: &Path, to: &Path) -> io::Result<()> {
        if crate::test_pause::withheld_at("hard-link", to) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        std::fs::hard_link(from, to)
    }
}

/// How a file is placed from another workspace, in the order tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Reflink,
    Hardlink,
}

/// An error saying that nothing at all can be placed between these two
/// places in a mode, as opposed to this one file failing.
fn cannot_place_between(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::CrossesDevices | io::ErrorKind::InvalidInput
    )
}

/// Whether a file placed for a member of `role` may share one file with
/// another workspace's copy: only into a `reference` member, only from one,
/// and only where the backend promises an update in one workspace leaves the
/// other's file alone.
fn may_link(role: Role, backend_declares: bool, source_is_reference: bool) -> bool {
    role == Role::Reference && backend_declares && source_is_reference
}

/// What creating a workspace with shared files came to.
pub(crate) struct Populated {
    /// Whether the checkout's branch was authored or adopted.
    pub(crate) created: Result<RefOrigin, VcsError>,
    /// How the workspace's files were placed once it existed. `Ok(None)` for a
    /// backend that places no files, or a creation that failed.
    pub(crate) filled: anyhow::Result<Option<FilePlacement>>,
}

/// Create a checkout on `found` at `dest`, for a member of `role`, with
/// every file another workspace of the repository holds placed from it and
/// the rest written by the backend.
pub(crate) fn create_worktree_populated(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    found: &FoundBranch,
    dest: &Path,
    role: Role,
    fs: &dyn FilePrimitives,
    key: Option<&crate::vcs::RecordKey>,
) -> Populated {
    let mut placer = SharePlacer::new(
        role,
        sources(vcs, views, found.store(), dest, found.start()),
        fs,
        vcs.identity().updates_replace_files,
    );
    match crate::vcs::create_placing_on(
        vcs,
        views,
        found,
        dest,
        CheckoutFiles::Placed(&mut placer),
        key,
    ) {
        Ok((authored, placed)) => Populated {
            created: Ok(authored),
            filled: Ok(placed.map(|placed| placer.placement(&placed))),
        },
        Err(e) => Populated {
            created: Err(e),
            filled: Ok(None),
        },
    }
}

/// Create a worktree of `store` at `dest`, detached at `at`, with every file
/// another workspace of the repository holds placed from it for a member of
/// `role`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn create_detached_populated(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Path,
    dest: &Path,
    at: &ResolvedRevisionId,
    role: Role,
    fs: &dyn FilePrimitives,
    key: Option<&crate::vcs::RecordKey>,
) -> anyhow::Result<Option<FilePlacement>> {
    let mut placer = SharePlacer::new(
        role,
        sources(vcs, views, store, dest, at),
        fs,
        vcs.identity().updates_replace_files,
    );
    let placed = views.linked_creating(vcs, store, dest, |linked| {
        let born = linked.create_checkout(
            dest,
            Birth::Detached(at),
            CheckoutFiles::Placed(&mut placer),
            key,
        )?;
        Ok((born.placed, born.effect))
    })?;
    Ok(placed.map(|placed| placer.placement(&placed)))
}

/// Another checkout of a store, and the commit it stands on where that's known.
pub(crate) struct Other {
    pub(crate) dir: PathBuf,
    pub(crate) at: Option<CommitId>,
    pub(crate) is_home: bool,
}

/// What places the files of a checkout of `commit` at `dest`, for a member of `role`,
/// from the `others` of its store.
pub(crate) fn placer<'a>(
    vcs: &dyn Vcs,
    others: Vec<Other>,
    dest: &Path,
    commit: &CommitId,
    role: Role,
    fs: &'a dyn FilePrimitives,
) -> SharePlacer<'a> {
    let sources = ranked(others, dest, commit);
    SharePlacer::new(role, sources, fs, vcs.identity().updates_replace_files)
}

/// After the backend rewrote `changed` in the member of `role` checked out at
/// `member`, replace each rewritten file with one placed from another
/// workspace's copy of the same content. A file that no longer holds what the
/// member records is never replaced, so no local change is lost.
pub(crate) fn reshare(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    member: &Path,
    role: Role,
    changed: &[String],
    fs: &dyn FilePrimitives,
) -> anyhow::Result<Option<FilePlacement>> {
    let at = views.head(vcs, member)?;
    let mut placer = SharePlacer::new(
        role,
        sources(vcs, views, member, member, &at),
        fs,
        vcs.identity().updates_replace_files,
    );
    let placed = views.place(vcs, member, &mut placer, changed)?;
    Ok(Some(placer.placement(&placed)))
}

/// Core's [`Placer`]: each file from another workspace holding its content,
/// by copy-on-write clone, or by hard link for a `reference` member where the
/// backend promises an update in one workspace leaves the other's file alone.
pub(crate) struct SharePlacer<'a> {
    role: Role,
    sources: Vec<Source>,
    fs: &'a dyn FilePrimitives,
    backend_declares: bool,
    /// For each path, the sources offering its content in order, with the
    /// modes each may still place in.
    offers: BTreeMap<String, Vec<usize>>,
    modes: Vec<Vec<Mode>>,
    how: BTreeMap<String, Mode>,
}

impl<'a> SharePlacer<'a> {
    fn new(
        role: Role,
        sources: Vec<Source>,
        fs: &'a dyn FilePrimitives,
        backend_declares: bool,
    ) -> Self {
        Self {
            role,
            sources,
            fs,
            backend_declares,
            offers: BTreeMap::new(),
            modes: Vec::new(),
            how: BTreeMap::new(),
        }
    }

    /// How the files `placed` names reached the workspace.
    pub(crate) fn placement(&self, placed: &Placed) -> FilePlacement {
        let mut placement = FilePlacement {
            written: placed.written,
            ..FilePlacement::default()
        };
        for path in &placed.kept {
            match self.how.get(path) {
                Some(Mode::Reflink) => placement.reflinked += 1,
                Some(Mode::Hardlink) => placement.hardlinked += 1,
                None => {}
            }
        }
        placement
    }
}

impl Placer for SharePlacer<'_> {
    fn plan(
        &mut self,
        dest: &Path,
        wanted: &[&ShareableFile],
        _placing: Placing,
        holding: &Holding<'_>,
    ) {
        let mut uncovered: BTreeMap<&str, &ShareableFile> =
            wanted.iter().map(|f| (f.path.as_str(), *f)).collect();
        self.modes = vec![Vec::new(); self.sources.len()];
        for (at, source) in self.sources.iter().enumerate() {
            if uncovered.is_empty() {
                break;
            }
            let modes: Vec<Mode> = [Mode::Reflink, Mode::Hardlink]
                .into_iter()
                .filter(|mode| {
                    *mode == Mode::Reflink
                        || may_link(self.role, self.backend_declares, source.reference)
                })
                .filter(|mode| {
                    can_place_from(
                        &source.path,
                        dest,
                        uncovered.keys().copied(),
                        self.fs,
                        *mode,
                    )
                })
                .collect();
            if modes.is_empty() {
                continue;
            }
            let asked: Vec<&ShareableFile> = uncovered.values().copied().collect();
            let Ok(held) = holding(&source.path, &asked) else {
                continue;
            };
            let links_only = !modes.contains(&Mode::Reflink);
            self.modes[at] = modes;
            for offered in held {
                let Some(want) = uncovered.get(offered.path.as_str()).copied() else {
                    continue;
                };
                if links_only && !read_only(&source.path.join(&want.path)) {
                    continue;
                }
                uncovered.remove(want.path.as_str());
                self.offers.entry(want.path.clone()).or_default().push(at);
            }
        }
    }

    fn place(&mut self, dest: &Path, path: &str, placing: Placing) -> bool {
        let offers = self.offers.get(path).cloned().unwrap_or_default();
        for at in offers {
            for mode in self.modes[at].clone() {
                match place_one(&self.sources[at].path, dest, path, self.fs, mode, placing) {
                    Ok(()) => {
                        self.how.insert(path.to_owned(), mode);
                        return true;
                    }
                    Err(e) if cannot_place_between(&e) => self.modes[at].retain(|m| *m != mode),
                    Err(_) => {}
                }
            }
        }
        false
    }
}

/// A workspace files may be placed from.
struct Source {
    path: PathBuf,
    /// Whether its files hold the `reference` role's permissions.
    reference: bool,
}

/// Every workspace of the store at `store` but `dest`, those at `at` first
/// and then the primary's checkout.
fn sources(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Path,
    dest: &Path,
    at: &ResolvedRevisionId,
) -> Vec<Source> {
    let Ok(view) = views.store(vcs, store) else {
        return Vec::new();
    };
    let others = view.checkout_dirs().into_iter().map(|dir| Other {
        at: view.commit_recorded_at(&dir).map(|at| at.id().clone()),
        is_home: view.home() == Some(dir.as_path()),
        dir,
    });
    ranked(others.collect(), dest, at.id())
}

fn ranked(others: Vec<Other>, dest: &Path, commit: &CommitId) -> Vec<Source> {
    let same = |a: &Path, b: &Path| match (CanonicalPath::existing(a), CanonicalPath::existing(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    let mut found = others;
    found.retain(|other| other.dir.is_dir() && !same(&other.dir, dest));
    found.sort_by_key(|other| (other.at.as_ref() != Some(commit), !other.is_home));
    found
        .into_iter()
        .map(|other| Source {
            reference: crate::settle::Listing::of(&other.dir).is_reference(),
            path: other.dir,
        })
        .collect()
}

pub(crate) const PLACE_PROBE: &str = ".rwv-place-probe-";

/// Whether anything can be placed from `source` into `dest` in `mode`, asked
/// once by placing a file `source` has at one of `paths` and removing it, so
/// a mode the filesystem lacks costs one attempt rather than a read of every
/// source file.
fn can_place_from<'a>(
    source: &Path,
    dest: &Path,
    mut paths: impl Iterator<Item = &'a str>,
    fs: &dyn FilePrimitives,
    mode: Mode,
) -> bool {
    let Some(sample) = paths
        .find(|p| std::fs::symlink_metadata(source.join(p)).is_ok_and(|m| m.file_type().is_file()))
    else {
        return false;
    };
    let probe = dest.join(format!("{PLACE_PROBE}{}", std::process::id()));
    let from = source.join(sample);
    let placed = match mode {
        Mode::Reflink => fs.reflink(&from, &probe),
        Mode::Hardlink => fs.hardlink(&from, &probe),
    }
    .is_ok();
    let _ = std::fs::remove_file(&probe);
    placed
}

/// A file that can be written in place must not gain a second name: one edit
/// would reach every workspace sharing it.
fn read_only(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.file_type().is_file() && !crate::settle::any_write_bit(&meta))
}

fn place_one(
    source: &Path,
    dest: &Path,
    path: &str,
    fs: &dyn FilePrimitives,
    mode: Mode,
    placing: Placing,
) -> io::Result<()> {
    let from = source.join(path);
    let to = dest.join(path);
    if mode == Mode::Hardlink && !read_only(&from) {
        return Err(io::Error::other("a writable file is never linked"));
    }
    let put = |at: &Path| -> io::Result<()> {
        match mode {
            Mode::Reflink => fs.reflink(&from, at),
            Mode::Hardlink => fs.hardlink(&from, at).and_then(|()| {
                if read_only(at) {
                    Ok(())
                } else {
                    let _ = std::fs::remove_file(at);
                    Err(io::Error::other("the linked file gained write bits"))
                }
            }),
        }
    };
    match placing {
        Placing::IntoEmpty => {
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            put(&to)
        }
        Placing::OverIntact => {
            let name = to
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let staged = to.with_file_name(format!(".{name}.rwv-share"));
            let replaced = put(&staged).and_then(|()| std::fs::rename(&staged, &to));
            if replaced.is_err() {
                let _ = std::fs::remove_file(&staged);
            }
            replaced
        }
    }
}

/// What [`populate_submodules`] did, one line per submodule at any depth,
/// each named by its path from the member's root.
#[derive(Debug, Default)]
pub(crate) struct SubmodulePopulation {
    /// Checked out, with how their files were placed.
    pub(crate) populated: Vec<(String, FilePlacement)>,
    pub(crate) left: Vec<Unfilled>,
    /// Checked out, with a hook that failed there: what came of it, and what runs it
    /// again.
    pub(crate) hooks_noes: Vec<(String, String)>,
}

/// A submodule left uninitialized, by its path from the member's root.
#[derive(Debug)]
pub(crate) struct Unfilled {
    pub(crate) path: String,
    pub(crate) why: String,
    /// What fills it, but where what is recorded can't be read.
    pub(crate) by_hand: Option<String>,
}

impl SubmodulePopulation {
    /// What a person is to see to of it in the checkout at `at`.
    pub(crate) fn left_in(self, at: &CheckoutAt) -> Vec<Left> {
        let empty = self.left.into_iter().map(|it| {
            let by_hand = it.by_hand.map(|line| format!("\nTo fill it: {line}"));
            let by_hand = by_hand.unwrap_or_default();
            let why = format!("the submodule isn't filled: {}{by_hand}", it.why);
            (it.path, why)
        });
        let noes = self.hooks_noes.into_iter();
        let noes = noes.map(|(path, no)| (path, format!("the submodule is filled, and {no}")));
        let left = empty.chain(noes).map(|(path, why)| {
            let (checkout, path) = (at.clone(), TreePath::of_lossy(&path));
            let thing = Thing::Path(PathAt { checkout, path });
            Left { thing, why }
        });
        left.collect()
    }

    /// One stderr line per submodule that was checked out, opening with `prefix` and
    /// naming it under `member`.
    pub(crate) fn report_filled(&self, prefix: &str, member: &RepoPath) {
        for (path, placement) in &self.populated {
            eprintln!("{prefix}{member}/{path}: submodule checked out ({placement})");
        }
    }

    /// [`Self::report_filled`], and a line for each that was left or whose hook failed.
    pub(crate) fn report(&self, prefix: &str, member: &RepoPath) {
        self.report_filled(prefix, member);
        for Unfilled { path, why, .. } in &self.left {
            eprintln!("{prefix}warning: {member}/{path}: submodule left uninitialized: {why}");
        }
        for (path, no) in &self.hooks_noes {
            eprintln!("{prefix}warning: {member}/{path}: submodule checked out, and {no}");
        }
    }
}

/// Check out every submodule the member at `member` records whose directory
/// is empty, at depth, from the copies of their repositories the member's
/// canonical store already holds, with files placed from the same submodule
/// in the repository's other workspaces where they can be. Nothing is fetched:
/// a submodule whose commit is not held locally is left as it was.
pub(crate) fn populate_submodules(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    member: &Path,
    role: Role,
    fs: &dyn FilePrimitives,
) -> SubmodulePopulation {
    let mut done = SubmodulePopulation::default();
    let (Ok(handle), Ok(at)) = (views.store_handle(vcs, member), views.head(vcs, member)) else {
        return done;
    };
    let Some(nested) = handle.nested() else {
        return done;
    };
    let store = handle.shared_dir().to_path_buf();
    let level = Level {
        workspace: member,
        shown_as: String::new(),
        module_data: &store,
        sources: sources(vcs, views, member, member, &at),
    };
    populate_level(vcs, views, nested, &level, role, fs, &mut done);
    views.populated(member);
    done
}

/// What [`follow_submodules`] did, one entry per submodule at any depth, each
/// named by its path from the member's root.
#[derive(Debug, Default)]
pub(crate) struct SubmoduleFollowing {
    pub(crate) moved: Vec<(String, CommitId)>,
    /// Left where it stands, with where that is, why, and what to run by hand.
    pub(crate) left: Vec<(String, String)>,
}

impl SubmoduleFollowing {
    /// One stderr line per submodule, each opening with `prefix` and naming
    /// it under `member`.
    pub(crate) fn report(&self, prefix: &str, member: &RepoPath) {
        for (path, commit) in &self.moved {
            eprintln!(
                "{prefix}{member}/{path}: submodule moved to {}, the commit its member records",
                commit.short()
            );
        }
        for (path, why) in &self.left {
            eprintln!("{prefix}warning: {member}/{path}: submodule left where it stands{why}");
            eprintln!(
                "{prefix}  until then `git commit --all` in {member} records the commit it stands on"
            );
        }
    }
}

/// Move every populated submodule of the member at `member`, at depth, to
/// the commit its checkout records, from the copies its canonical store
/// holds; nothing is fetched from a remote.
pub(crate) fn follow_submodules(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    member: &Path,
) -> SubmoduleFollowing {
    let mut done = SubmoduleFollowing::default();
    let Ok(handle) = views.store_handle(vcs, member) else {
        return done;
    };
    let Some(nested) = handle.nested() else {
        return done;
    };
    let store = handle.shared_dir().to_path_buf();
    let mut pending = vec![(member.to_path_buf(), String::new(), store)];
    while let Some((workspace, shown_as, module_data)) = pending.pop() {
        let Ok(submodules) = nested.recorded(&workspace) else {
            continue;
        };
        for submodule in submodules {
            if submodule.checkout == SubmoduleCheckout::Declined {
                continue;
            }
            let shown = format!("{shown_as}{}", submodule.path);
            match nested.follow(&workspace, &submodule, &module_data) {
                Ok(SubmoduleFollow::Empty) => {}
                Ok(SubmoduleFollow::There {
                    module_data,
                    is_moved,
                }) => {
                    if is_moved {
                        done.moved.push((shown.clone(), submodule.commit.clone()));
                    }
                    pending.push((
                        workspace.join(&submodule.path),
                        format!("{shown}/"),
                        module_data,
                    ));
                }
                Ok(SubmoduleFollow::Left {
                    standing,
                    why,
                    by_hand,
                }) => done
                    .left
                    .push((shown, format!(", {standing}: {why}; {by_hand}"))),
                Err(e) => done.left.push((shown, format!(": {e:#}"))),
            }
        }
    }
    views.populated(member);
    done
}

/// One checkout whose submodules are being populated.
struct Level<'a> {
    workspace: &'a Path,
    /// Its path from the member's root, `/`-terminated unless it is the member.
    shown_as: String,
    module_data: &'a Path,
    /// The same checkout in the repository's other workspaces.
    sources: Vec<Source>,
}

impl Level<'_> {
    /// What it records, or nothing where that can't be read, which is noted in `done`.
    fn recorded(
        &self,
        nested: &dyn NestedCheckouts,
        done: &mut SubmodulePopulation,
    ) -> Vec<RecordedSubmodule> {
        nested.recorded(self.workspace).unwrap_or_else(|e| {
            let shown = self.shown_as.trim_end_matches('/');
            let shown = if shown.is_empty() { "." } else { shown };
            done.left.push(Unfilled {
                path: shown.to_owned(),
                why: format!("{e:#}"),
                by_hand: None,
            });
            Vec::new()
        })
    }

    fn unfilled(&self, vcs: &dyn Vcs, submodule: &RecordedSubmodule, why: String) -> Unfilled {
        let line = spelled_in(vcs, Action::FillNested("<path>"), self.workspace);
        Unfilled {
            path: format!("{}{}", self.shown_as, submodule.path),
            why,
            by_hand: Some(line.replace("<path>", &shell_word(&submodule.path))),
        }
    }
}

fn said_of(no: &NoCopy, submodule: &RecordedSubmodule) -> String {
    match no {
        NoCopy::NotLocal => format!(
            "commit {} is not in the canonical clone's copy of it",
            submodule.commit.short()
        ),
        NoCopy::RepositoryPresent { existing } => format!(
            "a repository for it already exists at {}",
            existing.display()
        ),
    }
}

/// Each submodule of the checkout at `member`, at any depth, that is to be there and has
/// nothing in its folder. `is_filled_next` leaves out what [`populate_submodules`] can
/// fill. The VCS is asked only where a folder is empty, and no remote ever.
pub(crate) fn unfilled_submodules(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    member: &Path,
    is_filled_next: bool,
) -> SubmodulePopulation {
    let mut done = SubmodulePopulation::default();
    if !has_empty_submodule(member) {
        return done;
    }
    let Ok(handle) = views.store_handle(vcs, member) else {
        return done;
    };
    let Some(nested) = handle.nested() else {
        return done;
    };
    let level = Level {
        workspace: member,
        shown_as: String::new(),
        module_data: handle.shared_dir(),
        sources: Vec::new(),
    };
    unfilled_level(vcs, nested, &level, is_filled_next, &mut done);
    done
}

fn unfilled_level(
    vcs: &dyn Vcs,
    nested: &dyn NestedCheckouts,
    level: &Level<'_>,
    is_filled_next: bool,
    done: &mut SubmodulePopulation,
) {
    if !has_empty_submodule(level.workspace) {
        return;
    }
    for submodule in level.recorded(nested, done) {
        if submodule.checkout == SubmoduleCheckout::Declined {
            continue;
        }
        let dest = level.workspace.join(&submodule.path);
        if !is_empty_or_absent(&dest) {
            let inner = Level {
                workspace: &dest,
                shown_as: format!("{}{}/", level.shown_as, submodule.path),
                module_data: &nested.copy_of(level.module_data, &submodule),
                sources: Vec::new(),
            };
            // One that is made already is not gone into to fill what is nested in it.
            unfilled_level(vcs, nested, &inner, false, done);
            continue;
        }
        let why = match nested.no_copy(level.workspace, &submodule, level.module_data) {
            Ok(None) if is_filled_next => continue,
            Ok(None) => "its folder is empty".to_owned(),
            Ok(Some(no)) => said_of(&no, &submodule),
            Err(e) => format!("{e:#}"),
        };
        done.left.push(level.unfilled(vcs, &submodule, why));
    }
}

/// Whether a folder that `.gitmodules` lists is empty, in `checkout` or in one nested in it.
fn has_empty_submodule(checkout: &Path) -> bool {
    let at = CanonicalPath::of(checkout);
    let listed = crate::workweave::listed_submodules(checkout);
    listed.iter().any(|path| {
        let inner = checkout.join(path);
        let lies = CanonicalPath::of(&inner);
        // `.gitmodules` can name any path, so only one further down is gone into.
        let is_below = lies != at && at.contains(&lies);
        is_empty_or_absent(&inner) || is_below && has_empty_submodule(&inner)
    })
}

fn populate_level(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    nested: &dyn NestedCheckouts,
    level: &Level<'_>,
    role: Role,
    fs: &dyn FilePrimitives,
    done: &mut SubmodulePopulation,
) {
    for submodule in level.recorded(nested, done) {
        let shown = format!("{}{}", level.shown_as, submodule.path);
        let dest = level.workspace.join(&submodule.path);
        if submodule.checkout == SubmoduleCheckout::Declined || !is_empty_or_absent(&dest) {
            continue;
        }
        let unfilled = |why: String| level.unfilled(vcs, &submodule, why);
        let mut placer = SharePlacer::new(
            role,
            submodule_sources(vcs, views, &level.sources, &submodule),
            fs,
            vcs.identity().updates_replace_files,
        );
        let (source, placed, hooks_no) = match nested.create(
            level.workspace,
            &submodule,
            NestedFrom::Local {
                module_data: level.module_data,
                placer: &mut placer,
            },
        ) {
            Ok(SubmoduleBirth::Born {
                source,
                placed,
                hooks_no,
            }) => (source, placed, hooks_no),
            Ok(SubmoduleBirth::Not(no)) => {
                done.left.push(unfilled(said_of(&no, &submodule)));
                continue;
            }
            Err(e) => {
                let _ = nested.discard(level.workspace, &submodule);
                done.left.push(unfilled(format!("{e:#}")));
                continue;
            }
        };
        let inner = Level {
            workspace: &dest,
            shown_as: format!("{shown}/"),
            module_data: &source,
            sources: submodule_sources(vcs, views, &level.sources, &submodule),
        };
        let placement = placed
            .as_ref()
            .map(|placed| placer.placement(placed))
            .unwrap_or_default();
        let filled = crate::settle::settle(vcs, &dest, role).map(|_| placement);
        views.populated(&dest);
        match filled {
            Ok(placement) => {
                if let Some(why) = hooks_no {
                    let call = HookCall::PostCheckout {
                        from: None,
                        to: submodule.commit.clone(),
                        by_rebase: false,
                    };
                    let at = CheckoutAt(dest.clone());
                    let by_hand = Act::hook(Hook { at, call }).by_hand;
                    let no =
                        format!("its post-checkout hook failed: {why}\nTo run it again: {by_hand}");
                    done.hooks_noes.push((shown.clone(), no));
                }
                done.populated.push((shown, placement));
                populate_level(vcs, views, nested, &inner, role, fs, done);
            }
            Err(e) => {
                let _ = nested.discard(level.workspace, &submodule);
                done.left.push(unfilled(format!("{e:#}")));
            }
        }
    }
}

/// What [`fetch_submodules`] did, one line per submodule at any depth, each
/// named by its path from the canonical clone's root.
#[derive(Debug, Default)]
pub(crate) struct SubmoduleFetch {
    /// Checked out in the canonical clone from upstream, nested ones with them.
    pub(crate) checked_out: Vec<String>,
    /// Given a recorded commit its copy lacked.
    pub(crate) fetched: Vec<String>,
    /// Still lacking a recorded commit, each once, with why.
    left: Vec<(String, String)>,
}

impl SubmoduleFetch {
    fn leaves(&mut self, path: String, why: String) {
        if !self.left.iter().any(|(left, _)| *left == path) {
            self.left.push((path, why));
        }
    }

    /// Why the submodule at `path` still lacks a commit, for whoever says more of it
    /// than that.
    pub(crate) fn take_why(&mut self, path: &str) -> Option<String> {
        let at = self.left.iter().position(|(left, _)| left == path)?;
        Some(self.left.remove(at).1)
    }

    /// One stderr line per submodule that got what it lacked, each opening with `prefix`
    /// and naming it under `member`.
    pub(crate) fn report_fetched(&self, prefix: &str, member: &RepoPath) {
        for path in &self.checked_out {
            eprintln!("{prefix}{member}/{path}: submodule checked out from upstream");
        }
        for path in &self.fetched {
            eprintln!("{prefix}{member}/{path}: submodule fetched");
        }
    }

    /// [`Self::report_fetched`], and a line for each that still lacks a commit.
    pub(crate) fn report(&self, prefix: &str, member: &RepoPath) {
        self.report_fetched(prefix, member);
        for (path, why) in &self.left {
            eprintln!("{prefix}warning: {member}/{path}: submodule not fetched: {why}");
        }
    }
}

/// Give the canonical clone at `canonical` the commits its checkouts record
/// for their submodules, at depth, from upstream: an empty submodule of its
/// own is checked out, with every one nested in it, and settled for `role`;
/// a copy it already holds is fetched into wherever a commit a checkout
/// records is missing. A submodule its configuration declines is left alone.
pub(crate) fn fetch_submodules(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    canonical: &Path,
    role: Role,
) -> SubmoduleFetch {
    let mut done = SubmoduleFetch::default();
    let Ok(handle) = views.store_handle(vcs, canonical) else {
        return done;
    };
    let Some(nested) = handle.nested() else {
        return done;
    };
    let mut recorders = vec![canonical.to_path_buf()];
    recorders.extend(
        views
            .store(vcs, canonical)
            .map(|view| view.checkout_dirs())
            .unwrap_or_default(),
    );
    recorders.retain(|r| records_submodules(r));
    if recorders.is_empty() {
        return done;
    }
    fetch_level(
        vcs, views, nested, canonical, "", &recorders, role, &mut done,
    );
    done
}

#[allow(clippy::too_many_arguments)]
fn fetch_level(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    nested: &dyn NestedCheckouts,
    workspace: &Path,
    shown_as: &str,
    recorders: &[PathBuf],
    role: Role,
    done: &mut SubmoduleFetch,
) {
    let Some(module_data) = views
        .store_handle(vcs, workspace)
        .ok()
        .map(|store| store.shared_dir().to_path_buf())
    else {
        return;
    };
    let own = if records_submodules(workspace) {
        nested.recorded(workspace)
    } else {
        Ok(Vec::new())
    };
    let own = match own {
        Ok(own) => own,
        Err(e) => {
            let shown = shown_as.trim_end_matches('/');
            let shown = if shown.is_empty() { "." } else { shown };
            done.leaves(shown.to_owned(), format!("{e:#}"));
            return;
        }
    };
    let wanted = |s: &RecordedSubmodule| s.checkout == SubmoduleCheckout::Wanted;
    for submodule in own.iter().filter(|s| wanted(s)) {
        let dest = workspace.join(&submodule.path);
        if !is_empty_or_absent(&dest) {
            continue;
        }
        let shown = format!("{shown_as}{}", submodule.path);
        let checked_out = nested
            .create(workspace, submodule, NestedFrom::Upstream)
            .map_err(anyhow::Error::from)
            .and_then(|_| settle_submodule_tree(vcs, views, nested, &dest, role));
        views.populated(&dest);
        match checked_out {
            Ok(()) => done.checked_out.push(shown),
            Err(e) => done.leaves(shown, format!("{e:#}")),
        }
    }
    let mut recorded: Vec<RecordedSubmodule> = recorders
        .iter()
        .flat_map(|r| nested.recorded(r).unwrap_or_default())
        .filter(|s| wanted(s))
        .collect();
    recorded.sort_by(|a, b| (&a.name, &a.commit).cmp(&(&b.name, &b.commit)));
    recorded.dedup_by(|a, b| a.name == b.name && a.commit == b.commit);
    for submodule in recorded {
        if nested.holds(&module_data, &submodule) {
            continue;
        }
        let shown = format!("{shown_as}{}", submodule.path);
        match nested.fetch(&module_data, &submodule) {
            Ok(true) if nested.holds(&module_data, &submodule) => done.fetched.push(shown),
            Ok(true) => done.leaves(
                shown,
                format!(
                    "commit {} is not on its upstream remote",
                    submodule.commit.short()
                ),
            ),
            Ok(false) => done.leaves(shown, "the canonical clone has no copy of it".to_owned()),
            Err(e) => done.leaves(shown, format!("{e:#}")),
        }
    }
    for submodule in own.iter().filter(|s| wanted(s)) {
        let dest = workspace.join(&submodule.path);
        if views.handle(vcs, &dest).is_ok() {
            fetch_level(
                vcs,
                views,
                nested,
                &dest,
                &format!("{shown_as}{}/", submodule.path),
                std::slice::from_ref(&dest),
                role,
                done,
            );
        }
    }
}

fn records_submodules(checkout: &Path) -> bool {
    checkout.join(".gitmodules").is_file()
}

/// [`crate::settle::settle`] a submodule checkout and every checkout nested
/// in it.
fn settle_submodule_tree(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    nested: &dyn NestedCheckouts,
    checkout: &Path,
    role: Role,
) -> anyhow::Result<()> {
    crate::settle::settle(vcs, checkout, role)?;
    for inner in nested.recorded(checkout)? {
        let dest = checkout.join(&inner.path);
        if views.handle(vcs, &dest).is_ok() {
            settle_submodule_tree(vcs, views, nested, &dest, role)?;
        }
    }
    Ok(())
}

/// The checkouts of `submodule` inside `parents`, those at its recorded
/// commit first.
fn submodule_sources(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    parents: &[Source],
    submodule: &RecordedSubmodule,
) -> Vec<Source> {
    let mut found: Vec<(bool, Source)> = parents
        .iter()
        .map(|parent| Source {
            path: parent.path.join(&submodule.path),
            reference: parent.reference,
        })
        .filter(|source| views.handle(vcs, &source.path).is_ok())
        .map(|source| {
            let elsewhere = views
                .head(vcs, &source.path)
                .map_or(true, |head| *head.id() != submodule.commit);
            (elsewhere, source)
        })
        .collect();
    found.sort_by_key(|(elsewhere, _)| *elsewhere);
    found.into_iter().map(|(_, source)| source).collect()
}

pub(crate) fn is_empty_or_absent(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(mut entries) => entries.next().is_none(),
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! File primitives a test can fail on demand.

    use super::*;
    use std::sync::Mutex;

    type BeforePlace = Box<dyn FnMut(&Path, &Path) + Send>;

    /// Clones by copying and links for real, unless scripted to fail for a
    /// source.
    #[derive(Default)]
    pub(crate) struct FakePrimitives {
        failures: Mutex<Vec<(PathBuf, Mode, io::ErrorKind)>>,
        before_place: Mutex<Option<BeforePlace>>,
        clones: Mutex<Vec<(PathBuf, PathBuf)>>,
        links: Mutex<Vec<(PathBuf, PathBuf)>>,
        attempts: Mutex<usize>,
    }

    impl FakePrimitives {
        /// Every clone from under `source` fails with `kind`.
        pub(crate) fn fail_from(&self, source: &Path, kind: io::ErrorKind) {
            self.failures
                .lock()
                .unwrap()
                .push((source.to_path_buf(), Mode::Reflink, kind));
        }

        /// Every link from under `source` fails with `kind`.
        #[cfg(unix)]
        pub(crate) fn fail_links_from(&self, source: &Path, kind: io::ErrorKind) {
            self.failures
                .lock()
                .unwrap()
                .push((source.to_path_buf(), Mode::Hardlink, kind));
        }

        /// Run `hook` with each clone's or link's `(from, to)` just before it
        /// is made.
        pub(crate) fn before_place(&self, hook: impl FnMut(&Path, &Path) + Send + 'static) {
            *self.before_place.lock().unwrap() = Some(Box::new(hook));
        }

        /// Every clone that succeeded, as `(from, to)`.
        pub(crate) fn clones(&self) -> Vec<(PathBuf, PathBuf)> {
            self.clones.lock().unwrap().clone()
        }

        /// Every link that succeeded, as `(from, to)`.
        #[cfg(unix)]
        pub(crate) fn links(&self) -> Vec<(PathBuf, PathBuf)> {
            self.links.lock().unwrap().clone()
        }

        /// How many clones were asked for, failed ones included.
        pub(crate) fn attempts(&self) -> usize {
            *self.attempts.lock().unwrap()
        }

        fn enter(&self, from: &Path, to: &Path, mode: Mode) -> io::Result<()> {
            if let Some((_, _, kind)) =
                self.failures.lock().unwrap().iter().find(|(source, m, _)| {
                    *m == mode && CanonicalPath::of(source).contains(&CanonicalPath::of(from))
                })
            {
                return Err(io::Error::from(*kind));
            }
            if to.symlink_metadata().is_ok() {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            if let Some(hook) = self.before_place.lock().unwrap().as_mut() {
                hook(from, to);
            }
            Ok(())
        }
    }

    impl FilePrimitives for FakePrimitives {
        fn reflink(&self, from: &Path, to: &Path) -> io::Result<()> {
            *self.attempts.lock().unwrap() += 1;
            self.enter(from, to, Mode::Reflink)?;
            std::fs::copy(from, to)?;
            self.clones
                .lock()
                .unwrap()
                .push((from.to_path_buf(), to.to_path_buf()));
            Ok(())
        }

        fn hardlink(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.enter(from, to, Mode::Hardlink)?;
            std::fs::hard_link(from, to)?;
            self.links
                .lock()
                .unwrap()
                .push((from.to_path_buf(), to.to_path_buf()));
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::FakePrimitives;
    use super::*;
    use crate::git::{git_command_in_test, git_vcs, under_both_line_endings, LineEndings};
    use crate::manifest::Manifest;
    use crate::path_spelling::resolve;
    use std::collections::BTreeSet;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = git_command_in_test()
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    const REPO: &str = "github/o/r";

    /// A primary whose one project lists [`REPO`], and that repo's canonical
    /// clone, whose own checkout is the primary's.
    struct Weave {
        tmp: tempfile::TempDir,
        root: PathBuf,
        store: PathBuf,
    }

    /// What the repository declares beyond its tracked `.gitattributes`: a
    /// `*.bin` or `*.sh` file checks out as committed under either
    /// [`LineEndings`], so it can be placed from another workspace under both.
    const DECLARED_UNCONVERTED: &str = "*.bin -text\n*.sh text eol=lf\n";

    /// Of `paths`, those a checkout under `endings` writes exactly as
    /// committed, which are the ones a copy elsewhere can be placed for.
    fn unconverted(endings: LineEndings, paths: &[&str]) -> Vec<String> {
        paths
            .iter()
            .filter(|p| {
                endings == LineEndings::Verbatim || p.ends_with(".bin") || p.ends_with(".sh")
            })
            .map(|p| (*p).to_owned())
            .collect()
    }

    impl Weave {
        fn with(endings: LineEndings, files: &[(&str, &str)]) -> Self {
            Self::listing(endings, files, Role::Owned)
        }

        /// A primary whose project gives [`REPO`] the role `role`, and whose
        /// checkouts write line endings as `endings` says.
        fn listing(endings: LineEndings, files: &[(&str, &str)], role: Role) -> Self {
            let tmp = crate::tempdir().unwrap();
            // git reports worktree paths resolved, so the fakes must key on the
            // same spelling (macOS temp dirs sit behind the /var symlink).
            let root = resolve(tmp.path()).unwrap();
            let primary = root.join("primary");
            let project = crate::workspace::project_dir(
                &primary,
                &crate::manifest::ProjectName::new("app").unwrap(),
            );
            std::fs::create_dir_all(&project).unwrap();
            std::fs::write(
                project.join(Manifest::FILE_NAME),
                format!(
                    "[repositories.\"{REPO}\"]\ntype = \"git\"\n\
                     url = \"https://example.com/{REPO}.git\"\nbranch = \"main\"\n\
                     role = \"{role}\"\n"
                ),
            )
            .unwrap();
            let store = primary.join(REPO);
            std::fs::create_dir_all(&store).unwrap();
            git(&store, &["init", "-q", "-b", "main"]);
            std::fs::write(store.join(".git/info/attributes"), DECLARED_UNCONVERTED).unwrap();
            endings.pin(&store);
            let w = Self { tmp, root, store };
            w.commit(files);
            w
        }

        fn commit(&self, files: &[(&str, &str)]) -> ResolvedRevisionId {
            for (path, body) in files {
                let at = self.store.join(path);
                std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                std::fs::write(at, body).unwrap();
            }
            git(&self.store, &["add", "."]);
            git(&self.store, &["commit", "-q", "-m", "c"]);
            self.head()
        }

        fn head(&self) -> ResolvedRevisionId {
            crate::views::Views::new()
                .head(&*git_vcs(), &self.store)
                .unwrap()
        }

        /// A workspace git checked out itself.
        fn seat(&self, name: &str, at: &ResolvedRevisionId) -> PathBuf {
            let dest = self.root.join(name);
            git(
                &self.store,
                &[
                    "worktree",
                    "add",
                    "-q",
                    "-b",
                    name,
                    dest.to_str().unwrap(),
                    at.id().as_str(),
                ],
            );
            dest
        }

        fn populate(
            &self,
            name: &str,
            at: &ResolvedRevisionId,
            fs: &dyn FilePrimitives,
        ) -> (PathBuf, FilePlacement) {
            self.populate_as(name, at, Role::Owned, fs)
        }

        fn populate_as(
            &self,
            name: &str,
            at: &ResolvedRevisionId,
            role: Role,
            fs: &dyn FilePrimitives,
        ) -> (PathBuf, FilePlacement) {
            let dest = self.root.join(name);
            let found = FoundBranch::named(self.store.join(".git"), name, at.clone());
            let populated = create_worktree_populated(
                git_vcs().as_ref(),
                &crate::views::Views::new(),
                &found,
                &dest,
                role,
                fs,
                None,
            );
            assert_eq!(populated.created.unwrap(), RefOrigin::Authored);
            (
                dest,
                populated.filled.unwrap().expect("git answers population"),
            )
        }
    }

    fn files_in(dir: &Path) -> Vec<String> {
        git(dir, &["ls-files"]).lines().map(str::to_owned).collect()
    }

    /// What git's own checkout writes at `path` in `workspace`, conversions
    /// included.
    fn checked_out_bytes(workspace: &Path, path: &str) -> Vec<u8> {
        let out = git_command_in_test()
            .args(["cat-file", "--filters", &format!("HEAD:{path}")])
            .current_dir(workspace)
            .output()
            .unwrap();
        assert!(out.status.success(), "cat-file --filters {path}");
        out.stdout
    }

    /// Every tracked file holds exactly what a checkout writes.
    fn assert_checked_out(dest: &Path) {
        let shareable: Vec<String> = crate::git::shareable_for_tests(dest)
            .into_iter()
            .map(|f| f.path)
            .collect();
        let holding = crate::git::holding_for_tests(dest, &shareable);
        assert_eq!(
            holding.len(),
            shareable.len(),
            "{shareable:?} vs {holding:?}"
        );
        for path in files_in(dest) {
            assert_eq!(
                std::fs::read(dest.join(&path)).unwrap(),
                checked_out_bytes(dest, &path),
                "{path} is not what git's checkout writes"
            );
        }
        assert_eq!(git(dest, &["status", "--porcelain"]), "");
    }

    /// The clones that placed a file, as `(source workspace, path)`; probes
    /// are left out.
    fn placements(fs: &FakePrimitives, candidates: &[&Path]) -> Vec<(PathBuf, String)> {
        fs.clones()
            .into_iter()
            .filter(|(_, to)| {
                !to.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".rwv-place-probe")
            })
            .map(|(from, _)| {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "the source is the candidate `from` is spelled under, for the strip below"
                )]
                let source = candidates
                    .iter()
                    .find(|c| from.starts_with(c))
                    .expect("a clone from a workspace the test made");
                (
                    source.to_path_buf(),
                    from.strip_prefix(source)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                )
            })
            .collect()
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    fn every_file_another_workspace_holds_is_cloned_and_the_rest_written(endings: LineEndings) {
        let w = Weave::with(
            endings,
            &[
                ("a.txt", "a\n"),
                ("dir/b.txt", "b\n"),
                ("c.bin", "c\n"),
                ("filtered.txt", "f\n"),
                (".gitattributes", "filtered.txt filter=upper\n"),
            ],
        );
        let at = w.head();
        let fs = FakePrimitives::default();

        let (dest, placement) = w.populate("seat", &at, &fs);

        let cloned: Vec<String> = placements(&fs, &[&w.store])
            .into_iter()
            .map(|(source, path)| {
                assert_eq!(source, w.store);
                path
            })
            .collect();
        let expected = unconverted(endings, &[".gitattributes", "a.txt", "c.bin", "dir/b.txt"]);
        assert_eq!(
            sorted(cloned),
            expected,
            "the filtered file, and a file the checkout converts, has no identity and must \
             be written by the backend"
        );
        assert_eq!(
            placement,
            FilePlacement {
                reflinked: expected.len(),
                hardlinked: 0,
                written: 5 - expected.len()
            }
        );
        assert_checked_out(&dest);
        assert!(
            std::fs::read_dir(&dest).unwrap().all(|e| !e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".rwv")),
            "a probe was left behind"
        );
    }

    fn a_filesystem_that_cannot_clone_leaves_every_file_to_the_backend(endings: LineEndings) {
        let w = Weave::with(endings, &[("a.txt", "a\n"), ("b.bin", "b\n")]);
        let at = w.head();
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store, io::ErrorKind::Unsupported);

        let (dest, placement) = w.populate("seat", &at, &fs);

        assert!(fs.clones().is_empty());
        assert_eq!(
            fs.attempts(),
            1,
            "a source that cannot clone costs one attempt, not one per file"
        );
        assert_eq!(
            placement,
            FilePlacement {
                reflinked: 0,
                hardlinked: 0,
                written: files_in(&dest).len()
            }
        );
        assert_checked_out(&dest);
    }

    fn a_source_whose_probe_fails_is_never_read(endings: LineEndings) {
        let w = Weave::with(
            endings,
            &[("a.txt", "a\n"), ("b.txt", "b\n"), ("c.bin", "c\n")],
        );
        let at = w.head();
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store, io::ErrorKind::PermissionDenied);

        let (dest, placement) = w.populate("seat", &at, &fs);

        assert_eq!(
            fs.attempts(),
            1,
            "a source whose probe fails is passed over before any of its files is tried"
        );
        assert_eq!(placement.reflinked, 0);
        assert_checked_out(&dest);
    }

    fn a_source_on_another_device_is_passed_over_for_one_that_can_clone(endings: LineEndings) {
        let w = Weave::with(endings, &[("a.txt", "a\n"), ("b.bin", "b\n")]);
        let at = w.head();
        let near = w.seat("near", &at);
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store, io::ErrorKind::CrossesDevices);

        let (dest, placement) = w.populate("seat", &at, &fs);

        let sources: BTreeSet<PathBuf> = placements(&fs, &[&w.store, &near])
            .into_iter()
            .map(|(source, _)| source)
            .collect();
        assert_eq!(sources, BTreeSet::from([near]));
        assert_eq!(
            placement.reflinked,
            unconverted(endings, &["a.txt", "b.bin"]).len()
        );
        assert_checked_out(&dest);
    }

    fn a_source_changed_mid_copy_ends_up_checked_out_again(endings: LineEndings) {
        let w = Weave::with(endings, &[("a.bin", "a\n"), ("b.txt", "b\n")]);
        let at = w.head();
        let fs = FakePrimitives::default();
        fs.before_place(|from, to| {
            let probe = to
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".rwv");
            if !probe && from.ends_with("a.bin") {
                std::fs::write(from, "changed under the clone\n").unwrap();
            }
        });

        let (dest, placement) = w.populate("seat", &at, &fs);

        assert_eq!(std::fs::read_to_string(dest.join("a.bin")).unwrap(), "a\n");
        let cloned = unconverted(endings, &["b.txt"]).len();
        assert_eq!(
            placement,
            FilePlacement {
                reflinked: cloned,
                hardlinked: 0,
                written: 2 - cloned
            }
        );
        assert_checked_out(&dest);
    }

    fn a_source_file_not_holding_its_recorded_content_is_never_cloned(endings: LineEndings) {
        let w = Weave::with(
            endings,
            &[("a.bin", "a\n"), ("b.txt", "b\n"), ("c.bin", "c\n")],
        );
        let at = w.head();
        std::fs::write(w.store.join("a.bin"), "a\r\n").unwrap();
        let fs = FakePrimitives::default();

        let (dest, placement) = w.populate("seat", &at, &fs);

        let cloned: Vec<String> = placements(&fs, &[&w.store])
            .into_iter()
            .map(|(_, path)| path)
            .collect();
        let expected = unconverted(endings, &["b.txt", "c.bin"]);
        assert_eq!(sorted(cloned), expected);
        assert_eq!(placement.reflinked, expected.len());
        assert_eq!(std::fs::read_to_string(dest.join("a.bin")).unwrap(), "a\n");
        assert_checked_out(&dest);
    }

    fn a_workspace_at_the_target_revision_covers_the_list_before_the_primary_is_asked(
        endings: LineEndings,
    ) {
        let w = Weave::with(endings, &[("a.bin", "old\n"), ("b.txt", "b\n")]);
        let target = w.commit(&[("a.bin", "new\n")]);
        let at_target = w.seat("at-target", &target);
        git(&w.store, &["checkout", "-q", "--detach", "HEAD~1"]);
        let fs = FakePrimitives::default();

        let (dest, placement) = w.populate("seat", &target, &fs);

        let sources: BTreeSet<PathBuf> = placements(&fs, &[&w.store, &at_target])
            .into_iter()
            .map(|(source, _)| source)
            .collect();
        assert_eq!(sources, BTreeSet::from([at_target]));
        assert_eq!(
            placement.reflinked,
            unconverted(endings, &["a.bin", "b.txt"]).len()
        );
        assert_checked_out(&dest);
    }

    #[cfg(unix)]
    fn an_executable_is_cloned_only_from_a_copy_with_its_executable_bit(endings: LineEndings) {
        use crate::vcs::TrackedFileKind;

        let w = Weave::with(endings, &[("run.sh", "#!/bin/sh\n")]);
        git(&w.store, &["update-index", "--chmod=+x", "run.sh"]);
        git(&w.store, &["commit", "-q", "-m", "x"]);
        let at = w.head();
        let checked_out = w.seat("checked-out", &at);
        let fs = FakePrimitives::default();

        let (dest, placement) = w.populate("seat", &at, &fs);

        assert_eq!(
            placements(&fs, &[&w.store, &checked_out]),
            vec![(checked_out, "run.sh".to_owned())],
            "the primary's copy lacks the executable bit the tree records"
        );
        let tracked = git_vcs().open(&dest).unwrap().tracked().unwrap();
        assert!(matches!(
            tracked.iter().find(|f| f.path == "run.sh").unwrap().kind,
            TrackedFileKind::File { executable: true }
        ));
        assert_eq!(placement.reflinked, 1);
        assert_checked_out(&dest);
    }

    #[cfg(unix)]
    fn a_source_recording_another_mode_for_the_same_content_is_not_cloned_from(
        endings: LineEndings,
    ) {
        let w = Weave::with(endings, &[("run.sh", "#!/bin/sh\n")]);
        let plain = w.head();
        git(&w.store, &["update-index", "--chmod=+x", "run.sh"]);
        git(&w.store, &["commit", "-q", "-m", "x"]);
        let executable = w.head();
        git(
            &w.store,
            &["checkout", "-q", "-f", "--detach", plain.id().as_str()],
        );
        let fs = FakePrimitives::default();

        let (dest, placement) = w.populate("seat", &executable, &fs);

        assert!(
            placements(&fs, &[&w.store]).is_empty(),
            "cloned a file the source records as not executable"
        );
        assert_eq!(placement.reflinked, 0);
        assert_checked_out(&dest);
    }

    /// Whether the filesystem under `dir` clones a file, read from what it
    /// accepts, so no filesystem falls outside a name list.
    fn able_to_clone(dir: &Path) -> bool {
        let from = dir.join(".clone-probe-from");
        let to = dir.join(".clone-probe-to");
        std::fs::write(&from, "x").unwrap();
        let clones = reflink_copy::reflink(&from, &to).is_ok();
        for leftover in [&from, &to] {
            let _ = std::fs::remove_file(leftover);
        }
        clones
    }

    fn this_filesystem_clones_exactly_where_it_can(endings: LineEndings) {
        let w = Weave::with(endings, &[("a.txt", "a\n"), ("dir/b.bin", "b\n")]);
        let at = w.head();

        let (dest, placement) = w.populate("seat", &at, &Filesystem);

        let tracked = files_in(&dest).len();
        let cloneable = unconverted(endings, &["a.txt", "dir/b.bin"]).len();
        match able_to_clone(w.tmp.path()) {
            true => assert_eq!(
                placement,
                FilePlacement {
                    reflinked: cloneable,
                    hardlinked: 0,
                    written: tracked - cloneable
                },
                "the filesystem clones, on {}",
                std::env::consts::OS
            ),
            false => assert_eq!(
                placement,
                FilePlacement {
                    reflinked: 0,
                    hardlinked: 0,
                    written: tracked
                }
            ),
        }
        assert_checked_out(&dest);
    }

    #[test]
    fn a_backend_that_places_no_file_reports_no_placement() {
        let fake = crate::vcs::testing::FakeVcs::new();
        let found = FoundBranch::named(
            PathBuf::from("/store"),
            "p--w",
            ResolvedRevisionId::from_canonical(
                crate::vcs::CommitId::parse(&"a".repeat(40)).unwrap(),
                None,
            ),
        );

        let populated = create_worktree_populated(
            &fake,
            &crate::views::Views::new(),
            &found,
            Path::new("/dest"),
            Role::Reference,
            &FakePrimitives::default(),
            None,
        );

        assert_eq!(populated.created.unwrap(), RefOrigin::Authored);
        assert!(populated.filled.unwrap().is_none());
        assert!(fake
            .calls()
            .contains(&crate::vcs::testing::VcsCall::CreatePlacedCheckout));
    }

    fn rewritten_files_are_shared_again_and_a_local_change_is_kept(endings: LineEndings) {
        let w = Weave::with(
            endings,
            &[
                ("a.bin", "a1\n"),
                ("c.bin", "c1\n"),
                ("d.txt", "d1\n"),
                ("b.txt", "b\n"),
            ],
        );
        let before = w.head();
        let after = w.commit(&[("a.bin", "a2\n"), ("c.bin", "c2\n"), ("d.txt", "d2\n")]);
        let member = w.seat("member", &before);
        git(
            &member,
            &["checkout", "-q", "--detach", after.id().as_str()],
        );
        std::fs::write(member.join("c.bin"), "edited here\n").unwrap();
        let changed = git_vcs()
            .open_store(&member)
            .unwrap()
            .history()
            .changed_paths(before.id(), after.id())
            .unwrap();
        let fs = FakePrimitives::default();

        let placement = reshare(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &member,
            Role::Owned,
            &changed,
            &fs,
        )
        .unwrap()
        .unwrap();

        let cloned: Vec<String> = placements(&fs, &[&w.store])
            .into_iter()
            .map(|(source, path)| {
                assert_eq!(source, w.store);
                path
            })
            .collect();
        let expected = unconverted(endings, &["a.bin", "d.txt"]);
        assert_eq!(sorted(cloned), expected);
        for path in ["a.bin", "d.txt"] {
            assert_eq!(
                std::fs::read(member.join(path)).unwrap(),
                checked_out_bytes(&member, path),
                "{path} is not what git's checkout writes"
            );
        }
        assert_eq!(
            std::fs::read_to_string(member.join("c.bin")).unwrap(),
            "edited here\n",
            "re-sharing replaced a file holding a local change"
        );
        assert_eq!(
            placement,
            FilePlacement {
                reflinked: expected.len(),
                hardlinked: 0,
                written: 3 - expected.len()
            }
        );
    }

    fn nothing_is_replaced_where_nothing_can_be_cloned(endings: LineEndings) {
        let w = Weave::with(endings, &[("a.bin", "a1\n")]);
        let before = w.head();
        let after = w.commit(&[("a.bin", "a2\n")]);
        let member = w.seat("member", &before);
        git(
            &member,
            &["checkout", "-q", "--detach", after.id().as_str()],
        );
        let identity_before = file_identity(&member.join("a.bin"));
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store, io::ErrorKind::Unsupported);

        let placement = reshare(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &member,
            Role::Owned,
            &["a.bin".to_owned()],
            &fs,
        )
        .unwrap()
        .unwrap();

        assert_eq!(placement.reflinked, 0);
        assert_eq!(file_identity(&member.join("a.bin")), identity_before);
    }

    fn a_file_whose_clone_fails_is_left_exactly_as_it_was(endings: LineEndings) {
        let w = Weave::with(endings, &[("a.bin", "a1\n"), ("b.bin", "b1\n")]);
        let before = w.head();
        let after = w.commit(&[("a.bin", "a2\n"), ("b.bin", "b2\n")]);
        let member = w.seat("member", &before);
        git(
            &member,
            &["checkout", "-q", "--detach", after.id().as_str()],
        );
        let b_before = file_identity(&member.join("b.bin"));
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store.join("b.bin"), io::ErrorKind::PermissionDenied);
        let changed = vec!["a.bin".to_owned(), "b.bin".to_owned()];

        let placement = reshare(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &member,
            Role::Owned,
            &changed,
            &fs,
        )
        .unwrap()
        .unwrap();

        assert_eq!(placement.reflinked, 1);
        assert_eq!(file_identity(&member.join("b.bin")), b_before);
        assert_eq!(
            std::fs::read_to_string(member.join("b.bin")).unwrap(),
            "b2\n"
        );
        assert_eq!(git(&member, &["status", "--porcelain"]), "");
    }

    #[test]
    fn a_file_may_be_linked_only_into_and_from_a_reference_member_on_a_declared_platform() {
        for role in [Role::Owned, Role::Reference] {
            for declared in [false, true] {
                for source_is_reference in [false, true] {
                    assert_eq!(
                        may_link(role, declared, source_is_reference),
                        role == Role::Reference && declared && source_is_reference,
                        "{role} target, declared {declared}, reference source {source_is_reference}"
                    );
                }
            }
        }
    }

    /// The paths, relative to `source`, every link that placed a file came
    /// from; probes are left out.
    #[cfg(unix)]
    fn linked_from(fs: &FakePrimitives, source: &Path) -> Vec<String> {
        fs.links()
            .into_iter()
            .filter(|(_, to)| {
                !to.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".rwv-place-probe")
            })
            .map(|(from, _)| {
                from.strip_prefix(source)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    /// Whether this backend links at all on this platform.
    #[cfg(unix)]
    fn declared() -> bool {
        git_vcs().identity().updates_replace_files
    }

    /// A primary whose reference member holds `files`, settled read-only.
    #[cfg(unix)]
    fn read_only_reference(endings: LineEndings, files: &[(&str, &str)]) -> Weave {
        let w = Weave::listing(endings, files, Role::Reference);
        crate::settle::settle(git_vcs().as_ref(), &w.store, Role::Reference).unwrap();
        w
    }

    #[cfg(unix)]
    fn mode_bits(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    }

    #[cfg(unix)]
    fn a_reference_file_no_clone_can_place_is_linked_to_a_read_only_reference_copy(
        endings: LineEndings,
    ) {
        let w = read_only_reference(endings, &[("a.txt", "a\n"), ("dir/b.bin", "b\n")]);
        let at = w.head();
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store, io::ErrorKind::Unsupported);

        let (dest, placement) = w.populate_as("seat", &at, Role::Reference, &fs);

        let tracked = files_in(&dest).len();
        let linkable = unconverted(endings, &["a.txt", "dir/b.bin"]);
        if declared() {
            assert_eq!(
                placement,
                FilePlacement {
                    reflinked: 0,
                    hardlinked: linkable.len(),
                    written: tracked - linkable.len()
                }
            );
            for path in linkable {
                assert_eq!(
                    file_identity(&dest.join(&path)),
                    file_identity(&w.store.join(&path)),
                    "{path} does not share the source's file"
                );
                assert_eq!(
                    mode_bits(&dest.join(&path)) & 0o222,
                    0,
                    "{path} is writable"
                );
            }
        } else {
            assert_eq!(
                placement.hardlinked,
                0,
                "linked on {}",
                std::env::consts::OS
            );
            assert!(linked_from(&fs, &w.store).is_empty());
        }
        assert_checked_out(&dest);
    }

    #[cfg(unix)]
    fn a_writable_source_file_is_never_linked(endings: LineEndings) {
        let w = read_only_reference(endings, &[("a.bin", "a\n"), ("b.bin", "b\n")]);
        let at = w.head();
        crate::settle::settle(git_vcs().as_ref(), &w.store, Role::Owned).unwrap();
        let read_only = w.store.join("b.bin");
        let meta = std::fs::metadata(&read_only).unwrap();
        let mut perms = meta.permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&read_only, perms).unwrap();
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store, io::ErrorKind::Unsupported);

        let (dest, placement) = w.populate_as("seat", &at, Role::Reference, &fs);

        let linked = linked_from(&fs, &w.store);
        assert!(
            !linked.contains(&"a.bin".to_owned()),
            "linked a writable file: {linked:?}"
        );
        if declared() {
            assert_eq!(linked, vec!["b.bin".to_owned()]);
            assert_eq!(placement.hardlinked, 1);
        }
        assert_checked_out(&dest);
    }

    #[cfg(unix)]
    fn a_read_only_reference_copy_is_linked_from_past_a_writable_one(endings: LineEndings) {
        let w = Weave::listing(endings, &[("a.bin", "a\n")], Role::Reference);
        let at = w.head();
        let other = w.root.join("other");
        let project = crate::workspace::project_dir(
            &other,
            &crate::manifest::ProjectName::new("app").unwrap(),
        );
        std::fs::create_dir_all(&project).unwrap();
        let primary_project = crate::workspace::project_dir(
            &w.root.join("primary"),
            &crate::manifest::ProjectName::new("app").unwrap(),
        );
        std::fs::copy(
            primary_project.join(Manifest::FILE_NAME),
            project.join(Manifest::FILE_NAME),
        )
        .unwrap();
        let copy = other.join(REPO);
        std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
        git(
            &w.store,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "copy",
                copy.to_str().unwrap(),
                at.id().as_str(),
            ],
        );
        crate::settle::settle(git_vcs().as_ref(), &copy, Role::Reference).unwrap();
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store, io::ErrorKind::Unsupported);
        fs.fail_from(&copy, io::ErrorKind::Unsupported);

        let (dest, placement) = w.populate_as("seat", &at, Role::Reference, &fs);

        let sources: Vec<PathBuf> = fs
            .links()
            .into_iter()
            .filter(|(_, to)| {
                !to.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(".rwv-place-probe")
            })
            .map(|(from, _)| from)
            .collect();
        if declared() {
            assert_eq!(sources, vec![copy.join("a.bin")]);
            assert_eq!(placement.hardlinked, 1);
        } else {
            assert!(sources.is_empty(), "linked on {}", std::env::consts::OS);
        }
        assert_checked_out(&dest);
    }

    #[cfg(unix)]
    fn a_member_that_is_not_reference_never_shares_a_file(endings: LineEndings) {
        let w = read_only_reference(endings, &[("a.bin", "a\n")]);
        let at = w.head();
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store, io::ErrorKind::Unsupported);

        let (dest, placement) = w.populate_as("seat", &at, Role::Owned, &fs);

        assert!(
            linked_from(&fs, &w.store).is_empty(),
            "linked into an owned member"
        );
        assert_eq!(placement.hardlinked, 0);
        assert_ne!(
            file_identity(&dest.join("a.bin")),
            file_identity(&w.store.join("a.bin"))
        );
        assert_checked_out(&dest);
    }

    #[cfg(unix)]
    fn a_source_not_checked_out_as_reference_is_never_linked_from(endings: LineEndings) {
        let w = Weave::listing(endings, &[("a.bin", "a\n")], Role::Owned);
        crate::settle::settle(git_vcs().as_ref(), &w.store, Role::Reference).unwrap();
        let at = w.head();
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store, io::ErrorKind::Unsupported);

        let (dest, placement) = w.populate_as("seat", &at, Role::Reference, &fs);

        assert!(
            linked_from(&fs, &w.store).is_empty(),
            "linked from a member its own project calls owned"
        );
        assert_eq!(placement.hardlinked, 0);
        assert_checked_out(&dest);
    }

    #[cfg(unix)]
    fn a_clone_is_preferred_to_a_link(endings: LineEndings) {
        let w = read_only_reference(endings, &[("a.bin", "a\n")]);
        let at = w.head();
        let fs = FakePrimitives::default();

        let (dest, placement) = w.populate_as("seat", &at, Role::Reference, &fs);

        assert_eq!(placement.reflinked, 1);
        assert_eq!(placement.hardlinked, 0);
        assert_ne!(
            file_identity(&dest.join("a.bin")),
            file_identity(&w.store.join("a.bin"))
        );
        assert_checked_out(&dest);
    }

    #[cfg(unix)]
    fn a_link_across_devices_leaves_the_file_to_the_backend(endings: LineEndings) {
        let w = read_only_reference(endings, &[("a.txt", "a\n"), ("b.bin", "b\n")]);
        let at = w.head();
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store, io::ErrorKind::Unsupported);
        fs.fail_links_from(&w.store, io::ErrorKind::CrossesDevices);

        let (dest, placement) = w.populate_as("seat", &at, Role::Reference, &fs);

        assert_eq!(placement.hardlinked, 0);
        assert_eq!(placement.written, files_in(&dest).len());
        assert_checked_out(&dest);
    }

    #[cfg(unix)]
    fn a_source_made_writable_as_it_is_linked_is_not_left_sharing(endings: LineEndings) {
        use std::os::unix::fs::PermissionsExt;
        let w = read_only_reference(endings, &[("a.bin", "a\n")]);
        let at = w.head();
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store, io::ErrorKind::Unsupported);
        fs.before_place(|from, to| {
            let probe = to
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".rwv");
            if !probe {
                std::fs::set_permissions(from, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
        });

        let (dest, placement) = w.populate_as("seat", &at, Role::Reference, &fs);

        assert_eq!(placement.hardlinked, 0);
        assert_ne!(
            file_identity(&dest.join("a.bin")),
            file_identity(&w.store.join("a.bin")),
            "a file that gained write bits was left with two names"
        );
        assert_checked_out(&dest);
    }

    #[cfg(unix)]
    fn a_reference_member_moved_shares_its_rewritten_files_by_link(endings: LineEndings) {
        let w = Weave::listing(
            endings,
            &[("a.bin", "a1\n"), ("b.txt", "b\n")],
            Role::Reference,
        );
        let before = w.head();
        let after = w.commit(&[("a.bin", "a2\n")]);
        crate::settle::settle(git_vcs().as_ref(), &w.store, Role::Reference).unwrap();
        let member = w.seat("member", &before);
        git(
            &member,
            &["checkout", "-q", "--detach", after.id().as_str()],
        );
        let fs = FakePrimitives::default();
        fs.fail_from(&w.store, io::ErrorKind::Unsupported);

        let placement = reshare(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            &member,
            Role::Reference,
            &["a.bin".to_owned()],
            &fs,
        )
        .unwrap()
        .unwrap();

        if declared() {
            assert_eq!(placement.hardlinked, 1);
            assert_eq!(
                file_identity(&member.join("a.bin")),
                file_identity(&w.store.join("a.bin"))
            );
        } else {
            assert_eq!(placement.hardlinked, 0);
        }
        assert_eq!(
            std::fs::read_to_string(member.join("a.bin")).unwrap(),
            "a2\n"
        );
        assert_eq!(git(&member, &["status", "--porcelain"]), "");
    }

    #[cfg(unix)]
    fn file_identity(path: &Path) -> (u64, u64) {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).unwrap();
        (meta.dev(), meta.ino())
    }

    /// Without a stable file identity on Windows, a replacement shows as a
    /// newer modification time.
    #[cfg(windows)]
    fn file_identity(path: &Path) -> std::time::SystemTime {
        std::fs::metadata(path).unwrap().modified().unwrap()
    }

    under_both_line_endings!(
        every_file_another_workspace_holds_is_cloned_and_the_rest_written,
        a_filesystem_that_cannot_clone_leaves_every_file_to_the_backend,
        a_source_whose_probe_fails_is_never_read,
        a_source_on_another_device_is_passed_over_for_one_that_can_clone,
        a_source_changed_mid_copy_ends_up_checked_out_again,
        a_source_file_not_holding_its_recorded_content_is_never_cloned,
        a_workspace_at_the_target_revision_covers_the_list_before_the_primary_is_asked,
        #[cfg(unix)]
        an_executable_is_cloned_only_from_a_copy_with_its_executable_bit,
        #[cfg(unix)]
        a_source_recording_another_mode_for_the_same_content_is_not_cloned_from,
        this_filesystem_clones_exactly_where_it_can,
        rewritten_files_are_shared_again_and_a_local_change_is_kept,
        nothing_is_replaced_where_nothing_can_be_cloned,
        a_file_whose_clone_fails_is_left_exactly_as_it_was,
        #[cfg(unix)]
        a_reference_file_no_clone_can_place_is_linked_to_a_read_only_reference_copy,
        #[cfg(unix)]
        a_writable_source_file_is_never_linked,
        #[cfg(unix)]
        a_read_only_reference_copy_is_linked_from_past_a_writable_one,
        #[cfg(unix)]
        a_member_that_is_not_reference_never_shares_a_file,
        #[cfg(unix)]
        a_source_not_checked_out_as_reference_is_never_linked_from,
        #[cfg(unix)]
        a_clone_is_preferred_to_a_link,
        #[cfg(unix)]
        a_link_across_devices_leaves_the_file_to_the_backend,
        #[cfg(unix)]
        a_source_made_writable_as_it_is_linked_is_not_left_sharing,
        #[cfg(unix)]
        a_reference_member_moved_shares_its_rewritten_files_by_link,
    );
}
