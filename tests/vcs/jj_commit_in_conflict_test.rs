//! A stack `jj` left with a commit in conflict, and a commit above it that
//! holds the answer. Carried over it, the answer comes out as an older text:
//! each verb that carries refuses before anything moves, and the command it
//! prints, typed, keeps what every commit says.

use crate::common::jj_command::{colocate, commit_at, jj, jj_with_edits, jj_workspace, rebase};
use crate::common::{self, cli, git_in, under};
use jj_lib::merged_tree_builder::MergedTreeBuilder;
use jj_lib::op_store::RefTarget;
use jj_lib::ref_name::RefName;
use jj_lib::repo::Repo as _;
use jj_lib::repo_path::RepoPathBuf;
use pollster::FutureExt as _;
use std::path::{Path, PathBuf};
use std::process::Output;

const APP: &str = "github/acme/app";
const SEAT: &str = "proj--seat";

struct Weave {
    held: common::PushWorkspace,
    seat: PathBuf,
}

/// Commit `text` as `file` in the checkout at `dir`.
fn commit(dir: &Path, file: &str, text: &str, message: &str) -> String {
    std::fs::write(dir.join(file), format!("{text}\n")).unwrap();
    git_in(dir, &["add", file]);
    git_in(dir, &["commit", "-q", "-m", message]);
    git_in(dir, &["rev-parse", "HEAD"])
}

impl Weave {
    fn new(history: &str) -> Self {
        Self::with(history, "f")
    }

    /// A member whose first commit has `g`, `f` and `file`.
    fn with(history: &str, file: &str) -> Self {
        let held = common::build_workspace_with("proj", &[(APP, "owned")], Some(history));
        let home = held.workspace.join(APP);
        std::fs::write(home.join("g"), "old\n").unwrap();
        std::fs::write(home.join("f"), "old\n").unwrap();
        git_in(&home, &["add", "g", "f"]);
        std::fs::create_dir_all(home.join(file).parent().unwrap()).unwrap();
        commit(&home, file, "old", "base");
        if !home.join(".jj").exists() {
            colocate(&home);
        }
        let weave = Self {
            seat: under(held.workspace.parent().unwrap(), ".workweaves/proj--seat"),
            held,
        };
        weave.pin();
        weave.at_home(&["workweave", "create", "--project", "proj", "seat"]);
        weave
    }

    fn home(&self) -> PathBuf {
        self.held.workspace.join(APP)
    }

    fn at_home(&self, args: &[&str]) {
        cli::succeed(args, &self.held.workspace);
    }

    fn pin(&self) {
        self.at_home(&["lock", "--commit"]);
    }

    /// Main holds `text` in `file`.
    fn main_says(&self, file: &str, text: &str) {
        commit(&self.home(), file, text, "main moves");
        self.pin();
    }

    /// `text` in a commit of its own on top of `branch`, as `jj new` and an
    /// edit make one.
    fn answered(&self, branch: &str, text: &str) {
        self.answered_on(branch, branch, text);
    }

    /// [`Self::answered`], on `below`, with `branch` set to it.
    fn answered_on(&self, below: &str, branch: &str, text: &str) {
        self.settled(below, branch, "f", Some(text));
    }

    /// [`Self::answered_on`], for `file`, which is gone where it says nothing.
    fn settled(&self, below: &str, branch: &str, file: &str, text: Option<&str>) {
        let blob = text.map(|text| {
            std::fs::write(self.home().join("../answer"), format!("{text}\n")).unwrap();
            git_in(self.home(), &["hash-object", "-w", "../answer"])
        });
        let tip = git_in(self.home(), &["rev-parse", below]);
        jj(&self.home(), |repo| {
            let parent = commit_at(repo, &tip);
            let says = blob.map(|blob| jj_lib::backend::TreeValue::File {
                id: jj_lib::backend::FileId::try_from_hex(&blob).unwrap(),
                executable: false,
                copy_id: jj_lib::backend::CopyId::placeholder(),
            });
            let mut tree = MergedTreeBuilder::new(parent.tree());
            tree.set_or_remove(path(file), says);
            let tree = tree.write_tree().block_on().unwrap();
            let made = repo.new_commit(vec![parent.id().clone()], tree);
            let made = made.set_description("the answer\n").write();
            let made = RefTarget::normal(made.block_on().unwrap().id().clone());
            repo.set_local_bookmark_target(RefName::new(branch), made);
        });
    }

    /// The seat's first commit in conflict in `f`, one above it that never
    /// touched `f`, and one that says `answer`.
    fn in_conflict(history: &str, answer: &str) -> Self {
        let weave = Self::new(history);
        let app = weave.seat.join(APP);
        let first = commit(&app, "f", "mine", "first");
        commit(&app, "beside", "beside", "beside");
        weave.main_says("f", "theirs");
        rebase_all(&weave.home(), &first, "main");
        weave.answered(SEAT, answer);
        weave
    }

    /// What each commit of `branch` beyond main says in `f`, the lowest first.
    fn says(&self, branch: &str) -> Vec<(String, String)> {
        let range = format!("main..{branch}");
        let commits = git_in(self.home(), &["rev-list", "--reverse", &range]);
        let one = |id: &str| {
            let held = git_in(self.home(), &["cat-file", "commit", id]);
            let says = match held.contains("\njj:trees ") {
                true => "in conflict".to_owned(),
                false => git_in(self.home(), &["show", &format!("{id}:f")]),
            };
            let name = git_in(self.home(), &["log", "-1", "--format=%s", id]);
            (name, says)
        };
        commits.lines().map(one).collect()
    }

    /// Every branch of the member and of the project, where the seat's project
    /// stands, and what stands of an operation in either workspace.
    fn stands(&self) -> Vec<String> {
        let refs = |dir: &Path| git_in(dir, &["for-each-ref", "refs/heads", "refs/rwv/pre-op"]);
        let mut found = vec![
            refs(&self.home()),
            refs(&self.held.workspace.join("projects/proj")),
            git_in(
                self.seat.join("projects/proj"),
                &["rev-parse", "--symbolic-full-name", "HEAD"],
            ),
        ];
        for root in [&self.held.workspace, &self.seat] {
            for entry in std::fs::read_dir(root).unwrap() {
                let name = entry.unwrap().file_name().into_string().unwrap();
                found.push(name);
            }
        }
        found[3..].sort();
        found
    }

    /// Run `args` at `dir`, which refuses and moves nothing, and type the
    /// command it prints; again while it refuses for a commit in conflict.
    fn settle_by(&self, dir: &Path, args: &[&str]) -> (usize, Output) {
        for typed in 0..5 {
            let before = self.stands();
            let out = cli::run(args, dir);
            let said = cli::describe(&out);
            let Some(command) = command_in(&said) else {
                return (typed, out);
            };
            assert_eq!(out.status.code(), Some(1), "{said}");
            assert!(said.contains(" in conflict in f."), "{said}");
            assert_eq!(self.stands(), before, "{said}");
            restore(&self.home(), command);
        }
        panic!("it goes on refusing");
    }
}

/// The `jj restore` a refusal prints.
fn command_in(said: &str) -> Option<&str> {
    let mut quoted = said.split('`');
    quoted.find(|part| part.starts_with("jj ") && part.contains(" restore "))
}

fn path(path: &str) -> RepoPathBuf {
    RepoPathBuf::from_internal_string(path).unwrap()
}

/// `jj rebase -s <commit> -d <onto>`, run in the checkout at `dir`.
fn rebase_all(dir: &Path, commit: &str, onto: &str) {
    let onto = git_in(dir, &["rev-parse", onto]);
    rebase(dir, commit, &onto);
}

/// `command`, a `jj restore --from <id> --into <id> --restore-descendants
/// root:f`, run in the checkout at `dir`.
fn restore(dir: &Path, command: &str) {
    let words: Vec<&str> = command.split(' ').collect();
    let ["jj", "restore", "--from", from, "--into", into, "--restore-descendants", "root:f"] =
        words.as_slice()
    else {
        panic!("{command}");
    };
    let [from, into] = [from, into].map(|id| git_in(dir, &["rev-parse", id]));
    jj(dir, |repo| {
        let file = path("f");
        let from = commit_at(repo, &from).tree();
        let says = from.path_value(&file).block_on().unwrap();
        let into = commit_at(repo, &into);
        let mut tree = MergedTreeBuilder::new(into.tree());
        tree.set_or_remove_merge(file, says).unwrap();
        let tree = tree.write_tree().block_on().unwrap();
        let now = repo.rewrite_commit(&into).block_on().set_tree(tree);
        now.write().block_on().unwrap();
        repo.reparent_descendants().block_on().unwrap();
    });
}

fn said(says: &[(&str, &str)]) -> Vec<(String, String)> {
    let one = |(name, says): &(&str, &str)| ((*name).to_owned(), (*says).to_owned());
    says.iter().map(one).collect()
}

#[test]
fn a_sync_refuses_and_goes_once_what_it_prints_is_typed() {
    let weave = Weave::in_conflict("linear", "both");
    let held = said(&[
        ("first", "in conflict"),
        ("beside", "in conflict"),
        ("the answer", "both"),
    ]);
    assert_eq!(weave.says(SEAT), held);
    weave.main_says("elsewhere", "elsewhere");

    let (typed, out) = weave.settle_by(&weave.seat, &["sync"]);

    assert_eq!(typed, 2);
    assert!(out.status.success(), "{}", cli::describe(&out));
    let changing_something = ["first", "beside"].map(|name| (name, "both"));
    assert_eq!(weave.says(SEAT), said(&changing_something));
    let home = git_in(weave.home(), &["rev-parse", "main"]);
    let base = git_in(weave.home(), &["merge-base", "main", SEAT]);
    assert_eq!(base, home);
}

#[test]
fn a_landing_refuses_before_main_or_either_workspace_moves() {
    for main_moves in [true, false] {
        let weave = Weave::in_conflict("linear", "both");
        if main_moves {
            weave.main_says("f", "theirs again");
        }

        let (typed, out) = weave.settle_by(&weave.seat, &["land"]);

        assert_eq!(typed, 2);
        let landed = git_in(weave.home(), &["show", "main:f"]);
        let shown = cli::describe(&out);
        match main_moves {
            true => {
                assert_eq!(out.status.code(), Some(1), "{shown}");
                assert!(shown.contains("rwv land --continue"), "{shown}");
                assert_eq!(landed, "theirs again", "{shown}");
            }
            false => {
                assert!(out.status.success(), "{shown}");
                assert_eq!(landed, "both", "{shown}");
            }
        }
    }
}

#[test]
fn a_cherry_pick_refuses_to_copy_commits_off_one_in_conflict() {
    let weave = Weave::in_conflict("linear", "both");
    cli::succeed(&["lock", "--commit"], &weave.seat);
    let project = weave.seat.join("projects/proj");
    let picked = git_in(project, &["rev-parse", "HEAD"]);
    weave.main_says("f", "theirs again");
    weave.at_home(&["workweave", "create", "--project", "proj", "other"]);
    let other = under(weave.seat.parent().unwrap(), "proj--other");
    let before = weave.stands();

    let out = cli::run(&["cherry-pick", &picked], &other);

    let shown = cli::describe(&out);
    assert_eq!(out.status.code(), Some(1), "{shown}");
    assert_eq!(weave.stands(), before, "{shown}");
    let command = shown
        .split('`')
        .find(|part| part.starts_with("jj restore "));
    restore(&weave.home(), command.expect(&shown));
    let then = format!("rwv cherry-pick {picked} --except {APP}");
    assert!(shown.contains(&then), "{shown}");

    commit(&other.join(APP), "f", "both", "copied by hand");
    cli::succeed(&["cherry-pick", &picked, "--except", APP], &other);
    let lock = std::fs::read_to_string(other.join("projects/proj/rwv.lock")).unwrap();
    assert!(lock.contains(&git_in(other.join(APP), &["rev-parse", "HEAD"])));
}

#[test]
fn a_dependent_with_a_commit_in_conflict_is_left_and_named_and_the_others_go() {
    let weave = Weave::new("linear");
    let app = weave.seat.join(APP);
    let own = commit(&app, "own", "own", "own");
    cli::succeed(&["lock", "--commit"], &weave.seat);
    let mut below = String::new();
    for (name, file, text) in [("proj--easy", "e", "e"), ("proj--hard", "f", "mine")] {
        cli::succeed(&["branch", "create", name], &weave.seat);
        below = commit(&app, file, text, name);
        cli::succeed(&["switch", SEAT], &weave.seat);
    }
    let between = commit(&app, "f", "theirs", "between");
    git_in(&app, &["reset", "-q", "--keep", &own]);
    rebase_all(&weave.home(), &below, &between);
    weave.answered("proj--hard", "both");
    let hard = git_in(weave.home(), &["rev-parse", "proj--hard"]);
    weave.main_says("elsewhere", "elsewhere");

    let out = cli::succeed(&["sync"], &weave.seat);

    let shown = cli::describe(&out);
    assert!(shown.contains("carried 'proj--easy' along"), "{shown}");
    assert!(
        shown.contains("'proj--hard' is not carried along: "),
        "{shown}"
    );
    assert_eq!(git_in(weave.home(), &["rev-parse", "proj--hard"]), hard);
    let command = shown
        .split('`')
        .find(|part| part.starts_with("jj restore "));
    restore(&weave.home(), command.expect(&shown));
    let open = "workweave create hard --branch proj--hard";
    assert!(shown.contains(&format!("rwv {open}")), "{shown}");
    cli::succeed(&open.split(' ').collect::<Vec<_>>(), &weave.seat);
    let there = under(weave.seat.parent().unwrap(), "proj--hard");
    cli::succeed(&["sync"], &there);
    let says = weave.says("proj--hard");
    let both = ("proj--hard".to_owned(), "both".to_owned());
    assert!(says.contains(&both), "{says:?}");
    assert_eq!(says.last().unwrap().1, "both", "{says:?}");
}

#[test]
fn a_merge_carries_no_commit_and_undo_gives_back_the_tip_that_stands_on_one() {
    let weave = Weave::in_conflict("merge", "both");
    cli::succeed(&["lock", "--commit"], &weave.seat);
    let tip = git_in(weave.home(), &["rev-parse", SEAT]);
    let says = weave.says(SEAT);
    weave.main_says("elsewhere", "elsewhere");

    cli::succeed(&["sync"], &weave.seat);

    let app = weave.seat.join(APP);
    assert_eq!(git_in(&app, &["rev-parse", "HEAD^1"]), tip);
    assert_eq!(git_in(&app, &["show", "HEAD:f"]), "both");
    cli::succeed(&["undo"], &weave.seat);
    assert_eq!(git_in(&app, &["rev-parse", "HEAD"]), tip);
    assert_eq!(weave.says(SEAT), says);
    assert_eq!(common::read_normalized(app.join("f")), "both\n");
}

/// Two workweaves of one branch each over one commit in conflict, `one` and
/// `two` what a commit of theirs above it says.
fn answered_apart(history: &str) -> (Weave, PathBuf) {
    let weave = Weave::new(history);
    let first = commit(&weave.seat.join(APP), "f", "mine", "first");
    weave.main_says("f", "theirs");
    rebase_all(&weave.home(), &first, "main");
    weave.answered(SEAT, "one");
    at_its_branch(&weave.seat);
    let create = ["workweave", "create", "--project", "proj", "two"];
    cli::succeed(&create, &weave.seat);
    let two = under(weave.seat.parent().unwrap(), "proj--two");
    weave.answered_on(&format!("{SEAT}~1"), "proj--two", "two");
    (weave, two)
}

/// Bring the checkouts of the workweave at `root` to their branches, and pin
/// the member there, as rwv's own messages say.
fn at_its_branch(root: &Path) {
    cli::succeed(&["update"], root);
    let tip = git_in(root.join(APP), &["rev-parse", "HEAD"]);
    cli::succeed(&["member", "pin", APP, &tip, "--commit"], root);
}

#[test]
fn two_answers_to_one_commit_in_conflict_are_not_merged_from_it() {
    for history in ["merge", "linear"] {
        let (weave, two) = answered_apart(history);
        at_its_branch(&two);
        if history == "linear" {
            let app = two.join(APP);
            git_in(&app, &["switch", "-q", "-c", "topic"]);
            commit(&app, "topic", "topic", "topic");
            git_in(&app, &["switch", "-q", "proj--two"]);
            git_in(&app, &["merge", "-q", "--no-ff", "-m", "merge", "topic"]);
            cli::succeed(&["lock", "--commit"], &two);
        }
        let before = weave.stands();

        let out = cli::run(&["sync"], &two);

        let shown = cli::describe(&out);
        assert_eq!(out.status.code(), Some(1), "{history}: {shown}");
        assert_eq!(weave.stands(), before, "{history}: {shown}");
        assert!(!two.join(".rwv-op").exists(), "{history}: {shown}");
        assert!(
            shown.contains("the merge then takes that"),
            "{history}: {shown}"
        );
        restore(&weave.home(), command_in(&shown).expect(&shown));
        for root in [&weave.seat, &two] {
            at_its_branch(root);
        }
        cli::succeed(&["sync"], &two);
        let says = git_in(two.join(APP), &["show", "HEAD:f"]);
        assert_eq!(says, "one", "{history}");
    }
}

#[test]
fn a_commit_git_made_over_one_in_conflict_is_not_said_to_settle_it() {
    let weave = Weave::new("linear");
    let app = weave.seat.join(APP);
    let first = commit(&app, "f", "mine", "first");
    weave.main_says("f", "theirs");
    rebase_all(&weave.home(), &first, "main");
    git_in(&app, &["switch", "-q", SEAT]);
    let beside = commit(&app, "beside", "beside", "beside");
    weave.main_says("elsewhere", "elsewhere");

    let out = cli::run(&["sync"], &weave.seat);

    let shown = cli::describe(&out);
    assert_eq!(out.status.code(), Some(1), "{shown}");
    let unsure = format!(
        "{} above it has no conflict there, which may",
        &beside[..12]
    );
    assert!(shown.contains(&unsure), "{shown}");
    let from = format!("jj restore --from {} ", &beside[..12]);
    assert!(
        command_in(&shown).expect(&shown).starts_with(&from),
        "{shown}"
    );
    let unquoted = shown.replace(['\'', '"'], "");
    let there = format!("`jj -R {} restore --from @ ", app.display());
    assert!(common::says(&unquoted, &there), "{shown}");
    assert!(shown.contains("git shows one side of it there"), "{shown}");

    let says = commit(&app, "f", "mine", "an answer with git");
    let shown = cli::describe(&cli::run(&["sync"], &weave.seat));
    let settles = format!("{} above it settles that", &says[..12]);
    assert!(shown.contains(&settles), "{shown}");
}

/// The seat on its branch by git, whose tip is in conflict in `f`, where git
/// shows `theirs`.
fn at_a_tip_in_conflict() -> Weave {
    at_a_tip_in_conflict_in("linear")
}

fn at_a_tip_in_conflict_in(history: &str) -> Weave {
    let weave = Weave::new(history);
    let app = weave.seat.join(APP);
    let first = commit(&app, "f", "mine", "first");
    weave.main_says("f", "theirs");
    rebase_all(&weave.home(), &first, "main");
    git_in(&app, &["switch", "-q", SEAT]);
    weave
}

#[test]
fn a_commit_that_takes_the_other_sides_away_is_not_said_to_settle_it() {
    let weave = at_a_tip_in_conflict();
    let app = weave.seat.join(APP);
    let folders = git_in(&app, &["ls-tree", "--name-only", "HEAD"]);
    let folders = folders
        .lines()
        .filter(|name| name.starts_with(".jjconflict") || name.starts_with("JJ-CONFLICT"));
    let folders: Vec<&str> = folders.collect();
    assert!(folders.len() > 3, "{folders:?}");
    git_in(&app, &[&["rm", "-r", "-q"][..], &folders].concat());
    git_in(&app, &["commit", "-q", "-m", "tidied"]);
    weave.main_says("elsewhere", "elsewhere");

    let shown = cli::describe(&cli::run(&["sync"], &weave.seat));

    assert!(!shown.contains("settles that"), "{shown}");
    assert!(shown.contains("If what it says is right"), "{shown}");
    assert!(shown.contains(". If not, edit that in "), "{shown}");
}

#[test]
fn a_checkout_nobody_edited_leaves_a_commit_in_conflict() {
    for looked_at_before in [false, true] {
        let weave = at_a_tip_in_conflict();
        let app = weave.seat.join(APP);
        if looked_at_before {
            at_its_branch(&weave.seat);
        }
        weave.answered(SEAT, "both");

        cli::succeed(&["update"], &weave.seat);

        assert_eq!(common::read_normalized(app.join("f")), "both\n");
        assert_eq!(git_in(&app, &["status", "--porcelain"]), "");
        assert_eq!(git_in(&app, &["symbolic-ref", "--short", "HEAD"]), SEAT);
    }
}

#[test]
fn a_fast_forward_off_a_commit_in_conflict_brings_the_files_along() {
    let weave = at_a_tip_in_conflict();
    let app = weave.seat.join(APP);
    at_its_branch(&weave.seat);
    let home = weave.home();
    git_in(&home, &["switch", "-q", "--detach"]);
    weave.answered_on(SEAT, "main", "both");
    git_in(&home, &["switch", "-q", "main"]);
    weave.pin();

    let open = git_in(&app, &["rev-parse", "HEAD"]);

    cli::succeed(&["sync"], &weave.seat);

    assert_eq!(common::read_normalized(app.join("f")), "both\n");
    assert_eq!(git_in(&app, &["status", "--porcelain"]), "");
    cli::succeed(&["undo"], &weave.seat);
    assert_eq!(git_in(&app, &["rev-parse", "HEAD"]), open);
    let shown = common::read_normalized(app.join("f"));
    assert!(shown.contains("<<<<<<<"), "{shown}");
}

/// A filter that changes every line of `f`, a marker too, on its way to disk.
#[test]
fn a_file_a_filter_writes_leaves_a_commit_in_conflict_and_comes_back() {
    let weave = at_a_tip_in_conflict();
    let app = weave.seat.join(APP);
    for (key, runs) in [("clean", "sed s/^X//"), ("smudge", "sed s/^/X/")] {
        git_in(&app, &["config", &format!("filter.x.{key}"), runs]);
    }
    let common = git_in(&app, &["rev-parse", "--git-common-dir"]);
    std::fs::write(app.join(common).join("info/attributes"), "f filter=x\n").unwrap();
    std::fs::remove_file(app.join("f")).unwrap();
    git_in(&app, &["restore", "f"]);
    at_its_branch(&weave.seat);
    let says = |text: &str| {
        let f = common::read_normalized(app.join("f"));
        assert!(f.starts_with(text), "{f}");
    };
    let away: &[&str] = &["switch", "--detach", "main"];
    cli::succeed(away, &weave.seat);

    for leaves in [away, &["undo"]] {
        cli::succeed(&["switch", SEAT], &weave.seat);
        says("X<<<<<<<");
        cli::succeed(leaves, &weave.seat);
        says("Xtheirs\n");
    }

    cli::succeed(&["switch", SEAT], &weave.seat);
    let shown = common::read_normalized(app.join("f"));
    std::fs::write(app.join("f"), format!("{shown}Xmine\n")).unwrap();
    let out = cli::run(away, &weave.seat);
    assert_eq!(out.status.code(), Some(1), "{}", cli::describe(&out));
    let on = git_in(
        weave.seat.join("projects/proj"),
        &["branch", "--show-current"],
    );
    assert_eq!(on, SEAT, "{}", cli::describe(&out));
    says(&format!("{shown}Xmine\n"));
}

#[test]
fn a_checkout_goes_off_a_commit_in_conflict_and_back() {
    let weave = at_a_tip_in_conflict();
    let app = weave.seat.join(APP);
    at_its_branch(&weave.seat);

    cli::succeed(&["switch", "--detach", "main"], &weave.seat);
    assert_eq!(common::read_normalized(app.join("f")), "theirs\n");
    assert_eq!(git_in(&app, &["status", "--porcelain"]), "");
    cli::succeed(&["switch", SEAT], &weave.seat);
    assert_eq!(git_in(&app, &["symbolic-ref", "--short", "HEAD"]), SEAT);
    let shows_the_conflict = || {
        let shown = common::read_normalized(app.join("f"));
        assert!(shown.contains("<<<<<<<"), "{shown}");
    };
    shows_the_conflict();

    cli::succeed(&["switch", "--detach", "main"], &weave.seat);
    assert_eq!(common::read_normalized(app.join("f")), "theirs\n");
    cli::succeed(&["undo"], &weave.seat);
    shows_the_conflict();
    let shown = common::read_normalized(app.join("f"));
    std::fs::write(app.join("f"), shown.replace("theirs", "my answer")).unwrap();
    let out = cli::run(&["switch", "--detach", "main"], &weave.seat);
    assert_eq!(out.status.code(), Some(1), "{}", cli::describe(&out));
    let stays = common::read_normalized(app.join("f"));
    assert!(stays.contains("my answer"), "{stays}");
}

/// The files stand on the commit in conflict, and the branch elsewhere.
#[test]
fn what_stands_at_a_path_in_conflict_stays_when_git_moved_the_branch_off_the_commit() {
    let ways: [&[&str]; 3] = [
        &["update"],
        &["doctor", "--fix"],
        &["switch", "--detach", "main"],
    ];
    for (way, loose) in ways.iter().flat_map(|way| LOOSE.map(|loose| (way, loose))) {
        let weave = at_a_tip_where_git_has_no_file(loose.2);
        let app = weave.seat.join(APP);
        weave.settled(SEAT, "ahead", "f", None);
        let moved = format!("refs/heads/{SEAT}");
        git_in(weave.home(), &["update-ref", &moved, "ahead"]);
        make_loose(&app, loose);

        let out = cli::run(way, &weave.seat);

        let shown = format!("{way:?}, {loose:?}: {}", cli::describe(&out));
        let stands = common::read_normalized(app.join(loose.0));
        assert_eq!(stands, "an hour of work\n", "{shown}");
        if way[0] == "switch" {
            assert_eq!(out.status.code(), Some(1), "{shown}");
            let says = format!("git does not track {}, and jj holds f in conflict", loose.0);
            assert!(shown.contains(&says), "{shown}");
        }
    }
}

/// The seat's answer to a commit in conflict amended after `two` was made on
/// it, with a commit of its own.
fn an_amended_answer(history: &str) -> (Weave, PathBuf) {
    let weave = at_a_tip_in_conflict_in(history);
    weave.answered(SEAT, "one");
    at_its_branch(&weave.seat);
    let create = ["workweave", "create", "--project", "proj", "two"];
    cli::succeed(&create, &weave.seat);
    let two = under(weave.seat.parent().unwrap(), "proj--two");
    commit(&two.join(APP), "own", "own", "own");
    cli::succeed(&["lock", "--commit"], &two);
    let app = weave.seat.join(APP);
    std::fs::write(app.join("f"), "amended\n").unwrap();
    git_in(&app, &["commit", "-q", "--all", "--amend", "-m", "amended"]);
    at_its_branch(&weave.seat);
    (weave, two)
}

#[test]
fn commits_carried_off_an_amended_answer_are_not_asked_for_the_commit_below_it() {
    let (_weave, two) = an_amended_answer("linear");

    cli::succeed(&["sync"], &two);

    let app = two.join(APP);
    assert_eq!(git_in(&app, &["show", "HEAD:f"]), "amended");
    assert_eq!(git_in(&app, &["show", "HEAD:own"]), "own");
}

#[test]
fn a_landing_off_an_amended_answer_says_that_it_was_rewritten_and_no_more() {
    for history in ["linear", "merge"] {
        let (weave, two) = an_amended_answer(history);
        let before = weave.stands();

        let out = cli::run(&["land"], &two);

        let shown = cli::describe(&out);
        assert_eq!(out.status.code(), Some(1), "{history}: {shown}");
        assert!(shown.contains("pin off lineage"), "{history}: {shown}");
        assert!(shown.contains("rwv sync"), "{history}: {shown}");
        assert!(!shown.contains("in conflict"), "{history}: {shown}");
        assert_eq!(weave.stands(), before, "{history}: {shown}");
    }
}

#[test]
fn a_landing_of_one_of_two_answers_to_a_commit_in_conflict_is_refused() {
    for history in ["linear", "merge"] {
        let (weave, two) = answered_apart(history);
        at_its_branch(&two);
        let before = weave.stands();

        let out = cli::run(&["land"], &two);

        let shown = cli::describe(&out);
        assert_eq!(out.status.code(), Some(1), "{history}: {shown}");
        assert!(shown.contains(" in conflict in f. "), "{history}: {shown}");
        assert!(command_in(&shown).is_some(), "{history}: {shown}");
        assert_eq!(weave.stands(), before, "{history}: {shown}");
        assert!(!two.join(".rwv-op").exists(), "{history}: {shown}");
    }
}

#[test]
fn a_commit_in_conflict_that_comes_in_is_refused_before_a_workspace_is_parked() {
    let weave = Weave::new("linear");
    commit(&weave.seat.join(APP), "own", "own", "own");
    cli::succeed(&["lock", "--commit"], &weave.seat);
    let home = weave.home();
    let first = commit(&home, "f", "mine", "first");
    let theirs = git_in(
        &home,
        &["commit-tree", "-p", "HEAD~1", "-m", "theirs", "HEAD^{tree}"],
    );
    git_in(&home, &["branch", "theirs", &theirs]);
    git_in(&home, &["switch", "-q", "theirs"]);
    let theirs = commit(&home, "f", "theirs", "theirs");
    rebase(&home, &first, &theirs);
    weave.answered("main", "both");
    git_in(&home, &["switch", "-q", "main"]);
    weave.pin();

    let (typed, out) = weave.settle_by(&weave.seat, &["sync"]);

    assert_eq!(typed, 1);
    assert!(out.status.success(), "{}", cli::describe(&out));
    let says = git_in(weave.seat.join(APP), &["show", "HEAD:f"]);
    assert_eq!(says, "both");
}

#[test]
fn no_command_is_printed_for_a_commit_in_conflict_a_remote_has() {
    let weave = Weave::in_conflict("linear", "both");
    let open = git_in(weave.home(), &["rev-parse", &format!("{SEAT}~2")]);
    let published = "refs/remotes/origin/topic";
    git_in(weave.home(), &["update-ref", published, &open]);
    weave.main_says("elsewhere", "elsewhere");

    let out = cli::run(&["sync"], &weave.seat);

    let shown = cli::describe(&out);
    assert_eq!(out.status.code(), Some(1), "{shown}");
    assert!(shown.contains("and origin/topic has it"), "{shown}");
    assert_eq!(command_in(&shown), None, "{shown}");
}

#[test]
fn an_answer_not_committed_stays_in_the_file_when_jj_moves_the_branch() {
    for args in [&["update"][..], &["lock", "--commit"], &["status"]] {
        let weave = Weave::new("linear");
        let app = weave.seat.join(APP);
        let first = commit(&app, "f", "mine", "first");
        weave.main_says("f", "theirs");
        rebase_all(&weave.home(), &first, "main");
        git_in(&app, &["switch", "-q", SEAT]);
        let open = git_in(&app, &["rev-parse", "HEAD"]);
        std::fs::write(app.join("f"), "mine\n").unwrap();
        weave.answered(SEAT, "theirs");

        let out = cli::run(args, &weave.seat);

        let shown = cli::describe(&out);
        let kept = common::read_normalized(app.join("f"));
        assert_eq!(kept, "mine\n", "{shown}");
        if args != ["status"] {
            assert_eq!(out.status.code(), Some(1), "{shown}");
            let on = format!(
                "they were made on {}, which jj holds in conflict",
                &open[..12]
            );
            assert!(shown.contains(&on), "{shown}");
        }
    }
}

/// Say `text` in `f` of the checkout a refusal names, and type the two commands
/// it prints there.
fn settle_there(shown: &str, text: &str) {
    let mut quoted = shown.split('`');
    let command = quoted.find(|part| part.starts_with("jj -R ") && part.contains(" restore "));
    let command = command.expect(shown);
    let words: Vec<&str> = command.split(' ').collect();
    let ["jj", "-R", dir, "restore", "--from", "@", "--into", into, "--restore-descendants", "root:f"] =
        words.as_slice()
    else {
        panic!("{command}");
    };
    let dir = Path::new(dir.trim_matches(['\'', '"']));
    std::fs::write(dir.join("f"), format!("{text}\n")).unwrap();
    let into = git_in(dir, &["rev-parse", into]);
    let name = jj_workspace(dir).workspace_name().to_owned();
    jj_with_edits(dir, |repo| {
        let at = repo.view().get_wc_commit_id(&name).unwrap().clone();
        let at = repo.store().get_commit(&at).unwrap();
        let says = at.tree().path_value(&path("f")).block_on().unwrap();
        let into = commit_at(repo, &into);
        let mut tree = MergedTreeBuilder::new(into.tree());
        tree.set_or_remove_merge(path("f"), says).unwrap();
        let tree = tree.write_tree().block_on().unwrap();
        let now = repo.rewrite_commit(&into).block_on().set_tree(tree);
        now.write().block_on().unwrap();
        repo.reparent_descendants().block_on().unwrap();
    });
    let tidied = "root-glob:.jjconflict-*/** root:JJ-CONFLICT-README` takes away";
    let unquoted = shown.replace(['\'', '"'], "");
    assert!(unquoted.contains(tidied), "{shown}");
    jj_with_edits(dir, |repo| {
        let at = repo.view().get_wc_commit_id(&name).unwrap().clone();
        let at = repo.store().get_commit(&at).unwrap();
        let below = at.parent_tree(repo.index()).block_on().unwrap();
        let now = repo.rewrite_commit(&at).block_on().set_tree(below);
        now.write().block_on().unwrap();
    });
}

#[test]
fn nothing_is_picked_or_merged_onto_a_tip_in_conflict_until_it_is_settled() {
    for history in ["linear", "merge"] {
        let weave = at_a_tip_in_conflict_in(history);
        let app = weave.seat.join(APP);
        at_its_branch(&weave.seat);
        weave.main_says("elsewhere", "elsewhere");
        let create = ["workweave", "create", "--project", "proj", "other"];
        weave.at_home(&create);
        let other = under(weave.seat.parent().unwrap(), "proj--other");
        commit(&other.join(APP), "own", "own", "own");
        cli::succeed(&["lock", "--commit"], &other);
        let picked = git_in(other.join("projects/proj"), &["rev-parse", "HEAD"]);
        let args = match history {
            "linear" => vec!["cherry-pick", &picked],
            _ => vec!["sync"],
        };
        let before = weave.stands();

        let shown = cli::describe(&cli::run(&args, &weave.seat));

        assert!(shown.contains(" in conflict in f. "), "{shown}");
        let there = format!("edit that in {} until", app.display());
        assert!(common::says(&shown, &there), "{shown}");
        assert_eq!(weave.stands(), before, "{shown}");
        settle_there(&shown, "both");
        at_its_branch(&weave.seat);
        cli::succeed(&args, &weave.seat);
        let brought = match history {
            "linear" => "own",
            _ => "elsewhere",
        };
        for (file, says) in [("f", "both"), (brought, brought)] {
            let held = git_in(&app, &["show", &format!("HEAD:{file}")]);
            assert_eq!(held, says, "{history}");
        }
    }
}

/// The seat at main, off its branch, whose tip is in conflict in `f`, with an
/// edit of `file`; and what brings it there again.
fn edited_away_from_a_tip_in_conflict(file: &str, text: &str) -> (Weave, [Vec<&'static str>; 2]) {
    let weave = at_a_tip_in_conflict();
    at_its_branch(&weave.seat);
    cli::succeed(&["switch", "--detach", "main"], &weave.seat);
    let app = weave.seat.join(APP);
    std::fs::write(app.join(file), format!("{text}\n")).unwrap();
    (weave, [vec!["undo"], vec!["switch", SEAT]])
}

#[test]
fn an_edit_is_not_brought_onto_a_commit_that_holds_its_file_in_conflict() {
    for (text, by) in [("old", 0), ("old", 1), ("mine", 0), ("a new one", 1)] {
        let (weave, onto) = edited_away_from_a_tip_in_conflict("f", text);
        let app = weave.seat.join(APP);
        let before = weave.stands();

        let out = cli::run(&onto[by], &weave.seat);

        let shown = cli::describe(&out);
        assert_eq!(out.status.code(), Some(1), "{shown}");
        assert_eq!(common::read_normalized(app.join("f")), format!("{text}\n"));
        assert_eq!(weave.stands(), before, "{shown}");
        let on = git_in(&app, &["rev-parse", "HEAD"]);
        assert_eq!(on, git_in(&app, &["rev-parse", "main"]), "{shown}");
        assert!(shown.contains("stash push"), "{shown}");
        assert_eq!(shown.contains("app: edits dirty"), by == 1, "{shown}");
        git_in(&app, &["stash", "push"]);
        cli::succeed(&onto[by], &weave.seat);
        assert_eq!(git_in(&app, &["rev-parse", "stash:f"]), {
            let held = app.join("../held");
            std::fs::write(&held, format!("{text}\n")).unwrap();
            git_in(&app, &["hash-object", "../held"])
        });
    }
}

#[test]
fn an_edit_of_another_file_goes_onto_a_commit_in_conflict_and_off_it() {
    for by in [0, 1] {
        let (weave, onto) = edited_away_from_a_tip_in_conflict("g", "mine");
        let app = weave.seat.join(APP);

        cli::succeed(&onto[by], &weave.seat);

        assert_eq!(common::read_normalized(app.join("g")), "mine\n");
        let shown = common::read_normalized(app.join("f"));
        assert!(shown.contains("<<<<<<<"), "{shown}");
        if by == 1 {
            cli::succeed(&["undo"], &weave.seat);
            assert_eq!(common::read_normalized(app.join("g")), "mine\n");
            assert_eq!(common::read_normalized(app.join("f")), "theirs\n");
        }
    }
}

/// The seat on its branch, whose tip says something in `f` and is in conflict:
/// main took `f` away or made a folder of it, and git shows that.
fn at_a_tip_where_git_has_no_file(is_folder: bool) -> Weave {
    at_a_tip_where_git_has_not("f", is_folder)
}

fn at_a_tip_where_git_has_not(file: &str, is_folder: bool) -> Weave {
    let weave = Weave::with("linear", file);
    let first = commit(&weave.seat.join(APP), file, "mine", "first");
    let home = weave.home();
    git_in(&home, &["rm", "-q", file]);
    if is_folder {
        std::fs::create_dir(home.join("f")).unwrap();
        std::fs::write(home.join("f/a"), "theirs\n").unwrap();
        git_in(&home, &["add", "f"]);
    }
    git_in(&home, &["commit", "-q", "-m", "main moves"]);
    weave.pin();
    rebase_all(&home, &first, "main");
    git_in(weave.seat.join(APP), &["switch", "-q", SEAT]);
    at_its_branch(&weave.seat);
    weave
}

/// What a person makes at the path of `f` that git does not track there.
const LOOSE: [(&str, bool, bool); 5] = [
    ("f", false, false),
    ("f", true, false),
    ("f/new", false, false),
    ("f/new", true, false),
    ("f/new", false, true),
];

fn make_loose(app: &Path, (file, is_ignored, _): (&str, bool, bool)) {
    if is_ignored {
        let common = git_in(app, &["rev-parse", "--git-common-dir"]);
        std::fs::write(app.join(common).join("info/exclude"), "f\n").unwrap();
    }
    std::fs::create_dir_all(app.join(file).parent().unwrap()).unwrap();
    std::fs::write(app.join(file), "an hour of work\n").unwrap();
}

/// The refusal in `out` left `file` and the checkout as they were. Its command,
/// typed, sets the file aside.
fn set_aside_as_told(app: &Path, file: &str, at: &str, out: &Output) {
    let shown = cli::describe(out);
    assert_eq!(out.status.code(), Some(1), "{shown}");
    let stands = common::read_normalized(app.join(file));
    assert_eq!(stands, "an hour of work\n", "{shown}");
    assert_eq!(git_in(app, &["rev-parse", "HEAD"]), at, "{shown}");
    let says = format!("git does not track {file}, and jj holds f in conflict");
    assert!(shown.contains(&says), "{shown}");
    assert!(
        shown.contains(&format!("stash push --all -- {file}`")),
        "{shown}"
    );
    git_in(app, &["stash", "push", "--all", "--", file]);
    assert!(!app.join(file).exists(), "{shown}");
}

#[test]
fn a_file_git_does_not_track_at_a_path_in_conflict_is_not_left_with_the_commit() {
    for loose in LOOSE {
        let weave = at_a_tip_where_git_has_no_file(loose.2);
        let app = weave.seat.join(APP);
        make_loose(&app, loose);
        let at = git_in(&app, &["rev-parse", "HEAD"]);
        let before = weave.stands();
        let away = ["switch", "--detach", "main"];

        let out = cli::run(&away, &weave.seat);

        assert_eq!(weave.stands(), before);
        set_aside_as_told(&app, loose.0, &at, &out);
        cli::succeed(&away, &weave.seat);
        git_in(&app, &["stash", "pop"]);
        let stands = common::read_normalized(app.join(loose.0));
        assert_eq!(stands, "an hour of work\n");
    }
}

#[test]
fn a_file_git_does_not_track_stays_where_the_commit_brought_is_in_conflict_there() {
    for (n, loose) in LOOSE.into_iter().enumerate() {
        let weave = at_a_tip_where_git_has_no_file(loose.2);
        let app = weave.seat.join(APP);
        cli::succeed(&["switch", "--detach", "main"], &weave.seat);
        make_loose(&app, loose);
        let at = git_in(&app, &["rev-parse", "HEAD"]);
        let before = weave.stands();
        let onto: &[&str] = match n % 2 {
            0 => &["undo"],
            _ => &["switch", SEAT],
        };

        let out = cli::run(onto, &weave.seat);

        assert_eq!(weave.stands(), before);
        set_aside_as_told(&app, loose.0, &at, &out);
        cli::succeed(onto, &weave.seat);
    }
}

#[test]
fn a_file_git_does_not_track_stays_when_jj_or_a_sync_moves_the_commit_in_conflict() {
    for (loose, by) in LOOSE
        .into_iter()
        .zip(["update", "sync"].into_iter().cycle())
    {
        let weave = at_a_tip_where_git_has_no_file(loose.2);
        let app = weave.seat.join(APP);
        make_loose(&app, loose);
        let branch = if by == "sync" { "main" } else { SEAT };
        weave.answered_on(SEAT, branch, "theirs");
        if by == "sync" {
            weave.at_home(&["update"]);
            weave.pin();
        }

        let out = cli::run(&[by], &weave.seat);

        let shown = cli::describe(&out);
        assert_eq!(out.status.code(), Some(1), "{by}: {shown}");
        let stands = common::read_normalized(app.join(loose.0));
        assert_eq!(stands, "an hour of work\n", "{by}: {shown}");
        assert!(shown.contains(loose.0), "{by}: {shown}");
    }
}

/// Something a person has at a path in conflict: the path, what it is made as,
/// and how.
type Kind = (&'static str, &'static str, fn(&Path));

fn write_in(at: &Path) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, "an hour of work\n").unwrap();
}

fn write_nothing(at: &Path) {
    std::fs::write(at, "").unwrap();
}

const KINDS: [Kind; 5] = [
    ("f", "f", write_nothing),
    ("f", "F", write_in),
    ("notes/a", "Notes/a", write_in),
    ("notes/a", "notes", write_in),
    ("caf\u{e9}", "cafe\u{301}", write_in),
];

#[cfg(unix)]
const KINDS_ON_UNIX: [Kind; 3] = [
    ("f", "f", |at| {
        std::os::unix::fs::symlink("an hour of work", at).unwrap();
    }),
    ("notes/a", "notes", |at| {
        std::fs::create_dir(at.with_file_name("elsewhere")).unwrap();
        std::fs::write(at.with_file_name("elsewhere/a"), "an hour of work\n").unwrap();
        std::os::unix::fs::symlink("elsewhere", at).unwrap();
    }),
    ("f", "f", |at| {
        let made = common::cleared_env::command("mkfifo").arg(at).status();
        assert!(made.unwrap().success());
    }),
];

fn kinds() -> Vec<Kind> {
    #[cfg(unix)]
    return [&KINDS[..], &KINDS_ON_UNIX[..]].concat();
    #[cfg(not(unix))]
    KINDS.to_vec()
}

/// What stands at `at`, whatever it is, without opening what is no file.
fn look(at: &Path) -> String {
    let meta = at.symlink_metadata().unwrap();
    match meta.is_file() {
        true => common::read_normalized(at),
        false if meta.is_symlink() => format!("-> {}", std::fs::read_link(at).unwrap().display()),
        false => format!("{:?}", meta.file_type()),
    }
}

/// `args` at `dir` leaves what stands at `made`: it refuses and names that,
/// where the file system has it at `open`, and goes elsewhere.
fn leaves_what_stands(dir: &Path, args: &[&str], app: &Path, (open, made): (&str, &str)) {
    let (at, before) = (app.join(made), look(&app.join(made)));
    let is_there = app.join(open).symlink_metadata().is_ok() || made == "notes";
    let head = git_in(app, &["rev-parse", "HEAD"]);

    let out = cli::run(args, dir);

    let shown = format!("{open} {made} {args:?}: {}", cli::describe(&out));
    assert_eq!(look(&at), before, "{shown}");
    assert_eq!(
        out.status.code(),
        Some(if is_there { 1 } else { 0 }),
        "{shown}"
    );
    if is_there {
        assert_eq!(git_in(app, &["rev-parse", "HEAD"]), head, "{shown}");
        assert!(shown.contains(&format!("{made}, and jj holds")), "{shown}");
        assert!(
            shown.contains(app.file_name().unwrap().to_str().unwrap()),
            "{shown}"
        );
    }
}

#[test]
fn what_stands_at_a_path_in_conflict_stays_whatever_it_is_and_however_it_is_spelled() {
    for (open, made, make) in kinds() {
        for onto in [false, true] {
            let weave = at_a_tip_where_git_has_not(open, false);
            let app = weave.seat.join(APP);
            let mut args = vec!["switch", "--detach", "main"];
            if onto {
                cli::succeed(&args, &weave.seat);
                args = vec!["switch", SEAT];
            }
            make(&app.join(made));
            leaves_what_stands(&weave.seat, &args, &app, (open, made));
        }
    }
}

#[test]
fn what_stands_at_a_path_in_conflict_stays_when_jj_settled_that_by_taking_the_file_away() {
    for (open, made, make) in kinds() {
        let weave = at_a_tip_where_git_has_not(open, false);
        let app = weave.seat.join(APP);
        make(&app.join(made));
        weave.settled(SEAT, SEAT, open, None);
        leaves_what_stands(&weave.seat, &["update"], &app, (open, made));
    }
}

/// The primary on main, whose tip is in conflict in `f`, which git does not
/// have there; the seat holds a commit on top that settles it without `f`.
fn main_in_conflict_settled_in_the_seat() -> Weave {
    let weave = Weave::new("linear");
    let home = weave.home();
    let below = git_in(&home, &["rev-parse", "main"]);
    let first = commit(&home, "f", "mine", "first");
    git_in(&home, &["switch", "-q", "--detach", &below]);
    git_in(&home, &["rm", "-q", "f"]);
    git_in(&home, &["commit", "-q", "-m", "gone"]);
    let gone = git_in(&home, &["rev-parse", "HEAD"]);
    rebase_all(&home, &first, &gone);
    git_in(&home, &["switch", "-q", "main"]);
    weave.pin();
    weave.settled("main", SEAT, "f", None);
    cli::succeed(&["update"], &weave.seat);
    cli::succeed(&["lock", "--commit"], &weave.seat);
    weave
}

#[test]
fn a_landing_leaves_what_stands_at_a_path_in_conflict_in_the_checkout_it_lands_into() {
    for loose in LOOSE.into_iter().filter(|(.., is_folder)| !is_folder) {
        let weave = main_in_conflict_settled_in_the_seat();
        let home = weave.home();
        let at = git_in(&home, &["rev-parse", "HEAD"]);
        make_loose(&home, loose);

        let shown = cli::describe(&cli::run(&["land"], &weave.seat));

        assert_eq!(look(&home.join(loose.0)), "an hour of work\n", "{shown}");
        assert_eq!(git_in(&home, &["rev-parse", "main"]), at, "{shown}");
        assert!(common::names_path(&shown, &home), "{shown}");
        assert!(shown.contains(&format!("  {}", loose.0)), "{shown}");
        let kept = home.join("../kept");
        std::fs::rename(home.join("f"), &kept).unwrap();
        cli::succeed(&["land", "--continue"], &weave.seat);
        std::fs::rename(&kept, home.join("f")).unwrap();

        let undone = cli::run(&["undo"], &weave.seat);

        let shown = cli::describe(&undone);
        assert_eq!(undone.status.code(), Some(1), "{shown}");
        assert_eq!(look(&home.join(loose.0)), "an hour of work\n", "{shown}");
        assert!(common::names_path(&shown, &home), "{shown}");
        let says = format!("git does not track {}, and jj holds f", loose.0);
        assert!(shown.contains(&says), "{shown}");
    }
}

/// `jj` moved main, and a command in the seat is the next to open the clone.
#[test]
fn a_command_in_another_workspace_leaves_what_stands_at_a_path_in_conflict() {
    for verb in ["update", "pull", "sync"] {
        let weave = main_in_conflict_settled_in_the_seat();
        let home = weave.home();
        make_loose(&home, LOOSE[0]);
        weave.settled("main", "main", "f", None);

        for dir in [&weave.seat, &weave.held.workspace] {
            let shown = cli::describe(&cli::run(&[verb], dir));
            assert_eq!(look(&home.join("f")), "an hour of work\n", "{shown}");
            assert!(!shown.contains("is not on"), "{shown}");
        }

        let out = cli::run(&["update"], &weave.held.workspace);
        let shown = cli::describe(&out);
        assert_eq!(out.status.code(), Some(1), "{shown}");
        let whose = format!("{} to ", home.display());
        assert!(common::says(&shown, &whose), "{shown}");
        assert!(shown.contains("git does not track f, and jj"), "{shown}");
    }
}

/// `git add f; rm f`: the text is in the index and nowhere on the disk.
#[test]
fn a_text_only_the_index_holds_at_a_path_in_conflict_is_an_edit() {
    let weave = at_a_tip_where_git_has_no_file(false);
    let app = weave.seat.join(APP);
    make_loose(&app, LOOSE[0]);
    git_in(&app, &["add", "f"]);
    std::fs::remove_file(app.join("f")).unwrap();

    let out = cli::run(&["switch", "--detach", "main"], &weave.seat);

    assert_eq!(out.status.code(), Some(1), "{}", cli::describe(&out));
    assert_eq!(git_in(&app, &["show", ":f"]), "an hour of work");
}

#[cfg(unix)]
#[test]
fn a_path_in_conflict_that_cannot_be_looked_at_is_named_and_nothing_goes() {
    use std::os::unix::fs::PermissionsExt as _;
    let weave = at_a_tip_where_git_has_no_file(false);
    let app = weave.seat.join(APP);
    make_loose(&app, LOOSE[2]);
    let folder = app.join("f");
    let mode = std::fs::Permissions::from_mode;
    std::fs::set_permissions(&folder, mode(0o000)).unwrap();
    let is_read_anyway = std::fs::read_dir(&folder).is_ok();

    let out = cli::run(&["switch", "--detach", "main"], &weave.seat);

    std::fs::set_permissions(&folder, mode(0o755)).unwrap();
    let shown = cli::describe(&out);
    assert_eq!(out.status.code(), Some(1), "{shown}");
    assert_eq!(look(&app.join("f/new")), "an hour of work\n");
    if !is_read_anyway {
        assert!(common::names_path(&shown, &folder), "{shown}");
    }
}

/// `f` is outside what the checkout has written: its absence is no edit.
#[test]
fn a_path_in_conflict_left_out_of_the_checkout_is_held_only_where_it_stands() {
    let weave = at_a_tip_in_conflict();
    let app = weave.seat.join(APP);
    at_its_branch(&weave.seat);
    let rules = ["sparse-checkout", "set", "--no-cone", "/*", "!/f"];
    git_in(&app, &rules);
    assert!(!app.join("f").exists());
    cli::succeed(&["switch", "--detach", "main"], &weave.seat);
    cli::succeed(&["switch", SEAT], &weave.seat);
    assert!(!app.join("f").exists());
    std::fs::write(app.join("f"), "an hour of work\n").unwrap();

    let out = cli::run(&["switch", "--detach", "main"], &weave.seat);

    let shown = cli::describe(&out);
    assert_eq!(look(&app.join("f")), "an hour of work\n", "{shown}");
    assert_eq!(out.status.code(), Some(1), "{shown}");
}

/// Main spells `f` as `F`: the commit in conflict holds both, which are one
/// file where the file system takes them for one.
#[test]
fn a_checkout_nobody_edited_goes_off_a_commit_that_holds_two_spellings_of_a_file() {
    let weave = Weave::new("linear");
    let first = commit(&weave.seat.join(APP), "f", "mine", "first");
    let home = weave.home();
    git_in(&home, &["mv", "f", "between"]);
    git_in(&home, &["mv", "between", "F"]);
    git_in(&home, &["commit", "-q", "-m", "main moves"]);
    weave.pin();
    rebase_all(&home, &first, "main");
    let app = weave.seat.join(APP);
    git_in(&app, &["switch", "-q", SEAT]);
    at_its_branch(&weave.seat);

    cli::succeed(&["switch", "--detach", "main"], &weave.seat);
    assert_eq!(git_in(&app, &["status", "--porcelain"]), "");
    cli::succeed(&["switch", SEAT], &weave.seat);
    cli::succeed(&["undo"], &weave.seat);

    assert_eq!(git_in(&app, &["status", "--porcelain"]), "");
    assert_eq!(look(&app.join("F")), "old\n");
}

/// A sync took the member off its commit in conflict and stopped in the
/// project; the abort stands it there again.
#[test]
fn an_abort_keeps_a_file_git_does_not_track_where_the_commit_is_in_conflict() {
    for loose in [LOOSE[0], LOOSE[1], LOOSE[3]] {
        let weave = at_a_tip_where_git_has_no_file(false);
        let app = weave.seat.join(APP);
        let at = git_in(&app, &["rev-parse", "HEAD"]);
        commit(&weave.seat.join("projects/proj"), "notes", "mine", "mine");
        let project = weave.held.workspace.join("projects/proj");
        commit(&project, "notes", "theirs", "theirs");
        weave.answered_on(SEAT, "main", "both");
        weave.at_home(&["update"]);
        commit(&weave.home(), "elsewhere", "elsewhere", "elsewhere");
        git_in(weave.home(), &["rm", "-q", "f"]);
        git_in(weave.home(), &["commit", "-q", "-m", "gone"]);
        weave.pin();
        let shown = cli::describe(&cli::run(&["sync"], &weave.seat));
        assert!(shown.contains("stopped on a conflict (notes)"), "{shown}");
        assert_ne!(git_in(&app, &["rev-parse", "HEAD"]), at, "{shown}");
        make_loose(&app, loose);

        cli::succeed(&["abort"], &weave.seat);

        assert_eq!(git_in(&app, &["rev-parse", "HEAD"]), at);
        let kept = format!("refs/rwv/backup/{SEAT}/aborted-working-copy:{}", loose.0);
        assert_eq!(git_in(&app, &["show", &kept]), "an hour of work");
    }
}

#[test]
fn a_checkout_nobody_edited_goes_off_a_commit_in_conflict_where_git_has_no_file() {
    for is_folder in [false, true] {
        let weave = at_a_tip_where_git_has_no_file(is_folder);
        let app = weave.seat.join(APP);
        let clean = || {
            assert_eq!(git_in(&app, &["status", "--porcelain"]), "");
            assert_eq!(app.join("f/a").exists(), is_folder);
        };
        clean();
        cli::succeed(&["switch", "--detach", "main"], &weave.seat);
        clean();
        cli::succeed(&["switch", SEAT], &weave.seat);
        assert!(app.join("f").is_file(), "jj shows the conflict there");
        cli::succeed(&["undo"], &weave.seat);
        clean();
    }
}

#[test]
fn an_undo_puts_back_an_edit_made_on_a_commit_in_conflict_staged_and_not() {
    let weave = at_a_tip_in_conflict();
    let app = weave.seat.join(APP);
    at_its_branch(&weave.seat);
    std::fs::write(app.join("g"), "staged\n").unwrap();
    git_in(&app, &["add", "g"]);
    std::fs::write(app.join("g"), "mine\n").unwrap();
    let stands = || {
        let staged = git_in(&app, &["show", ":g"]);
        let status = git_in(&app, &["status", "--porcelain", "g"]);
        (common::read_normalized(app.join("g")), staged, status)
    };
    let before = stands();
    cli::succeed(&["switch", "--detach", "main"], &weave.seat);

    cli::succeed(&["undo"], &weave.seat);

    assert_eq!(stands(), before);
}

#[test]
fn a_seat_at_a_tip_in_conflict_is_looked_at_left_and_undone_as_any_other() {
    for edited in [false, true] {
        let weave = at_a_tip_in_conflict();
        let app = weave.seat.join(APP);
        at_its_branch(&weave.seat);
        let edit = match edited {
            true => "mine\n",
            false => "old\n",
        };
        std::fs::write(app.join("g"), edit).unwrap();
        let stands = |f: &str, args: &[&str]| {
            assert_eq!(common::read_normalized(app.join("f")), f, "{args:?}");
            assert_eq!(common::read_normalized(app.join("g")), edit, "{args:?}");
        };
        let looks: [&[&str]; 7] = [
            &["status"],
            &["log"],
            &["doctor"],
            &["fetch"],
            &["restore-point", "list"],
            &["branch", "list"],
            &["update"],
        ];
        for args in looks {
            cli::succeed(args, &weave.seat);
            stands("theirs\n", args);
        }
        let tip = git_in(&app, &["rev-parse", "HEAD"]);
        let away: &[&str] = &["switch", "--detach", "main"];
        for args in [away, &["undo"]] {
            cli::succeed(args, &weave.seat);
            let is_away = git_in(&app, &["rev-parse", "HEAD"]) != tip;
            assert_eq!(is_away, args == away, "{args:?}");
        }
        assert_eq!(common::read_normalized(app.join("g")), edit);
    }
}

/// The seat's project on a tip that jj holds in conflict in `file`, one of the
/// two every command reads. Git shows one side of it.
fn a_project_in_conflict_in(file: &str) -> Weave {
    let weave = Weave::new("linear");
    let (home, seat) = (weave.held.workspace.join("projects/proj"), &weave.seat);
    let project = seat.join("projects/proj");
    if !home.join(".jj").exists() {
        colocate(&home);
    }
    if file == "rwv.lock" {
        commit(&seat.join(APP), "beside", "mine", "beside");
        cli::succeed(&["lock", "--commit"], seat);
        weave.main_says("g", "theirs");
    } else {
        let role = |dir: &Path, role: &str| {
            let was = common::read_normalized(dir.join(file));
            let now = was.replace("role = \"owned\"", &format!("role = \"{role}\""));
            std::fs::write(dir.join(file), now).unwrap();
            git_in(dir, &["commit", "-q", "--all", "-m", role]);
        };
        role(&project, "fork");
        role(&home, "reference");
    }
    let own = git_in(&project, &["rev-list", "--reverse", "main..HEAD"]);
    rebase_all(&home, own.lines().next().unwrap(), "main");
    git_in(&project, &["switch", "-q", SEAT]);
    git_in(&project, &["restore", "."]);
    git_in(&project, &["clean", "-q", "-f"]);
    let tip = git_in(&project, &["cat-file", "commit", "HEAD"]);
    assert!(tip.contains("\njj:trees "), "{tip}");
    weave
}

/// The command in `said` that begins with `start`.
fn quoted_in<'s>(said: &'s str, start: &str) -> &'s str {
    let mut quoted = said.split('`');
    let found = quoted.find(|part| part.starts_with(start));
    found.unwrap_or_else(|| panic!("no `{start}`: {said}"))
}

#[test]
fn a_file_every_command_reads_is_not_brought_into_the_project_in_conflict() {
    for (n, file) in ["rwv.toml", "rwv.lock"].into_iter().enumerate() {
        let weave = a_project_in_conflict_in(file);
        let (seat, project) = (&weave.seat, weave.seat.join("projects/proj"));
        let away = ["switch", "--detach", "main"];
        cli::succeed(&away, seat);
        let stands = |dir: &Path| {
            let read = |file: &str| common::read_normalized(dir.join(file));
            (
                git_in(dir, &["rev-parse", "HEAD"]),
                read("rwv.toml"),
                read("rwv.lock"),
            )
        };
        git_in(&project, &["restore", "."]);
        git_in(&project, &["clean", "-q", "-f"]);
        let before = stands(&project);
        let back: [&[&str]; 2] = [&["switch", SEAT], &["undo"]];

        let out = cli::run(back[n], seat);

        let shown = cli::describe(&out);
        assert_eq!(out.status.code(), Some(1), "{shown}");
        assert_eq!(stands(&project), before, "{shown}");
        assert!(shown.contains(&format!("in conflict in {file}")), "{shown}");
        cli::succeed(&["status"], seat);
        let opens = quoted_in(&shown, "git -C ");
        assert!(opens.ends_with(&format!(" switch {SEAT}")), "{shown}");
        git_in(&project, &["switch", "-q", SEAT]);
        cli::succeed(&["status"], seat);
        let settles = quoted_in(&shown, "jj -R ");
        assert!(settles.contains(&format!("root:{file}")), "{shown}");
        assert!(shown.contains("restore --from @ --into "), "{shown}");
    }
}

/// Have git's index hold `file` as `jj new` leaves one in conflict: three
/// versions of it, and none that counts.
fn unmerge(dir: &Path, file: &str) {
    let holds = git_in(dir, &["rev-parse", &format!("HEAD:{file}")]);
    let none = format!("0 {}\t{file}\n", "0".repeat(holds.len()));
    let stages = [1, 2, 3].map(|n| format!("100644 {holds} {n}\t{file}\n"));
    let said = dir.with_file_name("stages");
    std::fs::write(&said, none + &stages.concat()).unwrap();
    let mut told = common::git();
    told.args(["update-index", "--index-info"]).current_dir(dir);
    told.stdin(std::fs::File::open(&said).unwrap());
    assert!(told.status().unwrap().success());
    std::fs::remove_file(said).unwrap();
}

/// An earlier rwv, or `jj` itself, left the markers there.
#[test]
fn every_command_names_the_way_out_of_markers_in_a_file_it_reads() {
    let left = [("rwv.toml", false), ("rwv.toml", true), ("rwv.lock", false)];
    for (file, by_jj) in left {
        let weave = a_project_in_conflict_in(file);
        let (seat, project) = (&weave.seat, weave.seat.join("projects/proj"));
        let one = common::read_normalized(project.join(file));
        let marked = format!("<<<<<<< one\n{one}||||||| two\n=======\n{one}>>>>>>> three\n");
        std::fs::write(project.join(file), marked).unwrap();
        if by_jj {
            unmerge(&project, file);
        }

        let of = |verb: &str| {
            let out = cli::run(&[verb], seat);
            let shown = cli::describe(&out);
            assert_ne!(out.status.code(), Some(0), "{verb}: {shown}");
            let from = shown.find("it holds the markers of a conflict.");
            let from = from.unwrap_or_else(|| panic!("{verb}: {shown}"));
            let text = &shown[from..];
            text[..text.find(" takes away what git wrote").unwrap()].to_owned()
        };
        let said = of("status");
        // Where git's index has it to be settled, these name that first.
        let of_the_index: &[&str] = &["sync", "land", "lock"];
        for verb in ["update", "doctor", "sync", "land", "lock"] {
            let is_named_first = by_jj && of_the_index.contains(&verb);
            // `rwv lock` writes `rwv.lock` anew.
            if !is_named_first && (verb, file) != ("lock", "rwv.lock") {
                assert_eq!(of(verb), said, "{verb}");
            }
        }

        assert!(said.contains("`rwv undo`"), "{said}");
        assert!(said.contains(" restore --from @ --into "), "{said}");
        let one_side = quoted_in(&said, "git -C ");
        let restores = [
            "restore",
            "--source=HEAD",
            "--staged",
            "--worktree",
            "--",
            file,
        ];
        assert!(one_side.ends_with(&restores.join(" ")), "{said}");
        git_in(&project, &restores);
        assert_eq!(common::read_normalized(project.join(file)), one);
        cli::succeed(&["status"], seat);
    }
}

/// The restore point holds an edit of `f`, which is in conflict now, too.
#[test]
fn kept_edits_of_the_files_chosen_merge_beside_a_file_in_conflict() {
    let weave = Weave::new("linear");
    let app = weave.seat.join(APP);
    let first = commit(&app, "f", "mine", "first");
    at_its_branch(&weave.seat);
    commit(&weave.seat.join("projects/proj"), "notes", "mine", "mine");
    let project = weave.held.workspace.join("projects/proj");
    commit(&project, "notes", "theirs", "theirs");
    weave.main_says("elsewhere", "elsewhere");
    let shown = cli::describe(&cli::run(&["sync"], &weave.seat));
    assert!(shown.contains("stopped on a conflict (notes)"), "{shown}");
    for file in ["f", "g"] {
        std::fs::write(app.join(file), "edited\n").unwrap();
    }
    cli::succeed(&["abort"], &weave.seat);
    weave.main_says("f", "theirs");
    let listed = cli::succeed(&["restore-point", "list"], &weave.seat);
    let listed = String::from_utf8(listed.stdout).unwrap();
    let mut words = listed.split_whitespace();
    let name = words.find(|word| word.ends_with("/aborted-working-copy"));
    let name = name.unwrap().to_owned();
    rebase_all(&weave.home(), &first, "main");
    git_in(&app, &["switch", "-q", SEAT]);

    let restore = ["restore-point", "restore", APP, &name, "--merge", "--"];
    let of_f = cli::run(&[&restore[..], &["f"]].concat(), &weave.seat);
    let shown = cli::describe(&of_f);
    assert_eq!(of_f.status.code(), Some(1), "{shown}");
    cli::succeed(&[&restore[..], &["g"]].concat(), &weave.seat);

    assert_eq!(look(&app.join("g")), "edited\n");
    assert_eq!(look(&app.join("f")), "theirs\n");
}
