//! Git's settings where a jj-lib caller has to carry them over itself: who
//! commits, line endings, and what jj cannot honour and so must refuse.

use super::index;
use crate::jj::failed;
use crate::vcs::VcsError;
use gix::bstr::BStr;
use gix::index::entry::Mode;
use gix::worktree::stack::state::attributes::Source;
use std::path::Path;

const NO_EOL_CONVERSION: &str = "none";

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

/// jj's one line-ending setting, from git's `core.autocrlf`.
pub(in crate::jj) fn eol_conversion(repo: &gix::Repository) -> &'static str {
    let config = repo.config_snapshot();
    match config.string("core.autocrlf").as_deref() {
        Some(v) if v.eq_ignore_ascii_case(b"input") => "input",
        _ if config.boolean("core.autocrlf") == Some(true) => "input-output",
        _ => NO_EOL_CONVERSION,
    }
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

/// Refuse to open a checkout holding a file jj would store otherwise than git
/// does.
pub(in crate::jj) fn refuse_files_jj_stores_otherwise(
    repo: &gix::Repository,
    checkout: &Path,
) -> Result<(), VcsError> {
    let index = index::open(repo)?;
    let files = || {
        index
            .entries()
            .iter()
            .filter(|entry| matches!(entry.mode, Mode::FILE | Mode::FILE_EXECUTABLE))
            .map(|entry| entry.path(&index))
    };
    let refused = |why: String| {
        failed(
            format!("open {} on the jj engine", checkout.display()),
            format!("{why}; the git engine handles it"),
        )
    };
    let conversion = eol_conversion(repo);
    if let Some(path) = files().next().filter(|_| conversion != NO_EOL_CONVERSION) {
        return Err(refused(format!(
            "core.autocrlf is set, and jj would not convert {path} as git does"
        )));
    }
    match first_unhonoured(repo, &index, Source::WorktreeThenIdMapping, files())? {
        Some((path, set)) => Err(refused(format!(
            "{path} has the attribute {set}, which jj does not apply"
        ))),
        None => Ok(()),
    }
}

/// Refuse a write of files jj would write otherwise than git does: a path a
/// filter converts, or one an attribute gives line endings of its own.
pub(in crate::jj) fn refuse_unhonoured_attributes(
    repo: &gix::Repository,
    index: &gix::index::State,
    paths: &[String],
) -> Result<(), VcsError> {
    let paths = paths.iter().map(|path| path.as_str().into());
    match first_unhonoured(repo, index, Source::IdMappingThenWorktree, paths)? {
        Some((path, set)) => Err(failed(
            format!("write {path}"),
            format!("its attribute {set} is one jj does not apply"),
        )),
        None => Ok(()),
    }
}

/// The first of `paths` an attribute has git convert as jj does not, and that
/// attribute.
fn first_unhonoured<'a>(
    repo: &gix::Repository,
    index: &gix::index::State,
    source: Source,
    paths: impl Iterator<Item = &'a BStr>,
) -> Result<Option<(String, String)>, VcsError> {
    let mut stack = repo
        .attributes_only(index, source)
        .map_err(|e| failed("read attributes", anyhow::Error::from(e)))?;
    let mut found = stack.selected_attribute_matches([
        "filter",
        "text",
        "eol",
        "working-tree-encoding",
        "ident",
    ]);
    for path in paths {
        let at = stack
            .at_entry(path, None)
            .map_err(|e| failed("read attributes", e))?;
        if !at.matching_attributes(&mut found) {
            continue;
        }
        if let Some(set) = found
            .iter_selected()
            .find(|m| honoured_by_jj(m.assignment).is_none())
        {
            return Ok(Some((path.to_string(), set.assignment.to_string())));
        }
    }
    Ok(None)
}

fn honoured_by_jj(set: gix::attrs::AssignmentRef<'_>) -> Option<()> {
    use gix::attrs::StateRef;
    match (set.name.as_str(), set.state) {
        (_, StateRef::Unspecified) => Some(()),
        ("text", StateRef::Unset | StateRef::Value(_)) => Some(()),
        ("text", StateRef::Set) => Some(()),
        ("filter" | "ident", StateRef::Unset) => Some(()),
        ("eol", StateRef::Value(v)) if v.as_bstr() == "lf" => Some(()),
        _ => None,
    }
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
