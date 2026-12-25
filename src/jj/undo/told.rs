//! What an undo does, as a person reads it.

use super::plan::{EditsLeft, Plan};
use super::Slot;
use crate::jj::present::head::HEADS;
use crate::jj::present::status;
use crate::jj::revert::{Moved, REMOTES};
use crate::oplog::entry::Entry;
use crate::state_file::StateFile;
use crate::workspace::{enclosing_weaves, rwv_line, WeaveSearch};
use std::collections::{BTreeMap, BTreeSet};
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

/// What stands at `root` beside the checkouts below it that `leaving` holds and
/// rwv's marker.
fn others_at(root: &Path, leaving: &[Slot]) -> Vec<String> {
    let of_a_checkout = |name: &str| {
        let mut here = leaving.iter().filter(|s| root_of(&s.dir, &s.repo) == root);
        here.any(|s| s.repo.split('/').next() == Some(name))
    };
    let entries = std::fs::read_dir(root).into_iter().flatten().flatten();
    let names = entries.map(|entry| entry.file_name().to_string_lossy().into_owned());
    let marker = StateFile::WorkweaveMarker.file_name();
    let mut found: Vec<_> = names
        .filter(|name| name != marker && !of_a_checkout(name))
        .collect();
    found.sort();
    found
}

impl Plan {
    /// What each repo and file is brought to, one line each.
    pub(crate) fn lines(&self) -> anyhow::Result<Vec<String>> {
        let mut lines = Vec::new();
        for slot in &self.leaving {
            let ignored = match slot.is_there() {
                true => status::ignored_in(&slot.dir)?,
                false => None,
            };
            let ignored = ignored.map(|few| format!(", with what git ignores there: {few}"));
            let ignored = ignored.unwrap_or_default();
            lines.push(format!(
                "the checkout {} is removed{ignored}",
                slot.dir.display()
            ));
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
        Ok(lines)
    }

    /// The edits that are not put back, and what has them.
    pub(crate) fn edits_left(&self) -> Vec<String> {
        let line = |left: &EditsLeft| {
            let has_them = match &left.restore_point {
                Some(name) => {
                    let show = format!("restore-point show {} {name}", left.repo);
                    let show = rwv_line(&root_of(&left.dir, &left.repo), &show);
                    format!("Restore point {name} has them: `{show}`")
                }
                None => format!("Commit {} of {} has them", left.kept, left.repo),
            };
            format!(
                "the edits that {} held: it was made again since, and stays as it is. {has_them}",
                left.dir.display()
            )
        };
        self.edits_left.iter().map(line).collect()
    }

    /// What stays as it is, and what to do about it. `of`, the entry taken back,
    /// ran in a workspace which is not told of what it holds itself.
    pub(crate) fn left(&self, of: &Entry) -> Vec<String> {
        let workspace = Path::new(&of.who.workspace);
        let mut lines = self.edits_left();
        let comes: Vec<&str> = self.coming.iter().map(|slot| slot.repo.as_str()).collect();
        lines.extend(super::noted(of, &comes).into_iter().map(str::to_owned));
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
        let left = self.leaving.iter().map(|s| root_of(&s.dir, &s.repo));
        for root in left.collect::<BTreeSet<_>>() {
            let others = others_at(&root, &self.leaving);
            if !others.is_empty() {
                lines.push(format!(
                    "{} stands on with {} in it; it is to go before a workweave is made there again",
                    root.display(),
                    others.join(", ")
                ));
            }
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
