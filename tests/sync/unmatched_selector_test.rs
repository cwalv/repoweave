//! A `--repo` / `--role` that names no repo of the project is refused by every
//! verb that takes one, and the same verb acts once the selector names a member.

use clap::CommandFactory;
use repoweave::cli::Cli;
use repoweave::refusal::RefusalKind;

use crate::common;
use crate::common::cli::{refused, run};

const MEMBER: &str = "local/org/a";

const ACTS_ON_A_NEW_DIRECTORY: &str = "clone";

fn selector_verbs() -> Vec<String> {
    Cli::command()
        .get_subcommands()
        .filter(|verb| {
            verb.get_arguments()
                .any(|arg| arg.get_long() == Some("repo"))
        })
        .filter(|verb| verb.get_name() != ACTS_ON_A_NEW_DIRECTORY)
        .map(|verb| verb.get_name().to_owned())
        .collect()
}

/// What a verb prints when it acted on the one member.
fn acted_on_member(verb: &str) -> &'static str {
    match verb {
        "status" => MEMBER,
        "fetch" => "1 repo(s) fetched",
        "pull" => "1 repo(s)",
        "update" => "1 repo(s) ready",
        "push" => "pushed 1 member repo(s)",
        "lock" => "",
        other => {
            panic!("`rwv {other}` takes --repo; add what it prints on acting to acted_on_member")
        }
    }
}

/// Catches a verb that takes `--repo` or `--role` and exits 0 on a selector
/// naming nothing, as `rwv push --repo <typo>` reported "done".
#[test]
fn every_selector_verb_refuses_a_selector_naming_no_repo_and_acts_on_a_real_one() {
    let verbs = selector_verbs();
    assert!(verbs.len() >= 6, "{verbs:?}");
    for verb in verbs {
        let ws = common::build_workspace("alpha", &[(MEMBER, "owned")]);
        let member = ws.workspace.join(MEMBER);
        std::fs::write(member.join("unpublished.txt"), "x").unwrap();
        common::git_in(&member, &["add", "."]);
        common::git_in(&member, &["commit", "-m", "unpublished"]);
        let (_, bare) = &ws.manifest_bares[0];
        let project = ws.workspace.join("projects").join(&ws.project_name);
        common::fixture_lock(
            &project,
            &[(
                MEMBER,
                &common::file_url(bare),
                &common::git_in(&member, &["rev-parse", "HEAD"]),
            )],
        );
        common::git_in(&project, &["add", "."]);
        common::git_in(&project, &["commit", "-m", "relock"]);
        let typo = "local/org/nomatch";

        let out = run(&[&verb, "--repo", typo], &ws.workspace);
        let stderr = refused(&out, RefusalKind::SelectorMatchedNothing);
        assert!(
            stderr.contains(&format!("--repo {typo}")),
            "{verb}: {stderr}"
        );

        if verb != "lock" {
            let out = run(&[&verb, "--role", "fork"], &ws.workspace);
            let stderr = refused(&out, RefusalKind::SelectorMatchedNothing);
            assert!(stderr.contains("--role fork"), "{verb}: {stderr}");
        }

        let out = run(&[&verb, "--repo", MEMBER], &ws.workspace);
        assert!(
            out.status.success(),
            "{verb}: {}",
            common::cli::describe(&out)
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains(acted_on_member(&verb)),
            "{verb} did not act on {MEMBER}:\n{}",
            common::cli::describe(&out)
        );
    }
}

/// `update --remote` reads `--repo <m>:<branch>` as a branch of member `<m>`,
/// so the operand names `<m>`: catches a selector check that compares the
/// whole operand with member paths and refuses a branch of a real member,
/// and one that lets a branch of no member through.
#[test]
fn a_branch_operand_of_update_remote_names_its_member() {
    let ws = common::build_workspace("alpha", &[(MEMBER, "owned")]);
    let operand = format!("{MEMBER}:main");

    let out = run(&["update", "--remote", "--repo", &operand], &ws.workspace);
    let said = common::cli::describe(&out);
    assert!(!said.contains("selector-matched-nothing"), "{said}");

    let out = run(
        &["update", "--remote", "--repo", "local/org/none:main"],
        &ws.workspace,
    );
    refused(&out, RefusalKind::SelectorMatchedNothing);
}
