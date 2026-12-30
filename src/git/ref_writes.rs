//! Refs of one store moved together by one `git update-ref --stdin`, which
//! holds its locks between its `prepare` and its `commit`.

use super::bracket::process_birth;
use super::bring;
use super::records::FALLBACK_IDENTITY;
use super::untouched::refs;
use super::{
    git_command, remote_tracking, topology, view, GitCommand, GitVcs, RwvRef,
    LOCAL_BRANCH_NAMESPACE,
};
use crate::durable_file::{is_emptied, replace_refining};
use crate::liveness;
use crate::path_spelling::{native_relative, CanonicalPath};
use crate::vcs::{
    CommitId, ListedRefs, Logged, MadeHold, OnCommit, PreparedRefs, Process, RawRefName, RefMove,
    RefWrites, StandingRefs, Vcs as _, VcsError,
};
use crate::whose::change::{BranchAt, CheckoutAt, RefAt, StoreAt};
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

impl StandingRefs for GitVcs {
    fn stands(&self, at: &RefAt) -> Result<Option<CommitId>, VcsError> {
        if let RefAt::Head { store, checkout } = at {
            return lone_head(store, checkout);
        }
        refs::stands(&at.store().0, &self.full_name(at)?)
    }

    fn listed(&self, store: &StoreAt) -> Result<ListedRefs, VcsError> {
        refs::listed(&store.0, "refs/")
    }

    fn stands_among(&self, listed: &ListedRefs, at: &RefAt) -> Result<Option<CommitId>, VcsError> {
        refs::stands_among(listed, &at.store().0, &self.full_name(at)?)
    }

    /// What lies outside `refs/` is a checkout's. By its case alone a name is
    /// told from another only on some disks.
    fn full_name(&self, at: &RefAt) -> Result<String, VcsError> {
        let (tags, remotes) = ("refs/tags/", "refs/remotes/");
        let restore_points = format!("{}/", RwvRef::Backup.namespace());
        let (store, spelled) = match at {
            RefAt::Branch(at) => return Ok(format!("{LOCAL_BRANCH_NAMESPACE}{}", at.branch)),
            RefAt::Head { store, checkout } => {
                let head = head_of(store, checkout)?;
                return Ok(head.replace(HOME, "HEAD"));
            }
            RefAt::Tag { tag, .. } => return Ok(format!("{tags}{tag}")),
            RefAt::RemoteCopy(at) => return Ok(remote_tracking(&at.remote, at.branch.as_str())),
            RefAt::RestorePoint { name, .. } => return Ok(format!("{restore_points}{name}")),
            RefAt::Other { store, spelled } => (store, spelled),
        };
        let folded = spelled.to_lowercase();
        let kinds = [LOCAL_BRANCH_NAMESPACE, tags, remotes, &restore_points];
        match folded.starts_with("refs/") && !kinds.iter().any(|kind| folded.starts_with(kind)) {
            true => Ok(spelled.clone()),
            false => Err(VcsError::unreadable(
                &store.0,
                format!("{spelled} is of a kind that has to be named as what it is"),
            )),
        }
    }

    /// Git shows no line of a log that leads to a tag's own object, so there
    /// where the tag stands speaks alone, and one that somebody else brought
    /// there counts as the run's.
    fn logged(
        &self,
        store: &StoreAt,
        led: &[(&RefAt, &CommitId)],
        run: &str,
    ) -> Result<Vec<Result<Logged, VcsError>>, VcsError> {
        let store = &store.0;
        let of_tags = led.iter().filter(|(at, _)| matches!(at, RefAt::Tag { .. }));
        let mut speaks_alone: BTreeSet<CommitId> = of_tags.map(|(_, to)| (*to).clone()).collect();
        if !speaks_alone.is_empty() {
            let kinds = refs::kinds(store, &speaks_alone.iter().collect::<Vec<_>>())?;
            let commits = kinds.into_iter();
            for (id, _) in commits.filter(|(_, kind)| kind.as_deref() == Some("commit")) {
                speaks_alone.remove(&id);
            }
        }
        let names = led.iter().map(|(at, _)| self.full_name(at));
        let names: Vec<String> = names.collect::<Result<_, _>>()?;
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let newest = refs::newest_lines_of(store, &names, run).into_iter();
        let logged = led.iter().zip(newest).map(|((at, to), newest)| {
            if matches!(at, RefAt::Tag { .. }) && speaks_alone.contains(to) {
                return Ok(Logged::Last);
            }
            Ok(match newest? {
                Some((led_to, _)) if led_to != **to => Logged::No,
                Some((_, 0)) => Logged::Last,
                Some(_) => Logged::ThenOthers,
                None => Logged::No,
            })
        });
        Ok(logged.collect())
    }

    fn branches_on(
        &self,
        store: &StoreAt,
        commits: &BTreeSet<CommitId>,
    ) -> Result<Vec<(RefAt, CommitId)>, VcsError> {
        let listed = refs::listed(&store.0, LOCAL_BRANCH_NAMESPACE)?
            .0
            .into_iter();
        let on = listed.filter_map(|(name, tip)| {
            let name = name.strip_prefix(LOCAL_BRANCH_NAMESPACE)?.to_owned();
            let tip = tip.ok().filter(|tip| commits.contains(tip))?;
            let store = store.clone();
            let branch = RawRefName::new(name);
            Some((RefAt::Branch(BranchAt { store, branch }), tip))
        });
        Ok(on.collect())
    }

    fn is_named(&self, store: &StoreAt, commit: &CommitId) -> Result<bool, VcsError> {
        for namespace in [LOCAL_BRANCH_NAMESPACE, "refs/tags/", "refs/remotes/"] {
            if !refs::names_with(&store.0, namespace, commit)?.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn is_built_on(
        &self,
        store: &StoreAt,
        commit: &CommitId,
        on: &CommitId,
    ) -> Result<bool, VcsError> {
        bring::is_ancestor(&store.0, on, commit)
    }

    fn held_texts(&self, store: &StoreAt) -> Result<Vec<String>, VcsError> {
        refs::logged_messages(&store.0, &log_of_entries())
    }
}

impl RefWrites for GitVcs {
    /// A commit with every one of `commits` as a parent holds them all by one
    /// ref. A tag has no place among a commit's parents, so the log alone holds
    /// it, with the commit it names held as any.
    fn make_hold(
        &self,
        _: &Numbered,
        store: &StoreAt,
        commits: &BTreeSet<CommitId>,
        beside: &BTreeSet<&str>,
        text: &str,
    ) -> Result<MadeHold, VcsError> {
        let store = &store.0;
        let mut parents = Vec::new();
        let mut held = Vec::new();
        for (id, kind) in refs::kinds(store, &commits.iter().collect::<Vec<_>>())? {
            match kind.as_deref() {
                Some("commit") => parents.push(id),
                Some(_) => held.push(id),
                None => {
                    return Err(VcsError::NotInStore {
                        repo: store.clone(),
                        id: id.as_str().to_owned(),
                    })
                }
            }
        }
        let beside = beside.iter().map(|id| format!("100644 blob {id}\t{id}\n"));
        let beside: String = beside.collect();
        let tree = GitVcs::run_with_stdin(["mktree"], store, beside.as_bytes())?;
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
        let last = super::records::commit_id(&made, &args, store)?;
        let files = [tree.trim(), last.as_str()].into_iter();
        Ok(MadeHold {
            files: files.flat_map(|id| loose(store, id)).collect(),
            first: held,
            last,
        })
    }

    fn prepare_to_hold(
        &self,
        _: &Numbered,
        store: &StoreAt,
        id: &CommitId,
    ) -> Result<Box<dyn PreparedRefs>, VcsError> {
        let log = log_of_entries();
        let update = format!("{ITSELF}update {log}\0{id}\0\0");
        prepared(store, &[], &[log], update, "rwv", &FALLBACK_IDENTITY)
    }

    fn prepare(
        &self,
        _: &Numbered,
        store: &StoreAt,
        moves: &[(RefMove, Option<CheckoutAt>)],
        why: &str,
    ) -> Result<Box<dyn PreparedRefs>, VcsError> {
        let mut updates = String::new();
        let mut names = Vec::new();
        let mut checkouts: Vec<&CheckoutAt> = Vec::new();
        let is_of_tables = store.0.join("reftable").is_dir();
        // One that is on no branch comes first, and git runs in it.
        let is_lone = |(one, _): &&(RefMove, _)| matches!(one.at, RefAt::Head { .. });
        let (lone, others): (Vec<_>, Vec<_>) = moves.iter().partition(is_lone);
        for (one, checkout) in lone.into_iter().chain(others) {
            let name = self.full_name(&one.at)?;
            if name.contains('\0') {
                return Err(VcsError::unreadable(
                    &store.0,
                    format!("{name:?} is no ref"),
                ));
            }
            let checkout = checkout.as_ref().filter(|at| at.0.is_dir());
            checkouts.extend(checkout);
            // By its HEAD git writes the log of a checkout that it doesn't run in,
            // which it can't write in tables. That it's still on this branch is
            // for the caller to see, once this is locked.
            if let (RefAt::Head { .. }, Some(at), Some(from), Some(to)) =
                (&one.at, checkout, &one.from, &one.to)
            {
                // Git takes its own HEAD under no other name, and in tables no
                // other's under any.
                let head = match checkouts.len() {
                    1 => "HEAD".to_owned(),
                    _ if is_of_tables => {
                        let why = "it's on no branch, and in tables git moves the HEAD of only \
                                   one checkout in one go";
                        return Err(VcsError::unreadable(&at.0, why));
                    }
                    _ => head_of(store, at)?,
                };
                updates += &format!("{ITSELF}update {head}\0{to}\0{from}\0");
                names.push(name);
                continue;
            }
            let by_its_head = checkout.filter(|_| checkouts.len() > 1 && !is_of_tables);
            if let (Some(at), Some(from), Some(to)) = (by_its_head, &one.from, &one.to) {
                let head = head_of(store, at)?;
                updates += &format!("update {head}\0{to}\0{from}\0");
                names.push(name);
                continue;
            }
            updates += ITSELF;
            updates += &match (&one.from, &one.to) {
                (Some(from), Some(to)) => format!("update {name}\0{to}\0{from}\0"),
                (None, Some(to)) => format!("create {name}\0{to}\0"),
                (Some(from), None) => format!("delete {name}\0{from}\0"),
                (None, None) => format!("verify {name}\0\0"),
            };
            names.push(name);
        }
        prepared(store, &checkouts, &names, updates, why, &[])
    }

    /// Not with the refs that move: in tables git takes another checkout's there,
    /// answers yes and writes nothing.
    fn keep_tip(&self, _: &Numbered, at: &CheckoutAt, tip: &CommitId) -> Result<(), VcsError> {
        let args = ["update-ref", "--no-deref", "ORIG_HEAD", tip.as_str()];
        GitVcs::run(args, &at.0).map(drop)
    }

    fn kept_in(&self, store: &StoreAt, refs: &[RefAt]) -> Vec<PathBuf> {
        let mut kept = vec![log_of_entries()];
        let mut folders = vec![store.0.clone()];
        for at in refs {
            match at {
                RefAt::Head { store, checkout } => folders.extend(own_folder(store, &checkout.0)),
                named => kept.extend(self.full_name(named)),
            }
        }
        let is_of_tables = store.0.join("reftable").is_dir();
        let mut files = Vec::new();
        for folder in folders {
            if is_of_tables {
                let tables = folder.join("reftable");
                let names = std::fs::read_dir(&tables).into_iter().flatten().flatten();
                files.extend(names.map(|name| name.path()));
                files.push(tables);
            }
            files.extend(["HEAD", "ORIG_HEAD", "logs/HEAD", "logs"].map(|name| folder.join(name)));
            files.push(folder);
        }
        if !is_of_tables {
            files.push(store.0.join("packed-refs"));
            for name in kept {
                let name = native_relative(&name);
                for file in [store.0.join(&name), store.0.join("logs").join(&name)] {
                    let up = file
                        .ancestors()
                        .take_while(|at| at.strip_prefix(&store.0).is_ok());
                    files.extend(up.map(Path::to_path_buf));
                }
            }
        }
        files
    }

    /// Those a pack has were on the disk before it had its name. None is asked for
    /// of a remote.
    fn new_object_files(
        &self,
        store: &StoreAt,
        made: &BTreeSet<CommitId>,
        from: &BTreeSet<CommitId>,
    ) -> Result<Vec<PathBuf>, VcsError> {
        let args = ["rev-list", "--objects", "--unpacked", "--missing=allow-any"];
        let mut args = args.to_vec();
        args.extend(made.iter().map(CommitId::as_str));
        args.extend(["--not", "--branches"]);
        args.extend(from.iter().map(CommitId::as_str));
        let listed = GitVcs::run(args, &store.0)?;
        let ids = listed.lines().filter_map(|line| line.split(' ').next());
        Ok(ids.flat_map(|id| loose(&store.0, id)).collect())
    }

    fn has_empty_head(&self, at: &CheckoutAt) -> bool {
        head_file(at).is_some_and(|head| is_emptied(&head))
    }

    fn fill_head(&self, _: &Numbered, at: &CheckoutAt, on: &OnCommit) -> Result<(), VcsError> {
        let head = head_file(at).ok_or_else(|| VcsError::unreadable(&at.0, "it leads nowhere"))?;
        let text = match &on.branch {
            Some(branch) => format!("ref: {LOCAL_BRANCH_NAMESPACE}{branch}\n"),
            None => format!("{}\n", on.commit),
        };
        let written = replace_refining(&head, text.as_bytes());
        written.map_err(|e| VcsError::unreadable(&head, format!("{e:#}")))
    }

    fn has_empty_log(&self, store: &StoreAt) -> bool {
        is_emptied(&store.0.join(native_relative(&log_of_entries())))
    }

    /// Git refuses to set a ref whose file is empty, and to delete it.
    fn mend_log(&self, _: &Numbered, store: &StoreAt) -> Result<bool, VcsError> {
        let name = native_relative(&log_of_entries());
        let file = store.0.join(&name);
        let io = |e| VcsError::io(format!("failed to mend {}", file.display()), e);
        let log = std::fs::read_to_string(store.0.join("logs").join(&name)).unwrap_or_default();
        let led_to = log.lines().rev().filter_map(|line| line.split(' ').nth(1));
        let led_to: Vec<CommitId> = led_to.filter_map(|id| CommitId::parse(id).ok()).collect();
        let kinds = refs::kinds(&store.0, &led_to.iter().collect::<Vec<_>>())?;
        let mut kinds = kinds.into_iter();
        let last = kinds.find(|(_, kind)| kind.as_deref() == Some("commit"));
        let Some((last, _)) = last else {
            if !is_emptied(&file) {
                return Err(VcsError::unreadable(&file, "it was written in between"));
            }
            std::fs::remove_file(&file).map_err(io)?;
            return Ok(false);
        };
        let written = replace_refining(&file, format!("{last}\n").as_bytes());
        written.map_err(|e| VcsError::unreadable(&file, format!("{e:#}")))?;
        Ok(true)
    }

    fn ended(&self, process: &Process) -> bool {
        let numbered = liveness::body_of(process.pid, &liveness::host());
        let another = |born: &String| process_birth(process.pid).as_ref() != Some(born);
        liveness::holder_is_gone(&numbered) || process.born.as_ref().is_some_and(another)
    }

    /// Whatever a hook left running in the background has it in its environment
    /// for good, so one that has ended waits for nobody.
    fn waits_for_us(&self) -> Option<Process> {
        let told = std::env::var("RWV_WRITING").ok()?;
        let (pid, born) = told.split_once(' ').unwrap_or((&told, ""));
        let process = Process {
            pid: pid.parse().ok()?,
            born: Some(born.to_owned()).filter(|born| !born.is_empty()),
        };
        (!self.ended(&process)).then_some(process)
    }
}

/// By the files alone, for git answers nothing where one of them has no text.
fn head_file(at: &CheckoutAt) -> Option<PathBuf> {
    let own = GitVcs.untouched().leads_to(&at.0).ok()?;
    let own = own.unwrap_or_else(|| super::store_path_in(&at.0));
    Some(own.join("HEAD"))
}

/// Where the object `id` lies in a file of its own, and the folders it's in.
fn loose(store: &Path, id: &str) -> [PathBuf; 3] {
    let objects = store.join("objects");
    let (folder, name) = id.split_at(id.len().min(2));
    let folder = objects.join(folder);
    [folder.join(name), folder, objects]
}

/// Before a line, has git take the ref it names and none that this leads to.
const ITSELF: &str = "option no-deref\0";

/// The folder of git's own for the checkout at `at`, which is one of `store`.
fn own_folder(store: &StoreAt, at: &Path) -> Result<PathBuf, VcsError> {
    let of = topology::of(at)?;
    if CanonicalPath::of(&of.common_dir) != CanonicalPath::of(&store.0) {
        // The checkout of a weave that was copied still leads to the first.
        let why = format!("it's no checkout of {store}, by its own .git");
        return Err(VcsError::unreadable(at, why));
    }
    Ok(of.git_dir.clone())
}

/// The commit that the checkout at `at` is on without a branch.
fn lone_head(store: &StoreAt, at: &CheckoutAt) -> Result<Option<CommitId>, VcsError> {
    if !at.0.is_dir() {
        return Ok(None);
    }
    let layout = view::Layout {
        dir: &at.0,
        private_dir: &own_folder(store, &at.0)?,
        common_dir: &store.0,
    };
    if view::symbolic_head(&layout, store.0.join("reftable").is_dir())?.is_some() {
        return Ok(None);
    }
    let args = ["rev-parse", "--verify", "HEAD"];
    let head = GitVcs::run_trimmed(args, &at.0)?;
    super::records::commit_id(&head, &args, &at.0).map(Some)
}

/// What the HEAD of a store's own checkout is called in the others.
const HOME: &str = "main-worktree/HEAD";

/// The name that the HEAD of the checkout at `at` has in all others.
fn head_of(store: &StoreAt, at: &CheckoutAt) -> Result<String, VcsError> {
    let folder = CanonicalPath::of(&own_folder(store, &at.0)?).into_path_buf();
    let store = CanonicalPath::of(&store.0);
    let linked = folder.strip_prefix(store.as_path().join("worktrees"));
    Ok(match linked.ok().and_then(Path::to_str) {
        Some(linked) => format!("worktrees/{linked}/HEAD"),
        None => HOME.to_owned(),
    })
}

/// `updates` prepared by a git that has locked the refs `names`. It runs in the
/// first of `checkouts`, which are on some of them.
fn prepared(
    store: &StoreAt,
    checkouts: &[&CheckoutAt],
    names: &[String],
    updates: String,
    why: &str,
    identity: &[(&str, &str)],
) -> Result<Box<dyn PreparedRefs>, VcsError> {
    let removes = updates.split('\0').any(|word| word.starts_with("delete "));
    let run_in = match checkouts.first() {
        Some(at) => at.0.clone(),
        None => refs::where_a_person_types(&store.0)?,
    };
    let others = checkouts.iter().skip(1).map(|at| at.0.as_path());
    let folders = [run_in.as_path()].into_iter().chain(others);
    let folders: Result<Vec<_>, _> = folders.map(|at| own_folder(store, at)).collect();
    let locks = locks_of(&store.0, &folders?, names, removes);
    let mut transaction = Transaction::start(store.0.clone(), &run_in, why, locks, identity)?;
    transaction.say(format!("start\0{updates}prepare\0").as_bytes())?;
    transaction.hears("start: ok")?;
    transaction.hears("prepare: ok")?;
    transaction.files = standing(&transaction.locks);
    Ok(Box::new(transaction))
}

/// What git said, with those of `locks` that stand where it would make its own:
/// it doesn't name them itself in every storage.
fn beside_what_stands(complaints: &str, locks: &[PathBuf]) -> String {
    let mut told = complaints.trim_end().to_owned();
    for lock in standing(locks) {
        told.push_str(&format!(
            "\nin its way: {}, which can be removed once no git runs there",
            lock.display()
        ));
    }
    told
}

/// The files git makes to lock the refs `names`. It makes each so that it fails
/// where one stands, so those that stand while it holds them are its own. The
/// HEAD of a checkout with its own folder among `git_dirs` is one of them where
/// that leads to one of them; that of another checkout never is.
fn locks_of(store: &Path, git_dirs: &[PathBuf], names: &[String], removes: bool) -> Vec<PathBuf> {
    let of_tables = |of: &Path| of.join("reftable").join("tables.list.lock");
    if store.join("reftable").is_dir() {
        let mut locks = vec![of_tables(store)];
        locks.extend(git_dirs.iter().map(|git_dir| of_tables(git_dir)));
        locks.dedup();
        return locks;
    }
    let of_a_ref = |name: &String| store.join(native_relative(&format!("{name}.lock")));
    let mut locks: Vec<PathBuf> = names.iter().map(of_a_ref).collect();
    for git_dir in git_dirs {
        let head = std::fs::read_to_string(git_dir.join("HEAD")).ok();
        let head = head.as_deref().and_then(|head| head.strip_prefix("ref:"));
        if head.is_some_and(|head| names.iter().any(|name| name == head.trim())) {
            locks.push(git_dir.join("HEAD.lock"));
        }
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

/// Have a hook that `git` runs tell an rwv it starts who waits for it.
pub(super) fn by_a_writer(git: &mut GitCommand) -> &mut GitCommand {
    let us = std::process::id();
    let born = process_birth(us).unwrap_or_default();
    git.env("RWV_WRITING", &format!("{us} {born}"))
}

const ARGS: [&str; 4] = ["update-ref", "--create-reflog", "--stdin", "-z"];

impl Transaction {
    fn start(
        store: PathBuf,
        run_in: &Path,
        why: &str,
        locks: Vec<PathBuf>,
        identity: &[(&str, &str)],
    ) -> Result<Self, VcsError> {
        let failed = |e| VcsError::io(format!("failed to run git {ARGS:?}"), e);
        let complaints = tempfile::tempfile().map_err(failed)?;
        let args = [&ARGS[..], &["-m", why]].concat();
        let mut git = git_command();
        for (key, value) in identity {
            git.env(key, value);
        }
        let mut git = by_a_writer(&mut git)
            .args(args)
            .current_dir(run_in)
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
        super::records::failed(&ARGS, &self.store, complaints)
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

    #[test]
    fn a_lock_of_a_ref_is_spelled_with_the_separator_of_the_host_throughout() {
        let store = Path::new("store");
        let names = ["refs/rwv/entries/log".to_owned()];
        let locks = locks_of(store, &[], &names, false);
        let native: PathBuf = ["store", "refs", "rwv", "entries", "log.lock"]
            .iter()
            .collect();
        assert_eq!(locks.len(), 1);
        assert_eq!(locks[0], native);
        assert_eq!(locks[0].to_str(), native.to_str());
    }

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
                ["of this run", "of another"].map(|run| {
                    let logged = ref_writes().logged(&weave.store("a"), &[(&tag(name), to)], run);
                    logged.unwrap().swap_remove(0)
                })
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
