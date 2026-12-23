//! What some commits reach and others do not.

use super::OrFailed;
use crate::vcs::VcsError;
use gix::revision::walk::Info;
use gix::ObjectId;

pub(super) use gix::traverse::commit::Parents;

/// The commits `tips` reach and none of `holders` does, nearest first.
/// `followed` is the way down from `tips`; what a holder reaches goes by every
/// parent.
pub(super) fn beyond<'r>(
    repo: &'r gix::Repository,
    tips: impl IntoIterator<Item = ObjectId>,
    holders: impl IntoIterator<Item = ObjectId>,
    followed: Parents,
) -> Result<impl Iterator<Item = Result<Info<'r>, VcsError>>, VcsError> {
    let mut walk = repo.rev_walk(tips).with_hidden(holders);
    if matches!(followed, Parents::First) {
        walk = walk.first_parent_only();
    }
    let walked = walk.all().or_failed("walk history")?;
    Ok(walked.map(|info| info.or_failed("walk history")))
}

#[cfg(test)]
mod tests {
    use super::super::{commit_id, history::JjHistory};
    use super::*;
    use crate::vcs::History as _;
    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::io::Write as _;
    use std::path::Path;
    use std::process::Stdio;

    struct Made {
        at: i64,
        parents: Vec<usize>,
    }

    fn git(dir: &Path, args: &[&str], input: &str) -> String {
        let mut child = crate::git::git_command_in_test()
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run git");
        let mut stdin = child.stdin.take().expect("piped");
        stdin.write_all(input.as_bytes()).expect("write to git");
        drop(stdin);
        let out = child.wait_with_output().expect("run git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8(out.stdout).expect("git writes text")
    }

    /// Each of `commits` in a new repository at `dir`, on a branch of its own.
    fn make(dir: &Path, commits: &[Made]) -> Vec<ObjectId> {
        git(dir, &["init", "-q", "-b", "main"], "");
        let mut stream = String::new();
        for (n, Made { at, parents }) in commits.iter().enumerate() {
            let said = n.to_string();
            stream.push_str(&format!(
                "commit refs/heads/c{n}\nmark :{}\ncommitter a <a@example.com> {at} +0000\n\
                 data {}\n{said}\n",
                n + 1,
                said.len()
            ));
            for (which, parent) in parents.iter().enumerate() {
                let word = if which == 0 { "from" } else { "merge" };
                stream.push_str(&format!("{word} :{}\n", parent + 1));
            }
            stream.push('\n');
        }
        git(
            dir,
            &["fast-import", "--quiet", "--export-marks=marks"],
            &stream,
        );
        let marks = std::fs::read_to_string(dir.join("marks")).unwrap();
        let mut ids = vec![ObjectId::null(gix::hash::Kind::Sha1); commits.len()];
        for line in marks.lines() {
            let (mark, id) = line[1..].split_once(' ').expect("a mark and its commit");
            ids[mark.parse::<usize>().unwrap() - 1] = id.parse().unwrap();
        }
        ids
    }

    fn reached(commits: &[Made], from: &[usize]) -> BTreeSet<usize> {
        let mut found = BTreeSet::new();
        let mut left = from.to_vec();
        while let Some(n) = left.pop() {
            if found.insert(n) {
                left.extend(&commits[n].parents);
            }
        }
        found
    }

    struct Roll(u64);

    impl Roll {
        fn below(&mut self, n: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((self.0 >> 33) as usize) % n
        }
    }

    const SIZE: usize = 12;
    const START: i64 = 1_700_000_000;

    /// Histories of [`SIZE`] commits with merges, one after another, `dated`
    /// giving the time of each commit of one.
    fn histories(roll: &mut Roll, dated: impl Fn(&mut Roll, usize) -> i64) -> Vec<Made> {
        let mut commits = Vec::new();
        for round in 0..30 {
            let first = round * SIZE;
            for n in 0..SIZE {
                let mut parents = Vec::new();
                if n > 0 {
                    parents.push(first + n - 1 - roll.below(n.min(3)));
                    let other = first + roll.below(n);
                    if roll.below(3) == 0 && !parents.contains(&other) {
                        parents.push(other);
                    }
                }
                let at = dated(roll, n);
                commits.push(Made { at, parents });
            }
        }
        commits
    }

    struct Answer {
        asked: String,
        ours: BTreeSet<usize>,
        gits: BTreeSet<usize>,
        reached: BTreeSet<usize>,
    }

    /// What this and git answer about `commits`, first as they are, then with
    /// a commit-graph file.
    fn answers(commits: &[Made], roll: &mut Roll) -> Vec<Answer> {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        let ids = make(dir, commits);
        let number = |id: &str| {
            ids.iter()
                .position(|known| known.to_string() == id)
                .unwrap()
        };
        let mut found = Vec::new();
        for graph in [false, true] {
            if graph {
                git(dir, &["commit-graph", "write", "--reachable"], "");
            }
            let repo = gix::open(dir).unwrap();
            assert_eq!(repo.commit_graph().is_ok(), graph);
            for first in (0..commits.len()).step_by(SIZE) {
                for (tips, holders) in [(1, 1), (3, 3), (2, 4), (1, 1)] {
                    let mut some =
                        |n| -> Vec<usize> { (0..n).map(|_| first + roll.below(SIZE)).collect() };
                    let (tips, holders) = (some(tips), some(holders));
                    let named = |of: &[usize]| of.iter().map(|n| ids[*n]).collect::<Vec<_>>();
                    let ours = beyond(&repo, named(&tips), named(&holders), Parents::All)
                        .unwrap()
                        .map(|info| number(&info.unwrap().id.to_string()))
                        .collect();
                    let mut asked: Vec<String> =
                        named(&tips).iter().map(ToString::to_string).collect();
                    asked.extend(named(&holders).iter().map(|id| format!("^{id}")));
                    let gits = git(dir, &["rev-list", "--stdin"], &asked.join("\n"))
                        .lines()
                        .map(number)
                        .collect();
                    let held = reached(commits, &holders);
                    found.push(Answer {
                        asked: format!("{tips:?} without {holders:?}, commit-graph: {graph}"),
                        ours,
                        gits,
                        reached: reached(commits, &tips).difference(&held).copied().collect(),
                    });
                }
            }
        }
        found
    }

    fn wrong<'a>(answers: &'a [Answer], right: impl Fn(&Answer) -> bool + 'a) -> Vec<String> {
        answers
            .iter()
            .filter(|answer| !right(answer))
            .map(|a| {
                let Answer {
                    asked,
                    ours,
                    gits,
                    reached,
                } = a;
                format!("{asked}: {ours:?}, git {gits:?}, by the parents {reached:?}")
            })
            .collect()
    }

    fn dated_forward(step: i64) {
        let mut roll = Roll(7);
        let commits = histories(&mut roll, |_, n| START + step * n as i64);
        let answers = answers(&commits, &mut roll);
        let wrong = wrong(&answers, |a| a.ours == a.gits && a.ours == a.reached);
        assert!(
            wrong.is_empty(),
            "{} of {}:\n{}",
            wrong.len(),
            answers.len(),
            wrong.join("\n")
        );
    }

    #[test]
    fn what_a_holder_reaches_is_left_out_where_every_commit_is_of_one_second() {
        dated_forward(0);
    }

    #[test]
    fn what_a_holder_reaches_is_left_out_where_commits_are_a_second_apart() {
        dated_forward(1);
    }

    #[test]
    fn where_dates_run_backwards_the_answer_is_gits_or_better() {
        let mut roll = Roll(7);
        for dated in [
            (|_, n| START - n as i64) as fn(&mut Roll, usize) -> i64,
            |roll, _| START + roll.below(SIZE) as i64,
        ] {
            let commits = histories(&mut roll, dated);
            let answers = answers(&commits, &mut roll);
            let wrong = wrong(&answers, |a| a.ours == a.gits || a.ours == a.reached);
            assert!(
                wrong.is_empty(),
                "{} of {}:\n{}",
                wrong.len(),
                answers.len(),
                wrong.join("\n")
            );
        }
    }

    #[test]
    fn a_merge_base_is_the_one_git_finds_where_commits_are_of_one_second_and_a_second_apart() {
        for step in [0, 1] {
            let mut roll = Roll(7);
            let commits = histories(&mut roll, |_, n| START + step * n as i64);
            let tmp = crate::tempdir().unwrap();
            let dir = tmp.path();
            let ids = make(dir, &commits);
            let history = JjHistory {
                opened_at: dir.join(".git"),
            };
            let (mut asked, mut wrong) = (0, Vec::new());
            for graph in [false, true] {
                if graph {
                    git(dir, &["commit-graph", "write", "--reachable"], "");
                }
                let repo = gix::open(dir).unwrap();
                for first in (0..commits.len()).step_by(SIZE) {
                    for _ in 0..6 {
                        let mut one = || ids[first + roll.below(SIZE)];
                        let (a, b) = (one(), one());
                        let said = git(
                            dir,
                            &["merge-base", "--all", &a.to_string(), &b.to_string()],
                            "",
                        );
                        let gits: BTreeSet<String> = said.lines().map(str::to_owned).collect();
                        let ours: BTreeSet<String> = history
                            .merge_bases(&commit_id(a), &commit_id(b))
                            .unwrap()
                            .iter()
                            .map(ToString::to_string)
                            .collect();
                        let single = repo.merge_base(a, b).unwrap().map(|id| id.to_string());
                        asked += 1;
                        if ours != gits || !single.as_ref().is_some_and(|id| gits.contains(id)) {
                            wrong.push(format!(
                                "{a} {b}, commit-graph: {graph}: {ours:?}, first {single:?}, git {gits:?}"
                            ));
                        }
                    }
                }
            }
            assert!(
                wrong.is_empty(),
                "{step} s apart, {} of {asked}:\n{}",
                wrong.len(),
                wrong.join("\n")
            );
        }
    }

    /// A limit git has as well. Without a commit-graph file the marking stops
    /// after five commits older than any it still asks about, and the way from
    /// the holder down to the asked commit is longer than that.
    #[test]
    fn a_holder_reached_only_through_older_commits_is_missed_as_git_misses_it() {
        let mut commits = vec![Made {
            at: START,
            parents: Vec::new(),
        }];
        commits.extend((1..=8).map(|n| Made {
            at: START - n as i64,
            parents: vec![n - 1],
        }));
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        let ids = make(dir, &commits);
        let ours = || {
            let repo = gix::open(dir).unwrap();
            let left = beyond(&repo, [ids[0]], [ids[8]], Parents::All).unwrap();
            left.map(|info| info.unwrap().id).collect::<Vec<_>>()
        };
        let gits = || {
            git(
                dir,
                &["rev-list", &ids[0].to_string(), &format!("^{}", ids[8])],
                "",
            )
        };
        assert_eq!(gits().trim(), ids[0].to_string());
        assert_eq!(ours(), [ids[0]]);
        git(dir, &["commit-graph", "write", "--reachable"], "");
        assert!(ours().is_empty());
    }

    struct Counted<'r> {
        repo: &'r gix::Repository,
        read: &'r RefCell<BTreeSet<ObjectId>>,
    }

    impl gix::objs::Find for Counted<'_> {
        fn try_find<'a>(
            &self,
            id: &gix::oid,
            buffer: &'a mut Vec<u8>,
        ) -> Result<Option<gix::objs::Data<'a>>, gix::Error> {
            self.read.borrow_mut().insert(id.to_owned());
            self.repo.objects.try_find(id, buffer)
        }
    }

    #[test]
    fn a_question_about_the_tip_of_a_long_history_reads_a_few_commits() {
        const LONG: usize = 2000;
        let mut commits: Vec<Made> = (0..LONG)
            .map(|n| Made {
                at: START + n as i64,
                parents: n.checked_sub(1).into_iter().collect(),
            })
            .collect();
        commits.push(Made {
            at: START + 101,
            parents: vec![100],
        });
        let (tip, old_branch) = (LONG - 1, LONG);
        let tmp = crate::tempdir().unwrap();
        let ids = make(tmp.path(), &commits);
        let repo = gix::open(tmp.path()).unwrap();
        for (holders, left) in [
            (vec![tip], 0),
            (vec![tip - 1], 1),
            (vec![tip - 1, old_branch], 1),
            (vec![old_branch, tip], 0),
        ] {
            let read = RefCell::default();
            let counted = Counted {
                repo: &repo,
                read: &read,
            };
            let found = gix::traverse::commit::Simple::new([ids[tip]], counted)
                .hide(holders.iter().map(|n| ids[*n]))
                .unwrap()
                .map(|info| info.unwrap().id)
                .count();
            assert_eq!(found, left);
            let read = read.borrow().len();
            println!(
                "without {holders:?}: {read} of {} commits read",
                commits.len()
            );
            assert!(read < 20, "without {holders:?}: {read} commits read");
        }
    }
}
