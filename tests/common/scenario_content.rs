//! The check every step rwv runs is held to for what the working trees hold,
//! on where [`CONTENT_VAR`] or [`COLLISIONS_VAR`] is set and off by default,
//! so a plain run of the scenarios costs what it did before it.
//!
//! - **content lost**: a file a checkout held before the step whose content
//!   no commit there holds (an edit to a tracked file, a staged change or an
//!   untracked file) is after the step still in its place, or its content is
//!   somewhere it can be had again: a commit, a restore point or a stash some
//!   ref of one of the repo's stores reaches, the index or a file of any
//!   checkout of the repo. Compared by content, so a file that moved along, a
//!   checkout carried to another weave included, counts as kept. A step that
//!   names the path in `may_drop` is not held to it.
//!
//! - **canary**: before every step, each checkout of every live place that
//!   lacks one gets an untracked file, [`CANARY_UNTRACKED`], with content no
//!   other file of the sandbox has, so every scenario has something to lose.
//!
//! - **collision run**: with [`COLLISIONS_VAR`] set, every scenario run with
//!   [`super::scenario_runner::run`] runs twice. The first run, undisturbed,
//!   records each path a step adds to the tree a checkout has checked out.
//!   In the second, before each such step rwv runs, an untracked file with
//!   other content is put at each of those paths; the step must keep it or
//!   refuse with it in place. Only what the invariants and this check find
//!   counts in the second run: an outcome the scenario expects need not hold
//!   once a collision changed what a step met.
//!
//! - **run again, or start over**: where a step goes otherwise than the
//!   scenario expects (an outcome or a claim unmet) with what was planted
//!   still in its place, the step's outcome is put down to what was planted:
//!   what the step did kept the planted files, a refusal over them included.
//!   Where it left every ref, lock, record, head, op record and working tree
//!   as it found them, the planted files are taken away and it runs again.
//!   Else the scenario starts over in a fresh sandbox with every canary taken
//!   away before that step, or before the step that started a process held
//!   through it, and nothing planted for it. Where such a step goes otherwise
//!   again, the cause lies earlier, and the scenario starts over with nothing
//!   planted up to it. Each is announced on stderr and tallied in the file
//!   [`TALLY_VAR`] names, by step and the refusal it gave. Only a scenario
//!   with a sandbox of its own is planted in, since only it can start over:
//!   one run in a sandbox its caller built and reads afterwards gets no
//!   canary and no collision.
//!
//! - **known losses**: a loss the `content` entries of `tests/known-failures.tsv` list, by scenario, step and
//!   path, is announced on stderr and not counted; a listed loss that does
//!   not happen when its scenario runs fails that run, so the list cannot go
//!   stale. A loss counts only where plain git would have kept the file.
//!
//! What it does not check, each a place where git keeps nothing either or
//! the file is rwv's own:
//! - an ignored file, which it neither plants nor reads: git's merge and
//!   rebase write over one, and removing a worktree takes it along;
//! - the index and the conflicted files of a checkout with a merge, rebase,
//!   pick or revert stopped in it: the operation's own output, which its
//!   continue, a side the operator picks or its abort write over, as `git
//!   checkout --ours`, `--theirs` and `--abort` do;
//! - a project's `rwv.lock`, derived state rwv writes over when it relocks,
//!   and a file named `.rwv-*`, a record of rwv's own it rewrites or moves;
//! - what a step that is not rwv's drops: plain git, a printed git command
//!   run as printed, or a file a scenario writes by hand, each the
//!   operator's own act.
//!
//! What it cannot see: content in a checkout no live place holds, the
//! forge's own clones included; the inside of a repository nested in a
//! checkout, which status lists as one directory; a file that is neither a
//! regular file nor a symbolic link; a change in a file's mode alone;
//! content a step both creates and drops; content kept only in a reflog
//! other than the stash's, or in an object no ref reaches; and, in the
//! collision run, a path a step adds where the first run had something
//! already or where the checkout did not exist yet, and every path added
//! while a process is held at a pause point, when nothing is planted.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use super::scenario_sandbox::{Place, Repo, Sandbox};
use super::store_memory;

pub const CANARY_UNTRACKED: &str = "sandbox-canary.untracked";

/// Set to any value, the check and its canary are on.
pub const CONTENT_VAR: &str = "RWV_SCENARIO_CONTENT";

/// Set to any value, the check is on and every scenario
/// [`super::scenario_runner::run`] runs also runs its collision run.
pub const COLLISIONS_VAR: &str = "RWV_SCENARIO_COLLISIONS";

pub fn collisions_wanted() -> bool {
    std::env::var_os(COLLISIONS_VAR).is_some()
}

pub fn content_wanted() -> bool {
    std::env::var_os(CONTENT_VAR).is_some() || collisions_wanted()
}

/// What a failed run with the check on adds to its message: how to repeat
/// the one test with it on.
pub fn repeat_line() -> Option<String> {
    if !content_wanted() {
        return None;
    }
    let test = std::thread::current().name().unwrap_or("<test>").to_owned();
    let switch = if collisions_wanted() {
        COLLISIONS_VAR
    } else {
        CONTENT_VAR
    };
    Some(format!(
        "this ran with {switch} set; to repeat it alone: {switch}=1 cargo nextest run --release --features test-pause --test scenario -E 'test(={test})'"
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Held {
    Edited,
    Staged,
    Untracked,
}

impl fmt::Display for Held {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Held::Edited => "edited",
            Held::Staged => "staged",
            Held::Untracked => "untracked",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lost {
    pub place: Place,
    pub repo: Repo,
    pub path: String,
    pub held: Held,
}

impl fmt::Display for Lost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:?} {}: the {} file {} held what no commit holds, and it is neither in its place \
             nor anywhere a ref, a stash or a checkout keeps it",
            self.place,
            self.repo.name(),
            self.held,
            self.path
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    Plain,
    Collision,
}

/// A loss a check finds that is a fault of rwv's, filed and not yet fixed.
pub struct KnownLoss {
    pub scenario: &'static str,
    pub step: &'static str,
    pub path: &'static str,
    pub pass: Pass,
    pub bug: &'static str,
}

pub fn known_losses() -> &'static [KnownLoss] {
    static LISTED: std::sync::OnceLock<Vec<KnownLoss>> = std::sync::OnceLock::new();
    LISTED.get_or_init(|| {
        let leak = |text: &str| -> &'static str { Box::leak(text.to_owned().into_boxed_str()) };
        super::known_failures::here("content")
            .into_iter()
            .map(|row| {
                let mut parts = row.key.splitn(4, '/');
                let (scenario, pass, step, path) = (
                    parts.next().unwrap_or_default(),
                    parts.next().unwrap_or_default(),
                    parts.next().unwrap_or_default(),
                    parts.next().unwrap_or_default(),
                );
                KnownLoss {
                    scenario: leak(scenario),
                    step: leak(step),
                    path: leak(path),
                    pass: match pass {
                        "plain" => Pass::Plain,
                        "collision" => Pass::Collision,
                        other => panic!(
                            "tests/known-failures.tsv: {} names no pass: {other}",
                            row.key
                        ),
                    },
                    bug: leak(&row.cause),
                }
            })
            .collect()
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Content {
    File(Vec<u8>),
    Blob(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    place: Place,
    repo: Repo,
    path: String,
    held: Held,
    content: Content,
}

/// What every checkout holds that no commit holds, and the commit each has
/// checked out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Contents {
    items: Vec<Item>,
    heads: BTreeMap<(Place, Repo), String>,
}

fn checkouts(sandbox: &Sandbox) -> Vec<(Place, Repo, PathBuf)> {
    let mut found = Vec::new();
    for place in sandbox.live_places() {
        for repo in Repo::ALL {
            let checkout = sandbox.checkout(&place, repo);
            if checkout.join(".git").exists() {
                found.push((place.clone(), repo, checkout));
            }
        }
    }
    found
}

/// A file's content as git would hash it: a regular file's bytes, or the
/// target a symbolic link names; `None` for anything else or nothing.
fn read_content(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(path).ok()?;
        return Some(target.to_string_lossy().into_owned().into_bytes());
    }
    if meta.is_file() {
        return std::fs::read(path).ok();
    }
    None
}

pub fn contents(sandbox: &Sandbox) -> Contents {
    let mut contents = Contents::default();
    for (place, repo, checkout) in checkouts(sandbox) {
        let read = store_memory::of_working_tree(&checkout, || read_checkout(sandbox, &checkout));
        let Some((found, head)) = read else {
            continue;
        };
        if let Some(head) = head {
            contents.heads.insert((place.clone(), repo), head);
        }
        let lock = |path: &str| repo.is_project() && path == "rwv.lock";
        contents
            .items
            .extend(found.into_iter().filter(|(path, _, _)| !lock(path)).map(
                |(path, held, content)| Item {
                    place: place.clone(),
                    repo,
                    path,
                    held,
                    content,
                },
            ));
    }
    contents
}

type Found = (Vec<(String, Held, Content)>, Option<String>);

/// What the checkout at `checkout` holds that its commit does not, a file
/// named `.rwv-*` left out, and the commit it has checked out; `None` where
/// git cannot say.
fn read_checkout(sandbox: &Sandbox, checkout: &Path) -> Option<Found> {
    let out = sandbox.git(
        checkout,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ],
    );
    if !out.status.success() {
        return None;
    }
    let mut found = Vec::new();
    let mut head = None;
    let mut add = |path: &str, held: Held, content: Option<Content>| {
        if let Some(content) = content {
            found.push((path.to_owned(), held, content));
        }
    };
    let file = |path: &str| read_content(&checkout.join(path)).map(Content::File);
    let rwvs_own = |path: &str| {
        Path::new(path)
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(".rwv-"))
    };
    let stopped = stopped_in(checkout);
    for record in out.stdout.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let record = String::from_utf8_lossy(record);
        if let Some(oid) = record.strip_prefix("# branch.oid ") {
            if oid != "(initial)" {
                head = Some(oid.to_owned());
            }
            continue;
        }
        if let Some(path) = record.strip_prefix("? ") {
            if !path.ends_with('/') && !rwvs_own(path) {
                add(path, Held::Untracked, file(path));
            }
            continue;
        }
        let fields: Vec<&str> = record.splitn(9, ' ').collect();
        match fields.first() {
            Some(&"1") if fields.len() == 9 && !rwvs_own(fields[8]) => {
                let xy = fields[1].as_bytes();
                let (index_oid, path) = (fields[7], fields[8]);
                if matches!(xy[0], b'M' | b'A' | b'T') && !stopped {
                    add(
                        path,
                        Held::Staged,
                        Some(Content::Blob(index_oid.to_owned())),
                    );
                }
                if matches!(xy[1], b'M' | b'T' | b'A') {
                    add(path, Held::Edited, file(path));
                }
            }
            _ => {}
        }
    }
    Some((found, head))
}

/// Whether the checkout at `checkout` has a merge, a rebase, a pick or a
/// revert stopped in it: its git dir holds what git keeps for one.
fn stopped_in(checkout: &Path) -> bool {
    let dot_git = checkout.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        let Some(named) = std::fs::read_to_string(&dot_git)
            .ok()
            .and_then(|text| Some(PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim())))
        else {
            return false;
        };
        if named.is_absolute() {
            named
        } else {
            checkout.join(named)
        }
    };
    [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
    ]
    .iter()
    .any(|name| git_dir.join(name).exists())
}

/// The content of every item of `before` that is neither in its place in
/// `after` nor anywhere else it can be had again, the paths `may_drop`
/// names left out.
pub fn lost(
    sandbox: &Sandbox,
    before: &Contents,
    after: &Contents,
    may_drop: &[String],
) -> Vec<Lost> {
    let in_place = |item: &Item| match &item.content {
        Content::File(bytes) => {
            read_content(&sandbox.checkout(&item.place, item.repo).join(&item.path)).as_ref()
                == Some(bytes)
        }
        Content::Blob(oid) => after.items.iter().any(|now| {
            now.place == item.place
                && now.repo == item.repo
                && now.path == item.path
                && now.content == Content::Blob(oid.clone())
        }),
    };
    let missing: Vec<&Item> = before
        .items
        .iter()
        .filter(|item| !may_drop.contains(&item.path) && !in_place(item))
        .collect();
    let mut elsewhere: BTreeMap<Repo, Elsewhere> = BTreeMap::new();
    let mut lost = Vec::new();
    for item in missing {
        let kept = elsewhere
            .entry(item.repo)
            .or_insert_with(|| Elsewhere::read(sandbox, after, item.repo))
            .holds(sandbox, &item.content);
        if !kept {
            lost.push(Lost {
                place: item.place.clone(),
                repo: item.repo,
                path: item.path.clone(),
                held: item.held,
            });
        }
    }
    lost
}

/// Where content of one repo can be had again after a step: the files and
/// index entries every checkout of it holds, and every object a ref or a
/// stash entry of one of its stores reaches.
struct Elsewhere {
    files: BTreeSet<Vec<u8>>,
    objects: BTreeSet<String>,
    store: Option<PathBuf>,
}

impl Elsewhere {
    fn read(sandbox: &Sandbox, after: &Contents, repo: Repo) -> Elsewhere {
        let mut files = BTreeSet::new();
        let mut objects = BTreeSet::new();
        for item in after.items.iter().filter(|i| i.repo == repo) {
            match &item.content {
                Content::File(bytes) => {
                    files.insert(bytes.clone());
                }
                Content::Blob(oid) => {
                    objects.insert(oid.clone());
                }
            }
        }
        let stores = sandbox.ref_stores(repo);
        for store in &stores {
            let stashes = sandbox.git(store, &["log", "-g", "--format=%H", "refs/stash", "--"]);
            let stashes = String::from_utf8_lossy(&stashes.stdout).into_owned();
            let mut args = vec!["rev-list", "--objects", "--all"];
            args.extend(stashes.lines());
            let listed = sandbox.git(store, &args);
            for line in String::from_utf8_lossy(&listed.stdout).lines() {
                if let Some(oid) = line.split(' ').next() {
                    objects.insert(oid.to_owned());
                }
            }
        }
        Elsewhere {
            files,
            objects,
            store: stores.into_iter().next(),
        }
    }

    fn holds(&self, sandbox: &Sandbox, content: &Content) -> bool {
        match content {
            Content::Blob(oid) => self.objects.contains(oid),
            Content::File(bytes) => {
                self.files.contains(bytes)
                    || self.store.as_ref().is_some_and(|store| {
                        let oid = sandbox.git_with_stdin(store, &["hash-object", "--stdin"], bytes);
                        self.objects.contains(oid.trim())
                    })
            }
        }
    }
}

/// Where every run appends a line for each step it started over at and for each
/// step it planted collisions before, when the variable names a file: the
/// tally a reader sums over a whole run of the suite.
pub const TALLY_VAR: &str = "RWV_SCENARIO_TALLY";

fn tally(line: &str) {
    if let Some(file) = std::env::var_os(TALLY_VAR) {
        use std::io::Write;
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
            .unwrap();
        writeln!(out, "{line}").unwrap();
    }
}

/// What a step that went otherwise said first: the state of its first
/// refusal line (`rwv <verb>: <subject>: <kind> <state>`), or else its first
/// line.
pub fn first_refusal(output: &str) -> String {
    let mut lines = output.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.clone().next().unwrap_or("(no output)");
    lines
        .find(|l| l.starts_with("rwv ") && l.matches(": ").count() >= 2)
        .and_then(|l| l.rsplit(": ").next())
        .unwrap_or(first)
        .to_owned()
}

fn announce_rerun(pass: Pass, verdict: Verdict, label: &str, output: &str) {
    let what = match verdict {
        Verdict::RunAgain => "RAN AGAIN without the planted files",
        Verdict::StartOver | Verdict::StartOverThrough(_) => "STARTED OVER with nothing planted",
    };
    let line = format!("{what} ({pass:?}): {label} / {}", first_refusal(output));
    eprintln!("{line}");
    tally(&line);
}

/// A path a step wrote in the tree a checkout had checked out.
#[derive(Debug, Clone)]
pub struct Written {
    pub place: Place,
    pub repo: Repo,
    pub path: String,
}

/// An untracked file the collision run put where a step adds a path.
#[derive(Debug, Clone)]
struct Planted {
    file: PathBuf,
    content: Vec<u8>,
}

/// What the first run of a collision pair learned: per step, whether it
/// succeeded and the paths it added.
#[derive(Debug, Default, Clone)]
pub struct FirstRun {
    steps: Vec<Vec<Written>>,
}

enum Mode {
    Off,
    Plain,
    Recording(FirstRun),
    Colliding(FirstRun),
}

/// What follows a step that went otherwise over what was planted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The planted files are taken away and the step is performed again.
    RunAgain,
    /// The scenario starts over with nothing planted before this step, or
    /// before the step that started a process held through it.
    StartOver,
    /// The scenario starts over with nothing planted before this step or
    /// any step before it.
    StartOverThrough(usize),
}

/// The check's state across one run of a scenario.
pub struct Watch<'a> {
    sandbox: &'a Sandbox,
    mode: Mode,
    /// Whether the scenario runs in a sandbox of its own, which it can start
    /// over in: only there is anything planted.
    fresh: bool,
    /// The steps before which nothing is planted and every canary is taken
    /// away.
    withheld: BTreeSet<usize>,
    planted_canaries: u64,
    /// The content of every canary planted, each unlike any other file.
    canaries: BTreeSet<Vec<u8>>,
    before: Contents,
    ops_before: BTreeSet<PathBuf>,
    planted: Vec<Planted>,
    /// The step that ran again without what was planted.
    ran_again: Option<usize>,
}

impl<'a> Watch<'a> {
    /// A watch that reads nothing, plants nothing and finds nothing.
    pub fn off(sandbox: &'a Sandbox) -> Watch<'a> {
        Watch::with(sandbox, Mode::Off, false, BTreeSet::new())
    }

    pub fn is_on(&self) -> bool {
        !matches!(self.mode, Mode::Off)
    }

    /// A watch over a sandbox the caller built and reads after, where
    /// nothing is planted.
    pub fn plain(sandbox: &'a Sandbox) -> Watch<'a> {
        Watch::with(sandbox, Mode::Plain, false, BTreeSet::new())
    }

    /// A watch over a sandbox of the scenario's own, which starts over where
    /// a step went otherwise over what was planted.
    pub fn fresh(sandbox: &'a Sandbox, withheld: BTreeSet<usize>) -> Watch<'a> {
        Watch::with(sandbox, Mode::Plain, true, withheld)
    }

    pub fn recording(sandbox: &'a Sandbox, withheld: BTreeSet<usize>) -> Watch<'a> {
        Watch::with(
            sandbox,
            Mode::Recording(FirstRun::default()),
            true,
            withheld,
        )
    }

    pub fn colliding(
        sandbox: &'a Sandbox,
        first: FirstRun,
        withheld: BTreeSet<usize>,
    ) -> Watch<'a> {
        Watch::with(sandbox, Mode::Colliding(first), true, withheld)
    }

    fn with(sandbox: &'a Sandbox, mode: Mode, fresh: bool, withheld: BTreeSet<usize>) -> Watch<'a> {
        Watch {
            sandbox,
            mode,
            fresh,
            withheld,
            planted_canaries: 0,
            canaries: BTreeSet::new(),
            before: Contents::default(),
            ops_before: BTreeSet::new(),
            planted: Vec::new(),
            ran_again: None,
        }
    }

    pub fn pass(&self) -> Pass {
        match self.mode {
            Mode::Colliding(_) => Pass::Collision,
            _ => Pass::Plain,
        }
    }

    pub fn first_run(self) -> Option<FirstRun> {
        match self.mode {
            Mode::Recording(first) => Some(first),
            _ => None,
        }
    }

    fn plant_canaries(&mut self) {
        for (_, _, checkout) in checkouts(self.sandbox) {
            let file = checkout.join(CANARY_UNTRACKED);
            if std::fs::symlink_metadata(&file).is_ok() {
                continue;
            }
            self.planted_canaries += 1;
            let content = format!(
                "canary {} of {}\n",
                self.planted_canaries,
                self.sandbox.unrooted(&checkout.to_string_lossy())
            );
            std::fs::write(file, &content).unwrap();
            self.canaries.insert(content.into_bytes());
        }
    }

    fn plant_collisions(&mut self, index: usize, label: &str) {
        let Mode::Colliding(first) = &self.mode else {
            return;
        };
        let Some(added) = first.steps.get(index) else {
            return;
        };
        for (n, add) in added.iter().enumerate() {
            let checkout = self.sandbox.checkout(&add.place, add.repo);
            if !checkout.join(".git").exists() {
                continue;
            }
            let file = checkout.join(&add.path);
            let blocked = Path::new(&add.path)
                .ancestors()
                .skip(1)
                .any(|dir| !dir.as_os_str().is_empty() && checkout.join(dir).is_file());
            if blocked || std::fs::symlink_metadata(&file).is_ok() {
                continue;
            }
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let content = format!("collision {n} at {} before `{label}`\n", add.path).into_bytes();
            std::fs::write(&file, &content).unwrap();
            self.planted.push(Planted { file, content });
        }
        if !self.planted.is_empty() {
            tally(&format!(
                "COLLISIONS {} before: {label}",
                self.planted.len()
            ));
        }
    }

    /// Plants what the step is to meet and reads what every checkout holds.
    /// Nothing is planted while a process is held mid-operation: a file put
    /// there then is a race git does not guard either. Collisions are planted
    /// only before a step that starts rwv: a step that writes a file itself
    /// would write over its own collision.
    pub fn before_step(&mut self, index: usize, label: &str, starts_rwv: bool, nothing_held: bool) {
        if !self.is_on() {
            return;
        }
        self.planted.clear();
        if self.fresh && nothing_held {
            if self.withheld.contains(&index) {
                self.take_canaries_away();
            } else {
                self.plant_canaries();
                if starts_rwv {
                    self.plant_collisions(index, label);
                }
            }
        }
        self.before = contents(self.sandbox);
        self.ops_before = self.ops_now();
    }

    /// What follows a step that went otherwise than the scenario expects:
    /// nothing, where nothing was planted for it and nothing planted before
    /// it can have changed its path, or where a collision planted for it is
    /// gone; else the planted files are taken away and it runs again, where
    /// it left every ref, lock, record, head, op record and working tree as
    /// they were (`untouched`, the caller's part of that), or the scenario
    /// starts over with nothing planted before it. A step that went
    /// otherwise with nothing planted for it starts over with nothing
    /// planted before it or any step before it, as does one that ran again
    /// without what was planted and still went otherwise.
    pub fn went_otherwise(
        &mut self,
        index: usize,
        label: &str,
        output: &str,
        untouched: bool,
    ) -> Option<Verdict> {
        if !self.fresh {
            return None;
        }
        if self.withheld.contains(&index) || self.ran_again == Some(index) {
            let all_withheld = (0..=index).all(|i| self.withheld.contains(&i));
            if all_withheld || self.canaries.is_empty() {
                return None;
            }
            announce_rerun(self.pass(), Verdict::StartOverThrough(index), label, output);
            return Some(Verdict::StartOverThrough(index));
        }
        let in_place = |p: &Planted| read_content(&p.file).as_ref() == Some(&p.content);
        let canaries = self.canaries_in_place();
        if !self.planted.iter().all(in_place) || (self.planted.is_empty() && canaries.is_empty()) {
            return None;
        }
        let now = contents(self.sandbox);
        let left_alone = untouched
            && now == self.before
            && self.ops_now() == self.ops_before
            && !checkouts(self.sandbox)
                .iter()
                .any(|(_, _, checkout)| stopped_in(checkout));
        if !left_alone {
            announce_rerun(self.pass(), Verdict::StartOver, label, output);
            return Some(Verdict::StartOver);
        }
        announce_rerun(self.pass(), Verdict::RunAgain, label, output);
        self.ran_again = Some(index);
        for planted in std::mem::take(&mut self.planted)
            .into_iter()
            .chain(canaries)
        {
            std::fs::remove_file(&planted.file).unwrap();
        }
        self.before = contents(self.sandbox);
        Some(Verdict::RunAgain)
    }

    /// The operation records and leases every live place holds.
    fn ops_now(&self) -> BTreeSet<PathBuf> {
        self.sandbox
            .live_places()
            .iter()
            .flat_map(|place| {
                let root = self.sandbox.place_root(place);
                [root.join(".rwv-op"), root.join(crate::common::OP_LEASE)]
            })
            .filter(|file| file.exists())
            .collect()
    }

    fn canaries_in_place(&self) -> Vec<Planted> {
        checkouts(self.sandbox)
            .into_iter()
            .filter_map(|(_, _, checkout)| {
                let file = checkout.join(CANARY_UNTRACKED);
                let content = read_content(&file)?;
                Some(Planted { file, content })
            })
            .filter(|p| self.canaries.contains(&p.content))
            .collect()
    }

    fn take_canaries_away(&mut self) {
        for canary in self.canaries_in_place() {
            std::fs::remove_file(&canary.file).unwrap();
        }
    }

    /// What the step lost, judged unless it ran git by hand; and in the
    /// first of a collision pair, what it added.
    pub fn after_step(&mut self, by_hand: bool, may_drop: &[String]) -> Vec<Lost> {
        if !self.is_on() {
            return Vec::new();
        }
        let after = contents(self.sandbox);
        if let Mode::Recording(first) = &mut self.mode {
            let added = written_paths(self.sandbox, &self.before, &after, "A");
            first.steps.push(added);
        }
        if by_hand {
            return Vec::new();
        }
        lost(self.sandbox, &self.before, &after, may_drop)
    }
}

/// The paths each checkout's commit in `after` holds otherwise than its commit
/// in `before`, of the changes git's `--diff-filter` `filter` takes.
pub fn written_paths(
    sandbox: &Sandbox,
    before: &Contents,
    after: &Contents,
    filter: &str,
) -> Vec<Written> {
    let filter = format!("--diff-filter={filter}");
    let mut written = Vec::new();
    for ((place, repo), now) in &after.heads {
        let Some(was) = before.heads.get(&(place.clone(), *repo)) else {
            continue;
        };
        if was == now {
            continue;
        }
        let checkout = sandbox.checkout(place, *repo);
        let diff = sandbox.git(
            &checkout,
            &[
                "diff",
                "--name-only",
                "--no-renames",
                &filter,
                "-z",
                was,
                now,
            ],
        );
        if !diff.status.success() {
            continue;
        }
        for path in diff.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            written.push(Written {
                place: place.clone(),
                repo: *repo,
                path: String::from_utf8_lossy(path).into_owned(),
            });
        }
    }
    written
}

/// The losses of `name`'s run that `listed` holds for `pass`, each
/// taken out of `losses` and announced; and a line for each listed loss the
/// run did not have.
pub fn known(
    listed: &[KnownLoss],
    name: &str,
    pass: Pass,
    losses: &mut Vec<(String, Lost)>,
) -> Vec<(String, String)> {
    let mut stale = Vec::new();
    for entry in listed
        .iter()
        .filter(|k| k.scenario == super::known_failures::slug(name) && k.pass == pass)
    {
        let before = losses.len();
        losses.retain(|(label, lost)| {
            !(super::known_failures::slug(label) == entry.step && lost.path == entry.path)
        });
        if losses.len() == before {
            stale.push((
                entry.step.to_owned(),
                format!(
                    "listed as losing {} ({}), and it kept it: take it off the list",
                    entry.path, entry.bug
                ),
            ));
        } else {
            crate::common::report_skip(&format!(
                "scenario {name}: `{}` loses {}, a known loss: {}",
                entry.step, entry.path, entry.bug
            ));
        }
    }
    stale
}
