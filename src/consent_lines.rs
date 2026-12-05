//! The `rwv doctor --fix` lines that carry a per-instance consent, each
//! spelled with the instance it is for and addressed to the workspace whose
//! doctor takes it: the one the instance is in, or the one named.

use std::path::Path;

use crate::path_spelling::command_word;

pub(crate) fn merge_edited_drift(checkout: &Path) -> String {
    crate::workspace::rwv_line_for(
        checkout,
        &format!(
            "doctor --fix --merge-edited-drift {}",
            command_word(checkout)
        ),
    )
}

pub(crate) fn set_aside_edited_drift(checkout: &Path) -> String {
    crate::workspace::rwv_line_for(
        checkout,
        &format!(
            "doctor --fix --set-aside-edited-drift {}",
            command_word(checkout)
        ),
    )
}

pub(crate) fn take_files_as_edits(checkout: &Path) -> String {
    crate::workspace::rwv_line_for(
        checkout,
        &format!(
            "doctor --fix --take-files-as-edits {}",
            command_word(checkout)
        ),
    )
}

/// The `doctor` flags, for the caller to address and scope.
pub(crate) fn abandon_lost_pins(checkout: &Path) -> String {
    format!("--fix --abandon-lost-pins {}", command_word(checkout))
}

pub(crate) fn release_unreadable_claims(held: &Path) -> String {
    crate::workspace::rwv_line_for(
        held,
        &format!("doctor {}", release_unreadable_claims_flags(held)),
    )
}

/// The `doctor` flags of [`release_unreadable_claims`], for the caller to address and scope.
pub(crate) fn release_unreadable_claims_flags(held: &Path) -> String {
    format!("--fix --release-unreadable-claims {}", command_word(held))
}

pub(crate) fn release_unreachable_claims(held: &Path) -> String {
    crate::workspace::rwv_line_for(
        held,
        &format!("doctor {}", release_unreachable_claims_flags(held)),
    )
}

/// The `doctor` flags of [`release_unreachable_claims`], for the caller to address and scope.
pub(crate) fn release_unreachable_claims_flags(held: &Path) -> String {
    format!("--fix --release-unreachable-claims {}", command_word(held))
}
