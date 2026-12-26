//! The commands and names a refusal prints for a project of several parts are
//! those that run as typed.

use crate::common;

const SHAPES: [&str; 3] = ["app", "a/b", "a/b/c"];

fn refusal(project: &str, args: &[&str], damage: impl Fn(&std::path::Path)) -> String {
    let ws = common::build_workspace(project, &[("github/acme/lib", "owned")]);
    damage(&ws.workspace.join("projects").join(project));
    let out = common::rwv()
        .current_dir(&ws.workspace)
        .args(args)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{project} {args:?} must refuse");
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn an_unreadable_ledger_names_the_project_to_activate_whole() {
    for project in SHAPES {
        let ledger_said = refusal(
            project,
            &["workweave", "create", "--project", project, "w"],
            |dir| {
                std::fs::write(dir.join(".rwv-owned-digests"), "{ not json").unwrap();
            },
        );
        assert!(
            ledger_said.contains(&format!("`rwv activate {project}`")),
            "{project}: {ledger_said}"
        );
    }
}

#[test]
fn an_unparseable_lock_names_the_project_to_write_it_afresh_whole() {
    for project in SHAPES {
        let lock_said = refusal(project, &["switch", "main"], |lock_dir| {
            // raw lock bytes: a lock that does not parse, which the builder cannot write.
            std::fs::write(lock_dir.join("rwv.lock"), "{ not json").unwrap();
        });
        assert!(
            lock_said.contains(&format!("rwv lock --commit --project {project}`")),
            "{project}: {lock_said}"
        );
    }
}
