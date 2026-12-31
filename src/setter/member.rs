//! A member's files in the plan of a change to its role.

use crate::manifest::{Manifest, ProjectName, RepoEntry, RepoPath, Role};
use crate::plan::{Bytes, Commit, Content, Draft};
use crate::uncommitted::{Counting, JudgedCheckout};
use crate::vcs::vcs_for;
use crate::views::Views;
use crate::whose::change::CheckoutAt;
use anyhow::Context;
use std::path::Path;

/// Have the tracked files of `member` be as the role `manifest` gives it
/// asks, and the note of that. A `reference` member with edits to tracked
/// files is refused. A member with no checkout of its own has nothing to
/// settle.
pub(crate) fn settles_files(
    draft: &mut Draft<Commit>,
    (root, project): (&Path, &ProjectName),
    member: &RepoPath,
    manifest: &Manifest,
) -> anyhow::Result<()> {
    let Some(entry) = manifest.get_entry(member) else {
        return Ok(());
    };
    let dir = root.join(member.as_path());
    let vcs = vcs_for(entry.vcs_type);
    let views = &Views::new();
    if dir.is_symlink() || views.handle(vcs.as_ref(), &dir).is_err() {
        return Ok(());
    }
    if entry.role == Role::Reference {
        let held = JudgedCheckout::here(member, &dir)
            .held_by_edits_alone(vcs.as_ref(), views, Counting::Tracked)
            .with_context(|| format!("failed to read the status of '{member}'"))?;
        let mut report = crate::diagnosis::Report::default();
        report.extend(held.map(|held| held.judge(vcs.as_ref())));
        report.into_result()?;
    }
    has_its_role(draft, views, (&dir, project), entry)
}

/// [`settles_files`] of the checkout at `dir`, whatever is edited there: that stays
/// writable.
pub(crate) fn has_its_role(
    draft: &mut Draft<Commit>,
    views: &Views,
    (dir, project): (&Path, &ProjectName),
    entry: &RepoEntry,
) -> anyhow::Result<()> {
    let vcs = vcs_for(entry.vcs_type);
    let store = crate::whose::removal::store_at(vcs.as_ref(), dir)?;
    let Some(store) = store.filter(|_| !dir.is_symlink()) else {
        return Ok(());
    };
    let held = crate::settle::role_held_beside(dir, entry.role, Some(project));
    let bit = crate::settle::bit_of(held);
    draft.has_files(CheckoutAt(dir.to_path_buf()), store, bit);
    let checkout = views.handle(vcs.as_ref(), dir)?;
    if let Some((record, text)) = crate::settle::settled_record(&checkout, dir, held) {
        let text = Content::Text(Bytes(text.into_bytes()));
        draft.writes(record.for_a_plan(), Some(text));
    }
    Ok(())
}
