//! History read otherwise than jj last read it. jj's index keeps the parents
//! a commit had when jj first saw it, and git gives commits other parents
//! after that: by fetching what a shallow store lacked, by cutting history
//! short, by a replace ref. And a store put back from a backup lacks commits
//! that jj's own operations name.

use super::{commit_id, failed, OrFailed};
use crate::vcs::VcsError;
use gix::bstr::ByteSlice as _;
use jj_lib::default_index::DefaultIndexStore;
use jj_lib::object_id::ObjectId as _;
use jj_lib::repo::RepoLoader;
use pollster::FutureExt as _;
use std::path::Path;

const READ: &str = "read what changes the history";
/// Beside jj's index, so that a copy of the one is a copy of the other.
const INDEXED_WITH: &str = "rwv-history-indexed-with";

/// All that gives a commit other parents than it names.
fn altered_by(git: &gix::Repository) -> Result<Vec<u8>, VcsError> {
    let mut found = Vec::new();
    let shallow = git.shallow_file().or_failed(READ)?;
    for file in [shallow, git.common_dir().join("info").join("grafts")] {
        let text = match std::fs::read(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            read => read.or_failed(READ)?,
        };
        let mut lines: Vec<&[u8]> = text.lines().collect();
        lines.sort();
        found.extend(lines.join(&b'\n'));
        found.extend(b"\n\n");
    }
    let refs = git.references().or_failed(READ)?;
    for replaced in refs.prefixed("refs/replace/").or_failed(READ)? {
        let replaced = replaced.map_err(|e| failed(READ, format!("{e:#}")))?;
        let line = format!("{} {:?}\n", replaced.name().as_bstr(), replaced.target());
        found.extend(line.into_bytes());
    }
    Ok(found)
}

/// Have jj index the history again where git reads it otherwise than when jj
/// did, or where nothing says how jj read it. `home` holds jj's store.
pub(super) fn renew_index(git: &gix::Repository, home: &Path) -> Result<(), VcsError> {
    let store = home.join(".jj").join("repo");
    let note = store.join(INDEXED_WITH);
    let altered = altered_by(git)?;
    if std::fs::read(&note).is_ok_and(|with| with == altered) {
        return Ok(());
    }
    DefaultIndexStore::load(&store.join("index"))
        .reinit()
        .or_failed("index the history again")?;
    crate::durable_file::replace(&note, &altered).or_failed("index the history again")
}

/// Refuse a jj store whose latest operation names a commit git does not hold.
pub(super) fn refuse_commits_git_lacks(
    jj: &RepoLoader,
    git: &gix::Repository,
    home: &Path,
) -> Result<(), VcsError> {
    let what = "read jj's operations";
    let latest = jj.op_heads_store().get_op_heads().block_on();
    for operation in latest.or_failed(what)? {
        let operation = jj.load_operation(&operation).block_on().or_failed(what)?;
        let view = operation.view().block_on().or_failed(what)?;
        let lacks = view
            .heads()
            .iter()
            .filter(|head| *head != jj.store().root_commit_id())
            .map(|head| gix::ObjectId::from_bytes_or_panic(head.as_bytes()))
            .find(|head| !git.has_object(*head));
        if let Some(head) = lacks {
            let store = home.join(".jj");
            return Err(failed(
                format!("open jj's store in {}", home.display()),
                format!(
                    "it names commit {}, which the git repository does not hold, as after \
                     the repository alone was restored from a backup; remove {}, which holds \
                     jj's own log of operations and none of your files, and rwv makes it \
                     again from the repository",
                    commit_id(head).short(),
                    store.display()
                ),
            ));
        }
    }
    Ok(())
}
