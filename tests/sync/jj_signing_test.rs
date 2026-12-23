//! `rwv sync` where git signs the commits made in a member and the key
//! refuses: it stops with the branch where it was, says why, and both ways on
//! that it names work.

use crate::common;
use crate::common::cleared_env::fresh_home;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

const APP: &str = "github/acme/app";
const PUBLIC_KEY: &str = "ssh-ed25519 AAAA me";

/// Signs as ssh-keygen does, with no key, while a file `touched` is beside it.
const SIGNER: &str = r#"#!/bin/sh
here=$(dirname "$0")
[ -e "$here/touched" ] || { echo "the key was not touched" >&2; exit 1; }
cat > /dev/null
cat "$4" >> "$here/uses"
printf '%s\n' '-----BEGIN SSH SIGNATURE-----' x '-----END SSH SIGNATURE-----'
"#;

fn commit(repo: &Path, name: &str) {
    std::fs::write(repo.join(name), name).unwrap();
    common::git_in(repo, &["add", name]);
    common::git_in(repo, &["commit", "-q", "-m", name]);
}

/// A signer whose key is named by a path below the home, set for `app`.
fn sign_in(app: &Path, signer: &Path) {
    std::fs::create_dir(signer).unwrap();
    let program = signer.join("sign");
    std::fs::write(&program, SIGNER).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(fresh_home().join("key.pub"), format!("{PUBLIC_KEY}\n")).unwrap();
    for (key, value) in [
        ("commit.gpgSign", "true"),
        ("gpg.format", "ssh"),
        ("gpg.ssh.program", program.to_str().unwrap()),
        ("user.signingKey", "~/key.pub"),
    ] {
        common::git_in(app, &["config", key, value]);
    }
}

#[test]
fn a_sync_whose_key_refuses_is_aborted_or_continued_with_every_commit() {
    let weave = common::build_workspace("proj", &[(APP, "owned")]);
    let root = weave.workspace.parent().unwrap();
    common::cli::succeed(
        &["workweave", "create", "--project", "proj", "seat"],
        &weave.workspace,
    );
    let seat: PathBuf = root.join(".workweaves/proj--seat");
    let app = seat.join(APP);
    commit(&app, "mine");
    common::cli::succeed(&["lock", "--commit"], &seat);
    commit(&weave.workspace.join(APP), "ahead");
    common::cli::succeed(&["lock", "--commit"], &weave.workspace);
    let signer = root.join("signer");
    sign_in(&app, &signer);
    let stands = || {
        [
            common::git_in(&app, &["rev-parse", "HEAD"]),
            common::git_in(&app, &["symbolic-ref", "HEAD"]),
            common::git_in(&app, &["status", "--porcelain"]),
        ]
    };
    let before = stands();

    for aborts in [true, false] {
        let out = common::cli::run(&["sync"], &seat);
        let said = common::cli::describe(&out);
        assert!(!out.status.success(), "{said}");
        assert!(said.contains("the key was not touched"), "{said}");
        assert!(said.contains("rwv sync --continue"), "{said}");
        assert!(said.contains("rwv abort"), "{said}");
        assert_eq!(stands(), before, "{said}");
        if aborts {
            common::cli::succeed(&["abort"], &seat);
            assert_eq!(stands(), before);
        }
    }
    std::fs::write(signer.join("touched"), "").unwrap();
    common::cli::succeed(&["sync", "--continue"], &seat);

    assert_eq!(
        common::git_in(&app, &["log", "-2", "--format=%s"]),
        "mine\nahead"
    );
    let made = common::git_in(&app, &["cat-file", "commit", "HEAD"]);
    assert!(made.contains("\ngpgsig "), "{made}");
    let uses = std::fs::read_to_string(signer.join("uses")).unwrap();
    assert_eq!(uses, format!("{PUBLIC_KEY}\n"));
}
