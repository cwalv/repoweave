//! Each trait of the VCS seam declares exactly the methods this table names,
//! no more and no fewer, so the seam cannot grow, or shrink, without the
//! table saying so.
//!
//! A method is either one of the seam's designed entry points, or an extra
//! the design keeps for a reason the table states.

use crate::common;

/// Why a method is on a seam trait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stands {
    /// One of the seam's designed entry points.
    Designed,
    /// Kept beside them, for the reason given.
    Extra(&'static str),
}

use Stands::{Designed, Extra};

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
            ("untouched", Designed),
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
            (
                "checks_out_aside",
                Extra("the first checkout of a clone brought aside, which no hook may see"),
            ),
            (
                "mend_marked_bare",
                Extra(
                    "the repair of a clone `open` refuses as marked bare, which no handle \
                     exists to make",
                ),
            ),
            (
                "has_commit_identity",
                Extra(
                    "the VCS's settings, read before the repository a verb commits in exists, \
                     where no view can hold them",
                ),
            ),
        ],
    ),
    (
        "Untouched",
        "vcs/untouched.rs",
        &[
            (
                "stands",
                Extra(
                    "what `checkout_state` tells first, by the files alone: a verb that only looks \
                     for the store of each member starts no process for it",
                ),
            ),
            ("checkout_state", Designed),
            ("every_difference", Designed),
            ("recorded", Designed),
            (
                "recorded_of_each",
                Extra(
                    "what `recorded` tells of one path, of many, in one question to the VCS; \
                     `recorded` is made of it",
                ),
            ),
            ("store_holds", Designed),
            (
                "branches_held",
                Extra(
                    "which branches a store's checkouts have, asked before every ref that moves, \
                     where everything the store holds would be read for it",
                ),
            ),
            ("repositories_inside", Designed),
            ("logged", Designed),
            ("made_from", Designed),
            ("record_holds", Designed),
            ("own_in_store", Designed),
            ("borrows_from", Designed),
            ("branch_moved", Designed),
            ("move_writes", Designed),
            ("standing", Designed),
            ("differences_at", Designed),
            ("submodule_recorded", Designed),
            ("texts_at", Designed),
            ("who_set", Designed),
            ("recorded_under", Designed),
            ("held", Designed),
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
            (
                "fetched_from",
                Extra("where a remote would be fetched from, looked at before a store goes"),
            ),
            (
                "linked_writes",
                Extra(
                    "what a kill cut short of the making or the removal of a checkout, asked once \
                     a workweave has gone, where the whole store would be read for it",
                ),
            ),
            (
                "stood_at",
                Extra("the commits a branch's own log says it stood at, which no view holds"),
            ),
            ("ask_remote", Extra("what a remote's refs name now, asked before a store goes")),
            (
                "branches_at",
                Extra("where a remote has a branch now, asked before it is judged"),
            ),
            (
                "name_kept_as",
                Extra("the name of a restore point that a plan is to make"),
            ),
            (
                "bring_commits",
                Extra("a remote's commits brought to a store whose refs are to stay"),
            ),
            (
                "tags_with",
                Extra("the tags a push would send along, which only the VCS's own settings say"),
            ),
            (
                "take_tags",
                Extra("the tag half of a fetch: moves the tags core judged no live lock pins"),
            ),
            ("take_from", Designed),
            ("push", Designed),
            ("add_remote", Designed),
            (
                "url_remote",
                Extra("the remote a url names, read from the view, named by the VCS when absent"),
            ),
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
                "own_hooks",
                Extra("the programs the VCS runs in this store alone, which go with it unasked"),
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
            (
                "at_rest",
                Extra(
                    "where HEAD stands for a checkout nothing is stopped or held in, read \
                     without the edits a view lists, since deciding that a member need not \
                     move would otherwise cost every member a status",
                ),
            ),
            (
                "files_stand_at_head",
                Extra(
                    "whether a checkout at rest has its files at the commit it stands on, by \
                     its own record of its moves and without the edits a view lists, since \
                     judging that a member needs no drift refresh would otherwise cost every \
                     member a status",
                ),
            ),
            (
                "settled",
                Extra(
                    "whether HEAD and what is marked for the next commit are as they were at an \
                     earlier look, told from the checkout's own files, since a setter that has a \
                     tool run would otherwise read the whole project a second time",
                ),
            ),
            ("plan_bring", Designed),
            ("in_the_way", Designed),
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
            (
                "hidden_edits",
                Extra(
                    "which of the files a view gives as not compared differ, since comparing \
                     them would cost every view the reading of each",
                ),
            ),
            ("keep_edits", Designed),
            (
                "keep_generated",
                Extra(
                    "a backup of the files rwv generates alone, marked as one: what is marked so \
                     may be taken away without a question, so nothing else that differs may be \
                     in it",
                ),
            ),
            ("recover", Designed),
            ("read_backup", Designed),
            (
                "picks",
                Extra("a version of a conflicted path read region by region as the VCS marks them"),
            ),
            (
                "uncompared",
                Extra("the paths the VCS does not compare, asked of any path, which a view does not list"),
            ),
            (
                "tracked",
                Extra("what a checkout writes for each tracked file, which settling and placing read"),
            ),
            (
                "reports_edits",
                Extra("whether there is an edit at all, without what a view says of each"),
            ),
            (
                "recorded_paths",
                Extra("which paths a checkout tracks, those mid-merge too, without its edits"),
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
            (
                "anchor_backups",
                Extra(
                    "the name of a restore point a stopped or interrupted write names made again where \
                     it was lost, which only that write's own record can say where to put",
                ),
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
            ("file_in_each", Designed),
            (
                "files_at",
                Extra("several files of one tree, asked at once"),
            ),
            (
                "held",
                Extra(
                    "which of many ids name a commit the store holds, asked at once, where a \
                     range or a file read refuses at the first it lacks",
                ),
            ),
            ("files", Designed),
            ("changed_paths", Designed),
            (
                "derived_among",
                Extra("which of many paths a commit declares derived"),
            ),
            (
                "diff",
                Extra("the change between two commits' trees as text the operator reads"),
            ),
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
            (
                "remove_checkout_letting_go",
                Extra("a removal with consent to lose what named nested stores hold"),
            ),
            ("repair_registrations", Designed),
            ("recover", Designed),
            (
                "recover_letting_go",
                Extra("a removal cut short finished with consent to lose what named nested stores hold"),
            ),
            (
                "keep_of_gone",
                Extra("what only the record of a checkout whose folder is gone holds, kept"),
            ),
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
            ("declared_in", Designed),
            ("definition", Designed),
            ("merging_commits", Designed),
        ],
    ),
    (
        "NestedCheckouts",
        "vcs/capability.rs",
        &[
            ("recorded", Extra("the nested checkouts a workspace records")),
            ("holds", Extra("whether a store's copy holds a nested checkout's commit")),
            ("copy_of", Extra("where a store's copy is, for those nested deeper")),
            ("no_copy", Extra("why a nested checkout can't be made from the local copy")),
            ("create", Extra("a nested checkout made from the local copy or upstream")),
            (
                "standing",
                Extra("where a nested checkout stands against the commit its workspace records"),
            ),
            ("follow", Extra("a nested checkout moved to the commit its workspace records")),
            ("discard", Extra("a nested checkout's creation undone")),
            ("fetch", Extra("a recorded commit fetched into the local copy")),
            (
                "removed_with",
                Extra("the nested stores a checkout's removal takes, each judged before it goes"),
            ),
            (
                "itself",
                Extra("a full clone in a checkout's place, as one of the stores its removal takes"),
            ),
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
            if let Extra(why) = stands {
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

#[test]
fn the_contract_lists_each_methods_the_table_names() {
    let page = std::fs::read_to_string(
        common::src_scan::src_dir().join("../docs/internals/vcs-backend-contract.md"),
    )
    .unwrap();
    let mut missing = Vec::new();
    for (trait_name, _, table) in SEAM {
        let head = format!("### `{trait_name}` ");
        let Some(start) = page.find(&head) else {
            missing.push(format!("no section for {trait_name}"));
            continue;
        };
        let section = &page[start + head.len()..];
        let section = &section[..section
            .find("\n### ")
            .or_else(|| section.find("\n## "))
            .unwrap_or(section.len())];
        for (method, _) in *table {
            if !section.contains(&format!("`{method}`")) {
                missing.push(format!(
                    "{trait_name}::{method} is not on the contract page"
                ));
            }
        }
    }
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}
