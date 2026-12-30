//! What the weave's live weave branches declare: for each member, the
//! branches some live weave branch of any project names as its declared
//! branch. Protection, the Names rule and alignment all read this one scan.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use crate::branch_ref::BranchRef;
use crate::manifest::{Manifest, ProjectName, RepoPath};
use crate::vcs::{project_vcs, Store, StoreView};

/// A live weave branch that declares a member branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declarer {
    pub project: ProjectName,
    pub branch: BranchRef,
}

impl fmt::Display for Declarer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (projects/{})", self.branch, self.project)
    }
}

/// The `history` one project's live weave branch records for a member: the
/// member's own, else the top-level one.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RecordedHistory {
    pub project: ProjectName,
    pub branch: String,
    pub history: crate::manifest::History,
}

/// Every declaration, and every recorded `history`, of every live weave
/// branch, local or remote-tracking, recorded or not, in every project of
/// the weave.
#[derive(Debug, Clone, Default)]
pub struct LiveDeclarations {
    declared: BTreeMap<String, BTreeMap<String, Vec<Declarer>>>,
    histories: BTreeMap<RepoPath, Vec<RecordedHistory>>,
}

impl LiveDeclarations {
    /// Read `projects` of the weave at `primary`, the branches of each as they
    /// stand now. A tip with no `rwv.toml`, or a pre-schema one, declares
    /// nothing; a tip or a file that cannot be read is an error, never
    /// "declares nothing".
    pub fn scan_projects(
        views: &crate::views::Views,
        primary: &Path,
        projects: &[ProjectName],
    ) -> anyhow::Result<Self> {
        let mut live = Self::default();
        let vcs = project_vcs();
        for project in projects {
            let dir = crate::workspace::project_dir(primary, project);
            if !views.handle(&*vcs, &dir).is_ok() {
                continue;
            }
            let store = views.store_handle(&*vcs, &dir)?;
            live.take(project, &store, &views.store(&*vcs, &dir)?)?;
        }
        Ok(live)
    }

    /// Take in what the branches of `project` declare, where `seen` has them. The
    /// one that holds the records is no weave branch.
    pub(crate) fn take(
        &mut self,
        project: &ProjectName,
        store: &Store,
        seen: &StoreView,
    ) -> anyhow::Result<()> {
        let records = project_vcs().project_store().map(|it| it.records_branch());
        let mut tips = seen.branch_tips();
        tips.retain(|tip| Some(tip.branch.name().as_str()) != records);
        let at: Vec<crate::vcs::ContentAt<'_>> =
            tips.iter().map(|tip| tip.tip.id().into()).collect();
        let read = store.history().texts_in_each(&at, Manifest::FILE_NAME)?;
        for (tip, text) in tips.iter().zip(read) {
            let Some(text) = text else {
                continue;
            };
            let Some(manifest) = Manifest::reads_at_commit(&text) else {
                continue;
            };
            for (path, entry) in manifest.iter_entries() {
                let declarers = self
                    .declared
                    .entry(path.to_string())
                    .or_default()
                    .entry(entry.branch.local_counterpart().as_str().to_owned())
                    .or_default();
                let declarer = Declarer {
                    project: project.clone(),
                    branch: tip.branch.clone(),
                };
                if !declarers.contains(&declarer) {
                    declarers.push(declarer);
                }
                if let Some(history) = manifest.history_for(path) {
                    self.histories
                        .entry(path.clone())
                        .or_default()
                        .push(RecordedHistory {
                            project: project.clone(),
                            branch: tip.branch.to_string(),
                            history,
                        });
                }
            }
        }
        Ok(())
    }

    /// The live weave branches that declare `branch` for `member`.
    pub fn declarers(&self, member: &RepoPath, branch: &str) -> &[Declarer] {
        self.declared
            .get(member.as_str())
            .and_then(|by_branch| by_branch.get(branch))
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub fn declares(&self, member: &RepoPath, branch: &str) -> bool {
        !self.declarers(member, branch).is_empty()
    }

    /// Each member's `history` as every live weave branch listing it records
    /// one.
    pub fn histories(&self) -> &BTreeMap<RepoPath, Vec<RecordedHistory>> {
        &self.histories
    }
}
