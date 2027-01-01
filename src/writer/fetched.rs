//! What a partial clone lacks for a plan, fetched before anything is written and
//! while nothing is held.

use super::Run;
use crate::plan::snapshot::{Fetched, ToGet};
use crate::vcs::VcsError;
use crate::whose::change::StoreAt;
use std::collections::BTreeMap;

/// The VCS's own words, without the line that rwv gave it.
fn said(why: &VcsError) -> String {
    match why {
        VcsError::Failed {
            detail, ran: true, ..
        } => {
            let lines = detail.lines().map(str::trim);
            let lines: Vec<_> = lines.filter(|line| !line.is_empty()).collect();
            lines.join("; ")
        }
        other => format!("{other:#}"),
    }
}

impl Run<'_, '_> {
    /// Have each store get what it is `to_get`, in one go for each.
    pub(super) fn fetch(&self, to_get: &ToGet, fetched: &mut BTreeMap<StoreAt, Fetched>) {
        self.effects.waiting(|| {
            for (store, texts) in to_get {
                let n = texts.len();
                let texts_of = if n == 1 { "text" } else { "texts" };
                eprintln!(
                    "rwv: fetching {n} {texts_of} that {}, a partial clone, lacks",
                    self.shown(store)
                );
                let files = self.writer.files;
                let done = self
                    .effects
                    .make("fetch texts", |by| files.fetch_texts(by, store, texts));
                let of = fetched.entry(store.clone()).or_default();
                of.asked.extend(texts.iter().cloned());
                of.failed = done.err().map(|why| said(&why));
            }
        });
    }

    /// The clone by where it is in the weave.
    fn shown(&self, store: &StoreAt) -> String {
        let clone = match store.0.file_name() {
            Some(name) if name == crate::git::GIT_DIR_ENTRY_NAME => store.0.parent(),
            _ => None,
        };
        let clone = clone.unwrap_or(&store.0);
        let inside = clone.strip_prefix(self.writer.root.as_path());
        inside.unwrap_or(clone).display().to_string()
    }
}
