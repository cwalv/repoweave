//! The stores inside a checkout, and what removing it takes with them.

use super::{module_stores, store_path_in, subdirectories, topology, GitVcs, GITLINK};
use crate::path_spelling::CanonicalPath;
use crate::vcs::{
    Action, CommitId, LostWithIt, NestedGoes, NestedStore, RepositoryInTheWay, VcsError,
};
use std::collections::{BTreeSet, HashSet, VecDeque};
use std::path::{Path, PathBuf};

const ABSENT: &str = "000000";

pub(super) const JJ: &str = ".jj";

/// A store in a checkout, before it is asked whether it holds only what it
/// fetched, with its git directory where git reads one.
struct Found {
    store: NestedStore,
    git_dir: Option<PathBuf>,
}

pub(super) fn removed_with(checkout: &Path) -> Result<Vec<NestedStore>, VcsError> {
    let own = topology::of(checkout)?;
    let gone = [checkout, own.git_dir.as_path()];
    let mut found = recorded(checkout, gone)?;
    let known: HashSet<PathBuf> = found.iter().map(|f| f.store.dir.clone()).collect();
    for place in repositories_in(checkout, false)? {
        match place {
            Place::Git(dir) if known.contains(&dir) => {}
            Place::Git(dir) => found.push(read(checkout, gone, dir, false)),
            Place::Jj(dir) => found.push(read_jj(checkout, gone, dir)),
        }
    }
    let mut pending = vec![own.git_dir.clone()];
    if CanonicalPath::of(&own.git_dir) == CanonicalPath::of(&own.common_dir) {
        pending.extend(subdirectories(&own.common_dir.join("worktrees")));
    }
    let mut seen = HashSet::new();
    for found in found.iter().filter(|f| f.store.goes == NestedGoes::Store) {
        if let Some(git_dir) = &found.git_dir {
            seen.insert(CanonicalPath::of(git_dir));
            pending.push(git_dir.clone());
            pending.extend(subdirectories(&git_dir.join("worktrees")));
        }
    }
    let mut stores: Vec<NestedStore> = found.into_iter().map(|f| f.store).collect();
    stores.extend(modules_beneath(pending, seen).into_iter().map(|store| {
        match store.strip_prefix(checkout) {
            Ok(rel) => submodule_store(rel.to_path_buf()),
            Err(_) => submodule_store(store.clone()),
        }
    }));
    for store in &mut stores {
        excuse_what_it_fetched(checkout, store);
    }
    Ok(stores)
}

pub(super) fn itself(checkout: &Path) -> NestedStore {
    let mut store = NestedStore::the_checkout_itself();
    let is_linked = |at: std::sync::Arc<topology::Topology>| {
        CanonicalPath::of(&at.git_dir) != CanonicalPath::of(&at.common_dir)
    };
    if topology::of(checkout).is_ok_and(is_linked) {
        store.goes = NestedGoes::WorkingTree;
    }
    excuse_what_it_fetched(checkout, &mut store);
    store
}

fn submodule_store(dir: PathBuf) -> NestedStore {
    NestedStore {
        store: dir.clone(),
        dir,
        is_submodule: true,
        goes: NestedGoes::Store,
        edits: None,
    }
}

fn excuse_what_it_fetched(checkout: &Path, store: &mut NestedStore) {
    let at = GitVcs::work_dir_for_store(&checkout.join(&store.store));
    if store.goes == NestedGoes::Store
        && GitVcs::holds_only_what_it_fetched_at(&at, false).unwrap_or(false)
    {
        store.goes = NestedGoes::OnlyFetched;
    }
}

/// Each gitlink of the index, at any depth, whose path holds a repository.
fn recorded(checkout: &Path, gone: [&Path; 2]) -> Result<Vec<Found>, VcsError> {
    let mut found = Vec::new();
    let mut queue = VecDeque::from([PathBuf::new()]);
    while let Some(within) = queue.pop_front() {
        for gitlink in GitVcs::gitlinks(&checkout.join(&within))? {
            let dir = within.join(gitlink);
            let link = store_path_in(&checkout.join(&dir));
            if link.symlink_metadata().is_err() || !is_repository(&link) {
                continue;
            }
            let read = read(checkout, gone, dir.clone(), true);
            if !matches!(read.store.goes, NestedGoes::Unreadable(_)) {
                queue.push_back(dir);
            }
            found.push(read);
        }
    }
    Ok(found)
}

/// The repository whose files are at `dir`, or that is `dir`, in `checkout`,
/// whose removal takes what is in one of `gone`.
fn read(checkout: &Path, gone: [&Path; 2], dir: PathBuf, is_submodule: bool) -> Found {
    let at = checkout.join(&dir);
    let read = topology::of(&at).map_err(|e| format!("{e:#}"));
    let read = read.and_then(|answer| {
        // Git reads past a repository it cannot read, to the one around it.
        let root = answer.top.as_ref().unwrap_or(&answer.git_dir);
        match CanonicalPath::of(root) == CanonicalPath::of(&at) {
            true => Ok(answer),
            false => Err("git reads no repository there".to_owned()),
        }
    });
    let (goes, git_dir) = match read {
        Err(why) => (NestedGoes::Unreadable(why), None),
        Ok(answer) => {
            let store = CanonicalPath::of(&answer.common_dir);
            let is_linked = CanonicalPath::of(&answer.git_dir) != store;
            let is_inside = gone.iter().any(|g| CanonicalPath::of(g).contains(&store));
            let goes = match is_submodule || is_inside && !is_linked {
                true => NestedGoes::Store,
                false => NestedGoes::WorkingTree,
            };
            (goes, Some(answer.git_dir.clone()))
        }
    };
    Found {
        store: NestedStore {
            store: dir.clone(),
            dir,
            is_submodule,
            goes,
            edits: None,
        },
        git_dir,
    }
}

/// The clone jj made at `dir` in `checkout` without `.git` beside its files,
/// or the working copy of one elsewhere.
fn read_jj(checkout: &Path, gone: [&Path; 2], dir: PathBuf) -> Found {
    let files = checkout.join(&dir);
    let read = jj_store_of(&files).and_then(|store| {
        let edits = edits_no_commit_has(&store, &files).map_err(|e| format!("{e:#}"))?;
        Ok((store, edits))
    });
    let (store, goes, edits) = match read {
        Ok((store, edits)) => {
            let at = CanonicalPath::of(&store);
            let goes = match gone.iter().any(|g| CanonicalPath::of(g).contains(&at)) {
                true => NestedGoes::Store,
                false => NestedGoes::WorkingTree,
            };
            let store = store
                .strip_prefix(checkout)
                .map(Path::to_path_buf)
                .unwrap_or(store);
            (store, goes, Some(edits))
        }
        Err(why) => (dir.clone(), NestedGoes::Unreadable(why), None),
    };
    Found {
        store: NestedStore {
            dir,
            store,
            is_submodule: false,
            goes,
            edits,
        },
        git_dir: None,
    }
}

/// The git repository the jj working copy at `files` keeps its commits in.
pub(super) fn jj_store_of(files: &Path) -> Result<PathBuf, String> {
    let said = |what: &Path| {
        std::fs::read_to_string(what)
            .map(|text| PathBuf::from(text.trim_end()))
            .map_err(|e| format!("failed to read {}: {e:#}", what.display()))
    };
    let mut repo = files.join(JJ).join("repo");
    if repo.is_file() {
        repo = files.join(JJ).join(said(&repo)?);
    }
    let store = repo.join("store");
    Ok(store.join(said(&store.join("git_target"))?))
}

/// The files at `files` that no commit `store` keeps for jj holds as they
/// stand: edits jj has not looked at. No object, index or ref of the store is
/// written.
pub(super) fn edits_no_commit_has(store: &Path, files: &Path) -> Result<Vec<String>, VcsError> {
    let scratch = super::Scratch::take(store)?;
    let (index, objects) = (scratch.path("index"), scratch.path("objects"));
    std::fs::create_dir_all(&objects)
        .map_err(|e| VcsError::io(format!("failed to make {objects}"), e))?;
    unseen_edits(store, files, &index, &objects)
}

fn unseen_edits(
    store: &Path,
    files: &Path,
    index: &str,
    objects: &str,
) -> Result<Vec<String>, VcsError> {
    let (own, tree) = (
        store.join("objects").display().to_string(),
        files.display().to_string(),
    );
    let dir = store.display().to_string();
    let env = [
        ("GIT_DIR", dir.as_str()),
        ("GIT_WORK_TREE", tree.as_str()),
        ("GIT_INDEX_FILE", index),
        ("GIT_OBJECT_DIRECTORY", objects),
        ("GIT_ALTERNATE_OBJECT_DIRECTORIES", own.as_str()),
    ];
    let run = |args: &[&str]| {
        GitVcs::run_bytes_in(args, files, &[], &env)
            .map(|out| String::from_utf8_lossy(&out).into_owned())
    };
    run(&["add", "--all", "--", ".", ":(exclude).jj"])?;
    let stands = run(&["write-tree"])?;
    let kept = run(&[
        "for-each-ref",
        "--sort=-committerdate",
        "--format=%(tree) %(objectname)",
        "refs/jj/keep",
    ])?;
    let kept: Vec<(&str, &str)> = kept.lines().filter_map(|l| l.split_once(' ')).collect();
    if kept.iter().any(|(tree, _)| *tree == stands.trim()) {
        return Ok(Vec::new());
    }
    let changed = match kept.first() {
        Some((_, newest)) => run(&["diff-index", "--cached", "--name-only", "-z", newest])?,
        None => run(&["ls-files", "-z"])?,
    };
    Ok(changed
        .split_terminator('\0')
        .filter(|path| !store_path_in(&files.join(path)).exists())
        .map(str::to_owned)
        .collect())
}

pub(super) enum Place {
    /// Files with `.git` beside them, or a bare repository.
    Git(PathBuf),
    /// Files with `.jj` beside them and commits that `.git` does not hold.
    Jj(PathBuf),
}

/// The directory of every repository in the files of `checkout`, ignored ones
/// included, outermost first, with `itself_too` the empty path for `checkout`.
/// A bare one that the checkout tracks as files of its own is no repository of
/// anybody's.
pub(super) fn repositories_in(checkout: &Path, itself_too: bool) -> Result<Vec<Place>, VcsError> {
    let mut found = Vec::new();
    let mut pending = VecDeque::from([PathBuf::new()]);
    while let Some(within) = pending.pop_front() {
        let dir = checkout.join(&within);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(VcsError::io(format!("failed to list {}", dir.display()), e)),
        };
        let mut below = Vec::new();
        let (mut has_link, mut has_jj, mut has_head) = (false, false, false);
        for entry in entries {
            let entry =
                entry.map_err(|e| VcsError::io(format!("failed to list {}", dir.display()), e))?;
            let name = entry.file_name();
            if name == ".git" {
                has_link = !is_empty_file(&entry);
                continue;
            }
            if name == JJ {
                has_jj = true;
                continue;
            }
            has_head |= name == "HEAD";
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                below.push(name);
            }
        }
        if itself_too || !within.as_os_str().is_empty() {
            let has = |name: &str| below.iter().any(|dir| dir == name);
            let has_git = has_link && is_repository(&store_path_in(&dir));
            if has_git {
                found.push(Place::Git(within.clone()));
            } else if has_head && has("objects") && has("refs") {
                if !is_tracked(&dir) {
                    found.push(Place::Git(within));
                }
                continue;
            }
            if has_jj && dir.join(JJ).join("repo").exists() {
                let link = CanonicalPath::of(&store_path_in(&dir));
                let is_beside = has_git
                    && jj_store_of(&dir).is_ok_and(|store| CanonicalPath::of(&store) == link);
                if !is_beside {
                    found.push(Place::Jj(within.clone()));
                }
            }
        }
        below.sort();
        pending.extend(below.into_iter().map(|name| within.join(name)));
    }
    Ok(found)
}

/// Whether taking a path from the entry `from` to the entry `to` writes or
/// deletes a file there, each a mode with what may follow it. Where a submodule
/// comes, goes or moves to another commit, git leaves its folder as it stands; a
/// file that takes its place takes the folder away.
pub(super) fn writes_a_file(from: Option<&str>, to: Option<&str>) -> bool {
    let is_submodule = |entry: Option<&str>| entry.is_some_and(|mode| mode.starts_with(GITLINK));
    let goes = to.is_none_or(|mode| mode.starts_with(ABSENT));
    !is_submodule(to) && !(goes && is_submodule(from))
}

/// Every path of `checkout` where taking its files to each of `commits` may write
/// or delete one.
pub(super) fn written_on_the_way<'a>(
    checkout: &Path,
    commits: impl IntoIterator<Item = &'a CommitId>,
) -> Result<BTreeSet<String>, VcsError> {
    let mut written = BTreeSet::new();
    for commit in commits {
        let differ = ["diff", "--raw", "-z", "--no-abbrev", "--no-renames"];
        let differ = [&differ[..], &["--ignore-submodules=dirty", commit.as_str()]].concat();
        let differ = super::raw_changes(&differ, checkout)?.into_iter();
        let differ =
            differ.filter(|(_, is)| writes_a_file(Some(&is.other_mode), Some(&is.rev_mode)));
        written.extend(differ.map(|(path, _)| path));
    }
    Ok(written)
}

/// A repository that writing or removing `written` in `checkout` would delete
/// something of: at or above such a path, or in the folder that stands there. An
/// ignored one counts. What matters is not whose it is but whether anything goes
/// with its folder: a submodule without edits, whose store the repository around
/// it keeps, is in nobody's way.
pub(super) fn repository_in_the_way(
    checkout: &Path,
    written: &BTreeSet<String>,
) -> Result<Option<RepositoryInTheWay>, VcsError> {
    let is_folder = |at: &&Path| {
        let there = checkout.join(at).symlink_metadata();
        there.is_ok_and(|there| there.is_dir())
    };
    let own = topology::of(checkout)?;
    for path in written {
        let mut down: Vec<&Path> = Path::new(path).ancestors().collect();
        down.pop();
        down.reverse();
        let folders: Vec<&Path> = down.iter().copied().take_while(is_folder).collect();
        let mut found: Vec<PathBuf> = folders.iter().map(PathBuf::from).collect();
        found.retain(|at| holds_a_repository(&checkout.join(at)));
        if folders.len() == down.len() {
            for place in repositories_in(&checkout.join(path), true)? {
                let (Place::Git(within) | Place::Jj(within)) = place;
                found.push(Path::new(path).join(within));
            }
        }
        found.dedup();
        let mut kept: Vec<PathBuf> = Vec::new();
        let mut ignored = None;
        for at in found {
            let files = checkout.join(at);
            let lost = if keeps_store_of(&own, &files) {
                kept.push(files.clone());
                uncommitted_in(&files)?
            } else {
                let mut around = kept.iter().rev();
                let around = around.find(|kept| files.strip_prefix(kept).is_ok());
                Some(lost_with(
                    around.map_or(checkout, PathBuf::as_path),
                    &files,
                )?)
            };
            let found = lost.map(|lost| RepositoryInTheWay { at: files, lost });
            match &found {
                Some(repository) if !matches!(repository.lost, LostWithIt::Ignored { .. }) => {
                    return Ok(found)
                }
                _ => ignored = ignored.or(found),
            }
        }
        if ignored.is_some() {
            return Ok(ignored);
        }
    }
    Ok(None)
}

/// Whether the store of the repository whose files are at `files` lies in the
/// modules folder of the checkout `own`, as that of every submodule in it does.
fn keeps_store_of(own: &topology::Topology, files: &Path) -> bool {
    let modules = CanonicalPath::of(&own.git_dir.join("modules"));
    topology::of(files).is_ok_and(|read| {
        let is_its_own = |top: &PathBuf| CanonicalPath::of(top) == CanonicalPath::of(files);
        read.top.as_ref().is_some_and(is_its_own)
            && modules.contains(&CanonicalPath::of(&read.git_dir))
    })
}

/// What no commit holds in the submodule at `files`, whose commits stay.
fn uncommitted_in(files: &Path) -> Result<Option<LostWithIt>, VcsError> {
    let hidden = super::unwatched_entries(files)?.into_keys();
    let stands = |path: &String| files.join(path).symlink_metadata().is_ok();
    let mut edits: Vec<String> = hidden.filter(stands).collect();
    let mut ignored = Vec::new();
    for entry in GitVcs::porcelain_status(files, super::StatusReach::Ignored)? {
        match entry.staged {
            b'!' => ignored.push(entry.path),
            _ => edits.push(entry.path),
        }
    }
    ignored.sort_by_key(|path| (path.ends_with('/'), path.clone()));
    if !edits.is_empty() {
        let paths = edits;
        return Ok(Some(LostWithIt::Edits { paths, ignored }));
    }
    let deletes = Action::RemoveIgnored;
    Ok((!ignored.is_empty()).then(|| LostWithIt::Ignored {
        paths: ignored,
        deleted_by: crate::vcs::spelled_in(&GitVcs, deletes, files),
    }))
}

/// What goes with the folder `files` of a repository that keeps its own store,
/// in the checkout `around` it. It is a submodule's own where one is recorded
/// there and that checkout has no store for it.
fn lost_with(around: &Path, files: &Path) -> Result<LostWithIt, VcsError> {
    let commits = GitVcs::run(["rev-list", "--all", "--max-count=1"], files);
    let has_commits = !files.join(".git").is_file() && commits.map_or(true, |c| !c.is_empty());
    if !has_commits {
        return Ok(LostWithIt::Files);
    }
    let at = files.strip_prefix(around).unwrap_or(files);
    let named = "config -z --file .gitmodules --get-regexp ^submodule\\..*\\.path$";
    let named = GitVcs::run(named.split(' ').collect::<Vec<_>>(), around).unwrap_or_default();
    let mut named = named.split('\0').filter_map(|line| line.split_once('\n'));
    let modules = topology::of(around)?.git_dir.join("modules");
    let has_no_store = |key: &str| {
        let name = key.strip_prefix("submodule.");
        let name = name.and_then(|name| name.strip_suffix(".path"));
        name.is_some_and(|name| !modules.join(name).exists())
    };
    let is_without = named.any(|(key, path)| Path::new(path) == at && has_no_store(key));
    if !is_without
        || !GitVcs::gitlinks(around)?
            .iter()
            .any(|link| Path::new(link) == at)
    {
        return Ok(LostWithIt::Commits);
    }
    let words = [around, at].map(crate::path_spelling::command_word);
    let moved_by = format!(
        "git -C {} submodule absorbgitdirs -- {}",
        words[0], words[1]
    );
    Ok(LostWithIt::SubmodulesCommits { moved_by })
}

/// Whether `at` itself, no link, is a folder with a repository's files.
pub(super) fn is_repository_folder(at: &Path) -> bool {
    at.symlink_metadata().is_ok_and(|there| there.is_dir()) && holds_a_repository(at)
}

pub(super) fn holds_a_repository(files: &Path) -> bool {
    let link = store_path_in(files);
    let is_link = link.metadata().is_ok_and(|m| m.is_dir() || m.len() > 0);
    is_link && is_repository(&link) || files.join(JJ).join("repo").exists()
}

/// Whether `link`, a `.git` entry, is more than an empty name: git reads past a
/// directory of that name that holds no repository.
fn is_repository(link: &Path) -> bool {
    !link.is_dir() || link.join("HEAD").exists() || link.join("objects").exists()
}

/// A tool puts one named `.git` over files of its own to end git's search for
/// a repository there: uv does in its cache.
fn is_empty_file(entry: &std::fs::DirEntry) -> bool {
    entry.metadata().is_ok_and(|m| m.is_file() && m.len() == 0)
}

fn is_tracked(bare: &Path) -> bool {
    let (Some(parent), Some(name)) = (bare.parent(), bare.file_name().and_then(|n| n.to_str()))
    else {
        return false;
    };
    let head = format!(":(literal){name}/HEAD");
    GitVcs::run(["ls-files", "--", &head], parent).is_ok_and(|listed| !listed.is_empty())
}

/// Each repository under the `modules` directory of `pending` git directories
/// and of each one found there, but those `seen`.
fn modules_beneath(mut pending: Vec<PathBuf>, mut seen: HashSet<CanonicalPath>) -> Vec<PathBuf> {
    let mut found = Vec::new();
    while let Some(git_dir) = pending.pop() {
        for store in module_stores(&git_dir.join("modules")) {
            if seen.insert(CanonicalPath::of(&store)) {
                found.push(store.clone());
                pending.push(store);
            }
        }
    }
    found
}
