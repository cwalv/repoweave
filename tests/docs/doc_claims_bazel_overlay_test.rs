//! The rwv claims of `docs/how-to/build-non-bazel-repos-with-bazel.md`, on the
//! filesystem shape that recipe and a Bazel build leave, built without Bazel:
//! the committed overlay link `_` into the member, the surfaced `MODULE.bazel`
//! and `.bazelrc`, and in a workweave that has built, a real `MODULE.bazel.lock`
//! and the `.bazel-*` convenience links into an output tree outside the weave
//! holding read-only files and a read-only directory.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::common;

const MEMBER: &str = "github/example/zlib";
const MEMBER_URL: &str = "https://github.com/example/zlib.git";
const LINK_TEXT: &str = "../../../../github/example/zlib";
const MEMBER_FILES: [&str; 3] = ["zlib.h", "zconf.h", "adler32.c"];
const FIXED_LINKS: [&str; 3] = [".bazel-bin", ".bazel-out", ".bazel-testlogs"];

struct Weave {
    tmp: tempfile::TempDir,
    primary: PathBuf,
}

impl Weave {
    fn seat(&self) -> PathBuf {
        self.tmp.path().join(".workweaves").join("edge--seat")
    }

    fn output_base(&self) -> PathBuf {
        self.tmp.path().join("bazel-output-base")
    }
}

fn rwv_ok(args: &[&str], dir: &Path) -> std::process::Output {
    let out = common::cli::run(args, dir);
    assert!(
        out.status.success(),
        "rwv {args:?}: {}",
        common::cli::describe(&out)
    );
    out
}

fn the_recipe() -> Weave {
    let tmp = common::tempdir().unwrap();
    let primary = tmp.path().join("primary");
    let member = primary.join(MEMBER);
    std::fs::create_dir_all(&member).unwrap();
    common::git_in(&member, &["init", "-q", "-b", "main"]);
    for file in MEMBER_FILES {
        std::fs::write(member.join(file), format!("{file}\n")).unwrap();
    }
    common::git_in(&member, &["add", "."]);
    common::git_in(&member, &["commit", "-q", "-m", "zlib"]);
    let sha = common::git_in(&member, &["rev-parse", "HEAD"]);

    let project = primary.join("projects/edge");
    let overlay = project.join("overlays/zlib");
    std::fs::create_dir_all(&overlay).unwrap();
    common::git_in(&project, &["init", "-q", "-b", "main"]);
    common::set_up_lock_driver(&project);
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories.\"{MEMBER}\"]\ntype = \"git\"\nurl = \"{MEMBER_URL}\"\n\
             branch = \"main\"\nrole = \"owned\"\n"
        ),
    )
    .unwrap();
    common::fixture_lock(&project, &[(MEMBER, MEMBER_URL, &sha)]);
    std::fs::write(
        project.join("MODULE.bazel"),
        "module(name = \"edge\", version = \"0.0.0\")\n",
    )
    .unwrap();
    std::fs::write(
        project.join(".bazelrc"),
        "common --symlink_prefix=.bazel-\n",
    )
    .unwrap();
    std::fs::write(overlay.join("MODULE.bazel"), "module(name = \"zlib\")\n").unwrap();
    std::fs::write(overlay.join("BUILD.bazel"), "cc_library(name = \"zlib\")\n").unwrap();
    std::os::unix::fs::symlink(LINK_TEXT, overlay.join("_")).unwrap();
    common::git_in(&project, &["add", "."]);
    common::git_in(&project, &["commit", "-q", "-m", "Bazel overlays"]);
    common::record_trunk(&project);
    std::fs::write(primary.join(".rwv-active"), "edge\n").unwrap();

    rwv_ok(
        &["integration", "set-enabled", "static-files", "true"],
        &primary,
    );
    rwv_ok(
        &[
            "integration",
            "set",
            "static-files",
            "files",
            r#"["MODULE.bazel", ".bazelrc"]"#,
        ],
        &primary,
    );
    std::fs::create_dir_all(tmp.path().join(".workweaves")).unwrap();
    Weave { tmp, primary }
}

fn create_seat(weave: &Weave) {
    rwv_ok(
        &["workweave", "create", "--project", "edge", "seat"],
        &weave.primary,
    );
    assert!(weave
        .seat()
        .join("projects/edge/overlays/zlib/_/zlib.h")
        .is_file());
}

/// Work in the seat's member, committed and locked: what the landing carries.
fn seat_work(weave: &Weave) -> String {
    let member = weave.seat().join(MEMBER);
    std::fs::write(member.join("adler32.c"), "adler32.c, edited\n").unwrap();
    common::git_in(&member, &["commit", "-q", "-am", "edit"]);
    let sha = common::git_in(&member, &["rev-parse", "HEAD"]);
    let project = weave.seat().join("projects/edge");
    common::fixture_lock(&project, &[(MEMBER, MEMBER_URL, &sha)]);
    common::git_in(&project, &["add", "rwv.lock"]);
    common::git_in(&project, &["commit", "-q", "-m", "lock"]);
    sha
}

/// What a build leaves at the seat's root: a real lockfile, and absolute
/// convenience links into an output tree outside the weave, the execroot link
/// named after the seat's directory.
fn bazel_build_residue(weave: &Weave) -> Vec<String> {
    let execroot = weave.output_base().join("execroot/_main");
    let outputs = execroot.join("bazel-out/k8-fastbuild");
    for dir in ["bin", "testlogs/zlib_test"] {
        std::fs::create_dir_all(outputs.join(dir)).unwrap();
    }
    for file in ["bin/libzlib.a", "testlogs/zlib_test/test.log"] {
        std::fs::write(outputs.join(file), file).unwrap();
        std::fs::set_permissions(outputs.join(file), std::fs::Permissions::from_mode(0o444))
            .unwrap();
    }
    std::fs::set_permissions(outputs.join("bin"), std::fs::Permissions::from_mode(0o555)).unwrap();
    std::fs::write(weave.seat().join("MODULE.bazel.lock"), "{}\n").unwrap();
    let execroot_link = ".bazel-edge--seat".to_owned();
    for (name, target) in [
        (".bazel-bin", outputs.join("bin")),
        (".bazel-out", execroot.join("bazel-out")),
        (".bazel-testlogs", outputs.join("testlogs")),
        (execroot_link.as_str(), execroot.clone()),
    ] {
        std::os::unix::fs::symlink(&target, weave.seat().join(name)).unwrap();
    }
    let mut entries: Vec<String> = FIXED_LINKS.iter().map(|s| s.to_string()).collect();
    entries.push(execroot_link);
    entries.push("MODULE.bazel.lock".to_owned());
    entries
}

fn assert_nothing_followed(weave: &Weave) {
    let outputs = weave
        .output_base()
        .join("execroot/_main/bazel-out/k8-fastbuild");
    let bin = outputs.join("bin");
    for file in ["bin/libzlib.a", "testlogs/zlib_test/test.log"] {
        assert_eq!(
            std::fs::read_to_string(outputs.join(file)).ok().as_deref(),
            Some(file),
            "the output tree behind a convenience link must survive the workweave's removal"
        );
    }
    assert_eq!(
        std::fs::metadata(&bin).unwrap().permissions().mode() & 0o777,
        0o555,
        "removing the workweave must not touch the modes of what its links reach"
    );
    let member = weave.primary.join(MEMBER);
    for file in MEMBER_FILES {
        assert!(
            member.join(file).is_file(),
            "{file} gone from the primary's member"
        );
    }
    assert_eq!(common::git_in(&member, &["status", "--porcelain"]), "");
    assert_eq!(
        std::fs::read_link(weave.primary.join("projects/edge/overlays/zlib/_")).unwrap(),
        Path::new(LINK_TEXT)
    );
}

fn restore_writable(weave: &Weave) {
    let outputs = weave
        .output_base()
        .join("execroot/_main/bazel-out/k8-fastbuild");
    let _ = std::fs::set_permissions(outputs.join("bin"), std::fs::Permissions::from_mode(0o755));
}

#[test]
fn a_retire_refuses_the_build_residue_and_its_discard_removes_links_not_what_they_reach() {
    let weave = the_recipe();
    create_seat(&weave);
    let landed = seat_work(&weave);
    let residue = bazel_build_residue(&weave);

    let refused = common::cli::run(&["land", "--retire"], &weave.seat());
    let stderr = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(
        !refused.status.success(),
        "{}",
        common::cli::describe(&refused)
    );
    assert!(stderr.contains("unrecognized-root-entries"), "{stderr}");
    let listed = format!("holds {} entries at its root", residue.len());
    assert!(stderr.contains(&listed), "expected `{listed}`:\n{stderr}");
    for entry in &residue {
        assert!(
            stderr.contains(entry.as_str()),
            "{entry} not named:\n{stderr}"
        );
    }
    assert!(
        stderr.contains("rwv land --continue --discard-unrecognized"),
        "{stderr}"
    );
    assert_eq!(
        common::git_in(weave.primary.join(MEMBER), &["rev-parse", "HEAD"]),
        landed,
        "the landing is done before the retire refuses"
    );
    assert!(weave.seat().join("MODULE.bazel.lock").is_file());
    assert!(weave.seat().join(MEMBER).join("zlib.h").is_file());

    rwv_ok(
        &["land", "--continue", "--discard-unrecognized"],
        &weave.seat(),
    );
    assert!(!weave.seat().exists(), "the workweave must be gone");
    assert_nothing_followed(&weave);
    restore_writable(&weave);
}

#[test]
fn set_disposable_covers_exact_names_and_the_execroot_link_still_refuses() {
    let weave = the_recipe();
    let mut declared = vec!["workweave", "set-disposable", "MODULE.bazel.lock"];
    declared.extend(FIXED_LINKS);
    rwv_ok(&declared, &weave.primary);
    create_seat(&weave);
    seat_work(&weave);
    bazel_build_residue(&weave);

    let refused = common::cli::run(&["land", "--retire"], &weave.seat());
    let stderr = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(
        !refused.status.success(),
        "{}",
        common::cli::describe(&refused)
    );
    assert!(
        stderr.contains(
            "holds 1 entry at its root that nothing declares disposable: .bazel-edge--seat."
        ),
        "{stderr}"
    );

    std::fs::remove_file(weave.seat().join(".bazel-edge--seat")).unwrap();
    rwv_ok(&["land", "--continue"], &weave.seat());
    assert!(!weave.seat().exists(), "the workweave must be gone");
    assert_nothing_followed(&weave);
    restore_writable(&weave);
}

#[test]
fn status_and_doctor_say_nothing_about_the_overlay_link_or_the_surfaced_files() {
    let weave = the_recipe();
    rwv_ok(&["branch", "set-history", "linear"], &weave.primary);
    for surfaced in ["MODULE.bazel", ".bazelrc"] {
        assert_eq!(
            std::fs::read_link(weave.primary.join(surfaced)).unwrap(),
            Path::new("projects/edge").join(surfaced)
        );
    }
    create_seat(&weave);
    for root in [weave.primary.clone(), weave.seat()] {
        assert_eq!(
            common::doctor_findings(&root),
            Vec::<String>::new(),
            "{}",
            root.display()
        );
        let status = rwv_ok(&["status"], &root);
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&status.stdout),
            String::from_utf8_lossy(&status.stderr)
        );
        for word in ["overlays", "MODULE.bazel", ".bazelrc"] {
            assert!(
                !said.contains(word),
                "status names {word} at {}:\n{said}",
                root.display()
            );
        }
    }
}
