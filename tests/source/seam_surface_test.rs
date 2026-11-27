//! Each trait of the VCS seam declares exactly the methods this table names,
//! no more and no fewer, so the seam cannot grow, or shrink, without the
//! table saying so.
//!
//! A method is either one of the seam's designed entry points, or stands for
//! a reason the table states: an extra the design keeps, or a method still
//! waiting for its callers to move onto the designed surface, whose entry
//! goes when it does.

use crate::common;

/// Why a method is on a seam trait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    /// One of the seam's designed entry points.
    Designed,
    /// Kept beside them, for the reason given.
    Extra(&'static str),
    /// Still here until its callers move onto the designed surface; the
    /// entry goes with the method.
    Pending(&'static str),
}

use Stands::{Designed, Extra, Pending};

const SECOND_READ: Stands = Pending(
    "a second read of what a checkout or store view holds, until its callers read the view",
);

/// One seam trait: its name, its file under `src/`, and its methods.
type Trait = (
    &'static str,
    &'static str,
    &'static [(&'static str, Stands)],
);

const SEAM: &[Trait] = &[
    (
        "Vcs",
        "vcs.rs",
        &[
            ("identity", Designed),
            ("open", Designed),
            ("open_store", Designed),
            ("project_store", Designed),
            ("advice", Designed),
            (
                "init_repo",
                Extra("the designed init, for a repository with a checkout of its own"),
            ),
            (
                "init_bare_repo",
                Extra("the designed init, for a repository with no checkout of its own"),
            ),
            ("clone_repo", Extra("the designed clone, by the name it was built under")),
            ("url_remote", SECOND_READ),
            ("registration", SECOND_READ),
            ("checkout_recorded_elsewhere", SECOND_READ),
            ("branch_left", SECOND_READ),
            ("conflict_sides", SECOND_READ),
            ("conflict_picks", SECOND_READ),
            ("head_backup_source", SECOND_READ),
            ("remote_default_branch", SECOND_READ),
            (
                "has_commit_identity",
                Pending("a read of the VCS's configuration outside the views"),
            ),
            (
                "holds_only_what_it_fetched",
                Pending("a read of a store outside its view, judging whether it may be removed"),
            ),
            (
                "nested_stores",
                Pending("a read of the stores a removal takes with a checkout, outside its view"),
            ),
            (
                "stores_kept_for",
                Pending("a read of the stores a linked checkout's removal takes, outside its view"),
            ),
            (
                "fetch_objects_from",
                Pending("a fetch between two local stores, until it is the store's take_from"),
            ),
            (
                "diff_beyond",
                Pending("a diff for the operator, until history answers it"),
            ),
            (
                "clone_attached_at",
                Pending("a clone and a move in one, until it is a clone then a bring"),
            ),
        ],
    ),
    (
        "StoreOps",
        "vcs/handle.rs",
        &[
            ("id", Designed),
            ("view", Designed),
            ("history", Designed),
            ("display_names", Designed),
            ("move_branch", Designed),
            ("set_takes_in_from", Designed),
            ("rename_branch", Designed),
            ("file_savepoints", Designed),
            ("plan_restore", Designed),
            ("restore", Designed),
            ("drop_savepoints", Designed),
            ("keep", Designed),
            ("drop_backup", Designed),
            ("guard_backups", Designed),
            ("record", Designed),
            ("release", Designed),
            ("fetch", Designed),
            ("push", Designed),
            ("add_remote", Designed),
            (
                "repoint_remote",
                Extra("a remote pointed at the url its repository moved to, as a moved weave needs"),
            ),
            ("drop_unclaimed", Designed),
            ("linked", Designed),
            (
                "nested",
                Extra("checkouts nested in the store's checkouts, a capability as linked ones are"),
            ),
            (
                "shared_dir",
                Extra("where rwv's own files live beside a store, which is the backend's to know"),
            ),
            (
                "write_commit",
                Extra("a commit written with no ref moved, for a branch to take by a move"),
            ),
            (
                "compose_rewrites",
                Extra("an operation record's rewrites composed with core's own, kept whole"),
            ),
        ],
    ),
    (
        "CheckoutOps",
        "vcs/handle.rs",
        &[
            ("dir", Designed),
            ("store", Designed),
            ("is_store_home", Designed),
            ("resolve", Designed),
            ("view", Designed),
            ("plan_bring", Designed),
            ("bring", Designed),
            ("commit", Designed),
            ("integrate", Designed),
            ("resume", Designed),
            ("conflicts", Designed),
            (
                "ignored",
                Extra(
                    "the files the VCS's ignore rules hide, which a view does not list, since \
                     listing them would cost every view's read a walk of ignored directories",
                ),
            ),
            ("keep_edits", Designed),
            ("recover", Designed),
            ("read_backup", Designed),
            ("restore_backup", Designed),
            (
                "uncompared",
                Extra("the paths the VCS does not compare, asked of any path, which a view does not list"),
            ),
            (
                "tracked",
                Extra("what a checkout writes for each tracked file, which settling and placing read"),
            ),
            (
                "place",
                Extra("files placed over an existing checkout's own, verified and repaired"),
            ),
            (
                "release_unreachable",
                Extra("a hold whose holder this host cannot check, taken over"),
            ),
            (
                "discard_captured",
                Extra("a working file put back once its bytes are kept elsewhere"),
            ),
            (
                "private_dir",
                Extra("where rwv's own files live beside a checkout, which is the backend's to know"),
            ),
            (
                "stage",
                Extra(
                    "the next-commit record written apart from a commit: a commit of paths takes \
                     their next-commit versions, so a version that is not the file's, a composed \
                     result's resolutions, a file untracked but kept, and a rewrite that changed \
                     no content are each recorded here first",
                ),
            ),
            (
                "next_commit_version",
                Extra("the next-commit version of one path, read as text"),
            ),
        ],
    ),
    (
        "History",
        "vcs/history.rs",
        &[
            ("relation", Designed),
            ("merge_bases", Designed),
            ("commits", Designed),
            ("file", Designed),
            ("files", Designed),
            ("changed_paths", Designed),
            ("merge", Designed),
            ("patch_equivalents", Designed),
        ],
    ),
    (
        "LinkedCheckouts",
        "vcs/capability.rs",
        &[
            ("create_checkout", Designed),
            ("remove_checkout", Designed),
            ("repair_registrations", Designed),
            ("recover", Designed),
        ],
    ),
    (
        "ProjectStore",
        "vcs/capability.rs",
        &[
            ("records_branch", Designed),
            ("records_tip", Designed),
            ("write_records", Designed),
            ("advance_records", Designed),
            ("publish_records", Designed),
            ("record_url_remote", Designed),
            ("merge_driver", Designed),
        ],
    ),
    (
        "MergeDriver",
        "vcs/capability.rs",
        &[
            ("state", Designed),
            ("install", Designed),
            ("declare", Designed),
            ("merging_commits", Designed),
        ],
    ),
    (
        "NestedCheckouts",
        "vcs/capability.rs",
        &[
            ("recorded", Extra("the nested checkouts a workspace records")),
            ("holds", Extra("whether a store's copy holds a nested checkout's commit")),
            ("create", Extra("a nested checkout made from the local copy or upstream")),
            ("follow", Extra("a nested checkout moved to the commit its workspace records")),
            ("discard", Extra("a nested checkout's creation undone")),
            ("fetch", Extra("a recorded commit fetched into the local copy")),
        ],
    ),
    (
        "Placer",
        "vcs/capability.rs",
        &[
            ("plan", Extra("core told what a checkout may have placed")),
            ("place", Extra("core asked to place one path")),
        ],
    ),
];

/// The methods `trait_name` declares in `file`, read from the source.
fn declared(file: &str, trait_name: &str) -> Vec<String> {
    let path = common::src_scan::src_dir().join(file);
    let text = std::fs::read_to_string(&path).unwrap();
    let head = format!("pub trait {trait_name}");
    let start = text
        .lines()
        .position(|line| {
            line.starts_with(&head)
                && line[head.len()..]
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_alphanumeric() && c != '_')
        })
        .unwrap_or_else(|| panic!("no `{head}` in src/{file}"));
    let mut depth = 0i32;
    let mut methods = Vec::new();
    for line in text.lines().skip(start) {
        let code = line.split("//").next().unwrap_or_default();
        if depth == 1 {
            if let Some(rest) = code.trim_start().strip_prefix("fn ") {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                methods.push(name);
            }
        }
        depth += code.matches('{').count() as i32 - code.matches('}').count() as i32;
        if depth == 0 && code.contains('}') {
            break;
        }
    }
    methods
}

#[test]
fn each_seam_trait_declares_exactly_the_methods_its_table_names() {
    let mut wrong = Vec::new();
    for (trait_name, file, table) in SEAM {
        let declared: std::collections::BTreeSet<String> =
            declared(file, trait_name).into_iter().collect();
        let named: std::collections::BTreeSet<String> =
            table.iter().map(|(m, _)| (*m).to_owned()).collect();
        assert_eq!(
            named.len(),
            table.len(),
            "{trait_name} names a method twice"
        );
        for added in declared.difference(&named) {
            wrong.push(format!(
                "{trait_name}::{added} is declared and not in the table: a method beyond the \
                 seam's designed surface is entered with why it stands"
            ));
        }
        for gone in named.difference(&declared) {
            wrong.push(format!(
                "{trait_name}::{gone} is in the table and declared no more: take its entry out"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The ways a seam call fails: the backend's own failures and nothing core
/// reads of them, which core's own type carries.
const VCS_ERROR: &[&str] = &["Open", "NotInStore", "Refused", "Failed"];

/// The variants `name` declares in `file`, read from the source.
fn variants(file: &str, name: &str) -> Vec<String> {
    let path = common::src_scan::src_dir().join(file);
    let text = std::fs::read_to_string(&path).unwrap();
    let head = format!("pub enum {name} {{");
    let start = text
        .lines()
        .position(|line| line == head)
        .unwrap_or_else(|| panic!("no `{head}` in src/{file}"));
    let mut depth = 0i32;
    let mut found = Vec::new();
    for line in text.lines().skip(start) {
        let code = line.split("//").next().unwrap_or_default();
        if depth == 1 {
            let word: String = code
                .trim_start()
                .chars()
                .take_while(|c| c.is_alphanumeric())
                .collect();
            if word.starts_with(char::is_uppercase) {
                found.push(word);
            }
        }
        depth += code.matches('{').count() as i32 - code.matches('}').count() as i32;
        if depth == 0 && code.contains('}') {
            break;
        }
    }
    found
}

#[test]
fn the_seams_error_holds_only_what_a_backend_says() {
    assert_eq!(variants("vcs.rs", "VcsError"), VCS_ERROR);
}

#[test]
fn every_method_not_designed_says_why_it_stands() {
    for (trait_name, _, table) in SEAM {
        for (method, stands) in *table {
            if let Extra(why) | Pending(why) = stands {
                assert!(
                    why.split_whitespace().count() >= 4,
                    "{trait_name}::{method}: {why:?}"
                );
            }
        }
    }
}

#[test]
fn the_scan_reads_a_trait_whole() {
    let vcs = declared("vcs.rs", "Vcs");
    assert!(vcs.contains(&"identity".to_owned()), "{vcs:?}");
    assert!(
        vcs.iter().all(|m| !m.is_empty()),
        "a method name read empty: {vcs:?}"
    );
}
