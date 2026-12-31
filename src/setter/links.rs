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
        let stands = |path: &str| match self.behind.left_behind(path) {
            Some(PathDrift::Stale) => {
                let recorded = self
                    .vcs
                    .untouched()
                    .recorded(&self.at, path, Some(&self.tip));
                recorded.is_ok_and(|recorded| recorded.committed.is_some())
            }
            _ => self.at.0.join(native_relative(path)).exists(),
        };
        let takes_in = |file: &str| authored.from_root.contains(file);
        let shows = (manifest, SurfacingMode::Repair);
        self.links_shown(
            asking,
            draft,
            session,
            shows,
            authored,
            [&stands, &takes_in],
        )
    }
}

impl Site<'_> {
    /// `stands` is asked of a file that `authored` has nothing of.
    pub(super) fn links_shown(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        session: &WorkspaceSession,
        (manifest, mode): (&Manifest, SurfacingMode),
        authored: &Authored,
        [stands, takes_in]: [&dyn Fn(&str) -> bool; 2],
    ) -> anyhow::Result<Option<LinksToBe>> {
        let project = self.project;
        let written = |path: &str| authored.then.get(path).map(Option::is_some);
        let is_there = |path: &str| written(path).unwrap_or_else(|| stands(path));
        let is_written = |path: &str| written(path).unwrap_or(false);
        let asks: [&dyn Fn(&str) -> bool; 3] = [&is_there, &is_written, takes_in];
        let links =
            asking.judged(&|asked| links_to_be(asked, session, project, manifest, mode, asks))?;
        for (name, leads) in links.iter().flat_map(|links| &links.turns) {
            let at = LinksToBe::place(self.root, name);
            draft.writes(at, leads.clone().map(Content::Link));
        }
        Ok(links)
    }
}
