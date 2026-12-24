//! What an undo does, as a person reads it.

use super::plan::Plan;
use crate::jj::present::head::HEADS;
use crate::jj::revert::{Moved, REMOTES};
use crate::workspace::{enclosing_weaves, rwv_line, WeaveSearch};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn count(n: usize) -> String {
    match n {
        1 => "1 commit".to_owned(),
        n => format!("{n} commits"),
    }
}

fn moved(m: &Moved) -> String {
    let name = m.name.strip_prefix(HEADS).unwrap_or(&m.name);
    let (from, to) = match (&m.from, &m.to) {
        (Some(from), Some(to)) => (from.short(), to.short()),
        (Some(from), None) => return format!("{name} is deleted, from {}", from.short()),
        (None, Some(to)) => return format!("{name} is made again, at {}", to.short()),
        (None, None) => return name.to_owned(),
    };
    let mut parts = Vec::new();
    if !m.out.is_empty() {
        parts.push(format!("{} off it", count(m.out.len())));
    }
    if !m.back.is_empty() {
        parts.push(format!("{} back on it", count(m.back.len())));
    }
    if !m.carries.is_empty() {
        parts.push(format!(
            "{} made since carried along, as copies",
            count(m.carries.len())
        ));
    }
    format!("{name}: {from} -> {to} ({})", parts.join(", "))
}

fn weave_of(dir: &Path) -> PathBuf {
    let weave = enclosing_weaves(dir, WeaveSearch::AbovePath).next();
    weave.unwrap_or(dir).to_path_buf()
}

/// The workweave that `slot`, `below` its root, is or was in.
fn root_of(dir: &Path, below: &str) -> PathBuf {
    let depth = Path::new(below).components().count();
    dir.ancestors().nth(depth).unwrap_or(dir).to_path_buf()
}

impl Plan {
    /// What each repo and file is brought to, one line each.
    pub(crate) fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for slot in &self.leaving {
            lines.push(format!("the checkout {} is removed", slot.dir.display()));
        }
        for repo in &self.repos {
            let changes = &repo.changes;
            lines.push(format!("{}:", repo.name));
            lines.extend(changes.moved.iter().map(|m| format!("  {}", moved(m))));
            for made in &changes.made_between {
                lines.push(format!(
                    "  {}: made by hand at its stop and kept in restore point {}: {} ({}); \
                     this brings them back as a branch: {}",
                    made.of,
                    made.point,
                    made.shown.join(", "),
                    count(made.shown.len()),
                    made.branch_command
                ));
            }
            for branch in &changes.records {
                lines.push(format!("  the record of {branch} is put back"));
            }
            for dir in &changes.brought {
                lines.push(format!("  the files in {} follow", dir.display()));
            }
        }
        for slot in &self.coming {
            let on = match slot.on.branch() {
                Some(branch) => format!("on {branch}"),
                None => "on no branch".to_owned(),
            };
            let edits = match slot.held {
                Some(_) => ", with the edits it held",
                None => "",
            };
            let dir = slot.dir.display();
            lines.push(format!("the checkout {dir} is made again, {on}{edits}"));
        }
        for file in self.files.iter().filter(|file| !file.is_rwvs_own()) {
            lines.push(format!("{} is put back", file.path.display()));
        }
        if self.files.iter().any(super::FileGoes::is_rwvs_own) {
            lines.push("what rwv keeps of these workspaces is put back".to_owned());
        }
        lines
    }

    /// What stays as it is, and what to do about it. The entry ran in
    /// `workspace`, which is not told of what it holds itself.
    pub(crate) fn left(&self, workspace: &Path) -> Vec<String> {
        let mut lines = Vec::new();
        let mut holding: BTreeMap<PathBuf, usize> = BTreeMap::new();
        for repo in &self.repos {
            let changes = &repo.changes;
            for m in &changes.moved {
                let name = m.name.strip_prefix(HEADS).unwrap_or(&m.name);
                for (remote, commits) in &m.behind {
                    let remote = remote.strip_prefix(REMOTES).unwrap_or(remote);
                    lines.push(format!(
                        "{name} of {} is behind {remote} again, as before: {} had come from there, \
                         and {remote} keeps them",
                        repo.name,
                        count(*commits)
                    ));
                }
            }
            for held in &changes.still_held {
                *holding.entry(weave_of(&held.dir)).or_default() += held.commits.len();
            }
            for held in &changes.still_on {
                lines.push(format!(
                    "branch {} of {} holds {} of what is taken off, and keeps them: its next landing \
                     brings them back",
                    held.branch,
                    repo.name,
                    count(held.commits.len())
                ));
            }
            for dropped in &changes.edits_dropped {
                lines.push(format!(
                    "edits that this moved along stand no more in {}, and are not put back: {}. \
                     Commit {} of {} has them as they were before it",
                    dropped.dir.display(),
                    dropped.paths.join(", "),
                    dropped.kept.short(),
                    repo.name
                ));
            }
            for branch in &changes.records_left {
                lines.push(format!(
                    "the record of {branch} stays as it is now: before, it was in conflict"
                ));
            }
        }
        holding.retain(|weave, _| weave != workspace);
        for (weave, commits) in holding {
            lines.push(format!(
                "{} holds {} of what is taken off, and keeps them: its next landing brings them \
                 back",
                weave.display(),
                count(commits)
            ));
        }
        if self
            .repos
            .iter()
            .any(|repo| !repo.changes.brought.is_empty())
        {
            lines.push(
                "files that integrations generated stay as they are; `rwv materialize` brings them \
                 up to date"
                    .to_owned(),
            );
        }
        let mut roots: Vec<PathBuf> = Vec::new();
        for slot in &self.coming {
            let root = root_of(&slot.dir, &slot.repo);
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
        for root in roots {
            lines.push(format!(
                "ignored files that stood in {root}, and other files at its root, are gone; `{line}` \
                 makes again those rwv writes there",
                root = root.display(),
                line = rwv_line(&root, "materialize"),
            ));
        }
        lines
    }
}
