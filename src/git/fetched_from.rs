//! Where git would fetch a remote from: its url once `insteadOf` has rewritten
//! it, and, where that names a directory of this machine, what stands there.

use super::{copies_of, topology, Absent, GitVcs, COPIES_OF_KEY, GIT_DIR_ENTRY_NAME};
use crate::path_spelling::CanonicalPath;
use crate::vcs::{FetchedFrom, MadeFrom, RemoteHandle, VcsError};
use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// Of `remote`, for a git run in `run_in`.
pub(super) fn where_now(run_in: &Path, remote: &RemoteHandle) -> Result<FetchedFrom, VcsError> {
    let url = GitVcs::run(["remote", "get-url", "--", remote.name()], run_in)?;
    let url = url.strip_suffix('\n').unwrap_or(&url);
    if let Some(here) = here(run_in, url)? {
        return Ok(here);
    }
    let ask = ["remote", "get-url", "--push", "--all", "--", remote.name()];
    let pushed_to = GitVcs::run(ask, run_in)?;
    Ok(FetchedFrom::Elsewhere {
        is_pushed_to: pushed_to.lines().eq([url]),
    })
}

/// What `url` finds on this machine, for a git run in `run_in`; `None` where
/// it names a server.
fn here(run_in: &Path, url: &str) -> Result<Option<FetchedFrom>, VcsError> {
    let unread = |why: &str| {
        Some(FetchedFrom::Unread {
            at: url.to_owned(),
            why: why.to_owned(),
        })
    };
    let Some(path) = path_named(url) else {
        return Ok(None);
    };
    let path = match path.starts_with('~') {
        true => match home_expanded(&path, run_in) {
            Ok(path) => path,
            Err(e) => return Ok(unread(&format!("{e:#}"))),
        },
        false => PathBuf::from(path),
    };
    let path = match path.is_absolute() {
        true => path,
        false => match read_from(run_in)? {
            Some(top) => top.join(path),
            None => {
                return Ok(unread(
                    "a relative path, of a repository whose files are away",
                ))
            }
        },
    };
    Ok(Some(standing_at(&path)))
}

/// Where the repository whose store is `store` came from.
pub(super) fn made_from(store: &Path) -> MadeFrom {
    let named = source_logged(store).and_then(|url| here(store, &url).ok());
    let of_the_clone = super::canonical_copy_of(store).map(|copy| standing_at(&copy));
    let is_a_servers = matches!(named, Some(None));
    let (of_servers, pushed) = match (of_servers(store, is_a_servers), GitVcs::pushed(store)) {
        (Ok(of_servers), Ok(pushed)) => (of_servers, pushed),
        _ => Default::default(),
    };
    MadeFrom {
        of_servers,
        pushed,
        here: named.flatten().into_iter().chain(of_the_clone).collect(),
    }
}

/// The remotes at a server whose branches come from there: none where neither
/// the log nor rwv's note says that the store `is_a_servers` clone, and not one
/// that was noted at another url.
fn of_servers(store: &Path, is_a_servers: bool) -> Result<BTreeSet<RemoteHandle>, VcsError> {
    let all = |key: &str| -> Result<Vec<String>, VcsError> {
        let ask = ["config", "--local", "-z", "--get-all", key];
        let said = GitVcs::run_or_absent(ask, store, Absent::ConfigKey)?.unwrap_or_default();
        Ok(said.split_terminator('\0').map(str::to_owned).collect())
    };
    let noted = all(COPIES_OF_KEY)?;
    let mut of_servers = BTreeSet::new();
    for name in GitVcs::remote_names(store)? {
        let urls = all(&format!("remote.{name}.url"))?;
        let is_noted = |url: &String| noted.contains(&copies_of(&name, url));
        let of_it = copies_of(&name, "");
        let is_moved =
            noted.iter().any(|noted| noted.starts_with(&of_it)) && !urls.iter().all(is_noted);
        let remote = RemoteHandle::new(name);
        if (is_a_servers || !noted.is_empty())
            && !is_moved
            && matches!(where_now(store, &remote)?, FetchedFrom::Elsewhere { .. })
        {
            of_servers.insert(remote);
        }
    }
    Ok(of_servers)
}

/// The url the log of the store's own checkout says it was cloned from, as git
/// rewrites it now.
fn source_logged(store: &Path) -> Option<String> {
    let log = std::fs::read(store.join("logs").join("HEAD")).ok()?;
    let first = std::str::from_utf8(log.split(|b| *b == b'\n').next()?).ok()?;
    let (_, message) = first.split_once('\t')?;
    let url = message.strip_prefix("clone: from ")?;
    if path_named(url).is_some() {
        return Some(url.to_owned());
    }
    GitVcs::run_trimmed(["ls-remote", "--get-url", "--", url], store).ok()
}

/// The path `url` is, as git reads one: where no `:` comes before the first
/// `/`, or under `file://`, whose `%` escapes git resolves.
fn path_named(url: &str) -> Option<String> {
    let Some((scheme, rest)) = url.split_once("://") else {
        let is_path = crate::registry::names_a_local_path(url)
            || cfg!(windows) && crate::path_spelling::is_absolute_spelling(url);
        return is_path.then(|| url.to_owned());
    };
    if !scheme.eq_ignore_ascii_case("file") {
        return None;
    }
    let path = crate::registry::percent_decode(rest);
    let drive = path.strip_prefix('/').unwrap_or(&path);
    Some(
        match cfg!(windows) && crate::path_spelling::is_absolute_spelling(drive) {
            true => drive.to_owned(),
            false if path.starts_with('/') => path,
            false => format!("//{path}"),
        },
    )
}

/// `~` and `~user` as the git that serves a fetch reads them.
fn home_expanded(path: &str, run_in: &Path) -> Result<PathBuf, VcsError> {
    let given = format!("rwv.path={path}");
    let ask = ["-c", &given, "config", "--type=path", "--get", "rwv.path"];
    let expanded = GitVcs::run(ask, run_in)?;
    Ok(crate::path_spelling::printed_path(
        expanded.strip_suffix('\n').unwrap_or(&expanded),
    ))
}

/// The directory git reads a relative url from when it runs in `run_in`: the
/// top of its files, or a bare repository itself. `None` for the git directory
/// of files that are elsewhere.
fn read_from(run_in: &Path) -> Result<Option<PathBuf>, VcsError> {
    if let Some(top) = &topology::of(run_in)?.top {
        let is_within = CanonicalPath::of(top).contains(&CanonicalPath::of(run_in));
        return Ok(Some(match is_within {
            true => top.clone(),
            false => run_in.to_path_buf(),
        }));
    }
    let is_bare = GitVcs::run_trimmed(["rev-parse", "--is-bare-repository"], run_in)? == "true";
    Ok(is_bare.then(|| run_in.to_path_buf()))
}

/// What a fetch from `path` finds: a repository there, else under that name
/// with `.git` added.
fn standing_at(path: &Path) -> FetchedFrom {
    let mut with_suffix = path.as_os_str().to_owned();
    with_suffix.push(GIT_DIR_ENTRY_NAME);
    let found = [path.to_path_buf(), with_suffix.into()]
        .into_iter()
        .find_map(|at| match look(&at) {
            Ok(found) => found,
            Err(why) => Some(FetchedFrom::Unread {
                at: crate::workspace::shown(&at).to_string(),
                why,
            }),
        });
    found.unwrap_or_else(|| FetchedFrom::NoneThere(path.to_path_buf()))
}

fn look(at: &Path) -> Result<Option<FetchedFrom>, String> {
    let is_file = match std::fs::metadata(at) {
        Ok(found) => found.is_file(),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(e) => return Err(format!("{e:#}")),
    };
    let at = CanonicalPath::of(at).as_path().to_path_buf();
    if is_file && at.file_name().is_none_or(|name| name != GIT_DIR_ENTRY_NAME) {
        return Err("it is a file, which rwv does not look into".to_owned());
    }
    if !is_file {
        let entries = std::fs::read_dir(&at).map_err(|e| format!("{e:#}"))?;
        let mut names = entries.filter_map(|entry| Some(entry.ok()?.file_name()));
        if !names.any(|name| name == GIT_DIR_ENTRY_NAME || name == "HEAD" || name == "objects") {
            return Ok(None);
        }
    }
    let files = GitVcs::work_dir_for_store(&at);
    let read = topology::of(&files).map_err(|e| format!("{e:#}"))?;
    // Git reads past a repository it cannot read, to the one around it.
    let root = read.top.as_ref().unwrap_or(&read.git_dir);
    match CanonicalPath::of(root) == CanonicalPath::of(&files) {
        true => Ok(Some(FetchedFrom::Repository {
            stands_on: whole(stands_on(&read.common_dir).map_err(|e| format!("{e:#}"))?)?,
            is_shallow: read.common_dir.join("shallow").exists(),
            at: files,
        })),
        false => Err("git reads no repository there".to_owned()),
    }
}

/// `stands_on`, where no pack in it came from a clone that left files out.
fn whole(stands_on: Vec<PathBuf>) -> Result<Vec<PathBuf>, String> {
    let is_partial = |dir: &PathBuf| {
        std::fs::read_dir(dir.join("pack")).is_ok_and(|mut packs| {
            packs.any(|pack| {
                pack.is_ok_and(|p| p.path().extension().is_some_and(|e| e == "promisor"))
            })
        })
    };
    match stands_on.iter().any(is_partial) {
        true => Err("it is a partial clone, without all files of its commits".to_owned()),
        false => Ok(stands_on),
    }
}

/// Each directory the store at `common_dir` is nothing without: its own, and
/// each object directory it reads out of, or one of those does.
fn stands_on(common_dir: &Path) -> Result<Vec<PathBuf>, VcsError> {
    let objects = common_dir.join("objects");
    let mut found = vec![common_dir.to_path_buf(), common_dir.join("refs"), objects];
    let mut at = 2;
    while let Some(objects) = found.get(at).cloned() {
        for lender in super::lenders_named_in(&objects)? {
            if !lender.is_dir() {
                return Err(VcsError::Failed {
                    what: format!("read {}", objects.display()),
                    detail: format!("it reads out of {}, which is gone", lender.display()),
                    ran: false,
                });
            }
            let lender = CanonicalPath::of(&lender).as_path().to_path_buf();
            if !found.contains(&lender) {
                found.push(lender);
            }
        }
        at += 1;
    }
    Ok(found)
}
