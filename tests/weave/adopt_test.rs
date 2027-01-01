//! `rwv adopt`: what moves into this weave, what stays, and what it refuses
//! before anything moves.

use std::path::{Path, PathBuf};

use repoweave::refusal::RefusalKind;

use crate::common;
use crate::common::cli::refused;

const LIB: &str = "local/acme/lib";

fn origin(tmp: &Path, name: &str) -> String {
    let origin = common::under(tmp, &format!("origins/{name}.git"));
    std::fs::create_dir_all(origin.parent().unwrap()).unwrap();
    common::init_bare_repo_with_commit(&origin);
    common::file_url(&origin)
}

fn rwv_ok(dir: &Path, args: &[&str]) {
    common::rwv().args(args).current_dir(dir).assert().success();
}

fn rwv_out(dir: &Path, args: &[&str]) -> std::process::Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

/// A weave at `tmp/<name>` whose project `project` holds the members `urls`
/// name, each cloned at its path and locked.
fn weave(tmp: &Path, name: &str, project: &str, members: &[(&str, &str)]) -> PathBuf {
    let ws = tmp.join(name);
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    rwv_ok(&ws, &["init", project, "--history", "linear"]);
    for (path, url) in members {
        add_member(&ws, project, path, url);
    }
    ws
}

fn add_member(ws: &Path, project: &str, path: &str, url: &str) {
    if !ws.join(path).exists() {
        common::git_in(ws, &["clone", "--quiet", url, path]);
    }
    rwv_ok(
        ws,
        &["member", "add", "--adopt", path, "--project", project],
    );
    rwv_ok(ws, &["lock", "--project", project]);
}

fn adopt(dest: &Path, sources: &[&Path]) -> std::process::Output {
    let mut cmd = common::rwv();
    cmd.arg("adopt");
    for source in sources {
        cmd.arg(source);
    }
    cmd.current_dir(dest).output().unwrap()
}

fn commit_in(dir: &Path, file: &str, body: &str) {
    std::fs::write(dir.join(file), body).unwrap();
    common::git_in(dir, &["add", file]);
    common::git_in(
        dir,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            file,
        ],
    );
}

/// The clone moves whole, so its uncommitted edit and a branch no remote has
/// arrive with it, and the project's workweave answers from this weave.
#[test]
fn a_project_moves_in_with_its_clone_and_its_workweave() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[]);
    rwv_ok(
        &source,
        &["workweave", "create", "--project", "tools", "seat"],
    );
    let clone = source.join(LIB);
    common::git_in(&clone, &["branch", "only-here"]);
    std::fs::write(clone.join("draft.txt"), "mine\n").unwrap();

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));

    let moved = dest.join(LIB);
    assert_eq!(
        std::fs::read_to_string(moved.join("draft.txt")).unwrap(),
        "mine\n"
    );
    assert!(common::git_in(&moved, &["branch", "--list", "only-here"]).contains("only-here"));
    assert!(!clone.exists());
    assert!(!source.join("projects/tools").exists());
    assert!(source.join("projects").is_dir());
    assert!(!source.join(".rwv-active").exists());
    let seat = tmp.path().join(".workweaves/tools--seat");
    let marker = std::fs::read_to_string(seat.join(".rwv-workweave")).unwrap();
    let here = repoweave::path_spelling::resolve(&dest).unwrap();
    assert!(
        marker.contains(&format!("\"primary\": {:?}", here.to_string_lossy())),
        "{marker}"
    );
    for checkout in ["projects/tools", LIB] {
        common::git_in(seat.join(checkout), &["status", "--short"]);
    }
    let status = rwv_out(&seat, &["status"]);
    assert!(
        status.status.success() && !String::from_utf8_lossy(&status.stderr).contains("could not"),
        "{}",
        common::cli::describe(&status)
    );
    rwv_ok(&dest, &["status", "--project", "tools"]);
    assert_eq!(
        std::fs::read_to_string(dest.join(".rwv-active"))
            .unwrap()
            .trim(),
        "app"
    );
}

/// A clone two source projects share moves only with both of them: moving it
/// for one takes it from the other.
#[test]
fn a_member_a_staying_project_shares_is_refused_and_both_move_together() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    rwv_ok(
        &source,
        &["init", "extra", "--history", "linear", "--no-activate"],
    );
    add_member(&source, "extra", LIB, &url);
    let dest = weave(tmp.path(), "dest", "app", &[]);

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    let stderr = refused(&out, RefusalKind::AdoptSharedMember);
    assert!(stderr.contains("extra"), "{stderr}");
    assert!(source.join(LIB).exists());
    assert!(source.join("projects/tools").exists());
    assert!(!dest.join(".rwv-op").exists());

    let out = adopt(
        &dest,
        &[
            &source.join("projects/tools"),
            &source.join("projects/extra"),
        ],
    );
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(dest.join(LIB).exists());
    assert!(dest.join("projects/extra").exists());
}

/// A member this weave already holds a clone of keeps that clone, and the
/// incoming one stays where it is until the printed command removes it.
#[test]
fn a_member_the_pool_holds_at_the_pin_keeps_the_pools_clone() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &url)]);

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let said = common::cli::describe(&out);
    assert!(source.join(LIB).join(".git").exists(), "{said}");
    let slashed = |text: &str| text.replace('\\', "/");
    let printed = slashed(&String::from_utf8_lossy(&out.stdout));
    let left = slashed(source.join(LIB).to_str().unwrap());
    assert!(
        printed.contains(&format!("clone at {left} stays"))
            && printed.contains("delete it")
            && !printed.contains('`'),
        "{said}"
    );
    std::fs::remove_dir_all(source.join(LIB)).unwrap();
    assert!(dest.join(LIB).join(".git").exists());
    rwv_ok(&dest, &["status", "--project", "tools"]);
    let doctor = rwv_out(&source, &["doctor", "--all"]);
    assert!(
        doctor.status.success(),
        "{}",
        common::cli::describe(&doctor)
    );
}

/// Weave `src` with project `tools`, which reaches at `at` the directory of
/// weave `dest` through a link, and `dest`, whose clone holds a commit no
/// remote has and an ignored file. `dest` lists the clone where `listed`.
fn sharing(tmp: &Path, at: &str, listed: bool) -> (PathBuf, PathBuf) {
    let url = origin(tmp, "acme/lib");
    let dest = weave(tmp, "dest", "app", &[]);
    common::git_in(&dest, &["clone", "--quiet", &url, LIB]);
    if listed {
        add_member(&dest, "app", LIB, &url);
    }
    let source = weave(tmp, "src", "tools", &[]);
    rwv_ok(&source, &["member", "add", &url, "--role", "owned"]);
    rwv_ok(&source, &["lock", "--project", "tools"]);
    let link = common::under(&source, at);
    std::fs::rename(&link, tmp.join("replaced")).unwrap();
    let points_at = repoweave::symlink::LinkTarget::Directory;
    repoweave::symlink::create(&dest.join(at), &link, points_at).unwrap();
    let lib = dest.join(LIB);
    commit_in(&lib, "only-here.txt", "x\n");
    std::fs::write(lib.join(".git/info/exclude"), "secret.txt\n").unwrap();
    std::fs::write(lib.join("secret.txt"), "mine\n").unwrap();
    (source, dest)
}

fn the_shared_clone_stays(out: &std::process::Output, source: &Path, dest: &Path, at: &str) {
    let said = common::cli::describe(out);
    assert!(out.status.success(), "{said}");
    for file in ["only-here.txt", "secret.txt"] {
        assert!(dest.join(LIB).join(file).exists(), "{file} went: {said}");
    }
    assert!(said.contains("leads to this weave's clone"), "{said}");
    assert!(!said.contains("is removed"), "{said}");
    assert!(source.join(at).is_symlink(), "the link went: {said}");
    assert!(dest.join("projects/tools").exists());
    rwv_ok(dest, &["status", "--project", "tools"]);
}

/// Two weaves sharing a clone through a link to a folder above it hold one
/// clone, so none is left behind to remove.
#[test]
fn a_clone_shared_through_a_linked_folder_stays() {
    let tmp = common::tempdir().unwrap();
    let (source, dest) = sharing(tmp.path(), "local", true);
    let out = adopt(&dest, &[&source.join("projects/tools")]);
    the_shared_clone_stays(&out, &source, &dest, "local");
}

#[test]
fn a_clone_shared_through_a_link_at_its_own_path_stays() {
    let tmp = common::tempdir().unwrap();
    let (source, dest) = sharing(tmp.path(), LIB, true);
    let out = adopt(&dest, &[&source.join("projects/tools")]);
    the_shared_clone_stays(&out, &source, &dest, LIB);
}

/// This weave's clone cannot lack an edit that is in it.
#[test]
fn an_edit_in_a_shared_clone_stays_there() {
    let tmp = common::tempdir().unwrap();
    let (source, dest) = sharing(tmp.path(), "local", true);
    let draft = dest.join(LIB).join("draft.txt");
    std::fs::write(&draft, "draft\n").unwrap();
    let out = adopt(&dest, &[&source.join("projects/tools")]);
    the_shared_clone_stays(&out, &source, &dest, "local");
    assert!(draft.exists());
}

/// The incoming project's own clone stands here already, so that no project
/// here lists it is no reason to refuse it as another's.
#[test]
fn a_shared_clone_that_no_project_here_lists_is_the_incoming_ones() {
    let tmp = common::tempdir().unwrap();
    let (source, dest) = sharing(tmp.path(), "local", false);
    let out = adopt(&dest, &[&source.join("projects/tools")]);
    the_shared_clone_stays(&out, &source, &dest, "local");
}

/// A shared clone does not move, so the checkouts linked to it stay linked.
#[test]
fn a_workweave_of_a_shared_clone_comes_along() {
    let tmp = common::tempdir().unwrap();
    let (source, dest) = sharing(tmp.path(), "local", true);
    rwv_ok(
        &source,
        &["workweave", "create", "--project", "tools", "seat"],
    );
    let out = adopt(&dest, &[&source.join("projects/tools")]);
    the_shared_clone_stays(&out, &source, &dest, "local");
    let seat = tmp.path().join(".workweaves/tools--seat");
    common::git_in(seat.join(LIB), &["status", "--short"]);
    rwv_ok(&seat, &["status"]);
}

/// What `--continue` finds in the record is judged again before anything goes.
#[test]
fn a_shared_clone_stays_when_a_stopped_adoption_is_continued() {
    let tmp = common::tempdir().unwrap();
    let (source, dest) = sharing(tmp.path(), "local", true);
    let other = origin(tmp.path(), "zeta/lib");
    add_member(&source, "tools", "zeta/lib", &other);
    let blocked = dest.join("zeta");
    std::fs::write(&blocked, "in the way\n").unwrap();
    let out = adopt(&dest, &[&source.join("projects/tools")]);
    std::fs::remove_file(&blocked).unwrap();
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert!(dest.join(".rwv-op").exists());

    let out = rwv_out(&dest, &["adopt", "--continue"]);
    the_shared_clone_stays(&out, &source, &dest, "local");
    assert!(dest.join("zeta/lib").exists());
}

#[test]
fn adopt_json_says_that_a_clone_is_shared() {
    let tmp = common::tempdir().unwrap();
    let (source, dest) = sharing(tmp.path(), "local", true);
    let tools = source.join("projects/tools");
    let out = rwv_out(&dest, &["adopt", tools.to_str().unwrap(), "--json"]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let printed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(printed["members"][0]["clone"], "shared", "{printed}");
}

/// What the comparison of commits and edits does not see, and what comes while
/// the adoption is stopped, stays with the incoming clone.
#[test]
fn everything_in_an_incoming_clone_stays_with_it() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let sub = origin(tmp.path(), "acme/sub");
    let seed = tmp.path().join("seed");
    common::git_in(tmp.path(), &["clone", "--quiet", &url, "seed"]);
    let allow = ["-c", "protocol.file.allow=always", "submodule", "--quiet"];
    common::git_in(&seed, &[&allow[..], &["add", &sub, "sub"]].concat());
    commit_in(&seed, "with-a-submodule.txt", "x\n");
    common::git_in(&seed, &["push", "--quiet", "origin", "HEAD:main"]);
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &url)]);
    let other = origin(tmp.path(), "zeta/lib");
    add_member(&source, "tools", "zeta/lib", &other);

    let lib = source.join(LIB);
    common::git_in(&lib, &[&allow[..], &["update", "--init"]].concat());
    let sub = lib.join("sub");
    commit_in(&sub, "stashed.txt", "x\n");
    common::git_in(&sub, &["reset", "--quiet", "--soft", "HEAD~1"]);
    let person = ["-c", "user.name=t", "-c", "user.email=t@t"];
    common::git_in(&sub, &[&person[..], &["stash", "--quiet"]].concat());
    std::fs::write(lib.join(".git/info/exclude"), ".env\n").unwrap();
    std::fs::write(lib.join(".env"), "mine\n").unwrap();
    common::git_in(&lib, &["config", "status.showUntrackedFiles", "no"]);
    let hidden = "with-a-submodule.txt";
    common::git_in(&lib, &["update-index", "--skip-worktree", hidden]);
    std::fs::write(lib.join(hidden), "mine\n").unwrap();

    let blocked = dest.join("zeta");
    std::fs::write(&blocked, "in the way\n").unwrap();
    let out = adopt(&dest, &[&source.join("projects/tools")]);
    std::fs::remove_file(&blocked).unwrap();
    assert!(
        dest.join(".rwv-op").exists(),
        "{}",
        common::cli::describe(&out)
    );
    std::fs::write(lib.join("meanwhile.txt"), "mine\n").unwrap();

    let out = rwv_out(&dest, &["adopt", "--continue"]);
    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    for file in [".env", hidden, "meanwhile.txt"] {
        let holds = std::fs::read_to_string(lib.join(file)).unwrap_or_default();
        assert_eq!(holds, "mine\n", "{file}: {said}");
    }
    let stashed = common::git_in(&sub, &["stash", "show", "--name-only", "stash@{0}"]);
    assert!(stashed.contains("stashed.txt"), "{stashed}");
    rwv_ok(&dest, &["status", "--project", "tools"]);
}

/// The clone behind the other weave's link is a third weave's, which goes on
/// using it.
#[test]
fn an_incoming_clone_behind_a_link_is_named_with_the_link() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let third = weave(tmp.path(), "third", "theirs", &[(LIB, &url)]);
    let source = weave(tmp.path(), "src", "tools", &[]);
    rwv_ok(&source, &["member", "add", &url, "--role", "owned"]);
    rwv_ok(&source, &["lock", "--project", "tools"]);
    let link = source.join("local");
    std::fs::rename(&link, tmp.path().join("replaced")).unwrap();
    link_to(&third.join("local"), &link);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &url)]);

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    let said = common::cli::describe(&out);
    assert!(out.status.success(), "{said}");
    assert!(third.join(LIB).join(".git").exists(), "{said}");
    assert!(link.is_symlink(), "{said}");
    assert!(said.contains("stays: a link stands at "), "{said}");
    assert!(!said.contains("delete it"), "{said}");
    rwv_ok(&third, &["status"]);
}

fn link_to(points_at: &Path, link: &Path) {
    let kind = repoweave::symlink::LinkTarget::Directory;
    repoweave::symlink::create(points_at, link, kind).unwrap();
}

#[test]
fn nothing_moves_out_of_a_weave_that_is_not_migrated() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[]);
    let tools = source.join("projects/tools");
    std::fs::write(
        tools.join(".rwv-owned-digests"),
        "{\"generated\": {}, \"surfaced-links\": []}",
    )
    .unwrap();

    refused(&adopt(&dest, &[&tools]), RefusalKind::Unmigrated);
    assert!(source.join(LIB).is_dir() && tools.join("rwv.toml").is_file());
    assert!(!dest.join("projects/tools").exists() && !dest.join(".rwv-op").exists());
}

#[test]
fn a_third_weaves_clone_behind_a_link_does_not_move() {
    for at in ["local", "local/acme", LIB] {
        let tmp = common::tempdir().unwrap();
        let url = origin(tmp.path(), "acme/lib");
        let third = weave(tmp.path(), "third", "theirs", &[(LIB, &url)]);
        let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
        let link = common::under(&source, at);
        std::fs::rename(&link, tmp.path().join("moved")).unwrap();
        link_to(&common::under(&third, at), &link);
        let dest = weave(tmp.path(), "dest", "app", &[]);
        let clone = common::under(&third, LIB);
        std::fs::write(clone.join(".git/info/exclude"), "*.env\n").unwrap();
        std::fs::write(clone.join("local.env"), "only here\n").unwrap();
        let worktrees = common::git_in(&clone, &["worktree", "list"]);

        let out = adopt(&dest, &[&source.join("projects/tools")]);

        let said = refused(&out, RefusalKind::AdoptSharedMember);
        assert!(common::names_path(&said, &link), "{at}: {said}");
        assert!(clone.join("local.env").is_file(), "{at}: {said}");
        assert!(source.join("projects/tools/rwv.toml").is_file(), "{said}");
        assert!(!dest.join(".rwv-op").exists(), "{at}: {said}");

        repoweave::symlink::remove(&link).unwrap();
        let out = adopt(&dest, &[&source.join("projects/tools")]);
        assert!(out.status.success(), "{}", common::cli::describe(&out));
        let ran = run_printed(&dest, &common::advised_command(&said, "rwv "));
        assert!(ran.status.success(), "{}", common::cli::describe(&ran));
        assert!(dest.join(LIB).join(".git").is_dir(), "{at}");
        assert!(clone.join("local.env").is_file(), "{at}");
        assert_eq!(common::git_in(&clone, &["worktree", "list"]), worktrees);
    }
}

#[test]
fn the_other_weaves_own_clone_on_another_disk_moves() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let (link, disk) = (source.join("local"), tmp.path().join("disk"));
    std::fs::rename(&link, &disk).unwrap();
    link_to(&disk, &link);
    let dest = weave(tmp.path(), "dest", "app", &[]);

    let out = adopt(&dest, &[&source.join("projects/tools")]);

    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(dest.join(LIB).join(".git").is_dir());
    assert!(!disk.join("acme/lib").exists());
}

#[test]
fn no_clone_moves_while_a_staying_project_cannot_be_read() {
    for unmounted in [false, true] {
        let tmp = common::tempdir().unwrap();
        let url = origin(tmp.path(), "acme/lib");
        let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
        rwv_ok(
            &source,
            &["init", "extra", "--history", "linear", "--no-activate"],
        );
        let extra = source.join("projects/extra");
        let away = tmp.path().join("away");
        let named = if unmounted {
            std::fs::rename(&extra, &away).unwrap();
            link_to(&tmp.path().join("disk"), &extra);
            extra.clone()
        } else {
            let manifest = extra.join("rwv.toml");
            std::fs::copy(&manifest, &away).unwrap();
            std::fs::write(&manifest, "<<<<<<< HEAD\n").unwrap();
            manifest
        };
        let dest = weave(tmp.path(), "dest", "app", &[]);

        let out = adopt(&dest, &[&source.join("projects/tools")]);

        let said = refused(&out, RefusalKind::AdoptSharedMember);
        assert!(common::names_path(&said, &named), "{said}");
        assert!(source.join(LIB).join(".git").is_dir(), "{said}");
        assert!(source.join("projects/tools/rwv.toml").is_file(), "{said}");

        if unmounted {
            repoweave::symlink::remove(&named).unwrap();
        } else {
            std::fs::remove_file(&named).unwrap();
        }
        std::fs::rename(&away, &named).unwrap();
        let out = adopt(&dest, &[&source.join("projects/tools")]);
        assert!(out.status.success(), "{}", common::cli::describe(&out));
        assert!(dest.join(LIB).join(".git").is_dir());
    }
}

/// Where this weave's clone reads objects out of the incoming one, or that
/// cannot be told, nobody is given a command that would take them away.
#[test]
fn an_incoming_clone_this_weaves_borrows_from_is_named_with_no_command() {
    for spelled in ["as git writes it", "relative", "quoted", "one store"] {
        let tmp = common::tempdir().unwrap();
        let url = origin(tmp.path(), "acme/lib");
        let source = weave(tmp.path(), "src", "tools", &[]);
        common::git_in(&source, &["clone", "--quiet", &url, LIB]);
        commit_in(&source.join(LIB), "only-here.txt", "x\n");
        add_member(&source, "tools", LIB, &url);
        let dest = weave(tmp.path(), "dest", "app", &[]);
        let incoming = source.join(LIB);
        let from = incoming.to_string_lossy().into_owned();
        common::git_in(&dest, &["clone", "--quiet", "--shared", &from, LIB]);
        let lib = dest.join(LIB);
        common::git_in(&lib, &["remote", "set-url", "origin", &url]);
        add_member(&dest, "app", LIB, &url);
        let list = lib.join(".git/objects/info/alternates");
        let written = std::fs::read_to_string(&list).unwrap();
        let written = written.trim();
        let (entry, says) = match spelled {
            "relative" => (
                format!("../../../../../../src/{LIB}/.git/objects"),
                "borrows objects from it, so it must not be removed",
            ),
            "quoted" => {
                let quoted = format!("\"{}\"", written.replace('\\', "/"));
                (quoted, "could not be read")
            }
            _ => (
                written.to_owned(),
                "borrows objects from it, so it must not be removed",
            ),
        };
        if spelled == "one store" {
            std::fs::remove_dir_all(lib.join(".git")).unwrap();
            let leads = format!("gitdir: {}\n", incoming.join(".git").display());
            std::fs::write(lib.join(".git"), leads).unwrap();
        } else {
            std::fs::write(&list, format!("{entry}\n")).unwrap();
        }

        let out = adopt(&dest, &[&source.join("projects/tools")]);
        let said = common::cli::describe(&out);
        assert!(out.status.success(), "{spelled}: {said}");
        assert!(said.contains(says), "{spelled}: {said}");
        assert!(!said.contains("delete it"), "{spelled}: {said}");
        common::git_in(&lib, &["cat-file", "-e", "HEAD:only-here.txt"]);
        rwv_ok(&dest, &["status", "--project", "tools"]);
    }
}

/// A clone that moved before the stop, with a link to it left where it was:
/// the two are one, and the only one.
#[test]
fn a_link_to_a_moved_clone_is_no_second_copy_of_it() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let other = origin(tmp.path(), "zeta/lib");
    let both = [(LIB, url.as_str()), ("zeta/lib", other.as_str())];
    let source = weave(tmp.path(), "src", "tools", &both);
    let dest = weave(tmp.path(), "dest", "app", &[]);
    let blocked = dest.join("zeta");
    std::fs::write(&blocked, "in the way\n").unwrap();
    let out = adopt(&dest, &[&source.join("projects/tools")]);
    std::fs::remove_file(&blocked).unwrap();
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    let (from, to) = (source.join(LIB), dest.join(LIB));
    assert!(!from.exists() && to.exists());
    std::fs::create_dir_all(from.parent().unwrap()).unwrap();
    let points_at = repoweave::symlink::LinkTarget::Directory;
    repoweave::symlink::create(&to, &from, points_at).unwrap();

    for way in [&["adopt", "--continue"][..], &["abort"]] {
        let stderr = refused(&rwv_out(&dest, way), RefusalKind::AdoptPoolOccupied);
        assert!(stderr.contains("take the link away"), "{stderr}");
        assert!(to.join(".git").exists(), "{way:?}: {stderr}");
    }
    repoweave::symlink::remove(&from).unwrap();
    rwv_ok(&dest, &["adopt", "--continue"]);
    assert!(to.join(".git").exists());
    rwv_ok(&dest, &["status", "--project", "tools"]);
}

/// An incoming clone holding what the pool's lacks, an edit here, is refused
/// before anything moves, and keeps it.
#[test]
fn an_incoming_clone_holding_what_the_pool_lacks_is_refused() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &url)]);
    std::fs::write(source.join(LIB).join("draft.txt"), "theirs\n").unwrap();

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    refused(&out, RefusalKind::AdoptPoolDiffers);
    assert!(source.join(LIB).join("draft.txt").exists());
    assert!(source.join("projects/tools").exists());
}

#[test]
fn a_pool_clone_without_the_incoming_pin_is_refused_before_anything_moves() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[]);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &url)]);
    common::git_in(&source, &["clone", "--quiet", &url, LIB]);
    commit_in(&source.join(LIB), "only-here.txt", "x\n");
    add_member(&source, "tools", LIB, &url);

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    refused(&out, RefusalKind::AdoptPoolDiffers);
    assert!(source.join("projects/tools").exists());
    assert!(source.join(LIB).join("only-here.txt").exists());
    assert!(!dest.join("projects/tools").exists());
}

#[test]
fn a_pool_path_holding_another_repository_is_refused() {
    let tmp = common::tempdir().unwrap();
    let ours = origin(tmp.path(), "acme/lib");
    let theirs = origin(tmp.path(), "other/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &theirs)]);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &ours)]);

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    refused(&out, RefusalKind::AdoptPoolOccupied);
    assert!(source.join("projects/tools").exists());
}

#[test]
fn what_is_not_another_weaves_project_is_refused() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[]);
    rwv_ok(
        &source,
        &["workweave", "create", "--project", "tools", "seat"],
    );
    let seat_project = tmp.path().join(".workweaves/tools--seat/projects/tools");
    for named in [
        dest.join("projects/app"),
        source.join("projects/nothing"),
        source.join(LIB),
        seat_project,
    ] {
        let out = adopt(&dest, &[&named]);
        refused(&out, RefusalKind::AdoptSourceNotAProject);
    }
    assert!(source.join("projects/tools").exists());
}

#[test]
fn a_name_this_weave_has_is_refused() {
    let tmp = common::tempdir().unwrap();
    let source = weave(tmp.path(), "src", "app", &[]);
    let dest = weave(tmp.path(), "dest", "app", &[]);
    let out = adopt(&dest, &[&source.join("projects/app")]);
    refused(&out, RefusalKind::ProjectDirOccupied);
}

/// A run stopped partway leaves its plan, which refuses another adopt and
/// which `--continue` finishes from wherever the stop left things.
#[test]
fn a_stopped_adoption_is_finished_by_continue() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let other = origin(tmp.path(), "zeta/lib");
    let source = weave(
        tmp.path(),
        "src",
        "tools",
        &[(LIB, &url), ("zeta/lib", &other)],
    );
    let dest = weave(tmp.path(), "dest", "app", &[]);
    let blocked = dest.join("zeta");
    std::fs::write(&blocked, "in the way\n").unwrap();

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    std::fs::remove_file(&blocked).unwrap();
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert!(dest.join(LIB).exists());
    assert!(dest.join(".rwv-op").exists());

    let again = adopt(&dest, &[&source.join("projects/tools")]);
    refused(&again, RefusalKind::OpInProgress);

    rwv_ok(&dest, &["adopt", "--continue"]);
    assert!(dest.join("zeta/lib").exists());
    assert!(dest.join("projects/tools").exists());
    assert!(!dest.join(".rwv-op").exists());
    rwv_ok(&dest, &["status", "--project", "tools"]);

    let none = rwv_out(&dest, &["adopt", "--continue"]);
    refused(&none, RefusalKind::NoOpRecorded);
}

/// A run stopped partway is put back whole by `rwv abort`, typed in the weave
/// the projects came from: the clones and the project return, the workweave
/// answers from there again, and that weave presents the project again.
#[test]
fn a_stopped_adoption_is_put_back_by_abort() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let other = origin(tmp.path(), "zeta/lib");
    let source = weave(
        tmp.path(),
        "src",
        "tools",
        &[(LIB, &url), ("zeta/lib", &other)],
    );
    let dest = weave(tmp.path(), "dest", "app", &[]);
    rwv_ok(
        &source,
        &["workweave", "create", "--project", "tools", "seat"],
    );
    let blocked = dest.join("zeta");
    std::fs::write(&blocked, "in the way\n").unwrap();
    let out = adopt(&dest, &[&source.join("projects/tools")]);
    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert!(!source.join(LIB).exists());

    rwv_ok(&source, &["abort"]);
    std::fs::remove_file(&blocked).unwrap();
    assert!(source.join(LIB).join(".git").exists());
    assert!(source.join("zeta/lib").exists());
    assert!(!dest.join(LIB).exists());
    assert!(!dest.join(".rwv-op").exists());
    assert!(!source.join(common::OP_LEASE).exists());
    assert_eq!(
        std::fs::read_to_string(source.join(".rwv-active"))
            .unwrap()
            .trim(),
        "tools"
    );
    let seat = tmp.path().join(".workweaves/tools--seat");
    common::git_in(seat.join("projects/tools"), &["status", "--short"]);
    rwv_ok(&source, &["status"]);
    let doctor = rwv_out(&source, &["doctor"]);
    assert!(
        doctor.status.success(),
        "{}",
        common::cli::describe(&doctor)
    );
}

/// Where a clone cannot be renamed into this weave, as across filesystems, it
/// is copied, the copy read back against it, and only then removed: what it
/// held arrives as a rename would have brought it.
#[test]
fn a_clone_that_cannot_be_renamed_across_is_copied_and_verified() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[]);
    rwv_ok(
        &source,
        &["workweave", "create", "--project", "tools", "seat"],
    );
    let clone = source.join(LIB);
    std::fs::write(clone.join("draft.txt"), "mine\n").unwrap();
    common::git_in(&clone, &["branch", "only-here"]);

    let out = common::rwv()
        .args(["adopt"])
        .arg(source.join("projects/tools"))
        .current_dir(&dest)
        .env("RWV_TEST_WITHHOLD", "cross-filesystem-rename")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let moved = dest.join(LIB);
    assert_eq!(
        std::fs::read_to_string(moved.join("draft.txt")).unwrap(),
        "mine\n"
    );
    assert!(common::git_in(&moved, &["branch", "--list", "only-here"]).contains("only-here"));
    assert!(!clone.exists());
    let seat = tmp.path().join(".workweaves/tools--seat");
    for checkout in ["projects/tools", LIB] {
        common::git_in(seat.join(checkout), &["status", "--short"]);
    }
    rwv_ok(&dest, &["status", "--project", "tools"]);
}

/// This weave's clone serves the member, so a workweave whose checkout links to
/// the incoming one is refused: it would hang on the other weave. The route it
/// prints, landing and retiring the workweave, lets the adoption run.
#[test]
fn a_pool_member_a_workweave_links_to_is_refused() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &url)]);
    rwv_ok(
        &source,
        &["workweave", "create", "--project", "tools", "seat"],
    );

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    let stderr = refused(&out, RefusalKind::CloneTopology);
    assert!(source.join(LIB).exists());
    let route = stderr
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("rwv -C ") && line.ends_with(" land --retire"))
        .unwrap_or_else(|| panic!("no land --retire route:\n{stderr}"));
    let seat = route["rwv -C ".len()..route.len() - " land --retire".len()].trim_matches('\'');
    assert!(seat.ends_with("tools--seat"), "{route}");
    rwv_ok(Path::new(seat), &["land", "--retire"]);

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(source.join(LIB).exists());
    rwv_ok(&dest, &["status", "--project", "tools"]);
}

/// `--json` prints the one envelope its committed schema describes, naming
/// what moved, what this weave kept and the workweave re-pointed.
#[test]
fn adopt_json_names_each_project_member_and_workweave() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let other = origin(tmp.path(), "zeta/lib");
    let source = weave(tmp.path(), "src", "tools", &[("zeta/lib", &other)]);
    rwv_ok(
        &source,
        &["init", "extra", "--history", "linear", "--no-activate"],
    );
    add_member(&source, "extra", LIB, &url);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &url)]);
    rwv_ok(
        &source,
        &["workweave", "create", "--project", "tools", "seat"],
    );

    let out = common::rwv()
        .args(["adopt", "--json"])
        .arg(source.join("projects/tools"))
        .arg(source.join("projects/extra"))
        .current_dir(&dest)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let printed = String::from_utf8_lossy(&out.stdout);
    let doc: serde_json::Value = serde_json::from_str(&printed).expect("one JSON document");
    let (errors, _) =
        common::json_schema::conform(&doc, &common::json_schema::committed_schema("adopt"));
    assert!(errors.is_empty(), "{errors:?}\n{printed}");
    let projects: Vec<&str> = doc["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["project"].as_str().unwrap())
        .collect();
    assert_eq!(projects, ["tools", "extra"], "{printed}");
    let clone_of = |path: &str| {
        doc["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["path"] == path)
            .map(|m| m["clone"].clone())
    };
    assert_eq!(
        clone_of("zeta/lib"),
        Some(serde_json::json!("moved")),
        "{printed}"
    );
    assert_eq!(clone_of(LIB), Some(serde_json::json!("kept")), "{printed}");
    assert_eq!(doc["workweaves"].as_array().unwrap().len(), 1, "{printed}");
    assert!(doc.get("activated").is_none(), "{printed}");
}

/// The lines of `stderr` that run `rwv`, as printed between backticks.
fn printed_routes(stderr: &str) -> Vec<String> {
    stderr
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|quoted| quoted.starts_with("rwv "))
        .map(str::to_owned)
        .collect()
}

/// Run a printed `rwv ...` line in `dir`, split on spaces as a shell would
/// split it when no argument holds one.
fn run_printed(dir: &Path, line: &str) -> std::process::Output {
    let args: Vec<&str> = line.split(' ').skip(1).collect();
    common::rwv().args(&args).current_dir(dir).output().unwrap()
}

/// An incoming clone holding an edit this weave's clone lacks: letting the
/// edit go from the incoming clone, as the refusal offers, lets the adoption
/// run.
#[test]
fn an_incoming_edit_let_go_lets_the_adoption_run() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &url)]);
    let draft = source.join(LIB).join("draft.txt");
    std::fs::write(&draft, "theirs\n").unwrap();

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    let stderr = refused(&out, RefusalKind::AdoptPoolDiffers);
    assert!(stderr.contains("let it go from"), "{stderr}");
    std::fs::remove_file(&draft).unwrap();

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    rwv_ok(&dest, &["status", "--project", "tools"]);
}

/// The pool's clone lacking the incoming pin: bringing that commit into it,
/// as the refusal offers, lets the adoption run.
#[test]
fn the_incoming_pin_brought_into_the_pool_lets_the_adoption_run() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[]);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &url)]);
    common::git_in(&source, &["clone", "--quiet", &url, LIB]);
    commit_in(&source.join(LIB), "only-here.txt", "x\n");
    add_member(&source, "tools", LIB, &url);

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    let stderr = refused(&out, RefusalKind::AdoptPoolDiffers);
    assert!(stderr.contains("Bring that into"), "{stderr}");
    let incoming = source.join(LIB);
    common::git_in(
        dest.join(LIB),
        &[
            "fetch",
            "--quiet",
            &incoming.to_string_lossy(),
            "main:refs/remotes/incoming/main",
        ],
    );

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    rwv_ok(&dest, &["status", "--project", "tools"]);
}

/// A directory no project of this weave declares where the incoming project
/// puts a member: moved aside, as the refusal says, the incoming clone takes
/// its place.
#[test]
fn an_undeclared_occupant_moved_aside_lets_the_adoption_run() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[]);
    common::git_in(&dest, &["clone", "--quiet", &url, LIB]);

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    let stderr = refused(&out, RefusalKind::AdoptPoolOccupied);
    assert!(
        stderr.contains("no project of this weave declares it; move it aside"),
        "{stderr}"
    );
    std::fs::rename(dest.join(LIB), tmp.path().join("aside")).unwrap();

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(!source.join(LIB).exists());
    rwv_ok(&dest, &["status", "--project", "tools"]);
}

/// A copy across filesystems killed with both copies standing, one then
/// edited: `--continue` refuses the two as differing, and keeping one and
/// moving the other aside, then running the printed `--continue`, finishes.
#[test]
fn copies_that_differ_after_a_kill_are_settled_by_moving_one_aside() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[]);

    let mut cmd = common::rwv_std();
    cmd.arg("adopt")
        .arg(source.join("projects/tools"))
        .current_dir(&dest)
        .env("RWV_TEST_WITHHOLD", "cross-filesystem-rename");
    let held = common::pause::Paused::spawn(cmd, "adopt-copied", &tmp.path().join("pause"))
        .expect("the adoption reaches the copy");
    held.kill();
    assert!(source.join(LIB).exists() && dest.join(LIB).exists());
    std::fs::write(source.join(LIB).join("late.txt"), "late\n").unwrap();

    let out = rwv_out(&dest, &["adopt", "--continue"]);
    let stderr = refused(&out, RefusalKind::AdoptPoolOccupied);
    assert!(stderr.contains("stand and differ"), "{stderr}");
    let route = printed_routes(&stderr)
        .into_iter()
        .find(|line| line.ends_with("--continue"))
        .unwrap_or_else(|| panic!("no --continue route:\n{stderr}"));
    std::fs::rename(source.join(LIB), tmp.path().join("aside")).unwrap();

    let out = run_printed(&dest, &route);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(!dest.join(".rwv-op").exists());
    rwv_ok(&dest, &["status", "--project", "tools"]);
}

/// A lone clone named in place of a project: the refusal prints the
/// `member add --adopt` that registers it, and that line does.
#[test]
fn a_lone_clone_named_to_adopt_is_registered_by_the_printed_member_add() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let dest = weave(tmp.path(), "dest", "app", &[]);
    common::git_in(&dest, &["clone", "--quiet", &url, LIB]);

    let out = rwv_out(&dest, &["adopt", LIB]);
    let stderr = refused(&out, RefusalKind::AdoptSourceNotAProject);
    assert!(stderr.contains("`rwv clone <url>`"), "{stderr}");
    let route = printed_routes(&stderr)
        .into_iter()
        .find(|line| line.starts_with("rwv member add --adopt"))
        .unwrap_or_else(|| panic!("no member add route:\n{stderr}"));
    assert_eq!(route, format!("rwv member add --adopt {LIB}"));

    let out = run_printed(&dest, &route);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    let manifest = std::fs::read_to_string(dest.join("projects/app/rwv.toml")).unwrap();
    assert!(manifest.contains(LIB), "{manifest}");
}

/// A workweave of the incoming project removed by hand: its entry refuses
/// the adoption, the printed `workweave delete` in the other weave ends it,
/// and the adoption then runs.
#[test]
fn a_gone_workweave_deleted_by_the_printed_route_lets_the_adoption_run() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[]);
    rwv_ok(
        &source,
        &["workweave", "create", "--project", "tools", "seat"],
    );
    std::fs::remove_dir_all(tmp.path().join(".workweaves/tools--seat")).unwrap();

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    let stderr = refused(&out, RefusalKind::AdoptWorkweaveUnverified);
    let route = printed_routes(&stderr)
        .into_iter()
        .find(|line| line.contains(" workweave delete seat "))
        .unwrap_or_else(|| panic!("no workweave delete route:\n{stderr}"));
    let removed = run_printed(&dest, &route);
    assert!(
        removed.status.success(),
        "{}",
        common::cli::describe(&removed)
    );

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    rwv_ok(&dest, &["status", "--project", "tools"]);
}

/// A workweave whose marker is gone: the printed `doctor --fix` in the other
/// weave restores it from the index, and the adoption then runs.
#[test]
fn a_lost_workweave_marker_restored_by_the_printed_doctor_lets_the_adoption_run() {
    let tmp = common::tempdir().unwrap();
    let url = origin(tmp.path(), "acme/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &url)]);
    let dest = weave(tmp.path(), "dest", "app", &[]);
    rwv_ok(
        &source,
        &["workweave", "create", "--project", "tools", "seat"],
    );
    let seat = tmp.path().join(".workweaves/tools--seat");
    std::fs::remove_file(seat.join(".rwv-workweave")).unwrap();

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    let stderr = refused(&out, RefusalKind::AdoptWorkweaveUnverified);
    let route = printed_routes(&stderr)
        .into_iter()
        .find(|line| line.ends_with("doctor --fix"))
        .unwrap_or_else(|| panic!("no doctor --fix route:\n{stderr}"));
    let fixed = run_printed(&dest, &route);
    assert!(fixed.status.success(), "{}", common::cli::describe(&fixed));

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    assert!(
        out.status.success(),
        "{}\nthe doctor run:\n{}",
        common::cli::describe(&out),
        common::cli::describe(&fixed)
    );
    common::git_in(seat.join("projects/tools"), &["status", "--short"]);
}

/// Another repository at the path the incoming project puts a member: the
/// printed `member place` in the other weave gives the incoming member the
/// path its url places it at, and the adoption then runs.
#[test]
fn another_repository_at_the_path_is_settled_by_the_printed_member_place() {
    let tmp = common::tempdir().unwrap();
    let ours = origin(tmp.path(), "acme/lib");
    let theirs = origin(tmp.path(), "other/lib");
    let source = weave(tmp.path(), "src", "tools", &[(LIB, &theirs)]);
    let dest = weave(tmp.path(), "dest", "app", &[(LIB, &ours)]);

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    let stderr = refused(&out, RefusalKind::AdoptPoolOccupied);
    let route = printed_routes(&stderr)
        .into_iter()
        .find(|line| line.contains(" member place "))
        .unwrap_or_else(|| panic!("no member place route:\n{stderr}"));
    let placed = run_printed(&dest, &route);
    assert!(
        placed.status.success(),
        "{}",
        common::cli::describe(&placed)
    );

    let out = adopt(&dest, &[&source.join("projects/tools")]);
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    assert!(dest.join(LIB).join(".git").exists());
    rwv_ok(&dest, &["status", "--project", "tools"]);
    rwv_ok(&dest, &["status", "--project", "app"]);
}

/// No step of an adoption writes inside a checkout, so its `--continue` has no
/// cut-short write to abandon: the flag is refused as one adopt does not take.
#[test]
fn adopt_takes_no_abandon_interrupted() {
    let tmp = common::tempdir().unwrap();
    let out = rwv_out(
        tmp.path(),
        &["adopt", "--continue", "--abandon-interrupted"],
    );

    assert_eq!(
        out.status.code(),
        Some(2),
        "{}",
        common::cli::describe(&out)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--abandon-interrupted"),
        "{}",
        common::cli::describe(&out)
    );
}
