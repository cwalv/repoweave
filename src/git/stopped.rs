//! Git's own state of a rebase, a merge or a cherry-pick that stopped. The refs it
//! has for that are files in one storage and in a table in another, so git says
//! which stand.

use super::untouched::{answered, text_of};
use super::{topology, view, GitVcs, Kept, LOCAL_BRANCH_NAMESPACE};
use crate::tree_path::TreePath;
use crate::vcs::{
    CommitId, Forget, Kind, Looks, Midst, RawRefName, Start, Stop, StoppedKind, VcsError, Work,
};
use crate::whose::change::StoreAt;
use std::collections::BTreeSet;
use std::path::Path;

const REFS: [&str; 3] = ["REBASE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD"];

fn stop_in(dir: &Path) -> Result<Option<Stop>, VcsError> {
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
    let stop = |kind| Stop {
        kind,
        branch: None,
        began: None,
        onto: None,
        at: Vec::new(),
    };
    let other = |name: &str| Ok(Some(stop(Kind::Other(name.to_owned()))));
    for folder in ["rebase-merge", "rebase-apply"] {
        if own.join(folder).join("applying").exists() {
            return other("am");
        }
        if own.join(folder).is_dir() {
            let branch = text(&format!("{folder}/head-name"))?;
            let branch = branch.and_then(|name| {
                let name = name.strip_prefix(LOCAL_BRANCH_NAMESPACE)?;
                Some(RawRefName::new(name))
            });
            return Ok(Some(Stop {
                branch,
                began: commit(&format!("{folder}/orig-head"))?,
                onto: commit(&format!("{folder}/onto"))?,
                at: rebased.into_iter().collect(),
                ..stop(Kind::Rebase)
            }));
        }
    }
    if let Some(with) = text("MERGE_HEAD")? {
        let with = with.lines().filter_map(|line| CommitId::parse(line).ok());
        return Ok(Some(Stop {
            at: with.collect(),
            ..stop(Kind::Merge)
        }));
    }
    let sequenced = view::sequenced(&own);
    if reverted.is_some() || sequenced == Some(StoppedKind::Undo) {
        return other("revert");
    }
    if picked.is_some() || sequenced == Some(StoppedKind::Copy) {
        return Ok(Some(Stop {
            began: commit("sequencer/head")?,
            at: picked.into_iter().collect(),
            ..stop(Kind::Pick)
        }));
    }
    match own.join("BISECT_LOG").exists() {
        true => other("bisect"),
        false => Ok(None),
    }
}

pub(super) fn midst(dir: &Path, looks: &Looks) -> Result<Midst, VcsError> {
    let untracked = match &looks.untracked {
        Some(among) if among.is_empty() => "--untracked-files=no",
        _ => "--untracked-files=all",
    };
    let args = [
        "status",
        "--porcelain=v2",
        "--branch",
        "-z",
        "--no-renames",
        untracked,
        "--ignore-submodules=dirty",
    ];
    let mut midst = Midst {
        store: StoreAt(topology::of(dir)?.common_dir.clone()),
        on: None,
        at: None,
        stop: stop_in(dir)?,
        unresolved: BTreeSet::new(),
        staged: BTreeSet::new(),
        edited: BTreeSet::new(),
        untracked: BTreeSet::new(),
    };
    let looks_at = |among: &Option<BTreeSet<TreePath>>, path: &TreePath| {
        among.as_ref().is_none_or(|among| among.contains(path))
    };
    for told in answered(&args, dir)?.split(|byte| *byte == 0) {
        let text = String::from_utf8_lossy(told);
        if let Some(at) = text.strip_prefix("# branch.oid ") {
            midst.at = CommitId::parse(at).ok();
        } else if let Some(on) = text.strip_prefix("# branch.head ") {
            midst.on = (on != "(detached)").then(|| RawRefName::new(on));
        } else if let [kind @ (b'1' | b'u' | b'?'), b' ', ..] = told {
            let fields = match kind {
                b'1' => 8,
                b'u' => 10,
                _ => 1,
            };
            let path = told.splitn(fields + 1, |byte| *byte == b' ').last();
            let path = TreePath::of_bytes(path.unwrap_or_default());
            match (kind, told.get(2), told.get(3)) {
                (b'u', ..) => drop(midst.unresolved.insert(path)),
                (b'?', ..) if looks_at(&looks.untracked, &path) => {
                    midst.untracked.insert(path);
                }
                (b'1', staged, edited) => {
                    if edited != Some(&b'.') && looks_at(&looks.edited, &path) {
                        midst.edited.insert(path.clone());
                    }
                    if staged != Some(&b'.') {
                        midst.staged.insert(path);
                    }
                }
                _ => {}
            }
        }
    }
    Ok(midst)
}

/// Run it as a person would, but for what a setting of theirs would make of it, and
/// with no editor. Where it stopped or never began git fails alike.
pub(super) fn start(it: &Start) -> Result<(), VcsError> {
    let mut args = super::derived_content_git_args(Some(Kept::Ours));
    let mut add = |more: &[&str]| args.extend(more.iter().map(|arg| (*arg).to_owned()));
    match &it.does {
        Work::Rebase { onto, base } => {
            add(&["rebase", "--no-keep-empty", "--empty=drop"]);
            add(&["--onto", onto.as_str(), base.as_str()]);
        }
        Work::Merge { with, message } => {
            add(&["merge", "--no-ff", "--no-edit", "--no-autostash"]);
            add(&["--commit", "--no-squash", "-m", message, with.as_str()]);
        }
        Work::Pick { commits } => {
            add(&["cherry-pick", "-x", "--allow-empty-message"]);
            add(&commits.iter().map(CommitId::as_str).collect::<Vec<_>>());
        }
    }
    let mut git = super::git_command();
    git.args(&args).current_dir(&it.at.0);
    let ran = git.env("GIT_EDITOR", "true").output();
    let ran = ran.map_err(|e| VcsError::io(format!("failed to spawn git {args:?}"), e))?;
    match ran.status.success() {
        true => Ok(()),
        false => {
            let said = String::from_utf8_lossy(&ran.stderr);
            Err(VcsError::command_failed(args, &it.at.0, said))
        }
    }
}

/// Whether a branch that began as `it` says and is at `tip` has all that it was to take
/// in.
pub(super) fn has_taken_in(it: &Start, tip: &CommitId) -> Result<bool, VcsError> {
    let dir = &it.store.0;
    let has = |of: &CommitId| {
        let missing = format!("{tip}..{of}");
        let missing = answered(&["rev-list", "-n1", &missing], dir)?;
        Ok(missing.is_empty())
    };
    match &it.does {
        Work::Rebase { onto: with, .. } | Work::Merge { with, .. } => has(with),
        Work::Pick { commits } => {
            let made = format!("{}..{tip}", it.from);
            let made = answered(&["rev-list", "--first-parent", &made], dir)?;
            let made = made.iter().filter(|byte| **byte == b'\n').count();
            Ok(has(&it.from)? && made == commits.len())
        }
    }
}

/// The commits that what is stopped in the checkout with the git directory `own` is to
/// bring in, which may be on no branch.
pub(super) fn brings_in(own: &Path) -> Result<Vec<CommitId>, VcsError> {
    let merged = text_of(&own.join("MERGE_HEAD"))?.unwrap_or_default();
    let merged = merged.lines().filter_map(|line| CommitId::parse(line).ok());
    let taken = commits_of(own, ["CHERRY_PICK_HEAD", "REVERT_HEAD"])?;
    Ok(merged.chain(taken.into_iter().flatten()).collect())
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

#[cfg(unix)]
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
            assert_eq!(stage.stop(weave), None);
            let expected = |op| {
                let (kind, began, at) = match op {
                    Op::Rebase => (Kind::Rebase, "first-tip", "first-tip~1"),
                    Op::Merge => (Kind::Merge, "", "target"),
                    Op::Pick => (Kind::Pick, "", "target~1"),
                    Op::Picks => (Kind::Pick, "first-tip", "target~1"),
                };
                Stop {
                    branch: (op == Op::Rebase).then(|| RawRefName::new("own")),
                    began: (!began.is_empty()).then(|| stage.commit(began)),
                    onto: (op == Op::Rebase).then(|| stage.commit("target")),
                    at: vec![stage.commit(at)],
                    kind,
                }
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
            let kind = || stage.stop(weave).map(|stop| stop.kind);
            assert!(!git_ends(at, &["revert", "--no-edit", "target~1"]));
            assert_eq!(kind(), Some(Kind::Other("revert".to_owned())));
            git(at, &["revert", "--abort"]);
            git(at, &["bisect", "start"]);
            assert_eq!(kind(), Some(Kind::Other("bisect".to_owned())));
            git(at, &["bisect", "reset"]);
            let patch = git(at, &["format-patch", "-1", "--stdout", "target~1"]);
            std::fs::write(weave.dir.join("patch"), patch + "\n").unwrap();
            assert!(!git_ends(
                at,
                &["am", weave.dir.join("patch").to_str().unwrap()]
            ));
            assert_eq!(kind(), Some(Kind::Other("am".to_owned())));
        });
    }
}
