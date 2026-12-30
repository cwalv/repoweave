//! What `rwv member remove --delete` takes, and what becomes of the checkout of
//! a member another workspace took off the list: it goes only where nothing is
//! only there, and else stays, named, once the list is written.

use super::what_a_removal_takes_test::{append, link, write, Seat, Told, Weave, APP, LIB, PROJECT};
use crate::common;
#[cfg(feature = "test-pause")]
use common::pause::Paused;
use common::scenario_sandbox::Repo;
use repoweave::symlink::LinkTarget;
use std::path::{Path, PathBuf};

const REMOVE: [&str; 4] = ["member", "remove", APP, "--delete"];

fn remove(weave: &Weave, at: &Path) -> Told {
    weave.told(weave.command(at, &REMOVE))
}

/// The member is off the list, and that is committed.
#[track_caller]
fn is_off_the_list(weave: &Weave, at: &Path) {
    let project = common::under(at, PROJECT);
    for file in ["rwv.toml", "rwv.lock"] {
        let text = weave.git(&project, &["show", &format!("HEAD:{file}")]);
        assert!(!text.contains(APP), "{text}");
    }
    assert_eq!(weave.git(&project, &["status", "--porcelain"]), "");
}

/// A clone with nothing of its own, the member off the list.
fn removed(weave: &Weave) -> PathBuf {
    let clone = weave.clone_of(APP);
    weave.rwv(&weave.root, &["member", "remove", APP]);
    is_off_the_list(weave, &weave.root);
    clone
}

/// The files at `at`, but those of git, and the names in its clone.
fn as_it_is(weave: &Weave, at: &Path) -> (Vec<(PathBuf, Vec<u8>)>, String) {
    let mut files = Vec::new();
    let mut folders = vec![at.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                _ if path.ends_with(".git") => {}
                true => folders.push(path),
                false => files.push((path.clone(), std::fs::read(&path).unwrap())),
            }
        }
    }
    files.sort();
    (files, weave.git(at, &["for-each-ref"]))
}

/// It stays over each of `says`, and is as it was.
#[track_caller]
fn stays(weave: &Weave, root: &Path, says: &[&str]) {
    let at = common::under(root, APP);
    let before = as_it_is(weave, &at);
    let told = remove(weave, root);
    told.is(3, &[&["It stays at"][..], says].concat());
    told.says_none_of(&["Deleted", "--discard", "to delete it"]);
    assert_eq!(as_it_is(weave, &at), before, "{}", told.said);
}

#[track_caller]
fn goes(weave: &Weave, root: &Path) -> Told {
    let told = remove(weave, root);
    told.is(0, &["Deleted"]);
    assert!(!common::under(root, APP).exists(), "{}", told.said);
    told
}

#[test]
fn a_clone_with_nothing_of_its_own_goes_with_what_git_and_rwv_wrote_into_it() {
    let weave = Weave::new();
    let clone = weave.clone_of(APP);
    weave.git(&clone, &["branch", "parked", "refs/remotes/origin/main"]);
    weave.git(&clone, &["branch", "-u", "origin/main", "parked"]);
    let told = goes(&weave, &weave.root);
    told.says_none_of(&["stays", "went"]);
    is_off_the_list(&weave, &weave.root);
}

#[test]
fn a_plain_remove_leaves_the_clone_and_names_the_line_that_deletes_it() {
    let weave = Weave::new();
    let told = weave.told(weave.command(&weave.root, &["member", "remove", APP]));
    told.is(
        0,
        &[
            "stays on disk",
            &format!("rwv member remove {APP} --delete"),
        ],
    );
    is_off_the_list(&weave, &weave.root);
    assert!(weave.clone_of(APP).exists());
    let all = weave.told(weave.command(&weave.root, &["doctor", "--all"]));
    all.is(0, &["orphaned-clone", APP]);
}

#[test]
fn the_list_is_written_though_the_clone_stays_and_the_same_line_ends_it_later() {
    let weave = Weave::new();
    append(&weave.clone_of(APP), "README", "mine\n");
    stays(&weave, &weave.root, &["1 edited file (README)"]);
    is_off_the_list(&weave, &weave.root);
    weave.git(&weave.clone_of(APP), &["checkout", "-q", "README"]);
    goes(&weave, &weave.root);
}

#[test]
fn a_clone_stays_over_each_thing_only_its_files_have() {
    let weave = Weave::new();
    let clone = removed(&weave);
    let git = |args: &[&str]| weave.git(&clone, args);
    let readme = std::fs::read_to_string(clone.join("README")).unwrap();

    for flag in ["assume-unchanged", "skip-worktree"] {
        git(&["update-index", &format!("--{flag}"), "README"]);
        append(&clone, "README", "hidden\n");
        stays(&weave, &weave.root, &["README"]);
        std::fs::write(clone.join("README"), &readme).unwrap();
        git(&["update-index", &format!("--no-{flag}"), "README"]);
    }

    write(&clone, "notes", "mine\n");
    stays(&weave, &weave.root, &["1 untracked file (notes)"]);
    std::fs::remove_file(clone.join("notes")).unwrap();

    std::fs::write(clone.join(".git/info/exclude"), ".env\ntarget\n").unwrap();
    stays(&weave, &weave.root, &["2 exclude lines"]);
    std::fs::remove_file(clone.join(".git/info/exclude")).unwrap();
    goes(&weave, &weave.root);
}

#[test]
fn an_ignored_file_holds_a_clone_and_what_an_enabled_tool_writes_does_not() {
    let weave = Weave::new();
    let clone = weave.clone_of(APP);
    weave.commit_in(&clone, ".gitignore", ".env\nnode_modules\n");
    weave.git(&clone, &["push", "-q", "origin", "HEAD:main"]);
    weave.rwv(&weave.root, &["member", "remove", APP]);
    write(&clone, "node_modules/dep/index.js", "x\n");
    write(&clone, ".env", "secret\n");
    let manifest = common::under(&weave.root, PROJECT).join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let project = common::under(&weave.root, PROJECT);
    for (enabled, holds) in [
        (false, "2 ignored files (.env, node_modules)"),
        (true, "1 ignored file (.env)"),
    ] {
        let npm = format!("\n[integrations.npm-workspaces]\nenabled = {enabled}\n");
        std::fs::write(&manifest, format!("{text}{npm}")).unwrap();
        weave.git(&project, &["commit", "-qam", "npm"]);
        stays(&weave, &weave.root, &[holds]);
    }
    std::fs::remove_file(clone.join(".env")).unwrap();
    goes(&weave, &weave.root);
}

#[test]
fn a_clone_stays_over_each_thing_only_its_store_has() {
    let weave = Weave::new();
    let clone = removed(&weave);
    let git = |args: &[&str]| weave.git(&clone, args);
    let only_here = |file: &str| {
        let made = weave.commit_in(&clone, file, "only here\n");
        git(&["reset", "-q", "--hard", "HEAD~1"]);
        made
    };

    let commit = only_here("on-a-branch");
    git(&["branch", "side", &commit]);
    stays(&weave, &weave.root, &["side"]);
    git(&["branch", "-qD", "side"]);
    git(&["tag", "kept", &commit]);
    stays(&weave, &weave.root, &["kept"]);
    git(&["tag", "-d", "kept"]);
    git(&["update-ref", "refs/notes/mine", &commit]);
    stays(&weave, &weave.root, &["refs/notes/mine"]);
    git(&["update-ref", "-d", "refs/notes/mine"]);
    git(&["update-ref", "refs/remotes/gone/x", &commit]);
    stays(&weave, &weave.root, &["gone/x"]);
    git(&["update-ref", "-d", "refs/remotes/gone/x"]);

    append(&clone, "README", "aside\n");
    git(&["stash", "push", "-q"]);
    stays(&weave, &weave.root, &["edits set aside"]);
    git(&["stash", "drop", "-q"]);

    weave.git(&clone, &["config", "my.key", "value"]);
    stays(&weave, &weave.root, &["my.key"]);
    weave.git(&clone, &["config", "--unset", "my.key"]);
    let hook = clone.join(".git/hooks/pre-commit");
    common::write_executable(&hook, "#!/bin/sh\n");
    stays(&weave, &weave.root, &["pre-commit"]);
    std::fs::remove_file(hook).unwrap();
}

#[test]
fn a_commit_on_a_tag_of_a_branchs_name_is_still_the_branchs() {
    let weave = Weave::new();
    let clone = removed(&weave);
    let made = weave.commit_in(&clone, "file", "only here\n");
    weave.git(&clone, &["tag", "main", "refs/remotes/origin/main"]);
    stays(&weave, &weave.root, &["main"]);
    assert_eq!(weave.git(&clone, &["rev-parse", "refs/heads/main"]), made);
}

#[test]
fn who_commits_in_a_clone_goes_with_it_named_and_any_other_setting_holds_by_name() {
    let weave = Weave::new();
    let sub = with_a_submodule(&weave);
    let clone = removed(&weave);
    weave.git(&clone, &["config", "user.name", "Ada Lovelace"]);
    weave.git(&sub, &["config", "user.email", "ada@example.org"]);
    weave.git(&clone, &["config", "http.extraHeader", "a secret"]);
    let at = common::under(&weave.root, APP);
    let told = remove(&weave, &weave.root);
    told.is(3, &["set up with 1 setting (http.extraheader)"]);
    told.says_none_of(&["a secret", "Ada", "ada@"]);
    assert!(at.exists());
    weave.git(&clone, &["config", "--unset", "http.extraHeader"]);
    let told = goes(&weave, &weave.root);
    told.is(0, &["user.name=Ada Lovelace", "user.email=ada@example.org"]);
}

/// Its message is a text somebody wrote.
#[test]
fn a_tag_with_a_message_holds_a_clone_until_a_remote_has_that_very_tag() {
    let weave = Weave::new();
    let clone = removed(&weave);
    let git = |args: &[&str]| weave.git(&clone, args);
    git(&["tag", "-a", "mine", "-m", "a page of notes"]);
    stays(&weave, &weave.root, &["tag mine ("]);
    git(&["push", "-q", "origin", "mine"]);
    git(&["tag", "-d", "mine"]);
    git(&["tag", "-a", "mine", "-m", "written anew"]);
    stays(&weave, &weave.root, &["tag mine ("]);
    git(&["push", "-q", "origin", ":refs/tags/mine"]);
    git(&["push", "-q", "origin", "mine"]);
    let remote = weave.remote_of(Repo::App);
    let away = remote.with_extension("away");
    std::fs::rename(&remote, &away).unwrap();
    stays(&weave, &weave.root, &["tag mine"]);
    std::fs::rename(&away, &remote).unwrap();
    let told = goes(&weave, &weave.root);
    assert!(!told.said.contains("mine"), "{}", told.said);
}

/// Its remote is a server, which a landing does not ask.
#[test]
fn a_landing_names_no_tag_of_the_clone_it_leaves_which_its_server_may_have() {
    let weave = Weave::new();
    let clone = weave.clone_of(APP);
    weave.commit_in(&clone, "file", "a release on no branch\n");
    weave.git(&clone, &["tag", "-a", "v1.0", "-m", "its notes"]);
    weave.git(&clone, &["tag", "v0.9"]);
    weave.git(&clone, &["reset", "-q", "--hard", "HEAD~1"]);
    let seat = weave.seat("feat");
    goes(&weave, &seat.dir);
    let url = "ssh://nowhere.invalid/app";
    weave.git(&clone, &["config", "remote.origin.url", url]);
    let land = ["land", "--allow-member-change", APP];
    let told = weave.told(weave.command(&seat.dir, &land));
    told.is(0, &["left at", "to delete it"]);
    told.says_none_of(&["what keeps it", "v1.0", "v0.9"]);
}

#[test]
fn a_tag_that_is_only_a_name_goes_with_its_clone_and_is_named() {
    let weave = Weave::new();
    let clone = weave.clone_of(APP);
    weave.commit_in(&clone, "file", "published\n");
    weave.git(&clone, &["push", "-q", "origin", "HEAD:main"]);
    weave.rwv(&weave.root, &["lock", "--commit"]);
    removed(&weave);
    weave.git(&clone, &["tag", "v1"]);
    weave.git(&clone, &["push", "-q", "origin", "v1"]);
    weave.git(&clone, &["tag", "-d", "v1"]);
    weave.git(&clone, &["tag", "v1", "HEAD~1"]);
    let told = goes(&weave, &weave.root);
    let named = "had 1 tag of its own: v1";
    assert!(told.said.contains(named), "{}", told.said);
}

#[test]
fn a_ref_on_what_is_no_commit_holds_a_clone() {
    let weave = Weave::new();
    let clone = removed(&weave);
    let git = |args: &[&str]| weave.git(&clone, args);
    let blob = git(&["hash-object", "-w", ".git/config"]);
    git(&["tag", "a-file", &blob]);
    stays(&weave, &weave.root, &["tag a-file ("]);
    git(&["tag", "-d", "a-file"]);
    git(&["update-ref", "refs/tools/a-file", &blob]);
    stays(&weave, &weave.root, &["refs/tools/a-file"]);
    git(&["update-ref", "-d", "refs/tools/a-file"]);
    goes(&weave, &weave.root);
}

#[test]
fn a_stopped_operation_holds_a_clone() {
    let weave = Weave::new();
    let clone = removed(&weave);
    weave.git(&clone, &["bisect", "start"]);
    stays(&weave, &weave.root, &["a bisect stopped in it"]);
}

#[test]
fn what_a_remote_has_is_what_it_has_now() {
    let weave = Weave::new();
    let clone = removed(&weave);
    let remote = weave.remote_of(Repo::App);
    weave.publish_from(&clone);
    weave.git(&remote, &["update-ref", "-d", "refs/heads/published"]);
    let tracking = weave.git(&clone, &["for-each-ref", "refs/remotes"]);
    stays(&weave, &weave.root, &["main"]);
    assert_eq!(
        weave.git(&clone, &["for-each-ref", "refs/remotes"]),
        tracking
    );
    let away = remote.with_extension("away");
    std::fs::rename(&remote, &away).unwrap();
    stays(&weave, &weave.root, &["origin"]);
    std::fs::rename(&away, &remote).unwrap();
    weave.git(&clone, &["push", "-q", "origin", "main:published"]);
    goes(&weave, &weave.root);
}

#[test]
fn a_server_that_does_not_answer_holds_a_clone_and_is_named() {
    let weave = Weave::new();
    let clone = removed(&weave);
    let ssh = "echo the network is down >&2; false";
    weave.git(&clone, &["config", "core.sshCommand", ssh]);
    let url = "ssh://nowhere.invalid/app";
    weave.git(&clone, &["config", "remote.origin.url", url]);
    weave.commit_in(&clone, "mine", "mine\n");
    let silent = "and no answer from origin (the network is down";
    stays(&weave, &weave.root, &["branch main", silent]);
    for release in ["v1.0", "v1.1", "v1.2"] {
        weave.git(&clone, &["tag", "-a", release, "-m", release]);
    }
    stays(
        &weave,
        &weave.root,
        &["), 3 tags, and no answer from origin"],
    );
    let told = remove(&weave, &weave.root);
    told.says_none_of(&["v1."]);
}

#[test]
fn a_ref_that_cannot_be_read_holds_a_clone() {
    let weave = Weave::new();
    let clone = removed(&weave);
    write(
        &clone,
        ".git/refs/heads/broken",
        &format!("{}\n", "1".repeat(40)),
    );
    let told = remove(&weave, &weave.root);
    assert_ne!(told.exit, 0, "{}", told.said);
    assert!(clone.join("README").exists(), "{}", told.said);
}

#[test]
fn a_clone_another_project_or_a_checkout_needs_stays_with_them_named() {
    let weave = Weave::new();
    let seat = weave.seat("feat");
    stays(&weave, &weave.root, &["feat"]);
    is_off_the_list(&weave, &weave.root);
    std::fs::remove_dir_all(seat.at(APP)).unwrap();
    stays(&weave, &weave.root, &["feat"]);

    let weave = Weave::new();
    let other = weave.root.join("projects/other");
    std::fs::create_dir_all(&other).unwrap();
    weave.git(&other, &["init", "-q", "-b", "main"]);
    let manifest = common::under(&weave.root, PROJECT).join("rwv.toml");
    let manifest = std::fs::read_to_string(manifest).unwrap();
    std::fs::write(other.join("rwv.toml"), manifest).unwrap();
    stays(&weave, &weave.root, &["other"]);
    std::fs::write(other.join("rwv.toml"), "not a list").unwrap();
    stays(&weave, &weave.root, &["other"]);
    std::fs::write(other.join("rwv.toml"), "[repositories]\n").unwrap();
    goes(&weave, &weave.root);
}

/// A library recorded in the member as a submodule at `vendor/lib`, checked
/// out in the weave's clone.
fn with_a_submodule(weave: &Weave) -> PathBuf {
    let clone = weave.clone_of(APP);
    let from = weave.remote_of(Repo::Lib);
    let file = "protocol.file.allow=always";
    let add = ["-c", file, "submodule", "add", "-q", from.to_str().unwrap()];
    weave.git(&clone, &[&add[..], &["vendor/lib"]].concat());
    weave.git(&clone, &["commit", "-qm", "a submodule"]);
    weave.git(&clone, &["push", "-q", "origin", "HEAD:main"]);
    weave.rwv(&weave.root, &["lock", "--commit"]);
    clone.join("vendor/lib")
}

#[test]
fn an_untouched_submodule_goes_with_the_clone() {
    let weave = Weave::new();
    with_a_submodule(&weave);
    goes(&weave, &weave.root);
}

#[test]
fn a_submodule_holds_the_clone_over_what_is_only_in_it() {
    let weave = Weave::new();
    let sub = with_a_submodule(&weave);
    let clone = removed(&weave);
    let store = clone.join(".git/modules/vendor/lib");
    let held = |says: &str| stays(&weave, &weave.root, &["vendor/lib", says]);

    append(&store, "info/exclude", ".env\n");
    write(&sub, ".env", "secret\n");
    held(".env");
    std::fs::remove_file(sub.join(".env")).unwrap();
    let text = std::fs::read_to_string(store.join("info/exclude")).unwrap();
    std::fs::write(store.join("info/exclude"), text.replace(".env\n", "")).unwrap();

    common::write_executable(&store.join("hooks/pre-commit"), "#!/bin/sh\n");
    held("pre-commit");
    std::fs::remove_file(store.join("hooks/pre-commit")).unwrap();

    weave.git(&sub, &["checkout", "-q", "HEAD~1"]);
    held("stands on another commit than the recorded one");
    weave.git(&sub, &["checkout", "-q", "-"]);

    append(&sub, "README", "aside\n");
    held("vendor/lib: 1 edited file (README)");
    weave.git(&sub, &["stash", "push", "-q"]);
    held("edits set aside");
    weave.git(&sub, &["stash", "drop", "-q"]);

    let at = weave.git(&sub, &["rev-parse", "HEAD"]);
    weave.git(&sub, &["checkout", "-qb", "side"]);
    weave.commit_in(&sub, "mine", "mine\n");
    weave.git(&sub, &["checkout", "-q", "--detach", &at]);
    held("side");
    weave.git(&clone, &["submodule", "deinit", "-q", "-f", "vendor/lib"]);
    held("side");
    weave.git(&store, &["update-ref", "-d", "refs/heads/side"]);
    goes(&weave, &weave.root);
}

/// The primary's copy has what an untouched one has.
#[test]
fn a_workweaves_untouched_submodule_goes_offline_and_one_worked_in_holds() {
    let weave = Weave::new();
    with_a_submodule(&weave);
    let [worked, untouched, dropped] = ["worked", "untouched", "dropped"].map(|n| weave.seat(n));
    let sub = worked.at(APP).join("vendor/lib");
    let made = weave.commit_in(&sub, "mine", "mine\n");
    for remote in [Repo::App, Repo::Lib].map(|repo| weave.remote_of(repo)) {
        std::fs::rename(&remote, remote.with_extension("away")).unwrap();
    }
    stays(&weave, &worked.dir, &["vendor/lib", &made[..12]]);
    goes(&weave, &untouched.dir);
    weave.rwv(&weave.root, &["member", "remove", APP]);
    let told = weave.told(weave.command(&dropped.dir, &["sync"]));
    told.is(0, &["pruned (dropped from lock)"]);
    assert!(!dropped.at(APP).exists());
}

#[test]
fn any_other_repository_inside_holds_the_clone_untouched_or_not() {
    let weave = Weave::new();
    let clone = removed(&weave);
    let nest = clone.join("node_modules/nest");
    std::fs::create_dir_all(nest.parent().unwrap()).unwrap();
    let from = weave.remote_of(Repo::Lib);
    let to = nest.to_str().unwrap();
    weave.git(&clone, &["clone", "-q", from.to_str().unwrap(), to]);
    stays(
        &weave,
        &weave.root,
        &["the repository node_modules/nest is in it"],
    );
}

#[test]
fn what_came_into_the_clone_since_it_was_judged_keeps_it() {
    let weave = Weave::new();
    let clone = weave.clone_of(APP);
    let hook = common::under(&weave.root, PROJECT).join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let since = clone.join("since").display().to_string().replace('\\', "/");
    common::write_executable(&hook, format!("#!/bin/sh\necho mine > '{since}'\n"));
    let told = remove(&weave, &weave.root);
    told.is(3, &["It stays at", "changed after it was judged"]);
    is_off_the_list(&weave, &weave.root);
    assert_eq!(
        std::fs::read_to_string(clone.join("since")).unwrap(),
        "mine\n"
    );
}

/// `REMOVE` at `root`, with `makes` done once its list is written and before
/// it takes the clone.
#[cfg(feature = "test-pause")]
fn removed_while(weave: &Weave, root: &Path, makes: impl FnOnce()) -> Told {
    let run = weave.command(root, &REMOVE);
    let pause = weave.sb.root.join("pause");
    let held = Paused::spawn(run, "member-remove-written", &pause).unwrap();
    makes();
    Told::of(&held.release())
}

#[cfg(feature = "test-pause")]
#[test]
fn what_an_enabled_tool_makes_after_the_judging_goes_with_the_clone() {
    let weave = Weave::new();
    let clone = weave.clone_of(APP);
    weave.commit_in(&clone, ".gitignore", "node_modules\n");
    weave.git(&clone, &["push", "-q", "origin", "HEAD:main"]);
    let project = common::under(&weave.root, PROJECT);
    append(
        &project,
        "rwv.toml",
        "\n[integrations.npm-workspaces]\nenabled = true\n",
    );
    weave.git(&project, &["commit", "-qam", "npm"]);
    let makes = || write(&clone, "node_modules/dep/index.js", "x\n");
    let told = removed_while(&weave, &weave.root, makes);
    told.is(0, &["Deleted"]);
    assert!(!clone.exists(), "{}", told.said);
}

/// What git's own status passes over is a person's all the same.
#[cfg(feature = "test-pause")]
#[test]
fn what_no_status_tells_of_keeps_the_clone_where_it_came_after_the_judging() {
    type Makes = fn(&Weave, &Path);
    let of_a_checkout: [Makes; 2] = [
        |_, at| write(at, ".env", "secret\n"),
        |weave, at| {
            weave.git(at, &["update-index", "--skip-worktree", "README"]);
            append(at, "README", "hidden\n");
        },
    ];
    let of_a_clone: [Makes; 4] = [
        |_, at| {
            common::write_executable(&at.join(".git/hooks/pre-push"), "#!/bin/sh\n");
        },
        |weave, at| drop(weave.git(at, &["config", "my.key", "value"])),
        |weave, at| drop(weave.git(at, &["tag", "-a", "-m", "mine", "said"])),
        |weave, at| {
            weave.commit_in(at, "made", "only here\n");
            weave.git(at, &["reset", "-q", "--hard", "HEAD~1"]);
        },
    ];
    let mut lost = Vec::new();
    for in_a_seat in [false, true] {
        let only_a_clones = of_a_clone.iter().filter(|_| !in_a_seat);
        for (which, makes) in of_a_checkout.iter().chain(only_a_clones).enumerate() {
            let weave = Weave::new();
            let clone = weave.clone_of(APP);
            weave.commit_in(&clone, ".gitignore", ".env\n");
            weave.git(&clone, &["push", "-q", "origin", "HEAD:main"]);
            let root = match in_a_seat {
                true => weave.seat("feat").dir.clone(),
                false => weave.root.clone(),
            };
            let at = common::under(&root, APP);
            let told = removed_while(&weave, &root, || makes(&weave, &at));
            match at.exists() {
                true => drop(told.is(3, &["It stays at", "changed after it was judged"])),
                false => lost.push((in_a_seat, which, told.said)),
            }
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

/// Nothing in a folder nobody may write to can be taken out of it.
#[cfg(unix)]
#[test]
fn a_removal_that_began_and_failed_is_a_failure_in_each_verb() {
    use super::what_a_removal_takes_test::mode;
    let fails = |weave: &Weave, root: &Path, args: &[&str]| {
        let around = common::under(root, APP).parent().unwrap().to_path_buf();
        mode(&around, 0o555);
        let told = weave.told(weave.command(root, args));
        mode(&around, 0o755);
        told.is(1, &[&format!("removing {}", around.display()), "failed"]);
        told.says_none_of(&["pruned", "Deleted"]);
        is_off_the_list(weave, root);
    };
    let weave = Weave::new();
    fails(&weave, &weave.root, &REMOVE);
    let weave = Weave::new();
    let [named, dropped] = ["named", "dropped"].map(|name| weave.seat(name));
    fails(&weave, &named.dir, &REMOVE);
    weave.rwv(&weave.root, &["member", "remove", APP]);
    fails(&weave, &dropped.dir, &["sync"]);
}

#[test]
fn a_workweaves_checkout_stays_over_what_is_only_in_it_and_goes_else() {
    let weave = Weave::new();
    let seat = weave.seat("feat");
    let app = seat.at(APP);
    append(&weave.clone_of(APP), ".git/info/exclude", ".env\n");
    write(&app, ".env", "secret\n");
    stays(&weave, &seat.dir, &["1 ignored file (.env)"]);
    is_off_the_list(&weave, &seat.dir);
    std::fs::remove_file(app.join(".env")).unwrap();

    weave.git(&app, &["update-index", "--skip-worktree", "README"]);
    append(&app, "README", "hidden\n");
    stays(&weave, &seat.dir, &["README"]);
    weave.git(&app, &["update-index", "--no-skip-worktree", "README"]);
    weave.git(&app, &["checkout", "-q", "README"]);

    weave.git(&app, &["checkout", "-q", "--detach"]);
    let made = weave.commit_in(&app, "mine", "mine\n");
    stays(&weave, &seat.dir, &["commit", &made[..12]]);
    weave.git(&app, &["branch", "named", &made]);
    goes(&weave, &seat.dir);
    assert_eq!(
        weave.git(&weave.clone_of(APP), &["rev-parse", "named"]),
        made
    );
    assert!(weave.clone_of(APP).join("README").exists());
}

#[test]
fn a_workweaves_branch_goes_with_its_checkout_where_it_has_landed_and_stays_with_it() {
    let weave = Weave::new();
    let seat = weave.seat("landed");
    goes(&weave, &seat.dir);
    assert!(!weave.has_branch(APP, &seat));
    let seat = weave.seat("not");
    weave.commit_in(&seat.at(APP), "mine", "mine\n");
    let told = goes(&weave, &seat.dir);
    told.is(0, &["proj--not"]);
    assert!(weave.has_branch(APP, &seat));
    let seat = weave.seat("held");
    write(&seat.at(APP), "mine", "mine\n");
    stays(&weave, &seat.dir, &["mine"]);
    assert!(weave.has_branch(APP, &seat));
}

#[test]
fn a_locked_checkout_stays_and_the_line_printed_unlocks_it() {
    let weave = Weave::new();
    let seat = weave.seat("locked");
    let app = seat.at(APP);
    let lock = ["worktree", "lock", app.to_str().unwrap()];
    weave.git(&weave.clone_of(APP), &lock);
    stays(&weave, &seat.dir, &["it is locked", "worktree unlock"]);
    let unlock = ["worktree", "unlock", app.to_str().unwrap()];
    weave.git(&weave.clone_of(APP), &unlock);
    goes(&weave, &seat.dir);
}

#[test]
fn what_stands_in_a_checkouts_place_stays_and_a_link_there_goes_alone() {
    let weave = Weave::new();
    let seat = weave.seat("clone");
    let from = weave.remote_of(Repo::App);
    seat.clone_instead(APP, &from);
    stays(&weave, &seat.dir, &["a clone of its own stands there"]);

    let seat = weave.seat("other");
    let lib = weave.clone_of(LIB);
    std::fs::remove_dir_all(seat.at(APP)).unwrap();
    let at = seat.at(APP);
    let add = ["worktree", "add", "-q", "--detach", at.to_str().unwrap()];
    weave.git(&lib, &add);
    write(&at, "mine", "mine\n");
    stays(&weave, &seat.dir, &["it is a checkout of another clone"]);
    is_off_the_list(&weave, &seat.dir);

    let seat = weave.seat("link");
    let to = weave.sb.root.join("led-to");
    write(&to, "mine", "mine\n");
    std::fs::remove_dir_all(seat.at(APP)).unwrap();
    link(&to, &seat.at(APP), LinkTarget::Directory);
    let told = remove(&weave, &seat.dir);
    told.is(0, &["the link went, and what it leads to stays"]);
    assert!(seat.at(APP).symlink_metadata().is_err());
    assert!(to.join("mine").exists());
}

#[test]
fn a_missing_folder_goes_on_with_what_its_record_holds_named_and_kept() {
    let weave = Weave::new();
    let seat = weave.seat("missing");
    write(&seat.at(APP), "staged", "mine\n");
    weave.git(&seat.at(APP), &["add", "staged"]);
    std::fs::remove_dir_all(seat.at(APP)).unwrap();
    let told = remove(&weave, &seat.dir);
    told.is(0, &["its folder is gone", "staged"]);
    is_off_the_list(&weave, &seat.dir);
    let list = weave.git(&weave.clone_of(APP), &["worktree", "list"]);
    assert!(list.contains("proj--missing"), "{list}");
}

/// The member off the list in the primary, `seat` still with its checkout.
fn dropped_in_the_primary(weave: &Weave) -> Seat<'_> {
    let seat = weave.seat("feat");
    weave.rwv(&weave.root, &["member", "remove", APP]);
    seat
}

#[test]
fn a_dropped_members_checkout_goes_and_stays_over_what_is_only_in_it() {
    let weave = Weave::new();
    let seat = dropped_in_the_primary(&weave);
    let sync = |seat: &Seat| weave.told(weave.command(&seat.dir, &["sync"]));
    append(&weave.clone_of(APP), ".git/info/exclude", ".env\n");
    write(&seat.at(APP), ".env", "secret\n");
    let told = sync(&seat);
    let line = format!("rwv member remove {APP} --delete");
    told.is(3, &["1 ignored file (.env)", &line]);
    assert!(seat.at(APP).join(".env").exists());
    is_off_the_list(&weave, &seat.dir);
    std::fs::remove_file(seat.at(APP).join(".env")).unwrap();
    goes(&weave, &seat.dir);
}

#[test]
fn a_dropped_members_untouched_checkout_goes_and_one_that_is_locked_stays() {
    let weave = Weave::new();
    let seat = dropped_in_the_primary(&weave);
    let told = weave.told(weave.command(&seat.dir, &["sync"]));
    told.is(0, &["pruned (dropped from lock)"]);
    assert!(!seat.at(APP).exists());

    let weave = Weave::new();
    let seat = dropped_in_the_primary(&weave);
    let app = seat.at(APP);
    let lock = ["worktree", "lock", app.to_str().unwrap()];
    weave.git(&weave.clone_of(APP), &lock);
    let told = weave.told(weave.command(&seat.dir, &["sync"]));
    told.is(3, &["it is locked"]);
    assert!(app.join("README").exists());
}

#[test]
fn a_retire_speaks_of_a_dropped_members_checkout_once() {
    let weave = Weave::new();
    let seat = dropped_in_the_primary(&weave);
    append(&weave.clone_of(APP), ".git/info/exclude", ".env\n");
    write(&seat.at(APP), ".env", "secret\n");
    let told = seat.retire();
    told.is(0, &["1 ignored went, kept nowhere: .env"]);
    told.says_none_of(&["pruned", "left at"]);
    assert!(!seat.dir.exists());
}

#[test]
fn a_landing_leaves_the_primarys_clone_of_a_member_the_workweave_removed() {
    let weave = Weave::new();
    let seat = weave.seat("feat");
    goes(&weave, &seat.dir);
    let clone = weave.clone_of(APP);
    append(&clone, ".git/info/exclude", ".env\n");
    write(&clone, ".env", "secret\n");
    let land = ["land", "--allow-member-change", APP];
    let told = weave.told(weave.command(&seat.dir, &land));
    let line = format!("member remove {APP} --delete");
    told.is(0, &["left at", ".env", &line]);
    assert!(clone.join(".env").exists());
}
