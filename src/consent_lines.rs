//! The `rwv doctor --fix` lines that carry a per-instance consent, each
//! spelled with the instance it is for.

use std::path::Path;

use crate::path_spelling::command_word;

pub(crate) fn merge_edited_drift(checkout: &Path) -> String {
    format!(
        "rwv doctor --fix --merge-edited-drift {}",
        command_word(checkout)
    )
}

pub(crate) fn set_aside_edited_drift(checkout: &Path) -> String {
    format!(
        "rwv doctor --fix --set-aside-edited-drift {}",
        command_word(checkout)
    )
}

pub(crate) fn take_files_as_edits(checkout: &Path) -> String {
    format!(
        "rwv doctor --fix --take-files-as-edits {}",
        command_word(checkout)
    )
}

pub(crate) fn abandon_lost_pins(checkout: &Path) -> String {
    format!(
        "rwv doctor --fix --abandon-lost-pins {}",
        command_word(checkout)
    )
}

pub(crate) fn release_unreadable_claims(held: &Path) -> String {
    format!(
        "rwv doctor --fix --release-unreadable-claims {}",
        command_word(held)
    )
}

pub(crate) fn release_unreachable_claims(held: &Path) -> String {
    format!(
        "rwv doctor --fix --release-unreachable-claims {}",
        command_word(held)
    )
}
