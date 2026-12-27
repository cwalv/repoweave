//! Which files the integrations' tools write whole may go into a commit.

use super::change::{Change, PathAt, PathDeed, RootAt, Takes, Words};
use super::facts::{Facts, Folder, Written};
use super::parts::ProjectFiles;
use super::readers::texts;
use super::{judge, weave, Hold, Verdict};
use crate::vcs::{Vcs, VcsErrorKind};
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Default)]
pub(crate) struct OfTools {
    pub(crate) go_in: BTreeSet<String>,
    /// Somebody changed it, or nobody can say.
    pub(crate) held: BTreeSet<String>,
}

/// `was_made` are those a tool that rwv ran in this run wrote.
pub(crate) fn of_tools(
    vcs: &dyn Vcs,
    files: &ProjectFiles<'_>,
    root: &Path,
    was_made: &dyn Fn(&str) -> bool,
) -> anyhow::Result<OfTools> {
    let project = files.at();
    let opened = vcs.open(&project.0).map_err(|e| e.kind());
    if matches!(opened, Err(VcsErrorKind::NotACheckout)) {
        return Ok(OfTools::default());
    }
    let folder = Folder(project.0.clone());
    let mut facts = Facts::default();
    let leads = weave::leads(&folder, &RootAt(root.to_path_buf()));
    facts.leads.take(folder, leads);
    let read = texts(vcs, project, None, &BTreeSet::new(), Some(files));
    facts.texts.take(project.clone(), read);
    let paths: Vec<String> = files.by_tools().into_keys().collect();
    let mut changes = Vec::new();
    for path in &paths {
        let at = PathAt::new(project, path);
        let of = Written::File(at.clone());
        facts.would_write.take(of.clone(), files.would_write(&of));
        facts.last_wrote.take(of.clone(), files.last_wrote(&of));
        let ran_in_this_run = was_made(path);
        let takes = Takes::ToolOutput { ran_in_this_run };
        changes.push(Change::Path(at, PathDeed::IntoCommit(takes)));
    }
    let mut of_tools = OfTools::default();
    let verdicts = judge(&facts, &changes, &Words::default());
    for (path, verdict) in paths.into_iter().zip(verdicts) {
        let is_ignored = |by: &Vec<Hold>| by.iter().all(|by| matches!(by, Hold::Ignored(_)));
        match verdict {
            Verdict::Held { by, .. } if is_ignored(&by) => {}
            Verdict::Held { .. } | Verdict::Unknown(_) => {
                of_tools.held.insert(path);
            }
            _ => {
                of_tools.go_in.insert(path);
            }
        }
    }
    Ok(of_tools)
}
