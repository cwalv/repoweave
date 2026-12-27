//! Only an unmarked key rwv authors holds the pen on `Cargo.toml`, and doctor
//! and the authoring verbs agree on it. With `resolver` and no `members` —
//! what disabling and re-enabling the integration leaves — the pen is rwv's:
//! doctor reports drift, and `doctor --fix` or the next authoring verb writes
//! `members` under the marker. With an unmarked `members`, every verb defers
//! to it, so `managed-file-user-held` stands until the operator hands the key
//! over. `.cargo/config.toml` splits the same way: an unmarked key rwv would
//! write is deferred to, and a file holding none of rwv's keys is drift that
//! `doctor --fix` writes them into.
//!
//! The defects pinned: a message naming a remedy that does nothing in the
//! state it is printed for, and either half of a take-over/defer split moving
//! without the other. Each remedy a message names is driven here to a cleared
//! finding, through the shipped binary.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::common;

const RESOLVER_ONLY: &str = "[workspace]\nresolver = \"2\"\n";

/// `members` names one of the two crates, so handing it over shows as the
/// second crate arriving; `resolver` is not the value rwv seeds, so a remedy
/// that keeps it is told apart from one that writes it back.
const UNMARKED_MEMBERS: &str = "[workspace]\n\
                                members = [\"github/acme/alpha\"]\n\
                                resolver = \"1\"\n\
                                \n\
                                [profile.release]\n\
                                opt-level = 3\n";

fn git_init_with_commit(dir: &Path) {
    common::git_in(dir, &["init", "--initial-branch=main"]);
    common::git_in(dir, &["config", "user.email", "test@test.com"]);
    common::git_in(dir, &["config", "user.name", "Test"]);
    common::git_in(dir, &["add", "-A"]);
    common::git_in(dir, &["commit", "-m", "init"]);
}

fn command(ws: &Path, path: Option<&OsStr>, args: &[&str]) -> std::process::Output {
    let mut cmd = common::rwv();
    cmd.args(args).current_dir(ws);
    if let Some(path) = path {
        cmd.env("PATH", path);
    }
    cmd.output().expect("rwv should run")
}

fn rwv(ws: &Path, path: Option<&OsStr>, args: &[&str]) {
    let output = command(ws, path, args);
    assert!(
        output.status.success(),
        "`rwv {}` failed:\n{}\n{}",
        args.join(" "),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Two owned crates in the active project `app`, nothing authored yet.
fn weave(root: &Path, cargo_settings: &str) -> PathBuf {
    let ws = root.join("ws");
    let project_dir = ws.join("projects/app");
    std::fs::create_dir_all(&project_dir).unwrap();

    let mut manifest = String::new();
    for crate_name in ["alpha", "beta"] {
        let member = ws.join("github/acme").join(crate_name);
        std::fs::create_dir_all(member.join("src")).unwrap();
        std::fs::write(
            member.join("Cargo.toml"),
            format!(
                "[package]\nname = \"{crate_name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"
            ),
        )
        .unwrap();
        std::fs::write(member.join("src/lib.rs"), "").unwrap();
        git_init_with_commit(&member);
        manifest.push_str(&format!(
            "[repositories.\"github/acme/{crate_name}\"]\n\
             type = \"git\"\n\
             url = \"https://github.com/acme/{crate_name}.git\"\n\
             branch = \"main\"\n\
             role = \"owned\"\n\n"
        ));
    }
    manifest.push_str("[integrations.cargo-workspace]\nenabled = true\n");
    manifest.push_str(cargo_settings);
    std::fs::write(project_dir.join("rwv.toml"), manifest).unwrap();
    git_init_with_commit(&project_dir);
    common::record_trunk(&project_dir);
    std::fs::write(ws.join(".rwv-active"), "app\n").unwrap();
    ws
}

fn set_cargo_enabled(ws: &Path, enabled: bool) {
    let manifest = ws.join("projects/app/rwv.toml");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let updated = text.replace(
        &format!("enabled = {}", !enabled),
        &format!("enabled = {enabled}"),
    );
    assert_ne!(updated, text, "fixture: cargo-workspace was not toggled");
    std::fs::write(&manifest, updated).unwrap();
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

/// Every cargo-workspace `managed-file-*` finding `rwv doctor --json` reports
/// on `file`, as `(kind, message)`.
fn findings_on(ws: &Path, path: Option<&OsStr>, file: &str) -> Vec<(String, String)> {
    let output = command(ws, path, &["doctor", "--json"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let json: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("doctor --json produced invalid JSON: {e}\n{stdout}"));
    json["issues"]
        .as_array()
        .expect("issues is an array")
        .iter()
        .filter(|issue| issue["integration"] == "cargo-workspace")
        .map(|issue| {
            (
                issue["kind"].as_str().unwrap().to_string(),
                issue["message"].as_str().unwrap().to_string(),
            )
        })
        .filter(|(kind, message)| kind.starts_with("managed-file-") && message.contains(file))
        .collect()
}

fn drift_message(ws: &Path, path: Option<&OsStr>, file: &str, state: &str) -> String {
    let findings = findings_on(ws, path, file);
    match findings.as_slice() {
        [(kind, message)] if kind == "managed-file-drift" => message.clone(),
        _ => panic!("{state}: expected one managed-file-drift finding, got {findings:?}"),
    }
}

fn user_held_message(ws: &Path, path: Option<&OsStr>, file: &str, state: &str) -> String {
    let findings = findings_on(ws, path, file);
    match findings.as_slice() {
        [(kind, message)] if kind == "managed-file-user-held" => message.clone(),
        _ => panic!("{state}: expected one managed-file-user-held finding, got {findings:?}"),
    }
}

fn assert_cleared(ws: &Path, path: Option<&OsStr>, file: &str, remedy: &str) {
    let findings = findings_on(ws, path, file);
    assert!(
        findings.is_empty(),
        "{remedy} must clear the finding, got {findings:?}"
    );
}

fn assert_members_handed_over(cargo_toml: &Path, remedy: &str) -> String {
    let text = read(cargo_toml);
    assert!(
        text.contains("# managed by rwv\nmembers = [\"github/acme/alpha\", \"github/acme/beta\"]"),
        "{remedy} must leave both crates in a marked `members`:\n{text}"
    );
    text
}

#[test]
fn doctor_fix_takes_over_a_resolver_only_cargo_toml_and_defers_to_unmarked_members() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path(), "");
    let cargo_toml = ws.join("projects/app/Cargo.toml");
    let file = "Cargo.toml";

    rwv(&ws, None, &["doctor", "--fix"]);
    set_cargo_enabled(&ws, false);
    rwv(&ws, None, &["materialize"]);
    assert_eq!(
        read(&cargo_toml),
        RESOLVER_ONLY,
        "disabling must strip `members` and leave the seeded resolver"
    );
    set_cargo_enabled(&ws, true);

    let drift = drift_message(&ws, None, file, "re-enabled over the seeded resolver");
    assert!(
        drift.contains("rwv doctor --fix"),
        "a resolver-only file's finding must name the repair that takes it over: {drift}"
    );
    rwv(&ws, None, &["materialize"]);
    assert_eq!(
        read(&cargo_toml),
        RESOLVER_ONLY,
        "materialize authors nothing, so it leaves the file for the repair it names"
    );
    rwv(&ws, None, &["doctor", "--fix"]);
    let taken = assert_members_handed_over(&cargo_toml, "`rwv doctor --fix`");
    assert!(taken.contains("resolver = \"2\""), "{taken}");
    assert_cleared(&ws, None, file, "`rwv doctor --fix`");

    std::fs::write(&cargo_toml, RESOLVER_ONLY).unwrap();
    rwv(
        &ws,
        None,
        &[
            "member",
            "set-role",
            "github/acme/beta",
            "fork",
            "--no-materialize",
        ],
    );
    let taken = assert_members_handed_over(&cargo_toml, "the authoring verb");
    assert!(taken.contains("resolver = \"2\""), "{taken}");
    assert_cleared(&ws, None, file, "the authoring verb");

    std::fs::write(&cargo_toml, RESOLVER_ONLY.replace("resolver = \"2\"\n", "")).unwrap();
    rwv(&ws, None, &["doctor", "--fix"]);
    let remedy = "deleting `resolver`, then `rwv doctor --fix`";
    assert_members_handed_over(&cargo_toml, remedy);
    assert_cleared(&ws, None, file, remedy);

    std::fs::write(&cargo_toml, UNMARKED_MEMBERS).unwrap();
    let project = cargo_toml.parent().unwrap();
    common::git_in(project, &["add", "Cargo.toml"]);
    common::commit_staged(project, "members of my own");
    let held = user_held_message(&ws, None, file, "an unmarked `members`");
    assert!(
        held.contains("An authoring verb leaves an unmarked `members` as it is")
            && held.contains("directly above `members`")
            && held.contains("delete `members` and `resolver`"),
        "an unmarked `members` finding must name the remedies that hand it over: {held}"
    );
    rwv(
        &ws,
        None,
        &[
            "member",
            "set-role",
            "github/acme/beta",
            "owned",
            "--no-materialize",
        ],
    );
    assert_eq!(
        read(&cargo_toml),
        UNMARKED_MEMBERS,
        "an authoring verb must defer to an unmarked `members`"
    );
    user_held_message(
        &ws,
        None,
        file,
        "an unmarked `members` after an authoring verb",
    );

    std::fs::write(
        &cargo_toml,
        UNMARKED_MEMBERS.replace("members =", "# managed by rwv\nmembers ="),
    )
    .unwrap();
    rwv(&ws, None, &["doctor", "--fix"]);
    let remedy = "the marker line, then `rwv doctor --fix`";
    let marked = assert_members_handed_over(&cargo_toml, remedy);
    assert!(
        marked.contains("resolver = \"1\"") && marked.contains("[profile.release]"),
        "{remedy} must keep the operator's resolver and tables:\n{marked}"
    );
    assert_cleared(&ws, None, file, remedy);

    std::fs::write(
        &cargo_toml,
        UNMARKED_MEMBERS
            .replace("members = [\"github/acme/alpha\"]\n", "")
            .replace("resolver = \"1\"\n", ""),
    )
    .unwrap();
    rwv(&ws, None, &["doctor", "--fix"]);
    let remedy = "deleting `members` and `resolver`, then `rwv doctor --fix`";
    let rewritten = assert_members_handed_over(&cargo_toml, remedy);
    assert!(
        rewritten.contains("resolver = \"2\"") && rewritten.contains("[profile.release]"),
        "{remedy} must write both keys back and keep the operator's tables:\n{rewritten}"
    );
    assert_cleared(&ws, None, file, remedy);
}

/// A config holding keys of the operator's may be tracked, so rwv never fits
/// the wrapper key into it: no verb writes there, and doctor reports nothing
/// for rwv to write.
///
/// Unix only: the `cargo` and `sccache` stand-ins are shebang scripts a child
/// resolves off `PATH`, the boundary `common::cargo_stand_in_path` states.
#[cfg(unix)]
#[test]
fn a_config_holding_the_operators_keys_is_left_to_the_operator() {
    const UNMARKED_WRAPPER: &str = "[net]\n\
                                    git-fetch-with-cli = true\n\
                                    \n\
                                    [build]\n\
                                    rustc-wrapper = \"other\"\n";

    let tmp = common::tempdir().unwrap();
    let ws = weave(tmp.path(), "rustc-wrapper = \"sccache\"\n");
    let bin = tmp.path().join("bin");
    let stand_in_path = common::cargo_stand_in_path(&bin);
    common::write_executable(&bin.join("sccache"), "#!/bin/sh\nexec \"$@\"\n");
    let path = Some(stand_in_path.as_os_str());
    let config = ws.join("projects/app/.cargo/config.toml");
    let file = "config.toml";

    rwv(&ws, path, &["doctor", "--fix"]);
    let keyless = UNMARKED_WRAPPER.replace("rustc-wrapper = \"other\"\n", "");
    for held in [UNMARKED_WRAPPER.to_owned(), keyless] {
        std::fs::write(&config, &held).unwrap();
        assert_cleared(&ws, path, file, "a config of the operator's");
        for verb in [
            &["doctor", "--fix"][..],
            &[
                "member",
                "set-role",
                "github/acme/beta",
                "fork",
                "--no-materialize",
            ],
            &["materialize"],
        ] {
            rwv(&ws, path, verb);
            assert_eq!(
                read(&config),
                held,
                "`rwv {}` must leave the operator's config as it is",
                verb.join(" ")
            );
        }
    }
}

/// `workspace-package` makes `package` a second key rwv authors, under the one
/// marker that covers `[workspace]`. Either key standing unmarked leaves the
/// file to the operator whole: an authoring verb adds neither beside it, and
/// the finding names both, so a `doctor --fix` that would defer is never what
/// it offers.
#[test]
fn an_unmarked_key_defers_every_key_rwv_authors_in_cargo_toml() {
    const PACKAGE_ONLY: &str = "[workspace]\n\
                                resolver = \"1\"\n\
                                \n\
                                [workspace.package]\n\
                                version = \"1.0.0\"\n";
    let file = "Cargo.toml";
    for (state, held, names) in [
        (
            "an unmarked `members`",
            UNMARKED_MEMBERS,
            "an unmarked `members` as it is, and writes none of `members` and `package`",
        ),
        (
            "an unmarked `package`",
            PACKAGE_ONLY,
            "an unmarked `package` as it is, and writes none of `members` and `package`",
        ),
    ] {
        let tmp = common::tempdir().unwrap();
        let ws = weave(tmp.path(), "workspace-package = true\n");
        let cargo_toml = ws.join("projects/app/Cargo.toml");
        rwv(&ws, None, &["doctor", "--fix"]);
        std::fs::write(&cargo_toml, held).unwrap();

        let said = user_held_message(&ws, None, file, state);
        assert!(said.contains(names), "{state}: {said}");

        rwv(
            &ws,
            None,
            &[
                "member",
                "set-role",
                "github/acme/beta",
                "fork",
                "--no-materialize",
            ],
        );
        assert_eq!(
            read(&cargo_toml),
            held,
            "{state}: an authoring verb must add no key of rwv's beside it"
        );
    }
}

/// A config holding none of rwv's keys holds no pen of the operator's: doctor
/// reports the keys rwv owes it as drift, and `doctor --fix` writes them in
/// beside the operator's own.
///
/// Unix only: the `cargo` stand-in is a shebang script a child resolves off
/// `PATH`, the boundary `common::cargo_stand_in_path` states.
#[cfg(unix)]
#[test]
fn a_config_holding_none_of_rwvs_keys_is_drift_doctor_fix_writes_them_into() {
    let tmp = common::tempdir().unwrap();
    let ws = weave(
        tmp.path(),
        "patch = \"derived\"\npatch-surface = \"cargo-config\"\n",
    );
    let alpha = ws.join("github/acme/alpha");
    std::fs::write(
        alpha.join("Cargo.toml"),
        "[package]\nname = \"alpha\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\nbeta = \"0.1\"\n",
    )
    .unwrap();
    common::git_in(&alpha, &["commit", "-qam", "alpha consumes beta"]);
    let bin = tmp.path().join("bin");
    let stand_in_path = common::cargo_stand_in_path(&bin);
    let path = Some(stand_in_path.as_os_str());
    let config = ws.join("projects/app/.cargo/config.toml");
    let file = "config.toml";

    rwv(&ws, path, &["doctor", "--fix"]);
    assert!(read(&config).contains("beta"), "{}", read(&config));

    let operators = "[net]\ngit-fetch-with-cli = true\n";
    std::fs::write(&config, operators).unwrap();
    let drift = drift_message(&ws, path, file, "a config holding none of rwv's keys");
    assert!(drift.contains("rwv doctor --fix"), "{drift}");

    rwv(&ws, path, &["doctor", "--fix"]);
    let written = read(&config);
    assert!(
        written.contains("git-fetch-with-cli = true")
            && written.contains("# managed by rwv")
            && written.contains("beta"),
        "`rwv doctor --fix` writes rwv's keys beside the operator's:\n{written}"
    );
    assert_cleared(&ws, path, file, "`rwv doctor --fix`");
}
