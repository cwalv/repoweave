//! Restore points, as git keeps them: one ref per restore point under [`RwvRef::Restore point`],
//! named for the branch it backs up and an id.
//!
//! The id is the abbreviated id of the backed-up tip, behind the mark when
//! there is one, so backing up the same tip twice names one ref. A tip whose
//! abbreviation another commit already holds takes a longer one.

use super::{GitVcs, RwvRef};
use crate::vcs::{
    Backup, BackupName, BackupSource, CommitId, CommitSummary, RemoteTracking, ResolvedRevisionId,
    RestorePointMark, VcsError,
};
use std::collections::BTreeSet;
use std::path::Path;

const REMOTE_TRACKING_ROOT: &str = "refs/remotes/";
const ID_WIDTH: usize = 12;
const DETACHED_HEAD: &str = "HEAD";
const REBASED_PREFIX: &str = "rebased-";
const SUPERSEDED_PREFIX: &str = "superseded-";
const SET_ASIDE_PREFIX: &str = "set-aside-";
const SET_ASIDE_TAKEN_BACK_PREFIX: &str = "set-aside-taken-back-";
const CARRY_PREFIX: &str = "carry-";
const KEPT_BEFORE_RESTORE_PREFIX: &str = "kept-before-restore-";
const GENERATED_PREFIX: &str = "generated-";
const ABORTED_SLOT: &str = "aborted";
const ABORTED_WORKING_COPY_SLOT: &str = "aborted-working-copy";

fn source_component(source: &BackupSource) -> &str {
    match source {
        BackupSource::Branch(name) => name.as_str(),
        BackupSource::DetachedHead => DETACHED_HEAD,
    }
}

fn id_text(mark: Option<RestorePointMark>, hex: &str) -> String {
    match mark {
        None => hex.to_owned(),
        Some(RestorePointMark::Rebased) => format!("{REBASED_PREFIX}{hex}"),
        Some(RestorePointMark::Superseded) => format!("{SUPERSEDED_PREFIX}{hex}"),
        Some(RestorePointMark::SetAside) => format!("{SET_ASIDE_PREFIX}{hex}"),
        Some(RestorePointMark::SetAsideTakenBack) => format!("{SET_ASIDE_TAKEN_BACK_PREFIX}{hex}"),
        Some(RestorePointMark::Carry) => format!("{CARRY_PREFIX}{hex}"),
        Some(RestorePointMark::KeptBeforeRestore) => format!("{KEPT_BEFORE_RESTORE_PREFIX}{hex}"),
        Some(RestorePointMark::Generated) => format!("{GENERATED_PREFIX}{hex}"),
        Some(RestorePointMark::Aborted) => ABORTED_SLOT.to_owned(),
        Some(RestorePointMark::AbortedWorkingCopy) => ABORTED_WORKING_COPY_SLOT.to_owned(),
    }
}

/// The names a restore point of `tip` may have, of which it takes the first that
/// is free or names `tip` already.
pub(crate) fn names_for<'a>(
    source: &'a BackupSource,
    tip: &'a CommitId,
    mark: Option<RestorePointMark>,
) -> impl Iterator<Item = BackupName> + 'a {
    let (source, full) = (source_component(source), tip.as_str());
    (ID_WIDTH..=full.len())
        .map(move |width| BackupName::new(format!("{source}/{}", id_text(mark, &full[..width]))))
}

fn slot(mark: Option<RestorePointMark>) -> bool {
    matches!(
        mark,
        Some(RestorePointMark::Aborted | RestorePointMark::AbortedWorkingCopy)
    )
}

/// The mark a restore point's name carries.
pub(super) fn mark_of_name(name: &BackupName) -> Option<RestorePointMark> {
    let (_, id) = name
        .as_str()
        .rsplit_once('/')
        .unwrap_or(("", name.as_str()));
    mark_of(id)
}

fn mark_of(id: &str) -> Option<RestorePointMark> {
    if id == ABORTED_SLOT {
        Some(RestorePointMark::Aborted)
    } else if id == ABORTED_WORKING_COPY_SLOT {
        Some(RestorePointMark::AbortedWorkingCopy)
    } else if id.starts_with(REBASED_PREFIX) {
        Some(RestorePointMark::Rebased)
    } else if id.starts_with(SUPERSEDED_PREFIX) {
        Some(RestorePointMark::Superseded)
    } else if id.starts_with(SET_ASIDE_TAKEN_BACK_PREFIX) {
        Some(RestorePointMark::SetAsideTakenBack)
    } else if id.starts_with(SET_ASIDE_PREFIX) {
        Some(RestorePointMark::SetAside)
    } else if id.starts_with(CARRY_PREFIX) {
        Some(RestorePointMark::Carry)
    } else if id.starts_with(KEPT_BEFORE_RESTORE_PREFIX) {
        Some(RestorePointMark::KeptBeforeRestore)
    } else if id.starts_with(GENERATED_PREFIX) {
        Some(RestorePointMark::Generated)
    } else {
        None
    }
}

/// The name a set-aside backup `name` takes once every edit it holds is
/// taken back; `None` for a backup that is no set-aside.
pub(super) fn taken_back_name(name: &BackupName) -> Option<BackupName> {
    if mark_of_name(name) != Some(RestorePointMark::SetAside) {
        return None;
    }
    let (source, id) = name.as_str().rsplit_once('/')?;
    let hex = id.strip_prefix(SET_ASIDE_PREFIX)?;
    Some(BackupName::new(format!(
        "{source}/{}",
        id_text(Some(RestorePointMark::SetAsideTakenBack), hex)
    )))
}

pub(super) fn backup_ref(name: &BackupName) -> String {
    format!("{}/{name}", RwvRef::Backup.namespace())
}

fn failed(args: &[&str], repo: &Path, stderr: String) -> VcsError {
    VcsError::command_failed(args.iter().map(|a| (*a).to_owned()).collect(), repo, stderr)
}

/// A restore point a marker or checkout record names: its name, and the commit
/// its ref held when it was taken, so a lost ref can be made again.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::git) struct BackupRef {
    pub(in crate::git) name: String,
    pub(in crate::git) commit: String,
}

impl BackupRef {
    pub(in crate::git) fn of(backup: &Backup) -> Self {
        Self {
            name: backup.name.as_str().to_owned(),
            commit: backup.tip.id().as_str().to_owned(),
        }
    }
}

impl GitVcs {
    pub(super) fn ref_tip(
        repo: &Path,
        refname: &str,
    ) -> Result<Option<ResolvedRevisionId>, VcsError> {
        let spec = format!("{refname}^{{commit}}");
        match Self::run_trimmed(["rev-parse", "--verify", "--quiet", &spec], repo) {
            Ok(out) => Ok(ResolvedRevisionId::from_rev_parse_output(&out)),
            Err(VcsError::Failed { ran: true, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn write_backup_ref(
        repo: &Path,
        source: &BackupSource,
        tip: &ResolvedRevisionId,
        mark: Option<RestorePointMark>,
    ) -> Result<Backup, VcsError> {
        let repo = Self::work_dir_for_store(repo);
        let full = tip.id().as_str();
        if slot(mark) {
            let name = BackupName::new(format!(
                "{}/{}",
                source_component(source),
                id_text(mark, full)
            ));
            Self::run(
                [
                    "update-ref",
                    "--create-reflog",
                    "-m",
                    "rwv abort",
                    &backup_ref(&name),
                    full,
                ],
                &repo,
            )?;
            return Ok(Backup {
                name,
                tip: tip.clone(),
                mark,
                source: source.clone(),
            });
        }
        let (name, is_there) = Self::name_for(&repo, source, tip, mark)?;
        let made = Backup {
            name,
            tip: tip.clone(),
            mark,
            source: source.clone(),
        };
        if !is_there {
            Self::keep_as(&repo, &made.name, tip.id())?;
        }
        Ok(made)
    }

    /// Have `commit` be the restore point `name`, which isn't there.
    pub(super) fn keep_as(
        repo: &Path,
        name: &BackupName,
        commit: &CommitId,
    ) -> Result<(), VcsError> {
        let (name, commit) = (backup_ref(name), commit.as_str());
        let absent = "0".repeat(commit.len());
        Self::run(["update-ref", &name, commit, &absent], repo).map(drop)
    }

    /// The shortest name for a restore point at `tip` that no other commit has,
    /// and whether one stands there already.
    pub(super) fn name_for(
        repo: &Path,
        source: &BackupSource,
        tip: &ResolvedRevisionId,
        mark: Option<RestorePointMark>,
    ) -> Result<(BackupName, bool), VcsError> {
        let full = tip.id().as_str();
        for name in names_for(source, tip.id(), mark) {
            let held = Self::ref_tip(repo, &backup_ref(&name))?;
            if held.as_ref().is_none_or(|held| held == tip) {
                return Ok((name, held.is_some()));
            }
        }
        Err(failed(
            &["backup"],
            repo,
            format!("no unused restore point name for {full}"),
        ))
    }

    pub(super) fn backup_named(name: &str, tip: CommitId) -> Backup {
        let (component, id) = name.rsplit_once('/').unwrap_or(("", name));
        let source = if component == DETACHED_HEAD {
            BackupSource::DetachedHead
        } else {
            BackupSource::Branch(crate::vcs::RawRefName::new(component))
        };
        Backup {
            name: BackupName::new(name),
            tip: tip.into(),
            mark: mark_of(id),
            source,
        }
    }

    pub(super) fn commits_reached_by_no_branch(
        repo: &Path,
        tip: &ResolvedRevisionId,
        remote_tracking: RemoteTracking,
    ) -> Result<Vec<CommitSummary>, VcsError> {
        let mut args = vec![
            "log",
            "--format=%H%x09%s",
            tip.id().as_str(),
            "--not",
            "--branches",
        ];
        if remote_tracking == RemoteTracking::Counted {
            args.push("--remotes");
        }
        args.push("--");
        let out = Self::run(&args[..], repo)?;
        out.lines()
            .filter(|l| !l.is_empty())
            .map(|line| {
                let (oid, subject) = line.split_once('\t').unwrap_or((line, ""));
                let id =
                    CommitId::parse(oid).map_err(|e| failed(&["log"], repo, format!("{e:#}")))?;
                Ok(CommitSummary {
                    id,
                    subject: subject.to_owned(),
                })
            })
            .collect()
    }

    /// Whether every commit any ref or checkout of the store reaches is one a
    /// configured remote's branches reach, as last fetched.
    fn reaches_only_fetched(repo: &Path) -> Result<bool, VcsError> {
        let mut walk = vec![
            "rev-list".to_owned(),
            "--max-count=1".to_owned(),
            "--all".to_owned(),
            "--not".to_owned(),
        ];
        walk.extend(
            Self::run(["remote"], repo)?
                .lines()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(|r| format!("--glob={REMOTE_TRACKING_ROOT}{r}/*")),
        );
        walk.push("--".to_owned());
        Ok(Self::run(walk, repo)?.trim().is_empty())
    }

    /// `or_tags` lets a tag that is only another name of a commit stand.
    pub(super) fn holds_only_what_it_fetched_at(
        repo: &Path,
        or_tags: bool,
    ) -> Result<bool, VcsError> {
        if !Self::reaches_only_fetched(repo)? {
            return Ok(false);
        }
        let refs = Self::run(["for-each-ref", "--format=%(objecttype) %(refname)"], repo)?;
        if refs.lines().any(|line| {
            let (kind, refname) = line.split_once(' ').unwrap_or(("", line));
            let is_a_name = or_tags && kind == "commit" && refname.starts_with("refs/tags/");
            !is_a_name
                && !refname.starts_with(REMOTE_TRACKING_ROOT)
                && !refname.starts_with("refs/heads/")
        }) {
            return Ok(false);
        }
        let log = Self::run_trimmed(
            [
                "rev-parse",
                "--path-format=absolute",
                "--git-path",
                "logs/HEAD",
            ],
            repo,
        )?;
        let Ok(log) = std::fs::read_to_string(&log) else {
            return Ok(false);
        };
        let mut moved_to = Vec::new();
        for (n, entry) in log.lines().enumerate() {
            let Some((line, message)) = entry.split_once('\t') else {
                return Ok(false);
            };
            let mut ids = line.split(' ');
            let (Some(old), Some(new)) = (ids.next(), ids.next()) else {
                return Ok(false);
            };
            let reaches_back = n > 0 || old.bytes().all(|b| b == b'0');
            let moved_by_checkout = ["clone: ", "checkout: ", "reset: "]
                .iter()
                .any(|kind| message.starts_with(kind));
            if !reaches_back || !moved_by_checkout {
                return Ok(false);
            }
            moved_to.push(new.to_owned());
        }
        if moved_to.is_empty() {
            return Ok(false);
        }
        let remotes = Self::run(["remote"], repo)?;
        let mut walk = vec!["rev-list".to_owned(), "-n1".to_owned()];
        walk.extend(moved_to);
        walk.push("--not".to_owned());
        walk.extend(
            remotes
                .lines()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .map(|r| format!("--glob={REMOTE_TRACKING_ROOT}{r}/*")),
        );
        walk.push("--".to_owned());
        Ok(Self::run_trimmed(walk, repo)?.is_empty() && Self::pushed(repo)?.is_empty())
    }

    /// The commits a push wrote into remote-tracking branches: each may have
    /// been made here, and be nowhere the remote is fetched from.
    pub(super) fn pushed(repo: &Path) -> Result<BTreeSet<CommitId>, VcsError> {
        let format = "--format=%H %gs";
        let ask = ["log", "--walk-reflogs", "--remotes", format, "--"];
        let wrote = Self::run(ask, repo)?;
        let by_push = |line: &str| {
            let commit = line.strip_suffix(" update by push")?;
            CommitId::parse(commit).ok()
        };
        Ok(wrote.lines().filter_map(by_push).collect())
    }

    pub(super) fn holds_unreached(
        repo: &Path,
        tip: &CommitId,
        branch: Option<&crate::vcs::RawRefName>,
        beside: &CommitId,
    ) -> Result<bool, VcsError> {
        let exclude = branch.map(|branch| format!("--exclude={branch}"));
        let mut args = vec!["rev-list", "-n1", tip.as_str(), "--not", beside.as_str()];
        args.extend(exclude.as_deref());
        args.extend(["--branches", "--remotes", "--"]);
        Ok(!Self::run_trimmed(&args[..], repo)?.is_empty())
    }

    pub(super) fn drop_backup_ref(repo: &Path, backup: &Backup) -> Result<(), VcsError> {
        let repo = Self::work_dir_for_store(repo);
        Self::run(
            [
                "update-ref",
                "-d",
                &backup_ref(&backup.name),
                backup.tip.id().as_str(),
            ],
            &repo,
        )
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::op_state::SavepointKey;
    use crate::vcs::ListedBackup;
    use crate::vcs::{Attribution, Vcs, VerifiedRestoreOutcome};
    use std::collections::BTreeMap;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = super::super::git_command()
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn repo() -> tempfile::TempDir {
        let tmp = crate::tempdir().unwrap();
        let p = tmp.path();
        git(p, &["init", "-b", "main"]);
        git(p, &["config", "user.email", "t@t"]);
        git(p, &["config", "user.name", "T"]);
        std::fs::write(p.join("f"), "1").unwrap();
        git(p, &["add", "."]);
        git(p, &["commit", "-m", "base"]);
        tmp
    }

    fn commit(p: &Path, name: &str) -> ResolvedRevisionId {
        std::fs::write(p.join(name), name).unwrap();
        git(p, &["add", "."]);
        git(p, &["commit", "-m", name]);
        GitVcs.head_revision(p).unwrap()
    }

    fn head(p: &Path) -> ResolvedRevisionId {
        GitVcs.head_revision(p).unwrap()
    }

    fn feature(name: &str) -> BackupSource {
        BackupSource::Branch(crate::vcs::RawRefName::new(name))
    }

    fn listed(p: &Path) -> Vec<ListedBackup> {
        crate::views::Views::new()
            .listed_backups(&GitVcs, p, RemoteTracking::Counted)
            .unwrap()
    }

    #[test]
    fn a_snapshot_before_any_commit_holds_an_edit_saved_in_the_second_its_entry_was_recorded() {
        let tmp = crate::tempdir().unwrap();
        let p = tmp.path();
        git(p, &["init", "-b", "main"]);
        std::fs::write(p.join("f"), "staged\n").unwrap();
        git(p, &["add", "f"]);
        crate::git::scratch::edit_within_the_second_its_entry_was_recorded(p, "f");

        let now = super::super::whole_state::snapshot(p, &[]).unwrap();
        let kept = super::super::whole_state::commit(
            p,
            None,
            &now,
            super::super::whole_state::Beside::Nothing,
        )
        .unwrap();

        assert_eq!(
            git(p, &["rev-parse", &format!("{}:f", kept.commit.as_str())]),
            git(p, &["hash-object", "f"])
        );
    }

    #[test]
    fn a_backup_is_named_for_its_branch_and_the_tip_it_holds() {
        let p = repo();
        let tip = commit(p.path(), "work");
        let made = GitVcs
            .open_store(p.path())
            .and_then(|store| store.keep(&feature("feature/x"), tip.id(), None))
            .map(|(kept, _)| kept)
            .unwrap();

        let short = &tip.id().as_str()[..ID_WIDTH];
        assert_eq!(made.backup().name.as_str(), format!("feature/x/{short}"));
        assert_eq!(
            git(
                p.path(),
                &["rev-parse", &format!("refs/rwv/backup/feature/x/{short}")]
            ),
            tip.id().as_str()
        );
        assert_eq!(listed(p.path()).len(), 1);
        assert_eq!(listed(p.path())[0].backup, *made.backup());
    }

    #[test]
    fn backing_up_the_same_tip_twice_names_one_backup() {
        let p = repo();
        let tip = commit(p.path(), "work");
        let a = GitVcs::write_backup_ref(p.path(), &feature("b"), &tip, None).unwrap();
        let b = GitVcs::write_backup_ref(p.path(), &feature("b"), &tip, None).unwrap();

        assert_eq!(a, b);
        assert_eq!(listed(p.path()).len(), 1);
    }

    #[test]
    fn a_mark_is_part_of_the_name_and_is_read_back() {
        let p = repo();
        let tip = commit(p.path(), "work");
        let every = [
            None,
            Some(RestorePointMark::Rebased),
            Some(RestorePointMark::Generated),
        ];
        for mark in every {
            GitVcs::write_backup_ref(p.path(), &feature("b"), &tip, mark).unwrap();
        }

        let marks: Vec<Option<RestorePointMark>> = listed(p.path())
            .into_iter()
            .map(|l| l.backup.mark)
            .collect();
        assert_eq!(
            marks.len(),
            every.len(),
            "one tip backed up under each mark is one restore point each: {marks:?}"
        );
        for expected in every {
            assert!(
                marks.contains(&expected),
                "{expected:?} not read back: {marks:?}"
            );
        }
    }

    #[test]
    fn a_short_id_another_commit_holds_takes_a_longer_one() {
        let p = repo();
        let first = commit(p.path(), "first");
        let second = commit(p.path(), "second");
        let squatter = format!("refs/rwv/backup/b/{}", &second.id().as_str()[..ID_WIDTH]);
        git(p.path(), &["update-ref", &squatter, first.id().as_str()]);

        let made = GitVcs::write_backup_ref(p.path(), &feature("b"), &second, None).unwrap();

        assert_eq!(
            made.name.as_str(),
            format!("b/{}", &second.id().as_str()[..ID_WIDTH + 1]),
            "the name the squatter holds is not overwritten"
        );
        assert_eq!(
            git(p.path(), &["rev-parse", &squatter]),
            first.id().as_str()
        );
    }

    #[test]
    fn a_backup_holds_what_no_branch_reaches() {
        let p = repo();
        git(p.path(), &["checkout", "-b", "feature"]);
        let work = commit(p.path(), "work");
        GitVcs::write_backup_ref(p.path(), &feature("feature"), &work, None).unwrap();

        let still_on_a_branch = listed(p.path());
        assert!(
            still_on_a_branch[0].redundant(),
            "a branch reaches the tip, so the restore point holds nothing of its own"
        );

        git(p.path(), &["checkout", "main"]);
        git(p.path(), &["branch", "-D", "feature"]);

        let alone = listed(p.path());
        assert!(!alone[0].redundant());
        assert_eq!(
            alone[0]
                .held
                .iter()
                .map(|c| c.id.clone())
                .collect::<Vec<_>>(),
            vec![work.id().clone()],
            "the one commit no branch reaches"
        );
        assert_eq!(alone[0].held[0].subject, "work");
    }

    #[test]
    fn restore_points_listed_together_each_hold_only_what_they_reach() {
        let p = repo();
        git(p.path(), &["checkout", "-q", "-b", "feature"]);
        let shared = commit(p.path(), "shared");
        let left = commit(p.path(), "left");
        git(
            p.path(),
            &["checkout", "-q", "-b", "other", shared.id().as_str()],
        );
        let right = commit(p.path(), "right");
        GitVcs::write_backup_ref(p.path(), &feature("feature"), &left, None).unwrap();
        GitVcs::write_backup_ref(p.path(), &feature("other"), &right, None).unwrap();
        GitVcs::write_backup_ref(p.path(), &feature("again"), &shared, None).unwrap();
        git(p.path(), &["checkout", "-q", "main"]);
        git(p.path(), &["branch", "-D", "feature", "other"]);

        let held: BTreeMap<String, Vec<String>> = listed(p.path())
            .into_iter()
            .map(|entry| {
                (
                    entry.backup.tip.id().short().to_owned(),
                    entry.held.into_iter().map(|c| c.subject).collect(),
                )
            })
            .collect();
        assert_eq!(
            held,
            BTreeMap::from([
                (
                    left.id().short().to_owned(),
                    vec!["left".to_owned(), "shared".to_owned()]
                ),
                (
                    right.id().short().to_owned(),
                    vec!["right".to_owned(), "shared".to_owned()]
                ),
                (shared.id().short().to_owned(), vec!["shared".to_owned()]),
            ])
        );
    }

    #[test]
    fn remote_tracking_branches_count_only_where_asked() {
        let origin = repo();
        let clone = crate::tempdir().unwrap();
        git(
            clone.path(),
            &["clone", "-q", origin.path().to_str().unwrap(), "c"],
        );
        let c = clone.path().join("c");
        git(&c, &["config", "user.email", "t@t"]);
        git(&c, &["config", "user.name", "T"]);
        let tip = head(&c);
        let detached = crate::vcs::RawRefName::new("detached");
        GitVcs::write_backup_ref(&c, &BackupSource::Branch(detached), &tip, None).unwrap();
        git(&c, &["checkout", "-q", "--detach"]);
        git(&c, &["branch", "-D", "main"]);

        assert!(crate::views::Views::new()
            .listed_backups(&GitVcs, &c, RemoteTracking::Counted)
            .unwrap()[0]
            .redundant());
        assert!(
            !crate::views::Views::new()
                .listed_backups(&GitVcs, &c, RemoteTracking::Ignored)
                .unwrap()[0]
                .redundant(),
            "origin/main is not known to be current, so it vouches for nothing"
        );
    }

    #[test]
    fn a_detached_head_is_backed_up_under_head_when_no_branch_reaches_it() {
        let p = repo();
        assert!(
            crate::views::Views::new()
                .keep_unpreserved_head(&GitVcs, p.path())
                .unwrap()
                .is_none(),
            "attached"
        );
        git(p.path(), &["checkout", "--detach"]);
        assert!(
            crate::views::Views::new()
                .keep_unpreserved_head(&GitVcs, p.path())
                .unwrap()
                .is_none(),
            "main reaches it"
        );
        let work = commit(p.path(), "work");

        let kept = crate::views::Views::new()
            .keep_unpreserved_head(&GitVcs, p.path())
            .unwrap()
            .expect("detached with commits no branch reaches");

        assert_eq!(
            kept.backup().name.as_str(),
            format!("HEAD/{}", &work.id().as_str()[..ID_WIDTH])
        );
        assert_eq!(kept.backup().tip, work);
    }

    #[test]
    fn edits_are_kept_as_a_commit_on_head_and_the_checkout_is_not_touched() {
        let p = repo();
        let base = head(p.path());
        std::fs::write(p.path().join("f"), "changed").unwrap();
        std::fs::write(p.path().join("untracked"), "new").unwrap();
        std::fs::write(p.path().join(".gitignore"), "ignored\n").unwrap();
        std::fs::write(p.path().join("ignored"), "noise").unwrap();
        git(p.path(), &["add", ".gitignore"]);
        let status_before = git(p.path(), &["status", "--porcelain"]);
        let index_before = git(p.path(), &["diff", "--cached", "--name-only"]);

        let checkout = GitVcs.open(p.path()).unwrap();
        let (kept, _) = checkout
            .keep_edits(&checkout.view().unwrap())
            .unwrap()
            .expect("the checkout is dirty");

        let tip = kept.backup().tip.id().as_str().to_owned();
        assert_eq!(
            git(p.path(), &["rev-parse", &format!("{tip}^")]),
            base.id().as_str()
        );
        assert_eq!(git(p.path(), &["show", &format!("{tip}:f")]), "changed");
        assert_eq!(git(p.path(), &["show", &format!("{tip}:untracked")]), "new");
        let files = git(p.path(), &["ls-tree", "-r", "--name-only", &tip]);
        assert!(!files.lines().any(|f| f == "ignored"), "{files}");
        assert!(kept.backup().name.as_str().starts_with("main/"));
        assert_eq!(git(p.path(), &["status", "--porcelain"]), status_before);
        assert_eq!(
            git(p.path(), &["diff", "--cached", "--name-only"]),
            index_before,
            "the real index is not the one the snapshot was built in"
        );
        assert_eq!(head(p.path()), base);
    }

    #[test]
    fn a_clean_checkout_has_no_edits_to_keep() {
        let p = repo();
        std::fs::write(p.path().join(".gitignore"), "ignored\n").unwrap();
        git(p.path(), &["add", "."]);
        git(p.path(), &["commit", "-m", "ignore"]);
        std::fs::write(p.path().join("ignored"), "noise").unwrap();
        let objects = || git(p.path(), &["count-objects", "-v"]);
        let before = objects();

        let checkout = GitVcs.open(p.path()).unwrap();
        assert!(checkout
            .keep_edits(&checkout.view().unwrap())
            .unwrap()
            .is_none());
        assert!(listed(p.path()).is_empty());
        assert_eq!(objects(), before);
    }

    #[test]
    fn dropping_a_backup_removes_its_ref_and_no_other() {
        let p = repo();
        let one = commit(p.path(), "one");
        let two = commit(p.path(), "two");
        let a = GitVcs::write_backup_ref(p.path(), &feature("b"), &one, None).unwrap();
        let b = GitVcs::write_backup_ref(p.path(), &feature("b"), &two, None).unwrap();

        GitVcs::drop_backup_ref(p.path(), &a).unwrap();

        assert_eq!(
            listed(p.path())
                .into_iter()
                .map(|l| l.backup)
                .collect::<Vec<_>>(),
            vec![b]
        );
        assert_eq!(head(p.path()), two, "no branch was touched");
    }

    #[test]
    fn branch_tips_list_local_and_remote_tracking_branches_but_not_the_remote_head() {
        let origin = repo();
        git(origin.path(), &["branch", "side"]);
        let clone = crate::tempdir().unwrap();
        git(
            clone.path(),
            &["clone", "-q", origin.path().to_str().unwrap(), "c"],
        );
        let c = clone.path().join("c");

        let mut labels: Vec<String> = GitVcs::store_view(&c)
            .unwrap()
            .branch_tips()
            .into_iter()
            .map(|t| t.label)
            .collect();
        labels.sort();

        assert_eq!(labels, vec!["main", "origin/main", "origin/side"]);
    }

    #[test]
    fn a_pruning_fetch_drops_what_a_remote_dropped_and_names_a_remote_it_could_not_reach() {
        let origin = repo();
        git(origin.path(), &["branch", "gone-soon"]);
        let clone = crate::tempdir().unwrap();
        git(
            clone.path(),
            &["clone", "-q", origin.path().to_str().unwrap(), "c"],
        );
        let c = clone.path().join("c");
        git(origin.path(), &["branch", "-D", "gone-soon"]);
        git(&c, &["remote", "add", "lost", "/nonexistent/remote/path"]);

        let unconfirmed =
            crate::fetch::pruning_fetch(&GitVcs, &crate::views::Views::new(), &c, None)
                .unwrap()
                .fetch
                .unconfirmed;

        assert_eq!(unconfirmed.len(), 1);
        assert_eq!(unconfirmed[0].remote, "lost");
        let labels: Vec<String> = GitVcs::store_view(&c)
            .unwrap()
            .branch_tips()
            .into_iter()
            .map(|t| t.label)
            .collect();
        assert!(
            !labels.contains(&"origin/gone-soon".to_owned()),
            "{labels:?}: the reachable remote was pruned although another was not"
        );
    }

    fn foreign_tip_fixture() -> (
        tempfile::TempDir,
        SavepointKey,
        ResolvedRevisionId,
        ResolvedRevisionId,
    ) {
        let p = repo();
        let key = SavepointKey::Op("1779769917405921588".parse().unwrap());
        let savepoint = GitVcs::file_checkout_savepoint(p.path(), &key).unwrap();
        let foreign = commit(p.path(), "foreign");
        (p, key, savepoint, foreign)
    }

    #[test]
    fn a_tip_holding_a_commit_nothing_else_reaches_is_kept_in_the_branch_slot_before_the_reset() {
        let (p, key, savepoint, foreign) = foreign_tip_fixture();

        let plan = GitVcs
            .plan_checkout_restore(p.path(), &key, &Attribution::default())
            .unwrap();
        let seen = crate::git::handle::open(p.path()).unwrap().view().unwrap();
        let outcome = crate::git::restore::restore_one(p.path(), &key, &plan, &seen).unwrap();

        let VerifiedRestoreOutcome::Kept { kept, .. } = &outcome else {
            panic!("expected the tip to be kept, got {outcome:?}");
        };
        let [backup] = kept.as_slice() else {
            panic!("expected one kept tip, got {outcome:?}");
        };
        assert_eq!(backup.backup().mark, Some(RestorePointMark::Aborted));
        assert_eq!(backup.backup().name.as_str(), "main/aborted");
        assert_eq!(
            head(p.path()),
            savepoint,
            "the repo is back at the starting state"
        );
        assert_eq!(backup.backup().tip, foreign);
        let held = listed(p.path());
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].backup, *backup.backup());
    }
}
