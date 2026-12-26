//! A clone somebody put inside a member's checkout is asked what no remote
//! has before a verb removes the checkout, whether or not the member ignores
//! where it stands.

use std::path::{Path, PathBuf};
use std::process::Output;

use repoweave::path_spelling::{command_word, resolve};
use repoweave::refusal::RefusalKind;
use repoweave::symlink::LinkTarget;

use crate::common;
use crate::common::cli::{describe, run, succeed};

pub(super) const APP: &str = "github/acme/app";
pub(super) const LIB: &str = "github/acme/lib";
const CREATE: &[&str] = &["workweave", "create", "--project", "proj", "seat"];
const DELETE: &[&str] = &["workweave", "delete", "--project", "proj", "seat"];
pub(super) const IGNORED: &str = "scratch/nest";
const UNTRACKED: &str = "nest";
pub(super) const TYPED: &str = "only here\n";

pub(super) struct Weave {
    of: common::PushWorkspace,
    pub(super) seat: PathBuf,
}

impl Weave {
    /// One whose members ignore `scratch/`, with a seat.
    pub(super) fn with_a_seat() -> Self {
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

    pub(super) fn primary(&self) -> &Path {
        &self.of.workspace
    }

    pub(super) fn app(&self) -> PathBuf {
        common::under(&self.seat, APP)
    }

    pub(super) fn outside(&self) -> &Path {
        self.primary().parent().unwrap()
    }

    /// A repository beside the weave that a clone can be made of, with `v1` a
    /// tag on `main` and `rel` one that no branch reaches.
    pub(super) fn upstream(&self) -> PathBuf {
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

    /// A clone at `at` of the app's checkout, with nothing in it beyond its
    /// remote's branches.
    pub(super) fn clone_at(&self, at: &str) -> PathBuf {
        self.clone_with(&common::under(self.app(), at), &["--no-tags"])
    }

    pub(super) fn clone_into(&self, nest: &Path) -> PathBuf {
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

    pub(super) fn delete(&self, flags: &[&str]) -> Output {
        run(&[DELETE, flags].concat(), self.primary())
    }

    /// `out` refused over `nest`, naming it and each of `says`, and took nothing.
    pub(super) fn stays(&self, out: &Output, nest: &Path, says: &[&str]) {
        let said = describe(out);
        assert!(!out.status.success(), "{said}");
        assert!(nest.exists(), "{} went: {said}", nest.display());
        let name = nest.file_name().unwrap().to_str().unwrap();
        for word in says.iter().chain([&name]) {
            assert!(said.contains(word), "no `{word}` in {said}");
        }
    }

    pub(super) fn goes(&self, out: &Output) {
        assert!(out.status.success(), "{}", describe(out));
        assert!(!self.seat.exists(), "{}", describe(out));
    }
}

pub(super) fn commit(repo: &Path, file: &str, text: &str) {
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
    assert!(said.contains("and holds none of their files"), "{said}");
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
    let advised =
        common::advised_command(&said, "rwv workweave delete seat --project proj --discard");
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
    let made: [(&str, Leaves); 8] = [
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
    let nest = weave.clone_into(&common::under(weave.app(), IGNORED));
    unreachable(&weave, &nest);
    let says = ["could not ask", "clone scratch/nest: origin: ", "tag rel"];
    weave.stays(&weave.delete(&[]), &nest, &says);
    weave.goes(&weave.delete(&["--discard-unpublished"]));
}

/// A delete with `flags`, and whether it asked a remote anything.
fn traced_delete(weave: &Weave, flags: &[&str]) -> (Output, bool) {
    let log = weave.outside().join("started.log");
    let out = common::rwv()
        .args([DELETE, flags].concat())
        .current_dir(weave.primary())
        .env("GIT_TRACE2_EVENT", &log)
        .output()
        .unwrap();
    let started = std::fs::read_to_string(&log).unwrap();
    assert!(
        started.contains("for-each-ref"),
        "nothing traced: {started}"
    );
    (out, started.contains("\"ls-remote\""))
}

#[test]
fn clones_nobody_worked_in_go_with_no_network() {
    let weave = Weave::with_a_seat();
    for n in 10..30 {
        let at = common::under(weave.app(), &format!("scratch/dep{n}"));
        let nest = weave.clone_into(&at);
        common::git_in(&nest, &["tag", "-d", "rel"]);
        common::git_in(&nest, &["checkout", "-q", "v1"]);
        unreachable(&weave, &nest);
    }
    let (out, asked) = traced_delete(&weave, &[]);
    weave.goes(&out);
    assert!(!asked, "{}", describe(&out));
}

#[test]
fn a_remote_is_not_asked_about_what_none_can_have() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    unreachable(&weave, &nest);
    std::fs::write(nest.join("base.txt"), TYPED).unwrap();
    let (out, asked) = traced_delete(&weave, &[]);
    weave.stays(&out, &nest, &["1 edited file (base.txt)"]);
    assert!(!asked, "over an edit: {}", describe(&out));

    commit(&nest, "work.txt", TYPED);
    let (out, asked) = traced_delete(&weave, &[]);
    weave.stays(&out, &nest, &["1 commit (branch main)"]);
    assert!(asked, "over a commit: {}", describe(&out));

    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    unreachable(&weave, &nest);
    commit(&nest, "work.txt", TYPED);
    let (out, asked) = traced_delete(&weave, &["--discard-unpublished"]);
    weave.goes(&out);
    assert!(!asked, "with consent: {}", describe(&out));
}

#[test]
fn what_a_remote_no_longer_configured_gave_does_not_count_as_its() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    common::git_in(&nest, &["config", "--remove-section", "remote.origin"]);
    let left = common::git_in(&nest, &["for-each-ref", "refs/remotes"]);
    assert!(left.contains("origin/main"), "{left}");
    weave.stays(&weave.delete(&[]), &nest, &["remote branch origin/main"]);
}

#[cfg(feature = "test-pause")]
#[test]
fn job_helper() {
    common::job::serve(job_helper);
}

#[cfg(feature = "test-pause")]
#[test]
fn a_remote_that_hangs_refuses_in_time_and_leaves_nothing_running() {
    let weave = Weave::with_a_seat();
    let (hang, told) = (weave.outside().join("hang"), weave.outside().join("told"));
    let started_here = weave.outside().join("started");
    std::fs::create_dir(&started_here).unwrap();
    let lines = format!(
        "{}={}/$$ {} {} >&2 &\necho \"$SSH_ASKPASS $GIT_ASKPASS $GCM_INTERACTIVE\" > {}\nwait\n",
        common::job::READY,
        in_sh(&started_here),
        in_sh(&common::job::helper_exe()),
        common::job::helper_args(job_helper).join(" "),
        in_sh(&told),
    );
    std::fs::write(&hang, lines).unwrap();
    for nest in ["scratch/one", "scratch/two"] {
        let nest = weave.clone_at(nest);
        commit(&nest, "work.txt", TYPED);
        reach_origin_through(&nest, &hang);
    }
    let mut delete = common::rwv_std();
    common::job::linger(&mut delete, &started_here);
    let limit = if cfg!(windows) { "10000" } else { "3000" };
    let started = std::time::Instant::now();
    let out = delete
        .args(DELETE)
        .current_dir(weave.primary())
        .env("RWV_TEST_ASK_MS", limit)
        .output()
        .unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(120));
    let says = [
        "could not ask",
        "clone scratch/one: origin: no answer in time",
        "clone scratch/two: origin: no answer in time",
        "clone scratch/one: 1 commit (branch main",
    ];
    weave.stays(&out, &common::under(weave.app(), "scratch/one"), &says);
    let told = std::fs::read_to_string(told).unwrap();
    assert_eq!(told.trim(), "false false false");
    let pids: Vec<u32> = std::fs::read_dir(&started_here)
        .unwrap()
        .map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap())
        .map(|pid| pid.trim().parse().unwrap())
        .collect();
    assert_eq!(pids.len(), 2, "{pids:?}");
    for pid in pids {
        common::wait_until_gone(pid);
    }
}

/// `path` as one word of a line `sh` reads, Git for Windows' included.
pub(super) fn in_sh(path: &Path) -> String {
    format!("'{}'", path.to_str().unwrap().replace('\\', "/"))
}

/// Make `nest`'s origin one git reaches by running `script`.
pub(super) fn reach_origin_through(nest: &Path, script: &Path) {
    let ssh = format!("sh {}", in_sh(script));
    common::git_in(nest, &["config", "core.sshCommand", &ssh]);
    common::git_in(nest, &["config", "ssh.variant", "simple"]);
    let url = "ssh://example.invalid/upstream";
    common::git_in(nest, &["remote", "set-url", "origin", url]);
}

/// Make `nest`'s origin one that answers nobody.
fn unreachable(weave: &Weave, nest: &Path) {
    let fails = weave.outside().join("fails");
    std::fs::write(&fails, "exit 1\n").unwrap();
    reach_origin_through(nest, &fails);
}

/// A bare repository at `at`, `nest`'s origin from now on, with all it holds.
pub(super) fn bare_origin(weave: &Weave, nest: &Path, at: &Path) {
    let url = common::file_url(at);
    let init = ["init", "-q", "--bare", at.to_str().unwrap()];
    common::git_in(weave.outside(), &init);
    common::git_in(nest, &["remote", "set-url", "origin", &url]);
    common::git_in(nest, &["push", "-q", "--all", "origin"]);
    common::git_in(nest, &["push", "-q", "--tags", "origin"]);
}

#[test]
fn a_remote_that_is_a_folder_here_is_looked_at_and_not_believed() {
    type Changes = fn(&Path);
    let changes: [(&str, bool, Changes); 3] = [
        ("stands", false, |_| {}),
        ("where no repository stands now", true, |at| {
            std::fs::remove_dir_all(at).unwrap();
        }),
        ("1 commit (branch main", true, |at| {
            common::git_in(at, &["update-ref", "refs/heads/main", "main~1"]);
        }),
    ];
    for (says, refuses, change) in changes {
        let weave = Weave::with_a_seat();
        let nest = weave.clone_at(IGNORED);
        commit(&nest, "work.txt", TYPED);
        let at = weave.outside().join("side.git");
        bare_origin(&weave, &nest, &at);
        change(&at);
        let out = weave.delete(&[]);
        if !refuses {
            weave.goes(&out);
            continue;
        }
        weave.stays(&out, &nest, &[says]);
        assert!(!describe(&out).contains("could not ask"), "{says}");
        weave.goes(&weave.delete(&["--discard-unpublished"]));
    }
}

/// As where a repository was moved here by cloning it.
#[test]
fn a_clone_nobody_worked_in_stays_where_its_remote_was_a_folder_since_deleted() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    std::fs::rename(weave.upstream(), weave.outside().join("gone")).unwrap();
    let says = ["branch main", "where no repository stands now"];
    weave.stays(&weave.delete(&[]), &nest, &says);
    weave.goes(&weave.delete(&["--discard-unpublished"]));
}

pub(super) fn add_a_submodule(weave: &Weave) {
    add_a_submodule_to(weave, &weave.app());
}

pub(super) fn add_a_submodule_to(weave: &Weave, member: &Path) {
    let url = common::file_url(weave.upstream());
    let add = ["submodule", "add", "-q", &url, "sub"];
    let add = [&["-c", "protocol.file.allow=always"], &add[..]].concat();
    common::git_in(member, &add);
    common::git_in(member, &["commit", "-qm", "sub"]);
}

#[test]
fn a_submodule_stays_where_its_remote_was_a_folder_since_deleted() {
    let weave = Weave::with_a_seat();
    add_a_submodule(&weave);
    std::fs::rename(weave.upstream(), weave.outside().join("gone")).unwrap();
    let says = ["submodule sub: ", "where no repository stands now"];
    let nest = weave.app().join("sub");
    weave.stays(&weave.delete(&[]), &nest, &says);
    let out = weave.delete(&["--discard-unpublished"]);
    assert!(!nest.exists(), "{}", describe(&out));
}

/// With the flag too, what goes is named.
#[test]
fn a_consent_names_what_a_remote_that_is_a_folder_no_longer_has() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    let at = weave.outside().join("side.git");
    bare_origin(&weave, &nest, &at);
    common::git_in(&at, &["update-ref", "refs/heads/main", "main~1"]);
    let out = weave.delete(&["--discard-unpublished"]);
    weave.goes(&out);
    let said = describe(&out);
    assert!(
        said.contains("clone scratch/nest: 1 commit (branch main"),
        "{said}"
    );
}

#[test]
fn a_remote_that_goes_too_holds_nothing() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    let beside = common::under(common::under(&weave.seat, LIB), "scratch/side.git");
    std::fs::create_dir_all(beside.parent().unwrap()).unwrap();
    bare_origin(&weave, &nest, &beside);
    weave.stays(&weave.delete(&[]), &nest, &["branch main", "goes too"]);
}

#[test]
fn two_clones_that_are_each_others_remote_are_both_named() {
    let weave = Weave::with_a_seat();
    let (one, two) = (weave.clone_at("scratch/one"), weave.clone_at("scratch/two"));
    commit(&one, "work.txt", TYPED);
    common::git_in(&two, &["pull", "-q", one.to_str().unwrap(), "main"]);
    for (nest, other) in [(&one, &two), (&two, &one)] {
        let url = common::file_url(other);
        common::git_in(nest, &["remote", "set-url", "origin", &url]);
        common::git_in(nest, &["fetch", "-q", "origin"]);
    }
    let says = ["clone scratch/one: ", "clone scratch/two: ", "goes too"];
    weave.stays(&weave.delete(&[]), &one, &says);
}

#[test]
fn a_clone_of_the_checkout_it_is_in_goes_unasked() {
    let weave = Weave::with_a_seat();
    let nest = common::under(weave.app(), IGNORED);
    std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
    let (from, into) = (weave.app(), nest.to_str().unwrap());
    let from = from.to_str().unwrap();
    common::git_in(weave.outside(), &["clone", "-q", from, into]);
    weave.goes(&weave.delete(&[]));
}

#[test]
fn a_remote_that_wants_a_password_refuses_and_asks_nobody() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    let (login, asks) = (weave.outside().join("login"), weave.outside().join("asks"));
    let asked = weave.outside().join("asked");
    let answers = format!("#!/bin/sh\necho \"$1\" >> {}\necho typed\n", in_sh(&asked));
    common::write_executable(&asks, answers);
    let wants = "printf 'protocol=https\\nhost=example.invalid\\n\\n' | \
                 git -c credential.helper= credential fill >&2\nexit 1\n";
    std::fs::write(&login, wants).unwrap();
    reach_origin_through(&nest, &login);
    common::git_in(&nest, &["config", "core.askPass", asks.to_str().unwrap()]);
    for (from, program) in [("GIT_ASKPASS", Some(&asks)), ("core.askPass", None)] {
        let env = program.map(|program| ("GIT_ASKPASS", program));
        let by_git = common::git()
            .args(["ls-remote", "origin"])
            .current_dir(&nest)
            .envs(env)
            .output()
            .unwrap();
        assert!(asked.exists(), "{from}, git alone: {}", describe(&by_git));
        std::fs::remove_file(&asked).unwrap();

        let out = common::rwv()
            .args(DELETE)
            .current_dir(weave.primary())
            .envs(env)
            .output()
            .unwrap();
        weave.stays(&out, &nest, &["could not ask", "1 commit (branch main"]);
        let said = describe(&out);
        assert!(!said.contains("no answer in time"), "{from}: {said}");
        let asked = std::fs::read_to_string(&asked).unwrap_or_default();
        assert_eq!(asked, "", "{from}: {said}");
    }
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
    let broken: [(&str, Breaks); 6] = [
        ("a link of one empty line", |git| {
            std::fs::rename(git, git.with_file_name("away")).unwrap();
            std::fs::write(git, "\n").unwrap();
        }),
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

/// A cache as uv makes one, with an empty file named `.git` in it.
#[test]
fn an_empty_file_of_the_name_is_no_repository() {
    let removals: [(&[&str], bool); 3] = [
        (DELETE, false),
        (&["land", "--retire"], true),
        (&["member", "remove", "--delete", APP], true),
    ];
    for (remove, in_the_seat) in removals {
        let weave = Weave::with_a_seat();
        let cache = common::under(weave.app(), ".uv-cache");
        let built = common::under(&cache, "sdists-v11/pypi/dep");
        std::fs::create_dir_all(&built).unwrap();
        std::fs::write(cache.join(".gitignore"), "*").unwrap();
        std::fs::write(built.join("built.whl"), "wheel\n").unwrap();
        for empty in [".git", ".gitignore"] {
            std::fs::write(common::under(&cache, "sdists-v11").join(empty), "").unwrap();
        }
        let at = match in_the_seat {
            true => &weave.seat,
            false => weave.primary(),
        };
        let said = describe(&run(remove, at));
        assert!(!weave.app().exists(), "{remove:?}: {said}");
    }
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
    let named = "clone scratch/nest: 1 commit (branch main)";
    let out = run(&["land", "--retire"], &weave.seat);
    weave.stays(&out, &nest, &[named, "rwv land --continue"]);
    let let_go = ["land", "--continue", "--discard-unpublished"];
    let out = run(&let_go, &weave.seat);
    weave.goes(&out);
    assert!(describe(&out).contains(named), "{}", describe(&out));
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
    let delete = [DELETE, flags].concat();
    held_at(weave, &delete, weave.primary(), "remove-marked")
}

/// `rwv args` run at `cwd`, held at the first `point` it passes. Of a
/// workweave's checkouts the app's is removed first, the project's last.
#[cfg(feature = "test-pause")]
fn held_at(weave: &Weave, args: &[&str], cwd: &Path, point: &str) -> crate::common::pause::Paused {
    let mut rwv = common::rwv_std();
    rwv.args(args).current_dir(cwd);
    let holds = std::fs::read_dir(weave.outside()).unwrap().count();
    let hold = weave.outside().join(format!("hold-{holds}"));
    crate::common::pause::Paused::spawn(rwv, point, &hold).unwrap_or_else(|e| panic!("{e}"))
}

/// Take from the mark of the app's cut removal what 0.28.2 wrote none of: the
/// repositories in the checkout, and when they were judged.
#[cfg(feature = "test-pause")]
fn as_0_28_2_marked_it(weave: &Weave) {
    let store = common::under(weave.primary(), APP).join(".git");
    let mut pending = vec![store];
    let mut marks = 0;
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if !text.contains("\"nested_judged_at\"") {
                continue;
            }
            let mut mark: serde_json::Value = serde_json::from_str(&text).unwrap();
            let intent = mark["intent"].as_object_mut().unwrap();
            let removal = match intent.values_mut().next().unwrap() {
                serde_json::Value::Object(removal) => removal,
                _ => intent,
            };
            assert!(removal.remove("nested").is_some(), "{text}");
            assert!(removal.remove("nested_judged_at").is_some(), "{text}");
            std::fs::write(&path, mark.to_string()).unwrap();
            marks += 1;
        }
    }
    assert_eq!(marks, 1);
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

#[cfg(feature = "test-pause")]
#[test]
fn the_line_printed_over_a_cut_removal_ends_it() {
    let removals: [(&[&str], bool); 2] = [
        (DELETE, false),
        (&["member", "remove", "--delete", APP], true),
    ];
    for (remove, in_the_seat) in removals {
        for (by_0_28_2, worked_in_since) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let weave = Weave::with_a_seat();
            let nest = weave.clone_at(IGNORED);
            commit(&nest, "work.txt", TYPED);
            let at = match in_the_seat {
                true => &weave.seat,
                false => weave.primary(),
            };
            let let_go = [remove, &["--discard-unpublished"]].concat();
            held_at(&weave, &let_go, at, "remove-marked").kill();
            if by_0_28_2 {
                as_0_28_2_marked_it(&weave);
            }
            if worked_in_since {
                commit(&nest, "since.txt", TYPED);
                let fixed = describe(&run(&["doctor", "--fix"], weave.primary()));
                assert!(nest.join("since.txt").exists(), "{fixed}");
                assert!(fixed.contains("clone scratch/nest: "), "{fixed}");
            }
            let first = format!("rwv {}", remove.join(" "));
            typed_as_printed(&first, at, &weave.app(), &["--discard-unpublished"]);
        }
    }
}

/// A person cleared the folder a killed removal left and started anew in it.
#[cfg(feature = "test-pause")]
#[test]
fn clones_a_removal_of_0_28_2_left_in_pieces_go_by_the_printed_line() {
    let weave = Weave::with_a_seat();
    let (one, two) = (weave.clone_at("scratch/one"), weave.clone_at("scratch/two"));
    held_before_deleting(&weave, &[]).kill();
    as_0_28_2_marked_it(&weave);
    std::fs::remove_file(one.join("base.txt")).unwrap();
    std::fs::remove_file(two.join(".git/HEAD")).unwrap();
    let first = format!("rwv {}", DELETE.join(" "));
    let flags = ["--discard-unpublished"];
    typed_as_printed(&first, weave.primary(), &weave.seat, &flags);
}

/// The restore point holds the edit the cut removal had deleted by then.
#[cfg(feature = "test-pause")]
#[test]
fn an_edit_a_cut_removal_kept_is_never_said_to_be_missing() {
    let weave = Weave::with_a_seat();
    let app = common::under(weave.primary(), APP);
    let edited = weave.app().join("mine.txt");
    std::fs::write(&edited, TYPED).unwrap();
    held_before_deleting(&weave, &["--discard-uncommitted"]).kill();
    std::fs::remove_file(&edited).unwrap();
    let out = run(&["member", "remove", APP, "--delete"], &weave.seat);
    assert!(!weave.app().exists(), "{}", describe(&out));
    keeps_mine_and_says_so(&app, &out);
}

/// A repository is left beside where the edit was, in the checkout of the
/// project, which the third removal cut short is of.
#[cfg(feature = "test-pause")]
#[test]
fn an_edit_kept_from_beside_a_repository_is_never_said_to_be_missing() {
    let weave = Weave::with_a_seat();
    let project = common::under(&weave.seat, "projects/proj");
    weave.clone_with(&project.join(UNTRACKED), &["--no-tags"]);
    let edited = project.join("mine.txt");
    std::fs::write(&edited, TYPED).unwrap();
    for _ in 0..3 {
        held_before_deleting(&weave, &["--discard-uncommitted"]).kill();
    }
    let members = [weave.app(), common::under(&weave.seat, LIB)];
    assert!(members.iter().all(|member| !member.exists()));
    std::fs::remove_file(&edited).unwrap();
    let out = weave.delete(&["--discard-uncommitted"]);
    weave.goes(&out);
    keeps_mine_and_says_so(&common::under(weave.primary(), "projects/proj"), &out);
}

#[cfg(feature = "test-pause")]
fn keeps_mine_and_says_so(store: &Path, out: &Output) {
    let kept = ["log", "--all", "-m", "--format=", "--name-only"];
    let kept = common::git_in(store, &kept);
    assert!(kept.contains("mine.txt"), "{kept}");
    let said = describe(out);
    assert!(said.contains("is kept as restore point"), "{said}");
    assert!(!said.contains("holds none of their files"), "{said}");
}

#[cfg(feature = "test-pause")]
#[test]
fn a_retire_cut_short_ends_by_the_lines_it_prints() {
    for by_0_28_2 in [false, true] {
        let weave = Weave::with_a_seat();
        let nest = weave.clone_at(IGNORED);
        commit(&nest, "work.txt", TYPED);
        let refused = run(&["land", "--retire"], &weave.seat);
        assert!(!refused.status.success(), "{}", describe(&refused));
        let let_go = ["land", "--continue", "--discard-unpublished"];
        held_at(&weave, &let_go, &weave.seat, "remove-marked").kill();
        if by_0_28_2 {
            as_0_28_2_marked_it(&weave);
        }
        commit(&nest, "since.txt", TYPED);
        let abandon = "rwv land --continue --abandon-interrupted";
        let out = run(&["land", "--continue"], &weave.seat);
        weave.stays(&out, &nest, &[abandon]);
        let flags = ["--discard-unpublished"];
        typed_as_printed(abandon, &weave.seat, &weave.seat, &flags);
    }
}

/// The consent is for what the run named, not for what came while it went on.
#[cfg(feature = "test-pause")]
#[test]
fn work_made_once_a_cut_removal_is_taken_up_stays() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    held_before_deleting(&weave, &["--discard-unpublished"]).kill();
    as_0_28_2_marked_it(&weave);
    let let_go = [DELETE, &["--discard-unpublished"]].concat();
    let held = held_at(&weave, &let_go, weave.primary(), "recover-marked");
    commit(&nest, "since.txt", TYPED);
    let later = weave.clone_at("scratch/later");
    std::fs::write(later.join("base.txt"), TYPED).unwrap();
    let out = held.release();
    weave.stays(
        &out,
        &nest,
        &["clone scratch/nest: 2 commits (branch main)"],
    );
    let edited = "clone scratch/later: 1 edited file (base.txt)";
    weave.stays(&out, &later, &[edited]);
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

/// The delete goes on to a full clone once the checkouts before it are gone.
#[cfg(feature = "test-pause")]
#[test]
fn what_is_made_in_a_full_clone_after_it_was_judged_stays() {
    type Makes = fn(&Path);
    let made: [(Makes, &str); 4] = [
        (|extra| commit(extra, "work.txt", TYPED), "1 commit"),
        (
            |extra| std::fs::write(extra.join("base.txt"), TYPED).unwrap(),
            "1 edited file (base.txt)",
        ),
        (
            |extra| {
                std::fs::write(extra.join("base.txt"), TYPED).unwrap();
                common::git_in(extra, &["stash", "-q"]);
            },
            "edits set aside",
        ),
        (
            |extra| commit(&extra.join("vendor/nest"), "work.txt", TYPED),
            "clone vendor/nest: 1 commit",
        ),
    ];
    for (make, named) in made {
        let weave = Weave::with_a_seat();
        let extra = weave.clone_with(&weave.app().with_file_name("extra"), &["--no-tags"]);
        weave.clone_with(&extra.join("vendor/nest"), &["--no-tags"]);
        std::fs::write(extra.join(".git/info/exclude"), "vendor/\n").unwrap();
        let held = held_before_deleting(&weave, &[]);
        make(&extra);
        weave.stays(&held.release(), &extra, &[named]);
        weave.stays(&weave.delete(&[]), &extra, &[]);
    }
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

/// The last line `said` offers that waives a refusal.
pub(super) fn offered(said: &str) -> String {
    said.lines()
        .flat_map(|line| line.split('`'))
        .map(str::trim)
        .rfind(|words| words.starts_with("rwv ") && words.contains(" --discard-"))
        .unwrap_or_else(|| panic!("no line that goes on in {said}"))
        .to_owned()
}

/// Type `first` at `at`, then each line its refusals offer, as printed, until
/// `gone` is: one refusal for each flag of `flags`, the last line with them all.
fn typed_as_printed(first: &str, at: &Path, gone: &Path, flags: &[&str]) {
    let mut typed = first.to_owned();
    for _ in flags {
        let said = describe(&common::run_advised(&typed, at));
        assert!(gone.exists(), "`{typed}` went: {said}");
        typed = offered(&said);
    }
    let said = describe(&common::run_advised(&typed, at));
    assert!(!gone.exists(), "`{typed}` refused: {said}");
    for flag in flags {
        assert_eq!(typed.matches(flag).count(), 1, "`{typed}` for {flag}");
    }
}

#[test]
fn the_lines_a_delete_prints_lead_out() {
    const UNCOMMITTED: &str = "--discard-uncommitted";
    const UNLANDED: &str = "--discard-unlanded";
    const UNPUBLISHED: &str = "--discard-unpublished";
    const UNRECOGNIZED: &str = "--discard-unrecognized";
    type Leaves = fn(&Weave);
    fn clone_with_a_commit(weave: &Weave) {
        commit(&weave.clone_at(IGNORED), "work.txt", TYPED);
    }
    fn detached_commit(weave: &Weave) {
        common::git_in(weave.app(), &["checkout", "-q", "--detach"]);
        commit(&weave.app(), "aside.txt", TYPED);
    }
    fn jj_clone_with_work(weave: &Weave, at: &str) {
        let at = common::under(weave.app(), at);
        let store = jj_clone(weave, &at);
        jj_keeps(&store, "origin/main^{tree}", "origin/main", "mine");
        std::fs::write(at.join("base.txt"), TYPED).unwrap();
    }
    let made: [(Leaves, &[&str]); 10] = [
        (|weave| jj_clone_with_work(weave, IGNORED), &[UNPUBLISHED]),
        (
            |weave| jj_clone_with_work(weave, UNTRACKED),
            &[UNCOMMITTED, UNPUBLISHED],
        ),
        (
            |weave| {
                weave.clone_at(IGNORED);
                std::fs::rename(weave.upstream(), weave.outside().join("gone")).unwrap();
            },
            &[UNPUBLISHED],
        ),
        (
            |weave| commit(&weave.clone_at(UNTRACKED), "work.txt", TYPED),
            &[UNCOMMITTED, UNPUBLISHED],
        ),
        (
            |weave| std::fs::write(weave.clone_at(UNTRACKED).join("base.txt"), TYPED).unwrap(),
            &[UNCOMMITTED, UNPUBLISHED],
        ),
        (
            |weave| {
                clone_with_a_commit(weave);
                std::fs::write(weave.app().join("typed.txt"), TYPED).unwrap();
            },
            &[UNCOMMITTED, UNPUBLISHED],
        ),
        (
            |weave| {
                add_a_submodule(weave);
                std::fs::write(weave.app().join("sub/typed.txt"), TYPED).unwrap();
            },
            &[UNCOMMITTED, UNPUBLISHED],
        ),
        (
            |weave| {
                clone_with_a_commit(weave);
                std::fs::write(weave.seat.join("notes"), TYPED).unwrap();
            },
            &[UNRECOGNIZED, UNPUBLISHED],
        ),
        (
            |weave| {
                clone_with_a_commit(weave);
                detached_commit(weave);
            },
            &[UNLANDED, UNPUBLISHED],
        ),
        (
            |weave| {
                clone_with_a_commit(weave);
                std::fs::write(weave.app().join("typed.txt"), TYPED).unwrap();
                let lib = common::under(&weave.seat, LIB);
                common::git_in(&lib, &["checkout", "-q", "--detach"]);
                commit(&lib, "aside.txt", TYPED);
                std::fs::write(weave.seat.join("notes"), TYPED).unwrap();
            },
            &[UNCOMMITTED, UNLANDED, UNRECOGNIZED, UNPUBLISHED],
        ),
    ];
    for (leave, flags) in made {
        for first in ["", " --project proj"] {
            let weave = Weave::with_a_seat();
            leave(&weave);
            let first = format!("rwv workweave delete seat{first}");
            typed_as_printed(&first, weave.primary(), &weave.seat, flags);
        }
    }
}

#[test]
fn the_line_over_edits_keeps_the_flag_the_delete_was_given() {
    let weave = Weave::with_a_seat();
    commit(&weave.clone_at(UNTRACKED), "work.txt", TYPED);
    let first = "rwv workweave delete seat --discard-unpublished";
    let refused = describe(&common::run_advised(first, weave.primary()));
    assert!(refused.contains("edits dirty"), "{refused}");
    let ran = common::run_advised(&offered(&refused), weave.primary());
    weave.goes(&ran);
}

#[test]
fn the_lines_a_retire_prints_lead_out() {
    let weave = Weave::with_a_seat();
    commit(&weave.clone_at(IGNORED), "work.txt", TYPED);
    std::fs::write(weave.seat.join("notes"), TYPED).unwrap();
    let flags = ["--discard-unrecognized", "--discard-unpublished"];
    typed_as_printed("rwv land --retire", &weave.seat, &weave.seat, &flags);
}

/// A clone `rwv doctor --fix` moved aside refuses beside each other thing that
/// a removal asks a flag for.
#[test]
fn the_lines_printed_over_a_clone_moved_aside_lead_out() {
    type Leaves = fn(&Weave, &Path);
    const UNCOMMITTED: &str = "--discard-uncommitted";
    const UNRECOGNIZED: &str = "--discard-unrecognized";
    const UNPUBLISHED: &str = "--discard-unpublished";
    let beside: [(Leaves, &[&str]); 3] = [
        (
            |weave, _| std::fs::write(weave.app().join("typed.txt"), TYPED).unwrap(),
            &[UNCOMMITTED, UNRECOGNIZED],
        ),
        (
            |_, aside| std::fs::write(aside.join("typed.txt"), TYPED).unwrap(),
            &[UNCOMMITTED, UNRECOGNIZED, UNPUBLISHED],
        ),
        (
            |weave, _| commit(&weave.clone_at(IGNORED), "work.txt", TYPED),
            &[UNRECOGNIZED, UNPUBLISHED],
        ),
    ];
    for (leave, flags) in beside {
        let weave = Weave::with_a_seat();
        let aside = weave.app().with_file_name(".app.rwv-replaced");
        weave.clone_into(&aside);
        leave(&weave, &aside);
        let first = "rwv workweave delete seat";
        typed_as_printed(first, weave.primary(), &weave.seat, flags);
    }

    let weave = Weave::with_a_seat();
    weave.clone_into(&weave.app().with_file_name(".app.rwv-replaced"));
    commit(&weave.clone_at(IGNORED), "work.txt", TYPED);
    let flags = ["--discard-unrecognized", "--discard-unpublished"];
    typed_as_printed("rwv land --retire", &weave.seat, &weave.seat, &flags);
}

/// `clone` and `other` each the other's only remote, with a commit in both.
fn only_each_other(weave: &Weave, clone: &Path, other: &Path) {
    let (from, into) = (clone.to_str().unwrap(), other.to_str().unwrap());
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    commit(clone, "work.txt", TYPED);
    common::git_in(weave.outside(), &["clone", "-q", from, into]);
    let url = common::file_url(other);
    common::git_in(clone, &["remote", "set-url", "origin", &url]);
    common::git_in(clone, &["fetch", "-q", "--prune", "origin"]);
}

#[test]
fn what_only_a_clone_moved_aside_has_too_is_on_no_remote() {
    for (first, from_the_seat) in [
        ("rwv workweave delete seat", false),
        ("rwv land --retire", true),
    ] {
        let weave = Weave::with_a_seat();
        let aside = weave.app().with_file_name(".app.rwv-replaced");
        weave.clone_with(&aside, &["--no-tags"]);
        let nest = common::under(weave.app(), IGNORED);
        only_each_other(&weave, &aside, &nest);
        let at = match from_the_seat {
            true => weave.seat.clone(),
            false => weave.primary().to_path_buf(),
        };
        let moved_aside = common::run_advised(first, &at);
        weave.stays(&moved_aside, &aside, &["moved a full clone aside to"]);
        let refused = common::run_advised(&offered(&describe(&moved_aside)), &at);
        weave.stays(&refused, &nest, &["clone scratch/nest: ", "goes too"]);
        weave.goes(&common::run_advised(&offered(&describe(&refused)), &at));
    }
}

/// It stands beside the member, and only the member goes.
#[test]
fn a_member_removal_leaves_a_clone_moved_aside_and_counts_it_as_a_remote() {
    for at_the_primary in [false, true] {
        let weave = Weave::with_a_seat();
        let from = match at_the_primary {
            true => {
                weave.goes(&weave.delete(&[]));
                weave.primary().to_path_buf()
            }
            false => weave.seat.clone(),
        };
        let app = common::under(&from, APP);
        let aside = app.with_file_name(".app.rwv-replaced");
        weave.clone_with(&aside, &["--no-tags"]);
        only_each_other(&weave, &aside, &common::under(&app, IGNORED));
        succeed(&["member", "remove", "--delete", APP], &from);
        assert!(!app.exists());
        assert!(aside.join("work.txt").is_file());
    }
}

/// Its own refusal goes by the repair it prints, and what is left then is a
/// clone moved aside like any other.
#[test]
fn a_full_clone_with_a_commit_goes_by_the_lines_printed_over_it() {
    for detached in [false, true] {
        let weave = Weave::with_a_seat();
        let app = weave.app();
        std::fs::remove_dir_all(&app).unwrap();
        let primary = common::under(weave.primary(), APP);
        common::git_in(&primary, &["worktree", "prune"]);
        let exclude = weave.primary().join("projects/proj/.git/info/exclude");
        std::fs::write(exclude, "*.code-workspace\n").unwrap();
        let bare = weave
            .outside()
            .join(format!("{}.git", APP.replace('/', "_")));
        let url = common::file_url(&bare);
        let clone = ["clone", "-q", &url, app.to_str().unwrap()];
        common::git_in(weave.outside(), &clone);
        common::git_in(&app, &["checkout", "-q", "-b", "proj--seat"]);
        if !detached {
            commit(&app, "work.txt", TYPED);
            let said = describe(&weave.delete(&[]));
            for start in ["git -C ", "rwv -C "] {
                let line = said.lines().find_map(|l| l.trim().strip_prefix(start));
                let line = format!("{start}{}", line.unwrap_or_else(|| panic!("{said}")));
                let out = common::run_advised(&line, weave.primary());
                assert!(out.status.success(), "`{line}`: {}", describe(&out));
            }
        } else {
            succeed(&["doctor", "--fix"], &weave.seat);
        }
        let aside = app.with_file_name(".app.rwv-replaced");
        assert!(aside.exists());
        if detached {
            common::git_in(&aside, &["checkout", "-q", "--detach"]);
            commit(&aside, "work.txt", TYPED);
        }
        let said = describe(&weave.delete(&[]));
        assert!(!said.contains("canonical store"), "{said}");
        let flags = match detached {
            false => &["--discard-unrecognized", "--discard-unpublished"][..],
            true => &[
                "--discard-unlanded",
                "--discard-unrecognized",
                "--discard-unpublished",
            ],
        };
        let first = "rwv workweave delete seat";
        typed_as_printed(first, weave.primary(), &weave.seat, flags);
    }
}

/// So nothing is asked of it, and no flag offered that would not remove it.
#[test]
fn a_member_removal_over_a_full_clone_in_its_place_refuses_before_it_writes() {
    for flags in [&[][..], &["--discard-unpublished"]] {
        let weave = Weave::with_a_seat();
        let app = weave.app();
        let url = common::file_url(common::under(weave.primary(), APP));
        std::fs::remove_dir_all(&app).unwrap();
        let clone = ["clone", "-q", &url, app.to_str().unwrap()];
        common::git_in(weave.outside(), &clone);
        std::fs::write(app.join("README.md"), "set aside\n").unwrap();
        common::git_in(&app, &["add", "README.md"]);
        common::git_in(&app, &["stash", "-q"]);
        let before = as_recorded(&weave);

        let out = run(&[REMOVE, flags].concat(), &weave.seat);

        let said = describe(&out);
        common::cli::refused(&out, RefusalKind::StandaloneInWorkweave);
        assert_eq!(as_recorded(&weave), before, "{said}");
        assert!(said.contains("is a full clone"), "{said}");
        assert!(
            said.contains("--discard-") != flags.is_empty(),
            "no flag but those given: {said}"
        );
        let stashed = common::git_in(&app, &["stash", "list"]);
        assert!(!stashed.trim().is_empty(), "{said}");

        std::fs::rename(&app, weave.outside().join("kept")).unwrap();
        let line = common::advised_command(&said, "rwv member remove github");
        let out = common::run_advised(&line, &weave.seat);
        assert!(out.status.success(), "`{line}`: {}", describe(&out));
        assert_ne!(as_recorded(&weave), before);
    }
}

/// The other member's checkout goes in the same run.
#[test]
fn a_full_clone_that_is_the_only_remote_of_a_clone_in_another_member_goes_with_neither() {
    for name in ["extra", "app"] {
        let weave = Weave::with_a_seat();
        let full = weave.app().with_file_name(name);
        if full.exists() {
            std::fs::remove_dir_all(&full).unwrap();
        }
        weave.clone_with(&full, &["--no-tags"]);
        let nest = common::under(common::under(&weave.seat, LIB), IGNORED);
        only_each_other(&weave, &full, &nest);
        let first = weave.delete(&[]);
        let said = describe(&first);
        assert!(!first.status.success(), "{said}");
        assert!(full.exists() && nest.exists(), "{said}");
        // One checkout is named at a time; once its clone is out, the other is.
        let kept = weave.outside().join("kept");
        let (moved, other, says) = match said.contains("clone scratch/nest: ") {
            true => (&nest, &full, "the checkout, a full clone: "),
            false => (&full, &nest, "clone scratch/nest: "),
        };
        std::fs::rename(moved, &kept).unwrap();
        let second = weave.delete(&[]);
        let said = describe(&second);
        assert!(!second.status.success() && other.exists(), "{said}");
        assert!(said.contains(says), "{said}");
    }
}

/// In place of a linked checkout: where `rwv doctor --fix` left it, or a person.
#[test]
fn what_only_a_full_clone_at_a_members_depth_holds_counts() {
    type Leaves = fn(&Weave, &Path);
    let holds: [(&str, Leaves); 3] = [
        ("edits set aside", |_, at| {
            std::fs::write(at.join("base.txt"), TYPED).unwrap();
            common::git_in(at, &["stash", "-q"]);
        }),
        ("tag mine", |_, at| {
            common::git_in(at, &["checkout", "-q", "--detach"]);
            commit(at, "work.txt", TYPED);
            common::git_in(at, &["tag", "mine"]);
            common::git_in(at, &["checkout", "-q", "main"]);
        }),
        ("where no repository stands now", |weave, at| {
            let hub = weave.outside().join("hub.git");
            commit(at, "work.txt", TYPED);
            bare_origin(weave, at, &hub);
            std::fs::remove_dir_all(hub).unwrap();
        }),
    ];
    let places: [(&str, &[&str]); 3] = [
        (
            ".app.rwv-replaced",
            &["--discard-unrecognized", "--discard-unpublished"],
        ),
        ("extra", &["--discard-unpublished"]),
        ("lib", &["--discard-unpublished"]),
    ];
    for (says, leave) in holds {
        for (name, flags) in places {
            for retires in [false, true] {
                let weave = Weave::with_a_seat();
                let at = weave.app().with_file_name(name);
                if at.exists() {
                    if retires {
                        // A member the landing would compose first.
                        continue;
                    }
                    std::fs::remove_dir_all(&at).unwrap();
                }
                weave.clone_with(&at, &["--no-tags"]);
                leave(&weave, &at);
                let (first, from) = match retires {
                    true => ("rwv land --retire", weave.seat.clone()),
                    false => ("rwv workweave delete seat", weave.primary().to_path_buf()),
                };
                let mut out = common::run_advised(first, &from);
                for flag in flags {
                    let said = describe(&out);
                    assert!(!out.status.success(), "{name}: {said}");
                    assert!(at.exists(), "{name}: {said}");
                    if *flag == "--discard-unpublished" {
                        assert!(said.contains("the checkout, a full clone: "), "{said}");
                        assert!(said.contains(says), "{says}: {said}");
                    }
                    let line = offered(&said);
                    assert!(line.contains(flag), "{line}");
                    out = common::run_advised(&line, &from);
                }
                weave.goes(&out);
            }
        }
    }
}

/// With no network either.
#[test]
fn a_full_clone_nobody_worked_in_goes_unasked() {
    let weave = Weave::with_a_seat();
    let extra = weave.clone_with(&weave.app().with_file_name("extra"), &["--no-tags"]);
    unreachable(&weave, &extra);
    weave.goes(&weave.delete(&[]));
}

/// As one inside a checkout does.
#[test]
fn a_full_clone_nobody_worked_in_with_another_push_address_goes_unasked() {
    let weave = Weave::with_a_seat();
    let extra = weave.clone_with(&weave.app().with_file_name("extra"), &["--no-tags"]);
    unreachable(&weave, &extra);
    let elsewhere = ["remote", "set-url", "--push", "origin"];
    common::git_in(&extra, &[&elsewhere[..], &["ssh://127.0.0.1:9/x"]].concat());
    let (out, asked) = traced_delete(&weave, &[]);
    weave.goes(&out);
    assert!(!asked, "{}", describe(&out));
}

#[test]
fn the_line_a_member_removal_prints_keeps_the_flag_for_a_shared_clone() {
    let weave = Weave::with_a_seat();
    weave.goes(&weave.delete(&[]));
    let app = common::under(weave.primary(), APP);
    commit(
        &weave.clone_into(&common::under(&app, IGNORED)),
        "work.txt",
        TYPED,
    );
    let first = format!("rwv member remove {APP} --delete --delete-shared-clone");
    let refused = describe(&common::run_advised(&first, weave.primary()));
    let line = offered(&refused);
    assert!(line.contains(" --delete-shared-clone"), "{line}");
    let said = describe(&common::run_advised(&line, weave.primary()));
    assert!(!app.exists(), "{said}");
}

/// An ignored directory of the app's nobody may list, with a file in it.
#[cfg(unix)]
fn closed_directory(weave: &Weave) -> PathBuf {
    let data = common::under(weave.app(), "scratch/data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("table"), "x").unwrap();
    set_mode(&data, 0o000);
    data
}

#[cfg(unix)]
pub(super) fn set_mode(dir: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
fn mode_of(dir: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(dir).unwrap().permissions().mode() & 0o777
}

#[cfg(unix)]
#[test]
fn a_directory_closed_to_its_owner_goes_with_no_flag() {
    let weave = Weave::with_a_seat();
    closed_directory(&weave);
    weave.goes(&weave.delete(&[]));

    let weave = Weave::with_a_seat();
    closed_directory(&weave);
    weave.goes(&run(&["land", "--retire"], &weave.seat));

    let weave = Weave::with_a_seat();
    closed_directory(&weave);
    succeed(&["member", "remove", "--delete", APP], &weave.seat);
    assert!(!weave.app().exists());
}

#[cfg(unix)]
#[test]
fn a_clone_in_a_directory_closed_to_its_owner_counts() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at("scratch/data/nest");
    commit(&nest, "work.txt", TYPED);
    set_mode(nest.parent().unwrap(), 0o000);
    let out = weave.delete(&[]);
    set_mode(nest.parent().unwrap(), 0o700);
    let named = "clone scratch/data/nest: 1 commit (branch main)";
    weave.stays(&out, &nest, &[named]);
}

#[cfg(unix)]
#[test]
fn a_workweave_goes_by_no_word_while_its_root_cannot_be_listed() {
    let weave = Weave::with_a_seat();
    let typed = weave.seat.join("todo");
    std::fs::write(&typed, TYPED).unwrap();
    set_mode(&weave.seat, 0o311);
    let outs = [&[][..], &["--discard-unrecognized"]].map(|flags| weave.delete(flags));
    set_mode(&weave.seat, 0o755);
    for out in outs {
        let named = format!("failed to list {}", weave.seat.display());
        weave.stays(&out, &weave.seat, &[&named, "Permission denied"]);
        assert_eq!(std::fs::read_to_string(&typed).unwrap(), TYPED);
        assert!(weave.app().exists());
    }
}

#[cfg(unix)]
#[test]
fn a_refused_delete_opens_nothing_it_could_list() {
    let weave = Weave::with_a_seat();
    let nest = weave.clone_at(IGNORED);
    commit(&nest, "work.txt", TYPED);
    let read_only = common::under(weave.app(), "scratch/cache");
    std::fs::create_dir_all(&read_only).unwrap();
    set_mode(&read_only, 0o555);
    let out = weave.delete(&[]);
    let mode = mode_of(&read_only);
    set_mode(&read_only, 0o755);
    weave.stays(&out, &nest, &[]);
    assert_eq!(mode, 0o555);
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
        assert!(said.contains(&named), "no `{named}` in {said}");
        assert!(!said.contains("worktree remove"), "{said}");
        assert!(!said.contains("for good"), "{said}");
        said
    }

    /// [`Self::stands_named`], with taking the link away as the way on.
    fn is_named(&self, out: &Output) -> String {
        let said = self.stands_named(out);
        assert!(said.contains("Take the link "), "no way on in {said}");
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
    let refused = describe(&run(&["land", "--continue"], &weave.seat));
    assert!(refused.contains("its folder is gone"), "{refused}");
    std::fs::create_dir_all(&moved.link).unwrap();
    let clone = common::under(weave.primary(), APP);
    common::git_in(&clone, &["worktree", "repair"]);
    common::git_in(&moved.link, &["restore", "."]);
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
    assert!(said.contains(&unlock), "{said}");
    assert!(!said.contains("worktree remove"), "{said}");
    common::git_in(&clone, &["worktree", "unlock", app_word]);
    succeed(REMOVE, &weave.seat);
    assert!(!app.exists());
}
