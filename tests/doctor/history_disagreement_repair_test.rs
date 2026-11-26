//! The advised repair of a `history-disagreement` doctor finding, run as
//! doctor prints it.

use std::path::{Path, PathBuf};

use crate::common;

use common::{git_in, PushWorkspace};

const LIB: &str = "github/acme/lib";

fn project_dir(w: &PushWorkspace, name: &str) -> PathBuf {
    w.workspace.join("projects").join(name)
}

fn second_project_recording(w: &PushWorkspace, name: &str, history: &str) -> PathBuf {
    let ours = std::fs::read_to_string(project_dir(w, &w.project_name).join("rwv.toml")).unwrap();
    let lib_entry = format!("[repositories.\"{LIB}\"]\n");
    let lib = &ours[ours.find(&lib_entry).unwrap()..];
    let lib = &lib[..lib[lib_entry.len()..]
        .find("[repositories.")
        .map_or(lib.len(), |end| end + lib_entry.len())];
    let dir = project_dir(w, name);
    std::fs::create_dir_all(&dir).unwrap();
    git_in(&dir, &["init", "-q", "-b", "main"]);
    git_in(&dir, &["config", "user.email", "test@test.com"]);
    git_in(&dir, &["config", "user.name", "Test"]);
    std::fs::write(
        dir.join("rwv.toml"),
        format!("history = \"{history}\"\n[repositories]\n{lib}"),
    )
    .unwrap();
    git_in(&dir, &["add", "-A"]);
    git_in(&dir, &["commit", "-qm", "project"]);
    common::record_trunk(&dir);
    dir
}

fn committed_manifest(dir: &Path) -> String {
    git_in(dir, &["show", "HEAD:rwv.toml"])
}

/// Two projects list `lib` and record `merge` and `linear` for it. Doctor
/// reports `history-disagreement` and advises `rwv branch set-history
/// --project <name> <h> --repo <m>`; run with the other project's name and
/// `merge`, it must commit that setting so doctor stops reporting the
/// disagreement. A verb that wrote nothing, or wrote the wrong project's file,
/// leaves the finding standing.
#[test]
fn the_advised_set_history_clears_the_disagreement() {
    let w = common::build_workspace("proj", &[("github/acme/app", "owned"), (LIB, "owned")]);
    let proj = project_dir(&w, &w.project_name);
    let other = second_project_recording(&w, "other", "linear");
    let text = std::fs::read_to_string(proj.join("rwv.toml")).unwrap();
    let lib_entry = format!("[repositories.\"{LIB}\"]\n");
    std::fs::write(
        proj.join("rwv.toml"),
        text.replace(&lib_entry, &format!("{lib_entry}history = \"merge\"\n")),
    )
    .unwrap();
    git_in(&proj, &["commit", "-qam", "lib history"]);

    let out = common::rwv()
        .args(["doctor", "--all"])
        .current_dir(&w.workspace)
        .output()
        .unwrap();
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(
        common::doctor_findings(&w.workspace)
            .iter()
            .any(|f| f.starts_with("history-disagreement")),
        "doctor reports the disagreement:\n{text}"
    );

    let advised = common::advised_command(&text, "rwv branch set-history")
        .replace("<name>", "other")
        .replace("<h>", "merge")
        .replace("<m>", LIB);
    let ran = common::run_advised(&advised, &w.workspace);
    assert!(
        ran.status.success(),
        "`{advised}` failed:\n{}",
        common::cli::describe(&ran)
    );

    assert!(
        !common::doctor_findings(&w.workspace)
            .iter()
            .any(|f| f.starts_with("history-disagreement")),
        "the advised repair clears the finding"
    );
    let committed = committed_manifest(&other);
    let member = &committed[committed
        .find(&format!("[repositories.\"{LIB}\"]"))
        .unwrap()..];
    assert!(
        member.contains("history = \"merge\""),
        "the setting is committed in the other project:\n{committed}"
    );
}
