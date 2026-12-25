//! Every stop a scenario reaches is crossed: what a person may do there, then
//! each way on, with every invariant of `tests/common/scenario_invariants.rs`
//! held after each.
//!
//! A stop is a live place holding an operation record that parses, at a step
//! after which no rwv process is held at a pause point. Stops are found by
//! looking after every step of every scenario the scenario binary runs; no list
//! of them is kept.
//!
//! Its kind is four words, read from the record and the checkouts at its
//! place, never from the scenario: the record's verb; the replay the VCS has in
//! progress in the first repo of that place holding one; whether that repo is
//! the `project` or a `member`, or `none`; and the record's phase. The replay
//! is `merge`, `cherry-pick`, `none`, or for a rebase, where a take is linear,
//! one of three: `carry`, where the last step the record journaled for that
//! repo is the carry of a dependent, a weave branch whose record lands into
//! the branch the project there has checked out; `rebase-then-carry`, any
//! other rebase in a checkout that holds such a dependent's branch, which a
//! carry may still replay there; and `rebase`, neither. Each scenario
//! crosses each kind it reaches once, at the first stop of that kind, so what
//! a run crosses depends on nothing but the scenarios.
//!
//! The sandbox is copied aside at the stop. Each trial is one action, then one
//! way on, `--continue` or `rwv abort`, and the sandbox is put back from the
//! copy before the next trial and before the scenario's next step. A way on
//! that exits 1 with the record still standing is followed by the way on it
//! printed: `rwv abort` where printed, else the first printed `rwv` or `git`
//! line not yet taken, a `git` line then followed by the way on again; where
//! it printed none, as git's own commands print none, by `rwv abort`. Some
//! rwv command must end the operation, and no state may need a hand edit to
//! reach or repair it.
//! An action git refuses changes nothing, so its ways on are those of nothing
//! at all, and are not run again.
//!
//! Three deeds put down texts of their own, each conflict of the stop resolved
//! first so that `--continue` goes past it: a file staged as one text and
//! saved as another, and an untracked file, empty or holding the beginning of
//! the one to come, where the way on writes a file. What the way on writes is
//! learned by running it once with nothing in its way, and where it adds no
//! file there is no such trial. After each run of rwv each of those texts
//! must stand at its path, as the file or staged, or be held at that path by a
//! commit, or by a restore point that what rwv printed names. A cherry-pick
//! ports no member entry and no `history`, so its commit holds a staged
//! `rwv.toml` that differs from it in those alone.
//!
//! Where the content check of `tests/common/scenario_content.rs` is on, each
//! rwv run of a trial is held to it as well: no file content a checkout held
//! before the run is lost by it. A person's own git action is not, as that
//! check holds no plain git step.
//!
//! A way on is held to what the step that reached the stop was allowed, but
//! stranding, and to what the scenario's own later steps that end the
//! operation declare. Beyond that a continue may strand in the stopped repo
//! after a commit by hand, a replay finished with git, or a conflict resolved
//! for one of those three deeds, as a resolution replaces the commit it
//! resolves, and after `git reset --hard` or `git rebase --skip`, which leave
//! the stopped commit out under git's own `--continue` too. A continue may
//! move back the pin of a member checked out on another branch or commit, as
//! the relock records where a checkout stands, and every pin where a
//! resolution in the project repo chose the lock. After a checkout of another
//! branch at a stop in a replay, either way on may strand in that repo, since
//! git leaves the commit in the reflog only, too; what rwv prints must then
//! name each commit it left out. A checkout of another branch or commit may
//! itself strand in that repo what only its detached HEAD held, as it does with
//! git alone, where git's warning names the commit. What rwv says of a commit
//! it left out is held instead: a line saying a re-pin dropped a commit already
//! on the target must find that commit's change in the new pin. An abort may
//! put any repo back and move any pin back.
//!
//! What it does not try: deleting the checkout where it is a primary's clone,
//! which holds that machine's only store of the repo; a stop while a process
//! is held, or whose record does not parse; a second stop of a kind already
//! crossed in the scenario; and any binary but the scenario binary, since the
//! kill matrix judges every step it runs and the count instruments count what
//! runs. The scenario binary crosses where `RWV_STOP_CROSSING` asks: `run`
//! crosses every kind each scenario reaches, as the gate's `stop-crossing`
//! stage does; `chosen` crosses only the stops the file `RWV_STOP_CHOSEN`
//! names, one of each kind, as the `stop-kinds` stage does from
//! `tests/stop-kinds.tsv`. Where `RWV_STOP_CENSUS` names a directory, each
//! scenario records there every kind it reaches, the test and the scenario,
//! from which `scripts/stop-kinds.sh` writes that file: for each kind the
//! first test and scenario by name. The kind rule above therefore decides
//! what the default stage covers; a kind split more finely is one more stop
//! crossed there.
//!
//! A crossing that fails for a fault of rwv's own is listed in
//! the `stops` entries of `tests/known-failures.tsv`, by kind, action and way on, and by scenario where the
//! fault shows in some scenarios of a kind and not others: it is announced
//! and not counted, and a listed crossing that passes fails the run, so an
//! entry goes with its fix.

use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;
use std::sync::Mutex;

use crate::common::known_failures as known;
use crate::common::scenario_content;
use crate::common::scenario_invariants::{self, Allowance, Record, Snapshot, Violation};
use crate::common::scenario_sandbox::{Place, Repo, Sandbox};

use super::{Action, Step};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Kind {
    pub verb: String,
    pub replay: &'static str,
    pub repo: &'static str,
    pub phase: String,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {} {}",
            self.verb, self.replay, self.repo, self.phase
        )
    }
}

struct Stop {
    place: Place,
    kind: Kind,
    acted_on: Option<Repo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    ResetHard,
    RebaseSkip,
    RebaseAbort,
    RebaseQuit,
    RebaseContinue,
    MergeAbort,
    CommitByHand,
    CheckoutOther,
    CheckoutDeleted,
    OneSideTaken,
    FinishedWithGit,
    StagedThenSaved,
    EmptyInTheWay,
    BeginningInTheWay,
    DetachedLook,
    Nothing,
}

const ACTS: [Act; 16] = [
    Act::ResetHard,
    Act::RebaseSkip,
    Act::RebaseAbort,
    Act::RebaseQuit,
    Act::RebaseContinue,
    Act::MergeAbort,
    Act::CommitByHand,
    Act::CheckoutOther,
    Act::CheckoutDeleted,
    Act::OneSideTaken,
    Act::FinishedWithGit,
    Act::StagedThenSaved,
    Act::EmptyInTheWay,
    Act::BeginningInTheWay,
    Act::DetachedLook,
    Act::Nothing,
];

impl fmt::Display for Act {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Act::ResetHard => "git reset --hard",
            Act::RebaseSkip => "git rebase --skip",
            Act::RebaseAbort => "git rebase --abort",
            Act::RebaseQuit => "git rebase --quit",
            Act::RebaseContinue => "git rebase --continue",
            Act::MergeAbort => "git merge --abort",
            Act::CommitByHand => "git commit by hand",
            Act::CheckoutOther => "git checkout of another branch",
            Act::CheckoutDeleted => "the checkout's directory deleted",
            Act::OneSideTaken => "one side taken with nothing staged",
            Act::FinishedWithGit => "finished with git",
            Act::StagedThenSaved => "a file staged as one text, then saved as another",
            Act::EmptyInTheWay => "an empty untracked file where the way on writes one",
            Act::BeginningInTheWay => {
                "an untracked file where the way on writes one, holding the beginning of it"
            }
            Act::DetachedLook => "git switch --detach to the oldest commit",
            Act::Nothing => "nothing at all",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Continue,
    Abort,
}

impl fmt::Display for Way {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Way::Continue => "--continue",
            Way::Abort => "rwv abort",
        })
    }
}

/// A crossing that fails for a fault filed of its own: announced, not
/// counted, and counted when it no longer fails, so the entry goes with the
/// fix.
struct KnownFailure {
    scenario: Option<String>,
    kind: [String; 4],
    act: Act,
    way: Way,
    always: bool,
    fault: &'static str,
}

impl Act {
    fn token(self) -> &'static str {
        match self {
            Act::ResetHard => "reset-hard",
            Act::RebaseSkip => "rebase-skip",
            Act::RebaseAbort => "rebase-abort",
            Act::RebaseQuit => "rebase-quit",
            Act::RebaseContinue => "rebase-continue",
            Act::MergeAbort => "merge-abort",
            Act::CommitByHand => "commit-by-hand",
            Act::CheckoutOther => "checkout-other",
            Act::CheckoutDeleted => "checkout-deleted",
            Act::OneSideTaken => "one-side-taken",
            Act::FinishedWithGit => "finished-with-git",
            Act::StagedThenSaved => "staged-then-saved",
            Act::EmptyInTheWay => "empty-in-the-way",
            Act::BeginningInTheWay => "beginning-in-the-way",
            Act::DetachedLook => "detached-look",
            Act::Nothing => "nothing",
        }
    }
}

impl Way {
    fn token(self) -> &'static str {
        match self {
            Way::Continue => "continue",
            Way::Abort => "abort",
        }
    }
}

pub fn listed_known_failures() -> usize {
    known_failures().len()
}

fn known_failures() -> &'static [KnownFailure] {
    static LISTED: std::sync::OnceLock<Vec<KnownFailure>> = std::sync::OnceLock::new();
    LISTED.get_or_init(|| {
        known::here("stops")
            .into_iter()
            .map(|row| {
                let mut parts = row.key.splitn(7, '/');
                let mut next = || parts.next().unwrap_or_default().to_owned();
                let kind = [next(), next(), next(), next()];
                let (act, way) = (next(), next());
                let scenario = parts.next().map(str::to_owned);
                KnownFailure {
                    scenario,
                    kind,
                    act: ACTS
                        .into_iter()
                        .find(|a| a.token() == act)
                        .unwrap_or_else(|| panic!("tests/known-failures.tsv: {act} is no act")),
                    way: [Way::Continue, Way::Abort]
                        .into_iter()
                        .find(|w| w.token() == way)
                        .unwrap_or_else(|| panic!("tests/known-failures.tsv: {way} is no way")),
                    always: row.always,
                    fault: &row.cause,
                }
            })
            .collect()
    })
}

impl KnownFailure {
    fn covers(&self, scenario: &str, kind: &Kind, act: Act, way: Way) -> bool {
        self.scenario
            .as_deref()
            .is_none_or(|named| named == known::slug(scenario))
            && self.kind
                == [
                    kind.verb.clone(),
                    kind.replay.to_owned(),
                    kind.repo.to_owned(),
                    kind.phase.clone(),
                ]
            && self.act == act
            && self.way == way
    }
}

#[derive(Debug, Default)]
pub struct Crossing {
    pub violations: Vec<(String, Violation)>,
    pub unmet: Vec<(String, String)>,
}

/// One action and one way on, run from a stop.
pub struct Trial {
    pub kind: Kind,
    pub act: Act,
    pub way: Way,
    pub label: String,
    pub violations: Vec<(String, Violation)>,
    pub unmet: Vec<(String, String)>,
}

impl Trial {
    pub fn failed(&self) -> bool {
        !self.violations.is_empty() || !self.unmet.is_empty()
    }
}

/// What a way on is allowed: what the step that reached the stop was, but
/// stranding, joined with what each of the scenario's later steps ending the
/// operation, by `--continue` or `rwv abort`, declares, as what the scenario
/// allows its operation's end.
pub struct Allowed {
    pub continued: Allowance,
    pub aborted: Allowance,
}

impl Allowed {
    pub fn of(step: &Step, later: &[Step]) -> Allowed {
        let mut allow = step.allow.clone();
        allow.may_strand.clear();
        for own in later
            .iter()
            .filter(|later| ends_the_operation(&later.action))
        {
            join(&mut allow, &own.allow);
        }
        Allowed {
            continued: allow.clone(),
            aborted: allow,
        }
    }
}

fn ends_the_operation(action: &Action) -> bool {
    let ending = |words: &[String]| {
        words.iter().any(|w| w == "--continue") || words.first().is_some_and(|w| w == "abort")
    };
    let printed = |line: &str| {
        let words: Vec<String> = line.split_whitespace().skip(1).map(str::to_owned).collect();
        line.starts_with("rwv ") && ending(&words)
    };
    match action {
        Action::Rwv { args, .. } => ending(args),
        Action::RwvPrinted { prefix, .. } => printed(prefix),
        Action::RwvPrintedChoice { prefixes, .. } => prefixes.iter().any(|p| printed(p)),
        _ => false,
    }
}

fn join(into: &mut Allowance, more: &Allowance) {
    into.may_rewind.extend_from_slice(&more.may_rewind);
    into.may_strand.extend_from_slice(&more.may_strand);
    into.may_rewrite.extend_from_slice(&more.may_rewrite);
    into.may_restore.extend_from_slice(&more.may_restore);
    into.may_leave_unresolved
        .extend_from_slice(&more.may_leave_unresolved);
    into.writes.extend(more.writes.iter().cloned());
}

/// Cross each stop standing after `step` of `scenario`, which left the
/// sandbox as `at_stop` reads it, unless its kind was crossed; `later` are
/// the scenario's steps after it.
pub fn cross(
    sandbox: &Sandbox,
    scenario: &str,
    step: &Step,
    later: &[Step],
    at_stop: &Snapshot,
) -> Crossing {
    let mut crossing = Crossing::default();
    if module_path!().split("::").next() != Some("scenario") {
        return crossing;
    }
    let test = std::thread::current().name().unwrap_or_default().to_owned();
    if let Some(census) = std::env::var_os("RWV_STOP_CENSUS") {
        record(Path::new(&census), &test, scenario, sandbox);
    }
    let crossing_mode = std::env::var("RWV_STOP_CROSSING");
    let chosen_here = |kind: &Kind| match crossing_mode.as_deref() {
        Ok("run") => true,
        Ok("chosen") => chosen().contains(&census_line(kind, &test, scenario)),
        _ => false,
    };
    if !matches!(crossing_mode.as_deref(), Ok("run" | "chosen")) {
        return crossing;
    }
    let allowed = Allowed::of(step, later);
    let ran = trials(sandbox, &step.label, &allowed, at_stop, |kind| {
        chosen_here(kind) && first_in_this_sandbox(&sandbox.root, kind)
    });
    if !ran.is_empty() {
        refresh_indexes(sandbox);
    }
    for trial in ran {
        let known = known_failures()
            .iter()
            .find(|known| known.covers(scenario, &trial.kind, trial.act, trial.way));
        match (known, trial.failed()) {
            (Some(known), false) if !known.always => {}
            (Some(known), true) => {
                let mut said = format!("KNOWN FAILURE: {}: {}\n", trial.label, known.fault);
                for (at, violation) in &trial.violations {
                    said.push_str(&format!("    VIOLATION after `{at}`: {violation}\n"));
                }
                for (at, why) in &trial.unmet {
                    said.push_str(&format!("    UNMET after `{at}`: {why}\n"));
                }
                eprint!("{said}");
            }
            (Some(known), false) => crossing.unmet.push((
                trial.label,
                format!(
                    "listed as failing ({}), and it no longer fails: remove its entry",
                    known.fault
                ),
            )),
            (None, _) => {
                crossing.violations.extend(trial.violations);
                crossing.unmet.extend(trial.unmet);
            }
        }
    }
    crossing
}

/// The files put back carry other stat data than the index has of them, which
/// `git merge --abort` takes for edits; the scenario's own steps go on where a
/// person's checkout would stand.
fn refresh_indexes(sandbox: &Sandbox) {
    for stop in stops(sandbox) {
        if let Some(repo) = stop.acted_on {
            let checkout = sandbox.checkout(&stop.place, repo);
            sandbox.git(&checkout, &["update-index", "-q", "--refresh"]);
        }
    }
}

/// Every trial of each stop standing whose kind `chosen` takes, each run from
/// the stop as it stood, which the sandbox is left as.
pub fn trials(
    sandbox: &Sandbox,
    step: &str,
    allowed: &Allowed,
    at_stop: &Snapshot,
    chosen: impl Fn(&Kind) -> bool,
) -> Vec<Trial> {
    let stops: Vec<Stop> = stops(sandbox)
        .into_iter()
        .filter(|stop| chosen(&stop.kind))
        .collect();
    if stops.is_empty() {
        return Vec::new();
    }
    let aside = crate::common::tempdir().expect("a directory for the stop's copy");
    let copy = aside.path().join("stop");
    copy_tree(&sandbox.root, &copy);
    let mut done = Vec::new();
    for stop in &stops {
        let writes = [Way::Continue, Way::Abort].map(|way| {
            let writes = Writes::of(sandbox, stop, way);
            put_back(&copy, &sandbox.root);
            writes
        });
        for act in ACTS {
            for (way, writes) in [Way::Continue, Way::Abort].into_iter().zip(&writes) {
                let label = format!(
                    "{step}; stop {} at {:?}: {act}, then {way}",
                    stop.kind, stop.place
                );
                let ran = trial(sandbox, stop, act, way, writes, allowed, at_stop, &label);
                put_back(&copy, &sandbox.root);
                if let Some(ran) = ran {
                    done.push(Trial {
                        kind: stop.kind.clone(),
                        act,
                        way,
                        label,
                        violations: ran.violations,
                        unmet: ran.unmet,
                    });
                }
            }
        }
    }
    done
}

fn stops(sandbox: &Sandbox) -> Vec<Stop> {
    let mut found = Vec::new();
    for place in sandbox.live_places() {
        let Some(record) = std::fs::read_to_string(sandbox.place_root(&place).join(".rwv-op"))
            .ok()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        else {
            continue;
        };
        let (Some(verb), Some(phase)) = (record["verb"].as_str(), record["phase"].as_str()) else {
            continue;
        };
        let checkouts: Vec<Repo> = Repo::ALL
            .into_iter()
            .filter(|repo| sandbox.checkout(&place, *repo).is_dir())
            .collect();
        let dependents = dependents_of(sandbox, &place);
        let replaying = checkouts.iter().find_map(|repo| {
            replay_in(sandbox, &sandbox.checkout(&place, *repo), &dependents)
                .map(|replay| (*repo, replay))
        });
        let replaying = replaying.map(|(repo, replay)| match replay {
            "rebase" if last_step_carries(&record, repo) => (repo, "carry"),
            _ => (repo, replay),
        });
        let (acted_on, replay, repo) = match replaying {
            Some((repo, replay)) => (
                Some(repo),
                replay,
                if repo.is_project() {
                    "project"
                } else {
                    "member"
                },
            ),
            None => (
                checkouts.iter().copied().find(|repo| !repo.is_project()),
                "none",
                "none",
            ),
        };
        found.push(Stop {
            place,
            kind: Kind {
                verb: verb.to_owned(),
                replay,
                repo,
                phase: phase.to_owned(),
            },
            acted_on,
        });
    }
    found
}

/// The weave branches whose records land into the branch the project at
/// `place` has checked out: the branches an operation there carries.
fn dependents_of(sandbox: &Sandbox, place: &Place) -> BTreeSet<String> {
    let project = sandbox.checkout(place, Repo::Proj);
    let head = sandbox.git(&project, &["symbolic-ref", "--short", "-q", "HEAD"]);
    let on = String::from_utf8_lossy(&head.stdout).trim().to_owned();
    if !head.status.success() || on.is_empty() {
        return BTreeSet::new();
    }
    scenario_invariants::read_records(sandbox, &project)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, record)| matches!(record, Record::Feature { target, .. } if *target == on))
        .map(|(branch, _)| branch)
        .collect()
}

/// The replay the VCS has in progress in `checkout`, a rebase split by
/// whether the checkout holds the branch of one of `dependents`, which a
/// carry may still replay there.
fn replay_in(
    sandbox: &Sandbox,
    checkout: &Path,
    dependents: &BTreeSet<String>,
) -> Option<&'static str> {
    let out = sandbox.git(checkout, &["rev-parse", "--absolute-git-dir"]);
    if !out.status.success() {
        return None;
    }
    let git_dir = std::path::PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let rebase = ["rebase-merge", "rebase-apply"]
        .into_iter()
        .map(|dir| git_dir.join(dir))
        .find(|dir| dir.is_dir());
    if rebase.is_some() {
        let to_carry = dependents.iter().any(|dependent| {
            sandbox
                .git(
                    checkout,
                    &[
                        "rev-parse",
                        "--verify",
                        "-q",
                        &format!("refs/heads/{dependent}"),
                    ],
                )
                .status
                .success()
        });
        Some(if to_carry {
            "rebase-then-carry"
        } else {
            "rebase"
        })
    } else if git_dir.join("MERGE_HEAD").is_file() {
        Some("merge")
    } else if git_dir.join("CHERRY_PICK_HEAD").is_file() {
        Some("cherry-pick")
    } else {
        None
    }
}

/// Whether the last step the operation `record` journaled for `repo` is a
/// carry: a step is journaled before the replay that makes it, so a stop in
/// that replay is a stop in the carry.
fn last_step_carries(record: &serde_json::Value, repo: Repo) -> bool {
    let key = if repo.is_project() {
        "(project)".to_owned()
    } else {
        repo.rel_path()
    };
    let last = record["take_in"]["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|step| step["intent"].as_object())
        .filter_map(|intent| intent.iter().next())
        .rfind(|(_, payload)| payload["repo"].as_str() == Some(key.as_str()));
    matches!(last, Some((tag, _)) if tag == "carry")
}

/// A census line: a kind, then the test and the scenario that reach it.
fn census_line(kind: &Kind, test: &str, scenario: &str) -> String {
    format!("{kind}\t{test}\t{scenario}")
}

/// Append a census line for each stop standing in `sandbox` to this
/// process's file in `census`, each line once.
fn record(census: &Path, test: &str, scenario: &str, sandbox: &Sandbox) {
    static RECORDED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let mut recorded = RECORDED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let fresh: String = stops(sandbox)
        .iter()
        .map(|stop| census_line(&stop.kind, test, scenario))
        .filter(|line| recorded.insert(line.clone()))
        .map(|line| line + "\n")
        .collect();
    if fresh.is_empty() {
        return;
    }
    std::fs::create_dir_all(census).expect("the census directory");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(census.join(format!("{}.tsv", std::process::id())))
        .expect("this process's census file");
    std::io::Write::write_all(&mut file, fresh.as_bytes()).expect("the census is written");
}

/// The census lines `RWV_STOP_CHOSEN` names: for each kind, the one stop the
/// gate crosses.
fn chosen() -> &'static BTreeSet<String> {
    static CHOSEN: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
    CHOSEN.get_or_init(|| {
        let file =
            std::env::var_os("RWV_STOP_CHOSEN").expect("RWV_STOP_CHOSEN names the chosen stops");
        std::fs::read_to_string(file)
            .expect("the chosen stops read")
            .lines()
            .map(str::to_owned)
            .collect()
    })
}

/// Whether `kind` is crossed for the first time in the sandbox at `root`.
fn first_in_this_sandbox(root: &Path, kind: &Kind) -> bool {
    static CROSSED: Mutex<BTreeSet<(std::path::PathBuf, Kind)>> = Mutex::new(BTreeSet::new());
    CROSSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert((root.to_path_buf(), kind.clone()))
}

#[derive(Debug, Clone, Copy)]
enum Program {
    Git,
    Rwv,
}

impl Program {
    /// The characters of a commit's id it prints at the least.
    fn id_width(self) -> usize {
        match self {
            Program::Git => 7,
            Program::Rwv => 12,
        }
    }
}

#[derive(Default)]
struct Ran {
    violations: Vec<(String, Violation)>,
    unmet: Vec<(String, String)>,
}

impl Ran {
    fn held(
        &mut self,
        sandbox: &Sandbox,
        at: String,
        before: &Snapshot,
        allow: &Allowance,
    ) -> Snapshot {
        let after = scenario_invariants::snapshot(sandbox);
        for violation in scenario_invariants::check(sandbox, before, &after, allow) {
            self.violations.push((at.clone(), violation));
        }
        after
    }

    /// Each commit of `repo` a ref reached before a run of `by` and none
    /// reaches after it, which what the run printed, `said`, does not name: a
    /// commit left out is named where it is left.
    #[allow(clippy::too_many_arguments)]
    fn unnamed(
        &mut self,
        sandbox: &Sandbox,
        before: &Snapshot,
        after: &Snapshot,
        repo: Option<Repo>,
        label: &str,
        by: Program,
        said: &str,
    ) {
        for left in scenario_invariants::stranded(sandbox, before, after, &[]) {
            let Violation::Stranded {
                repo: in_repo,
                commit,
            } = &left
            else {
                continue;
            };
            if Some(*in_repo) == repo && !said.contains(&commit[..by.id_width()]) {
                self.unmet.push((
                    label.to_owned(),
                    format!(
                        "{by:?} left {commit} out, and what it printed names it nowhere:\n{said}"
                    ),
                ));
            }
        }
    }

    /// Each line of `said` that says a re-pin dropped a commit already on the
    /// target, where the new pin holds neither that commit nor one with its
    /// change, as it must once rebased onto a target holding it.
    fn untrue(&mut self, sandbox: &Sandbox, place: &Place, label: &str, said: &str) {
        let Some(machine) = place.machine() else {
            return;
        };
        for line in said.lines().filter(|line| line.contains("already on")) {
            let Some((head, rest)) = line.trim().split_once(": re-pinned ") else {
                continue;
            };
            let Some(member) = Repo::MEMBERS
                .into_iter()
                .find(|member| head.ends_with(&member.rel_path()))
            else {
                continue;
            };
            let words: Vec<&str> = rest.split_whitespace().take(3).collect();
            let [was, _, now] = words[..] else {
                continue;
            };
            let now = now.trim_end_matches(':');
            let dir = sandbox.canonical(machine, member);
            let cherry = sandbox.git(&dir, &["cherry", now, was, &format!("{was}^")]);
            let missing = !cherry.status.success()
                || String::from_utf8_lossy(&cherry.stdout)
                    .lines()
                    .any(|listed| listed.starts_with('+'));
            if missing {
                self.unmet.push((
                    label.to_owned(),
                    format!(
                        "rwv said `{}`, and {now} holds neither {was} nor a commit with its change",
                        line.trim()
                    ),
                ));
            }
        }
    }
}

/// What a way on writes from the stop where nothing is in its way, each
/// conflict there resolved first: the files it adds to a checkout's tree and
/// those it changes, the stopped checkout's first.
#[derive(Default)]
struct Writes {
    added: Vec<ToWrite>,
    changed: Vec<ToWrite>,
}

struct ToWrite {
    place: Place,
    repo: Repo,
    path: String,
    text: Vec<u8>,
}

impl Writes {
    fn of(sandbox: &Sandbox, stop: &Stop, way: Way) -> Writes {
        let Some(args) = way_args(&stop.kind.verb, way) else {
            return Writes::default();
        };
        if resolve(sandbox, stop).is_none_or(|resolved| resolved.refused) {
            return Writes::default();
        }
        let before = scenario_content::contents(sandbox);
        rwv(sandbox, &sandbox.place_root(&stop.place), &args);
        let after = scenario_content::contents(sandbox);
        let read = |filter: &str| {
            let mut found: Vec<ToWrite> =
                scenario_content::written_paths(sandbox, &before, &after, filter)
                    .into_iter()
                    .filter(|written| !derived(&written.path))
                    .filter_map(|written| {
                        let file = sandbox
                            .checkout(&written.place, written.repo)
                            .join(&written.path);
                        Some(ToWrite {
                            text: std::fs::read(file).ok()?,
                            place: written.place,
                            repo: written.repo,
                            path: written.path,
                        })
                    })
                    .collect();
            found.sort_by_key(|to| !stop.stands_in(&to.place, to.repo));
            found
        };
        Writes {
            added: read("A"),
            changed: read("M"),
        }
    }
}

impl Stop {
    fn stands_in(&self, place: &Place, repo: Repo) -> bool {
        self.place == *place && self.acted_on == Some(repo)
    }
}

fn derived(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|name| name == "rwv.lock" || name.starts_with(".rwv-"))
}

/// A text a deed left in a checkout, as its file or as its staged version.
struct Text {
    place: Place,
    repo: Repo,
    path: String,
    staged: bool,
    blob: String,
    /// The way on commits the text with the member entries and `history` of
    /// `rwv.toml` set, as a port of another branch's commit does.
    sets_entries: bool,
}

/// The lines of an `rwv.toml` but the keys of its member entries, those
/// entries' headers and `history`. A comment stays wherever it stands.
fn without_entries(manifest: &str) -> Vec<&str> {
    let mut in_entry = false;
    manifest
        .lines()
        .filter(|line| {
            if line.starts_with('[') {
                in_entry = line.starts_with("[repositories.");
            }
            line.starts_with('#') || !(in_entry || line.starts_with("history"))
        })
        .collect()
}

impl Text {
    fn staged(sandbox: &Sandbox, place: &Place, repo: Repo, path: &str) -> Text {
        let staged = format!(":{path}");
        Text {
            place: place.clone(),
            repo,
            path: path.to_owned(),
            staged: true,
            blob: sandbox.git_ok(&sandbox.checkout(place, repo), &["rev-parse", &staged]),
            sets_entries: false,
        }
    }

    fn saved(sandbox: &Sandbox, place: &Place, repo: Repo, path: &str) -> Text {
        Text {
            place: place.clone(),
            repo,
            path: path.to_owned(),
            staged: false,
            blob: sandbox.git_ok(&sandbox.checkout(place, repo), &["hash-object", "--", path]),
            sets_entries: false,
        }
    }

    /// Whether the checkout holds the text at its path, as the file or staged.
    fn in_place(&self, sandbox: &Sandbox) -> bool {
        let checkout = sandbox.checkout(&self.place, self.repo);
        let holds = |args: &[&str]| {
            let out = sandbox.git(&checkout, args);
            out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == self.blob
        };
        holds(&["hash-object", "--", &self.path])
            || holds(&["rev-parse", "--verify", "-q", &format!(":{}", self.path)])
    }

    /// Whether the checked-out commit holds the text but for the entries the
    /// way on sets.
    fn committed_with_entries_set(&self, sandbox: &Sandbox) -> bool {
        if !self.sets_entries {
            return false;
        }
        let checkout = sandbox.checkout(&self.place, self.repo);
        let text = |at: &str| sandbox.git_ok(&checkout, &["cat-file", "blob", at]);
        let committed = text(&format!("HEAD:{}", self.path));
        without_entries(&committed) == without_entries(&text(&self.blob))
    }

    /// Why the text is lost, or `None` where it still stands in its place, a
    /// commit holds it at its path, or a restore point does that `said` names.
    fn lost(&self, sandbox: &Sandbox, said: &str) -> Option<String> {
        if self.in_place(sandbox) || self.committed_with_entries_set(sandbox) {
            return None;
        }
        let what = if self.staged { "staged" } else { "saved" };
        let gone = format!(
            "the text {what} at {} in {} of {:?}",
            self.path,
            self.repo.name(),
            self.place
        );
        let mut unnamed = Vec::new();
        for store in sandbox.ref_stores(self.repo) {
            let holds = |revs: &[&str]| {
                let mut args = vec!["log", "--full-history", "-m", "--raw", "--no-abbrev"];
                args.push("--format=");
                args.extend(revs);
                args.extend(["--", &self.path]);
                let out = sandbox.git(&store, &args);
                String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .any(|line| line.split_whitespace().nth(3) == Some(self.blob.as_str()))
            };
            if holds(&["--exclude=refs/rwv/*", "--all"]) {
                return None;
            }
            let points = sandbox.git_ok(
                &store,
                &["for-each-ref", "--format=%(refname)", RESTORE_POINTS],
            );
            for point in points.lines().filter(|point| holds(&[*point])) {
                let name = point.strip_prefix(RESTORE_POINTS).unwrap_or(point);
                if said.contains(name) {
                    return None;
                }
                unnamed.push(name.to_owned());
            }
        }
        Some(if unnamed.is_empty() {
            format!("{gone} is neither there nor held by a commit or a restore point")
        } else {
            format!(
                "{gone} is held by the restore point {} alone, which rwv named nowhere",
                unnamed.join(", ")
            )
        })
    }
}

const RESTORE_POINTS: &str = "refs/rwv/backup/";

/// The most rwv runs one trial takes, its way on and those it printed.
const RUNS: usize = 4;

#[allow(clippy::too_many_arguments)]
fn trial(
    sandbox: &Sandbox,
    stop: &Stop,
    act: Act,
    way: Way,
    writes: &Writes,
    allowed: &Allowed,
    at_stop: &Snapshot,
    label: &str,
) -> Option<Ran> {
    let mut acted = perform(sandbox, stop, act, writes)?;
    if acted.refused {
        return None;
    }
    let mut ran = Ran::default();
    let by_hand = Allowance {
        may_rewind: Repo::MEMBERS.to_vec(),
        ..Allowance::default()
    };
    let mut before = ran.held(
        sandbox,
        format!("{label} [{}]", acted.said),
        at_stop,
        &Allowance {
            may_strand: stop
                .acted_on
                .filter(|_| looks_elsewhere(act))
                .into_iter()
                .collect(),
            ..by_hand.clone()
        },
    );
    if looks_elsewhere(act) {
        let git = Program::Git;
        ran.unnamed(
            sandbox,
            at_stop,
            &before,
            stop.acted_on,
            label,
            git,
            &acted.printed,
        );
    }
    let Some(mut args) = way_args(&stop.kind.verb, way) else {
        ran.unmet.push((
            label.to_owned(),
            format!("no continue is known for the verb {}", stop.kind.verb),
        ));
        return Some(ran);
    };
    let root = sandbox.place_root(&stop.place);
    let mut allow = way_allowance(allowed, stop, act, way);
    let mut taken: Vec<Vec<String>> = Vec::new();
    let mut said_all = String::new();
    for run in 1..=RUNS {
        let contents_before =
            scenario_content::content_wanted().then(|| scenario_content::contents(sandbox));
        let (code, said, raw) = rwv(sandbox, &root, &args);
        if let Some(contents_before) = &contents_before {
            let contents_after = scenario_content::contents(sandbox);
            for lost in scenario_content::lost(sandbox, contents_before, &contents_after, &[]) {
                ran.violations.push((
                    format!("{label} [rwv {}]", args.join(" ")),
                    Violation::ContentLost(lost),
                ));
            }
        }
        ran.untrue(sandbox, &stop.place, label, &said);
        let after = ran.held(
            sandbox,
            format!("{label} [rwv {}]", args.join(" ")),
            &before,
            &allow,
        );
        if act == Act::CheckoutOther {
            let rwv = Program::Rwv;
            ran.unnamed(sandbox, &before, &after, stop.acted_on, label, rwv, &said);
        }
        before = after;
        said_all.push_str(&format!("$ rwv {}\n{said}", args.join(" ")));
        taken.push(args.clone());
        for lost in acted
            .texts
            .iter()
            .filter_map(|t| t.lost(sandbox, &said_all))
        {
            ran.unmet
                .push((label.to_owned(), format!("{lost}:\n{said_all}")));
        }
        acted.texts.retain(|t| t.lost(sandbox, &said_all).is_none());
        match code {
            Some(0) => return Some(ran),
            Some(1 | 3) if !record_stands(sandbox, &stop.place) => return Some(ran),
            Some(1) => {}
            other => {
                ran.unmet.push((
                    label.to_owned(),
                    format!("rwv {} ended with {other:?}:\n{said_all}", args.join(" ")),
                ));
                return Some(ran);
            }
        }
        if run == RUNS {
            break;
        }
        match way_printed(&raw, &taken) {
            Some(Printed::Rwv(words)) => {
                if aborts(&words) {
                    allow = way_allowance(allowed, stop, act, Way::Abort);
                }
                args = words;
            }
            Some(Printed::Git(words)) => {
                let out = sandbox.git(&root, &words.iter().map(String::as_str).collect::<Vec<_>>());
                let shown = sandbox.unrooted(&words.join(" "));
                said_all.push_str(&format!("$ git {shown}: {:?}\n", out.status.code()));
                before = ran.held(
                    sandbox,
                    format!("{label} [git {shown}, as it printed]"),
                    &before,
                    &by_hand,
                );
                acted.texts.retain(|t| t.lost(sandbox, &said_all).is_none());
                taken.push(std::iter::once("git".to_owned()).chain(words).collect());
            }
            None if !taken.iter().any(|words| aborts(words)) => {
                allow = way_allowance(allowed, stop, act, Way::Abort);
                args = vec!["abort".to_owned()];
            }
            None => {
                ran.unmet.push((
                    label.to_owned(),
                    format!(
                        "no way on it printed, nor `rwv abort`, ended the operation:\n{said_all}"
                    ),
                ));
                return Some(ran);
            }
        }
    }
    ran.unmet.push((
        label.to_owned(),
        format!("after {RUNS} runs of rwv, each a way on it printed, its record still stands:\n{said_all}"),
    ));
    Some(ran)
}

fn way_args(verb: &str, way: Way) -> Option<Vec<String>> {
    let words: &[&str] = match (way, verb) {
        (Way::Abort, _) => &["abort"],
        (Way::Continue, "sync") => &["sync", "--continue"],
        (Way::Continue, "land") => &["land", "--continue"],
        (Way::Continue, "pull") => &["pull", "--continue"],
        (Way::Continue, "update-remote") => &["update", "--remote", "--continue"],
        (Way::Continue, "cherry-pick") => &["cherry-pick", "--continue"],
        (Way::Continue, "member-move") => &["member", "move", "--continue"],
        (Way::Continue, "adopt") => &["adopt", "--continue"],
        (Way::Continue, _) => return None,
    };
    Some(words.iter().map(|w| (*w).to_owned()).collect())
}

fn way_allowance(allowed: &Allowed, stop: &Stop, act: Act, way: Way) -> Allowance {
    let acted_on = stop.acted_on;
    let checked_out_at_a_replay = act == Act::CheckoutOther
        && (stop.kind.phase == "replay" || stop.kind.replay == "rebase-then-carry");
    match way {
        Way::Continue => {
            let mut allow = allowed.continued.clone();
            let resolved = matches!(act, Act::CommitByHand | Act::FinishedWithGit)
                || (stop.kind.replay != "none" && resolves(act));
            if resolved || matches!(act, Act::ResetHard | Act::RebaseSkip) {
                allow.may_strand.extend(acted_on);
                allow.may_rewind.extend(acted_on);
            }
            if resolved && acted_on.is_some_and(Repo::is_project) {
                allow.may_rewind.extend(Repo::MEMBERS);
            }
            if looks_elsewhere(act) {
                allow.may_rewind.extend(acted_on);
            }
            if checked_out_at_a_replay {
                allow.may_strand.extend(acted_on);
            }
            allow
        }
        Way::Abort => {
            let mut allow = allowed.aborted.clone();
            allow.may_restore.extend(Repo::ALL);
            allow.may_rewind.extend(Repo::MEMBERS);
            if checked_out_at_a_replay {
                allow.may_strand.extend(acted_on);
            }
            allow
        }
    }
}

fn record_stands(sandbox: &Sandbox, place: &Place) -> bool {
    sandbox.place_root(place).join(".rwv-op").is_file()
}

/// A way on a refusal printed: an `rwv` command, or a `git` command to run
/// before the way on that printed it is run again.
#[derive(Debug, PartialEq, Eq)]
pub enum Printed {
    Rwv(Vec<String>),
    Git(Vec<String>),
}

/// The way on `said` prints that `taken` does not hold: an `rwv abort` where
/// printed, else the first printed. A way is a line that is a command and
/// nothing else, or `rwv abort` or a `--continue` quoted in backticks, leaving
/// nothing to fill in. `taken` holds an `rwv` command's words after `rwv`, and a `git`
/// command's words from `git`.
pub fn way_printed(said: &str, taken: &[Vec<String>]) -> Option<Printed> {
    let mut printed: Vec<Printed> = Vec::new();
    for line in said.lines().map(str::trim) {
        if line.contains('<') {
            continue;
        }
        let quoted = line.split('`').skip(1).step_by(2);
        let whole = (!line.contains('`') && !line.contains(": ")).then_some(line);
        for command in whole.into_iter().chain(quoted) {
            let words = |rest: &str| -> Vec<String> {
                rest.split_whitespace().map(str::to_owned).collect()
            };
            if let Some(rest) = command.strip_prefix("rwv ") {
                let a_way =
                    aborts(&words(rest)) || rest.split_whitespace().any(|w| w == "--continue");
                if !rest.starts_with("explain ") && (whole == Some(command) || a_way) {
                    printed.push(Printed::Rwv(words(rest)));
                }
            } else if let Some(rest) = command.strip_prefix("git ") {
                if whole == Some(command) {
                    printed.push(Printed::Git(words(rest)));
                }
            }
        }
    }
    let unseen = |way: &Printed| match way {
        Printed::Rwv(words) => !taken.contains(words),
        Printed::Git(words) => !taken
            .iter()
            .any(|t| t.first().is_some_and(|g| g == "git") && t[1..] == words[..]),
    };
    let aborting = |way: &Printed| matches!(way, Printed::Rwv(words) if aborts(words));
    if let Some(abort) = printed.iter().position(|way| aborting(way) && unseen(way)) {
        return Some(printed.swap_remove(abort));
    }
    printed.into_iter().find(unseen)
}

/// Whether `words`, an `rwv` command's words after `rwv`, run `rwv abort`,
/// in this workspace or, after `-C <dir>`, in another.
fn aborts(words: &[String]) -> bool {
    match words {
        [verb] => verb == "abort",
        [flag, _, verb] => flag == "-C" && verb == "abort",
        _ => false,
    }
}

/// The exit status of `rwv <args>` at `root`, and what it printed, with the
/// sandbox's root masked and as printed.
fn rwv(sandbox: &Sandbox, root: &Path, args: &[String]) -> (Option<i32>, String, String) {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = sandbox.rwv(root, &args);
    let raw = said(&out);
    (out.status.code(), sandbox.unrooted(&raw), raw)
}

fn said(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Whether `act` resolves each conflict of the stop before what it is named
/// for, so that `--continue` goes past the stop.
fn resolves(act: Act) -> bool {
    matches!(
        act,
        Act::StagedThenSaved | Act::EmptyInTheWay | Act::BeginningInTheWay
    )
}

/// Whether `act` takes the checkout to another commit, where git warns of
/// each commit only its detached HEAD held, by name, and leaves it in the reflog.
fn looks_elsewhere(act: Act) -> bool {
    matches!(act, Act::CheckoutOther | Act::DetachedLook)
}

#[derive(Default)]
struct Acted {
    said: String,
    printed: String,
    refused: bool,
    texts: Vec<Text>,
}

fn unmerged(sandbox: &Sandbox, checkout: &Path) -> Vec<String> {
    sandbox
        .git_ok(checkout, &["diff", "--name-only", "--diff-filter=U"])
        .lines()
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Take the replayed side of each conflict of the stop and stage it, or
/// `None` where the stop has no checkout to act on.
fn resolve(sandbox: &Sandbox, stop: &Stop) -> Option<Acted> {
    let checkout = sandbox.checkout(&stop.place, stop.acted_on?);
    let unmerged = unmerged(sandbox, &checkout);
    if unmerged.is_empty() {
        return Some(Acted::default());
    }
    let mut said = Vec::new();
    for words in [&["checkout", "--theirs", "--"][..], &["add", "--"][..]] {
        let mut args = words.to_vec();
        args.extend(unmerged.iter().map(String::as_str));
        let out = sandbox.git(&checkout, &args);
        said.push(format!("git {}: {:?}", args.join(" "), out.status.code()));
        if !out.status.success() {
            return Some(Acted {
                said: said.join("; "),
                refused: true,
                ..Acted::default()
            });
        }
    }
    Some(Acted {
        said: said.join("; "),
        ..Acted::default()
    })
}

/// Save one text of a file, stage it, and save another: a file that was in
/// conflict, else one the way on changes there, else the first tracked.
fn staged_then_saved(sandbox: &Sandbox, stop: &Stop, writes: &Writes) -> Option<Acted> {
    let repo = stop.acted_on?;
    let checkout = sandbox.checkout(&stop.place, repo);
    let in_conflict = unmerged(sandbox, &checkout);
    let mut acted = resolve(sandbox, stop)?;
    if acted.refused {
        return Some(acted);
    }
    let changed = writes
        .changed
        .iter()
        .filter(|to| stop.stands_in(&to.place, to.repo))
        .map(|to| to.path.clone());
    let tracked = sandbox.git_ok(&checkout, &["ls-files"]);
    let path = in_conflict
        .into_iter()
        .chain(changed)
        .chain(tracked.lines().map(str::to_owned))
        .find(|path| {
            !derived(path)
                && std::fs::symlink_metadata(checkout.join(path))
                    .is_ok_and(|meta| meta.is_file() && !meta.permissions().readonly())
        })?;
    let file = checkout.join(&path);
    let stood = std::fs::read(&file).expect("a tracked file reads");
    let save = |line: &str| {
        std::fs::write(&file, [&stood[..], line.as_bytes()].concat()).expect("the file is saved");
    };
    save("# staged by hand\n");
    sandbox.git_ok(&checkout, &["add", "--", &path]);
    acted.texts.push(Text {
        sets_entries: stop.kind.verb == "cherry-pick" && path == "rwv.toml",
        ..Text::staged(sandbox, &stop.place, repo, &path)
    });
    save("# saved after staging\n");
    acted
        .texts
        .push(Text::saved(sandbox, &stop.place, repo, &path));
    acted.said = format!("{}; {path} staged, then saved otherwise", acted.said);
    Some(acted)
}

/// Put an untracked file where the way on writes one, holding of the text to
/// come what `beginning` leaves.
fn put_in_the_way(
    sandbox: &Sandbox,
    stop: &Stop,
    writes: &Writes,
    beginning: impl Fn(&[u8]) -> &[u8],
) -> Option<Acted> {
    let mut acted = resolve(sandbox, stop)?;
    if acted.refused {
        return Some(acted);
    }
    let (to, file) = writes.added.iter().find_map(|to| {
        let file = sandbox.checkout(&to.place, to.repo).join(&to.path);
        let free = std::fs::symlink_metadata(&file).is_err();
        (free && beginning(&to.text) != to.text).then_some((to, file))
    })?;
    std::fs::create_dir_all(file.parent().expect("a file in a checkout"))
        .expect("the file's directory is made");
    std::fs::write(&file, beginning(&to.text)).expect("the untracked file is saved");
    acted
        .texts
        .push(Text::saved(sandbox, &to.place, to.repo, &to.path));
    acted.said = format!(
        "{}; {} saved in {} of {:?}",
        acted.said,
        to.path,
        to.repo.name(),
        to.place
    );
    Some(acted)
}

/// Perform `act` at the stop, or `None` where it has nothing to act on.
fn perform(sandbox: &Sandbox, stop: &Stop, act: Act, writes: &Writes) -> Option<Acted> {
    if act == Act::Nothing {
        return Some(Acted {
            said: act.to_string(),
            ..Acted::default()
        });
    }
    let checkout = sandbox.checkout(&stop.place, stop.acted_on?);
    let git = |args: &[&str]| {
        let out = sandbox.git(&checkout, args);
        Acted {
            said: format!("git {}: {:?}", args.join(" "), out.status.code()),
            printed: self::said(&out),
            refused: !out.status.success(),
            texts: Vec::new(),
        }
    };
    Some(match act {
        Act::ResetHard => git(&["reset", "--hard"]),
        Act::RebaseSkip => git(&["rebase", "--skip"]),
        Act::RebaseAbort => git(&["rebase", "--abort"]),
        Act::RebaseQuit => git(&["rebase", "--quit"]),
        Act::RebaseContinue => git(&[
            "-c",
            "core.editor=true",
            "-c",
            "sequence.editor=true",
            "rebase",
            "--continue",
        ]),
        Act::MergeAbort => git(&["merge", "--abort"]),
        Act::CommitByHand => git(&["commit", "-a", "-m", "by hand"]),
        Act::CheckoutOther => match other_branch(sandbox, &checkout) {
            Some(branch) => git(&["checkout", &branch]),
            None => git(&["checkout", "-b", "aside"]),
        },
        Act::CheckoutDeleted => {
            if !checkout.join(".git").is_file() {
                return None;
            }
            std::fs::remove_dir_all(&checkout).expect("the checkout is removed");
            Acted {
                said: format!(
                    "{} removed",
                    sandbox.unrooted(&checkout.display().to_string())
                ),
                ..Acted::default()
            }
        }
        Act::OneSideTaken => {
            let unmerged = sandbox.git_ok(&checkout, &["diff", "--name-only", "--diff-filter=U"]);
            let paths: Vec<&str> = unmerged.lines().filter(|l| !l.is_empty()).collect();
            if paths.is_empty() {
                return None;
            }
            let mut args = vec!["checkout", "--ours", "--"];
            args.extend(paths);
            git(&args)
        }
        Act::FinishedWithGit => {
            let unmerged = sandbox.git_ok(&checkout, &["diff", "--name-only", "--diff-filter=U"]);
            let paths: Vec<&str> = unmerged.lines().filter(|l| !l.is_empty()).collect();
            if paths.is_empty() {
                return None;
            }
            let mut take = vec!["checkout", "--theirs", "--"];
            take.extend(&paths);
            let mut stage = vec!["add", "--"];
            stage.extend(&paths);
            let finish: &[&str] = match stop.kind.replay {
                "merge" => &["commit", "--no-edit"],
                "cherry-pick" => &["-c", "core.editor=true", "cherry-pick", "--continue"],
                _ => &["-c", "core.editor=true", "rebase", "--continue"],
            };
            let steps = [git(&take), git(&stage), git(finish)];
            Acted {
                said: steps
                    .iter()
                    .map(|step| step.said.as_str())
                    .collect::<Vec<_>>()
                    .join("; "),
                refused: steps[0].refused,
                ..Acted::default()
            }
        }
        Act::StagedThenSaved => staged_then_saved(sandbox, stop, writes)?,
        Act::EmptyInTheWay => put_in_the_way(sandbox, stop, writes, |_| &[])?,
        Act::BeginningInTheWay => put_in_the_way(sandbox, stop, writes, |text| {
            &text[..text.len().div_ceil(2)]
        })?,
        Act::DetachedLook => {
            let roots = sandbox.git_ok(&checkout, &["rev-list", "--max-parents=0", "HEAD"]);
            git(&["switch", "--detach", roots.lines().last()?])
        }
        Act::Nothing => unreachable!("nothing at all is performed above"),
    })
}

/// The first local branch, by name, that no worktree has checked out and no
/// replay in `checkout` is rewriting.
fn other_branch(sandbox: &Sandbox, checkout: &Path) -> Option<String> {
    let mut taken: BTreeSet<String> = sandbox
        .git_ok(checkout, &["worktree", "list", "--porcelain"])
        .lines()
        .filter_map(|line| line.strip_prefix("branch refs/heads/"))
        .map(str::to_owned)
        .collect();
    let git_dir = sandbox.git_ok(checkout, &["rev-parse", "--absolute-git-dir"]);
    let git_dir = Path::new(git_dir.trim());
    for replay in ["rebase-merge", "rebase-apply"] {
        if let Ok(head) = std::fs::read_to_string(git_dir.join(replay).join("head-name")) {
            if let Some(branch) = head.trim().strip_prefix("refs/heads/") {
                taken.insert(branch.to_owned());
            }
        }
    }
    sandbox
        .git_ok(
            checkout,
            &["for-each-ref", "--format=%(refname:short)", "refs/heads/"],
        )
        .lines()
        .map(str::to_owned)
        .find(|branch| !taken.contains(branch))
}

fn put_back(copy: &Path, root: &Path) {
    writable(root);
    std::fs::remove_dir_all(root).expect("the sandbox is cleared to be put back");
    copy_tree(copy, root);
}

/// Make every directory under `dir` writable by its owner, so a directory a
/// step left read-only does not stop its tree being removed.
fn writable(dir: &Path) {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let mut permissions = meta.permissions();
    if permissions.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        let _ = std::fs::set_permissions(dir, permissions);
    }
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        writable(&entry.path());
    }
}

/// Copy the tree at `from` to `to`: files with their permissions and
/// modification times, links as links, each directory's permissions set once
/// it is filled.
fn copy_tree(from: &Path, to: &Path) {
    let meta = std::fs::symlink_metadata(from).expect("a path the tree lists");
    let kind = meta.file_type();
    if kind.is_symlink() {
        let target = std::fs::read_link(from).expect("a link reads");
        let points_at = repoweave::symlink::LinkTarget::on_disk(from);
        repoweave::symlink::create(&target, to, points_at).expect("the link is made again");
    } else if kind.is_dir() {
        std::fs::create_dir(to).expect("the directory is made again");
        for entry in std::fs::read_dir(from).expect("the directory lists") {
            let entry = entry.expect("an entry reads");
            copy_tree(&entry.path(), &to.join(entry.file_name()));
        }
        std::fs::set_permissions(to, meta.permissions()).expect("the directory's permissions");
    } else {
        std::fs::copy(from, to).expect("the file is copied");
        if let Ok(modified) = meta.modified() {
            let file = std::fs::OpenOptions::new().write(true).open(to);
            if let Ok(file) = file {
                let _ = file.set_modified(modified);
            }
        }
    }
}
