//! What an integration leaves that goes off with a change: its parts and its
//! files go, but for what a person changed there.

use super::authored::Authored;
use super::checkout::{ProjectAt, Site, Texts, Turn};
use crate::integration::OwnedPath;
use crate::manifest::Manifest;
use crate::owned_state::OwnTexts;
use crate::path_spelling::native_relative;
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

    /// Each that goes, with its integration.
    pub(super) fn each(&self) -> impl Iterator<Item = (&str, &OwnedPath)> {
        let goes = self.goes.iter();
        goes.flat_map(|(name, paths)| paths.iter().map(move |path| (name.as_str(), path)))
    }

    /// The files that go whole.
    pub(super) fn files(&self) -> impl Iterator<Item = &str> {
        self.each().filter_map(|(_, path)| match path {
            OwnedPath::WholeFile(name) => Some(name.as_str()),
            OwnedPath::MarkedRegion(_) => None,
        })
    }
}

impl Site<'_> {
    /// What goes with the integrations that the manifest in the file has off, and
    /// a restore point of what was changed there.
    pub(super) fn off(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        session: &WorkspaceSession,
        on_disk: &ProjectFiles<'_>,
        manifests: (Option<&Manifest>, &Manifest),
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
}

impl ProjectAt<'_> {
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

    /// Have what goes with the integrations that are off go from each place that has
    /// it: the file, what is marked for commit, and the commit.
    pub(super) fn strips(
        &self,
        asking: &Snapshot<'_>,
        files: &ProjectFiles<'_>,
        authored: &mut Authored,
    ) -> anyhow::Result<()> {
        let paths = authored.off.each().map(|(_, path)| path.name().to_owned());
        let paths = paths.collect();
        let (links, recorded) = (self.links_among(&paths)?, self.recorded(&paths)?);
        self.strips_each(files, &links, authored, &|name| {
            self.texts_with(asking, name, &recorded[name])
        })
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

impl Site<'_> {
    /// [`ProjectAt::strips`] where there is no repository, and so the file alone.
    pub(super) fn strips_files(
        &self,
        asking: &Snapshot<'_>,
        files: &ProjectFiles<'_>,
        authored: &mut Authored,
    ) -> anyhow::Result<()> {
        let paths = authored.off.each().map(|(_, path)| path.name().to_owned());
        let is_link = |path: &String| self.at.0.join(native_relative(path)).is_symlink();
        let links = paths.filter(is_link).collect();
        self.strips_each(files, &links, authored, &|name| {
            let file = self.text_of(asking, name);
            Ok(Texts {
                file,
                ..Texts::default()
            })
        })
    }

    fn strips_each(
        &self,
        files: &ProjectFiles<'_>,
        links: &BTreeSet<String>,
        authored: &mut Authored,
        texts: &dyn Fn(&str) -> anyhow::Result<Texts>,
    ) -> anyhow::Result<()> {
        let mut off = std::mem::take(&mut authored.off);
        for (integration, goes) in &mut off.goes {
            goes.retain(|path| {
                let is_link = links.contains(path.name());
                if is_link {
                    authored.left.push(format!(
                        "{integration}: disabled, but {} in {} stays, for it is a link: take it \
                         away yourself",
                        path.name(),
                        self.label()
                    ));
                }
                !is_link
            });
        }
        off.goes.retain(|(_, goes)| !goes.is_empty());
        let mut turns = BTreeMap::new();
        for (integration, path) in off.each() {
            let name = path.name();
            if !turns.contains_key(name) {
                let from = texts(name)?;
                turns.insert(name.to_owned(), (from.clone(), from));
            }
            let (_, to) = turns.get_mut(name).expect("it was put there");
            let rest = |text: &Option<Vec<u8>>| match (path, text) {
                (OwnedPath::MarkedRegion(_), Some(text)) => {
                    files.without_part_of(integration, name, text)
                }
                _ => Ok(None),
            };
            *to = Texts {
                committed: rest(&to.committed)?,
                staged: rest(&to.staged)?,
                file: rest(&to.file)?,
            };
        }
        for (path, (from, to)) in turns {
            authored.then.insert(path.clone(), to.file.clone());
            if from != to {
                authored.turns.push(Turn::new(path, from, to));
            }
        }
        ProjectAt::tells_of(&off, authored);
        authored.off = off;
        Ok(())
    }
}
