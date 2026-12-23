//! Spike rwv-tjg8q: the VCS seam on jj-lib. Commits, trees, merges and branch
//! moves are jj operations; what makes a member read as plain git to a git
//! user is below `present`. `status`, `lock`, `land` and `abort` run on it;
//! every other verb runs on the git backend.

mod checkout;
mod engine;
mod history;
mod integrate;
mod moved_elsewhere;
#[cfg(test)]
mod moved_elsewhere_tests;
mod pending;
mod present;
mod project;
mod records;
mod restore;
mod store;
#[cfg(test)]
mod store_tests;

use crate::vcs::{
    Action, Checkout, CommitId, CommitIn, Identity, OpenFailure, ProjectStore, Spelling, Store,
    ToolReadiness, Vcs, VcsError,
};
use std::path::Path;
use std::sync::OnceLock;

static CHOSEN: OnceLock<()> = OnceLock::new();

/// The verbs this backend runs, chosen once where the command line is parsed.
pub(crate) fn choose() {
    let _ = CHOSEN.set(());
}

pub(crate) fn chosen() -> bool {
    CHOSEN.get().is_some()
}

/// Whether the operation standing at `origin` was started by a verb that
/// runs on the git backend, which alone reads what it recorded.
pub(crate) fn stopped_by_a_git_verb(origin: &Path) -> bool {
    origin
        .ancestors()
        .find_map(crate::op_state::read_owner_header_of_any_schema)
        .is_some_and(|op| op.verb != crate::op_state::OpVerb::Land)
}

#[derive(Debug)]
pub(crate) struct JjVcs;

pub(crate) fn jj_vcs() -> Box<dyn Vcs> {
    Box::new(JjVcs)
}

/// What a method this spike left out answers, so a test that reaches it names
/// it.
pub(super) fn not_built(what: &str) -> VcsError {
    VcsError::Failed {
        what: format!("not built in the jj spike: {what}"),
        detail: String::new(),
        ran: false,
    }
}

pub(super) fn failed(what: impl std::fmt::Display, why: impl std::fmt::Display) -> VcsError {
    VcsError::Failed {
        what: what.to_string(),
        detail: format!("{why:#}"),
        ran: true,
    }
}

pub(super) trait OrFailed<T> {
    fn or_failed(self, what: &str) -> Result<T, VcsError>;
}

impl<T, E: Into<anyhow::Error>> OrFailed<T> for Result<T, E> {
    fn or_failed(self, what: &str) -> Result<T, VcsError> {
        self.map_err(|e| failed(what, format!("{:#}", e.into())))
    }
}

pub(super) fn gix_at(dir: &Path) -> Result<gix::Repository, VcsError> {
    gix::open(dir).map_err(|e| {
        VcsError::unreadable(dir.to_path_buf(), format!("{:#}", anyhow::Error::from(e)))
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
            minimum_release: String::new(),
            readiness: ToolReadiness::Ready,
            updates_replace_files: cfg!(target_os = "linux"),
        })
    }

    fn open(&self, dir: &Path) -> Result<Checkout, VcsError> {
        let checkout = checkout::open(dir)?;
        if moved_elsewhere::branch_let_go(dir)?.is_some() {
            engine::Session::open(dir)?;
        }
        Ok(checkout)
    }

    fn open_store(&self, at: &Path) -> Result<Store, VcsError> {
        store::open(at)
    }

    fn project_store(&self) -> Option<&dyn ProjectStore> {
        Some(self)
    }

    fn init_repo(&self, dest: &Path) -> Result<(), VcsError> {
        crate::git::shared::GitVcs.init_repo(dest)
    }

    fn init_bare_repo(&self, dest: &Path) -> Result<(), VcsError> {
        crate::git::shared::GitVcs.init_bare_repo(dest)
    }

    fn clone_repo(
        &self,
        url: &crate::registry::CloneUrl,
        dest: &Path,
        checkout: crate::vcs::CloneCheckout,
    ) -> Result<crate::vcs::RemoteHandle, VcsError> {
        crate::git::shared::GitVcs.clone_repo(url, dest, checkout)
    }

    fn has_commit_identity(&self, at: CommitIn<'_>) -> Result<bool, VcsError> {
        match at {
            CommitIn::Repo(dir) => Ok(present::config::identity(&gix_at(dir)?).is_some()),
            CommitIn::NewRepo => crate::git::shared::GitVcs.has_commit_identity(CommitIn::NewRepo),
        }
    }

    fn advice(&self, action: &Action) -> Option<Spelling> {
        crate::git::shared::GitVcs.advice(action)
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
