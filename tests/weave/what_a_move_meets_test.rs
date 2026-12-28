//! What `rwv switch` and `rwv update` do about a file standing where the commit
//! they bring a checkout to has one.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;
use common::{cli::describe, git_in};

const PROJECT: &str = "p";
const APP: &str = "github/o/app";
const LIB: &str = "github/o/lib";
const BROUGHT: &str = "brought\n";

struct Weave(common::PushWorkspace);

impl Weave {
    fn new() -> Self {
        Self(common::build_workspace(
            PROJECT,
            &[(APP, "owned"), (LIB, "owned")],
        ))
    }

    fn root(&self) -> &Path {
        &self.0.workspace
    }

    fn lib(&self) -> PathBuf {
        self.root().join(LIB)
    }

    fn project(&self) -> PathBuf {
        self.root().join("projects").join(PROJECT)
    }

    fn run(&self, args: &[&str]) -> Output {
        common::rwv()
            .args(args)
            .current_dir(self.root())
            .output()
            .unwrap()
    }

    #[track_caller]
    fn done(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "rwv {args:?}: {}", describe(&out));
        describe(&out)
    }

    #[track_caller]
    fn refused(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "rwv {args:?}: {}", describe(&out));
        describe(&out)
    }

    /// `main` checked out, with a branch `feat` on which the second member has
    /// a commit that brings `new.txt` and changes `README`.
    fn with_a_branch() -> Self {
        let weave = Self::new();
        weave.done(&["branch", "create", "feat"]);
        commit_the_new_file(&weave.lib());
        weave.done(&["lock", "--commit"]);
        weave.done(&["switch", "main"]);
        weave
    }

    /// The second member one commit behind its pin, which brings `new.txt` and
    /// changes `README`.
    fn behind() -> Self {
        let weave = Self::new();
        commit_the_new_file(&weave.lib());
        git_in(weave.lib(), &["push", "-q", "origin", "main"]);
        weave.done(&["lock", "--commit"]);
        git_in(weave.lib(), &["reset", "-q", "--hard", "HEAD~1"]);
        weave
    }
}

fn commit_the_new_file(dir: &Path) {
    write(dir, "new.txt", BROUGHT);
    write(dir, "README", "changed\n");
    git_in(dir, &["add", "-A"]);
    git_in(dir, &["commit", "-qm", "a new file"]);
}

fn write(dir: &Path, file: &str, text: &str) {
    std::fs::write(dir.join(file), text).unwrap();
}

fn read(dir: &Path, file: &str) -> String {
    common::read_normalized(dir.join(file))
}

fn branch(dir: impl AsRef<Path>) -> String {
    git_in(dir, &["branch", "--show-current"])
}

fn ignore_the_new_file(dir: &Path) {
    let info = dir.join(".git").join("info");
    std::fs::create_dir_all(&info).unwrap();
    write(&info, "exclude", "new.txt\n");
}

#[test]
fn a_switch_moves_nothing_where_a_file_of_a_persons_is_in_a_members_way() {
    for ignored in [false, true] {
        let weave = Weave::with_a_branch();
        let lib = weave.lib();
        write(&lib, "new.txt", "mine\n");
        if ignored {
            ignore_the_new_file(&lib);
        }

        let said = weave.refused(&["switch", "feat"]);

        assert!(said.contains("new.txt"), "{said}");
        for dir in [weave.project(), weave.root().join(APP), lib.clone()] {
            assert_eq!(branch(&dir), "main", "{}: {said}", dir.display());
        }
        assert_eq!(read(&lib, "new.txt"), "mine\n");
    }
}

#[test]
fn a_switch_goes_through_over_a_new_file_with_the_very_bytes_it_brings() {
    for ignored in [false, true] {
        let weave = Weave::with_a_branch();
        let lib = weave.lib();
        write(&lib, "new.txt", BROUGHT);
        if ignored {
            ignore_the_new_file(&lib);
        }

        weave.done(&["switch", "feat"]);

        assert_eq!(branch(&lib), "feat");
        assert_eq!(git_in(&lib, &["status", "--porcelain"]), "");
        assert_eq!(read(&lib, "new.txt"), BROUGHT);
    }
}

#[test]
fn an_update_leaves_a_member_with_a_file_in_the_way_and_names_the_file() {
    for ignored in [false, true] {
        let weave = Weave::behind();
        let lib = weave.lib();
        let stood = git_in(&lib, &["rev-parse", "HEAD"]);
        write(&lib, "new.txt", "mine\n");
        if ignored {
            ignore_the_new_file(&lib);
        }

        let said = weave.refused(&["update"]);

        assert!(said.contains("new.txt"), "{said}");
        assert_eq!(git_in(&lib, &["rev-parse", "HEAD"]), stood, "{said}");
        assert_eq!(read(&lib, "new.txt"), "mine\n");
    }
}

#[test]
fn an_update_goes_through_over_a_new_file_with_the_very_bytes_it_brings() {
    let weave = Weave::behind();
    let lib = weave.lib();
    write(&lib, "new.txt", BROUGHT);

    weave.done(&["update"]);

    assert_eq!(git_in(&lib, &["status", "--porcelain"]), "");
    assert_eq!(read(&lib, "README"), "changed\n");
}

#[test]
fn an_update_leaves_a_submodule_git_is_told_to_ignore_where_a_file_comes_in_its_place() {
    let weave = Weave::new();
    let lib = weave.lib();
    let sub = lib.join("sub");
    let url = common::file_url(&weave.0.manifest_bares[0].1);
    let with_submodules = |args: &[&str]| {
        let from_a_file = [("protocol.file.allow", "always")];
        common::git_in_configured(&lib, &from_a_file, &[&["submodule"], args].concat())
    };
    with_submodules(&["add", "-q", &url, "sub"]);
    let ignore = ["config", "-f", ".gitmodules", "submodule.sub.ignore", "all"];
    git_in(&lib, &ignore);
    git_in(&lib, &["commit", "-qam", "a submodule"]);
    git_in(&lib, &["rm", "-q", "sub"]);
    write(&lib, "sub", BROUGHT);
    git_in(&lib, &["add", "-A"]);
    git_in(&lib, &["commit", "-qm", "a file in its place"]);
    git_in(&lib, &["push", "-q", "origin", "main"]);
    weave.done(&["lock", "--commit"]);
    git_in(&lib, &["reset", "-q", "--hard", "HEAD~1"]);
    with_submodules(&["update", "-q", "--init"]);
    let stood = git_in(&lib, &["rev-parse", "HEAD"]);
    write(&sub, "README", "mine\n");
    write(&sub, "new.txt", "mine\n");
    assert_eq!(git_in(&lib, &["status", "--porcelain"]), "");

    let said = weave.refused(&["update"]);

    assert_eq!(git_in(&lib, &["rev-parse", "HEAD"]), stood, "{said}");
    assert_eq!(read(&sub, "README"), "mine\n", "{said}");
    assert_eq!(read(&sub, "new.txt"), "mine\n", "{said}");
    let sub = Path::new(LIB).join("sub");
    assert!(said.contains(sub.to_str().unwrap()), "{said}");
}

/// Replaces the second member's clone by one that has no file contents but
/// those of the commit it stands on.
fn with_a_partial_clone(weave: &Weave) {
    let lib = weave.lib();
    let (_, bare) = &weave.0.manifest_bares[1];
    let stands = git_in(&lib, &["rev-parse", "HEAD"]);
    git_in(bare, &["config", "uploadpack.allowFilter", "true"]);
    git_in(bare, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    std::fs::remove_dir_all(&lib).unwrap();
    let url = common::file_url(bare);
    let to = lib.to_str().unwrap();
    let clone = ["clone", "-q", "--filter=blob:none", "--no-checkout"];
    let clone = [&clone[..], &[url.as_str(), to]].concat();
    git_in(weave.root(), &clone);
    git_in(&lib, &["reset", "-q", "--hard", &stands]);
    let missing = git_in(&lib, &["rev-list", "--objects", "--missing=print", "--all"]);
    assert!(missing.contains("\n?"), "the clone lacks a text: {missing}");
}

#[test]
fn an_update_brings_a_partial_clone_the_texts_it_lacks() {
    let weave = Weave::behind();
    with_a_partial_clone(&weave);
    let lib = weave.lib();
    write(&lib, "elsewhere.txt", "mine\n");

    weave.done(&["update"]);

    assert_eq!(read(&lib, "new.txt"), BROUGHT);
    assert_eq!(read(&lib, "elsewhere.txt"), "mine\n");
}

#[test]
fn an_update_that_cannot_get_a_partial_clones_texts_writes_nothing_and_says_what_git_said() {
    let weave = Weave::behind();
    with_a_partial_clone(&weave);
    let lib = weave.lib();
    let stood = git_in(&lib, &["rev-parse", "HEAD"]);
    let (_, bare) = &weave.0.manifest_bares[1];
    std::fs::rename(bare, bare.with_extension("gone")).unwrap();

    let said = weave.refused(&["update"]);

    assert!(said.contains("promisor remote"), "{said}");
    assert_eq!(git_in(&lib, &["rev-parse", "HEAD"]), stood);
    assert_eq!(git_in(&lib, &["status", "--porcelain"]), "");
}

/// `main` and `feat` each with a `Cargo.lock` of its own, which rwv wrote.
fn with_generated_locks() -> Weave {
    let weave = Weave::new();
    let project = weave.project();
    let lib = weave.lib();
    let package = "[package]\nname = \"lib\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    write(&lib, "Cargo.toml", package);
    std::fs::create_dir(lib.join("src")).unwrap();
    write(&lib.join("src"), "lib.rs", "");
    git_in(&lib, &["add", "-A"]);
    git_in(&lib, &["commit", "-qm", "a package"]);
    weave.done(&["lock", "--commit"]);
    weave.done(&["doctor", "--fix"]);
    let commit = |what: &str| {
        let text = read(&project, "Cargo.lock") + &format!("# {what}\n");
        write(&project, "Cargo.lock", &text);
        repoweave::owned_state::stamp_owned_digest(&project, "Cargo.lock", text.as_bytes())
            .unwrap();
        git_in(&project, &["add", "-A"]);
        git_in(&project, &["add", "-f", "Cargo.lock"]);
        git_in(&project, &["commit", "-qm", what]);
    };
    commit("on main");
    weave.done(&["branch", "create", "feat"]);
    commit("on feat");
    weave.done(&["switch", "main"]);
    weave
}

#[test]
fn a_switch_keeps_a_changed_generated_file_and_names_the_restore_point() {
    let weave = with_generated_locks();
    let project = weave.project();
    let changed = read(&project, "Cargo.lock") + "# mine\n";
    write(&project, "Cargo.lock", &changed);

    let said = weave.done(&["switch", "feat"]);

    assert_eq!(branch(&project), "feat");
    assert!(!read(&project, "Cargo.lock").contains("# mine"), "{said}");
    assert!(said.contains("kept as restore point"), "{said}");
    assert!(said.contains("rwv restore-point restore"), "{said}");
}

#[test]
fn a_pull_keeps_a_changed_generated_file_and_names_the_restore_point() {
    let weave = with_generated_locks();
    let project = weave.project();
    let as_committed = read(&project, "Cargo.lock");
    write(&project, "Cargo.lock", &(as_committed + "# next\n"));
    git_in(&project, &["commit", "-qam", "next"]);
    let next = git_in(&project, &["rev-parse", "HEAD"]);
    git_in(weave.lib(), &["push", "-q", "origin", "main"]);
    git_in(&project, &["push", "-q", "origin", "main"]);
    git_in(&project, &["reset", "-q", "--hard", "HEAD~1"]);
    let changed = read(&project, "Cargo.lock") + "# mine\n";
    write(&project, "Cargo.lock", &changed);

    let said = weave.done(&["pull"]);

    assert_eq!(git_in(&project, &["rev-parse", "HEAD"]), next, "{said}");
    assert!(!read(&project, "Cargo.lock").contains("# mine"), "{said}");
    assert!(said.contains("rwv restore-point restore"), "{said}");
}

#[test]
fn a_switch_writes_over_a_lock_file_as_rwv_left_it_and_keeps_nothing() {
    let weave = with_generated_locks();
    let project = weave.project();
    let package = weave.lib().join("Cargo.toml");
    let text = std::fs::read_to_string(&package).unwrap();
    std::fs::write(&package, text.replace("0.1.0", "0.2.0")).unwrap();
    weave.done(&["materialize"]);
    assert!(read(&project, "Cargo.lock").contains("0.2.0"));

    let said = weave.done(&["switch", "feat"]);

    assert_eq!(branch(&project), "feat");
    assert!(!said.contains("restore point"), "{said}");
}

#[test]
fn a_switch_is_refused_over_a_lock_file_somebody_removed() {
    let weave = with_generated_locks();
    let project = weave.project();
    std::fs::remove_file(project.join("Cargo.lock")).unwrap();

    let said = weave.refused(&["switch", "feat"]);

    assert!(said.contains("Cargo.lock"), "{said}");
    assert_eq!(branch(&project), "main");
}

/// The second member with a tracked `other.txt` that its upstream's new tip
/// leaves alone, one commit behind that tip, and the tip.
fn behind_its_upstream() -> (Weave, String) {
    let weave = Weave::new();
    let lib = weave.lib();
    write(&lib, "other.txt", "other\n");
    git_in(&lib, &["add", "-A"]);
    git_in(&lib, &["commit", "-qm", "another file"]);
    weave.done(&["lock", "--commit"]);
    commit_the_new_file(&lib);
    git_in(&lib, &["push", "-q", "origin", "main"]);
    let upstream = git_in(&lib, &["rev-parse", "HEAD"]);
    git_in(&lib, &["reset", "-q", "--hard", "HEAD~1"]);
    (weave, upstream)
}

#[test]
fn an_update_from_the_remote_goes_past_an_edit_off_its_way_and_writes_the_lock() {
    let plain: &[&str] = &["update", "--remote"];
    let reset: &[&str] = &["update", "--remote", "--reset-to-upstream", LIB];
    for args in [plain, &["update", "--remote", "--commit"], reset] {
        let (weave, upstream) = behind_its_upstream();
        let lib = weave.lib();
        if args == reset {
            git_in(&lib, &["commit", "-q", "--allow-empty", "-m", "mine"]);
        }
        write(&lib, "other.txt", "an edit\n");

        let said = weave.done(args);

        assert_eq!(git_in(&lib, &["rev-parse", "main"]), upstream, "{said}");
        assert_eq!(read(&lib, "other.txt"), "an edit\n", "{said}");
        assert!(
            read(&weave.project(), "rwv.lock").contains(&upstream),
            "{said}"
        );
    }
}

#[test]
fn an_update_from_the_remote_leaves_a_member_with_an_edit_in_its_way_and_the_lock() {
    let (weave, _) = behind_its_upstream();
    let lib = weave.lib();
    let stood = git_in(&lib, &["rev-parse", "HEAD"]);
    let lock = read(&weave.project(), "rwv.lock");
    write(&lib, "README", "an edit\n");

    let said = weave.refused(&["update", "--remote"]);

    assert_eq!(git_in(&lib, &["rev-parse", "main"]), stood, "{said}");
    assert_eq!(read(&lib, "README"), "an edit\n", "{said}");
    assert_eq!(read(&weave.project(), "rwv.lock"), lock, "{said}");
}

/// The member that is asked last holds a file both moved and edited; the one
/// before it has a new commit to take in.
#[test]
fn an_update_from_the_remote_moves_no_member_where_one_was_moved_from_outside_and_edited() {
    let weave = Weave::new();
    let (app, lib) = (weave.root().join(APP), weave.lib());
    let stood = git_in(&app, &["rev-parse", "HEAD"]);
    commit_the_new_file(&app);
    git_in(&app, &["push", "-q", "origin", "main"]);
    git_in(&app, &["reset", "-q", "--hard", "HEAD~1"]);
    let old = git_in(&lib, &["rev-parse", "HEAD"]);
    commit_the_new_file(&lib);
    git_in(&lib, &["push", "-q", "origin", "main"]);
    let new = git_in(&lib, &["rev-parse", "HEAD"]);
    git_in(&lib, &["reset", "-q", "--hard", &old]);
    git_in(&lib, &["update-ref", "refs/heads/main", &new]);
    write(&lib, "README", "an edit\n");

    let said = weave.refused(&["update", "--remote"]);

    assert!(said.contains("moved and edited"), "{said}");
    assert_eq!(git_in(&app, &["rev-parse", "main"]), stood, "{said}");
    assert_eq!(read(&lib, "README"), "an edit\n", "{said}");
}
