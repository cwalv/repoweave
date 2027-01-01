//! Whatever keeps `rwv doctor --migrate` from a place, somebody can write in every
//! workspace: rwv 0.28.4 as before, or this release; and what the run prints, done,
//! takes it through. Each case breaks one step, reads what is printed, does it, and
//! migrates.
//!
//! Where `RWV_0_28_4` names that release's binary, it is typed in what was left to it;
//! elsewhere the shape of its state stands for it.

use super::migrate_arms_test::{
    branch_of, changed_package_lock, is_let_in_again, migrate, old_ref, project_of, rwv_at, said,
    shuts_out, succeeded, weave, with_gita, Weave,
};
use crate::common;
#[cfg(unix)]
use sha2::Digest;
use std::path::{Path, PathBuf};

const OF_0_28_4: &str = "{\"generated\": {}, \"surfaced-links\": []}";

fn record_in(workspace: &Path) -> PathBuf {
    project_of(workspace).join(".rwv-owned-digests")
}

fn everywhere(w: &Weave) -> [&PathBuf; 3] {
    [&w.root, &w.seat, &w.nested]
}

/// The weave as 0.28.4 leaves it.
fn of_0_28_4() -> Weave {
    let w = weave();
    for workspace in everywhere(&w) {
        is_let_in_again(workspace);
        std::fs::write(record_in(workspace), OF_0_28_4).unwrap();
    }
    w
}

fn is_left_to_0_28_4(workspace: &Path) -> bool {
    !workspace.join(common::SHUT_OUT).exists()
        && std::fs::read_to_string(record_in(workspace)).is_ok_and(|text| text == OF_0_28_4)
}

/// How verbs of 0.28.4 that read what `--migrate` writes end in `workspace`, where its
/// binary is at hand.
fn ends_of_0_28_4(workspace: &Path) -> Vec<Option<i32>> {
    let Some(binary) = std::env::var_os("RWV_0_28_4") else {
        return Vec::new();
    };
    let ours = common::rwv();
    let env: Vec<_> = ours
        .get_envs()
        .filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())))
        .collect();
    let typed = [&["lock", "--commit"][..], &["materialize"], &["fetch"]];
    let ends = typed.map(|args| {
        let mut old = std::process::Command::new(&binary);
        old.env_clear().envs(env.clone()).args(args);
        old.current_dir(workspace).output().unwrap().status.code()
    });
    ends.to_vec()
}

const PROMISE: &str = "Nothing was changed for rwv 0.28.4, which goes on working in this weave";

/// What `migrates` prints, which changes nothing for 0.28.4 in any workspace and says so last.
fn held_back(w: &Weave, migrates: impl FnOnce() -> String) -> String {
    let ends = || everywhere(w).map(|at| ends_of_0_28_4(at));
    let _settled = ends();
    let before = ends();
    for workspace in everywhere(w) {
        std::fs::write(record_in(workspace), OF_0_28_4).unwrap();
    }
    let text = migrates();
    assert!(text.trim_end().lines().last().unwrap().starts_with(PROMISE));
    for workspace in everywhere(w) {
        assert!(is_left_to_0_28_4(workspace), "{text}");
    }
    assert_eq!(ends(), before, "{text}");
    text
}

/// In each of `workspaces` a writing verb of this release works.
fn goes_on_with_this_release(workspaces: &[&PathBuf], text: &str) {
    assert!(!text.contains(PROMISE), "{text}");
    for workspace in workspaces {
        succeeded(rwv_at(workspace, &["fetch"]));
    }
}

fn withheld(w: &Weave) -> String {
    let out = migrate(&w.root);
    let text = said(&out);
    assert_eq!(out.status.code(), Some(1), "{text}");
    assert!(
        text.contains("Type it again once they are settled"),
        "{text}"
    );
    text
}

fn goes_through(w: &Weave) {
    succeeded(migrate(&w.root));
    for workspace in everywhere(w) {
        assert!(shuts_out(workspace) && !is_left_to_0_28_4(workspace));
    }
    let again = said(&succeeded(migrate(&w.root)));
    assert!(again.contains("nothing from an earlier release"), "{again}");
}

fn names(text: &str, place: &Path, says: &str) {
    assert!(
        common::names_path(text, place) && text.contains(says),
        "{says}: {text}"
    );
}

fn printed(text: &str, holds: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| line.contains(holds));
    line.unwrap_or_else(|| panic!("no line with {holds}: {text}"))
        .to_owned()
}

fn run_printed(w: &Weave, text: &str, holds: &str) {
    succeeded(common::run_advised(&printed(text, holds), &w.root));
}

#[test]
fn a_table_that_goes_waits_for_an_open_git_operation_and_gits_own_line_ends_it() {
    let w = of_0_28_4();
    with_gita(&w, "[integrations.gita]\nenabled = false\n", "");
    common::git_in(&w.project, &["checkout", "-qb", "side"]);
    common::git_in(&w.project, &["commit", "-q", "--allow-empty", "-m", "side"]);
    common::git_in(&w.project, &["checkout", "-q", "main"]);
    common::git_in(
        &w.project,
        &["merge", "-q", "--no-ff", "--no-commit", "side"],
    );

    let text = held_back(&w, || withheld(&w));
    names(&text, &w.project.join("rwv.toml"), "a merge is in progress");
    assert_eq!(
        text.matches("[withheld] gita-integration").count(),
        1,
        "{text}"
    );
    run_printed(&w, &text, "merge --abort");
    goes_through(&w);
}

#[test]
fn a_key_with_both_spellings_is_named_with_what_to_keep_and_where() {
    let w = of_0_28_4();
    let file = w.project.join("rwv.toml");
    let held = std::fs::read_to_string(&file).unwrap();
    let member = "[repositories.\"local/owner/lib\"]\ntype = \"git\"\nurl = \"file:///nowhere\"\n\
                  branch = \"main\"\nrole = \"owned\"\n";
    let commits = |text: String| {
        std::fs::write(&file, text).unwrap();
        common::git_in(&w.project, &["commit", "-qam", "the manifest"]);
    };
    commits(format!("{held}\n{member}version = \"main\"\n"));

    let text = held_back(&w, || withheld(&w));
    names(
        &text,
        &file,
        "keep the one you mean, in the file and in its last commit",
    );
    commits(format!("{held}\n{member}"));
    goes_through(&w);
}

#[test]
fn every_manifest_that_does_not_read_is_named_in_one_run_and_no_workspace_is_changed() {
    let w = of_0_28_4();
    let files = [&w.root, &w.nested].map(|at| project_of(at).join("rwv.toml"));
    let held = files.each_ref().map(|file| std::fs::read(file).unwrap());
    for file in &files {
        std::fs::write(file, "[repositories\n").unwrap();
    }

    let text = held_back(&w, || withheld(&w));
    for file in &files {
        names(&text, file, "put that right, then rwv doctor --migrate");
    }
    let of_the_workweave = format!("move the folder {} out of", w.nested.display());
    assert_eq!(text.matches(&of_the_workweave).count(), 1, "{text}");
    for (file, held) in files.iter().zip(&held) {
        std::fs::write(file, held).unwrap();
    }
    goes_through(&w);
}

#[test]
fn a_workweave_moved_away_holds_nobody_back_and_is_migrated_once_it_is_back() {
    let w = of_0_28_4();
    let file = project_of(&w.nested).join("rwv.toml");
    let held = std::fs::read(&file).unwrap();
    std::fs::write(&file, "[repositories\n").unwrap();
    held_back(&w, || withheld(&w));

    let away = w.root.with_file_name("away");
    std::fs::rename(&w.nested, &away).unwrap();
    let text = said(&succeeded(migrate(&w.root)));
    names(&text, &w.nested, "[left]");
    goes_on_with_this_release(&[&w.root, &w.seat], &text);

    std::fs::rename(&away, &w.nested).unwrap();
    let refused = said(&rwv_at(&w.nested, &["fetch"]));
    assert!(refused.contains("rwv doctor --migrate"), "{refused}");
    std::fs::write(&file, held).unwrap();
    goes_through(&w);
}

/// The seat's marker as a release that wrote no name left it, in no index.
fn unname(w: &Weave) {
    let marker = w.seat.join(".rwv-workweave");
    let without = |path: &Path, drops: &dyn Fn(&mut serde_json::Value)| {
        let text = std::fs::read_to_string(path).unwrap();
        let mut held: serde_json::Value = serde_json::from_str(&text).unwrap();
        drops(&mut held);
        std::fs::write(path, held.to_string()).unwrap();
    };
    without(&marker, &|held| {
        held.as_object_mut().unwrap().remove("name").unwrap();
    });
    without(&w.project.join(".git/rwv-workweave-index"), &|held| {
        held["workweaves"]
            .as_object_mut()
            .unwrap()
            .remove("w")
            .unwrap();
    });
}

#[test]
fn a_workweave_no_index_names_is_adopted_by_the_printed_line_and_its_record_begins_anew() {
    let w = of_0_28_4();
    unname(&w);

    let text = withheld(&w);
    names(&text, &record_in(&w.seat), "begun anew");
    assert_eq!(text.matches("counts as yours").count(), 1, "{text}");
    goes_on_with_this_release(&[&w.root, &w.nested], &text);
    let adopts = printed(&text, "rwv workweave create <name>").replace("<name>", "w");
    succeeded(common::run_advised(&adopts, &w.root));
    goes_through(&w);
    goes_on_with_this_release(&[&w.seat], "");
}

#[test]
fn a_nameless_workweave_that_lacks_a_member_is_left_out_once_it_is_moved_away() {
    let w = of_0_28_4();
    changed_package_lock(&w);
    unname(&w);
    let text = withheld(&w);
    names(&text, &w.seat, "or move the folder");
    std::fs::rename(&w.seat, w.root.with_file_name("away")).unwrap();
    succeeded(migrate(&w.root));
}

#[test]
fn a_ref_that_cannot_be_kept_is_named_and_stops_no_command() {
    let w = of_0_28_4();
    old_ref(&w, "refs/rwv/pre-abort/x");
    common::git_in(&w.project, &["update-ref", "refs/rwv/backup", "HEAD"]);

    let text = withheld(&w);
    names(&text, &w.project, "[withheld] starting-state-refs");
    goes_on_with_this_release(&everywhere(&w), &text);
    common::git_in(&w.project, &["update-ref", "-d", "refs/rwv/backup"]);
    goes_through(&w);
}

/// A seat whose branch has no record, while the one it would land into lands into it.
#[test]
fn a_branch_whose_record_is_not_written_is_recorded_by_a_printed_line() {
    let w = of_0_28_4();
    let (main, seat) = (branch_of(&w.root), branch_of(&w.seat));
    let of_seat = common::git_in(&w.project, &["show", &format!("rwv-records:{seat}")]);
    let onto_the_seat = of_seat.replace(&main, &seat);
    common::records::edit_by_hand(
        &w.project,
        &[(&common::records::path(&main), &onto_the_seat)],
        &[&common::records::path(&seat)],
        "a cycle but for one record",
    );

    let text = withheld(&w);
    names(&text, &project_of(&w.seat), "a target cycle");
    goes_on_with_this_release(&everywhere(&w), &text);
    run_printed(&w, &text, &format!("set-mode {seat} declared"));
    goes_through(&w);
}

#[test]
fn a_driver_that_something_else_outranks_is_named_and_stops_no_other_command() {
    let w = of_0_28_4();
    let outranks = w.project.join(".git/info/attributes");
    std::fs::write(&outranks, "rwv.lock merge=rwv-ours\n").unwrap();

    let text = withheld(&w);
    names(&text, &w.project, "remove that assignment");
    goes_on_with_this_release(&everywhere(&w), &text);
    std::fs::remove_file(&outranks).unwrap();
    goes_through(&w);
}

#[cfg(unix)]
mod closed {
    use super::*;
    use crate::nested_clone_removal_test::set_mode;

    /// Close `folder`, migrate, open it again.
    fn withheld_while_closed(w: &Weave, folder: &Path) -> String {
        set_mode(folder, 0o555);
        let text = said(&migrate(&w.root));
        set_mode(folder, 0o755);
        names(&text, folder, "put that right, then rwv doctor --migrate");
        text
    }

    #[test]
    fn a_manifest_that_cannot_be_written_leaves_the_weave_to_0_28_4() {
        let w = of_0_28_4();
        with_gita(&w, "[integrations.gita]\nenabled = false\n", "");
        let text = held_back(&w, || withheld_while_closed(&w, &w.project));
        assert!(!text.contains("move the folder"), "{text}");
        goes_through(&w);
    }

    #[test]
    fn one_record_that_cannot_be_written_leaves_each_workspace_to_one_of_the_two() {
        let w = of_0_28_4();
        let before = ends_of_0_28_4(&w.seat);
        std::fs::write(record_in(&w.seat), OF_0_28_4).unwrap();
        let text = withheld_while_closed(&w, &project_of(&w.seat));
        names(&text, &record_in(&w.seat), "move the folder");
        assert!(is_left_to_0_28_4(&w.seat), "{text}");
        assert_eq!(ends_of_0_28_4(&w.seat), before, "{text}");
        goes_on_with_this_release(&[&w.root, &w.nested], &text);
        let refused = said(&rwv_at(&w.seat, &["fetch"]));
        assert!(refused.contains("rwv doctor --migrate"), "{refused}");
        goes_through(&w);
    }

    #[test]
    fn a_workspace_that_cannot_be_shut_is_named_and_the_others_are_shut() {
        let w = of_0_28_4();
        let text = withheld_while_closed(&w, &w.seat);
        names(&text, &w.seat, "can still write in");
        assert!(shuts_out(&w.root) && shuts_out(&w.nested), "{text}");
        assert!(!shuts_out(&w.seat), "{text}");
        goes_on_with_this_release(&everywhere(&w), &text);
        goes_through(&w);
    }
}

/// A seat whose record begins anew, with a file that 0.28.4 generated and wrote down,
/// and that no commit has: as it generated it, or edited since.
#[cfg(unix)]
fn with_a_record_begun_anew(is_edited: bool) -> (Weave, PathBuf) {
    let w = weave();
    changed_package_lock(&w);
    common::git_in(&w.project, &["checkout", "-q", "--", "package-lock.json"]);
    succeeded(rwv_at(&w.seat, &["sync"]));
    succeeded(rwv_at(&w.seat, &["update"]));
    let generated = project_of(&w.seat).join("package-lock.json");
    std::fs::write(&generated, "{\"by\": \"0.28.4\"}\n").unwrap();
    let digest: String = sha2::Sha256::digest(std::fs::read(&generated).unwrap())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    std::fs::write(
        record_in(&w.seat),
        format!(
            "{{\"generated\": {{\"package-lock.json\": \"sha256:{digest}\"}}, \
              \"surfaced-links\": []}}"
        ),
    )
    .unwrap();
    if is_edited {
        std::fs::write(&generated, "{\"by\": \"me\"}\n").unwrap();
    }
    unname(&w);
    let text = withheld(&w);
    names(&text, &w.seat, "begun anew");
    let adopts = printed(&text, "rwv workweave create <name>").replace("<name>", "w");
    succeeded(common::run_advised(&adopts, &w.root));
    succeeded(migrate(&w.root));
    (w, generated)
}

#[cfg(unix)]
#[test]
fn after_a_record_began_anew_an_edit_is_kept_and_named_and_what_nobody_edited_stops_no_command() {
    for is_edited in [false, true] {
        let (w, generated) = with_a_record_begun_anew(is_edited);
        let stands = std::fs::read(&generated).unwrap();
        for args in [
            &["branch", "create", "side"][..],
            &["switch", "side"],
            &["member", "set-role", "github/acme/page", "fork"],
        ] {
            let told = said(&succeeded(rwv_at(&w.seat, args)));
            assert!(!told.contains("begun anew"), "told once: {told}");
            assert_eq!(std::fs::read(&generated).unwrap(), stands, "{told}");
        }

        let bin = w.root.with_file_name("bin");
        std::fs::create_dir(&bin).unwrap();
        common::write_executable(
            &bin.join("npm"),
            "#!/bin/sh\necho made > package-lock.json\n",
        );
        let found = std::env::join_paths(
            std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        );
        let out = common::rwv()
            .arg("materialize")
            .current_dir(&w.seat)
            .env("PATH", found.unwrap())
            .output()
            .unwrap();
        let told = said(&succeeded(out));
        assert_eq!(std::fs::read(&generated).unwrap(), b"made\n");
        assert_eq!(told.contains("package-lock.json"), is_edited, "{told}");
        if is_edited {
            run_printed(&w, &told, "rwv restore-point restore");
            assert_eq!(std::fs::read(&generated).unwrap(), stands);
        }

        let out = rwv_at(&w.root, &["workweave", "delete", "w"]);
        let told = said(&out);
        let only_the_branch_stays = Some(3);
        assert_eq!(out.status.code(), only_the_branch_stays, "{told}");
        assert!(!w.seat.exists(), "{told}");
        assert_eq!(told.contains("this brings it back"), is_edited, "{told}");
    }
}
