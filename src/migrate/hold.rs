use crate::op_state::{self, Holding};
use std::path::Path;

/// The line that ends the operation that holds `workspace`, whichever release began it.
pub(super) fn ending(workspace: &Path) -> Option<String> {
    match op_state::holding(workspace) {
        Some(Holding::Live { resume, abort }) => Some(format!("{resume}\n  or\n  {abort}")),
        Some(Holding::EndedBy(lines)) => Some(lines.join("\n  ")),
        None => op_state::read_lease(workspace)
            .is_err()
            .then(|| op_state::discard_unreadable_record_at(workspace)),
    }
}
