use super::{content, locate, Arm, Earlier, Standing, Unmigrated};
use crate::op_state::{discard_unreadable_record_at, OwnerRecord};
use std::path::{Path, PathBuf};

/// The record schemas earlier releases wrote: 8 by 0.26, 9 by 0.27, 10 and 11 by 0.28.
const RELEASED_EARLIER: [u64; 4] = [8, 9, 10, 11];

/// The schema of the leases that 0.28 wrote.
const LEASED_EARLIER: u64 = 1;

fn object(json: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    match serde_json::from_str(json).ok()? {
        serde_json::Value::Object(held) => Some(held),
        _ => None,
    }
}

fn names(held: &serde_json::Map<String, serde_json::Value>, keys: &[&str]) -> bool {
    keys.iter()
        .all(|key| held.get(*key).is_some_and(serde_json::Value::is_string))
}

/// An operation record with no schema, or in a schema an earlier release
/// wrote.
pub(super) fn recognizes_record(json: &str) -> bool {
    object(json).is_some_and(|held| {
        names(&held, &["id", "verb"])
            && held.get("schema").is_none_or(|schema| {
                schema
                    .as_u64()
                    .is_some_and(|schema| RELEASED_EARLIER.contains(&schema))
            })
    })
}

/// An operation lease as an earlier release wrote it.
pub(super) fn recognizes_lease(json: &str) -> bool {
    object(json).is_some_and(|held| {
        names(&held, &["id", "owner"])
            && held
                .get("schema")
                .is_none_or(|schema| schema.as_u64() == Some(LEASED_EARLIER))
    })
}

struct Site {
    workspace: PathBuf,
    place: PathBuf,
}

fn workspaces(
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<PathBuf> {
    let mut found = Vec::new();
    if reach.includes_primary() {
        found.push(primary.to_path_buf());
    }
    for checkout in locate::checkouts(views, primary, reach) {
        if !found.contains(&checkout.workspace) {
            found.push(checkout.workspace);
        }
    }
    found
}

fn found_in(workspace: &Path) -> Vec<Site> {
    let record = OwnerRecord::path_in(workspace);
    let lease = crate::shut_out::path_in(workspace);
    let mut sites = Vec::new();
    if record
        .read_to_string()
        .is_ok_and(|json| recognizes_record(&json))
    {
        sites.push(Site {
            workspace: workspace.to_path_buf(),
            place: record.reported(),
        });
    }
    if lease
        .read_to_string()
        .is_ok_and(|json| recognizes_lease(&json))
    {
        sites.push(Site {
            workspace: workspace.to_path_buf(),
            place: lease.reported(),
        });
    }
    sites
}

fn all(views: &crate::views::Views, primary: &Path, reach: &crate::reach::Reach) -> Vec<Site> {
    workspaces(views, primary, reach)
        .iter()
        .flat_map(|workspace| found_in(workspace))
        .collect()
}

/// What the release that wrote an operation record can still do with it, said
/// before the discard that only this release offers.
pub(super) const WRITER_ENDS_IT: &str = "the release that wrote it can still end it whole, with \
    `--continue` or `rwv abort`; where that release cannot be had, this line discards it and \
    moves nothing back:";

pub(super) fn sites(
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<Unmigrated> {
    all(views, primary, reach)
        .into_iter()
        .map(|site| {
            Unmigrated::at(
                Earlier::Arm(Arm::OpRecordSchema),
                &site.place,
                Standing::Choice {
                    line: discard_unreadable_record_at(&site.workspace),
                },
            )
        })
        .collect()
}

/// Print each line that ends an old operation, for the workspaces whose
/// manifests no longer wait on `member-keys`.
pub(super) fn migrate(views: &crate::views::Views, primary: &Path) -> anyhow::Result<()> {
    for site in all(views, primary, &crate::reach::Reach::Weave) {
        if let Some(blocker) = content::pending_in(views, primary, &site.workspace) {
            super::withheld(
                Arm::OpRecordSchema,
                &site.place,
                &format!("waiting on {}", blocker.token()),
                "rwv doctor --migrate",
            );
            continue;
        }
        outln!(
            "[choice] op-record-schema: {}: {WRITER_ENDS_IT}\n  {}",
            site.place.display(),
            discard_unreadable_record_at(&site.workspace)
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_schema_below_this_releases_is_listed_as_an_earlier_releases() {
        let below: Vec<u64> =
            (RELEASED_EARLIER[0]..u64::from(crate::op_state::OP_RECORD_SCHEMA)).collect();
        assert_eq!(
            RELEASED_EARLIER.to_vec(),
            below,
            "list the schema the last release wrote, and name it and that release in the \
             op-record-schema arm of src/migrate.rs"
        );
    }
}
