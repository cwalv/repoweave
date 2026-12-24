//! Two people who do things at random beside rwv's commands: one edits and
//! commits in a workweave, the other runs plain `jj` in the primary on that
//! workweave's commits. The one check: what either wrote is still there after
//! every command.
//!
//! A text counts as kept in a file, in an index, in a commit of a branch, of
//! HEAD or one jj lists, or in a commit rwv named for it.
//!
//! `RWV_PERSON_SEEDS=<from>..<to>` plays those seeds, each to its end, and
//! prints every one that fails.

use super::jj_moved_checkout_test::{seat, Moved, APP};
use crate::common;
use crate::common::cli::{describe, run, succeed};
use crate::common::jj_command::{jj_with_edits, jj_workspace};
use crate::common::jj_person;
use crate::common::unchanged::everything;
use jj_lib::object_id::ObjectId as _;
use pollster::FutureExt as _;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const PROJECT: &str = "projects/proj";
const FILES: [&str; 2] = ["one.txt", "other.txt"];
const MARK: &str = "by-a-person-";

struct Dice(u64);

impl Dice {
    fn of(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    fn up_to(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from((self.0 >> 16) % u64::try_from(n).unwrap()).unwrap()
    }
}

struct Play {
    m: Moved,
    dice: Dice,
    trail: Vec<String>,
    /// The commits rwv named for a version of the files.
    named: BTreeSet<String>,
    /// Texts one of the two replaced or took out, and so did not lose.
    given_up: BTreeSet<String>,
    /// How often rwv brought an edit in, and how often it left one out.
    came_in: usize,
    left_out: usize,
}

/// `git <args>`, which may refuse, as it does a person.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = common::git();
    cmd.args(args).current_dir(dir);
    for who in ["AUTHOR", "COMMITTER"] {
        cmd.env(format!("GIT_{who}_NAME"), "Test");
        cmd.env(format!("GIT_{who}_EMAIL"), "test@test.com");
    }
    let out = cmd.output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    out.status.success().then_some(said)
}

fn marks_in(text: &str) -> BTreeSet<String> {
    let of = |c: char| !(c.is_ascii_alphanumeric() || c == '-');
    let words = text.split(of).filter(|word| word.starts_with(MARK));
    words.map(str::to_owned).collect()
}

fn marks_of(dir: &Path, commits: &[String]) -> BTreeSet<String> {
    let mut log = vec!["log", "-m", "-p", "--format=%B"];
    log.extend(commits.iter().map(String::as_str));
    marks_in(&git(dir, &log).unwrap())
}

/// The marks somebody at work in `dir` has before them.
fn marks_at(dir: &Path) -> BTreeSet<String> {
    let mut found = marks_of(dir, &["HEAD".to_owned()]);
    found.extend(marks_in(&git(dir, &["diff", "--cached"]).unwrap()));
    for (path, held) in everything(dir) {
        if !path.iter().any(|part| part == ".git" || part == ".jj") {
            found.extend(marks_in(&String::from_utf8_lossy(&held)));
        }
    }
    found
}

impl Play {
    fn pairs(&self) -> [(PathBuf, PathBuf); 2] {
        [PROJECT, APP].map(|repo| (self.m.weave.workspace.join(repo), self.m.seat.join(repo)))
    }

    fn marks(&self) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        for (home, seat) in self.pairs() {
            found.extend(marks_at(&home));
            found.extend(marks_at(&seat));
            let branches = ["for-each-ref", "--format=%(objectname)", "refs/heads"];
            let branches = git(&home, &branches).unwrap();
            let mut commits: Vec<_> = branches.lines().map(str::to_owned).collect();
            let repo = jj_workspace(&home).load_at_head().block_on().unwrap();
            commits.extend(repo.view().heads().iter().map(|id| id.hex()));
            for named in &self.named {
                commits.extend(git(&home, &["rev-parse", "-q", "--verify", named]));
            }
            found.extend(marks_of(&home, &commits));
        }
        found
    }

    /// One thing one of the two does, and what it was; `None` where it could
    /// not be done there.
    fn does(&mut self) -> Option<String> {
        let (home, seat) = self.pairs()[self.dice.up_to(3) / 2].clone();
        let file = FILES[self.dice.up_to(2)];
        let text = format!("{MARK}{}", self.trail.len());
        let what = self.dice.up_to(jj_person::DOES + 8);
        let name = seat.strip_prefix(&self.m.seat).unwrap().display();
        let branch = git(&seat, &["symbolic-ref", "HEAD"])?;
        let tip = git(&seat, &["rev-parse", &branch])?;
        let is_landed = ["merge-base", "--is-ancestor", &tip, "refs/heads/main"];
        let own = git(&home, &is_landed).is_none().then_some(tip.as_str());
        if what < jj_person::DOES {
            let before = marks_of(&seat, std::slice::from_ref(&tip));
            let did = jj_person::does(what, &home, &seat, own, file, &text)?;
            let after = marks_of(&seat, &[git(&seat, &["rev-parse", &branch])?]);
            self.given_up.extend(before.difference(&after).cloned());
            return Some(format!("at home, {name}: {did}"));
        }
        let before = marks_at(&seat);
        let did = match what - jj_person::DOES {
            0..=3 => {
                let line = [0, 4, 8][self.dice.up_to(3)];
                let held = std::fs::read_to_string(seat.join(file)).ok()?;
                let mut lines: Vec<&str> = held.lines().collect();
                *lines.get_mut(line)? = &text;
                std::fs::write(seat.join(file), lines.join("\n") + "\n").unwrap();
                format!("saves {file}, line {line}")
            }
            4 => {
                std::fs::write(seat.join(format!("{text}.txt")), &text).unwrap();
                "adds a file, untracked".to_owned()
            }
            5 => {
                git(&seat, &["add", "-A"])?;
                "stages all".to_owned()
            }
            6 => {
                git(&seat, &["commit", "-q", "-a", "-m", &text])?;
                "commits".to_owned()
            }
            _ => {
                own?;
                git(&seat, &["commit", "-q", "-a", "--amend", "-m", &text])?;
                "amends".to_owned()
            }
        };
        let after = marks_at(&seat);
        self.given_up.extend(before.difference(&after).cloned());
        Some(format!("in the workweave, {name}: {did}"))
    }

    fn runs(&mut self, args: &[&str]) -> Result<(), String> {
        let before = self.marks();
        let said = describe(&run(args, &self.m.seat));
        self.trail.push(format!("rwv {}: {said}", args.join(" ")));
        for line in said
            .lines()
            .filter(|line| line.contains("another checkout"))
        {
            let words = line.split(|c: char| !c.is_ascii_hexdigit());
            let named = words.filter(|word| word.len() == 12).map(str::to_owned);
            self.named.extend(named);
            self.came_in += usize::from(line.contains("files here follow"));
            self.left_out += usize::from(line.contains("files here stay"));
        }
        if said.contains("panicked at") {
            return Err("it fell over".to_owned());
        }
        let found = self.marks();
        let lost: Vec<_> = before.difference(&found).collect();
        let lost: Vec<_> = lost
            .into_iter()
            .filter(|mark| !self.given_up.contains(*mark))
            .cloned()
            .collect();
        match lost.is_empty() {
            true => Ok(()),
            false => Err(format!("lost {}", lost.join(", "))),
        }
    }

    fn plays(&mut self) -> Result<(), String> {
        for _ in 0..6 {
            for _ in 0..1 + self.dice.up_to(4) {
                if let Some(did) = self.does() {
                    self.trail.push(did);
                }
            }
            match self.dice.up_to(6) {
                0 => self.runs(&["sync"])?,
                1 => self.runs(&["land"])?,
                _ => {
                    let new = ["commit", "-q", "--allow-empty", "-m", "for the lock"];
                    git(&self.m.app, &new);
                    self.runs(&["lock", "--commit"])?;
                }
            }
            if self.trail.last().unwrap().contains("rwv abort") {
                self.runs(&["abort"])?;
            }
        }
        Ok(())
    }
}

/// How often an edit came in, and was left out.
fn played(seed: u64) -> Result<(usize, usize), String> {
    let m = seat();
    for repo in [PROJECT, APP] {
        let dir = m.seat.join(repo);
        for file in FILES {
            std::fs::write(dir.join(file), "1\n2\n3\n4\n5\n6\n7\n8\n9\n").unwrap();
        }
        common::git_in(&dir, &["add", "."]);
        common::git_in(&dir, &["commit", "-q", "-m", "files"]);
    }
    succeed(&["land"], &m.seat);
    jj_with_edits(&m.seat.join(PROJECT), |_| {});
    jj_with_edits(&m.app, |_| {});
    let mut play = Play {
        m,
        dice: Dice::of(seed),
        trail: Vec::new(),
        named: BTreeSet::new(),
        given_up: BTreeSet::new(),
        came_in: 0,
        left_out: 0,
    };
    let went = play.plays();
    went.map(|()| (play.came_in, play.left_out)).map_err(|why| {
        let steps = play.trail.iter().enumerate();
        let steps: Vec<_> = steps
            .map(|(n, step)| format!("{n}. {}", step.trim_end()))
            .collect();
        format!("seed {seed}: {why}\n{}", steps.join("\n"))
    })
}

fn asked() -> Option<std::ops::Range<u64>> {
    let asked = std::env::var("RWV_PERSON_SEEDS").ok()?;
    let (from, to) = asked.split_once("..").unwrap();
    Some(from.parse().unwrap()..to.parse().unwrap())
}

#[test]
fn nothing_either_of_two_people_wrote_is_lost() {
    let seeds = asked().unwrap_or(0..10);
    println!("seeds {seeds:?}");
    let went: Vec<_> = seeds.map(played).collect();
    let failed: Vec<_> = went.iter().filter_map(|went| went.as_ref().err()).collect();
    let lines: Vec<_> = failed.iter().filter_map(|f| f.lines().next()).collect();
    let all: Vec<_> = failed.iter().map(|f| f.as_str()).collect();
    assert!(
        failed.is_empty(),
        "{}\n\n{} failed:\n{}",
        all.join("\n\n"),
        failed.len(),
        lines.join("\n")
    );
    let (came_in, left_out): (Vec<_>, Vec<_>) = went.into_iter().flatten().unzip();
    println!("in {came_in:?}, out {left_out:?}");
    assert!(came_in.iter().sum::<usize>() > 0 && left_out.iter().sum::<usize>() > 0);
}
