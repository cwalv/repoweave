//! The surfacing invariant checker is an instrument, so each check it makes is
//! shown to fire on a root built to break it, and to stay quiet on the states
//! it must accept. These run without any ecosystem tool.
#![cfg(unix)]

use std::os::unix::fs::symlink;
use std::path::Path;

use crate::common;
use crate::common::surfacing_invariants::{
    check, check_with_findings, Baseline, Class, Report, Strictness,
};

const PENDING: &str =
    "{\"message\":\"surfacing: `lock.txt` at the weave root is a real file a tool \
wrote where its link belongs, not yet taken into `projects/demo/lock.txt`\"}";

struct Root {
    tmp: tempfile::TempDir,
}

impl Root {
    fn new() -> Root {
        let tmp = common::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("projects/demo")).unwrap();
        let root = Root { tmp };
        root.project_file("src.txt", "source");
        root.project_file("lock.txt", "lock");
        symlink("projects/demo/src.txt", root.path().join("src.txt")).unwrap();
        symlink("projects/demo/lock.txt", root.path().join("lock.txt")).unwrap();
        root
    }

    fn path(&self) -> &Path {
        self.tmp.path()
    }

    fn project_file(&self, name: &str, content: &str) {
        std::fs::write(self.path().join("projects/demo").join(name), content).unwrap();
    }

    fn baseline(&self) -> Baseline {
        Baseline::capture(self.path(), "demo")
    }

    fn replace_with_real_file(&self, name: &str) {
        std::fs::remove_file(self.path().join(name)).unwrap();
        std::fs::write(self.path().join(name), "tool wrote this").unwrap();
    }

    fn report(&self, baseline: &Baseline, strictness: Strictness, findings: &[&str]) -> Report {
        let findings: Vec<String> = findings.iter().map(|f| f.to_string()).collect();
        check_with_findings(self.path(), "demo", baseline, strictness, &findings)
    }
}

fn mentions(report: &Report, needle: &str) -> bool {
    report.violations.iter().any(|v| v.contains(needle))
}

#[test]
fn a_clean_root_has_no_violations_and_classifies_every_name_as_a_link() {
    let root = Root::new();
    let report = root.report(&root.baseline(), Strictness::Strict, &[]);
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    assert_eq!(report.classes.get("src.txt"), Some(&Class::Link));
    assert_eq!(report.classes.get("lock.txt"), Some(&Class::Link));
}

#[test]
fn a_link_whose_target_was_removed_dangles() {
    let root = Root::new();
    let baseline = root.baseline();
    std::fs::remove_file(root.path().join("projects/demo/src.txt")).unwrap();

    let report = root.report(&baseline, Strictness::Lenient, &[]);

    assert!(
        mentions(&report, "`src.txt` dangles"),
        "{:?}",
        report.violations
    );
}

#[test]
fn a_link_that_was_dangling_before_the_step_with_no_project_file_is_not_yet_generated() {
    let root = Root::new();
    std::fs::remove_file(root.path().join("projects/demo/lock.txt")).unwrap();
    let baseline = root.baseline();

    let report = root.report(&baseline, Strictness::Strict, &[]);

    assert!(report.violations.is_empty(), "{:?}", report.violations);
    assert_eq!(
        report.classes.get("lock.txt"),
        Some(&Class::NotYetGenerated)
    );
}

#[test]
fn a_link_that_stood_before_its_file_is_generated_once_the_tool_writes_through_it() {
    let root = Root::new();
    std::fs::remove_file(root.path().join("projects/demo/lock.txt")).unwrap();
    let baseline = root.baseline();
    root.project_file("lock.txt", "written through the link");

    let report = root.report(&baseline, Strictness::Strict, &[]);

    assert!(report.violations.is_empty(), "{:?}", report.violations);
    assert_eq!(report.classes.get("lock.txt"), Some(&Class::Generated));
}

#[test]
fn a_link_that_stood_before_its_file_and_became_a_stray_real_file_is_a_violation() {
    let root = Root::new();
    std::fs::remove_file(root.path().join("projects/demo/lock.txt")).unwrap();
    let baseline = root.baseline();
    root.replace_with_real_file("lock.txt");
    root.project_file("lock.txt", "the project's own copy");

    let report = root.report(&baseline, Strictness::Lenient, &[]);

    assert!(
        mentions(&report, "`lock.txt` is a real file"),
        "{:?}",
        report.violations
    );
}

#[test]
fn a_link_that_resolves_outside_the_project_is_a_violation() {
    let root = Root::new();
    let baseline = root.baseline();
    std::fs::write(root.path().join("elsewhere.txt"), "x").unwrap();
    std::fs::remove_file(root.path().join("src.txt")).unwrap();
    symlink("elsewhere.txt", root.path().join("src.txt")).unwrap();

    let report = root.report(&baseline, Strictness::Lenient, &[]);

    assert!(mentions(&report, "outside"), "{:?}", report.violations);
}

#[test]
fn a_real_file_at_a_surfaced_name_doctor_does_not_explain_is_a_violation() {
    let root = Root::new();
    let baseline = root.baseline();
    root.replace_with_real_file("src.txt");

    let report = root.report(&baseline, Strictness::Lenient, &[]);

    assert!(
        mentions(&report, "`src.txt` is a real file"),
        "{:?}",
        report.violations
    );
}

#[test]
fn a_real_file_doctor_names_as_a_pending_write_is_accepted_only_leniently() {
    let root = Root::new();
    let baseline = root.baseline();
    root.replace_with_real_file("lock.txt");

    let lenient = root.report(&baseline, Strictness::Lenient, &[PENDING]);
    let strict = root.report(&baseline, Strictness::Strict, &[PENDING]);

    assert!(lenient.violations.is_empty(), "{:?}", lenient.violations);
    assert_eq!(
        lenient.classes.get("lock.txt"),
        Some(&Class::PendingAdoption)
    );
    assert!(
        mentions(&strict, "pending adoption"),
        "{:?}",
        strict.violations
    );
}

#[test]
fn a_project_file_the_root_holds_as_a_real_file_is_a_violation_though_it_was_never_linked() {
    let root = Root::new();
    let baseline = root.baseline();
    root.project_file("extra.txt", "project");
    std::fs::write(root.path().join("extra.txt"), "root").unwrap();

    let report = root.report(&baseline, Strictness::Lenient, &[]);

    assert!(
        mentions(&report, "`extra.txt` is a real file"),
        "{:?}",
        report.violations
    );
}

#[test]
fn a_surfaced_name_that_vanished_from_the_root_is_a_violation() {
    let root = Root::new();
    let baseline = root.baseline();
    std::fs::remove_file(root.path().join("src.txt")).unwrap();

    let report = root.report(&baseline, Strictness::Lenient, &[]);

    assert!(
        mentions(&report, "`src.txt` is gone"),
        "{:?}",
        report.violations
    );
}

#[test]
fn a_ledger_entry_for_a_file_the_project_does_not_hold_is_a_violation() {
    let root = Root::new();
    root.project_file(
        ".rwv-owned-digests",
        "{\"generated\":{\"lock.txt\":\"sha256:0\",\"gone.lock\":\"sha256:0\"}}",
    );

    let report = root.report(&root.baseline(), Strictness::Strict, &[]);

    assert!(mentions(&report, "`gone.lock`"), "{:?}", report.violations);
    assert!(!mentions(&report, "`lock.txt`"), "{:?}", report.violations);
}

#[test]
fn a_tool_output_directory_in_the_project_dir_is_never_a_source_of_surfaced_names() {
    let root = Root::new();
    std::fs::create_dir_all(root.path().join("projects/demo/node_modules")).unwrap();
    std::fs::write(root.path().join("projects/demo/node_modules/x"), "project").unwrap();
    std::fs::create_dir_all(root.path().join("node_modules")).unwrap();
    std::fs::write(root.path().join("node_modules/x"), "root").unwrap();

    let report = root.report(&root.baseline(), Strictness::Strict, &[]);

    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

#[test]
fn tool_output_directories_and_member_checkouts_are_not_walked() {
    let root = Root::new();
    std::fs::create_dir_all(root.path().join("node_modules/pkg")).unwrap();
    symlink("../../nowhere", root.path().join("node_modules/pkg/link")).unwrap();
    std::fs::create_dir_all(root.path().join("local/member/.git")).unwrap();
    symlink("nowhere", root.path().join("local/member/link")).unwrap();

    let report = root.report(&root.baseline(), Strictness::Strict, &[]);

    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

/// The doctor half: a weave rwv made, whose surfaced link is replaced by a
/// real file, is reported by doctor and so by the checker; unharmed, it is
/// clean.
#[test]
fn doctor_findings_outside_the_allow_list_are_violations() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(ws.join("projects")).unwrap();
    let init = common::rwv()
        .args(["init", "demo", "--history", "linear"])
        .current_dir(&ws)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "{}",
        String::from_utf8_lossy(&init.stderr)
    );
    let baseline = Baseline::capture(&ws, "demo");
    assert!(baseline.names().count() > 0, "init surfaces something");

    let clean = check(&ws, "demo", &baseline, Strictness::Strict, &[]);
    assert!(clean.violations.is_empty(), "{:?}", clean.violations);

    let name = baseline.names().next().unwrap().to_owned();
    std::fs::remove_file(ws.join(&name)).unwrap();
    std::fs::write(ws.join(&name), "occupant").unwrap();

    let broken = check(&ws, "demo", &baseline, Strictness::Lenient, &[]);
    assert!(
        mentions(&broken, "doctor reports"),
        "{:?}",
        broken.violations
    );

    let allowed = check(
        &ws,
        "demo",
        &baseline,
        Strictness::Lenient,
        &["is not a symlink"],
    );
    assert!(
        !mentions(&allowed, "doctor reports"),
        "{:?}",
        allowed.violations
    );
    assert!(
        mentions(&allowed, "is a real file"),
        "{:?}",
        allowed.violations
    );
}
