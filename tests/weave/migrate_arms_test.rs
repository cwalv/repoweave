//! The arms of `rwv doctor --migrate` that move state an earlier release
//! wrote in the weave's own files and refs: the operation record and lease, the
//! starting-state refs, the digests ledger, the weave branches' records and
//! the unset history, each with a fixture of the old state migrated by the
//! mode and a verb that meets it refusing through the registry. The weave is
//! one `rwv init` makes, with a workweave and one nested in it, then put back
//! the way 0.26.1 left it.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

struct Weave {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    project: PathBuf,
    seat: PathBuf,
    nested: PathBuf,
}

fn rwv_at(dir: &Path, args: &[&str]) -> Output {
    common::rwv().args(args).current_dir(dir).output().unwrap()
}

fn succeeded(out: Output) -> Output {
    assert!(out.status.success(), "{}", common::cli::describe(&out));
    out
}

fn said(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// A weave with seat `w` and, nested in it, `n`, every file current.
fn weave() -> Weave {
    let tmp = common::tempdir().unwrap();
    let root = tmp.path().join("ws");
    std::fs::create_dir_all(&root).unwrap();
    succeeded(rwv_at(&root, &["init", "web", "--history", "linear"]));
    succeeded(rwv_at(&root, &["lock", "--commit"]));
    succeeded(rwv_at(&root, &["workweave", "create", "w"]));
    let seat = tmp.path().join(".workweaves/web--w");
    succeeded(rwv_at(&seat, &["workweave", "create", "n"]));
    let nested = tmp.path().join(".workweaves/web--n");
    Weave {
        project: root.join("projects/web"),
        root,
        seat,
        nested,
        _tmp: tmp,
    }
}

fn project_of(workspace: &Path) -> PathBuf {
    workspace.join("projects/web")
}

fn migrate(from: &Path) -> Output {
    rwv_at(from, &["doctor", "--migrate"])
}

fn kinds(from: &Path) -> Vec<String> {
    common::doctor_findings(from)
}

const FLAT_LEDGER: &str = "{\n  \"Cargo.lock\": \"sha256:0123\",\n  \"go.work\": { \"digest\": \"sha256:4567\", \"inputs\": {} }\n}";

fn flat_ledger_in(workspace: &Path) -> PathBuf {
    let path = project_of(workspace).join(".rwv-owned-digests");
    std::fs::write(&path, FLAT_LEDGER).unwrap();
    path
}

#[test]
fn a_flat_ledger_is_written_in_the_current_shape_in_every_workspace_and_every_verb_refuses_it() {
    let w = weave();
    let ledgers: Vec<PathBuf> = [&w.root, &w.seat, &w.nested]
        .iter()
        .map(|workspace| flat_ledger_in(workspace))
        .collect();

    let refused = rwv_at(&w.root, &["materialize"]);
    let text = said(&refused);
    assert!(
        !refused.status.success()
            && text.contains("unmigrated digests-format")
            && text.contains("rwv doctor --migrate"),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(&ledgers[0]).unwrap(),
        FLAT_LEDGER,
        "the refusal wrote nothing"
    );

    let out = succeeded(migrate(&w.seat));
    assert_eq!(
        said(&out).matches("[migrated] digests-format").count(),
        3,
        "{}",
        said(&out)
    );
    for ledger in &ledgers {
        let held: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(ledger).unwrap()).unwrap();
        assert_eq!(held["surfaced-links"], serde_json::json!([]));
        assert_eq!(
            held["generated"],
            serde_json::from_str::<serde_json::Value>(FLAT_LEDGER).unwrap(),
            "every digest is kept"
        );
    }
    let again = migrate(&w.root);
    assert!(
        again.status.success() && !said(&again).contains("[migrated]"),
        "{}",
        said(&again)
    );
    succeeded(rwv_at(&w.root, &["materialize"]));
}

fn restore_points(project: &Path) -> Vec<String> {
    let listed = common::git_in(
        project,
        &["for-each-ref", "--format=%(refname)", "refs/rwv/backup"],
    );
    listed.lines().map(str::to_owned).collect()
}

/// Have `npm-workspaces` write `package-lock.json` in `w`'s primary, and change
/// what is committed of it.
fn changed_package_lock(w: &Weave) {
    let project = project_of(&w.root);
    let manifest = project.join("rwv.toml");
    let listed = std::fs::read_to_string(&manifest).unwrap();
    let member = "github/acme/page";
    let enabled = format!(
        "{listed}\n[repositories.\"{member}\"]\ntype = \"git\"\nurl = \"https://example.invalid/page\"\n\
         branch = \"main\"\nrole = \"owned\"\n\n[integrations.npm-workspaces]\nenabled = true\n"
    );
    let page = w.root.join(member);
    std::fs::create_dir_all(&page).unwrap();
    common::git_in(&page, &["init", "-q", "--initial-branch=main"]);
    std::fs::write(page.join("package.json"), "{\"name\": \"page\"}\n").unwrap();
    common::git_in(&page, &["add", "."]);
    common::git_in(&page, &["commit", "-qm", "page"]);
    std::fs::write(&manifest, enabled).unwrap();
    std::fs::write(
        project.join("package-lock.json"),
        "{\"as\": \"committed\"}\n",
    )
    .unwrap();
    common::git_in(&project, &["add", "rwv.toml", "package-lock.json"]);
    common::git_in(&project, &["commit", "-qm", "npm"]);
    std::fs::write(project.join("package-lock.json"), "{\"as\": \"changed\"}\n").unwrap();
}

#[test]
fn a_changed_generated_file_no_record_names_is_kept_alone_and_the_second_run_does_nothing() {
    let w = weave();
    let project = project_of(&w.root);
    let ledger = project.join(".rwv-owned-digests");
    changed_package_lock(&w);
    std::fs::write(project.join("notes.md"), "mine\n").unwrap();
    std::fs::write(&ledger, "{\"generated\": {}, \"surfaced-links\": []}").unwrap();

    let out = succeeded(migrate(&w.root));
    let points = restore_points(&project);
    let [kept] = points.as_slice() else {
        panic!("{points:?}\n{}", said(&out))
    };
    assert!(kept.contains("/generated-"), "{kept}");
    let name = kept.trim_start_matches("refs/rwv/backup/");
    assert!(
        said(&out).contains(name) && said(&out).contains("package-lock.json"),
        "{}",
        said(&out)
    );
    let of_point = |path: &str| common::git_in(&project, &["show", &format!("{kept}:{path}")]);
    assert!(of_point("package-lock.json").contains("changed"));
    let holds = common::git_in(&project, &["ls-tree", "-r", "--name-only", kept]);
    assert!(
        !holds.contains("notes.md"),
        "a person's file is in it: {holds}"
    );
    let now = std::fs::read_to_string(project.join("package-lock.json")).unwrap();
    assert!(now.contains("changed"), "the file stays as it is: {now}");

    let recorded = std::fs::read(&ledger).unwrap();
    let again = succeeded(migrate(&w.root));
    assert!(!said(&again).contains("[migrated]"), "{}", said(&again));
    assert_eq!(std::fs::read(&ledger).unwrap(), recorded);
    assert_eq!(restore_points(&project), points);
}

#[test]
fn a_checkout_whose_change_cannot_be_kept_is_withheld_alone_until_a_commit_has_it() {
    let w = weave();
    let project = project_of(&w.root);
    changed_package_lock(&w);
    flat_ledger_in(&w.seat);
    let ledger = project.join(".rwv-owned-digests");
    let earlier = "{\"generated\": {}, \"surfaced-links\": []}";
    std::fs::write(&ledger, earlier).unwrap();
    common::git_in(&project, &["update-ref", "refs/rwv/backup", "HEAD"]);

    let out = migrate(&w.root);
    let text = said(&out);
    assert!(!out.status.success(), "{text}");
    assert_eq!(
        text.matches("[withheld] digests-format").count(),
        1,
        "{text}"
    );
    assert!(text.contains("package-lock.json"), "{text}");
    assert_eq!(std::fs::read_to_string(&ledger).unwrap(), earlier);
    assert!(
        text.contains("[migrated] digests-format"),
        "the workweave is migrated all the same: {text}"
    );

    let withheld = text.split("[withheld]").nth(1).unwrap();
    assert!(
        withheld.contains("\n  rwv doctor --migrate\n") && !withheld.contains("commit -m"),
        "{text}"
    );
    common::git_in(&project, &["add", "package-lock.json"]);
    common::git_in(&project, &["commit", "-qm", "changed"]);
    succeeded(migrate(&w.root));
    let held: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&ledger).unwrap()).unwrap();
    assert!(held["last-wrote"]["files"]["package-lock.json"].is_string());
}

#[test]
fn a_landing_moves_nothing_where_its_target_holds_another_releases_ledger() {
    let w = weave();
    std::fs::write(project_of(&w.seat).join("notes.md"), "work\n").unwrap();
    common::git_in(project_of(&w.seat), &["add", "notes.md"]);
    common::git_in(project_of(&w.seat), &["commit", "-qm", "work"]);
    let head = || common::git_in(project_of(&w.root), &["rev-parse", "HEAD"]);
    let before = head();
    let newer = "{\"generated\": {}, \"surfaced-links\": [], \"last-wrote\": {}, \"later\": 1}";
    for (ledger, says) in [
        (FLAT_LEDGER, "unmigrated digests-format"),
        (newer, "a newer rwv"),
    ] {
        let path = project_of(&w.root).join(".rwv-owned-digests");
        std::fs::write(&path, ledger).unwrap();
        let out = rwv_at(&w.seat, &["land"]);
        assert!(!out.status.success(), "{}", said(&out));
        assert!(said(&out).contains(says), "{}", said(&out));
        assert_eq!(head(), before);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), ledger);
        assert!(!w.seat.join(".rwv-op").exists(), "nothing is left stopped");
    }
}

#[test]
fn a_ledger_that_is_merely_damaged_is_still_rebuilt_by_materialize() {
    let w = weave();
    std::fs::write(project_of(&w.root).join(".rwv-owned-digests"), "{ not json").unwrap();
    assert!(!kinds(&w.root)
        .iter()
        .any(|finding| finding.starts_with("unmigrated")));
    let out = succeeded(rwv_at(&w.root, &["materialize"]));
    assert!(said(&out).contains("[reset]"), "{}", said(&out));
}

fn old_record(id: &str) -> String {
    format!(
        "{{\"id\": \"{id}\", \"verb\": \"land\", \"project\": \"web\", \"source\": \"/x\", \
          \"target\": null, \"started_at\": \"2026-01-01T00:00:00Z\"}}"
    )
}

#[test]
fn an_operation_record_with_no_schema_prints_the_discard_line_and_the_verbs_refuse_through_the_registry(
) {
    let w = weave();
    let record = w.seat.join(".rwv-op");
    std::fs::write(&record, old_record("1779769917405921588")).unwrap();

    let refused = rwv_at(&w.seat, &["abort"]);
    let text = said(&refused);
    assert!(
        !refused.status.success()
            && text.contains("unmigrated op-record-schema")
            && text.contains("rwv doctor --migrate")
            && !text.contains("unreadable-op-record"),
        "{text}"
    );

    let out = migrate(&w.root);
    let text = said(&out);
    assert!(!out.status.success(), "a choice stands: {text}");
    let discard = format!(
        "rwv -C {} abort --discard-unreadable-record",
        repoweave::path_spelling::command_word(&w.seat)
    );
    assert!(
        text.contains("[choice] op-record-schema") && text.contains(&discard),
        "{text}"
    );
    assert!(record.exists(), "nothing was discarded for the operator");

    let finding = kinds(&w.root)
        .into_iter()
        .find(|f| f.starts_with("unmigrated"))
        .unwrap_or_else(|| panic!("plain doctor reports no unmigrated"));
    assert!(finding.contains("op-record-schema"), "{finding}");

    let ran = common::run_advised(&discard, &w.root);
    assert!(ran.status.success(), "{}", common::cli::describe(&ran));
    assert!(!record.exists());
    assert!(migrate(&w.root).status.success());
}

/// Each schema an earlier release wrote a record in is the same choice as a
/// record with none.
#[test]
fn an_operation_record_in_an_earlier_releases_schema_is_the_same_choice() {
    for schema in [8, 9, 10, 11] {
        let w = weave();
        let record = w.seat.join(".rwv-op");
        let held = old_record("1779769917405921588").replacen(
            '{',
            &format!("{{\"schema\": {schema}, "),
            1,
        );
        std::fs::write(&record, held).unwrap();

        let refused = rwv_at(&w.seat, &["abort"]);
        let text = said(&refused);
        assert!(
            !refused.status.success() && text.contains("unmigrated op-record-schema"),
            "schema {schema}: {text}"
        );

        let out = migrate(&w.root);
        let text = said(&out);
        let discard = format!(
            "rwv -C {} abort --discard-unreadable-record",
            repoweave::path_spelling::command_word(&w.seat)
        );
        assert!(
            !out.status.success()
                && text.contains("[choice] op-record-schema")
                && text.contains(&discard),
            "schema {schema}: {text}"
        );
        assert!(record.exists());
    }
}

/// The record and lease rwv 0.28.1 left where `rwv land --retire` stopped on a
/// conflict, the paths and commit ids aside.
const STOPPED_LAND_0_28_1: &str = r#"{
  "schema": 10,
  "release": "0.28.1",
  "id": "1798001637085033745",
  "verb": "land",
  "history": null,
  "project": "web",
  "source": "SEAT",
  "target": "ROOT",
  "retire": true,
  "phase": "replay",
  "backends": {
    "(project)": "git"
  },
  "started_at": "2026-12-23T04:53:57Z",
  "take_in": {
    "merge_upstream": false,
    "reset_to_upstream": [],
    "roles": [],
    "repos": [],
    "dirty": false,
    "commit": false,
    "message": null,
    "no_materialize": false,
    "upstream_tips": {},
    "sync_from": {
      "kind": "target",
      "branch": "main"
    },
    "reset_to_target": [],
    "source_tip": "02e40c40884a4e096d2545af82227d923b3b9aeb",
    "allow_member_change": [],
    "receiving": {
      "(project)": {
        "branch": "main",
        "tip": "deceed49e7504b36cccabd05bf4f2b2cfc48d931",
        "moves": "in-checkout"
      }
    },
    "realigned": [],
    "left_behind": [],
    "planned_reports": [],
    "steps": [
      {
        "n": 0,
        "intent": {
          "replay": {
            "repo": "(project)",
            "branch": "web--w",
            "base": "deceed49e7504b36cccabd05bf4f2b2cfc48d931",
            "from": "02e40c40884a4e096d2545af82227d923b3b9aeb",
            "onto": "deceed49e7504b36cccabd05bf4f2b2cfc48d931"
          }
        }
      }
    ],
    "next_step": 1,
    "pick": null,
    "merged": [],
    "abort_begun": false,
    "retire_stopped": false,
    "take_as_finished_consent": false
  }
}"#;

const STOPPED_LEASE_0_28_1: &str = r#"{
  "schema": 1,
  "release": "0.28.1",
  "id": "1798001637085033745",
  "owner": "SEAT",
  "created_at": "2026-12-23T04:53:57Z"
}"#;

#[test]
fn a_land_rwv_0_28_1_left_stopped_is_the_same_choice_from_both_its_workspaces() {
    let w = weave();
    let record = w.seat.join(".rwv-op");
    let lease = w.root.join(common::SHUT_OUT);
    let spelled = |text: &str| {
        text.replace("SEAT", &common::json_escaped(&w.seat))
            .replace("ROOT", &common::json_escaped(&w.root))
    };
    std::fs::write(&record, spelled(STOPPED_LAND_0_28_1)).unwrap();
    std::fs::write(&lease, spelled(STOPPED_LEASE_0_28_1)).unwrap();

    for held in [&w.seat, &w.root] {
        let refused = rwv_at(held, &["abort"]);
        let text = said(&refused);
        assert!(
            !refused.status.success()
                && text.contains("unmigrated op-record-schema")
                && text.contains("can still end it whole, with `--continue` or `rwv abort`")
                && text.contains("rwv doctor --migrate"),
            "{}: {text}",
            held.display()
        );
    }

    let discard = discard_in(&w.seat);
    let text = waits_for(&w, &[&discard]);
    assert!(
        text.contains("[choice] op-record-schema")
            && text.contains("can still end it whole, with `--continue` or `rwv abort`")
            && text.find("can still end it whole") < text.find(&discard),
        "{text}"
    );
    goes_through_after(&w, &[discard]);
    assert!(!record.exists());
}

fn discard_in(workspace: &Path) -> String {
    format!(
        "rwv -C {} abort --discard-unreadable-record",
        repoweave::path_spelling::command_word(workspace)
    )
}

/// A file of 0.28.4's in each workspace that a migration would change.
fn flat_ledgers(w: &Weave) {
    for workspace in [&w.root, &w.seat, &w.nested] {
        if workspace.is_dir() {
            flat_ledger_in(workspace);
        }
    }
}

/// The lines to run that `text` prints, from top to bottom.
fn advised(text: &str) -> Vec<String> {
    let line = |line: &str| Some(line.strip_prefix("  ")?.to_owned());
    text.lines()
        .filter_map(line)
        .filter(|line| line.starts_with("rwv -C "))
        .collect()
}

/// Twice typed, `--migrate` changes nothing in the weave, names `lines` and no other,
/// and fails.
fn waits_for(w: &Weave, lines: &[&str]) -> String {
    let before = everything_but(w, Path::new(""));
    let mut text = String::new();
    for from in [&w.root, &w.root] {
        let out = migrate(from);
        text = said(&out);
        assert!(!out.status.success(), "{text}");
        assert_eq!(advised(&text), lines, "{text}");
        assert_eq!(everything_but(w, Path::new("")), before, "{text}");
        assert!(
            !text.contains("[migrated]") && !text.contains("[withheld]"),
            "{text}"
        );
    }
    text
}

fn goes_through_after(w: &Weave, lines: &[String]) {
    for line in lines {
        let ran = common::run_advised(line, &w.root);
        assert!(
            ran.status.success(),
            "{line}: {}",
            common::cli::describe(&ran)
        );
    }
    succeeded(migrate(&w.root));
    for workspace in [&w.root, &w.seat, &w.nested] {
        assert!(!workspace.is_dir() || shuts_out(workspace));
    }
}

/// The land 0.28.1 left stopped in the seat, which holds the primary; 0.28.4's files in
/// every workspace, and none shut to it.
fn stopped_land(w: &Weave) -> (PathBuf, PathBuf) {
    let spelled = |text: &str| {
        text.replace("SEAT", &common::json_escaped(&w.seat))
            .replace("ROOT", &common::json_escaped(&w.root))
    };
    for workspace in [&w.root, &w.seat, &w.nested] {
        is_let_in_again(workspace);
    }
    flat_ledgers(w);
    let (record, lease) = (w.seat.join(".rwv-op"), w.root.join(common::SHUT_OUT));
    std::fs::write(&record, spelled(STOPPED_LAND_0_28_1)).unwrap();
    std::fs::write(&lease, spelled(STOPPED_LEASE_0_28_1)).unwrap();
    (record, lease)
}

#[test]
fn a_stopped_land_shuts_no_workspace_to_its_release_though_the_primary_was_let_go_by_hand() {
    let w = weave();
    let (record, lease) = stopped_land(&w);
    succeeded(rwv_at(&w.root, &["abort", "--discard-unreadable-record"]));
    assert!(record.exists() && !lease.exists());

    waits_for(&w, &[&discard_in(&w.seat)]);
    assert!(
        !lease.exists(),
        "0.28.4's land --continue moves the primary, which is open to it"
    );
    goes_through_after(&w, &[discard_in(&w.seat)]);
}

#[test]
fn a_sync_an_adopt_or_a_move_of_an_earlier_release_stops_the_migration_of_the_whole_weave() {
    for (verb, holds) in [("sync", "seat"), ("adopt", "root"), ("member-move", "root")] {
        let w = weave();
        flat_ledgers(&w);
        let at = if holds == "seat" { &w.seat } else { &w.root };
        let held = old_record("1779769917405921588")
            .replace("\"land\"", &format!("\"{verb}\""))
            .replacen('{', "{\"schema\": 11, \"release\": \"0.28.4\", ", 1);
        std::fs::write(at.join(".rwv-op"), held).unwrap();

        waits_for(&w, &[&discard_in(at)]);
        goes_through_after(&w, &[discard_in(at)]);
    }
}

#[test]
fn a_lease_whose_workweave_was_deleted_by_hand_is_let_go_by_the_line_it_is_named_with() {
    let w = weave();
    let (_, lease) = stopped_land(&w);
    std::fs::remove_dir_all(&w.seat).unwrap();

    let out = migrate(&w.nested);
    let text = said(&out);
    assert!(
        !out.status.success() && !text.contains("[migrated]"),
        "{text}"
    );
    assert!(text.contains("which is not there. Bring it back"), "{text}");
    assert_eq!(advised(&text), [discard_in(&w.root)], "{text}");
    goes_through_after(&w, &advised(&text));
    assert!(shuts_out(&w.root), "{}", lease.display());
}

#[test]
fn a_lease_of_an_operation_recorded_in_another_weave_is_named_with_both_lines() {
    let (w, other) = (weave(), weave());
    flat_ledgers(&w);
    std::fs::write(other.root.join(".rwv-op"), old_record("1")).unwrap();
    let held = STOPPED_LEASE_0_28_1.replace("SEAT", &common::json_escaped(&other.root));
    std::fs::write(w.root.join(common::SHUT_OUT), held).unwrap();

    let lines = [discard_in(&w.root), discard_in(&other.root)];
    waits_for(&w, &[&lines[0], &lines[1]]);
    goes_through_after(&w, &lines);
    succeeded(migrate(&other.root));
}

#[test]
fn a_record_or_lease_nobody_can_read_is_named_with_a_line_after_which_the_weave_is_migrated() {
    let cut = &STOPPED_LAND_0_28_1.as_bytes()[..400];
    let newer = br#"{"schema": 99, "release": "9.9.9", "id": "1", "verb": "land"}"#;
    let odd = br#"{"schema": "x", "id": "1", "owner": "/nowhere"}"#;
    for (name, held) in [
        (".rwv-op", cut),
        (".rwv-op", b""),
        (".rwv-op", b"not json"),
        (".rwv-op", b"\xff\xfe\x00"),
        (".rwv-op", newer),
        (common::SHUT_OUT, b""),
        (common::SHUT_OUT, b"{\"schema\": 1, \"id\""),
        (common::SHUT_OUT, b"\xff\xfe\x00"),
        (common::SHUT_OUT, odd),
        (common::OP_LEASE, b""),
        (common::OP_LEASE, b"\xff\xfe\x00"),
        (common::OP_LEASE, newer),
    ] as [(&str, &[u8]); 12]
    {
        for root in [true, false] {
            let w = weave();
            flat_ledgers(&w);
            let at = if root { &w.root } else { &w.seat };
            std::fs::write(at.join(name), held).unwrap();
            let text = waits_for(&w, &[&discard_in(at)]);
            assert!(text.contains("cannot be read"), "{name}: {text}");
            goes_through_after(&w, &[discard_in(at)]);
        }
    }
}

#[test]
fn a_lease_of_this_release_whose_workspace_is_gone_is_withheld_with_a_line_that_runs() {
    let w = weave();
    let lease = w.nested.join(common::OP_LEASE);
    let gone = w.root.with_file_name("gone");
    std::fs::write(
        &lease,
        format!(
            "{{\"schema\": 1, \"id\": \"1\", \"owner\": \"{}\", \"release\": \"{}\"}}",
            common::json_escaped(&gone),
            env!("CARGO_PKG_VERSION")
        ),
    )
    .unwrap();
    flat_ledger_in(&w.nested);

    let text = said(&migrate(&w.root));
    assert!(text.contains("[withheld] digests-format"), "{text}");
    goes_through_after(&w, &advised(&text)[..1]);
    assert!(!lease.exists());
}

/// Whether what stands where 0.28.4 looks for a lease makes it refuse there.
fn shuts_out(workspace: &Path) -> bool {
    std::fs::read_to_string(workspace.join(common::SHUT_OUT)).is_ok_and(|text| {
        let held: serde_json::Value = serde_json::from_str(&text).unwrap();
        held["schema"] == 2 && held["id"].is_string() && held["owner"].is_string()
    })
}

fn is_let_in_again(workspace: &Path) {
    std::fs::remove_file(workspace.join(common::SHUT_OUT)).unwrap();
}

#[test]
fn a_migration_shuts_earlier_releases_out_of_every_workspace_and_names_where_it_cannot() {
    let w = weave();
    let all = [&w.root, &w.seat, &w.nested];
    for workspace in all {
        assert!(shuts_out(workspace), "{}", workspace.display());
        is_let_in_again(workspace);
    }
    let text = said(&succeeded(migrate(&w.seat)));
    assert_eq!(text.matches(common::SHUT_OUT).count(), all.len(), "{text}");
    for workspace in all {
        assert!(shuts_out(workspace), "{}", workspace.display());
        is_let_in_again(workspace);
    }
    let gone = w.nested.with_file_name("elsewhere");
    std::fs::rename(&w.nested, &gone).unwrap();
    let text = said(&succeeded(migrate(&w.root)));
    assert!(shuts_out(&w.root) && shuts_out(&w.seat), "{text}");
    let line = |starts: &str, names: &Path| {
        text.lines()
            .any(|line| line.starts_with(starts) && common::names_path(line, names))
    };
    assert!(line("[left]", &w.nested), "{text}");

    std::fs::rename(&gone, &w.nested).unwrap();
    succeeded(migrate(&w.nested));
    assert!(all.into_iter().all(|workspace| shuts_out(workspace)));
    let again = said(&succeeded(migrate(&w.root)));
    assert!(again.contains("nothing from an earlier release"), "{again}");
}

#[test]
fn a_command_that_writes_shuts_earlier_releases_out_again_and_says_whether_they_were() {
    let w = weave();
    let ledger = project_of(&w.seat).join(".rwv-owned-digests");
    assert!(ledger.exists());
    let (again, new) = (
        "was gone and is laid again",
        "from now on; `rwv explain doctor` says how to go back",
    );
    for (taken, told, other) in [(None, again, new), (Some(&ledger), new, again)] {
        is_let_in_again(&w.seat);
        taken.map(std::fs::remove_file).transpose().unwrap();

        let read = said(&succeeded(rwv_at(&w.seat, &["status"])));
        assert!(!shuts_out(&w.seat), "{read}");
        let wrote = said(&succeeded(rwv_at(&w.seat, &["fetch"])));
        assert!(shuts_out(&w.seat), "{wrote}");
        assert!(wrote.contains(told) && !wrote.contains(other), "{wrote}");
        let silent = said(&succeeded(rwv_at(&w.seat, &["fetch"])));
        assert!(!silent.contains("0.28.4"), "{silent}");
    }
}

#[test]
fn a_workspace_that_0_28_4_leased_is_held_until_its_operation_is_discarded() {
    let w = weave();
    let lease = w.nested.join(common::SHUT_OUT);
    let spelled = STOPPED_LEASE_0_28_1.replace("SEAT", &common::json_escaped(&w.seat));
    std::fs::write(&lease, &spelled).unwrap();

    let refused = said(&rwv_at(&w.nested, &["lock"]));
    assert!(refused.contains("unmigrated op-record-schema"), "{refused}");
    assert_eq!(std::fs::read_to_string(&lease).unwrap(), spelled);
    succeeded(rwv_at(&w.nested, &["abort", "--discard-unreadable-record"]));
    assert!(!lease.exists());
    succeeded(rwv_at(&w.nested, &["lock"]));
    assert!(shuts_out(&w.nested));
}

#[test]
fn a_lease_with_no_schema_is_the_same_choice() {
    let w = weave();
    let lease = w.nested.join(common::SHUT_OUT);
    std::fs::write(
        &lease,
        format!(
            "{{\"id\": \"1779769917405921588\", \"owner\": \"{}\"}}",
            common::json_escaped(&w.seat)
        ),
    )
    .unwrap();

    let refused = rwv_at(&w.nested, &["abort"]);
    let text = said(&refused);
    assert!(
        text.contains("unmigrated op-record-schema") && text.contains("rwv doctor --migrate"),
        "{text}"
    );
    let out = migrate(&w.root);
    let discard = format!(
        "rwv -C {} abort --discard-unreadable-record",
        repoweave::path_spelling::command_word(&w.nested)
    );
    assert!(said(&out).contains(&discard), "{}", said(&out));
    let before = everything_but(&w, &lease);

    let ran = common::run_advised(&discard, &w.root);

    assert!(ran.status.success(), "{}", common::cli::describe(&ran));
    assert!(!lease.exists(), "{}", said(&ran));
    assert_eq!(everything_but(&w, &lease), before, "only the lease moved");
    let again = migrate(&w.root);
    assert!(again.status.success(), "{}", said(&again));
}

/// Every file of the weave's workspaces but `left_out`, with its bytes, and
/// every ref and HEAD of their project repos.
fn everything_but(w: &Weave, left_out: &Path) -> Vec<String> {
    let mut state = Vec::new();
    let mut stack = vec![w._tmp.path().to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path == left_out || path.file_name().is_some_and(|name| name == ".git") {
                continue;
            }
            if path.is_dir() {
                stack.push(path);
            } else {
                state.push(format!(
                    "{}: {}",
                    path.display(),
                    String::from_utf8_lossy(&std::fs::read(&path).unwrap())
                ));
            }
        }
    }
    for workspace in [&w.root, &w.seat, &w.nested] {
        let project = project_of(workspace);
        state.push(common::git_in(&project, &["rev-parse", "HEAD"]));
        state.push(common::git_in(&project, &["status", "--porcelain"]));
    }
    state.push(common::git_in(&w.project, &["for-each-ref"]));
    state.sort();
    state
}

#[test]
fn a_record_of_a_newer_schema_keeps_its_refusal_and_is_no_arms_site() {
    let w = weave();
    std::fs::write(
        w.seat.join(".rwv-op"),
        "{\"id\": \"1779769917405921588\", \"verb\": \"land\", \"schema\": 99}",
    )
    .unwrap();
    let refused = rwv_at(&w.seat, &["abort"]);
    assert_eq!(
        refused.status.code(),
        Some(1),
        "{}",
        common::cli::describe(&refused)
    );
    let text = said(&refused);
    assert!(
        text.contains("unreadable-op-record") && !text.contains("unmigrated"),
        "{text}"
    );
    assert!(
        !said(&migrate(&w.root)).contains("op-record-schema"),
        "a newer rwv's record is not this release's to migrate"
    );
}

#[test]
fn the_discard_line_runs_beside_an_rwv_toml_this_release_refuses_and_names_its_members() {
    let w = weave();
    let manifest = project_of(&w.seat).join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(
        &manifest,
        format!(
            "{text}\n[integrations.gita]\nenabled = true\n\n[repositories.\"github/acme/lib\"]\n\
             type = \"git\"\nurl = \"https://github.com/acme/lib.git\"\nversion = \"main\"\n\
             branch = \"dev\"\nrole = \"owned\"\n"
        ),
    )
    .unwrap();
    let lib = w.seat.join("github/acme/lib");
    std::fs::create_dir_all(&lib).unwrap();
    common::git_in(&lib, &["init", "-q", "--initial-branch=main"]);
    common::git_in(&lib, &["commit", "-q", "--allow-empty", "-m", "one"]);
    let head = common::git_in(&lib, &["rev-parse", "HEAD"]);
    common::git_in(&lib, &["update-ref", "refs/rwv/backup/main/kept", &head]);
    std::fs::write(w.seat.join(".rwv-op"), old_record("1779769917405921588")).unwrap();

    waits_for(&w, &[&discard_in(&w.seat)]);
    let ran = common::run_advised(&discard_in(&w.seat), &w.root);
    assert!(ran.status.success(), "{}", common::cli::describe(&ran));
    assert!(said(&ran).contains("main/kept"), "{}", said(&ran));
    let after = said(&migrate(&w.root));
    assert!(after.contains("[migrated] gita-integration"), "{after}");
}

fn old_ref(w: &Weave, name: &str) {
    let head = common::git_in(&w.project, &["rev-parse", "HEAD"]);
    common::git_in(
        &w.project,
        &["commit", "-q", "--allow-empty", "-m", "kept by the ref"],
    );
    let tip = common::git_in(&w.project, &["rev-parse", "HEAD"]);
    common::git_in(&w.project, &["update-ref", name, &tip]);
    common::git_in(&w.project, &["reset", "-q", "--hard", &head]);
}

#[test]
fn an_earlier_releases_starting_state_refs_are_kept_as_restore_points_and_dropped() {
    let w = weave();
    old_ref(&w, "refs/rwv/pre-abort/x");
    old_ref(&w, "refs/rwv/pre-op/1779769917405921588");
    let refs = |w: &Weave| {
        common::git_in(
            &w.project,
            &["for-each-ref", "refs/rwv/pre-abort", "refs/rwv/pre-op"],
        )
    };
    assert!(refs(&w).contains("pre-abort/x"));

    let out = succeeded(migrate(&w.root));
    assert_eq!(
        said(&out).matches("[migrated] starting-state-refs").count(),
        2,
        "{}",
        said(&out)
    );
    assert_eq!(refs(&w), "", "both refs are gone");
    let listed = succeeded(rwv_at(&w.root, &["restore-point", "list"]));
    assert!(
        said(&listed).contains("kept by the ref"),
        "what the refs held is a restore point: {}",
        said(&listed)
    );
    let again = migrate(&w.root);
    assert!(again.status.success() && !said(&again).contains("[migrated]"));
    assert!(!kinds(&w.root)
        .iter()
        .any(|f| f.contains("unrecognized-starting-state-ref")));
}

#[test]
fn the_refs_wait_while_an_old_operation_record_stands_anywhere() {
    let w = weave();
    old_ref(&w, "refs/rwv/pre-abort/x");
    std::fs::write(w.nested.join(".rwv-op"), old_record("1779769917405921588")).unwrap();

    waits_for(&w, &[&discard_in(&w.nested)]);
    assert!(common::git_in(&w.project, &["for-each-ref", "refs/rwv/pre-abort"]).contains("x"));

    std::fs::remove_file(w.nested.join(".rwv-op")).unwrap();
    succeeded(migrate(&w.root));
    assert_eq!(
        common::git_in(&w.project, &["for-each-ref", "refs/rwv/pre-abort"]),
        ""
    );
}

fn unrecord_branches(w: &Weave) {
    common::git_in(&w.project, &["update-ref", "-d", "refs/heads/rwv-records"]);
}

fn branch_of(workspace: &Path) -> String {
    common::git_in(project_of(workspace), &["branch", "--show-current"])
}

#[test]
fn branches_with_no_record_are_recorded_from_the_primary_and_the_indexes_parents() {
    let w = weave();
    unrecord_branches(&w);
    let listed = rwv_at(&w.root, &["branch", "list"]);
    assert!(said(&listed).contains("unrecorded"), "{}", said(&listed));

    let refused = rwv_at(&w.seat, &["lock", "--commit"]);
    let text = said(&refused);
    assert!(
        !refused.status.success() && text.contains("unmigrated branch-records"),
        "{text}"
    );

    let out = succeeded(migrate(&w.nested));
    let text = said(&out);
    assert_eq!(
        text.matches("[migrated] branch-records").count(),
        3,
        "{text}"
    );
    let listed = said(&succeeded(rwv_at(&w.root, &["branch", "list"])));
    let main = branch_of(&w.root);
    let seat = branch_of(&w.seat);
    let nested = branch_of(&w.nested);
    assert!(!listed.contains("unrecorded"), "{listed}");
    assert!(listed.contains(&main), "{listed}");
    assert!(
        listed.contains(&seat) && listed.contains(&nested),
        "{listed}"
    );
    let record =
        |branch: &str| common::git_in(&w.project, &["show", &format!("rwv-records:{branch}")]);
    assert!(
        record(&seat).contains(&main),
        "the seat lands into the primary's branch"
    );
    assert!(
        record(&nested).contains(&seat),
        "the nested seat lands into its parent's branch"
    );
}

#[test]
fn a_branch_no_workspace_stands_on_is_left_unrecorded() {
    let w = weave();
    common::git_in(&w.project, &["branch", "stray"]);
    unrecord_branches(&w);

    let out = succeeded(migrate(&w.root));
    let text = said(&out);
    assert_eq!(
        text.matches("[migrated] branch-records").count(),
        3,
        "{text}"
    );
    assert!(!text.contains("stray"), "{text}");
    let recorded = common::git_in(&w.project, &["ls-tree", "--name-only", "rwv-records"]);
    assert!(
        recorded.lines().any(|name| name == branch_of(&w.seat)),
        "{recorded}"
    );
    assert!(!recorded.lines().any(|name| name == "stray"), "{recorded}");
}

#[test]
fn a_record_that_stands_is_never_replaced() {
    let w = weave();
    let seat = branch_of(&w.seat);
    let before = common::git_in(&w.project, &["show", &format!("rwv-records:{seat}")]);
    succeeded(migrate(&w.root));
    assert_eq!(
        common::git_in(&w.project, &["show", &format!("rwv-records:{seat}")]),
        before
    );
    assert!(!said(&migrate(&w.root)).contains("branch-records"));
}

fn unset_history(workspace: &Path) {
    let manifest = project_of(workspace).join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let without: String = text
        .lines()
        .filter(|line| !line.starts_with("history"))
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(&manifest, without).unwrap();
    common::git_in(project_of(workspace), &["commit", "-qam", "no history"]);
}

#[test]
fn an_unset_history_is_a_choice_line_that_runs_clean_once_the_other_arms_are_done() {
    let w = weave();
    unset_history(&w.root);
    unset_history(&w.seat);
    unset_history(&w.nested);
    std::fs::write(
        project_of(&w.nested).join(".rwv-owned-digests"),
        FLAT_LEDGER,
    )
    .unwrap();

    let out = migrate(&w.root);
    let text = said(&out);
    assert!(!out.status.success(), "{text}");
    assert!(
        text.contains("[migrated] digests-format"),
        "the ledger is migrated first: {text}"
    );
    let line = |workspace: &Path| {
        format!(
            "rwv -C {} branch set-history --project web <linear|merge|ff-only>",
            repoweave::path_spelling::command_word(workspace)
        )
    };
    assert!(
        text.contains("[choice] history-unset") && text.contains(&line(&w.root)),
        "{text}"
    );
    assert!(text.contains(&line(&w.seat)), "{text}");
    assert!(
        !text.contains(&line(&w.nested)),
        "the nested seat's branch is no landing target: {text}"
    );

    for workspace in [&w.root, &w.seat] {
        let ran = rwv_at(
            workspace,
            &["branch", "set-history", "--project", "web", "linear"],
        );
        assert!(
            ran.status.success(),
            "the printed line runs clean: {}",
            common::cli::describe(&ran)
        );
    }
    let done = migrate(&w.root);
    assert!(done.status.success(), "{}", said(&done));
    assert!(!kinds(&w.root).iter().any(|f| f.starts_with("unmigrated")));
}

#[test]
fn a_landing_with_no_history_refuses_through_the_registry() {
    let w = weave();
    unset_history(&w.root);
    std::fs::write(project_of(&w.seat).join("file.txt"), "x\n").unwrap();
    common::git_in(project_of(&w.seat), &["add", "file.txt"]);
    common::git_in(project_of(&w.seat), &["commit", "-qm", "work"]);
    succeeded(rwv_at(&w.seat, &["lock", "--commit"]));
    let landed = rwv_at(&w.seat, &["land"]);
    let text = said(&landed);
    assert!(
        !landed.status.success()
            && text.contains("unmigrated history-unset")
            && text.contains("rwv doctor --migrate"),
        "{text}"
    );
}

#[test]
fn a_current_operation_withholds_every_arm_in_its_workspace_but_not_the_other_workspaces() {
    let w = weave();
    let flat = |workspace: &Path| flat_ledger_in(workspace);
    let held = flat(&w.seat);
    let free = flat(&w.nested);
    // A readable record of this release holds the seat.
    // The simplest hold this release reads: a lease whose owner record is
    // absent is a dead lease, which holds until `--fix` removes it.
    std::fs::write(
        w.seat.join(common::OP_LEASE),
        format!(
            "{{\"schema\": 1, \"id\": \"1779769917405921588\", \"owner\": \"{}\", \
              \"release\": \"{}\"}}",
            common::json_escaped(&w.root),
            env!("CARGO_PKG_VERSION")
        ),
    )
    .unwrap();

    let out = migrate(&w.root);
    let text = said(&out);
    assert!(
        text.contains("[withheld] digests-format") && text.contains("an operation holds"),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(&held).unwrap(),
        FLAT_LEDGER,
        "the held workspace is untouched"
    );
    assert_ne!(
        std::fs::read_to_string(&free).unwrap(),
        FLAT_LEDGER,
        "the free one is migrated"
    );
}

/// A weave 0.26.1 left: a flat ledger, an operation record left stopped, a
/// seat's branch with no record and no history on the targets, a nested
/// workweave and the starting-state refs it filed. It reaches no unmigrated
/// finding by `rwv doctor --migrate` and the lines it prints, and the history
/// line runs clean.
#[test]
fn a_weave_0_26_1_left_reaches_no_unmigrated_finding_by_the_mode_and_its_lines() {
    let w = weave();
    for workspace in [&w.root, &w.seat, &w.nested] {
        flat_ledger_in(workspace);
    }
    unrecord_branches(&w);
    unset_history(&w.root);
    unset_history(&w.seat);
    old_ref(&w, "refs/rwv/pre-op/1779769917405921588");
    std::fs::write(w.nested.join(".rwv-op"), old_record("1779769917405921588")).unwrap();

    let mut ran = Vec::new();
    for round in 0..8 {
        let out = migrate(&w.nested);
        let text = said(&out);
        if out.status.success() {
            break;
        }
        assert!(round < 7, "no convergence: {ran:?}\n{text}");
        let lines: Vec<String> = text
            .lines()
            .filter(|line| line.starts_with("rwv -C ") || line.starts_with("  rwv -C "))
            .map(|line| line.trim().replace("<linear|merge|ff-only>", "linear"))
            .collect();
        assert!(!lines.is_empty(), "stuck without a line to run:\n{text}");
        for line in lines {
            let run = common::run_advised(&line, &w.root);
            assert!(
                run.status.success(),
                "`{line}` does not run clean: {}",
                common::cli::describe(&run)
            );
            ran.push(line);
        }
    }
    assert!(
        ran.iter()
            .any(|line| line.contains("abort --discard-unreadable-record"))
            && ran.iter().any(|line| line.contains("branch set-history")),
        "{ran:?}"
    );
    let findings = kinds(&w.root);
    assert!(
        !findings.iter().any(|f| f.starts_with("unmigrated")),
        "{findings:?}"
    );
}

fn unset_history_of(workspace: &Path, project: &str) {
    let manifest = workspace.join("projects").join(project).join("rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let without: String = text
        .lines()
        .filter(|line| !line.starts_with("history"))
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(&manifest, without).unwrap();
    common::git_in(
        workspace.join("projects").join(project),
        &["commit", "-qam", "no history"],
    );
}

fn printed_lines(text: &str) -> Vec<String> {
    let mut lines = text.lines();
    let mut found = Vec::new();
    while let Some(line) = lines.next() {
        if line.starts_with("[choice]") {
            found.push(lines.next().unwrap().trim().to_owned());
        }
    }
    found
}

fn every_printed_line_converges_an_inactive_project_from(start: impl Fn(&Weave) -> &Path) {
    let w = weave();
    succeeded(rwv_at(
        &w.root,
        &["init", "api", "--history", "linear", "--no-activate"],
    ));
    succeeded(rwv_at(&w.root, &["lock", "--commit", "--project", "api"]));
    succeeded(rwv_at(
        &w.root,
        &["workweave", "create", "aw", "--project", "api"],
    ));
    let api_seat = w.root.parent().unwrap().join(".workweaves/api--aw");
    unset_history_of(&w.root, "api");
    unset_history_of(&api_seat, "api");
    assert!(
        std::fs::read_to_string(w.root.join(".rwv-active"))
            .unwrap()
            .contains("web"),
        "web stays the active project"
    );

    let from = start(&w);
    let out = migrate(from);
    let text = said(&out);
    let lines = printed_lines(&text);
    assert!(
        !lines.is_empty() && lines.iter().all(|l| l.contains("--project api")),
        "{text}"
    );
    for line in &lines {
        let ran = common::run_advised(&line.replace("<linear|merge|ff-only>", "linear"), from);
        assert!(
            ran.status.success(),
            "{line}: {}",
            common::cli::describe(&ran)
        );
        assert!(
            !said(&ran).contains("nothing to change"),
            "{line} acted on the active project: {}",
            said(&ran)
        );
    }
    let done = migrate(from);
    assert!(done.status.success(), "{}", said(&done));
}

#[test]
fn a_printed_line_names_its_project_so_an_inactive_one_converges_from_the_primary() {
    every_printed_line_converges_an_inactive_project_from(|w| &w.root);
}

#[test]
fn a_printed_line_names_its_project_so_an_inactive_one_converges_from_a_nested_workweave() {
    every_printed_line_converges_an_inactive_project_from(|w| &w.nested);
}

#[test]
fn the_discard_line_of_an_inactive_projects_workspace_runs_verbatim() {
    let w = weave();
    succeeded(rwv_at(
        &w.root,
        &["init", "api", "--history", "linear", "--no-activate"],
    ));
    succeeded(rwv_at(&w.root, &["lock", "--commit", "--project", "api"]));
    succeeded(rwv_at(
        &w.root,
        &["workweave", "create", "aw", "--project", "api"],
    ));
    let api_seat = w.root.parent().unwrap().join(".workweaves/api--aw");
    let record = api_seat.join(".rwv-op");
    std::fs::write(&record, old_record("1779769917405921588")).unwrap();

    let out = migrate(&w.root);
    let text = said(&out);
    let lines = printed_lines(&text);
    assert!(
        lines.iter().any(|l| l.contains("abort")),
        "the discard line is printed: {text}"
    );
    for line in &lines {
        let ran = common::run_advised(line, &w.root);
        assert!(
            ran.status.success(),
            "{line}: {}",
            common::cli::describe(&ran)
        );
    }
    assert!(!record.exists());
    assert!(migrate(&w.root).status.success());
}

#[test]
fn the_line_that_ends_a_hold_in_an_inactive_projects_workspace_runs_verbatim() {
    let w = weave();
    succeeded(rwv_at(
        &w.root,
        &["init", "api", "--history", "linear", "--no-activate"],
    ));
    succeeded(rwv_at(&w.root, &["lock", "--commit", "--project", "api"]));
    succeeded(rwv_at(
        &w.root,
        &["workweave", "create", "aw", "--project", "api"],
    ));
    let api_seat = w.root.parent().unwrap().join(".workweaves/api--aw");
    std::fs::write(
        api_seat.join(common::OP_LEASE),
        format!(
            "{{\"schema\": 1, \"id\": \"1779769917405921588\", \"owner\": \"{}\", \
              \"release\": \"{}\"}}",
            common::json_escaped(&w.root),
            env!("CARGO_PKG_VERSION")
        ),
    )
    .unwrap();
    std::fs::write(
        api_seat.join("projects/api/.rwv-owned-digests"),
        FLAT_LEDGER,
    )
    .unwrap();

    let text = said(&migrate(&w.root));
    let clear = text
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("rwv -C") && l.ends_with("doctor --fix"))
        .unwrap_or_else(|| panic!("the withheld line names the line that ends the hold: {text}"))
        .to_owned();
    let ran = common::run_advised(&clear, &w.root);
    assert!(
        said(&ran).contains("[fixed] core: dead-op-lease"),
        "{clear}: {}",
        common::cli::describe(&ran)
    );
    let done = migrate(&w.root);
    assert!(done.status.success(), "{}", said(&done));
}

const OLD_MANIFEST: &str = "history = \"linear\"\n[repositories.\"local/owner/lib\"]\ntype = \"git\"\nurl = \"file:///nowhere\"\nversion = \"main\"\nrole = \"owned\"\nsubmodules = \"skip\"\n\n[workweave]\ndiscard-unrecognized = true\n";

fn crlf(text: &str) -> String {
    text.replace('\n', "\r\n")
}

fn migrate_under_autocrlf(from: &Path) -> Output {
    common::rwv()
        .args(["doctor", "--migrate"])
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.autocrlf")
        .env("GIT_CONFIG_VALUE_0", "true")
        .current_dir(from)
        .output()
        .unwrap()
}

fn lone_lf(text: &str) -> bool {
    text.replace("\r\n", "").contains('\n')
}

#[test]
fn every_text_arm_migrates_a_crlf_working_file_and_leaves_it_crlf() {
    let w = weave();
    let manifest = w.project.join("rwv.toml");
    let attributes = w.project.join(".gitattributes");
    std::fs::write(&manifest, OLD_MANIFEST).unwrap();
    std::fs::write(&attributes, "rwv.lock merge=rwv-ours\n").unwrap();
    common::git_in(&w.project, &["add", "-A"]);
    common::git_in(
        &w.project,
        &["commit", "-qm", "as an earlier release left it"],
    );
    common::git_in(
        &w.project,
        &["config", "--local", "merge.rwv-ours.driver", "true"],
    );
    common::git_in(
        &w.project,
        &["config", "--local", "--unset", "merge.rwv-lock.driver"],
    );
    std::fs::write(&manifest, crlf(OLD_MANIFEST)).unwrap();
    std::fs::write(&attributes, "rwv.lock merge=rwv-ours\r\n").unwrap();
    let ledger = w.project.join(".rwv-owned-digests");
    std::fs::write(&ledger, crlf(FLAT_LEDGER)).unwrap();

    let out = migrate_under_autocrlf(&w.root);
    let text = said(&out);
    for arm in [
        "member-keys",
        "discard-unrecognized",
        "lock-driver",
        "digests-format",
    ] {
        assert!(text.contains(&format!("[migrated] {arm}")), "{arm}: {text}");
    }

    let manifest_text = std::fs::read_to_string(&manifest).unwrap();
    assert!(
        manifest_text.contains("branch = \"main\"")
            && manifest_text.contains("recurse-submodules = false")
            && !manifest_text.contains("version =")
            && !manifest_text.contains("discard-unrecognized"),
        "{manifest_text:?}"
    );
    assert!(
        manifest_text.contains("\r\n") && !lone_lf(&manifest_text),
        "{manifest_text:?}"
    );
    let attributes_text = std::fs::read_to_string(&attributes).unwrap();
    assert!(
        attributes_text.contains("rwv.lock merge=rwv-lock")
            && !attributes_text.contains("rwv-ours"),
        "{attributes_text:?}"
    );
    assert!(
        attributes_text.contains("\r\n") && !lone_lf(&attributes_text),
        "{attributes_text:?}"
    );
    assert!(std::fs::read_to_string(&ledger)
        .unwrap()
        .contains("\"generated\""));

    let committed = common::git_in(&w.project, &["show", "HEAD:rwv.toml"]);
    assert!(
        committed.contains("recurse-submodules = false") && !committed.contains('\r'),
        "{committed:?}"
    );
    assert_eq!(
        common::git_in(
            &w.project,
            &[
                "-c",
                "core.autocrlf=true",
                "status",
                "--short",
                "--",
                "rwv.toml",
                ".gitattributes"
            ]
        ),
        "",
        "the migrated working files are clean under autocrlf"
    );
    let done = migrate_under_autocrlf(&w.root);
    assert!(done.status.success(), "{}", said(&done));
}

/// The primary as an earlier release left it: `table` and one member in a
/// committed `rwv.toml`, and beside it the two lists of gita's with their
/// weave-root links, the one with paths of this weave ignored.
fn with_gita(w: &Weave, table: &str, more: &str) -> PathBuf {
    let manifest = w.project.join("rwv.toml");
    let held = std::fs::read_to_string(&manifest).unwrap();
    let member = "[repositories.\"local/owner/lib\"]\ntype = \"git\"\n\
                  url = \"file:///nowhere\"\nbranch = \"main\"\nrole = \"owned\"\n";
    std::fs::write(&manifest, format!("{held}\n{member}\n{table}")).unwrap();
    std::fs::write(w.project.join(".git/info/exclude"), "/gita/repos.csv\n").unwrap();
    for dir in [&w.root, &w.project] {
        std::fs::create_dir(dir.join("gita")).unwrap();
    }
    let lib = common::under(
        repoweave::path_spelling::resolve(&w.root).unwrap(),
        "local/owner/lib",
    );
    let repos = w.project.join("gita/repos.csv");
    std::fs::write(&repos, format!("{},lib,,\n{more}", lib.display())).unwrap();
    std::fs::write(w.project.join("gita/groups.csv"), "owned:lib:\n").unwrap();
    for name in ["repos.csv", "groups.csv"] {
        repoweave::symlink::create(
            &Path::new("../projects/web/gita").join(name),
            &w.root.join("gita").join(name),
            repoweave::symlink::LinkTarget::File,
        )
        .unwrap();
    }
    common::git_in(&w.project, &["add", "-A"]);
    common::git_in(&w.project, &["commit", "-qm", "with gita"]);
    repos
}

fn the_gita_table_goes(w: &Weave) {
    let refused = rwv_at(&w.root, &["lock"]);
    assert!(!refused.status.success(), "{}", said(&refused));
    for words in [
        "[integrations.gita]",
        "an integration rwv no longer has",
        "rwv doctor --migrate",
    ] {
        assert!(
            said(&refused).contains(words),
            "{words}: {}",
            said(&refused)
        );
    }

    let out = migrate(&w.root);
    assert!(out.status.success(), "{}", said(&out));
    assert!(
        said(&out).contains("[migrated] gita-integration"),
        "{}",
        said(&out)
    );
    let committed = common::git_in(&w.project, &["show", "HEAD:rwv.toml"]);
    assert!(
        committed.contains("local/owner/lib") && !committed.contains("gita"),
        "{committed}"
    );
    assert_eq!(common::git_in(&w.project, &["status", "--short"]), "");
    assert!(w.root.join("gita").symlink_metadata().is_err());
    assert!(w.project.join("gita/groups.csv").is_file());
}

#[test]
fn a_gita_table_that_is_on_goes_with_its_links_and_the_list_rwv_wrote() {
    let w = weave();
    let repos = with_gita(&w, "[integrations.gita]\nenabled = true\n", "");
    the_gita_table_goes(&w);
    assert!(!repos.exists());
}

#[test]
fn a_gita_table_that_is_off_goes_and_a_list_with_a_row_of_the_persons_stays() {
    let w = weave();
    let mine = "/elsewhere/mine,mine,,\n";
    let repos = with_gita(&w, "[integrations.gita]\nenabled = false\n", mine);
    the_gita_table_goes(&w);
    assert!(std::fs::read_to_string(repos).unwrap().ends_with(mine));
}
