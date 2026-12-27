//! What is asked before the files of an integration that is off are taken away.

use super::change::{Change, PathAt, PathDeed, Region, RegionAt, RegionDeed, RootAt, Words};
use super::facts::{AtPath, Facts, Folder, PathTexts, Standing, WouldWrite, Written};
use super::parts::ProjectFiles;
use super::pins::doubts;
use super::readers::texts;
use super::regions::of_no_repository;
use super::{judge, said, weave, Hold, Kept, Verdict};
use crate::integration::{is_enabled_in, Integration, OwnedPath};
use crate::integration_runner::DisabledIntegrationArtifacts;
use crate::manifest::{Manifest, ProjectName};
use crate::owned_state::{edit_own_texts, own_texts};
use crate::vcs::{Vcs, VcsErrorKind};
use crate::workspace::{project_dir, WorkspaceSession};
use std::collections::{BTreeMap, BTreeSet};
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
    let is_ignored = |path: &str| {
        let texts = read.as_ref().map(|texts| texts.at(path));
        matches!(texts, Ok(AtPath::Differs(PathTexts::Ignored { .. })))
    };
    let mut changed_since = BTreeSet::new();
    for artifacts in found {
        for path in artifacts.paths.iter().map(OwnedPath::name) {
            let of = Written::File(PathAt::new(at, path));
            if off_before.contains(artifacts.integration.as_str())
                && is_ignored(path)
                && !files.is_as_last_written(&of)?
            {
                changed_since.insert(path);
            }
        }
    }
    facts.texts.take(at.clone(), read);
    let mut changes = Vec::new();
    for artifacts in found {
        for path in &artifacts.paths {
            let file = PathAt::new(at, path.name());
            let (of, change) = match path {
                OwnedPath::WholeFile(_) => {
                    facts
                        .standing
                        .take(file.clone(), anyhow::Ok(Standing::File));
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
            let would_write = match changed_since.contains(path.name()) {
                true => Ok(WouldWrite::Nothing),
                false => files.would_write(&of),
            };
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
                match changed_since.contains(path.name()) {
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

/// For want of a note that says otherwise.
fn is_the_persons(hold: &Hold) -> bool {
    matches!(hold, Hold::Edit { .. } | Hold::Region(_) | Hold::Ignored(_))
}

/// Take what rwv noted of `gone` out of its notes.
pub(crate) fn forget(dir: &Path, integration: &str, gone: &[&OwnedPath]) -> anyhow::Result<()> {
    edit_own_texts(dir, |own| {
        for path in gone {
            own.files.remove(path.name());
            if let Some(parts) = own.regions.get_mut(path.name()) {
                parts.remove(integration);
            }
        }
        own.regions.retain(|_, parts| !parts.is_empty());
    })
}
