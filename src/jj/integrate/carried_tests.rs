//! A stack of commits carried, where each says one text at one place of a
//! file. A merge there only asks which texts are equal, so every pattern of
//! equal and different ones is tried, and each commit is judged after each deed.
//!
//! `RWV_CARRIED=<commits>,<deeds>,clean` tries longer stacks and more deeds one
//! after the other, goes on from a stop with git and with `jj` too, and carries
//! each stack with git as well; `RWV_CARRIED=<commits>,1,held` begins with
//! every stack a `jj` command left with a commit in conflict.

use super::stops_beside_git_tests::jj_new;
use super::tests::{git, git_out, id, key};
use crate::alignment::Departure;
use crate::jj::engine::{self, Session};
use crate::jj::moved_elsewhere_tests::jj_command::{commit_at, jj, jj_workspace};
use crate::jj::present::index;
use crate::jj::{commit_id, oid, reach, revert, write_tests, JjVcs};
use crate::oplog::entry::Change;
use crate::vcs::{
    BringTo, CommitId, Conclude, DerivedContentPolicy, Effect, Integrated, Integration, MergeOrder,
    Resumed, Vcs as _,
};
use gix::index::entry::Mode;
use gix::prelude::Write as _;
use jj_lib::backend::TreeId;
use jj_lib::merged_tree::MergedTree;
use jj_lib::object_id::ObjectId as _;
use jj_lib::op_store::RefTarget;
use jj_lib::ref_name::RefName;
use jj_lib::rewrite::rebase_commit;
use pollster::FutureExt as _;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

type Text = u8;

/// The text of a commit with no file.
const GONE: Text = 8;
/// The text of one with a folder in place of the file.
const FOLDER: Text = 9;

/// What stands at the file's place where a commit says `text`.
fn files_of(text: Text) -> BTreeMap<String, String> {
    let file = match text {
        GONE => return BTreeMap::new(),
        FOLDER => ("f/a", "in a folder\n".to_owned()),
        text => ("f", format!("text {text}\n")),
    };
    BTreeMap::from([(file.0.to_owned(), file.1)])
}

/// What a person makes of the file's place, committing nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Edit {
    Says(Text),
    /// A new file in a folder there.
    Within,
    Removed,
    /// Another file is edited.
    Beside,
}

impl Edit {
    fn make(self, dir: &Path) {
        let at = dir.join("f");
        let clear = |keeps_folder: bool| match at.symlink_metadata() {
            Ok(meta) if meta.is_dir() && keeps_folder => {}
            Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&at).unwrap(),
            Ok(_) => std::fs::remove_file(&at).unwrap(),
            Err(_) => {}
        };
        match self {
            Self::Says(text) => {
                clear(false);
                std::fs::write(&at, format!("text {text}\n")).unwrap();
            }
            Self::Within => {
                clear(true);
                std::fs::create_dir_all(&at).unwrap();
                std::fs::write(at.join("new"), "new\n").unwrap();
            }
            Self::Removed => clear(false),
            Self::Beside => std::fs::write(dir.join("beside-0"), "mine\n").unwrap(),
        }
    }
}

/// What stands at the file's place in the checkout at `dir`.
fn standing(dir: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    if let Ok(text) = std::fs::read_to_string(dir.join("f")) {
        found.insert("f".to_owned(), text);
    }
    for file in std::fs::read_dir(dir.join("f")).into_iter().flatten() {
        let file = file.unwrap();
        let name = format!("f/{}", file.file_name().to_str().unwrap());
        found.insert(name, std::fs::read_to_string(file.path()).unwrap());
    }
    found
}

/// One commit of a stack.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct One {
    name: u8,
    /// The one text it says, or those of its conflict, added and taken away by turns.
    says: Vec<Text>,
    /// The last text a person gave it.
    own: Text,
    /// Whether it ever said anything but what stood below it.
    changed: bool,
}

impl One {
    fn text(&self) -> Option<Text> {
        match self.says.as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct State {
    main: Text,
    stack: Vec<One>,
}

impl State {
    fn of(texts: &[Text]) -> Self {
        let stack = texts.windows(2).zip(1..).map(|(pair, name)| One {
            name,
            says: vec![pair[1]],
            own: pair[1],
            changed: pair[0] != pair[1],
        });
        Self {
            main: texts[0],
            stack: stack.collect(),
        }
    }

    fn texts(&self) -> BTreeSet<Text> {
        let said = self.stack.iter().flat_map(|one| &one.says);
        let own = self.stack.iter().map(|one| &one.own);
        said.chain(own).chain([&self.main]).copied().collect()
    }

    fn is_held(&self) -> bool {
        self.stack.iter().any(|one| one.text().is_none())
    }

    /// The same with its texts and its commits numbered as they come.
    fn plain(&self) -> Self {
        let mut names: HashMap<Text, Text> = HashMap::new();
        let mut named = |text: Text| {
            let next = Text::try_from(names.len()).unwrap();
            *names.entry(text).or_insert(next)
        };
        let main = named(self.main);
        let stack = self.stack.iter().zip(1..).map(|(one, name)| One {
            name,
            says: one.says.iter().map(|text| named(*text)).collect(),
            own: named(one.own),
            changed: one.changed,
        });
        let stack = stack.collect();
        Self { main, stack }
    }
}

impl std::fmt::Display for State {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "main {}", self.main)?;
        for one in &self.stack {
            let says: Vec<String> = one.says.iter().map(ToString::to_string).collect();
            write!(f, ", C{} {}", one.name, says.join("/"))?;
            if one.text() != Some(one.own) {
                write!(f, " (own {})", one.own)?;
            }
        }
        Ok(())
    }
}

/// `first` and any more texts, `count` in all, equal or new in every way.
fn patterns(count: usize) -> Vec<Vec<Text>> {
    let mut found = vec![vec![0]];
    for _ in 1..count {
        let longer = found.iter().flat_map(|texts| {
            let new = texts.iter().max().unwrap() + 1;
            (0..=new).map(|text| [texts.as_slice(), &[text]].concat())
        });
        found = longer.collect();
    }
    found
}

fn and_a_new_one(texts: &BTreeSet<Text>) -> Vec<Text> {
    let new = texts.last().unwrap() + 1;
    texts.iter().copied().chain([new]).collect()
}

/// A state, and what led to it.
#[derive(Debug, Clone)]
struct Start {
    state: State,
    path: String,
    /// A law was broken on the way here.
    tainted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Deed {
    /// Main moves to a commit that says this, and the stack follows.
    Main(Text),
    /// The stack is carried onto the main it is on.
    Again,
    /// Main takes a copy of the lowest commit, and the stack follows.
    Takes,
    /// As `Main`, the commits above this many on a branch of their own.
    Along(usize, Text),
    /// A commit is amended to say this, and a branch on it follows.
    Amended(usize, Text),
    /// The stack is copied onto a commit that says this.
    Copied(Text),
    /// The person amends the tip to say this: nothing is carried.
    Tip(Text),
    /// The person commits this on top: nothing is carried.
    Top(Text),
}

impl Deed {
    fn all(state: &State, commits: usize) -> Vec<Self> {
        let (texts, height) = (and_a_new_one(&state.texts()), state.stack.len());
        let mut deeds = match state.is_held() {
            true => Vec::new(),
            false => vec![Self::Again],
        };
        if state.stack.first().is_some_and(|one| one.text().is_some()) {
            deeds.push(Self::Takes);
        }
        for text in texts {
            deeds.push(Self::Copied(text));
            deeds.extend((state.stack[height - 1].text() != Some(text)).then_some(Self::Tip(text)));
            deeds.extend((height < commits).then_some(Self::Top(text)));
            if text != state.main {
                deeds.push(Self::Main(text));
                deeds.extend((1..height).map(|below| Self::Along(below, text)));
            }
            let amended = |at: &usize| state.stack[*at].text() != Some(text);
            let below_others = 0..height.saturating_sub(1);
            deeds.extend(
                below_others
                    .filter(amended)
                    .map(|at| Self::Amended(at, text)),
            );
        }
        deeds
    }

    fn place(self) -> &'static str {
        match self {
            Self::Main(_) | Self::Again | Self::Takes => "replay",
            Self::Along(..) | Self::Amended(..) => "dependents",
            Self::Copied(_) => "copy",
            Self::Tip(_) | Self::Top(_) => "by hand",
        }
    }
}

/// Who goes on from a stop once its answer is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Goes {
    Rwv,
    /// `git add`, and git's own `--continue`.
    Git,
    /// `jj new` with the answer in the files, and rwv after it.
    Jj,
}

/// A repository the stacks are made in, and one beside it for git alone.
struct World {
    goes: Goes,
    _root: tempfile::TempDir,
    dir: PathBuf,
    by_git: PathBuf,
    git: gix::Repository,
    /// Whether each commit adds a file as well, and so never comes out empty.
    beside: bool,
    /// How many times a stack was carried here.
    used: Cell<usize>,
    /// How many stacks were made here: jj refuses to write one commit twice.
    made: Cell<usize>,
    /// The start last made here, by its number.
    stood: RefCell<Vec<(usize, Made)>>,
}

struct Made {
    main: CommitId,
    stack: Vec<CommitId>,
}

/// How a stack was carried.
enum Carried {
    To(CommitId),
    /// It stopped at the commit of this name, and no answer is left.
    Asks(u8),
    Refused(String),
}

impl World {
    fn new((beside, goes): (bool, Goes)) -> Self {
        let root = crate::tempdir().unwrap();
        let [dir, by_git] = ["jj", "git"].map(|name| {
            let dir = root.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            git(&dir, &["init", "-q", "-b", "main"]);
            git(&dir, &["config", "advice.detachedHead", "false"]);
            crate::git::LineEndings::Verbatim.pin(&dir);
            dir
        });
        git(&dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
        let objects = dir.join(".git/objects");
        let shared = by_git.join(".git/objects/info/alternates");
        std::fs::write(shared, objects.to_str().unwrap()).unwrap();
        drop(Session::open(&dir).unwrap());
        Self {
            git: gix::open(&dir).unwrap(),
            _root: root,
            dir,
            by_git,
            beside,
            goes,
            used: Cell::new(0),
            made: Cell::new(0),
            stood: RefCell::new(Vec::new()),
        }
    }

    fn tree(&self, text: Text, marks: impl Iterator<Item = u8>) -> gix::ObjectId {
        let blob = |text: String| (Mode::FILE, self.git.write_blob(text).unwrap().detach());
        let mut files = index::Entries::new();
        let said = files_of(text).into_iter();
        files.extend(said.map(|(path, text)| (path, blob(text))));
        for mark in marks.filter(|_| self.beside) {
            files.insert(format!("beside-{mark}"), blob("beside\n".to_owned()));
        }
        index::write_tree(&self.git, &files).unwrap()
    }

    fn commit(&self, tree: gix::ObjectId, parent: Option<&CommitId>, name: &str) -> CommitId {
        self.commit_of(&[tree], parent, name)
    }

    /// A commit of `trees`, in conflict where they are several, as jj writes one.
    fn commit_of(
        &self,
        trees: &[gix::ObjectId],
        parent: Option<&CommitId>,
        name: &str,
    ) -> CommitId {
        let parent = parent.map_or(String::new(), |parent| format!("parent {parent}\n"));
        let time = 1_700_000_000 + self.made.get();
        let who = format!("Ann <ann@example.com> {time} +0000");
        let several: Vec<String> = trees.iter().map(ToString::to_string).collect();
        let conflict = match several.as_slice() {
            [_] => String::new(),
            _ => format!("jj:trees {}\n", several.join(" ")),
        };
        let tree = trees[0];
        let text =
            format!("tree {tree}\n{parent}author {who}\ncommitter {who}\n{conflict}\n{name}\n");
        let made = self.git.write_buf(gix::objs::Kind::Commit, text.as_bytes());
        commit_id(made.unwrap())
    }

    fn marks(state: &State, upto: usize) -> impl Iterator<Item = u8> + '_ {
        state.stack[..upto].iter().map(|one| one.name)
    }

    fn make(&self, state: &State) -> Made {
        self.made.set(self.made.get() + 1);
        let mut made = Made {
            main: self.commit(self.tree(state.main, [].into_iter()), None, "main"),
            stack: Vec::new(),
        };
        for (n, one) in state.stack.iter().enumerate() {
            let tree = |text: &Text| self.tree(*text, Self::marks(state, n + 1));
            let trees: Vec<gix::ObjectId> = one.says.iter().map(tree).collect();
            let below = made.stack.last().unwrap_or(&made.main);
            let commit = self.commit_of(&trees, Some(below), &format!("C{}", one.name));
            made.stack.push(commit);
        }
        made
    }

    /// The commits of `from..to`, the lowest first.
    fn beyond(&self, from: &CommitId, to: &CommitId) -> Vec<CommitId> {
        let mut found = Vec::new();
        let mut at = to.clone();
        while at != *from {
            let commit = self.git.find_commit(oid(&at)).unwrap();
            let below = commit_id(commit.parent_ids().next().expect("a commit below"));
            found.push(std::mem::replace(&mut at, below));
        }
        found.reverse();
        found
    }

    fn text_in(&self, tree: gix::ObjectId) -> Text {
        let tree = self.git.find_tree(tree).unwrap();
        let entry = tree.lookup_entry_by_path("f").unwrap().unwrap();
        let text = entry.object().unwrap();
        let text = std::str::from_utf8(&text.data).unwrap();
        let number = text
            .strip_prefix("text ")
            .and_then(|n| n.trim_end().parse().ok());
        number.unwrap_or_else(|| panic!("{text}"))
    }

    fn says(&self, commit: &CommitId) -> (u8, Vec<Text>) {
        let commit = self.git.find_commit(oid(commit)).unwrap();
        let read = commit.decode().unwrap();
        let name = read
            .message
            .strip_prefix(b"C")
            .expect("a commit of the stack");
        let name = std::str::from_utf8(&name[..1]).unwrap().parse().unwrap();
        let trees = read.extra_headers().find("jj:trees").map(|trees| {
            let trees = std::str::from_utf8(trees).unwrap().split_ascii_whitespace();
            let tree = |hex: &str| gix::ObjectId::from_hex(hex.as_bytes()).unwrap();
            trees.map(tree).collect::<Vec<_>>()
        });
        let trees = trees.unwrap_or_else(|| vec![read.tree()]);
        let mut says: Vec<Text> = trees.into_iter().map(|tree| self.text_in(tree)).collect();
        if says.iter().all(|text| *text == says[0]) {
            says.truncate(1);
        }
        (name, says)
    }

    /// What `carried`, the engine's copies of commits of `was`, says.
    fn read(&self, was: &[One], carried: &[CommitId], answers: &BTreeMap<u8, Text>) -> Vec<One> {
        let said: BTreeMap<u8, Vec<Text>> = carried.iter().map(|id| self.says(id)).collect();
        assert_eq!(said.len(), carried.len(), "a commit was copied twice");
        let now = |one: &One| {
            let answer = answers.get(&one.name).copied();
            Some(One {
                name: one.name,
                says: said.get(&one.name)?.clone(),
                own: answer.unwrap_or(one.own),
                changed: one.changed || answer.is_some(),
            })
        };
        was.iter().filter_map(now).collect()
    }

    fn carry(
        &self,
        tip: &CommitId,
        how: Integration,
        on_a_branch: bool,
        answers: &mut Answers<'_>,
    ) -> Carried {
        self.used.set(self.used.get() + 1);
        let on: &[&str] = match on_a_branch {
            true => &["-B", "topic"],
            false => &["--detach"],
        };
        let args = [&["checkout", "-q", "-f"], on, &[tip.as_str()]].concat();
        git(&self.dir, &args);
        let checkout = JjVcs.open(&self.dir).unwrap();
        let view = checkout.view().unwrap();
        let mut went = match checkout.integrate(&view, how) {
            Ok(went) => went,
            Err(e) => return Carried::Refused(format!("{e:#}")),
        };
        loop {
            let view = match went {
                Integrated::Done { .. } => return Carried::To(id(&self.dir, "HEAD")),
                Integrated::Stopped { view, .. } => view,
                other => panic!("{other:?}"),
            };
            let copies = answers.place == "copy";
            let at = view.stopped.as_ref().and_then(|s| s.at.clone()).unwrap();
            let (name, _) = self.says(&at);
            assert_eq!(view.unresolved_paths(), ["f"]);
            if on_a_branch && !copies {
                assert_eq!(id(&self.dir, "topic"), *tip, "the branch moved at a stop");
            }
            let what = if copies { "cherry-pick" } else { "rebase" };
            let Some(answer) = answers.next(name) else {
                git(&self.dir, &[what, "--quit"]);
                return Carried::Asks(name);
            };
            let answer = format!("text {answer}\n");
            match self.goes {
                Goes::Jj => jj_new(&self.dir, "f", Some(&answer)),
                Goes::Rwv | Goes::Git => {
                    std::fs::write(self.dir.join("f"), &answer).unwrap();
                    git(&self.dir, &["add", "f"]);
                }
            }
            if self.goes == Goes::Git {
                let out = git_out(&self.dir, &[what, "--continue"]);
                let text = String::from_utf8_lossy(&out.stderr);
                if copies && text.contains("is now empty") {
                    git(&self.dir, &[what, "--skip"]);
                }
            }
            let checkout = JjVcs.open(&self.dir).unwrap();
            let view = checkout.view().unwrap();
            went = match self.goes {
                Goes::Git if view.stopped.is_none() => {
                    return Carried::To(id(&self.dir, "HEAD"));
                }
                Goes::Git => Integrated::Stopped {
                    view,
                    effect: Effect::none(),
                    conflicts: Vec::new(),
                    vcs_said: String::new(),
                },
                Goes::Rwv | Goes::Jj => match checkout.resume(&view).unwrap() {
                    Resumed::Integration(went) => went,
                    other => panic!("{other:?}"),
                },
            };
        }
    }

    /// What `commits` say once jj rebased them onto `onto`.
    fn jjs(&self, commits: &[CommitId], onto: &CommitId) -> Vec<Vec<Text>> {
        let repo = jj_workspace(&self.dir).load_at_head().block_on().unwrap();
        let mut tx = repo.start_transaction();
        let repo = tx.repo_mut();
        let ends = [commits.last().unwrap(), onto].map(|id| commit_at(repo, id.as_str()));
        repo.add_heads(&ends).block_on().unwrap();
        let mut onto = engine::jj_id(onto);
        let mut said = Vec::new();
        for id in commits {
            let commit = commit_at(repo, id.as_str());
            let now = rebase_commit(repo, commit, vec![onto]).block_on().unwrap();
            said.push(self.said_in(&now.tree()));
            onto = now.id().clone();
        }
        said
    }

    fn said_in(&self, tree: &MergedTree) -> Vec<Text> {
        let read = |id: &TreeId| self.text_in(gix::ObjectId::from_bytes_or_panic(id.as_bytes()));
        let said: Vec<Text> = tree.tree_ids().iter().map(read).collect();
        match said.iter().all(|text| *text == said[0]) {
            true => said[..1].to_vec(),
            false => said,
        }
    }

    /// The same commits carried by `git rebase`.
    fn gits(
        &self,
        (from, tip, onto): (&CommitId, &CommitId, &CommitId),
        mut answers: Answers<'_>,
    ) -> Result<BTreeMap<u8, Vec<Text>>, u8> {
        let dir = &self.by_git;
        git(dir, &["checkout", "-q", "-f", "--detach", tip.as_str()]);
        let args = ["rebase", "-q", "--reapply-cherry-picks", "--onto"];
        let args = [&args[..], &[onto.as_str(), from.as_str()]].concat();
        let mut out = git_out(dir, &args);
        while !out.status.success() {
            let at = dir.join(".git/REBASE_HEAD");
            assert!(at.exists(), "{out:?}");
            let (name, _) = self.says(&id(dir, "REBASE_HEAD"));
            let Some(answer) = answers.next(name) else {
                git(dir, &["rebase", "--abort"]);
                return Err(name);
            };
            std::fs::write(dir.join("f"), format!("text {answer}\n")).unwrap();
            git(dir, &["add", "f"]);
            out = git_out(dir, &["rebase", "--continue"]);
        }
        let ids = git(dir, &["rev-list", "--reverse", &format!("{onto}..HEAD")]);
        let texts = ids.lines().map(|commit| {
            let subject = git(dir, &["log", "-1", "--format=%s", commit]);
            let text = git(dir, &["show", &format!("{commit}:f")]);
            let text = text.strip_prefix("text ").unwrap().parse().unwrap();
            (subject[1..].parse().unwrap(), vec![text])
        });
        Ok(texts.collect())
    }
}

/// The answers a person gives at the stops of one deed, in turn.
#[derive(Clone)]
struct Answers<'a> {
    place: &'static str,
    left: &'a [Text],
    given: BTreeMap<u8, Text>,
    first_stop: Option<u8>,
}

impl Answers<'_> {
    fn next(&mut self, at: u8) -> Option<Text> {
        self.first_stop.get_or_insert(at);
        let (first, rest) = self.left.split_first()?;
        self.left = rest;
        self.given.insert(at, *first);
        Some(*first)
    }
}

impl Start {
    fn at(state: State) -> Self {
        let path = state.to_string();
        Self {
            state,
            path,
            tainted: false,
        }
    }
}

/// What the deeds of one place came to.
#[derive(Default)]
struct Row {
    deeds: usize,
    carried: usize,
    stops: usize,
    refused: BTreeMap<String, usize>,
    /// Each law broken: how often, how often as the first, and once in full.
    broken: BTreeMap<&'static str, (usize, usize, String)>,
    /// Where git's own rebase came to something else.
    beside_git: (usize, usize, Option<String>),
}

impl Row {
    fn broke(&mut self, law: &'static str, tainted: bool, how: impl FnOnce() -> String) {
        let (all, first, _) = self.broken.entry(law).or_insert_with(|| (0, 0, how()));
        *all += 1;
        *first += usize::from(!tainted);
    }

    fn add(&mut self, other: Self) {
        self.deeds += other.deeds;
        self.carried += other.carried;
        self.stops += other.stops;
        for (why, times) in other.refused {
            *self.refused.entry(why).or_default() += times;
        }
        for (law, (all, first, how)) in other.broken {
            let mine = self.broken.entry(law).or_insert((0, 0, how));
            mine.0 += all;
            mine.1 += first;
        }
        self.beside_git.0 += other.beside_git.0;
        self.beside_git.1 += other.beside_git.1;
        let mine = &mut self.beside_git.2;
        *mine = mine.take().or(other.beside_git.2);
    }
}

type Table = BTreeMap<(&'static str, bool), Row>;

fn replay(from: &CommitId, onto: &CommitId) -> Integration {
    Integration::Replay {
        onto: onto.clone(),
        from: from.clone(),
        derived: DerivedContentPolicy::keep_target_side(),
        key: key(),
    }
}

/// What stands where the person changed the stack by a commit of their own.
fn by_hand(start: &Start, deed: Deed) -> Option<Start> {
    let mut state = start.state.clone();
    let tip = state.stack.last_mut().unwrap();
    match deed {
        Deed::Tip(text) => {
            (tip.says, tip.own, tip.changed) = (vec![text], text, true);
        }
        Deed::Top(text) => {
            let (name, changed) = (tip.name + 1, tip.text() != Some(text));
            state.stack.push(One {
                name,
                says: vec![text],
                own: text,
                changed,
            });
        }
        _ => return None,
    }
    let path = format!("{} >> {deed:?} = {}", start.path, state.plain());
    Some(Start {
        state: state.plain(),
        path,
        tainted: start.tainted,
    })
}

/// Do `deed` with these `answers`: what stands then, or the texts to try as
/// the next answer.
fn play(
    world: &World,
    (start, made): (&Start, &Made),
    deed: Deed,
    given: &[Text],
    with_git: bool,
    row: &mut Row,
) -> Result<Option<Start>, Vec<Text>> {
    if let Some(now) = by_hand(start, deed) {
        return Ok(Some(now));
    }
    let was = &start.state;
    let tip = made.stack.last().unwrap();
    let main_at = |text| world.commit(world.tree(text, [].into_iter()), Some(&made.main), "main");
    let (main, onto) = match deed {
        Deed::Main(text) | Deed::Along(_, text) | Deed::Copied(text) => (text, main_at(text)),
        Deed::Again => (was.main, made.main.clone()),
        Deed::Tip(_) | Deed::Top(_) => unreachable!("done by hand"),
        Deed::Takes => {
            let text = was.stack[0].text().unwrap();
            let tree = world.tree(text, World::marks(was, 1));
            (text, world.commit(tree, Some(&made.main), "main"))
        }
        Deed::Amended(at, text) => {
            let below = at.checked_sub(1).map_or(&made.main, |at| &made.stack[at]);
            let tree = world.tree(text, World::marks(was, at + 1));
            let name = format!("C{}", was.stack[at].name);
            (was.main, world.commit(tree, Some(below), &name))
        }
    };
    let mut answers = Answers {
        place: deed.place(),
        left: given,
        given: BTreeMap::new(),
        first_stop: None,
    };
    let went = match deed {
        Deed::Main(_) | Deed::Again | Deed::Takes => {
            world.carry(tip, replay(&made.main, &onto), true, &mut answers)
        }
        Deed::Along(below, _) => {
            let of = &made.stack[below - 1];
            match world.carry(of, replay(&made.main, &onto), true, &mut answers) {
                Carried::To(now) => world.carry(tip, replay(of, &now), false, &mut answers),
                other => other,
            }
        }
        Deed::Amended(at, _) => {
            world.carry(tip, replay(&made.stack[at], &onto), false, &mut answers)
        }
        Deed::Tip(_) | Deed::Top(_) => unreachable!("done by hand"),
        Deed::Copied(_) => {
            let how = Integration::Copy {
                commits: made.stack.clone(),
                mainline: None,
                conclude: Conclude::ByVcs,
                key: key(),
            };
            world.carry(&onto, how, true, &mut answers)
        }
    };
    let (carried, base) = match deed {
        Deed::Amended(at, _) => (&made.stack[at + 1..], &made.stack[at]),
        _ => (&made.stack[..], &made.main),
    };
    let below = was.stack.len() - carried.len();
    // The commits a carry reads: those carried, and the one below them.
    let over_open = was.stack[below.saturating_sub(1)..]
        .iter()
        .any(|one| one.text().is_none());
    let told = |to: &str| {
        let answers: Vec<String> = given.iter().map(ToString::to_string).collect();
        let answers = match answers.is_empty() {
            true => String::new(),
            false => format!(", answered {}", answers.join(" then ")),
        };
        format!("{} >> {deed:?}{answers} -> {to}", start.path)
    };
    let done = !matches!(went, Carried::Refused(_));
    if with_git && done && !was.is_held() && !matches!(deed, Deed::Copied(_)) {
        let its = Answers {
            left: given,
            given: BTreeMap::new(),
            first_stop: None,
            ..answers
        };
        let gits = world.gits((base, tip, &onto), its);
        let ours = match &went {
            Carried::To(now) => Ok(world
                .beyond(&onto, now)
                .iter()
                .map(|id| world.says(id))
                .collect()),
            Carried::Asks(at) => Err(*at),
            Carried::Refused(why) => panic!("{why}"),
        };
        row.beside_git.0 += 1;
        if gits != ours {
            row.beside_git.1 += 1;
            let differ = || told(&format!("{ours:?}, with git {gits:?}"));
            row.beside_git.2.get_or_insert_with(differ);
        }
    }
    let jjs = given.is_empty().then(|| world.jjs(carried, &onto));
    let now = match went {
        Carried::To(now) => now,
        Carried::Refused(why) => {
            let why = crate::spelled::path_as(&why, &world.dir, "<repo>");
            let why = why
                .split(' ')
                .filter(|word| word.trim_end_matches(':').len() != 12);
            let why = why.collect::<Vec<_>>().join(" ");
            if !over_open {
                row.broke("refused", start.tainted, || told(&why));
            }
            *row.refused.entry(why).or_default() += 1;
            return Ok(None);
        }
        Carried::Asks(at) => {
            row.stops += 1;
            if let Some(jjs) = jjs.filter(|_| !over_open) {
                let names = was.stack[below..].iter();
                let first = names.zip(&jjs).find(|(_, says)| says.len() > 1);
                if first.map(|(one, _)| one.name) != Some(at) {
                    let how = || told(&format!("stops at C{at}, jj comes to {jjs:?}"));
                    row.broke("L2", start.tainted, how);
                }
            }
            if deed == Deed::Again {
                row.broke("L7", start.tainted, || told(&format!("stops at C{at}")));
            }
            let mut texts = was.texts();
            texts.insert(main);
            texts.extend(given);
            if let Deed::Amended(_, text) = deed {
                texts.insert(text);
            }
            return Err(and_a_new_one(&texts));
        }
    };
    row.carried += 1;
    let mut stack = was.stack[..below].to_vec();
    if let Deed::Amended(at, text) = deed {
        stack[at].says = vec![text];
        stack[at].own = text;
        stack[at].changed = true;
    }
    let copies = world.beyond(&onto, &now);
    let copies = world.read(&was.stack[below..], &copies, &answers.given);
    if let Some(jjs) = jjs.filter(|_| !over_open) {
        let mut under = onto_text(&stack, main);
        for (one, says) in was.stack[below..].iter().zip(&jjs) {
            let ours = copies.iter().find(|now| now.name == one.name);
            under = ours.map_or(under, |one| one.says.clone());
            if under != *says {
                let to = State {
                    main,
                    stack: copies.clone(),
                };
                row.broke("L2", start.tainted, || {
                    told(&format!("{to}; jj comes to {jjs:?}"))
                });
                break;
            }
        }
    }
    stack.extend(copies);
    let state = State { main, stack };
    let mut broken: BTreeSet<&'static str> = over_open.then_some("open").into_iter().collect();
    let (mut parent, mut untouched) = (Some(main), true);
    for (n, one) in state.stack.iter().enumerate() {
        untouched = untouched && !one.changed;
        let text = one.text();
        if text.is_some_and(|text| ![Some(one.own), parent, Some(main)].contains(&Some(text))) {
            broken.insert("L1");
        }
        if untouched && text != Some(main) {
            broken.insert("L4");
        }
        if n >= below && text.is_none() {
            broken.insert("open");
        }
        parent = text;
    }
    if deed == Deed::Again && state.stack != was.stack {
        broken.insert("L7");
    }
    let path = told(&state.to_string());
    for law in &broken {
        row.broke(law, start.tainted, || path.clone());
    }
    let tainted = start.tainted || !broken.is_empty();
    let state = state.plain();
    Ok((!state.stack.is_empty()).then_some(Start {
        path: format!("{path} = {state}"),
        state,
        tainted,
    }))
}

fn onto_text(stack: &[One], main: Text) -> Vec<Text> {
    stack.last().map_or(vec![main], |one| one.says.clone())
}

/// `work` done to each of `items` on as many threads as there are processors.
fn at_once<T: Sync, R: Send>(
    items: &[T],
    kind: (bool, Goes),
    work: impl Fn(&World, &T) -> R + Sync,
) -> Vec<R> {
    const USES_OF_A_WORLD: usize = 150;
    let (next, done) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..threads.min(items.len()) {
            scope.spawn(|| {
                let mut world = World::new(kind);
                while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if world.used.get().max(world.made.get()) >= USES_OF_A_WORLD {
                        world = World::new(kind);
                    }
                    let made = work(&world, item);
                    done.lock().unwrap().push(made);
                }
            });
        }
    });
    done.into_inner().unwrap()
}

/// Every stack a `jj` command left with a commit in conflict out of one in
/// `from`, as `jj rebase` does or an edit of a commit below others, and each
/// with one more commit on top, up to `commits`.
fn held_starts(from: Vec<Start>, commits: usize) -> Vec<Start> {
    let mut before = Vec::new();
    for start in from {
        for text in and_a_new_one(&start.state.texts()) {
            let edits = (0..start.state.stack.len()).map(Some).chain([None]);
            before.extend(edits.map(|at| (start.clone(), at, text)));
        }
    }
    let made = at_once(&before, (true, Goes::Rwv), |world, (start, at, text)| {
        let (mut state, made) = (start.state.clone(), world.make(&start.state));
        let marks = World::marks(&state, at.map_or(0, |at| at + 1));
        let onto = world.commit(world.tree(*text, marks), Some(&made.main), "C0");
        let above = match at {
            Some(at) => {
                let edited = &mut state.stack[*at];
                (edited.says, edited.own, edited.changed) = (vec![*text], *text, true);
                at + 1
            }
            None => {
                state.main = *text;
                0
            }
        };
        if above < state.stack.len() {
            let says = world.jjs(&made.stack[above..], &onto);
            for (one, says) in state.stack[above..].iter_mut().zip(says) {
                one.says = says;
            }
        }
        let what = at.map_or("rebased onto".to_owned(), |at| {
            format!("C{} edited to", at + 1)
        });
        let path = format!("{} >> with jj {what} {text} -> {state}", start.path);
        Start {
            state,
            path,
            tainted: false,
        }
    });
    let mut found = Vec::new();
    for start in made.into_iter().filter(|start| start.state.is_held()) {
        let name = Text::try_from(start.state.stack.len() + 1).unwrap();
        if usize::from(name) <= commits {
            for text in and_a_new_one(&start.state.texts()) {
                let mut topped = start.clone();
                topped.state.stack.push(One {
                    name,
                    says: vec![text],
                    own: text,
                    changed: true,
                });
                topped.path = format!("{} >> C{name} {text} on top", start.path);
                found.push(topped);
            }
        }
        found.push(start);
    }
    found
}

fn unseen(seen: &mut BTreeSet<String>, found: impl IntoIterator<Item = Start>) -> Vec<Start> {
    let mut found: Vec<Start> = found.into_iter().collect();
    found.sort_by_key(|start| (start.tainted, start.path.len(), start.path.clone()));
    found.retain(|start| {
        let state = start.state.plain();
        seen.insert(format!("{state} {:?}", state.stack))
    });
    found
}

/// Carry each of `starts`, and what comes of it, `deeds` times over.
fn run(
    starts: Vec<Start>,
    (commits, deeds): (usize, usize),
    kind: (bool, Goes),
    with_git: bool,
    table: &mut Table,
) {
    let mut seen = BTreeSet::new();
    let mut starts = unseen(&mut seen, starts);
    for round in 1..=deeds {
        let began = Instant::now();
        let work: Vec<(usize, Deed)> = starts
            .iter()
            .enumerate()
            .flat_map(|(n, start)| {
                Deed::all(&start.state, commits)
                    .into_iter()
                    .map(move |deed| (n, deed))
            })
            .collect();
        let done = at_once(&work, kind, |world, (n, deed)| {
            let (start, mut came) = (&starts[*n], Vec::new());
            let mut row = Row {
                deeds: 1,
                ..Row::default()
            };
            let mut left = vec![Vec::new()];
            while let Some(answers) = left.pop() {
                let mut stood = world.stood.borrow_mut();
                stood.retain(|(of, _)| of == n && kind.1 != Goes::Jj);
                if stood.is_empty() {
                    stood.push((*n, world.make(&start.state)));
                }
                match play(
                    world,
                    (start, &stood[0].1),
                    *deed,
                    &answers,
                    with_git,
                    &mut row,
                ) {
                    Ok(state) => came.extend(state),
                    Err(texts) => {
                        left.extend(texts.iter().map(|text| [&answers[..], &[*text]].concat()));
                    }
                }
            }
            ((deed.place(), start.state.is_held()), row, came)
        });
        let (began, count) = (began.elapsed(), starts.len());
        let deeds = work.len();
        println!("{kind:?}, deed {round}: {count} states, {deeds} deeds, {began:?}");
        let mut next = Vec::new();
        for (place, row, came) in done {
            table.entry(place).or_default().add(row);
            next.extend(came);
        }
        starts = unseen(&mut seen, next);
    }
    println!("left: {} states not gone on from", starts.len());
}

fn clean_starts(commits: usize) -> Vec<Start> {
    let texts = (1..=commits).flat_map(|height| patterns(height + 1));
    texts.map(|texts| Start::at(State::of(&texts))).collect()
}

/// The commits made after an undone command, carried back below it.
fn undone(starts: &[Start], held: bool, table: &mut Table) {
    let mut work = Vec::new();
    for start in starts {
        let texts = and_a_new_one(&start.state.texts());
        if held == start.state.is_held() {
            work.extend(texts.iter().map(|to| (start, vec![*to])));
        }
        for one in texts.iter().filter(|_| held) {
            for base in texts.iter().filter(|base| *base != one) {
                let other = texts.iter().filter(|other| ![one, base].contains(other));
                work.extend(other.map(|other| (start, vec![*one, *base, *other])));
            }
        }
    }
    let done = at_once(&work, (true, Goes::Rwv), |world, (start, to)| {
        let mut row = Row {
            deeds: 1,
            ..Row::default()
        };
        let made = world.make(&start.state);
        let back = match to.as_slice() {
            [text] => world.commit(world.tree(*text, [].into_iter()), None, "back"),
            several => {
                let trees: Vec<_> = several
                    .iter()
                    .map(|t| world.tree(*t, [].into_iter()))
                    .collect();
                world.commit_of(&trees, None, "back")
            }
        };
        let session = Session::open(&world.dir).unwrap();
        let went = revert::carried(&session, "topic", &back, &made.stack);
        drop(session);
        let held = start.state.is_held() || to.len() > 1;
        let jjs = world.jjs(&made.stack, &back);
        let told = |now: &str| format!("{} >> undone to {to:?} -> {now}", start.path);
        match went {
            Err(_) => {
                *row.refused
                    .entry("the undo overlaps".to_owned())
                    .or_default() += 1;
                if !held && jjs.iter().all(|says| says.len() == 1) {
                    row.broke("L2", false, || told("refused, and jj asks nothing"));
                }
            }
            Ok(trees) => {
                row.carried += 1;
                let says: Vec<Vec<Text>> = trees.iter().map(|tree| world.said_in(tree)).collect();
                let mut parent = (to.len() == 1).then(|| to[0]);
                for (one, says) in start.state.stack.iter().zip(&says) {
                    let text = (says.len() == 1).then(|| says[0]);
                    if text.is_some_and(|t| t != one.own && Some(t) != parent) {
                        row.broke("L1", false, || told(&format!("{says:?}")));
                    }
                    if text.is_none() {
                        row.broke("open", false, || told(&format!("{says:?}")));
                    }
                    parent = text;
                }
                if !held && says != jjs {
                    row.broke("L2", false, || told(&format!("{says:?}, jj {jjs:?}")));
                }
            }
        }
        (held, row)
    });
    for (held, row) in done {
        table.entry(("undo", held)).or_default().add(row);
    }
}

/// What a commit may say that two branches, or edits, come of: one text, or a
/// conflict of three.
const BELOW: [&[Text]; 2] = [&[1], &[2, 0, 1]];

/// Two branches over one commit, each with every text, merged.
fn merged(table: &mut Table) {
    let mut work = Vec::new();
    for below in BELOW {
        for ours in 0..4 {
            work.extend((0..4).map(|theirs| (below, ours, theirs)));
        }
    }
    let done = at_once(&work, (true, Goes::Rwv), |world, (below, ours, theirs)| {
        let held = below.len() > 1;
        let mut row = Row {
            deeds: 1,
            ..Row::default()
        };
        let tree = |text: &Text, mark: u8| world.tree(*text, [mark].into_iter());
        world.made.set(world.made.get() + 1);
        let main = world.commit(tree(&2, 0), None, "main");
        let trees: Vec<_> = below.iter().map(|text| tree(text, 0)).collect();
        let base = world.commit_of(&trees, Some(&main), "C1");
        let sides = [(ours, 1), (theirs, 2)]
            .map(|(text, mark)| world.commit(tree(text, mark), Some(&base), "a side"));
        world.used.set(world.used.get() + 1);
        git(
            &world.dir,
            &["checkout", "-q", "-f", "-B", "topic", sides[0].as_str()],
        );
        let checkout = JjVcs.open(&world.dir).unwrap();
        let went = checkout.integrate(
            &checkout.view().unwrap(),
            Integration::Merge {
                with: sides[1].clone(),
                order: MergeOrder::HeadFirst,
                message: "C3\n".to_owned(),
                notes: Vec::new(),
                derived: DerivedContentPolicy::vcs_default(),
                conclude: Conclude::ByVcs,
                key: key(),
            },
        );
        let told = |to: &str| format!("over {below:?}, {ours} and {theirs} -> {to}");
        let differ = !held && ours != theirs && ![ours, theirs].contains(&&below[0]);
        match went {
            Err(why) => {
                *row.refused
                    .entry("the base is open".to_owned())
                    .or_default() += 1;
                assert_eq!(
                    id(&world.dir, "HEAD"),
                    sides[0],
                    "a refusal moved the branch"
                );
                if !held {
                    row.broke("refused", false, || told(&why.to_string()));
                }
            }
            Ok(Integrated::Stopped { .. }) => {
                row.stops += 1;
                git(&world.dir, &["merge", "--quit"]);
                if !differ {
                    row.broke("L2", false, || told("stops"));
                }
            }
            Ok(_) => {
                row.carried += 1;
                let (_, says) = world.says(&id(&world.dir, "HEAD"));
                if held {
                    row.broke("open", false, || told(&format!("{says:?}")));
                }
                if ![vec![*ours], vec![*theirs]].contains(&says) {
                    row.broke("L1", false, || told(&format!("{says:?}")));
                }
                if differ {
                    row.broke("L2", false, || told(&format!("{says:?}, and asks nothing")));
                }
            }
        }
        (held, row)
    });
    for (held, row) in done {
        table.entry(("merge", held)).or_default().add(row);
    }
}

/// An edit on a commit, not committed, whose branch a `jj` command run in
/// another checkout moved on.
fn edited(table: &mut Table) {
    const ON: [&[Text]; 4] = [&[1], &[2, 0, 1], &[GONE, 0, 1], &[FOLDER, 0, 1]];
    const TO: [&[Text]; 7] = [&[0], &[1], &[2], &[3], &[GONE], &[2, 0, 1], &[GONE, 0, 1]];
    let mut work = Vec::new();
    for below in ON {
        for edit in (0..4).map(Edit::Says).chain([Edit::Within]) {
            work.extend(TO.map(|to| (below, edit, to)));
        }
    }
    let done = at_once(&work, (true, Goes::Rwv), |world, (below, edit, to)| {
        let held = below.len() > 1 || to.len() > 1;
        let mut row = Row {
            deeds: 1,
            ..Row::default()
        };
        let tree = |text: &Text| world.tree(*text, [].into_iter());
        world.made.set(world.made.get() + 1);
        world.used.set(world.used.get() + 1);
        let main = world.commit(tree(&2), None, "main");
        let trees: Vec<_> = below.iter().map(tree).collect();
        let on = world.commit_of(&trees, Some(&main), "C1");
        let trees: Vec<_> = to.iter().map(tree).collect();
        let next = world.commit_of(&trees, Some(&on), "C2");
        let side = world
            .dir
            .with_file_name(format!("side-{}", world.made.get()));
        git(
            &world.dir,
            &["checkout", "-q", "-f", "--detach", main.as_str()],
        );
        let name = format!("side-{}", world.made.get());
        let at = side.to_str().unwrap();
        git(
            &world.dir,
            &["worktree", "add", "-q", "-b", &name, at, on.as_str()],
        );
        drop(Session::open(&side).unwrap());
        edit.make(&side);
        let text = standing(&side);
        jj(&world.dir, |repo| {
            let next = commit_at(repo, next.as_str());
            repo.add_heads(std::slice::from_ref(&next))
                .block_on()
                .unwrap();
            let next = RefTarget::normal(next.id().clone());
            repo.set_local_bookmark_target(RefName::new(&name), next);
        });
        let went = Session::open(&side).map(drop);
        let stands = standing(&side);
        let told = |now: &str| format!("on {below:?}, edited: {edit:?}, moved to {to:?} -> {now}");
        // Of a commit in conflict git reads and writes the first side.
        let is_edit = text != files_of(below[0]);
        let is_gone_too = *edit == Edit::Within && to[0] == GONE;
        let overlaps = is_edit && text != files_of(to[0]) && to[0] != below[0] && !is_gone_too;
        match went {
            Err(why) => {
                *row.refused.entry("the edit stands".to_owned()).or_default() += 1;
                if to.len() == 1 && (!is_edit || (!held && !overlaps)) {
                    row.broke("refused", false, || told(&why.to_string()));
                }
            }
            Ok(()) => {
                row.carried += 1;
                if held && is_edit {
                    row.broke("open", false, || told(&format!("{stands:?}")));
                }
                if overlaps {
                    row.broke("L2", false, || told("asks nothing"));
                }
            }
        }
        let kept = match is_edit || to.len() > 1 {
            true => stands == text,
            false => stands == files_of(to[0]),
        };
        if !kept {
            row.broke("L1", false, || told(&format!("{stands:?}")));
        }
        (held, row)
    });
    for (held, row) in done {
        table.entry(("edits", held)).or_default().add(row);
    }
}

/// Every conflict of three texts, and every text alone.
fn ends() -> (Vec<Vec<Text>>, Vec<Vec<Text>>) {
    let mut open = Vec::new();
    for n in 0..27 {
        let of = [n / 9, n / 3 % 3, n % 3];
        if of[0] != of[1] && of[1] != of[2] && of[0] != of[2] {
            open.push(of.to_vec());
        }
    }
    (open, (0..4).map(|text| vec![text]).collect())
}

/// A commit in conflict merged with another, on either side, or one copied
/// onto it: refused, whatever each says.
fn joined(table: &mut Table) {
    let (open, settled) = ends();
    let mut work = Vec::new();
    for held in &open {
        for one in &settled {
            work.push(("merge", held, one, None));
            work.push(("merge", one, held, None));
            work.extend(settled.iter().map(|own| ("copy", held, own, Some(one))));
        }
    }
    let done = at_once(
        &work,
        (true, Goes::Rwv),
        |world, (by, ours, theirs, below)| {
            let mut row = Row {
                deeds: 1,
                ..Row::default()
            };
            world.made.set(world.made.get() + 1);
            world.used.set(world.used.get() + 1);
            let commit = |says: &[Text], mark: u8, on: Option<&CommitId>| {
                let tree = |text: &Text| world.tree(*text, [mark].into_iter());
                let trees: Vec<_> = says.iter().map(tree).collect();
                world.commit_of(&trees, on, "C1")
            };
            let base = commit(below.map_or(&[0], |below| below.as_slice()), 0, None);
            let (ours, brought) = (commit(ours, 1, Some(&base)), commit(theirs, 2, Some(&base)));
            git(
                &world.dir,
                &["checkout", "-q", "-f", "-B", "topic", ours.as_str()],
            );
            let how = match *by {
                "merge" => Integration::Merge {
                    with: brought,
                    order: MergeOrder::HeadFirst,
                    message: "C3\n".to_owned(),
                    notes: Vec::new(),
                    derived: DerivedContentPolicy::vcs_default(),
                    conclude: Conclude::ByVcs,
                    key: key(),
                },
                _ => Integration::Copy {
                    commits: vec![brought],
                    mainline: None,
                    conclude: Conclude::ByVcs,
                    key: key(),
                },
            };
            let checkout = JjVcs.open(&world.dir).unwrap();
            let went = checkout.integrate(&checkout.view().unwrap(), how);
            let stays = id(&world.dir, "HEAD") == ours
                && checkout.view().unwrap().stopped.is_none()
                && git(&world.dir, &["status", "--porcelain"]).is_empty();
            match went {
                Err(why) if stays && why.to_string().contains(" in conflict in f") => {
                    *row.refused.entry("a side is open".to_owned()).or_default() += 1;
                }
                went => row.broke("open", false, || {
                    format!("{by} of {theirs:?}, from {below:?}, onto one in conflict: {went:?}")
                }),
            }
            (*by, row)
        },
    );
    for (by, row) in done {
        table.entry((by, true)).or_default().add(row);
    }
}

/// An edit, and whether git ignores what stands there.
type Edited = (Edit, bool);

/// The checkout of `world` goes one way of [`brought`] between two commits.
fn bring_an_edit(world: &World, (by, [from, to], edit): &(&str, [&Vec<Text>; 2], Edited)) -> Row {
    let (edit, is_ignored) = *edit;
    let mut row = Row {
        deeds: 1,
        ..Row::default()
    };
    world.made.set(world.made.get() + 1);
    world.used.set(world.used.get() + 1);
    let commit = |says: &[Text]| {
        let tree = |text: &Text| world.tree(*text, [0].into_iter());
        let trees: Vec<_> = says.iter().map(tree).collect();
        world.commit_of(&trees, None, "C1")
    };
    let ends = [from, to].map(|says| commit(says));
    git(
        &world.dir,
        &["checkout", "-q", "-f", "--detach", ends[0].as_str()],
    );
    git(&world.dir, &["clean", "-q", "-ffdx", "-e", ".jj"]);
    drop(Session::open(&world.dir).unwrap());
    let ignored = if is_ignored { "/f\n" } else { "" };
    std::fs::write(world.dir.join(".git/info/exclude"), ignored).unwrap();
    let read = |dir: &Path| std::fs::read_to_string(dir.join("beside-0")).unwrap();
    let made = Rc::new(RefCell::new((standing(&world.dir), read(&world.dir))));
    let (note, dir) = (Rc::clone(&made), world.dir.clone());
    let make = move || {
        edit.make(&dir);
        note.replace((standing(&dir), read(&dir)));
    };
    match *by {
        "late" => write_tests::meanwhile("store-read", move || {
            make();
            Ok(())
        }),
        _ => {
            make();
            drop(make);
        }
    }
    let checkout = JjVcs.open(&world.dir).unwrap();
    let went: Result<(), String> = match *by {
        "switch" | "late" => {
            let to = BringTo::Detach {
                at: ends[1].clone(),
                departure: Departure::granted(),
            };
            let plan = checkout.plan_bring(&checkout.view().unwrap(), to);
            let went = plan.and_then(|plan| checkout.bring(plan, None));
            went.map(drop).map_err(|e| e.to_string())
        }
        _ => {
            let undo = Change::Checkout {
                repo: "r".to_owned(),
                checkout: revert::checkout_name(&world.dir).unwrap(),
                dir: None,
                branch: None,
                old: Some(ends[0].to_string()),
                new: Some(ends[1].to_string()),
            };
            let store = JjVcs.open_store(&world.dir).unwrap();
            let undo = revert::Undo {
                of: "e1",
                changes: &[undo],
                unfinished: false,
                apart: &[],
                own: &[],
                published: revert::Published::Moves,
                upstream: &[],
            };
            let went = revert::revert(&*store, "e2", undo);
            went.map(drop).map_err(|e| format!("{e:?}"))
        }
    };
    assert_eq!(
        Rc::strong_count(&made),
        1,
        "{by}, on {from:?}, {edit:?}, to {to:?}: the edit was made, {went:?}"
    );
    let (text, beside) = made.take();
    let stands = standing(&world.dir);
    let at = id(&world.dir, "HEAD");
    let told = |now: &str| {
        let how = if is_ignored { "ignored" } else { "" };
        format!("{by}: on {from:?}, {edit:?} {how}, to {to:?} -> {now}, {stands:?}")
    };
    // Of a commit in conflict git reads and writes the first side.
    let meets = text != files_of(from[0]);
    match went {
        Err(why) => {
            *row.refused.entry("the edit stands".to_owned()).or_default() += 1;
            if !meets && *by != "late" {
                row.broke("refused", false, || told(&why));
            }
            if (&stands, read(&world.dir)) != (&text, beside) || at != ends[0] {
                row.broke("L1", false, || told(&why));
            }
        }
        Ok(()) => {
            row.carried += 1;
            let written = match to.as_slice() {
                [text] => stands == files_of(*text),
                _ => stands
                    .get("f")
                    .is_some_and(|f| f.starts_with("<<<<<<<") || f.starts_with("Conflict:")),
            };
            if meets {
                row.broke("open", false, || told("went"));
            }
            if !written || at != ends[1] || read(&world.dir) != beside {
                row.broke("L1", false, || told("went"));
            }
        }
    }
    row
}

/// An edit brought by a switch, or an undo, onto a commit in conflict or off
/// it. One of the file in conflict, or of what stands in its place, is refused
/// and stands, whether git tracks it, does not know it or ignores it; one of
/// another file goes along, and so does a checkout nobody edited. `Late` is a
/// switch with the edit made once the files are read. Of all the ways, one in
/// `every` is tried.
fn brought(table: &mut Table, every: usize) {
    let (mut open, mut settled) = ends();
    for third in [GONE, FOLDER] {
        let of = |text: &Text| if *text == 2 { third } else { *text };
        let more = open[..6].iter().map(|texts| texts.iter().map(of).collect());
        let more: Vec<Vec<Text>> = more.collect();
        open.extend(more);
        settled.push(vec![third]);
    }
    let some = [0, 6, 12].map(|n| open[n].clone());
    let edits = [Edit::Says(0), Edit::Says(1), Edit::Says(3), Edit::Within];
    let ignored = edits[2..].iter().map(|edit| (*edit, true));
    let known = edits.iter().chain(&[Edit::Removed, Edit::Beside]);
    let edits: Vec<_> = known.map(|edit| (*edit, false)).chain(ignored).collect();
    let mut work = Vec::new();
    for held in &open {
        let others = settled.iter().chain(&some).filter(|other| *other != held);
        for ends in others.flat_map(|other| [[held, other], [other, held]]) {
            for edit in &edits {
                work.extend(["switch", "undo", "late"].map(|by| (by, ends, *edit)));
            }
        }
    }
    let work: Vec<_> = work.into_iter().step_by(every).collect();
    let done = at_once(&work, (true, Goes::Rwv), bring_an_edit);
    for row in done {
        table.entry(("edits brought", true)).or_default().add(row);
    }
}

/// Git has no file at `f` where the checkout stands, and jj has it in conflict.
/// Whatever comes there once the files are read stays.
#[test]
fn what_comes_to_a_path_in_conflict_after_the_files_are_read_stays() {
    let (open, mut settled) = ends();
    settled.push(vec![GONE]);
    let of = |text: &Text| if *text == 2 { GONE } else { *text };
    let open: Vec<Vec<Text>> = open.iter().map(|t| t.iter().map(of).collect()).collect();
    let open = open.iter().filter(|texts| texts[0] == GONE);
    let mut work = Vec::new();
    for (from, to) in open.flat_map(|from| settled.iter().map(move |to| (from, to))) {
        for edit in [Edit::Says(0), Edit::Says(1), Edit::Says(3), Edit::Within] {
            work.extend([false, true].map(|ignored| ("late", [from, to], (edit, ignored))));
        }
    }
    let mut table = Row::default();
    for row in at_once(&work, (true, Goes::Rwv), bring_an_edit) {
        table.add(row);
    }
    assert!(!work.is_empty());
    assert!(table.broken.is_empty(), "{:#?}", table.broken);
}

fn shown(table: &Table) {
    for ((place, held), row) in table {
        let from = if *held {
            "holds an open commit"
        } else {
            "no conflict"
        };
        println!(
            "{place}, {from}: {} deeds, {} carried, {} stops",
            row.deeds, row.carried, row.stops
        );
        for (why, times) in &row.refused {
            println!("    refused {times}: {why}");
        }
        for (law, (all, first, how)) in &row.broken {
            println!("    {law} broken {all}, {first} as the first: {how}");
        }
        let (asked, differ, how) = &row.beside_git;
        if *asked > 0 {
            println!("    beside git: {asked} asked, {differ} differ: {how:?}");
        }
    }
}

fn red(table: &Table) -> Vec<&'static str> {
    let red = table.iter().filter(|(_, row)| !row.broken.is_empty());
    red.map(|((place, _), _)| *place).collect()
}

/// Carry, once, every stack of up to `commits` with a commit in conflict in it.
fn carry_held(commits: usize, table: &mut Table) {
    let held = held_starts(clean_starts(commits), commits);
    let all = [clean_starts(commits), held.clone()].concat();
    undone(&all, true, table);
    run(held, (commits, 1), (true, Goes::Rwv), false, table);
}

#[test]
fn no_commit_is_carried_to_a_text_nobody_gave_it() {
    let asked = std::env::var("RWV_CARRIED").unwrap_or("2,2,clean".to_owned());
    let words: Vec<&str> = asked.split(',').collect();
    let [commits, deeds, from] = words.as_slice() else {
        panic!("RWV_CARRIED=<commits>,<deeds>,<clean or held>");
    };
    let (commits, deeds) = (commits.parse().unwrap(), deeds.parse().unwrap());
    let by_hand = std::env::var_os("RWV_CARRIED").is_some();
    let plain = (true, Goes::Rwv);
    let mut table = Table::new();
    let starts = clean_starts(commits);
    if *from == "held" {
        carry_held(commits, &mut table);
    } else {
        undone(&starts, false, &mut table);
        run(starts.clone(), (commits, deeds), plain, by_hand, &mut table);
        for goes in [Goes::Git, Goes::Jj].into_iter().filter(|_| by_hand) {
            run(
                starts.clone(),
                (commits, 1),
                (true, goes),
                false,
                &mut table,
            );
        }
        let mut each_changes = starts;
        each_changes.retain(|start| start.state.stack.iter().all(|one| one.changed));
        run(
            each_changes,
            (commits, 1),
            (false, Goes::Rwv),
            false,
            &mut table,
        );
    }
    if by_hand {
        merged(&mut table);
        joined(&mut table);
        edited(&mut table);
        brought(&mut table, 1);
    }
    shown(&table);
    assert_eq!(red(&table), [""; 0], "a law is broken there");
}

#[test]
fn a_stack_with_a_commit_in_conflict_is_carried_right_or_refused() {
    let mut table = Table::new();
    carry_held(2, &mut table);
    merged(&mut table);
    joined(&mut table);
    edited(&mut table);
    brought(&mut table, 11);
    shown(&table);
    assert_eq!(red(&table), [""; 0], "a law is broken there");
    let places = [
        "copy",
        "dependents",
        "edits",
        "edits brought",
        "merge",
        "replay",
        "undo",
    ];
    for place in places {
        let refused = &table[&(place, true)].refused;
        assert!(!refused.is_empty(), "{place} refused none");
    }
}

#[test]
fn commits_above_a_settled_one_are_carried_with_one_in_conflict_below_it() {
    let mut table = Table::new();
    let from = vec![Start::at(State::of(&[0, 1, 2, 0]))];
    let held = held_starts(from, 3);
    run(held, (3, 1), (true, Goes::Rwv), false, &mut table);
    shown(&table);
    assert_eq!(red(&table), [""; 0], "a law is broken there");
    let row = &table[&("dependents", true)];
    assert!(row.carried > 0 && !row.refused.is_empty());
}

#[test]
fn a_criss_cross_with_a_commit_in_conflict_among_its_bases_is_refused() {
    let world = World::new((true, Goes::Rwv));
    let tree = |text| world.tree(text, [].into_iter());
    let main = world.commit(tree(2), None, "main");
    let open = world.commit_of(&[2, 0, 1].map(tree), Some(&main), "C1");
    let beside = world.commit(tree(2), Some(&main), "C2");
    let [ours, theirs] = [(1, [&open, &beside]), (3, [&beside, &open])].map(|(text, parents)| {
        let [one, other] = parents.map(CommitId::as_str);
        let tree = tree(text).to_string();
        let args = ["commit-tree", "-p", one, "-p", other, "-m", "C3", &tree];
        CommitId::parse(&git(&world.dir, &args)).unwrap()
    });
    let mut bases = reach::merge_bases(&world.git, &ours, &theirs).unwrap();
    bases.sort();
    let mut two = vec![open.clone(), beside];
    two.sort();
    assert_eq!(bases, two);
    let session = Session::open(&world.dir).unwrap();
    let derived = DerivedContentPolicy::vcs_default();
    let refused = super::merged_tree(&session, &ours, &theirs, &derived);
    let refused = format!("{:#}", refused.map(drop).unwrap_err());
    let holds = format!("jj holds {} in conflict in f", open.short());
    assert!(refused.contains(&holds), "{refused}");
}
