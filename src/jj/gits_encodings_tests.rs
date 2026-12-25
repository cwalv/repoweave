use super::along_tests::moves;
use super::converting_tests::{changed, commit_all, git, Repo, ATTRIBUTES};
use super::engine::{jj_id, rwv_id, tree_id, Session, Settle};
use super::present::filters::Converter;
use super::write::Said;
use super::JjVcs;
use crate::vcs::{CommitId, On, Range, Vcs as _, VcsError};
use futures::StreamExt as _;
use jj_lib::merge::Merge;
use jj_lib::merged_tree::MergedTree;
use pollster::FutureExt as _;

const ENCODED: &str = "f.latin working-tree-encoding=ISO-8859-1\n\
                       g.latin text eol=crlf working-tree-encoding=ISO-8859-1\n\
                       f.jp working-tree-encoding=CP932\n";

fn files(text: &str) -> [(&'static str, Vec<u8>); 4] {
    let file = |start: &[u8], end: &str| [start, text.as_bytes(), end.as_bytes()].concat();
    [
        ("f.latin", file(b"h\xe9 ", "\n")),
        ("g.latin", file(b"h\xe9 ", "\r\n")),
        ("f.jp", file(b"\x82\xa0 ", "\n")),
        ("f.crlf", file(b"first\r\n", "\r\n")),
    ]
}

/// A repository whose commits `three` and `four` hold different text in files
/// of encodings git alone converts and in one jj leaves unconverted, standing
/// on `four`.
struct Encoded {
    repo: Repo,
    three: CommitId,
    four: CommitId,
}

impl Encoded {
    fn new() -> Self {
        let repo = Repo::new(&[], &format!("{ATTRIBUTES}{ENCODED}"));
        let [three, four] = ["three", "four"].map(|text| {
            write(&repo, text);
            commit_all(&repo.dir, text)
        });
        Self { repo, three, four }
    }

    fn assert_holds(&self, text: &str) {
        for (name, bytes) in files(text) {
            let bytes = self.repo.as_git_writes(name, &bytes);
            assert_eq!(
                self.repo.read(name).escape_ascii().to_string(),
                bytes.escape_ascii().to_string(),
                "{name}"
            );
        }
        self.repo.assert_unedited();
    }

    /// A commit on `four` whose file `name` holds `bytes`, checked out.
    fn with(&self, name: &str, bytes: &[u8]) -> CommitId {
        let four = self.four.as_str();
        git(&self.repo.dir, &["checkout", "-q", "--detach", four]);
        std::fs::write(self.repo.dir.join(name), bytes).unwrap();
        commit_all(&self.repo.dir, name)
    }

    /// `theirs` merged into `ours`, in conflict.
    fn merged(&self, session: &Session, ours: &CommitId, theirs: &CommitId) -> MergedTree {
        let side = |id: &CommitId, label: &str| {
            let commit = session.commit(id).unwrap();
            (commit.tree(), label.to_owned())
        };
        MergedTree::merge(Merge::from_vec(vec![
            side(ours, "ours"),
            side(&self.four, "base"),
            side(theirs, "theirs"),
        ]))
        .block_on()
        .unwrap()
    }

    /// Stand on `ours` with `theirs` merged into it, in conflict.
    fn stop_between(&self, ours: &CommitId, theirs: &CommitId) -> Result<(), VcsError> {
        let mut session = Session::open(&self.repo.dir)?;
        let tree = self.merged(&session, ours, theirs);
        let mut tx = session.transaction();
        let made = tx.repo_mut().new_commit(vec![jj_id(ours)], tree);
        let made = made.detach().write_hidden().block_on().unwrap();
        let settle = Settle {
            files: Some(rwv_id(made.id())),
            ..Settle::at(On::Detached { at: ours.clone() })
        };
        session.settle(settle, Said::of("test"))
    }
}

fn write(repo: &Repo, text: &str) {
    for (name, bytes) in files(text) {
        let bytes = repo.as_git_writes(name, &bytes);
        std::fs::write(repo.dir.join(name), bytes).unwrap();
    }
}

#[test]
fn a_file_only_git_converts_stops_nothing_after_a_users_own_jj_command() {
    let e = Encoded::new();
    drop(Session::open(&e.repo.dir).unwrap());
    e.assert_holds("four");

    e.repo.users_jj().describe(&e.four, "said otherwise");
    drop(Session::open(&e.repo.dir).unwrap());
    e.assert_holds("four");

    e.repo.users_jj().new_on(&e.four);
    drop(Session::open(&e.repo.dir).unwrap());
    e.assert_holds("four");

    write(&e.repo, "four");
    let stored = e.repo.users_jj().st();
    assert!(stored.contains(&"f.latin".to_owned()), "{stored:?}");
    drop(Session::open(&e.repo.dir).unwrap());
    e.assert_holds("four");
}

#[test]
fn a_move_writes_a_file_only_git_converts_as_git_does() {
    let e = Encoded::new();
    for (to, text) in [(&e.three, "three"), (&e.four, "four")] {
        e.repo.go(to);
        assert_eq!(e.repo.users_jj().st(), [""; 0], "{text}");
        e.assert_holds(text);
    }
}

#[test]
fn an_edit_of_a_file_only_git_converts_is_stored_as_git_stores_it() {
    let e = Encoded::new();
    std::fs::write(e.repo.dir.join("f.latin"), b"h\xe9 edited\n").unwrap();
    let session = Session::open(&e.repo.dir).unwrap();
    let head = session.commit(&e.four).unwrap();
    let files = session.wc().unwrap().tree();
    assert_eq!(changed(&head.tree(), &files), ["f.latin"]);
    let stored = tree_id(&files).unwrap().to_string();
    drop(session);
    assert_eq!(e.repo.git_status(), " M f.latin");

    git(&e.repo.dir, &["commit", "-qam", "edited"]);
    assert_eq!(git(&e.repo.dir, &["rev-parse", "HEAD^{tree}"]), stored);
}

#[test]
fn a_file_in_an_encoding_git_does_not_know_stops_nothing_until_it_is_edited() {
    let repo = Repo::new(&[], ATTRIBUTES);
    std::fs::write(repo.dir.join("f.odd"), "odd\n").unwrap();
    let three = commit_all(&repo.dir, "three");
    drop(Session::open(&repo.dir).unwrap());
    let attributes = repo.dir.join(".git").join("info").join("attributes");
    std::fs::write(attributes, "f.odd working-tree-encoding=NONSENSE\n").unwrap();

    repo.users_jj().new_on(&three);
    drop(Session::open(&repo.dir).unwrap());
    std::fs::write(repo.dir.join("f.odd"), "odd\n").unwrap();
    repo.users_jj().new_on(&three);
    repo.assert_unedited();
    assert_eq!(repo.read("f.odd"), b"odd\n");

    std::fs::write(repo.dir.join("f.odd"), "edited\n").unwrap();
    let Err(refused) = Session::open(&repo.dir) else {
        panic!("an edit git cannot store was taken in")
    };
    let refused = format!("{refused:#}");
    assert!(refused.contains("store f.odd"), "{refused}");
    assert!(
        refused.contains("working-tree-encoding=NONSENSE"),
        "{refused}"
    );
    assert_eq!(repo.read("f.odd"), b"edited\n");
}

#[test]
fn a_file_its_encoding_does_not_read_is_named_with_what_to_do_and_git_refuses_it_too() {
    let bad: [(&str, &[u8]); 4] = [
        ("UTF-16", b"m\0i\0\n\0"),
        ("Shift_JIS", b"\x82\n"),
        ("US-ASCII", b"h\xe9\n"),
        ("NONSENSE", b"h\n"),
    ];
    for (name, bytes) in bad {
        let repo = Repo::new(&[], &format!("f working-tree-encoding={name}\n"));
        std::fs::write(repo.dir.join("f"), bytes).unwrap();
        let by_git = crate::git::git_command_in_test()
            .args(["add", "f"])
            .current_dir(&repo.dir)
            .output()
            .unwrap();
        assert!(!by_git.status.success(), "{name}: {by_git:?}");

        let opened = gix::open(&repo.dir).unwrap();
        let mut converter = Converter::of_checkout(&opened).unwrap();
        let refused = format!("{:#}", converter.stored("f", &mut &bytes[..]).unwrap_err());
        for part in [
            "store f as git does: git cannot store it either",
            &format!("working-tree-encoding={name}: "),
            "Save it in that encoding or correct the attribute, then run the command again",
        ] {
            assert!(refused.contains(part), "{part}: {refused}");
        }
    }
}

#[test]
fn what_a_users_own_jj_wrote_as_git_stores_it_is_left_and_git_can_write_it_anew() {
    let e = Encoded::new();
    drop(Session::open(&e.repo.dir).unwrap());
    let encoded = ["f.latin", "g.latin", "f.jp"];
    e.repo.users_jj().new_on(&e.three);
    let as_jj_left_them = encoded.map(|name| e.repo.read(name));
    assert_eq!(as_jj_left_them[0], "h\u{e9} three\n".as_bytes());
    let by_git = e.repo.git_status();
    for name in ["f.latin", "g.latin"] {
        assert!(by_git.contains(&format!("M {name}")), "{by_git}");
    }

    for _ in 0..2 {
        let session = Session::open(&e.repo.dir).unwrap();
        assert_eq!(encoded.map(|name| e.repo.read(name)), as_jj_left_them);
        assert_eq!(e.repo.read("f.crlf"), b"first\nthree\n");
        let head = session.commit(&e.three).unwrap();
        assert_eq!(
            changed(&head.tree(), &session.wc().unwrap().tree()),
            ["f.latin", "g.latin"]
        );
    }

    for name in encoded.into_iter().chain(["f.crlf"]) {
        std::fs::remove_file(e.repo.dir.join(name)).unwrap();
        git(&e.repo.dir, &["checkout", "--", name]);
    }
    e.assert_holds("three");
}

#[test]
fn a_conflict_in_another_file_is_shown_beside_a_file_only_git_converts() {
    let e = Encoded::new();
    let theirs = e.with("f.txt", b"first\ntheirs\n");
    let ours = e.with("f.txt", b"first\nours\n");

    e.stop_between(&ours, &theirs).unwrap();

    let shown = String::from_utf8(e.repo.read("f.txt")).unwrap();
    let ours = e.repo.as_git_writes("f.txt", b"<<<<<<< ours\nours\n");
    assert!(
        shown.contains(std::str::from_utf8(&ours).unwrap()),
        "{shown}"
    );
    let four = e.repo.as_git_writes("f.latin", b"h\xe9 four\n");
    assert_eq!(e.repo.read("f.latin"), four);
    let session = Session::open(&e.repo.dir).unwrap();
    let conflicts = session.wc().unwrap().tree().conflicts().count().block_on();
    assert_eq!(conflicts, 1);
}

#[test]
fn a_conflict_in_a_file_only_git_converts_is_refused_by_name_before_anything_moves() {
    let e = Encoded::new();
    let theirs = e.with("f.latin", b"h\xe9 theirs\n");
    let ours = e.with("f.latin", b"h\xe9 ours\n");

    let refused = format!("{:#}", e.stop_between(&ours, &theirs).unwrap_err());

    assert!(refused.contains("the conflict in f.latin"), "{refused}");
    assert!(
        refused.contains("working-tree-encoding=ISO-8859-1"),
        "{refused}"
    );
    assert_eq!(e.repo.head(), ours);
    assert_eq!(e.repo.read("f.latin"), b"h\xe9 ours\n");
    e.repo.assert_unedited();
}

#[test]
fn a_conflict_a_users_own_jj_wrote_in_a_file_only_git_converts_stays_as_it_is() {
    let e = Encoded::new();
    let theirs = e.with("f.latin", b"h\xe9 theirs\n");
    let ours = e.with("f.latin", b"h\xe9 ours\n");
    let session = Session::open(&e.repo.dir).unwrap();
    let tree = e.merged(&session, &ours, &theirs);
    let was = tree.tree_ids().clone();
    let mut tx = session.transaction();
    let made = tx.repo_mut().new_commit(vec![jj_id(&ours)], tree);
    let made = rwv_id(made.write().block_on().unwrap().id());
    tx.commit("a conflict").block_on().unwrap();
    drop(session);
    e.repo.users_jj().edit(&made);
    let shown = e.repo.read("f.latin");
    assert!(shown.starts_with(b"<<<<<<<"), "{}", shown.escape_ascii());

    let session = Session::open(&e.repo.dir).unwrap();

    assert_eq!(session.wc().unwrap().tree().tree_ids(), &was);
    assert_eq!(e.repo.read("f.latin"), shown);
}

/// Five lines in ISO-8859-1, the first and the last as given.
fn five_lines(first: &str, last: &str) -> Vec<u8> {
    [
        &b"h\xe9 "[..],
        first.as_bytes(),
        b"\n2\n3\n4\nh\xe9 ",
        last.as_bytes(),
        b"\n",
    ]
    .concat()
}

/// `topic` checked out with the edit `mine` in f.latin, and the commits it is at
/// and is to move to, of another first line.
fn on_topic(e: &Encoded, mine: &[u8]) -> (CommitId, CommitId) {
    let dir = &e.repo.dir;
    let from = e.with("f.latin", &five_lines("1", "5"));
    std::fs::write(dir.join("f.latin"), five_lines("in", "5")).unwrap();
    let to = commit_all(dir, "comes in");
    git(dir, &["checkout", "-q", "-B", "topic", from.as_str()]);
    std::fs::write(dir.join("f.latin"), mine).unwrap();
    (from, to)
}

#[test]
fn an_edit_of_a_file_only_git_converts_moves_along_with_its_branch() {
    let e = Encoded::new();
    let (from, to) = on_topic(&e, &five_lines("1", "mine"));

    assert_eq!(moves(&e.repo.dir, &from, &to).unwrap(), [""; 0]);

    assert_eq!(e.repo.head(), to);
    let both = e.repo.as_git_writes("f.latin", &five_lines("in", "mine"));
    assert_eq!(e.repo.read("f.latin"), both);
    assert_eq!(e.repo.git_status(), " M f.latin");
}

#[test]
fn an_edit_that_conflicts_in_a_file_only_git_converts_is_refused_with_nothing_written() {
    let e = Encoded::new();
    let mine = five_lines("mine", "5");
    let (from, to) = on_topic(&e, &mine);
    let index = |repo: &Repo| git(&repo.dir, &["ls-files", "--stage"]);
    let before = index(&e.repo);

    let refused = format!("{:#}", moves(&e.repo.dir, &from, &to).unwrap_err());

    assert!(refused.contains("the conflict in f.latin"), "{refused}");
    assert_eq!(e.repo.head(), from);
    assert_eq!(
        git(&e.repo.dir, &["symbolic-ref", "HEAD"]),
        "refs/heads/topic"
    );
    assert_eq!(e.repo.read("f.latin"), mine);
    assert_eq!(index(&e.repo), before);
    assert_eq!(e.repo.git_status(), " M f.latin");
    Session::open(&e.repo.dir).unwrap();
    assert_eq!(e.repo.read("f.latin"), mine);
}

#[test]
fn a_file_only_git_converts_that_a_jj_command_committed_as_it_stood_is_not_landed() {
    let e = Encoded::new();
    drop(Session::open(&e.repo.dir).unwrap());
    std::fs::write(e.repo.dir.join("f.latin"), b"h\xe9 raw\n").unwrap();
    assert_eq!(e.repo.users_jj().st(), ["f.latin"]);
    let raw = e.repo.users_jj().commit("raw");

    let store = JjVcs.open_store(&e.repo.dir).unwrap();
    let refused = store.refuse_unconverted(&Range::beyond(&raw, &e.four));

    let refused = format!("{:#}", refused.unwrap_err());
    assert!(refused.contains("it holds f.latin as "), "{refused}");
    store.refuse_unconverted(&Range::only(&e.four)).unwrap();
}

/// Git's own guard against an edit its index cannot show: an entry as new as
/// the index is read again.
#[test]
fn an_edit_of_the_same_length_made_as_the_index_was_written_is_stored() {
    let e = Encoded::new();
    // The one time of a file nothing can set.
    git(&e.repo.dir, &["config", "core.trustctime", "false"]);
    let (file, index) = (e.repo.dir.join("f.latin"), e.repo.dir.join(".git/index"));
    let tick = std::fs::metadata(&file).unwrap().modified().unwrap();
    std::fs::write(&file, b"h\xe9 five\n").unwrap();
    for at in [&file, &index] {
        let at = std::fs::File::options().write(true).open(at).unwrap();
        at.set_modified(tick).unwrap();
    }

    let session = Session::open(&e.repo.dir).unwrap();

    let head = session.commit(&e.four).unwrap();
    let files = session.wc().unwrap().tree();
    assert_eq!(changed(&head.tree(), &files), ["f.latin"]);
    assert_eq!(e.repo.git_status(), " M f.latin");
}

/// gix goes by the name Shift-JIS as git does, so no git is asked.
#[test]
fn a_file_of_an_encoding_rwv_converts_itself_is_written_anew_after_a_users_own_jj() {
    let repo = Repo::new(&[], "f.sjis working-tree-encoding=SHIFT-JIS\n");
    let encoded = b"\x82\xa0 three\n";
    std::fs::write(repo.dir.join("f.sjis"), encoded).unwrap();
    let three = commit_all(&repo.dir, "three");
    git(&repo.dir, &["checkout", "-q", repo.two.as_str()]);
    drop(Session::open(&repo.dir).unwrap());
    repo.users_jj().new_on(&three);
    assert_eq!(repo.read("f.sjis"), "\u{3042} three\n".as_bytes());

    drop(Session::open(&repo.dir).unwrap());

    assert_eq!(repo.read("f.sjis"), repo.as_git_writes("f.sjis", encoded));
    repo.assert_unedited();
}

const CONVERTS_IN: &str = "RWV_TEST_CONVERTS_IN";

#[test]
fn where_no_git_is_installed_the_refusal_names_the_file() {
    if let Some(dir) = std::env::var_os(CONVERTS_IN) {
        let git = super::gix_at(std::path::Path::new(&dir)).unwrap();
        let mut converter = Converter::of_checkout(&git).unwrap();
        for done in [
            converter.stored("f.latin", &mut &b"h\xe9\n"[..]),
            converter.written("f.latin", "h\u{e9}\n".as_bytes()),
        ] {
            let refused = format!("{:#}", done.unwrap_err());
            assert!(refused.contains(" f.latin as git does"), "{refused}");
            assert!(refused.contains("spawn git"), "{refused}");
        }
        return;
    }
    let e = Encoded::new();
    let name = "jj::gits_encodings_tests::where_no_git_is_installed_the_refusal_names_the_file";
    let done = crate::test_env::command(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env(CONVERTS_IN, &e.repo.dir)
        .env("PATH", "")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&done.stdout);
    assert!(done.status.success(), "{done:?}");
    assert!(said.contains("1 passed"), "{said}");
}
