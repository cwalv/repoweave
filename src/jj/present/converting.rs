//! jj's own working copy, opened on a store that converts what it reads for a
//! file and writes from one as git would. jj then records the size and time
//! of the converted file, and `.jj` stays one the `jj` command reads.

use super::filters::{self, Converter};
use super::{gits_encodings, index, modes};
use crate::jj::engine::tree_value;
use crate::jj::{failed, OrFailed};
use crate::vcs::VcsError;
use futures::stream::BoxStream;
use futures::{AsyncRead, AsyncReadExt as _, StreamExt as _};
use gix::bstr::BStr;
use gix::index::entry::{Mode, Stage, Stat};
use jj_lib::backend::{
    Backend, BackendError, BackendResult, ChangeId, Commit as CommitData, CommitId, CopyHistory,
    CopyId, CopyRecord, FileId, MergedTreeValueExt as _, RelatedCopy, SigningFn, SymlinkId, Tree,
    TreeId, TreeValue,
};
use jj_lib::commit::Commit;
use jj_lib::conflicts;
use jj_lib::matchers::{EverythingMatcher, PrefixMatcher};
use jj_lib::merge::Merge;
use jj_lib::merged_tree::MergedTree;
use jj_lib::merged_tree_builder::MergedTreeBuilder;
use jj_lib::object_id::ObjectId as _;
use jj_lib::op_store::OperationId;
use jj_lib::ref_name::{WorkspaceName, WorkspaceNameBuf};
use jj_lib::repo_path::{RepoPath, RepoPathBuf};
use jj_lib::settings::UserSettings;
use jj_lib::store::Store;
use jj_lib::working_copy::{
    CheckoutError, CheckoutStats, LockedWorkingCopy, ResetError, SnapshotError, SnapshotOptions,
    SnapshotStats, WorkingCopy, WorkingCopyFactory, WorkingCopyStateError,
};
use jj_lib::workspace::Workspace;
use pollster::FutureExt as _;
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

mod spelling;

/// Who rwv's operations are by, in jj's log.
pub(in crate::jj) const OPERATOR: &str = "rwv";

const READY: &str = "rwv-converted";
const REPAIRED: &str = "rwv-repaired";
const HEAL: &str = "take in what jj did";

/// Wait until what is written next in the checkout `dir` is dated a later
/// millisecond than every file written so far. jj reads a file again that is
/// no older, in milliseconds, than its record of the files, and the `jj`
/// command would then store it unconverted. A filesystem's clock may step by
/// more than a millisecond, so it is asked. Windows leaves the date of a file
/// alone where nothing is written to it.
fn let_the_clock_step(dir: &Path) -> std::io::Result<()> {
    let probe = dir.join(".jj").join("rwv-clock");
    let now = || -> std::io::Result<u128> {
        std::fs::write(&probe, "x")?;
        let written = std::fs::metadata(&probe)?.modified()?;
        let since = written.duration_since(SystemTime::UNIX_EPOCH);
        Ok(since.unwrap_or_default().as_millis())
    };
    let last = now()?;
    while now()? == last {
        std::thread::sleep(Duration::from_millis(1));
    }
    std::fs::remove_file(&probe)
}

type Later<'t, T> = Pin<Box<dyn Future<Output = T> + Send + 't>>;
type Boxed = Box<dyn std::error::Error + Send + Sync>;
type FileReader = Pin<Box<dyn AsyncRead + Send>>;

fn lock<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Conversions for one checkout or one snapshot.
struct Conversion {
    converter: Converter<'static>,
    /// Paths jj is to have as git stores them: conflicts, which it merges and
    /// reads back itself.
    as_stored: BTreeSet<String>,
}

/// Files converted before the move that writes them.
#[derive(Default)]
struct Ready {
    dir: Option<PathBuf>,
    files: HashMap<(String, String), PathBuf>,
}

impl Ready {
    fn clear(&mut self) {
        self.files.clear();
        if let Some(dir) = self.dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

impl Drop for Ready {
    fn drop(&mut self) {
        self.clear();
    }
}

/// The store below a checkout's working copy: the real one but where `now` is
/// set.
struct Converting {
    real: Arc<Store>,
    now: Arc<Mutex<Option<Conversion>>>,
    ready: Arc<Mutex<Ready>>,
}

impl std::fmt::Debug for Converting {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Converting")
    }
}

/// jj's asynchronous reader, read where it stands.
struct InPlace<'a>(&'a mut (dyn AsyncRead + Send + Unpin));

impl Read for InPlace<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf).block_on()
    }
}

impl Converting {
    fn real(&self) -> &dyn Backend {
        self.real.backend()
    }

    fn converts(&self, path: &str) -> bool {
        lock(&self.now)
            .as_ref()
            .is_some_and(|now| !now.as_stored.contains(path))
    }

    fn convert<T>(&self, with: impl FnOnce(&mut Converter<'static>) -> T) -> T {
        with(
            &mut lock(&self.now)
                .as_mut()
                .expect("a conversion is under way")
                .converter,
        )
    }

    async fn read_converted(&self, path: &RepoPath, id: &FileId) -> BackendResult<FileReader> {
        let at = path.as_internal_file_string();
        let unread = |source: Boxed| BackendError::ReadObject {
            object_type: "file".to_owned(),
            hash: id.hex(),
            source,
        };
        let ready = lock(&self.ready)
            .files
            .get(&(at.to_owned(), id.hex()))
            .cloned();
        if let Some(ready) = ready {
            let file = std::fs::File::open(ready).map_err(|e| unread(e.into()))?;
            return Ok(Box::pin(futures::io::AllowStdIo::new(file)));
        }
        let mut reader = self.real().read_file(path, id).await?;
        let mut stored = Vec::new();
        reader
            .read_to_end(&mut stored)
            .await
            .map_err(|e| unread(e.into()))?;
        let file = self
            .convert(|converter| converter.written(at, &stored))
            .map_err(|e| unread(e.into()))?;
        Ok(Box::pin(futures::io::Cursor::new(file)))
    }
}

macro_rules! passed_on {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $out:ty;)*) => {$(
        fn $name<'s, 'a, 't>(&'s self, $($arg: &'a $ty),*) -> Later<'t, BackendResult<$out>>
        where
            's: 't,
            'a: 't,
            Self: 't,
        {
            self.real().$name($($arg),*)
        }
    )*};
}

macro_rules! passed_on_at {
    ($($name:ident($arg:ident: $ty:ty) -> $out:ty;)*) => {$(
        fn $name<'s, 'a, 'b, 't>(
            &'s self,
            path: &'a RepoPath,
            $arg: &'b $ty,
        ) -> Later<'t, BackendResult<$out>>
        where
            's: 't,
            'a: 't,
            'b: 't,
            Self: 't,
        {
            self.real().$name(path, $arg)
        }
    )*};
}

impl Backend for Converting {
    fn name(&self) -> &str {
        self.real().name()
    }

    fn commit_id_length(&self) -> usize {
        self.real().commit_id_length()
    }

    fn change_id_length(&self) -> usize {
        self.real().change_id_length()
    }

    fn root_commit_id(&self) -> &CommitId {
        self.real().root_commit_id()
    }

    fn root_change_id(&self) -> &ChangeId {
        self.real().root_change_id()
    }

    fn empty_tree_id(&self) -> &TreeId {
        self.real().empty_tree_id()
    }

    fn concurrency(&self) -> usize {
        self.real().concurrency()
    }

    fn read_file<'s, 'a, 'b, 't>(
        &'s self,
        path: &'a RepoPath,
        id: &'b FileId,
    ) -> Later<'t, BackendResult<FileReader>>
    where
        's: 't,
        'a: 't,
        'b: 't,
        Self: 't,
    {
        match self.converts(path.as_internal_file_string()) {
            true => Box::pin(self.read_converted(path, id)),
            false => self.real().read_file(path, id),
        }
    }

    fn write_file<'s, 'a, 'b, 't>(
        &'s self,
        path: &'a RepoPath,
        contents: &'b mut (dyn AsyncRead + Send + Unpin),
    ) -> Later<'t, BackendResult<FileId>>
    where
        's: 't,
        'a: 't,
        'b: 't,
        Self: 't,
    {
        let at = path.as_internal_file_string();
        if !self.converts(at) {
            return self.real().write_file(path, contents);
        }
        Box::pin(async move {
            let unwritten = |e: VcsError| BackendError::WriteObject {
                object_type: "file",
                source: e.into(),
            };
            let held = self.convert(|converter| converter.held_already(at));
            if let Some(held) = held.map_err(unwritten)? {
                return Ok(FileId::from_bytes(held.as_bytes()));
            }
            let stored = self
                .convert(|converter| converter.stored(at, &mut InPlace(contents)))
                .map_err(unwritten)?;
            self.real()
                .write_file(path, &mut futures::io::Cursor::new(stored))
                .await
        })
    }

    passed_on_at! {
        read_symlink(id: SymlinkId) -> String;
        write_symlink(target: str) -> SymlinkId;
        read_tree(id: TreeId) -> Tree;
        write_tree(contents: Tree) -> TreeId;
    }

    passed_on! {
        read_copy(id: CopyId) -> CopyHistory;
        write_copy(copy: CopyHistory) -> CopyId;
        get_related_copies(id: CopyId) -> Vec<RelatedCopy>;
        read_commit(id: CommitId) -> CommitData;
    }

    fn write_commit<'s, 'a, 't>(
        &'s self,
        contents: CommitData,
        sign_with: Option<&'a mut SigningFn<'_>>,
    ) -> Later<'t, BackendResult<(CommitId, CommitData)>>
    where
        's: 't,
        'a: 't,
        Self: 't,
    {
        self.real().write_commit(contents, sign_with)
    }

    fn get_copy_records(
        &self,
        paths: Option<&[RepoPathBuf]>,
        root: &CommitId,
        head: &CommitId,
    ) -> BackendResult<BoxStream<'_, BackendResult<CopyRecord>>> {
        self.real().get_copy_records(paths, root, head)
    }

    fn gc<'s, 'a, 't>(
        &'s self,
        heads: &'a [CommitId],
        keep_newer: SystemTime,
    ) -> Later<'t, BackendResult<()>>
    where
        's: 't,
        'a: 't,
        Self: 't,
    {
        self.real().gc(heads, keep_newer)
    }
}

/// Opens a checkout's working copy, of jj's own `local` kind, on a converting
/// store.
pub(in crate::jj) struct Factory;

#[derive(Clone)]
struct Below {
    real: Arc<Store>,
    store: Arc<Store>,
    now: Arc<Mutex<Option<Conversion>>>,
    ready: Arc<Mutex<Ready>>,
    /// The paths of the tree the files hold that have no file of their own, as
    /// the last snapshot or move left them.
    shadowed: Arc<Mutex<BTreeSet<String>>>,
    dir: PathBuf,
}

struct Copy {
    inner: Box<dyn WorkingCopy>,
    below: Below,
}

struct LockedCopy {
    inner: Box<dyn LockedWorkingCopy>,
    /// The tree the working copy stands at now; `old_tree` stays the one it
    /// was locked at.
    at: MergedTree,
    below: Below,
}

fn local() -> Box<dyn WorkingCopyFactory> {
    jj_lib::default_backend_factories::default_working_copy_factory()
}

impl Below {
    fn new(
        real: Arc<Store>,
        dir: &Path,
        settings: &UserSettings,
    ) -> Result<Self, WorkingCopyStateError> {
        let now = Arc::new(Mutex::new(None));
        let ready = Arc::new(Mutex::new(Ready::default()));
        let backend = Box::new(Converting {
            real: real.clone(),
            now: now.clone(),
            ready: ready.clone(),
        });
        let signer = jj_lib::signing_factory::signer_from_settings(settings).map_err(|e| {
            WorkingCopyStateError {
                message: "set jj's signing up".to_owned(),
                err: e.into(),
            }
        })?;
        let store = Store::new(backend, signer, real.merge_options().clone());
        Ok(Self {
            real,
            store,
            now,
            ready,
            shadowed: Arc::default(),
            dir: dir.to_owned(),
        })
    }

    fn git(&self) -> Result<gix::Repository, VcsError> {
        crate::jj::gix_at(&self.dir)
    }

    /// Begin converting for a checkout that takes the files from one tree to
    /// another.
    fn write(&self, from: &MergedTree, to: &MergedTree) -> Result<(), VcsError> {
        let git = self.git()?;
        *lock(&self.now) = Some(Conversion {
            converter: Converter::of_tree(&git, from, to)?,
            as_stored: files_in_conflict(to),
        });
        Ok(())
    }

    /// Begin converting for a snapshot of files last known to hold `was`.
    fn read(&self, was: &MergedTree) -> Result<(), VcsError> {
        *lock(&self.now) = Some(Conversion {
            converter: Converter::of_checkout(&self.git()?)?,
            as_stored: files_in_conflict(was),
        });
        Ok(())
    }

    /// jj leaves a file's executable bit as it was where git ignores the
    /// disk's; git still writes the commit's.
    fn set_ignored_modes(&self, from: &MergedTree, to: &MergedTree) -> Result<(), VcsError> {
        let git = self.git()?;
        if !modes::are_ignored(&git) {
            return Ok(());
        }
        let shadowed = lock(&self.shadowed);
        let mut moved = from.diff(to, &EverythingMatcher);
        while let Some(entry) = moved.next().block_on() {
            let path = entry.path.as_internal_file_string();
            let after = entry.values.or_failed("compare two trees")?.after;
            let Some(TreeValue::File { executable, .. }) = after.as_normal() else {
                continue;
            };
            if stands_in(&self.dir, path) && !shadowed.contains(path) {
                modes::set(&git, &self.dir.join(path), *executable)
                    .or_failed(&format!("write {path}"))?;
            }
        }
        Ok(())
    }

    fn done(&self) -> Conversion {
        lock(&self.now).take().expect("a conversion is under way")
    }

    fn in_real(&self, tree: &MergedTree) -> MergedTree {
        MergedTree::new(
            self.real.clone(),
            tree.tree_ids().clone(),
            tree.labels().clone(),
        )
    }

    fn holding(&self, tree: &MergedTree) -> Commit {
        commit_holding(&self.store, tree)
    }
}

/// A commit of `tree` for jj's working copy, which reads nothing else of it.
pub(in crate::jj) fn commit_holding(store: &Arc<Store>, tree: &MergedTree) -> Commit {
    let root = store.root_commit().block_on();
    let mut data = root.store_commit().as_ref().clone();
    data.root_tree = tree.tree_ids().clone();
    data.conflict_labels = tree.labels().as_merge().clone();
    Commit::new(store.clone(), root.id().clone(), data.into())
}

/// `found`, a snapshot on `was`, as a merge of as many sides: jj drops those
/// left equal, and a file read again as in conflict has a value for each.
fn with_the_sides_of(was: &MergedTree, found: &MergedTree) -> MergedTree {
    let (sides, ids) = (was.tree_ids().num_sides(), found.tree_ids());
    if ids.num_sides() >= sides {
        return found.clone();
    }
    let mut ids: Vec<_> = ids.iter().cloned().collect();
    ids.resize(sides * 2 - 1, ids[0].clone());
    MergedTree::new(
        found.store().clone(),
        Merge::from_vec(ids),
        was.labels().clone(),
    )
}

fn files_in_conflict(tree: &MergedTree) -> BTreeSet<String> {
    tree.conflicts()
        .map(|(path, _)| path.as_internal_file_string().to_owned())
        .collect()
        .block_on()
}

/// Whether a file stands at `path` in the checkout `top` itself: one behind a
/// link above it is another directory's.
fn stands_in(top: &Path, path: &str) -> bool {
    let stands = top.join(path).symlink_metadata();
    stands.is_ok_and(|meta| meta.is_file()) && index::cut_off_by(top, path).is_none()
}

impl WorkingCopyFactory for Factory {
    fn init_working_copy(
        &self,
        store: Arc<Store>,
        dir: PathBuf,
        state: PathBuf,
        operation: OperationId,
        name: WorkspaceNameBuf,
        settings: &UserSettings,
    ) -> Result<Box<dyn WorkingCopy>, WorkingCopyStateError> {
        let below = Below::new(store, &dir, settings)?;
        let inner = local().init_working_copy(
            below.store.clone(),
            dir,
            state,
            operation,
            name,
            settings,
        )?;
        Ok(Box::new(Copy { inner, below }))
    }

    fn load_working_copy(
        &self,
        store: Arc<Store>,
        dir: PathBuf,
        state: PathBuf,
        settings: &UserSettings,
    ) -> Result<Box<dyn WorkingCopy>, WorkingCopyStateError> {
        let below = Below::new(store, &dir, settings)?;
        let inner = local().load_working_copy(below.store.clone(), dir, state, settings)?;
        Ok(Box::new(Copy { inner, below }))
    }
}

impl WorkingCopy for Copy {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn workspace_name(&self) -> &WorkspaceName {
        self.inner.workspace_name()
    }

    fn operation_id(&self) -> &OperationId {
        self.inner.operation_id()
    }

    fn tree(&self) -> Result<&MergedTree, WorkingCopyStateError> {
        self.inner.tree()
    }

    fn sparse_patterns(&self) -> Result<&[RepoPathBuf], WorkingCopyStateError> {
        self.inner.sparse_patterns()
    }

    fn start_mutation<'s, 't>(
        &'s self,
    ) -> Pin<Box<dyn Future<Output = Result<Box<dyn LockedWorkingCopy>, WorkingCopyStateError>> + 't>>
    where
        's: 't,
        Self: 't,
    {
        let below = self.below.clone();
        let inner = self.inner.start_mutation();
        Box::pin(async move {
            let inner = inner.await?;
            let at = inner.old_tree().clone();
            Ok(Box::new(LockedCopy { inner, at, below }) as Box<dyn LockedWorkingCopy>)
        })
    }
}

impl LockedCopy {
    /// `found`, a snapshot's tree, with each conflicted file read again as git
    /// would store it: jj read it as it stands on disk.
    fn read_conflicts(
        &self,
        mut conversion: Conversion,
        found: MergedTree,
    ) -> Result<MergedTree, VcsError> {
        let was = &self.at;
        let mut values = Vec::new();
        for path in &conversion.as_stored {
            let converter = &mut conversion.converter;
            if !converter.rewrites(path)? {
                continue;
            }
            let what = format!("read the conflict in {path}");
            let at = RepoPathBuf::from_internal_string(path.as_str()).or_failed(&what)?;
            let before = was.path_value(&at).block_on().or_failed(&what)?;
            let as_on_disk = found.path_value(&at).block_on().or_failed(&what)?;
            // rwv writes no conflict git is asked to convert, so a `jj` command wrote this one, as
            // git stores it.
            if converter.asks_git(path)? && !as_on_disk.is_resolved() {
                continue;
            }
            let file = self.below.dir.join(path);
            let stands = stands_in(&self.below.dir, path);
            let shown = conflicts::try_materialize_file_conflict_value(
                &self.below.real,
                &at,
                &before,
                was.labels(),
            )
            .block_on()
            .or_failed(&what)?;
            let Some(shown) = shown.filter(|_| stands) else {
                continue;
            };
            let marker_len = conflicts::choose_materialized_conflict_marker_len(&shown.contents);
            let bytes = std::fs::read(&file).or_failed(&what)?;
            let parse = |text: &[u8]| {
                conflicts::update_from_content(
                    &shown.unsimplified_ids,
                    &self.below.real,
                    &at,
                    text,
                    marker_len,
                )
                .block_on()
                .or_failed(&what)
            };
            // A clean program takes a file with markers for new content, which would end the
            // conflict, so the markers are looked for before one runs.
            let mut now = parse(&converter.stored_unfiltered(path, &mut &bytes[..])?)?;
            if now.is_resolved() {
                now = parse(&converter.stored(path, &mut &bytes[..])?)?;
            }
            let value = match now.into_resolved() {
                Ok(None) => Merge::absent(),
                Ok(Some(id)) => Merge::normal(TreeValue::File {
                    id,
                    executable: match as_on_disk.as_normal() {
                        Some(TreeValue::File { executable, .. }) => *executable,
                        _ => shown.executable.unwrap_or(false),
                    },
                    copy_id: CopyId::placeholder(),
                }),
                Err(now) if now == shown.unsimplified_ids => before,
                Err(now) => before.with_new_file_ids(&now),
            };
            values.push((at, value));
        }
        let is_open = values.iter().any(|(_, value)| !value.is_resolved());
        let mut read = MergedTreeBuilder::new(match is_open {
            true => with_the_sides_of(was, &found),
            false => found,
        });
        for (at, value) in values {
            read.set_or_remove_merge(at, value)
                .or_failed("read the conflicts")?;
        }
        read.write_tree().block_on().or_failed("read the conflicts")
    }

    /// `found`, a snapshot's tree, with each link that stands as a file: jj asks
    /// the system whether links can be made, and git its settings.
    fn read_links(&self, found: MergedTree) -> Result<MergedTree, VcsError> {
        const WHAT: &str = "read a link";
        let git = self.below.git()?;
        if !modes::links_are_files(&git) {
            return Ok(found);
        }
        let index = index::open(&git)?;
        let links = index
            .entries()
            .iter()
            .filter(|entry| entry.mode == Mode::SYMLINK && entry.stage() == Stage::Unconflicted);
        let mut read = MergedTreeBuilder::new(found.clone());
        for path in links.map(|entry| entry.path(&index).to_string()) {
            let at = RepoPathBuf::from_internal_string(path.as_str()).or_failed(WHAT)?;
            let held = found.path_value(&at).block_on().or_failed(WHAT)?;
            if !matches!(held.as_normal(), Some(TreeValue::File { .. })) {
                continue;
            }
            if let Some(link) = index::stored(&git, &index, &path)?.and_then(|f| tree_value(&f)) {
                read.set_or_remove(at, Some(link));
            }
        }
        read.write_tree().block_on().or_failed(WHAT)
    }

    /// Convert the conflicted files jj has just written as git stores them.
    fn convert_conflicts(&self, conversion: &mut Conversion) -> Result<(), VcsError> {
        for path in &conversion.as_stored {
            let file = self.below.dir.join(path);
            let stands = stands_in(&self.below.dir, path);
            if stands && conversion.converter.rewrites(path)? {
                let what = format!("write the conflict in {path}");
                let shown = std::fs::read(&file).or_failed(&what)?;
                let converted = conversion.converter.written(path, &shown)?;
                std::fs::write(&file, converted).or_failed(&what)?;
            }
        }
        Ok(())
    }

    async fn snapshot_converted(
        &mut self,
        options: &SnapshotOptions<'_>,
    ) -> Result<(MergedTree, SnapshotStats), SnapshotError> {
        let other = |e: VcsError| SnapshotError::Other {
            message: "convert the files".to_owned(),
            err: e.into(),
        };
        let below = self.below.clone();
        below.read(&self.at).map_err(other)?;
        let found = self.inner.snapshot(options).await;
        let conversion = below.done();
        let (found, stats) = found?;
        let tree = self.read_respelled(below.in_real(&found)).map_err(other)?;
        let mut tree = self.read_links(tree).map_err(other)?;
        if !conversion.as_stored.is_empty() {
            tree = self.read_conflicts(conversion, tree).map_err(other)?;
        }
        if tree.tree_ids_and_labels() != found.tree_ids_and_labels() {
            self.inner
                .reset(&below.holding(&tree))
                .await
                .map_err(|e| SnapshotError::Other {
                    message: "keep the conflicts".to_owned(),
                    err: e.into(),
                })?;
        }
        self.at = below.holding(&tree).tree();
        Ok((tree, stats))
    }

    async fn check_out_converted(
        &mut self,
        commit: &Commit,
    ) -> Result<CheckoutStats, CheckoutError> {
        let other = |e: VcsError| CheckoutError::Other {
            message: "convert the files".to_owned(),
            err: e.into(),
        };
        let below = self.below.clone();
        let to = below.holding(&commit.tree());
        let from = self.at.clone();
        below.write(&from, &to.tree()).map_err(other)?;
        let stats = self.write_files(&to).await;
        let mut conversion = below.done();
        lock(&below.ready).clear();
        let stats = stats?;
        self.at = to.tree();
        self.convert_conflicts(&mut conversion).map_err(other)?;
        below.set_ignored_modes(&from, &to.tree()).map_err(other)?;
        let_the_clock_step(&below.dir)
            .or_failed("date the files")
            .map_err(other)?;
        Ok(stats)
    }
}

impl LockedWorkingCopy for LockedCopy {
    fn old_operation_id(&self) -> &OperationId {
        self.inner.old_operation_id()
    }

    fn old_tree(&self) -> &MergedTree {
        self.inner.old_tree()
    }

    fn rename_workspace(&mut self, name: WorkspaceNameBuf) {
        self.inner.rename_workspace(name);
    }

    fn sparse_patterns(&self) -> Result<&[RepoPathBuf], WorkingCopyStateError> {
        self.inner.sparse_patterns()
    }

    fn snapshot<'s, 'a, 't>(
        &'s mut self,
        options: &'a SnapshotOptions<'_>,
    ) -> Later<'t, Result<(MergedTree, SnapshotStats), SnapshotError>>
    where
        's: 't,
        'a: 't,
        Self: 't,
    {
        Box::pin(self.snapshot_converted(options))
    }

    fn check_out<'s, 'a, 't>(
        &'s mut self,
        commit: &'a Commit,
    ) -> Later<'t, Result<CheckoutStats, CheckoutError>>
    where
        's: 't,
        'a: 't,
        Self: 't,
    {
        Box::pin(self.check_out_converted(commit))
    }

    fn reset<'s, 'a, 't>(&'s mut self, commit: &'a Commit) -> Later<'t, Result<(), ResetError>>
    where
        's: 't,
        'a: 't,
        Self: 't,
    {
        Box::pin(async move {
            let to = self.below.holding(&commit.tree());
            self.inner.reset(&to).await?;
            self.at = to.tree();
            Ok(())
        })
    }

    fn recover<'s, 'a, 't>(&'s mut self, commit: &'a Commit) -> Later<'t, Result<(), ResetError>>
    where
        's: 't,
        'a: 't,
        Self: 't,
    {
        Box::pin(async move {
            let to = self.below.holding(&commit.tree());
            self.inner.recover(&to).await?;
            self.at = to.tree();
            Ok(())
        })
    }

    fn set_sparse_patterns<'s, 't>(
        &'s mut self,
        patterns: Vec<RepoPathBuf>,
    ) -> Later<'t, Result<CheckoutStats, CheckoutError>>
    where
        's: 't,
        Self: 't,
    {
        self.inner.set_sparse_patterns(patterns)
    }

    fn finish<'t>(
        self: Box<Self>,
        operation: OperationId,
    ) -> Later<'t, Result<Box<dyn WorkingCopy>, WorkingCopyStateError>>
    where
        Self: 't,
    {
        Box::pin(async move {
            let inner = self.inner.finish(operation).await?;
            let below = self.below;
            Ok(Box::new(Copy { inner, below }) as Box<dyn WorkingCopy>)
        })
    }
}

fn not_ours() -> VcsError {
    failed("convert the files", "the working copy is not rwv's")
}

fn below(ws: &Workspace) -> Result<&Below, VcsError> {
    let copy: Option<&Copy> = ws.working_copy().downcast_ref();
    copy.map(|copy| &copy.below).ok_or_else(not_ours)
}

fn below_locked(files: &dyn LockedWorkingCopy) -> Result<&Below, VcsError> {
    let copy: Option<&LockedCopy> = files.downcast_ref();
    copy.map(|copy| &copy.below).ok_or_else(not_ours)
}

/// The paths of the tree `files` stand at that are another path's file on this
/// disk.
pub(in crate::jj) fn without_a_file(
    files: &dyn LockedWorkingCopy,
) -> Result<BTreeSet<String>, VcsError> {
    Ok(lock(&below_locked(files)?.shadowed).clone())
}

/// Convert what a move of `files` from one tree to another will write, refusing
/// what cannot be converted. Called before the move writes anything, so that a
/// filter program that fails leaves the checkout as it was. The paths
/// `fileless` of `from` have no file of their own.
pub(in crate::jj) fn prepare(
    files: &dyn LockedWorkingCopy,
    from: &MergedTree,
    to: &MergedTree,
    fileless: BTreeSet<String>,
) -> Result<(), VcsError> {
    let below = below_locked(files)?;
    *lock(&below.shadowed) = fileless;
    let git = below.git()?;
    let dir = below.dir.join(".jj").join(READY);
    let mut ready = lock(&below.ready);
    ready.clear();
    if dir.exists() {
        std::fs::remove_dir_all(&dir).or_failed("drop what a killed move left")?;
    }
    let mut converter = Converter::of_tree(&git, from, to)?;
    let held = files.sparse_patterns().or_failed("convert the files")?;
    let held = PrefixMatcher::new(held);
    let mut moved = from.diff(to, &held);
    while let Some(entry) = moved.next().block_on() {
        let path = entry.path.as_internal_file_string().to_owned();
        let after = entry.values.or_failed("compare two trees")?.after;
        let is_file = after.is_present() && after.to_file_id_merge().is_some();
        if !is_file || !converter.rewrites(&path)? {
            continue;
        }
        let Some(TreeValue::File { id, .. }) = after.as_normal() else {
            converter.refuse_a_conflict(&path)?;
            continue;
        };
        let stored = index::text(&git, gix::ObjectId::from_bytes_or_panic(id.as_bytes()))?;
        let converted = converter.written(&path, &stored)?;
        if converter.runs_a_program(&path)? {
            let what = format!("write {path}");
            if ready.dir.is_none() {
                std::fs::create_dir(&dir).or_failed(&what)?;
                ready.dir = Some(dir.clone());
            }
            let at = dir.join(ready.files.len().to_string());
            std::fs::write(&at, converted).or_failed(&what)?;
            ready.files.insert((path, id.hex()), at);
        }
    }
    Ok(())
}

/// A file to stand in place of one that holds the same content otherwise: as
/// another program's jj, which converts nothing, left it, or stored apart from
/// a sibling's.
pub(in crate::jj) struct Repair {
    pub(in crate::jj) path: String,
    pub(in crate::jj) mode: Mode,
    /// What git stores for it.
    pub(in crate::jj) id: gix::ObjectId,
    pub(in crate::jj) seen: Option<Stat>,
    /// The file as git writes it; `None` where a repair cut short wrote it and
    /// the index was not told.
    pub(in crate::jj) whole: Option<PathBuf>,
}

impl Repair {
    pub(in crate::jj) fn writes(&self) -> bool {
        self.whole.is_some()
    }
}

/// The repairs of one checkout, converted; what no rename has put in place goes
/// with them.
pub(in crate::jj) struct Repairs {
    dir: PathBuf,
    pub(in crate::jj) files: Vec<Repair>,
    _ready: Ready,
}

/// Whether the operation that last wrote the files of `ws` was not rwv's.
pub(in crate::jj) fn left_by_another(ws: &Workspace) -> Result<bool, VcsError> {
    let operation = ws
        .repo_loader()
        .load_operation(ws.working_copy().operation_id())
        .block_on()
        .or_failed(HEAL)?;
    Ok(operation.metadata().username != OPERATOR)
}

/// Whether git calls the file at `path` edited for its size alone.
fn of_another_size(index: &gix::index::File, path: &str, seen: Option<Stat>) -> bool {
    let entry = index.entry_by_path(BStr::new(path));
    entry.is_some_and(|entry| seen.is_some_and(|seen| seen.size != entry.stat.size))
}

/// What is to be undone of what another program's jj left in the files of `ws`:
/// one it wrote as git stores it is to be written as git writes it.
pub(in crate::jj) fn repairs(ws: &Workspace, dir: &Path) -> Result<Repairs, VcsError> {
    let git = crate::jj::gix_at(dir)?;
    let index = index::open(&git)?;
    let mut converter = Converter::beside(&git, &index)?;
    let tree = ws.working_copy().tree().or_failed(HEAL)?;
    let staged = dir.join(".jj").join(REPAIRED);
    if staged.exists() {
        std::fs::remove_dir_all(&staged).or_failed("drop what a killed repair left")?;
    }
    let mut ready = Ready::default();
    let mut found = Vec::new();
    for (path, (mode, id)) in filters::files_of(&git, tree)? {
        let at = dir.join(&path);
        if !stands_in(dir, &path) || !converter.rewrites(&path)? {
            continue;
        }
        if converter.asks_git(&path)? {
            gits_encodings::tell_of_a_stored_form(&git, &mut converter, &index, &path)?;
            continue;
        }
        let what = format!("write {path} as git does");
        let seen = filters::stat_of(&at);
        let file = std::fs::read(&at).or_failed(&what)?;
        let stored = index::text(&git, id)?;
        let to_git = match file == stored || of_another_size(&index, &path, seen) {
            true => converter.stored(&path, &mut &file[..]).ok(),
            false => continue,
        };
        let is_clean = to_git.as_ref() == Some(&stored);
        // Git takes a file of either line ends for the one it would write. What a
        // filter keeps apart, or git cannot read, is of no use as it is stored.
        let is_of_no_use =
            file == stored && (to_git.is_none() || is_clean && converter.runs_a_program(&path)?);
        if !is_of_no_use {
            if is_clean && of_another_size(&index, &path, seen) {
                found.push(Repair {
                    path,
                    mode,
                    id,
                    seen,
                    whole: None,
                });
            }
            continue;
        }
        let converted = converter.written(&path, &file)?;
        if converted == file {
            continue;
        }
        if ready.dir.is_none() {
            std::fs::create_dir(&staged).or_failed(&what)?;
            ready.dir = Some(staged.clone());
        }
        let whole = staged.join(found.len().to_string());
        std::fs::write(&whole, converted).or_failed(&what)?;
        let permissions = std::fs::metadata(&at).or_failed(&what)?.permissions();
        std::fs::set_permissions(&whole, permissions).or_failed(&what)?;
        found.push(Repair {
            path,
            mode,
            id,
            seen,
            whole: Some(whole),
        });
    }
    Ok(Repairs {
        dir: dir.to_path_buf(),
        files: found,
        _ready: ready,
    })
}

/// Whether the file is the one it was, whatever other names it was given or
/// moved to since.
pub(in crate::jj) fn unwritten_since(was: Option<Stat>, now: Option<Stat>) -> bool {
    let content = |stat: Stat| (stat.mtime, stat.size, stat.ino);
    was.is_some() && was.map(content) == now.map(content)
}

impl Repairs {
    /// None yet of the checkout at `dir`, with the new directory `name` of its
    /// `.jj` to make them ready in.
    pub(in crate::jj) fn ready_in(dir: &Path, name: &str) -> Result<(Self, PathBuf), VcsError> {
        const WHAT: &str = "make files ready";
        let at = dir.join(".jj").join(name);
        if at.exists() {
            std::fs::remove_dir_all(&at).or_failed(WHAT)?;
        }
        std::fs::create_dir_all(&at).or_failed(WHAT)?;
        let ready = Ready {
            dir: Some(at.clone()),
            files: HashMap::new(),
        };
        let none = Self {
            dir: dir.to_path_buf(),
            files: Vec::new(),
            _ready: ready,
        };
        Ok((none, at))
    }

    /// Put each file in place, but one written to since it was read, and tell
    /// the index of them.
    pub(in crate::jj) fn make(
        &self,
        step: impl Fn(&str) -> Result<(), VcsError>,
    ) -> Result<(), VcsError> {
        let mut rewritten = Vec::new();
        for repair in &self.files {
            let at = self.dir.join(&repair.path);
            step("repair-file-converted")?;
            if !unwritten_since(repair.seen, filters::stat_of(&at)) {
                continue;
            }
            let Some(whole) = &repair.whole else {
                rewritten.push((repair.path.clone(), repair.id, repair.seen));
                continue;
            };
            let what = format!("write {} as git does", repair.path);
            let wrote = filters::stat_of(whole);
            std::fs::rename(whole, &at).or_failed(&what)?;
            // Renamed onto another name of the same file, it keeps both, and the
            // file's ctime would move as the ready one goes.
            if repair.seen.map(|seen| seen.ino) == wrote.map(|wrote| wrote.ino) {
                let _ = std::fs::remove_file(whole);
            }
            step("repair-file-replaced")?;
            let stands = filters::stat_of(&at).filter(|now| unwritten_since(wrote, Some(*now)));
            rewritten.push((repair.path.clone(), repair.id, stands));
        }
        tell_the_index(&crate::jj::gix_at(&self.dir)?, &rewritten)?;
        step("repair-index-told")
    }
}

/// Have the next snapshot read every file of `ws` again: it stores anew what
/// another program's jj stored unconverted.
pub(in crate::jj) fn read_again(ws: &mut Workspace) -> Result<(), VcsError> {
    let last = ws.working_copy().operation_id().clone();
    let tree = ws.working_copy().tree().or_failed(HEAL)?.clone();
    let holding = below(ws)?.holding(&tree);
    let mut locked = ws
        .start_working_copy_mutation()
        .block_on()
        .or_failed(HEAL)?;
    let files = locked.locked_wc();
    files.recover(&holding).block_on().or_failed(HEAL)?;
    locked.finish(last).block_on().or_failed(HEAL)
}

/// Git calls a file of another size than its entry records edited without
/// reading it, so the entries of files written anew take their stat data.
fn tell_the_index(
    git: &gix::Repository,
    rewritten: &[(String, gix::ObjectId, Option<Stat>)],
) -> Result<(), VcsError> {
    if rewritten.is_empty() {
        return Ok(());
    }
    let _lock = index::lock(git)?;
    let mut state = index::open(git)?;
    for (path, id, stat) in rewritten {
        let at = state.entry_index_by_path_and_stage(BStr::new(path), Stage::Unconflicted);
        let entry = at.map(|n| &mut state.entries_mut()[n]);
        if let Some(entry) = entry.filter(|entry| entry.id == *id) {
            entry.stat = stat.unwrap_or_default();
        }
    }
    index::write(git, &mut state)
}
