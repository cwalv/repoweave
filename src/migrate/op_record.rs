use super::{Arm, Earlier, Unmigrated};
use crate::op_state::{
    discard_unreadable_record_at, leased_to, read_lease, read_owner, OwnerRecord,
};
use crate::path_spelling::CanonicalPath;
use crate::reach::Reach;
use crate::refusal::{kind_of, RefusalKind};
use crate::state_file::StatePath;
use crate::views::Views;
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

/// An operation or a lease that this release can neither go on with nor roll back.
struct Standing {
    /// Where its record is, and where the line that ends it is typed.
    workspace: PathBuf,
    place: PathBuf,
    refusal: anyhow::Error,
    /// The workspace that a lease names, where none of the weave has its operation's record.
    began_in: Option<CanonicalPath>,
    /// The other workspaces that the same line releases.
    releases: Vec<PathBuf>,
}

impl Standing {
    fn at(workspace: &Path, place: StatePath, refusal: anyhow::Error) -> Self {
        Standing {
            workspace: workspace.to_path_buf(),
            place: place.reported(),
            refusal,
            began_in: None,
            releases: Vec::new(),
        }
    }

    fn is_of_an_earlier_release(&self) -> bool {
        kind_of(&self.refusal) == Some(RefusalKind::Unmigrated)
    }

    fn recorded_elsewhere(&self) -> Option<&Path> {
        let owner = self.began_in.as_ref()?.as_path();
        OwnerRecord::path_in(owner).exists().then_some(owner)
    }

    /// What ends it, in an order in which each of them runs.
    fn lines(&self) -> String {
        std::iter::once(self.workspace.as_path())
            .chain(self.recorded_elsewhere())
            .map(discard_unreadable_record_at)
            .collect::<Vec<_>>()
            .join("\n  ")
    }
}

/// Each of the weave's once: a lease belongs to the record it names, where a workspace of
/// the weave has it.
fn standing(views: &Views, primary: &Path) -> Vec<Standing> {
    let workspaces = Reach::Weave.workspaces(views, primary);
    let mut found: Vec<Standing> = workspaces
        .iter()
        .filter_map(|at| {
            Some(Standing::at(
                at,
                OwnerRecord::path_in(at),
                read_owner(at).err()?,
            ))
        })
        .collect();
    for at in &workspaces {
        let owner = leased_to(at);
        let record = found
            .iter_mut()
            .find(|held| owner.as_ref() == Some(&CanonicalPath::of(&held.workspace)));
        if let Some(record) = record {
            record.releases.push(at.clone());
        } else if let Err(refusal) = read_lease(at) {
            let mut lease = Standing::at(at, crate::shut_out::path_in(at), refusal);
            lease.began_in = owner;
            found.push(lease);
        }
    }
    found
}

/// What the release that wrote an operation record can still do with it, said
/// before the discard that only this release offers.
pub(super) const WRITER_ENDS_IT: &str = "the release that wrote it can still end it whole, with \
    `--continue` or `rwv abort` in that workspace; where that release cannot be had, this line \
    discards it and moves nothing back:";

pub(super) fn sites(views: &Views, primary: &Path, reach: &Reach) -> Vec<Unmigrated> {
    let read = reach.workspaces(views, primary);
    standing(views, primary)
        .into_iter()
        .filter(Standing::is_of_an_earlier_release)
        .filter(|held| {
            read.contains(&held.workspace) || held.releases.iter().any(|at| read.contains(at))
        })
        .map(|held| {
            Unmigrated::at(
                Earlier::Arm(Arm::OpRecordSchema),
                &held.place,
                super::Standing::Choice { line: held.lines() },
            )
        })
        .collect()
}

/// Name each of them with what ends it. Returns how many there are: while one stands
/// nothing else is written, so that the release it is of can still end it.
pub(super) fn name_standing(views: &Views, primary: &Path) -> usize {
    let found = standing(views, primary);
    for held in &found {
        if !held.is_of_an_earlier_release() {
            outln!("[choice] {:#}", held.refusal);
            continue;
        }
        outln!(
            "[choice] op-record-schema: {}: {}\n  {}",
            held.place.display(),
            why(held),
            held.lines()
        );
        if !held.releases.is_empty() {
            let more: Vec<String> = held
                .releases
                .iter()
                .map(|at| at.display().to_string())
                .collect();
            outln!(
                "  it holds {} too, and lets go of it either way",
                more.join(", ")
            );
        }
    }
    found.len()
}

fn why(held: &Standing) -> String {
    let Some(owner) = &held.began_in else {
        return WRITER_ENDS_IT.to_owned();
    };
    let (owner, name) = (owner.as_path(), owner.as_path().display());
    if held.recorded_elsewhere().is_some() {
        format!(
            "the operation that holds this workspace is recorded in {name}, where the release \
             that wrote it can still end it whole, with `--continue` or `rwv abort`; where that \
             release cannot be had, these lines discard it and move nothing back:"
        )
    } else if owner.is_dir() {
        format!(
            "the operation that holds this workspace began in {name}, which has no record of it, \
             so nothing can go on with it. This line lets this workspace go and moves nothing \
             back:"
        )
    } else {
        format!(
            "the operation that holds this workspace began in {name}, which is not there. Bring \
             it back, and the release that wrote this can still end it whole; if it is gone for \
             good, this line lets this workspace go and moves nothing back:"
        )
    }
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
