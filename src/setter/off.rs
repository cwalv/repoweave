//! What an integration leaves that goes off with a change: its parts and its
//! files go, but for what a person changed there.

use super::authored::Authored;
use super::checkout::{ProjectAt, Turn};
use crate::integration::OwnedPath;
use crate::manifest::Manifest;
use crate::owned_state::OwnTexts;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft};
use crate::vcs::Recorded;
use crate::whose::parts::ProjectFiles;
use crate::whose::turned_off;
use crate::workspace::WorkspaceSession;
use std::collections::{BTreeMap, BTreeSet};

/// What of the integrations that go off goes, and what stays.
#[derive(Default)]
pub(super) struct Off {
    /// Of each integration.
    pub(super) goes: Vec<(String, Vec<OwnedPath>)>,
    /// Each path with the integration that it stays of.
    stays: BTreeSet<(String, String)>,
}

impl Off {
    pub(super) fn paths_that_stay(&self) -> impl Iterator<Item = &str> {
        self.stays.iter().map(|(path, _)| path.as_str())
    }

    /// Have `own` note of what stays all that `was` noted of it, for whose it is
    /// has to be asked again.
    pub(super) fn notes_what_stays(&self, was: &OwnTexts, own: &mut OwnTexts) {
        for (path, integration) in &self.stays {
            let parts = was.regions.get(path);
            if let Some(noted) = parts.and_then(|parts| parts.get(integration)) {
                let parts = own.regions.entry(path.clone()).or_default();
                parts.insert(integration.clone(), noted.clone());
            }
            if let Some(noted) = was.files.get(path) {
                own.files.insert(path.clone(), noted.clone());
            }
        }
    }

    /// The files that go whole.
    pub(super) fn files(&self) -> impl Iterator<Item = &str> {
        let goes = self.goes.iter().flat_map(|(_, paths)| paths);
        goes.filter_map(|path| match path {
            OwnedPath::WholeFile(name) => Some(name.as_str()),
            OwnedPath::MarkedRegion(_) => None,
        })
    }
}

impl ProjectAt<'_> {
    /// What goes with the integrations that the manifest in the file has off, and
    /// a restore point of what was changed there.
    pub(super) fn off(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        session: &WorkspaceSession,
        on_disk: &ProjectFiles<'_>,
        manifests: [&Manifest; 2],
        authored: &mut Authored,
    ) -> anyhow::Result<Off> {
        let (found, leaving) = asking.judged(&|asked| {
            turned_off::leaving_asked(asked, self.vcs, session, on_disk, manifests)
        })?;
        let mut off = Off::default();
        for artifacts in found {
            let name = artifacts.integration;
            let stays = |path: &OwnedPath| leaving.left.contains_key(path.name());
            let is_part = |path: &OwnedPath| matches!(path, OwnedPath::MarkedRegion(_));
            // An integration takes out all its parts or none.
            let parts_stay = artifacts.paths.iter().any(|it| is_part(it) && stays(it));
            let (stays, goes): (Vec<_>, Vec<_>) = artifacts
                .paths
                .into_iter()
                .partition(|path| stays(path) || (parts_stay && is_part(path)));
            for path in stays {
                if let Some(why) = leaving.left.get(path.name()) {
                    authored.left.push(format!(
                        "{name}: disabled, but what stands in {} stays, for {why}",
                        path.name()
                    ));
                }
                off.stays.insert((path.name().to_owned(), name.clone()));
            }
            if !goes.is_empty() {
                off.goes.push((name, goes));
            }
        }
        if !leaving.kept.is_empty() {
            let what = crate::whose::said::kept(&self.at.0, &leaving.kept);
            let kept = self.restore_point(draft, &leaving.kept)?;
            authored
                .told
                .extend(kept.map(|name| self.kept_as(&name, what)));
        }
        Ok(off)
    }

    /// Have the files that a tool made go, each of an integration that goes off,
    /// from the commit too where that has the integration off.
    pub(super) fn tools_files_go(
        &self,
        asking: &Snapshot<'_>,
        in_commit: &ProjectFiles<'_>,
        (by_tools, recorded): (&BTreeMap<String, &str>, &BTreeMap<String, Recorded>),
        off: &Off,
        authored: &mut Authored,
    ) -> anyhow::Result<()> {
        let goes: BTreeSet<&str> = off.files().collect();
        let paths = by_tools.keys().cloned().collect();
        let links = self.links_among(&paths)?;
        for (path, integration) in by_tools {
            if links.contains(path) {
                continue;
            }
            let from = self.texts_with(asking, path, &recorded[path])?;
            let mut to = from.clone();
            if goes.contains(path.as_str()) {
                to.file = None;
            }
            if to.file.is_none() && in_commit.goes_off(integration) {
                if to.staged == to.committed {
                    to.staged = None;
                }
                to.committed = None;
            }
            authored.then.insert(path.clone(), to.file.clone());
            if to != from {
                authored.turns.push(Turn::new(path.clone(), from, to));
            }
        }
        Ok(())
    }

    /// Say what goes, once it's known what is left of each file.
    pub(super) fn tells_of(off: &Off, authored: &mut Authored) {
        for (name, goes) in &off.goes {
            let did = goes.iter().map(|path| {
                let path = path.name();
                match authored.then.get(path).is_some_and(Option::is_some) {
                    true => format!("took its part out of {path}"),
                    false => format!("removed {path}"),
                }
            });
            let did: Vec<String> = did.collect();
            let said = format!("[stripped] {name}: disabled, {}", did.join(", "));
            authored.told.push(said);
        }
    }
}
