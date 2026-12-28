use super::{dropped_key, gita, hold, locate, member_keys, Arm, Earlier, Standing, Unmigrated};
use crate::manifest::Manifest;
use std::cell::RefCell;
use std::path::Path;

const ARMS: [Arm; 3] = [
    Arm::MemberKeys,
    Arm::DiscardUnrecognized,
    Arm::GitaIntegration,
];

fn recognizes(arm: Arm, text: &str) -> bool {
    match arm {
        Arm::MemberKeys => member_keys::recognizes(text),
        _ => dropped_key::recognized(text).contains(&arm),
    }
}

pub(super) fn committed(views: &crate::views::Views, dir: &Path) -> Option<String> {
    let vcs = crate::vcs::project_vcs();
    let head = views.head(vcs.as_ref(), dir).ok()?;
    views
        .store_handle(vcs.as_ref(), dir)
        .ok()?
        .history()
        .text(head.id(), Manifest::FILE_NAME)
        .ok()
        .flatten()
}

fn holding(views: &crate::views::Views, dir: &Path, arm: Arm) -> bool {
    let working = std::fs::read_to_string(dir.join(Manifest::FILE_NAME)).ok();
    working
        .iter()
        .chain(committed(views, dir).iter())
        .any(|text| recognizes(arm, text))
}

pub(super) fn sites(
    views: &crate::views::Views,
    primary: &Path,
    arm: Arm,
    reach: &crate::reach::Reach,
) -> Vec<Unmigrated> {
    locate::checkouts(views, primary, reach)
        .into_iter()
        .filter(|checkout| holding(views, &checkout.dir, arm))
        .map(|checkout| {
            Unmigrated::at(
                Earlier::Arm(arm),
                &checkout.dir.join(Manifest::FILE_NAME),
                Standing::ToDo,
            )
        })
        .collect()
}

/// Every transform over every checkout's `rwv.toml`, composed into one write
/// and one commit each.
pub(super) fn migrate(views: &crate::views::Views, primary: &Path) -> anyhow::Result<()> {
    let vcs = crate::vcs::project_vcs();
    for checkout in locate::checkouts(views, primary, &crate::reach::Reach::Weave) {
        let arms: Vec<Arm> = ARMS
            .into_iter()
            .filter(|arm| holding(views, &checkout.dir, *arm))
            .collect();
        if arms.is_empty() {
            continue;
        }
        let path = checkout.dir.join(Manifest::FILE_NAME);
        if let Some(clear) = hold::current(&checkout.workspace) {
            for arm in arms {
                super::withheld(arm, &path, "an operation holds this workspace", &clear);
            }
            continue;
        }
        let refused: RefCell<Vec<String>> = RefCell::new(Vec::new());
        let composed = |text: &str| -> anyhow::Result<Option<String>> {
            let crlf = text.contains("\r\n");
            let mut current = text.replace("\r\n", "\n");
            let mut changed = false;
            match member_keys::transform(&current) {
                Ok(Some(next)) => {
                    current = next;
                    changed = true;
                }
                Ok(None) => {}
                Err(why) => {
                    let mut refused = refused.borrow_mut();
                    if !refused.contains(&why) {
                        refused.push(why);
                    }
                }
            }
            if let Some(next) = dropped_key::transform(&current) {
                current = next;
                changed = true;
            }
            Ok(changed.then(|| match crlf {
                true => current.replace('\n', "\r\n"),
                false => current,
            }))
        };
        views.finish_own_in(vcs.as_ref(), &checkout.dir, crate::vcs::Operation::Commit)?;
        crate::test_pause::point("migrate:member-keys:manifest");
        let done = crate::check::fix_manifest(
            vcs.as_ref(),
            views,
            &path,
            &composed,
            "nothing to rewrite",
            "chore: migrate what an earlier release wrote in rwv.toml (rwv doctor --migrate)",
            false,
        )?;
        let refused = refused.into_inner();
        match done {
            crate::check::ManifestFix::Rewritten { committed, .. } => {
                let note = if committed {
                    "wrote the working file and HEAD's, committing only that"
                } else {
                    "wrote the working file; HEAD's holds nothing to migrate"
                };
                if arms.contains(&Arm::GitaIntegration) {
                    gita::clear(vcs.as_ref(), views, &checkout)?;
                }
                for arm in arms {
                    if arm == Arm::MemberKeys && !refused.is_empty() {
                        continue;
                    }
                    outln!("[migrated] {}: {}: {note}", arm.token(), path.display());
                }
            }
            crate::check::ManifestFix::Withheld(reason) if refused.is_empty() => {
                for arm in &arms {
                    super::withheld(*arm, &path, &reason, "rwv doctor --migrate");
                }
            }
            crate::check::ManifestFix::Withheld(_) => {}
        }
        for why in refused {
            super::withheld(Arm::MemberKeys, &path, &why, "rwv doctor --migrate");
        }
    }
    Ok(())
}

/// The arm whose sites stand in the checkouts of `workspace` that no VCS
/// operation holds: what a printed line that reads the project waits on.
pub(super) fn pending_in(
    views: &crate::views::Views,
    primary: &Path,
    workspace: &Path,
) -> Option<Arm> {
    let vcs = crate::vcs::project_vcs();
    locate::checkouts(views, primary, &crate::reach::Reach::Weave)
        .into_iter()
        .filter(|checkout| checkout.workspace == workspace)
        .filter(|checkout| {
            !views
                .checkout(vcs.as_ref(), &checkout.dir)
                .is_ok_and(|seen| seen.mid_operation().is_some())
        })
        .find_map(|checkout| {
            ARMS.into_iter()
                .find(|arm| holding(views, &checkout.dir, *arm))
        })
}
