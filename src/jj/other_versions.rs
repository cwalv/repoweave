//! A store that a jj of another release wrote to. What a newer one put there
//! that ours does not know, our next write would drop; and one before 0.45
//! drops git's HEAD of every checkout but the primary's, after which a newer
//! one starts a new commit in each and leaves its work on the old one.

mod fields;

use super::engine::{self, JjId};
use super::present::head;
use super::{failed, OrFailed};
use crate::path_spelling::printed_path;
use crate::tool_program::ToolProgram;
use crate::vcs::{OutdatedTool, VcsError};
use jj_lib::backend::CommitId;
use jj_lib::object_id::ObjectId as _;
use jj_lib::op_heads_store::OpHeadsStore as _;
use jj_lib::op_store::{OpStore as _, OperationId, RefTarget, RootOperationData, ViewId};
use jj_lib::operation::Operation;
use jj_lib::ref_name::{WorkspaceName, WorkspaceNameBuf};
use jj_lib::repo::{ReadonlyRepo, Repo as _, RepoLoader};
use jj_lib::simple_op_heads_store::SimpleOpHeadsStore;
use jj_lib::simple_op_store::SimpleOpStore;
use jj_lib::store::Store;
use jj_lib::view::View;
use pollster::FutureExt as _;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const OURS: &str = "0.48.0";
const OLDEST: (u32, u32) = (0, 45);
const OPEN: &str = "open jj's store";

fn version_in(said: &str) -> Option<&str> {
    said.trim().strip_prefix("jj ")
}

fn release_of(version: &str) -> Option<(u32, u32)> {
    let mut numbers = version.split('.').map(str::parse);
    Some((numbers.next()?.ok()?, numbers.next()?.ok()?))
}

fn version_of(jj: &ToolProgram) -> Option<String> {
    let out = jj.command().arg("--version").output().ok()?;
    version_in(&String::from_utf8_lossy(&out.stdout)).map(str::to_owned)
}

/// The `jj` on `PATH`, where it is older than [`OLDEST`].
pub(super) fn too_old_on_path() -> Option<OutdatedTool> {
    let jj = ToolProgram::find("jj")?;
    let installed = version_of(&jj)?;
    let (major, minor) = OLDEST;
    (release_of(&installed)? < OLDEST).then(|| OutdatedTool {
        tool: "jj",
        path: jj.path().to_path_buf(),
        installed,
        minimum: format!("{major}.{minor}"),
        harm: "run in a workweave it moves files without telling git, and each write of it \
               drops from the store where the workweaves' HEADs stand, so that a newer jj then \
               starts a new commit there and leaves the work on the old one",
    })
}

/// What the operation `id` of the store in `home`, whose view is `view`, holds
/// that our jj does not know. What cannot be read here is left for jj-lib to
/// refuse.
fn unknown_in(home: &Path, id: &OperationId, view: &ViewId) -> Option<String> {
    let store = home.join(".jj").join("repo").join("op_store");
    let read = |kind: &str, name: String| std::fs::read(store.join(kind).join(name)).ok();
    let in_operation = read("operations", id.hex())
        .and_then(|file| fields::unknown_in_operation(&file))
        .map(|field| format!("operation field {field}"));
    let field = in_operation.or_else(|| {
        let field = fields::unknown_in_view(&read("views", view.hex())?)?;
        Some(format!("view field {field}"))
    })?;
    let mut id = id.hex();
    id.truncate(crate::vcs::CommitId::SHORT_WIDTH);
    Some(format!("operation {id} holds {field}"))
}

/// `unknown`, beside the versions of jj there are here.
fn a_newer_wrote(unknown: &str) -> String {
    let on_path = ToolProgram::find("jj")
        .and_then(|jj| version_of(&jj))
        .map(|version| format!("; the `jj` on PATH is {version}"))
        .unwrap_or_default();
    format!("{unknown}, which jj {OURS}, the one in this rwv, does not know{on_path}")
}

fn refusal(home: &Path, unknown: &str) -> VcsError {
    failed(
        format!("open jj's store in {}", home.display()),
        format!(
            "a newer jj wrote to it: {}. A write by this rwv would drop that from the store; use \
             an rwv with a jj as new as the one that wrote it",
            a_newer_wrote(unknown),
        ),
    )
}

/// What the latest operations of the store in `home` hold that our jj does not
/// know, read before anything of it is opened. Where there is no store yet, or
/// half of one, that is nothing.
fn unknown_at_head(home: &Path) -> Option<String> {
    let store = home.join(".jj").join("repo");
    let operations = SimpleOpStore::load(
        &store.join("op_store"),
        RootOperationData {
            root_commit_id: CommitId::from_bytes(&[0; 20]),
        },
    );
    let heads = SimpleOpHeadsStore::load(&store.join("op_heads"));
    let heads = heads.get_op_heads().block_on().ok()?;
    heads.into_iter().find_map(|id| {
        let operation = operations.read_operation(&id).block_on().ok()?;
        unknown_in(home, &id, &operation.view_id)
    })
}

/// Refuse to write to the store in `home` where a newer jj wrote its latest
/// operations.
pub(super) fn refuse_a_newer(home: &Path) -> Result<(), VcsError> {
    match unknown_at_head(home) {
        Some(unknown) => Err(refusal(home, &unknown)),
        None => Ok(()),
    }
}

/// Whether [`refuse_a_newer`] refuses the store in `home`. jj-lib panics on a
/// target of a ref that it does not know, so a verb that only reads does not
/// ask it for that store's view.
pub(super) fn is_by_a_newer(home: &Path) -> bool {
    unknown_at_head(home).is_some()
}

/// What a verb that only reads says of a store [`refuse_a_newer`] refuses.
pub(super) fn written_by_a_newer(home: &Path) -> Option<String> {
    let unknown = unknown_at_head(home)?;
    Some(format!(
        "a newer jj wrote to jj's store in {}: {}. The next rwv verb that writes there refuses, \
         until rwv has a jj as new as the one that wrote it",
        home.display(),
        a_newer_wrote(&unknown),
    ))
}

/// Whether our jj knows all that `operation`, of the store in `home`, and its
/// view hold. [`refuse_a_newer`] judges the latest operations alone, and
/// jj-lib may panic on the view of an earlier one.
pub(super) fn knows(home: &Path, operation: &Operation) -> bool {
    unknown_in(home, operation.id(), operation.view_id()).is_none()
}

/// The store in `home` at its latest operation: the one read here, which is
/// judged and then loaded, with no lock taken. Of several each is judged, and
/// jj then joins them for the workspace `name`. An operation a newer jj writes
/// after this read is not seen before the next opening.
pub(super) fn load_at_head(
    loader: &RepoLoader,
    name: Option<&WorkspaceName>,
    home: &Path,
) -> Result<Arc<ReadonlyRepo>, VcsError> {
    let heads = loader.op_heads_store().get_op_heads().block_on();
    let mut latest = Vec::new();
    for id in heads.or_failed(OPEN)? {
        let operation = loader.load_operation(&id).block_on().or_failed(OPEN)?;
        if let Some(unknown) = unknown_in(home, &id, operation.view_id()) {
            return Err(refusal(home, &unknown));
        }
        latest.push(operation);
    }
    match latest.as_slice() {
        [one] => loader.load_at(one).block_on(),
        _ => loader.load_at_head(name).block_on(),
    }
    .or_failed(OPEN)
}

struct Dropped {
    name: WorkspaceNameBuf,
    head: JjId,
    dir: PathBuf,
}

/// The checkouts whose HEAD `view` does not hold and whose files jj has on the
/// commit git's HEAD names. One that git moved since is for its own opening to
/// bring along.
fn dropped(
    view: &View,
    store: &Arc<Store>,
    git: &gix::Repository,
) -> Result<Vec<Dropped>, VcsError> {
    const WHAT: &str = "list the checkouts";
    let held = |name: &WorkspaceName| view.git_head(name).is_present();
    if view.wc_commit_ids().keys().all(|name| held(name)) {
        return Ok(Vec::new());
    }
    let main = git.main_repo().or_failed(WHAT)?;
    let linked = main.worktrees().or_failed(WHAT)?;
    let checkouts = linked
        .into_iter()
        .filter_map(|proxy| proxy.into_repo_with_possibly_inaccessible_worktree().ok())
        .chain([main.clone()]);
    Ok(checkouts
        .filter_map(|checkout| {
            let name = engine::workspace_name(&checkout);
            let files = view.get_wc_commit_id(&name).filter(|_| !held(&name))?;
            let head = engine::jj_id(head::on(&checkout).ok()?.commit()?);
            let files = store.get_commit(files).ok()?;
            (files.parent_ids().first() == Some(&head)).then_some(Dropped {
                name,
                head,
                dir: printed_path(checkout.workdir()?),
            })
        })
        .collect())
}

/// `repo` with the HEADs an old jj dropped from it.
pub(super) fn put_heads_back(
    repo: Arc<ReadonlyRepo>,
    git: &gix::Repository,
) -> Result<Arc<ReadonlyRepo>, VcsError> {
    let dropped = dropped(repo.view(), repo.store(), git)?;
    if dropped.is_empty() {
        return Ok(repo);
    }
    let mut tx = repo.start_transaction();
    for Dropped { name, head, .. } in dropped {
        tx.repo_mut()
            .set_git_head_target(&name, RefTarget::normal(head));
    }
    tx.commit("rwv: put back the HEADs an older jj dropped")
        .block_on()
        .or_failed("put back the HEADs an older jj dropped")
}

/// What [`put_heads_back`] would do in the store in `home`, for a verb that
/// only reads.
pub(super) fn heads_to_put_back(
    loader: &RepoLoader,
    git: &gix::Repository,
    home: &Path,
) -> Result<Option<String>, VcsError> {
    let mut dirs = BTreeSet::new();
    let latest = loader.op_heads_store().get_op_heads().block_on();
    for id in latest.or_failed(OPEN)? {
        let operation = loader.load_operation(&id).block_on().or_failed(OPEN)?;
        let view = operation.view().block_on().or_failed(OPEN)?;
        let dropped = dropped(&view, loader.store(), git)?;
        dirs.extend(dropped.into_iter().map(|d| d.dir.display().to_string()));
    }
    let (major, minor) = OLDEST;
    Ok((!dirs.is_empty()).then(|| {
        format!(
            "jj's store in {} no longer holds where HEAD stands in {}, as after a jj older than \
             {major}.{minor} wrote to it: a newer `jj` run there would start a new commit and \
             leave the work on the old one. The next rwv verb that writes there puts it back",
            home.display(),
            dirs.into_iter().collect::<Vec<_>>().join(", "),
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_version_is_the_one_the_manifest_pins() {
        let manifest: toml::Table = include_str!("../../Cargo.toml").parse().unwrap();
        let pinned = manifest["dependencies"]["jj-lib"]["version"].as_str();
        assert_eq!(pinned, Some(format!("={OURS}").as_str()));
    }

    #[test]
    fn a_release_is_read_from_what_jj_says_of_itself() {
        let release = |said| version_in(said).and_then(release_of);
        assert_eq!(release("jj 0.44.0\n"), Some((0, 44)));
        assert_eq!(release("jj 0.45.1-b0c1a2\n"), Some((0, 45)));
        assert_eq!(release("jujube 0.44.0\n"), None);
        assert_eq!(release("jj dev\n"), None);
    }
}
