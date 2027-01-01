//! The records branch, as git keeps it: an ordinary branch whose commits are
//! written with object plumbing, never checked out, advanced by a
//! compare-and-swap of its ref.

use super::argv::FETCHES_NOTHING;
use super::{git_command, remote_tracking, Absent, Argv, GitVcs, Scratch, LOCAL_BRANCH_NAMESPACE};
use crate::vcs::{
    CommitId, FileChange, RecordsAdvance, RecordsPublish, RecordsSite, RemoteHandle, VcsError,
};

use std::io::Write;
use std::path::Path;
use std::process::{Output, Stdio};

pub(super) const RECORDS_BRANCH: &str = "rwv-records";

pub(super) const FALLBACK_IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "rwv"),
    ("GIT_AUTHOR_EMAIL", "rwv@localhost"),
    ("GIT_COMMITTER_NAME", "rwv"),
    ("GIT_COMMITTER_EMAIL", "rwv@localhost"),
];

pub(super) fn failed(args: &[&str], repo: &Path, stderr: String) -> VcsError {
    VcsError::command_failed(args.iter().map(|a| (*a).to_owned()).collect(), repo, stderr)
}

/// What `git push --porcelain` reports for one ref: its status line is
/// `<flag>\t<from>:<to>\t<summary>`, and a rejection's summary opens with the
/// bracketed kind git-push(1) documents.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum PushedRef {
    Updated,
    /// Not sent: the remote's ref is not an ancestor of what was pushed.
    Rejected,
    RemoteRejected {
        summary: String,
    },
    Failed,
}

pub(super) fn pushed_ref(porcelain: &str, refname: &str) -> Option<PushedRef> {
    porcelain.lines().find_map(|line| {
        let mut fields = line.splitn(3, '\t');
        let (flag, refs, summary) = (fields.next()?, fields.next()?, fields.next()?);
        let (_, to) = refs.rsplit_once(':')?;
        if to != refname {
            return None;
        }
        Some(match flag {
            "!" if summary.starts_with("[rejected]") => PushedRef::Rejected,
            "!" if summary.starts_with("[remote rejected]") => PushedRef::RemoteRejected {
                summary: summary.to_owned(),
            },
            "!" => PushedRef::Failed,
            _ => PushedRef::Updated,
        })
    })
}

pub(super) fn commit_id(text: &str, args: &[&str], repo: &Path) -> Result<CommitId, VcsError> {
    CommitId::parse(text.trim()).map_err(|e| failed(args, repo, format!("{e:#}")))
}

/// The tree of `of`, or none, with `changes` made to it in the index `index`.
pub(super) fn tree_with(
    repo: &Path,
    index: &str,
    of: Option<&str>,
    changes: &[FileChange],
) -> Result<String, VcsError> {
    let in_index = |args: &[&str], input: &[u8]| {
        let env = [&FETCHES_NOTHING[..], &[("GIT_INDEX_FILE", index)]].concat();
        GitVcs::run_bytes_in(args, repo, input, &env)
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
    };
    if let Some(of) = of {
        in_index(&["read-tree", of], &[])?;
    }
    let mut info: Vec<u8> = Vec::new();
    for change in changes {
        let told = match &change.content {
            Some(content) => {
                let args = ["hash-object", "-w", "--stdin"];
                let blob = GitVcs::run_with_stdin(args, repo, content)?;
                format!("100644 {}\t", blob.trim())
            }
            None => format!("0 {}\t", "0".repeat(of.map_or(40, str::len))),
        };
        info.extend([told.as_bytes(), change.path.as_bytes(), b"\0"].concat());
    }
    if !info.is_empty() {
        in_index(&["update-index", "-z", "--index-info"], &info)?;
    }
    // All that it names was written here or is of a commit, whose texts a partial clone
    // may lack.
    in_index(&["write-tree", "--missing-ok"], &[])
}

/// The tree of `commit` with `changes` made to it, which nothing leads to.
pub(crate) fn tree_with_changes(
    checkout: &Path,
    commit: &CommitId,
    changes: &[FileChange],
) -> Result<crate::vcs::TreeId, VcsError> {
    let scratch = Scratch::take(checkout)?;
    let index = scratch.path("tree-with");
    let made = tree_with(checkout, &index, Some(commit.as_str()), changes)?;
    Ok(crate::vcs::TreeId::from_object_name(&made))
}

impl GitVcs {
    fn rev_tip(repo: &Path, refname: &str) -> Result<Option<CommitId>, VcsError> {
        let spec = format!("{refname}^{{commit}}");
        let args = ["rev-parse", "--verify", "--quiet", spec.as_str()];
        match Self::run_trimmed(args, repo) {
            Ok(out) => commit_id(&out, &args, repo).map(Some),
            Err(VcsError::Failed { ran: true, .. }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub(super) fn records_tip_at(
        repo: &Path,
        site: RecordsSite<'_>,
    ) -> Result<Option<CommitId>, VcsError> {
        let refname = match site {
            RecordsSite::Local => format!("{LOCAL_BRANCH_NAMESPACE}{RECORDS_BRANCH}"),
            RecordsSite::Remote(remote) => remote_tracking(remote, RECORDS_BRANCH),
        };
        Self::rev_tip(repo, &refname)
    }

    pub(super) fn advance_records_ref(
        repo: &Path,
        expected: Option<&CommitId>,
        to: &CommitId,
    ) -> Result<RecordsAdvance, VcsError> {
        let refname = format!("{LOCAL_BRANCH_NAMESPACE}{RECORDS_BRANCH}");
        let old = match expected {
            Some(old) => old.as_str().to_owned(),
            None => "0".repeat(to.as_str().len()),
        };
        crate::test_pause::point("records-write");
        let args = [
            "update-ref",
            "-m",
            "rwv: records",
            refname.as_str(),
            to.as_str(),
            old.as_str(),
        ];
        match Self::run(args, repo) {
            Ok(_) => Ok(RecordsAdvance::Advanced),
            Err(e) => {
                let held = Self::records_tip_at(repo, RecordsSite::Local)?;
                if held.as_ref() == expected {
                    Err(e)
                } else {
                    Ok(RecordsAdvance::Lost)
                }
            }
        }
    }

    pub(super) fn publish_records_commit(
        repo: &Path,
        remote: &RemoteHandle,
        commit: &CommitId,
    ) -> Result<RecordsPublish, VcsError> {
        let refname = format!("{LOCAL_BRANCH_NAMESPACE}{RECORDS_BRANCH}");
        let refspec = format!("{}:{refname}", commit.as_str());
        let args = ["push", "--porcelain", remote.name(), refspec.as_str()];
        let output = git_command()
            .args(args)
            .current_dir(repo)
            .output()
            .map_err(|e| VcsError::io(format!("failed to spawn git {args:?}"), e))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        match pushed_ref(&stdout, &refname) {
            Some(PushedRef::Updated) => Ok(RecordsPublish::Published),
            Some(PushedRef::Rejected) => Ok(RecordsPublish::RemoteMoved),
            Some(PushedRef::RemoteRejected { summary })
                if !Self::remote_moved_from(repo, remote, &refname, commit)? =>
            {
                Ok(RecordsPublish::Rejected(
                    std::iter::once(summary.as_str())
                        .chain(stderr.lines().map(str::trim))
                        .filter(|line| !line.is_empty())
                        .collect::<Vec<_>>()
                        .join("; "),
                ))
            }
            Some(PushedRef::RemoteRejected { .. }) => Ok(RecordsPublish::RemoteMoved),
            Some(PushedRef::Failed) | None => Err(failed(&args, repo, stderr)),
        }
    }

    /// Whether `remote`'s `refname` now holds a commit that `commit` does
    /// not descend from. The remote compares-and-swaps the ref after
    /// accepting the push, and reports losing that race as a refusal.
    fn remote_moved_from(
        repo: &Path,
        remote: &RemoteHandle,
        refname: &str,
        commit: &CommitId,
    ) -> Result<bool, VcsError> {
        let listing = Self::run(["ls-remote", remote.name(), refname], repo)?;
        let Some(tip) = listing
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .find_map(|(tip, name)| (name == refname).then_some(tip))
        else {
            return Ok(false);
        };
        let held = Self::run_trimmed_or_absent(
            [
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{tip}^{{commit}}"),
            ],
            repo,
            Absent::Revision,
        )?;
        Ok(match held {
            Some(tip) => !Self::descends(repo, &tip, commit.as_str())?,
            None => true,
        })
    }

    pub(super) fn run_bytes_in(
        args: &[&str],
        repo: &Path,
        input: &[u8],
        env: &[(&str, &str)],
    ) -> Result<Vec<u8>, VcsError> {
        Self::run_heard(args, repo, input, env).map(|(printed, _)| printed)
    }

    /// What git printed, and what it said beside that though it succeeded.
    pub(super) fn run_heard(
        args: &[&str],
        repo: &Path,
        input: &[u8],
        env: &[(&str, &str)],
    ) -> Result<(Vec<u8>, String), VcsError> {
        let output = Self::run_fed(args, repo, input, env)?;
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        match output.status.success() {
            true => Ok((output.stdout, said)),
            false => Err(failed(args, repo, said)),
        }
    }

    /// However git ended. That it left some of its input unread is an error only where
    /// it says all went well.
    pub(super) fn run_fed(
        args: &[&str],
        repo: &Path,
        input: &[u8],
        env: &[(&str, &str)],
    ) -> Result<Output, VcsError> {
        let mut command = git_command();
        command
            .args(Argv::from(args.iter().copied()))
            .current_dir(repo)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in env {
            command.env(key, value);
        }
        let mut child = command
            .spawn()
            .map_err(|e| VcsError::io(format!("failed to spawn git {args:?}"), e))?;
        let mut stdin = child.stdin.take().expect("stdin was piped");
        let (written, output) = std::thread::scope(|s| {
            let writer = s.spawn(move || stdin.write_all(input));
            let output = child.wait_with_output();
            (writer.join().expect("stdin writer panicked"), output)
        });
        let output = output.map_err(|e| VcsError::io(format!("failed to read git {args:?}"), e))?;
        if output.status.success() {
            written.map_err(|e| VcsError::io(format!("failed to feed git {args:?}"), e))?;
        }
        Ok(output)
    }

    pub(super) fn write_tree_commit(
        repo: &Path,
        parents: &[CommitId],
        changes: &[FileChange],
        message: &str,
    ) -> Result<CommitId, VcsError> {
        let scratch = Scratch::take(repo)?;
        Self::commit_through_index(
            repo,
            &scratch.path("records-index"),
            parents,
            changes,
            message,
        )
    }

    fn commit_through_index(
        repo: &Path,
        index: &str,
        parents: &[CommitId],
        changes: &[FileChange],
        message: &str,
    ) -> Result<CommitId, VcsError> {
        let of = parents.first().map(CommitId::as_str);
        let tree = tree_with(repo, index, of, changes)?;
        let mut args: Vec<String> = vec!["commit-tree".to_owned(), tree];
        for parent in parents {
            args.push("-p".to_owned());
            args.push(parent.as_str().to_owned());
        }
        args.push("-m".to_owned());
        args.push(message.to_owned());
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        let fallback: &[(&str, &str)] = if Self::has_identity(repo)? {
            &[]
        } else {
            &FALLBACK_IDENTITY
        };
        let commit = Self::run_bytes_in(&words, repo, &[], fallback)?;
        commit_id(&String::from_utf8_lossy(&commit), &["commit-tree"], repo)
    }

    pub(super) fn signs_commits(repo: &Path) -> Result<bool, VcsError> {
        let args = ["config", "--type=bool", "--get", "commit.gpgsign"];
        let set = Self::run_trimmed_or_absent(args, repo, Absent::ConfigKey)?;
        Ok(set.is_some_and(|signs| signs == "true"))
    }

    pub(super) fn has_identity(repo: &Path) -> Result<bool, VcsError> {
        let output = git_command()
            .args(["var", "GIT_COMMITTER_IDENT"])
            .current_dir(repo)
            .output()
            .map_err(|e| VcsError::io("failed to spawn git var".to_owned(), e))?;
        Ok(output.status.success())
    }

    /// [`Self::has_identity`] where no repository is found: git asked from an
    /// empty directory of its own, told not to look above it.
    pub(super) fn has_identity_outside_any_repo() -> Result<bool, VcsError> {
        let nowhere = std::env::temp_dir().join(format!(
            "rwv-identity-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos())
        ));
        std::fs::create_dir(&nowhere)
            .map_err(|e| VcsError::io(format!("failed to create {}", nowhere.display()), e))?;
        let ceiling = super::argv::GitArg::from_path(&nowhere, "temporary directory");
        let output = ceiling.map_err(VcsError::from).and_then(|ceiling| {
            git_command()
                .args(["var", "GIT_COMMITTER_IDENT"])
                .current_dir(&nowhere)
                .env("GIT_CEILING_DIRECTORIES", ceiling.as_str())
                .output()
                .map_err(|e| VcsError::io("failed to spawn git var".to_owned(), e))
        });
        let _ = std::fs::remove_dir(&nowhere);
        Ok(output?.status.success())
    }
}
