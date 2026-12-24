//! Merges as a verb makes them, compared with those git makes of the same trees.

use super::tests::git;
use super::*;
use crate::git::git_command_in_test;
use crate::jj::engine::Session;
use gix::objs::Write as _;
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

    fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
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

    /// What git makes of each case, all in one process.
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

    /// What a verb makes of `trees`, and by whose merge.
    fn ours(&self, trees: [gix::ObjectId; 3]) -> (Made, By) {
        let session = &self.session;
        let [base, ours, theirs] = trees.map(|id| engine::tree_at(session, id));
        let labelled = [&ours, &base, &theirs].map(|tree| (tree.clone(), String::new()));
        let merged = MergedTree::merge(Merge::from_vec(labelled.to_vec()));
        let merged = merged.block_on().unwrap();
        let by = match merged.has_conflict() {
            true => By::Gix,
            false => By::Jj,
        };
        let declared_in = crate::jj::commit_id(session.git.head_id().unwrap().detach());
        let labels = ["ours", "base", "theirs"];
        let sides = (&base, &ours, &theirs);
        let made = resolve_derived(session, merged, sides, labels, &declared_in, |_| None);
        let made = made.unwrap();
        let Some(stop) = made.stop else {
            let tree = engine::tree_id(&made.tree).unwrap();
            return (Made::Clean(tree), by);
        };
        let mut stages = BTreeSet::new();
        for (path, versions) in stop.stages {
            for (stage, version) in (1..).zip(versions) {
                if let Some((mode, id)) = version {
                    stages.insert(format!("{:o} {id} {stage}\t{path}", mode.bits()));
                }
            }
        }
        (Made::Stopped(stages), by)
    }
}

/// Whose merge a verb took.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum By {
    Jj,
    Gix,
}

/// How a merge differs from git's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Differs {
    CleanWhereGitStops,
    CleanWithOtherText,
    StopsWhereGitIsClean,
    StopsElsewhere,
}

fn differs(ours: &Made, gits: &Made) -> Option<Differs> {
    match (ours, gits) {
        _ if ours == gits => None,
        (Made::Clean(_), Made::Stopped(_)) => Some(Differs::CleanWhereGitStops),
        (Made::Clean(_), Made::Clean(_)) => Some(Differs::CleanWithOtherText),
        (Made::Stopped(_), Made::Clean(_)) => Some(Differs::StopsWhereGitIsClean),
        (Made::Stopped(_), Made::Stopped(_)) => Some(Differs::StopsElsewhere),
    }
}

/// Each kind of difference over `cases`, by whose merge, how
/// many there are and which case of them is the smallest.
fn compare(cases: &[Case]) -> BTreeMap<(Differs, By), (usize, String)> {
    let compared = Compared::new();
    let trees = |case: &Case| case.each_ref().map(|files| compared.tree(files));
    let trees: Vec<_> = cases.iter().map(trees).collect();
    let mut found: BTreeMap<(Differs, By), (usize, String)> = BTreeMap::new();
    for (n, gits) in compared.gits(&trees).iter().enumerate() {
        let (ours, by) = compared.ours(trees[n]);
        let Some(how) = differs(&ours, gits) else {
            continue;
        };
        let said = format!(
            "case {n} of seed {SEED:#x}: {:#?}\nours {}\ngit's {}",
            cases[n],
            compared.shown(&ours),
            compared.shown(gits),
        );
        let (count, smallest) = found.entry((how, by)).or_default();
        *count += 1;
        if smallest.is_empty() || said.len() < smallest.len() {
            *smallest = said;
        }
    }
    found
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
    let role = rng.pick(&["owned", "owned", "fork"]);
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

/// The known differences are of changes that can stand at more than one of
/// some lines alike. Git moves each as far down as it goes before it looks
/// whether two meet; gix leaves them where its diff found them, and jj has a
/// diff of its own.
#[test]
fn a_text_both_sides_changed_merges_as_git_merges_it_but_for_the_known_cases() {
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
    let found = compare(&cases);
    let known = BTreeMap::from([
        ((Differs::CleanWhereGitStops, By::Gix), 6),
        ((Differs::CleanWhereGitStops, By::Jj), 8),
        ((Differs::CleanWithOtherText, By::Jj), 3),
        ((Differs::StopsWhereGitIsClean, By::Gix), 1),
    ]);
    for (kind, (count, smallest)) in &found {
        println!("{kind:?}: {count} of {}\n{smallest}", cases.len());
    }
    let counts: BTreeMap<_, _> = found
        .iter()
        .map(|(kind, (count, _))| (*kind, *count))
        .collect();
    assert_eq!(counts, known);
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
        cases.push((
            format!("both add {what}"),
            [files(&[]), file(ours), file(theirs)],
        ));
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
    let mut wrong = Vec::new();
    for (what, case) in &cases {
        for ((how, by), _) in compare(std::slice::from_ref(case)) {
            wrong.push(format!("{what}: {how:?}, by {by:?}"));
        }
    }
    assert_eq!(wrong, Vec::<String>::new());
}
