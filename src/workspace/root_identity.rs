//! The identity payloads' fields are private to this module, so
//! [`RootObservation::require_exclusive`] is their one producer.

use super::{
    active_project_at, active_project_path, active_project_text, ActivePointer, RootObservation,
    WorkweaveMarker,
};
use crate::manifest::ProjectName;
use crate::plan::{Bytes, Commit, Content, Draft};
use crate::refusal::RefusalKind;
use std::path::{Path, PathBuf};

impl RootObservation {
    /// The identity a verb may act on, or the refusal that names the repair.
    pub fn require_exclusive(self) -> anyhow::Result<WeaveRootIdentity> {
        match self {
            RootObservation::Workweave { marker } => {
                Ok(WeaveRootIdentity::Workweave(WorkweaveIdentity { marker }))
            }
            RootObservation::Primary { root, pointer } => {
                Ok(WeaveRootIdentity::Primary(PrimaryIdentity {
                    root,
                    pointer,
                }))
            }
            RootObservation::Disputed { root, .. } => crate::refuse!(
                RefusalKind::WeaveRootIdentityConflict,
                "{} and {} both exist: a weave root carries the workweave marker \
                 or the active-project pointer, never both. Run `rwv doctor --fix`; \
                 it removes the redundant file where the primary-side workweave \
                 registry names this tree, and reports the conflict where nothing \
                 outside the tree settles which file is the stray.",
                WorkweaveMarker::path_in(&root),
                active_project_path(&root)
            ),
            RootObservation::MarkerUnverifiable {
                marker_path,
                defect,
                ..
            } => Err(crate::refusal::refusal(
                defect.kind(),
                defect.refusal(&marker_path),
            )),
        }
    }
}

/// The identity of a weave root that carries exactly one identity file.
///
/// [`RootObservation::require_exclusive`] is the only producer, and the arms
/// it refuses have no representation here. Both payloads hold private fields
/// for that reason: a consumer that could assemble one from a marker and a
/// pointer would be re-deciding, at its own site, the tiebreak this projection
/// exists to have already refused.
#[derive(Debug)]
pub enum WeaveRootIdentity {
    Workweave(WorkweaveIdentity),
    Primary(PrimaryIdentity),
}

#[derive(Debug)]
pub struct WorkweaveIdentity {
    marker: WorkweaveMarker,
}

impl WorkweaveIdentity {
    pub fn into_marker(self) -> WorkweaveMarker {
        self.marker
    }
}

/// A primary root, and the only thing that can select a project.
///
/// Selection is primary-only: a workweave's project is fixed at creation by its
/// `.rwv-workweave` marker, and a `.rwv-active` beside it would be a second,
/// unread copy of that. The root travels inside the witness rather than beside
/// it, so whoever selects cannot name a marker root.
#[derive(Debug, Clone)]
pub struct PrimaryIdentity {
    root: PathBuf,
    pointer: ActivePointer,
}

impl PrimaryIdentity {
    /// The `.rwv-active` this root carried when it was observed.
    pub fn pointer(&self) -> &ActivePointer {
        &self.pointer
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Have the root show `project`: rwv's sole way to write `.rwv-active`.
    pub(crate) fn selects(&self, draft: &mut Draft<Commit>, project: &ProjectName) {
        let shown = Content::Text(Bytes(active_project_text(project)));
        draft.writes(active_project_at(&self.root), Some(shown));
    }
}
