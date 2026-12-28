//! A verb run from inside a project whose name has several parts, or from a
//! folder below it, acts on that project and does not take the first part of
//! its name for another one.

use crate::common;
use std::path::Path;

const MEMBER: &str = "github/acme/lib";

fn run(dir: &Path, args: &[&str]) -> (bool, String) {
    let out = common::rwv()
        .current_dir(dir)
        .args(args)
        .output()
        .expect("rwv runs");
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), shown)
}

#[test]
fn lock_and_status_run_from_a_two_part_project_and_from_below_it() {
    let ws = common::build_workspace("team/app", &[(MEMBER, "owned")]);
    let project = ws.workspace.join("projects/team/app");
    let below = project.join("docs/notes");
    std::fs::create_dir_all(&below).unwrap();

    for dir in [&project, &below] {
        for args in [&["lock"][..], &["status"][..]] {
            let (ok, shown) = run(dir, args);
            assert!(ok, "rwv {args:?} in {}: {shown}", dir.display());
            assert!(
                !shown.contains("CWD is inside") && !shown.contains("you are in projects/"),
                "rwv {args:?} in {}: {shown}",
                dir.display()
            );
        }
    }
}
