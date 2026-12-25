//! A checkout whose status cannot be read refuses with the cause of the failed
//! read. It is never called dirty, and no choice offered for dirty edits is
//! printed for it.

use std::path::{Path, PathBuf};

use crate::common;
use crate::common::unreadable::{corrupt_index, status_no_longer_reads, UNREAD_BY};
use crate::marked_bare_test::{weave_with_a_seat, Weave, MEMBER};

fn commit_in_seat(weave: &Weave) {
    let member = weave.seat.join(MEMBER);
    std::fs::write(member.join("feature.txt"), "feature\n").unwrap();
    common::git_in(&member, &["add", "."]);
    common::git_in(&member, &["commit", "-m", "feature"]);
}

fn tip(dir: &Path) -> String {
    common::git_in(dir, &["rev-parse", "HEAD"])
}

fn edit_readme(dir: &Path) {
    std::fs::write(dir.join("README.md"), EDITED).unwrap();
}

const EDITED: &str = "an edit nobody committed\n";

fn readme(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("README.md")).unwrap()
}

fn all_said(dir: &Path, args: &[&str]) -> (Option<i32>, String) {
    let out = common::rwv().args(args).current_dir(dir).output().unwrap();
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), said)
}

fn refusal(dir: &Path, args: &[&str]) -> String {
    let out = common::rwv().args(args).current_dir(dir).output().unwrap();
    assert!(!out.status.success(), "rwv {args:?} must refuse");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn assert_no_edits_judgement(said: &str) {
    for absent in ["edits dirty", "unreadable)", "add --all", "stash"] {
        assert!(!said.contains(absent), "`{absent}` in:\n{said}");
    }
}

#[test]
fn land_over_a_marked_bare_target_refuses_naming_the_state_and_moves_nothing() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    commit_in_seat(&weave);
    let before = tip(&weave.clone);
    common::git_in(&weave.clone, &["config", "core.bare", "true"]);

    let said = refusal(&weave.seat, &["land"]);

    assert!(
        common::names_path(&said, &weave.clone)
            && said.contains("is recorded as having none")
            && said.contains("rwv doctor --fix"),
        "{said}"
    );
    assert_no_edits_judgement(&said);

    common::rwv()
        .args(["doctor", "--fix"])
        .current_dir(&weave.seat)
        .assert()
        .success();
    assert_eq!(tip(&weave.clone), before);
    common::rwv()
        .args(["land"])
        .current_dir(&weave.seat)
        .assert()
        .success();
    assert_eq!(tip(&weave.clone), tip(&weave.seat.join(MEMBER)));
}

#[test]
fn land_over_a_target_whose_index_does_not_read_refuses_with_the_read_failure() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    commit_in_seat(&weave);
    let before = tip(&weave.clone);
    corrupt_index(&weave.clone);

    let said = refusal(&weave.seat, &["land"]);

    assert!(
        common::names_path(&said, &weave.clone) && said.contains("index"),
        "{said}"
    );
    assert_no_edits_judgement(&said);
    assert_eq!(tip(&weave.clone), before);
}

#[test]
fn land_from_a_source_whose_index_does_not_read_refuses_with_the_read_failure() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    commit_in_seat(&weave);
    let member = weave.seat.join(MEMBER);
    let before = tip(&weave.clone);
    corrupt_index(&member);

    let said = refusal(&weave.seat, &["land", "--retire"]);

    assert!(
        common::names_path(&said, &member) && said.contains("index"),
        "{said}"
    );
    assert_no_edits_judgement(&said);
    assert_eq!(tip(&weave.clone), before);
}

#[test]
fn land_retire_over_an_unlisted_checkout_that_does_not_read_refuses_with_the_read_failure() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    let stray = weave.seat.join("github/org/stray");
    std::fs::create_dir_all(&stray).unwrap();
    common::git_in(&stray, &["init", "-b", "main"]);
    corrupt_index(&stray);

    let said = refusal(&weave.seat, &["land", "--retire"]);

    assert!(
        common::names_path(&said, &stray) && said.contains("index"),
        "{said}"
    );
    assert_no_edits_judgement(&said);
    assert!(weave.seat.exists());
}

#[test]
fn status_names_why_a_member_does_not_read_and_offers_no_set_aside() {
    for (break_it, cause) in [
        (corrupt_index as fn(&Path), "index"),
        (status_no_longer_reads, UNREAD_BY),
    ] {
        let tmp = common::tempdir().unwrap();
        let weave = weave_with_a_seat(tmp.path());
        let member = weave.seat.join(MEMBER);
        edit_readme(&member);
        break_it(&member);

        let (code, said) = all_said(&weave.seat, &["status"]);

        assert_eq!(code, Some(3), "{said}");
        assert!(
            said.contains(&format!("rwv status: {MEMBER}: could not read"))
                && said.to_lowercase().contains(cause),
            "{said}"
        );
        assert_no_edits_judgement(&said);
        assert!(!said.contains("drift left in place"), "{said}");

        let out = common::rwv()
            .args(["status", "--json"])
            .current_dir(&weave.seat)
            .output()
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let unread = &doc["unread"][0];
        assert_eq!(
            (&unread["subject"], &unread["reading"]),
            (&MEMBER.into(), &"member-edits".into()),
            "{doc}"
        );
    }
}

#[test]
fn doctor_names_why_a_checkout_does_not_read_and_offers_no_set_aside() {
    for of_the_project in [false, true] {
        let tmp = common::tempdir().unwrap();
        let weave = weave_with_a_seat(tmp.path());
        let (at, label) = match of_the_project {
            false => (weave.seat.join(MEMBER), MEMBER),
            true => (weave.seat.join("projects/app"), "projects/app"),
        };
        status_no_longer_reads(&at);

        for args in [&["doctor"][..], &["doctor", "--fix"]] {
            let (code, said) = all_said(&weave.seat, args);
            assert_eq!(code, Some(1), "{args:?}: {said}");
            assert!(
                said.contains(&format!("{label}: what its checkout at"))
                    && said.contains("could not be read"),
                "{args:?}: {said}"
            );
            assert_no_edits_judgement(&said);
        }
    }
}

#[test]
fn doctor_fix_writes_nothing_in_a_project_repo_that_does_not_read() {
    for reads in [true, false] {
        let tmp = common::tempdir().unwrap();
        let weave = weave_with_a_seat(tmp.path());
        let project = weave.seat.join("projects/app");
        let files = || -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
            std::fs::read_dir(&project)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.is_file())
                .map(|path| (path.clone(), std::fs::read(path).unwrap()))
                .collect()
        };
        if !reads {
            status_no_longer_reads(&project);
        }
        let before = files();

        let (_, said) = all_said(&weave.seat, &["doctor", "--fix"]);

        if reads {
            assert!(files() != before, "nothing here to regenerate:\n{said}");
            continue;
        }
        assert!(
            said.contains("failed to regenerate integration content for `app`")
                && said.contains("failed to read project repo status"),
            "{said}"
        );
        assert!(files() == before, "a file was rewritten:\n{said}");
    }
}

#[test]
fn workweave_delete_over_a_member_that_does_not_read_refuses_whatever_it_discards() {
    for discard in [&[][..], &["--discard-uncommitted"]] {
        let tmp = common::tempdir().unwrap();
        let weave = weave_with_a_seat(tmp.path());
        let member = weave.seat.join(MEMBER);
        edit_readme(&member);
        status_no_longer_reads(&member);

        let said = refusal(
            &weave.primary,
            &[&["workweave", "delete", "seat"], discard].concat(),
        );

        assert!(
            common::names_path(&said, &member) && said.contains(UNREAD_BY),
            "{said}"
        );
        assert_no_edits_judgement(&said);
        assert!(!said.contains("--discard-uncommitted"), "{said}");
        assert_eq!(readme(&member), EDITED);
    }
}

#[test]
fn sync_reset_to_target_over_a_checkout_that_does_not_read_moves_nothing() {
    for of_the_project in [false, true] {
        let tmp = common::tempdir().unwrap();
        let weave = weave_with_a_seat(tmp.path());
        commit_in_seat(&weave);
        let (at, named) = match of_the_project {
            false => (weave.seat.join(MEMBER), MEMBER),
            true => (weave.seat.join("projects/app"), "projects/app"),
        };
        edit_readme(&at);
        status_no_longer_reads(&at);
        let before = tip(&at);

        let said = refusal(&weave.seat, &["sync", "--reset-to-target", named]);

        assert!(said.contains(UNREAD_BY), "{said}");
        assert_no_edits_judgement(&said);
        assert_eq!(tip(&at), before);
        assert_eq!(readme(&at), EDITED);
        assert!(!weave.seat.join(".rwv-op").exists(), "{said}");
    }
}

#[cfg(not(feature = "jj-engine"))]
#[test]
fn workweave_create_says_a_parent_checkout_did_not_read() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    status_no_longer_reads(&weave.clone);

    let (_, said) = all_said(&weave.primary, &["workweave", "create", "second"]);

    assert!(
        said.contains(&format!("{MEMBER} (what it holds could not be read")),
        "{said}"
    );
}

/// The jj engine makes no checkout from a clone whose index does not read.
#[cfg(feature = "jj-engine")]
#[test]
fn workweave_create_refuses_over_a_parent_checkout_that_does_not_read_and_leaves_nothing() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    let index = weave.clone.join(".git/index");
    let good = std::fs::read(&index).unwrap();
    edit_readme(&weave.clone);
    corrupt_index(&weave.clone);
    let stands = || {
        (
            tip(&weave.clone),
            common::git_in(&weave.clone, &["for-each-ref", "refs/heads"]),
            readme(&weave.clone),
            std::fs::read(&index).unwrap(),
        )
    };
    let before = stands();
    let listed = || all_said(&weave.primary, &["workweave", "list"]).1;
    let second = weave.seat.with_file_name("app--second");

    let said = refusal(&weave.primary, &["workweave", "create", "second"]);

    let clone = repoweave::path_spelling::printed_path(&weave.clone);
    assert!(
        common::says(&said, &format!("read the index of {}", clone.display())),
        "{said}"
    );
    assert_eq!(stands(), before, "{said}");
    assert!(!second.exists(), "{said}");
    assert!(!listed().contains("second"), "{}", listed());

    std::fs::write(&index, good).unwrap();
    let (code, said) = all_said(&weave.primary, &["workweave", "create", "second"]);
    assert_eq!(code, Some(0), "{said}");
    assert!(second.join(MEMBER).join("README.md").exists(), "{said}");
    assert!(listed().contains("second"), "{}", listed());
    assert_eq!(readme(&weave.clone), EDITED);
}

/// `rwv doctor --fix` refreshes only what a manifest lists, so a checkout no
/// manifest lists is offered the set-aside, which runs there.
#[test]
fn retire_offers_an_unlisted_checkouts_edits_beside_drift_a_choice_that_clears_them() {
    let tmp = common::tempdir().unwrap();
    let weave = weave_with_a_seat(tmp.path());
    let stray = weave.seat.join("github/org/stray");
    std::fs::create_dir_all(&stray).unwrap();
    common::git_in(&stray, &["init", "-b", "main"]);
    for (moved, message) in [("old\n", "first"), ("new\n", "second")] {
        std::fs::write(stray.join("moved.txt"), moved).unwrap();
        std::fs::write(stray.join("README.md"), "stray\n").unwrap();
        common::git_in(&stray, &["add", "."]);
        common::git_in(&stray, &["commit", "-m", message]);
    }
    let second = tip(&stray);
    common::git_in(&stray, &["reset", "--hard", "HEAD~1"]);
    common::git_in(&stray, &["update-ref", "refs/heads/main", &second]);
    edit_readme(&stray);

    let said = refusal(&weave.seat, &["land", "--retire"]);

    assert!(
        said.contains("github/org/stray: edits drift left in place"),
        "{said}"
    );
    assert!(
        said.contains("README.md") && !said.contains("moved.txt"),
        "{said}"
    );
    assert!(
        said.contains("stash push") && !said.contains("rwv doctor --fix"),
        "{said}"
    );
    assert_eq!(readme(&stray), EDITED);
}
