use super::{hold, locate, Arm, Earlier, Standing, Unmigrated};
use crate::lock_driver::SetUp;
use crate::vcs::LockDriverPart;
use std::path::Path;

pub(super) fn recognizes(setup: crate::vcs::LockDriverSetup) -> bool {
    setup.declaration == LockDriverPart::Superseded
        || setup.definition == LockDriverPart::Superseded
}

pub(super) fn sites(
    views: &crate::views::Views,
    primary: &Path,
    reach: &crate::reach::Reach,
) -> Vec<Unmigrated> {
    let vcs = crate::vcs::project_vcs();
    locate::checkouts(views, primary, reach)
        .into_iter()
        .filter(|checkout| {
            crate::lock_driver::driver_state(vcs.as_ref(), views, &checkout.dir)
                .ok()
                .flatten()
                .is_some_and(recognizes)
        })
        .map(|checkout| {
            Unmigrated::at(Earlier::Arm(Arm::LockDriver), &checkout.dir, Standing::ToDo)
        })
        .collect()
}

pub(super) fn migrate(views: &crate::views::Views, primary: &Path) -> anyhow::Result<()> {
    let vcs = crate::vcs::project_vcs();
    for checkout in locate::checkouts(views, primary, &crate::reach::Reach::Weave) {
        let setup = crate::lock_driver::driver_state(vcs.as_ref(), views, &checkout.dir);
        let Some(setup) = setup.ok().flatten() else {
            continue;
        };
        if !recognizes(setup) {
            continue;
        }
        let held = hold::ending(&checkout.workspace);
        if let (Some(clear), LockDriverPart::Superseded) = (&held, setup.declaration) {
            super::withheld(
                Arm::LockDriver,
                &checkout.dir,
                "an operation holds this workspace, so its `.gitattributes` is left as it is",
                clear,
            );
        }
        let done = crate::lock_driver::set_up(
            vcs.as_ref(),
            views,
            &checkout.dir,
            SetUp {
                standing: LockDriverPart::Superseded,
                declaring: held.is_none(),
            },
        )?;
        let mut wrote = Vec::new();
        if done.committed {
            wrote.push("replaced the lock's `merge=` line in HEAD's `.gitattributes`, committing only that");
        } else if done.declared {
            wrote.push("replaced the lock's `merge=` line in the working `.gitattributes`");
        }
        if done.defined {
            wrote.push("defined the driver in the clone's config and unset the superseded keys");
        }
        if !wrote.is_empty() && done.outranked.is_empty() {
            outln!(
                "[migrated] lock-driver: {}: {}",
                checkout.dir.display(),
                wrote.join("; ")
            );
        }
        if let Some(why) = done.withheld {
            let line = super::after_the_operation(vcs.as_ref(), views, &checkout.dir);
            super::withheld(Arm::LockDriver, &checkout.dir, &why, &line);
        }
        for why in done.outranked {
            super::withheld(Arm::LockDriver, &checkout.dir, &why, super::MIGRATE);
        }
    }
    Ok(())
}
