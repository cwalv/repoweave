//! Counts the git an rwv command starts, from the trace a `test-pause` build
//! writes to `RWV_TEST_GIT_TRACE`: one line per start, appended,
//! so every rwv sharing the file adds to it. The count comes from the binary,
//! never from a clock, so two measurements of one command in one state agree.
//!
//! An instrument: nothing here holds a command to a number; a test that does
//! says so itself. A test measures with [`started_by`] on a fixture of its own or on
//! [`project_with_two_workweaves`], and [`table`] renders the fixed set of
//! commands the spawn reports were taken over.

use repoweave::path_spelling::CanonicalPath;
use std::collections::BTreeMap;
use std::path::Path;

use super::scenario_runner::{self as runner, Scenario, Step};
use super::scenario_sandbox::{Place, Repo, Sandbox, Seed};
use super::scenario_steps::{a, create, ww};

/// The program, directory and arguments of every git one rwv command
/// started, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started(Vec<(String, String, String)>);

impl Started {
    pub fn lines(&self) -> Vec<String> {
        self.0.iter().map(|(_, _, args)| args.clone()).collect()
    }

    /// The directory and the arguments of each, in order. An argument of several
    /// lines, as a commit's message is, leaves lines in the trace that are no start.
    pub fn places(&self) -> Vec<(&str, &str)> {
        let each = self.0.iter().filter(|(_, _, args)| !args.is_empty());
        each.map(|(_, dir, args)| (dir.as_str(), args.as_str()))
            .collect()
    }

    /// The program each start ran, in order.
    pub fn programs(&self) -> Vec<&str> {
        self.0
            .iter()
            .map(|(program, _, _)| program.as_str())
            .collect()
    }

    pub fn total(&self) -> usize {
        self.0.len()
    }

    /// The arguments of each git that ran in `root` or below it, or that
    /// names it in its arguments.
    pub fn touching(&self, root: &Path) -> Vec<&str> {
        let under = repoweave::path_spelling::CanonicalPath::of(root);
        let named = root.to_string_lossy();
        self.0
            .iter()
            .filter(|(_, dir, args)| {
                under.contains(&repoweave::path_spelling::CanonicalPath::of(Path::new(dir)))
                    || args.contains(named.as_ref())
            })
            .map(|(_, _, args)| args.as_str())
            .collect()
    }

    /// How many times each distinct argument list was started, most first.
    pub fn tally(&self) -> Vec<(usize, &str)> {
        let mut by_args: BTreeMap<&str, usize> = BTreeMap::new();
        for (_, _, args) in &self.0 {
            *by_args.entry(args.as_str()).or_default() += 1;
        }
        let mut rows: Vec<(usize, &str)> = by_args.into_iter().map(|(a, n)| (n, a)).collect();
        rows.sort_by(|x, y| y.cmp(x));
        rows
    }

    pub fn tally_text(&self) -> String {
        self.tally()
            .iter()
            .map(|(n, args)| format!("{n:5}  git {args}\n"))
            .collect()
    }
}

/// Run `rwv <args>` at `at` with its git traced to `trace`, which every rwv
/// given the same file appends to, and return what is in the file after it:
/// the git this run started, from a fresh file.
pub fn started_by(sb: &Sandbox, at: &Place, args: &[&str], trace: &Path) -> Started {
    started_with_path(sb, at, args, trace, None)
}

/// [`started_by`] with rwv's `PATH` set to `path` where one is given.
pub fn started_with_path(
    sb: &Sandbox,
    at: &Place,
    args: &[&str],
    trace: &Path,
    path: Option<&std::ffi::OsStr>,
) -> Started {
    let mut command = sb.rwv_command(&sb.place_root(at), args);
    if let Some(path) = path {
        command.env("PATH", path);
    }
    started(command, trace)
}

/// [`started_by`] for any `command` that runs rwv.
pub fn started(mut command: std::process::Command, trace: &Path) -> Started {
    let _ = std::fs::remove_file(trace);
    let out = command
        .env("RWV_TEST_GIT_TRACE", trace)
        .output()
        .unwrap_or_else(|e| panic!("{command:?} failed to start: {e}"));
    assert!(
        out.status.success(),
        "{command:?} failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Started(
        std::fs::read_to_string(trace)
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let mut fields = line.splitn(3, '\t');
                let mut next = || fields.next().unwrap_or_default().to_owned();
                (next(), next(), next())
            })
            .collect(),
    )
}

/// A project of three members and two workweaves, one with work to land.
pub fn project_with_two_workweaves() -> Sandbox {
    let sb = Sandbox::new(Seed::default().history("linear"));
    runner::run_in(
        &sb,
        Scenario {
            name: "two workweaves, one with work to land",
            seed: Seed::default().history("linear"),
            steps: vec![
                create("w1"),
                create("w2"),
                Step::commit(&ww("w1"), Repo::App, "w1-app"),
                Step::commit(&ww("w1"), Repo::Lib, "w1-lib"),
            ],
        },
    )
    .assert_green();
    sb
}

/// The commands the spawn reports were taken over, each where it runs.
pub fn reported_commands() -> Vec<(Place, &'static [&'static str])> {
    vec![
        (ww("w1"), &["status"]),
        (a(), &["workweave", "list"]),
        (ww("w1"), &["prime"]),
        (ww("w1"), &["lock", "--commit"]),
        (ww("w1"), &["doctor"]),
        (ww("w1"), &["land"]),
        (ww("w2"), &["sync"]),
    ]
}

/// One row per command with its count, then each command's tally by arguments.
pub fn table(sb: &Sandbox, commands: &[(Place, &[&str])]) -> String {
    let mut summary = String::new();
    let mut detail = String::new();
    for (i, (at, args)) in commands.iter().enumerate() {
        let started = started_by(sb, at, args, &sb.root.join(format!("trace-{i}")));
        summary.push_str(&format!("{:6}  rwv {}\n", started.total(), args.join(" ")));
        detail.push_str(&format!(
            "rwv {}: {} git\n{}\n",
            args.join(" "),
            started.total(),
            started.tally_text()
        ));
    }
    format!("{detail}{summary}")
}

/// One git a run started, with the working tree it ran in as git reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spawned {
    pub worktree: Option<std::path::PathBuf>,
    pub args: String,
}

/// Run `rwv <args>` at `at` under git's own trace and return every git it
/// started, with the exit status. Unlike [`started_by`] it names where each
/// git ran, so a test can say which checkouts a verb read.
pub fn spawned_by(
    sb: &Sandbox,
    at: &Place,
    args: &[&str],
    trace: &Path,
) -> (std::process::ExitStatus, Vec<Spawned>) {
    let _ = std::fs::remove_file(trace);
    let out = sb
        .rwv_command(&sb.place_root(at), args)
        .env("GIT_TRACE2_EVENT", trace)
        .output()
        .unwrap_or_else(|e| panic!("rwv {args:?} failed to start: {e}"));
    let mut by_session: BTreeMap<String, Spawned> = BTreeMap::new();
    for line in std::fs::read_to_string(trace).unwrap_or_default().lines() {
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let Some(sid) = event["sid"].as_str() else {
            continue;
        };
        let entry = by_session.entry(sid.to_owned()).or_insert(Spawned {
            worktree: None,
            args: String::new(),
        });
        match event["event"].as_str() {
            Some("start") => {
                entry.args = event["argv"]
                    .as_array()
                    .map(|argv| {
                        argv.iter()
                            .skip(1)
                            .filter_map(|a| a.as_str())
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
            }
            Some("def_repo") => {
                entry.worktree = event["worktree"].as_str().map(std::path::PathBuf::from);
            }
            _ => {}
        }
    }
    (out.status, by_session.into_values().collect())
}

/// How many of `spawned` ran in a working tree below any of `dirs`.
pub fn run_below(spawned: &[Spawned], dirs: &[std::path::PathBuf]) -> usize {
    spawned
        .iter()
        .filter(|s| {
            s.worktree.as_ref().is_some_and(|w| {
                let at = CanonicalPath::of(w);
                dirs.iter().any(|d| CanonicalPath::of(d).contains(&at))
            })
        })
        .count()
}
