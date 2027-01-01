use crate::op_state;
use std::path::Path;

/// What an operation holds of a workspace.
pub(super) enum Hold {
    None,
    /// An operation this release reads, or one it cannot tell from one:
    /// the line that ends it.
    Current(String),
    /// An operation an earlier release recorded. This release can only
    /// discard it.
    Old,
}

pub(super) fn of(workspace: &Path) -> Hold {
    let owner = if op_state::OwnerRecord::path_in(workspace).exists() {
        workspace.to_path_buf()
    } else {
        match op_state::read_lease(workspace) {
            Ok(None) => return Hold::None,
            Ok(Some(lease)) => lease.owner.as_path().to_path_buf(),
            Err(e) => return classified(&e, workspace),
        }
    };
    match op_state::read_owner(&owner) {
        Ok(Some(_)) | Ok(None) => Hold::Current(ending(workspace)),
        Err(e) => classified(&e, workspace),
    }
}

fn classified(failure: &anyhow::Error, workspace: &Path) -> Hold {
    if crate::refusal::kind_of(failure) == Some(crate::refusal::RefusalKind::Unmigrated) {
        Hold::Old
    } else {
        Hold::Current(ending(workspace))
    }
}

fn ending(workspace: &Path) -> String {
    match op_state::holding(workspace) {
        Some(op_state::Holding::Live { resume, abort }) => format!("{resume}\n  or\n  {abort}"),
        Some(op_state::Holding::EndedBy(lines)) => lines.join("\n  "),
        None => op_state::discard_unreadable_record_at(workspace),
    }
}

pub(super) fn current(workspace: &Path) -> Option<String> {
    match of(workspace) {
        Hold::Current(line) => Some(line),
        Hold::None | Hold::Old => None,
    }
}

/// Why what only this release reads isn't written in `workspace`, and the line that
/// ends it: an operation of any release is at work or stopped there.
pub(super) fn any(workspace: &Path) -> Option<(String, String)> {
    let why = "an operation holds this workspace";
    match of(workspace) {
        Hold::None => None,
        Hold::Current(line) => Some((why.to_owned(), line)),
        Hold::Old => Some((
            format!("{why}; {}", super::op_record::WRITER_ENDS_IT),
            op_state::discard_unreadable_record_at(workspace),
        )),
    }
}
