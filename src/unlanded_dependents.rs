//! The branches whose records land into a landed branch and that hold
//! commits it lacks, counted per repo at the landing.

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::Serialize;

use crate::manifest::{Manifest, ProjectName};
use crate::vcs::{project_vcs, vcs_for, Range, RawRefName, Vcs};

/// One branch that lands into the landed branch and holds commits it lacks.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct UnlandedDependentOutput {
    /// The branch whose record names the landed branch as its target.
    pub branch: String,
    /// Each repo where it holds commits the landed branch lacks, with how many.
    pub repos: Vec<UnlandedRepoOutput>,
    /// Each repo whose commits could not be counted, with why. Empty, not
    /// absent, when every repo was read.
    pub unread: Vec<UnreadRepoOutput>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct UnlandedRepoOutput {
    /// `projects/<project>` for the project repo, else the member's path.
    pub path: String,
    pub commits: usize,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct UnreadRepoOutput {
    pub path: String,
    pub reason: String,
}

impl UnlandedDependentOutput {
    pub fn line(&self, landed: &str) -> String {
        let mut line = format!("'{}' lands into '{landed}'", self.branch);
        if !self.repos.is_empty() {
            let total: usize = self.repos.iter().map(|repo| repo.commits).sum();
            let each: Vec<String> = self
                .repos
                .iter()
                .map(|repo| format!("{} {}", repo.path, repo.commits))
                .collect();
            line.push_str(&format!(
                " and holds {total} commit(s) of its own ({}); they are not in what was landed",
                each.join(", ")
            ));
        }
        if !self.unread.is_empty() {
            let each: Vec<String> = self
                .unread
                .iter()
                .map(|repo| format!("{}: {}", repo.path, repo.reason))
                .collect();
            line.push_str(&format!("; could not be read in {}", each.join("; ")));
        }
        line
    }
}

struct Repo {
    label: String,
    landed: PathBuf,
    store: PathBuf,
    vcs: Box<dyn Vcs>,
}

/// What each branch landing into the checked-out branch of the project repo
/// in `source_root` holds beyond it, in the project repo and in each member of
/// `manifest`. `primary` holds the stores the dependents' branches are read in.
pub(crate) fn read(
    project: &ProjectName,
    manifest: &Manifest,
    primary: &Path,
    source_root: &Path,
) -> anyhow::Result<Vec<UnlandedDependentOutput>> {
    let views = crate::views::Views::new();
    let project_dir = crate::workspace::project_dir(source_root, project);
    let Some(record) = crate::branch::project_record(&views, project, &project_dir)? else {
        return Ok(Vec::new());
    };
    let mut repos = vec![Repo {
        label: crate::workspace::project_rel_path(project),
        landed: project_dir,
        store: crate::workspace::project_dir(primary, project),
        vcs: project_vcs(),
    }];
    for (path, entry) in manifest.iter_entries() {
        let vcs = vcs_for(entry.vcs_type);
        let landed = source_root.join(path.as_path());
        if views.handle(vcs.as_ref(), &landed).is_ok() {
            repos.push(Repo {
                label: path.to_string(),
                landed,
                store: primary.join(path.as_path()),
                vcs,
            });
        }
    }
    Ok(record
        .dependents
        .iter()
        .filter_map(|dependent| count(&views, &repos, dependent))
        .collect())
}

fn count(
    views: &crate::views::Views,
    repos: &[Repo],
    dependent: &str,
) -> Option<UnlandedDependentOutput> {
    let mut held = UnlandedDependentOutput {
        branch: dependent.to_owned(),
        repos: Vec::new(),
        unread: Vec::new(),
    };
    for repo in repos {
        match beyond(views, repo, dependent) {
            Ok(0) => {}
            Ok(commits) => held.repos.push(UnlandedRepoOutput {
                path: repo.label.clone(),
                commits,
            }),
            Err(e) => held.unread.push(UnreadRepoOutput {
                path: repo.label.clone(),
                reason: format!("{e:#}"),
            }),
        }
    }
    (!held.repos.is_empty() || !held.unread.is_empty()).then_some(held)
}

fn beyond(views: &crate::views::Views, repo: &Repo, dependent: &str) -> anyhow::Result<usize> {
    let vcs = repo.vcs.as_ref();
    let Some(tip) = views
        .store(vcs, &repo.store)?
        .resolved_tip(&RawRefName::new(dependent))
    else {
        return Ok(0);
    };
    let landed = views.head(vcs, &repo.landed)?;
    Ok(views
        .store_handle(vcs, &repo.store)?
        .history()
        .commits(&Range::beyond(tip.id(), landed.id()))?
        .len())
}
