//! Refs of one store moved together by one `git update-ref --stdin`, which
//! holds its locks between its `prepare` and its `commit`.

use super::bracket::process_birth;
use super::records::FALLBACK_IDENTITY;
use super::untouched::refs;
use super::{git_command, remote_tracking, GitVcs, RwvRef, LOCAL_BRANCH_NAMESPACE};
use crate::liveness;
use crate::vcs::{CommitId, PreparedRefs, Process, RefMove, RefWrites, StandingRefs, VcsError};
use crate::whose::change::{RefAt, StoreAt};
use crate::writer::effects::Numbered;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

pub fn ref_writes() -> &'static dyn RefWrites {
    &GitVcs
}

/// The one ref of [`RwvRef::Entries`].
fn log_of_entries() -> String {
    format!("{}/log", RwvRef::Entries.namespace())
}

fn spelled(at: &RefAt) -> String {
    match at {
        RefAt::Branch(at) => format!("{LOCAL_BRANCH_NAMESPACE}{}", at.branch),
        RefAt::Tag { tag, .. } => format!("refs/tags/{tag}"),
        RefAt::RemoteCopy(at) => remote_tracking(&at.remote, at.branch.as_str()),
        RefAt::RestorePoint { name, .. } => format!("{}/{name}", RwvRef::Backup.namespace()),
        RefAt::Other { spelled, .. } => spelled.clone(),
    }
}

impl StandingRefs for GitVcs {
    fn stands(&self, at: &RefAt) -> Result<Option<CommitId>, VcsError> {
        refs::stands(&at.store().0, &spelled(at))
    }

    fn has_all_of(
        &self,
        store: &StoreAt,
        earlier: &CommitId,
        later: &CommitId,
    ) -> Result<bool, VcsError> {
        refs::has_all_of(&store.0, earlier, later)
    }

    fn held_texts(&self, store: &StoreAt) -> Result<Vec<String>, VcsError> {
        refs::logged_messages(&store.0, &log_of_entries())
    }
}

impl RefWrites for GitVcs {
    /// A commit with every one of `commits` as a parent holds them all by one
    /// ref. A tag has no place among a commit's parents, so the log alone holds
    /// it, with the commit it names held as any.
    fn hold(
        &self,
        _: &Numbered,
        store: &StoreAt,
        commits: &BTreeSet<CommitId>,
        text: &str,
    ) -> Result<(), VcsError> {
        let store = &store.0;
        let mut parents = Vec::new();
        for (id, kind) in refs::kinds(store, &commits.iter().collect::<Vec<_>>())? {
            match kind.as_deref() {
                Some("commit") => parents.push(id),
                Some(_) => log_as_held(store, &id)?,
                None => {
                    return Err(VcsError::NotInStore {
                        repo: store.clone(),
                        id: id.as_str().to_owned(),
                    })
                }
            }
        }
        let tree = GitVcs::run_with_stdin(["mktree"], store, b"")?;
        let mut commit = format!("tree {}\n", tree.trim());
        for parent in &parents {
            commit.push_str(&format!("parent {parent}\n"));
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        for role in ["author", "committer"] {
            commit.push_str(&format!("{role} rwv <rwv@localhost> {now} +0000\n"));
        }
        commit.push_str(&format!("\n{text}\n"));
        let args = ["hash-object", "-t", "commit", "-w", "--stdin"];
        let made = GitVcs::run_with_stdin(args, store, commit.as_bytes())?;
        log_as_held(store, &super::records::commit_id(&made, &args, store)?)
    }

    fn prepare(
        &self,
        _: &Numbered,
        store: &StoreAt,
        moves: &[RefMove],
        why: &str,
    ) -> Result<Box<dyn PreparedRefs>, VcsError> {
        let store = store.0.clone();
        let mut input = b"start\0".to_vec();
        for one in moves {
            let name = spelled(&one.at);
            if name.contains('\0') {
                return Err(VcsError::unreadable(&store, format!("{name:?} is no ref")));
            }
            let line = match (&one.from, &one.to) {
                (Some(from), Some(to)) => format!("update {name}\0{to}\0{from}\0"),
                (None, Some(to)) => format!("create {name}\0{to}\0"),
                (Some(from), None) => format!("delete {name}\0{from}\0"),
                (None, None) => format!("verify {name}\0\0"),
            };
            input.extend_from_slice(line.as_bytes());
        }
        input.extend_from_slice(b"prepare\0");
        let mut transaction = Transaction::start(store, why)?;
        let ready = transaction
            .say(&input)
            .and_then(|()| transaction.hears("start: ok"))
            .and_then(|()| transaction.hears("prepare: ok"));
        let names: Vec<_> = moves.iter().map(|one| spelled(&one.at)).collect();
        let removes = moves.iter().any(|one| one.to.is_none());
        let files = files_held(&transaction.store, &names, removes);
        ready.map_err(|e| in_the_way(e, &files))?;
        transaction.files = files;
        Ok(Box::new(transaction))
    }

    fn ended(&self, process: &Process) -> bool {
        let numbered = liveness::body_of(process.pid, &liveness::host());
        let another = |born: &String| process_birth(process.pid).as_ref() != Some(born);
        liveness::holder_is_gone(&numbered) || process.born.as_ref().is_some_and(another)
    }
}

fn log_as_held(store: &Path, id: &CommitId) -> Result<(), VcsError> {
    let log = log_of_entries();
    let args = [
        "update-ref",
        "--create-reflog",
        "-m",
        "rwv",
        &log,
        id.as_str(),
    ];
    let mut git = git_command();
    for (key, value) in FALLBACK_IDENTITY {
        git.env(key, value);
    }
    let out = git
        .args(args)
        .current_dir(store)
        .output()
        .map_err(|e| VcsError::io(format!("failed to run git {args:?}"), e))?;
    match out.status.success() {
        true => Ok(()),
        false => {
            let said = String::from_utf8_lossy(&out.stderr).into_owned();
            let failed = super::records::failed(&args, store, said);
            Err(in_the_way(failed, &files_held(store, &[log], false)))
        }
    }
}

/// `failed`, with the locks that stand where git would make its own: it doesn't
/// name them itself in every storage.
fn in_the_way(failed: VcsError, files: &[PathBuf]) -> VcsError {
    match failed {
        VcsError::Failed { what, detail, ran } if !files.is_empty() => {
            let files: Vec<_> = files.iter().map(|f| f.display().to_string()).collect();
            VcsError::Failed {
                what,
                detail: format!("{}\nin its way: {}", detail.trim_end(), files.join(", ")),
                ran,
            }
        }
        failed => failed,
    }
}

/// The files a transaction over the refs `names` holds while it's prepared.
/// Git makes each so that it fails where one stands, so those that stand while
/// it is are its own.
fn files_held(store: &Path, names: &[String], removes: bool) -> Vec<PathBuf> {
    let mut held = Vec::new();
    if store.join("reftable").is_dir() {
        held.push(store.join("reftable").join("tables.list.lock"));
    } else {
        held.extend(names.iter().map(|name| store.join(format!("{name}.lock"))));
        let head = std::fs::read_to_string(store.join("HEAD")).ok();
        let head = head.as_deref().and_then(|head| head.strip_prefix("ref:"));
        if head.is_some_and(|head| names.iter().any(|name| name == head.trim())) {
            held.push(store.join("HEAD.lock"));
        }
        if removes {
            held.push(store.join("packed-refs.lock"));
            held.push(store.join("packed-refs.new"));
        }
    }
    held.retain(|file| file.symlink_metadata().is_ok());
    held
}

/// Git ends it, and removes its locks, when `input` closes. No other child may
/// hold that end open, or git waits on after this process is gone.
struct Transaction {
    store: PathBuf,
    git: Child,
    process: Process,
    input: Option<ChildStdin>,
    answers: BufReader<ChildStdout>,
    /// A file, since a hook may say more than a pipe holds.
    said: std::fs::File,
    files: Vec<PathBuf>,
}

const ARGS: [&str; 7] = [
    "update-ref",
    "--no-deref",
    "--create-reflog",
    "--stdin",
    "-z",
    "-m",
    "rwv",
];

impl Transaction {
    fn start(store: PathBuf, why: &str) -> Result<Self, VcsError> {
        let failed = |e| VcsError::io(format!("failed to run git {ARGS:?}"), e);
        let said = tempfile::tempfile().map_err(failed)?;
        let mut args = ARGS;
        args[6] = why;
        let mut git = git_command()
            .args(args)
            .current_dir(&store)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(said.try_clone().map_err(failed)?.into())
            .spawn()
            .map_err(failed)?;
        let process = Process {
            pid: git.id(),
            born: process_birth(git.id()),
        };
        let input = git.stdin.take();
        let answers = BufReader::new(git.stdout.take().expect("stdout was piped"));
        Ok(Self {
            store,
            git,
            process,
            input,
            answers,
            said,
            files: Vec::new(),
        })
    }

    /// A git that has ended takes nothing in, and why is in what it said.
    fn say(&mut self, words: &[u8]) -> Result<(), VcsError> {
        let input = self.input.as_mut().expect("it's open until git is let go");
        match input.write_all(words).and_then(|()| input.flush()) {
            Ok(()) => Ok(()),
            Err(_) => Err(self.refused()),
        }
    }

    fn hears(&mut self, answer: &str) -> Result<(), VcsError> {
        let mut line = String::new();
        match self.answers.read_line(&mut line) {
            Ok(_) if line.trim_end() == answer => Ok(()),
            _ => Err(self.refused()),
        }
    }

    fn refused(&mut self) -> VcsError {
        self.end();
        let mut said = Vec::new();
        let read = self.said.seek(SeekFrom::Start(0));
        let _ = read.and_then(|_| self.said.read_to_end(&mut said));
        let said = String::from_utf8_lossy(&said).trim().to_owned();
        let said = match said.is_empty() {
            true => "it ended without a word".to_owned(),
            false => said,
        };
        super::records::failed(&ARGS[..4], &self.store, said)
    }

    /// Close its input and wait until it has ended, its locks gone with it.
    fn end(&mut self) {
        self.input = None;
        let _ = self.git.wait();
    }
}

impl PreparedRefs for Transaction {
    fn store(&self) -> &Path {
        &self.store
    }

    fn process(&self) -> &Process {
        &self.process
    }

    fn files(&self) -> &[PathBuf] {
        &self.files
    }

    fn commit(mut self: Box<Self>, _: &Numbered) -> Result<(), VcsError> {
        self.say(b"commit\0")?;
        self.hears("commit: ok")?;
        self.end();
        Ok(())
    }

    fn give_up(mut self: Box<Self>, _: &Numbered) {
        self.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// This test's own process and one it started stand for whatever has the
    /// number of a git that ended long ago.
    #[test]
    fn a_later_process_with_the_number_of_an_ended_one_is_not_taken_for_it() {
        let pid = std::process::id();
        let born = process_birth(pid);
        let runs = |born: Option<&str>| {
            let born = born.map(str::to_owned);
            !ref_writes().ended(&Process { pid, born })
        };
        assert!(runs(born.as_deref()));
        assert!(runs(None), "one whose beginning nobody noted");
        if born.is_none() {
            return crate::report_skip("this platform doesn't say when a process began");
        }
        assert!(!runs(Some("when the one before began")));
        let mut child = crate::test_env::command("git")
            .arg("--version")
            .spawn()
            .unwrap();
        let began = process_birth(child.id());
        let ended = Process {
            pid: child.id(),
            born: began,
        };
        child.wait().unwrap();
        assert!(ref_writes().ended(&ended));
    }
}
