//! Git's own state of a rebase, a merge or a cherry-pick that stopped. The refs it
//! has for that are files in one storage and in a table in another, so git says
//! which stand.

use super::untouched::text_of;
use super::{topology, view, GitVcs, LOCAL_BRANCH_NAMESPACE};
use crate::vcs::{CommitId, Forget, RawRefName, Stop, StoppedKind, VcsError};
use std::path::Path;

const REFS: [&str; 3] = ["REBASE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"];

pub(super) fn stop_in(dir: &Path) -> Result<Option<Stop>, VcsError> {
    let own = topology::of(dir)?.git_dir.clone();
    let text = |name: &str| -> Result<Option<String>, VcsError> {
        let text = text_of(&own.join(name))?;
        Ok(text.map(|text| text.trim().to_owned()))
    };
    let commit = |name: &str| -> Result<Option<CommitId>, VcsError> {
        let text = text(name)?;
        Ok(text.and_then(|text| CommitId::parse(&text).ok()))
    };
    let [rebased, picked, reverted] = commits_of(dir, REFS)?;
    for folder in ["rebase-merge", "rebase-apply"] {
        if own.join(folder).join("applying").exists() {
            return Ok(Some(Stop::Other("am".to_owned())));
        }
        if own.join(folder).is_dir() {
            let branch = text(&format!("{folder}/head-name"))?;
            let branch = branch.and_then(|name| {
                let name = name.strip_prefix(LOCAL_BRANCH_NAMESPACE)?;
                Some(RawRefName::new(name))
            });
            return Ok(Some(Stop::Rebase {
                branch,
                began: commit(&format!("{folder}/orig-head"))?,
                onto: commit(&format!("{folder}/onto"))?,
                at: rebased,
            }));
        }
    }
    if let Some(with) = text("MERGE_HEAD")? {
        let with = with.lines().filter_map(|line| CommitId::parse(line).ok());
        let with = with.collect();
        return Ok(Some(Stop::Merge { with }));
    }
    let sequenced = view::sequenced(&own);
    if reverted.is_some() || sequenced == Some(StoppedKind::Undo) {
        return Ok(Some(Stop::Other("revert".to_owned())));
    }
    if picked.is_some() || sequenced == Some(StoppedKind::Copy) {
        let began = commit("sequencer/head")?;
        return Ok(Some(Stop::Pick { began, at: picked }));
    }
    let bisects = own.join("BISECT_LOG").exists();
    Ok(bisects.then(|| Stop::Other("bisect".to_owned())))
}

/// What each of `refs`, which are a checkout's own, names.
fn commits_of<const N: usize>(
    dir: &Path,
    refs: [&str; N],
) -> Result<[Option<CommitId>; N], VcsError> {
    let args = ["cat-file", "--batch-check=%(objectname)"];
    let told = GitVcs::run_with_stdin(args, dir, (refs.join("\n") + "\n").as_bytes())?;
    let mut told = told.lines().map(|line| CommitId::parse(line).ok());
    Ok(refs.map(|_| told.next().flatten()))
}

/// Each leaves the files and the index alone, needs no lock on that, and does nothing
/// where it's done already.
pub(super) fn forget(dir: &Path, part: Forget) -> Result<(), VcsError> {
    let args: &[&str] = match part {
        Forget::Picked => &["cherry-pick", "--quit"],
        Forget::RebaseHead => &["update-ref", "-d", "REBASE_HEAD"],
        Forget::Rebase => &["rebase", "--quit"],
    };
    GitVcs::run_bytes_in(args, dir, &[], &[]).map(drop)
}

/// Have git keep, where a person has it do so, how the conflicts in the files were
/// answered. It may write an answer that it knows into a file.
pub(super) fn note_answers(dir: &Path) -> Result<(), VcsError> {
    let args = ["-c", "rerere.autoupdate=false", "rerere"];
    GitVcs::run_bytes_in(&args, dir, &[], &[]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writer::on_disk::sample::{git, Weave};
    use crate::writer::stopped::tests::{git_ends, Op, Stopped};

    fn each(test: impl Fn(&Weave, &Stopped)) {
        for storage in crate::git::ref_storages() {
            for is_linked in [false, true] {
                let dir = crate::tempdir().unwrap();
                let weave = Weave::make(&dir.path().join("weave"), storage);
                let stage = Stopped::of(&weave, is_linked);
                stage.branches();
                test(&weave, &stage);
            }
        }
    }

    #[test]
    fn what_git_has_stopped_is_read_with_what_it_began_at_whatever_the_refs_are_kept_in() {
        each(|weave, stage| {
            let commit = |name: &str| Some(stage.commit(name));
            assert_eq!(stage.stop(weave), None);
            let expected = |op| match op {
                Op::Rebase => Stop::Rebase {
                    branch: Some(RawRefName::new("own")),
                    began: commit("first-tip"),
                    onto: commit("target"),
                    at: commit("first-tip~1"),
                },
                Op::Merge => Stop::Merge {
                    with: vec![stage.commit("target")],
                },
                Op::Pick => Stop::Pick {
                    began: None,
                    at: commit("target~1"),
                },
                Op::Picks => Stop::Pick {
                    began: commit("first-tip"),
                    at: commit("target~1"),
                },
            };
            for op in Op::ALL {
                stage.stops(op);
                let stop = stage.stop(weave).unwrap();
                assert_eq!(stop, expected(op));
                for part in stop.forget() {
                    let stands = stage.stop(weave).unwrap();
                    assert!(stands.is_of(&stop), "{stands:?} of {stop:?}");
                    forget(&stage.at.0, *part).unwrap();
                }
                assert_eq!(stage.stop(weave), None, "{op:?}");
                git(&stage.at.0, &["reset", "-q", "--hard"]);
                git(&stage.at.0, &["checkout", "-q", "-B", "own", "first-tip"]);
            }
        });
    }

    #[test]
    fn a_stop_of_a_persons_own_is_named_as_they_end_it() {
        each(|weave, stage| {
            let at = &stage.at.0;
            assert!(!git_ends(at, &["revert", "--no-edit", "target~1"]));
            assert_eq!(stage.stop(weave), Some(Stop::Other("revert".to_owned())));
            git(at, &["revert", "--abort"]);
            git(at, &["bisect", "start"]);
            assert_eq!(stage.stop(weave), Some(Stop::Other("bisect".to_owned())));
            git(at, &["bisect", "reset"]);
            let patch = git(at, &["format-patch", "-1", "--stdout", "target~1"]);
            std::fs::write(weave.dir.join("patch"), patch + "\n").unwrap();
            assert!(!git_ends(
                at,
                &["am", weave.dir.join("patch").to_str().unwrap()]
            ));
            assert_eq!(stage.stop(weave), Some(Stop::Other("am".to_owned())));
        });
    }
}
