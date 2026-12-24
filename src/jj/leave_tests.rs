use super::engine::Session;
use super::jj_vcs;
use super::listed_tests::{jj_commit, jj_new, pushed, sync, Pushed};
use super::moved_elsewhere_tests::jj_command::{colocate, commit_at, jj, jj_workspace, rebase};
use super::moved_elsewhere_tests::{git, two_checkouts, two_checkouts_of, write, Two};
use super::write_tests::{everything, killed_at, part};
use crate::git::shared::RwvRef;
use crate::vcs::{CommitId, LeaveBlock, LeaveHeld, Vcs};
use jj_lib::object_id::ObjectId as _;
use jj_lib::ref_name::WorkspaceName;
use jj_lib::repo::Repo as _;
use pollster::FutureExt as _;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const NOTE: &str = "rwv-store-writing";

/// The branch leaving makes for `commit` where that name is free.
fn kept(commit: &str) -> String {
    format!("kept-{}", CommitId::parse(commit).unwrap().short())
}

fn vcs() -> Box<dyn Vcs> {
    jj_vcs()
}

fn hold(home: &Path) -> LeaveHeld {
    let vcs = vcs();
    let leaving = vcs.leaving().unwrap();
    assert_eq!(leaving.judge(home).unwrap().blocks, []);
    let _locked = leaving.lock(home).unwrap();
    leaving.hold(home).unwrap()
}

fn leave(home: &Path) -> LeaveHeld {
    let vcs = vcs();
    let leaving = vcs.leaving().unwrap();
    let _locked = leaving.lock(home).unwrap();
    let held = hold(home);
    leaving.release(home, &held).unwrap();
    let removed = leaving.remove(home).unwrap();
    for dotjj in &removed {
        assert!(dotjj.ends_with(".jj") && !dotjj.exists(), "{dotjj:?}");
    }
    held
}

fn blocks(home: &Path) -> Vec<LeaveBlock> {
    vcs().leaving().unwrap().judge(home).unwrap().blocks
}

fn worktree(at: &Pushed, name: &str, more: &[&str]) -> PathBuf {
    let dir = at.root.join(name);
    let mut args = vec!["worktree", "add", "-q"];
    args.extend(more);
    args.push(dir.to_str().unwrap());
    git(&at.home, &args);
    dir
}

/// What git shows of each checkout and of the store they share: files and
/// index, HEAD, every ref and log, the settings, the stashes.
fn face(checkouts: &[&Path]) -> BTreeMap<String, String> {
    let mut face = BTreeMap::new();
    for dir in checkouts {
        for args in [
            &["status", "--porcelain=v2", "--branch"][..],
            &["ls-files", "--stage", "-v"],
            &["diff"],
            &["diff", "--cached"],
            &["log", "--walk-reflogs", "--format=%H %gs", "HEAD"],
        ] {
            face.insert(format!("{} {args:?}", dir.display()), git(dir, args));
        }
        let head = PathBuf::from(git(dir, &["rev-parse", "--absolute-git-dir"])).join("HEAD");
        face.insert(
            format!("{} HEAD", dir.display()),
            std::fs::read_to_string(head).unwrap(),
        );
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        face.insert(format!("{} files", dir.display()), format!("{names:?}"));
    }
    let home = checkouts[0];
    for args in [
        &["for-each-ref"][..],
        &["stash", "list", "--format=%H %gs"],
        &["worktree", "list", "--porcelain"],
    ] {
        face.insert(format!("{args:?}"), git(home, args));
    }
    for file in ["config", "info/exclude"] {
        let text = std::fs::read_to_string(home.join(".git").join(file)).unwrap_or_default();
        face.insert(file.to_owned(), text);
    }
    let mut own: Vec<_> = std::fs::read_dir(home.join(".git"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("rwv"))
        .collect();
    own.sort();
    face.insert("rwv's files".to_owned(), own.join(" "));
    face
}

fn differences(before: &BTreeMap<String, String>, after: &BTreeMap<String, String>) -> String {
    let keys: BTreeSet<_> = before.keys().chain(after.keys()).collect();
    keys.into_iter()
        .filter(|key| before.get(*key) != after.get(*key))
        .map(|key| {
            format!(
                "{key}\n--- before\n{}\n--- after\n{}\n",
                before.get(key).map_or("absent", String::as_str),
                after.get(key).map_or("absent", String::as_str)
            )
        })
        .collect()
}

fn is_on_a_branch(home: &Path, commit: &str) -> bool {
    !git(
        home,
        &["branch", "--contains", commit, "--format=%(refname)"],
    )
    .lines()
    .filter(|line| line.starts_with("refs/heads/"))
    .collect::<Vec<_>>()
    .is_empty()
}

/// Every commit jj's log shows, less the files of a checkout and what jj
/// itself throws away.
fn in_jjs_log(home: &Path) -> Vec<String> {
    let repo = jj_workspace(home).load_at_head().block_on().unwrap();
    let mut look: Vec<_> = repo.view().heads().iter().cloned().collect();
    let copies: BTreeSet<_> = repo.view().wc_commit_ids().values().cloned().collect();
    let (mut seen, mut shown) = (BTreeSet::new(), Vec::new());
    while let Some(id) = look.pop() {
        if id == *repo.store().root_commit_id() || !seen.insert(id.clone()) {
            continue;
        }
        let commit = repo.store().get_commit(&id).unwrap();
        look.extend(commit.parent_ids().iter().cloned());
        let undescribed = commit.description().is_empty();
        let discardable = commit.is_discardable(repo.index()).block_on().unwrap();
        if !(discardable || undescribed && copies.contains(&id)) {
            shown.push(id.hex());
        }
    }
    shown
}

#[test]
fn adopting_and_leaving_with_nothing_between_leaves_no_difference() {
    let at = pushed();
    vcs().leaving().unwrap().judge(&at.home).unwrap();
    let home = at.root.join("other");
    git(&at.root, &["init", "-q", "-b", "main", "other"]);
    for file in ["a", "b", "c", "d"] {
        write(&home, file, "base\n");
    }
    git(&home, &["add", "."]);
    git(&home, &["commit", "-q", "-m", "base"]);
    git(&home, &["config", "transfer.hideRefs", "refs/mine"]);
    git(&home, &["update-ref", "refs/mine/own", "main"]);
    write(&home, "a", "set aside\n");
    git(&home, &["stash", "-q"]);
    write(&home, "a", "staged\n");
    git(&home, &["add", "a"]);
    write(&home, "a", "staged and edited\n");
    write(&home, "new", "staged and new\n");
    git(&home, &["add", "new"]);
    write(&home, "untracked", "untracked\n");
    let add = |name: &str, more: &[&str]| {
        let dir = at.root.join(name);
        let mut args = vec!["worktree", "add", "-q"];
        args.extend(more);
        args.push(dir.to_str().unwrap());
        git(&home, &args);
        dir
    };
    let on_a_branch = add("on-a-branch", &["-b", "b"]);
    git(
        &home,
        &[
            "worktree",
            "lock",
            "--reason",
            "mine",
            on_a_branch.to_str().unwrap(),
        ],
    );
    let detached = add("detached", &["--detach"]);
    write(&detached, "b", "on no branch\n");
    git(&detached, &["commit", "-q", "-am", "on no branch"]);
    write(&detached, "c", "edited\n");
    let never_jjs = add("never-jjs", &["-b", "never"]);
    let checkouts: [&Path; 4] = [&home, &on_a_branch, &detached, &never_jjs];
    let before = face(&checkouts);

    for dir in &checkouts[..3] {
        sync(dir);
        assert!(dir.join(".jj").exists());
    }
    let held = leave(&home);

    assert_eq!(differences(&before, &face(&checkouts)), "");
    assert_eq!(
        (held.branches, held.in_conflict, held.stays),
        Default::default()
    );
}

#[test]
fn every_commit_jjs_log_shows_is_on_a_branch_after() {
    let at = pushed();
    let first = jj_commit(&at.home, "one", "first");
    let second = jj_commit(&at.home, "two", "second");
    jj_new(&at.home, "main");
    let beside = jj_commit(&at.home, "three", "beside");
    jj_new(&at.home, "main");
    write(&at.home, "f", "left behind undescribed\n");
    sync(&at.home);
    jj_new(&at.home, "main");
    let shown = in_jjs_log(&at.home);
    assert!(
        [&first, &second, &beside]
            .iter()
            .all(|id| shown.contains(id)),
        "{shown:?}"
    );
    assert_eq!(shown.len(), 5);

    let held = leave(&at.home);

    for commit in &shown {
        assert!(is_on_a_branch(&at.home, commit), "{commit}");
    }
    let on = |tip: &str| {
        let found = held
            .branches
            .iter()
            .find(|made| made.commit.as_str() == tip);
        let found = found.unwrap_or_else(|| panic!("no branch at {tip}: {held:?}"));
        assert_eq!(found.name.as_str(), kept(tip));
        let subjects = found.holds.iter().map(|commit| commit.subject.as_str());
        subjects.collect::<Vec<_>>()
    };
    assert_eq!(on(&second), ["second", "first"]);
    assert_eq!(on(&beside), ["beside"]);
    assert_eq!(held.branches.len(), 3);
    assert!(!at.home.join(".jj").exists());
    assert_eq!(git(&at.home, &["for-each-ref", "refs/jj"]), "");
}

#[test]
fn what_jj_committed_on_no_branch_gets_one_though_head_stands_on_it() {
    let at = pushed();
    let made = jj_commit(&at.home, "one", "made with jj");
    assert_eq!(git(&at.home, &["rev-parse", "HEAD"]), made);

    let held = leave(&at.home);

    assert_eq!(held.branches.len(), 1, "{held:?}");
    assert!(is_on_a_branch(&at.home, &made));
}

#[test]
fn edits_a_checkout_that_is_gone_had_are_on_a_branch_after() {
    let at = pushed();
    let side = worktree(&at, "side", &["--detach"]);
    write(&side, "f", "only jj has this\n");
    sync(&side);
    std::fs::remove_dir_all(&side).unwrap();

    let held = leave(&at.home);

    let [made] = held.branches.as_slice() else {
        panic!("{held:?}");
    };
    let file = format!("{}:f", made.name);
    assert_eq!(git(&at.home, &["show", &file]), "only jj has this");
    assert!(held
        .stays
        .iter()
        .any(|s| s.what == side.display().to_string()));
}

#[test]
fn a_name_that_is_taken_is_not_moved() {
    let at = pushed();
    let made = jj_commit(&at.home, "one", "made with jj");
    let taken = kept(&made);
    git(&at.home, &["branch", &taken, "main"]);

    let held = leave(&at.home);

    assert_eq!(held.branches[0].name.as_str(), format!("{taken}-2"));
    assert_eq!(
        git(&at.home, &["rev-parse", &taken]),
        git(&at.home, &["rev-parse", "main"])
    );
}

/// A branch `topic` that `jj rebase` put on a commit in conflict, and where it
/// was before.
fn with_a_branch_in_conflict(at: &Pushed) -> String {
    git(&at.home, &["switch", "-q", "-c", "topic"]);
    write(&at.home, "f", "topic\n");
    git(&at.home, &["commit", "-q", "-am", "topic"]);
    let was = git(&at.home, &["rev-parse", "HEAD"]);
    git(&at.home, &["switch", "-q", "main"]);
    write(&at.home, "f", "main\n");
    git(&at.home, &["commit", "-q", "-am", "ahead"]);
    sync(&at.home);
    let onto = git(&at.home, &["rev-parse", "main"]);
    rebase(&at.home, &was, &onto);
    was
}

#[test]
fn a_branch_on_a_commit_in_conflict_is_named_with_where_it_was_before() {
    let at = pushed();
    let was = with_a_branch_in_conflict(&at);

    let held = leave(&at.home);

    let [found] = held.in_conflict.as_slice() else {
        panic!("{held:?}");
    };
    assert_eq!(found.branch.as_str(), "topic");
    assert_eq!(
        found.commit.as_str(),
        git(&at.home, &["rev-parse", "topic"])
    );
    let (before, entry) = found.before.as_ref().unwrap();
    assert_eq!(before.as_str(), was);
    assert_eq!(git(&at.home, &["rev-parse", entry]), was);
}

#[test]
fn a_commit_in_conflict_that_only_jj_knew_gets_a_branch_and_is_named() {
    let at = pushed();
    let was = with_a_branch_in_conflict(&at);
    let conflicted = git(&at.home, &["rev-parse", "topic"]);
    jj(&at.home, |repo| {
        let was = jj_lib::backend::CommitId::try_from_hex(was.as_str()).unwrap();
        repo.set_local_bookmark_target(
            jj_lib::ref_name::RefName::new("topic"),
            jj_lib::op_store::RefTarget::normal(was),
        );
    });

    let held = leave(&at.home);

    let made = held
        .branches
        .iter()
        .find(|m| m.commit.as_str() == conflicted);
    let name = &made.unwrap_or_else(|| panic!("{held:?}")).name;
    assert!(held.in_conflict.iter().any(|found| found.branch == *name));
}

#[test]
fn a_repository_that_jj_keeps_inside_its_own_directory_is_blocked() {
    let at = pushed();
    let store = at.home.join(".jj/repo/store");
    std::fs::rename(at.home.join(".git"), store.join("git")).unwrap();
    std::fs::write(store.join("git_target"), "git").unwrap();

    let inside = store.join("git");
    assert_eq!(
        blocks(&at.home),
        [LeaveBlock::RepositoryInside { at: inside }]
    );
    assert!(store.join("git/HEAD").exists());
}

#[test]
fn a_repository_inside_jjs_directory_blocks_beside_another_too() {
    let at = pushed();
    let inside = at.home.join(".jj/repo/store/git");
    git(
        &at.root,
        &["init", "-q", "--bare", inside.to_str().unwrap()],
    );

    assert_eq!(
        blocks(&at.home),
        [LeaveBlock::RepositoryInside { at: inside }]
    );
}

#[test]
fn a_jj_workspace_that_is_no_worktree_is_blocked_until_it_is_gone() {
    let at = pushed();
    let outside = at.root.join("outside");
    std::fs::create_dir(&outside).unwrap();
    let repo = jj_workspace(&at.home).load_at_head().block_on().unwrap();
    jj_lib::workspace::Workspace::init_workspace_with_existing_repo(
        &outside,
        &at.home.join(".jj/repo"),
        &repo,
        jj_lib::default_backend_factories::default_working_copy_factory().as_ref(),
        WorkspaceName::new("outside").to_owned(),
        None,
    )
    .block_on()
    .unwrap();

    let found = blocks(&at.home);
    let [LeaveBlock::WorkspaceOutside { name, dir }] = found.as_slice() else {
        panic!("{found:?}");
    };
    assert_eq!((name.as_str(), dir), ("outside", &outside));

    std::fs::remove_dir_all(&outside).unwrap();
    assert_eq!(blocks(&at.home), []);
}

#[test]
fn judging_writes_nothing() {
    let at = pushed();
    jj_commit(&at.home, "one", "made with jj");
    write(&at.home, "f", "edited\n");
    let before = everything(&at.home);
    crate::engine::set_access(crate::engine::Access::Reports);
    let judged = blocks(&at.home);
    crate::engine::set_access(crate::engine::Access::Writes);
    assert_eq!(judged, []);
    assert!(before == everything(&at.home), "judging wrote");
}

#[test]
fn a_store_that_does_not_open_keeps_what_holds_its_commits_and_says_so() {
    let at = pushed();
    jj_commit(&at.home, "one", "made with jj");
    let heads = at.home.join(".jj/repo/op_heads/heads");
    for head in std::fs::read_dir(&heads).unwrap() {
        std::fs::remove_file(head.unwrap().path()).unwrap();
    }
    let kept = git(&at.home, &["for-each-ref", "refs/jj/keep"]);
    assert_ne!(kept, "");

    let held = leave(&at.home);

    assert_eq!(git(&at.home, &["for-each-ref", "refs/jj/keep"]), kept);
    assert!(!at.home.join(".jj").exists());
    assert!(held.unread.is_some());
    let said = held.stays.iter().find(|stays| stays.what == "refs/jj/keep");
    let said = &said.unwrap_or_else(|| panic!("{held:?}")).why;
    assert!(
        said.contains("does not open") && said.contains("for-each-ref"),
        "{said}"
    );
}

/// The files of `kind` in the store in `home`, `heads` or an operation's.
fn store_files(home: &Path, kind: &str) -> Vec<PathBuf> {
    let dir = home.join(".jj/repo").join(kind);
    let entries = std::fs::read_dir(dir).unwrap();
    entries.map(|entry| entry.unwrap().path()).collect()
}

#[test]
fn a_store_with_a_file_that_cannot_be_read_now_stops_the_run_and_stays() {
    let at = pushed();
    jj_commit(&at.home, "one", "made with jj");
    let operations = store_files(&at.home, "op_store/operations");
    for file in &operations {
        std::fs::rename(file, file.with_extension("was")).unwrap();
        std::fs::create_dir(file).unwrap();
    }
    let before = everything(&at.home);

    let vcs = vcs();
    let leaving = vcs.leaving().unwrap();
    let why = leaving.judge(&at.home).unwrap_err().to_string();

    assert!(why.contains("read jj's store"), "{why}");
    leaving.hold(&at.home).unwrap_err();
    assert!(before == everything(&at.home), "the run wrote");
    for file in &operations {
        std::fs::remove_dir(file).unwrap();
        std::fs::rename(file.with_extension("was"), file).unwrap();
    }
    assert_eq!(leave(&at.home).branches.len(), 1);
}

#[test]
fn a_store_with_a_file_that_says_nothing_is_one_that_does_not_open() {
    let at = pushed();
    for file in store_files(&at.home, "op_store/operations") {
        std::fs::write(file, [0xff; 9]).unwrap();
    }
    assert!(leave(&at.home).unread.is_some());
    assert!(!at.home.join(".jj").exists());
}

/// `side`, whose branch jj moved, and the note of the write that was to bring
/// its files, killed at `step`. A test begins with [`follow_in_a_child`].
fn cut_short(step: &str, test: &str) -> (Two, PathBuf) {
    let at = two_checkouts();
    let old = git(&at.side, &["rev-parse", "HEAD"]);
    rebase(&at.home, &old, &git(&at.home, &["rev-parse", "main"]));
    let test = format!("jj::leave_tests::{test}");
    killed_at(step, &test, &serde_json::json!(at.side));
    let note = at.home.join(".git").join(NOTE);
    assert!(note.exists(), "{step}");
    (at, note)
}

fn follow_in_a_child() -> bool {
    let side = part();
    side.is_some_and(|side| {
        sync(Path::new(side.as_str().unwrap()));
        true
    })
}

fn assert_side_is_brought(at: &Two, said: &str) {
    let ahead = git(&at.home, &["rev-parse", "main"]);
    assert_eq!(git(&at.side, &["rev-parse", "HEAD~1"]), ahead, "{said}");
    assert_eq!(git(&at.side, &["status", "--porcelain"]), "", "{said}");
    assert!(at.side.join("new").exists(), "{said}");
}

#[test]
fn a_write_cut_short_is_ended_before_the_store_goes() {
    if follow_in_a_child() {
        return;
    }
    let test = "a_write_cut_short_is_ended_before_the_store_goes";
    for step in ["store-noted", "store-index", "store-marked", "store-refs"] {
        let (at, note) = cut_short(step, test);
        leave(&at.home);
        assert!(!note.exists(), "{step}");
        assert!(!at.home.join(".jj").exists(), "{step}");
        assert_side_is_brought(&at, step);
    }
}

#[test]
fn a_write_cut_short_is_ended_where_the_store_is_gone() {
    if follow_in_a_child() {
        return;
    }
    let test = "a_write_cut_short_is_ended_where_the_store_is_gone";
    for (step, brought) in [("store-files", false), ("store-marked", true)] {
        let (at, note) = cut_short(step, test);
        let was = git(&at.side, &["show", "HEAD:g"]);
        std::fs::remove_dir_all(at.home.join(".jj")).unwrap();
        leave(&at.home);
        assert!(!note.exists(), "{step}");
        assert_eq!(git(&at.side, &["status", "--porcelain"]), "", "{step}");
        assert_eq!(at.side.join("new").exists(), brought, "{step}");
        assert_eq!(git(&at.side, &["show", "HEAD:g"]), was, "{step}");
    }
}

#[test]
fn a_write_that_cannot_be_ended_holds_the_run_up_with_nothing_removed() {
    if follow_in_a_child() {
        return;
    }
    let test = "a_write_that_cannot_be_ended_holds_the_run_up_with_nothing_removed";
    let (at, note) = cut_short("store-marked", test);
    for head in store_files(&at.home, "op_heads/heads") {
        std::fs::remove_file(head).unwrap();
    }

    let Err(why) = vcs().leaving().unwrap().lock(&at.home) else {
        panic!("it was let in");
    };

    let said = why.to_string();
    assert!(said.contains("--abandon-interrupted"), "{said}");
    assert!(note.exists() && at.home.join(".jj").exists());
}

#[test]
fn what_a_write_cut_short_had_set_aside_stays_and_is_named() {
    let at = pushed();
    let side = worktree(&at, "side", &["-b", "b"]);
    let private = PathBuf::from(git(&side, &["rev-parse", "--absolute-git-dir"]));
    let given_up = at.home.join(".git/rwv-store-given-up");
    let aside = private.join("rwv-store-old");
    for dir in [&given_up.join("1/side"), &aside] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("f0"), "the only copy\n").unwrap();
    }

    let held = leave(&at.home);

    assert!(given_up.join("1/side/f0").exists() && aside.join("f0").exists());
    let named: Vec<_> = held.stays.iter().map(|stays| stays.what.clone()).collect();
    assert_eq!(
        named,
        [&given_up, &aside].map(|dir| dir.display().to_string())
    );
}

#[test]
fn what_an_operation_that_is_over_left_stays_and_is_named() {
    let at = pushed();
    let left = format!("{}20200101t000000z-1/detached", RwvRef::PreOp.prefix());
    git(&at.home, &["update-ref", &left, "main"]);

    let held = leave(&at.home);

    assert_ne!(git(&at.home, &["for-each-ref", &left]), "");
    assert!(held.stays.iter().any(|s| s.what == left), "{held:?}");
}

#[test]
fn what_rwv_wrote_for_jj_in_a_git_directory_goes_and_other_files_there_stay() {
    let at = pushed();
    let side = worktree(&at, "side", &["-b", "b"]);
    let private = PathBuf::from(git(&side, &["rev-parse", "--absolute-git-dir"]));
    let own = [
        "rwv-jj-records/op-1.json",
        "rwv-jj-commit-index",
        "rwv-index",
        "rwv-new-refs",
        "rwv-store-writing.tmp.1",
    ];
    let others = ["rwv-notes", "jj-rwv-index", "my-rwv-jj-records"];
    for dir in [&at.home.join(".git"), &private] {
        std::fs::create_dir(dir.join("rwv-jj-records")).unwrap();
        for name in own.iter().chain(&others) {
            std::fs::write(dir.join(name), "").unwrap();
        }
    }

    leave(&at.home);

    for dir in [&at.home.join(".git"), &private] {
        for name in own {
            assert!(!dir.join(name).exists(), "{name} is left in {dir:?}");
        }
        assert!(!dir.join("rwv-jj-records").exists());
        for name in others {
            assert!(dir.join(name).exists(), "{name} went from {dir:?}");
        }
    }
}

#[test]
fn a_dotjj_a_kill_left_half_made_goes() {
    let at = pushed();
    let side = worktree(&at, "side", &["-b", "b"]);
    let private = PathBuf::from(git(&side, &["rev-parse", "--absolute-git-dir"]));
    std::fs::create_dir(side.join(".jj")).unwrap();
    std::fs::write(private.join("rwv-jj-making"), "").unwrap();

    assert_eq!(leave(&at.home).stays, []);

    assert!(!side.join(".jj").exists());
    assert!(!private.join("rwv-jj-making").exists());

    std::fs::create_dir_all(at.home.join(".jj/repo")).unwrap();
    std::fs::write(at.home.join(".git/rwv-jj-making"), "").unwrap();
    let held = leave(&at.home);
    assert_eq!((held.unread, held.stays), Default::default());
    assert!(!at.home.join(".jj").exists());
}

#[test]
fn a_jj_store_of_somebody_elses_in_a_worktree_stays() {
    let at = pushed();
    let side = worktree(&at, "side", &["--detach"]);
    let other = at.root.join("other");
    git(&at.root, &["init", "-q", "-b", "main", "other"]);
    colocate(&other);
    std::fs::rename(other.join(".jj"), side.join(".jj")).unwrap();

    let held = leave(&at.home);

    assert!(side.join(".jj/repo/op_store").is_dir());
    let dotjj = side.join(".jj").display().to_string();
    assert!(
        held.stays.iter().any(|stays| stays.what == dotjj),
        "{held:?}"
    );
}

#[test]
fn a_worktree_that_names_where_the_store_was_loses_its_dotjj_too() {
    let at = pushed();
    let side = worktree(&at, "side", &["-b", "b"]);
    sync(&side);
    std::fs::write(side.join(".jj/repo"), "../../was-here/.jj/repo").unwrap();

    let held = leave(&at.home);

    assert!(!side.join(".jj").exists());
    assert_eq!(held.stays, []);
}

#[test]
fn a_store_moved_aside_by_hand_stays_and_is_named() {
    let at = pushed();
    let aside = at.home.join(".jj-set-aside-1");
    std::fs::create_dir(&aside).unwrap();
    std::fs::write(aside.join(".gitignore"), "/*\n").unwrap();
    let kept = git(&at.home, &["for-each-ref", "refs/jj/keep"]);
    assert_ne!(kept, "");
    let held = leave(&at.home);
    assert!(aside.exists());
    let after = git(&at.home, &["for-each-ref", "refs/jj/keep"]);
    assert_eq!(after, kept, "what only the store aside listed is let go");
    let aside = aside.display().to_string();
    assert!(
        held.stays.iter().any(|stays| stays.what == aside),
        "{held:?}"
    );
}

#[test]
fn a_leave_cut_short_once_the_store_was_gone_is_finished_by_the_next() {
    let at = pushed();
    let side = worktree(&at, "side", &["-b", "b"]);
    sync(&side);
    let held = hold(&at.home);
    vcs().leaving().unwrap().release(&at.home, &held).unwrap();
    std::fs::rename(at.home.join(".jj"), at.home.join(".jj-leaving")).unwrap();

    let held = leave(&at.home);

    assert_eq!(held.stays, []);
    for dir in [&at.home, &side] {
        assert!(!dir.join(".jj").exists() && !dir.join(".jj-leaving").exists());
    }
}

fn log_entry(at: &Pushed, name: &str, holds: &str) -> String {
    let tree = git(&at.home, &["rev-parse", "main^{tree}"]);
    let entry = git(
        &at.home,
        &["commit-tree", &tree, "-p", holds, "-m", "entry"],
    );
    git(
        &at.home,
        &[
            "update-ref",
            &format!("{}{name}", RwvRef::Log.prefix()),
            &entry,
        ],
    );
    entry
}

#[test]
fn all_of_rwvs_log_goes_before_jjs_store_and_what_only_it_held_is_a_restore_point() {
    let at = pushed();
    let main = git(&at.home, &["rev-parse", "main"]);
    let tree = git(&at.home, &["rev-parse", "main^{tree}"]);
    let alone = git(
        &at.home,
        &["commit-tree", &tree, "-p", &main, "-m", "taken back"],
    );
    log_entry(&at, "e1", &alone);
    log_entry(&at, "e2", &main);

    let held = hold(&at.home);
    let vcs = vcs();
    let leaving = vcs.leaving().unwrap();
    leaving.release(&at.home, &held).unwrap();

    assert_eq!(
        git(&at.home, &["for-each-ref", RwvRef::Log.namespace()]),
        ""
    );
    assert!(at.home.join(".jj/repo").exists(), "the store went first");
    let points = leaving.restore_points(&at.home).unwrap();
    assert_eq!(points.len(), 1, "{points:?}");
    let point = points[0].tip.id().as_str();
    git(&at.home, &["merge-base", "--is-ancestor", &alone, point]);

    leaving.remove(&at.home).unwrap();
    assert_eq!(leaving.restore_points(&at.home).unwrap(), points);
    sync(&at.home);
    assert_eq!(
        git(&at.home, &["for-each-ref", RwvRef::Log.namespace()]),
        ""
    );
}

#[test]
fn a_repository_left_and_taken_up_again_has_its_work_in_jjs_log() {
    let at = pushed();
    let made = jj_commit(&at.home, "one", "made with jj");
    let change = |home: &Path| {
        let repo = jj_workspace(home).load_at_head().block_on().unwrap();
        commit_at(repo.as_ref(), &made).change_id().reverse_hex()
    };
    let before = change(&at.home);
    write(&at.home, "f", "edited\n");
    leave(&at.home);
    assert_eq!(git(&at.home, &["status", "--porcelain"]), " M f");

    sync(&at.home);

    assert_eq!(change(&at.home), before);
    assert_eq!(git(&at.home, &["status", "--porcelain"]), " M f");
    let session = Session::open(&at.home).unwrap();
    let copy = session.wc().unwrap();
    assert_eq!(copy.parent_ids()[0].hex(), made);
    drop(session);
    assert_eq!(leave(&at.home).branches, []);
}

#[test]
fn a_checkout_whose_branch_jj_moved_has_its_files_brought_along() {
    let only_home = |home: &Path, _: &Path| sync(home);
    for at in [two_checkouts(), two_checkouts_of(only_home)] {
        let onto = git(&at.home, &["rev-parse", "main"]);
        rebase(&at.home, &git(&at.home, &["rev-parse", "b"]), &onto);
        assert!(!at.side.join("new").exists());

        leave(&at.home);

        assert_side_is_brought(&at, "");
        assert!(!at.side.join(".jj").exists());
    }
}
