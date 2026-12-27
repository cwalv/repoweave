use super::{hold, locate, Arm, Earlier, Standing, Unmigrated};
use crate::manifest::Manifest;
use crate::owned_state::{accepted_by_earlier, complete_ledger, ledger_path};
use crate::whose::notes::{told, Told};
use crate::whose::parts::ProjectFiles;
use crate::workspace::WorkspaceSession;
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

/// Returns whether anything was written. A project with no ledger gets one
/// where something of rwv's stands uncommitted in it: nothing else tells that
/// an earlier rwv wrote it.
pub(super) fn migrate(views: &crate::views::Views, primary: &Path) -> anyhow::Result<bool> {
    let mut wrote = false;
    for checkout in locate::checkouts(views, primary, &crate::reach::Reach::Weave) {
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
        if let Some(clear) = hold::current(&checkout.workspace) {
            withheld("an operation holds this workspace", &clear);
            continue;
        }
        let manifest = match Manifest::from_path(&checkout.dir.join(Manifest::FILE_NAME)) {
            Ok(manifest) => manifest,
            Err(e) => {
                withheld(&format!("{e:#}"), "rwv doctor --migrate");
                continue;
            }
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
        let told = match told(
            vcs.as_ref(),
            views,
            &files,
            &manifest,
            &checkout.workspace,
            accepted.unwrap_or_default(),
        ) {
            Ok(told) => told,
            Err(e) => {
                withheld(&format!("{e:#}"), "rwv doctor --migrate");
                continue;
            }
        };
        if text.is_none() && !told.uncommitted {
            continue;
        }
        let kept = match keep_changed(vcs.as_ref(), views, &checkout.dir, &told) {
            Ok(kept) => kept,
            Err(e) => {
                let (why, line) = not_kept(&checkout.dir, &told, &e);
                withheld(&why, &line);
                continue;
            }
        };
        let (maybe_theirs, left_out) = (told.maybe_theirs, told.left_out);
        match complete_ledger(&checkout.dir, text.as_deref(), told.own) {
            Ok(true) => {
                wrote = true;
                outln!("[migrated] digests-format: {path}: records what rwv last wrote");
                if !maybe_theirs.is_empty() {
                    outln!("  taken for yours: {}", maybe_theirs.join(", "));
                }
                for path in left_out {
                    outln!(
                        "  no file, folder or link, and left out: {}",
                        path.display()
                    );
                }
            }
            Ok(false) => withheld("another rwv wrote it meanwhile", "rwv doctor --migrate"),
            Err(e) => withheld(&format!("{e:#}"), "rwv doctor --migrate"),
        }
        for line in kept {
            outln!("  {line}");
        }
    }
    Ok(wrote)
}

/// Why a checkout whose changed files could not be kept is left as it is, and
/// the lines that let the next run go through: what is committed needs no
/// restore point.
fn not_kept(dir: &Path, told: &Told, failure: &anyhow::Error) -> (String, String) {
    let changed: Vec<&str> = told.changed().collect();
    let words: Vec<String> = changed
        .iter()
        .map(|name| crate::path_spelling::command_word(Path::new(name)))
        .collect();
    let (dir, words) = (crate::path_spelling::command_word(dir), words.join(" "));
    (
        format!(
            "changed since rwv wrote it, and no restore point could be made: {}: {failure:#}. \
             Commit it, then run it again",
            changed.join(", ")
        ),
        format!(
            "git -C {dir} add -- {words}\n  git -C {dir} commit -m <message> -- {words}\n  \
             rwv doctor --migrate"
        ),
    )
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
