//! Refs of one store moved together by one `git update-ref --stdin`, which
//! holds its locks between its `prepare` and its `commit`.

use super::bracket::process_birth;
use super::records::FALLBACK_IDENTITY;
use super::untouched::refs;
use super::{git_command, remote_tracking, GitVcs, RwvRef, LOCAL_BRANCH_NAMESPACE};
use crate::liveness;
use crate::vcs::{
    CommitId, Logged, PreparedRefs, Process, RawRefName, RefMove, RefWrites, StandingRefs, VcsError,
};
use crate::whose::change::{BranchAt, RefAt, StoreAt};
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

    /// Git shows no line of a log that leads to a tag's own object, so there
    /// where the tag stands speaks alone, and one that somebody else brought
    /// there counts as the run's.
    fn logged(&self, at: &RefAt, to: &CommitId, run: &str) -> Result<Logged, VcsError> {
        let store = &at.store().0;
        if matches!(at, RefAt::Tag { .. }) {
            let of_a_commit = |(_, kind): &(_, Option<String>)| kind.as_deref() == Some("commit");
            if !refs::kinds(store, &[to])?.iter().all(of_a_commit) {
                return Ok(Logged::Last);
            }
        }
        Ok(match refs::newest_line_of(store, &spelled(at), run)? {
            Some((led_to, _)) if led_to != *to => Logged::No,
            Some((_, 0)) => Logged::Last,
            Some(_) => Logged::ThenOthers,
            None => Logged::No,
        })
    }

    fn branches_on(&self, store: &StoreAt, commit: &CommitId) -> Result<Vec<RefAt>, VcsError> {
        let names = refs::names_on(&store.0, LOCAL_BRANCH_NAMESPACE, commit)?.into_iter();
        let branch = |name: String| {
            RefAt::Branch(BranchAt {
                store: store.clone(),
                branch: RawRefName::new(name),
            })
        };
        Ok(names.map(branch).collect())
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
        let names: Vec<_> = moves.iter().map(|one| spelled(&one.at)).collect();
        let removes = moves.iter().any(|one| one.to.is_none());
        let locks = locks_of(&store, &names, removes);
        let mut transaction = Transaction::start(store, why, locks)?;
        transaction.say(&input)?;
        transaction.hears("start: ok")?;
        transaction.hears("prepare: ok")?;
        transaction.files = standing(&transaction.locks);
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
        false => Err(super::records::failed(
            &args,
            store,
            beside_what_stands(
                &String::from_utf8_lossy(&out.stderr),
                &locks_of(store, std::slice::from_ref(&log), false),
            ),
        )),
    }
}

/// What git said, with those of `locks` that stand where it would make its own:
/// it doesn't name them itself in every storage.
fn beside_what_stands(complaints: &str, locks: &[PathBuf]) -> String {
    let mut told = complaints.trim_end().to_owned();
    for lock in standing(locks) {
        told.push_str(&format!("\nin its way: {}", lock.display()));
    }
    told
}

/// The files git makes to lock the refs `names`. It makes each so that it fails
/// where one stands, so those that stand while it holds them are its own.
fn locks_of(store: &Path, names: &[String], removes: bool) -> Vec<PathBuf> {
    if store.join("reftable").is_dir() {
        return vec![store.join("reftable").join("tables.list.lock")];
    }
    let of_a_ref = |name: &String| store.join(format!("{name}.lock"));
    let mut locks: Vec<PathBuf> = names.iter().map(of_a_ref).collect();
    let head = std::fs::read_to_string(store.join("HEAD")).ok();
    let head = head.as_deref().and_then(|head| head.strip_prefix("ref:"));
    if head.is_some_and(|head| names.iter().any(|name| name == head.trim())) {
        locks.push(store.join("HEAD.lock"));
    }
    if removes {
        locks.push(store.join("packed-refs.lock"));
        locks.push(store.join("packed-refs.new"));
    }
    locks
}

fn standing(files: &[PathBuf]) -> Vec<PathBuf> {
    let stands = |file: &&PathBuf| file.symlink_metadata().is_ok();
    files.iter().filter(stands).cloned().collect()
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
    complaints: std::fs::File,
    locks: Vec<PathBuf>,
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
    fn start(store: PathBuf, why: &str, locks: Vec<PathBuf>) -> Result<Self, VcsError> {
        let failed = |e| VcsError::io(format!("failed to run git {ARGS:?}"), e);
        let complaints = tempfile::tempfile().map_err(failed)?;
        let mut args = ARGS;
        args[6] = why;
        let mut git = git_command()
            .args(args)
            .current_dir(&store)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(complaints.try_clone().map_err(failed)?.into())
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
            complaints,
            locks,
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
        let mut complaints = Vec::new();
        let read = self.complaints.seek(SeekFrom::Start(0));
        let _ = read.and_then(|_| self.complaints.read_to_end(&mut complaints));
        let complaints = beside_what_stands(&String::from_utf8_lossy(&complaints), &self.locks);
        super::records::failed(&ARGS[..4], &self.store, complaints)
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
    use crate::writer::on_disk::sample::{git, Weave};

    /// Of an annotated one git's log shows nothing, whoever moved it.
    #[test]
    fn a_tag_is_told_by_its_log_where_that_leads_to_a_commit_and_else_by_where_it_stands() {
        for storage in crate::git::ref_storages() {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), storage);
            let a = weave.dir.join("a");
            git(&a, &["tag", "-a", "-m", "another", "another", "refs/x/two"]);
            let another = CommitId::parse(&git(&a, &["rev-parse", "refs/tags/another"])).unwrap();
            let two = weave.commit("a", "two");
            let tag = |name: &str| RefAt::Tag {
                store: weave.store("a"),
                tag: RawRefName::new(name),
            };
            let logged = |name: &str, to: &CommitId| {
                let update = ["update-ref", "--create-reflog", "-m", "of this run"];
                let name = [&format!("refs/tags/{name}"), to.as_str()].map(str::to_owned);
                git(&a, &[&update[..], &[&name[0], &name[1]]].concat());
                let name = name[0].trim_start_matches("refs/tags/");
                ["of this run", "of another"].map(|run| ref_writes().logged(&tag(name), to, run))
            };
            let [ours, theirs] = logged("light", &two).map(Result::unwrap);
            assert_eq!((ours, theirs), (Logged::Last, Logged::No));
            let [ours, theirs] = logged("tag", &another).map(Result::unwrap);
            assert_eq!((ours, theirs), (Logged::Last, Logged::Last));
        }
    }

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
