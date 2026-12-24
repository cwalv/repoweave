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
//! Where the content check of `tests/common/scenario_content.rs` is on, each
//! rwv run of a trial is held to it as well: no file content a checkout held
//! before the run is lost by it. A person's own git action is not, as that
//! check holds no plain git step.
//!
//! A way on is held to what the step that reached the stop was allowed, but
//! stranding, and to what the scenario's own later steps that end the
//! operation declare. Beyond that a continue may strand in the
//! stopped repo after a commit by hand or a replay finished with git, as a
//! resolution replaces the commit it resolves, and after `git reset --hard` or `git rebase --skip`, which leave
//! the stopped commit out under git's own `--continue` too. A continue may
//! move back the pin of a member checked out on another branch, as the relock
//! records where a checkout stands, and every pin where a resolution in the
//! project repo chose the lock. After a checkout of another branch at a stop in
//! a replay, either way on may strand in that repo, since git leaves the
//! commit in the reflog only, too; what rwv prints must then name each commit
//! it left out. What rwv says of a
//! commit it left out is held instead: a line saying a re-pin dropped a commit
//! already on the target must find that commit's change in the new pin. An
//! abort may put any repo back and move any pin back.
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
//! [`KNOWN_FAILURES`], by kind, action and way on, and by scenario where the
//! fault shows in some scenarios of a kind and not others: it is announced
//! and not counted, and a listed crossing that passes fails the run, so an
//! entry goes with its fix.

use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;
use std::sync::Mutex;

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
    Nothing,
}

const ACTS: [Act; 12] = [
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
    /// The scenario it holds in, or every scenario.
    scenario: Option<&'static str>,
    verb: &'static str,
    replay: &'static str,
    repo: &'static str,
    phase: &'static str,
    act: Act,
    way: Way,
    fault: &'static str,
}

const PROJECT_CHECKOUT_GONE: &str =
    "with the project's checkout deleted at a stop, no rwv command ends the operation";

const ABORT_FAILS_AT_ADVANCE: &str = "an abort at a landing's advance-target phase fails on the \
     target's rwv.lock, and nothing ends the operation";

const ABORT_LEAVES_UNREACHABLE_PIN: &str = "an abort of a landing killed at advance-target leaves \
     the target's lock pinning a commit no ref reaches";

const QUIT_BEFORE_A_CARRY: &str = "after git rebase --quit at a stop with a carry still to come, \
     nothing ends the operation";

const FINISHED_WITH_GIT: &str = "a stop resolved or finished by hand with git, then a continue, \
     strands a commit or leaves a pin no ref reaches";

const REPLAY_FILES_LEFT: &str = "a replay record is left in the git directory after its \
     operation ends";

const KNOWN_FAILURES: &[KnownFailure] = &[
    KnownFailure {
        scenario: None,
        verb: "cherry-pick",
        replay: "cherry-pick",
        repo: "project",
        phase: "replay",
        act: Act::CheckoutDeleted,
        way: Way::Abort,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: None,
        verb: "cherry-pick",
        replay: "cherry-pick",
        repo: "project",
        phase: "replay",
        act: Act::CheckoutDeleted,
        way: Way::Continue,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: None,
        verb: "land",
        replay: "carry",
        repo: "project",
        phase: "relock",
        act: Act::CheckoutDeleted,
        way: Way::Abort,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: None,
        verb: "land",
        replay: "carry",
        repo: "project",
        phase: "relock",
        act: Act::CheckoutDeleted,
        way: Way::Continue,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: Some("land --continue composes a merge the stop left"),
        verb: "land",
        replay: "merge",
        repo: "member",
        phase: "replay",
        act: Act::Nothing,
        way: Way::Abort,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: Some("land --continue composes a merge the stop left"),
        verb: "land",
        replay: "merge",
        repo: "member",
        phase: "replay",
        act: Act::Nothing,
        way: Way::Continue,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: Some("land --continue composes a merge the stop left"),
        verb: "land",
        replay: "merge",
        repo: "member",
        phase: "replay",
        act: Act::OneSideTaken,
        way: Way::Abort,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: Some("land --continue composes a merge the stop left"),
        verb: "land",
        replay: "merge",
        repo: "member",
        phase: "replay",
        act: Act::OneSideTaken,
        way: Way::Continue,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: None,
        verb: "land",
        replay: "merge",
        repo: "project",
        phase: "relock",
        act: Act::CheckoutDeleted,
        way: Way::Abort,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: None,
        verb: "land",
        replay: "merge",
        repo: "project",
        phase: "relock",
        act: Act::CheckoutDeleted,
        way: Way::Continue,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: None,
        verb: "land",
        replay: "merge",
        repo: "project",
        phase: "replay",
        act: Act::CheckoutDeleted,
        way: Way::Abort,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: None,
        verb: "land",
        replay: "merge",
        repo: "project",
        phase: "replay",
        act: Act::CheckoutDeleted,
        way: Way::Continue,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: Some("continue keeps the consent it was given"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "advance-target",
        act: Act::CheckoutDeleted,
        way: Way::Abort,
        fault: ABORT_LEAVES_UNREACHABLE_PIN,
    },
    KnownFailure {
        scenario: Some("landing stops where the landed lock does not read"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "advance-target",
        act: Act::CheckoutDeleted,
        way: Way::Abort,
        fault: ABORT_FAILS_AT_ADVANCE,
    },
    KnownFailure {
        scenario: Some("landing stops where the landed lock does not read"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "advance-target",
        act: Act::CheckoutDeleted,
        way: Way::Continue,
        fault: ABORT_FAILS_AT_ADVANCE,
    },
    KnownFailure {
        scenario: Some("continue keeps the consent it was given"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "advance-target",
        act: Act::CheckoutOther,
        way: Way::Abort,
        fault: ABORT_LEAVES_UNREACHABLE_PIN,
    },
    KnownFailure {
        scenario: Some("landing stops where the landed lock does not read"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "advance-target",
        act: Act::CheckoutOther,
        way: Way::Abort,
        fault: ABORT_FAILS_AT_ADVANCE,
    },
    KnownFailure {
        scenario: Some("landing stops where the landed lock does not read"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "advance-target",
        act: Act::CheckoutOther,
        way: Way::Continue,
        fault: ABORT_FAILS_AT_ADVANCE,
    },
    KnownFailure {
        scenario: Some("continue keeps the consent it was given"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "advance-target",
        act: Act::Nothing,
        way: Way::Abort,
        fault: ABORT_LEAVES_UNREACHABLE_PIN,
    },
    KnownFailure {
        scenario: Some("landing stops where the landed lock does not read"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "advance-target",
        act: Act::Nothing,
        way: Way::Abort,
        fault: ABORT_FAILS_AT_ADVANCE,
    },
    KnownFailure {
        scenario: Some("landing stops where the landed lock does not read"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "advance-target",
        act: Act::Nothing,
        way: Way::Continue,
        fault: ABORT_FAILS_AT_ADVANCE,
    },
    KnownFailure {
        scenario: Some("continue keeps the consent it was given"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "advance-target",
        act: Act::ResetHard,
        way: Way::Abort,
        fault: ABORT_LEAVES_UNREACHABLE_PIN,
    },
    KnownFailure {
        scenario: Some("landing stops where the landed lock does not read"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "advance-target",
        act: Act::ResetHard,
        way: Way::Abort,
        fault: ABORT_FAILS_AT_ADVANCE,
    },
    KnownFailure {
        scenario: Some("landing stops where the landed lock does not read"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "advance-target",
        act: Act::ResetHard,
        way: Way::Continue,
        fault: ABORT_FAILS_AT_ADVANCE,
    },
    KnownFailure {
        scenario: Some("a landing finished mid-rebase by hand, then an own commit, aborted"),
        verb: "land",
        replay: "none",
        repo: "none",
        phase: "replay",
        act: Act::Nothing,
        way: Way::Continue,
        fault: FINISHED_WITH_GIT,
    },
    KnownFailure {
        scenario: Some("a landing killed in a record line is taken as finished"),
        verb: "land",
        replay: "rebase",
        repo: "member",
        phase: "replay",
        act: Act::RebaseQuit,
        way: Way::Abort,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: Some("a landing whose member replay is killed names the interrupted write"),
        verb: "land",
        replay: "rebase",
        repo: "member",
        phase: "replay",
        act: Act::RebaseQuit,
        way: Way::Abort,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: Some("a landing killed in a record line is taken as finished"),
        verb: "land",
        replay: "rebase",
        repo: "member",
        phase: "replay",
        act: Act::RebaseQuit,
        way: Way::Continue,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: Some("a landing whose member replay is killed names the interrupted write"),
        verb: "land",
        replay: "rebase",
        repo: "member",
        phase: "replay",
        act: Act::RebaseQuit,
        way: Way::Continue,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: None,
        verb: "land",
        replay: "rebase",
        repo: "project",
        phase: "replay",
        act: Act::CheckoutDeleted,
        way: Way::Abort,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: None,
        verb: "land",
        replay: "rebase",
        repo: "project",
        phase: "replay",
        act: Act::CheckoutDeleted,
        way: Way::Continue,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: Some("continue refused on its resolution aborts"),
        verb: "land",
        replay: "rebase",
        repo: "project",
        phase: "replay",
        act: Act::Nothing,
        way: Way::Continue,
        fault: FINISHED_WITH_GIT,
    },
    KnownFailure {
        scenario: Some(
            "a landing whose project replay is killed in a record line names the interrupted write",
        ),
        verb: "land",
        replay: "rebase",
        repo: "project",
        phase: "replay",
        act: Act::RebaseQuit,
        way: Way::Abort,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: Some("a landing whose project replay is killed names the interrupted write"),
        verb: "land",
        replay: "rebase",
        repo: "project",
        phase: "replay",
        act: Act::RebaseQuit,
        way: Way::Abort,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: Some(
            "a landing whose project replay is killed in a record line names the interrupted write",
        ),
        verb: "land",
        replay: "rebase",
        repo: "project",
        phase: "replay",
        act: Act::RebaseQuit,
        way: Way::Continue,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: Some("a landing whose project replay is killed names the interrupted write"),
        verb: "land",
        replay: "rebase",
        repo: "project",
        phase: "replay",
        act: Act::RebaseQuit,
        way: Way::Continue,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: None,
        verb: "sync",
        replay: "carry",
        repo: "project",
        phase: "replay",
        act: Act::CheckoutDeleted,
        way: Way::Abort,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: None,
        verb: "sync",
        replay: "carry",
        repo: "project",
        phase: "replay",
        act: Act::CheckoutDeleted,
        way: Way::Continue,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: None,
        verb: "sync",
        replay: "merge",
        repo: "project",
        phase: "replay",
        act: Act::CheckoutDeleted,
        way: Way::Abort,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: None,
        verb: "sync",
        replay: "merge",
        repo: "project",
        phase: "replay",
        act: Act::CheckoutDeleted,
        way: Way::Continue,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: Some("a left child's sync killed then aborted"),
        verb: "sync",
        replay: "none",
        repo: "none",
        phase: "replay",
        act: Act::CheckoutOther,
        way: Way::Abort,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: Some("a left child's sync killed then aborted"),
        verb: "sync",
        replay: "none",
        repo: "none",
        phase: "replay",
        act: Act::CheckoutOther,
        way: Way::Continue,
        fault: REPLAY_FILES_LEFT,
    },
    KnownFailure {
        scenario: Some("stack: an abort after a carry stopped"),
        verb: "sync",
        replay: "none",
        repo: "none",
        phase: "replay",
        act: Act::Nothing,
        way: Way::Continue,
        fault: FINISHED_WITH_GIT,
    },
    KnownFailure {
        scenario: None,
        verb: "sync",
        replay: "rebase",
        repo: "project",
        phase: "replay",
        act: Act::CheckoutDeleted,
        way: Way::Abort,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: None,
        verb: "sync",
        replay: "rebase",
        repo: "project",
        phase: "replay",
        act: Act::CheckoutDeleted,
        way: Way::Continue,
        fault: PROJECT_CHECKOUT_GONE,
    },
    KnownFailure {
        scenario: Some(
            "stack: a sync continued after its project tip moved recomposes the project carry",
        ),
        verb: "sync",
        replay: "rebase-then-carry",
        repo: "member",
        phase: "replay",
        act: Act::FinishedWithGit,
        way: Way::Continue,
        fault: FINISHED_WITH_GIT,
    },
    KnownFailure {
        scenario: Some("stack: a sync continued after its relock keeps it"),
        verb: "sync",
        replay: "rebase-then-carry",
        repo: "member",
        phase: "replay",
        act: Act::FinishedWithGit,
        way: Way::Continue,
        fault: FINISHED_WITH_GIT,
    },
    KnownFailure {
        scenario: Some(
            "stack: under updateRefs, a stopped carry moves no dependent and aborts clean",
        ),
        verb: "sync",
        replay: "rebase-then-carry",
        repo: "member",
        phase: "replay",
        act: Act::FinishedWithGit,
        way: Way::Continue,
        fault: FINISHED_WITH_GIT,
    },
    KnownFailure {
        scenario: Some(
            "stack: a sync continued after its project tip moved recomposes the project carry",
        ),
        verb: "sync",
        replay: "rebase-then-carry",
        repo: "member",
        phase: "replay",
        act: Act::RebaseAbort,
        way: Way::Continue,
        fault: FINISHED_WITH_GIT,
    },
    KnownFailure {
        scenario: Some("stack: a sync continued after its relock keeps it"),
        verb: "sync",
        replay: "rebase-then-carry",
        repo: "member",
        phase: "replay",
        act: Act::RebaseAbort,
        way: Way::Continue,
        fault: FINISHED_WITH_GIT,
    },
    KnownFailure {
        scenario: Some(
            "stack: under updateRefs, a stopped carry moves no dependent and aborts clean",
        ),
        verb: "sync",
        replay: "rebase-then-carry",
        repo: "member",
        phase: "replay",
        act: Act::RebaseAbort,
        way: Way::Continue,
        fault: FINISHED_WITH_GIT,
    },
    KnownFailure {
        scenario: Some("stack: a rebase that stops without a conflict is not reported as one"),
        verb: "sync",
        replay: "rebase-then-carry",
        repo: "member",
        phase: "replay",
        act: Act::RebaseQuit,
        way: Way::Abort,
        fault: QUIT_BEFORE_A_CARRY,
    },
    KnownFailure {
        scenario: Some("stack: a rebase that stops without a conflict is not reported as one"),
        verb: "sync",
        replay: "rebase-then-carry",
        repo: "member",
        phase: "replay",
        act: Act::RebaseQuit,
        way: Way::Continue,
        fault: QUIT_BEFORE_A_CARRY,
    },
];

impl KnownFailure {
    fn covers(&self, scenario: &str, kind: &Kind, act: Act, way: Way) -> bool {
        self.scenario.is_none_or(|named| named == scenario)
            && (self.verb, self.replay, self.repo, self.phase)
                == (
                    kind.verb.as_str(),
                    kind.replay,
                    kind.repo,
                    kind.phase.as_str(),
                )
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
    for trial in ran {
        let known = KNOWN_FAILURES
            .iter()
            .find(|known| known.covers(scenario, &trial.kind, trial.act, trial.way));
        match (known, trial.failed()) {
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
        for act in ACTS {
            for way in [Way::Continue, Way::Abort] {
                let label = format!(
                    "{step}; stop {} at {:?}: {act}, then {way}",
                    stop.kind, stop.place
                );
                let ran = trial(sandbox, stop, act, way, allowed, at_stop, &label);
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

    /// Each commit of `repo` a ref reached before an rwv run and none reaches
    /// after it, which what the run printed, `said`, does not name: a commit
    /// rwv leaves out is named where it is left.
    fn unnamed(
        &mut self,
        sandbox: &Sandbox,
        before: &Snapshot,
        after: &Snapshot,
        repo: Option<Repo>,
        label: &str,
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
            if Some(*in_repo) == repo && !said.contains(&commit[..12]) {
                self.unmet.push((
                    label.to_owned(),
                    format!("rwv left {commit} out, and what it printed names it nowhere:\n{said}"),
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

/// The most rwv runs one trial takes, its way on and those it printed.
const RUNS: usize = 4;

fn trial(
    sandbox: &Sandbox,
    stop: &Stop,
    act: Act,
    way: Way,
    allowed: &Allowed,
    at_stop: &Snapshot,
    label: &str,
) -> Option<Ran> {
    let acted = perform(sandbox, stop, act)?;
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
        &by_hand,
    );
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
            ran.unnamed(sandbox, &before, &after, stop.acted_on, label, &said);
        }
        before = after;
        said_all.push_str(&format!("$ rwv {}\n{said}", args.join(" ")));
        taken.push(args.clone());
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
            let resolved = matches!(act, Act::CommitByHand | Act::FinishedWithGit);
            if resolved || matches!(act, Act::ResetHard | Act::RebaseSkip) {
                allow.may_strand.extend(acted_on);
                allow.may_rewind.extend(acted_on);
            }
            if resolved && acted_on.is_some_and(Repo::is_project) {
                allow.may_rewind.extend(Repo::MEMBERS);
            }
            if act == Act::CheckoutOther {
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

struct Acted {
    said: String,
    refused: bool,
}

/// Perform `act` at the stop, or `None` where it has nothing to act on.
fn perform(sandbox: &Sandbox, stop: &Stop, act: Act) -> Option<Acted> {
    if act == Act::Nothing {
        return Some(Acted {
            said: act.to_string(),
            refused: false,
        });
    }
    let checkout = sandbox.checkout(&stop.place, stop.acted_on?);
    let git = |args: &[&str]| {
        let out = sandbox.git(&checkout, args);
        Acted {
            said: format!("git {}: {:?}", args.join(" "), out.status.code()),
            refused: !out.status.success(),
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
                refused: false,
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
            }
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
