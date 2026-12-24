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

    /// The changes from `base` to `side` as git finds them by `algorithm`;
    /// its own merge goes by `histogram`.
    fn hunks(&self, algorithm: &str, base: &str, side: &str) -> Vec<Hunk> {
        let git_repo = &self.session.git;
        let blob = |text: &str| git_repo.write_blob(text).unwrap().to_string();
        let said = git(
            self.dir.path(),
            &[
                "diff",
                "--text",
                "--no-ext-diff",
                "--no-indent-heuristic",
                &format!("--diff-algorithm={algorithm}"),
                "-U0",
                &blob(base),
                &blob(side),
            ],
        );
        let range = |range: &str| {
            let (at, count) = range[1..].split_once(',').unwrap_or((&range[1..], "1"));
            let (at, count): (usize, usize) = (at.parse().unwrap(), count.parse().unwrap());
            (at - usize::from(count > 0), count)
        };
        let heads = said.lines().filter_map(|line| line.strip_prefix("@@ "));
        heads
            .map(|head| {
                let mut ranges = head.split(' ');
                let (at, out) = range(ranges.next().unwrap());
                let (to, put) = range(ranges.next().unwrap());
                (at, out, to, put)
            })
            .collect()
    }

    /// [`Compared::hunks`] by histogram of what is left of the texts without
    /// the lines both begin with and both end with. gix sets those aside
    /// first; git does not, and can take some of them for changed.
    fn hunks_within(&self, base: &str, side: &str) -> Vec<Hunk> {
        let (from, to) = (lines(base), lines(side));
        let alike = |(a, b): &(&&str, &&str)| a == b;
        let head = from.iter().zip(&to).take_while(alike).count();
        let ends = from[head..].iter().rev().zip(to[head..].iter().rev());
        let tail = ends.take_while(alike).count();
        let within = |of: &[&str]| of[head..of.len() - tail].concat();
        let hunks = self.hunks("histogram", &within(&from), &within(&to));
        let shifted = |(at, out, to, put): Hunk| (at + head, out, to + head, put);
        hunks.into_iter().map(shifted).collect()
    }

    /// What is wrong with the texts of `case` as the reason why `ours` is not
    /// `gits`. Some change must be able to stand at more than one place among
    /// lines alike, or be taken for more lines than it needs. Of gix's merge,
    /// whose diff is git's, more must hold: it is what git's changes come to
    /// with each at one of its places, and where git stops, no other text is.
    fn has_no_cause(&self, case: &Case, (ours, by): (&Made, By), gits: &Made) -> Option<String> {
        let texts = case.each_ref().map(|files| files.get("f"));
        let [Some(base), Some(our_side), Some(their_side)] = texts else {
            return Some("more than a text differs".to_owned());
        };
        let base_lines = lines(base);
        let [our_places, their_places] = [our_side, their_side].map(|side| {
            let mut found = vec![
                self.hunks("histogram", base, side),
                self.hunks_within(base, side),
            ];
            if by == By::Jj {
                found.push(self.hunks("minimal", base, side));
            }
            let places = |hunks| placed(hunks, &base_lines, &lines(side));
            found.into_iter().flat_map(places).collect::<BTreeSet<_>>()
        });
        if by == By::Jj {
            let one = our_places.len() == 1 && their_places.len() == 1;
            return one.then(|| "each change has one place".to_owned());
        }
        let (our_lines, their_lines) = (lines(our_side), lines(their_side));
        let mut texts = BTreeSet::new();
        for ours in &our_places {
            for theirs in &their_places {
                texts.insert(merged(
                    &base_lines,
                    [(ours, &our_lines), (theirs, &their_lines)],
                ));
            }
        }
        if ![ours, gits]
            .iter()
            .all(|made| texts.contains(&self.text(made)))
        {
            return Some(format!(
                "no places of the changes come to it, but to {texts:#?}"
            ));
        }
        let guessed = matches!(gits, Made::Stopped(_)) && texts.iter().flatten().count() > 1;
        guessed.then(|| format!("the changes can come to more than one text: {texts:#?}"))
    }

    /// The one file of a clean merge.
    fn text(&self, made: &Made) -> Option<String> {
        let Made::Clean(tree) = made else {
            return None;
        };
        let tree = self.session.git.find_tree(*tree).unwrap();
        let file = tree.lookup_entry_by_path("f").unwrap().unwrap();
        Some(String::from_utf8(file.object().unwrap().data.clone()).unwrap())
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

/// A change git's diff finds: the lines it takes out of the base, by where they
/// begin and how many, and those it puts there, by the same of the side's.
type Hunk = (usize, usize, usize, usize);

fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// `hunks` with each at every place it can stand among lines alike. One that
/// puts lines for others stands at one place.
fn placed(hunks: Vec<Hunk>, base: &[&str], side: &[&str]) -> BTreeSet<Vec<Hunk>> {
    let mut found = BTreeSet::new();
    let mut open = vec![hunks];
    while let Some(hunks) = open.pop() {
        if !found.insert(hunks.clone()) {
            continue;
        }
        for (n, &(at, out, to, put)) in hunks.iter().enumerate() {
            let (moved, from, count) = match (out, put) {
                (_, 0) => (base, at, out),
                (0, _) => (side, to, put),
                _ => continue,
            };
            let least = n.checked_sub(1).map_or(0, |n| hunks[n].0 + hunks[n].1);
            let most = hunks.get(n + 1).map_or(base.len(), |next| next.0);
            let mut stand = |at, to| {
                let mut hunks = hunks.clone();
                hunks[n] = (at, out, to, put);
                open.push(hunks);
            };
            if at > least && moved[from - 1] == moved[from + count - 1] {
                stand(at - 1, to - 1);
            }
            if at + out < most && moved[from] == moved[from + count] {
                stand(at + 1, to + 1);
            }
        }
    }
    found
}

/// The merge of two sets of changes to `base`; `None` where two of them meet.
fn merged(base: &[&str], sides: [(&[Hunk], &[&str]); 2]) -> Option<String> {
    let mut changes: Vec<(usize, usize, &[&str], usize)> = Vec::new();
    for (n, (hunks, side)) in sides.into_iter().enumerate() {
        let change = |&(at, out, to, put): &Hunk| (at, at + out, &side[to..to + put], n);
        changes.extend(hunks.iter().map(change));
    }
    changes.sort_by_key(|(at, end, ..)| (*at, *end));
    let (mut text, mut done) = (String::new(), 0);
    let mut last: Option<(usize, usize, &[&str], usize)> = None;
    for change in changes {
        let (at, end, put, side) = change;
        if let Some((last_at, last_end, last_put, _)) = last.filter(|last| last.3 != side) {
            if (last_at, last_end, last_put) == (at, end, put) {
                continue;
            }
            if at <= last_end {
                return None;
            }
        }
        text.extend(base[done..at].iter().chain(put).copied());
        (done, last) = (end, Some(change));
    }
    text.extend(base[done..].iter().copied());
    Some(text)
}

/// The cases of `cases` that differ, by how and by whose merge, the smallest
/// first. One the texts give no reason for fails.
fn compare(cases: &[Case]) -> BTreeMap<(Differs, By), Vec<String>> {
    let compared = Compared::new();
    let trees = |case: &Case| case.each_ref().map(|files| compared.tree(files));
    let trees: Vec<_> = cases.iter().map(trees).collect();
    let mut found: BTreeMap<(Differs, By), Vec<String>> = BTreeMap::new();
    let mut uncaused = Vec::new();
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
        if let Some(why) = compared.has_no_cause(&cases[n], (&ours, by), gits) {
            uncaused.push(format!("{how:?} by {by:?}, {why}\n{said}"));
        }
        found.entry((how, by)).or_default().push(said);
    }
    assert!(uncaused.is_empty(), "{}", uncaused.join("\n"));
    for said in found.values_mut() {
        said.sort_by_key(String::len);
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

/// The known differences are of changes among lines alike, which can stand at
/// more than one of them. git moves each as far down as it goes before it looks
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
    for (kind, said) in &found {
        println!("{kind:?}: {} of {}", said.len(), cases.len());
        println!("{}", said.join("\n"));
    }
    let count = |(kind, said): (&_, &Vec<String>)| (*kind, said.len());
    let counts: BTreeMap<_, _> = found.iter().map(count).collect();
    assert_eq!(counts, known);
}

/// How the merge of one file's `texts` differs from git's, and whose it is.
fn differ(texts: [&str; 3]) -> Vec<(Differs, By)> {
    let found = compare(&[one_file(texts.map(str::to_owned))]);
    found.into_keys().collect()
}

/// git moves the `b` taken out down to the second, where it meets the change
/// below; gix leaves it at the first.
#[test]
fn gix_merges_a_line_taken_out_that_git_moves_on_to_the_next_change() {
    let texts = ["a\na\n\nb\nb\na\n", "a\na\n\nb\na\n", "a\n\nb\nb\na \n"];
    assert_eq!(differ(texts), [(Differs::CleanWhereGitStops, By::Gix)]);
}

/// jj finds one `b` added; git's histogram takes the `c` below it for changed
/// too, and there the other side took a line out.
#[test]
fn jj_merges_a_line_added_that_git_takes_for_a_change_up_to_the_next_one() {
    let texts = ["c\nc\nb\n", "c\nb\nc\nb\n", "c\nc\n"];
    assert_eq!(differ(texts), [(Differs::CleanWhereGitStops, By::Jj)]);
}

/// The blank line added and the `m` added with one can each stand at more than
/// one of the lines alike, and jj takes another than git.
#[test]
fn jj_puts_a_line_added_at_another_of_the_lines_alike_than_git() {
    let texts = ["m\n\nm\n\nm\n", "m\n\n\nm\n\nm\n", "\nm\n\nm\na\n\nm\n"];
    assert_eq!(differ(texts), [(Differs::CleanWithOtherText, By::Jj)]);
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
