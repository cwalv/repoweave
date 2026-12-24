//! rwv core does not spell a remote's name.
//!
//! The seam's rule is that the backend decides what a remote is called and
//! core reaches it through the role that resolves to it, rendering the name —
//! when a message needs one — by displaying the `RemoteHandle` it was given.
//! The compiler closes every path that *acts* on a remote: a handle has no
//! constructor outside the backend, and no trait method takes a remote name as
//! text. It cannot close the sentences that *mention* one, because a string
//! literal is not a path the type system can refuse.
//!
//! **Why this is structural rather than behavioral.** A message that spelled
//! `origin` in core and one that got it from the backend render byte-identical
//! against either backend, since both name a remote as git does — so no
//! assertion on output can tell them apart. The distinguishing input would be
//! a backend naming its remote something else, and there is none to
//! drive. That is what licenses reading the source instead.
//!
//! **Scope, and therefore the blind spots.** This reads non-comment lines of
//! `src/`, `#[cfg(test)]` items skipped by brace depth, every file except the
//! backend module — which owns the name and is the point. It matches the
//! standalone word only, so `origin_dir` (rwv's invocation-origin concept, and
//! by far the commonest occurrence in core) and `original` are invisible to it
//! by construction. A `/* … */` block or a trailing `// …` after code is
//! scanned as production text, so a mention parked in one is a finding this
//! reports and a reader has to judge. It sees `src/` and nothing else: a
//! remote name written into `docs/`, a template, or a test fixture is outside
//! it entirely.

use crate::common;

use common::src_scan;

/// The backend modules that name what git keeps: the git engine's, and the jj
/// engine's face to git. They own the remote's name; spelling it there is the
/// whole point of having a seam. The rest of the jj engine is read like core.
const BACKEND_MODULES: [&str; 2] = ["git.rs", "jj/present/"];

/// The name git gives a repo's first remote. Written here rather than imported
/// because the backend holds it privately — which is the property this test
/// exists to keep true.
const CONVENTIONAL_REMOTE_NAME: &str = "origin";

/// Whether `text` writes the remote's name as a standalone word.
///
/// Boundaries are alphanumeric-or-underscore on either side, so `origin_dir`
/// and `original` do not match and `origin/HEAD` and `origin-url-moved` do.
fn spells_the_remote_name(text: &str) -> bool {
    let needle = CONVENTIONAL_REMOTE_NAME;
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(rel) = text[from..].find(needle) {
        let start = from + rel;
        let end = start + needle.len();
        let before_ok = start == 0 || !is_word_byte(bytes[start - 1]);
        let after_ok = end == bytes.len() || !is_word_byte(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
    }
    false
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[test]
fn core_does_not_spell_a_remote_name() {
    let mut failures = Vec::new();
    for line in src_scan::production_lines() {
        let owns_it = BACKEND_MODULES.iter().any(|at| line.file.starts_with(at));
        if owns_it || !spells_the_remote_name(&line.text) {
            continue;
        }
        failures.push(format!("{}: {}", line.site(), line.text.trim()));
    }

    assert!(
        failures.is_empty(),
        "rwv core must not spell a remote's name. Display the `RemoteHandle` \
         the verb resolved, or move the sentence behind a trait method that \
         composes it — the way the repair advice for an unset remote default \
         branch is composed.\n\n{}",
        failures.join("\n")
    );
}

/// The scan reaches the files it claims to read, and the matcher separates the
/// name from the words that contain it.
///
/// A corpus walk that yields nothing is indistinguishable, when green, from
/// one that found nothing — and every file named here has carried a remote-name
/// mention at some point, so a zero from any of them is the parser breaking
/// rather than the tree being clean.
#[test]
fn the_scan_reaches_its_corpus_and_the_matcher_discriminates() {
    let lines = src_scan::production_lines();
    for file in [
        "add_remove.rs",
        "push.rs",
        "fetch.rs",
        "update.rs",
        "check.rs",
    ] {
        assert!(
            lines.iter().any(|l| l.file == file),
            "the scan yielded no production lines for {file}; its walk is broken, \
             not the tree clean"
        );
    }

    assert!(spells_the_remote_name(
        "run `git remote set-head origin -a` there"
    ));
    assert!(spells_the_remote_name("\"origin-url-moved\""));
    assert!(spells_the_remote_name("refs/remotes/origin/HEAD"));
    assert!(!spells_the_remote_name("let ctx = resolve(&origin_dir)?;"));
    assert!(!spells_the_remote_name("carry the original input string"));
}
