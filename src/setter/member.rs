//! A member's files in the plan of a change to its role.

use super::checkout::ProjectAt;
use crate::manifest::{Manifest, RepoPath, Role};
use crate::plan::{Bytes, Commit, Content, Draft, FileAt};
use crate::uncommitted::{Counting, JudgedCheckout};
use crate::vcs::{vcs_for, WriteBit};
use crate::views::Views;
use crate::whose::change::CheckoutAt;
use anyhow::Context;

impl ProjectAt<'_> {
    /// Have the tracked files of `member` be as the role `manifest` gives it
    /// asks, and the note of that. A `reference` member with edits to tracked
    /// files is refused. A member with no checkout of its own has nothing to
    /// settle.
    pub(super) fn settles_files(
        &self,
        draft: &mut Draft<Commit>,
        member: &RepoPath,
        manifest: &Manifest,
    ) -> anyhow::Result<()> {
        let Some(entry) = manifest.get_entry(member) else {
            return Ok(());
        };
        let dir = self.root.join(member.as_path());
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
        let Some(store) = crate::whose::removal::store_at(vcs.as_ref(), &dir)? else {
            return Ok(());
        };
        let held = crate::settle::role_held_beside(&dir, entry.role, Some(self.project));
        let to = match held {
            Role::Reference => WriteBit::ReadOnly,
            _ => WriteBit::Writable,
        };
        draft.has_files(CheckoutAt(dir.clone()), store, to);
        let checkout = views.handle(vcs.as_ref(), &dir)?;
        if let Some((record, text)) = crate::settle::settled_record(&checkout, &dir, held) {
            let record = FileAt::Own(record.only_rwv_writes().expect("only rwv writes it"));
            draft.writes(record, Some(Content::Text(Bytes(text.into_bytes()))));
        }
        Ok(())
    }
}
