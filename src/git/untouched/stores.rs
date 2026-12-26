//! The repositories in a folder, what a checkout's record keeps once its
//! folder is gone, and what a person set up in a store.

use super::{
    answered, checkout_state, entries_of, failed, is_a_store, is_reftable, metadata_of, objects,
    output, read_failed, record_of, resolved, text_of,
};
use crate::git::nested::{jj_store_of, repositories_in, Place};
use crate::git::{
    fetched_from, lenders_named_in, store_path_in, view, GitVcs, GITLINK, GIT_FIRST_REMOTE_NAME,
    PROJECT_URL_REMOTE_KEY, RWV_MERGE_DRIVER_PREFIX,
};
use crate::path_spelling::CanonicalPath;
use crate::vcs::{CommitId, FetchedFrom, RecordHolds, RemoteHandle, VcsError};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::whose::facts::{
    BranchMoved, Inside, MovedBy, OwnInStore, RepositoriesInside, Stands, WorkInside,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(super) fn repositories_inside(folder: &Path) -> Result<RepositoriesInside, VcsError> {
    let mut found = RepositoriesInside::default();
    let stands = metadata_of(folder)?;
    let stands = stands.ok_or_else(|| VcsError::unreadable(folder, "no folder stands there"))?;
    if !stands.is_dir() {
        return Ok(found);
    }
    let mut going = vec![CanonicalPath::of(folder)];
    // The directories whose `modules` go too.
    let mut keeps_modules = Vec::new();
    if metadata_of(&store_path_in(folder))?.is_some() || is_a_store(folder) {
        match checkout_state(folder, None)?.0.stands {
            Stands::HomeOf { store } => keeps_modules.extend(with_its_checkouts(&store.0)?),
            Stands::Linked { store } => {
                if let Some(record) = record_of(folder, &store.0)? {
                    going.push(CanonicalPath::of(&record));
                    keeps_modules.push(record);
                }
            }
            _ => {}
        }
    }
    let places = repositories_in(folder)?;
    let mut submodules = submodules_of(folder)?;
    // What lies in one that doesn't read may be a submodule of it.
    let mut unread = Vec::new();
    for place in &places {
        if let Place::Git(dir) = place {
            let at = folder.join(dir);
            match store_read_at(&at) {
                Some(_) => submodules.extend(submodules_of(&at)?),
                None => unread.push(at),
            }
        }
    }
    for place in places {
        let (at, reads, store) = match place {
            Place::Git(dir) => {
                let at = folder.join(dir);
                let store = store_read_at(&at);
                let named = store.clone().unwrap_or_else(|| store_path_in(&at));
                (at, store.is_some(), named)
            }
            Place::Jj(dir) => {
                let at = folder.join(dir);
                let store = jj_store_of(&at).unwrap_or_else(|_| at.join(".jj"));
                (at, false, store)
            }
        };
        let store_is_inside = {
            let store = CanonicalPath::of(&store);
            going.iter().any(|going| going.contains(&store))
        };
        let work = match reads && store_is_inside {
            true => work_in(&store),
            false => WorkInside::Possible,
        };
        if store_is_inside {
            keeps_modules.extend(with_its_checkouts(&store)?);
        }
        let inside = Inside {
            submodule: submodules.contains(&at)
                || at
                    .ancestors()
                    .skip(1)
                    .any(|above| unread.iter().any(|dir| dir == above)),
            store: StoreAt(resolved(&store)),
            store_is_inside,
            work,
        };
        found.0.insert(CheckoutAt(at), inside);
    }
    let mut known: BTreeSet<PathBuf> = found.0.values().map(|i| i.store.0.clone()).collect();
    for store in stores_below(keeps_modules)? {
        let store = resolved(&store);
        if known.insert(store.clone()) {
            let inside = Inside {
                work: match store_read_at(&store) {
                    Some(store) => work_in(&store),
                    None => WorkInside::Possible,
                },
                store: StoreAt(store.clone()),
                store_is_inside: true,
                submodule: true,
            };
            found.0.insert(CheckoutAt(store), inside);
        }
    }
    Ok(found)
}

/// The store of the checkout at `at`, `None` where that doesn't read: reading
/// it for itself tells why.
fn store_read_at(at: &Path) -> Option<PathBuf> {
    match checkout_state(at, None).ok()?.0.stands {
        Stands::HomeOf { store } | Stands::Linked { store } => Some(store.0),
        _ => None,
    }
}

fn work_in(store: &Path) -> WorkInside {
    let at = GitVcs::work_dir_for_store(store);
    if !GitVcs::holds_only_what_it_fetched_at(&at).unwrap_or(false) {
        return WorkInside::Possible;
    }
    let from_a_folder_here = GitVcs::remote_names(&at).map_or(true, |remotes| {
        remotes.into_iter().any(|remote| {
            let from = fetched_from::where_now(&at, &RemoteHandle::new(remote));
            !matches!(from, Ok(FetchedFrom::Elsewhere { .. }))
        })
    });
    WorkInside::OnlyFetched { from_a_folder_here }
}

/// The places in the checkout at `dir` where its next commit has a submodule.
fn submodules_of(dir: &Path) -> Result<Vec<PathBuf>, VcsError> {
    if metadata_of(&store_path_in(dir))?.is_none() {
        return Ok(Vec::new());
    }
    let listing = answered(&["ls-files", "-s", "-z"], dir)?;
    let entries = listing.split(|b| *b == 0);
    let submodules = entries.filter(|entry| entry.starts_with(GITLINK.as_bytes()));
    let paths = submodules.filter_map(|entry| entry.splitn(2, |b| *b == b'\t').nth(1));
    Ok(paths
        .map(|path| dir.join(&*String::from_utf8_lossy(path)))
        .collect())
}

/// `store`, and each directory it keeps for a checkout linked to it.
fn with_its_checkouts(store: &Path) -> Result<Vec<PathBuf>, VcsError> {
    let linked = entries_of(&store.join("worktrees"))?.into_iter();
    Ok([store.to_path_buf()]
        .into_iter()
        .chain(linked.map(|entry| entry.path()))
        .collect())
}

/// The stores of submodules that git keeps in `within`, and in those.
fn stores_below(within: Vec<PathBuf>) -> Result<Vec<PathBuf>, VcsError> {
    let mut stores = Vec::new();
    let mut pending: Vec<PathBuf> = within.iter().map(|dir| dir.join("modules")).collect();
    while let Some(dir) = pending.pop() {
        for entry in entries_of(&dir)? {
            let at = entry.path();
            if !entry.metadata().map_err(read_failed(&at))?.is_dir() {
                continue;
            }
            if is_a_store(&at) {
                let kept_in = with_its_checkouts(&at)?;
                pending.extend(kept_in.iter().map(|dir| dir.join("modules")));
                stores.push(at);
            } else {
                pending.push(at);
            }
        }
    }
    stores.sort();
    stores.dedup();
    Ok(stores)
}

pub(super) fn record_holds(at: &Path, store: &Path) -> Result<Option<RecordHolds>, VcsError> {
    if metadata_of(store)?.is_none() {
        return Err(VcsError::unreadable(store, "no store stands there"));
    }
    let Some(record) = record_of(at, store)? else {
        return Ok(None);
    };
    let submodule_stores = stores_below(vec![record.clone()])?.into_iter();
    Ok(Some(RecordHolds {
        staged: staged_in(&record)?,
        submodule_stores: submodule_stores
            .map(|store| StoreAt(resolved(&store)))
            .collect(),
    }))
}

/// The paths a checkout's index has otherwise than its commit.
fn staged_in(private_dir: &Path) -> Result<Vec<String>, VcsError> {
    if metadata_of(&private_dir.join("index"))?.is_none() {
        return Ok(Vec::new());
    }
    let born = output(&["rev-parse", "--verify", "-q", "HEAD"], private_dir, &[])?;
    let listing = match born.status.code() {
        Some(1) => answered(&["ls-files", "-z"], private_dir)?,
        _ => answered(
            &["diff-index", "--cached", "--name-only", "-z", "HEAD", "--"],
            private_dir,
        )?,
    };
    let paths = listing.split(|b| *b == 0).filter(|path| !path.is_empty());
    let paths: BTreeSet<String> = paths
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect();
    Ok(paths.into_iter().collect())
}

/// The settings git writes by itself when it makes a store or a checkout.
const GITS_OWN: [&str; 8] = [
    "core.bare",
    "core.filemode",
    "core.ignorecase",
    "core.logallrefupdates",
    "core.precomposeunicode",
    "core.repositoryformatversion",
    "core.symlinks",
    "core.worktree",
];

pub(super) fn own_in_store(store: &Path) -> Result<OwnInStore, VcsError> {
    if metadata_of(store)?.is_none() {
        return Err(VcsError::unreadable(store, "no store stands there"));
    }
    let mut hooks = Vec::new();
    let template = output(
        &["config", "--type=path", "--get", "init.templateDir"],
        store,
        &[],
    )?;
    let template = String::from_utf8_lossy(&template.printed).trim().to_owned();
    for entry in entries_of(&store.join("hooks"))? {
        let name = entry.file_name().to_string_lossy().into_owned();
        let at = entry.path();
        let is_the_templates = name.ends_with(".sample")
            || !template.is_empty() && {
                let text = std::fs::read(&at).map_err(read_failed(&at))?;
                let copied_from = Path::new(&template).join("hooks").join(&name);
                std::fs::read(copied_from).is_ok_and(|copied| copied == text)
            };
        if !is_the_templates {
            hooks.push(name);
        }
    }
    hooks.sort();
    let excludes = text_of(&store.join("info").join("exclude"))?.unwrap_or_default();
    let lines = excludes.lines().map(str::trim);
    let excludes = lines.filter(|line| !line.is_empty() && !line.starts_with('#'));
    Ok(OwnInStore {
        hooks,
        config: own_settings(store)?,
        excludes: excludes.map(str::to_owned).collect(),
    })
}

fn own_settings(store: &Path) -> Result<Vec<String>, VcsError> {
    let mut own = BTreeSet::new();
    let of_rwv = answered(
        &["config", "--default=", "--get", PROJECT_URL_REMOTE_KEY],
        store,
    )?;
    let of_rwv = String::from_utf8_lossy(&of_rwv).trim().to_owned();
    let merge_driver = format!("merge.{RWV_MERGE_DRIVER_PREFIX}");
    for file in ["config", "config.worktree"] {
        let at = store.join(file);
        if metadata_of(&at)?.is_none() {
            continue;
        }
        let args = ["config", "--file", file, "--no-includes", "--name-only"];
        let listing = answered(&[&args[..], &["-z", "--list"]].concat(), store)?;
        for key in listing.split(|b| *b == 0).filter(|key| !key.is_empty()) {
            let key = String::from_utf8_lossy(key).into_owned();
            let of_a_remote = key
                .strip_prefix("remote.")
                .and_then(|rest| rest.rsplit_once('.'));
            let is_made = match of_a_remote {
                Some((name, setting)) => {
                    [GIT_FIRST_REMOTE_NAME, &of_rwv].contains(&name)
                        && ["url", "fetch", "promisor", "partialclonefilter", "tagopt"]
                            .contains(&setting)
                }
                None => {
                    let prefixes = [
                        "branch.",
                        "submodule.",
                        "extensions.",
                        "rwv.",
                        &merge_driver,
                    ];
                    GITS_OWN.contains(&key.as_str())
                        || prefixes.iter().any(|prefix| key.starts_with(prefix))
                }
            };
            if !is_made {
                own.insert(key);
            }
        }
    }
    Ok(own.into_iter().collect())
}

pub(super) fn borrows_from(borrower: &Path, lender: &Path) -> Result<bool, VcsError> {
    let store = match checkout_state(borrower, None)?.0.stands {
        Stands::HomeOf { store } | Stands::Linked { store } => store.0,
        _ => return Ok(false),
    };
    let lent = CanonicalPath::of(&lender.join("objects"));
    let mut read_out_of = vec![store.join("objects")];
    if lent.same_directory(&read_out_of[0]) {
        return Ok(false);
    }
    let mut next = 0;
    while let Some(objects) = read_out_of.get(next).cloned() {
        for dir in lenders_named_in(&objects)? {
            if lent.same_directory(&dir) {
                return Ok(true);
            }
            if !read_out_of.contains(&dir) {
                read_out_of.push(dir);
            }
        }
        next += 1;
    }
    Ok(false)
}

pub(super) fn branch_moved(at: &Path) -> Result<BranchMoved, VcsError> {
    let stands = checkout_state(at, None)?.0.stands;
    let (private_dir, common_dir) = match stands {
        Stands::HomeOf { store } => (Some(store.0.clone()), store.0),
        Stands::Linked { store } => (record_of(at, &store.0)?, store.0),
        _ => (None, PathBuf::new()),
    };
    let private_dir =
        private_dir.ok_or_else(|| VcsError::unreadable(at, "no checkout stands there"))?;
    let args = ["rev-parse", "--verify", "-q", "HEAD"];
    let born = output(&args, &private_dir, &[])?;
    if born.status.code() == Some(1) {
        return Ok(BranchMoved::No);
    }
    let head = super::head_commit(&private_dir)?;
    let is_on_a_branch = super::branch_in(&private_dir)?.is_some();
    // Where this stands and doesn't read, the call below sees no entry.
    text_of(&private_dir.join("logs").join("HEAD"))?;
    let entries = view::head_log(at, &private_dir, is_reftable(&common_dir), is_on_a_branch)?;
    let newest = entries.iter().find_map(|entry| entry.to.clone());
    let Some(files_at) = view::brought_to(entries, is_on_a_branch) else {
        let args = ["status", "--porcelain=v2", "-z", "--untracked-files=no"];
        let edits = super::whole_status(&args, at)?;
        return Ok(match edits.is_empty() {
            true => BranchMoved::No,
            false => BranchMoved::NoLog,
        });
    };
    if files_at == head || !crate::git::index_has_entries(at)? {
        return Ok(BranchMoved::No);
    }
    let args = [
        "merge-base",
        "--is-ancestor",
        files_at.as_str(),
        head.as_str(),
    ];
    let relation = output(&args, &private_dir, &[])?;
    let contains_files_at = match relation.status.code() {
        Some(0) => true,
        Some(1) => false,
        _ => {
            return Err(failed(
                &args,
                &private_dir,
                &String::from_utf8_lossy(&relation.stderr),
            ));
        }
    };
    let by = match newest == Some(head) {
        true => MovedBy::HereWithoutMessage,
        false => MovedBy::Elsewhere,
    };
    Ok(BranchMoved::Yes {
        by,
        files_at,
        contains_files_at,
    })
}

/// Each file as its commit has it, `None` where that has none.
pub(super) fn texts_at(
    store: &Path,
    commits: &[CommitId],
    path: &str,
) -> Result<Vec<Option<Vec<u8>>>, VcsError> {
    let names: Vec<String> = commits.iter().map(|at| format!("{at}:{path}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let texts = objects(store, &names, |_, content| {
        let mut text = Vec::new();
        content.read_to_end(&mut text).map(|_| text)
    })?;
    for (commit, text) in commits.iter().zip(&texts) {
        let args = ["ls-tree", "-z", commit.as_str(), "--", path];
        if text.is_none() && !answered(&args, store)?.is_empty() {
            let why = format!("it lacks {path} as {} has it", commit.short());
            return Err(VcsError::unreadable(store, why));
        }
    }
    Ok(texts)
}

pub(super) fn annotated_up_to(
    at: &Path,
    commit: &CommitId,
    path: &str,
    key: &str,
) -> Result<Vec<String>, VcsError> {
    let store = store_read_at(at).ok_or_else(|| VcsError::unreadable(at, "it has no store"))?;
    let store = store.as_path();
    // Git takes a commit whose parents weren't fetched for a first one.
    let cut = store.join("shallow");
    if metadata_of(&cut)?.is_some() {
        let cut = std::fs::read_to_string(&cut).map_err(read_failed(&cut))?;
        let first = answered(&["rev-list", "--max-parents=0", commit.as_str()], store)?;
        let first = String::from_utf8_lossy(&first).into_owned();
        if let Some(cut) = first.lines().find(|id| cut.lines().any(|cut| cut == *id)) {
            let why = format!("it has none of the history before {cut}");
            return Err(VcsError::unreadable(store, why));
        }
    }
    let format = format!("--format=%(trailers:key={key},valueonly,unfold)");
    let args = [
        "-c",
        "log.showSignature=false",
        "--literal-pathspecs",
        "log",
        "--no-color",
        "--full-history",
        &format,
        commit.as_str(),
        "--",
        path,
    ];
    let values = String::from_utf8_lossy(&answered(&args, store)?).into_owned();
    let values = values.lines().filter(|value| !value.is_empty());
    Ok(values.map(str::to_owned).collect())
}

/// Those of `ids` the store has, without asking a remote for the others.
pub(super) fn held(store: &Path, ids: &[CommitId]) -> Result<Vec<CommitId>, VcsError> {
    let names: Vec<&str> = ids.iter().map(CommitId::as_str).collect();
    let found = objects(store, &names, |_, content| {
        std::io::copy(content, &mut std::io::sink()).map(|_| ())
    })?;
    let held = ids.iter().zip(found).filter(|(_, found)| found.is_some());
    Ok(held.map(|(id, _)| id.clone()).collect())
}

/// The commits a checkout records for the submodule at `path`: in its own
/// commit, and in the next.
pub(super) fn submodule_recorded(at: &Path, path: &str) -> Result<Vec<CommitId>, VcsError> {
    let spec = format!(":(literal){path}");
    let next = answered(&["ls-files", "-s", "-z", "--", &spec], at)?;
    let head = output(&["rev-parse", "--verify", "-q", "HEAD"], at, &[])?;
    let committed = match head.status.code() {
        Some(1) => Vec::new(),
        _ => answered(&["ls-tree", "-z", "HEAD", "--", path], at)?,
    };
    let mut recorded = Vec::new();
    for entry in next.split(|b| *b == 0).chain(committed.split(|b| *b == 0)) {
        let entry = String::from_utf8_lossy(entry);
        if !entry.starts_with(GITLINK) {
            continue;
        }
        let words = entry.split([' ', '\t']);
        recorded.extend(words.filter_map(|word| CommitId::parse(word).ok()).take(1));
    }
    recorded.dedup();
    Ok(recorded)
}
