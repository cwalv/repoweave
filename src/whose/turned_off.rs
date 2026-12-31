//! What is asked before the files of an integration that is off are taken away.

use super::change::{Change, PathAt, PathDeed, Region, RegionAt, RegionDeed, RootAt, Words};
use super::facts::{Digest, Facts, Folder, Standing, WouldWrite, Written};
use super::parts::ProjectFiles;
use super::pins::doubts;
use super::readers::texts;
use super::regions::of_no_repository;
use super::{judge, said, weave, Hold, Kept, Verdict};
use crate::integration::{is_enabled_in, Integration, IntegrationContextBase, OwnedPath};
use crate::integration_runner::{disabled_integration_artifacts, DisabledIntegrationArtifacts};
use crate::manifest::{Manifest, ProjectName};
use crate::owned_state::{edit_own_texts, own_texts, own_texts_asked, OwnTexts};
use crate::plan::snapshot::Asked;
use crate::plan::FileAt;
use crate::tree_path::TreePath;
use crate::vcs::{Vcs, VcsErrorKind};
use crate::workspace::{project_dir, WorkspaceSession};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

#[derive(Debug, Default)]
pub(crate) struct Leaving {
    /// Goes into a restore point first.
    pub(crate) kept: Vec<Kept>,
    /// Stays, by its path, and why.
    pub(crate) left: BTreeMap<String, String>,
}

/// A project whose `manifest` has integrations off that left something there.
pub(crate) struct Went<'a> {
    pub(crate) vcs: &'a dyn Vcs,
    pub(crate) session: &'a WorkspaceSession,
    pub(crate) project: &'a ProjectName,
    pub(crate) committed: Option<&'a Manifest>,
    pub(crate) manifest: &'a Manifest,
}

impl Went<'_> {
    fn is_on_in_the_commit(&self, name: &str, integrations: &[&dyn Integration]) -> bool {
        let mut all = integrations.iter();
        let one = all.find(|one| one.name() == name);
        self.committed
            .zip(one)
            .is_some_and(|(committed, one)| is_enabled_in(committed, *one))
    }
}

/// What `found` holds goes off in this run where the commit has its integration
/// on, or where rwv's notes say that it wrote there.
pub(crate) fn leaving(
    went: &Went<'_>,
    integrations: &[&dyn Integration],
    found: &[DisabledIntegrationArtifacts],
) -> anyhow::Result<Leaving> {
    let (vcs, manifest) = (went.vcs, went.manifest);
    let noted = own_texts(&project_dir(went.session.root(), went.project))?;
    let mut was = manifest.clone();
    let mut off_before = BTreeSet::new();
    for artifacts in found {
        let name = artifacts.integration.as_str();
        let wrote = artifacts.paths.iter().map(OwnedPath::name).any(|path| {
            let part = noted.regions.get(path);
            noted.files.contains_key(path) || part.is_some_and(|part| part.contains_key(name))
        });
        let is_on_in_the_commit = went.is_on_in_the_commit(name, integrations);
        if !is_on_in_the_commit {
            off_before.insert(name);
        }
        if wrote || is_on_in_the_commit {
            was.set_integration_enabled(name, true);
        }
    }
    let files = &ProjectFiles::new(vcs, went.session, went.project, &was, manifest);
    let root = went.session.root();
    let (at, folder) = (files.at(), Folder(files.at().0.clone()));
    let mut facts = Facts::default();
    let leads = weave::leads(&folder, &RootAt(root.to_path_buf()));
    facts.leads.take(folder, leads);
    let opened = vcs.open(&at.0).map_err(|e| e.kind());
    let is_repository = !matches!(opened, Err(VcsErrorKind::NotACheckout));
    let read = match is_repository {
        true => texts(vcs, at, None, &BTreeSet::new(), Some(files)),
        false => Ok(of_no_repository(files.standing()?)),
    };
    facts.texts.take(at.clone(), read);
    let mut changes = Vec::new();
    for artifacts in found {
        let was_off = off_before.contains(artifacts.integration.as_str());
        for path in &artifacts.paths {
            let file = PathAt::new(at, TreePath::of_text(path.name()));
            let (of, change) = match path {
                OwnedPath::WholeFile(_) => {
                    let text = files.on_disk(path.name());
                    let as_text = |text: Vec<u8>| Standing::Text(Digest::of(&text));
                    let stands = text.map(|text| text.map_or(Standing::File, as_text));
                    facts.standing.take(file.clone(), stands);
                    let of = Written::File(file.clone());
                    (of, Change::Path(file, PathDeed::Goes))
                }
                OwnedPath::MarkedRegion(_) => {
                    let region = Region::Managed(artifacts.integration.clone());
                    let part = RegionAt { file, region };
                    let of = Written::Region(part.clone());
                    (of, Change::Region(part, RegionDeed::Goes))
                }
            };
            let mut would_write = files.would_write(&of);
            if let (true, Ok(WouldWrite::Generated { integration, .. })) =
                (was_off, &mut would_write)
            {
                *integration = super::facts::Integration::WasOff;
            }
            facts.would_write.take(of.clone(), would_write);
            facts.last_wrote.take(of.clone(), files.last_wrote(&of));
            changes.push(change);
        }
    }
    let verdicts = judge(&facts, &changes, &Words::default());
    let paths = found.iter().flat_map(|artifacts| &artifacts.paths);
    let mut leaving = Leaving::default();
    for (path, verdict) in paths.zip(verdicts) {
        let why = match verdict {
            Verdict::Free | Verdict::Named(_) => continue,
            Verdict::Keep { kept, .. } if is_repository => {
                leaving.kept.extend(kept);
                continue;
            }
            Verdict::Keep { .. } => {
                "it was changed, and there is no repository to keep that in".to_owned()
            }
            Verdict::Held { by, .. } if by.iter().all(is_the_persons) => {
                match by.iter().any(|hold| matches!(hold, Hold::Ignored(_))) {
                    true => "it is not as rwv last wrote it, and git ignores it",
                    false => "rwv has no note that it wrote it",
                }
                .to_owned()
            }
            Verdict::Held { by, .. } => said::holds(&at.0, &by).join(", "),
            Verdict::Unknown(unknown) => format!(
                "nobody can say whether you changed something there: {}",
                doubts(&unknown)
            ),
        };
        leaving.left.insert(path.name().to_owned(), why);
    }
    Ok(leaving)
}

/// What the integrations that `manifest` has off still have in the project.
pub(crate) fn left_by_what_is_off(
    session: &WorkspaceSession,
    project: &ProjectName,
    manifest: &Manifest,
) -> Vec<DisabledIntegrationArtifacts> {
    let builtin = crate::integrations::builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|own| own.as_ref()).collect();
    let (looked_up, workweave) = (HashMap::new(), manifest.workweave.as_ref());
    let base = IntegrationContextBase::new(session, project, &looked_up, workweave);
    disabled_integration_artifacts(&integrations, manifest, &base)
}

/// What the integrations that go off with `files` have there, and what of it
/// [`leaving`] says.
pub(crate) fn leaving_asked(
    asked: &Asked,
    vcs: &dyn Vcs,
    session: &WorkspaceSession,
    files: &ProjectFiles<'_>,
    (committed, will_be): (Option<&Manifest>, &Manifest),
) -> anyhow::Result<(Vec<DisabledIntegrationArtifacts>, Leaving)> {
    let builtin = crate::integrations::builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|own| own.as_ref()).collect();
    let project = files.project();
    let mut found = left_by_what_is_off(session, project, will_be);
    found.retain(|artifacts| files.goes_off(&artifacts.integration));
    if found.is_empty() {
        return Ok((found, Leaving::default()));
    }
    own_texts_asked(asked, &files.at().0)?;
    for path in found.iter().flat_map(|artifacts| &artifacts.paths) {
        let file = PathAt::new(files.at(), TreePath::of_text(path.name()));
        let _ = asked.text(&FileAt::InCheckout(file));
    }
    if asked.lacks_any() {
        return Ok((found, Leaving::default()));
    }
    let went = Went {
        vcs,
        session,
        project,
        committed,
        manifest: will_be,
    };
    let leaving = leaving(&went, &integrations, &found)?;
    Ok((found, leaving))
}

/// For want of a note that says otherwise.
fn is_the_persons(hold: &Hold) -> bool {
    matches!(hold, Hold::Edit { .. } | Hold::Region(_) | Hold::Ignored(_))
}

/// Take what rwv noted of `gone` out of its notes.
pub(crate) fn forget(dir: &Path, integration: &str, gone: &[&OwnedPath]) -> anyhow::Result<()> {
    let gone = gone.iter().map(|path| path.name());
    edit_own_texts(dir, |own| forgets(own, integration, gone))
}

pub(crate) fn forgets<'a>(
    own: &mut OwnTexts,
    integration: &str,
    gone: impl Iterator<Item = &'a str>,
) {
    for path in gone {
        own.files.remove(path);
        if let Some(parts) = own.regions.get_mut(path) {
            parts.remove(integration);
        }
    }
    own.regions.retain(|_, parts| !parts.is_empty());
}
