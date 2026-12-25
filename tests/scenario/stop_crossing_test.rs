//! The crossing of a stop: its kind read from what stands there, every trial
//! run from the stop as it stood, and the sandbox put back byte for byte.

use std::collections::BTreeMap;
use std::path::Path;

use crate::common;
use common::scenario_invariants::{self as invariants, Allowance};
use common::scenario_runner::scenario_stops::{self as stops, Act, Way};
use common::scenario_runner::{self as runner, Exit, Scenario, Step};
use common::scenario_sandbox::{Repo, Sandbox, Seed};
use common::scenario_steps::{a, create, ww};

/// A seat with two commits to `app`, the first changing `x.txt` as main's last
/// does, the second adding `y.txt`, stopped by a linear sync on that conflict.
fn stopped_sync() -> Sandbox {
    let seed = || Seed::default().history("linear");
    let sb = Sandbox::new(seed());
    runner::run_in(
        &sb,
        Scenario {
            name: "a seat and main that both change x.txt in app",
            seed: seed(),
            steps: vec![
                create("w"),
                Step::commit_file(&ww("w"), Repo::App, "seat-x", "x.txt", "seat\n"),
                Step::commit_file(&ww("w"), Repo::App, "seat-y", "y.txt", "seat\n"),
                Step::rwv(&ww("w"), &["lock", "--commit"]).expect(Exit::Succeeds),
                Step::commit_file(&a(), Repo::App, "main-x", "x.txt", "main\n"),
                Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
            ],
        },
    )
    .assert_green();
    let out = sb.rwv(&sb.place_root(&ww("w")), &["sync"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "the sync stops:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    sb
}

/// Every path under `root` with what it holds: a file's bytes and whether it
/// is read-only, a link's target, or that it is a directory.
fn tree(root: &Path) -> BTreeMap<String, String> {
    let mut listed = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let rel = path.strip_prefix(root).unwrap().display().to_string();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            let held = if meta.file_type().is_symlink() {
                format!("link to {}", std::fs::read_link(&path).unwrap().display())
            } else if meta.is_dir() {
                pending.push(path);
                "directory".to_owned()
            } else {
                format!(
                    "file, read-only {}: {:?}",
                    meta.permissions().readonly(),
                    std::fs::read(&path).unwrap()
                )
            };
            listed.insert(rel, held);
        }
    }
    listed
}

#[test]
fn a_stop_is_crossed_by_its_kind_and_the_sandbox_is_put_back_as_it_stood() {
    let sb = stopped_sync();
    let before = tree(&sb.root);
    let at_stop = invariants::snapshot(&sb);
    let allowed = stops::Allowed {
        continued: Allowance::default(),
        aborted: Allowance::default(),
    };
    let ran = stops::trials(&sb, "sync", &allowed, &at_stop, |_| true);
    let kinds: Vec<String> = ran.iter().map(|t| t.kind.to_string()).collect();
    assert!(
        !kinds.is_empty() && kinds.iter().all(|k| k == "sync rebase member replay"),
        "{kinds:?}"
    );
    for (act, way) in [
        (Act::Nothing, Way::Continue),
        (Act::Nothing, Way::Abort),
        (Act::ResetHard, Way::Continue),
        (Act::RebaseSkip, Way::Continue),
        (Act::CheckoutDeleted, Way::Abort),
        (Act::OneSideTaken, Way::Abort),
        (Act::StagedThenSaved, Way::Continue),
        (Act::StagedThenSaved, Way::Abort),
        (Act::EmptyInTheWay, Way::Continue),
        (Act::EmptyInTheWay, Way::Abort),
        (Act::BeginningInTheWay, Way::Continue),
        (Act::BeginningInTheWay, Way::Abort),
    ] {
        assert!(
            ran.iter().any(|t| t.act == act && t.way == way),
            "no trial of {act}, then {way}"
        );
    }
    assert!(
        !ran.iter().any(|t| t.act == Act::MergeAbort),
        "git refuses a merge abort in a rebase, so its ways on are nothing at all's"
    );
    assert!(
        !ran.iter().any(|t| t.act == Act::DetachedLook),
        "git refuses a switch in a rebase"
    );
    let failed: Vec<&String> = ran
        .iter()
        .filter(|t| t.failed())
        .map(|t| &t.label)
        .collect();
    assert!(failed.is_empty(), "{failed:?}");
    let after = tree(&sb.root);
    let moved: Vec<&String> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .collect();
    assert!(moved.is_empty(), "not put back as it stood: {moved:?}");
}

#[test]
fn a_way_on_is_read_from_a_line_that_is_one_or_from_backticks() {
    let printed = "rwv land: composing this workspace onto main...\n\
                   To resolve the conflict:\n\
                   \x20   git -C /w/app add -- x.txt\n\
                   then resume (repos already composed are left as they are):\n\
                   rwv land --continue\n\
                   \n\
                   If you'd rather roll everything back: `rwv abort`.\n\
                   \n\
                   rwv explain op-parked\n";
    let words = |text: &str| {
        text.split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let rwv = |text: &str| Some(stops::Printed::Rwv(words(text)));
    assert_eq!(stops::way_printed(printed, &[]), rwv("abort"));
    let without_abort = printed.replace("`rwv abort`", "nothing");
    assert_eq!(
        stops::way_printed(&without_abort, &[]),
        Some(stops::Printed::Git(words("-C /w/app add -- x.txt")))
    );
    assert_eq!(
        stops::way_printed(&without_abort, &[words("git -C /w/app add -- x.txt")]),
        rwv("land --continue")
    );
    assert_eq!(
        stops::way_printed(
            &without_abort,
            &[
                words("git -C /w/app add -- x.txt"),
                words("land --continue")
            ]
        ),
        None
    );
    assert_eq!(
        stops::way_printed("run `rwv sync --take-as-finished <repo>`\n", &[]),
        None
    );
    assert_eq!(
        stops::way_printed("add `[repositories]`, as `rwv init` writes it\n", &[]),
        None
    );
    assert_eq!(
        stops::way_printed(
            "  rwv -C /w/a sync --continue\n  rwv -C /w/a abort\n",
            &[words("sync --continue")]
        ),
        rwv("-C /w/a abort")
    );
}

#[test]
fn every_line_of_the_known_failures_list_is_read_by_its_group() {
    let rows = common::known_failures::parse(include_str!("../known-failures.tsv"))
        .unwrap_or_else(|why| panic!("{why}"));
    let of = |group: &str| {
        rows.iter()
            .filter(|row| row.group == group && row.applies_here())
            .count()
    };
    assert_eq!(
        common::scenario_runner::scenario_stops::listed_known_failures(),
        of("stops")
    );
    assert_eq!(
        common::scenario_content::known_losses().len(),
        of("content")
    );
    let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let unread: Vec<_> = rows
        .iter()
        .map(|row| row.group.as_str())
        .filter(|group| !common::known_failures::GROUPS.contains(group))
        .filter(|group| *group != "lib" && !tests.join(group).join("main.rs").is_file())
        .collect();
    assert!(
        unread.is_empty(),
        "neither a group the harness reads nor a test binary: {unread:?}"
    );
}

#[test]
fn a_list_line_that_does_not_read_is_refused_and_a_line_is_not_listed_twice() {
    let line = |cause: &str| format!("stops a/b\tgit\tboth\talways\t{cause}\n");
    assert!(common::known_failures::parse(&line("rwv-ab1.2: x")).is_ok());
    assert!(common::known_failures::parse(&line("no id here")).is_err());
    assert!(common::known_failures::parse("sync a_test::a\tjj\tboth\talways\tno id\n").is_ok());
    assert!(common::known_failures::parse(&line("rwv-ab1.2: x").repeat(2)).is_err());
    assert!(common::known_failures::parse("stops a/b\tgit\tboth\talways\n").is_err());
}
