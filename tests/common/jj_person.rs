//! Somebody who runs plain `jj` in one checkout, on the commits of another.

use super::jj_command::{self, commit_at, jj, jj_with_edits, jj_workspace};
use jj_lib::commit::Commit;
use jj_lib::ref_name::WorkspaceName;
use jj_lib::repo::{MutableRepo, Repo};
use std::path::Path;

/// How many things [`does`] tells apart.
pub const DOES: usize = 10;

fn files_of(repo: &dyn Repo, name: &WorkspaceName) -> Commit {
    let id = repo.view().get_wc_commit_id(name).unwrap();
    repo.store().get_commit(id).unwrap()
}

/// Run the command `what` in `home`, on the commit jj has of the files of
/// `other` or on `tip`, the commit its branch is on, and say what it was;
/// `None` where that cannot be done. What needs a text takes `text`, on the
/// first line of `file`.
pub fn does(
    what: usize,
    home: &Path,
    other: &Path,
    tip: Option<&str>,
    file: &str,
    text: &str,
) -> Option<String> {
    let mine = jj_workspace(home).workspace_name().to_owned();
    let theirs = jj_workspace(other).workspace_name().to_owned();
    let saves = || {
        let held = std::fs::read_to_string(home.join(file)).ok()?;
        let rest = held.split_once('\n').map_or("", |(_, rest)| rest);
        std::fs::write(home.join(file), format!("{text}\n{rest}")).unwrap();
        Some(())
    };
    let describe = |repo: &mut MutableRepo, commit: &Commit| {
        use pollster::FutureExt as _;
        let commit = repo.rewrite_commit(commit).block_on();
        let commit = commit.set_description(format!("{text}\n")).write();
        commit.block_on().unwrap();
    };
    let did = match what {
        0 | 1 => {
            use pollster::FutureExt as _;
            jj_with_edits(home, |repo| {
                let onto = files_of(repo, &theirs);
                repo.check_out(mine, &onto).block_on().unwrap();
            });
            "jj new, on its files".to_owned()
        }
        2..=4 => {
            saves()?;
            jj_with_edits(home, |repo| {
                let (from, into) = (files_of(repo, &mine), files_of(repo, &theirs));
                jj_command::squash(repo, &from, &into);
            });
            format!("saves {file}, jj squash into its files")
        }
        5 => {
            let tip = tip?;
            saves()?;
            jj_with_edits(home, |repo| {
                let (from, into) = (files_of(repo, &mine), commit_at(repo, tip));
                jj_command::squash(repo, &from, &into);
            });
            format!("saves {file}, jj squash into its branch")
        }
        6 => {
            jj(home, |repo| describe(repo, &files_of(repo, &theirs)));
            "jj describe, of its files".to_owned()
        }
        7 => {
            let tip = tip?;
            jj(home, |repo| describe(repo, &commit_at(repo, tip)));
            "jj describe, of its branch's commit".to_owned()
        }
        8 => {
            jj(home, |repo| {
                let files = files_of(repo, &theirs);
                repo.record_abandoned_commit(&files);
            });
            "jj abandon, of its files".to_owned()
        }
        _ => {
            let tip = tip?;
            jj(home, |repo| {
                let tip = commit_at(repo, tip);
                repo.record_abandoned_commit(&tip);
            });
            "jj abandon, of its branch's commit".to_owned()
        }
    };
    Some(did)
}
