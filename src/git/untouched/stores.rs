//! The repositories in a folder, what a checkout's record keeps once its
//! folder is gone, and what a person set up in a store.

use super::{
    answered, bytes_of, checkout_state, entries_of, failed, ids_logged, is_a_store, is_reftable,
    metadata_of, objects, output, read_failed, record_of, resolved, text_of,
};
use crate::git::nested::{repositories_in, Place};
use crate::git::{
    fetched_from, lenders_named_in, store_path_in, view, GitVcs, GITLINK, GIT_FIRST_REMOTE_NAME,
    PROJECT_URL_REMOTE_KEY, RWV_MERGE_DRIVER_PREFIX,
};
use crate::path_spelling::CanonicalPath;
use crate::vcs::{CommitId, FetchedFrom, RecordHolds, RemoteHandle, SetBy, VcsError};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::whose::facts::{
    BranchMoved, Inside, MovedBy, OwnInStore, RepositoriesInside, Stands, WorkInside,
};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

pub(super) fn repositories_inside(
    folder: &Path,
    itself_too: bool,
) -> Result<RepositoriesInside, VcsError> {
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
    let places = repositories_in(folder, itself_too)?;
    let mut submodules = submodules_of(folder)?;
    // What lies in one that doesn't read may be a submodule of it.
    let mut unread = Vec::new();
    for place in &places {
        if let Place::Git(dir) = place {
            let at = below(folder, dir);
            match store_read_at(&at) {
                Some(_) => submodules.extend(submodules_of(&at)?),
                None => unread.push(at),
            }
        }
    }
    for place in places {
        let (Place::Git(dir) | Place::Jj(dir)) = place;
        let at = below(folder, &dir);
        let store = store_read_at(&at);
        let reads = store.is_some();
        let store = store.unwrap_or_else(|| store_path_in(&at));
        let store_is_inside = {
            let store = CanonicalPath::of(&store);
            going.iter().any(|going| going.contains(&store))
        };
        let is_submodule = submodules.contains(&at)
            || at
                .ancestors()
                .skip(1)
                .any(|above| unread.iter().any(|dir| dir == above));
        let work = match reads && store_is_inside {
            true => work_in(&store, is_submodule),
            false => WorkInside::Possible,
        };
        if store_is_inside {
            keeps_modules.extend(with_its_checkouts(&store)?);
        }
        let inside = Inside {
            submodule: is_submodule,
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
                    Some(store) => work_in(&store, true),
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

/// `folder` itself where `path` names nothing below it.
fn below(folder: &Path, path: &Path) -> PathBuf {
    match path.as_os_str().is_empty() {
        true => folder.to_path_buf(),
        false => folder.join(path),
    }
}

/// The store of the checkout at `at`, `None` where that doesn't read: reading
/// it for itself tells why.
fn store_read_at(at: &Path) -> Option<PathBuf> {
    match checkout_state(at, None).ok()?.0.stands {
        Stands::HomeOf { store } | Stands::Linked { store } => Some(store.0),
        _ => None,
    }
}

/// Cloning brings tags, so one that only names a commit is no work in a clone.
/// In a submodule it counts as work, and its remotes are asked.
pub(super) fn work_in(store: &Path, is_submodule: bool) -> WorkInside {
    let at = GitVcs::work_dir_for_store(store);
    if !GitVcs::holds_only_what_it_fetched_at(&at, !is_submodule).unwrap_or(false) {
        return WorkInside::Possible;
    }
    let made_from = fetched_from::made_from(store);
    let stands = |from: &FetchedFrom| matches!(from, FetchedFrom::Repository { .. });
    let from_a_folder_here = GitVcs::remote_names(&at).map_or(true, |remotes| {
        let mut remotes = remotes.into_iter().map(RemoteHandle::new);
        remotes.any(|remote| !made_from.of_servers.contains(&remote))
    });
    WorkInside::OnlyFetched {
        from_a_folder_here: from_a_folder_here || made_from.here.iter().any(stands),
    }
}

pub(super) fn logged(store: &Path) -> Result<Vec<CommitId>, VcsError> {
    let mut named = BTreeSet::new();
    for dir in with_its_checkouts(store)? {
        named.extend(ids_logged(&dir.join("logs").join("HEAD"))?);
    }
    Ok(named.into_iter().collect())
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
    let (config, identity) = own_settings(store)?;
    Ok(OwnInStore {
        hooks,
        config,
        identity,
        excludes: excludes.map(str::to_owned).collect(),
    })
}

/// The names of the settings a person made, and those that say who they are
/// with their values.
fn own_settings(store: &Path) -> Result<(Vec<String>, Vec<String>), VcsError> {
    let mut own = BTreeSet::new();
    let mut identity = Vec::new();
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
        let args = ["config", "--file", file, "--no-includes"];
        let listing = answered(&[&args[..], &["-z", "--list"]].concat(), store)?;
        for entry in listing.split(|b| *b == 0).filter(|key| !key.is_empty()) {
            let entry = String::from_utf8_lossy(entry);
            let (key, value) = entry.split_once('\n').unwrap_or((&entry, ""));
            if ["user.name", "user.email"].contains(&key) {
                identity.push(format!("{key}={value}"));
                continue;
            }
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
                    GITS_OWN.contains(&key)
                        || prefixes.iter().any(|prefix| key.starts_with(prefix))
                }
            };
            if !is_made {
                own.insert(key.to_owned());
            }
        }
    }
    Ok((own.into_iter().collect(), identity))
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
    if metadata_of(&store_path_in(at))?.is_none() && (super::is_a_store(at) || super::is_jjs(at)?) {
        return Ok(BranchMoved::No);
    }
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
    bytes_of(&private_dir.join("logs").join("HEAD"))?;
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

/// How many commits' texts are read at once: few where the first ones tell.
const FIRST_READ: usize = 8;

pub(super) fn who_set(
    at: &Path,
    commit: &CommitId,
    path: &str,
    key: &str,
    is_it: &dyn Fn(&[u8]) -> bool,
) -> Result<SetBy, VcsError> {
    let (store, cut) = store_and_its_cut(at)?;
    let store = store.as_path();
    let printed = answered(&["rev-list", "--parents", commit.as_str()], store)?;
    let printed = String::from_utf8_lossy(&printed).into_owned();
    let history: Vec<Vec<&str>> = printed.lines().map(|l| l.split(' ').collect()).collect();
    let place: HashMap<&str, usize> = history.iter().map(|l| l[0]).zip(0..).collect();
    let mut texts: Vec<Option<HasIt>> = vec![None; history.len()];
    let mut read_at_once = FIRST_READ;
    let mut has_it = |of: usize| -> Result<HasIt, VcsError> {
        if texts[of].is_none() {
            let next: Vec<usize> = (of..history.len())
                .filter(|n| texts[*n].is_none())
                .take(read_at_once)
                .collect();
            read_at_once *= 4;
            let names: Vec<String> = next
                .iter()
                .map(|n| format!("{}:{path}", history[*n][0]))
                .collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            let found = objects(store, &names, |_, content| {
                let mut text = Vec::new();
                content.read_to_end(&mut text).map(|_| is_it(&text))
            })?;
            for (n, found) in next.into_iter().zip(found) {
                texts[n] = Some(found.map_or(HasIt::NoText, HasIt::Read));
            }
        }
        let answer = texts[of].expect("it was read above");
        Ok(match answer {
            // The commit has no such file, or the store lacks what says so.
            HasIt::NoText => {
                let listed = output(&["ls-tree", "-z", history[of][0], "--", path], store, &[])?;
                match listed.status.success() && listed.printed.is_empty() {
                    true => HasIt::Read(false),
                    false => HasIt::NoText,
                }
            }
            read => read,
        })
    };
    let mut found = SetBy::default();
    let mut pending = vec![place[commit.as_str()]];
    let mut seen = BTreeSet::new();
    let mut set_it = Vec::new();
    if has_it(pending[0])? == HasIt::Read(false) {
        return Ok(found);
    }
    while let Some(of) = pending.pop() {
        if !seen.insert(of) {
            continue;
        }
        let [id, parents @ ..] = &history[of][..] else {
            continue;
        };
        if cut.lines().any(|cut| cut == *id) {
            found.not_all_here = Some(cut_off(at, id));
            set_it.push(*id);
            continue;
        }
        let mut with_it = Vec::new();
        for parent in parents {
            match has_it(place[parent])? {
                HasIt::Read(true) => with_it.push(place[parent]),
                HasIt::Read(false) => {}
                HasIt::NoText => {
                    found.not_all_here = Some(format!("{path} as {parent} has it isn't here"));
                }
            }
        }
        if with_it.is_empty() {
            set_it.push(*id);
        }
        pending.extend(with_it);
    }
    if !set_it.is_empty() {
        set_it.push("--no-walk");
        found.values = values_under(store, key, &set_it)?;
    }
    Ok(found)
}

pub(super) fn recorded_under(at: &Path, commit: &CommitId, key: &str) -> Result<SetBy, VcsError> {
    let (store, cut) = store_and_its_cut(at)?;
    Ok(SetBy {
        values: values_under(&store, key, &[commit.as_str()])?,
        not_all_here: cut.lines().next().map(|id| cut_off(at, id)),
    })
}

fn values_under(store: &Path, key: &str, of: &[&str]) -> Result<Vec<String>, VcsError> {
    let format = format!("--format=%(trailers:key={key},valueonly,unfold)");
    let args = [
        "-c",
        "log.showSignature=false",
        "log",
        "--no-color",
        &format,
    ];
    let values = answered(&[&args[..], of].concat(), store)?;
    let values = String::from_utf8_lossy(&values).into_owned();
    let values = values.lines().filter(|value| !value.is_empty());
    Ok(values.map(str::to_owned).collect())
}

/// The store read at `at`, and the commits its history is cut off behind.
fn store_and_its_cut(at: &Path) -> Result<(PathBuf, String), VcsError> {
    let store = store_read_at(at).ok_or_else(|| VcsError::unreadable(at, "it has no store"))?;
    let cut = store.join("shallow");
    let cut = match metadata_of(&cut)? {
        Some(_) => std::fs::read_to_string(&cut).map_err(read_failed(&cut))?,
        None => String::new(),
    };
    Ok((store, cut))
}

fn cut_off(at: &Path, id: &str) -> String {
    let fetch = format!("git -C {} fetch --unshallow", crate::workspace::quoted(at));
    format!("the history before {id} isn't here; `{fetch}` brings it")
}

/// Whether a commit's text is the one looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HasIt {
    Read(bool),
    NoText,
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
