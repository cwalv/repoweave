//! A full clone that stands in a workweave in place of a member's linked
//! checkout: `rwv doctor --fix` leaves it and what the canonical clone
//! recorded of the checkout, and once it is moved out, the line doctor prints
//! brings the checkout back.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::common::{self, git_in};

const MEMBER: &str = "local/org/widget";
const BRANCH: &str = "app--seat";
const STAGED: &str = "staged.txt";

struct Weave {
    tmp: tempfile::TempDir,
    seat: PathBuf,
    canonical: PathBuf,
    clone: PathBuf,
}

impl Weave {
    /// The checkout had a commit of its own and a file marked for commit when
    /// its folder went and the clone took its place.
    fn with_a_clone(role: &str) -> Self {
        let tmp = common::tempdir().unwrap();
        let primary = tmp.path().join("primary");
        let canonical = common::under(&primary, MEMBER);
        std::fs::create_dir_all(&canonical).unwrap();
        git_in(&canonical, &["init", "-b", "main"]);
        std::fs::write(canonical.join("README.md"), "widget\n").unwrap();
        git_in(&canonical, &["add", "."]);
        git_in(&canonical, &["commit", "-m", "initial"]);
        let pin = git_in(&canonical, &["rev-parse", "HEAD"]);

        let project = primary.join("projects/app");
        std::fs::create_dir_all(&project).unwrap();
        git_in(&project, &["init", "-b", "main"]);
        common::set_up_lock_driver(&project);
        let url = common::file_url(&canonical);
        let manifest = format!(
            "history = \"linear\"\n[repositories.\"{MEMBER}\"]\ntype = \"git\"\nurl = \"{url}\"\n\
             branch = \"main\"\nrole = \"{role}\"\n"
        );
        std::fs::write(project.join("rwv.toml"), manifest).unwrap();
        common::fixture_lock(&project, &[(MEMBER, url.as_str(), pin.as_str())]);
        git_in(&project, &["add", "."]);
        git_in(&project, &["commit", "-m", "manifest and lock"]);
        common::record_trunk(&project);
        std::fs::write(primary.join(".rwv-active"), "app\n").unwrap();
        common::rwv()
            .args(["workweave", "create", "--project", "app", "seat"])
            .current_dir(&primary)
            .assert()
            .success();

        let seat = common::under(tmp.path(), ".workweaves/app--seat");
        let clone = common::under(&seat, MEMBER);
        if role == "owned" {
            git_in(&clone, &["commit", "-qm", "mine", "--allow-empty"]);
            std::fs::write(clone.join(STAGED), "staged\n").unwrap();
            git_in(&clone, &["add", STAGED]);
        }
        std::fs::remove_dir_all(&clone).unwrap();
        let from = canonical.to_str().unwrap();
        git_in(&primary, &["clone", "-q", from, clone.to_str().unwrap()]);
        Self {
            tmp,
            seat,
            canonical,
            clone,
        }
    }

    fn doctor(&self, args: &[&str]) -> (Option<i32>, String) {
        let ran = common::rwv()
            .arg("doctor")
            .args(args)
            .current_dir(&self.seat)
            .output()
            .unwrap();
        (ran.status.code(), common::cli::describe(&ran))
    }

    fn lock(&self) -> String {
        let ran = common::rwv()
            .arg("lock")
            .current_dir(&self.seat)
            .output()
            .unwrap();
        common::cli::describe(&ran)
    }

    fn canonical_state(&self) -> String {
        if !self.canonical.exists() {
            return String::new();
        }
        let refs = git_in(&self.canonical, &["for-each-ref"]);
        let records = git_in(&self.canonical, &["worktree", "list", "--porcelain"]);
        format!("{refs}\n{records}")
    }

    /// A checkout of the clone's own, with a file marked for commit.
    fn linked_to_the_clone(&self) -> PathBuf {
        let other = self.tmp.path().join("other");
        let at = other.to_str().unwrap();
        git_in(&self.clone, &["worktree", "add", "-qb", "other", at]);
        write(other.join(STAGED));
        git_in(&other, &["add", STAGED]);
        other
    }

    /// The member has a submodule, and the clone has it checked out.
    fn with_a_submodule(&self) {
        let library = self.tmp.path().join("library");
        std::fs::create_dir_all(&library).unwrap();
        git_in(&library, &["init", "-q", "-b", "main"]);
        write(library.join("inner"));
        git_in(&library, &["add", "."]);
        git_in(&library, &["commit", "-qm", "inner"]);
        let from = library.to_str().unwrap();
        let submodule = ["-c", "protocol.file.allow=always", "submodule"];
        let add = [&submodule[..], &["add", "-q", from, "sub"]].concat();
        git_in(&self.canonical, &add);
        git_in(&self.canonical, &["commit", "-qm", "a submodule"]);
        git_in(&self.clone, &["pull", "-q", "origin", "main"]);
        let init = [&submodule[..], &["update", "--init", "-q"]].concat();
        git_in(&self.clone, &init);
    }

    fn moved_out(&self) -> PathBuf {
        let to = self.tmp.path().join("moved out");
        std::fs::rename(&self.clone, &to).unwrap();
        to
    }
}

fn write(at: PathBuf) {
    std::fs::write(at, "only here\n").unwrap();
}

/// Every entry under `root`, `.git` included: its permissions, and its bytes
/// or a link's target.
fn tree(root: &Path) -> BTreeMap<PathBuf, (bool, Vec<u8>)> {
    let mut out = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let bytes = if meta.is_symlink() {
                let to = std::fs::read_link(&path).unwrap();
                to.to_string_lossy().into_owned().into_bytes()
            } else if meta.is_dir() {
                pending.push(path.clone());
                Vec::new()
            } else {
                std::fs::read(&path).unwrap()
            };
            out.insert(path, (meta.permissions().readonly(), bytes));
        }
    }
    out
}

/// A read of git's own may write the index again; its stat data is nobody's.
fn differing(
    before: &BTreeMap<PathBuf, (bool, Vec<u8>)>,
    after: &BTreeMap<PathBuf, (bool, Vec<u8>)>,
) -> Vec<PathBuf> {
    before
        .keys()
        .chain(after.keys())
        .filter(|path| !path.ends_with(".git/index") && before.get(*path) != after.get(*path))
        .cloned()
        .collect()
}

#[test]
fn doctor_fix_leaves_a_clone_in_a_checkouts_place_whatever_it_holds() {
    type Holds = fn(&Weave);
    let states: &[(&str, &str, Holds)] = &[
        ("nothing of its own", "owned", |_| {}),
        ("nothing, for a reference", "reference", |_| {}),
        ("a commit", "owned", |w| {
            git_in(&w.clone, &["commit", "-qm", "only here", "--allow-empty"]);
        }),
        ("edits", "owned", |w| write(w.clone.join("README.md"))),
        ("an edit git is told not to look at", "owned", |w| {
            git_in(&w.clone, &["update-index", "--skip-worktree", "README.md"]);
            write(w.clone.join("README.md"));
        }),
        ("a file git does not track", "owned", |w| {
            write(w.clone.join("notes"));
        }),
        ("an ignored file", "owned", |w| {
            std::fs::write(w.clone.join(".git/info/exclude"), "*.env\n").unwrap();
            write(w.clone.join("local.env"));
        }),
        ("edits set aside", "owned", |w| {
            write(w.clone.join("README.md"));
            git_in(&w.clone, &["stash", "-q"]);
        }),
        ("no commit checked out", "owned", |w| {
            git_in(&w.clone, &["symbolic-ref", "HEAD", "refs/heads/unborn"]);
        }),
        ("another checkout linked to it", "owned", |w| {
            w.linked_to_the_clone();
        }),
        ("a submodule put away again", "owned", |w| {
            w.with_a_submodule();
            git_in(&w.clone, &["submodule", "deinit", "-q", "sub"]);
        }),
        ("the only copy", "owned", |w| {
            std::fs::remove_dir_all(&w.canonical).unwrap();
        }),
    ];
    for (holds, role, leave) in states {
        let weave = Weave::with_a_clone(role);
        leave(&weave);
        let clone = tree(&weave.clone);
        let canonical = weave.canonical_state();

        let (code, said) = weave.doctor(&["--fix"]);

        assert_eq!(code, Some(1), "{holds}: {said}");
        let changed = differing(&clone, &tree(&weave.clone));
        assert!(changed.is_empty(), "{holds}: {changed:#?}\n{said}");
        assert_eq!(weave.canonical_state(), canonical, "{holds}: {said}");
        let beside = std::fs::read_dir(weave.clone.parent().unwrap()).unwrap();
        assert_eq!(beside.count(), 1, "{holds}: {said}");
        assert!(said.contains("Move it out of the workweave"), "{said}");
        assert!(!said.contains(" clean -"), "{said}");
        assert!(!said.contains("uninitialized-submodule"), "{said}");
        let is_linked_to = said.contains("git worktree repair");
        assert_eq!(is_linked_to, holds.contains("linked to it"), "{said}");
    }
}

#[test]
fn a_clone_moved_out_leaves_room_for_the_checkout_and_the_line_doctor_prints_brings_it_back() {
    let weave = Weave::with_a_clone("owned");
    write(weave.clone.join("README.md"));
    let (_, said) = weave.doctor(&[]);
    let line = common::advised_command(&said, "rwv doctor --fix");
    let moved = weave.moved_out();

    let ran = common::run_advised(&line, &weave.seat);

    let said = common::cli::describe(&ran);
    assert!(ran.status.success(), "`{line}`: {said}");
    assert!(weave.clone.join(".git").is_file(), "{said}");
    let on = git_in(&weave.clone, &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(on, BRANCH);
    let subject = git_in(&weave.clone, &["log", "-1", "--format=%s"]);
    assert_eq!(subject, "mine");
    let marked = git_in(&weave.clone, &["diff", "--cached", "--name-only"]);
    assert_eq!(marked, STAGED);
    let edited = common::read_normalized(moved.join("README.md"));
    assert_eq!(edited, "only here\n");
    let (_, said) = weave.doctor(&[]);
    assert!(!said.contains("clone-topology"), "{said}");
}

#[test]
fn a_clone_moved_out_that_was_the_only_copy_leaves_room_once_the_canonical_clone_is_back() {
    let weave = Weave::with_a_clone("reference");
    let bare = weave.tmp.path().join("bare.git");
    std::fs::rename(weave.canonical.join(".git"), &bare).unwrap();
    git_in(&bare, &["config", "core.bare", "true"]);
    std::fs::remove_dir_all(&weave.canonical).unwrap();
    weave.moved_out();

    let (_, said) = weave.doctor(&["--fix"]);
    let update = common::advised_command(&said, "rwv update");
    let moved = [
        ("GIT_CONFIG_COUNT".to_owned(), "1".to_owned()),
        (
            "GIT_CONFIG_KEY_0".to_owned(),
            format!("url.{}.insteadOf", common::file_url(&bare)),
        ),
        (
            "GIT_CONFIG_VALUE_0".to_owned(),
            common::file_url(&weave.canonical),
        ),
    ];
    let ran = common::run_advised_with_env(&update, &weave.seat, &moved);
    assert!(ran.status.success(), "{}", common::cli::describe(&ran));
    assert!(weave.clone.join(".git").is_file());
}

#[test]
fn the_line_rwv_lock_prints_over_a_clone_brings_the_checkout_back() {
    let weave = Weave::with_a_clone("owned");
    git_in(&weave.clone, &["checkout", "-qb", BRANCH]);
    git_in(
        &weave.clone,
        &["commit", "-qm", "only here", "--allow-empty"],
    );
    let said = weave.lock();
    assert!(said.contains("a full clone stands"), "{said}");
    assert!(!said.contains("git worktree repair"), "{said}");
    let line = common::advised_command(&said, "rwv update");
    weave.moved_out();

    let ran = common::run_advised(&line, &weave.seat);

    let said = common::cli::describe(&ran);
    assert!(ran.status.success(), "{said}");
    let marked = git_in(&weave.clone, &["diff", "--cached", "--name-only"]);
    assert_eq!(marked, STAGED, "{said}");
}

/// The clone is somebody else's where a link leads to it.
#[cfg(unix)]
#[test]
fn doctor_fix_writes_nothing_behind_a_link_that_leads_to_a_clone() {
    let weave = Weave::with_a_clone("reference");
    let owner = weave.clone.parent().unwrap().to_path_buf();
    let elsewhere = weave.tmp.path().join("elsewhere");
    std::fs::rename(&owner, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &owner).unwrap();
    let before = tree(&elsewhere);

    let (code, said) = weave.doctor(&["--fix"]);

    assert_eq!(code, Some(1), "{said}");
    let changed = differing(&before, &tree(&elsewhere));
    assert!(changed.is_empty(), "{changed:#?}\n{said}");
    assert!(owner.is_symlink(), "{said}");
    let link = format!("a link stands at {}", owner.display());
    assert!(said.contains(&link), "{said}");
    assert!(!said.contains("Move it out"), "{said}");

    let line = common::advised_command(&said, "rwv doctor --fix");
    std::fs::remove_file(&owner).unwrap();
    let ran = common::run_advised(&line, &weave.seat);
    let said = common::cli::describe(&ran);
    assert!(ran.status.success(), "{said}");
    assert!(weave.clone.join(".git").is_file(), "{said}");
    let changed = differing(&before, &tree(&elsewhere));
    assert!(changed.is_empty(), "{changed:#?}\n{said}");
}

#[test]
fn doctor_fix_leaves_a_checkout_of_another_clone_in_a_members_place() {
    let weave = Weave::with_a_clone("reference");
    weave.with_a_submodule();
    let other = weave.moved_out();
    let place = weave.clone.to_str().unwrap();
    git_in(&other, &["worktree", "add", "-qb", "other", place]);
    let before = [tree(&weave.clone), tree(&other)];
    let canonical = weave.canonical_state();

    let (code, said) = weave.doctor(&["--fix"]);

    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("wrong-parent-worktree"), "{said}");
    let now = [tree(&weave.clone), tree(&other)];
    for (before, now) in before.iter().zip(&now) {
        let changed = differing(before, now);
        assert!(changed.is_empty(), "{changed:#?}\n{said}");
    }
    assert_eq!(weave.canonical_state(), canonical, "{said}");
}

#[test]
fn the_line_beside_the_move_links_the_clones_own_checkouts_to_it_again() {
    for of_lock in [false, true] {
        let weave = Weave::with_a_clone("owned");
        let other = weave.linked_to_the_clone();
        let said = match of_lock {
            true => {
                git_in(&weave.clone, &["checkout", "-qb", BRANCH]);
                git_in(&weave.clone, &["commit", "-qm", "mine", "--allow-empty"]);
                weave.lock()
            }
            false => weave.doctor(&[]).1,
        };
        let line = common::advised_command(&said, "git worktree repair");
        let moved = weave.moved_out();
        weave.doctor(&["--fix"]);
        assert!(weave.clone.join(".git").is_file());

        let ran = common::run_advised(&line, &moved);

        assert!(ran.status.success(), "{}", common::cli::describe(&ran));
        let marked = git_in(&other, &["diff", "--cached", "--name-only"]);
        assert_eq!(marked, STAGED);
        git_in(&moved, &["worktree", "prune", "--expire=now"]);
        assert_eq!(git_in(&other, &["rev-parse", "HEAD"]).len(), 40);
    }
}

/// Nobody can say whose it is.
#[test]
fn doctor_fix_writes_nothing_in_a_repository_that_does_not_read_and_says_so() {
    type Breaks = fn(&Path);
    let states: &[(&str, Breaks)] = &[
        ("a config that does not parse", |git| {
            std::fs::write(git.join("config"), "[core\n").unwrap();
        }),
        ("a config that can't be read", |git| {
            std::fs::remove_file(git.join("config")).unwrap();
            std::fs::create_dir(git.join("config")).unwrap();
        }),
        ("no objects", |git| {
            std::fs::remove_dir_all(git.join("objects")).unwrap();
        }),
        ("no HEAD", |git| {
            std::fs::remove_file(git.join("HEAD")).unwrap();
        }),
        ("no repository", |git| {
            std::fs::remove_dir_all(git).unwrap();
        }),
    ];
    for (what, breaks) in states {
        let weave = Weave::with_a_clone("reference");
        weave.with_a_submodule();
        git_in(&weave.clone, &["submodule", "deinit", "-q", "sub"]);
        breaks(&weave.clone.join(".git"));
        let before = tree(&weave.clone);

        let (code, said) = weave.doctor(&["--fix", "--kind", "member-permissions"]);

        assert_eq!(code, Some(1), "{what}: {said}");
        assert!(said.contains("member-permissions fix failed"), "{said}");
        let changed = differing(&before, &tree(&weave.clone));
        assert!(changed.is_empty(), "{what}: {changed:#?}\n{said}");
        let (_, said) = weave.doctor(&["--fix"]);
        let changed = differing(&before, &tree(&weave.clone));
        assert!(changed.is_empty(), "{what}: {changed:#?}\n{said}");
    }

    let weave = Weave::with_a_clone("reference");
    weave.with_a_submodule();
    let other = weave.moved_out();
    let place = weave.clone.to_str().unwrap();
    git_in(&other, &["worktree", "add", "-qb", "other", place]);
    std::fs::write(other.join(".git/config"), "[core\n").unwrap();
    let before = [tree(&weave.clone), tree(&other)];
    let (code, said) = weave.doctor(&["--fix"]);
    assert_eq!(code, Some(1), "{said}");
    for (before, now) in before.iter().zip([tree(&weave.clone), tree(&other)]) {
        let changed = differing(before, &now);
        assert!(changed.is_empty(), "{changed:#?}\n{said}");
    }
}

/// A clone, a checkout of another one, or a link to the weave's own.
#[derive(Clone, Copy, Debug)]
enum Stands {
    Clone,
    OfAnother,
    Link,
}

/// `update`, `switch` and `branch create` go on without the member; `sync`,
/// which has to move it, refuses. Each writes nothing behind what stands there.
#[test]
fn a_verb_leaves_what_stands_in_a_checkouts_place_and_the_line_brings_the_checkout_back() {
    let verbs: [(&[&str], i32); 4] = [
        (&["update"], 3),
        (&["branch", "create", "next"], 3),
        (&["switch", "--detach", "HEAD"], 3),
        (&["sync"], 1),
    ];
    for stands in [Stands::Clone, Stands::OfAnother, Stands::Link] {
        for (verb, code) in verbs {
            if let (Stands::Link, "sync") = (stands, verb[0]) {
                continue;
            }
            let weave = Weave::with_a_clone("owned");
            let behind = match stands {
                Stands::Clone => weave.clone.clone(),
                Stands::OfAnother => {
                    let other = weave.moved_out();
                    let place = weave.clone.to_str().unwrap();
                    git_in(&other, &["worktree", "add", "-qb", "other", place]);
                    other
                }
                Stands::Link => {
                    weave.moved_out();
                    let kind = repoweave::symlink::LinkTarget::Directory;
                    repoweave::symlink::create(&weave.canonical, &weave.clone, kind).unwrap();
                    weave.canonical.clone()
                }
            };
            if verb[0] == "sync" {
                let primary = weave.tmp.path().join("primary/projects/app");
                std::fs::write(primary.join("new.txt"), "new\n").unwrap();
                git_in(&primary, &["add", "new.txt"]);
                git_in(&primary, &["commit", "-qm", "new"]);
            }
            let before = tree(&behind);

            let ran = common::rwv()
                .args(verb)
                .current_dir(&weave.seat)
                .output()
                .unwrap();

            let said = format!("{stands:?}: {}", common::cli::describe(&ran));
            assert_eq!(ran.status.code(), Some(code), "{said}");
            let mut changed = differing(&before, &tree(&behind));
            // What an update notes in the primary's clone, wherever it runs.
            changed.retain(|at| !at.ends_with(".git/rwv-settled"));
            assert!(changed.is_empty(), "{changed:#?}\n{said}");
            let place = weave.clone.display().to_string();
            assert!(said.contains(&place), "{said}");
            let line = common::advised_command(&said, "rwv update");
            match weave.clone.is_symlink() {
                true => repoweave::symlink::remove(&weave.clone).unwrap(),
                false => std::fs::rename(&weave.clone, weave.tmp.path().join("away")).unwrap(),
            }
            let ran = common::run_advised(&line, &weave.seat);
            let said = format!("{stands:?} {verb:?}: {}", common::cli::describe(&ran));
            assert!(ran.status.success(), "{said}");
            assert!(weave.clone.join(".git").is_file(), "{said}");
        }
    }
}

#[test]
fn member_add_lists_the_member_and_leaves_the_link_in_its_place() {
    let weave = Weave::with_a_clone("owned");
    weave.moved_out();
    let added = "local/org/added";
    let source = weave.tmp.path().join("primary").join(added);
    std::fs::create_dir_all(&source).unwrap();
    git_in(&source, &["init", "-qb", "main"]);
    write(source.join("inner"));
    git_in(&source, &["add", "."]);
    git_in(&source, &["commit", "-qm", "inner"]);
    let url = common::file_url(&source);
    git_in(&source, &["remote", "add", "origin", &url]);
    git_in(&source, &["fetch", "-q", "origin"]);
    git_in(&source, &["remote", "set-head", "origin", "main"]);
    let place = common::under(&weave.seat, added);
    let kind = repoweave::symlink::LinkTarget::Directory;
    repoweave::symlink::create(&source, &place, kind).unwrap();
    let before = tree(&source);

    let ran = common::rwv()
        .args(["member", "add", "--adopt", source.to_str().unwrap()])
        .args(["--role", "reference"])
        .current_dir(&weave.seat)
        .output()
        .unwrap();

    let said = common::cli::describe(&ran);
    assert_eq!(ran.status.code(), Some(3), "{said}");
    assert!(place.is_symlink(), "{said}");
    let changed = differing(&before, &tree(&source));
    assert!(changed.is_empty(), "{changed:#?}\n{said}");
    let committed = git_in(weave.seat.join("projects/app"), &["show", "HEAD:rwv.toml"]);
    assert!(committed.contains(added), "{committed}\n{said}");
    let line = common::advised_command(&said, "rwv update");
    repoweave::symlink::remove(&place).unwrap();
    let ran = common::run_advised(&line, &weave.seat);
    let said = common::cli::describe(&ran);
    assert!(ran.status.success(), "{said}");
    assert!(place.join(".git").is_file(), "{said}");
}

#[test]
fn a_link_above_the_members_into_the_primary_moves_none_of_the_primarys_checkouts() {
    for is_recorded in [true, false] {
        for verb in [&["update"][..], &["switch", "--detach", "HEAD"][..]] {
            let weave = Weave::with_a_clone("owned");
            let folder = weave.seat.join("local");
            std::fs::rename(&folder, weave.tmp.path().join("away")).unwrap();
            if !is_recorded {
                git_in(&weave.canonical, &["worktree", "prune"]);
            }
            let behind = weave.tmp.path().join("primary/local");
            let kind = repoweave::symlink::LinkTarget::Directory;
            repoweave::symlink::create(&behind, &folder, kind).unwrap();
            let before = tree(&weave.canonical);

            let ran = common::rwv()
                .args(verb)
                .current_dir(&weave.seat)
                .output()
                .unwrap();

            let told = common::cli::describe(&ran);
            let said = format!("{verb:?}, recorded: {is_recorded}: {told}");
            let stands = git_in(&weave.canonical, &["rev-parse", "--abbrev-ref", "HEAD"]);
            assert_eq!(stands.trim(), "main", "{said}");
            let mut changed = differing(&before, &tree(&weave.canonical));
            changed.retain(|at| !at.ends_with(".git/rwv-settled"));
            assert!(changed.is_empty(), "{changed:#?}\n{said}");
            assert_eq!(ran.status.code(), Some(3), "{said}");
            let link = format!("a link stands at {}", folder.display());
            assert!(told.contains(&link), "{said}");
            let line = common::advised_command(&told, "rwv update");
            std::fs::rename(&folder, weave.tmp.path().join("link")).unwrap();
            let ran = common::run_advised(&line, &weave.seat);
            assert!(ran.status.success(), "{}", common::cli::describe(&ran));
            assert!(weave.clone.join(".git").is_file(), "{said}");
        }
    }
}

#[test]
fn a_folder_of_members_linked_to_a_place_no_workspace_has_stays_in_use() {
    let weave = Weave::with_a_clone("owned");
    let (folder, disk) = (weave.seat.join("local"), weave.tmp.path().join("disk"));
    std::fs::rename(&folder, weave.tmp.path().join("away")).unwrap();
    std::fs::create_dir(&disk).unwrap();
    let kind = repoweave::symlink::LinkTarget::Directory;
    repoweave::symlink::create(&disk, &folder, kind).unwrap();

    for verb in [&["update"][..], &["switch", "--detach", "HEAD"][..]] {
        let ran = common::rwv()
            .args(verb)
            .current_dir(&weave.seat)
            .output()
            .unwrap();

        let said = common::cli::describe(&ran);
        assert!(ran.status.success(), "{verb:?}: {said}");
        assert!(disk.join("org/widget/.git").is_file(), "{verb:?}: {said}");
    }
    let member = disk.join("org/widget");
    let stands = git_in(&member, &["rev-parse", "--abbrev-ref", "HEAD"]);
    assert_eq!(stands.trim(), "HEAD");
}
