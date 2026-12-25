use super::engine::Session;
use super::moved_elsewhere_tests::jj_command::{
    commit_at, jj, jj_with_edits, jj_workspace, rebase, squash, written_by_another_jj,
};
use super::moved_elsewhere_tests::{
    assert_stands_on_b, git, numbered, read, tip, two_checkouts, write, Two,
};
use super::other_versions_tests::{last_view, UNKNOWN_TARGET};
use super::write_tests::{part, run_to, STEPS};
use jj_lib::backend::{CopyId, FileId, TreeValue};
use jj_lib::commit::Commit;
use jj_lib::merge::Merge;
use jj_lib::merged_tree_builder::MergedTreeBuilder;
use jj_lib::object_id::ObjectId as _;
use jj_lib::ref_name::WorkspaceName;
use jj_lib::repo::Repo;
use jj_lib::repo_path::RepoPathBuf;
use pollster::FutureExt as _;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

const HERE: &str = "here";
const HOME: &str = "from home";

fn files_of_side(repo: &dyn Repo) -> Commit {
    let id = repo.view().get_wc_commit_id(WorkspaceName::new("side"));
    repo.store().get_commit(id.unwrap()).unwrap()
}

fn commit_of_files(at: &Two) -> Commit {
    let repo = jj_workspace(&at.home).load_at_head().block_on().unwrap();
    files_of_side(repo.as_ref())
}

fn heads(at: &Two) -> BTreeSet<String> {
    let repo = jj_workspace(&at.home).load_at_head().block_on().unwrap();
    repo.view().heads().iter().map(|id| id.hex()).collect()
}

/// In the home checkout, `jj squash` of `text` in `file` into the commit of
/// `side`'s files.
fn squash_from_home(at: &Two, file: &str, text: &str) -> String {
    write(&at.home, ".git/squashed", text);
    let blob = git(&at.home, &["hash-object", "-w", ".git/squashed"]);
    jj(&at.home, |repo| {
        let files = files_of_side(repo);
        let mut tree = MergedTreeBuilder::new(files.tree());
        let path = RepoPathBuf::from_internal_string(file).unwrap();
        let file = TreeValue::File {
            id: FileId::try_from_hex(&blob).unwrap(),
            executable: false,
            copy_id: CopyId::placeholder(),
        };
        tree.set_or_remove_merge(path, Merge::normal(file)).unwrap();
        let tree = tree.write_tree().block_on().unwrap();
        let files = repo.rewrite_commit(&files).block_on().set_tree(tree);
        files.write().block_on().unwrap();
    });
    commit_of_files(at).id().hex()
}

fn open(at: &Two) {
    drop(Session::open(&at.side).unwrap());
}

/// `side` with an edit in `f`, which jj has seen where `is_seen`.
fn edited(is_seen: bool) -> Two {
    let at = two_checkouts();
    write(&at.side, "f", &numbered(HERE, "9"));
    if is_seen {
        open(&at);
    }
    at
}

#[test]
fn an_edit_from_elsewhere_over_one_jj_had_seen_comes_into_the_files() {
    let at = edited(true);
    squash_from_home(&at, "f", &numbered(HOME, "9"));
    for _ in 0..2 {
        open(&at);
        assert_eq!(read(&at.side, "f"), numbered(HOME, "9"));
        assert_stands_on_b(&at, &tip(&at, "b"), " M f");
    }
}

#[test]
fn edits_here_and_from_elsewhere_that_do_not_meet_are_both_in_the_files() {
    for is_seen in [false, true] {
        let at = edited(is_seen);
        squash_from_home(&at, "k", &numbered(HOME, "9"));
        write(&at.side, "g", &numbered("two", HERE));
        for _ in 0..2 {
            open(&at);
            assert_eq!(read(&at.side, "f"), numbered(HERE, "9"), "{is_seen}");
            assert_eq!(read(&at.side, "g"), numbered("two", HERE), "{is_seen}");
            assert_eq!(read(&at.side, "k"), numbered(HOME, "9"), "{is_seen}");
            assert_stands_on_b(&at, &tip(&at, "b"), " M f\n M g\n M k");
        }
    }
}

#[test]
fn edits_of_one_file_that_do_not_meet_are_merged_in_it() {
    let at = edited(false);
    squash_from_home(&at, "f", &numbered("1", HOME));
    open(&at);
    assert_eq!(read(&at.side, "f"), numbered(HERE, HOME));
    assert_stands_on_b(&at, &tip(&at, "b"), " M f");
}

#[test]
fn of_two_edits_of_one_line_the_one_here_stays_and_jj_lists_the_other() {
    let at = edited(false);
    let theirs = squash_from_home(&at, "f", &numbered(HOME, "9"));
    for _ in 0..2 {
        open(&at);
        assert_eq!(read(&at.side, "f"), numbered(HERE, "9"));
        assert_eq!(git(&at.side, &["status", "--porcelain"]), " M f");
        assert!(heads(&at).contains(&theirs));
        let mine = commit_of_files(&at).id().hex();
        assert_ne!(mine, theirs);
        let held = git(&at.side, &["show", &format!("{mine}:f")]);
        assert_eq!(held, numbered(HERE, "9").trim_end());
    }
}

#[test]
fn a_file_added_elsewhere_comes_in_but_not_over_one_git_does_not_track() {
    let at = edited(true);
    squash_from_home(&at, "added", "from home\n");
    open(&at);
    assert_eq!(read(&at.side, "added"), "from home\n");

    let at = edited(true);
    write(&at.side, "added", "here\n");
    let theirs = squash_from_home(&at, "added", "from home\n");
    open(&at);
    assert_eq!(read(&at.side, "added"), "here\n");
    assert!(heads(&at).contains(&theirs));
}

#[cfg(windows)]
#[test]
fn a_file_from_elsewhere_that_git_would_not_read_waits_for_gits_setting() {
    let at = edited(true);
    let long = "n".repeat(240);
    squash_from_home(&at, &long, "from home\n");
    let before = heads(&at);

    let refused = Session::open(&at.side).err().expect("it is refused");

    let refused = refused.to_string();
    assert!(refused.contains("core.longpaths true"), "{refused}");
    assert_eq!(heads(&at), before);
    assert!(!at.side.join(&long).exists());
    git(&at.side, &["config", "core.longpaths", "true"]);
    open(&at);
    assert_eq!(read(&at.side, &long).trim_end(), "from home");
}

#[test]
fn what_is_staged_stays_staged() {
    let at = edited(false);
    git(&at.side, &["add", "f"]);
    let before = git(&at.side, &["ls-files", "--stage"]);
    squash_from_home(&at, "k", &numbered(HOME, "9"));
    open(&at);
    assert_eq!(git(&at.side, &["ls-files", "--stage"]), before);
    assert_stands_on_b(&at, &tip(&at, "b"), "M  f\n M k");
}

#[test]
fn an_edit_from_elsewhere_joins_what_git_has_committed_here_since() {
    let at = edited(true);
    squash_from_home(&at, "k", &numbered(HOME, "9"));
    git(&at.side, &["commit", "-q", "-am", "three"]);
    open(&at);
    assert_eq!(read(&at.side, "f"), numbered(HERE, "9"));
    assert_eq!(read(&at.side, "k"), numbered(HOME, "9"));
    assert_stands_on_b(&at, &tip(&at, "b"), " M k");

    let at = edited(true);
    let theirs = squash_from_home(&at, "f", &numbered(HOME, "9"));
    write(&at.side, "f", &numbered("here again", "9"));
    git(&at.side, &["commit", "-q", "-am", "three"]);
    open(&at);
    assert_eq!(read(&at.side, "f"), numbered("here again", "9"));
    assert_eq!(git(&at.side, &["status", "--porcelain"]), "");
    assert!(heads(&at).contains(&theirs));
}

#[test]
fn an_edit_from_elsewhere_comes_along_where_the_branch_was_moved_too() {
    for is_seen in [false, true] {
        let at = two_checkouts();
        write(&at.side, "k", &numbered("1", HERE));
        if is_seen {
            open(&at);
        }
        squash_from_home(&at, "k", &numbered(HOME, if is_seen { HERE } else { "9" }));
        rebase(&at.home, &tip(&at, "b"), &tip(&at, "main"));
        open(&at);
        assert_eq!(read(&at.side, "f"), numbered("main", "9"), "{is_seen}");
        assert_eq!(read(&at.side, "k"), numbered(HOME, HERE), "{is_seen}");
        assert_stands_on_b(&at, &tip(&at, "b"), " M k");
    }
}

#[test]
fn a_commit_of_the_files_abandoned_elsewhere_takes_the_edits_jj_had_seen_with_it() {
    let at = edited(true);
    let was = commit_of_files(&at).id().hex();
    write(&at.side, "k", &numbered("1", HERE));
    jj(&at.home, |repo| {
        let files = files_of_side(repo);
        repo.record_abandoned_commit(&files);
    });
    open(&at);
    assert_eq!(read(&at.side, "f"), numbered("1", "9"));
    assert_eq!(read(&at.side, "k"), numbered("1", HERE));
    assert_stands_on_b(&at, &tip(&at, "b"), " M k");
    let held = git(&at.side, &["show", &format!("{was}:f")]);
    assert_eq!(held, numbered(HERE, "9").trim_end());
}

#[test]
fn a_description_from_elsewhere_stands_and_no_file_is_touched() {
    let at = edited(true);
    write(&at.side, "k", &numbered("1", HERE));
    jj(&at.home, |repo| {
        let files = files_of_side(repo);
        let files = repo.rewrite_commit(&files).block_on();
        let files = files.set_description("said from home\n").write();
        files.block_on().unwrap();
    });
    open(&at);
    assert_eq!(commit_of_files(&at).description(), "said from home\n");
    assert_stands_on_b(&at, &tip(&at, "b"), " M f\n M k");
    let repo = jj_workspace(&at.home).load_at_head().block_on().unwrap();
    let two = commit_at(repo.as_ref(), &tip(&at, "b"));
    assert_eq!(commit_of_files(&at).parent_ids(), [two.id().clone()]);
}

#[test]
fn an_open_that_waited_for_a_jj_command_takes_the_edits_in() {
    let at = edited(false);
    let lock = at.side.join(".jj/working_copy/working_copy.lock");
    let held = jj_lib::lock::FileLock::lock(lock).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(held);
        });
        open(&at);
    });
    assert_stands_on_b(&at, &tip(&at, "b"), " M f");
    let mine = commit_of_files(&at).id().hex();
    let held = git(&at.side, &["show", &format!("{mine}:f")]);
    assert_eq!(held, numbered(HERE, "9").trim_end());
}

#[cfg(unix)]
#[test]
fn an_edit_whose_files_could_not_be_written_comes_in_at_the_next_open() {
    use std::os::unix::fs::PermissionsExt as _;
    let at = edited(false);
    let into = at.side.join("into");
    std::fs::create_dir(&into).unwrap();
    std::fs::write(into.join("kept"), "").unwrap();
    squash_from_home(&at, "k", &numbered(HOME, "9"));
    squash_from_home(&at, "into/new", "from home\n");
    let may =
        |mode| std::fs::set_permissions(&into, std::fs::Permissions::from_mode(mode)).unwrap();
    may(0o555);
    let went = Session::open(&at.side).map(drop);
    may(0o755);
    let why = format!("{:#}", went.unwrap_err());
    assert!(why.contains("into"), "{why}");
    open(&at);
    assert_eq!(read(&at.side, "f"), numbered(HERE, "9"));
    assert_eq!(read(&at.side, "k"), numbered(HOME, "9"));
    assert_eq!(read(&at.side, "into/new"), "from home\n");
}

#[test]
fn a_conflict_made_elsewhere_stands_in_the_file_as_jj_writes_it() {
    let at = edited(true);
    write(&at.home, "f", &numbered(HOME, "9"));
    jj_with_edits(&at.home, |repo| {
        let home = repo.view().get_wc_commit_id(WorkspaceName::DEFAULT);
        let home = repo.store().get_commit(home.unwrap()).unwrap();
        let into = files_of_side(repo);
        assert!(squash(repo, &home, &into).unwrap().has_conflict());
    });
    for _ in 0..2 {
        open(&at);
        let held = read(&at.side, "f");
        let has = |text: &str| held.lines().any(|line| line == text);
        assert!(has(HERE) && has(HOME), "{held}");
        assert!(held.contains("<<<<<<<"), "{held}");
        assert!(commit_of_files(&at).has_conflict());
    }
}

#[test]
fn a_file_that_comes_in_is_written_as_git_would_write_it() {
    let at = two_checkouts();
    std::fs::create_dir_all(at.home.join(".git/info")).unwrap();
    write(&at.home, ".git/info/attributes", "k text eol=crlf\n");
    open(&at);
    squash_from_home(&at, "k", &numbered(HOME, "9"));
    open(&at);
    let written = numbered(HOME, "9").replace('\n', "\r\n");
    assert_eq!(read(&at.side, "k"), written);
    assert_eq!(git(&at.side, &["diff", "--name-only"]), "k");
}

#[test]
fn a_name_this_disk_takes_for_another_stays_a_version_of_its_own() {
    let at = two_checkouts();
    if !at.side.join("F").exists() {
        return;
    }
    open(&at);
    let theirs = squash_from_home(&at, "F", "from home\n");
    for _ in 0..2 {
        open(&at);
        assert_eq!(read(&at.side, "f"), numbered("1", "9"));
        assert_eq!(git(&at.side, &["status", "--porcelain"]), "");
        assert!(heads(&at).contains(&theirs));
    }
}

const FIT: [(&str, bool); 6] = [
    ("the files stay on their commit", true),
    ("the files stay on their commit", false),
    ("git committed them", true),
    ("git committed them", false),
    ("their branch was moved", true),
    ("their branch was moved", false),
];

/// `side` with an edit in `f`, and one from home in `k` and `g`, or where they
/// are not to fit, in the same line of `f`.
fn beside(what: &str, fit: bool) -> Two {
    let at = two_checkouts();
    write(&at.side, "f", &numbered("1", HERE));
    if fit {
        squash_from_home(&at, "g", &numbered("two", "from home, g"));
        squash_from_home(&at, "k", &numbered("1", HOME));
    } else {
        squash_from_home(&at, "f", &numbered("1", HOME));
    }
    match what {
        "git committed them" => drop(git(&at.side, &["commit", "-q", "-am", "three"])),
        "their branch was moved" => rebase(&at.home, &tip(&at, "b"), &tip(&at, "main")),
        _ => {}
    }
    at
}

/// Every text in a file of `side`, or in a commit jj lists.
fn found(at: &Two) -> String {
    let mut found = ["f", "g", "k"].map(|file| read(&at.side, file)).concat();
    for head in heads(at) {
        for file in ["f", "g", "k"] {
            found += &git(&at.side, &["show", &format!("{head}:{file}")]);
            found.push('\n');
        }
    }
    found
}

#[test]
fn a_kill_at_any_step_loses_no_edit_and_the_one_from_elsewhere_is_told() {
    if let Some(side) = part() {
        drop(Session::open(Path::new(side.as_str().unwrap())).unwrap());
        return;
    }
    let test = "jj::changed_elsewhere_tests::\
                a_kill_at_any_step_loses_no_edit_and_the_one_from_elsewhere_is_told";
    let steps = STEPS.map(|(step, _)| step);
    let own = ["snapshot-published", "snapshot-written", "head-taken-in"];
    let mut failed = Vec::new();
    for (what, fit) in FIT {
        let mut killed = 0;
        for step in own.into_iter().chain(steps) {
            for nth in 1.. {
                let at = beside(what, fit);
                let side = serde_json::json!(at.side);
                let step = format!("{step}#{nth}");
                let (came, first) = run_to(&step, test, &side);
                if !came {
                    break;
                }
                killed += 1;
                let (_, second) = run_to("no step", test, &side);
                let (_, third) = run_to("no step", test, &side);
                let found = found(&at);
                let is_told = |said: &str| said.contains("another checkout");
                let mut wrong = Vec::new();
                for text in [HERE, HOME] {
                    if !found.lines().any(|line| line == text) {
                        wrong.push(format!("lost {text:?}"));
                    }
                }
                if !is_told(&first) && !is_told(&second) {
                    wrong.push("never told".to_owned());
                }
                if is_told(&third) {
                    wrong.push("told again and again".to_owned());
                }
                if fit && what != "their branch was moved" && !read(&at.side, "k").contains(HOME) {
                    wrong.push("not in the files".to_owned());
                }
                if !wrong.is_empty() {
                    failed.push(format!("{what}, {fit}, {step}: {}", wrong.join(", ")));
                }
            }
        }
        assert!(killed > 0, "{what}, {fit}");
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn an_edit_made_here_after_a_killed_snapshot_is_not_said_to_be_from_elsewhere() {
    if let Some(side) = part() {
        drop(Session::open(Path::new(side.as_str().unwrap())).unwrap());
        return;
    }
    let test = "jj::changed_elsewhere_tests::\
                an_edit_made_here_after_a_killed_snapshot_is_not_said_to_be_from_elsewhere";
    for (step, commits) in [("snapshot-published", false), ("head-taken-in", true)] {
        let at = edited(false);
        let side = serde_json::json!(at.side);
        if commits {
            git(&at.side, &["commit", "-q", "-am", "three"]);
        }
        assert!(run_to(step, test, &side).0, "{step}");
        write(&at.side, "f", &numbered("here again", "9"));
        let (_, said) = run_to("no step", test, &side);
        assert!(!said.contains("another checkout"), "{step}: {said}");
        assert_eq!(read(&at.side, "f"), numbered("here again", "9"), "{step}");
        assert_eq!(heads(&at).len(), 2, "{step}");
    }
}

/// A newer jj wrote the operation the files were last brought to, or the one
/// before home's edit, in a view that ours cannot read.
#[test]
fn an_edit_from_elsewhere_after_an_operation_ours_cannot_read_comes_in_or_is_named() {
    for (is_beside, joined) in [(false, true), (false, false), (true, true), (true, false)] {
        let at = edited(true);
        let theirs = is_beside.then(|| squash_from_home(&at, "f", &numbered(HOME, "9")));
        let view = last_view(&at);
        let repo = jj_workspace(&at.home).load_at_head().block_on().unwrap();
        let newer = written_by_another_jj(&at.home, &view, UNKNOWN_TARGET, &[]);
        // Each jj leaves an index with its operation; for one with none, jj reads the view.
        let index = at.home.join(".jj/repo/index/op_links");
        std::fs::copy(index.join(repo.op_id().hex()), index.join(newer.hex())).unwrap();
        if !is_beside {
            let mut side = jj_workspace(&at.side);
            let locked = side.start_working_copy_mutation().block_on().unwrap();
            locked.finish(newer).block_on().unwrap();
        }
        written_by_another_jj(&at.home, &view, &[], &[]);
        let theirs = theirs.unwrap_or_else(|| squash_from_home(&at, "f", &numbered(HOME, "9")));
        write(&at.side, "k", &numbered("1", HERE));
        if !joined {
            write(&at.side, "f", &numbered("here again", "9"));
        }
        for _ in 0..2 {
            open(&at);
            let f = if joined { HOME } else { "here again" };
            assert_eq!(read(&at.side, "f"), numbered(f, "9"), "{is_beside}");
            assert_eq!(read(&at.side, "k"), numbered("1", HERE), "{is_beside}");
            assert_eq!(heads(&at).contains(&theirs), !joined, "{is_beside}");
        }
    }
}

#[test]
fn one_edit_from_elsewhere_taken_in_twice_within_a_second_is_one_commit() {
    let at = edited(true);
    let session = Session::open(&at.side).unwrap();
    let (name, before) = (session.name(), session.wc().unwrap());
    drop(session);
    let theirs = squash_from_home(&at, "k", &numbered(HOME, "9"));
    let mut again = Vec::new();
    for _ in 0..20 {
        write(&at.side, "f", &numbered("here again", "9"));
        jj(&at.home, |repo| {
            let theirs = commit_at(repo, &theirs);
            repo.set_wc_commit(name.clone(), theirs.id().clone())
                .unwrap();
        });
        let mut session = Session::open(&at.side).unwrap();
        assert_eq!(read(&at.side, "k"), numbered(HOME, "9"));
        again.push(session.wc().unwrap());
        write(&at.side, "k", &numbered("1", "9"));
        write(&at.side, "f", &numbered(HERE, "9"));
        let mut tx = session.transaction();
        tx.repo_mut()
            .set_wc_commit(name.clone(), before.id().clone())
            .unwrap();
        tx.repo_mut().rebase_descendants().block_on().unwrap();
        session.repo = tx.commit("put back").block_on().unwrap();
        session.snapshot().unwrap();
    }
    assert!(again.windows(2).any(|two| two[0].id() == two[1].id()));
    assert!(again
        .iter()
        .all(|now| now.tree_ids() == again[0].tree_ids()));
}

#[test]
fn a_session_that_reads_the_files_again_keeps_its_store_and_what_rwv_decides_in_it() {
    let at = edited(true);
    let mut session = Session::open(&at.side).unwrap();
    let store = session.repo.store().clone();
    write(&at.side, "k", &numbered(HERE, "9"));
    for _ in 0..2 {
        session.load_again().unwrap();
        session.snapshot().unwrap();
        let files = session.ws.repo_loader().store();
        assert!(Arc::ptr_eq(&store, session.repo.store()));
        assert!(Arc::ptr_eq(&store, files));
    }
    assert_stands_on_b(&at, &tip(&at, "b"), " M f\n M k");
}
