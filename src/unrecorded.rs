//! A checkout whose record of its moves was cleared and that holds no tracked
//! edit stands provably at its tip. A verb that leases its workspace records
//! it so as housekeeping: the next reading then tells a move made elsewhere
//! from one made here. The write claims the files are the tip's, so it is
//! made only where that still holds as it is written; a file the VCS does not
//! compare is an edit, and leaves the checkout unrecorded. One that cannot be
//! made leaves the checkout as it was and the verb goes on.

use std::path::{Path, PathBuf};

use crate::vcs::{BringTo, CheckoutView, On, Standing, Vcs};

/// Whether `view` is a checkout housekeeping records.
pub(crate) fn recordable(view: &CheckoutView) -> bool {
    view.standing == (Standing::Current { recorded: false })
        && matches!(view.on, On::Branch { tip: Some(_), .. })
        && view.interrupted.is_none()
        && view.busy.is_none()
        && view.stopped.is_none()
}

/// Record each of `checkouts` that is [`recordable`], saying so in one line
/// for `verb`; a record that cannot be written is named and left.
pub(crate) fn record_clean(
    views: &crate::views::Views,
    checkouts: &[(PathBuf, Box<dyn Vcs>)],
    verb: &str,
) {
    let recorded: Vec<String> = checkouts
        .iter()
        .filter(|(dir, vcs)| record_one(views, vcs.as_ref(), dir, verb))
        .map(|(dir, _)| dir.display().to_string())
        .collect();
    if !recorded.is_empty() {
        eprintln!(
            "rwv {verb}: recorded as standing at its tip each checkout whose record of its moves \
             was cleared: {}",
            recorded.join(", ")
        );
    }
}

fn record_one(views: &crate::views::Views, vcs: &dyn Vcs, dir: &Path, verb: &str) -> bool {
    if !dir.exists() || views.handle(vcs, dir).is_err() || views.files_stand_at_head(vcs, dir) {
        return false;
    }
    if !views.checkout(vcs, dir).is_ok_and(|view| recordable(&view)) {
        return false;
    }
    match views.bring_to(vcs, dir, BringTo::TakeFilesAsEdits, None) {
        Ok(_) => true,
        Err(e) => {
            eprintln!(
                "rwv {verb}: {}: its record of its moves could not be written, and it is left as \
                 it was: {e:#}",
                dir.display()
            );
            false
        }
    }
}
