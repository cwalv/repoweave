//! A clone somebody put inside a member's checkout is asked what no remote
//! has before a verb removes the checkout, whether or not the member ignores
//! where it stands.

use std::path::{Path, PathBuf};
use std::process::Output;

use repoweave::path_spelling::{command_word, resolve};
use repoweave::symlink::LinkTarget;

use crate::common;
use crate::common::cli::{describe, run, succeed};

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";
const CREATE: &[&str] = &["workweave", "create", "--project", "proj", "seat"];
const DELETE: &[&str] = &["workweave", "delete", "--project", "proj", "seat"];
const IGNORED: &str = "scratch/nest";
const UNTRACKED: &str = "nest";
const TYPED: &str = "only here\n";

struct Weave {
    of: common::PushWorkspace,
    seat: PathBuf,
}

impl Weave {
    /// One whose members ignore `scratch/`, with a seat.
    fn with_a_seat() -> Self {
        let of = common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned")]);
        for member in [APP, LIB] {
            let exclude = common::under(&of.workspace, member).join(".git/info/exclude");
            std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
            std::fs::write(exclude, "scratch/\n").unwrap();
        }
        let root = of.workspace.parent().unwrap();
        let seat = root.join(".workweaves/proj--seat");
        succeed(CREATE, &of.workspace);
        Self { of, seat }
    }

    fn primary(&self) -> &Path {
        &self.of.workspace
    }

    fn app(&self) -> PathBuf {
        common::under(&self.seat, APP)
    }

    fn outside(&self) -> &Path {
        self.primary().parent().unwrap()
    }

    /// A repository beside the weave that a clone can be made of, with `v1` a
    /// tag on `main` and `rel` one that no branch reaches.
    fn upstream(&self) -> PathBuf {
        let upstream = self.outside().join("upstream");
        if !upstream.exists() {
            std::fs::create_dir(&upstream).unwrap();
            common::git_in(&upstream, &["init", "-q", "-b", "main"]);
            commit(&upstream, "base.txt", "base\n");
            common::git_in(&upstream, &["tag", "v1"]);
            commit(&upstream, "next.txt", "next\n");
            common::git_in(&upstream, &["checkout", "-q", "--detach"]);
            commit(&upstream, "rel.txt", "release\n");
            common::git_in(&upstream, &["tag", "-a", "rel", "-m", "release"]);
            common::git_in(&upstream, &["checkout", "-q", "main"]);
        }
        upstream
    }

    /// A clone at `at` of the app's checkout, everything in it on its remote.
    fn clone_at(&self, at: &str) -> PathBuf {
        self.clone_into(&common::under(self.app(), at))
    }

    fn clone_into(&self, nest: &Path) -> PathBuf {
        self.clone_with(nest, &[])
    }

    fn clone_with(&self, nest: &Path, flags: &[&str]) -> PathBuf {
        std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
        let from = common::file_url(self.upstream());
        let into = nest.to_str().unwrap();
        let clone = [&["clone", "-q"], flags, &[&from, into]].concat();
        common::git_in(self.outside(), &clone);
        nest.to_path_buf()
    }

    fn delete(&self, flags: &[&str]) -> Output {
        run(&[DELETE, flags].concat(), self.primary())
    }

    /// `out` refused over `nest`, naming it and each of `says`, and took nothing.
    fn stays(&self, out: &Output, nest: &Path, says: &[&str]) {
        let said = describe(out);
        assert!(!out.status.success(), "{said}");
        assert!(nest.exists(), "{} went: {said}", nest.display());
        let name = nest.file_name().unwrap().to_str().unwrap();
        for word in says.iter().chain([&name]) {
            assert!(said.contains(word), "no `{word}` in {said}");
        }
    }

    fn goes(&self, out: &Output) {
        assert!(out.status.success(), "{}", describe(out));
        assert!(!self.seat.exists(), "{}", describe(out));
    }
}

fn commit(repo: &Path, file: &str, text: &str) {
    std::fs::write(repo.join(file), text).unwrap();
    common::git_in(repo, &["add", "."]);
    common::git_in(repo, &["commit", "-qm", file]);
}

#[test]
fn an_unpushed_commit_in_an_ignored_clone_refuses_until_it_may_go() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    let says = [
        "clone scratch/nest: 1 commit (branch main)",
        "no restore point",
        "--discard-unpublished",
    ];
    weave.stays(&weave.delete(&[]), &nest, &says);
    let out = weave.delete(&["--discard-unpublished"]);
    weave.goes(&out);
    assert!(
        describe(&out).contains("scratch/nest"),
        "{}",
        describe(&out)
    );
}

#[test]
fn an_untracked_clone_is_never_called_kept() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(UNTRACKED);
    commit(&nest, "work.txt", TYPED);
    weave.stays(&weave.delete(&[]), &nest, &[]);
    let edits_only = weave.delete(&["--discard-uncommitted"]);
    weave.stays(&edits_only, &nest, &["clone nest: 1 commit (branch main)"]);
    let out = weave.delete(&["--discard-uncommitted", "--discard-unpublished"]);
    weave.goes(&out);
    let said = describe(&out);
    assert!(said.contains("holds none of its files"), "{said}");
    assert!(!said.contains("kept as restore point"), "{said}");
}

#[test]
fn a_clone_whose_commits_are_all_on_its_remote_goes_unasked() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    common::git_in(&nest, &["push", "-q", "origin", "HEAD:refs/heads/work"]);
    weave.goes(&weave.delete(&[]));
}

#[test]
fn edits_in_a_clone_go_for_good_by_the_one_flag_that_names_them() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    std::fs::write(nest.join("typed.txt"), TYPED).unwrap();
    std::fs::write(nest.join("base.txt"), TYPED).unwrap();
    let named = "clone scratch/nest: 1 edited file (base.txt), 1 untracked file (typed.txt)";
    weave.stays(&weave.delete(&[]), &nest, &[named, "no restore point"]);
    let edits_only = weave.delete(&["--discard-uncommitted"]);
    weave.stays(&edits_only, &nest, &[named]);
    let out = weave.delete(&["--discard-unpublished"]);
    weave.goes(&out);
    let said = describe(&out);
    assert!(
        said.contains(named) && said.contains("no restore point"),
        "{said}"
    );
}

#[test]
fn twenty_patched_clones_are_one_refusal_and_one_line_to_type() {
    let weave = Weave::with_a_seat();
    for n in 10..30 {
        let nest = weave.clone_at(&format!("scratch/dep{n}"));
        std::fs::write(nest.join("base.txt"), TYPED).unwrap();
    }
    let out = weave.delete(&[]);
    let first = common::under(weave.app(), "scratch/dep10");
    let says = [
        "clone scratch/dep14: 1 edited file (base.txt)",
        "and 15 more with edits only, 15 files: scratch/dep15, ",
        "scratch/dep29",
    ];
    weave.stays(&out, &first, &says);
    let said = describe(&out);
    assert_eq!(said.matches("--discard-unpublished").count(), 1, "{said}");
    assert!(!said.contains("clone scratch/dep15"), "{said}");
    let advised = common::advised_command(&said, "rwv workweave delete seat --discard");
    let ran = common::run_advised(&advised, weave.primary());
    weave.goes(&ran);
}

#[test]
fn a_clone_that_holds_more_than_edits_is_never_folded_away() {
    let weave = Weave::with_a_seat();
    for n in 10..30 {
        let nest = weave.clone_at(&format!("scratch/dep{n}"));
        std::fs::write(nest.join("base.txt"), TYPED).unwrap();
    }
    let at = |n: usize| common::under(weave.app(), &format!("scratch/dep{n}"));
    commit(&at(21), "work.txt", TYPED);
    common::git_in(at(24), &["stash", "push", "-q"]);
    std::fs::write(at(27).join(".git/HEAD"), "").unwrap();
    std::fs::write(at(29).join("typed.txt"), TYPED).unwrap();
    let says = [
        "clone scratch/dep21: 1 commit (branch main)",
        "clone scratch/dep24: 2 commits (edits set aside)",
        "clone scratch/dep27: what could not be read",
        "clone scratch/dep11: 1 edited file (base.txt)",
        "and 15 more with edits only, 16 files: scratch/dep12, ",
    ];
    weave.stays(&weave.delete(&[]), &at(21), &says);
    let out = weave.delete(&["--discard-unpublished"]);
    weave.goes(&out);
    let said = describe(&out);
    for word in says {
        assert!(said.contains(word), "no `{word}` in {said}");
    }
}

/// Each as a build tool leaves it, with nobody's work in it.
#[test]
fn what_a_tool_cloned_and_nobody_touched_goes_unasked() {
    type Leaves = fn(&Weave, &Path);
    let made: [(&str, Leaves); 9] = [
        ("a clone", |weave, at| {
            weave.clone_into(at);
        }),
        ("a clone at a tag", |weave, at| {
            weave.clone_with(at, &["--no-checkout"]);
            common::git_in(at, &["checkout", "-q", "v1"]);
        }),
        ("a clone at a tag on no branch", |weave, at| {
            weave.clone_with(at, &["--no-checkout"]);
            common::git_in(at, &["checkout", "-q", "rel"]);
        }),
        ("a shallow clone of a tag", |weave, at| {
            weave.clone_with(at, &["--depth", "1", "--branch", "v1"]);
        }),
        ("a shallow clone of every branch", |weave, at| {
            weave.clone_with(at, &["--depth", "1", "--no-single-branch"]);
            common::git_in(at, &["fetch", "-q", "--depth", "1", "origin", "tag", "v1"]);
            common::git_in(at, &["checkout", "-q", "v1"]);
        }),
        ("one commit fetched", |weave, at| {
            let v1 = common::git_in(weave.upstream(), &["rev-parse", "v1"]);
            std::fs::create_dir_all(at).unwrap();
            common::git_in(at, &["init", "-q"]);
            let url = common::file_url(weave.upstream());
            common::git_in(at, &["remote", "add", "origin", &url]);
            common::git_in(at, &["fetch", "-q", "--depth", "1", "origin", &v1]);
            common::git_in(at, &["checkout", "-q", "FETCH_HEAD"]);
        }),
        ("a bare clone", |weave, at| {
            weave.clone_with(at, &["--bare"]);
        }),
        ("a mirror and a clone of it", |weave, at| {
            let mirror = weave.clone_with(&at.with_extension("git"), &["--mirror"]);
            let (from, into) = (mirror.to_str().unwrap(), at.to_str().unwrap());
            common::git_in(weave.outside(), &["clone", "-q", "--shared", from, into]);
        }),
        ("a clone jj made", |weave, at| {
            jj_clone(weave, at);
        }),
    ];
    for (what, leave) in made {
        let weave = Weave::with_a_seat();
        let nest = common::under(weave.app(), IGNORED);
        std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
        leave(&weave, &nest);
        let out = weave.delete(&[]);
        assert!(out.status.success(), "{what}: {}", describe(&out));
    }
}

/// A clone as jj makes it without `.git` beside its files: its store below
/// `.jj`, each commit it wrote kept by a ref of its own, the newest of them an
/// empty one for the files.
fn jj_clone(weave: &Weave, at: &Path) -> PathBuf {
    let repo = at.join(".jj/repo/store");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("git_target"), "git").unwrap();
    let store = repo.join("git");
    let url = common::file_url(weave.upstream());
    common::git_in(&repo, &["init", "-q", "--bare", "git"]);
    common::git_in(&store, &["remote", "add", "origin", &url]);
    common::git_in(&store, &["fetch", "-q", "origin"]);
    common::git_in(
        at,
        &[
            "--git-dir=.jj/repo/store/git",
            "--work-tree=.",
            "checkout",
            "-q",
            "origin/main",
            "--",
            ".",
        ],
    );
    jj_keeps(&store, "origin/main^{tree}", "origin/main", "");
    store
}

/// Have the jj clone in `store` hold a commit of `tree` on `parent`.
fn jj_keeps(store: &Path, tree: &str, parent: &str, message: &str) -> String {
    let made = ["commit-tree", tree, "-p", parent, "-m", message];
    let id = common::git_in(store, &made);
    let kept = format!("refs/jj/keep/{id}");
    common::git_in(store, &["update-ref", &kept, &id]);
    id
}

#[test]
fn what_a_clone_jj_made_holds_counts() {
    let weave = Weave::with_a_seat();
    let nest = common::under(weave.app(), IGNORED);
    let store = jj_clone(&weave, &nest);
    let kept = jj_keeps(&store, "origin/main^{tree}", "origin/main", "mine");
    let says = format!("clone scratch/nest: 1 commit (commit {}", &kept[..7]);
    weave.stays(&weave.delete(&[]), &nest, &[&says]);
}

#[test]
fn an_edit_jj_has_not_looked_at_counts() {
    let weave = Weave::with_a_seat();
    let nest = common::under(weave.app(), IGNORED);
    jj_clone(&weave, &nest);
    std::fs::write(nest.join("base.txt"), TYPED).unwrap();
    let named = "clone scratch/nest: 1 edited file (base.txt)";
    weave.stays(&weave.delete(&[]), &nest, &[named]);
    let out = weave.delete(&["--discard-unpublished"]);
    weave.goes(&out);
    assert!(describe(&out).contains(named), "{}", describe(&out));
}

#[test]
fn a_branch_only_a_mirror_has_is_neither_taken_nor_pruned() {
    let weave = Weave::with_a_seat();
    let at = common::under(weave.app(), "scratch/nest.git");
    let mirror = weave.clone_with(&at, &["--mirror"]);
    let tree = "main^{tree}";
    let made = common::git_in(&mirror, &["commit-tree", tree, "-p", "main", "-m", "mine"]);
    common::git_in(&mirror, &["branch", "mine", &made]);
    let says = ["clone scratch/nest.git: 1 commit (branch mine)"];
    weave.stays(&weave.delete(&[]), &mirror, &says);
    assert_eq!(common::git_in(&mirror, &["rev-parse", "mine"]), made);
}

#[test]
fn a_clone_behind_a_remote_that_moved_on_goes_unasked() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&weave.upstream(), "later.txt", "later\n");
    weave.goes(&weave.delete(&[]));
    assert!(!nest.exists());
}

/// Its own commit is asked about, and nothing of the history it was cut from is
/// brought for that.
#[test]
fn a_commit_in_a_shallow_clone_counts_and_the_clone_stays_as_small() {
    let weave = Weave::with_a_seat();
    common::git_in(weave.upstream(), &["branch", "other", "v1"]);
    let at = common::under(weave.app(), IGNORED);
    let nest = weave.clone_with(&at, &["--depth", "1"]);
    commit(&nest, "work.txt", TYPED);
    let says = ["clone scratch/nest: 1 commit (branch main)"];
    weave.stays(&weave.delete(&[]), &nest, &says);
    let first = common::git_in(weave.upstream(), &["rev-parse", "v1"]);
    let held = common::git_in(&nest, &["cat-file", "--batch-all-objects", "--batch-check"]);
    assert!(!held.contains(&first), "{held}");
}

#[test]
fn a_remote_that_does_not_answer_refuses_until_it_may_go() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    std::fs::rename(weave.upstream(), weave.outside().join("gone")).unwrap();
    let says = ["could not be confirmed", "clone scratch/nest: origin: "];
    weave.stays(&weave.delete(&[]), &nest, &says);
    weave.goes(&weave.delete(&["--discard-unpublished"]));
}

#[test]
fn a_repository_with_no_remote_counts_once_it_holds_a_commit() {
    let weave = Weave::with_a_seat();
    let nest = common::under(weave.app(), IGNORED);
    std::fs::create_dir_all(&nest).unwrap();
    common::git_in(&nest, &["init", "-q", "-b", "main"]);
    commit(&nest, "work.txt", TYPED);
    weave.stays(&weave.delete(&[]), &nest, &["branch main"]);
}

#[test]
fn a_bare_clone_counts() {
    let weave = Weave::with_a_seat();
    let work = weave.clone_into(&weave.outside().join("work"));
    commit(&work, "work.txt", TYPED);
    let bare = common::under(weave.app(), "scratch/nest.git");
    std::fs::create_dir_all(bare.parent().unwrap()).unwrap();
    common::git_in(
        weave.outside(),
        &["init", "-q", "--bare", bare.to_str().unwrap()],
    );
    common::git_in(
        &work,
        &["push", "-q", bare.to_str().unwrap(), "HEAD:refs/heads/only"],
    );
    weave.stays(&weave.delete(&[]), &bare, &["branch only"]);
}

#[test]
fn a_linked_worktree_of_a_repository_elsewhere_is_asked_for_edits_alone() {
    let weave = Weave::with_a_seat();
    let elsewhere = weave.clone_into(&weave.outside().join("elsewhere"));
    let nest = common::under(weave.app(), IGNORED);
    std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
    let at = nest.to_str().unwrap();
    common::git_in(&elsewhere, &["worktree", "add", "-q", "-b", "side", at]);
    commit(&nest, "work.txt", TYPED);
    std::fs::write(nest.join("typed.txt"), TYPED).unwrap();
    weave.stays(&weave.delete(&[]), &nest, &["typed.txt"]);
    std::fs::remove_file(nest.join("typed.txt")).unwrap();
    weave.goes(&weave.delete(&[]));
    let kept = common::git_in(&elsewhere, &["show", "side:work.txt"]);
    assert_eq!(kept.trim(), TYPED.trim());
}

#[test]
fn a_repository_that_does_not_read_counts() {
    type Breaks = fn(&Path);
    let broken: [(&str, Breaks); 5] = [
        ("a link to nowhere", |git| {
            std::fs::rename(git, git.with_file_name("away")).unwrap();
            std::fs::write(git, "gitdir: /nowhere/at/all\n").unwrap();
        }),
        ("an empty HEAD", |git| {
            std::fs::write(git.join("HEAD"), "").unwrap();
        }),
        ("no HEAD", |git| {
            std::fs::remove_file(git.join("HEAD")).unwrap();
        }),
        ("no refs", |git| {
            std::fs::rename(git.join("refs"), git.join("srefs")).unwrap();
        }),
        ("a config that does not parse", |git| {
            std::fs::write(git.join("config"), "[bro ken\n").unwrap();
        }),
    ];
    for (what, break_it) in broken {
        let weave = Weave::with_a_seat();
        let nest = weave.clone_at(IGNORED);
        commit(&nest, "work.txt", TYPED);
        break_it(&nest.join(".git"));
        let out = weave.delete(&[]);
        let said = describe(&out);
        assert!(!out.status.success() && nest.exists(), "{what}: {said}");
        let named = "clone scratch/nest: what could not be read";
        assert!(said.contains(named), "{what}: {said}");
        weave.goes(&weave.delete(&["--discard-unpublished"]));
    }
}

/// Its store stays, but only the worktree's own record names the commit.
#[test]
fn a_commit_only_a_linked_worktree_stands_on_counts() {
    let weave = Weave::with_a_seat();
    let elsewhere = weave.clone_into(&weave.outside().join("elsewhere"));
    for of in [weave.app(), elsewhere] {
        let nest = common::under(weave.app(), IGNORED);
        std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
        let add = ["worktree", "add", "-q", "--detach", nest.to_str().unwrap()];
        common::git_in(&of, &add);
        commit(&nest, "work.txt", TYPED);
        let says = ["clone scratch/nest: 1 commit (the checked-out commit "];
        weave.stays(&weave.delete(&[]), &nest, &says);
        common::git_in(&nest, &["switch", "-q", "-C", "side"]);
        common::git_in(&of, &["worktree", "remove", nest.to_str().unwrap()]);
        common::git_in(&of, &["branch", "-D", "side"]);
    }
}

#[test]
fn an_empty_directory_of_the_name_is_no_repository() {
    let weave = Weave::with_a_seat();
    std::fs::create_dir_all(common::under(weave.app(), IGNORED).join(".git")).unwrap();
    weave.goes(&weave.delete(&[]));
}

#[cfg(unix)]
#[test]
fn a_removal_run_through_a_linked_root_asks_and_goes_the_same() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    let link = weave.outside().join("link");
    std::os::unix::fs::symlink(weave.primary(), &link).unwrap();
    let says = ["clone scratch/nest: 1 commit (branch main)"];
    weave.stays(&run(DELETE, &link), &nest, &says);
    let let_go = [DELETE, &["--discard-unpublished"]].concat();
    weave.goes(&run(&let_go, &link));
}

#[test]
fn a_landing_that_retires_refuses_over_a_clone() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    let out = run(&["land", "--retire"], &weave.seat);
    weave.stays(&out, &nest, &["clone scratch/nest: 1 commit (branch main)"]);
}

#[test]
fn removing_the_member_from_a_workweave_asks_for_a_clone_in_it() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    let remove = ["member", "remove", "--delete", APP];
    weave.stays(
        &run(&remove, &weave.seat),
        &nest,
        &["clone scratch/nest: 1 commit (branch main)"],
    );
    let let_go = [&remove[..], &["--discard-unpublished"]].concat();
    succeed(&let_go, &weave.seat);
    assert!(!weave.app().exists());
}

/// `rwv delete` with `flags`, held where it is about to delete the app's checkout.
#[cfg(feature = "test-pause")]
fn held_before_deleting(weave: &Weave, flags: &[&str]) -> crate::common::pause::Paused {
    let mut delete = common::rwv_std();
    delete
        .args(DELETE)
        .args(flags)
        .current_dir(weave.primary())
        .env("RWV_TEST_PAUSE_IN", weave.app());
    let hold = weave.outside().join("hold");
    crate::common::pause::Paused::spawn(delete, "remove-marked", &hold)
        .unwrap_or_else(|e| panic!("{e}"))
}

#[cfg(feature = "test-pause")]
#[test]
fn a_clone_made_since_a_removal_was_killed_stays() {
    let weave = Weave::with_a_seat();
    held_before_deleting(&weave, &[]).kill();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    let fixed = run(&["doctor", "--fix"], weave.primary());
    assert!(nest.join("work.txt").exists(), "{}", describe(&fixed));
    weave.stays(&weave.delete(&[]), &nest, &["branch main"]);
}

#[cfg(feature = "test-pause")]
#[test]
fn a_killed_removal_ends_with_the_clone_it_had_consent_for() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    held_before_deleting(&weave, &["--discard-unpublished"]).kill();
    weave.goes(&weave.delete(&["--discard-unpublished"]));
}

/// Asking a clone's remote leaves every checkout judged as it stood before.
#[cfg(feature = "test-pause")]
#[test]
fn an_edit_saved_once_a_clone_was_asked_for_stays() {
    let weave = Weave::with_a_seat();
    let lib = common::under(&weave.seat, LIB);
    commit(&weave.clone_at(IGNORED), "work.txt", TYPED);
    weave.clone_into(&common::under(&lib, IGNORED));
    let held = held_before_deleting(&weave, &["--discard-unpublished"]);
    let edited = lib.join("saved.txt");
    std::fs::write(&edited, TYPED).unwrap();
    let out = held.release();
    let changed = format!("{LIB} changed after it was judged");
    let said = describe(&out);
    assert!(said.contains(&changed), "{said}");
    assert!(edited.exists(), "{said}");
}

/// The consent is for the clones the person was named.
#[cfg(feature = "test-pause")]
#[test]
fn a_clone_made_after_the_person_was_asked_stays() {
    let weave = Weave::with_a_seat();
    let lib = common::under(&weave.seat, LIB);
    let named = weave.clone_into(&common::under(&lib, IGNORED));
    commit(&named, "work.txt", TYPED);
    let held = held_before_deleting(&weave, &["--discard-unpublished"]);
    let later = weave.clone_into(&common::under(&lib, "scratch/later"));
    commit(&later, "work.txt", TYPED);
    std::fs::write(named.join("base.txt"), TYPED).unwrap();
    let out = held.release();
    weave.stays(&out, &named, &["1 edited file (base.txt)"]);
    weave.stays(&out, &later, &["scratch/later", "branch main"]);
    assert!(named.exists(), "{}", describe(&out));

    weave.goes(&weave.delete(&["--discard-unpublished"]));
}

/// In the primary the clone itself is moved away, with no store that stays.
#[test]
fn removing_the_member_from_the_primary_asks_for_a_clone_in_it() {
    let weave = Weave::with_a_seat();
    weave.goes(&weave.delete(&[]));
    let app = common::under(weave.primary(), APP);
    let nest = weave.clone_into(&common::under(&app, IGNORED));
    commit(&nest, "work.txt", TYPED);
    let remove = ["member", "remove", "--delete", APP];
    let says = ["clone scratch/nest: 1 commit (branch main)"];
    weave.stays(&run(&remove, weave.primary()), &nest, &says);
    let let_go = [&remove[..], &["--discard-unpublished"]].concat();
    succeed(&let_go, weave.primary());
    assert!(!app.exists());
}

/// Types the line each refusal prints that lets go of the most, from `dir`,
/// until one goes through.
fn typed_until_it_goes(first: Output, dir: &Path) {
    let mut out = first;
    let mut typed = Vec::new();
    while !out.status.success() {
        let said = describe(&out);
        let line = said
            .split('`')
            .chain(said.lines().map(str::trim))
            .filter(|span| span.starts_with("rwv ") && span.contains(" --discard-"))
            .max_by_key(|span| span.matches(" --discard-").count())
            .unwrap_or_else(|| panic!("no line to type after {typed:?} in {said}"))
            .to_owned();
        assert!(!typed.contains(&line), "{line} again: {typed:?}\n{said}");
        out = common::run_advised(&line, dir);
        typed.push(line);
    }
    assert!(typed.len() > 1, "{typed:?}");
}

/// A clone `rwv doctor --fix` moved aside refuses beside each other thing that
/// a removal asks a flag for, and the lines printed lead out.
#[test]
fn the_lines_printed_over_a_clone_moved_aside_and_something_else_lead_out() {
    for (beside, retires) in [("an edit", false), ("a clone", false), ("a clone", true)] {
        let weave = Weave::with_a_seat();
        let aside = weave.app().with_file_name(".app.rwv-replaced");
        weave.clone_into(&aside);
        match beside {
            "an edit" => std::fs::write(weave.app().join("edit.txt"), TYPED).unwrap(),
            _ => commit(&weave.clone_at(IGNORED), "work.txt", TYPED),
        }
        let (first, dir) = match retires {
            true => (
                run(&["land", "--retire"], &weave.seat),
                weave.seat.as_path(),
            ),
            false => (weave.delete(&[]), weave.primary()),
        };
        assert!(!first.status.success() && aside.exists());

        typed_until_it_goes(first, dir);

        assert!(!weave.seat.exists(), "beside {beside}, retires {retires}");
    }
}

/// Every file under `dir`, with what it holds.
fn contents(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut held = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let at = entry.unwrap().path();
        match at.is_dir() {
            true => held.extend(contents(&at)),
            false => held.push((at.clone(), std::fs::read(&at).unwrap())),
        }
    }
    held.sort();
    held
}

/// A checkout moved away with a link to it in its place, in it a file git
/// ignores and an ignored clone with a commit no remote has.
struct Moved {
    link: PathBuf,
    to: PathBuf,
    before: Vec<(PathBuf, Vec<u8>)>,
}

impl Moved {
    fn from(weave: &Weave, checkout: &Path) -> Self {
        let link = resolve(checkout).unwrap();
        let ignored = common::under(&link, IGNORED);
        if !ignored.exists() {
            commit(&weave.clone_into(&ignored), "work.txt", TYPED);
        }
        std::fs::write(common::under(&link, "scratch/.env"), "a secret\n").unwrap();
        let to = resolve(weave.outside()).unwrap().join("moved");
        std::fs::rename(&link, &to).unwrap();
        repoweave::symlink::create(&to, &link, LinkTarget::Directory).unwrap();
        let before = contents(&to);
        Self { link, to, before }
    }

    /// `out` refused for the link and named no removal git would take through it.
    fn stands_named(&self, out: &Output) -> String {
        let said = describe(out);
        assert!(!out.status.success(), "{said}");
        self.stands(&said);
        let named = format!(
            "a link stands at {}, leading to {}",
            self.link.display(),
            self.to.display()
        );
        assert!(common::says(&said, &named), "no `{named}` in {said}");
        assert!(!said.contains("worktree remove"), "{said}");
        assert!(!said.contains("for good"), "{said}");
        said
    }

    /// [`Self::stands_named`], with taking the link away as the way on.
    fn is_named(&self, out: &Output) -> String {
        let said = self.stands_named(out);
        let rm = format!("`rm {}`", command_word(&self.link));
        assert!(common::says(&said, &rm), "no {rm} in {said}");
        said
    }

    fn stands(&self, said: &str) {
        assert!(contents(&self.to) == self.before, "{said}");
    }

    /// Take the link away and run doctor as printed.
    fn way_on(&self, said: &str) {
        repoweave::symlink::remove(&self.link).unwrap();
        let (until, _) = said.split_once(" doctor --fix`").unwrap();
        let (_, home) = until.rsplit_once("`rwv -C ").unwrap();
        let home = home.trim_matches(['\'', '"']);
        succeed(&["-C", home, "doctor", "--fix"], self.to.parent().unwrap());
        self.stands(said);
    }
}

#[test]
fn a_delete_takes_nothing_out_of_a_checkout_a_link_leads_to() {
    let weave = Weave::with_a_seat();
    let moved = Moved::from(&weave, &weave.app());

    moved.is_named(&weave.delete(&["--discard-unpublished"]));
    let said = moved.is_named(&weave.delete(&[]));

    moved.way_on(&said);
    let out = weave.delete(&[]);
    weave.goes(&out);
    moved.stands(&describe(&out));
}

#[test]
fn a_retire_takes_nothing_out_of_a_checkout_a_link_leads_to() {
    let weave = Weave::with_a_seat();
    let moved = Moved::from(&weave, &weave.app());

    let said = moved.is_named(&run(&["land", "--retire"], &weave.seat));

    assert!(said.contains("`rwv land --continue`"), "{said}");
    moved.way_on(&said);
    let out = run(&["land", "--continue"], &weave.seat);
    weave.goes(&out);
    moved.stands(&describe(&out));
}

/// Without its project's checkout a landing cannot go on.
#[test]
fn a_retire_over_a_link_to_the_projects_checkout_ends_by_a_delete() {
    let weave = Weave::with_a_seat();
    let project = common::under(&weave.seat, "projects/proj");
    let exclude = common::under(weave.primary(), "projects/proj/.git/info/exclude");
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(exclude, "scratch/\n").unwrap();
    let moved = Moved::from(&weave, &project);

    let said = moved.is_named(&run(&["land", "--retire"], &weave.seat));

    assert!(said.contains("workweave delete seat"), "{said}");
    moved.way_on(&said);
    let out = weave.delete(&[]);
    weave.goes(&out);
    moved.stands(&describe(&out));
}

/// The record of the checkout, which the way on drops, alone keeps them.
#[test]
fn commits_of_a_detached_head_behind_a_link_are_named_with_it() {
    let weave = Weave::with_a_seat();
    let moved = Moved::from(&weave, &weave.app());
    common::git_in(&moved.to, &["checkout", "-q", "--detach"]);
    common::git_in(
        &moved.to,
        &["commit", "-q", "--allow-empty", "-m", "on no branch"],
    );

    for flags in [&[][..], &["--discard-unlanded"]] {
        let said = moved.is_named(&weave.delete(flags));
        assert!(said.contains("on no branch"), "{said}");
    }
}

#[test]
fn no_verb_names_a_removal_of_a_checkout_a_link_leads_to() {
    let weave = Weave::with_a_seat();
    let raw = resolve(weave.outside()).unwrap().join("raw");
    let lib = common::under(weave.primary(), LIB);
    let add = ["worktree", "add", "-q", raw.to_str().unwrap(), "-b", "raw"];
    common::git_in(&lib, &add);
    succeed(&["member", "remove", LIB], &weave.seat);
    let of_the_seat = common::under(&weave.seat, LIB);
    if of_the_seat.exists() {
        common::git_in(&lib, &["worktree", "remove", of_the_seat.to_str().unwrap()]);
    }
    let moved = Moved::from(&weave, &raw);
    let remove = ["member", "remove", "--delete", LIB];

    let said = moved.is_named(&run(&remove, weave.primary()));

    moved.way_on(&said);
    let registered = common::git_in(&lib, &["worktree", "list"]);
    assert_eq!(registered.lines().count(), 1, "{registered}");
}

/// The primary's `rwv.toml` no longer names the member, the workweave's does.
#[test]
fn a_member_only_the_workweave_lists_is_left_behind_its_link() {
    let weave = Weave::with_a_seat();
    succeed(&["member", "remove", APP], weave.primary());
    let moved = Moved::from(&weave, &weave.app());

    let said = moved.is_named(&weave.delete(&[]));

    moved.way_on(&said);
}

/// What a removal of the app from the workweave changes outside the checkout.
fn as_recorded(weave: &Weave) -> Vec<String> {
    let project = common::under(&weave.seat, "projects/proj");
    let app = common::under(weave.primary(), APP);
    let text = |name| std::fs::read_to_string(project.join(name)).unwrap();
    vec![
        text("rwv.toml"),
        text("rwv.lock"),
        common::git_in(&project, &["rev-parse", "HEAD"]),
        common::git_in(&project, &["status", "--porcelain"]),
        common::git_in(&app, &["for-each-ref"]),
        common::git_in(&app, &["worktree", "list", "--porcelain"]),
    ]
}

const REMOVE: &[&str] = &["member", "remove", APP, "--delete"];

#[test]
fn a_member_removal_over_a_link_refuses_before_it_writes() {
    let weave = Weave::with_a_seat();
    let moved = Moved::from(&weave, &weave.app());
    let before = as_recorded(&weave);

    for flags in [&["--discard-unpublished"][..], &[]] {
        let out = run(&[REMOVE, flags].concat(), &weave.seat);
        let said = moved.stands_named(&out);
        assert_eq!(as_recorded(&weave), before, "{said}");
    }

    let said = describe(&run(REMOVE, &weave.seat));
    let way_on = common::advised_command(&said, "rwv ");
    let out = common::run_advised(&way_on, &weave.seat);
    assert!(out.status.success(), "{way_on}: {}", describe(&out));
    moved.stands(&describe(&out));
}

#[test]
fn a_member_removal_over_a_locked_checkout_refuses_before_it_writes() {
    let weave = Weave::with_a_seat();
    std::fs::create_dir_all(common::under(weave.app(), "scratch")).unwrap();
    std::fs::write(common::under(weave.app(), "scratch/.env"), "a secret\n").unwrap();
    let clone = common::under(weave.primary(), APP);
    let app = resolve(&weave.app()).unwrap();
    let app_word = app.to_str().unwrap();
    common::git_in(&clone, &["worktree", "lock", app_word]);
    let (before, held) = (as_recorded(&weave), contents(&app));

    let out = run(REMOVE, &weave.seat);

    let said = describe(&out);
    assert!(!out.status.success(), "{said}");
    assert_eq!(as_recorded(&weave), before, "{said}");
    assert!(contents(&app) == held, "{said}");
    let unlock = format!("worktree unlock {}`", command_word(&app));
    assert!(common::says(&said, &unlock), "{said}");
    assert!(!said.contains("worktree remove"), "{said}");
    common::git_in(&clone, &["worktree", "unlock", app_word]);
    succeed(REMOVE, &weave.seat);
    assert!(!app.exists());
}
