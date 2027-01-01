//! Of two commands at once in one checkout the second is refused before it writes, and
//! no branch moves that nobody named.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use super::branch_create_whole_test::{write, Weave, LIB, PROJECT};
use crate::common;
use common::{cli::describe, git_in, pause::Paused};

const IN_THE_WEAVE: [&[&str]; 3] = [&["switch", "fresh"], &["update"], &["lock", "--commit"]];

fn rwv(at: &Path, args: &[&str]) -> Command {
    let mut rwv = common::rwv_std();
    rwv.args(args).current_dir(at);
    rwv
}

fn ran(at: &Path, args: &[&str]) -> Output {
    rwv(at, args).output().unwrap()
}

#[track_caller]
fn done(at: &Path, args: &[&str]) -> String {
    let out = ran(at, args);
    assert!(out.status.success(), "rwv {args:?}: {}", describe(&out));
    describe(&out)
}

fn commits(at: &Path, file: &str) {
    write(at, file, "new\n");
    git_in(at, &["add", file]);
    git_in(at, &["commit", "-qm", file]);
}

/// The seat `two` beside the weave, and a branch `fresh` that is a commit behind `main`
/// in the project.
fn with_seat() -> (Weave, PathBuf) {
    let weave = Weave::new();
    weave.done(&["branch", "create", "fresh"]);
    weave.done(&["switch", "main"]);
    commits(&weave.project(), "first.txt");
    weave.done(&["workweave", "create", "two"]);
    let beside = weave.at.parent().unwrap().join(".workweaves");
    let seat = beside.join(format!("{PROJECT}--two"));
    (weave, seat)
}

/// What each checkout of the workspace at `at` is on, and its text, index and branches.
fn stand(at: &Path) -> Vec<String> {
    let project = at.join("projects").join(PROJECT);
    let checkouts = [project, at.join("github/o/app"), at.join(LIB)];
    let of = |dir: &PathBuf| {
        let asks: [&[&str]; 4] = [
            &["symbolic-ref", "-q", "HEAD"],
            &["for-each-ref", "refs/heads"],
            &["ls-files", "-s"],
            &["status", "--porcelain"],
        ];
        asks.map(|args| git_in(dir, args)).join("\n")
    };
    checkouts.iter().map(of).collect()
}

/// A command of the older route, in the seat or in the weave, with where it's held and
/// the workspace that it's writing in there.
struct Older {
    args: &'static [&'static str],
    point: &'static str,
    operation: &'static str,
    in_seat: bool,
    writes_in_seat: bool,
    ready: fn(&Weave, &Path),
}

const OLDER: [Older; 4] = [
    Older {
        args: &["pull"],
        point: "advance-marked",
        operation: "Advance",
        in_seat: false,
        writes_in_seat: false,
        ready: |weave, _| {
            let project = weave.project();
            commits(&project, "theirs.txt");
            git_in(&project, &["push", "-q", "origin", "main"]);
            git_in(&project, &["reset", "-q", "--hard", "HEAD~1"]);
        },
    },
    Older {
        args: &["land"],
        point: "advance-marked",
        operation: "Advance",
        in_seat: true,
        writes_in_seat: false,
        ready: |_, seat| commits(&seat.join("projects").join(PROJECT), "landed.txt"),
    },
    Older {
        args: &["sync"],
        point: "advance-marked",
        operation: "Advance",
        in_seat: true,
        writes_in_seat: true,
        ready: |weave, _| commits(&weave.project(), "ahead.txt"),
    },
    Older {
        args: &["cherry-pick", "main"],
        point: "integrate-marked",
        operation: "Copy",
        in_seat: true,
        writes_in_seat: true,
        ready: |weave, _| commits(&weave.project(), "picked.txt"),
    },
];

impl Older {
    fn workspaces<'w>(&self, weave: &'w Weave, seat: &'w Path) -> [&'w Path; 2] {
        let of = |in_seat| if in_seat { seat } else { &weave.at };
        [of(self.in_seat), of(self.writes_in_seat)]
    }
}

/// Another branch in the seat, as `fresh` is one in the weave.
fn in_the(at: &Path, seat: &Path, args: &'static [&'static str]) -> Vec<&'static str> {
    match (at == seat, args) {
        (true, ["switch", _]) => vec!["switch", "other"],
        _ => args.to_vec(),
    }
}

fn with_other(seat: &Path) {
    let was = git_in(
        seat.join("projects").join(PROJECT),
        &["branch", "--show-current"],
    );
    done(seat, &["branch", "create", "other"]);
    done(seat, &["switch", &was]);
}

#[test]
fn what_an_older_command_is_writing_in_no_other_changes_until_it_is_through() {
    for older in OLDER {
        for args in IN_THE_WEAVE {
            let (weave, seat) = with_seat();
            with_other(&seat);
            (older.ready)(&weave, &seat);
            let [runs_in, writes_in] = older.workspaces(&weave, &seat);
            let pause = weave.at.parent().unwrap().join("pause");
            let held = Paused::spawn(rwv(runs_in, older.args), older.point, &pause);
            let held = held.unwrap_or_else(|e| panic!("{:?}: {e}", older.args));
            // Without one there's nothing to lock, and a landing has still to look at it.
            if args[0] == "lock" && older.args != ["land"] {
                commits(&writes_in.join(LIB), "unlocked.txt");
            }
            let stood = stand(writes_in);
            let args = in_the(writes_in, &seat, args);

            let out = ran(writes_in, &args);

            let case = format!("{args:?} beside {:?}: {}", older.args, describe(&out));
            assert_eq!(stand(writes_in), stood, "{case}");
            let (of, pid) = (older.operation, held.pid());
            let names_it = case.contains("in progress")
                || case.contains(&format!("another rwv call ({of}, pid {pid} on "));
            // An update moves members alone, and may find none that the other is writing in.
            let does_nothing = args == ["update"] && out.status.success();
            let is_refused = out.status.code() == Some(1) && names_it;
            assert!(is_refused || does_nothing, "{case}");
            let out = held.release();
            assert!(out.status.success(), "{case}\n{}", describe(&out));
        }
    }
}

#[test]
fn a_pull_beside_a_switch_leaves_the_branch_it_goes_to_where_it_is() {
    let (weave, seat) = with_seat();
    (OLDER[0].ready)(&weave, &seat);
    let fresh = || git_in(weave.project(), &["rev-parse", "fresh"]);
    let stood = fresh();
    let pause = weave.at.parent().unwrap().join("pause");
    let pull = Paused::spawn(rwv(&weave.at, &["pull"]), "advance-marked", &pause).unwrap();

    let out = ran(&weave.at, &["switch", "fresh"]);

    let pulled = pull.release();
    assert!(pulled.status.success(), "{}", describe(&pulled));
    assert_eq!(fresh(), stood, "{}", describe(&out));
    weave.done(&["switch", "fresh"]);
    assert_eq!(fresh(), stood);
}

#[test]
fn a_command_of_the_older_route_writes_nothing_where_a_switch_holds_the_checkout() {
    std::thread::scope(|scope| {
        for older in &OLDER {
            scope.spawn(|| writes_nothing_beside_a_switch(older));
        }
    });
}

fn writes_nothing_beside_a_switch(older: &Older) {
    let (weave, seat) = with_seat();
    with_other(&seat);
    (older.ready)(&weave, &seat);
    let [runs_in, writes_in] = older.workspaces(&weave, &seat);
    let beside = weave.at.parent().unwrap();
    let args = in_the(writes_in, &seat, IN_THE_WEAVE[0]);
    let switch = rwv(writes_in, &args);
    let switch = Paused::spawn(switch, "checkouts-held", &beside.join("held")).unwrap();
    let stood = stand(writes_in);

    let marked = beside.join("marked");
    let went = Paused::spawn(rwv(runs_in, older.args), older.point, &marked);

    let case = format!("{:?} beside a switch", older.args);
    let said = went.err().unwrap_or_else(|| panic!("{case} went on"));
    assert!(
        said.contains("another rwv call is writing it") && !said.contains("pid 0"),
        "{case}: {said}"
    );
    assert_eq!(stand(writes_in), stood, "{case}: {said}");
    let out = switch.release();
    assert!(out.status.success(), "{case}: {said}\n{}", describe(&out));
}

/// Each calls the writer on its way, for the members or for the seat that goes.
#[test]
fn no_command_of_the_older_route_keeps_itself_out() {
    for (args, in_seat) in [
        (&["land"][..], true),
        (&["land", "--retire"], true),
        (&["sync"], true),
        (&["pull"], true),
        (&["pull"], false),
        (&["update"], true),
        (&["update", "--remote"], false),
        (&["cherry-pick", "main"], true),
    ] {
        let (weave, seat) = with_seat();
        commits(&weave.lib(), "ahead.txt");
        weave.done(&["lock", "--commit"]);
        if args[0] == "land" {
            done(&seat, &["sync"]);
            commits(&seat.join(LIB), "landed.txt");
        }
        let at = if in_seat { &seat } else { &weave.at };

        done(at, args);
    }
}

/// A hook's rwv is no other than the one that waits for the hook.
#[cfg(unix)]
#[test]
fn an_rwv_that_a_hook_starts_in_a_held_checkout_is_refused_and_keeps_nobody_waiting() {
    for args in ["lock --commit", "pull"] {
        let (weave, _) = with_seat();
        let said = weave.at.parent().unwrap().join("said");
        let hook = weave.project().join(".git/hooks/reference-transaction");
        let rwv = env!("CARGO_BIN_EXE_rwv");
        let does = format!(
            "[ \"$1\" = prepared ] || exit 0\n\
             [ -e '{said}' ] && exit 0\n\
             '{rwv}' -C '{at}' {args} > '{said}' 2>&1\n\
             echo \"ended $?\" >> '{said}'",
            said = said.display(),
            at = weave.at.display(),
        );
        common::write_executable(&hook, &does);
        let began = std::time::Instant::now();

        weave.done(&["switch", "fresh"]);

        let took = began.elapsed();
        let said = std::fs::read_to_string(said).unwrap();
        assert!(said.contains("ended 1"), "{args}: {said}");
        assert!(said.contains("a git hook started this"), "{args}: {said}");
        assert!(took.as_secs() < 60, "{args}: {took:?}: {said}");
    }
}

/// The first git that moves the ref named `place` in the checkout `at` writes its number
/// to the first of the two files, and waits for the second.
#[cfg(unix)]
fn a_git_waits(weave: &Weave, at: &Path, place: &str) -> [PathBuf; 2] {
    let [runs, go] = ["runs", "go"].map(|name| weave.at.parent().unwrap().join(name));
    let does = format!(
        "[ \"$1\" = prepared ] && [ ! -e '{runs}' ] && grep -q '{place}$' || exit 0\n\
         echo $PPID > '{runs}.new'; mv '{runs}.new' '{runs}'\n\
         n=0; while [ ! -e '{go}' ] && [ $n -lt 600 ]; do sleep 0.1; n=$((n+1)); done",
        runs = runs.display(),
        go = go.display(),
    );
    common::write_executable(&at.join(".git/hooks/reference-transaction"), &does);
    [runs, go]
}

/// What a killed rwv started goes on in the checkout, and would write the files and the
/// index of the one branch under the other.
#[cfg(unix)]
#[test]
fn nothing_is_written_where_a_git_of_a_killed_pull_still_runs() {
    // Before its merge has written anything, and once it has all but the branch.
    let (before, late) = ("ORIG_HEAD", "refs/heads/main");
    for (args, place) in [
        (&["switch", "fresh"][..], before),
        (&["branch", "create", "more"], before),
        (&["lock", "--commit"], before),
        (&["pull"], late),
    ] {
        let (weave, seat) = with_seat();
        (OLDER[0].ready)(&weave, &seat);
        commits(&weave.lib(), "unlocked.txt");
        let [runs, go] = a_git_waits(&weave, &weave.project(), place);
        let mut pull = rwv(&weave.at, &["pull"]).spawn().unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !runs.exists() {
            assert!(std::time::Instant::now() < until, "no git of the pull ran");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        pull.kill().unwrap();
        pull.wait().unwrap();
        let stood = stand(&weave.at);

        let out = ran(&weave.at, args);

        let stands = stand(&weave.at);
        std::fs::write(&go, "").unwrap();
        let git = std::fs::read_to_string(&runs).unwrap();
        let case = format!("{args:?}: {}", describe(&out));
        assert_eq!(out.status.code(), Some(1), "{case}");
        let names_it = format!(
            "{}: the VCS process {git}, which a killed rwv command started, still runs there; \
             wait until it has ended, or end it (`kill {git}`), and run this again",
            weave.project().display(),
            git = git.trim()
        );
        assert!(case.contains(&names_it), "{names_it}\n{case}");
        assert_eq!(stands, stood, "{case}");
        let mut again = ran(&weave.at, args);
        // While that git goes through its last steps, a branch may move under a look.
        while describe(&again).contains("run this again") {
            assert!(std::time::Instant::now() < until, "{}", describe(&again));
            again = ran(&weave.at, args);
        }
        if args[0] == "lock" {
            let said = describe(&again);
            let way = "`rwv switch` or `rwv update` ends it";
            assert!(said.contains(way), "{said}");
            weave.done(&["update"]);
            again = ran(&weave.at, args);
        }
        assert!(again.status.success(), "{args:?}: {}", describe(&again));
        let differs = git_in(
            weave.project(),
            &["status", "--porcelain", "--untracked-files=no"],
        );
        assert_eq!(differs, "", "{args:?}: {}", describe(&again));
    }
}

/// Whoever goes by what is printed alone comes through.
#[cfg(unix)]
#[test]
fn after_a_killed_pull_and_a_commit_by_hand_the_printed_lines_lead_on() {
    for (in_member, args) in [
        (false, &["update"][..]),
        (false, &["pull"]),
        (false, &["switch", "main"]),
        (false, &["lock", "--commit"]),
        (true, &["update"]),
        (true, &["switch", "main"]),
    ] {
        let (weave, seat) = with_seat();
        (OLDER[0].ready)(&weave, &seat);
        let (at, killed) = match in_member {
            true => (weave.lib(), &["update", "--remote"][..]),
            false => (weave.project(), &["pull"][..]),
        };
        if in_member {
            commits(&at, "theirs.txt");
            git_in(&at, &["push", "-q", "origin", "main"]);
            git_in(&at, &["reset", "-q", "--hard", "HEAD~1"]);
        }
        let [runs, go] = a_git_waits(&weave, &at, "ORIG_HEAD");
        let mut rwvs = rwv(&weave.at, killed).spawn().unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !runs.exists() {
            assert!(
                std::time::Instant::now() < until,
                "no git of {killed:?} ran"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        rwvs.kill().unwrap();
        rwvs.wait().unwrap();
        std::fs::write(&go, "").unwrap();
        while describe(&ran(&weave.at, &["status"])).contains("still runs") {
            assert!(std::time::Instant::now() < until, "its git runs on");
        }
        commits(&at, "mine.txt");
        let mine = git_in(&at, &["rev-parse", "HEAD"]);

        let mut typed: Vec<String> = args.iter().map(ToString::to_string).collect();
        let mut said = String::new();
        for _ in 0..4 {
            let words: Vec<&str> = typed.iter().map(String::as_str).collect();
            let out = ran(&weave.at, &words);
            said += &format!("{words:?}: {}\n", describe(&out));
            if out.status.success() && words == args {
                break;
            }
            typed = match describe(&out) {
                _ if out.status.success() => args.iter().map(ToString::to_string).collect(),
                now if now.contains("`rwv update` ends it") => vec!["update".to_owned()],
                now => common::cli::printed_rwv_command(&now, "", &[]),
            };
        }

        let done = ran(&weave.at, args);
        assert!(done.status.success(), "{args:?}: {said}{}", describe(&done));
        assert!(said.contains("--abandon-interrupted"), "{args:?}: {said}");
        git_in(&at, &["merge-base", "--is-ancestor", &mine, "HEAD"]);
        assert_eq!(git_in(&at, &["show", "HEAD:mine.txt"]), "new");
    }
}
