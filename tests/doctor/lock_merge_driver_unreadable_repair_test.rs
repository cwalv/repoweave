//! `lock-merge-driver-unreadable`: report-only, its advice manual: the
//! `error` names what git could not read, and once it reads, doctor is rerun.

use crate::common;

fn kinds(cwd: &std::path::Path) -> Vec<String> {
    common::doctor_findings(cwd)
        .into_iter()
        .map(|finding| finding.split(' ').next().unwrap().to_owned())
        .collect()
}

/// A project repo whose config includes a file with a syntax error cannot
/// have its lock merge driver setup read. Doctor reports
/// `lock-merge-driver-unreadable` with git's complaint, naming the file; the
/// manual action is to make that file readable. Rerun, doctor must report the
/// real answer, not the unreadable finding. A finding that stuck after the file read
/// would be a stale answer.
#[test]
fn doctor_reads_the_lock_merge_driver_once_the_config_git_names_reads() {
    let w = common::build_workspace("proj", &[("github/acme/app", "owned")]);
    let git_dir = w
        .workspace
        .join("projects")
        .join(&w.project_name)
        .join(".git");
    let mut config = std::fs::read_to_string(git_dir.join("config")).unwrap();
    config.push_str("[include]\n\tpath = broken.cfg\n");
    std::fs::write(git_dir.join("config"), config).unwrap();
    std::fs::write(git_dir.join("broken.cfg"), "[bad\n").unwrap();

    let out = common::cli::run(&["doctor", "--all", "--json"], &w.workspace);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let finding = json["violations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["kind"] == "lock-merge-driver-unreadable")
        .unwrap_or_else(|| panic!("doctor reports it:\n{}", common::cli::describe(&out)));
    let error = finding["error"].as_str().unwrap();
    let named = error
        .split("in file ")
        .nth(1)
        .unwrap_or_else(|| panic!("git names the file in: {error}"))
        .trim();

    std::fs::write(git_dir.parent().unwrap().join(named), "[bad]\n").unwrap();

    let after = kinds(&w.workspace);
    assert!(
        !after.contains(&"lock-merge-driver-unreadable".to_owned()),
        "rerun doctor reads the setup: {after:?}"
    );
}
