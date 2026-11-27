//! A hook whose tool is not on `PATH` is skipped with a warning that names the
//! tool its integration declares, for every integration whose hook shells out.
//!
//! The regression it closes: a hook returned `ToolMissing` with a string it
//! typed itself, so its warning named whatever that string said, and only
//! `npm-workspaces`' hook had a test that read the warning back.
//!
//! The expectation is the table below, what each ecosystem's install tool is
//! called, not the declaration under test. Each fixture is a weave whose member
//! carries the ecosystem's manifest, activated with a `PATH` holding only git, so
//! the hook runs, finds no tool of its own, and the verb must still succeed.

use crate::common;

use std::path::Path;

struct Case {
    integration: &'static str,
    tool: &'static str,
    member_file: &'static str,
    member_text: &'static str,
    enabled_by_default: bool,
}

const CASES: &[Case] = &[
    Case {
        integration: "npm-workspaces",
        tool: "npm",
        member_file: "package.json",
        member_text: "{\"name\": \"m\", \"version\": \"1.0.0\"}\n",
        enabled_by_default: true,
    },
    Case {
        integration: "pnpm-workspaces",
        tool: "pnpm",
        member_file: "package.json",
        member_text: "{\"name\": \"m\", \"version\": \"1.0.0\"}\n",
        enabled_by_default: false,
    },
    Case {
        integration: "uv-workspace",
        tool: "uv",
        member_file: "pyproject.toml",
        member_text: "[project]\nname = \"m\"\nversion = \"0.1.0\"\n",
        enabled_by_default: true,
    },
    Case {
        integration: "cargo-workspace",
        tool: "cargo",
        member_file: "Cargo.toml",
        member_text: "[package]\nname = \"m\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        enabled_by_default: true,
    },
];

fn weave(root: &Path, case: &Case) -> std::path::PathBuf {
    let ws = root.join("ws");
    let project_dir = ws.join("projects/app");
    std::fs::create_dir_all(&project_dir).unwrap();

    let member = ws.join("github/org/m");
    std::fs::create_dir_all(member.join("src")).unwrap();
    std::fs::write(member.join(case.member_file), case.member_text).unwrap();
    std::fs::write(member.join("src/lib.rs"), "").unwrap();

    let mut enable = if case.enabled_by_default {
        String::new()
    } else {
        format!("\n[integrations.{}]\nenabled = true\n", case.integration)
    };
    let builtin = repoweave::integrations::builtin_integrations();
    let this = builtin
        .iter()
        .find(|i| i.name() == case.integration)
        .expect("a case names a built-in integration");
    for rival in builtin
        .iter()
        .filter(|other| repoweave::integration_runner::are_rivals(this.as_ref(), other.as_ref()))
    {
        enable.push_str(&format!(
            "\n[integrations.{}]\nenabled = false\n",
            rival.name()
        ));
    }
    std::fs::write(
        project_dir.join("rwv.toml"),
        format!(
            "[repositories.\"github/org/m\"]\ntype = \"git\"\nurl = \"https://github.com/org/m.git\"\nbranch = \"main\"\nrole = \"owned\"\n{enable}"
        ),
    )
    .unwrap();

    let ctx = repoweave::workspace::WorkspaceContext::resolve_invocation(&ws, None).unwrap();
    repoweave::activate::activate_intent_with_options(
        &repoweave::manifest::ProjectName::new("app").unwrap(),
        &ctx,
        repoweave::activate::ActivateOptions {
            no_materialize: true,
            ..Default::default()
        },
    )
    .expect("intent activation authors the integration's files");
    ws
}

#[test]
fn a_hook_that_cannot_find_its_tool_names_the_tool_its_integration_declares() {
    let mut failures = Vec::new();

    for case in CASES {
        let tmp = common::tempdir().unwrap();
        let ws = weave(tmp.path(), case);
        let git_only_bin = common::tool_only_bin("git");

        let output = common::rwv()
            .args(["activate", "app"])
            .env("PATH", &git_only_bin)
            .current_dir(&ws)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);

        let expected = format!(
            "[warning: tool-missing] {}: {} is not on PATH, so this integration's install hook did not run",
            case.integration, case.tool
        );
        if !output.status.success() {
            failures.push(format!(
                "{}: a missing tool is a warning, not a failure; got:\n{stderr}",
                case.integration
            ));
        } else if !stderr.contains(&expected) {
            failures.push(format!(
                "{}: expected `{expected}`; got:\n{stderr}",
                case.integration
            ));
        }
    }

    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
