//! What a snapshot asks of a store or a checkout that has not changed since it
//! was last asked. An answer is remembered under the contents of what it is
//! read from, read in this process and not by git, never under a time. A store
//! whose key cannot be read whole is asked every time.

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Set, every remembered answer is asked for again and compared, and a
/// difference fails with the folder and the key.
pub const CHECK: &str = "RWV_SCENARIO_MEMO_CHECK";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Store,
    Checkout,
    WorkingTree,
}

struct Held {
    key: Vec<u8>,
    objects: Vec<PathBuf>,
    answer: Box<dyn Any + Send>,
}

type Remembered = BTreeMap<(PathBuf, Kind), Held>;

static REMEMBERED: Mutex<Remembered> = Mutex::new(BTreeMap::new());
static ANSWERED_FROM_MEMORY: AtomicUsize = AtomicUsize::new(0);
static ASKED: AtomicUsize = AtomicUsize::new(0);

pub fn answered_from_memory() -> usize {
    ANSWERED_FROM_MEMORY.load(Ordering::Relaxed)
}

pub fn asked() -> usize {
    ASKED.load(Ordering::Relaxed)
}

/// `ask`'s answer about the store at `dir`: its refs, HEAD, packed refs,
/// shallow file and each linked worktree's HEAD and refs, with `also` for
/// whatever else the answer reads. It counts only while every file under
/// `objects/` that was there when it was asked still is; new ones do not
/// matter.
pub fn of_store<T: Clone + Debug + Send + 'static>(
    dir: &Path,
    also: &[u8],
    ask: impl FnOnce() -> T,
) -> T {
    let read_key = || {
        store_key(dir).map(|mut key| {
            part(&mut key, "also", Some(also.to_vec()));
            key
        })
    };
    let objects = git_dir(dir).map(|git_dir| git_dir.join("objects"));
    remember(Kind::Store, dir, read_key, objects, ask)
}

/// `ask`'s answer about the checkout at `dir`: its HEAD, index and
/// `rwv.lock`, and the marks of an operation git has under way.
pub fn of_checkout<T: Clone + Debug + Send + 'static>(dir: &Path, ask: impl FnOnce() -> T) -> T {
    remember(Kind::Checkout, dir, || checkout_key(dir), None, ask)
}

/// `ask`'s answer about what the checkout at `dir` holds beside its commit:
/// its HEAD and the commit it names, index, config, excludes and attributes,
/// the marks of an operation git has under way, and the path, kind,
/// executable bit and content of every file of its working tree, each nested
/// repository taken as one entry. It counts only while every object it
/// needed still is, as for a store.
pub fn of_working_tree<T: Clone + Debug + Send + 'static>(
    dir: &Path,
    ask: impl FnOnce() -> T,
) -> T {
    let objects = git_dir(dir).map(|git_dir| common_dir(&git_dir).join("objects"));
    remember(
        Kind::WorkingTree,
        dir,
        || working_tree_key(dir),
        objects,
        ask,
    )
}

/// An answer is filed only where the key read after asking is the key read
/// before it: a write in between would otherwise file it under the wrong key.
fn remember<T: Clone + Debug + Send + 'static>(
    kind: Kind,
    dir: &Path,
    read_key: impl Fn() -> Option<Vec<u8>>,
    objects_dir: Option<PathBuf>,
    ask: impl FnOnce() -> T,
) -> T {
    let Some(key) = read_key() else {
        return ask();
    };
    let at = (dir.to_path_buf(), kind);
    let held = REMEMBERED
        .lock()
        .unwrap()
        .get(&at)
        .filter(|held| held.key == key && held.objects.iter().all(|object| object.exists()))
        .and_then(|held| held.answer.downcast_ref::<T>().cloned());
    if let Some(held) = held {
        ANSWERED_FROM_MEMORY.fetch_add(1, Ordering::Relaxed);
        if std::env::var_os(CHECK).is_some() {
            let again = ask();
            assert_eq!(
                format!("{held:#?}"),
                format!("{again:#?}"),
                "the remembered answer about the {kind:?} {} differs from asking again; its key:\n{}",
                dir.display(),
                String::from_utf8_lossy(&key)
            );
        }
        return held;
    }
    let objects = objects_dir
        .map(|objects| files_under(&objects))
        .unwrap_or_default();
    let answer = ask();
    ASKED.fetch_add(1, Ordering::Relaxed);
    if read_key().as_ref() == Some(&key) {
        REMEMBERED.lock().unwrap().insert(
            at,
            Held {
                key,
                objects,
                answer: Box::new(answer.clone()),
            },
        );
    }
    answer
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(at) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&at) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn git_dir(dir: &Path) -> Option<PathBuf> {
    let dot_git = dir.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let named = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
        return Some(if named.is_absolute() {
            named
        } else {
            dir.join(named)
        });
    }
    (dir.join("HEAD").is_file() && dir.join("objects").is_dir()).then(|| dir.to_path_buf())
}

fn part(key: &mut Vec<u8>, label: &str, content: Option<Vec<u8>>) {
    key.extend_from_slice(label.as_bytes());
    match content {
        Some(content) => {
            key.extend_from_slice(format!("[{}]", content.len()).as_bytes());
            key.extend_from_slice(&content);
        }
        None => key.extend_from_slice(b"[absent]"),
    }
    key.push(b'\n');
}

fn file_part(key: &mut Vec<u8>, label: &str, path: &Path) {
    part(key, label, std::fs::read(path).ok());
}

fn tree_parts(key: &mut Vec<u8>, label: &str, root: &Path) {
    for path in files_under(root) {
        let name = path.strip_prefix(root).unwrap_or(&path).display();
        file_part(key, &format!("{label}/{name}"), &path);
    }
}

fn store_key(dir: &Path) -> Option<Vec<u8>> {
    let git_dir = git_dir(dir)?;
    let config = std::fs::read_to_string(git_dir.join("config")).unwrap_or_default();
    if git_dir.join("reftable").exists()
        || config.contains("reftable")
        || git_dir.join("commondir").exists()
    {
        return None;
    }
    let mut key = Vec::new();
    for name in ["HEAD", "packed-refs", "shallow", "info/grafts"] {
        file_part(&mut key, name, &git_dir.join(name));
    }
    tree_parts(&mut key, "refs", &git_dir.join("refs"));
    let worktrees = git_dir.join("worktrees");
    let mut linked: Vec<PathBuf> = std::fs::read_dir(&worktrees)
        .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default();
    linked.sort();
    for worktree in linked {
        let name = worktree.file_name().unwrap().to_string_lossy().into_owned();
        file_part(
            &mut key,
            &format!("worktrees/{name}/HEAD"),
            &worktree.join("HEAD"),
        );
        tree_parts(
            &mut key,
            &format!("worktrees/{name}/refs"),
            &worktree.join("refs"),
        );
    }
    Some(key)
}

fn checkout_key(dir: &Path) -> Option<Vec<u8>> {
    let git_dir = git_dir(dir)?;
    let mut key = Vec::new();
    for name in ["HEAD", "index", "MERGE_HEAD", "CHERRY_PICK_HEAD"] {
        file_part(&mut key, name, &git_dir.join(name));
    }
    for name in ["rebase-merge", "rebase-apply"] {
        part(&mut key, name, git_dir.join(name).exists().then(Vec::new));
    }
    file_part(&mut key, "rwv.lock", &dir.join("rwv.lock"));
    Some(key)
}

fn common_dir(git_dir: &Path) -> PathBuf {
    match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(named) => git_dir.join(named.trim()),
        Err(_) => git_dir.to_path_buf(),
    }
}

fn working_tree_key(dir: &Path) -> Option<Vec<u8>> {
    let git_dir = git_dir(dir)?;
    let common = common_dir(&git_dir);
    let mut key = Vec::new();
    for name in [
        "HEAD",
        "index",
        "config",
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
    ] {
        file_part(&mut key, name, &git_dir.join(name));
    }
    for name in ["rebase-merge", "rebase-apply"] {
        part(&mut key, name, git_dir.join(name).exists().then(Vec::new));
    }
    for name in ["config", "packed-refs", "info/exclude", "info/attributes"] {
        file_part(&mut key, &format!("common/{name}"), &common.join(name));
    }
    let head = std::fs::read_to_string(git_dir.join("HEAD")).unwrap_or_default();
    if let Some(named) = head.trim().strip_prefix("ref: ") {
        file_part(&mut key, named, &common.join(named));
    }
    let mut dirs = vec![PathBuf::new()];
    while let Some(rel) = dirs.pop() {
        let mut entries: Vec<std::fs::DirEntry> = std::fs::read_dir(dir.join(&rel))
            .ok()?
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            if entry.file_name() == ".git" {
                continue;
            }
            let path = rel.join(entry.file_name());
            let label = format!("tree/{}", path.display());
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                part(&mut key, &label, None);
                continue;
            };
            let kind = meta.file_type();
            if kind.is_symlink() {
                let target = std::fs::read_link(entry.path()).ok()?;
                part(
                    &mut key,
                    &format!("{label} link"),
                    Some(target.into_os_string().into_encoded_bytes()),
                );
            } else if kind.is_dir() {
                if entry.path().join(".git").exists() {
                    part(&mut key, &format!("{label} repository"), Some(Vec::new()));
                } else {
                    dirs.push(path);
                }
            } else if kind.is_file() {
                let executable = executable(&meta);
                part(
                    &mut key,
                    &format!("{label} file {executable}"),
                    std::fs::read(entry.path()).ok(),
                );
            } else {
                part(&mut key, &format!("{label} other"), Some(Vec::new()));
            }
        }
    }
    Some(key)
}

#[cfg(unix)]
fn executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_meta: &std::fs::Metadata) -> bool {
    false
}
