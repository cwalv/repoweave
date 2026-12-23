//! Git's settings where a jj-lib caller has to carry them over itself: who
//! commits, and how a commit is signed.

use crate::jj::failed;
use crate::vcs::VcsError;
use std::path::{Path, PathBuf};

/// Who a commit or a log entry is made by, and when.
#[derive(Debug, Clone)]
pub(in crate::jj) struct Who {
    pub(in crate::jj) name: String,
    pub(in crate::jj) email: String,
    pub(in crate::jj) seconds: i64,
    pub(in crate::jj) offset_minutes: i32,
}

impl Who {
    pub(in crate::jj) fn raw_time(&self) -> String {
        let sign = if self.offset_minutes < 0 { '-' } else { '+' };
        let m = self.offset_minutes.abs();
        format!("{} {sign}{:02}{:02}", self.seconds, m / 60, m % 60)
    }
}

fn who(of: gix::actor::SignatureRef<'_>) -> Option<Who> {
    let time = of.time().ok()?;
    Some(Who {
        name: of.name.to_string(),
        email: of.email.to_string(),
        seconds: time.seconds,
        offset_minutes: time.offset / 60,
    })
}

/// The committer git's settings and environment name; `None` where they name
/// none.
pub(in crate::jj) fn identity(repo: &gix::Repository) -> Option<Who> {
    who(repo.committer()?.ok()?)
}

pub(in crate::jj) fn author(repo: &gix::Repository) -> Option<Who> {
    who(repo.author()?.ok()?)
}

/// [`identity`], or rwv's own name for a log entry nobody's name is owed.
pub(in crate::jj) fn signature(repo: &gix::Repository) -> Who {
    identity(repo).unwrap_or_else(|| {
        let now = gix::date::Time::now_local_or_utc();
        Who {
            name: "rwv".to_owned(),
            email: "rwv@localhost".to_owned(),
            seconds: now.seconds,
            offset_minutes: now.offset / 60,
        }
    })
}

/// jj's signing settings, from git's: nothing where git signs no commit.
pub(in crate::jj) fn signing(repo: &gix::Repository) -> Vec<(&'static str, String)> {
    let config = repo.config_snapshot();
    if config.boolean("commit.gpgSign") != Some(true) {
        return Vec::new();
    }
    let read = |key: &str| config.string(key).map(|v| v.to_string());
    let (backend, program, program_key) = match read("gpg.format").as_deref() {
        Some("ssh") => (
            "ssh",
            read("gpg.ssh.program"),
            "signing.backends.ssh.program",
        ),
        Some("x509") => (
            "gpgsm",
            read("gpg.x509.program"),
            "signing.backends.gpgsm.program",
        ),
        _ => ("gpg", read("gpg.program"), "signing.backends.gpg.program"),
    };
    let mut set = vec![
        ("signing.behavior", "own".to_owned()),
        ("signing.backend", backend.to_owned()),
    ];
    set.extend(read("user.signingKey").map(|key| ("signing.key", key)));
    set.extend(program.map(|program| (program_key, program)));
    set
}

/// Drop the settings git keeps for a branch that is gone, from the store's
/// own configuration file.
pub(in crate::jj) fn drop_branch_section(common_dir: &Path, branch: &str) -> Result<(), VcsError> {
    change_local(common_dir, |file| {
        while file.remove_section("branch", Some(branch.into())).is_some() {}
        Ok(())
    })
}

/// Set or drop the remote branch `branch` takes in from.
pub(in crate::jj) fn set_upstream(
    common_dir: &Path,
    branch: &str,
    to: Option<(&str, String)>,
) -> Result<(), VcsError> {
    change_local(common_dir, |file| {
        for (key, value) in [
            ("remote", to.as_ref().map(|(remote, _)| *remote)),
            ("merge", to.as_ref().map(|(_, merge)| merge.as_str())),
        ] {
            match value {
                Some(value) => {
                    file.set_raw_value_by("branch", Some(branch.into()), key.to_owned(), value)
                        .map_err(|e| failed(format!("set branch.{branch}.{key}"), e))?;
                }
                None => {
                    if let Ok(mut section) = file.section_mut("branch", Some(branch.into())) {
                        while section.remove(key).is_some() {}
                    }
                }
            }
        }
        Ok(())
    })
}

/// Add the remote `name` as `git remote add` does.
pub(in crate::jj) fn add_remote(common_dir: &Path, name: &str, url: &str) -> Result<(), VcsError> {
    change_local(common_dir, |file| {
        if file.string_by("remote", Some(name.into()), "url").is_some() {
            return Err(failed(
                format!("add remote {name}"),
                "a remote of that name exists",
            ));
        }
        for (key, value) in [
            ("url", url.to_owned()),
            ("fetch", format!("+refs/heads/*:refs/remotes/{name}/*")),
        ] {
            file.set_raw_value_by("remote", Some(name.into()), key.to_owned(), value.as_str())
                .map_err(|e| failed(format!("set remote.{name}.{key}"), e))?;
        }
        Ok(())
    })
}

/// Point the remote `name` at `url`, as `git remote set-url` does.
pub(in crate::jj) fn repoint_remote(
    common_dir: &Path,
    name: &str,
    url: &str,
) -> Result<(), VcsError> {
    change_local(common_dir, |file| {
        if file.string_by("remote", Some(name.into()), "url").is_none() {
            return Err(failed(format!("repoint remote {name}"), "no such remote"));
        }
        file.set_raw_value_by("remote", Some(name.into()), "url".to_owned(), url)
            .map(drop)
            .map_err(|e| failed(format!("set remote.{name}.url"), e))
    })
}

/// Carry the settings of the branch `from` to the branch `to`, which takes in
/// from nothing.
pub(in crate::jj) fn rename_branch_section(
    common_dir: &Path,
    from: &str,
    to: &str,
) -> Result<(), VcsError> {
    change_local(common_dir, |file| {
        while file.remove_section("branch", Some(to.into())).is_some() {}
        if file
            .rename_section("branch", Some(from.into()), "branch", Some(to.into()))
            .is_err()
        {
            return Ok(());
        }
        if let Ok(mut section) = file.section_mut("branch", Some(to.into())) {
            for key in ["remote", "merge"] {
                while section.remove(key).is_some() {}
            }
        }
        Ok(())
    })
}

/// Set `key` in the store's own configuration file.
pub(in crate::jj) fn set_local(common_dir: &Path, key: &str, value: &str) -> Result<(), VcsError> {
    change_local(common_dir, |file| {
        file.set_raw_value(key, value)
            .map(drop)
            .map_err(|e| failed(format!("set {key}"), e))
    })
}

/// The clone `repo` is of, where its own settings say it has no working copy
/// and it keeps its repository where one with a working copy does.
pub(in crate::jj) fn marked_bare(repo: &gix::Repository) -> Option<PathBuf> {
    let home = match repo.common_dir().file_name()? == crate::git::GIT_DIR_ENTRY_NAME {
        true => repo.common_dir().parent()?,
        false => return None,
    };
    let marked = repo.config_snapshot().boolean("core.bare") == Some(true);
    (marked && is_set_locally(repo, "core.bare")).then(|| home.to_path_buf())
}

/// Record that the clone keeping its repository in `common_dir` has a working
/// copy.
pub(in crate::jj) fn mark_not_bare(common_dir: &Path) -> Result<(), VcsError> {
    set_local(common_dir, "core.bare", "false")
}

/// The file git's settings for `dir` are read from that does not parse: the
/// error gix gives names none.
pub(in crate::jj) fn unreadable_file(dir: &Path) -> Option<PathBuf> {
    use crate::git::{commondir_target, git_dir_link, GitDirLink};
    use gix::config::Source;
    let private_dir = match git_dir_link(dir) {
        Some(GitDirLink::Owned(private) | GitDirLink::Linked(private)) => private,
        None => dir.to_path_buf(),
    };
    let common_dir = commondir_target(&private_dir).unwrap_or(private_dir);
    let mut env = |name: &str| std::env::var_os(name);
    let mut unread = vec![common_dir.join("config")];
    for source in [Source::User, Source::Git, Source::System] {
        unread.extend(source.storage_location(&mut env));
    }
    let mut seen = std::collections::BTreeSet::new();
    while let Some(at) = unread.pop() {
        let Ok(bytes) = std::fs::read(&at) else {
            continue;
        };
        if !seen.insert(at.clone()) {
            continue;
        }
        let Ok(file) = gix::config::File::from_bytes_no_includes(
            &bytes,
            gix::config::file::Metadata::api(),
            Default::default(),
        ) else {
            return Some(at);
        };
        let beside = at.parent().unwrap_or(Path::new(""));
        for named in file.strings("include.path").unwrap_or_default() {
            let named = named.to_string();
            unread.push(match named.strip_prefix("~/") {
                Some(below) => PathBuf::from(env("HOME").unwrap_or_default()).join(below),
                None => beside.join(named),
            });
        }
    }
    None
}

/// Whether the store's own configuration file sets `key`.
pub(in crate::jj) fn is_set_locally(repo: &gix::Repository, key: &str) -> bool {
    repo.config_snapshot()
        .plumbing()
        .string_filter(key, |from| {
            from.source == gix::config::Source::Local && from.level == 0
        })
        .is_some()
}

/// Drop every value of `key` from the store's own configuration file, and the
/// section it leaves empty.
pub(in crate::jj) fn unset_local(common_dir: &Path, key: &str) -> Result<(), VcsError> {
    let key = gix::config::KeyRef::parse_unvalidated(key.into())
        .expect("a key names a section and a value");
    change_local(common_dir, |file| {
        let ids: Vec<_> = file
            .sections_and_ids_by_name(key.section_name)
            .into_iter()
            .flatten()
            .filter(|(section, _)| section.header().subsection_name() == key.subsection_name)
            .map(|(_, id)| id)
            .collect();
        for id in ids {
            let Some(mut section) = file.section_mut_by_id(id) else {
                continue;
            };
            let mut dropped = false;
            while section.remove(key.value_name).is_some() {
                dropped = true;
            }
            if dropped && section.num_values() == 0 {
                file.remove_section_by_id(id);
            }
        }
        Ok(())
    })
}

/// Add `value` to the values `section.name` holds in the store's own
/// configuration file, unless it holds it already.
pub(in crate::jj) fn add_local(
    common_dir: &std::path::Path,
    section: &str,
    name: &str,
    value: &str,
) -> Result<(), VcsError> {
    change_local(common_dir, |file| {
        let held = file.raw_values_by(section, None, name).unwrap_or_default();
        if held.iter().any(|v| v.as_slice() == value.as_bytes()) {
            return Ok(());
        }
        file.section_mut_or_create_new(section, None)
            .and_then(|mut s| s.push(name, Some(value.into())).map(drop))
            .map_err(|e| failed(format!("add to {section}.{name}"), e))
    })
}

fn change_local(
    common_dir: &Path,
    change: impl FnOnce(&mut gix::config::File) -> Result<(), VcsError>,
) -> Result<(), VcsError> {
    let at = common_dir.join("config");
    let before = std::fs::read(&at).map_err(|e| VcsError::io("failed to read config", e))?;
    let mut file = gix::config::File::from_bytes_no_includes(
        &before,
        gix::config::file::Metadata::from(gix::config::Source::Local),
        Default::default(),
    )
    .map_err(|e| failed("read config", e))?;
    change(&mut file)?;
    let after = file.to_bstring();
    if *after == *before {
        return Ok(());
    }
    crate::durable_file::replace(&at, &after).map_err(|e| failed("write config", format!("{e:#}")))
}
