//! Snapshot test for `rwv --help` output.
//!
//! Pins the exact stdout from `rwv --help` so that accidental reordering,
//! addition, or removal of subcommands is caught by CI, and pins the shape
//! that keeps it scannable: every verb under one workflow group, a one-line
//! summary each, and the same order on the `rwv explain` index and in
//! `docs/reference/cli.md`.
//!
//! The "External commands" section appears in `--help` only when `rwv-*`
//! executables are found on PATH. This test pins the PATH to an empty
//! directory so the section is absent — preserving snapshot stability
//! independent of what the host has installed. A separate test (below)
//! verifies the section appears and contains the right content when a
//! fixture plugin is present.
//!
//! If the core help text legitimately changes (new command, updated
//! description), rebuild the binary, run `rwv --help` with an empty PATH,
//! and update the expected string here.

use crate::common;

// `tempfile` is a dev-dependency; no explicit `use` needed since we call it
// fully qualified in the test bodies.

#[test]
fn rwv_help_matches_snapshot_no_plugins() {
    let expected = "\
A cross-repo workspace manager

Usage: rwv [OPTIONS] [COMMAND]

Join a project:
  clone          Clone a project and each member at the commit `rwv.lock` pins
  init           Create a new project
  adopt          Move a project of another weave, with its clones, into this one

Work:
  workweave      Create, delete, or list workweaves
  status         Show each repo's state in this workspace
  log            Show each repo's log, or what a weave branch's pins lack
  branch         Create, record, list, rename or delete weave branches
  switch         Put the workspace on a weave branch, or detach it at a revision

Take in newer work:
  pull           Fetch, fast-forward the project branch, and update the members
  sync           Take the target's new work into this feature
  fetch          Fetch every remote's branches and tags into each repo
  update         Clone missing members and align every repo to `rwv.lock`
  cherry-pick    Port one project commit onto this feature

Land:
  land           Land this feature into the branch its record lands into
  lock           Record each member's checkout as its pin, moving pins forward only

Publish:
  push           Publish a weave branch: its members, its record, then the project branch

When an operation stops:
  abort          Roll the operation in progress back in every workspace it touched
  restore-point  List, show, restore, drop or prune restore points

Take back a finished one:
  undo           Take back the last finished verb, or the one a log entry names

Check the weave:
  doctor         Check the workspace for drift and convention violations

Configure a project:
  member         Add, remove, pin or configure a member repo
  integration    Turn an integration on or off, or set one of its keys
  activate       Make a project the active one and run its install hooks
  materialize    Settle drift and run install hooks for the presented project

Stop using rwv:
  leave          Stop using rwv and jj on repositories, and keep all work that stands

Agents and scripting:
  prime          Print workspace context for an agent's system prompt
  explain        Print the reference page for a verb, refusal or finding
  resolve        Print the weave root path
  completions    Generate shell completions
  setup          Register Claude Code hooks and settings for this user

Options:
  -C, --cwd <PATH>                 Run as if rwv were started in <PATH>
  -w, --workweave <PROJECT--NAME>  Address a workweave by name (<project>--<name>)
  -h, --help                       Print help
  -V, --version                    Print version

Run `rwv <verb> --help` for a verb's options, or `rwv explain <verb>` for its reference page.
";

    // Pin PATH to an empty directory so no `rwv-*` plugins are discovered
    // and the "External commands" section is absent from the output.
    let empty_dir = common::tempdir().expect("tempdir");
    common::rwv()
        .arg("--help")
        .env("PATH", empty_dir.path())
        .assert()
        .success()
        .stdout(expected);
}

/// When `rwv-*` executables are present on PATH the "External commands"
/// section appears after the core usage block, listing the verb as typed.
#[test]
fn rwv_help_external_commands_section_with_fixture_plugin() {
    let plugin_dir = common::tempdir().expect("tempdir");
    common::write_plugin(plugin_dir.path(), "rwv-myplugin", "echo hi\n", "echo hi\n");

    let out = common::rwv()
        .arg("--help")
        .env("PATH", plugin_dir.path())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("External commands"),
        "expected 'External commands' section in --help with fixture plugin: {text}"
    );
    assert!(
        text.lines().any(|l| l.trim() == "myplugin"),
        "expected the verb `myplugin` on a line of its own in --help: {text}"
    );
}

/// With an empty PATH (no plugins) the "External commands" section is absent.
#[test]
fn rwv_help_no_external_commands_section_with_empty_path() {
    let empty_dir = common::tempdir().expect("tempdir");
    let out = common::rwv()
        .arg("--help")
        .env("PATH", empty_dir.path())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8_lossy(&out);
    assert!(
        !text.contains("External commands"),
        "unexpected 'External commands' section with empty PATH: {text}"
    );
}

fn help_of(verb_path: &[String]) -> String {
    let empty_dir = common::tempdir().expect("tempdir");
    let out = common::rwv()
        .args(verb_path)
        .arg("--help")
        .env("PATH", empty_dir.path())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(out).expect("help is UTF-8")
}

fn subcommands_of(verb_path: &[String], help: &str) -> Vec<String> {
    if verb_path.is_empty() {
        return grouped_verbs().into_iter().map(str::to_owned).collect();
    }
    help.lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| *name != "help")
        .map(str::to_owned)
        .collect()
}

fn every_verb_path() -> Vec<Vec<String>> {
    let mut found = Vec::new();
    let mut pending = vec![Vec::<String>::new()];
    while let Some(path) = pending.pop() {
        for name in subcommands_of(&path, &help_of(&path)) {
            let mut child = path.clone();
            child.push(name);
            pending.push(child.clone());
            found.push(child);
        }
    }
    found.sort();
    found
}

/// A placeholder in a verb's help names what the operator types, in a word:
/// `<W>`, `<T>`, `<H>` and `<M=B>` made the reader open the source to learn
/// what to type. The population is every verb `rwv help` lists, down to
/// the subcommands of the subcommands, so a new verb is covered unasked.
#[test]
fn no_verb_help_names_a_placeholder_with_a_single_letter() {
    let verbs = every_verb_path();
    assert!(
        verbs.len() > 40,
        "the walk reached {} verbs; the help listing changed shape",
        verbs.len()
    );
    let placeholder = regex::Regex::new(r"<([^<>\s]*)>").expect("pattern");
    let mut offenders = Vec::new();
    for verb in &verbs {
        let help = help_of(verb);
        for found in placeholder.captures_iter(&help) {
            let spelled = &found[1];
            if spelled
                .split(|c: char| !c.is_alphanumeric())
                .any(|part| part.chars().count() == 1)
            {
                offenders.push(format!("rwv {}: <{spelled}>", verb.join(" ")));
            }
        }
    }
    offenders.sort();
    offenders.dedup();
    assert!(
        offenders.is_empty(),
        "single-letter placeholders in help:\n{}",
        offenders.join("\n")
    );
}

/// `branch set-mode` spells its positionals one way: its Arguments block
/// read `<W> <MODE>...` beside a Usage of `[W] <feature|declared>`, so the
/// block is not printed and the description says what each word is.
#[test]
fn branch_set_mode_spells_its_positionals_one_way() {
    let help = help_of(&["branch".to_owned(), "set-mode".to_owned()]);
    let usage = help
        .lines()
        .find(|line| line.starts_with("Usage:"))
        .expect("usage line");
    assert!(usage.contains("[BRANCH] <feature|declared>"), "{usage}");
    assert!(
        !help.lines().any(|line| line == "Arguments:"),
        "an Arguments block would spell the pair a second way:\n{help}"
    );
    assert!(
        help.contains("`[BRANCH]` is the branch to record")
            && help.contains("`<feature|declared>` is its mode"),
        "{help}"
    );
}

/// A file named `rwv-<version>` beside the current binary is no plugin: the
/// help lists only verbs that start with a letter, and typing the name refuses
/// as an unknown verb instead of running the old build.
#[test]
fn rwv_help_omits_a_versioned_build_and_dispatch_refuses_it() {
    let plugin_dir = common::tempdir().expect("tempdir");
    common::write_plugin(
        plugin_dir.path(),
        "rwv-0.25.0-1504",
        "echo ran\n",
        "echo ran\n",
    );
    common::write_plugin(plugin_dir.path(), "rwv-myplugin", "echo hi\n", "echo hi\n");

    let out = common::rwv()
        .arg("--help")
        .env("PATH", plugin_dir.path())
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8_lossy(&out);
    assert!(
        text.lines().any(|l| l.trim() == "myplugin"),
        "the letter-initial plugin is listed: {text}"
    );
    assert!(
        !text.contains("0.25.0-1504"),
        "a versioned build is not listed as a plugin: {text}"
    );

    let out = common::rwv()
        .arg("0.25.0-1504")
        .env("PATH", plugin_dir.path())
        .assert()
        .failure()
        .get_output()
        .clone();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stdout.contains("ran"),
        "the versioned build must not run: {stdout}"
    );
    assert!(
        stderr.contains("unknown verb `0.25.0-1504`") && stderr.contains("starts with a letter"),
        "refusal names the rule: {stderr}"
    );
}

fn grouped_verbs() -> Vec<&'static str> {
    repoweave::cli::VERB_GROUPS
        .iter()
        .flat_map(|(_, verbs)| verbs.iter().copied())
        .collect()
}

/// Every verb clap knows is listed under exactly one group, so a verb added
/// to the enum cannot go missing from `rwv --help`.
#[test]
fn every_verb_is_in_exactly_one_help_group() {
    use clap::CommandFactory;
    let mut grouped = grouped_verbs();
    let count = grouped.len();
    grouped.sort_unstable();
    grouped.dedup();
    assert_eq!(grouped.len(), count, "a verb is listed in two groups");
    let mut known: Vec<String> = repoweave::cli::Cli::command()
        .get_subcommands()
        .map(|sc| sc.get_name().to_owned())
        .collect();
    known.sort_unstable();
    assert_eq!(grouped, known);
}

/// Each summary `rwv --help` prints is one short sentence; the rest of a
/// verb's description belongs to `rwv <verb> --help`.
#[test]
fn every_help_summary_is_one_short_line() {
    use clap::CommandFactory;
    let cli = repoweave::cli::Cli::command();
    for verb in grouped_verbs() {
        let about = cli
            .find_subcommand(verb)
            .and_then(clap::Command::get_about)
            .map(ToString::to_string)
            .unwrap_or_default();
        assert!(
            !about.is_empty() && about.len() <= 72 && !about.contains(". "),
            "`{verb}` summary is not one short sentence ({} chars): {about}",
            about.len()
        );
    }
}

/// The `rwv explain` index serves its verbs in the help's group order, its
/// bundled plugins after them.
#[test]
fn explain_index_follows_the_help_order() {
    let grouped = grouped_verbs();
    let explained: Vec<&str> = repoweave::explain::known_verbs().collect();
    let core: Vec<&str> = explained
        .iter()
        .copied()
        .take_while(|verb| grouped.contains(verb))
        .collect();
    let in_order: Vec<&str> = grouped
        .iter()
        .copied()
        .filter(|verb| explained.contains(verb))
        .collect();
    assert_eq!(core, in_order, "explain's core verbs follow the help order");
    assert!(
        explained[core.len()..]
            .iter()
            .all(|verb| !grouped.contains(verb)),
        "only bundled plugins follow the core verbs: {explained:?}"
    );
}

/// `docs/reference/cli.md` documents the verbs in the help's group order.
#[test]
fn cli_reference_follows_the_help_order() {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/reference/cli.md"),
    )
    .expect("read cli.md");
    let mut documented: Vec<&str> = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.starts_with("```") {
            fenced = !fenced;
        }
        let Some(rest) = (!fenced).then(|| line.strip_prefix("### `rwv ")).flatten() else {
            continue;
        };
        let verb = rest
            .split(|c: char| !(c.is_ascii_lowercase() || c == '-'))
            .next()
            .unwrap_or_default();
        if documented.last() != Some(&verb) {
            documented.push(verb);
        }
    }
    assert_eq!(documented, grouped_verbs());
}
