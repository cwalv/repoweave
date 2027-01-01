use crate::manifest::{ProjectName, WorkweaveId};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The part of a weave a scan reads: what decides which checkouts, registries
/// and records are opened, as distinct from what the report prints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reach {
    /// Every project, the primary and every workweave.
    Weave,
    /// One project in the primary. Each workweave of it is judged from the
    /// primary's registry, the workweave's marker and its checkout links; the
    /// contents of its checkouts are read only by a `Weave` reach, or by the
    /// workweave's own `Seat`.
    Project(ProjectName),
    /// One project in one workweave; the primary and the other workweaves are
    /// read only where a check's contract judges the seat against them.
    Seat { project: ProjectName, dir: PathBuf },
}

impl Reach {
    pub fn projects(&self, primary: &Path) -> Vec<ProjectName> {
        let all = crate::workspace::discover_projects(primary);
        match self {
            Reach::Weave => all,
            Reach::Project(project) | Reach::Seat { project, .. } => {
                all.into_iter().filter(|name| name == project).collect()
            }
        }
    }

    pub fn includes_project(&self, project: &ProjectName) -> bool {
        match self {
            Reach::Weave => true,
            Reach::Project(only) | Reach::Seat { project: only, .. } => only == project,
        }
    }

    pub fn includes_primary(&self) -> bool {
        !matches!(self, Reach::Seat { .. })
    }

    pub fn reads_workweave_checkouts(&self) -> bool {
        !matches!(self, Reach::Project(_))
    }

    pub fn workweaves(
        &self,
        views: &crate::views::Views,
        primary: &Path,
    ) -> Vec<(WorkweaveId, PathBuf)> {
        let listed =
            crate::workweave::list_workweave_dirs_of(views, primary, &self.projects(primary));
        match self {
            Reach::Weave | Reach::Project(_) => listed,
            Reach::Seat { dir, .. } => {
                let seat = crate::path_spelling::CanonicalPath::of(dir);
                listed
                    .into_iter()
                    .filter(|(_, listed)| crate::path_spelling::CanonicalPath::of(listed) == seat)
                    .collect()
            }
        }
    }

    /// Every workspace whose own files this reads, whether a folder is there or not.
    pub fn workspaces(&self, views: &crate::views::Views, primary: &Path) -> BTreeSet<PathBuf> {
        self.projects(primary)
            .iter()
            .flat_map(|project| self.workspaces_of(views, primary, project))
            .filter(|workspace| workspace == primary || self.reads_workweave_checkouts())
            .chain(self.includes_primary().then(|| primary.to_path_buf()))
            .collect()
    }

    pub fn workspaces_of(
        &self,
        views: &crate::views::Views,
        primary: &Path,
        project: &ProjectName,
    ) -> Vec<PathBuf> {
        if !self.includes_project(project) {
            return Vec::new();
        }
        match self {
            Reach::Seat { dir, .. } => vec![dir.clone()],
            Reach::Weave | Reach::Project(_) => std::iter::once(primary.to_path_buf())
                .chain(crate::workweave::linked_workspace_roots(
                    views, primary, project,
                ))
                .collect(),
        }
    }
}
