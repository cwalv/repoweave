//! The engine every repository is read and written with: one for the whole
//! process, chosen where dispatch learns which workspace the verb runs in.

use crate::cli::consent::AbandonInterruptedConsent;
use crate::refusal::RefusalKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

/// What carries out rwv's operations on repositories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Engine {
    Git,
    Jj,
}

static CHOSEN: OnceLock<Engine> = OnceLock::new();

impl Engine {
    fn is_built_in(self) -> bool {
        match self {
            Engine::Git => true,
            Engine::Jj => cfg!(feature = "jj-engine"),
        }
    }

    fn of_this_build() -> Self {
        match Engine::Jj.is_built_in() && !crate::test_pause::kept_on_git() {
            true => Engine::Jj,
            false => Engine::Git,
        }
    }
}

impl std::fmt::Display for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&crate::wire_token::wire_token(self))
    }
}

/// The engine this process runs on. Until [`choose`] it is this build's own,
/// which finds the workspace the choice depends on and writes nothing there.
pub fn running() -> Engine {
    CHOSEN.get().copied().unwrap_or_else(Engine::of_this_build)
}

/// Whether [`choose`] ran, as dispatch has it do for each verb.
#[cfg(feature = "jj-engine")]
pub(crate) fn is_chosen() -> bool {
    CHOSEN.get().is_some()
}

/// What a verb does with the operation that holds its workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Takes {
    /// It continues or aborts the operation.
    Up,
    /// It leaves the operation as it stands.
    Nothing,
}

/// What a verb does to the checkouts it opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    /// It may write there, so what an engine has waiting for a checkout, a
    /// move made elsewhere or a write a kill cut short, comes along before
    /// anything is read.
    Writes = 0,
    /// It writes nothing there, and each checkout with something waiting is
    /// named beside its output.
    Reads = 1,
    /// As [`Access::Reads`], its own output naming them.
    Reports = 2,
}

/// [`Access::Writes`] in a process dispatch never ran in, which is a test's
/// that opens a checkout itself.
static ACCESS: AtomicU8 = AtomicU8::new(Access::Writes as u8);

pub(crate) fn set_access(access: Access) {
    ACCESS.store(access as u8, Ordering::Relaxed);
}

#[cfg(feature = "jj-engine")]
pub(crate) fn only_reads() -> bool {
    ACCESS.load(Ordering::Relaxed) != Access::Writes as u8
}

pub(crate) fn names_what_waits_beside_its_output() -> bool {
    CHOSEN.get().is_some() && ACCESS.load(Ordering::Relaxed) == Access::Reads as u8
}

static ABANDONS: OnceLock<AbandonInterruptedConsent> = OnceLock::new();

/// Have this process give up each write a kill cut short that can be neither
/// finished nor put back, where it opens a repository to write.
pub(crate) fn give_up_what_is_stuck(consent: AbandonInterruptedConsent) {
    let _ = ABANDONS.set(consent);
}

#[cfg(feature = "jj-engine")]
pub(crate) fn gives_up_what_is_stuck() -> bool {
    ABANDONS.get().is_some()
}

/// Choose the engine for the rest of the process: the one that `started` the
/// operation holding the verb's workspace, else this build's own.
pub(crate) fn choose(started: Option<Engine>, takes: Takes, access: Access) -> anyhow::Result<()> {
    let engine = match started {
        Some(started) if started.is_built_in() => started,
        Some(started) if takes == Takes::Up => crate::refuse!(
            RefusalKind::OperationOnOtherEngine,
            "the operation in progress here was started on the {started} engine, which this \
             build of rwv does not have, so it cannot tell what that engine left to finish or \
             put back. Continue or abort it with a build of rwv that has the {started} engine. \
             Nothing was changed."
        ),
        Some(_) | None => Engine::of_this_build(),
    };
    set_access(access);
    CHOSEN.set(engine).map_err(|_| {
        crate::untokened!(
            InternalInvariant,
            "the engine was chosen twice in one process"
        )
    })
}
