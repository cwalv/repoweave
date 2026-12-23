//! The engine every repository is read and written with: one for the whole
//! process, chosen where dispatch learns which workspace the verb runs in.

use crate::refusal::RefusalKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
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

/// What a verb does with the operation that holds its workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Takes {
    /// It continues or aborts the operation.
    Up,
    /// It leaves the operation as it stands.
    Nothing,
}

/// Choose the engine for the rest of the process: the one that `started` the
/// operation holding the verb's workspace, else this build's own.
pub(crate) fn choose(started: Option<Engine>, takes: Takes) -> anyhow::Result<()> {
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
    CHOSEN.set(engine).map_err(|_| {
        crate::untokened!(
            InternalInvariant,
            "the engine was chosen twice in one process"
        )
    })
}
