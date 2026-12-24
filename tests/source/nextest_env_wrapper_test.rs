//! `scripts/nextest-env.sh` hands a test binary one environment whatever its
//! caller exported: a home with an odd git config, `GIT_*` and `JJ_*`
//! variables, and a signing key, a commit template, another default branch
//! and autocrlf in them, change nothing the binary reads.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::common;

fn wrapper() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scripts/nextest-env.sh")
}

fn through_the_wrapper(odd_home: &std::path::Path, args: &[&str]) -> String {
    through_the_wrapper_with(odd_home, args, &[])
}

fn through_the_wrapper_with(
    odd_home: &std::path::Path,
    args: &[&str],
    extra_env: &[(&str, &std::path::Path)],
) -> String {
    let out = Command::new(wrapper())
        .args(args)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("TMPDIR", std::env::temp_dir())
        .env("HOME", odd_home)
        .env("XDG_CONFIG_HOME", odd_home.join(".config"))
        .env("GIT_CONFIG_GLOBAL", odd_home.join(".gitconfig"))
        .env("GIT_AUTHOR_NAME", "ambient author")
        .env("GIT_COMMITTER_EMAIL", "ambient@example.invalid")
        .env("JJ_CONFIG", odd_home.join("jj.toml"))
        .env("JJ_USER", "ambient jj")
        .envs(extra_env.iter().copied())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn odd_home() -> tempfile::TempDir {
    let home = common::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".config/git")).unwrap();
    std::fs::write(home.path().join("template.txt"), "template\n").unwrap();
    let odd = format!(
        "[init]\n\tdefaultBranch = trunk\n[core]\n\tautocrlf = true\n[user]\n\tname = ambient\n\temail = ambient@example.invalid\n\tsigningkey = DEADBEEF\n[commit]\n\tgpgsign = true\n\ttemplate = {}\n",
        home.path().join("template.txt").display()
    );
    std::fs::write(home.path().join(".gitconfig"), &odd).unwrap();
    std::fs::write(home.path().join(".config/git/config"), odd).unwrap();
    home
}

#[test]
fn the_git_config_a_test_reads_is_the_wrappers_not_the_callers() {
    let home = odd_home();
    for (key, expected) in [
        ("user.name", "rwv test"),
        ("user.email", "test@rwv.invalid"),
        ("user.signingkey", ""),
        ("commit.gpgsign", ""),
        ("commit.template", ""),
        ("core.autocrlf", ""),
        ("init.defaultbranch", ""),
    ] {
        let seen = through_the_wrapper(
            home.path(),
            &[
                "sh",
                "-c",
                &format!("git config --show-scope --get-all {key} || true"),
            ],
        );
        // An installed git may bring a file of its own, whose scope it calls system or unknown.
        let seen: Vec<&str> = seen
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(scope, _)| matches!(*scope, "global" | "local" | "worktree" | "command"))
            .map(|(_, value)| value)
            .collect();
        assert_eq!(seen.join("\n"), expected, "git config {key}");
    }
}

#[test]
fn no_git_or_jj_variable_reaches_the_test() {
    let home = odd_home();
    let seen = through_the_wrapper(home.path(), &["env"]);
    let leaked: Vec<&str> = seen
        .lines()
        .filter(|line| line.starts_with("JJ_") || line.starts_with("GIT_"))
        .filter(|line| !line.starts_with("GIT_CONFIG_GLOBAL="))
        .collect();
    assert!(leaked.is_empty(), "{leaked:?}");
}

#[test]
fn a_commit_made_by_a_test_has_the_fixed_identity_and_branch() {
    let home = odd_home();
    let repo = common::tempdir().unwrap();
    let shown = through_the_wrapper(
        home.path(),
        &[
            "sh",
            "-c",
            &format!(
                "cd '{0}' && git init -q . && git -c core.fsync=none commit -q --allow-empty -m m && git log -1 --format=%an:%ae",
                repo.path().display()
            ),
        ],
    );
    assert!(shown.starts_with("rwv test:test@rwv.invalid\n"), "{shown}");
}

#[test]
fn a_test_run_by_nextest_is_in_the_wrappers_home() {
    if std::env::var_os("NEXTEST").is_none() {
        return;
    }
    let home = std::env::var("HOME").unwrap();
    assert!(home.contains("rwv-nextest-home"), "HOME is {home}");
    for (name, _) in std::env::vars() {
        assert!(
            !name.starts_with("GIT_")
                || name == "GIT_CONFIG_GLOBAL"
                || (name == "GIT_CONFIG_SYSTEM"
                    && std::env::var_os("RWV_GATE_AMBIENT_GIT_CONFIG").is_some()),
            "{name} reached the test"
        );
        assert!(!name.starts_with("JJ_"), "{name} reached the test");
    }
}

fn autocrlf_through_the_wrapper(naming: Option<&str>) -> String {
    let home = odd_home();
    let converting = home.path().join("system-config");
    std::fs::write(&converting, "[core]\n\tautocrlf = true\n").unwrap();
    let extra: Vec<(&str, &Path)> = naming
        .map(|name| (name, converting.as_path()))
        .into_iter()
        .collect();
    through_the_wrapper_with(
        home.path(),
        &[
            "sh",
            "-c",
            "git config --system --get core.autocrlf || true",
        ],
        &extra,
    )
    .trim()
    .to_owned()
}

#[test]
fn a_system_config_the_gate_names_reaches_the_test_and_an_exported_one_does_not() {
    assert_eq!(
        autocrlf_through_the_wrapper(Some("RWV_GATE_AMBIENT_GIT_CONFIG")),
        "true"
    );
    assert_eq!(
        autocrlf_through_the_wrapper(Some("GIT_CONFIG_SYSTEM")),
        autocrlf_through_the_wrapper(None),
        "an exported GIT_CONFIG_SYSTEM reached the test"
    );
}

#[test]
fn the_ambient_autocrlf_stage_gives_its_tests_a_git_that_converts() {
    let Some(config) = std::env::var_os("RWV_GATE_AMBIENT_GIT_CONFIG") else {
        common::report_skip("not the ambient-autocrlf stage");
        return;
    };
    assert_eq!(
        std::env::var_os("GIT_CONFIG_SYSTEM"),
        Some(config),
        "the stage ran its tests without its system config"
    );
    let seen = crate::common::cleared_env::command("git")
        .args(["config", "--get", "core.autocrlf"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&seen.stdout).trim(),
        "true",
        "a git a test starts does not convert line endings in the ambient-autocrlf stage"
    );
}

#[test]
fn the_git_floor_stage_runs_its_tests_on_the_floor_git() {
    let Some(release) = std::env::var_os("RWV_GATE_GIT_FLOOR") else {
        common::report_skip("not the git-floor stage");
        return;
    };
    let seen = crate::common::cleared_env::command("git")
        .arg("version")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&seen.stdout).trim(),
        format!("git version {}", release.to_string_lossy()),
        "a git a test starts is not the floor git"
    );
}
