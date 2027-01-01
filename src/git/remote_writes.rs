//! One branch at a remote moved by one `git push`.

use super::records::{pushed_ref, PushedRef};
use super::ref_writes::own_folder;
use super::store_view::split_remote;
use super::untouched::refs;
use super::{git_command, GitVcs, LOCAL_BRANCH_NAMESPACE};
use crate::address;
use crate::plan::afterwards::AtRemote;
use crate::vcs::{Answered, CommitId, RemoteHandle, RemoteWrites, Said, VcsError};
use crate::whose::change::StoreAt;
use crate::writer::effects::Numbered;
use std::process::Output;

pub fn remote_writes() -> &'static dyn RemoteWrites {
    &GitVcs
}

/// Whether `words`, what was said to a send that was to move a branch only from
/// one commit, say that the remote has it at another, or has none.
pub fn has_it_elsewhere(words: &str) -> bool {
    words.contains("(stale info)")
}

impl RemoteWrites for GitVcs {
    fn has(
        &self,
        store: &StoreAt,
        remote: &RemoteHandle,
        commit: &CommitId,
    ) -> Result<bool, VcsError> {
        let store = &store.0;
        let remotes = Self::run(["remote"], store)?;
        let remotes: Vec<String> = remotes.lines().map(str::to_owned).collect();
        let copies = refs::names_with(store, "refs/remotes/", commit)?;
        let mut of = copies
            .iter()
            .filter_map(|copy| split_remote(copy, &remotes));
        Ok(of.any(|(of, _)| of == remote.name()))
    }

    /// Exit status 1 is git's own for refs that weren't pushed, where a line
    /// says of each what the remote answered, and where a hook here said no
    /// there is none. A connection that broke ends it with another.
    fn send(&self, _: &Numbered, it: &AtRemote) -> Result<(Answered, Said), VcsError> {
        let store = &it.at.store;
        let run_in = match &it.run_in {
            Some(checkout) => {
                own_folder(store, &checkout.0)?;
                checkout.0.clone()
            }
            None => refs::where_a_person_types(&store.0)?,
        };
        let branch = format!("{LOCAL_BRANCH_NAMESPACE}{}", it.at.branch);
        let lease = it
            .only_from()
            .map(|from| format!("--force-with-lease={branch}:{from}"));
        let refspec = format!("{}:{branch}", it.to.commit().map_or("", CommitId::as_str));
        let mut args = vec!["push", "--porcelain"];
        args.extend(lease.as_deref());
        args.extend(["--", it.at.remote.name(), &refspec]);
        let out = git_command()
            .args(args.clone())
            .current_dir(run_in)
            .output()
            .map_err(|e| VcsError::io(format!("failed to run git {args:?}"), e))?;
        let told = Told::by(&out);
        let tags = told.tags();
        if out.status.success() {
            let words = told.heard();
            return Ok((Answered::Yes, Said { words, tags }));
        }
        let mut why = String::new();
        for (to, summary) in told.refs("!") {
            why += summary;
            if to != branch {
                why += &format!(" {to}");
            }
            why.push('\n');
        }
        why += &told.errors;
        let why = why.trim().to_owned();
        let unanswered = |line| pushed_ref(line, &branch) == Some(PushedRef::Failed);
        let answered = match out.status.code() {
            Some(1) if !told.report.lines().any(unanswered) => Answered::No(why),
            _ => Answered::Nothing(why),
        };
        let words = told.beside;
        Ok((answered, Said { words, tags }))
    }
}

/// What a `git push --porcelain` wrote, without the secret of any address in it.
pub(super) struct Told {
    /// A line for each ref.
    report: String,
    /// What else came on its stdout, which is a hook's.
    beside: String,
    errors: String,
}

impl Told {
    pub(super) fn by(out: &Output) -> Self {
        let is_reported = |line: &&str| {
            line.starts_with("To ")
                || *line == "Done"
                || line.get(1..2) == Some("\t") && " +-*=!".contains(&line[..1])
        };
        let listed = String::from_utf8_lossy(&out.stdout);
        let listed = address::hidden(&listed);
        let (report, beside): (Vec<&str>, Vec<&str>) = listed.lines().partition(is_reported);
        let text = |lines: Vec<&str>| lines.into_iter().map(|line| format!("{line}\n")).collect();
        Self {
            report: text(report),
            beside: text(beside),
            errors: address::hidden(&String::from_utf8_lossy(&out.stderr)).into_owned(),
        }
    }

    /// Each ref at the remote that is reported with `flag`, and how.
    pub(super) fn refs<'t>(&'t self, flag: &'t str) -> impl Iterator<Item = (&'t str, &'t str)> {
        self.report.lines().filter_map(move |line| {
            let (refs, summary) = line
                .strip_prefix(flag)?
                .strip_prefix('\t')?
                .split_once('\t')?;
            Some((refs.rsplit_once(':')?.1, summary))
        })
    }

    /// The tags that are new at the remote.
    pub(super) fn tags(&self) -> Vec<String> {
        let new = self.refs("*").map(|(to, _)| to);
        let tags = new.filter_map(|to| to.strip_prefix("refs/tags/"));
        tags.map(str::to_owned).collect()
    }

    /// All that was said beside the report.
    pub(super) fn heard(&self) -> String {
        format!("{}{}", self.beside, self.errors)
    }
}
