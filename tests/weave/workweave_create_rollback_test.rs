//! What a person puts in a workweave while `rwv workweave create` makes it,
//! when that create then fails: it stands where they put it or is in a restore
//! point, the refusal names it, and the commands printed lead back to a create
//! that succeeds. With nobody there nothing is left.
//!
//! The person acts from a `post-checkout` hook, which runs while the create
//! does.

use crate::common;
use crate::common::cli::{describe, run, succeed};
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";
const PROJECT: &str = "projects/proj";
const CREATE: &[&str] = &["workweave", "create", "--project", "proj", "seat"];
const TYPED: &str = "typed meanwhile";
const COMMIT: &str = "echo 'typed meanwhile' > mine.txt; git add mine.txt; \
                      git -c user.name=P -c user.email=p@p commit -qm mine";

struct Weave {
    of: common::PushWorkspace,
    seat: PathBuf,
}

impl Weave {
    fn new(app_role: &str) -> Self {
        let of = common::build_workspace("proj", &[(APP, app_role), (LIB, "owned")]);
        let beside = of.workspace.parent().unwrap();
        let seat = common::under(beside, ".workweaves/proj--seat");
        Self { of, seat }
    }

    fn store(&self, repo: &str) -> PathBuf {
        common::under(&self.of.workspace, repo)
    }

    fn at(&self, file: &str) -> PathBuf {
        common::under(&self.seat, file)
    }

    /// Have `deeds` run in the checkout of `repo` as it is made, by a shell
    /// no variable of the create's git reaches.
    fn meanwhile(&self, repo: &str, deeds: &str) {
        let hooks = self.store(repo).join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        common::write_executable(
            &hooks.join("post-checkout"),
            format!("#!/bin/sh\nunset $(git rev-parse --local-env-vars)\n{deeds}\n"),
        );
    }

    fn alone_again(&self) {
        for repo in [APP, LIB, PROJECT] {
            let hook = self.store(repo).join(".git/hooks/post-checkout");
            if hook.exists() {
                std::fs::remove_file(hook).unwrap();
            }
        }
    }

    fn create_fails(&self) -> String {
        let out = run(CREATE, &self.of.workspace);
        assert!(!out.status.success(), "{}", describe(&out));
        describe(&out)
    }

    /// Each restore point of `repo`, by the name rwv prints.
    fn restore_points(&self, repo: &str) -> Vec<String> {
        let refs = [
            "for-each-ref",
            "--format=%(refname:lstrip=3)",
            "refs/rwv/backup",
        ];
        let listed = common::git_in(self.store(repo), &refs);
        listed.lines().map(str::to_owned).collect()
    }

    /// Require that `file` of `repo` holds what was typed, in its checkout or
    /// in a restore point, and that `said` names which.
    fn keeps_and_names(&self, repo: &str, file: &str, said: &str) {
        let checkout = self.at(repo);
        if std::fs::read_to_string(checkout.join(file)).is_ok_and(|text| text.contains(TYPED)) {
            assert!(names(said, &checkout), "{checkout:?} is not named: {said}");
            return;
        }
        let points = self.restore_points(repo);
        let holding = points.iter().find(|point| {
            let shown = common::git()
                .args(["show", &format!("refs/rwv/backup/{point}:{file}")])
                .current_dir(self.store(repo))
                .output()
                .unwrap();
            String::from_utf8_lossy(&shown.stdout).contains(TYPED)
        });
        let holding = holding.unwrap_or_else(|| panic!("{file} of {repo} is lost: {said}"));
        assert!(
            said.contains(holding.as_str()),
            "{holding} is not named: {said}"
        );
    }

    /// The commit whose message is `mine`, where a branch or restore point of `repo` or the
    /// checkout's HEAD reaches it.
    fn commit_kept(&self, repo: &str) -> Option<String> {
        let found = |dir: &Path, from: &[&str]| {
            let log = common::git_in(dir, &[&["log", "--format=%H %s"], from].concat());
            log.lines()
                .find_map(|line| line.strip_suffix(" mine").map(str::to_owned))
        };
        let checkout = self.at(repo);
        found(&self.store(repo), &["--branches", "--glob=refs/rwv/backup"]).or_else(|| {
            checkout
                .join(".git")
                .exists()
                .then(|| found(&checkout, &["HEAD"]))
                .flatten()
        })
    }

    /// Run each command `said` prints from the rollback on, then create again.
    fn leads_out(&self, said: &str) {
        let printed = said.split_once("rollback").map_or("", |(_, rest)| rest);
        for command in printed.split('`').skip(1).step_by(2) {
            if !command.contains(' ') || command.contains("restore-point") {
                continue;
            }
            if let Some(dir) = command.strip_prefix("rm -r ") {
                let dir = Path::new(dir.trim_matches('\''));
                assert!(!dir.exists() || std::fs::remove_dir_all(dir).is_ok());
                continue;
            }
            if let Some(link) = command.strip_prefix("rm ") {
                std::fs::remove_file(link.trim_matches('\'')).unwrap();
                continue;
            }
            let command = command.replace("<branch>", "kept-by-me");
            let out = common::run_advised(&command, &self.of.workspace);
            assert!(
                out.status.success(),
                "`{command}`: {}\nof {said}",
                describe(&out)
            );
        }
        self.alone_again();
        assert!(!self.seat.exists(), "{:?}", everything_in(&self.seat));
        succeed(CREATE, &self.of.workspace);
    }

    fn nothing_is_left(&self, said: &str) {
        assert!(
            !self.seat.exists(),
            "{:?}: {said}",
            everything_in(&self.seat)
        );
        for repo in [APP, LIB, PROJECT] {
            let store = self.store(repo);
            let linked = common::git_in(&store, &["worktree", "list"]);
            assert_eq!(linked.lines().count(), 1, "{linked}\n{said}");
            let branches = common::git_in(&store, &["branch", "--list", "proj--seat*"]);
            assert_eq!(branches, "", "{said}");
            assert_eq!(self.restore_points(repo), Vec::<String>::new(), "{said}");
        }
    }
}

fn names(said: &str, at: &Path) -> bool {
    common::names_path(said, at)
}

/// Every file and link under `dir`, relative to it.
fn everything_in(dir: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, dir: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            match entry.file_type().unwrap().is_dir() {
                true => walk(root, &entry.path(), found),
                false => found.push(entry.path().strip_prefix(root).unwrap().to_owned()),
            }
        }
    }
    let mut found = Vec::new();
    walk(dir, dir, &mut found);
    found.sort();
    found
}

fn a_file_saved_where_the_hook_then_fails(role: &str) {
    let weave = Weave::new(role);
    weave.meanwhile(APP, "echo 'typed meanwhile' > mine.txt; exit 1");

    let said = weave.create_fails();

    weave.keeps_and_names(APP, "mine.txt", &said);
    for point in weave.restore_points(APP) {
        assert_eq!(said.matches(&point).count(), 1, "{said}");
    }
    assert!(!weave.seat.exists(), "{said}");
    assert!(!said.contains("rwv doctor"), "nothing to finish: {said}");
    weave.leads_out(&said);
}

#[test]
fn a_file_saved_in_a_checkout_whose_hook_then_fails_is_kept() {
    a_file_saved_where_the_hook_then_fails("owned");
}

#[test]
fn a_file_saved_in_a_detached_checkout_whose_hook_then_fails_is_kept() {
    a_file_saved_where_the_hook_then_fails("reference");
}

/// The checkout of `role` a person commits in as `deeds` has it, run while
/// the checkout of `making` is made: the commit is kept, before and after the
/// printed way on.
fn a_commit_is_kept(role: &str, making: &str, deeds: &str) {
    let weave = Weave::new(role);
    weave.meanwhile(making, deeds);

    let said = weave.create_fails();

    let mine = weave.commit_kept(APP);
    let mine = mine.unwrap_or_else(|| panic!("lost: {said}"));
    for point in weave.restore_points(APP) {
        assert!(said.contains(&point), "{point} is not named: {said}");
    }
    if role == "owned" {
        let on = ["branch", "--contains", &mine, "--list", "proj--seat"];
        let on = common::git_in(weave.store(APP), &on);
        assert!(on.contains("proj--seat"), "its branch went: {said}");
        assert!(said.contains("branch proj--seat in"), "{said}");
    }
    weave.leads_out(&said);
    assert!(weave.commit_kept(APP).is_some(), "lost after: {said}");
}

#[test]
fn a_commit_made_in_a_checkout_whose_hook_then_fails_is_kept() {
    a_commit_is_kept("owned", APP, &format!("{COMMIT}; exit 1"));
}

#[test]
fn a_commit_made_in_a_detached_checkout_whose_hook_then_fails_is_kept() {
    a_commit_is_kept("reference", APP, &format!("{COMMIT}; exit 1"));
}

#[test]
fn a_commit_made_in_a_whole_checkout_while_a_later_one_fails_is_kept() {
    a_commit_is_kept("owned", LIB, &format!("cd ../app; {COMMIT}; exit 1"));
}

#[test]
fn a_commit_made_in_a_whole_detached_checkout_while_a_later_one_fails_is_kept() {
    a_commit_is_kept("reference", LIB, &format!("cd ../app; {COMMIT}; exit 1"));
}

/// A repository a person clones into the checkout of the app while the checkout
/// of `making` is made, and commits in: it stays whole and is named, whether or
/// not the app ignores the directory it is in.
fn a_clone_is_kept(making: &str) {
    for nest in ["scratch/nest", "nest"] {
        let weave = Weave::new("owned");
        let exclude = weave.store(APP).join(".git/info/exclude");
        std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
        std::fs::write(exclude, "scratch/\n").unwrap();
        let from = weave.store(LIB);
        let from = from.display();
        let clone = format!("git clone -q '{from}' {nest} && cd {nest}");
        weave.meanwhile(making, &format!("cd ../app; {clone}; {COMMIT}; exit 1"));

        let said = weave.create_fails();

        let checkout = weave.seat.join(APP);
        let clone = checkout.join(nest);
        let mine = std::fs::read_to_string(clone.join("mine.txt"));
        assert!(mine.is_ok_and(|text| text.contains(TYPED)), "{said}");
        let stays = format!("{} stays", checkout.display());
        assert!(common::says(&said, &stays), "{said}");
        let named = format!("clone {nest}: 1 commit (branch main)");
        assert!(said.contains(&named), "{said}");
        let away = weave.of.workspace.with_file_name("moved-out");
        std::fs::rename(&clone, &away).unwrap();
        weave.leads_out(&said);
        let kept = common::git_in(&away, &["log", "-1", "--format=%s"]);
        assert_eq!(kept, "mine");
    }
}

#[test]
fn a_clone_made_in_a_checkout_whose_hook_then_fails_is_kept() {
    a_clone_is_kept(APP);
}

#[test]
fn a_clone_made_in_a_whole_checkout_while_a_later_one_fails_is_kept() {
    a_clone_is_kept(LIB);
}

#[cfg(unix)]
fn writable_again(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_checkout_whose_restore_point_cannot_be_written_stays() {
    let weave = Weave::new("owned");
    let refs = weave.store(APP).join(".git/refs/rwv");
    std::fs::create_dir_all(&refs).unwrap();
    let sealed = format!("chmod 500 '{}'", refs.display());
    let deeds = format!("cd ../app; echo 'typed meanwhile' > mine.txt; {sealed}; exit 1");
    weave.meanwhile(LIB, &deeds);

    let said = weave.create_fails();

    writable_again(&refs);
    weave.keeps_and_names(APP, "mine.txt", &said);
    assert!(!weave.at(LIB).exists(), "{said}");
    let mine = weave.at(APP).join("mine.txt");
    std::fs::rename(mine, weave.store("mine.txt")).unwrap();
    weave.leads_out(&said);
}

/// Whatever the removal refuses over, nothing after it takes the directory.
#[test]
fn a_checkout_that_cannot_be_looked_at_stays() {
    let weave = Weave::new("owned");
    let unread = "echo 'not an index' > \"$(git rev-parse --git-path index)\"";
    let deeds = format!("cd ../app; echo 'typed meanwhile' > mine.txt; {unread}; exit 1");
    weave.meanwhile(LIB, &deeds);

    let said = weave.create_fails();

    let mine = std::fs::read_to_string(weave.at(APP).join("mine.txt"));
    assert!(mine.is_ok_and(|text| text.contains(TYPED)), "{said}");
    let named = format!("{} stays", weave.at(APP).display());
    assert!(common::says(&said, &named), "{said}");
    assert!(!weave.at(LIB).exists(), "{said}");
}

#[test]
fn a_file_saved_beside_the_checkouts_of_a_failed_create_stays() {
    let weave = Weave::new("owned");
    let save = "echo 'typed meanwhile' >";
    weave.meanwhile(
        LIB,
        &format!("{save} ../../../notes.txt; {save} ../notes.txt; exit 1"),
    );

    let said = weave.create_fails();

    let notes = ["github/acme/notes.txt", "notes.txt"];
    let there = everything_in(&weave.seat);
    assert_eq!(there, notes.map(PathBuf::from), "{said}");
    for note in notes {
        let note = weave.at(note);
        assert!(names(&said, &note), "{note:?} is not named: {said}");
        std::fs::remove_file(note).unwrap();
    }
    weave.leads_out(&said);
}

/// Have the project give a create one of each thing it writes at the root,
/// and have `deeds` run once the last checkout is made.
fn writes_at_the_root(weave: &Weave, deeds: &str) {
    let project = weave.store(PROJECT);
    let mut manifest = std::fs::read_to_string(project.join("rwv.toml")).unwrap();
    manifest.push_str(
        "\n[workweave]\ncopy = [\"conf\", \"etc/env\"]\nlink = [\"shared\"]\n\
         disposable = [\"scratch\"]\n\n\
         [integrations.static-files]\nenabled = true\nfiles = [\"NOTES.md\", \".tool/a.md\"]\n",
    );
    std::fs::write(project.join("rwv.toml"), manifest).unwrap();
    std::fs::create_dir_all(project.join(".tool")).unwrap();
    std::fs::write(project.join(".tool/a.md"), "a\n").unwrap();
    std::fs::write(project.join("NOTES.md"), "notes\n").unwrap();
    common::git_in(&project, &["add", "."]);
    common::git_in(
        &project,
        &["commit", "-qm", "what a create copies and links"],
    );
    for dir in ["conf/deep", "etc", "shared"] {
        std::fs::create_dir_all(weave.store(dir)).unwrap();
    }
    for file in ["conf/a", "conf/deep/b", "etc/env", "shared/s"] {
        std::fs::write(weave.store(file), "copied\n").unwrap();
    }
    weave.meanwhile(PROJECT, deeds);
}

/// Fails a create at its last step, once it has written everything.
const UNRECORDABLE: &str = "mkdir \"$(git rev-parse --git-common-dir)/rwv-workweave-index\"";

#[test]
fn a_create_that_fails_late_with_nobody_there_leaves_nothing() {
    let weave = Weave::new("owned");
    writes_at_the_root(&weave, UNRECORDABLE);

    let said = weave.create_fails();

    assert!(said.contains("record workweave"), "{said}");
    weave.nothing_is_left(&said);
}

/// A file whose path git takes in the primary and not in the workweave, whose
/// own path is longer: the create names it and leaves nothing, and goes through
/// once git takes long paths there.
#[cfg(windows)]
#[test]
fn a_create_over_a_path_too_long_for_git_leaves_nothing_until_it_is_let() {
    let weave = Weave::new("owned");
    let lib = weave.store(LIB);
    common::LineEndings::Verbatim.pin(&lib);
    let length = |dir: &Path| dir.to_str().unwrap().len();
    let long = "f".repeat(255 - length(&lib) - 1);
    assert!(
        length(&weave.at(LIB).join(&long)) >= 260,
        "fixture check: the path is past the limit in the workweave"
    );
    std::fs::write(lib.join(&long), "long\n").unwrap();
    common::git_in(&lib, &["add", "."]);
    common::git_in(&lib, &["commit", "-qm", "long"]);
    succeed(&["lock", "--commit"], &weave.of.workspace);

    let said = weave.create_fails();

    assert!(said.contains(&long), "{said}");
    weave.nothing_is_left(&said);
    common::git_in(&lib, &["config", "core.longpaths", "true"]);
    succeed(CREATE, &weave.of.workspace);
    let made = std::fs::read_to_string(weave.at(LIB).join(&long)).unwrap();
    assert_eq!(made.trim_end(), "long");
}

#[cfg(unix)]
#[test]
fn a_copy_cut_short_with_nobody_there_leaves_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let weave = Weave::new("owned");
    writes_at_the_root(&weave, "exit 0");
    let sealed = weave.store("conf/deep/b");
    std::fs::set_permissions(&sealed, std::fs::Permissions::from_mode(0o000)).unwrap();

    let said = weave.create_fails();

    assert!(said.contains("Permission denied"), "{said}");
    weave.nothing_is_left(&said);
}

/// Each path a person writes and what of it the refusal names.
#[test]
fn what_a_person_saved_at_the_root_stays_when_the_create_fails_late() {
    let weave = Weave::new("owned");
    let mine = [
        (".tool/mine.md", ".tool"),
        ("conf/mine", "conf"),
        ("etc/mine", "etc/mine"),
        ("notes.txt", "notes.txt"),
        ("projects/notes.txt", "projects/notes.txt"),
        ("scratch/notes.txt", "scratch"),
    ];
    let saves = mine.map(|(file, _)| {
        format!("mkdir -p $(dirname ../../{file}); echo 'typed meanwhile' > ../../{file}")
    });
    writes_at_the_root(&weave, &format!("{UNRECORDABLE}; {}", saves.join("; ")));

    let said = weave.create_fails();

    assert!(said.contains("record workweave"), "{said}");
    for (file, named) in mine {
        let text = std::fs::read_to_string(weave.at(file));
        assert!(
            text.is_ok_and(|text| text.contains(TYPED)),
            "{file}: {said}"
        );
        let named = format!("{} stays", weave.at(named).display());
        assert!(common::says(&said, &named), "{named}: {said}");
    }
    let alike = ["NOTES.md", "etc/env", "shared", ".rwv-workweave"];
    for made in alike.map(|made| weave.at(made)) {
        assert!(made.symlink_metadata().is_err(), "{made:?}: {said}");
    }
    let index = weave.store(PROJECT).join(".git/rwv-workweave-index");
    std::fs::remove_dir(index).unwrap();
    weave.leads_out(&said);
}

#[test]
fn a_file_saved_where_a_create_links_stays() {
    let weave = Weave::new("owned");
    writes_at_the_root(&weave, "echo 'typed meanwhile' > ../../shared");

    let said = weave.create_fails();

    let shared = weave.at("shared");
    let text = std::fs::read_to_string(&shared).unwrap_or_default();
    assert!(text.contains(TYPED), "{said}");
    assert!(names(&said, &shared), "{said}");
    weave.leads_out(&said);
}

/// Give the primary's clone of each member a file git ignores and one saved
/// but not committed.
#[cfg(unix)]
fn work_in_the_primary(weave: &Weave) {
    for repo in [APP, LIB] {
        let store = weave.store(repo);
        std::fs::write(store.join(".git/info/exclude"), "ignored\n").unwrap();
        std::fs::write(store.join("ignored"), TYPED).unwrap();
        std::fs::write(store.join("unsaved"), TYPED).unwrap();
    }
}

/// Every file and link of each member in `workspace`, but the store's own.
#[cfg(unix)]
fn member_files(workspace: &Path) -> Vec<PathBuf> {
    let files = everything_in(&workspace.join("github"));
    let of_store = |file: &PathBuf| file.iter().any(|part| part == ".git" || part == ".jj");
    files.into_iter().filter(|file| !of_store(file)).collect()
}

/// `deeds`, run while the checkout of `making` is made, put a link at `link`
/// under the seat: the rollback takes nothing out through it.
#[cfg(unix)]
fn nothing_goes_through_a_link(making: &str, link: &str, to: &Path, deeds: &str) {
    let weave = Weave::new("owned");
    work_in_the_primary(&weave);
    succeed(
        &["workweave", "create", "--project", "proj", "other"],
        &weave.of.workspace,
    );
    let other = weave.seat.with_file_name("proj--other");
    let spaces = [weave.of.workspace.as_path(), other.as_path()];
    let before = spaces.map(member_files);
    let linked = common::git_in(weave.store(LIB), &["worktree", "list"]);
    let to = weave.of.workspace.join(to);
    let deeds = deeds.replace("<to>", &format!("'{}'", to.display()));
    weave.meanwhile(making, &deeds);

    let said = weave.create_fails();

    assert_eq!(spaces.map(member_files), before, "{said}");
    let still = common::git_in(weave.store(LIB), &["worktree", "list"]);
    assert!(still.starts_with(linked.trim_end()), "{still}\n{said}");
    assert_eq!(weave.restore_points(LIB), Vec::<String>::new(), "{said}");
    let at = weave.at(link);
    assert!(at.is_symlink(), "{said}");
    let named = format!("{} stays", at.display());
    assert!(common::says(&said, &named), "{said}");
    weave.leads_out(&said);
    assert_eq!(spaces.map(member_files), before, "{said}");
}

#[cfg(unix)]
#[test]
fn a_link_to_the_primarys_clone_where_a_checkout_goes_is_not_followed() {
    nothing_goes_through_a_link(APP, LIB, Path::new(LIB), "ln -s <to> ../lib");
}

#[cfg(unix)]
#[test]
fn a_link_to_another_workweaves_checkout_is_not_followed() {
    let to = Path::new("../.workweaves/proj--other").join(LIB);
    nothing_goes_through_a_link(APP, LIB, &to, "ln -s <to> ../lib");
}

#[cfg(unix)]
#[test]
fn a_link_put_in_the_place_of_a_whole_checkout_is_not_followed() {
    let swap = "cd ..; rm -r app; ln -s <to> app; exit 1";
    nothing_goes_through_a_link(LIB, APP, Path::new(APP), swap);
}

#[cfg(unix)]
#[test]
fn a_link_put_in_the_place_of_a_checkout_by_its_own_hook_is_not_followed() {
    let swap = "cd ..; rm -r app; ln -s <to> app; exit 1";
    nothing_goes_through_a_link(APP, APP, Path::new(APP), swap);
}

#[cfg(unix)]
#[test]
fn a_link_put_in_the_place_of_a_directory_of_checkouts_is_not_followed() {
    let swap = "cd ../../..; mv github/acme github/kept; ln -s <to> github/acme; exit 1";
    nothing_goes_through_a_link(LIB, "github/acme", Path::new("github/acme"), swap);
}

/// The seat itself moved away by `making`'s hook, with a link to `to` in its
/// place: whatever `to` holds stays, rwv's own files too.
#[cfg(unix)]
fn nothing_goes_through_a_link_at_the_root(making: &str, to: &str, exit: &str) {
    let weave = Weave::new("owned");
    writes_at_the_root(&weave, "exit 0");
    work_in_the_primary(&weave);
    succeed(
        &["workweave", "create", "--project", "proj", "other"],
        &weave.of.workspace,
    );
    let to = match to {
        "primary" => weave.of.workspace.clone(),
        other => weave.seat.with_file_name(other),
    };
    let all = || {
        let own = [".git", ".jj", ".rwv"];
        let of_store = |file: &PathBuf| file.iter().any(|part| own.iter().any(|own| part == *own));
        let files = everything_in(&to)
            .into_iter()
            .filter(|file| !of_store(file));
        files.collect::<Vec<_>>()
    };
    let before = all();
    let marker = std::fs::read(to.join(".rwv-workweave")).ok();
    let (seat, kept) = (&weave.seat, weave.seat.with_file_name("kept"));
    let swap = format!(
        "cd /; mv '{}' '{}'; ln -s '{}' '{}'; {exit}",
        seat.display(),
        kept.display(),
        to.display(),
        seat.display()
    );
    weave.meanwhile(making, &swap);

    let said = weave.create_fails();

    assert_eq!(all(), before, "{said}");
    assert_eq!(
        std::fs::read(to.join(".rwv-workweave")).ok(),
        marker,
        "{said}"
    );
    assert!(seat.is_symlink(), "{said}");
    assert!(
        common::says(&said, &format!("{} stays", seat.display())),
        "{said}"
    );
    let of_members = member_files(&to);
    weave.leads_out(&said);
    assert_eq!(member_files(&to), of_members, "{said}");
}

#[cfg(unix)]
#[test]
fn a_link_to_another_workweave_at_the_root_is_not_followed() {
    nothing_goes_through_a_link_at_the_root(APP, "proj--other", "exit 1");
}

#[cfg(unix)]
#[test]
fn a_link_to_the_primary_at_the_root_is_not_followed() {
    nothing_goes_through_a_link_at_the_root(LIB, "primary", "exit 1");
}

#[cfg(unix)]
#[test]
fn a_create_writes_nothing_through_a_link_at_the_root() {
    nothing_goes_through_a_link_at_the_root(PROJECT, "primary", "exit 0");
}

/// A seat asked for in another spelling than the disk's.
#[test]
fn a_create_that_fails_where_the_disk_spells_its_path_another_way_leaves_nothing() {
    let weave = Weave::new("owned");
    let above = weave.of.workspace.parent().unwrap();
    std::fs::create_dir(above.join("Seats")).unwrap();
    if !above.join("seats").exists() {
        return;
    }
    let seat = above.join("seats/seat");
    weave.meanwhile(LIB, "exit 1");
    let create = [CREATE, &["--dir", seat.to_str().unwrap()]].concat();

    let out = run(&create, &weave.of.workspace);

    let said = describe(&out);
    assert!(!out.status.success(), "{said}");
    assert!(!said.contains("The rollback took back"), "{said}");
    assert!(!seat.exists(), "{:?}: {said}", everything_in(&seat));
}

/// A removal that ends partway: what was kept is named, and that what is left
/// is not whole.
#[cfg(unix)]
#[test]
fn a_restore_point_is_named_where_the_removal_then_fails() {
    let weave = Weave::new("owned");
    let deeds = "cd ../app; echo 'typed meanwhile' > mine.txt; \
                 mkdir ro; touch ro/x; chmod 500 ro; exit 1";
    weave.meanwhile(LIB, deeds);

    let said = weave.create_fails();

    let points = weave.restore_points(APP);
    assert_eq!(points.len(), 1, "{said}");
    assert!(said.contains(&points[0]), "{said}");
    assert!(said.contains("not whole"), "{said}");
    let sealed = everything_in(&weave.seat)
        .into_iter()
        .find(|file| file.ends_with("ro/x"))
        .unwrap_or_else(|| panic!("{said}"));
    let sealed = weave.seat.join(sealed).parent().unwrap().to_owned();
    let mut holds = sealed.ancestors().skip(1);
    assert!(holds.any(|dir| names(&said, dir)), "{sealed:?}: {said}");
    writable_again(&sealed);
    weave.leads_out(&said);
    assert_eq!(weave.restore_points(APP), points, "{said}");
}

#[test]
fn a_checkout_a_person_locked_stays_whole() {
    let weave = Weave::new("owned");
    let deeds = "cd ../app; echo 'typed meanwhile' > mine.txt; git worktree lock .; exit 1";
    weave.meanwhile(LIB, deeds);

    let said = weave.create_fails();

    let app = weave.at(APP);
    let mine = std::fs::read_to_string(app.join("mine.txt"));
    assert!(mine.is_ok_and(|text| text.contains(TYPED)), "{said}");
    assert!(
        common::says(&said, &format!("{} stays", app.display())),
        "{said}"
    );
    assert!(said.contains("worktree unlock"), "{said}");
    std::fs::rename(app.join("mine.txt"), weave.store("mine.txt")).unwrap();
    weave.leads_out(&said);
}

#[test]
fn a_commit_made_in_a_detached_checkout_then_moved_away_is_kept() {
    let deeds = format!("cd ../app; {COMMIT}; cd ..; mv app ../../../../moved; exit 1");
    a_commit_is_kept("reference", LIB, &deeds);
}

#[cfg(unix)]
#[test]
fn a_link_put_where_a_create_copies_stays() {
    let weave = Weave::new("owned");
    let source = weave.store("etc/env");
    let link = format!("ln -s '{}' ../../etc/env", source.display());
    writes_at_the_root(&weave, &format!("{UNRECORDABLE}; mkdir ../../etc; {link}"));

    let said = weave.create_fails();

    let at = weave.at("etc/env");
    assert!(at.is_symlink(), "{said}");
    let named = format!("{} stays", at.display());
    assert!(common::says(&said, &named), "{said}");
    assert!(source.exists(), "{said}");
    let index = weave.store(PROJECT).join(".git/rwv-workweave-index");
    std::fs::remove_dir(index).unwrap();
    weave.leads_out(&said);
}

fn a_seat_taken_away_is_not_said_to_stay(making: &str) {
    let weave = Weave::new("owned");
    let away = format!("cd /; rm -r '{}'; exit 1", weave.seat.display());
    weave.meanwhile(making, &away);

    let said = weave.create_fails();

    assert!(!said.contains(" stays: "), "{said}");
    weave.leads_out(&said);
}

#[test]
fn a_seat_taken_away_while_a_member_is_made_is_not_said_to_stay() {
    a_seat_taken_away_is_not_said_to_stay(LIB);
}

#[test]
fn a_seat_taken_away_while_the_project_is_made_is_not_said_to_stay() {
    a_seat_taken_away_is_not_said_to_stay(PROJECT);
}

/// Have the project's `[workweave]` copy name `entries`, and commit `tracked`
/// (file, text) in the project; `deeds` run while its checkout is made.
fn copies(weave: &Weave, entries: &[&str], tracked: &[(&str, &str)], deeds: &str) {
    let project = weave.store(PROJECT);
    let mut manifest = std::fs::read_to_string(project.join("rwv.toml")).unwrap();
    manifest.push_str(&format!("\n[workweave]\ncopy = {entries:?}\n"));
    std::fs::write(project.join("rwv.toml"), manifest).unwrap();
    for (file, text) in tracked {
        let at = project.join(file);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
    }
    common::git_in(&project, &["add", "."]);
    common::git_in(&project, &["commit", "-qm", "what a create copies"]);
    weave.meanwhile(PROJECT, deeds);
}

fn write_in_primary(weave: &Weave, file: &str, text: &str) -> PathBuf {
    let at = weave.store(file);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, text).unwrap();
    at
}

const PRIMARYS: &str = "the primary's own\n";

#[cfg(unix)]
#[test]
fn a_link_to_the_primarys_own_file_where_a_copy_goes_is_not_written_through() {
    let weave = Weave::new("owned");
    let primary = write_in_primary(&weave, ".env", PRIMARYS);
    let deeds = format!("ln -s '{}' ../../.env", primary.display());
    copies(&weave, &[".env"], &[], &deeds);

    let said = describe(&succeed(CREATE, &weave.of.workspace));

    let at = weave.at(".env");
    assert!(at.is_symlink(), "{said}");
    assert_eq!(
        std::fs::read_to_string(&primary).unwrap(),
        PRIMARYS,
        "{said}"
    );
    let link = format!("a link stands at {}", at.display());
    assert!(
        common::says(&said, &link) && said.contains("was not copied"),
        "{said}"
    );
}

#[cfg(unix)]
#[test]
fn a_dangling_link_where_a_copy_goes_is_not_written_through() {
    let weave = Weave::new("owned");
    let primary = write_in_primary(&weave, ".env", PRIMARYS);
    let gone = weave.seat.with_file_name("gone");
    let deeds = format!("ln -s '{}' ../../.env", gone.display());
    copies(&weave, &[".env"], &[], &deeds);

    let said = describe(&succeed(CREATE, &weave.of.workspace));

    let at = weave.at(".env");
    assert_eq!(std::fs::read_link(&at).unwrap(), gone, "{said}");
    assert!(!gone.exists(), "{said}");
    assert_eq!(
        std::fs::read_to_string(&primary).unwrap(),
        PRIMARYS,
        "{said}"
    );
    assert!(said.contains("was not copied"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_link_above_where_a_copy_goes_is_not_written_through() {
    let weave = Weave::new("owned");
    let primary = write_in_primary(&weave, "conf/env", PRIMARYS);
    let dir = primary.parent().unwrap();
    let deeds = format!("ln -s '{}' ../../conf", dir.display());
    copies(&weave, &["conf/env"], &[], &deeds);

    let said = describe(&succeed(CREATE, &weave.of.workspace));

    assert!(weave.at("conf").is_symlink(), "{said}");
    assert_eq!(
        std::fs::read_to_string(&primary).unwrap(),
        PRIMARYS,
        "{said}"
    );
    assert!(said.contains("was not copied"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_linked_directory_inside_a_copied_directory_is_not_written_through() {
    let weave = Weave::new("owned");
    let primary = write_in_primary(&weave, "conf/sub/f", PRIMARYS);
    write_in_primary(&weave, "conf/plain", "copied\n");
    let sub = primary.parent().unwrap();
    let deeds = format!("mkdir ../../conf; ln -s '{}' ../../conf/sub", sub.display());
    copies(&weave, &["conf"], &[], &deeds);

    let said = describe(&succeed(CREATE, &weave.of.workspace));

    assert!(weave.at("conf/sub").is_symlink(), "{said}");
    assert_eq!(
        std::fs::read_to_string(&primary).unwrap(),
        PRIMARYS,
        "{said}"
    );
    let plain = std::fs::read_to_string(weave.at("conf/plain"));
    assert_eq!(plain.unwrap(), "copied\n", "{said}");
    assert!(said.contains("was not copied"), "{said}");
}

#[cfg(unix)]
#[test]
fn a_tracked_link_the_primary_has_too_is_copied_in_silence() {
    let weave = Weave::new("owned");
    let entry = "projects/proj/conf";
    copies(&weave, &[entry], &[("conf/f", "tracked\n")], "");
    let project = weave.store(PROJECT);
    std::os::unix::fs::symlink("f", project.join("conf/l")).unwrap();
    common::git_in(&project, &["add", "."]);
    common::git_in(&project, &["commit", "-qm", "a tracked link"]);

    let said = describe(&succeed(CREATE, &weave.of.workspace));

    let at = weave.at(entry).join("l");
    assert_eq!(std::fs::read_link(at).unwrap(), Path::new("f"), "{said}");
    assert!(!said.contains("was not copied"), "{said}");
}

#[test]
fn a_file_a_hook_wrote_where_a_copy_goes_is_written_over() {
    let weave = Weave::new("owned");
    write_in_primary(&weave, ".env", PRIMARYS);
    copies(
        &weave,
        &[".env"],
        &[],
        "echo 'from the example' > ../../.env",
    );

    succeed(CREATE, &weave.of.workspace);

    let copied = std::fs::read_to_string(weave.at(".env"));
    assert_eq!(copied.unwrap(), PRIMARYS);
}

#[test]
fn a_tracked_file_edited_in_the_primary_is_written_over_by_the_copy() {
    let weave = Weave::new("owned");
    let tracked = "projects/proj/conf/f";
    copies(
        &weave,
        &["projects/proj/conf"],
        &[("conf/f", "committed\n")],
        "",
    );
    let edited = weave.store(tracked);
    std::fs::write(edited, "edited in the primary\n").unwrap();

    succeed(CREATE, &weave.of.workspace);

    let copied = std::fs::read_to_string(weave.at(tracked));
    assert_eq!(copied.unwrap(), "edited in the primary\n");
}
