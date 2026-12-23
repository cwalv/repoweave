//! A user's own `jj` converts no file: a landing refuses a commit it made
//! that holds one as it stood on disk, before any repository moves.

use crate::common;
use crate::common::jj_command::{colocate, commit_at, jj};
use jj_lib::backend::TreeId;
use jj_lib::merged_tree::MergedTree;
use jj_lib::ref_name::RefName;
use jj_lib::repo::Repo as _;
use pollster::FutureExt as _;
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";
const TEXT: &str = "first\r\nsecond\r\n";

/// `jj commit` of `f.crlf` as `TEXT`, on the branch checked out at `dir`.
fn commit_with_jj(dir: &Path) -> String {
    let branch = common::git_in(dir, &["branch", "--show-current"]);
    let parent = common::git_in(dir, &["rev-parse", "HEAD"]);
    std::fs::write(dir.join("f.crlf"), TEXT).unwrap();
    let hash = ["hash-object", "-w", "--no-filters", "f.crlf"];
    let blob = common::git_in(dir, &hash);
    let staged = format!("100644,{blob},f.crlf");
    common::git_in(dir, &["update-index", "--add", "--cacheinfo", &staged]);
    let tree = common::git_in(dir, &["write-tree"]);
    common::git_in(dir, &["reset", "-q"]);
    std::fs::remove_file(dir.join("f.crlf")).unwrap();
    jj(dir, |repo| {
        let tree = MergedTree::resolved(repo.store().clone(), TreeId::try_from_hex(&tree).unwrap());
        let parent = commit_at(repo, &parent);
        let made = repo.new_commit(vec![parent.id().clone()], tree);
        let made = made.set_description("raw\n").write().block_on().unwrap();
        let target = jj_lib::op_store::RefTarget::normal(made.id().clone());
        repo.set_local_bookmark_target(RefName::new(&branch), target);
    });
    common::git_in(dir, &["switch", "-q", &branch]);
    common::git_in(dir, &["rev-parse", "HEAD"])
}

fn seat() -> (common::PushWorkspace, PathBuf) {
    let weave = common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned")]);
    for repo in [APP, LIB] {
        let home = weave.workspace.join(repo);
        std::fs::write(home.join(".gitattributes"), "*.crlf text eol=crlf\n").unwrap();
        common::git_in(&home, &["add", "."]);
        common::git_in(&home, &["commit", "-q", "-m", "attributes"]);
        if !home.join(".jj").exists() {
            colocate(&home);
        }
    }
    common::cli::succeed(&["lock", "--commit"], &weave.workspace);
    let create = ["workweave", "create", "--project", "proj", "seat"];
    common::cli::succeed(&create, &weave.workspace);
    let root = weave.workspace.parent().unwrap();
    let seat = root.join(".workweaves/proj--seat");
    std::fs::write(seat.join(APP).join("work.txt"), "work\n").unwrap();
    common::git_in(seat.join(APP), &["add", "."]);
    common::git_in(seat.join(APP), &["commit", "-q", "-m", "work"]);
    (weave, seat)
}

#[test]
fn a_commit_jj_made_of_an_unconverted_file_is_refused_before_any_repository_moves() {
    let (weave, seat) = seat();
    let lib = seat.join(LIB);
    let raw = commit_with_jj(&lib);
    common::git_in(&lib, &["commit", "-q", "-m", "converted", "--", "f.crlf"]);
    let edits = common::git_in(&lib, &["status", "--porcelain"]);
    assert_eq!(
        edits, "",
        "something else than the commit would hold the landing"
    );
    let refs = |dir: PathBuf| common::git_in(dir, &["for-each-ref", "refs/heads"]);
    let stands = || {
        [&weave.workspace, &seat]
            .map(|at| [APP, LIB, "projects/proj"].map(|repo| refs(at.join(repo))))
    };
    let before = stands();

    let out = common::cli::run(&["land"], &seat);

    let said = common::cli::describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    let names = format!("{LIB}: land {}: it holds f.crlf as ", &raw[..12]);
    assert!(said.contains(&names), "{said}");
    assert_eq!(stands(), before, "{said}");

    common::git_in(&lib, &["reset", "-q", "--soft", &raw]);
    let amend = ["commit", "-q", "--amend", "--no-edit", "--", "f.crlf"];
    common::git_in(&lib, &amend);
    common::cli::succeed(&["land"], &seat);
    let landed = weave.workspace.join(LIB);
    assert_eq!(
        common::git_in(&landed, &["cat-file", "-s", "HEAD:f.crlf"]),
        (TEXT.len() - 2).to_string()
    );
}
