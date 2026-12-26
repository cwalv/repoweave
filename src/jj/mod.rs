//! The VCS seam on jj-lib. Commits, trees, merges and branch moves are jj
//! operations; what makes a member read as plain git to a git user is below
//! `present`.

#[cfg_attr(not(test), expect(dead_code, reason = "no verb asks yet"))]
mod along;
#[cfg(test)]
mod along_tests;
#[cfg(test)]
mod blobs_tests;
mod by_git;
mod change;
mod changed_elsewhere;
#[cfg(test)]
mod changed_elsewhere_tests;
mod changed_history;
#[cfg(test)]
mod changed_history_tests;
mod checkout;
#[cfg(all(test, unix))]
mod converting_tests;
mod engine;
mod file_reads;
#[cfg(all(test, unix))]
mod gits_encodings_tests;
mod history;
mod hold;
mod integrate;
mod leave;
#[cfg(test)]
mod leave_tests;
mod let_go;
mod listed;
#[cfg(test)]
mod listed_tests;
mod log_ref;
mod long_paths;
#[cfg(test)]
mod long_paths_tests;
mod making;
mod moved_elsewhere;
#[cfg(test)]
mod moved_elsewhere_tests;
#[cfg(test)]
mod names_tests;
mod other_versions;
#[cfg(test)]
mod other_versions_tests;
mod pending;
#[cfg(all(test, unix))]
mod placing_tests;
#[cfg(test)]
mod pointer_tests;
mod present;
mod project;
mod reach;
mod recording;
mod records;
mod refit;
#[cfg(test)]
mod refit_tests;
mod restore;
mod revert;
mod set_aside;
#[cfg(test)]
mod set_aside_tests;
#[cfg(test)]
mod sparse_tests;
mod store;
#[cfg(test)]
mod store_tests;
mod three;
#[cfg(all(test, unix))]
mod unconverted_tests;
pub(crate) mod undo;
#[cfg(test)]
mod unsupported_tests;
#[cfg_attr(not(test), expect(dead_code, reason = "no verb asks yet"))]
mod waiting;
#[cfg(test)]
mod waiting_tests;
mod whole_trees;
#[cfg(test)]
mod whole_trees_tests;
mod write;
#[cfg(test)]
mod write_tests;

pub(crate) use crate::oplog::running::unlogged;
use crate::vcs::{
    Action, Checkout, CommitId, CommitIn, Identity, OpenFailure, ProjectStore, Spelling, Store,
    Vcs, VcsError,
};
pub(crate) use recording::{logged, Logs};
use std::path::Path;
use std::sync::OnceLock;

#[derive(Debug)]
pub(crate) struct JjVcs;

pub(crate) fn jj_vcs() -> Box<dyn Vcs> {
    Box::new(JjVcs)
}

pub(super) fn failed(what: impl std::fmt::Display, why: impl std::fmt::Display) -> VcsError {
    VcsError::Failed {
        what: what.to_string(),
        detail: said(why),
        ran: true,
    }
}

/// What jj says went wrong, its paths as a person spells them.
fn said(why: impl std::fmt::Display) -> String {
    crate::path_spelling::without_verbatim_prefixes(&format!("{why:#}"))
}

pub(super) trait OrFailed<T> {
    fn or_failed(self, what: &str) -> Result<T, VcsError>;
}

impl<T, E: Into<anyhow::Error>> OrFailed<T> for Result<T, E> {
    fn or_failed(self, what: &str) -> Result<T, VcsError> {
        self.map_err(|e| failed(what, format!("{:#}", e.into())))
    }
}

/// Settings gix heeds where git does not: git composes names on Apple's systems
/// alone, and asks `core.safecrlf` only of a file it stores.
const HEEDED_BY_GIX_ALONE: &[&str] = if cfg!(target_vendor = "apple") {
    &["core.safecrlf=false"]
} else {
    &["core.safecrlf=false", "core.precomposeUnicode=false"]
};

/// Have each file `repo` names in its config looked for where git, which goes
/// to the top of a checkout first, looks: gix takes a relative path from the
/// directory rwv was started in.
fn name_files_from_the_top(repo: &mut gix::Repository) -> Result<(), VcsError> {
    const WHAT: &str = "read git's settings";
    let Some(top) = repo.workdir().map(Path::to_path_buf) else {
        return Ok(());
    };
    let top = std::path::absolute(top).or_failed(WHAT)?;
    for key in ["core.excludesFile", "core.attributesFile"] {
        let named = repo.config_snapshot().trusted_path(key).or_failed(WHAT)?;
        let Some(path) = named.filter(|path| path.is_relative()) else {
            continue;
        };
        let path = gix::path::into_bstr(top.join(path)).or_failed(WHAT)?;
        let mut config = repo.config_snapshot_mut();
        config.set_raw_value(key, path.as_ref()).or_failed(WHAT)?;
        config.commit().or_failed(WHAT)?;
    }
    Ok(())
}

/// The repository at `dir`. Comparing a file means making the object git would
/// store for it, which a verb that only reads keeps in memory.
pub(super) fn gix_at(dir: &Path) -> Result<gix::Repository, VcsError> {
    let options = gix::open::Options::default().config_overrides(HEEDED_BY_GIX_ALONE.to_vec());
    let mut repo = gix::open_opts(dir, options).map_err(|e| {
        let mut why = format!("{:#}", anyhow::Error::from(e));
        if let Some(file) = present::config::unreadable_file(dir) {
            why = format!("{why}, in file {}", file.display());
        }
        VcsError::unreadable(dir.to_path_buf(), why)
    })?;
    present::head::refuse_reftable(&repo, dir)?;
    name_files_from_the_top(&mut repo)?;
    hold::tell_programs_of(&mut repo)?;
    Ok(match crate::engine::only_reads() {
        true => repo.with_object_memory(),
        false => repo,
    })
}

pub(super) fn oid(id: &CommitId) -> gix::ObjectId {
    gix::ObjectId::from_hex(id.as_str().as_bytes()).expect("a commit id is a full object name")
}

pub(super) fn commit_id(id: impl AsRef<gix::oid>) -> CommitId {
    CommitId::parse(&id.as_ref().to_hex().to_string()).expect("an object name is a commit id")
}

impl Vcs for JjVcs {
    fn identity(&self) -> &Identity {
        static IDENTITY: OnceLock<Identity> = OnceLock::new();
        IDENTITY.get_or_init(|| Identity {
            name: "jj",
            ..by_git::git_itself().clone()
        })
    }

    fn outdated_tool(&self) -> Option<crate::vcs::OutdatedTool> {
        other_versions::too_old_on_path()
    }

    fn open(&self, dir: &Path) -> Result<Checkout, VcsError> {
        let checkout = checkout::open(dir)?;
        if !crate::engine::only_reads()
            && (moved_elsewhere::branch_let_go(dir)?.is_some() || set_aside::lost_its_store(dir)?)
        {
            engine::Session::open(dir)?;
        }
        Ok(checkout)
    }

    fn refuse_if_unwritable(&self, dir: &Path) -> Result<(), VcsError> {
        present::unsupported::without_file_locks(&gix_at(dir)?, dir)
    }

    fn mend_marked_bare(&self, dir: &Path) -> Result<(), VcsError> {
        match checkout::open(dir) {
            Err(e) if e.is_marked_bare() => {
                present::config::mark_not_bare(gix_at(dir)?.common_dir())
            }
            opened => opened.map(drop),
        }
    }

    fn open_store(&self, at: &Path) -> Result<Store, VcsError> {
        store::open(at)
    }

    fn project_store(&self) -> Option<&dyn ProjectStore> {
        Some(self)
    }

    fn leaving(&self) -> Option<&dyn crate::vcs::Leaving> {
        Some(self)
    }

    fn init_repo(&self, dest: &Path) -> Result<(), VcsError> {
        by_git::make_a_repo(dest)
    }

    fn init_bare_repo(&self, dest: &Path) -> Result<(), VcsError> {
        by_git::make_a_bare_repo(dest)
    }

    fn clone_repo(
        &self,
        url: &crate::registry::CloneUrl,
        dest: &Path,
        checkout: crate::vcs::CloneCheckout,
    ) -> Result<crate::vcs::RemoteHandle, VcsError> {
        by_git::clone(url, dest, checkout)
    }

    fn has_commit_identity(&self, at: CommitIn<'_>) -> Result<bool, VcsError> {
        match at {
            CommitIn::Repo(dir) => Ok(present::config::identity(&gix_at(dir)?).is_some()),
            CommitIn::NewRepo => by_git::has_an_identity_for_a_new_repo(),
        }
    }

    fn advice(&self, action: &Action) -> Option<Spelling> {
        match action {
            Action::BringBranchAlong { branch, at }
                if crate::tool_program::ToolProgram::find("jj").is_some() =>
            {
                Some(Spelling(format!(
                    "jj -R <checkout> bookmark set {branch} -r {at}"
                )))
            }
            _ => by_git::command_for(action),
        }
    }
}

/// Whether `at` holds a checkout of its own, or why it does not read as one.
fn not_opened(at: &Path) -> VcsError {
    match at.join(".git").symlink_metadata() {
        Ok(_) => VcsError::unreadable(at.to_path_buf(), "its .git names no repository"),
        Err(_) => VcsError::Open {
            repo: at.to_path_buf(),
            failure: OpenFailure::NotACheckout,
        },
    }
}
