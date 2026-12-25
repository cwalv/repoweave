use super::{ask, manifest, Decides, First, Merged};
use crate::jj::engine::Session;
use crate::jj::integrate::Side;
use crate::manifest::{LockFile, Manifest, RepoPath, Role};
use crate::vcs::CommitId;
use crate::verbs::meaning::Reach;
use futures::StreamExt as _;
use jj_lib::backend::TreeId;
use jj_lib::backend::TreeValue;
use jj_lib::commit::Commit;
use jj_lib::merge::Merge;
use jj_lib::merged_tree::MergedTree;
use jj_lib::ref_name::RefName;
use jj_lib::repo::{MutableRepo, Repo as _};
use jj_lib::repo_path::RepoPathBuf;
use jj_lib::rewrite::rebase_commit;
use jj_lib::store::Store;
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

    /// A session whose merges ask about every path.
    fn asking(&self, first: First) -> Session {
        self.on("main");
        Session::deciding(self.dir(), Decides::Every(first)).unwrap()
    }
}

fn first() -> First {
    First {
        side_kept: Box::new(|driver| (driver == "rwv-ours").then_some(Side::Ours)),
        members: None,
    }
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
        let session = match ask {
            true => weave.asking(first()),
            false => weave.session(),
        };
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

    let session = weave.asking(first());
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
    let session = weave.asking(first());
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
    let session = weave.asking(first());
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
    let alone = weave.session();
    let mut tx = alone.repo.start_transaction();
    let stored = rebase(&alone, tx.repo_mut(), "main", 1).remove(0);

    let session = weave.asking(first());
    let mut tx = session.repo.start_transaction();
    let stored = session.repo.store().get_commit(stored.id()).unwrap();
    let onto = CommitId::parse(&git(weave.dir(), &["rev-parse", "later"])).unwrap();
    let onto = vec![crate::jj::engine::jj_id(&onto)];
    let again = rebase_commit(tx.repo_mut(), stored, onto).block_on();
    assert_eq!(conflicts(&again.unwrap()), ["f", "old"]);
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
    let session = weave.asking(first());
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 1);
    assert_eq!(conflicts(&moved[0]), ["new"]);
    let clash = [changed("main"), lines(&[]), changed("topic")].map(Some);
    assert_eq!(versions(&session, &moved[0], "new"), clash);
}

#[cfg(not(windows))]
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

    let session = weave.asking(first());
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
fn a_file_only_rwv_can_merge_is_not_merged_as_text_under_a_new_name() {
    let weave = Weave::new(&[
        (".gitattributes", "old merge=rwv-lock\n"),
        ("old", &lines(&[])),
    ]);
    weave.on("topic").renamed("old", "new");
    weave.commit(&[("new", &lines(&[10]))]);
    weave.on("main").commit(&[("old", &lines(&[1]))]);
    assert_left_as_jj_has_it(&weave);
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

    let session = weave.asking(first());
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
    let session = weave.asking(first());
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
    let session = weave.asking(first());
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
    let git = gix::open(weave.dir()).unwrap();
    ask(&store, &git, Decides::Every(first())).unwrap();
    let nobody = jj_lib::store::SecondOpinion {
        leaves: Box::new(|_, _| Ok(false)),
        about: Box::new(|_, _, _| Ok(None)),
    };
    assert!(store.set_second_opinion(nobody).is_ok());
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

fn by_meaning() -> First {
    let members: Option<Box<dyn Reach + Send + Sync>> = Some(Box::new(Digits));
    First {
        side_kept: Box::new(|driver| (driver == "rwv-lock").then_some(Side::Ours)),
        members,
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
    let session = weave.asking(by_meaning());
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

type Member<'a> = (&'a str, Role, Option<&'a str>);

/// An `rwv.toml` of `members`, each with its role and its history.
fn manifest_of(members: &[Member<'_>]) -> String {
    let entry = |(name, role, history): &Member<'_>| {
        let history = history.map(|of| format!("history = \"{of}\"\n"));
        let history = history.unwrap_or_default();
        format!(
            "\n[repositories.\"github/x/{name}\"]\ntype = \"git\"\n\
             url = \"https://x.org/{name}.git\"\nbranch = \"main\"\nrole = \"{role}\"\n{history}"
        )
    };
    let entries: String = members.iter().map(entry).collect();
    format!("history = \"linear\"\n{entries}")
}

/// An `rwv.lock` of `members`, each with its pin.
fn lock_of(members: &[(&str, &str)]) -> String {
    let entry = |(name, pin): &(&str, &str)| {
        format!(
            "    \"github/x/{name}\": {{\n      \"type\": \"git\",\n      \
             \"url\": \"https://x.org/{name}.git\",\n      \"version\": \"{pin:0<40}\"\n    }}"
        )
    };
    let entries: Vec<String> = members.iter().map(entry).collect();
    let entries = entries.join(",\n");
    format!("{{\n  \"repositories\": {{\n{entries}\n  }}\n}}\n")
}

const APP_AND_DOCS: [Member<'static>; 2] =
    [("app", Role::Owned, None), ("docs", Role::Owned, None)];
const APP_A_FORK: [Member<'static>; 2] = [("app", Role::Fork, None), ("docs", Role::Owned, None)];
const DOCS_AND_LIB: [Member<'static>; 2] =
    [("docs", Role::Owned, None), ("lib", Role::Owned, None)];

/// `topic` changes `app` and then removes `docs`; `main` has `lib` for `app`.
fn members_that_read_alike() -> Weave {
    let toml = Manifest::FILE_NAME;
    let weave = Weave::new(&[(toml, &manifest_of(&APP_AND_DOCS))]);
    weave.on("topic");
    weave.commit(&[(toml, &manifest_of(&APP_A_FORK))]);
    weave.commit(&[(toml, &manifest_of(&APP_A_FORK[..1]))]);
    weave.on("main");
    weave.commit(&[(toml, &manifest_of(&DOCS_AND_LIB))]);
    weave
}

/// The checkout at `dir` as a person's own jj opens it, asking nobody.
fn stock(dir: &Path) -> std::sync::Arc<jj_lib::repo::ReadonlyRepo> {
    let settings = crate::jj::engine::settings(&gix::open(dir).unwrap()).unwrap();
    let ws = crate::jj::engine::load_asking_nobody(&settings, dir).unwrap();
    ws.repo_loader().load_at_head(None).block_on().unwrap()
}

fn onto_main(repo: &mut MutableRepo, dir: &Path, commit: &Commit) -> Commit {
    let main = CommitId::parse(&git(dir, &["rev-parse", "main"])).unwrap();
    let main = vec![crate::jj::engine::jj_id(&main)];
    rebase_commit(repo, commit.clone(), main)
        .block_on()
        .unwrap()
}

#[test]
fn a_change_of_one_member_is_not_put_on_another_that_reads_alike() {
    let toml = Manifest::FILE_NAME;
    let weave = members_that_read_alike();
    let whole = [&DOCS_AND_LIB, &APP_AND_DOCS, &APP_A_FORK].map(|of| Some(manifest_of(of)));
    for session in [weave.session(), weave.asking(by_meaning())] {
        let mut tx = session.repo.start_transaction();
        let moved = rebase(&session, tx.repo_mut(), "main", 2);
        assert_eq!(versions(&session, &moved[0], toml), whole);
        assert_eq!(conflicts(&moved[1]), [toml]);
        let above = [&DOCS_AND_LIB[..], &APP_AND_DOCS, &APP_A_FORK[..1]];
        assert_eq!(
            versions(&session, &moved[1], toml),
            above.map(|of| Some(manifest_of(of)))
        );
    }
}

/// `main` gives `app` a history. `topic` gives it a role, `history` and
/// `docs` after it, whose lines take the place `app`'s had.
fn a_member_added_after(history: Option<&str>) -> [String; 3] {
    [
        manifest_of(&[("app", Role::Owned, None)]),
        manifest_of(&[("app", Role::Owned, Some("merge"))]),
        manifest_of(&[("app", Role::Fork, history), ("docs", Role::Owned, None)]),
    ]
}

fn weave_of(path: &str, [base, main, topic]: &[String; 3]) -> Weave {
    let weave = Weave::new(&[(path, base)]);
    weave.on("topic").commit(&[(path, topic)]);
    weave.on("main").commit(&[(path, main)]);
    weave
}

/// What a person's own jj makes of `path` once `topic` is put onto `main`.
fn by_stock_jj(weave: &Weave, path: &str) -> Option<String> {
    let repo = stock(weave.dir());
    let mut tx = repo.start_transaction();
    let topic = topic(tx.repo_mut(), 1).remove(0);
    let text = onto_main(tx.repo_mut(), weave.dir(), &topic);
    merged(&weave.session(), &text, path)
}

#[test]
fn what_each_side_changed_of_a_member_is_merged_into_that_member() {
    let toml = Manifest::FILE_NAME;
    let weave = weave_of(toml, &a_member_added_after(None));
    for session in [weave.session(), weave.asking(by_meaning())] {
        let mut tx = session.repo.start_transaction();
        let moved = rebase(&session, tx.repo_mut(), "main", 1);
        let right = manifest_of(&[
            ("app", Role::Fork, Some("merge")),
            ("docs", Role::Owned, None),
        ]);
        assert_eq!(merged(&session, &moved[0], toml), Some(right));
    }
    let wrong = manifest_of(&[
        ("app", Role::Fork, None),
        ("docs", Role::Owned, Some("merge")),
    ]);
    assert_eq!(by_stock_jj(&weave, toml), Some(wrong));
}

/// A person's own jj has the text to go by and nobody to ask. A conflict rwv
/// left whole is still one to it, and is gone once it rebases, `main`'s change
/// of `app` put on `docs`.
#[test]
fn a_stock_jj_merges_an_rwv_toml_left_in_conflict_as_text() {
    let toml = Manifest::FILE_NAME;
    let [base, main, topic] = a_member_added_after(Some("ff-only"));
    let weave = weave_of(toml, &[base.clone(), main.clone(), topic.clone()]);
    let session = weave.session();
    let mut tx = session.repo.start_transaction();
    let left = rebase(&session, tx.repo_mut(), "main", 1).remove(0);
    assert_eq!(
        versions(&session, &left, toml),
        [main, base, topic].map(Some)
    );

    weave.commit(&[("beside", "beside\n")]);
    let repo = stock(weave.dir());
    let left = repo.store().get_commit(left.id()).unwrap();
    assert_eq!(conflicts(&left), [toml]);
    let mut tx = repo.start_transaction();
    let moved = onto_main(tx.repo_mut(), weave.dir(), &left);
    let wrong = manifest_of(&[
        ("app", Role::Fork, Some("ff-only")),
        ("docs", Role::Owned, Some("merge")),
    ]);
    assert_eq!(merged(&session, &moved, toml), Some(wrong));
}

#[test]
fn an_rwv_toml_that_is_no_manifest_merges_as_text() {
    let toml = Manifest::FILE_NAME;
    let weave = Weave::new(&[(toml, &lines(&[])), ("f", "base\n")]);
    weave.on("topic");
    weave.commit(&[(toml, &lines(&[10])), ("f", "topic\n")]);
    weave.on("main");
    weave.commit(&[(toml, &lines(&[1])), ("f", "main\n")]);
    for session in [weave.session(), weave.asking(by_meaning())] {
        let mut tx = session.repo.start_transaction();
        let moved = rebase(&session, tx.repo_mut(), "main", 1);
        assert_eq!(merged(&session, &moved[0], toml), Some(lines(&[1, 10])));
        assert_eq!(conflicts(&moved[0]), ["f"]);
    }
}

/// `text` names git's merge of lines, and so does a driver nobody configured.
#[test]
fn a_file_declared_to_merge_as_text_merges_as_jj_merges_it() {
    for driver in ["text", "nobody"] {
        let declared = format!("t merge={driver}\n");
        let weave = Weave::new(&[(".gitattributes", &declared), ("t", &lines(&[]))]);
        weave.on("topic");
        weave.commit(&[("t", &lines(&[10]))]);
        weave.on("main");
        weave.commit(&[("t", &lines(&[1]))]);
        let session = weave.asking(first());
        let mut tx = session.repo.start_transaction();
        let moved = rebase(&session, tx.repo_mut(), "main", 1);
        assert_eq!(merged(&session, &moved[0], "t"), Some(lines(&[1, 10])));
    }
}

/// `main` and `topic` each add `lib`, at pins of their own and in lines apart.
#[test]
fn a_lock_whose_text_merges_is_asked_about_all_the_same() {
    let (toml, lock) = (Manifest::FILE_NAME, LockFile::FILE_NAME);
    let at = |pins: &[(&str, &str)]| {
        let owned = pins.iter().map(|(name, _)| (*name, Role::Owned, None));
        let roles: Vec<_> = owned.collect();
        (manifest_of(&roles), lock_of(pins))
    };
    let base = at(&[("app", "1")]);
    let main = at(&[("app", "12"), ("docs", "1"), ("lib", "1")]);
    let topic = at(&[("app", "1"), ("lib", "2")]);
    let weave = Weave::new(&[(toml, &base.0), (lock, &base.1)]);
    for (branch, of) in [("topic", &topic), ("main", &main)] {
        weave.on(branch).commit(&[(toml, &of.0), (lock, &of.1)]);
    }

    let session = weave.asking(by_meaning());
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 1).remove(0);
    let whole = [&main, &base, &topic].map(|(_, pins)| Some(pins.clone()));
    assert_eq!(versions(&session, &moved, lock), whole);

    let text = by_stock_jj(&weave, lock).expect("the text merges");
    assert_eq!(text.matches("github/x/lib").count(), 2, "{text}");
}

#[test]
fn an_rwv_toml_merges_by_meaning_beside_a_lock_that_does_not_read() {
    let (toml, lock) = (Manifest::FILE_NAME, LockFile::FILE_NAME);
    let [base, main, topic] = a_member_added_after(None);
    let weave = Weave::new(&[(toml, &base), (lock, "{\n")]);
    weave.on("topic").commit(&[(toml, &topic)]);
    weave.on("main").commit(&[(toml, &main)]);
    let session = weave.asking(by_meaning());
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 1);
    let right = manifest_of(&[
        ("app", Role::Fork, Some("merge")),
        ("docs", Role::Owned, None),
    ]);
    assert_eq!(merged(&session, &moved[0], toml), Some(right));
}

/// Pins only a person can settle are asked for in the lock, and leave the rest
/// of `rwv.toml` merged.
#[test]
fn a_question_of_pins_alone_leaves_rwv_toml_merged() {
    let (toml, lock) = (Manifest::FILE_NAME, LockFile::FILE_NAME);
    let weave = Weave::new(&[
        (toml, &manifest_of(&APP_AND_DOCS)),
        (lock, &lock_of(&[("app", "1"), ("docs", "2")])),
    ]);
    weave.on("topic").commit(&[
        (
            toml,
            &manifest_of(&[("app", Role::Owned, None), ("docs", Role::Fork, None)]),
        ),
        (lock, &lock_of(&[("app", "12"), ("docs", "2")])),
    ]);
    weave.on("main").commit(&[
        (toml, &manifest_of(&APP_A_FORK)),
        (lock, &lock_of(&[("app", "13"), ("docs", "2")])),
    ]);
    let session = weave.asking(by_meaning());
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 1);
    assert_eq!(conflicts(&moved[0]), [lock]);
    let both = manifest_of(&[("app", Role::Fork, None), ("docs", Role::Fork, None)]);
    assert_eq!(merged(&session, &moved[0], toml), Some(both));
}

/// `kept` and `apart` are changed by `main` and `topic` in lines apart, and
/// `main` alone declares how they merge.
#[test]
fn a_merge_attribute_holds_where_the_text_would_merge() {
    let paths = ["apart", "kept", "plain"];
    let of = |changed: &[usize]| paths.map(|path| (path, lines(changed)));
    let commit = |weave: &Weave, changed: &[usize]| {
        let files = of(changed);
        weave.commit(&files.each_ref().map(|(path, text)| (*path, text.as_str())));
    };
    let base = of(&[]);
    let weave = Weave::new(&base.each_ref().map(|(path, text)| (*path, text.as_str())));
    commit(weave.on("topic"), &[10]);
    weave.commit(&[("above", "above\n")]);
    weave.on("main");
    weave.commit(&[(".gitattributes", "apart -merge\nkept merge=rwv-ours\n")]);
    commit(&weave, &[1]);

    let session = weave.asking(first());
    let mut tx = session.repo.start_transaction();
    let moved = rebase(&session, tx.repo_mut(), "main", 2);
    for commit in &moved {
        let whole = [lines(&[1]), lines(&[]), lines(&[10])].map(Some);
        assert_eq!(versions(&session, commit, "apart"), whole);
        assert_eq!(merged(&session, commit, "kept"), Some(lines(&[1])));
        assert_eq!(merged(&session, commit, "plain"), Some(lines(&[1, 10])));
    }
}

/// An edit not committed yet is moved along by a merge too.
#[test]
fn an_edit_of_one_member_is_not_carried_onto_another_that_reads_alike() {
    let toml = Manifest::FILE_NAME;
    let weave = weave_of(toml, &a_member_added_after(Some("ff-only")));
    let session = weave.session();
    let mut tx = session.repo.start_transaction();
    let edited = topic(tx.repo_mut(), 1).remove(0);
    let from = edited.parents().block_on().unwrap().remove(0);
    let onto = CommitId::parse(&git(weave.dir(), &["rev-parse", "main"])).unwrap();
    let onto = session.commit(&onto).unwrap();
    let carried = crate::jj::engine::carry(&edited.tree(), &from.tree(), &onto.tree()).unwrap();
    assert!(matches!(carried, crate::jj::engine::Along::Clash(_)));
    assert!(by_stock_jj(&weave, toml).is_some(), "the text merges");
}

/// What `manifest` leaves of the texts of a base and two sides.
fn left_of(texts: [&str; 3]) -> String {
    let tmp = crate::tempdir().unwrap();
    git(tmp.path(), &["init", "-q", "-b", "main"]);
    let repo = gix::open(tmp.path()).unwrap();
    let blob = |text: &str| {
        let id = repo.write_blob(text).unwrap().detach();
        Some((gix::index::entry::Mode::FILE, id))
    };
    let [base, ours, theirs] = texts.map(blob);
    let held = Merge::from_vec(vec![ours, base, theirs]);
    let made = manifest(&repo, &held, ["HEAD", "theirs"]).unwrap();
    let id = match made.expect("each side reads") {
        Merged::Clean((_, id)) => id,
        Merged::Stopped(left) => left.file.unwrap().1,
    };
    String::from_utf8(super::index::text(&repo, id).unwrap()).unwrap()
}

#[test]
fn a_stop_at_rwv_toml_marks_only_what_is_asked() {
    let base = manifest_of(&APP_AND_DOCS);
    let left = left_of([
        &base,
        &manifest_of(&[
            ("app", Role::Dependency, None),
            ("docs", Role::Owned, None),
            ("lib", Role::Owned, None),
        ]),
        &manifest_of(&APP_A_FORK).replace("history = \"linear\"", "history = \"merge\""),
    ]);
    let both = manifest_of(&[
        ("app", Role::Dependency, None),
        ("docs", Role::Owned, None),
        ("lib", Role::Owned, None),
    ])
    .replace("history = \"linear\"", "history = \"merge\"")
    .replace(
        "role = \"dependency\"\n",
        "<<<<<<< HEAD\nrole = \"dependency\"\n=======\nrole = \"fork\"\n>>>>>>> theirs\n",
    );
    assert_eq!(left, both);

    let removed = [
        &base,
        &manifest_of(&DOCS_AND_LIB),
        &manifest_of(&APP_A_FORK),
    ];
    let left = left_of(removed.map(String::as_str));
    let halves = crate::git::shared::halves(&left, crate::git::shared::DEFAULT_SIZE, false);
    let [ours, theirs] = halves.expect("the member is between markers").map(|half| {
        let half = Manifest::from_toml_str(&half).unwrap();
        let members = half.iter_entries();
        members
            .map(|(path, entry)| format!("{path} {}", entry.role))
            .collect::<Vec<_>>()
    });
    assert_eq!(ours, ["github/x/docs owned", "github/x/lib owned"]);
    let kept = [
        "github/x/app fork",
        "github/x/docs owned",
        "github/x/lib owned",
    ];
    assert_eq!(theirs, kept);
}

/// A tree of `files`, written to `session`'s store.
fn tree_of(session: &Session, files: &[(&str, &str)]) -> TreeId {
    let entry = |(name, text): &(&str, &str)| gix::objs::tree::Entry {
        mode: gix::objs::tree::EntryKind::Blob.into(),
        filename: (*name).into(),
        oid: session.git.write_blob(text).unwrap().detach(),
    };
    let entries = files.iter().map(entry).collect();
    let tree = session.git.write_object(gix::objs::Tree { entries });
    TreeId::from_bytes(tree.unwrap().as_bytes())
}

/// What `store` makes of `own`, a commit above one in conflict of `below`, put
/// on `new`; the one in conflict too.
fn carried(
    store: &std::sync::Arc<Store>,
    below: [&TreeId; 3],
    [new, own]: [&TreeId; 2],
) -> [MergedTree; 2] {
    let tree = |id: &TreeId| {
        (
            MergedTree::resolved(store.clone(), id.clone()),
            String::new(),
        )
    };
    let merge = |terms| {
        MergedTree::merge(Merge::from_vec(terms))
            .block_on()
            .unwrap()
    };
    let below = merge(below.map(tree).to_vec());
    let above = merge(vec![tree(new), (below.clone(), String::new()), tree(own)]);
    [below, above]
}

/// Put on another commit, a commit above one that holds `rwv.toml` in conflict
/// says what a person's own jj makes of it, or stays in conflict.
#[test]
fn an_rwv_toml_in_conflict_below_is_settled_nowhere_that_jj_leaves_open() {
    let toml = Manifest::FILE_NAME;
    let text = |role: usize, history: usize| {
        let role = [Role::Owned, Role::Fork][role];
        let history = ["linear", "merge", "ff-only"][history];
        manifest_of(&[("app", role, Some(history))])
    };
    let texts: Vec<_> = (0..6).map(|n| text(n / 3, n % 3)).collect();
    let weave = Weave::new(&[(toml, &texts[0])]);
    let session = weave.session();
    let trees: Vec<_> = texts
        .iter()
        .map(|text| tree_of(&session, &[(toml, text)]))
        .collect();
    let jjs = stock(weave.dir());
    let mut left_open = 0;
    for below in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [2, 1, 3], [4, 0, 5]] {
        for (new, own) in (0..36).map(|n| (n / 6, n % 6)) {
            let made = |store| {
                let below = below.map(|n: usize| &trees[n]);
                carried(store, below, [&trees[new], &trees[own]])
            };
            let ([_, by_jj], [open, by_rwv]) = (made(jjs.store()), made(session.repo.store()));
            assert!(open.has_conflict(), "{below:?}");
            match by_rwv.has_conflict() {
                true => left_open += 1,
                false => assert_eq!(
                    by_rwv.tree_ids(),
                    by_jj.tree_ids(),
                    "{below:?} put on {new}, above it {own}"
                ),
            }
        }
    }
    assert!(left_open > 0);
}

#[test]
fn an_rwv_toml_merges_by_meaning_above_a_commit_with_another_file_in_conflict() {
    let toml = Manifest::FILE_NAME;
    let [base, main, topic] = a_member_added_after(None);
    let weave = Weave::new(&[(toml, &base)]);
    let session = weave.session();
    let tree = |f, text: &str| tree_of(&session, &[("f", f), (toml, text)]);
    let below = [
        &tree("a\n", &base),
        &tree("b\n", &base),
        &tree("c\n", &base),
    ];
    let store = session.repo.store();
    let [open, above] = carried(store, below, [&tree("a\n", &main), &tree("d\n", &topic)]);
    assert!(open.has_conflict());
    let right = manifest_of(&[
        ("app", Role::Fork, Some("merge")),
        ("docs", Role::Owned, None),
    ]);
    let at = |path| {
        let path = RepoPathBuf::from_internal_string(path).unwrap();
        above.path_value(&path).block_on().unwrap()
    };
    assert!(!at("f").is_resolved());
    let merged = tree_of(&session, &[(toml, &right)]);
    let merged = MergedTree::resolved(store.clone(), merged);
    let toml = RepoPathBuf::from_internal_string(toml).unwrap();
    assert_eq!(
        at(Manifest::FILE_NAME),
        merged.path_value(&toml).block_on().unwrap()
    );
}

#[test]
fn a_file_in_conflict_below_is_not_settled_by_a_rename_of_it() {
    let weave = Weave::new(&[("beside", "beside\n")]);
    let session = weave.asking(first());
    let text = |n: usize| lines(&[]).replace("line 5\n", &format!("line 5 as {n}\n"));
    let f = [0, 1, 2].map(|n| tree_of(&session, &[("f", &text(n))]));
    let renamed = tree_of(&session, &[("h", &text(2))]);
    let store = session.repo.store();
    let [open, above] = carried(store, f.each_ref(), [&f[0], &renamed]);
    assert!(open.has_conflict() && above.has_conflict());
}
