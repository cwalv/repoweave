//! Merges as a verb makes them, compared with those jj makes of the same texts
//! and git of the same trees.

use super::tests::git;
use super::*;
use crate::git::git_command_in_test;
use crate::jj::engine::Session;
use crate::manifest::{LockFile, Manifest, Role};
use crate::vcs::IntegratedSide;
use gix::objs::Write as _;
use std::collections::BTreeSet;
use std::io::Write as _;

const SEED: u64 = 0x9E37_79B9_7F4A_7C15;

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

/// The files of a tree, by path.
type Files = BTreeMap<String, String>;
/// The files of a base and of the two sides.
type Case = [Files; 3];

/// What a merge comes to: its tree, or the version each side has of each path
/// in conflict.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Made {
    Clean(gix::ObjectId),
    Stopped(BTreeSet<String>),
}

struct Compared {
    dir: tempfile::TempDir,
    session: Session,
}

impl Compared {
    fn new() -> Self {
        let dir = crate::tempdir().unwrap();
        git(dir.path(), &["init", "-q", "-b", "main"]);
        git(dir.path(), &["commit", "-q", "--allow-empty", "-m", "base"]);
        let session = Session::open(dir.path()).unwrap();
        Self { dir, session }
    }

    fn tree(&self, files: &Files) -> gix::ObjectId {
        let git = &self.session.git;
        let entry = |(path, text): (&String, &String)| {
            let blob = git.write_blob(text).unwrap().detach();
            (path.clone(), (gix::index::entry::Mode::FILE, blob))
        };
        index::write_tree(git, &files.iter().map(entry).collect()).unwrap()
    }

    fn commit(&self, tree: gix::ObjectId) -> gix::ObjectId {
        let git = &self.session.git;
        let mut commit = git
            .head_commit()
            .unwrap()
            .decode()
            .unwrap()
            .to_owned()
            .unwrap();
        commit.tree = tree;
        commit.parents.clear();
        git.objects.write(&commit).unwrap()
    }

    /// `made` with the texts of a clean merge.
    fn shown(&self, made: &Made) -> String {
        let Made::Clean(tree) = made else {
            return format!("{made:?}");
        };
        let text = |file: gix::object::tree::EntryRef<'_, '_>| {
            let text = String::from_utf8(file.object().unwrap().data.clone()).unwrap();
            format!("{} {text:?}", file.filename())
        };
        let tree = self.session.git.find_tree(*tree).unwrap();
        tree.iter()
            .map(|file| text(file.unwrap()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn gits(&self, cases: &[[gix::ObjectId; 3]]) -> Vec<Made> {
        let mut asked = String::new();
        for trees in cases {
            let [base, ours, theirs] = trees.map(|tree| self.commit(tree));
            asked.push_str(&format!("{base} -- {ours} {theirs}\n"));
        }
        let mut run = git_command_in_test()
            .args(["merge-tree", "--write-tree", "--no-messages", "--stdin"])
            .current_dir(self.dir.path())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = run.stdin.take().unwrap();
        let feed = std::thread::spawn(move || stdin.write_all(asked.as_bytes()).unwrap());
        let out = run.wait_with_output().unwrap();
        feed.join().unwrap();
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        let mut parts = text.split('\0');
        let mut made = Vec::new();
        while let Some(clean) = parts.next().filter(|status| !status.is_empty()) {
            let tree = parts.next().unwrap();
            let stages = parts.by_ref().take_while(|part| !part.is_empty());
            let stages: BTreeSet<_> = stages.map(str::to_owned).collect();
            made.push(match clean {
                "1" => Made::Clean(gix::ObjectId::from_hex(tree.as_bytes()).unwrap()),
                _ => Made::Stopped(stages),
            });
        }
        assert_eq!(made.len(), cases.len());
        made
    }

    /// What a verb makes of `trees`.
    fn ours(&self, trees: [gix::ObjectId; 3]) -> Made {
        match self.made(trees) {
            (Made::Stopped(none), tree) if none.is_empty() => Made::Clean(tree),
            (stopped, _) => stopped,
        }
    }

    fn merged(&self, trees: [gix::ObjectId; 3]) -> AsGit {
        let session = &self.session;
        let [base, ours, theirs] = trees.map(|id| engine::tree_at(session, id));
        let labeled = [&ours, &base, &theirs].map(|tree| (tree.clone(), String::new()));
        let merged = MergedTree::merge(Merge::from_vec(labeled.to_vec()));
        let merged = merged.block_on().unwrap();
        let declared_in = crate::jj::commit_id(session.git.head_id().unwrap().detach());
        let labels = ["ours", "base", "theirs"];
        let sides = [&ours, &base, &theirs].map(|tree| Settled::of(tree.clone()).unwrap());
        let sides = sides.each_ref();
        resolve_derived(session, merged, sides, labels, &declared_in, |_| None).unwrap()
    }

    /// The versions of the paths in conflict, if any, and the tree beside them.
    fn made(&self, trees: [gix::ObjectId; 3]) -> (Made, gix::ObjectId) {
        let made = self.merged(trees);
        let Some(stop) = made.stop else {
            let tree = engine::tree_id(&made.tree).unwrap();
            return (Made::Stopped(BTreeSet::new()), tree);
        };
        let mut stages = BTreeSet::new();
        for (path, versions) in &stop.stages {
            for (stage, version) in (1..).zip(versions) {
                if let Some((mode, id)) = version {
                    stages.insert(format!("{:o} {id} {stage}\t{path}", mode.bits()));
                }
            }
        }
        (Made::Stopped(stages), stop.tree)
    }

    /// The stop at every path of `case`, each side's version whole.
    fn stopped(&self, case: &Case) -> Made {
        let mut stages = BTreeSet::new();
        for (stage, files) in (1..).zip(case) {
            let entries = index::entries_of_tree(&self.session.git, self.tree(files)).unwrap();
            let entries = entries.into_iter();
            stages.extend(entries.map(|(path, (_, id))| format!("100644 {id} {stage}\t{path}")));
        }
        Made::Stopped(stages)
    }

    fn text_in(&self, tree: gix::ObjectId, path: &str) -> Option<String> {
        let entries = index::entries_of_tree(&self.session.git, tree).unwrap();
        let text = |(_, id)| String::from_utf8(index::text(&self.session.git, id).unwrap());
        entries.get(path).map(|entry| text(*entry).unwrap())
    }
}

/// Lines most of which stand in the text more than once.
fn some_lines(rng: &mut Rng) -> Vec<String> {
    let few = ["a", "b", "c", ""];
    let mut lines = Vec::new();
    let in_entries = rng.below(3) > 0;
    for _ in 0..1 + rng.below(4) {
        match in_entries {
            true => lines.extend(entry(rng)),
            false => lines.extend((0..3).map(|_| rng.pick(&few).to_owned())),
        }
    }
    lines
}

fn entry(rng: &mut Rng) -> [String; 5] {
    let name = rng.pick(&["app", "docs", "lib", "zoo"]);
    let role = rng.pick(&[Role::Owned, Role::Owned, Role::Fork]);
    [
        "",
        &format!("[{name}]"),
        "type = git",
        "branch = main",
        &format!("role = {role}"),
    ]
    .map(str::to_owned)
}

fn edited(rng: &mut Rng, lines: &[String]) -> Vec<String> {
    let mut lines = lines.to_vec();
    for _ in 0..1 + rng.below(3) {
        let at = rng.below(lines.len() + 1);
        let of_entry = at / 5 * 5;
        match rng.below(6) {
            0 => drop(lines.drain(of_entry..(of_entry + 5).min(lines.len()))),
            1 => drop(lines.splice(of_entry..of_entry, entry(rng))),
            2 if at < lines.len() => drop(lines.remove(at)),
            3 => lines.insert(at, rng.pick(&["a", "type = git", ""]).to_owned()),
            4 if at < lines.len() => lines[at].push(' '),
            _ if at < lines.len() => lines[at] = rng.pick(&["role = fork", "b", "new"]).to_owned(),
            _ => {}
        }
    }
    lines
}

fn joined(lines: &[String], end: &str, ends: bool) -> String {
    let mut text = lines.join(end);
    if ends && !lines.is_empty() {
        text.push_str(end);
    }
    text
}

fn one_file(texts: [String; 3]) -> Case {
    texts.map(|text| Files::from([("f".to_owned(), text)]))
}

/// `case` with a second file no engine merges.
fn beside_a_clash(case: &Case) -> Case {
    let mut texts = ["base\n", "ours\n", "theirs\n"].into_iter();
    case.clone().map(|mut files| {
        files.insert("clash".to_owned(), texts.next().unwrap().to_owned());
        files
    })
}

#[test]
fn a_text_both_sides_changed_merges_as_jj_merges_it_also_beside_a_conflict() {
    let compared = Compared::new();
    let options = compared.session.repo.store().merge_options();
    let cases = text_cases();
    let trees = |case: &Case| case.each_ref().map(|files| compared.tree(files));
    let gits = compared.gits(&cases.iter().map(trees).collect::<Vec<_>>());
    let mut apart: BTreeMap<&str, usize> = BTreeMap::new();
    for (n, case) in cases.iter().enumerate() {
        let [base, ours, theirs] = case.each_ref().map(|files| files["f"].as_bytes());
        let texts = Merge::from_vec(vec![ours, base, theirs]);
        let by_jj = jj_lib::files::try_merge(&texts, options);
        let by_jj = by_jj.map(|text| String::from_utf8(text.into()).unwrap());
        let what = format!("case {n} of seed {SEED:#x}: {case:#?}");

        let alone = compared.ours(trees(case));
        let expected = match &by_jj {
            Some(text) => Made::Clean(compared.tree(&files(&[("f", text.clone())]))),
            None => compared.stopped(case),
        };
        assert_eq!(alone, expected, "{what}");

        let beside = beside_a_clash(case);
        let clash = beside.clone().map(|mut files| {
            files.retain(|path, _| path == "clash" || by_jj.is_none());
            files
        });
        let (stopped, tree) = compared.made(trees(&beside));
        assert_eq!(stopped, compared.stopped(&clash), "{what}");
        if by_jj.is_some() {
            assert_eq!(compared.text_in(tree, "f"), by_jj, "{what}");
        }
        let how = match (&alone, &gits[n]) {
            (ours, gits) if ours == gits => continue,
            (Made::Clean(_), Made::Clean(_)) => "merge to another text",
            (Made::Clean(_), Made::Stopped(_)) => "merge where git stops",
            (Made::Stopped(_), Made::Clean(_)) => "stop where git merges",
            (Made::Stopped(_), Made::Stopped(_)) => "stop elsewhere than git",
        };
        *apart.entry(how).or_default() += 1;
    }
    eprintln!("of {}: {apart:?}", cases.len());
}

/// The entry `ours` adds before the one `theirs` edits can stand at several
/// places among lines alike, and at one the edit would go to the other entry.
#[test]
fn an_edit_beside_an_entry_added_among_lines_alike_stops_in_a_renamed_file_too() {
    let entry = |role: Role| format!("\n[docs]\ntype = git\nbranch = main\nrole = {role}\n");
    let base = lines_of("above", 20, 20) + &entry(Role::Owned);
    let ours = format!("{}type = git\n{}", entry(Role::Fork), entry(Role::Owned));
    let ours = lines_of("above", 20, 20) + &ours;
    let theirs = base.replace("main", "main ");
    let compared = Compared::new();
    let at = |path: &str, text: &String| files(&[(path, text.clone())]);
    for (what, case) in [
        ("f", [at("f", &base), at("f", &ours), at("f", &theirs)]),
        ("new", [at("f", &base), at("f", &ours), at("new", &theirs)]),
        ("new", [at("f", &base), at("new", &ours), at("f", &theirs)]),
    ] {
        let made = compared.ours(case.each_ref().map(|files| compared.tree(files)));
        let stopped = [&base, &ours, &theirs].map(|text| at(what, text));
        assert_eq!(made, compared.stopped(&stopped), "{case:#?}");
    }
}

fn files(of: &[(&str, String)]) -> Files {
    of.iter()
        .map(|(path, text)| ((*path).to_owned(), text.clone()))
        .collect()
}

/// Lines of their own each, those from `from` on changed.
fn lines_of(what: &str, count: usize, from: usize) -> String {
    let line = |n| match n < from {
        true => format!("{what} {n}\n"),
        false => format!("{what} {n} is another line now\n"),
    };
    (0..count).map(line).collect()
}

/// What a verb makes of `case`, and of it with a conflict elsewhere: the files
/// that stand in no conflict.
fn standing(compared: &Compared, case: &Case) -> [Files; 2] {
    [case.clone(), beside_a_clash(case)].map(|case| {
        let trees = case.each_ref().map(|files| compared.tree(files));
        let (stopped, tree) = compared.made(trees);
        let clash = case.map(|mut files| {
            files.retain(|path, _| path == "clash");
            files
        });
        assert_eq!(stopped, compared.stopped(&clash));
        let held = index::entries_of_tree(&compared.session.git, tree).unwrap();
        let held = held.into_keys().filter(|path| path != "clash");
        held.map(|path| (path.clone(), compared.text_in(tree, &path).unwrap()))
            .collect()
    })
}

/// `rwv.toml` and `rwv.lock` too: their own merge has no part in it.
#[test]
fn a_file_one_side_renamed_and_the_other_deleted_stands_under_its_new_name() {
    let compared = Compared::new();
    let lock = r#"{"repositories": {}}"#.to_owned() + "\n";
    let with = |more: &[(&str, &str)]| -> Files {
        let more = more.iter().map(|(path, text)| (*path, (*text).to_owned()));
        files(&[("k", "k\n".to_owned())])
            .into_iter()
            .chain(files(&more.collect::<Vec<_>>()))
            .collect()
    };
    let text = lines_of("x", 20, 20);
    for (from, text) in [
        ("f", &*text),
        (Manifest::FILE_NAME, "history = \"linear\"\n"),
        (LockFile::FILE_NAME, &*lock),
    ] {
        let (base, renamed) = (with(&[(from, text)]), with(&[("new", text)]));
        for case in [
            [base.clone(), renamed.clone(), with(&[])],
            [base.clone(), with(&[]), renamed.clone()],
        ] {
            assert_eq!(
                standing(&compared, &case),
                [renamed.clone(), renamed.clone()],
                "{from}"
            );
        }
    }
}

#[test]
fn a_renamed_file_merges_as_the_attribute_of_its_new_name_says() {
    let compared = Compared::new();
    let attributes = compared.dir.path().join(".git/info/attributes");
    std::fs::write(attributes, "new merge=union\n").unwrap();
    let of = |path: &str, third: &str| {
        let text = lines_of("x", 20, 20).replace("x 3\n", third);
        files(&[(path, text)])
    };
    let both = compared.tree(&of("new", "ours\ntheirs\n"));
    for [ours, theirs] in [["new", "f"], ["f", "new"]] {
        let case = [of("f", "x 3\n"), of(ours, "ours\n"), of(theirs, "theirs\n")];
        let trees = case.each_ref().map(|files| compared.tree(files));
        assert_eq!(compared.ours(trees), Made::Clean(both), "{ours}");
    }
}

#[test]
fn a_file_renamed_where_the_other_side_has_something_stops_and_loses_nothing() {
    let compared = Compared::new();
    let git = &compared.session.git;
    let base = lines_of("x", 20, 20);
    let (moved, changed) = (lines_of("x", 20, 19), base.replace("x 1\n", "y\n"));
    for other in ["new", "new/in"] {
        let base = files(&[("f", base.clone())]);
        let renamed = files(&[("new", moved.clone())]);
        let taken = files(&[("f", changed.clone()), (other, "other\n".to_owned())]);
        for case in [
            [base.clone(), renamed.clone(), taken.clone()],
            [base, taken, renamed],
        ] {
            let trees = case.each_ref().map(|files| compared.tree(files));
            let (Made::Stopped(stages), tree) = compared.made(trees) else {
                panic!("{case:#?}");
            };
            assert!(!stages.is_empty(), "{case:#?}");
            let held = index::entries_of_tree(git, tree).unwrap();
            for text in [&*moved, &*changed, "other\n"] {
                let id = git.write_blob(text).unwrap().detach();
                let in_conflict = stages.iter().any(|at| at.contains(&id.to_string()));
                let stands = held.values().any(|(_, held)| *held == id);
                assert!(in_conflict || stands, "{text:?} of {case:#?}");
            }
        }
    }
}

#[test]
fn a_directory_put_where_a_renamed_file_was_stands_beside_the_merged_file() {
    let compared = Compared::new();
    let base = lines_of("x", 20, 20);
    let (moved, changed) = (lines_of("x", 20, 19), base.replace("x 1\n", "y\n"));
    let within = ("p/in", "in\n".to_owned());
    let expected = files(&[("new", moved.replace("x 1\n", "y\n")), within.clone()]);
    let expected = Made::Clean(compared.tree(&expected));
    let base = files(&[("p", base)]);
    let renamed = files(&[("new", moved), within]);
    let changed = files(&[("p", changed)]);
    for case in [
        [base.clone(), renamed.clone(), changed.clone()],
        [base, changed, renamed],
    ] {
        let trees = case.each_ref().map(|files| compared.tree(files));
        assert_eq!(compared.ours(trees), expected, "{case:#?}");
    }
}

#[test]
fn a_file_one_side_deleted_and_nobody_renamed_stays_deleted() {
    let compared = Compared::new();
    let of = |more: &[(&str, &str)]| -> Files {
        let own = more.iter().map(|(path, text)| (*path, (*text).to_owned()));
        files(&own.collect::<Vec<_>>())
    };
    let base = of(&[("d/gone", "gone\n"), ("d/k", "k\n"), ("old", "old\n")]);
    let deleted = of(&[("d/k", "k\n"), ("old", "old\n")]);
    let other = of(&[("d/gone", "gone\n"), ("d/k", "k\n"), ("new", "old\n")]);
    let expected = of(&[("d/k", "k\n"), ("new", "old\n")]);
    for case in [
        [base.clone(), deleted.clone(), other.clone()],
        [base.clone(), other, deleted],
    ] {
        assert_eq!(
            standing(&compared, &case),
            [expected.clone(), expected.clone()]
        );
    }
}

/// What is told of `case`, the same with a conflict elsewhere as without.
fn placed(compared: &Compared, case: &Case) -> Vec<Renamed> {
    let told = |case: &Case| {
        let trees = case.each_ref().map(|files| compared.tree(files));
        compared.merged(trees).renamed
    };
    let alone = told(case);
    assert_eq!(told(&beside_a_clash(case)), alone, "{case:#?}");
    alone
}

#[test]
fn a_rename_that_met_more_than_a_change_is_told() {
    let compared = Compared::new();
    let of = |names: &[(&str, &str)]| -> Files {
        let named = names.iter().map(|(at, what)| (*at, lines_of(what, 20, 20)));
        files(&named.collect::<Vec<_>>())
    };
    let own = str::to_owned;
    let moved = of(&[("e/a", "a"), ("e/s/b", "b")]);
    let grown = of(&[("d/a", "a"), ("d/s/b", "b"), ("d/s/new", "new")]);
    let of_two = of(&[("d/a", "a"), ("d/s/b", "b")]);
    for (case, expected) in [
        (
            [of(&[("f", "x")]), of(&[("a", "x")]), of(&[("b", "x")])],
            Renamed::TwoWays {
                path: own("f"),
                here: own("a"),
                incoming: own("b"),
            },
        ),
        (
            [of(&[("f", "x")]), of(&[("a", "x")]), of(&[])],
            Renamed::Deleted {
                path: own("f"),
                to: own("a"),
                deleted: IntegratedSide::Incoming,
            },
        ),
        (
            [of_two, grown, moved],
            Renamed::LeftBehind {
                path: own("d/s/new"),
                dir: own("d/s"),
                moved_to: own("e/s"),
                moved: IntegratedSide::Incoming,
            },
        ),
    ] {
        assert_eq!(placed(&compared, &case), std::slice::from_ref(&expected));
        let [base, ours, theirs] = case;
        assert_eq!(
            placed(&compared, &[base, theirs, ours]),
            [expected.turned()]
        );
    }
}

/// `main` deletes `d/moved` and renames the rest of `d`. The feature renamed
/// `d/moved` inside `d`, so it stands where nothing else is left.
#[test]
fn a_file_renamed_in_a_directory_that_moved_without_it_is_told_as_deleted() {
    let compared = Compared::new();
    let [kept, moved, old] = ["k", "m", "o"].map(|what| lines_of(what, 20, 20));
    let edited = |text: &String| format!("first\n{text}");
    for (with_old, moved_now) in [
        (true, moved.clone()),
        (false, moved.clone()),
        (true, edited(&moved)),
        (false, edited(&moved)),
    ] {
        let of = |own: &[(&str, &String)], old: (&str, &String)| -> Files {
            let named = own.iter().chain(with_old.then_some(&old));
            files(
                &named
                    .map(|(at, text)| (*at, (*text).clone()))
                    .collect::<Vec<_>>(),
            )
        };
        let base = of(&[("d/k", &kept), ("d/moved", &moved)], ("old", &old));
        let main = of(&[("e/k", &kept)], ("old", &edited(&old)));
        let feature = of(&[("d/k", &kept), ("d/new", &moved_now)], ("renamed", &old));
        let merged = of(
            &[("e/k", &kept), ("d/new", &moved_now)],
            ("renamed", &edited(&old)),
        );
        let case = [base, main, feature];
        assert_eq!(standing(&compared, &case), [merged.clone(), merged]);
        let to = "d/new".to_owned();
        let expected = [
            Renamed::Deleted {
                path: "d/moved".to_owned(),
                to: to.clone(),
                deleted: IntegratedSide::Here,
            },
            Renamed::LeftBehind {
                path: to,
                dir: "d".to_owned(),
                moved_to: "e".to_owned(),
                moved: IntegratedSide::Here,
            },
        ];
        assert_eq!(placed(&compared, &case), expected);
    }
}

#[test]
fn a_rename_that_met_a_change_or_nothing_is_not_told() {
    let compared = Compared::new();
    let x = lines_of("x", 20, 20);
    let at = |path: &str, text: &str| files(&[(path, text.to_owned())]);
    let changed = format!("first\n{x}");
    let none: Vec<Renamed> = Vec::new();
    let y = lines_of("y", 20, 20);
    let two = |a: &str, b: &str| files(&[(a, x.clone()), (b, y.clone())]);
    let mut grown = two("d/a", "d/b");
    grown.insert("d/new".to_owned(), "new\n".to_owned());
    for case in [
        [at("f", &x), at("f", &changed), at("g", &x)],
        [at("f", &x), at("g", &changed), at("g", &x)],
        [at("f", &x), at("f", &x), at("g", &x)],
        [at("d/f", &x), at("d/f", &changed), at("e/f", &x)],
        [at("f", &x), files(&[]), files(&[])],
        [two("d/a", "d/b"), grown, two("e/a", "d/b")],
    ] {
        assert_eq!(placed(&compared, &case), none, "{case:#?}");
    }
}

#[test]
fn a_tree_both_sides_changed_merges_as_git_merges_it() {
    let whole = |what| lines_of(what, 20, 20);
    let first = |text: String| format!("first\n{text}");
    let mut cases: Vec<(String, Case)> = Vec::new();
    for from in 5..=15 {
        cases.push((
            format!("a file renamed with {from} of 20 lines kept, the old one edited"),
            [
                files(&[("old", whole("x"))]),
                files(&[("new", lines_of("x", 20, from))]),
                files(&[("old", first(whole("x")))]),
            ],
        ));
    }
    let many = |at: &str, edit: bool| -> Files {
        let of = |n: usize| {
            let text = lines_of(&format!("file {n}"), 6, if edit { 4 } else { 6 });
            (format!("{at}/{n}"), text)
        };
        (0..1001).map(of).collect()
    };
    let mut edited_one = many("old", false);
    edited_one.insert("old/500".to_owned(), first(lines_of("file 500", 6, 6)));
    cases.push((
        "more files renamed and changed than gix compares".to_owned(),
        [many("old", false), many("old/deep", true), edited_one],
    ));
    for (what, ours, theirs) in [
        ("an empty file and one line", "", "a\n"),
        ("two first lines", "a\n", "b\n"),
        ("one line with and without its end", "a", "a\n"),
    ] {
        let file = |text: &str| files(&[("f", text.to_owned())]);
        if !ours.is_empty() {
            cases.push((
                format!("both add {what}"),
                [files(&[]), file(ours), file(theirs)],
            ));
        }
        cases.push((
            format!("a file becomes {what}"),
            [file("base\n"), file(ours), file(theirs)],
        ));
    }
    cases.push((
        "an emptied file and an edited one".to_owned(),
        [
            files(&[("f", whole("x"))]),
            files(&[("f", String::new())]),
            files(&[("f", first(whole("x")))]),
        ],
    ));
    cases.push((
        "an empty file renamed and written to".to_owned(),
        [
            files(&[("old", String::new())]),
            files(&[("new", String::new())]),
            files(&[("old", whole("x"))]),
        ],
    ));
    let compared = Compared::new();
    let trees = |(_, case): &(_, Case)| case.each_ref().map(|files| compared.tree(files));
    let trees: Vec<_> = cases.iter().map(trees).collect();
    let gits = compared.gits(&trees);
    let mut wrong = Vec::new();
    for (n, (what, _)) in cases.iter().enumerate() {
        let ours = compared.ours(trees[n]);
        if ours != gits[n] {
            let (ours, gits) = (compared.shown(&ours), compared.shown(&gits[n]));
            wrong.push(format!("{what}: {ours}\ngit's: {gits}"));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}

/// To jj the empty file is a version of its own; git takes the line.
#[test]
fn a_file_one_side_adds_empty_and_the_other_with_a_line_stops() {
    let compared = Compared::new();
    let added = |text: &str| files(&[("f", text.to_owned())]);
    let case = [files(&[]), added(""), added("a\n")];
    let made = compared.ours(case.each_ref().map(|files| compared.tree(files)));
    assert_eq!(made, compared.stopped(&case));
}

fn text_cases() -> Vec<Case> {
    let mut rng = Rng(SEED);
    let mut cases = Vec::new();
    while cases.len() < 800 {
        let base = some_lines(&mut rng);
        let sides = [edited(&mut rng, &base), edited(&mut rng, &base)];
        let end = rng.pick(&["\n", "\n", "\n", "\r\n"]);
        let mut text = |lines: &[String]| {
            let ends = rng.below(8) > 0;
            joined(lines, end, ends)
        };
        let texts = [text(&base), text(&sides[0]), text(&sides[1])];
        if texts[0] != texts[1] && texts[0] != texts[2] && texts[1] != texts[2] {
            cases.push(one_file(texts));
        }
    }
    cases
}
