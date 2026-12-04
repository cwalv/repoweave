use super::{hold, locate, Arm, Earlier, Standing, Unmigrated};
use crate::owned_state::{ledger_path, LedgerClaim};
use std::path::Path;

/// The flat ledger an earlier release wrote: a non-empty object from each
/// generated file's name to its entry, naming no field of the current ledger.
pub(super) fn recognizes(text: &str) -> bool {
    let Ok(serde_json::Value::Object(held)) = serde_json::from_str(text) else {
        return false;
    };
    let entry = |value: &serde_json::Value| match value {
        serde_json::Value::String(_) => true,
        serde_json::Value::Object(fields) => fields
            .get("digest")
            .is_some_and(serde_json::Value::is_string),
        _ => false,
    };
    !held.is_empty() && !crate::owned_state::names_a_ledger_field(text) && held.values().all(entry)
}

/// The ledger as this release writes it, holding the map as the `generated`
/// entries and no surfaced links; `None` where `text` is not the flat ledger.
pub(super) fn transform(text: &str) -> Option<String> {
    if !recognizes(text) {
        return None;
    }
    let held: serde_json::Value = serde_json::from_str(text).ok()?;
    let current = serde_json::json!({ "generated": held, "surfaced-links": [] });
    serde_json::to_string_pretty(&current).ok()
}

pub(super) fn sites(
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<Unmigrated> {
    locate::checkouts(views, primary, reach)
        .into_iter()
        .filter(|checkout| {
            ledger_path(&checkout.dir)
                .read_to_string()
                .is_ok_and(|text| recognizes(&text))
        })
        .map(|checkout| {
            Unmigrated::at(
                Earlier::Arm(Arm::DigestsFormat),
                &ledger_path(&checkout.dir).reported(),
                Standing::ToDo,
            )
        })
        .collect()
}

pub(super) fn migrate(views: &crate::views::Views, primary: &Path) -> anyhow::Result<()> {
    for checkout in locate::checkouts(views, primary, &crate::reach::Reach::Weave) {
        let path = ledger_path(&checkout.dir);
        if !path.read_to_string().is_ok_and(|text| recognizes(&text)) {
            continue;
        }
        if let Some(clear) = hold::current(&checkout.workspace) {
            super::withheld(
                Arm::DigestsFormat,
                &path.reported(),
                "an operation holds this workspace",
                &clear,
            );
            continue;
        }
        let wrote = LedgerClaim::hold(&checkout.dir, |_| {
            let Some(text) = path.read_to_string().ok().and_then(|t| transform(&t)) else {
                return Ok(false);
            };
            crate::test_pause::point("migrate:digests-format:ledger");
            path.publish(text.as_bytes())?;
            Ok(true)
        })?;
        if wrote {
            outln!(
                "[migrated] digests-format: {}: wrote the ledger as `generated` entries and no surfaced links, every digest kept",
                path
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLAT: &str =
        r#"{"Cargo.lock": "sha256:00", "go.work": {"digest": "sha256:11", "inputs": {}}}"#;

    #[test]
    fn the_flat_map_is_recognized_and_no_other_shape_is() {
        assert!(recognizes(FLAT));
        assert!(
            !recognizes("{}"),
            "an empty object is the current ledger with nothing in it"
        );
        assert!(!recognizes(r#"{"generated": {}, "surfaced-links": []}"#));
        assert!(
            !recognizes(r#"{"Cargo.lock": 7}"#),
            "a value that is no entry is damage"
        );
        assert!(!recognizes("not json"));
    }

    #[test]
    fn the_transform_keeps_every_digest_and_is_idempotent() {
        let written = transform(FLAT).expect("the flat map is rewritten");
        let held: serde_json::Value = serde_json::from_str(&written).unwrap();
        assert_eq!(held["surfaced-links"], serde_json::json!([]));
        assert_eq!(
            held["generated"],
            serde_json::from_str::<serde_json::Value>(FLAT).unwrap()
        );
        assert_eq!(transform(&written), None);
    }
}
