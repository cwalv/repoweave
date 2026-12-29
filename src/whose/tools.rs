//! What is asked of the files the integrations' tools write whole, before those
//! run and before a commit takes one in.

use super::change::{Change, PathAt, PathDeed, RootAt, Takes, Words};
use super::facts::{Facts, Folder, Standing, Written};
use super::parts::ProjectFiles;
use super::pins::doubts;
use super::readers::texts;
use super::{judge, said, weave, Hold, Kept, Persons, Verdict};
use crate::owned_state::own_texts_asked;
use crate::plan::snapshot::Asked;
use crate::plan::FileAt;
use crate::tree_path::TreePath;
use crate::vcs::{Vcs, VcsErrorKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Default)]
pub(crate) struct OfTools {
    pub(crate) go_in: BTreeSet<String>,
    /// Somebody changed it, or nobody can say.
    pub(crate) held: BTreeSet<String>,
}

/// What is asked of the files of the integrations' tools before those run.
#[derive(Debug, Default)]
pub(crate) struct BeforeTools {
    pub(crate) kept: Vec<Kept>,
    /// Somebody changed it, and it stays theirs however a tool goes on from it.
    pub(crate) changed: BTreeSet<String>,
    /// The integrations whose tools may not run, each with why.
    pub(crate) not_run: BTreeMap<String, String>,
}

/// [`before_tools`] for a plan that is made from it.
pub(crate) fn before_tools_asked(
    asked: &Asked,
    vcs: &dyn Vcs,
    files: &ProjectFiles<'_>,
    root: &Path,
) -> anyhow::Result<BeforeTools> {
    own_texts_asked(asked, &files.at().0)?;
    for path in files.by_tools().into_keys() {
        let file = PathAt::new(files.at(), TreePath::of_text(&path));
        let _ = asked.text(&FileAt::InCheckout(file));
    }
    match asked.lacks_any() {
        true => Ok(BeforeTools::default()),
        false => before_tools(vcs, files, root),
    }
}

pub(crate) fn before_tools(
    vcs: &dyn Vcs,
    files: &ProjectFiles<'_>,
    root: &Path,
) -> anyhow::Result<BeforeTools> {
    let mut before = BeforeTools::default();
    let by_tools = files.by_tools();
    let runs = |path: &str| by_tools.get(path).is_some_and(|of| files.installs(of));
    let Some(asked) = asked(vcs, files, root, &|_| PathDeed::ToolWrites)? else {
        for (path, integration) in by_tools.iter().filter(|(path, _)| runs(path)) {
            let of = Written::File(PathAt::new(files.at(), TreePath::of_text(path)));
            if files.stands(path) && !files.is_as_last_written(&of)? {
                let why = format!("{path} was changed, and there is no repository to keep that in");
                before.not_run.insert((*integration).to_owned(), why);
                before.changed.insert(path.clone());
            }
        }
        return Ok(before);
    };
    for (path, verdict) in asked.into_iter().filter(|(path, _)| runs(path)) {
        let why = match verdict {
            Verdict::Free | Verdict::Named(_) => continue,
            Verdict::Keep { kept, .. } => {
                let kept = in_the_file(kept);
                if !kept.is_empty() {
                    before.changed.insert(path);
                }
                before.kept.extend(kept);
                continue;
            }
            Verdict::Held { by, .. } => said::holds(&files.at().0, &by).join(", "),
            Verdict::Unknown(unknown) => format!(
                "nobody can say whether you changed {path}: {}",
                doubts(&unknown)
            ),
        };
        before.not_run.insert(by_tools[&path].to_owned(), why);
        before.changed.insert(path);
    }
    Ok(before)
}

/// A tool leaves what is staged as it is.
fn in_the_file(mut kept: Vec<Kept>) -> Vec<Kept> {
    kept.retain(|kept| !matches!(kept, Kept::Persons(Persons::StagedText(_))));
    kept
}

/// What goes into a restore point before what a tool wrote at the root takes the
/// place of `path`; `None` where that can't be kept, or nobody can say.
pub(crate) fn before_replacing(
    vcs: &dyn Vcs,
    files: &ProjectFiles<'_>,
    root: &Path,
    path: &str,
) -> anyhow::Result<Option<Vec<Kept>>> {
    let Some(asked) = asked(vcs, files, root, &|_| PathDeed::ToolWrites)? else {
        let of = Written::File(PathAt::new(files.at(), TreePath::of_text(path)));
        return Ok(files.is_as_last_written(&of)?.then(Vec::new));
    };
    let verdict = asked.into_iter().find(|(at, _)| at == path);
    Ok(verdict.and_then(|(_, verdict)| match verdict {
        Verdict::Free | Verdict::Named(_) => Some(Vec::new()),
        Verdict::Keep { kept, .. } => Some(in_the_file(kept)),
        Verdict::Held { .. } | Verdict::Unknown(_) => None,
    }))
}

/// `was_made` are those a tool that rwv ran in this run wrote.
pub(crate) fn of_tools(
    vcs: &dyn Vcs,
    files: &ProjectFiles<'_>,
    root: &Path,
    was_made: &dyn Fn(&str) -> bool,
) -> anyhow::Result<OfTools> {
    let into_commit = |path: &str| {
        let ran_in_this_run = was_made(path);
        PathDeed::IntoCommit(Takes::ToolOutput { ran_in_this_run })
    };
    let mut of_tools = OfTools::default();
    let asked = asked(vcs, files, root, &into_commit)?;
    for (path, verdict) in asked.into_iter().flatten() {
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

/// The verdict for each file the tools write; `None` where the project is no
/// repository.
fn asked(
    vcs: &dyn Vcs,
    files: &ProjectFiles<'_>,
    root: &Path,
    deed: &dyn Fn(&str) -> PathDeed,
) -> anyhow::Result<Option<Vec<(String, Verdict)>>> {
    let project = files.at();
    let opened = vcs.open(&project.0).map_err(|e| e.kind());
    if matches!(opened, Err(VcsErrorKind::NotACheckout)) {
        return Ok(None);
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
        let at = PathAt::new(project, TreePath::of_text(path));
        let of = Written::File(at.clone());
        facts.would_write.take(of.clone(), files.would_write(&of));
        facts.last_wrote.take(of.clone(), files.last_wrote(&of));
        let standing = match files.stands(path) {
            true => Standing::File,
            false => Standing::Nothing,
        };
        facts.standing.take(at.clone(), anyhow::Ok(standing));
        changes.push(Change::Path(at, deed(path)));
    }
    let verdicts = judge(&facts, &changes, &Words::default());
    Ok(Some(paths.into_iter().zip(verdicts).collect()))
}
