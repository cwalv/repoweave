//! The links at the weave root into the project, as a setter leaves them.

use super::authored::Authored;
use super::checkout::{ProjectAt, Site};
use crate::activate::{links_to_be, LinksToBe, SurfacingMode};
use crate::manifest::Manifest;
use crate::path_spelling::native_relative;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Content, Draft};
use crate::uncommitted::PathDrift;
use crate::workspace::WorkspaceSession;

impl ProjectAt<'_> {
    /// Have the links come to what `manifest` declares, once the files stand as
    /// they do in `authored`. `None` where the root shows another project.
    pub(crate) fn links(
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
                let recorded = self
                    .vcs
                    .untouched()
                    .recorded(&self.at, path, Some(&self.tip));
                recorded.is_ok_and(|recorded| recorded.committed.is_some())
            }
            (None, _) => self.at.0.join(native_relative(path)).exists(),
        };
        let takes_in = |file: &str| authored.from_root.contains(file);
        let is_written = |file: &str| authored.then.get(file).is_some_and(Option::is_some);
        let mode = SurfacingMode::Repair;
        self.links_shown(
            asking,
            draft,
            session,
            (manifest, mode),
            [&is_there, &is_written, &takes_in],
        )
    }
}

impl Site<'_> {
    pub(super) fn links_shown(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        session: &WorkspaceSession,
        (manifest, mode): (&Manifest, SurfacingMode),
        asks: [&dyn Fn(&str) -> bool; 3],
    ) -> anyhow::Result<Option<LinksToBe>> {
        let project = self.project;
        let links =
            asking.judged(&|asked| links_to_be(asked, session, project, manifest, mode, asks))?;
        for (name, leads) in links.iter().flat_map(|links| &links.turns) {
            let at = LinksToBe::place(self.root, name);
            draft.writes(at, leads.clone().map(Content::Link));
        }
        Ok(links)
    }
}
