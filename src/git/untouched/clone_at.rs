//! A clone read as a whole. Git has no command that moves one, and its `worktree
//! repair` mends neither a checkout inside the clone nor a link that is
//! written relative, so both files of each link are read and spelled here.

use super::{entries_of, is_absent, metadata_of, printed_path, read_failed, store_path_in, GitVcs};
use crate::git::{git_dir_link, module_stores, GitDirLink, GIT_DIR_ENTRY_NAME};
use crate::path_spelling::{weave_relative, wire_path, CanonicalPath};
use crate::vcs::{
    AtPlace, CloneSeen, LinkText, Linked, LinkedAt, Look, StoreSeen, VcsError, WholeClones,
};
use crate::whose::change::{CheckoutAt, StoreAt};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

mod whole_checkout;

pub(in crate::git) use whole_checkout::only_there;

const LEADS: &str = "gitdir: ";

impl WholeClones for GitVcs {
    fn clone_at(
        &self,
        at: &Path,
        look: Look,
        beside: &BTreeSet<PathBuf>,
    ) -> Result<AtPlace, VcsError> {
        let stays = |why: String| Ok(AtPlace::Stays(why));
        let Some(meta) = metadata_of(at)? else {
            return Ok(AtPlace::Nothing);
        };
        if meta.is_symlink() {
            return stays("it's a link, and what it leads to lies elsewhere".to_owned());
        }
        let store = store_path_in(at);
        match metadata_of(&store)? {
            Some(meta) if meta.is_dir() => {}
            Some(_) => return stays("the store of what stands there lies elsewhere".to_owned()),
            None => return stays("what stands there is no clone".to_owned()),
        }
        let Some(seen) = self.store_at(at)? else {
            return stays("nothing here tells its store from another".to_owned());
        };
        let holds = match walk_clone(at, beside)? {
            Walked::All(holds) => holds,
            Walked::Stays(why) => return stays(why),
        };
        let (linked, missing) = found_and_missing(linked_to(&store, at)?, &store, at, beside)?;
        if look == Look::TakesAway {
            if let Some(one) = linked.first() {
                let folder = one.folder(at);
                return stays(format!("the checkout {} is linked to it", folder.display()));
            }
        } else {
            let elsewhere = |one: &&Linked| matches!(one.at, LinkedAt::Elsewhere(_));
            for one in linked.iter().filter(elsewhere) {
                if has_submodules(&store, one) {
                    let folder = one.folder(at).display().to_string();
                    return stays(format!(
                        "the checkout {folder}, which is linked to it, has a submodule"
                    ));
                }
            }
            if borrows_by_relative_path(&store)? {
                return stays("it borrows objects from a path written relative to it".to_owned());
            }
        }
        Ok(AtPlace::Clone(CloneSeen {
            store: seen,
            holds: (look != Look::Moves).then_some(holds),
            linked,
            missing,
        }))
    }

    fn moving_checkout_at(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
        beside: &BTreeSet<PathBuf>,
    ) -> Result<AtPlace, VcsError> {
        let stays = |why: String| Ok(AtPlace::Stays(why));
        match self.id_at(at, store)? {
            Ok(Some(_)) => {}
            Ok(None) => return Ok(AtPlace::Nothing),
            Err(why) => return stays(why),
        }
        let Some(seen) = StoreSeen::at(&at.0).map_err(read_failed(&at.0))? else {
            return stays("nothing here tells its folder from another".to_owned());
        };
        let mut inside = linked_to(&store.0, &at.0)?;
        inside.retain(|one| matches!(one.at, LinkedAt::Inside(_)));
        let (linked, missing) = found_and_missing(inside, &store.0, &at.0, beside)?;
        if let Some(one) = linked.iter().find(|one| has_submodules(&store.0, one)) {
            let folder = one.folder(&at.0).display().to_string();
            return stays(format!(
                "a submodule in {folder} leads by path to its store and back, and git moves no \
                 such checkout either"
            ));
        }
        let link = store_path_in(&at.0);
        let records = linked.iter().map(|one| record_in(&store.0, &one.id));
        let records: Vec<PathBuf> = records.collect();
        let folders = [(&at.0, &link)].into_iter();
        for (root, own) in folders.chain(records.iter().map(|record| (record, record))) {
            let part = Part {
                root,
                store: own,
                own: CanonicalPath::of(&store.0.join("worktrees")),
                told: &|_| Tells::Below,
            };
            if let Walked::Stays(why) = walk(&mut Sha256::new(), &part)? {
                return stays(why);
            }
        }
        Ok(AtPlace::Clone(CloneSeen {
            store: seen,
            holds: None,
            linked,
            missing,
        }))
    }

    fn store_at(&self, at: &Path) -> Result<Option<StoreSeen>, VcsError> {
        let store = store_path_in(at);
        StoreSeen::at(&store).map_err(read_failed(&store))
    }

    fn holds(&self, at: &Path, beside: &BTreeSet<PathBuf>) -> Result<String, VcsError> {
        match walk_clone(at, beside)? {
            Walked::All(holds) => Ok(holds),
            Walked::Stays(why) => Err(VcsError::unreadable(at, why)),
        }
    }

    fn links_to_write(
        &self,
        linked: &[Linked],
        store: Option<&StoreAt>,
        stood: &Path,
        stands: &Path,
    ) -> Result<Vec<LinkText>, VcsError> {
        let store_in = |clone: &Path| store.map_or_else(|| store_path_in(clone), |it| it.0.clone());
        let mut write = Vec::new();
        for one in linked {
            let (folder, stood_in) = (one.folder(stands), one.folder(stood));
            let [record, was] = [stands, stood].map(|at| record_in(&store_in(at), &one.id));
            let link = store_path_in(&folder);
            if let Some((now, relative)) = named_in(&link, LEADS)? {
                // What is written relative says another place once its file has moved.
                let then = named_from(&link, LEADS, &stood_in)?.map(|(then, _)| then);
                let says_so_still = relative && then.is_some_and(|then| same(&then, &was));
                if is_ours(&now, &was, &record) || says_so_still && !same(&now, &record) {
                    let text = spelled(&folder, &record, relative);
                    write.push(LinkText {
                        file: link.clone(),
                        text: format!("{LEADS}{text}\n"),
                    });
                }
            }
            let back = record.join("gitdir");
            if let Some((now, relative)) = named_in(&back, "")? {
                let was = store_path_in(&stood_in);
                if is_ours(&now, &was, &link) {
                    let text = spelled(&record, &link, relative);
                    write.push(LinkText {
                        file: back,
                        text: format!("{text}\n"),
                    });
                }
            }
        }
        Ok(write)
    }
}

impl Linked {
    fn folder(&self, clone: &Path) -> PathBuf {
        match &self.at {
            LinkedAt::Inside(path) if path.as_os_str().is_empty() => clone.to_path_buf(),
            LinkedAt::Inside(path) => clone.join(path),
            LinkedAt::Elsewhere(at) => at.clone(),
        }
    }
}

/// Whether the checkout at `folder` is one of `beside`, or in the folder of some
/// run.
fn is_beside(folder: &Path, beside: &BTreeSet<PathBuf>) -> bool {
    beside.contains(folder) || crate::writer::is_aside(folder)
}

/// Whether a link that names `now` has still to be led to `is`: it leads
/// nowhere, or to where that `was`.
fn is_ours(now: &Path, was: &Path, is: &Path) -> bool {
    !same(now, is) && (same(now, was) || now.symlink_metadata().is_err())
}

fn same(one: &Path, other: &Path) -> bool {
    CanonicalPath::of(&plain(one)) == CanonicalPath::of(&plain(other))
}

/// `at` without its `..`, of which the folders before may be gone.
fn plain(at: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in at.components() {
        match part {
            Component::ParentDir => drop(plain.pop()),
            Component::CurDir => {}
            part => plain.push(part),
        }
    }
    plain
}

fn record_in(store: &Path, id: &str) -> PathBuf {
    store.join("worktrees").join(id)
}

fn has_submodules(store: &Path, one: &Linked) -> bool {
    !module_stores(&record_in(store, &one.id).join("modules")).is_empty()
}

/// Those of `linked`, as seen from `home`, that lead to `store` too, and the
/// folders of those that aren't there.
fn found_and_missing(
    linked: Vec<Linked>,
    store: &Path,
    home: &Path,
    beside: &BTreeSet<PathBuf>,
) -> Result<(Vec<Linked>, Vec<PathBuf>), VcsError> {
    let (mut found, mut missing) = (Vec::new(), Vec::new());
    for one in linked {
        let folder = one.folder(home);
        if is_beside(&folder, beside) {
            continue;
        }
        match leads_from(&folder)? {
            None => missing.push(folder),
            Some(to) if same(&to, &record_in(store, &one.id)) => found.push(one),
            Some(_) => {}
        }
    }
    Ok((found, missing))
}

/// The path that `file` names after `begins`, and whether it's written relative
/// to the file's folder. `None` where no such file stands.
fn named_in(file: &Path, begins: &str) -> Result<Option<(PathBuf, bool)>, VcsError> {
    named_from(file, begins, file.parent().unwrap_or(Path::new("")))
}

/// The same as if the file stood in `folder`.
fn named_from(
    file: &Path,
    begins: &str,
    folder: &Path,
) -> Result<Option<(PathBuf, bool)>, VcsError> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if is_absent(&e) || e.kind() == ErrorKind::IsADirectory => return Ok(None),
        Err(e) => return Err(read_failed(file)(e)),
    };
    let named = text.strip_prefix(begins).map(|named| named.trim_end());
    Ok(named.map(|named| {
        let named = printed_path(named);
        (folder.join(&named), named.is_relative())
    }))
}

fn leads_from(checkout: &Path) -> Result<Option<PathBuf>, VcsError> {
    let named = named_in(&store_path_in(checkout), LEADS)?;
    Ok(named.map(|(named, _)| named))
}

fn spelled(folder: &Path, to: &Path, relative: bool) -> String {
    if !relative {
        return wire_path(to);
    }
    let (folder, to) = (CanonicalPath::of(folder), CanonicalPath::of(to));
    let (mut from, mut to) = (
        folder.as_path().components().peekable(),
        to.as_path().components().peekable(),
    );
    while from.peek().is_some() && from.peek() == to.peek() {
        from.next();
        to.next();
    }
    let up = from.map(|_| Component::ParentDir);
    weave_relative(&up.chain(to).collect::<PathBuf>())
}

/// The checkouts that `store` has a record of, as seen from the folder `home`.
fn linked_to(store: &Path, home: &Path) -> Result<Vec<Linked>, VcsError> {
    let records = store.join("worktrees");
    let home = CanonicalPath::of(home);
    let mut linked = Vec::new();
    for entry in entries_of(&records)? {
        let Ok(id) = entry.file_name().into_string() else {
            let not_text = "the name of one of its checkouts isn't UTF-8";
            return Err(VcsError::unreadable(store, not_text));
        };
        let Some((link, _)) = named_in(&entry.path().join("gitdir"), "")? else {
            continue;
        };
        let link = plain(&link);
        let folder = CanonicalPath::of(link.parent().unwrap_or(&link)).into_path_buf();
        let at = match folder.strip_prefix(home.as_path()) {
            Ok(inside) => LinkedAt::Inside(inside.to_path_buf()),
            Err(_) => LinkedAt::Elsewhere(folder),
        };
        linked.push(Linked { id, at });
    }
    Ok(linked)
}

fn borrows_by_relative_path(store: &Path) -> Result<bool, VcsError> {
    let list = store.join("objects/info/alternates");
    match std::fs::read_to_string(&list) {
        Ok(listed) => Ok(listed.lines().any(|line| {
            let is_path = !line.is_empty() && !line.starts_with(['#', '"']);
            is_path && Path::new(line).is_relative()
        })),
        Err(e) if is_absent(&e) => Ok(false),
        Err(e) => Err(read_failed(&list)(e)),
    }
}

enum Walked {
    All(String),
    Stays(String),
}

/// Every name in `clone`, but for the records of the checkouts in `beside`.
fn walk_clone(clone: &Path, beside: &BTreeSet<PathBuf>) -> Result<Walked, VcsError> {
    let store = store_path_in(clone);
    let records = store.join("worktrees");
    let of_beside = linked_to(&store, clone)?.into_iter().filter_map(|one| {
        is_beside(&one.folder(clone), beside).then(|| record_in(&store, &one.id))
    });
    let of_beside: BTreeSet<PathBuf> = of_beside.collect();
    let mut all = Sha256::new();
    let part = Part {
        root: clone,
        store: &store,
        own: CanonicalPath::of(clone),
        told: &|at| match at == records {
            true => Tells::Below,
            false if of_beside.contains(at) => Tells::Nothing,
            false => Tells::All,
        },
    };
    walk(&mut all, &part)
}

/// How much of a name and of what is below it tells one state from another.
enum Tells {
    All,
    Below,
    Nothing,
}

struct Part<'a> {
    root: &'a Path,
    /// Where the VCS's own files are.
    store: &'a Path,
    /// A repository in it is part of it if its store is in here.
    own: CanonicalPath,
    told: &'a dyn Fn(&Path) -> Tells,
}

/// Look at every name below a folder, no link followed. What tells one state
/// from another is where each file is, how long it is and when it was written.
fn walk(all: &mut Sha256, part: &Part<'_>) -> Result<Walked, VcsError> {
    let stays = |why: String| Ok(Walked::Stays(why));
    let (root, store) = (part.root, part.store);
    if let Some(at) = mounted_below(&CanonicalPath::of(root))? {
        return stays(format!("another disk is mounted in it at {}", at.display()));
    }
    let disk = disk_of(root)?;
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let mut entries = entries_of(&folder)?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let at = entry.path();
            let tells = (part.told)(&at);
            if matches!(tells, Tells::Nothing) {
                continue;
            }
            let meta = entry.metadata().map_err(read_failed(&at))?;
            let in_store = folder.strip_prefix(store).is_ok();
            if in_store && entry.file_name() == crate::writer::CLAIM {
                continue;
            }
            if in_store && meta.is_file() && at.extension().is_some_and(|ext| ext == "lock") {
                return stays(format!(
                    "git is at work in it, or was cut short: {} stands there",
                    at.display()
                ));
            }
            if entry.file_name() == GIT_DIR_ENTRY_NAME && at != store {
                match git_dir_link(&folder) {
                    Some(GitDirLink::Linked(to))
                        if part
                            .own
                            .contains(&CanonicalPath::of(&plain(&folder.join(&to)))) => {}
                    _ => {
                        return stays(format!("another repository is in it: {}", folder.display()))
                    }
                }
            }
            if meta.is_dir() {
                if disk_of(&at)? != disk {
                    return stays(format!("another disk is mounted in it at {}", at.display()));
                }
                folders.push(at.clone());
            }
            if matches!(tells, Tells::All) {
                let name = at.strip_prefix(root).unwrap_or(&at);
                line_of(all, &at, name, &meta)?;
            }
        }
    }
    Ok(Walked::All(format!("{:x}", all.clone().finalize())))
}

/// A folder is told by its name alone: what comes and goes in it touches its
/// own time.
fn line_of(all: &mut Sha256, at: &Path, name: &Path, meta: &Metadata) -> Result<(), VcsError> {
    let text = name.as_os_str().as_encoded_bytes();
    all.update((text.len() as u64).to_le_bytes());
    all.update(text);
    if meta.is_dir() {
        all.update(b"folder");
    } else if meta.is_symlink() {
        let to = std::fs::read_link(at).map_err(read_failed(at))?;
        let to = to.as_os_str().as_encoded_bytes();
        all.update((to.len() as u64).to_le_bytes());
        all.update(to);
    } else {
        let written = meta.modified().map_err(read_failed(at))?;
        let since = written.duration_since(UNIX_EPOCH).unwrap_or_default();
        all.update(meta.len().to_le_bytes());
        all.update(since.as_nanos().to_le_bytes());
    }
    Ok(())
}

#[cfg(unix)]
fn disk_of(at: &Path) -> Result<Option<u64>, VcsError> {
    use std::os::unix::fs::MetadataExt;
    let meta = at.symlink_metadata().map_err(read_failed(at))?;
    Ok(Some(meta.dev()))
}

/// A disk mounted in a folder is a link of its own kind there, which no walk
/// follows.
#[cfg(not(unix))]
fn disk_of(_: &Path) -> Result<Option<u64>, VcsError> {
    Ok(None)
}

/// A folder of the same disk can be mounted there too, which its number
/// doesn't show.
#[cfg(target_os = "linux")]
fn mounted_below(home: &CanonicalPath) -> Result<Option<PathBuf>, VcsError> {
    use std::os::unix::ffi::OsStringExt;
    let list = Path::new("/proc/self/mountinfo");
    let listed = match std::fs::read(list) {
        Ok(listed) => listed,
        Err(e) if is_absent(&e) => return Ok(None),
        Err(e) => return Err(read_failed(list)(e)),
    };
    let places = listed.split(|b| *b == b'\n').filter_map(|line| {
        let spelled = line.split(|b| *b == b' ').nth(4)?;
        let (mut place, mut rest) = (Vec::new(), spelled);
        while let Some((first, after)) = rest.split_first() {
            let octal = (*first == b'\\').then(|| after.get(..3)).flatten();
            let octal = octal.and_then(|digits| std::str::from_utf8(digits).ok());
            match octal.and_then(|digits| u8::from_str_radix(digits, 8).ok()) {
                Some(byte) => {
                    place.push(byte);
                    rest = &after[3..];
                }
                None => {
                    place.push(*first);
                    rest = after;
                }
            }
        }
        Some(PathBuf::from(std::ffi::OsString::from_vec(place)))
    });
    let mut below = places.filter(|at| at.strip_prefix(home.as_path()).is_ok());
    Ok(below.next())
}

#[cfg(not(target_os = "linux"))]
fn mounted_below(_: &CanonicalPath) -> Result<Option<PathBuf>, VcsError> {
    Ok(None)
}
