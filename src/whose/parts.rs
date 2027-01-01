//! The files rwv writes in one project: which part of each is its own, what it
//! wrote there last, and what it would write now.

use super::change::{CheckoutAt, PathAt, Region, RegionAt};
use super::facts::{
    Digest, Integration, LastWrote, Parts, Staged, Text, TextKind, Versions, WouldWrite, Written,
};
use crate::integration::{
    self, is_enabled, IntegrationContext, IntegrationContextBase, Issue, OwnedPath, SurfacedAuthor,
    SurfacedFile, SurfacedSource,
};
use crate::integration_runner::missing_members;
use crate::manifest::{IntegrationConfig, LockFile, Manifest, ProjectName, RepoPath};
use crate::member_files::{MemberFiles, OnDisk, ReadsFiles};
use crate::owned_state::{own_texts, PinSetBy};
use crate::path_spelling::native_relative;
use crate::repin::{self, Repin};
use crate::tree_path::TreePath;
use crate::vcs::{CommitId, Recorded, SetBy, Vcs, VcsError};
use crate::workspace::{project_dir, WorkspaceSession};
use anyhow::Context;
use serde_json::Value;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

/// The region of the line that names rwv's own merge of the lock.
const LOCK_MERGE: &str = "lock-merge";

/// The files of `project` in one weave, while a run takes its manifest from
/// `was` to `will_be`.
pub struct ProjectFiles<'a> {
    vcs: &'a dyn Vcs,
    session: &'a WorkspaceSession,
    project: &'a ProjectName,
    at: CheckoutAt,
    was: &'a Manifest,
    will_be: &'a Manifest,
    integrations: Vec<Box<dyn integration::Integration>>,
    members: &'a dyn ReadsFiles,
    shared: OnceCell<BTreeMap<String, usize>>,
    seeds: RefCell<HashMap<(usize, String), Option<Content>>>,
    lock_in_history: OnceCell<Result<(Recorded, SetBy), String>>,
}

/// What the settings of this host make of the project's files.
#[derive(Default)]
pub(crate) struct Fitted {
    pub(crate) texts: BTreeMap<String, Option<Vec<u8>>>,
    pub(crate) told: Vec<String>,
    /// Each integration that could not, and why.
    pub(crate) failed: Vec<(String, anyhow::Error)>,
}

/// A text with rwv's parts taken out of it.
struct Pieces {
    rwvs: BTreeMap<Region, Vec<u8>>,
    rest: Option<Vec<u8>>,
}

impl Pieces {
    fn of_a_persons(text: &[u8]) -> Self {
        Self {
            rwvs: BTreeMap::new(),
            rest: Some(text.to_vec()),
        }
    }
}

impl<'a> ProjectFiles<'a> {
    pub fn new(
        vcs: &'a dyn Vcs,
        session: &'a WorkspaceSession,
        project: &'a ProjectName,
        was: &'a Manifest,
        will_be: &'a Manifest,
    ) -> Self {
        Self {
            vcs,
            session,
            project,
            at: CheckoutAt(project_dir(session.root(), project)),
            was,
            will_be,
            integrations: crate::integrations::builtin_integrations(),
            members: &OnDisk,
            shared: OnceCell::new(),
            seeds: RefCell::default(),
            lock_in_history: OnceCell::new(),
        }
    }

    /// The same, with the members' files as `members` has them.
    pub(crate) fn reading(self, members: &'a dyn ReadsFiles) -> Self {
        Self { members, ..self }
    }

    /// The same, where the project's files hold `texts`: one that isn't there yet may
    /// be one that an integration has a part of.
    pub(super) fn once_they_hold(
        &self,
        texts: &BTreeMap<String, Option<Vec<u8>>>,
    ) -> anyhow::Result<Self> {
        let folder = folder_of(texts.iter().map(|(path, text)| (path, text.as_deref())))?;
        let then = Self::new(self.vcs, self.session, self.project, self.was, self.will_be);
        let then = then.reading(self.members);
        let shared = OnceCell::from(then.shared_in(Some(folder.path())));
        Ok(Self { shared, ..then })
    }

    /// The members' files as they stand, whatever a plan read of them.
    pub(crate) fn on_the_disk(&self) -> MemberFiles<'a> {
        self.session.member_files(&OnDisk)
    }

    /// The versions of a file with rwv's parts told from the person's, where it
    /// has any and they can be told. What is committed is that of `files_at`,
    /// where the files stand at that instead.
    pub fn parts(
        &self,
        path: &str,
        of: &Parts<Versions>,
        files_at: Option<&CommitId>,
    ) -> anyhow::Result<Parts<Versions>> {
        let Parts::Whole(whole) = of else {
            return Ok(of.clone());
        };
        let is_plain = |kind: &TextKind| matches!(kind, TextKind::File | TextKind::Program);
        let staged = match &whole.staged {
            Staged::Nothing => None,
            Staged::Text(text) => Some(text),
            Staged::Unsettled => return Ok(of.clone()),
        };
        let kinds = [whole.committed.as_ref(), staged, whole.file.as_ref()]
            .map(|text| text.map(|text| text.kind));
        if !kinds.iter().flatten().all(is_plain) || !self.is_shared(path) {
            return Ok(of.clone());
        }
        let Recorded {
            committed, next, ..
        } = self.vcs.untouched().recorded(&self.at, path, files_at)?;
        let file = self.on_disk(path)?;
        let mut pieces = Vec::new();
        let contents = [committed, next, file];
        for (kind, content) in kinds.into_iter().zip(&contents) {
            match self.pieces(path, content.as_deref())? {
                Some(read) => pieces.push((kind, read)),
                None if path == LockFile::FILE_NAME => {
                    return Ok(Parts::Whole(with_marks_told(whole, contents)))
                }
                None => return Ok(of.clone()),
            }
        }
        let mut regions: BTreeSet<Region> = pieces
            .iter()
            .flat_map(|(_, pieces)| pieces.rwvs.keys().cloned())
            .collect();
        regions.extend(self.region_to_come(path));
        if regions.is_empty() {
            return Ok(of.clone());
        }
        let versions = |part: &dyn Fn(&Pieces) -> Option<&Vec<u8>>, is_rest: bool| {
            let mut texts = pieces.iter().map(|(kind, pieces)| {
                part(pieces).map(|content| Text {
                    kind: kind.filter(|_| is_rest).unwrap_or(TextKind::File),
                    digest: Digest::of(content),
                })
            });
            let mut next = || texts.next().flatten();
            Versions {
                committed: next(),
                staged: next().map_or(Staged::Nothing, Staged::Text),
                file: next(),
            }
        };
        let rwvs: BTreeMap<Region, Versions> = regions
            .into_iter()
            .map(|region| {
                let of_region = versions(&|pieces: &Pieces| pieces.rwvs.get(&region), false);
                (region, of_region)
            })
            .collect();
        let rest = versions(&|pieces: &Pieces| pieces.rest.as_ref(), true);
        // What differs is in no part of it: how it is laid out, or its mode.
        if rwvs.values().chain([&rest]).all(Versions::is_as_committed) {
            return Ok(of.clone());
        }
        Ok(Parts::Split { rwvs, rest })
    }

    pub(crate) fn on_disk(&self, path: &str) -> anyhow::Result<Option<Vec<u8>>> {
        read_in(&self.at.0, path)
    }

    /// Whether rwv writes a part of this file and a person the rest.
    fn is_shared(&self, path: &str) -> bool {
        path == LockFile::FILE_NAME
            || self.lock_merge(path).is_some()
            || self.shared_files().contains_key(path)
    }

    /// The line of rwv's in this file, where it is the one that declares how
    /// the lock is merged.
    fn lock_merge(&self, path: &str) -> Option<String> {
        let declaration = self
            .vcs
            .project_store()?
            .merge_driver()?
            .declared_in(None)?;
        (declaration.file == native_relative(path)).then_some(declaration.text)
    }

    /// The files an integration has a part of, or would write one into, each
    /// with the integration.
    fn shared_files(&self) -> &BTreeMap<String, usize> {
        self.shared.get_or_init(|| self.shared_in(None))
    }

    /// [`Self::shared_files`], where the integrations look for them in `instead`.
    fn shared_in(&self, instead: Option<&Path>) -> BTreeMap<String, usize> {
        let mut shared = BTreeMap::new();
        for (n, integration) in self.integrations.iter().enumerate() {
            self.in_context(n, self.will_be, instead, |ctx| {
                let owned = integration.owned_paths_on_disk(ctx).into_iter();
                shared.extend(owned.filter_map(|path| match path {
                    OwnedPath::MarkedRegion(name) => Some((name, n)),
                    OwnedPath::WholeFile(_) => None,
                }));
                let whole = names(integration.generated_files(ctx));
                let written = names(integration.managed_files(ctx)).into_iter();
                shared.extend(written.filter(|name| !whole.contains(name)).map(|f| (f, n)));
            });
        }
        shared
    }

    /// Run `f` with what an integration is given: the weave as it stands, and
    /// `instead` as the folder it writes into.
    fn in_context<T>(
        &self,
        integration: usize,
        manifest: &Manifest,
        instead: Option<&Path>,
        f: impl FnOnce(&IntegrationContext) -> T,
    ) -> T {
        self.in_context_telling(integration, manifest, instead, &RefCell::default(), f)
    }

    /// [`Self::in_context`], with what is to be said put into `told`.
    fn in_context_telling<T>(
        &self,
        integration: usize,
        manifest: &Manifest,
        instead: Option<&Path>,
        told: &RefCell<Vec<String>>,
        f: impl FnOnce(&IntegrationContext) -> T,
    ) -> T {
        let looked_up_as_asked = HashMap::new();
        let base = IntegrationContextBase::new(
            self.session,
            self.project,
            &looked_up_as_asked,
            manifest.workweave.as_ref(),
        );
        let base = base.rehearsed_in(instead.unwrap_or(&self.at.0));
        let base = base.telling(told).reading(self.members);
        let config = config_of(manifest, self.integrations[integration].as_ref());
        f(&base.build_context(&config, manifest))
    }

    /// What an integration makes of `path` where it holds `standing`, looked at
    /// in a folder of its own.
    fn rehearsed(
        &self,
        integration: usize,
        path: &str,
        standing: Option<&[u8]>,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let folder = folder_with(path, standing)?;
        let issues = self.in_context(integration, self.will_be, Some(folder.path()), |ctx| {
            self.integrations[integration].activate(ctx)
        })?;
        if let Some(issue) = issues.first() {
            return Err(crate::untokened!(IntegrationChannel, "{}", issue.message));
        }
        read_in(folder.path(), path)
    }

    /// `texts`, the project's files as some version has them, with what the
    /// integrations write into them for the manifest the run comes to: nothing,
    /// while a member's folder is missing and would be left out.
    pub(crate) fn written_into(
        &self,
        texts: &BTreeMap<String, Option<Vec<u8>>>,
    ) -> anyhow::Result<BTreeMap<String, Option<Vec<u8>>>> {
        let standing = texts.iter().map(|(path, text)| (path, text.as_deref()));
        let folder = folder_of(standing)?;
        let members = self.will_be.iter_entries();
        let is_whole = missing_members(self.on_the_disk(), members).is_empty();
        for (n, integration) in self.integrations.iter().enumerate() {
            let issues = match self.integration_state(n) {
                None => continue,
                Some(Integration::GoesOffInThisRun) => {
                    integration.deactivate(folder.path())?;
                    continue;
                }
                Some(_) if !is_whole => continue,
                Some(_) => self.in_context(n, self.will_be, Some(folder.path()), |ctx| {
                    integration.activate(ctx)
                })?,
            };
            if let Some(issue) = issues.first() {
                return Err(crate::untokened!(IntegrationChannel, "{}", issue.message));
            }
        }
        let written = texts.keys();
        written
            .map(|path| Ok((path.clone(), read_in(folder.path(), path)?)))
            .collect()
    }

    /// `text` of the file at `path` without the part that `integration` marked as its
    /// own, `None` where nothing is left of it.
    pub(crate) fn without_part_of(
        &self,
        integration: &str,
        path: &str,
        text: &[u8],
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let mut own = self.integrations.iter();
        let n = own.position(|own| own.name() == integration);
        let stripped = n.map(|n| self.stripped(n, path, text)).transpose()?;
        Ok(match stripped.flatten() {
            Some(rest) => rest,
            None => Some(text.to_vec()),
        })
    }

    /// `texts` as [`Self::written_into`] has them, brought to this host's answer
    /// alone, and what is to be said of it.
    pub(crate) fn fitted_to_host(
        &self,
        texts: &BTreeMap<String, Option<Vec<u8>>>,
    ) -> anyhow::Result<Fitted> {
        let standing = texts.iter().map(|(path, text)| (path, text.as_deref()));
        let folder = folder_of(standing)?;
        let told = RefCell::default();
        let mut fitted = Fitted::default();
        for (n, integration) in self.integrations.iter().enumerate() {
            if !self.is_on(integration.name()) {
                continue;
            }
            let instead = Some(folder.path());
            let fits = self.in_context_telling(n, self.will_be, instead, &told, |ctx| {
                integration.fit_to_host(ctx)
            });
            if let Err(why) = fits {
                let why = why.context("fitting to this host failed");
                fitted.failed.push((integration.name().to_owned(), why));
            }
        }
        for path in texts.keys() {
            let text = read_in(folder.path(), path)?;
            fitted.texts.insert(path.clone(), text);
        }
        fitted.told = told.into_inner();
        Ok(fitted)
    }

    /// The files the integrations write before the run or after it, whole or a
    /// part of each, with where that write lands.
    pub(crate) fn authored(&self) -> BTreeMap<String, SurfacedSource> {
        let mut authored = BTreeMap::new();
        for (n, integration) in self.integrations.iter().enumerate() {
            let integration = integration.as_ref();
            for manifest in [self.was, self.will_be] {
                if is_enabled(integration, &config_of(manifest, integration)) {
                    authored.extend(self.authored_by(n, manifest, None));
                }
            }
        }
        authored
    }

    fn authored_by(
        &self,
        integration: usize,
        manifest: &Manifest,
        instead: Option<&Path>,
    ) -> BTreeMap<String, SurfacedSource> {
        self.in_context(integration, manifest, instead, |ctx| {
            let integration = &self.integrations[integration];
            let generated = integration.generated_files(ctx).into_iter();
            no_persons(generated.chain(integration.managed_files(ctx)))
        })
    }

    /// The files the integrations' tools write whole, each with the integration.
    pub(crate) fn by_tools(&self) -> BTreeMap<String, &str> {
        let mut by_tools = BTreeMap::new();
        for (n, integration) in self.integrations.iter().enumerate() {
            for manifest in [self.was, self.will_be] {
                let config = config_of(manifest, integration.as_ref());
                if integration.has_install_hook() && is_enabled(integration.as_ref(), &config) {
                    let written = self.in_context(n, manifest, None, |ctx| {
                        names(integration.generated_files(ctx))
                    });
                    by_tools.extend(written.into_iter().map(|path| (path, integration.name())));
                }
            }
        }
        by_tools
    }

    /// The files rwv itself writes before the run or after it, whole or a part
    /// of each.
    pub(crate) fn by_rwv(&self) -> BTreeSet<String> {
        let by_tools = self.by_tools();
        let authored = self.authored().into_iter();
        let own = authored.filter(|(path, source)| {
            *source == SurfacedSource::WrittenAtSource && !by_tools.contains_key(path)
        });
        own.map(|(path, _)| path).collect()
    }

    /// What `ask` answers of each integration that the manifest to be has on,
    /// where the project's files hold `texts`.
    pub(crate) fn asked_where_files_hold<T>(
        &self,
        texts: &BTreeMap<String, Option<Vec<u8>>>,
        ask: &dyn Fn(&dyn integration::Integration, &IntegrationContext) -> T,
    ) -> anyhow::Result<Vec<T>> {
        let folder = folder_of(texts.iter().map(|(path, text)| (path, text.as_deref())))?;
        let all = self.integrations.iter().enumerate();
        let on = all.filter(|(_, own)| self.is_on(own.name()));
        Ok(on
            .map(|(n, own)| {
                self.in_context(n, self.will_be, Some(folder.path()), |ctx| {
                    ask(own.as_ref(), ctx)
                })
            })
            .collect())
    }

    /// The files that each weave makes for itself, which no commit has.
    pub(crate) fn per_weave(&self) -> BTreeSet<String> {
        self.per_weave_in(&self.at.0)
    }

    /// Whether `path` is one of [`Self::per_weave`] where it holds `text`, and
    /// not a person's own.
    pub(crate) fn is_per_weave_with(&self, path: &str, text: &[u8]) -> anyhow::Result<bool> {
        let folder = folder_with(path, Some(text))?;
        Ok(self.per_weave_in(folder.path()).contains(path))
    }

    fn per_weave_in(&self, folder: &Path) -> BTreeSet<String> {
        let all = self.integrations.iter().enumerate();
        let on = all.filter(|(_, own)| {
            let config = config_of(self.will_be, own.as_ref());
            is_enabled(own.as_ref(), &config)
        });
        on.flat_map(|(n, own)| {
            self.in_context(n, self.will_be, Some(folder), |ctx| {
                own.per_weave_files(ctx)
            })
        })
        .collect()
    }

    /// What the integration that makes `path` is given of the manifest to be,
    /// where one does.
    pub(crate) fn given_for(&self, path: &str) -> Option<String> {
        let makes_it = |n: &usize| {
            let integration = self.integrations[*n].as_ref();
            is_enabled(integration, &config_of(self.will_be, integration))
                && self.authored_by(*n, self.will_be, None).contains_key(path)
        };
        let n = (0..self.integrations.len()).find(makes_it)?;
        Some(self.in_context(n, self.will_be, None, |ctx| ctx.given()))
    }

    /// The files that `integration` writes for its tool to read, before the run or
    /// after it, each with whether every weave makes its own.
    pub(crate) fn read_by_the_tool_of(&self, integration: &str) -> BTreeMap<String, bool> {
        let by_tools = self.by_tools();
        let mut own = self.integrations.iter();
        let Some(n) = own.position(|own| own.name() == integration) else {
            return BTreeMap::new();
        };
        let mut read = BTreeMap::new();
        for manifest in [self.was, self.will_be] {
            let written = self.authored_by(n, manifest, None).into_keys();
            read.extend(written.map(|path| (path, false)));
            let own = self.in_context(n, manifest, None, |ctx| {
                self.integrations[n].per_weave_files(ctx)
            });
            read.extend(own.into_iter().map(|path| (path, true)));
        }
        read.retain(|path, _| !by_tools.contains_key(path));
        read
    }

    /// Whether the manifest to be has `integration` on.
    pub(crate) fn is_on(&self, integration: &str) -> bool {
        let mut own = self.integrations.iter();
        let own = own.find(|own| own.name() == integration);
        own.is_some_and(|own| is_enabled(own.as_ref(), &config_of(self.will_be, own.as_ref())))
    }

    /// Whether `integration` is on before the run and off after it.
    pub(crate) fn goes_off(&self, integration: &str) -> bool {
        let mut own = self.integrations.iter();
        let n = own.position(|own| own.name() == integration);
        n.and_then(|n| self.integration_state(n)) == Some(Integration::GoesOffInThisRun)
    }

    pub(crate) fn installs(&self, integration: &str) -> bool {
        let config = self.will_be.integrations.get(integration);
        config.is_none_or(IntegrationConfig::installs)
    }

    pub(super) fn stands(&self, path: &str) -> bool {
        let at = self.at.0.join(native_relative(path));
        at.symlink_metadata().is_ok()
    }

    /// The setting that keeps `integration` from having its tool make a new
    /// lock file, as its table has it.
    pub(crate) fn keeps_tool_from_lock(&self, integration: &str) -> Option<&'static str> {
        let config = self.will_be.integrations.get(integration)?;
        if !config.installs() {
            return Some("install = false");
        }
        let settings = config.settings::<toml::Table>().unwrap_or_default();
        let is_locked = settings.get("locked").and_then(toml::Value::as_bool);
        (is_locked == Some(true)).then_some("locked = true")
    }

    /// The files `integration` shares with a person and a commit can have: none that
    /// each weave makes for itself.
    pub(crate) fn shared_by<'b>(&'b self, integration: &'b str) -> impl Iterator<Item = &'b str> {
        let each_weaves = self.per_weave();
        let shared = self.shared_files().iter();
        let shared = shared.filter(move |(_, &n)| self.integrations[n].name() == integration);
        let shared = shared.map(|(path, _)| path.as_str());
        shared.filter(move |path| !each_weaves.contains(*path))
    }

    /// Write what `act` has the integration write, but for the files `left`,
    /// which stay as they stand.
    pub(crate) fn write_beside(
        &self,
        left: &BTreeSet<&str>,
        integration: &dyn integration::Integration,
        act: &dyn Fn(&IntegrationContext) -> anyhow::Result<Vec<Issue>>,
    ) -> anyhow::Result<Vec<Issue>> {
        let mut own = self.integrations.iter();
        let Some(n) = own.position(|own| own.name() == integration.name()) else {
            return Ok(Vec::new());
        };
        let mut stands = BTreeMap::new();
        for path in self.authored_by(n, self.will_be, None).into_keys() {
            let text = self.on_disk(&path)?;
            stands.insert(path, text);
        }
        let texts = stands.iter().map(|(path, text)| (path, text.as_deref()));
        let folder = folder_of(texts)?;
        let issues = self.in_context(n, self.will_be, Some(folder.path()), act)?;
        if !issues.is_empty() {
            return Ok(issues);
        }
        let then = self.authored_by(n, self.will_be, Some(folder.path()));
        let mut paths: BTreeSet<String> = then.into_keys().chain(stands.keys().cloned()).collect();
        paths.retain(|path| !left.contains(path.as_str()));
        for path in paths {
            let (was, now) = (
                stands.remove(&path).flatten(),
                read_in(folder.path(), &path)?,
            );
            let full = self.at.0.join(native_relative(&path));
            let above = full.parent().unwrap_or(&self.at.0);
            if now == was || [above, full.as_path()].iter().any(|at| at.is_symlink()) {
                continue;
            }
            match now {
                Some(text) => {
                    std::fs::create_dir_all(above).and_then(|()| std::fs::write(&full, text))
                }
                None => std::fs::remove_file(&full),
            }
            .with_context(|| format!("failed to write {}", full.display()))?;
        }
        Ok(issues)
    }

    /// A file as it stands, as its integration would write it, and as it is
    /// committed.
    pub(super) fn texts_of(&self, path: &str) -> anyhow::Result<[Option<String>; 3]> {
        let stands = self.on_disk(path)?;
        let writer = self.shared_files().get(path).copied();
        let would = match writer.filter(|n| self.integration_state(*n).is_some()) {
            Some(n) => self.rehearsed(n, path, stands.as_deref())?,
            None => None,
        };
        let committed = self.vcs.untouched().recorded(&self.at, path, None);
        let committed = committed.ok().and_then(|recorded| recorded.committed);
        Ok([stands, would, committed].map(|text| String::from_utf8(text?).ok()))
    }

    pub(super) fn members(&self) -> impl Iterator<Item = &RepoPath> {
        self.will_be.iter_repo_paths()
    }

    /// Whether what rwv writes in `path` is the same in both texts: its part of
    /// a file it shares, or the whole of another.
    pub(crate) fn is_same_part(
        &self,
        path: &str,
        one: Option<&[u8]>,
        other: Option<&[u8]>,
    ) -> anyhow::Result<bool> {
        if one == other {
            return Ok(true);
        }
        if !self.shared_files().contains_key(path) {
            return Ok(false);
        }
        let parts = (self.pieces(path, one)?, self.pieces(path, other)?);
        Ok(matches!(parts, (Some(one), Some(other)) if one.rwvs == other.rwvs))
    }

    /// Whether the committed text of a file has a part marked as rwv's.
    pub(super) fn has_committed_part(&self, path: &str) -> anyhow::Result<bool> {
        let recorded = self.vcs.untouched().recorded(&self.at, path, None)?;
        let pieces = self.pieces(path, recorded.committed.as_deref())?;
        Ok(pieces.is_none_or(|pieces| !pieces.rwvs.is_empty()))
    }

    /// The files where rwv's part, on disk and in the commit, isn't the same,
    /// each with the integration.
    pub(crate) fn parts_not_as_committed(&self) -> anyhow::Result<BTreeMap<String, &str>> {
        let mut differing = BTreeMap::new();
        for (path, &n) in self.shared_files() {
            let committed = self.vcs.untouched().recorded(&self.at, path, None)?;
            let stands = self.on_disk(path)?;
            if self.have_other_parts(path, committed.committed.as_deref(), stands.as_deref())? {
                differing.insert(path.clone(), self.integrations[n].name());
            }
        }
        Ok(differing)
    }

    /// The files that rwv and a person share.
    pub(crate) fn shared(&self) -> impl Iterator<Item = &str> {
        self.shared_files().keys().map(String::as_str)
    }

    /// Whether both texts of `path` have a part of rwv's, and not the same.
    pub(crate) fn have_other_parts(
        &self,
        path: &str,
        one: Option<&[u8]>,
        other: Option<&[u8]>,
    ) -> anyhow::Result<bool> {
        if one == other {
            return Ok(false);
        }
        let parts = (self.pieces(path, one)?, self.pieces(path, other)?);
        let (Some(one), Some(other)) = parts else {
            return Ok(false);
        };
        let have_both = !one.rwvs.is_empty() && !other.rwvs.is_empty();
        Ok(have_both && one.rwvs != other.rwvs)
    }

    /// What is left of `content` once the integration takes its own marked part
    /// out of it, `None` where nothing in it is marked.
    fn stripped(
        &self,
        integration: usize,
        path: &str,
        content: &[u8],
    ) -> anyhow::Result<Option<Option<Vec<u8>>>> {
        let folder = folder_with(path, Some(content))?;
        let owned = self.in_context(integration, self.will_be, Some(folder.path()), |ctx| {
            self.integrations[integration].owned_paths_on_disk(ctx)
        });
        if !owned.contains(&OwnedPath::MarkedRegion(path.to_owned())) {
            return Ok(None);
        }
        self.integrations[integration].deactivate(folder.path())?;
        read_in(folder.path(), path).map(Some)
    }

    /// What the integration writes into a file that isn't there yet, and
    /// leaves there when it takes its marked part out: a person may change it,
    /// and as it stands nobody has.
    fn seeds(&self, integration: usize, path: &str) -> Option<Content> {
        let key = (integration, path.to_owned());
        if let Some(known) = self.seeds.borrow().get(&key) {
            return known.clone();
        }
        let beside = serde_json::Map::from_iter([("a-persons".to_owned(), true.into())]);
        let left = || -> anyhow::Result<Option<Vec<u8>>> {
            let Some(written) = self.rehearsed(integration, path, None)? else {
                return Ok(None);
            };
            // A file with nothing else in it is gone once the part is taken out.
            let written = match serde_json::from_slice::<serde_json::Map<_, _>>(&written) {
                Ok(mut written) => {
                    written.extend(beside.clone());
                    serde_json::to_vec(&written)?
                }
                Err(_) => written,
            };
            Ok(self.stripped(integration, path, &written)?.flatten())
        };
        let seeds = left().ok().flatten();
        let seeds = seeds.and_then(|seeds| Content::read(&seeds));
        let seeds = seeds.map(|seeds| seeds.without(&Content::Values(beside.into())));
        self.seeds.borrow_mut().insert(key, seeds.clone());
        seeds
    }

    /// The parts of one version of a file, `None` where they can't be told
    /// apart.
    fn pieces(&self, path: &str, content: Option<&[u8]>) -> anyhow::Result<Option<Pieces>> {
        let nothing = Pieces {
            rwvs: BTreeMap::new(),
            rest: None,
        };
        let Some(content) = content else {
            return Ok(Some(nothing));
        };
        if path == LockFile::FILE_NAME {
            return Ok(pins_in(content).map(|pins| Pieces {
                rwvs: pins
                    .iter()
                    .map(|(member, entry)| (Region::Pin(member.clone()), entry.clone()))
                    .collect(),
                rest: None,
            }));
        }
        if let Some(line) = self.lock_merge(path) {
            return Ok(line_apart(content, line.trim()));
        }
        let Some(&integration) = self.shared_files().get(path) else {
            return Ok(Some(Pieces::of_a_persons(content)));
        };
        let Some(stripped) = self.stripped(integration, path, content)? else {
            return Ok(Some(Pieces::of_a_persons(content)));
        };
        let Some(all) = Content::read(content) else {
            return Ok(None);
        };
        let rest = match stripped {
            Some(stripped) => match Content::read(&stripped) {
                Some(rest) => rest,
                None => return Ok(None),
            },
            None => all.nothing(),
        };
        if !all.contains(&rest) {
            return Ok(None);
        }
        let own = all.without(&rest);
        let (own, rest) = match self.seeds(integration, path) {
            Some(seeds) => (own.without(&seeds), rest.without(&seeds)),
            None => (own, rest),
        };
        let name = self.integrations[integration].name().to_owned();
        let own = own.in_any_order();
        Ok(Some(Pieces {
            rwvs: BTreeMap::from([(Region::Managed(name), own)]),
            rest: rest.text(),
        }))
    }

    /// The region an integration would add to the file as it stands.
    fn region_to_come(&self, path: &str) -> Option<Region> {
        let &integration = self.shared_files().get(path)?;
        self.integration_state(integration)?;
        let region = Region::Managed(self.integrations[integration].name().to_owned());
        let now = self.region_now(integration, path, &region);
        matches!(now, Ok(Some(_))).then_some(region)
    }

    fn region_now(
        &self,
        integration: usize,
        path: &str,
        region: &Region,
    ) -> anyhow::Result<Option<Digest>> {
        let standing = self.on_disk(path)?;
        let written = self.rehearsed(integration, path, standing.as_deref())?;
        let pieces = self.pieces(path, written.as_deref())?;
        Ok(pieces
            .and_then(|mut pieces| pieces.rwvs.remove(region))
            .map(|own| Digest::of(&own)))
    }

    /// `None` where it is off before the run and after it.
    fn integration_state(&self, integration: usize) -> Option<Integration> {
        let integration = self.integrations[integration].as_ref();
        let is_on = |manifest| is_enabled(integration, &config_of(manifest, integration));
        match (is_on(self.was), is_on(self.will_be)) {
            (true, true) => Some(Integration::WasOn),
            (true, false) => Some(Integration::GoesOffInThisRun),
            (false, true) => Some(Integration::GoesOnInThisRun),
            (false, false) => None,
        }
    }

    /// The integration that writes the whole of this file, and since when.
    fn writer_of(&self, path: &str) -> Option<Integration> {
        (0..self.integrations.len()).find_map(|n| {
            let state = self.integration_state(n)?;
            let manifest = match state {
                Integration::GoesOffInThisRun | Integration::WasOff => self.was,
                Integration::WasOn | Integration::GoesOnInThisRun => self.will_be,
            };
            let generated = self.in_context(n, manifest, None, |ctx| {
                no_persons(self.integrations[n].generated_files(ctx))
            });
            generated.contains_key(path).then_some(state)
        })
    }

    pub fn would_write(&self, of: &Written) -> anyhow::Result<WouldWrite> {
        let (Written::File(PathAt { checkout, path })
        | Written::Region(RegionAt {
            file: PathAt { checkout, path },
            ..
        })) = of;
        let Some(path) = path.as_text().filter(|_| *checkout == self.at) else {
            return Ok(WouldWrite::Nothing);
        };
        let region = match of {
            Written::File(_) if path == LockFile::FILE_NAME => {
                return Ok(WouldWrite::RwvsOwn { now: None })
            }
            Written::File(_) => {
                return Ok(match self.writer_of(path) {
                    Some(integration) => WouldWrite::Generated {
                        integration,
                        now: None,
                    },
                    None => WouldWrite::Nothing,
                });
            }
            Written::Region(at) => &at.region,
        };
        if let Region::Pin(_) = region {
            return Ok(WouldWrite::RwvsOwn { now: None });
        }
        if let Some(line) = self.lock_merge(path) {
            let now = Some(Digest::of(line.trim().as_bytes()));
            return Ok(WouldWrite::RwvsOwn { now });
        }
        let writer = self.shared_files().get(path).copied();
        let writer = writer.and_then(|n| Some((n, self.integration_state(n)?)));
        let Some((n, integration)) = writer else {
            return Ok(WouldWrite::Nothing);
        };
        let now = match integration {
            Integration::GoesOffInThisRun => None,
            _ => self.region_now(n, path, region)?,
        };
        Ok(WouldWrite::Generated { integration, now })
    }

    /// Whether the whole file holds what rwv noted that it wrote there.
    pub(super) fn is_as_last_written(&self, of: &Written) -> anyhow::Result<bool> {
        let Written::File(PathAt { path, .. }) = of else {
            return Ok(false);
        };
        let Some(path) = path.as_text() else {
            return Ok(false);
        };
        let stands = self.on_disk(path)?.map(|text| Digest::of(&text));
        let last = self.last_wrote(of)?;
        Ok(stands.is_some_and(|stands| last == LastWrote::Content(stands)))
    }

    pub fn last_wrote(&self, of: &Written) -> anyhow::Result<LastWrote> {
        let recorded = match of {
            Written::File(at) if at.checkout == self.at => {
                let mut files = own_texts(&self.at.0)?.files;
                at.path.as_text().and_then(|path| files.remove(path))
            }
            Written::Region(at) if at.file.checkout == self.at => match &at.region {
                Region::Pin(member) => return self.pin_last_written(member),
                Region::Managed(integration) => {
                    let mut noted = own_texts(&self.at.0)?.regions;
                    let of_file = at.file.path.as_text().and_then(|path| noted.get_mut(path));
                    match of_file.and_then(|of_file| of_file.remove(integration)) {
                        Some(None) => return Err(made_anew()),
                        noted => noted.flatten(),
                    }
                }
            },
            _ => None,
        };
        Ok(recorded.map_or(LastWrote::NoRecord, |digest| {
            LastWrote::Content(Digest::recorded(digest))
        }))
    }

    /// Who the pin in the file is from: as rwv noted when it was last set here,
    /// where no other one was committed since, or as the commit says that set it.
    fn pin_last_written(&self, member: &RepoPath) -> anyhow::Result<LastWrote> {
        let noted = own_texts(&self.at.0)?.pins.remove(member);
        let entry = |lock: Option<&[u8]>| {
            let text = std::str::from_utf8(lock?).ok()?;
            let lock = LockFile::from_json_str(text).ok()?;
            lock.get_entry(member).cloned()
        };
        if let Some(noted) = noted {
            let committed = entry(self.lock_in_history()?.0.committed.as_deref());
            let stands = entry(self.on_disk(LockFile::FILE_NAME)?.as_deref());
            let committed = committed.map(|entry| entry.version);
            match stands {
                Some(pin) if (&pin.version, &committed) == (&noted.pin, &noted.over) => {
                    return match noted.set_by {
                        PinSetBy::Person => Ok(LastWrote::ByWord),
                        PinSetBy::Rwv => {
                            Ok(LastWrote::Content(Digest::of(&serde_json::to_vec(&pin)?)))
                        }
                        PinSetBy::Unknown => Err(made_anew()),
                    }
                }
                _ => {}
            }
        }
        self.pin_as_recorded(member)
    }

    /// The lock as it's recorded, and every pin set by name that the commits
    /// up to there record.
    fn lock_in_history(&self) -> Result<&(Recorded, SetBy), VcsError> {
        let read = || {
            let vcs = self.vcs.untouched();
            let recorded = vcs.recorded(&self.at, LockFile::FILE_NAME, None)?;
            let set = match &recorded.commit {
                Some(commit) => vcs.recorded_under(&self.at, commit, repin::KEY)?,
                None => SetBy::default(),
            };
            Ok((recorded, set))
        };
        let read = || read().map_err(|e: VcsError| format!("{e:#}"));
        let read = self.lock_in_history.get_or_init(read).as_ref();
        read.map_err(|why| VcsError::unreadable(&self.at.0, why.clone()))
    }

    pub(crate) fn at(&self) -> &CheckoutAt {
        &self.at
    }

    pub(crate) fn project(&self) -> &ProjectName {
        self.project
    }

    /// The files an enabled integration or its tool writes whole, each with
    /// where that write lands.
    pub(crate) fn generated(&self) -> BTreeMap<String, SurfacedSource> {
        let mut generated = BTreeMap::new();
        for (n, integration) in self.integrations.iter().enumerate() {
            if self.integration_state(n).is_some() {
                generated.extend(self.in_context(n, self.will_be, None, |ctx| {
                    no_persons(integration.generated_files(ctx))
                }));
            }
        }
        generated
    }

    /// The generated files and the parts integrations have of others, as they
    /// stand. A part that can't be told from the rest isn't in it.
    pub(crate) fn standing(&self) -> anyhow::Result<BTreeMap<Written, Digest>> {
        self.standing_with(&|path| self.on_disk(path))
    }

    /// [`Self::standing`], where each file holds what `text_of` answers.
    pub(super) fn standing_with(
        &self,
        text_of: &dyn Fn(&str) -> anyhow::Result<Option<Vec<u8>>>,
    ) -> anyhow::Result<BTreeMap<Written, Digest>> {
        let mut standing = BTreeMap::new();
        let at = |path: &str| PathAt::new(&self.at, TreePath::of_text(path));
        for (path, &integration) in self.shared_files() {
            if self.integration_state(integration).is_none() {
                continue;
            }
            let content = text_of(path)?;
            let pieces = self.pieces(path, content.as_deref()).ok().flatten();
            for (region, own) in pieces.map(|pieces| pieces.rwvs).unwrap_or_default() {
                let file = at(path);
                let of = Written::Region(RegionAt { file, region });
                standing.insert(of, Digest::of(&own));
            }
        }
        for path in self.generated().into_keys() {
            if let Some(content) = text_of(&path)? {
                standing.insert(Written::File(at(&path)), Digest::of(&content));
            }
        }
        Ok(standing)
    }

    /// The files that an integration has a part of, or may, by what it's set to.
    pub(super) fn with_parts(&self) -> impl Iterator<Item = &str> {
        let shared = self.shared_files().iter();
        let shared = shared.filter(|(_, &n)| self.integration_state(n).is_some());
        shared.map(|(path, _)| path.as_str())
    }

    /// The parts of [`Self::standing`], each with its integration.
    pub(super) fn standing_parts(&self) -> anyhow::Result<Vec<(String, String)>> {
        let standing = self.standing()?.into_keys();
        let parts = standing.filter_map(|of| match of {
            Written::Region(RegionAt {
                file,
                region: Region::Managed(integration),
            }) => Some((file.path.as_text()?.to_owned(), integration)),
            _ => None,
        });
        Ok(parts.collect())
    }

    /// Who the pin is from by the commits that set it.
    fn pin_as_recorded(&self, member: &RepoPath) -> anyhow::Result<LastWrote> {
        let (recorded, set) = self.lock_in_history()?;
        let lock = self.on_disk(LockFile::FILE_NAME)?;
        let Some(lock) = lock.or_else(|| recorded.committed.clone()) else {
            return Ok(LastWrote::NoRecord);
        };
        let lock = std::str::from_utf8(&lock).context("rwv.lock is no text")?;
        let lock = LockFile::from_json_str(lock).context("rwv.lock doesn't read")?;
        let (Some(entry), Some(commit)) = (lock.get_entry(member), &recorded.commit) else {
            return Ok(LastWrote::NoRecord);
        };
        let pin = &entry.version;
        let says = |set: &SetBy, word: &str| {
            let mut repins = set.values.iter().filter_map(|repin| Repin::parse(repin));
            repins.any(|repin| repin.verb == word && repin.member == *member && repin.to == *pin)
        };
        let words = [repin::MEMBER_PIN, repin::NOBODY_CAN_SAY];
        if set.not_all_here.is_none() && !words.iter().any(|word| says(set, word)) {
            return Ok(LastWrote::NoRecord);
        }
        let has_the_pin = |lock: &[u8]| {
            let lock = std::str::from_utf8(lock).ok();
            let lock = lock.and_then(|lock| LockFile::from_json_str(lock).ok());
            lock.is_some_and(|lock| lock.get_entry(member).is_some_and(|e| e.version == *pin))
        };
        let brought = self.vcs.untouched().who_set(
            &self.at,
            commit,
            LockFile::FILE_NAME,
            repin::KEY,
            &has_the_pin,
        )?;
        if says(&brought, repin::MEMBER_PIN) {
            return Ok(LastWrote::ByWord);
        }
        if says(&brought, repin::NOBODY_CAN_SAY) {
            return Err(crate::untokened!(
                EnvironmentPassthrough,
                "nobody could when it was committed"
            ));
        }
        match brought.not_all_here {
            Some(why) => Err(VcsError::unreadable(&self.at.0, why).into()),
            None => Ok(LastWrote::NoRecord),
        }
    }
}

fn config_of(manifest: &Manifest, integration: &dyn integration::Integration) -> IntegrationConfig {
    let configs = &manifest.integrations;
    configs.get(integration.name()).cloned().unwrap_or_default()
}

/// `files` but for those that an integration only links.
fn no_persons(files: impl IntoIterator<Item = SurfacedFile>) -> BTreeMap<String, SurfacedSource> {
    let files = files.into_iter();
    let files = files.filter(|file| file.author() == SurfacedAuthor::Integration);
    files.map(SurfacedFile::into_parts).collect()
}

fn names(files: Vec<SurfacedFile>) -> BTreeSet<String> {
    files
        .into_iter()
        .map(|file| file.name().to_owned())
        .collect()
}

fn read_in(folder: &Path, path: &str) -> anyhow::Result<Option<Vec<u8>>> {
    let full = folder.join(native_relative(path));
    match std::fs::read(&full) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("failed to read {}", full.display())),
    }
}

fn folder_with(path: &str, content: Option<&[u8]>) -> anyhow::Result<tempfile::TempDir> {
    folder_of([(path, content)])
}

fn folder_of<'t>(
    texts: impl IntoIterator<Item = (impl AsRef<str>, Option<&'t [u8]>)>,
) -> anyhow::Result<tempfile::TempDir> {
    let folder = crate::path_spelling::resolve(&std::env::temp_dir())
        .and_then(tempfile::TempDir::new_in)
        .context("failed to make a temporary folder")?;
    for (path, content) in texts {
        let Some(content) = content else { continue };
        let full = folder.path().join(native_relative(path.as_ref()));
        let above = full.parent().unwrap_or(folder.path());
        std::fs::create_dir_all(above)
            .and_then(|()| std::fs::write(&full, content))
            .with_context(|| format!("failed to write {}", full.display()))?;
    }
    Ok(folder)
}

/// `versions` of a lock, each text told that has conflict marks. No line of a
/// lock that reads begins as a mark does.
fn with_marks_told(versions: &Versions, contents: [Option<Vec<u8>>; 3]) -> Versions {
    let is_mark = |line: &[u8]| {
        let marks = [b"<<<<<<<", b"=======", b">>>>>>>"];
        marks.iter().any(|mark| line.starts_with(*mark))
    };
    let [committed, staged, file] =
        contents.map(|text| text.is_some_and(|text| text.split(|b| *b == b'\n').any(is_mark)));
    let told = |text: &Text, has_marks: bool| Text {
        kind: match has_marks {
            true => TextKind::Conflicted,
            false => text.kind,
        },
        digest: text.digest.clone(),
    };
    Versions {
        committed: versions.committed.as_ref().map(|t| told(t, committed)),
        staged: match &versions.staged {
            Staged::Text(text) => Staged::Text(told(text, staged)),
            other => other.clone(),
        },
        file: versions.file.as_ref().map(|t| told(t, file)),
    }
}

/// Each member's entry in a lock, `None` where it doesn't read as one.
fn pins_in(content: &[u8]) -> Option<BTreeMap<RepoPath, Vec<u8>>> {
    let lock = LockFile::from_json_str(std::str::from_utf8(content).ok()?).ok()?;
    let entries = lock.iter_entries();
    entries
        .map(|(member, entry)| Some((member.clone(), serde_json::to_vec(entry).ok()?)))
        .collect()
}

fn line_apart(content: &[u8], own: &str) -> Option<Pieces> {
    let text = std::str::from_utf8(content).ok()?;
    let is_own = |line: &&str| line.trim() == own;
    let rest: String = text
        .split_inclusive('\n')
        .filter(|line| !is_own(line))
        .collect();
    let region = Region::Managed(LOCK_MERGE.to_owned());
    Some(Pieces {
        rwvs: text
            .lines()
            .find(is_own)
            .map(|_| (region, own.as_bytes().to_vec()))
            .into_iter()
            .collect(),
        rest: (!rest.trim().is_empty()).then(|| rest.into_bytes()),
    })
}

/// A file as the values or the lines it is made of.
#[derive(Debug, Clone, PartialEq)]
enum Content {
    Values(Value),
    Lines(Vec<String>),
}

impl Content {
    fn read(content: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(content).ok()?;
        Some(match serde_json::from_str(text) {
            Ok(values @ Value::Object(_)) => Self::Values(values),
            _ => Self::Lines(text.lines().map(str::to_owned).collect()),
        })
    }

    fn nothing(&self) -> Self {
        match self {
            Self::Values(_) => Self::Values(Value::Object(serde_json::Map::new())),
            Self::Lines(_) => Self::Lines(Vec::new()),
        }
    }

    /// Whether each value or line of `part` is one of these.
    fn contains(&self, part: &Self) -> bool {
        match (self, part) {
            (Self::Values(all), Self::Values(part)) => holds(all, part),
            (Self::Lines(all), Self::Lines(part)) => {
                let mut all = all.clone();
                let mut part = part.iter().filter(|line| !line.trim().is_empty());
                part.all(|line| take_out(&mut all, line))
            }
            _ => false,
        }
    }

    /// Without those of `part` it has.
    fn without(&self, part: &Self) -> Self {
        match (self, part) {
            (Self::Values(all), Self::Values(part)) => {
                let empty = Value::Object(serde_json::Map::new());
                Self::Values(left_of(all, part).unwrap_or(empty))
            }
            (Self::Lines(all), Self::Lines(part)) => {
                let mut part = part.clone();
                part.retain(|line| !line.trim().is_empty());
                let mut left = all.clone();
                left.retain(|line| !take_out(&mut part, line));
                Self::Lines(left)
            }
            _ => self.clone(),
        }
    }

    fn text(&self) -> Option<Vec<u8>> {
        let text = match self {
            Self::Values(values) => {
                let is_empty = values.as_object().is_some_and(|values| values.is_empty());
                (!is_empty).then(|| values.to_string())
            }
            Self::Lines(lines) => {
                let is_blank = |line: &String| line.trim().is_empty();
                let start = lines.iter().position(|line| !is_blank(line));
                let end = lines.iter().rposition(|line| !is_blank(line));
                let lines = start.zip(end).map(|(start, end)| &lines[start..=end]);
                lines.map(|lines| lines.join("\n") + "\n")
            }
        };
        text.map(String::into_bytes)
    }

    /// What is taken out from between a person's lines stands in the order
    /// theirs left it.
    fn in_any_order(self) -> Vec<u8> {
        match self {
            Self::Values(values) => values.to_string().into_bytes(),
            Self::Lines(mut lines) => {
                lines.retain(|line| !line.trim().is_empty());
                lines.sort();
                lines.join("\n").into_bytes()
            }
        }
    }
}

fn take_out<T: PartialEq>(from: &mut Vec<T>, one: &T) -> bool {
    let at = from.iter().position(|other| other == one);
    at.map(|at| from.remove(at)).is_some()
}

fn holds(all: &Value, part: &Value) -> bool {
    match (all, part) {
        (Value::Object(all), Value::Object(part)) => part
            .iter()
            .all(|(key, part)| all.get(key).is_some_and(|all| holds(all, part))),
        (Value::Array(all), Value::Array(part)) => {
            let mut all = all.clone();
            part.iter().all(|part| take_out(&mut all, part))
        }
        _ => all == part,
    }
}

/// `None` where `part` has it all.
fn left_of(all: &Value, part: &Value) -> Option<Value> {
    let left = match (all, part) {
        _ if all == part => return None,
        (Value::Object(all), Value::Object(part)) => {
            let left = all.iter().filter_map(|(key, value)| {
                let left = match part.get(key) {
                    Some(part) => left_of(value, part)?,
                    None => value.clone(),
                };
                Some((key.clone(), left))
            });
            Value::Object(left.collect())
        }
        (Value::Array(all), Value::Array(part)) => {
            let (mut left, mut part) = (all.clone(), part.clone());
            left.retain(|value| !take_out(&mut part, value));
            Value::Array(left)
        }
        _ => all.clone(),
    };
    Some(left)
}

fn made_anew() -> anyhow::Error {
    crate::untokened!(
        EnvironmentPassthrough,
        "what rwv noted of it could not be read, and was made anew since"
    )
}

#[cfg(test)]
mod tests {
    use super::super::notes;
    use super::super::on_disk::*;
    use super::super::readers::texts;
    use super::*;
    use crate::git::git_vcs;
    use crate::owned_state::PinWritten;
    use crate::vcs::CommitId;
    use crate::whose::facts::PathTexts;
    use std::path::PathBuf;

    const LIB: &str = "github/acme/lib";

    /// A weave with one member every integration has work for, whose project
    /// has committed no more than its manifest.
    struct Project {
        root: tempfile::TempDir,
        name: ProjectName,
        was: Manifest,
        will_be: Manifest,
    }

    fn manifest(integrations: &str) -> Manifest {
        let member = format!(
            "[repositories.\"{LIB}\"]\ntype = \"git\"\n\
             url = \"https://example.invalid/lib\"\nbranch = \"main\"\nrole = \"owned\"\n"
        );
        Manifest::from_toml_str(&(member + integrations)).unwrap()
    }

    fn everything_on() -> Manifest {
        manifest(
            "[integrations.npm-workspaces]\nenabled = true\n\
             [integrations.pnpm-workspaces]\nenabled = true\n",
        )
    }

    impl Project {
        fn new() -> Self {
            let root = crate::tempdir().unwrap();
            let project = Self {
                root,
                name: ProjectName::new("app").unwrap(),
                was: everything_on(),
                will_be: everything_on(),
            };
            let lib = project.root.path().join(LIB);
            write(
                &lib,
                "Cargo.toml",
                "[package]\nname = \"lib\"\nversion = \"0.1.0\"\n",
            );
            write(
                &lib,
                "package.json",
                "{\"name\": \"lib\", \"version\": \"0.1.0\"}\n",
            );
            write(
                &lib,
                "pyproject.toml",
                "[project]\nname = \"lib\"\nversion = \"0.1.0\"\n",
            );
            write(&lib, "go.mod", "module example.invalid/lib\n\ngo 1.20\n");
            std::fs::create_dir_all(project.dir()).unwrap();
            git(&project.dir(), &["init", "-q", "--initial-branch=main"]);
            commit(&project.dir(), "rwv.toml", "# app\n");
            project
        }

        fn dir(&self) -> PathBuf {
            self.root.path().join("projects").join("app")
        }

        fn session(&self) -> WorkspaceSession {
            WorkspaceSession::new(self.root.path())
        }

        /// Write what the integrations do, as a verb would.
        fn authored(&self) {
            let session = self.session();
            for integration in crate::integrations::builtin_integrations() {
                let cache = HashMap::new();
                let base = IntegrationContextBase::new(&session, &self.name, &cache, None);
                let config = config_of(&self.will_be, integration.as_ref());
                let ctx = base.build_context(&config, &self.will_be);
                assert!(integration.activate(&ctx).unwrap().is_empty());
            }
        }

        fn commit_all(&self) {
            git(&self.dir(), &["add", "-A", "-f"]);
            git(&self.dir(), &["commit", "-q", "-m", "all"]);
        }

        fn with<T>(&self, f: impl FnOnce(&ProjectFiles) -> T) -> T {
            let (vcs, session) = (git_vcs(), self.session());
            let files =
                ProjectFiles::new(vcs.as_ref(), &session, &self.name, &self.was, &self.will_be);
            f(&files)
        }

        fn differing(&self) -> BTreeMap<TreePath, PathTexts> {
            let at = CheckoutAt(self.dir());
            let vcs = git_vcs();
            let read =
                self.with(|files| texts(vcs.as_ref(), &at, None, &BTreeSet::new(), Some(files)));
            read.unwrap().all().unwrap().clone()
        }

        fn split(&self, path: &str) -> (BTreeMap<Region, Versions>, Versions) {
            match self.differing().remove(&TreePath::of_text(path)) {
                Some(PathTexts::Compared {
                    versions: Parts::Split { rwvs, rest },
                    ..
                }) => (rwvs, rest),
                other => panic!("{path}: {other:?}"),
            }
        }

        /// What kind of text the commit, the index and the folder have of a
        /// file that wasn't split.
        fn kinds(&self, path: &str) -> [Option<TextKind>; 3] {
            let Some(PathTexts::Compared {
                versions: Parts::Whole(versions),
                ..
            }) = self.differing().remove(&TreePath::of_text(path))
            else {
                panic!("{path} was split")
            };
            let staged = match versions.staged {
                Staged::Text(text) => Some(text),
                _ => None,
            };
            [versions.committed, staged, versions.file].map(|text| text.map(|text| text.kind))
        }

        fn file(&self, path: &str) -> Written {
            Written::File(PathAt {
                checkout: CheckoutAt(self.dir()),
                path: TreePath::of_text(path),
            })
        }

        fn region(&self, path: &str, region: Region) -> Written {
            let Written::File(file) = self.file(path) else {
                unreachable!()
            };
            Written::Region(RegionAt { file, region })
        }

        fn would_write(&self, of: &Written) -> anyhow::Result<WouldWrite> {
            self.with(|files| files.would_write(of))
        }

        fn last_wrote(&self, of: &Written) -> anyhow::Result<LastWrote> {
            self.with(|files| files.last_wrote(of))
        }

        fn change(&self, path: &str, from: &str, to: &str) {
            let text = std::fs::read_to_string(self.dir().join(path)).unwrap();
            assert!(text.contains(from), "{path} has no {from}: {text}");
            write(&self.dir(), path, &text.replacen(from, to, 1));
        }
    }

    fn managed(integration: &str) -> Region {
        Region::Managed(integration.to_owned())
    }

    const SHARED: [(&str, &str); 6] = [
        ("Cargo.toml", "cargo-workspace"),
        ("app.code-workspace", "vscode-workspace"),
        ("go.work", "go-work"),
        ("package.json", "npm-workspaces"),
        ("pnpm-workspace.yaml", "pnpm-workspaces"),
        ("pyproject.toml", "uv-workspace"),
    ];

    /// A name that an integration adds to what it writes whole has to be added here.
    #[test]
    fn what_an_integration_only_links_is_in_no_set_of_what_is_written() {
        let mut project = Project::new();
        let links = "[integrations.static-files]\nenabled = true\n\
                     files = [\"mine\", { path = \"primarys\", from = \"primary\" }]\n\
                     [integrations.npm-workspaces]\nenabled = true\n\
                     [integrations.pnpm-workspaces]\nenabled = true\n";
        (project.was, project.will_be) = (manifest(links), manifest(links));
        project.authored();
        for linked in ["mine", "primarys"] {
            write(&project.dir(), linked, "a person's\n");
        }
        project.with(|files| {
            let all = files.integrations.iter().enumerate();
            let linked: BTreeSet<String> = all
                .flat_map(|(n, integration)| {
                    files.in_context(n, files.will_be, None, |ctx| {
                        let all = integration.generated_files(ctx).into_iter();
                        all.chain(integration.managed_files(ctx))
                            .collect::<Vec<_>>()
                    })
                })
                .filter(|file| file.author() == SurfacedAuthor::Operator)
                .map(|file| file.name().to_owned())
                .collect();
            assert!(linked.iter().eq(["mine", "primarys"]), "{linked:?}");
            let whole = files.generated();
            let locks = [
                "Cargo.lock",
                "go.work.sum",
                "package-lock.json",
                "pnpm-lock.yaml",
                "uv.lock",
            ];
            assert!(whole.keys().eq(locks), "{whole:?}");
            let noted = files.standing().unwrap().into_keys();
            let noted = noted.map(|of| match of {
                Written::File(at) | Written::Region(RegionAt { file: at, .. }) => {
                    at.path.to_lossy()
                }
            });
            let written = files.authored().into_keys().chain(files.by_rwv());
            let written = written.chain(files.by_tools().into_keys()).chain(noted);
            let written: BTreeSet<String> = written.collect();
            assert!(written.is_disjoint(&linked), "{written:?}");
            for path in &linked {
                let would = files.would_write(&project.file(path)).unwrap();
                assert_eq!(would, WouldWrite::Nothing, "{path}");
            }
        });
    }

    #[test]
    fn a_shared_file_nobody_touched_holds_nothing_of_a_persons_and_what_rwv_would_write() {
        let project = Project::new();
        project.authored();
        for (path, integration) in SHARED {
            let (rwvs, rest) = project.split(path);
            assert_eq!(rest.file, None, "{path}");
            let versions = &rwvs[&managed(integration)];
            assert_eq!((rwvs.len(), &versions.committed), (1, &None), "{path}");
            let region = project.region(path, managed(integration));
            let expected = WouldWrite::Generated {
                integration: Integration::WasOn,
                now: versions.file.clone().map(|text| text.digest),
            };
            assert_eq!(project.would_write(&region).unwrap(), expected, "{path}");
            assert!(versions.file.is_some(), "{path}");
        }
        assert_eq!(project.differing().len(), SHARED.len());
    }

    #[test]
    fn a_line_of_a_persons_that_is_as_one_of_rwvs_leaves_rwvs_part_as_it_was() {
        let own = |all: &str, rest: &str| {
            let [all, rest] = [all, rest].map(|text| Content::read(text.as_bytes()).unwrap());
            all.without(&rest).in_any_order()
        };
        assert_eq!(
            own("open\nx\nclose\n", ""),
            own("open\nx\nclose\nx\n", "x\n")
        );
    }

    #[test]
    fn a_persons_line_is_told_from_one_inside_rwvs_part() {
        let project = Project::new();
        project.authored();
        for (path, line) in [
            ("Cargo.toml", "\n[profile.release]\nlto = true\n"),
            ("go.work", "\nreplace example.invalid/x => ./x\n"),
            ("pnpm-workspace.yaml", "catalog:\n  a: 1.0.0\n"),
            ("pyproject.toml", "\n[tool.ruff]\nline-length = 99\n"),
        ] {
            let text = std::fs::read_to_string(project.dir().join(path)).unwrap();
            write(&project.dir(), path, &(text + line));
        }
        project.change("package.json", "{", "{\n  \"scripts\": {\"a\": \"b\"},");
        project.change(
            "app.code-workspace",
            "\"folders\": [",
            "\"mine\": 1, \"folders\": [",
        );
        project.commit_all();

        let own = [
            ("Cargo.toml", "lto = true", "lto = false"),
            ("go.work", "=> ./x", "=> ./y"),
            ("pnpm-workspace.yaml", "a: 1.0.0", "a: 2.0.0"),
            ("pyproject.toml", "99", "80"),
            ("package.json", "\"b\"", "\"c\""),
            ("app.code-workspace", "\"mine\": 1", "\"mine\": 2"),
        ];
        for (path, from, to) in own {
            project.change(path, from, to);
            let integration = SHARED.iter().find(|(shared, _)| *shared == path).unwrap().1;
            let (rwvs, rest) = project.split(path);
            assert_ne!(rest.file, rest.committed, "{path}");
            assert!(rwvs[&managed(integration)].is_as_committed(), "{path}");
            project.change(path, to, from);
        }
        for (path, integration) in SHARED {
            let (from, to) = match path {
                "app.code-workspace" => ("(primary)", "(mine)"),
                _ => (LIB, "github/acme/mine"),
            };
            project.change(path, from, to);
            let (rwvs, rest) = project.split(path);
            assert!(rest.is_as_committed(), "{path}: {rest:?}");
            let versions = &rwvs[&managed(integration)];
            assert_ne!(versions.file, versions.committed, "{path}");
            let region = project.region(path, managed(integration));
            let as_committed = versions.committed.clone().map(|text| text.digest);
            let expected = WouldWrite::Generated {
                integration: Integration::WasOn,
                now: as_committed,
            };
            assert_eq!(project.would_write(&region).unwrap(), expected, "{path}");
        }
    }

    #[test]
    fn reading_what_rwv_would_write_leaves_each_file_as_it_was() {
        let project = Project::new();
        project.authored();
        for (path, _) in SHARED {
            let text = std::fs::read_to_string(project.dir().join(path)).unwrap();
            write(&project.dir(), path, &(text + "\n"));
        }
        let before = everything_below(project.root.path());
        project.differing();
        for (path, integration) in SHARED {
            let region = project.region(path, managed(integration));
            project.would_write(&region).unwrap();
            project.last_wrote(&region).unwrap();
            project.would_write(&project.file(path)).unwrap();
        }
        assert_eq!(everything_below(project.root.path()), before);
    }

    fn pin_of(commit: &str) -> String {
        format!(
            "    \"{LIB}\": {{\n      \"type\": \"git\",\n      \
             \"url\": \"https://example.invalid/lib\",\n      \"version\": \"{commit}\"\n    }}"
        )
    }

    fn lock(pins: &[String]) -> String {
        let pins = pins.join(",\n");
        format!("{{\n  \"repositories\": {{\n{pins}\n  }}\n}}\n")
    }

    #[test]
    fn each_pin_of_the_lock_is_a_part_of_its_own() {
        let project = Project::new();
        let (one, two) = ("1".repeat(40), "2".repeat(40));
        let other = pin_of(&one).replace(LIB, "github/acme/other");
        let lib = Region::Pin(RepoPath::new(LIB).unwrap());
        let fresh = lock(&[pin_of(&one), other.clone()]);
        write(&project.dir(), "rwv.lock", &fresh);
        assert_eq!(project.split("rwv.lock").1.file, None);
        project.commit_all();
        write(&project.dir(), "rwv.lock", &lock(&[pin_of(&two), other]));
        let (rwvs, rest) = project.split("rwv.lock");
        assert!(rest.is_as_committed());
        let changed: Vec<&Region> = rwvs
            .iter()
            .filter(|(_, versions)| !versions.is_as_committed())
            .map(|(region, _)| region)
            .collect();
        assert_eq!((rwvs.len(), changed), (2, vec![&lib]));

        write(&project.dir(), "rwv.lock", "no lock\n");
        let kinds = [TextKind::File; 3].map(Some);
        assert_eq!(project.kinds("rwv.lock"), kinds);
        project
            .last_wrote(&project.region("rwv.lock", lib))
            .unwrap_err();
    }

    #[test]
    fn a_lock_with_conflict_marks_says_so_after_git_was_told_it_is_settled_too() {
        let project = Project::new();
        write(
            &project.dir(),
            "rwv.lock",
            &lock(&[pin_of(&"1".repeat(40))]),
        );
        project.commit_all();
        let settled = Some(TextKind::File);
        let marks = Some(TextKind::Conflicted);
        for of_one in ["<<<<<<< ours\n", "{\n=======\r\n}\n", "}\n>>>>>>> theirs\n"] {
            write(&project.dir(), "rwv.lock", of_one);
            assert_eq!(project.kinds("rwv.lock"), [settled, settled, marks]);
            git(&project.dir(), &["add", "rwv.lock"]);
            assert_eq!(project.kinds("rwv.lock"), [settled, marks, marks]);
            git(&project.dir(), &["reset", "-q"]);
        }
    }

    #[test]
    fn who_set_a_pin_is_unread_only_where_the_search_for_it_runs_out_of_history() {
        let project = Project::new();
        let other = "github/acme/other";
        let both = |lib: &str, of_other: &str| {
            let of_other = pin_of(&of_other.repeat(40)).replace(LIB, other);
            lock(&[pin_of(&lib.repeat(40)), of_other])
        };
        for (lib, of_other) in [("1", "1"), ("2", "1"), ("3", "1")] {
            commit(&project.dir(), "rwv.lock", &both(lib, of_other));
        }
        let from = project.root.path().join("from");
        std::fs::rename(project.dir(), &from).unwrap();
        for key in ["uploadpack.allowFilter", "uploadpack.allowAnySHA1InWant"] {
            git(&from, &["config", key, "true"]);
        }
        let url = format!("file://{}", from.display());
        for (n, (how, set_last_reads, set_first_reads)) in [
            ("--no-tags", true, true),
            ("--depth=2", true, false),
            ("--depth=1", false, false),
            ("--filter=tree:0", true, true),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = project.dir();
            let clone = ["clone", "-q", how, &url, dir.to_str().unwrap()];
            git(project.root.path(), &clone);
            let before = everything_below(project.root.path());
            for (member, reads) in [(LIB, set_last_reads), (other, set_first_reads)] {
                let pin = Region::Pin(RepoPath::new(member).unwrap());
                let last = project.last_wrote(&project.region("rwv.lock", pin));
                assert_eq!(last.is_ok(), reads, "{how} {member}: {last:?}");
            }
            assert_eq!(everything_below(project.root.path()), before, "{how}");
            std::fs::rename(&dir, project.root.path().join(format!("clone-{n}"))).unwrap();
        }

        let named = Repin {
            member: RepoPath::new(LIB).unwrap(),
            from: None,
            to: CommitId::parse(&"3".repeat(40)).unwrap(),
            verb: repin::MEMBER_PIN.to_owned(),
        };
        let note = named.annotation();
        let trailer = format!("--trailer={}: {}", note.key, note.value);
        git(&from, &["commit", "-q", "--amend", "-m", "lock", &trailer]);
        let dir = project.dir();
        let clone = ["clone", "-q", "--depth=1", &url, dir.to_str().unwrap()];
        git(project.root.path(), &clone);
        let last = |member: &str| {
            let pin = Region::Pin(RepoPath::new(member).unwrap());
            project.last_wrote(&project.region("rwv.lock", pin))
        };
        assert_eq!(last(LIB).unwrap(), LastWrote::ByWord);
        last(other).unwrap_err();
    }

    #[test]
    fn a_pin_a_person_named_is_told_by_the_commit_that_brought_it() {
        let project = Project::new();
        let (one, two) = ("1".repeat(40), "2".repeat(40));
        let lib = RepoPath::new(LIB).unwrap();
        let pin = project.region("rwv.lock", Region::Pin(lib.clone()));
        let bring = |commit: &str, verb: Option<&str>| {
            write(&project.dir(), "rwv.lock", &lock(&[pin_of(commit)]));
            git(&project.dir(), &["add", "rwv.lock"]);
            let named = verb.map(|verb| {
                let to = CommitId::parse(commit).unwrap();
                let (member, from, verb) = (lib.clone(), None, verb.to_owned());
                let note = Repin {
                    member,
                    from,
                    to,
                    verb,
                }
                .annotation();
                format!("--trailer={}: {}", note.key, note.value)
            });
            let mut args = vec!["commit", "-q", "--allow-empty", "-m", "lock"];
            args.extend(named.as_deref());
            git(&project.dir(), &args);
            project.last_wrote(&pin)
        };
        let nobody = "5".repeat(40);
        assert_eq!(bring(&nobody, None).unwrap(), LastWrote::NoRecord);
        bring(&"6".repeat(40), Some(repin::NOBODY_CAN_SAY)).unwrap_err();
        commit(&project.dir(), "after", "after\n");
        project.last_wrote(&pin).unwrap_err();
        let bring = |commit: &str, verb: Option<&str>| bring(commit, verb).unwrap();
        assert_eq!(bring(&one, None), LastWrote::NoRecord);
        assert_eq!(bring(&two, Some("land")), LastWrote::NoRecord);
        assert_eq!(
            bring(&"3".repeat(40), Some(repin::MEMBER_PIN)),
            LastWrote::ByWord
        );
        commit(&project.dir(), "beside", "beside\n");
        assert_eq!(project.last_wrote(&pin).unwrap(), LastWrote::ByWord);
        let named_on_the_other_side = "4".repeat(40);
        git(&project.dir(), &["switch", "-q", "-c", "side"]);
        bring(&named_on_the_other_side, Some(repin::MEMBER_PIN));
        git(&project.dir(), &["switch", "-q", "main"]);
        bring(&named_on_the_other_side, None);
        git(&project.dir(), &["merge", "-q", "--no-edit", "side"]);
        assert_eq!(project.last_wrote(&pin).unwrap(), LastWrote::ByWord);
        std::fs::remove_file(project.dir().join("rwv.lock")).unwrap();
        assert_eq!(project.last_wrote(&pin).unwrap(), LastWrote::ByWord);
        let named_once = |commit: &str| bring(commit, Some(repin::MEMBER_PIN));
        assert_eq!(named_once(&one), LastWrote::ByWord);
        assert_eq!(bring(&two, None), LastWrote::NoRecord);
        assert_eq!(bring(&one, None), LastWrote::NoRecord);
        assert_eq!(named_once(&one), LastWrote::NoRecord);
        let own = WouldWrite::RwvsOwn { now: None };
        assert_eq!(project.would_write(&pin).unwrap(), own);
    }

    #[test]
    fn the_line_that_declares_how_the_lock_is_merged_is_rwvs_alone() {
        let project = Project::new();
        let line = "rwv.lock merge=rwv-lock\n";
        write(&project.dir(), ".gitattributes", line);
        let (rwvs, rest) = project.split(".gitattributes");
        assert_eq!(rest.file, None);
        let region = managed(LOCK_MERGE);
        let expected = WouldWrite::RwvsOwn {
            now: rwvs[&region].file.clone().map(|text| text.digest),
        };
        let of = project.region(".gitattributes", region.clone());
        assert_eq!(project.would_write(&of).unwrap(), expected);

        commit(&project.dir(), ".gitattributes", "*.png binary\n");
        write(
            &project.dir(),
            ".gitattributes",
            &format!("*.png binary\n{line}"),
        );
        let (rwvs, rest) = project.split(".gitattributes");
        assert!(rest.is_as_committed());
        assert_eq!(rwvs[&region].committed, None);
        write(
            &project.dir(),
            ".gitattributes",
            &format!("*.jpg binary\n{line}"),
        );
        assert!(!project.split(".gitattributes").1.is_as_committed());
    }

    #[test]
    fn what_no_part_of_a_file_tells_is_told_of_the_whole() {
        let project = Project::new();
        project.authored();
        project.commit_all();
        project.change("package.json", "  ", "\t");
        project.change("Cargo.toml", "\n", "\n\n");
        write(&project.dir(), "app.code-workspace", "{");
        let differing = project.differing();
        for path in ["package.json", "Cargo.toml"] {
            assert!(
                matches!(
                    differing[&TreePath::of_text(path)],
                    PathTexts::Compared {
                        versions: Parts::Whole(_),
                        ..
                    }
                ),
                "{path}: {:?}",
                differing[&TreePath::of_text(path)]
            );
        }
        let (_, rest) = project.split("app.code-workspace");
        assert_ne!(rest.file, rest.committed);
        assert!(rest.file.is_some());
    }

    #[test]
    fn a_part_that_is_to_come_stands_there_with_no_text() {
        let project = Project::new();
        let path = "Cargo.toml";
        commit(&project.dir(), path, "[profile.release]\nlto = true\n");
        write(&project.dir(), path, "[profile.release]\nlto = false\n");
        let nothing = Versions {
            committed: None,
            staged: Staged::Nothing,
            file: None,
        };
        let (rwvs, rest) = project.split(path);
        assert_eq!(
            rwvs,
            BTreeMap::from([(managed("cargo-workspace"), nothing)])
        );
        assert!(!rest.is_as_committed());

        write(&project.dir(), path, "[workspace]\nmembers = [\"mine\"]\n");
        assert!(matches!(
            project.differing()[&TreePath::of_text(path)],
            PathTexts::Compared {
                versions: Parts::Whole(_),
                ..
            }
        ));
    }

    #[test]
    fn whether_an_integration_is_on_is_asked_of_before_the_run_and_after_it() {
        let mut project = Project::new();
        project.authored();
        let off = || manifest("[integrations.cargo-workspace]\nenabled = false\n");
        let of = [
            project.region("Cargo.toml", managed("cargo-workspace")),
            project.file("Cargo.lock"),
        ];
        let states = |project: &Project| {
            of.each_ref()
                .map(|of| match project.would_write(of).unwrap() {
                    WouldWrite::Generated { integration, .. } => Some(integration),
                    WouldWrite::Nothing => None,
                    other => panic!("{other:?}"),
                })
        };
        assert_eq!(states(&project), [Some(Integration::WasOn); 2]);
        project.will_be = off();
        assert_eq!(states(&project), [Some(Integration::GoesOffInThisRun); 2]);
        assert!(project
            .split("Cargo.toml")
            .0
            .contains_key(&managed("cargo-workspace")));
        project.was = off();
        assert_eq!(states(&project), [None; 2]);
        project.will_be = everything_on();
        assert_eq!(states(&project), [Some(Integration::GoesOnInThisRun); 2]);
    }

    #[test]
    fn a_whole_file_is_known_by_its_record() {
        let project = Project::new();
        project.authored();
        let of_a_tool = WouldWrite::Generated {
            integration: Integration::WasOn,
            now: None,
        };
        let lock = project.file("Cargo.lock");
        assert_eq!(project.would_write(&lock).unwrap(), of_a_tool);
        assert_eq!(project.last_wrote(&lock).unwrap(), LastWrote::NoRecord);
        crate::owned_state::edit_own_texts(&project.dir(), |own| {
            let digest = crate::owned_state::owned_digest(b"x\r\n");
            own.files.insert("Cargo.lock".to_owned(), digest);
        })
        .unwrap();
        let recorded = LastWrote::Content(Digest::of(b"x\n"));
        assert_eq!(project.last_wrote(&lock).unwrap(), recorded);

        let notes = project.file("notes.md");
        assert_eq!(project.would_write(&notes).unwrap(), WouldWrite::Nothing);
        let elsewhere = Written::File(PathAt {
            checkout: CheckoutAt(project.root.path().join(LIB)),
            path: "Cargo.lock".into(),
        });
        assert_eq!(
            project.would_write(&elsewhere).unwrap(),
            WouldWrite::Nothing
        );
        assert_eq!(project.last_wrote(&elsewhere).unwrap(), LastWrote::NoRecord);

        write(&project.dir(), ".rwv-owned-digests", "{");
        project.last_wrote(&lock).unwrap_err();
    }

    #[test]
    fn what_rwv_would_write_is_unread_where_a_setting_does_not_read() {
        let mut project = Project::new();
        project.authored();
        let region = project.region("Cargo.toml", managed("cargo-workspace"));
        project.will_be = manifest("[integrations.cargo-workspace]\nmembers = 1\n");
        project.would_write(&region).unwrap_err();
        project.will_be = everything_on();
        project.would_write(&region).unwrap();
    }

    #[test]
    fn an_ignored_file_is_rwvs_own_only_by_its_name_beside_the_projects_files() {
        let project = Project::new();
        commit(&project.dir(), ".gitignore", ".rwv*\n.env\n");
        for path in [".rwv-owned-digests", ".rwv-notes", ".env", "a/.env"] {
            write(&project.dir(), path, "x\n");
        }
        write(&project.dir(), "a/.rwv-owned-digests", "x\n");
        let ignored = |differing: BTreeMap<TreePath, PathTexts>| -> Vec<String> {
            let ignored = |(path, texts)| {
                matches!(texts, PathTexts::Ignored { .. }).then(|| TreePath::to_string(&path))
            };
            differing.into_iter().filter_map(ignored).collect()
        };
        let persons = [".env", ".rwv-notes", "a/.env", "a/.rwv-owned-digests"];
        assert_eq!(ignored(project.differing()), persons);
        let as_a_members = texts_in(&project.dir()).unwrap().all().unwrap().clone();
        assert!(ignored(as_a_members).contains(&".rwv-owned-digests".to_owned()));
    }

    fn written(own: &str) -> LastWrote {
        LastWrote::Content(Digest::of(own.as_bytes()))
    }

    #[test]
    fn what_the_integrations_wrote_is_known_as_rwvs_until_a_person_changes_it() {
        let mut project = Project::new();
        project.authored();
        write(&project.dir(), "Cargo.lock", "by a tool\n");
        project.with(|files| notes::authored(files, &[])).unwrap();
        for (path, integration) in SHARED {
            let region = project.region(path, managed(integration));
            let as_it_stands = |project: &Project| {
                let (mut rwvs, _) = project.split(path);
                let text = rwvs.remove(&managed(integration)).unwrap().file;
                LastWrote::Content(text.unwrap().digest)
            };
            let last = project.last_wrote(&region).unwrap();
            assert_eq!(last, as_it_stands(&project), "{path}");
            let (from, to) = match path {
                "app.code-workspace" => ("(primary)", "(mine)"),
                _ => (LIB, "github/acme/mine"),
            };
            project.change(path, from, to);
            assert_eq!(project.last_wrote(&region).unwrap(), last, "{path}");
            assert_ne!(last, as_it_stands(&project), "{path}");
            project.change(path, to, from);
        }
        let of_a_tool = project.last_wrote(&project.file("Cargo.lock")).unwrap();
        assert_eq!(of_a_tool, LastWrote::NoRecord);

        let off = manifest("[integrations.cargo-workspace]\nenabled = false\n");
        (project.was, project.will_be) = (off.clone(), off);
        project.with(|files| notes::authored(files, &[])).unwrap();
        let region = project.region("Cargo.toml", managed("cargo-workspace"));
        assert_eq!(project.last_wrote(&region).unwrap(), LastWrote::NoRecord);
    }

    #[test]
    fn what_changed_while_the_tools_ran_is_what_they_wrote_and_nothing_else_is() {
        let project = Project::new();
        project.authored();
        write(&project.dir(), "uv.lock", "stood before\n");
        write(&project.dir(), "Cargo.lock", "stood before\n");
        project.with(|files| {
            let open = ProjectFiles::new(
                files.vcs,
                files.session,
                files.project,
                files.was,
                files.will_be,
            );
            let window = notes::Window::open(open).unwrap();
            write(&project.dir(), "package-lock.json", "made\n");
            write(&project.dir(), "Cargo.lock", "brought up to date\n");
            project.change("go.work", LIB, "github/acme/by-go");
            window.close().unwrap();
        });
        let last = |path: &str| project.last_wrote(&project.file(path)).unwrap();
        assert_eq!(last("package-lock.json"), written("made\n"));
        assert_eq!(last("Cargo.lock"), written("brought up to date\n"));
        assert_eq!(last("uv.lock"), LastWrote::NoRecord);
        let of = |path, integration| {
            let last = project.last_wrote(&project.region(path, managed(integration)));
            last.unwrap()
        };
        assert_ne!(of("go.work", "go-work"), LastWrote::NoRecord);
        assert_eq!(of("Cargo.toml", "cargo-workspace"), LastWrote::NoRecord);
    }

    #[test]
    fn a_pin_rwv_took_from_a_member_is_known_until_another_one_is_committed_or_named() {
        let project = Project::new();
        let [one, two, three] = ["1", "2", "3"].map(|n| n.repeat(40));
        let dir = project.dir();
        let member = RepoPath::new(LIB).unwrap();
        let pin = project.region("rwv.lock", Region::Pin(member.clone()));
        let write_as_rwv = |commit: &str, over: &str| {
            let text = lock(&[pin_of(commit)]);
            write(&dir, "rwv.lock", &text);
            let read = LockFile::from_json_str(&text).unwrap();
            let over = LockFile::from_json_str(&lock(&[pin_of(over)])).unwrap();
            crate::owned_state::wrote_lock(&dir, &text, &read, None, Some(&over)).unwrap();
        };
        let known = |project: &Project| {
            let (rwvs, _) = project.split("rwv.lock");
            let file = rwvs[&Region::Pin(member.clone())].file.clone().unwrap();
            match project.last_wrote(&pin).unwrap() {
                LastWrote::Content(digest) => digest == file.digest,
                LastWrote::NoRecord => false,
                LastWrote::ByWord => panic!("nobody named it"),
            }
        };
        commit(&dir, "rwv.lock", &lock(&[pin_of(&one)]));
        write_as_rwv(&two, &one);
        assert!(known(&project));
        project.change("rwv.lock", "invalid/lib", "invalid/moved");
        assert!(known(&project), "only the address of the member is another");
        project.change("rwv.lock", &two, &three);
        assert!(!known(&project), "typed in by hand");

        write_as_rwv(&two, &one);
        commit(&dir, "rwv.lock", &lock(&[pin_of(&three)]));
        write(&dir, "rwv.lock", &lock(&[pin_of(&two)]));
        assert!(
            !known(&project),
            "put back by hand after another was landed"
        );

        write_as_rwv(&two, &three);
        assert!(known(&project));
        let id = |commit: &str| CommitId::parse(commit).unwrap();
        let noted = |set_by| PinWritten {
            pin: id(&two),
            over: Some(id(&three)),
            set_by,
        };
        crate::owned_state::note_pin(&dir, &member, noted(PinSetBy::Unknown)).unwrap();
        project.last_wrote(&pin).unwrap_err();
        crate::owned_state::note_pin(&dir, &member, noted(PinSetBy::Person)).unwrap();
        assert_eq!(project.last_wrote(&pin).unwrap(), LastWrote::ByWord);

        let text = lock(&[pin_of(&two)]);
        let read = LockFile::from_json_str(&text).unwrap();
        crate::owned_state::wrote_lock(&dir, &text, &read, Some(&read), None).unwrap();
        let still = project.last_wrote(&pin).unwrap();
        assert_eq!(still, LastWrote::ByWord, "the pin is as it was before");
        crate::owned_state::note_pin(&dir, &member, noted(PinSetBy::Rwv)).unwrap();
        assert!(known(&project));
    }

    impl Project {
        fn told(&self, accepted: &[(&str, &str)]) -> notes::Told {
            let views = crate::views::Views::new();
            let accepted = accepted.iter();
            let accepted = accepted.map(|(name, text)| {
                let digest = crate::owned_state::owned_digest(text.as_bytes());
                ((*name).to_owned(), digest)
            });
            let accepted = accepted.collect();
            self.with(|files| {
                let root = self.root.path();
                notes::told(files.vcs, &views, files, &self.will_be, root, accepted).unwrap()
            })
        }
    }

    #[test]
    fn of_files_nothing_is_written_down_of_only_a_changed_one_of_rwvs_is_to_be_kept() {
        let project = Project::new();
        project.authored();
        let as_written = project.told(&[]);
        assert!(as_written.uncommitted);
        assert!(as_written.changed_files.is_empty() && as_written.changed_regions.is_empty());
        assert_eq!(as_written.own.regions.len(), SHARED.len());

        project.change("go.work", LIB, "github/acme/mine");
        write(&project.dir(), "Cargo.lock", "committed\n");
        project.commit_all();
        let committed = project.told(&[]);
        assert!(!committed.uncommitted);
        assert!(committed.changed_files.is_empty() && committed.changed_regions.is_empty());
        assert_eq!(committed.own.regions.len(), SHARED.len());

        project.change("Cargo.toml", LIB, "github/acme/mine");
        project.change("package.json", "{", "{\n  \"scripts\": {\"a\": \"b\"},");
        write(&project.dir(), "Cargo.lock", "changed\n");
        write(&project.dir(), "package-lock.json", "new\n");
        write(
            &project.dir(),
            "pyproject.toml",
            "[tool.ruff]\nline-length = 9\n",
        );
        write(&project.dir(), "notes.md", "mine\n");
        let changed = project.told(&[]);
        assert_eq!(changed.changed_regions, ["Cargo.toml"]);
        assert_eq!(changed.changed_files, ["Cargo.lock", "package-lock.json"]);
        assert_eq!(changed.own.regions.len(), SHARED.len() - 1);
        assert!(!changed.own.files.contains_key("notes.md"));

        let known = project.told(&[("Cargo.lock", "before\n")]);
        assert_eq!(known.changed_files, ["package-lock.json"]);
        let before = crate::owned_state::owned_digest(b"before\n");
        assert_eq!(known.own.files["Cargo.lock"], before);
    }

    #[test]
    fn an_uncommitted_pin_nothing_is_written_down_of_is_rwvs_only_where_the_member_stands_on_it() {
        let project = Project::new();
        let lib = project.root.path().join(LIB);
        git(&lib, &["init", "-q", "--initial-branch=main"]);
        let stands_on = commit(&lib, "a", "a\n");
        let [one, two] = ["1", "2"].map(|n| n.repeat(40));
        let member = RepoPath::new(LIB).unwrap();
        commit(&project.dir(), "rwv.lock", &lock(&[pin_of(&one)]));
        assert!(!project.told(&[]).uncommitted);
        write(
            &project.dir(),
            "rwv.lock",
            &lock(&[pin_of(stands_on.as_str())]),
        );
        let told = project.told(&[]);
        let noted = PinWritten {
            pin: stands_on.clone(),
            over: Some(CommitId::parse(&one).unwrap()),
            set_by: PinSetBy::Rwv,
        };
        assert_eq!(told.own.pins, BTreeMap::from([(member.clone(), noted)]));
        assert!(told.maybe_theirs.is_empty() && told.own.files.contains_key("rwv.lock"));
        write(&project.dir(), "rwv.lock", &lock(&[pin_of(&two)]));
        let told = project.told(&[]);
        assert!(told.own.pins.is_empty());
        assert_eq!(
            told.maybe_theirs,
            [format!("the pin of {member} in rwv.lock")]
        );
        write(&project.dir(), "rwv.lock", "<<<<<<< ours\n");
        let told = project.told(&[]);
        assert_eq!(told.maybe_theirs, ["rwv.lock"]);
        assert!(told.own.files.is_empty());
    }
}
