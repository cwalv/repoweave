//! What a plan judges was asked for first, **by error code**: the `compile_fail`
//! doctests beside `surfaced_links_asked` show that such code doesn't compile,
//! and not why.

use crate::common;

use common::compile_probe::{assert_fails_with, compile};

fn judging(body: &str) -> String {
    format!(
        "use repoweave::owned_state::surfaced_links_asked;
         use repoweave::plan::snapshot::{{Asked, Snapshot}};
         use std::path::Path;
         pub fn judges(asking: &Snapshot<'_>, dir: &Path) {{ {body} }}"
    )
}

#[test]
fn a_judge_that_the_snapshot_gives_what_was_asked_compiles() {
    let (compiled, stderr) = compile(&judging(
        "let _: Option<&Asked> = None;
         let _ = asking.judged(&|asked| surfaced_links_asked(asked, dir));",
    ));
    assert!(compiled, "control snippet must compile; got:\n{stderr}");
}

#[test]
fn nothing_is_judged_without_what_was_asked() {
    assert_fails_with(
        "E0308",
        "a snapshot says nothing of what was asked before",
        &judging("let _ = surfaced_links_asked(asking, dir);"),
    );
}

#[test]
fn nobody_but_the_snapshot_says_what_was_asked() {
    assert_fails_with(
        "E0451",
        "the fields of `Asked` are the snapshot's own",
        &judging("let _ = Asked { relied: Vec::new(), lacks: Default::default() };"),
    );
}

#[test]
fn what_was_asked_cant_be_kept_for_a_later_judge() {
    assert_fails_with(
        "E0521",
        "it is lent for one round",
        &judging(
            "let kept = std::cell::Cell::new(None);
             let _ = asking.judged(&|asked| { kept.set(Some(asked)); Ok(()) });",
        ),
    );
}
