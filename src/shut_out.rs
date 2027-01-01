//! The file at the root of a workspace that shuts rwv 0.28.4 and every release before
//! it out. They take it for the lease of an operation in a schema they don't know, and
//! refuse each command that writes, saying that a newer rwv wrote it.

use crate::durable_file::CreateNewError;
use crate::state_file::{StateFile, StatePath};
use std::path::Path;

/// The name those releases keep a lease under. This one keeps its own under another.
pub(crate) const FILE: &str = ".rwv-op-lease";

/// They wrote a lease in schema 1, or in none.
const SCHEMA: u64 = 2;

/// Those releases print it between "rwv" and "wrote it", above the line that takes this
/// file away.
const WRITER: &str = "newer than 0.28.4, which keeps this weave now (use that rwv, and do NOT \
                      type the line below: it would let this older rwv write here),";

const WHAT: &str = "It keeps rwv 0.28.4 and earlier from writing in this workspace, where a \
                    newer rwv works. It is no lease of an operation.";

pub(crate) fn path_in(workspace: &Path) -> StatePath {
    StateFile::ShutOut.in_dir(workspace)
}

/// The file as a plan writes it.
pub(crate) fn for_a_plan(workspace: &Path) -> (StatePath, Vec<u8>) {
    (path_in(workspace), text())
}

fn text() -> Vec<u8> {
    let held = serde_json::json!({
        "what": WHAT,
        "schema": SCHEMA,
        "release": WRITER,
        "id": "none",
        "owner": "none",
    });
    format!("{held:#}\n").into_bytes()
}

/// Whether what stands under the name is this file, and not the lease of an
/// operation that an earlier release began.
pub(crate) fn is_it(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|held| held.get("schema")?.as_u64())
        .is_some_and(|schema| schema >= SCHEMA)
}

/// Whether it stands in `workspace`.
pub(crate) fn stands(workspace: &Path) -> bool {
    path_in(workspace)
        .read_to_string()
        .is_ok_and(|text| is_it(&text))
}

/// Lay it in `workspace` where nothing stands under its name. Returns whether it was
/// laid now.
pub(crate) fn lay(workspace: &Path) -> anyhow::Result<bool> {
    let path = path_in(workspace);
    if path.symlink_metadata().is_ok() {
        return Ok(false);
    }
    match path.create(&text()) {
        Ok(()) => {
            if crate::git::store_path_in(workspace).exists() {
                let _ = crate::workweave_index::ensure_ignored_in_dir(workspace, FILE);
            }
            Ok(true)
        }
        Err(CreateNewError::AlreadyExists) => Ok(false),
        Err(CreateNewError::Io(e)) => {
            Err(anyhow::Error::new(e).context(format!("could not write {path}")))
        }
        // No release begins an operation there, so nobody else writes under the name.
        Err(CreateNewError::NoExclusivePublish(_)) => path.publish(&text()).map(|()| true),
    }
}

/// What this release left in a workspace, as a command that writes finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Left {
    /// Nobody has a project there. Every folder that holds `projects/` is such a one.
    NoProject,
    NoRecord,
    /// A project has this release's record of generated files.
    Record,
}

/// [`lay`] it before a command writes in `workspace`, and say so where it was missing:
/// taken away where this release has written there, else new.
pub(crate) fn lay_telling(workspace: &Path, left: Left) -> anyhow::Result<()> {
    if left == Left::NoProject || !lay(workspace)? {
        return Ok(());
    }
    let path = path_in(workspace);
    if left == Left::Record {
        eprintln!(
            "rwv: {path}, which keeps rwv 0.28.4 and earlier from writing here, was gone and is \
             laid again. If an older rwv wrote here meanwhile, check with `rwv doctor`"
        );
    } else {
        eprintln!(
            "rwv: wrote {path}: rwv 0.28.4 and earlier are kept from writing here from now on; \
             `rwv explain doctor` says how to go back"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lease_of_an_earlier_release_is_not_it_and_stays() {
        assert!(is_it(&String::from_utf8(text()).unwrap()));
        let tmp = crate::tempdir().unwrap();
        for lease in [
            r#"{"schema": 1, "release": "0.28.4", "id": "1", "owner": "/w"}"#,
            r#"{"id": "1", "owner": "/w"}"#,
            "not json",
        ] {
            assert!(!is_it(lease), "{lease}");
            path_in(tmp.path()).publish(lease.as_bytes()).unwrap();
            assert!(!lay(tmp.path()).unwrap());
            assert_eq!(path_in(tmp.path()).read_to_string().unwrap(), lease);
        }
        path_in(tmp.path()).remove().unwrap();
        assert!(lay(tmp.path()).unwrap() && !lay(tmp.path()).unwrap());
    }
}
