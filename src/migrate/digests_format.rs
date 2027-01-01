use super::{hold, locate, put_right, Arm, Earlier, Standing, Unmigrated};
use crate::manifest::Manifest;
use crate::owned_state::{accepted_by_earlier, complete_ledger, ledger_path};
use crate::whose::notes::{told, Told};
use crate::whose::parts::ProjectFiles;
use crate::workspace::{WorkspaceSession, WorkweaveMarker};
use std::path::Path;

/// A ledger that says nothing of what rwv last wrote, by the name of each
/// generated file alone or with the links rwv surfaced.
pub(super) fn recognizes(text: &str) -> bool {
    accepted_by_earlier(text).is_some()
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

const KEEPS: &str = "before rwv writes there, it asks or keeps a restore point";

/// Name each checkout whose manifest doesn't read, and those that wait for it: rwv
/// 0.28.4 doesn't read what is written here, so none is written then.
fn is_held_back(checkouts: &[locate::Checkout], primary: &Path) -> bool {
    let earlier = |checkout: &&locate::Checkout| {
        let text = ledger_path(&checkout.dir).read_to_string();
        text.is_ok_and(|text| recognizes(&text)) && hold::ending(&checkout.workspace).is_none()
    };
    let read: Vec<_> = checkouts
        .iter()
        .filter(earlier)
        .map(|checkout| {
            let file = checkout.dir.join(Manifest::FILE_NAME);
            let fault = Manifest::from_path(&file).err();
            (ledger_path(&checkout.dir).reported(), file, fault)
        })
        .collect();
    let Some((_, unread, _)) = read.iter().find(|(.., fault)| fault.is_some()) else {
        return false;
    };
    for (ledger, file, fault) in &read {
        let (why, line) = match fault {
            Some(e) => (format!("{e:#}"), put_right(primary, file)),
            None => (
                format!("waiting on {}", unread.display()),
                super::MIGRATE.to_owned(),
            ),
        };
        super::withheld(Arm::DigestsFormat, ledger, &why, &line);
    }
    true
}

/// Returns whether anything was written; `None` where a checkout still lacks its
/// record. A project with no ledger gets one where something of rwv's stands
/// uncommitted in it: nothing else tells that an earlier rwv wrote it.
pub(super) fn migrate(views: &crate::views::Views, primary: &Path) -> Option<bool> {
    let checkouts = locate::checkouts(views, primary, &crate::reach::Reach::Weave);
    if is_held_back(&checkouts, primary) {
        return None;
    }
    let mut wrote = Some(false);
    for checkout in checkouts {
        let path = ledger_path(&checkout.dir);
        let text = match path.read_to_string() {
            Ok(text) if recognizes(&text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            _ => continue,
        };
        let withheld = |why: &str, line: &str| {
            if text.is_some() {
                super::withheld(Arm::DigestsFormat, &path.reported(), why, line);
            }
        };
        if let Some(clear) = hold::ending(&checkout.workspace) {
            withheld("an operation holds this workspace", &clear);
            continue;
        }
        let Ok(manifest) = Manifest::from_path(&checkout.dir.join(Manifest::FILE_NAME)) else {
            continue;
        };
        let vcs = crate::vcs::project_vcs();
        let session = WorkspaceSession::new(&checkout.workspace);
        let files = ProjectFiles::new(
            vcs.as_ref(),
            &session,
            &checkout.project,
            &manifest,
            &manifest,
        );
        let accepted = text.as_deref().and_then(accepted_by_earlier);
        let accepted = accepted.unwrap_or_default();
        let mut untold = None;
        let mut told = told(
            vcs.as_ref(),
            views,
            &files,
            &manifest,
            &checkout.workspace,
            accepted.clone(),
        )
        .unwrap_or_else(|e| {
            untold = Some(e);
            Told::of_accepted(accepted)
        });
        if text.is_none() && !told.uncommitted {
            continue;
        }
        let kept = match keep_changed(vcs.as_ref(), views, &checkout.dir, &told) {
            Ok(kept) => kept,
            Err(e) => {
                told.leave_changed_to_the_person();
                vec![format!("no restore point could be made: {e:#}")]
            }
        };
        let (maybe_theirs, left_out) = (told.maybe_theirs, told.left_out);
        match complete_ledger(
            &checkout.dir,
            &checkout.project,
            &checkout.workspace,
            text.as_deref(),
            told.own,
        ) {
            Ok(true) => {
                wrote = wrote.map(|_| true);
                outln!("[migrated] digests-format: {path}: records what rwv last wrote");
                if let Some(why) = untold {
                    let marker = WorkweaveMarker::path_in(&checkout.workspace);
                    let why = match WorkweaveMarker::read(&checkout.workspace) {
                        Err(_) => format!("{marker} doesn't read"),
                        Ok(_) => format!("{why:#}"),
                    };
                    outln!(
                        "  begun anew: rwv can't tell which files it wrote here, for {why}. What \
                         differs from its commit counts as yours: {KEEPS}"
                    );
                }
                if !maybe_theirs.is_empty() {
                    let theirs = maybe_theirs.join(", ");
                    outln!("  taken for yours, so {KEEPS}: {theirs}");
                }
                for path in left_out {
                    outln!(
                        "  no file, folder or link, and left out: {}",
                        path.display()
                    );
                }
            }
            Ok(false) => {
                wrote = None;
                withheld("another rwv wrote it meanwhile", super::MIGRATE);
            }
            Err(e) => {
                wrote = None;
                withheld(&format!("{e:#}"), &put_right(primary, &path.reported()));
            }
        }
        for line in kept {
            outln!("  {line}");
        }
    }
    wrote
}

/// Keep the texts that aren't as rwv has them, before they count as its own.
/// Returns a line for each restore point.
fn keep_changed(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    dir: &Path,
    told: &Told,
) -> anyhow::Result<Vec<String>> {
    let (files, regions) = (&told.changed_files, &told.changed_regions);
    let of_regions = match regions.is_empty() {
        true => None,
        false => views.keep_edits(vcs, dir)?,
    };
    let of_files = match files.is_empty() || of_regions.is_some() {
        true => None,
        false => views.keep_generated(vcs, dir, files)?,
    };
    let changed: Vec<&str> = told.changed().collect();
    let line = |witness: crate::vcs::BackupWitness| {
        format!(
            "changed since rwv wrote it, and kept as restore point {}: {}",
            witness.backup().name,
            changed.join(", ")
        )
    };
    Ok(of_regions.into_iter().chain(of_files).map(line).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ledger_that_does_not_say_what_rwv_last_wrote_is_recognized_and_damage_is_not() {
        for earlier in [
            "{}",
            r#"{"Cargo.lock": "sha256:00", "go.work": {"digest": "sha256:11", "inputs": {}}}"#,
            r#"{"generated": {"Cargo.lock": "sha256:00"}, "surfaced-links": ["Cargo.lock"]}"#,
        ] {
            assert!(recognizes(earlier), "{earlier}");
        }
        for other in [
            r#"{"generated": {}, "surfaced-links": [], "last-wrote": {}}"#,
            r#"{"generated": {}, "surfaced-links": [], "later": {}}"#,
            r#"{"Cargo.lock": 7}"#,
            "not json",
        ] {
            assert!(!recognizes(other), "{other}");
        }
    }
}
