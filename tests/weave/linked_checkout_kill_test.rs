//! A create or remove of a workweave's checkout killed mid-write, an edit
//! the operator makes there before anything recovers it, then
//! `rwv doctor --fix`: the edit survives, in the checkout or in a reported
//! restore point, and a checkout whose HEAD moved after the kill is left for the
//! operator.

#![cfg(feature = "test-pause")]

use std::path::{Path, PathBuf};

use crate::common;
use common::pause::Paused;

fn init_repo(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    common::git_in(path, &["init", "--initial-branch=main"]);
    common::git_in(path, &["config", "user.email", "test@test.com"]);
    common::git_in(path, &["config", "user.name", "Test"]);
    std::fs::write(path.join("README"), "init\n").unwrap();
    std::fs::write(path.join("NOTES"), "notes\n").unwrap();
    common::git_in(path, &["add", "."]);
    common::git_in(path, &["commit", "-m", "initial"]);
}

fn weave(tmp: &Path) -> PathBuf {
    weave_of(tmp, "owned")
}

fn weave_of(tmp: &Path, role: &str) -> PathBuf {
    let ws = tmp.join("ws");
    let repo = ws.join("github/org/repo");
    init_repo(&repo);
    common::LineEndings::Verbatim.pin(&repo);
    let project = ws.join("projects/web-app");
    init_repo(&project);
    std::fs::write(
        project.join("rwv.toml"),
        format!(
            "[repositories.\"github/org/repo\"]\ntype = \"git\"\nurl = \"file://{}\"\n\
             branch = \"main\"\nrole = \"{role}\"\n",
            common::url_path(&repo)
        ),
    )
    .unwrap();
    common::git_in(&project, &["add", "rwv.toml"]);
    common::git_in(&project, &["commit", "-m", "add manifest"]);
    common::record_trunk(&project);
    std::fs::create_dir_all(tmp.join(".workweaves")).unwrap();
    ws
}

/// The checkout a standing create or remove marker names, in either store.
fn marked_checkout(ws: &Path) -> PathBuf {
    for store in [ws.join("github/org/repo"), ws.join("projects/web-app")] {
        let Ok(keys) = std::fs::read_dir(store.join(".git/rwv-linked")) else {
            continue;
        };
        for key in keys {
            let marker = key.unwrap().path().join("rwv-marker");
            if let Ok(text) = std::fs::read_to_string(&marker) {
                let json: serde_json::Value = serde_json::from_str(&text).unwrap();
                let intent = json["intent"].as_object().unwrap();
                let (_, body) = intent.iter().next().unwrap();
                return PathBuf::from(body["dir"].as_str().unwrap());
            }
        }
    }
    panic!("no create or remove marker stands under {}", ws.display());
}

fn no_marker_stands(ws: &Path) -> bool {
    [ws.join("github/org/repo"), ws.join("projects/web-app")]
        .iter()
        .all(|store| {
            std::fs::read_dir(store.join(".git/rwv-linked"))
                .map(|keys| {
                    keys.into_iter()
                        .all(|k| !k.unwrap().path().join("rwv-marker").exists())
                })
                .unwrap_or(true)
        })
}

/// What `file` holds in each restore point `store` keeps.
fn backed_up(store: &Path, file: &str) -> Vec<String> {
    common::git_in(
        store,
        &["for-each-ref", "--format=%(refname)", "refs/rwv/backup"],
    )
    .lines()
    .filter_map(|r| {
        let out = common::git()
            .args(["show", &format!("{r}:{file}")])
            .current_dir(store)
            .output()
            .unwrap();
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    })
    .collect()
}

fn store_of(ws: &Path, checkout: &Path) -> PathBuf {
    if checkout.ends_with("github/org/repo") {
        ws.join("github/org/repo")
    } else {
        ws.join("projects/web-app")
    }
}

fn killed_at(ws: &Path, tmp: &Path, args: &[&str], point: &str) {
    let mut cmd = common::rwv_std();
    cmd.args(args).current_dir(ws);
    let held = Paused::spawn(cmd, point, &tmp.join("pause"))
        .unwrap_or_else(|e| panic!("never reached {point}: {e}"));
    held.kill();
}

fn doctor_fix(ws: &Path) -> String {
    let out = common::rwv_std()
        .args(["doctor", "--fix"])
        .current_dir(ws)
        .output()
        .unwrap();
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn run(ws: &Path, args: &[&str]) -> (bool, String) {
    let out = common::rwv_std()
        .args(args)
        .current_dir(ws)
        .output()
        .unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

#[test]
fn a_killed_create_is_reported_by_status_and_doctor_before_any_fix_finishes_it() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    killed_at(
        &ws,
        tmp.path(),
        &["workweave", "create", "--project", "web-app", "w"],
        "create-added",
    );
    let checkout = marked_checkout(&ws);
    let _ = std::fs::remove_file(checkout.join("NOTES"));

    let (_, status) = run(&ws, &["status"]);
    let (doctor_ok, doctor) = run(&ws, &["doctor"]);
    let (_, json) = run(&ws, &["doctor", "--json"]);

    let named = checkout.display().to_string();
    assert!(
        status.contains(&named) && status.contains("rwv doctor --fix"),
        "{status}"
    );
    assert!(
        doctor.contains("interrupted-checkout-write create") && doctor.contains(&named),
        "{doctor}"
    );
    assert!(!doctor_ok, "{doctor}");
    assert!(json.contains("\"interrupted-checkout-write\""), "{json}");
    assert!(!no_marker_stands(&ws), "a read finished it: {doctor}");
    assert!(
        !checkout.join("NOTES").exists(),
        "a read wrote a file: {doctor}"
    );

    let said = doctor_fix(&ws);
    assert!(
        said.contains("[fixed] core: interrupted-checkout-write create at"),
        "{said}"
    );
    assert!(no_marker_stands(&ws), "{said}");
    let (_, again) = run(&ws, &["doctor"]);
    assert!(!again.contains("interrupted-checkout-write"), "{again}");
}

#[test]
fn a_killed_remove_is_reported_by_doctor_as_a_remove() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    let created = common::rwv_std()
        .args(["workweave", "create", "--project", "web-app", "w"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    killed_at(
        &ws,
        tmp.path(),
        &["workweave", "delete", "--project", "web-app", "w"],
        "remove-marked",
    );
    let checkout = marked_checkout(&ws);

    let (_, doctor) = run(&ws, &["doctor"]);

    assert!(
        doctor.contains("interrupted-checkout-write remove")
            && doctor.contains(&checkout.display().to_string()),
        "{doctor}"
    );
    assert!(checkout.exists(), "{doctor}");
}

#[test]
fn an_edit_made_in_a_killed_create_is_kept_and_the_record_written_again() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    killed_at(
        &ws,
        tmp.path(),
        &["workweave", "create", "--project", "web-app", "w"],
        "create-added",
    );
    let checkout = marked_checkout(&ws);
    let _ = std::fs::remove_file(checkout.join("NOTES"));
    std::fs::write(checkout.join("README"), "typed after the kill\n").unwrap();

    let said = doctor_fix(&ws);

    assert!(no_marker_stands(&ws), "{said}");
    assert_eq!(
        std::fs::read_to_string(checkout.join("README")).unwrap(),
        "init\n",
        "a recovered create ends as its record: {said}"
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join("NOTES")).unwrap(),
        "notes\n",
        "the path the kill left unwritten is written: {said}"
    );
    assert!(
        backed_up(&store_of(&ws, &checkout), "README").contains(&"typed after the kill\n".into()),
        "{said}"
    );
}

/// `then` is done to a change staged in `file`, which leaves the index alone
/// holding it: `status` is what git then says.
fn a_change_only_the_index_holds_is_kept(status: &str, file: &str, then: fn(&Path)) {
    let staged = "staged after the kill\n";
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    killed_at(
        &ws,
        tmp.path(),
        &["workweave", "create", "--project", "web-app", "w"],
        "create-added",
    );
    let checkout = marked_checkout(&ws);
    common::git_in(&checkout, &["checkout-index", "-a"]);
    std::fs::write(checkout.join(file), staged).unwrap();
    common::git_in(&checkout, &["add", file]);
    then(&checkout.join(file));
    assert_eq!(
        common::git_in(&checkout, &["status", "--porcelain"]).trim(),
        format!("{status} {file}")
    );

    let said = doctor_fix(&ws);

    assert!(no_marker_stands(&ws), "{said}");
    assert_eq!(
        common::git_in(&checkout, &["status", "--porcelain"]).trim(),
        "",
        "a recovered create ends as its record: {said}"
    );
    let kept = common::git_in(
        store_of(&ws, &checkout),
        &["for-each-ref", "--format=%(refname)", "refs/rwv/backup"],
    );
    let kept = kept.trim();
    let name = kept.strip_prefix("refs/rwv/backup/").unwrap_or_else(|| {
        panic!("no restore point holds what was staged: {said}");
    });
    assert!(said.contains(name), "{said}");
    assert_eq!(
        common::git_in(&checkout, &["show", &format!("{kept}^2:{file}")]).trim(),
        staged.trim(),
        "{said}"
    );
}

#[test]
fn a_change_staged_in_a_killed_create_whose_file_is_gone_is_kept() {
    a_change_only_the_index_holds_is_kept("MD", "README", |file| {
        std::fs::remove_file(file).unwrap();
    });
}

#[test]
fn a_change_staged_in_a_killed_create_whose_file_was_put_back_is_kept() {
    a_change_only_the_index_holds_is_kept("MM", "README", |file| {
        std::fs::write(file, "init\n").unwrap();
    });
}

#[test]
fn a_new_file_staged_in_a_killed_create_and_since_deleted_is_kept() {
    a_change_only_the_index_holds_is_kept("AD", "mine", |file| {
        std::fs::remove_file(file).unwrap();
    });
}

#[test]
fn a_killed_create_whose_head_moved_is_left_for_the_operator() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    killed_at(
        &ws,
        tmp.path(),
        &["workweave", "create", "--project", "web-app", "w"],
        "create-added",
    );
    let checkout = marked_checkout(&ws);
    common::git_in(&checkout, &["config", "user.email", "test@test.com"]);
    common::git_in(&checkout, &["config", "user.name", "Test"]);
    std::fs::write(checkout.join("README"), "committed after the kill\n").unwrap();
    common::git_in(&checkout, &["commit", "-qam", "after the kill"]);
    let head = common::git_in(&checkout, &["rev-parse", "HEAD"]);

    let said = doctor_fix(&ws);

    assert!(!no_marker_stands(&ws), "{said}");
    assert!(said.contains(&checkout.display().to_string()), "{said}");
    assert_eq!(common::git_in(&checkout, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        std::fs::read_to_string(checkout.join("README")).unwrap(),
        "committed after the kill\n"
    );
}

#[test]
fn an_edit_made_in_a_killed_remove_is_kept_before_the_removal_finishes() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    let created = common::rwv_std()
        .args(["workweave", "create", "--project", "web-app", "w"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    killed_at(
        &ws,
        tmp.path(),
        &["workweave", "delete", "--project", "web-app", "w"],
        "remove-marked",
    );
    let checkout = marked_checkout(&ws);
    std::fs::write(checkout.join("README"), "typed after the kill\n").unwrap();

    let said = doctor_fix(&ws);

    assert!(no_marker_stands(&ws), "{said}");
    assert!(!checkout.exists(), "{said}");
    assert!(
        backed_up(&store_of(&ws, &checkout), "README").contains(&"typed after the kill\n".into()),
        "{said}"
    );
}

#[test]
fn a_killed_remove_whose_head_moved_is_left_for_the_operator() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    let created = common::rwv_std()
        .args(["workweave", "create", "--project", "web-app", "w"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    killed_at(
        &ws,
        tmp.path(),
        &["workweave", "delete", "--project", "web-app", "w"],
        "remove-marked",
    );
    let checkout = marked_checkout(&ws);
    common::git_in(&checkout, &["config", "user.email", "test@test.com"]);
    common::git_in(&checkout, &["config", "user.name", "Test"]);
    std::fs::write(checkout.join("README"), "committed after the kill\n").unwrap();
    common::git_in(&checkout, &["commit", "-qam", "after the kill"]);
    let head = common::git_in(&checkout, &["rev-parse", "HEAD"]);

    let said = doctor_fix(&ws);

    assert!(!no_marker_stands(&ws), "{said}");
    assert_eq!(
        common::git_in(&checkout, &["rev-parse", "HEAD"]),
        head,
        "{said}"
    );
}

/// A workweave delete killed while it removed one of the workweave's
/// checkouts is finished by running it again: the removal it began is its own
/// row's write, and the rerun takes it up before it removes the rest.
#[test]
fn a_delete_run_again_finishes_the_removal_a_kill_cut_short() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    let created = common::rwv_std()
        .args(["workweave", "create", "--project", "web-app", "w"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    killed_at(
        &ws,
        tmp.path(),
        &["workweave", "delete", "--project", "web-app", "w"],
        "remove-marked",
    );
    let checkout = marked_checkout(&ws);

    let (deleted, said) = run(&ws, &["workweave", "delete", "--project", "web-app", "w"]);

    assert!(deleted, "{said}");
    assert!(no_marker_stands(&ws), "{said}");
    assert!(!checkout.exists(), "{said}");
}

/// A person cleared the folder a killed removal left and started anew in it, so
/// `verb`, run in the primary or the seat, is not to take it. Once it is moved
/// away the same verb ends what the kill left.
fn a_folder_started_anew_stays(killed: &[&str], verb: &[&str]) {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    std::fs::write(ws.join(".rwv-active"), "web-app\n").unwrap();
    common::pin_every_member(&ws);
    let project = ws.join("projects/web-app");
    common::git_in(&project, &["add", "rwv.lock"]);
    common::commit_staged(&project, "pin members");
    let created = ["workweave", "create", "--project", "web-app", "w"];
    let (made, said) = run(&ws, &created);
    assert!(made, "{said}");
    let seat = tmp.path().join(".workweaves/web-app--w");
    let at = match killed[0] {
        "land" => &seat,
        _ => &ws,
    };
    killed_at(at, tmp.path(), killed, "remove-marked");
    let checkout = marked_checkout(&ws);
    std::fs::remove_dir_all(&checkout).unwrap();
    std::fs::create_dir(&checkout).unwrap();
    std::fs::write(checkout.join("new.txt"), "typed after the kill\n").unwrap();

    let (refused, said) = run(at, verb);

    assert!(!refused, "{said}");
    let kept = std::fs::read_to_string(checkout.join("new.txt"));
    assert_eq!(
        kept.ok().as_deref(),
        Some("typed after the kill\n"),
        "{said}"
    );
    let words = "Move the directory away to keep its files";
    assert!(said.contains(words), "{said}");
    assert!(common::names_path(&said, &checkout), "{said}");
    std::fs::rename(&checkout, tmp.path().join("moved")).unwrap();
    let (ended, said) = run(at, verb);
    assert!(ended || verb[0] == "doctor", "{said}");
    assert!(no_marker_stands(&ws), "{said}");
    let (_, doctor) = run(&ws, &["doctor"]);
    assert!(!doctor.contains("interrupted"), "{doctor}");
}

#[test]
fn a_folder_started_anew_after_a_killed_removal_stays_for_doctor() {
    let delete = ["workweave", "delete", "--project", "web-app", "w"];
    a_folder_started_anew_stays(&delete, &["doctor", "--fix"]);
}

#[test]
fn a_folder_started_anew_after_a_killed_retire_stays_for_a_continued_land() {
    a_folder_started_anew_stays(&["land", "--retire"], &["land", "--continue"]);
}

#[test]
fn a_folder_started_anew_after_a_killed_retire_stays_for_an_abort() {
    a_folder_started_anew_stays(&["land", "--retire"], &["abort"]);
}

/// A create killed between two placed paths: a reference member whose
/// primary's files are read-only has them linked, one at a time, where the
/// backend declares an update leaves a linked file alone.
#[cfg(target_os = "linux")]
#[test]
fn a_create_killed_between_placed_paths_is_finished_as_its_record() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = common::tempdir().unwrap();
    let ws = weave_of(tmp.path(), "reference");
    for file in ["README", "NOTES"] {
        let path = ws.join("github/org/repo").join(file);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
    }
    killed_at(
        &ws,
        tmp.path(),
        &["workweave", "create", "--project", "web-app", "w"],
        "create-placing",
    );
    let checkout = marked_checkout(&ws);
    let placed = ["README", "NOTES"]
        .iter()
        .filter(|f| checkout.join(f).exists())
        .count();
    assert_eq!(placed, 1, "the kill stands between the two placed paths");

    let said = doctor_fix(&ws);

    assert!(no_marker_stands(&ws), "{said}");
    assert_eq!(
        std::fs::read_to_string(checkout.join("README")).unwrap(),
        "init\n",
        "{said}"
    );
    assert_eq!(
        std::fs::read_to_string(checkout.join("NOTES")).unwrap(),
        "notes\n",
        "{said}"
    );
    assert!(
        backed_up(&store_of(&ws, &checkout), "README").is_empty(),
        "nothing differed from the record, so nothing is kept: {said}"
    );
}

/// A create killed once its missing files are written, or once its placed
/// paths are verified, is finished by `rwv doctor --fix` as its record.
#[test]
fn a_create_killed_after_its_files_are_written_is_finished_as_its_record() {
    for point in ["create-filled", "create-verified"] {
        let tmp = common::tempdir().unwrap();
        let ws = weave(tmp.path());
        killed_at(
            &ws,
            tmp.path(),
            &["workweave", "create", "--project", "web-app", "w"],
            point,
        );
        let checkout = marked_checkout(&ws);

        let said = doctor_fix(&ws);

        assert!(no_marker_stands(&ws), "{point}: {said}");
        for (file, held) in [("README", "init\n"), ("NOTES", "notes\n")] {
            assert_eq!(
                std::fs::read_to_string(checkout.join(file)).unwrap(),
                held,
                "{point}: {said}"
            );
        }
        assert!(
            backed_up(&store_of(&ws, &checkout), "README").is_empty(),
            "{point}: nothing differed from the record, so nothing is kept: {said}"
        );
    }
}

/// A workweave delete killed once the workweave held only its marker and
/// the delete's journal is named by `rwv doctor`, and `rwv doctor --fix`
/// finishes it from the journal: the directory, its index entry and its
/// branch go, and nothing is left in the trash.
#[test]
fn doctor_fix_finishes_a_delete_killed_with_only_its_journal_left() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    let created = common::rwv_std()
        .args(["workweave", "create", "--project", "web-app", "w"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(created.status.success(), "{created:?}");
    let seat = tmp.path().join(".workweaves/web-app--w");
    killed_at(
        &ws,
        tmp.path(),
        &["workweave", "delete", "--project", "web-app", "w"],
        "tree-trashed",
    );
    assert!(seat.join(".rwv-deleting").exists());

    let (_, said) = run(&ws, &["doctor"]);
    assert!(said.contains("unfinished-delete"), "{said}");
    assert!(
        said.contains("rwv workweave delete w --project web-app"),
        "{said}"
    );

    let fixed = doctor_fix(&ws);
    assert!(fixed.contains("finished deleting workweave `w`"), "{fixed}");
    assert!(!seat.exists(), "{fixed}");
    assert!(
        !tmp.path().join(".workweaves/.rwv-trash").exists(),
        "{fixed}"
    );
    let branches = common::git_in(
        ws.join("projects/web-app"),
        &["branch", "--list", "web-app--w"],
    );
    assert!(
        branches.trim().is_empty(),
        "the seat's branch goes too: {branches}"
    );
}

/// So is one whose project checkout stands on no branch, which leaves the
/// journal no branch to name.
#[test]
fn doctor_fix_finishes_a_killed_delete_of_a_workweave_on_no_branch() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path());
    let create = ["workweave", "create", "--project", "web-app", "w"];
    let (created, said) = run(&ws, &create);
    assert!(created, "{said}");
    let seat = tmp.path().join(".workweaves/web-app--w");
    common::git_in(seat.join("projects/web-app"), &["checkout", "--detach"]);
    let delete = ["workweave", "delete", "--project", "web-app", "w"];
    killed_at(&ws, tmp.path(), &delete, "tree-trashed");
    assert!(!seat.join("projects").exists());

    let fixed = doctor_fix(&ws);

    assert!(fixed.contains("finished deleting workweave `w`"), "{fixed}");
    assert!(!seat.exists(), "{fixed}");
}

/// A project checkout somebody deleted is no delete of the workweave cut
/// short: every file there stands, and the commands doctor prints bring the
/// checkout back with what only the repo's record of it holds.
#[test]
fn doctor_fix_leaves_a_workweave_whose_project_checkout_somebody_deleted() {
    for on_no_branch in [false, true] {
        let tmp = common::tempdir().unwrap();
        let ws = weave(tmp.path());
        let create = ["workweave", "create", "--project", "web-app", "w"];
        let (created, said) = run(&ws, &create);
        assert!(created, "{said}");
        let seat = tmp.path().join(".workweaves/web-app--w");
        let member = seat.join("github/org/repo");
        let project = seat.join("projects/web-app");
        std::fs::write(member.join(".gitignore"), ".env\n").unwrap();
        common::git_in(&member, &["add", ".gitignore"]);
        common::git_in(&member, &["commit", "-m", "ignore"]);
        std::fs::write(member.join(".env"), "only here\n").unwrap();
        if on_no_branch {
            common::git_in(&project, &["checkout", "--detach"]);
        }
        common::git_in(&project, &["commit", "--allow-empty", "-m", "more"]);
        std::fs::write(project.join("NOTES"), "staged\n").unwrap();
        common::git_in(&project, &["add", "NOTES"]);
        let stands = |project: &Path| {
            let at = common::git_in(project, &["rev-parse", "HEAD"]);
            at + &common::git_in(project, &["status", "--short", "--branch"])
        };
        let before = stands(&project);
        std::fs::remove_dir_all(&project).unwrap();

        let (_, said) = run(&ws, &["doctor"]);
        assert!(said.contains("project-checkout-gone"), "{said}");
        assert!(!said.contains("unfinished-delete"), "{said}");
        for _ in 0..2 {
            let fixed = doctor_fix(&ws);
            assert!(member.join(".env").exists(), "{fixed}");
            assert!(fixed.contains("project-checkout-gone"), "{fixed}");
        }

        let made = common::advised_command(&said, "mkdir -p ");
        std::fs::create_dir_all(made.trim_start_matches("mkdir -p ")).unwrap();
        for ends in ["worktree repair", "restore ."] {
            let advised = said.split('`').find(|span| span.ends_with(ends)).unwrap();
            let out = common::run_advised(advised, &ws);
            assert!(out.status.success(), "{advised}: {out:?}");
        }
        assert_eq!(stands(&project), before);
        assert_eq!(
            common::read_normalized(project.join("NOTES")),
            "staged\n",
            "{before}"
        );
        let (_, said) = run(&ws, &["doctor"]);
        assert!(!said.contains("workweave-tree-integrity"), "{said}");
    }
}

/// Files that were never written read as deleted, so a commit of all edits would
/// record deletions nobody made.
#[test]
fn a_half_made_member_checkout_is_offered_its_repair_and_no_commit_of_all_edits() {
    let app = "github/acme/app";
    let delete = ["workweave", "delete", "--project", "proj", "seat"];
    let verbs: [(&[&str], bool); 8] = [
        (&["status"], true),
        (&["doctor"], true),
        (&["lock"], true),
        (&["lock", "--commit"], true),
        (&["land"], true),
        (&["sync"], true),
        (&["update"], true),
        (&delete, false),
    ];
    let of = common::build_workspace("proj", &[(app, "owned")]);
    let ws = &of.workspace;
    let create = ["workweave", "create", "--project", "proj", "seat"];
    common::cli::succeed(&create, ws);
    let seat = ws.parent().unwrap().join(".workweaves/proj--seat");
    let checkout = seat.join(app);
    for (verb, in_the_seat) in verbs {
        let path = checkout.to_str().unwrap();
        common::git_in(ws.join(app), &["worktree", "remove", path]);
        killed_at(&seat, ws.parent().unwrap(), &["update"], "create-added");
        std::fs::remove_dir_all(ws.with_file_name("pause")).unwrap();
        assert!(!checkout.join("README").exists());

        let (_, said) = run(if in_the_seat { &seat } else { ws }, verb);

        let commits_the_member =
            |line: &str| line.contains("commit --all") && !line.contains("projects");
        assert!(!said.lines().any(commits_the_member), "{verb:?}: {said}");
        let judges_edits = said.contains("edits dirty");
        assert_eq!(
            judges_edits,
            !matches!(verb[0], "status" | "doctor" | "sync" | "update"),
            "{verb:?}: {said}"
        );
        assert!(
            !judges_edits || said.contains("rwv doctor --fix"),
            "{verb:?}: {said}"
        );

        let said = doctor_fix(&seat);
        assert!(checkout.join("README").exists(), "{verb:?}: {said}");
        let edits = common::git_in(&checkout, &["status", "--porcelain"]);
        assert_eq!(edits, "", "{verb:?}: {said}");
    }
}

/// A checkout that is whole may miss every file because a person deleted them.
#[test]
fn files_a_person_deleted_in_a_whole_checkout_are_offered_as_their_edit() {
    let app = "github/acme/app";
    let of = common::build_workspace("proj", &[(app, "owned")]);
    let ws = &of.workspace;
    let create = ["workweave", "create", "--project", "proj", "seat"];
    common::cli::succeed(&create, ws);
    let seat = ws.parent().unwrap().join(".workweaves/proj--seat");
    std::fs::remove_file(seat.join(app).join("README")).unwrap();

    let (_, said) = run(&seat, &["lock"]);

    assert!(said.contains("commit --all"), "{said}");
    assert!(!said.contains("doctor --fix"), "{said}");
}
