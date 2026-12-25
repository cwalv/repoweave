//! The claims `docs/reference/vcs-errors.md` makes about `checkout-unreadable`,
//! `vcs-failed` and an ambiguous `refused`, driven through the shipped binary.

use std::path::PathBuf;

use crate::common;

const LIB: &str = "github/acme/lib";

fn weave() -> (common::PushWorkspace, PathBuf, PathBuf) {
    let ws = common::build_workspace("app", &[(LIB, "owned")]);
    let root = ws.workspace.clone();
    let lib = common::under(&root, LIB);
    (ws, root, lib)
}

fn stderr_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A `.git` entry the VCS cannot read stops `rwv update` naming the checkout
/// as unreadable, for an empty `.git` directory and for a `.git` file naming a
/// directory that is gone alike. Removing only the entry leaves files with no
/// records and does not clear it; removing the member's directory lets
/// `rwv update` clone it again.
#[test]
fn an_unreadable_git_entry_stops_update_and_removing_the_member_directory_clears_it() {
    for spelling in ["empty-directory", "file-naming-a-gone-directory"] {
        let (_ws, root, lib) = weave();
        let head = common::git_in(&lib, &["rev-parse", "HEAD"]);
        std::fs::remove_dir_all(lib.join(".git")).unwrap();
        match spelling {
            "empty-directory" => std::fs::create_dir(lib.join(".git")).unwrap(),
            _ => std::fs::write(lib.join(".git"), "gitdir: /nonexistent/gone\n").unwrap(),
        }

        let stopped = common::cli::run(&["update"], &root);
        assert!(
            !stopped.status.success(),
            "{spelling}: {}",
            common::cli::describe(&stopped)
        );
        let text = stderr_of(&stopped);
        assert!(
            common::says(
                &text,
                &format!(
                    "{} is meant to be a checkout and its records do not read",
                    lib.display()
                )
            ),
            "{spelling}: {text}"
        );

        std::fs::remove_dir_all(lib.join(".git"))
            .or_else(|_| std::fs::remove_file(lib.join(".git")))
            .unwrap();
        let entry_only = common::cli::run(&["update"], &root);
        assert!(
            !entry_only.status.success(),
            "{spelling}: removing only the entry must not read as cleared: {}",
            common::cli::describe(&entry_only)
        );

        std::fs::remove_dir_all(&lib).unwrap();
        common::cli::succeed(&["update"], &root);
        assert_eq!(
            common::git_in(&lib, &["rev-parse", "HEAD"]),
            head,
            "{spelling}"
        );
    }
}

/// With git unable to start after rwv's own check of it passed, the failure
/// is a `vcs-failed` one: `what` names the command attempted and `detail` is
/// the operating system's account, and it is not read as a checkout whose
/// records do not read (whose exit would delete a healthy checkout).
#[cfg(not(feature = "jj-engine"))]
#[cfg(unix)]
#[test]
fn git_that_stops_starting_mid_run_is_vcs_failed_with_the_operating_systems_account() {
    let (Some(git), Some(rm), Some(chmod)) = (
        common::resolve_tool_or_skip("git"),
        common::resolve_tool_or_skip("rm"),
        common::resolve_tool_or_skip("chmod"),
    ) else {
        return;
    };
    for (after_first_call, detail) in [
        (
            format!("{} -f \"$0\"", rm.display()),
            "No such file or directory",
        ),
        (
            format!("{} 644 \"$0\"", chmod.display()),
            "Permission denied",
        ),
    ] {
        let (_ws, root, _lib) = weave();
        let bin = root.join("shim");
        std::fs::create_dir(&bin).unwrap();
        common::write_program(
            &bin.join("git"),
            format!(
                "#!/bin/sh\n{after_first_call}\nexec {} \"$@\"\n",
                git.display()
            )
            .as_bytes(),
            0o755,
        );
        let out = common::rwv()
            .env("PATH", &bin)
            .arg("update")
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{}", common::cli::describe(&out));
        let text = stderr_of(&out);
        assert!(text.contains("failed to spawn git"), "{detail}: {text}");
        assert!(common::says(&text, detail), "{detail}: {text}");
        assert!(!text.contains("records do not read"), "{detail}: {text}");
    }
}
