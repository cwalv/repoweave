//! A checkout that waits on a conflict as git has it: the ref that holds its
//! copies, what git shows of it, and what its user says back through git's
//! index.

use super::head::{self, RefMove};
use super::{index, merges, status};
use crate::git::shared::RwvRef;
use crate::jj::engine::{self, rwv_id, Session};
use crate::jj::write::Recording;
use crate::jj::{integrate, OrFailed};
use crate::vcs::{CommitId, EditKind, On, VcsError};
use jj_lib::commit::Commit;
use jj_lib::merge::Merge;
use jj_lib::merged_tree::MergedTree;
use jj_lib::merged_tree_builder::MergedTreeBuilder;
use jj_lib::repo_path::RepoPathBuf;
use pollster::FutureExt as _;

/// Keep `tip`, the last of the copies the checkout waits with, from git's gc;
/// `None` lets go of what is kept.
pub(in crate::jj) fn hold(session: &Session, tip: Option<&CommitId>) -> Result<RefMove, VcsError> {
    let checkout = session.name();
    let name = format!("{}{}", RwvRef::Waits.prefix(), checkout.as_str());
    Ok(RefMove {
        from: head::tip(&session.git, &name)?,
        to: tip.cloned(),
        name,
    })
}

/// What git's user has said of the conflict.
pub(in crate::jj) struct Said {
    /// The paths the index still calls unmerged.
    pub(in crate::jj) unresolved: Vec<String>,
    /// The tracked files that are not as the index has them.
    pub(in crate::jj) unstaged: Vec<String>,
    /// The paths the index has otherwise than HEAD.
    pub(in crate::jj) uncommitted: Vec<String>,
    /// What the index holds.
    pub(in crate::jj) content: MergedTree,
}

pub(in crate::jj) fn said(session: &Session) -> Result<Said, VcsError> {
    let git = &session.git;
    let on = head::on(git)?;
    let edits = status::edits(git, on.commit(), false)?;
    let is_unresolved = |kind: &EditKind| matches!(kind, EditKind::Unresolved(_));
    let mut unresolved = Vec::new();
    let mut unstaged = Vec::new();
    let mut uncommitted = Vec::new();
    for edit in edits.iter().filter(|e| e.kind != EditKind::Untracked) {
        if is_unresolved(&edit.kind) {
            unresolved.push(edit.path.clone());
            continue;
        }
        if edit.file {
            unstaged.push(edit.path.clone());
        }
        if edit.next_commit {
            uncommitted.push(edit.path.clone());
        }
    }
    let staged = index::staged(&index::open(git)?);
    let content = engine::tree_at(session, index::write_tree(git, &staged)?);
    Ok(Said {
        unresolved,
        unstaged,
        uncommitted,
        content,
    })
}

/// What git shows of a checkout that waits at a commit in conflict.
pub(in crate::jj) struct Shows {
    /// HEAD: the clean commit below it, never the commit itself, whose tree
    /// git would show as jj's own directories.
    pub(in crate::jj) on: On,
    /// The index.
    pub(in crate::jj) conflict: Option<merges::Stop>,
    /// Writes what a plain `git commit` proposes to say.
    pub(in crate::jj) message: Recording<'static>,
    /// What jj reads in the files while nobody has touched them.
    pub(in crate::jj) files: MergedTree,
    /// The paths whose file jj would take as it stands: one side's, whole, or a
    /// text whose markers jj does not read as its own.
    pub(in crate::jj) one_sided: Vec<(String, index::Version)>,
}

pub(in crate::jj) fn show(session: &Session, conflicted: &Commit) -> Result<Shows, VcsError> {
    const WHAT: &str = "show a conflict";
    let below = rwv_id(&conflicted.parent_ids()[0]);
    let message = conflicted.description().to_owned();
    let tree = conflicted.tree();
    let of = tree.labels();
    let labels = [
        of.get_add(0).unwrap_or("ours"),
        of.get_remove(0).unwrap_or("base"),
        of.get_add(1).unwrap_or("theirs"),
    ];
    let conflict = integrate::conflict_shown(session, &tree, labels)?;
    let left: Vec<_> = conflict.iter().flat_map(|stop| &stop.left).collect();
    let mut files = MergedTreeBuilder::new(conflicted.tree());
    for (path, left) in &left {
        let path = RepoPathBuf::from_internal_string(path.as_str()).or_failed(WHAT)?;
        let file = left.file.as_ref().and_then(engine::tree_value);
        let file = Merge::resolved(file);
        files.set_or_remove_merge(path, file).or_failed(WHAT)?;
    }
    Ok(Shows {
        on: On::Detached { at: below },
        files: files.write_tree().block_on().or_failed(WHAT)?,
        one_sided: left
            .iter()
            .map(|(path, left)| ((*path).clone(), left.file))
            .collect(),
        conflict,
        message: Box::new(move |session| {
            let at = session.git.git_dir().join("MERGE_MSG");
            std::fs::write(at, message).or_failed("write the message of a conflict")
        }),
    })
}

/// The lines a conflict left in `content` at `paths`, less those `below` has
/// there.
pub(in crate::jj) fn markers(
    session: &Session,
    below: &Commit,
    content: &MergedTree,
    paths: &[String],
) -> Result<Vec<(String, Vec<u32>)>, VcsError> {
    let git = &session.git;
    let entries = |tree: &MergedTree| match engine::tree_id(tree) {
        Some(id) => index::entries_of_tree(git, id),
        None => Ok(index::Entries::new()),
    };
    let (before, now) = (entries(&below.tree())?, entries(content)?);
    let found = status::markers_brought(git, &before, &now, paths)?;
    Ok(found.into_iter().collect())
}
