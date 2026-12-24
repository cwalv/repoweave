use super::{ask, First};
use crate::jj::engine::Session;
use crate::jj::integrate::Side;
use crate::manifest::{LockFile, Manifest, RepoPath};
use crate::vcs::CommitId;
use crate::verbs::meaning::Reach;
use futures::StreamExt as _;
use jj_lib::backend::TreeValue;
use jj_lib::commit::Commit;
use jj_lib::ref_name::RefName;
use jj_lib::repo::{MutableRepo, Repo as _};
use jj_lib::repo_path::RepoPathBuf;
use jj_lib::rewrite::rebase_commit;
use pollster::FutureExt as _;
use std::path::Path;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::git::git_command_in_test()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "git {args:?}: {said}");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

/// Ten lines, those `changed` names with an exclamation mark.
fn lines(changed: &[usize]) -> String {
    let line = |n| match changed.contains(&n) {
        true => format!("line {n}!\n"),
        false => format!("line {n}\n"),
    };
    (1..=10).map(line).collect()
}

struct Weave(tempfile::TempDir);

impl Weave {
    /// `main` and `topic` at a commit of `files`.
    fn new(files: &[(&str, &str)]) -> Self {
        let weave = Self(crate::tempdir().unwrap());
        git(weave.dir(), &["init", "-q", "-b", "main"]);
        weave.commit(files);
        git(weave.dir(), &["branch", "topic"]);
        weave
    }

    fn dir(&self) -> &Path {
        self.0.path()
    }

    fn commit(&self, files: &[(&str, &str)]) {
        for (path, text) in files {
            let path = self.dir().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        git(self.dir(), &["add", "-A"]);
        git(self.dir(), &["commit", "-q", "-m", "change"]);
    }

    fn on(&self, branch: &str) -> &Self {
        git(self.dir(), &["switch", "-q", branch]);
        self
    }

    fn renamed(&self, from: &str, to: &str) -> &Self {
        git(self.dir(), &["mv", from, to]);
        self
    }

    fn removed(&self, path: &str) -> &Self {
        git(self.dir(), &["rm", "-q", path]);
        self
    }

    fn session(&self) -> Session {
        self.on("main");
        Session::open(self.dir()).unwrap()
    }
}

fn first() -> First {
    First {
        side_kept: Box::new(|driver| (driver == "rwv-ours").then_some(Side::Ours)),
        members: None,
    }
}

fn asking(session: &Session) {
    ask(session.repo.store(), &session.git, first()).unwrap();
}

/// The last `count` commits of `topic`, oldest first.
fn topic(repo: &MutableRepo, count: usize) -> Vec<Commit> {
    let tip = repo.view().get_local_bookmark(RefName::new("topic"));
    let mut at = tip.as_normal().unwrap().clone();
    let mut chain = Vec::new();
    for _ in 0..count {
        let commit = repo.store().get_commit(&at).unwrap();
        at = commit.parent_ids()[0].clone();
        chain.insert(0, commit);
    }
    chain
}

/// Those commits once the first was put onto `onto` and jj moved the others.
fn rebase(session: &Session, repo: &mut MutableRepo, onto: &str, count: usize) -> Vec<Commit> {
    let onto = CommitId::parse(&git(session.dir(), &["rev-parse", onto])).unwrap();
    let onto = crate::jj::engine::jj_id(&onto);
    let first = topic(repo, count).remove(0);
    rebase_commit(repo, first, vec![onto]).block_on().unwrap();
    repo.rebase_descendants().block_on().unwrap();
    topic(repo, count)
}

fn conflicts(commit: &Commit) -> Vec<String> {
    let paths = commit.tree().conflicts().map(|(path, _)| path);
    let paths: Vec<_> = paths.collect::<Vec<_>>().block_on();
    paths
        .iter()
        .map(|path| path.as_internal_file_string().to_owned())
        .collect()
}

/// What each term of `commit`'s tree has at `path`; one where it is merged.
fn versions(session: &Session, commit: &Commit, path: &str) -> Vec<Option<String>> {
    let path = RepoPathBuf::from_internal_string(path).unwrap();
    let value = commit.tree().path_value(&path).block_on().unwrap();
    let text = |value: &Option<TreeValue>| match value {
        Some(TreeValue::File { id, .. }) => {
            let id = gix::ObjectId::from_bytes_or_panic(jj_lib::object_id::ObjectId::as_bytes(id));
            Some(String::from_utf8(session.git.find_blob(id).unwrap().data.clone()).unwrap())
        }
        None => None,
        other => panic!("{other:?}"),
    };
    value.iter().map(text).collect()
}

fn merged(session: &Session, commit: &Commit, path: &str) -> Option<String> {
    let mut versions = versions(session, commit, path);
    assert_eq!(versions.len(), 1, "{path} is in conflict: {versions:?}");
    versions.remove(0)
}

/// That rwv, asked, makes of `topic`'s one commit put onto `main` what jj does
/// alone.
fn assert_left_as_jj_has_it(weave: &Weave) {
    let [alone, asked] = [false, true].map(|ask| {
        let session = weave.session();
        if ask {
            asking(&session);
        }
        let mut tx = session.repo.start_transaction();
        rebase(&session, tx.repo_mut(), "main", 1).remove(0).tree()
    });
    assert!(alone.has_conflict());
    assert_eq!(asked.tree_ids_and_labels(), alone.tree_ids_and_labels());
}

fn none() -> Vec<String> {
    Vec::new()
}

#[test]
fn jjs_own_rebase_of_the_commits_above_follows_a_rename() {
    let weave = Weave::new(&[("old", &lines(&[]))]);
    weave.on("topic").renamed("old", "new").commit(&[]);
    weave.commit(&[("new", &lines(&[10]))]);
    weave.commit(&[("beside", "beside\n")]);
    weave.on("main").commit(&[("old", &lines(&[1]))]);

    let stock = weave.session();
    let mut tx = stock.repo.start_transaction();
    for commit in rebase(&stock, tx.repo_mut(), "main", 3) {
        assert!(commit.has_conflict());
    }

    let session = weave.session();
    asking(&session);
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 3);
    let found: Vec<_> = moved.iter().map(conflicts).collect();
    assert_eq!(found, [none(), none(), none()]);
    assert_eq!(merged(&session, &moved[0], "new"), Some(lines(&[1])));
    assert_eq!(merged(&session, &moved[2], "new"), Some(lines(&[1, 10])));
    assert_eq!(merged(&session, &moved[2], "old"), None);
    assert_eq!(
        merged(&session, &moved[2], "beside").as_deref(),
        Some("beside\n")
    );
}

/// `topic` changes `f`, which `main` changes too, and renames `old`, which
/// `main` and then `later` edit; in one commit or in one each.
fn clash_and_rename(apart: bool) -> Weave {
    let weave = Weave::new(&[("f", "base\n"), ("old", &lines(&[]))]);
    weave.on("topic");
    match apart {
        true => weave.commit(&[("f", "topic\n")]),
        false => std::fs::write(weave.dir().join("f"), "topic\n").unwrap(),
    }
    weave.renamed("old", "new").commit(&[]);
    weave.on("main");
    weave.commit(&[("f", "main\n"), ("old", &lines(&[1]))]);
    git(weave.dir(), &["switch", "-q", "-c", "later"]);
    weave.commit(&[("old", &lines(&[1, 5]))]);
    weave
}

fn assert_only_f_clashes(session: &Session, commit: &Commit, changed: &[usize]) {
    assert_eq!(conflicts(commit), ["f"]);
    let clash = ["main\n", "base\n", "topic\n"].map(|text| Some(text.to_owned()));
    assert_eq!(versions(session, commit, "f"), clash);
    assert_eq!(merged(session, commit, "new"), Some(lines(changed)));
    assert_eq!(merged(session, commit, "old"), None);
}

#[test]
fn a_rename_is_followed_beside_a_true_conflict_and_again_on_a_newer_base() {
    let weave = clash_and_rename(false);
    let session = weave.session();
    asking(&session);
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 1);
    assert_only_f_clashes(&session, &moved[0], &[1]);
    assert_eq!(moved[0].tree().labels().num_sides(), Some(2));

    let again = rebase(&session, tx.repo_mut(), "later", 1);
    assert_only_f_clashes(&session, &again[0], &[1, 5]);
    assert_eq!(again[0].tree().labels().num_sides(), Some(2));
}

#[test]
fn a_rename_is_followed_in_a_commit_above_a_conflicted_one() {
    let weave = clash_and_rename(true);
    let session = weave.session();
    asking(&session);
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 2);
    assert_eq!(conflicts(&moved[0]), ["f"]);
    assert_only_f_clashes(&session, &moved[1], &[1]);
}

/// A merge writes what it could merge into every side, so the sides of a
/// commit stored in conflict no longer show the rename.
#[test]
fn a_rename_stored_as_a_conflict_stays_one() {
    let weave = clash_and_rename(false);
    let session = weave.session();
    let mut tx = session.repo.start_transaction();
    rebase(&session, tx.repo_mut(), "main", 1);
    asking(&session);
    let again = rebase(&session, tx.repo_mut(), "later", 1);
    assert_eq!(conflicts(&again[0]), ["f", "old"]);
}

#[test]
fn a_line_both_sides_changed_stays_in_conflict_as_jj_has_it() {
    let weave = Weave::new(&[("f", &lines(&[]))]);
    let changed = |to: &str| lines(&[]).replace("line 3", to);
    weave.on("topic").commit(&[("f", &changed("topic"))]);
    weave.on("main").commit(&[("f", &changed("main"))]);
    assert_left_as_jj_has_it(&weave);
}

#[test]
fn a_line_both_sides_changed_stays_in_conflict_in_a_renamed_file() {
    let weave = Weave::new(&[("old", &lines(&[]))]);
    let changed = |to: &str| lines(&[]).replace("line 3", to);
    weave.on("topic").renamed("old", "new");
    weave.commit(&[("new", &changed("topic"))]);
    weave.on("main").commit(&[("old", &changed("main"))]);
    let session = weave.session();
    asking(&session);
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 1);
    assert_eq!(conflicts(&moved[0]), ["new"]);
    let clash = [changed("main"), lines(&[]), changed("topic")].map(Some);
    assert_eq!(versions(&session, &moved[0], "new"), clash);
}

#[test]
fn a_path_goes_as_its_merge_attribute_says() {
    let weave = Weave::new(&[
        (
            ".gitattributes",
            "union merge=union\nkept merge=rwv-ours\nlock merge=rwv-lock\nown merge=own\n",
        ),
        ("union", "base\n"),
        ("kept", "base\n"),
        ("lock", "base\n"),
        ("own", "base\n"),
    ]);
    for (driver, command) in [
        ("rwv-lock", "echo ran > ran"),
        ("own", "cat %A %B > %O && cat %O > %A"),
    ] {
        let key = format!("merge.{driver}.driver");
        git(weave.dir(), &["config", "--local", &key, command]);
    }
    let all = |text| ["union", "kept", "lock", "own"].map(|path| (path, text));
    weave.on("topic").commit(&all("topic\n"));
    weave.on("main").commit(&all("main\n"));

    let session = weave.session();
    asking(&session);
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 1);
    assert_eq!(conflicts(&moved[0]), ["lock"]);
    assert!(
        !weave.dir().join("ran").exists(),
        "rwv's own driver was run"
    );
    let both = Some("main\ntopic\n".to_owned());
    assert_eq!(merged(&session, &moved[0], "union"), both);
    assert_eq!(merged(&session, &moved[0], "own"), both);
    assert_eq!(
        merged(&session, &moved[0], "kept").as_deref(),
        Some("main\n")
    );
}

#[test]
fn a_merge_attribute_is_not_asked_about_a_path_one_side_changed() {
    let weave = Weave::new(&[
        (
            ".gitattributes",
            "kept merge=rwv-ours\nnew merge=rwv-ours\nown merge=own\n",
        ),
        ("f", "base\n"),
        ("kept", "base\n"),
        ("own", "base\n"),
        ("old", &lines(&[])),
    ]);
    let config = ["config", "--local", "merge.own.driver", "echo ran > ran"];
    git(weave.dir(), &config);
    weave.on("topic").renamed("old", "new");
    weave.commit(&[("f", "topic\n"), ("kept", "topic\n"), ("own", "topic\n")]);
    weave.on("main");
    weave.commit(&[("f", "main\n"), ("old", &lines(&[1]))]);

    let session = weave.session();
    asking(&session);
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 1);
    assert_only_f_clashes(&session, &moved[0], &[1]);
    for path in ["kept", "own"] {
        let version = merged(&session, &moved[0], path);
        assert_eq!(version.as_deref(), Some("topic\n"), "{path}");
    }
    assert!(!weave.dir().join("ran").exists(), "a driver was run");
}

#[test]
fn a_file_kept_where_the_other_side_has_a_directory_stays_in_conflict_as_jj_has_it() {
    let weave = Weave::new(&[(".gitattributes", "p merge=rwv-ours\n"), ("p", "base\n")]);
    weave
        .on("topic")
        .removed("p")
        .commit(&[("p/in", "topic\n")]);
    weave.on("main").commit(&[("p", "main\n")]);
    assert_left_as_jj_has_it(&weave);
}

#[test]
fn a_file_gix_moves_out_of_a_directorys_way_stays_in_conflict_as_jj_has_it() {
    let weave = Weave::new(&[("f", "base\n")]);
    weave.on("topic").commit(&[("p/in", "topic\n")]);
    weave.on("main").commit(&[("p", "main\n")]);
    assert_left_as_jj_has_it(&weave);
}

#[test]
fn a_conflict_gix_puts_at_no_path_leaves_all_as_jj_has_it() {
    let weave = Weave::new(&[
        ("f", "base\n"),
        ("d/moved", &lines(&[])),
        ("d/one", "one\n"),
        ("d/two", "two\n"),
    ]);
    weave.on("topic").renamed("d/moved", "d/new");
    weave.commit(&[("f", "topic\n")]);
    weave.on("main").removed("d/moved").renamed("d", "e");
    weave.commit(&[("f", "main\n")]);
    assert_left_as_jj_has_it(&weave);
}

#[test]
fn no_markers_of_gixs_are_taken_for_a_merged_file() {
    let weave = Weave::new(&[("f", "base\n"), ("old", &lines(&[]))]);
    let changed = |to: &str| lines(&[]).replace("line 3", to);
    weave.on("topic").renamed("old", "two");
    weave.commit(&[("f", "topic\n"), ("two", &changed("topic"))]);
    weave.on("main").renamed("old", "one");
    weave.commit(&[("f", "main\n"), ("one", &changed("main"))]);
    assert_left_as_jj_has_it(&weave);
}

#[test]
fn a_merge_attribute_holds_in_a_commit_above_a_conflicted_one() {
    let weave = Weave::new(&[
        (".gitattributes", "u merge=union\n"),
        ("f", "base\n"),
        ("u", "base\n"),
    ]);
    weave.on("topic").commit(&[("f", "topic\n")]);
    weave.commit(&[("u", "topic\n")]);
    weave.on("main").commit(&[("f", "main\n"), ("u", "main\n")]);
    let session = weave.session();
    asking(&session);
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 2);
    assert_eq!(conflicts(&moved[1]), ["f"]);
    let both = Some("main\ntopic\n".to_owned());
    assert_eq!(merged(&session, &moved[1], "u"), both);
}

#[test]
fn a_driver_that_fails_leaves_the_conflict() {
    let weave = Weave::new(&[(".gitattributes", "f merge=own\n"), ("f", "base\n")]);
    let config = ["config", "--local", "merge.own.driver", "exit 1"];
    git(weave.dir(), &config);
    weave.on("topic").commit(&[("f", "topic\n")]);
    weave.on("main").commit(&[("f", "main\n")]);
    let session = weave.session();
    asking(&session);
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 1);
    assert_eq!(conflicts(&moved[0]), ["f"]);
}

#[test]
fn a_store_that_is_not_gits_asks_nobody() {
    use jj_lib::files::{FileMergeHunkLevel, MergeOptions};
    let weave = Weave::new(&[("f", "base\n")]);
    let at = crate::tempdir().unwrap();
    let store = jj_lib::store::Store::new(
        Box::new(jj_lib::simple_backend::SimpleBackend::init(at.path())),
        jj_lib::signing::Signer::new(None, Vec::new()),
        MergeOptions {
            hunk_level: FileMergeHunkLevel::Line,
            same_change: jj_lib::merge::SameChange::Accept,
        },
    );
    ask(&store, &gix::open(weave.dir()).unwrap(), first()).unwrap();
    assert!(store.set_second_opinion(Box::new(|_, _| Ok(None))).is_ok());
}

/// A commit holds each whose digits, zeros at the end aside, its own start with.
struct Digits;

impl Reach for Digits {
    fn reaches(&self, _: &RepoPath, ancestor: &CommitId, of: &CommitId) -> Option<bool> {
        Some(
            of.as_str()
                .starts_with(ancestor.as_str().trim_end_matches('0')),
        )
    }
}

fn lock_at(pin: &str) -> String {
    format!(
        "{{\n  \"repositories\": {{\n    \"github/x/m\": {{\n      \"type\": \"git\",\n      \
         \"url\": \"https://x.org/m.git\",\n      \"version\": \"{pin:0<40}\"\n    }}\n  }}\n}}\n"
    )
}

/// `rwv.lock` once `main` moved the member's pin to `main` and `topic` to
/// `topic`, both from `1`, and `topic` was put onto `main`.
fn lock_merged(main: &str, topic: &str) -> Vec<Option<String>> {
    let manifest = "history = \"linear\"\n\n[repositories.\"github/x/m\"]\ntype = \"git\"\n\
                    url = \"https://x.org/m.git\"\nbranch = \"main\"\nrole = \"owned\"\n";
    let lock = LockFile::FILE_NAME;
    let weave = Weave::new(&[
        (Manifest::FILE_NAME, manifest),
        (".gitattributes", "rwv.lock merge=rwv-lock\n"),
        (lock, &lock_at("1")),
    ]);
    weave.on("topic").commit(&[(lock, &lock_at(topic))]);
    weave.on("main").commit(&[(lock, &lock_at(main))]);
    let session = weave.session();
    let members: Option<Box<dyn Reach + Send + Sync>> = Some(Box::new(Digits));
    let by_meaning = First { members, ..first() };
    ask(session.repo.store(), &session.git, by_meaning).unwrap();
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 1);
    versions(&session, &moved[0], lock)
}

#[test]
fn a_projects_lock_merges_by_meaning() {
    assert_eq!(lock_merged("12", "123"), [Some(lock_at("123"))]);
}

#[test]
fn a_lock_a_person_must_decide_stays_in_conflict_with_each_version_whole() {
    let each = ["12", "1", "13"].map(|pin| Some(lock_at(pin)));
    assert_eq!(lock_merged("12", "13"), each);
}
