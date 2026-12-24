use super::converting_tests::{commit_all, files, git, Repo, ATTRIBUTES};
use super::engine::Session;
use super::integrate::{write, Fresh};
use super::JjVcs;
use crate::vcs::{CommitId, Range, Vcs as _, VcsError};

fn judged(repo: &Repo, tip: &CommitId) -> Result<(), VcsError> {
    let store = JjVcs.open_store(&repo.dir).unwrap();
    store.refuse_unconverted(&Range::beyond(tip, &repo.two))
}

fn assert_refused(repo: &Repo, tip: &CommitId, commit: &CommitId, path: &str) {
    let said = match judged(repo, tip) {
        Err(e) => format!("{e:#}"),
        Ok(()) => panic!("{path} as it stood on disk was let through"),
    };
    assert!(said.contains(&format!("land {}", commit.short())), "{said}");
    assert!(said.contains(&format!("it holds {path} as ")), "{said}");
}

/// `three` in the file `name`, committed with a user's own `jj`.
fn committed_with_jj(repo: &Repo, name: &str) -> CommitId {
    drop(Session::open(&repo.dir).unwrap());
    let (_, bytes) = files("three")
        .into_iter()
        .find(|(file, _)| *file == name)
        .unwrap();
    std::fs::write(repo.dir.join(name), bytes).unwrap();
    assert_eq!(repo.users_jj().st(), [name]);
    repo.users_jj().commit("three")
}

/// The copy rwv makes of `commit` as it replays it.
fn replayed(repo: &Repo, commit: &CommitId) -> CommitId {
    let session = Session::open(&repo.dir).unwrap();
    let old = session.commit(commit).unwrap();
    let fresh = Fresh {
        tree: old.tree(),
        parents: vec![repo.two.clone()],
        message: "replayed".to_owned(),
        like: Some(commit.clone()),
        author: Some(commit.clone()),
    };
    let copy = write(&session, fresh).unwrap();
    git(&repo.dir, &["update-ref", "refs/heads/copy", copy.as_str()]);
    copy
}

#[test]
fn a_file_a_jj_command_committed_unconverted_is_refused_in_rwvs_copy_of_the_commit_too() {
    for name in ["f.lfs", "f.crlf", "f.u16"] {
        let repo = Repo::new(&[], ATTRIBUTES);
        let raw = committed_with_jj(&repo, name);
        assert_refused(&repo, &raw, &raw, name);
        let copy = replayed(&repo, &raw);
        assert_ne!(copy, raw);
        assert_refused(&repo, &copy, &copy, name);
    }
}

#[test]
fn utf16_without_a_byte_order_mark_is_told_from_the_text_git_stores_for_it() {
    let repo = Repo::new(&[], "*.le text working-tree-encoding=UTF-16LE\n");
    let wide = |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    std::fs::write(repo.dir.join("f.le"), wide("four letters\n")).unwrap();
    let by_git = commit_all(&repo.dir, "by git");
    judged(&repo, &by_git).unwrap();
    drop(Session::open(&repo.dir).unwrap());
    let described = repo.users_jj().describe(&by_git, "said otherwise");
    judged(&repo, &described).unwrap();
    drop(Session::open(&repo.dir).unwrap());

    std::fs::write(repo.dir.join("f.le"), wide("other letters\n")).unwrap();
    repo.users_jj().st();
    let raw = repo.users_jj().commit("raw");
    assert_refused(&repo, &raw, &raw, "f.le");
}

#[test]
fn a_file_a_jj_command_committed_as_git_stores_it_is_let_through() {
    let repo = Repo::new(&[], ATTRIBUTES);
    let plain = committed_with_jj(&repo, "f.txt");
    judged(&repo, &plain).unwrap();

    let repo = Repo::new(&[], ATTRIBUTES);
    drop(Session::open(&repo.dir).unwrap());
    let stored = git(&repo.dir, &["show", "HEAD:f.lfs"]);
    std::fs::write(repo.dir.join("again.lfs"), format!("{stored}\n")).unwrap();
    repo.users_jj().st();
    judged(&repo, &repo.users_jj().commit("a pointer")).unwrap();
}

#[test]
fn the_commit_below_the_one_that_mends_a_file_is_refused_until_it_is_mended_itself() {
    let repo = Repo::new(&[], ATTRIBUTES);
    let raw = committed_with_jj(&repo, "f.lfs");
    drop(Session::open(&repo.dir).unwrap());
    let above = commit_all(&repo.dir, "converted");
    assert_ne!(
        git(&repo.dir, &["rev-parse", "HEAD:f.lfs"]),
        git(&repo.dir, &["rev-parse", "HEAD~1:f.lfs"])
    );
    assert_refused(&repo, &above, &raw, "f.lfs");

    git(&repo.dir, &["reset", "-q", "--soft", raw.as_str()]);
    let amend = ["commit", "-q", "--amend", "--no-edit", "--", "f.lfs"];
    git(&repo.dir, &amend);
    let mended = CommitId::parse(&git(&repo.dir, &["rev-parse", "HEAD"])).unwrap();
    judged(&repo, &mended).unwrap();
}

/// Filters whose output they would change again: the last changes nothing the
/// third time.
const NOT_IDEMPOTENT: [(&str, &str); 3] = [
    ("sed '$d'", "cat"),
    ("sed s/^/+/", "sed s/^+//"),
    ("sed s/ab/b/", "cat"),
];

#[test]
fn a_commit_git_made_is_let_through_whatever_its_filter_does_and_whoever_copies_it() {
    for (clean, smudge) in NOT_IDEMPOTENT {
        let config = [("filter.odd.clean", clean), ("filter.odd.smudge", smudge)];
        let repo = Repo::new(&config, "*.odd filter=odd\n");
        std::fs::write(repo.dir.join("f.odd"), "aab\nkept\ndropped\n").unwrap();
        let made = commit_all(&repo.dir, "by git");
        judged(&repo, &made).unwrap();

        judged(&repo, &replayed(&repo, &made)).unwrap();

        let described = repo.users_jj().describe(&made, "said otherwise");
        assert_ne!(described, made);
        judged(&repo, &described).unwrap();
        judged(&repo, &replayed(&repo, &described)).unwrap();
    }
}

#[test]
fn content_git_itself_stored_unconverted_is_let_through() {
    let repo = Repo::new(&[], ATTRIBUTES);
    let raw = repo.dir.join("raw.lfs");
    std::fs::write(&raw, "large\n").unwrap();
    let off = [
        "-c",
        "filter.small.clean=",
        "-c",
        "filter.small.required=false",
    ];
    git(&repo.dir, &[&off[..], &["add", "raw.lfs"]].concat());
    git(&repo.dir, &[&off[..], &["commit", "-qm", "raw"]].concat());
    assert_eq!(git(&repo.dir, &["show", "HEAD:raw.lfs"]), "large");
    let made = CommitId::parse(&git(&repo.dir, &["rev-parse", "HEAD"])).unwrap();
    judged(&repo, &made).unwrap();
    judged(&repo, &replayed(&repo, &made)).unwrap();
}

#[test]
fn a_clone_that_holds_no_parent_of_a_jj_commit_lets_it_through() {
    let repo = Repo::new(&[], ATTRIBUTES);
    committed_with_jj(&repo, "f.lfs");
    let shallow = repo.dir.with_file_name("shallow");
    let from = format!("file://{}", repo.dir.display());
    let to = shallow.to_str().unwrap();
    git(
        &repo.dir,
        &["clone", "-q", "--depth=1", "--no-checkout", &from, to],
    );
    let tip = CommitId::parse(&git(&shallow, &["rev-parse", "HEAD"])).unwrap();
    let store = JjVcs.open_store(&shallow).unwrap();
    store.refuse_unconverted(&Range::only(&tip)).unwrap();
}
