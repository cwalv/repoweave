//! Histories in which two branches took each other's commits in on the way,
//! merged and replayed here and by git.

use super::tests::{git, git_out, id, key};
use super::*;
use crate::git::git_command_in_test;
use crate::jj::engine::Session;
use crate::vcs::{Conclude, DerivedContentPolicy, Vcs as _};
use std::collections::BTreeSet;
use std::path::Path;

const SEED: u64 = 0x9E37_79B9_7F4A_7C15;
const FILES: [&str; 4] = ["a", "b", "c", "d"];

struct Rng(u64);

impl Rng {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit as u64) as usize
    }

    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len())]
    }
}

type Files = BTreeMap<String, String>;

struct Repo {
    dir: tempfile::TempDir,
    made: std::cell::Cell<usize>,
}

impl Repo {
    fn new() -> Self {
        let dir = crate::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        git(
            dir.path(),
            &["commit", "-q", "--allow-empty", "-m", "first"],
        );
        let made = std::cell::Cell::new(0);
        Self { dir, made }
    }

    fn git(&self, args: &[&str]) -> String {
        git(self.dir.path(), args)
    }

    /// Each commit is a second later than the one before, as git orders bases.
    fn commit(&self, tree: &str, parents: &[&str]) -> String {
        self.made.set(self.made.get() + 1);
        let date = format!("@{} +0000", 1_000_000_000 + self.made.get());
        let out = git_command_in_test()
            .args(["commit-tree", tree, "-m", "change"])
            .args(parents.iter().flat_map(|parent| ["-p", parent]))
            .current_dir(self.dir.path())
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn files(&self, commit: &str) -> Files {
        let repo = gix::open(self.dir.path()).unwrap();
        let tree = self.git(&["rev-parse", &format!("{commit}^{{tree}}")]);
        files_of(&repo, gix::ObjectId::from_hex(tree.as_bytes()).unwrap())
    }

    fn change(&self, on: &str, edit: impl FnOnce(&mut Files)) -> String {
        let mut files = self.files(on);
        edit(&mut files);
        let repo = gix::open(self.dir.path()).unwrap();
        let entry = |(path, text): (&String, &String)| {
            let blob = repo.write_blob(text).unwrap().detach();
            (path.clone(), (gix::index::entry::Mode::FILE, blob))
        };
        let tree = index::write_tree(&repo, &files.iter().map(entry).collect()).unwrap();
        self.commit(&tree.to_string(), &[on])
    }

    /// The tree git merges the two to, or the paths it stops at.
    fn gits(&self, ours: &str, theirs: &str) -> Result<String, BTreeSet<String>> {
        let how = ["--write-tree", "--no-messages", "--name-only"];
        let args = [&["merge-tree"], &how[..], &[ours, theirs]].concat();
        let out = git_out(self.dir.path(), &args);
        let text = String::from_utf8(out.stdout.clone()).unwrap();
        let mut lines = text.lines().map(str::to_owned);
        let tree = lines.next().unwrap();
        match out.status.code() {
            Some(0) => Ok(tree),
            Some(1) => Err(lines.collect()),
            _ => panic!("{out:?}"),
        }
    }

    fn merge(&self, ours: &str, theirs: &str) -> Option<String> {
        let tree = self.gits(ours, theirs).ok()?;
        Some(self.commit(&tree, &[ours, theirs]))
    }

    fn bases(&self, one: &str, other: &str) -> usize {
        let bases = self.git(&["merge-base", "--all", one, other]);
        bases.lines().count()
    }

    fn drawn(&self, tip: &str) -> String {
        let args = ["log", "--graph", "--format=%h", "-p", "-U0", tip];
        self.git(&args)
    }
}

fn files_of(repo: &gix::Repository, tree: gix::ObjectId) -> Files {
    let entries = index::entries_of_tree(repo, tree).unwrap();
    let text = |(_, id)| String::from_utf8(index::text(repo, id).unwrap()).unwrap();
    entries
        .into_iter()
        .map(|(path, entry)| (path, text(entry)))
        .collect()
}

fn lines(of: &str) -> String {
    (0..12).map(|n| format!("{of} {n}\n")).collect()
}

/// One of a few changes, so that two branches often make the same one.
fn edit(rng: &mut Rng, files: &mut Files) {
    let name = rng.pick(&FILES);
    let line = format!("{name} {}\n", rng.pick(&[2, 9]));
    match rng.below(6) {
        0 => drop(files.remove(name)),
        1 => {
            if let Some(text) = files.remove(name) {
                files.insert(format!("{name}-moved"), text);
            }
        }
        2 => drop(files.insert(format!("{name}-new"), lines("new"))),
        n => {
            let to = match n {
                3 => format!("{name} mended\n"),
                4 => String::new(),
                _ => format!("{name} is {}\n", rng.below(3)),
            };
            for path in [name.to_owned(), format!("{name}-moved")] {
                if let Some(text) = files.get_mut(&path) {
                    *text = text.replace(&line, &to);
                }
            }
        }
    }
}

/// Two branches that each merged the same `count` lines of work, each in an
/// order of its own, and went on. `None` where git stops on the way.
fn crossed(repo: &Repo, rng: &mut Rng, start: &str, count: usize) -> Option<[String; 2]> {
    let mut lines = Vec::new();
    for _ in 0..count {
        let mut tip = start.to_owned();
        for _ in 0..1 + rng.below(2) {
            tip = repo.change(&tip, |files| edit(rng, files));
        }
        lines.push(tip);
    }
    let first = rng.below(count);
    let orders = [0, 1].map(|n| (0..count).map(move |at| (first + n + at) % count));
    let mut tips = Vec::new();
    for order in orders {
        let mut tip: Option<String> = None;
        for at in order {
            tip = Some(match tip {
                Some(tip) => repo.merge(&tip, &lines[at])?,
                None => lines[at].clone(),
            });
        }
        let mut tip = tip?;
        for _ in 0..rng.below(3) {
            tip = repo.change(&tip, |files| edit(rng, files));
        }
        tips.push(tip);
    }
    tips.try_into().ok()
}

/// The two once more, each having taken the other's in: their bases have
/// several bases of their own.
fn crossed_again(repo: &Repo, rng: &mut Rng, tips: &[String; 2]) -> Option<[String; 2]> {
    let [one, other] = tips;
    let mut again = [repo.merge(one, other)?, repo.merge(other, one)?];
    for tip in &mut again {
        *tip = repo.change(tip, |files| edit(rng, files));
    }
    Some(again)
}

fn histories(repo: &Repo, wanted: usize) -> Vec<[String; 2]> {
    let mut rng = Rng(SEED);
    let base = repo.change("HEAD", |files| {
        files.extend(FILES.map(|name| (name.to_owned(), lines(name))));
        files.insert("kept".to_owned(), "kept\n".to_owned());
    });
    let mut found = Vec::new();
    while found.len() < wanted {
        let count = 2 + found.len() % 3;
        let Some(tips) = crossed(repo, &mut rng, &base, count) else {
            continue;
        };
        let tips = match rng.below(3) {
            0 => crossed_again(repo, &mut rng, &tips),
            _ => Some(tips),
        };
        found.extend(tips);
    }
    found
}

#[test]
fn branches_with_several_merge_bases_merge_as_git_merges_them() {
    let repo = Repo::new();
    let histories = histories(&repo, 150);
    let session = Session::open(repo.dir.path()).unwrap();
    let derived = DerivedContentPolicy::vcs_default();
    let mut bases: BTreeMap<usize, usize> = BTreeMap::new();
    let mut stopped = 0;
    for (n, [one, other]) in histories.iter().enumerate() {
        *bases.entry(repo.bases(one, other)).or_default() += 1;
        for (ours, theirs) in [(one, other), (other, one)] {
            let [a, b] = [ours, theirs].map(|tip| id(repo.dir.path(), tip));
            let made = merged_tree(&session, &a, &b, &derived).unwrap();
            let (tree, made) = match made.stop {
                Some(stop) => (stop.tree, Err(stop.stages.into_keys().collect())),
                None => {
                    let tree = engine::tree_id(&made.tree).unwrap();
                    (tree, Ok(tree.to_string()))
                }
            };
            let held = files_of(&session.git, tree);
            let what = || {
                let drawn = [ours, theirs].map(|tip| repo.drawn(tip)).join("\n--\n");
                format!("history {n}, {theirs} into {ours}: {held:#?}\n{drawn}")
            };
            stopped += usize::from(made.is_err());
            assert_eq!(made, repo.gits(ours, theirs), "{}", what());
            let [here, there] = [ours, theirs].map(|tip| repo.files(tip));
            for (path, text) in &here {
                let alike = there.get(path) == Some(text);
                assert!(!alike || held.get(path) == Some(text), "{path}, {}", what());
            }
        }
    }
    eprintln!("bases: {bases:?}; {stopped} stopped");
    for count in [2, 3, 4] {
        assert!(bases.get(&count).is_some_and(|n| *n > 10), "{bases:?}");
    }
    assert!((1..50).contains(&stopped), "{stopped} stopped");
}

/// Of three merge bases two stand on a commit that changed `f`, and one of them
/// put it back. Whichever base is taken first, it stays back.
#[test]
fn a_change_one_of_three_merge_bases_put_back_stays_back() {
    let derived = DerivedContentPolicy::vcs_default();
    for newest in 0..3 {
        let repo = Repo::new();
        let put = |on: &str, path: &'static str, text: &'static str| {
            repo.change(on, |files| drop(files.insert(path.into(), text.into())))
        };
        let first = put("HEAD", "f", "one\n");
        let changed = put(&first, "f", "two\n");
        let mut bases = Vec::new();
        for n in 1..=3 {
            bases.push(match (newest + n) % 3 {
                0 => put(&first, "beside", "beside\n"),
                1 => put(&changed, "kept", "kept\n"),
                _ => put(&changed, "f", "one\n"),
            });
        }
        let merged = |order: [usize; 3]| {
            let [a, b, c] = order.map(|n| &*bases[n]);
            repo.merge(&repo.merge(a, b).unwrap(), c).unwrap()
        };
        let one = merged([0, 1, 2]);
        let other = put(&merged([2, 1, 0]), "f", "three\n");
        assert_eq!(repo.bases(&one, &other), 3);
        let session = Session::open(repo.dir.path()).unwrap();
        for (ours, theirs) in [(&one, &other), (&other, &one)] {
            let [a, b] = [ours, theirs].map(|tip| id(repo.dir.path(), tip));
            let made = merged_tree(&session, &a, &b, &derived).unwrap();
            let tree = engine::tree_id(&made.tree).map(|tree| tree.to_string());
            assert_eq!(tree, repo.gits(ours, theirs).ok(), "{newest} newest");
            assert!(tree.is_some());
        }
    }
}

/// A replay, and a copy of a merge commit, take each commit against one parent:
/// no base is merged, however many there are.
#[test]
fn commits_beside_several_merge_bases_are_replayed_and_copied_as_git_does_it() {
    let repo = Repo::new();
    let mut done: BTreeMap<&str, usize> = BTreeMap::new();
    for (n, [one, other]) in histories(&repo, 30).iter().enumerate() {
        let merge = repo.git(&["rev-list", "--merges", "-1", other]);
        let below = [format!("{merge}^1"), format!("{merge}^2")];
        let below = repo.git(&["merge-base", &below[0], &below[1]]);
        for how in ["replay", "copy"] {
            let root = crate::tempdir().unwrap();
            let [by_git, by_jj] = ["git", "jj"].map(|name| {
                let dir = root.path().join(name);
                std::fs::create_dir(&dir).unwrap();
                git(&dir, &["init", "-q", "-b", "main"]);
                let from = repo.dir.path().join(".git/objects");
                let to = dir.join(".git/objects/info/alternates");
                std::fs::write(to, format!("{}\n", from.display())).unwrap();
                let at = if how == "replay" { other } else { &below };
                git(&dir, &["reset", "-q", "--hard", at]);
                dir
            });
            let (gits, integration) = match how {
                "replay" => (
                    git_out(&by_git, &["rebase", "-q", "--reapply-cherry-picks", one]),
                    Integration::Replay {
                        onto: id(&by_jj, one),
                        from: id(&by_jj, one),
                        derived: DerivedContentPolicy::vcs_default(),
                        key: key(),
                    },
                ),
                _ => (
                    git_out(&by_git, &["cherry-pick", "-m", "1", &merge]),
                    Integration::Copy {
                        commits: vec![id(&by_jj, &merge)],
                        mainline: Some(1),
                        conclude: Conclude::ByVcs,
                        key: key(),
                    },
                ),
            };
            let checkout = crate::jj::JjVcs.open(&by_jj).unwrap();
            let made = checkout.integrate(&checkout.view().unwrap(), integration);
            let tree = |dir: &Path| git(dir, &["rev-parse", "HEAD^{tree}"]);
            match (made.unwrap(), gits.status.success()) {
                (Integrated::Done { .. }, true) => {
                    assert_eq!(tree(&by_jj), tree(&by_git), "{how} in history {n}");
                    *done.entry(how).or_default() += 1;
                }
                _ => *done.entry("stopped").or_default() += 1,
            }
        }
    }
    eprintln!("{done:?}");
    for how in ["replay", "copy"] {
        assert!(done.get(how).is_some_and(|n| *n > 5), "{done:?}");
    }
}
