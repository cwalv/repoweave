//! The links at the weave root into the project, as a setter leaves them.

use super::authored::Authored;
use super::checkout::{unread, ProjectAt};
use crate::activate::{links_to_be, LinksToBe};
use crate::manifest::Manifest;
use crate::path_spelling::native_relative;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Content, Draft, FileAt};
use crate::tree_path::TreePath;
use crate::uncommitted::PathDrift;
use crate::whose::change::{CheckoutAt, EntryAt, RootAt};
use crate::workspace::WorkspaceSession;
use std::collections::BTreeSet;

impl ProjectAt<'_> {
    /// Have the links come to what `manifest` declares, once the files stand as
    /// they do in `authored`. `None` where the root shows another project.
    pub(super) fn links(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        session: &WorkspaceSession,
        manifest: &Manifest,
        authored: &Authored,
    ) -> anyhow::Result<Option<LinksToBe>> {
        let is_there = |path: &str| match (authored.then.get(path), self.behind.left_behind(path)) {
            (Some(text), _) => text.is_some(),
            (None, Some(PathDrift::Stale)) => {
                let recorded = self.vcs.untouched().recorded(&self.at, path, None);
                recorded.is_ok_and(|recorded| recorded.committed.is_some())
            }
            (None, _) => self.at.0.join(native_relative(path)).exists(),
        };
        let recorded = crate::owned_state::surfaced_links(&self.at.0)?;
        let at = |name: &String| {
            let (root, name) = (RootAt(self.root.to_path_buf()), name.clone());
            FileAt::AtRoot(EntryAt { root, name })
        };
        // Each place is asked for before the look that judges it, so what a
        // person puts there after that look keeps the plan from being written.
        let mut asked = BTreeSet::new();
        let links = loop {
            let recorded = recorded.clone();
            let mut links = links_to_be(session, self.project, manifest, recorded, &is_there)?;
            if let Some(links) = &mut links {
                self.leave_what_is_a_persons(links);
            }
            let names = links.iter().flat_map(|links| links.turns.keys());
            let new: Vec<String> = names
                .filter(|name| !asked.contains(*name))
                .cloned()
                .collect();
            if new.is_empty() {
                break links;
            }
            for name in new {
                asking.content_of(&at(&name)).map_err(unread)?;
                asked.insert(name);
            }
        };
        for (name, leads) in links.iter().flat_map(|links| &links.turns) {
            draft.writes(at(name), leads.clone().map(Content::Link));
        }
        Ok(links)
    }

    /// Take out of `links` what would be made or removed through a person's own
    /// link or in a repository of theirs.
    fn leave_what_is_a_persons(&self, links: &mut LinksToBe) {
        let root = CheckoutAt(self.root.to_path_buf());
        for (name, leads) in std::mem::take(&mut links.turns) {
            let Some(why) = self.files.in_the_way(&root, &TreePath::of_text(&name)) else {
                links.turns.insert(name, leads);
                continue;
            };
            let what = match leads {
                Some(_) => "is not linked",
                None => "has nothing to lead to any more, and its link stays",
            };
            links.recorded.remove(&name);
            links.left.push(format!("`{name}` {what}: {why}"));
        }
    }
}
