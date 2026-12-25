use super::engine::{jj_id, rwv_id, Session, Settle};
use super::write::Said;
use super::write_tests::meanwhile;
use crate::git::LineEndings;
use crate::vcs::{CommitId, On, VcsError};
use futures::StreamExt as _;
use jj_lib::config::{ConfigLayer, ConfigSource, StackedConfig};
use jj_lib::default_backend_factories::{
    default_backend_factories, default_working_copy_factories,
};
use jj_lib::gitignore::GitIgnoreFile;
use jj_lib::matchers::{EverythingMatcher, NothingMatcher};
use jj_lib::merge::Merge;
use jj_lib::merged_tree::MergedTree;
use jj_lib::repo::{ReadonlyRepo, Repo as _};
use jj_lib::settings::UserSettings;
use jj_lib::working_copy::SnapshotOptions;
use jj_lib::workspace::{DefaultWorkspaceLoaderFactory, Workspace, WorkspaceLoaderFactory as _};
use pollster::FutureExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

pub(super) fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::git::git_command_in_test()
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim_end().to_owned()
}

pub(super) fn commit_all(dir: &Path, message: &str) -> CommitId {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
    CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap()
}

/// `text` as git writes it where the attribute is `UTF-16`, which names no byte
/// order: git takes the one its iconv does, and that is not the same everywhere.
fn utf16(text: &str) -> Vec<u8> {
    static BIG_ENDIAN: OnceLock<bool> = OnceLock::new();
    let big_endian = *BIG_ENDIAN.get_or_init(|| {
        let tmp = crate::tempdir().unwrap();
        git(tmp.path(), &["init", "-q"]);
        let attributes = "a text working-tree-encoding=UTF-16\n";
        std::fs::write(tmp.path().join(".gitattributes"), attributes).unwrap();
        std::fs::write(tmp.path().join("plain"), "a").unwrap();
        let blob = git(tmp.path(), &["hash-object", "-w", "plain"]);
        let entry = format!("100644,{blob},a");
        git(
            tmp.path(),
            &["update-index", "--add", "--cacheinfo", &entry],
        );
        git(tmp.path(), &["checkout-index", "a"]);
        let written = std::fs::read(tmp.path().join("a")).unwrap();
        assert!(matches!(written[..2], [0xFE, 0xFF] | [0xFF, 0xFE]));
        written[0] == 0xFE
    });
    let order = match big_endian {
        true => u16::to_be_bytes,
        false => u16::to_le_bytes,
    };
    let marked = format!("\u{feff}{text}");
    marked.encode_utf16().flat_map(order).collect()
}

/// Git LFS in small: `clean` keeps the content aside and gives a pointer to
/// it, `smudge` gives the content back, and each passes on what is neither. It
/// fails while a file `broken` stands beside the kept content.
const LFS: &str = r#"#!/bin/sh
kept=$(dirname "$0")/kept
[ ! -e "$kept/broken" ] || exit 1
echo "$1" >> "$kept/runs"
in=$(mktemp) && cat > "$in"
is_pointer() { [ "$(head -c 8 "$in")" = "pointer " ]; }
case $1 in
clean) if is_pointer; then cat "$in"; else
    name=$(cksum < "$in" | tr ' ' -) && cp "$in" "$kept/$name" && echo "pointer $name"; fi ;;
smudge) if is_pointer; then cat "$kept/$(sed 's/^pointer //' "$in")"; else cat "$in"; fi ;;
esac
status=$?; rm "$in"; exit $status
"#;

pub(super) const ATTRIBUTES: &str =
    "*.lfs filter=small -text\n*.crlf text eol=crlf\n*.u16 text working-tree-encoding=UTF-16\n";

/// A repository whose commits `one` and `two` hold different text in a file of
/// each kind git converts, standing on `two`.
pub(super) struct Repo {
    tmp: tempfile::TempDir,
    pub(super) dir: PathBuf,
    pub(super) one: CommitId,
    pub(super) two: CommitId,
}

impl Repo {
    pub(super) fn new(config: &[(&str, &str)], attributes: &str) -> Self {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path().join("repo");
        std::fs::create_dir_all(tmp.path().join("kept")).unwrap();
        std::fs::create_dir(&dir).unwrap();
        let filter = tmp.path().join("lfs");
        std::fs::write(&filter, LFS).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        let run = |how: &str| format!("sh '{}' {how}", filter.display());
        for (key, value) in [
            ("filter.small.smudge", run("smudge").as_str()),
            ("filter.small.clean", run("clean").as_str()),
            ("filter.small.required", "true"),
        ]
        .iter()
        .chain(config)
        {
            git(&dir, &["config", key, value]);
        }
        std::fs::write(dir.join(".gitattributes"), attributes).unwrap();
        let [one, two] = ["one", "two"].map(|text| {
            for (name, bytes) in files(text) {
                let bytes = crate::git::as_git_writes(&dir, name, &bytes);
                std::fs::write(dir.join(name), bytes).unwrap();
            }
            let executable = std::os::unix::fs::PermissionsExt::from_mode(0o755);
            std::fs::set_permissions(dir.join("f.crlf"), executable).unwrap();
            commit_all(&dir, text)
        });
        Self { tmp, dir, one, two }
    }

    pub(super) fn try_go(&self, to: &CommitId) -> Result<(), VcsError> {
        let mut session = Session::open(&self.dir)?;
        let settle = Settle::at(On::Detached { at: to.clone() });
        session.settle(settle, Said::of("test"))
    }

    pub(super) fn go(&self, to: &CommitId) {
        self.try_go(to).unwrap();
    }

    pub(super) fn head(&self) -> CommitId {
        CommitId::parse(&git(&self.dir, &["rev-parse", "HEAD"])).unwrap()
    }

    pub(super) fn git_status(&self) -> String {
        git(&self.dir, &["status", "--porcelain"])
    }

    pub(super) fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.dir.join(name)).unwrap()
    }

    /// Write each file anew as it is, so that whoever compares must read it.
    fn touch(&self) {
        for (name, _) in files("") {
            std::fs::write(self.dir.join(name), self.read(name)).unwrap();
        }
    }

    fn break_the_filter(&self, broken: bool) {
        let mark = self.tmp.path().join("kept").join("broken");
        match broken {
            true => std::fs::write(mark, "").unwrap(),
            false => std::fs::remove_file(mark).unwrap(),
        }
    }

    /// jj saved its state in a later millisecond than it wrote any file in: it
    /// reads a file again that is no older than the state.
    fn assert_settled(&self) {
        let written = |at: PathBuf| {
            let at = std::fs::metadata(at).unwrap().modified().unwrap();
            at.duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        };
        let state = written(self.dir.join(".jj").join("working_copy").join("tree_state"));
        for (name, _) in files("") {
            assert!(written(self.dir.join(name)) < state, "{name}");
        }
    }

    /// The files hold `text`'s as git writes them, and neither git nor rwv
    /// finds an edit.
    fn assert_holds(&self, text: &str) {
        self.assert_stands(files(text).map(|(name, file)| (name, self.as_git_writes(name, &file))));
    }

    /// The files hold `text`'s once a user's own jj wrote them: git takes the
    /// line ends jj left for its own, and they stay.
    fn assert_repaired(&self, text: &str) {
        self.assert_stands(files(text).map(|(name, mut file)| {
            match name {
                "f.crlf" | "f.txt" => file.retain(|byte| *byte != b'\r'),
                _ => file = self.as_git_writes(name, &file),
            }
            (name, file)
        }));
    }

    pub(super) fn as_git_writes(&self, name: &str, file: &[u8]) -> Vec<u8> {
        crate::git::as_git_writes(&self.dir, name, file)
    }

    fn assert_stands(&self, files: [(&str, Vec<u8>); 4]) {
        for (name, bytes) in files {
            assert_eq!(
                self.read(name).escape_ascii().to_string(),
                bytes.escape_ascii().to_string(),
                "{name}"
            );
        }
        self.assert_unedited();
    }

    pub(super) fn assert_unedited(&self) {
        let session = Session::open(&self.dir).unwrap();
        let head = session.commit(&self.head()).unwrap();
        assert_eq!(
            changed(&head.tree(), &session.wc().unwrap().tree()),
            [""; 0]
        );
        assert_eq!(self.git_status(), "");
    }

    pub(super) fn users_jj(&self) -> UsersJj {
        let mut stack = StackedConfig::with_defaults();
        let mut layer = ConfigLayer::empty(ConfigSource::User);
        for key in ["user.name", "user.email", "operation.username"] {
            layer.set_value(key, "someone").unwrap();
        }
        stack.add_layer(layer);
        let settings = UserSettings::from_config_and_home_dir(stack, None).unwrap();
        let ws = DefaultWorkspaceLoaderFactory
            .create(&self.dir)
            .unwrap()
            .load(
                &settings,
                &default_backend_factories(),
                &default_working_copy_factories(),
            )
            .unwrap();
        let repo = ws.load_at_head().block_on().unwrap();
        UsersJj { ws, repo }
    }
}

pub(super) fn changed(a: &MergedTree, b: &MergedTree) -> Vec<String> {
    a.diff(b, &EverythingMatcher)
        .map(|entry| entry.path.as_internal_file_string().to_owned())
        .collect::<Vec<_>>()
        .block_on()
}

/// A user's own `jj` command: jj-lib as it comes, tracking every file.
pub(super) struct UsersJj {
    ws: Workspace,
    repo: Arc<ReadonlyRepo>,
}

impl UsersJj {
    /// `jj st`: the files it found changed, and stored.
    pub(super) fn st(mut self) -> Vec<String> {
        let name = self.ws.workspace_name().to_owned();
        let wc = self.repo.view().get_wc_commit_id(&name).unwrap();
        let wc = self.repo.store().get_commit(wc).unwrap();
        let mut locked = self.ws.start_working_copy_mutation().block_on().unwrap();
        let options = SnapshotOptions {
            base_ignores: GitIgnoreFile::empty(),
            progress: None,
            start_tracking_matcher: &EverythingMatcher,
            force_tracking_matcher: &NothingMatcher,
            max_new_file_size: u64::MAX,
        };
        let (tree, _) = locked.locked_wc().snapshot(&options).block_on().unwrap();
        let found = changed(&wc.tree(), &tree);
        if !found.is_empty() {
            let mut tx = self.repo.start_transaction();
            let now = tx.repo_mut().rewrite_commit(&wc).block_on();
            let now = now.set_tree(tree).write().block_on().unwrap();
            tx.repo_mut().set_wc_commit(name, now.id().clone()).unwrap();
            tx.repo_mut().rebase_descendants().block_on().unwrap();
            self.repo = tx.commit("snapshot working copy").block_on().unwrap();
        }
        locked.finish(self.repo.op_id().clone()).block_on().unwrap();
        found
    }

    /// `jj commit`, of the files the command found just before it.
    pub(super) fn commit(self, message: &str) -> CommitId {
        self.rewrite_and_stand_on(message, None)
    }

    /// `jj describe <of>`, and `jj new` on what it made.
    pub(super) fn describe(self, of: &CommitId, message: &str) -> CommitId {
        self.rewrite_and_stand_on(message, Some(of))
    }

    fn rewrite_and_stand_on(mut self, message: &str, of: Option<&CommitId>) -> CommitId {
        let name = self.ws.workspace_name().to_owned();
        let store = self.repo.store().clone();
        let of = match of {
            Some(of) => jj_id(of),
            None => self.repo.view().get_wc_commit_id(&name).unwrap().clone(),
        };
        let of = store.get_commit(&of).unwrap();
        let mut tx = self.repo.start_transaction();
        let made = tx.repo_mut().rewrite_commit(&of).block_on();
        let made = made.set_description(message).write().block_on().unwrap();
        tx.repo_mut().rebase_descendants().block_on().unwrap();
        let wc = tx.repo_mut().check_out(name.clone(), &made);
        let wc = wc.block_on().unwrap();
        let top = self.ws.workspace_root().to_owned();
        jj_lib::git::reset_head(tx.repo_mut(), &name, &top, (None, &wc))
            .block_on()
            .unwrap();
        tx.repo_mut().rebase_descendants().block_on().unwrap();
        self.repo = tx.commit("a jj command").block_on().unwrap();
        self.ws
            .check_out(self.repo.op_id().clone(), None, &wc)
            .block_on()
            .unwrap();
        rwv_id(made.id())
    }

    /// `jj edit <commit>`, of a commit on HEAD's.
    pub(super) fn edit(mut self, commit: &CommitId) {
        let name = self.ws.workspace_name().to_owned();
        let wc = self.repo.store().get_commit(&jj_id(commit)).unwrap();
        let mut tx = self.repo.start_transaction();
        tx.repo_mut().edit(name.clone(), &wc).block_on().unwrap();
        let top = self.ws.workspace_root().to_owned();
        jj_lib::git::reset_head(tx.repo_mut(), &name, &top, (None, &wc))
            .block_on()
            .unwrap();
        tx.repo_mut().rebase_descendants().block_on().unwrap();
        self.repo = tx.commit("edit commit").block_on().unwrap();
        self.ws
            .check_out(self.repo.op_id().clone(), None, &wc)
            .block_on()
            .unwrap();
    }

    /// `jj new <to>`.
    pub(super) fn new_on(mut self, to: &CommitId) {
        let name = self.ws.workspace_name().to_owned();
        let to = self.repo.store().get_commit(&jj_id(to)).unwrap();
        let mut tx = self.repo.start_transaction();
        let wc = tx.repo_mut().check_out(name.clone(), &to);
        let wc = wc.block_on().unwrap();
        let top = self.ws.workspace_root().to_owned();
        jj_lib::git::reset_head(tx.repo_mut(), &name, &top, (None, &wc))
            .block_on()
            .unwrap();
        tx.repo_mut().rebase_descendants().block_on().unwrap();
        self.repo = tx.commit("new empty commit").block_on().unwrap();
        self.ws
            .check_out(self.repo.op_id().clone(), None, &wc)
            .block_on()
            .unwrap();
    }
}

pub(super) fn files(text: &str) -> [(&'static str, Vec<u8>); 4] {
    [
        ("f.lfs", format!("large\n{text}\n").into_bytes()),
        ("f.crlf", format!("first\r\n{text}\r\n").into_bytes()),
        ("f.u16", utf16(&format!("h\u{e9} \u{d8}\n{text}\n"))),
        ("f.txt", format!("first\n{text}\n").into_bytes()),
    ]
}

#[test]
fn ten_rounds_of_moves_leave_git_rwv_and_a_users_own_jj_finding_nothing_changed() {
    let repo = Repo::new(&[], ATTRIBUTES);
    for round in 0..10 {
        let (to, text) = match round % 2 {
            0 => (&repo.one, "one"),
            _ => (&repo.two, "two"),
        };
        repo.go(to);
        repo.assert_settled();
        assert_eq!(repo.users_jj().st(), [""; 0], "round {round}");
        repo.assert_holds(text);
        repo.touch();
        repo.assert_holds(text);
    }
}

#[test]
fn under_autocrlf_text_is_converted_and_a_binary_with_a_late_nul_is_not() {
    let repo = Repo::new(&[("core.autocrlf", "true")], "f.lfs -text\nf.u16 -text\n");
    let late_nul = [&b"0123456789abcde\r\n".repeat(600)[..], b"\0\n"].concat();
    std::fs::write(repo.dir.join("late.bin"), &late_nul).unwrap();
    let three = commit_all(&repo.dir, "three");
    repo.go(&repo.one);
    assert_eq!(repo.read("f.txt"), b"first\r\none\r\n");
    assert_eq!(repo.users_jj().st(), [""; 0]);
    repo.go(&three);
    assert_eq!(repo.users_jj().st(), [""; 0]);
    assert!(repo.read("late.bin") == late_nul);
    repo.touch();
    std::fs::write(repo.dir.join("late.bin"), &late_nul).unwrap();
    repo.assert_unedited();
}

#[test]
fn an_edit_is_stored_as_git_stores_it() {
    let repo = Repo::new(&[], ATTRIBUTES);
    for (name, bytes) in files("one") {
        std::fs::write(repo.dir.join(name), bytes).unwrap();
    }
    let session = Session::open(&repo.dir).unwrap();
    let one = session.commit(&repo.one).unwrap();
    assert_eq!(changed(&one.tree(), &session.wc().unwrap().tree()), [""; 0]);
}

#[test]
fn a_filter_that_fails_stops_a_move_before_anything_moves() {
    let repo = Repo::new(&[], ATTRIBUTES);
    Session::open(&repo.dir).unwrap();
    repo.break_the_filter(true);
    let refused = repo.try_go(&repo.one).unwrap_err();
    assert!(format!("{refused:#}").contains("f.lfs"), "{refused:#}");
    assert_eq!(repo.head(), repo.two);
    repo.break_the_filter(false);
    repo.assert_holds("two");
    let smudges = || {
        let runs = std::fs::read_to_string(repo.tmp.path().join("kept").join("runs")).unwrap();
        runs.lines().filter(|run| *run == "smudge").count()
    };
    let before = smudges();
    repo.go(&repo.one);
    assert_eq!(smudges(), before + 1);
    repo.assert_holds("one");
}

#[test]
fn an_encoding_git_does_not_know_is_refused_by_name_before_anything_moves() {
    let repo = Repo::new(&[], ATTRIBUTES);
    std::fs::write(repo.dir.join("f.odd"), "odd\n").unwrap();
    git(&repo.dir, &["add", "f.odd"]);
    git(&repo.dir, &["update-index", "--assume-unchanged", "f.odd"]);
    let attributes = format!("{ATTRIBUTES}*.odd working-tree-encoding=NONSENSE\n");
    std::fs::write(repo.dir.join(".gitattributes"), attributes).unwrap();
    let three = commit_all(&repo.dir, "three");
    git(
        &repo.dir,
        &["checkout", "-q", "--detach", repo.two.as_str()],
    );

    let refused = format!("{:#}", repo.try_go(&three).unwrap_err());

    assert!(refused.contains("f.odd"), "{refused}");
    assert!(
        refused.contains("working-tree-encoding=NONSENSE"),
        "{refused}"
    );
    assert_eq!(repo.head(), repo.two);
    assert!(!repo.dir.join("f.odd").exists());
    repo.assert_holds("two");
}

#[test]
fn a_file_is_written_by_the_attributes_of_the_commit_moved_to() {
    let repo = Repo::new(&[], ATTRIBUTES);
    let attributes = format!("{ATTRIBUTES}*.txt text eol=crlf\n");
    std::fs::write(repo.dir.join(".gitattributes"), attributes).unwrap();
    std::fs::write(repo.dir.join("f.txt"), "third\r\n").unwrap();
    let three = commit_all(&repo.dir, "three");
    repo.go(&repo.one);
    repo.assert_holds("one");
    repo.go(&three);
    assert_eq!(repo.read("f.txt"), b"third\r\n");
    repo.assert_unedited();
    repo.go(&repo.two);
    repo.assert_holds("two");
}

#[test]
fn a_conflict_is_shown_in_each_files_own_form_and_stays_one() {
    let repo = Repo::new(&[], ATTRIBUTES);
    git(
        &repo.dir,
        &["checkout", "-q", "--detach", repo.one.as_str()],
    );
    for (name, bytes) in files("other") {
        std::fs::write(repo.dir.join(name), bytes).unwrap();
    }
    let other = commit_all(&repo.dir, "other");
    let conflicted = {
        let mut session = Session::open(&repo.dir).unwrap();
        let side = |id: &CommitId, label: &str| {
            let commit = session.commit(id).unwrap();
            (commit.tree(), label.to_owned())
        };
        let tree = MergedTree::merge(Merge::from_vec(vec![
            side(&other, "ours"),
            side(&repo.one, "base"),
            side(&repo.two, "theirs"),
        ]))
        .block_on()
        .unwrap();
        let mut tx = session.transaction();
        let made = tx.repo_mut().new_commit(vec![jj_id(&other)], tree);
        let made = made.detach().write_hidden().block_on().unwrap();
        let settle = Settle {
            files: Some(rwv_id(made.id())),
            ..Settle::at(On::Detached { at: other.clone() })
        };
        session.settle(settle, Said::of("test")).unwrap();
        rwv_id(made.id())
    };
    repo.assert_settled();

    let crlf = String::from_utf8(repo.read("f.crlf")).unwrap();
    assert!(crlf.contains("<<<<<<< ours\r\nother\r\n"), "{crlf:?}");
    assert!(!crlf.replace("\r\n", "").contains('\n'), "{crlf:?}");
    let wide = repo.read("f.u16");
    let begins = utf16("h\u{e9} \u{d8}\n<<<<<<< ours\nother\n");
    assert!(wide.starts_with(&repo.as_git_writes("f.u16", &begins)));
    assert!(repo.read("f.lfs").starts_with(b"<<<<<<< ours\npointer "));
    for touched in [false, true] {
        if touched {
            repo.touch();
        }
        let session = Session::open(&repo.dir).unwrap();
        let was = session.commit(&conflicted).unwrap().tree();
        let now = session.wc().unwrap().tree();
        assert_eq!(changed(&was, &now), [""; 0]);
        assert_eq!(now.conflicts().count().block_on(), 4);
    }

    for (name, bytes) in files("two") {
        std::fs::write(repo.dir.join(name), bytes).unwrap();
    }
    let session = Session::open(&repo.dir).unwrap();
    let two = session.commit(&repo.two).unwrap();
    assert_eq!(changed(&two.tree(), &session.wc().unwrap().tree()), [""; 0]);
}

#[test]
fn of_what_a_users_own_jj_wrote_only_what_git_cannot_use_is_written_anew_and_once() {
    let repo = Repo::new(&LineEndings::VERBATIM, ATTRIBUTES);
    repo.go(&repo.one);
    repo.touch();
    assert_eq!(repo.users_jj().st(), ["f.crlf", "f.lfs", "f.u16"]);
    repo.assert_holds("one");

    repo.users_jj().new_on(&repo.two);
    assert_eq!(repo.read("f.crlf"), b"first\ntwo\n");
    Session::open(&repo.dir).unwrap();
    repo.assert_repaired("two");

    let as_stored = git(&repo.dir, &["show", "HEAD:f.lfs"]);
    std::fs::write(repo.dir.join("f.lfs"), &as_stored).unwrap();
    Session::open(&repo.dir).unwrap();
    assert_eq!(repo.read("f.lfs"), as_stored.as_bytes());
}

#[test]
fn a_file_git_reads_as_the_one_it_would_write_stays_as_a_users_own_jj_wrote_it() {
    let attributes = "f.crlf ident\n*.auto text=auto eol=crlf\n*.id ident\n";
    let repo = Repo::new(&[], &format!("{ATTRIBUTES}{attributes}"));
    let as_stored = [
        ("f.crlf", "$Id$\nthree\n"),
        ("f.auto", "three\n"),
        ("f.id", "$Id$\nthree\n"),
    ];
    for (name, text) in as_stored {
        std::fs::write(repo.dir.join(name), text).unwrap();
    }
    let three = commit_all(&repo.dir, "three");
    git(
        &repo.dir,
        &["checkout", "-q", "--detach", repo.two.as_str()],
    );
    Session::open(&repo.dir).unwrap();

    repo.users_jj().new_on(&three);

    for _ in 0..2 {
        repo.assert_unedited();
        for (name, text) in as_stored {
            assert_eq!(repo.read(name), text.as_bytes(), "{name}");
        }
    }
}

/// `dir` moved out of the checkout with a link in its place, as an operator
/// puts a directory on another disk; `e` in it holds `bytes`.
fn link_away(repo: &Repo, bytes: &[u8]) -> PathBuf {
    let outside = repo.tmp.path().join("outside");
    std::fs::rename(repo.dir.join("dir"), &outside).unwrap();
    std::fs::write(outside.join("e"), bytes).unwrap();
    std::os::unix::fs::symlink(&outside, repo.dir.join("dir")).unwrap();
    outside.join("e")
}

fn with_a_directory(attribute: &str) -> (Repo, CommitId) {
    let repo = Repo::new(&[], &format!("{ATTRIBUTES}dir/e {attribute}\n"));
    std::fs::create_dir(repo.dir.join("dir")).unwrap();
    std::fs::write(repo.dir.join("dir").join("e"), utf16("kept\n")).unwrap();
    let three = commit_all(&repo.dir, "three");
    (repo, three)
}

#[test]
fn a_repair_writes_nothing_through_a_linked_directory() {
    let (repo, three) = with_a_directory("text working-tree-encoding=UTF-16");
    repo.go(&repo.one);
    repo.users_jj().new_on(&three);
    assert_eq!(repo.read("dir/e"), b"kept\n");
    let outside = link_away(&repo, b"kept\n");

    Session::open(&repo.dir).unwrap();

    assert_eq!(std::fs::read(outside).unwrap(), b"kept\n");
    assert_eq!(repo.git_status(), " D dir/e\n?? dir");
}

#[test]
fn a_file_behind_a_linked_directory_reads_as_deleted() {
    let (repo, three) = with_a_directory("text working-tree-encoding=UTF-16");
    let kept = utf16("kept\n");
    let outside = link_away(&repo, &kept);

    let gix = super::gix_at(&repo.dir).unwrap();
    let edits = super::present::status::edits(&gix, Some(&three), false).unwrap();
    let found: Vec<_> = edits
        .iter()
        .map(|e| (e.path.as_str(), e.kind.clone()))
        .collect();

    assert_eq!(
        found,
        [
            ("dir/e", crate::vcs::EditKind::Removed),
            ("dir", crate::vcs::EditKind::Untracked)
        ]
    );
    assert_eq!(repo.git_status(), " D dir/e\n?? dir");
    assert_eq!(std::fs::read(outside).unwrap(), kept);
}

/// Another process that opens a session on `dir`, held at a pause point.
#[cfg(feature = "test-pause")]
struct Opening {
    process: std::process::Child,
    handshake: PathBuf,
    _driver: std::fs::File,
}

#[cfg(feature = "test-pause")]
const OPENED_BY_ANOTHER: &str = "RWV_TEST_SESSION_DIR";

#[cfg(feature = "test-pause")]
impl Opening {
    /// Runs the test `name` again in a process of its own, for the part of it
    /// that `is_this_process` guards.
    #[expect(
        clippy::disallowed_methods,
        reason = "a test acting as the process that holds the lock another rwv meets"
    )]
    fn held_at(point: &str, repo: &Repo, name: &str) -> Self {
        let handshake = repo.tmp.path().join("handshake");
        std::fs::create_dir(&handshake).unwrap();
        let driver = std::fs::File::create(handshake.join("driver")).unwrap();
        driver.lock().unwrap();
        let mut process = crate::test_env::command(std::env::current_exe().unwrap())
            .args(["--exact", &format!("jj::converting_tests::{name}")])
            .env(OPENED_BY_ANOTHER, &repo.dir)
            .env("RWV_TEST_PAUSE", format!("{point}@{}", handshake.display()))
            .spawn()
            .unwrap();
        while !handshake.join("paused").exists() {
            assert_eq!(process.try_wait().unwrap(), None, "never came to {point}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Self {
            process,
            handshake,
            _driver: driver,
        }
    }

    fn is_this_process() -> bool {
        let Some(dir) = std::env::var_os(OPENED_BY_ANOTHER) else {
            return false;
        };
        Session::open(Path::new(&dir)).unwrap();
        true
    }

    fn kill(mut self) {
        self.process.kill().unwrap();
        self.process.wait().unwrap();
    }

    fn go_on(mut self) {
        std::fs::write(self.handshake.join("release"), "").unwrap();
        assert!(self.process.wait().unwrap().success());
    }
}

pub(super) fn note_of(repo: &Repo) -> crate::state_file::StatePath {
    let git = super::gix_at(&repo.dir).unwrap();
    crate::state_file::StateFile::StoreNote.in_dir(git.common_dir())
}

#[cfg(feature = "test-pause")]
#[test]
fn a_repair_killed_at_any_point_is_finished_by_the_next_open() {
    if Opening::is_this_process() {
        return;
    }
    for point in [
        "repair-file-converted",
        "repair-file-replaced",
        "repair-index-told",
    ] {
        let repo = Repo::new(&[], ATTRIBUTES);
        repo.go(&repo.one);
        repo.users_jj().new_on(&repo.two);
        assert_eq!(repo.git_status(), "", "{point}");
        let name = "a_repair_killed_at_any_point_is_finished_by_the_next_open";
        Opening::held_at(point, &repo, name).kill();
        let note = note_of(&repo);
        assert!(note.exists(), "{point}");
        assert_eq!(
            repo.read("f.lfs").starts_with(b"pointer "),
            point == "repair-file-converted"
        );

        Session::open(&repo.dir).unwrap();

        assert!(!note.exists(), "{point}");
        assert!(!repo.dir.join(".jj/rwv-repaired").exists(), "{point}");
        repo.assert_repaired("two");
        assert_eq!(repo.users_jj().st(), [""; 0], "{point}");
    }
}

#[test]
fn a_repair_whose_filter_or_write_fails_changes_nothing_and_is_made_by_the_next_open() {
    for fails_at in ["filter", "repair-file-replaced", "repair-index-told"] {
        let repo = Repo::new(&[], ATTRIBUTES);
        repo.go(&repo.one);
        repo.users_jj().new_on(&repo.two);
        let stands = || {
            let mut all: Vec<Vec<u8>> = files("").iter().map(|(name, _)| repo.read(name)).collect();
            all.push(repo.read(".git/index"));
            all.push(repo.read(".jj/working_copy/tree_state"));
            all.push(git(&repo.dir, &["for-each-ref"]).into_bytes());
            all
        };
        let before = stands();
        match fails_at {
            "filter" => repo.break_the_filter(true),
            step => meanwhile(step, || Err(super::failed("repair", "a test fails it"))),
        }

        assert!(Session::open(&repo.dir).is_err(), "{fails_at}");

        assert!(stands() == before, "{fails_at} left something written");
        assert!(!note_of(&repo).exists());
        if fails_at == "filter" {
            repo.break_the_filter(false);
        }
        Session::open(&repo.dir).unwrap();
        repo.assert_repaired("two");
        assert_eq!(repo.users_jj().st(), [""; 0], "{fails_at}");
    }
}

#[cfg(feature = "test-pause")]
#[test]
fn an_edit_made_before_a_file_is_repaired_is_not_written_over() {
    if Opening::is_this_process() {
        return;
    }
    let repo = Repo::new(&[], ATTRIBUTES);
    repo.go(&repo.one);
    repo.users_jj().new_on(&repo.two);

    let name = "an_edit_made_before_a_file_is_repaired_is_not_written_over";
    let repairing = Opening::held_at("repair-file-converted", &repo, name);
    assert!(repo.read("f.lfs").starts_with(b"pointer "));
    std::fs::write(repo.dir.join("f.lfs"), "large\nTWO\n").unwrap();
    // git reads a file again that is dated in the second its index is.
    std::thread::sleep(std::time::Duration::from_secs(1));
    repairing.go_on();

    assert_eq!(repo.read("f.lfs"), b"large\nTWO\n");
    assert_eq!(repo.git_status(), " M f.lfs");
}

#[cfg(feature = "test-pause")]
#[test]
fn an_edit_made_as_a_file_is_repaired_stays_one_to_git() {
    if Opening::is_this_process() {
        return;
    }
    let repo = Repo::new(&[], ATTRIBUTES);
    repo.go(&repo.one);
    repo.users_jj().new_on(&repo.two);
    let as_jj_left_it = std::fs::File::open(repo.dir.join("f.lfs")).unwrap();

    let name = "an_edit_made_as_a_file_is_repaired_stays_one_to_git";
    let repairing = Opening::held_at("repair-file-replaced", &repo, name);
    assert_eq!(repo.read("f.lfs"), b"large\ntwo\n");
    let left = std::io::read_to_string(as_jj_left_it).unwrap();
    assert!(left.starts_with("pointer "), "written over: {left}");
    std::fs::write(repo.dir.join("f.lfs"), "large\nTWO\n").unwrap();
    // git reads a file again that is dated in the second its index is.
    std::thread::sleep(std::time::Duration::from_secs(1));
    repairing.go_on();

    assert_eq!(repo.git_status(), " M f.lfs");
    assert_eq!(repo.read("f.lfs"), b"large\nTWO\n");
}

#[test]
fn each_utf_encoding_reads_and_writes_the_files_git_does() {
    let repo = Repo::new(&[], ATTRIBUTES);
    let text = "h\u{e9} \u{d8}\u{1F600}\nnext\n";
    for (n, encoding) in [
        "UTF-16",
        "UTF-16LE",
        "UTF-16BE",
        "UTF-16LE-BOM",
        "UTF-32",
        "UTF-32LE",
        "UTF-32BE",
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("f{n}.wide");
        let attributes = format!("*.wide text working-tree-encoding={encoding} eol=crlf\n");
        std::fs::write(repo.dir.join(".gitattributes"), attributes).unwrap();
        let blob = repo.tmp.path().join("blob");
        std::fs::write(&blob, text).unwrap();
        let blob = git(
            &repo.dir,
            &["hash-object", "-w", "--no-filters", blob.to_str().unwrap()],
        );
        let entry = format!("100644,{blob},{name}");
        git(&repo.dir, &["update-index", "--add", "--cacheinfo", &entry]);
        git(&repo.dir, &["checkout-index", "-f", &name]);
        let by_git = repo.read(&name);

        let gix = super::gix_at(&repo.dir).unwrap();
        let index = super::present::index::open(&gix).unwrap();
        let stored = || super::present::index::stored(&gix, &index, &name).unwrap();
        assert_eq!(stored().unwrap().1.to_string(), blob, "{encoding}");
        let by_rwv = super::present::filters::Converter::of_checkout(&gix)
            .unwrap()
            .written(&name, text.as_bytes())
            .unwrap();
        assert_eq!(
            by_rwv.escape_ascii().to_string(),
            by_git.escape_ascii().to_string(),
            "{encoding}"
        );
        std::fs::write(repo.dir.join(&name), &by_rwv).unwrap();
        git(&repo.dir, &["add", &name]);
        let added = git(&repo.dir, &["rev-parse", &format!(":{name}")]);
        assert_eq!(added, blob, "{encoding}");
    }
}
