//! The carry's engine against real repositories: a checkout C on branch B
//! whose files stand on O, while B moved to N from the primary checkout.

use super::*;
use std::path::{Path, PathBuf};

fn git_env(dir: &Path, args: &[&str], env: &[(&str, &str)], input: Option<&[u8]>) -> String {
    let out = run_status(dir, args, env, input).expect("run git");
    assert_eq!(
        out.0,
        Some(0),
        "git {args:?} failed in {}: {}",
        dir.display(),
        out.2
    );
    String::from_utf8(out.1).unwrap().trim().to_owned()
}

fn git(dir: &Path, args: &[&str]) -> String {
    git_env(dir, args, &[], None)
}

struct Fx {
    _tmp: tempfile::TempDir,
    primary: PathBuf,
    c: PathBuf,
    o: CommitId,
}

const BASE: &[(&str, &str)] = &[
    ("f1", "a\nb\nc\nd\ne\n"),
    ("f2", "two\n"),
    ("f3", "three\n"),
];

fn fixture(files: &[(&str, &str)]) -> Fx {
    let tmp = crate::tempdir().unwrap();
    let primary = tmp.path().join("p");
    std::fs::create_dir(&primary).unwrap();
    git(&primary, &["init", "-q", "-b", "main"]);
    git(&primary, &["config", "user.email", "t@t"]);
    git(&primary, &["config", "user.name", "T"]);
    for (path, content) in files {
        write(&primary, path, content);
    }
    git(&primary, &["add", "-A"]);
    git(&primary, &["commit", "-qm", "O"]);
    git(&primary, &["branch", "B"]);
    let c = tmp.path().join("c");
    git(
        &primary,
        &["worktree", "add", "-q", c.to_str().unwrap(), "B"],
    );
    let o = CommitId::parse(&git(&primary, &["rev-parse", "B"])).unwrap();
    Fx {
        _tmp: tmp,
        primary,
        c,
        o,
    }
}

fn write(root: &Path, path: &str, content: &str) {
    let full = on_disk(root, path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, content).unwrap();
}

fn read(root: &Path, path: &str) -> String {
    std::fs::read_to_string(on_disk(root, path)).unwrap()
}

impl Fx {
    /// Move B from the primary, writing nothing in C: `None` removes a path.
    fn move_branch(&self, changes: &[(&str, Option<&str>)]) -> CommitId {
        let index = self._tmp.path().join("move-index");
        let index = index.to_str().unwrap();
        let env = [("GIT_INDEX_FILE", index)];
        let old = git(&self.primary, &["rev-parse", "B"]);
        git_env(&self.primary, &["read-tree", &old], &env, None);
        for (path, content) in changes {
            match content {
                Some(content) => {
                    let blob = git_env(
                        &self.primary,
                        &["hash-object", "-w", "--stdin"],
                        &[],
                        Some(content.as_bytes()),
                    );
                    let info = format!("100644,{blob},{path}");
                    git_env(
                        &self.primary,
                        &["update-index", "--add", "--cacheinfo", &info],
                        &env,
                        None,
                    );
                }
                None => {
                    git_env(
                        &self.primary,
                        &["update-index", "--force-remove", "--", path],
                        &env,
                        None,
                    );
                }
            }
        }
        let tree = git_env(&self.primary, &["write-tree"], &env, None);
        let new = git(
            &self.primary,
            &["commit-tree", &tree, "-p", &old, "-m", "N"],
        );
        git(&self.primary, &["update-ref", "refs/heads/B", &new, &old]);
        CommitId::parse(&new).unwrap()
    }

    fn plan(&self) -> Planned {
        match plan(&self.c, "B", &self.o).unwrap() {
            Ok(planned) => planned,
            Err(refusal) => panic!("refused: {refusal:?}"),
        }
    }

    fn refusal(&self) -> Refusal {
        match plan(&self.c, "B", &self.o).unwrap() {
            Ok(planned) => panic!("planned: {:?}", planned.plan.paths),
            Err(refusal) => refusal,
        }
    }

    fn blob(&self, content: &str) -> Entry {
        Entry {
            mode: "100644".to_owned(),
            oid: git_env(
                &self.c,
                &["hash-object", "--stdin"],
                &[],
                Some(content.as_bytes()),
            ),
        }
    }

    fn entry(&self, commit: &CommitId, path: &str) -> Entry {
        tree_listing(&self.c, commit.as_str())
            .unwrap()
            .remove(path)
            .unwrap_or_else(|| panic!("{path} not in {}", commit.as_str()))
    }

    fn content(&self, entry: &Entry) -> String {
        git(&self.c, &["cat-file", "blob", &entry.oid])
    }

    fn state(&self) -> String {
        let index = std::fs::read(git_path(&self.c, "index").unwrap()).unwrap();
        format!(
            "{index:?}\n{}\n{}\n{}",
            git(&self.c, &["for-each-ref"]),
            git(&self.c, &["rev-parse", "HEAD"]),
            git(
                &self.c,
                &[
                    "--no-optional-locks",
                    "status",
                    "--porcelain=v1",
                    "-uall",
                    "--ignored"
                ]
            ),
        )
    }
}

fn path<'a>(planned: &'a Planned, name: &str) -> &'a PlannedPath {
    planned
        .plan
        .paths
        .iter()
        .find(|p| p.path == name)
        .unwrap_or_else(|| panic!("{name} not planned: {:?}", planned.plan.paths))
}

fn is_planned(planned: &Planned, name: &str) -> bool {
    planned.plan.paths.iter().any(|p| p.path == name)
}

fn stages(of: &[(u8, Option<&Entry>)]) -> IndexTarget {
    IndexTarget::Conflicted(
        of.iter()
            .filter_map(|(stage, entry)| {
                entry.map(|entry| Staged {
                    stage: *stage,
                    entry: entry.clone(),
                })
            })
            .collect(),
    )
}

const MOVED: (&str, Option<&str>) = ("f1", Some("A-moved\nb\nc\nd\ne\n"));

#[test]
fn an_unstaged_edit_merging_clean_leaves_the_index_on_the_tip_and_the_edit_in_the_file() {
    let fx = fixture(BASE);
    let n = fx.move_branch(&[MOVED]);
    write(&fx.c, "f1", "a\nb\nc\nd\nh\n");
    write(&fx.c, "f2", "two\nmore\n");
    write(&fx.c, "u", "untracked\n");

    let planned = fx.plan();

    let f1 = path(&planned, "f1");
    assert_eq!(f1.index_target, IndexTarget::Merged(fx.entry(&n, "f1")));
    assert_eq!(
        fx.content(f1.file_target.as_ref().unwrap()),
        "A-moved\nb\nc\nd\nh"
    );
    assert_eq!(f1.conflict, None);
    assert!(f1.kept_only_in_backup.is_empty());
    assert!(
        !is_planned(&planned, "f2"),
        "an edit the move did not touch"
    );
    assert!(!is_planned(&planned, "u"));
    assert!(planned.held.is_empty());
    assert_eq!(planned.plan.onto, n);
}

#[test]
fn a_conflicting_edit_plans_the_three_stages_and_a_marker_file() {
    let fx = fixture(BASE);
    let n = fx.move_branch(&[
        MOVED,
        ("f3", Some("three moved\n")),
        ("added", Some("new\n")),
    ]);
    write(&fx.c, "f1", "A-mine\nb\nc\nd\ne\n");

    let planned = fx.plan();

    let f1 = path(&planned, "f1");
    assert_eq!(f1.conflict, Some(ConflictKind::Content));
    let o = fx.entry(&fx.o, "f1");
    let theirs = fx.entry(&n, "f1");
    let mine = fx.blob("A-mine\nb\nc\nd\ne\n");
    assert_eq!(
        f1.index_target,
        stages(&[(1, Some(&o)), (2, Some(&theirs)), (3, Some(&mine))])
    );
    let markers = fx.content(f1.file_target.as_ref().unwrap());
    assert!(
        markers.contains("<<<<<<< ") && markers.contains(n.as_str()),
        "{markers}"
    );
    assert!(
        markers.contains(planned.plan.work_snapshot.as_str()),
        "{markers}"
    );
    assert_eq!(
        path(&planned, "f3").index_target,
        IndexTarget::Merged(fx.entry(&n, "f3"))
    );
    assert_eq!(
        path(&planned, "added").index_target,
        IndexTarget::Merged(fx.entry(&n, "added"))
    );
}

#[test]
fn a_staged_edit_merging_clean_stays_staged() {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED]);
    write(&fx.c, "f1", "a\nb\nc\nd\nh\n");
    git(&fx.c, &["add", "f1"]);

    let planned = fx.plan();

    let f1 = path(&planned, "f1");
    let merged = fx.blob("A-moved\nb\nc\nd\nh\n");
    assert_eq!(f1.index_target, IndexTarget::Merged(merged.clone()));
    assert_eq!(f1.file_target, Some(merged));
}

#[test]
fn a_staged_conflict_equal_to_the_file_is_held_by_stage_three_and_nothing_is_kept_only_in_the_backup(
) {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED]);
    write(&fx.c, "f1", "A-mine\nb\nc\nd\ne\n");
    git(&fx.c, &["add", "f1"]);

    let f1 = path(&fx.plan(), "f1").clone();

    assert_eq!(f1.conflict, Some(ConflictKind::Content));
    let IndexTarget::Conflicted(stages) = &f1.index_target else {
        panic!("{:?}", f1.index_target)
    };
    assert_eq!(stages[2].entry, fx.blob("A-mine\nb\nc\nd\ne\n"));
    assert!(f1.kept_only_in_backup.is_empty());
}

#[test]
fn a_staged_conflict_edited_again_keeps_the_staged_version_only_in_the_backup() {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED]);
    write(&fx.c, "f1", "A-mine\nb\nc\nd\ne\n");
    git(&fx.c, &["add", "f1"]);
    write(&fx.c, "f1", "A-other\nb\nc\nd\ne\n");

    let f1 = path(&fx.plan(), "f1").clone();

    let IndexTarget::Conflicted(stages) = &f1.index_target else {
        panic!("{:?}", f1.index_target)
    };
    assert_eq!(stages[2].entry, fx.blob("A-other\nb\nc\nd\ne\n"));
    assert_eq!(f1.kept_only_in_backup, vec![Version::NextCommit]);
}

#[test]
fn a_staged_conflict_whose_file_merges_clean_conflicts_in_the_next_commit_record_only() {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED]);
    write(&fx.c, "f1", "A-mine\nb\nc\nd\ne\n");
    git(&fx.c, &["add", "f1"]);
    write(&fx.c, "f1", "a\nb\nc\nd\nh\n");

    let f1 = path(&fx.plan(), "f1").clone();

    assert_eq!(f1.conflict, Some(ConflictKind::NextCommitOnly));
    let IndexTarget::Conflicted(stages) = &f1.index_target else {
        panic!("{:?}", f1.index_target)
    };
    assert_eq!(stages[2].entry, fx.blob("A-mine\nb\nc\nd\ne\n"));
    assert_eq!(f1.file_target, Some(fx.blob("A-moved\nb\nc\nd\nh\n")));
    assert!(f1.kept_only_in_backup.is_empty());
}

#[test]
fn a_staged_path_the_move_left_alone_beside_a_conflict_stays_staged_and_unplanned() {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED]);
    write(&fx.c, "f2", "two staged\n");
    git(&fx.c, &["add", "f2"]);
    write(&fx.c, "f1", "A-mine\nb\nc\nd\ne\n");

    let planned = fx.plan();

    assert!(!is_planned(&planned, "f2"));
    assert_eq!(path(&planned, "f1").conflict, Some(ConflictKind::Content));
}

#[test]
fn an_edit_to_a_path_the_move_deleted_is_deleted_by_incoming() {
    let fx = fixture(BASE);
    fx.move_branch(&[("f1", None)]);
    write(&fx.c, "f1", "a\nb\nc\nd\nmine\n");

    let f1 = path(&fx.plan(), "f1").clone();

    assert_eq!(f1.conflict, Some(ConflictKind::DeletedByIncoming));
    assert_eq!(
        f1.index_target,
        stages(&[
            (1, Some(&fx.entry(&fx.o, "f1"))),
            (3, Some(&fx.blob("a\nb\nc\nd\nmine\n")))
        ])
    );
}

#[test]
fn a_deletion_of_a_path_the_move_edited_is_deleted_by_you_and_the_file_comes_back() {
    let fx = fixture(BASE);
    let n = fx.move_branch(&[MOVED]);
    std::fs::remove_file(fx.c.join("f1")).unwrap();
    git(&fx.c, &["rm", "-q", "f3"]);

    let planned = fx.plan();

    let f1 = path(&planned, "f1");
    assert_eq!(f1.conflict, Some(ConflictKind::DeletedByYou));
    assert_eq!(f1.file_target, Some(fx.entry(&n, "f1")));
    assert_eq!(
        f1.index_target,
        stages(&[
            (1, Some(&fx.entry(&fx.o, "f1"))),
            (2, Some(&fx.entry(&n, "f1")))
        ])
    );
    assert!(
        !is_planned(&planned, "f3"),
        "a staged deletion the move left alone"
    );
}

#[test]
fn an_edit_on_a_path_the_move_renamed_follows_the_rename() {
    let fx = fixture(BASE);
    let n = fx.move_branch(&[("f1", None), ("g1", Some("a\nb\nc\nd\ne\n"))]);
    write(&fx.c, "f1", "a\nb\nc\nd\nmine\n");

    let planned = fx.plan();

    let g1 = path(&planned, "g1");
    assert_eq!(g1.conflict, None);
    assert_eq!(g1.index_target, IndexTarget::Merged(fx.entry(&n, "g1")));
    assert_eq!(g1.file_target, Some(fx.blob("a\nb\nc\nd\nmine\n")));
    let f1 = path(&planned, "f1");
    assert_eq!(
        (&f1.file_target, &f1.index_target),
        (&None, &IndexTarget::Absent)
    );
}

#[test]
fn a_derived_path_both_sides_changed_takes_the_branch_version_and_names_the_edit_kept() {
    let fx = fixture(BASE);
    let attributes = format!("f3 merge={DERIVED_CONTENT_DRIVER_NAME}\n");
    let n = fx.move_branch(&[
        (".gitattributes", Some(&attributes)),
        ("f3", Some("three from the branch\n")),
    ]);
    write(&fx.c, "f3", "three from the checkout\n");

    let planned = fx.plan();

    let f3 = path(&planned, "f3");
    assert!(f3.derived);
    assert_eq!(f3.conflict, None);
    assert_eq!(f3.file_target, Some(fx.entry(&n, "f3")));
    assert_eq!(f3.index_target, IndexTarget::Merged(fx.entry(&n, "f3")));
    assert_eq!(f3.kept_only_in_backup, vec![Version::Working]);
}

#[test]
fn a_derived_path_both_sides_changed_alike_keeps_nothing() {
    let fx = fixture(BASE);
    let attributes = format!("f3 merge={DERIVED_CONTENT_DRIVER_NAME}\n");
    fx.move_branch(&[
        (".gitattributes", Some(&attributes)),
        ("f3", Some("three alike\n")),
    ]);
    write(&fx.c, "f3", "three alike\n");

    let f3 = path(&fx.plan(), "f3").clone();

    assert!(f3.derived);
    assert!(f3.kept_only_in_backup.is_empty());
}

#[test]
fn an_intent_to_add_entry_the_move_left_alone_is_unplanned_and_listed() {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED]);
    write(&fx.c, "newfile", "mine\n");
    git(&fx.c, &["add", "-N", "newfile"]);

    let planned = fx.plan();

    assert!(!is_planned(&planned, "newfile"));
    assert_eq!(planned.intent_to_add, vec!["newfile".to_owned()]);
}

#[test]
fn a_path_the_branch_added_over_an_intent_to_add_entry_was_added_by_both() {
    let fx = fixture(BASE);
    let n = fx.move_branch(&[("added", Some("theirs\n"))]);
    write(&fx.c, "added", "mine\n");
    git(&fx.c, &["add", "-N", "added"]);

    let added = path(&fx.plan(), "added").clone();

    assert_eq!(added.conflict, Some(ConflictKind::AddedBoth));
    assert_eq!(
        added.index_target,
        stages(&[
            (2, Some(&fx.entry(&n, "added"))),
            (3, Some(&fx.blob("mine\n")))
        ])
    );
}

#[cfg(unix)]
#[test]
fn a_mode_change_the_move_left_alone_is_unplanned() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED]);
    std::fs::set_permissions(fx.c.join("f2"), std::fs::Permissions::from_mode(0o755)).unwrap();

    assert!(!is_planned(&fx.plan(), "f2"));
}

#[test]
fn an_untracked_or_ignored_file_where_the_move_adds_one_is_held_in_the_way() {
    let fx = fixture(BASE);
    fx.move_branch(&[("U", Some("theirs\n")), ("I", Some("theirs\n"))]);
    let exclude = git_path(&fx.c, "info/exclude").unwrap();
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(&exclude, "I\n").unwrap();
    write(&fx.c, "U", "mine\n");
    write(&fx.c, "I", "mine\n");

    let mut held = fx.plan().held;
    held.sort_by(|a, b| a.path.cmp(&b.path));

    assert_eq!(
        held,
        vec![
            Held {
                path: "I".to_owned(),
                why: HeldWhy::InTheWay
            },
            Held {
                path: "U".to_owned(),
                why: HeldWhy::InTheWay
            },
        ]
    );
}

#[test]
fn a_file_where_the_move_needs_a_directory_is_in_the_way() {
    let fx = fixture(BASE);
    fx.move_branch(&[("d/inside", Some("theirs\n"))]);
    write(&fx.c, "d", "a file standing where a directory goes\n");

    let held = fx.plan().held;

    assert_eq!(
        held,
        vec![Held {
            path: "d/inside".to_owned(),
            why: HeldWhy::InTheWay
        }]
    );
}

#[test]
fn a_directory_of_untracked_files_where_the_move_adds_a_file_is_in_the_way() {
    let fx = fixture(BASE);
    fx.move_branch(&[("x", Some("theirs\n"))]);
    write(&fx.c, "x/untracked", "mine\n");

    assert_eq!(
        fx.plan().held,
        vec![Held {
            path: "x".to_owned(),
            why: HeldWhy::InTheWay
        }]
    );
}

#[test]
fn a_tracked_directory_the_move_turns_into_a_file_is_not_in_its_own_way() {
    let fx = fixture(&[("f1", "a\n"), ("d/x", "x\n")]);
    fx.move_branch(&[("d/x", None), ("d", Some("now a file\n"))]);

    let planned = fx.plan();

    assert!(planned.held.is_empty(), "{:?}", planned.held);
    assert!(is_planned(&planned, "d") && is_planned(&planned, "d/x"));
}

#[test]
fn an_assume_unchanged_path_the_carry_writes_is_held_not_compared() {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED]);
    git(&fx.c, &["update-index", "--assume-unchanged", "f1"]);

    assert_eq!(
        fx.plan().held,
        vec![Held {
            path: "f1".to_owned(),
            why: HeldWhy::NotCompared
        }]
    );
}

#[test]
fn unmerged_entries_refuse_before_any_snapshot() {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED]);
    let o = fx.entry(&fx.o, "f1");
    let info = format!(
        "{mode} {oid} 1\tf1\0{mode} {oid} 2\tf1\0",
        mode = o.mode,
        oid = o.oid
    );
    git_env(
        &fx.c,
        &["update-index", "-z", "--index-info"],
        &[],
        Some(format!("0 {} 0\tf1\0{info}", "0".repeat(o.oid.len())).as_bytes()),
    );

    assert_eq!(fx.refusal(), Refusal::Unresolved(vec!["f1".to_owned()]));
}

#[test]
fn a_branch_gone_refuses() {
    let fx = fixture(BASE);
    git(&fx.c, &["checkout", "-q", "--detach"]);
    git(&fx.primary, &["branch", "-D", "B"]);

    assert_eq!(fx.refusal(), Refusal::BranchGone);
}

#[test]
fn a_branch_another_checkout_stands_on_refuses_naming_it() {
    let fx = fixture(BASE);
    git(&fx.c, &["checkout", "-q", "--detach"]);
    let other = fx._tmp.path().join("other");
    git(
        &fx.primary,
        &["worktree", "add", "-q", other.to_str().unwrap(), "B"],
    );

    assert_eq!(
        fx.refusal(),
        Refusal::BranchElsewhere(crate::path_spelling::resolve(&other).unwrap())
    );
}

#[test]
fn a_branch_another_checkout_is_rebasing_refuses_naming_it() {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED]);
    git(&fx.c, &["checkout", "-q", "--detach"]);
    let other = fx._tmp.path().join("other");
    git(
        &fx.primary,
        &["worktree", "add", "-q", other.to_str().unwrap(), "B"],
    );
    git(&other, &["config", "user.email", "t@t"]);
    write(&other, "f1", "rebased\n");
    git(&other, &["commit", "-qam", "edit"]);
    let rebase = git_command()
        .args(["rebase", "-q", &fx.o.as_str()[..12], "--exec", "false"])
        .current_dir(&other)
        .output()
        .unwrap();
    assert!(!rebase.status.success(), "the rebase stops at its exec");
    assert!(git(&other, &["worktree", "list", "--porcelain"]).contains("detached"));

    assert_eq!(
        fx.refusal(),
        Refusal::BranchElsewhere(crate::path_spelling::resolve(&other).unwrap())
    );
}

#[test]
fn a_held_index_lock_refuses() {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED]);
    std::fs::write(git_path(&fx.c, "index.lock").unwrap(), "").unwrap();

    assert_eq!(fx.refusal(), Refusal::Locked);
}

/// A commit on B's tip recording `sub` as a nested repository at `at`.
fn commit_gitlink(fx: &Fx, at: &str) -> String {
    let info = format!("160000,{at},sub");
    let index = fx._tmp.path().join("sub-index");
    let env = [("GIT_INDEX_FILE", index.to_str().unwrap())];
    git_env(&fx.primary, &["read-tree", "B"], &env, None);
    git_env(
        &fx.primary,
        &["update-index", "--add", "--cacheinfo", &info],
        &env,
        None,
    );
    let tree = git_env(&fx.primary, &["write-tree"], &env, None);
    let made = git(&fx.primary, &["commit-tree", &tree, "-p", "B", "-m", "sub"]);
    let old = git(&fx.primary, &["rev-parse", "B"]);
    git(&fx.primary, &["update-ref", "refs/heads/B", &made, &old]);
    made
}

#[test]
fn a_nested_repository_whose_own_head_moved_is_not_an_edit() {
    let fx = fixture(BASE);
    let recorded = git(&fx.primary, &["rev-parse", "HEAD"]);
    let with_sub = commit_gitlink(&fx, &recorded);
    git(&fx.c, &["reset", "-q", "--hard", &with_sub]);
    let fx = Fx {
        o: CommitId::parse(&with_sub).unwrap(),
        ..fx
    };
    let sub = fx.c.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    git(&sub, &["init", "-q", "-b", "main"]);
    git(&sub, &["config", "user.email", "t@t"]);
    git(&sub, &["config", "user.name", "T"]);
    write(&sub, "s", "s\n");
    git(&sub, &["add", "s"]);
    git(&sub, &["commit", "-qm", "own head"]);
    let bumped = with_sub.clone();
    commit_gitlink(&fx, &bumped);

    let planned = fx.plan();

    let sub = path(&planned, "sub");
    assert_eq!(sub.conflict, None, "{sub:?}");
    assert!(!sub.has_file);
    assert_eq!(
        sub.index_target,
        IndexTarget::Merged(Entry {
            mode: GITLINK.to_owned(),
            oid: bumped,
        })
    );
}

#[test]
fn a_new_path_outside_the_sparse_rules_has_no_file_component() {
    let fx = fixture(&[("d/a", "a\n"), ("e/b", "b\n")]);
    git(&fx.c, &["sparse-checkout", "set", "--cone", "d"]);
    fx.move_branch(&[("e/new", Some("new\n")), ("d/new", Some("new\n"))]);

    let planned = fx.plan();

    assert!(!path(&planned, "e/new").has_file);
    assert!(path(&planned, "d/new").has_file);
    assert!(planned.held.is_empty(), "{:?}", planned.held);
}

#[test]
fn planning_writes_nothing_in_the_checkout() {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED, ("added", Some("new\n"))]);
    write(&fx.c, "f1", "A-mine\nb\nc\nd\ne\n");
    write(&fx.c, "f2", "two staged\n");
    git(&fx.c, &["add", "f2"]);
    write(&fx.c, "f2", "two edited\n");
    write(&fx.c, "u", "untracked\n");
    let before = fx.state();

    let planned = fx.plan();

    assert_eq!(fx.state(), before);
    assert_eq!(read(&fx.c, "f1"), "A-mine\nb\nc\nd\ne\n");
    let leftovers: Vec<String> = std::fs::read_dir(git_path(&fx.c, ".").unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("rwv-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    assert!(!planned.plan.paths.is_empty());
}

#[test]
fn the_plan_commit_reads_back_as_planned_and_holds_its_inputs() {
    let fx = fixture(BASE);
    let attributes = format!("f3 merge={DERIVED_CONTENT_DRIVER_NAME}\n");
    let n = fx.move_branch(&[
        MOVED,
        (".gitattributes", Some(&attributes)),
        ("f3", Some("three from the branch\n")),
        ("f2", None),
        ("we ird\t\"name\"\u{e9}", Some("odd\n")),
    ]);
    write(&fx.c, "f1", "A-mine\nb\nc\nd\ne\n");
    git(&fx.c, &["add", "f1"]);
    write(&fx.c, "f1", "A-other\nb\nc\nd\ne\n");
    write(&fx.c, "f3", "three from the checkout\n");

    let planned = fx.plan();
    let read = read_plan(&fx.c, &planned.plan.id).unwrap();

    assert_eq!(read, planned.plan);
    let parents = git(
        &fx.c,
        &["rev-list", "--parents", "-n1", planned.plan.id.as_str()],
    );
    assert_eq!(
        parents,
        format!(
            "{} {} {} {}",
            planned.plan.id.as_str(),
            planned.plan.work_snapshot.as_str(),
            planned.plan.index_snapshot.as_str(),
            n.as_str()
        )
    );
    let index_of_plan =
        tree_listing(&fx.c, &format!("{}:index", planned.plan.id.as_str())).unwrap();
    assert_eq!(index_of_plan.get("f3"), Some(&fx.entry(&n, "f3")));
    assert_eq!(index_of_plan.get("f2"), None);
    assert_eq!(
        index_of_plan.get("f1"),
        Some(&fx.blob("A-mine\nb\nc\nd\ne\n")),
        "a conflicted path keeps its snapshot entry"
    );
}

#[test]
fn quoting_a_path_round_trips_as_git_spells_it() {
    for path in [
        "plain/path",
        "tab\there",
        "quote\"d",
        "back\\slash",
        "caf\u{e9}",
        "nl\nx",
    ] {
        assert_eq!(unquoted(&quoted(path)).as_deref(), Some(path));
    }
    assert_eq!(quoted("caf\u{e9}"), "\"caf\\303\\251\"");
    assert_eq!(quoted("plain/path"), "plain/path");
}

// ---------------------------------------------------------------------------
// The write rule
// ---------------------------------------------------------------------------

/// What C5 would leave: every file component written to its target.
fn write_files(fx: &Fx, plan: &Plan) {
    for planned in plan.paths.iter().filter(|p| p.has_file) {
        match &planned.file_target {
            Some(entry) => std::fs::write(
                on_disk(&fx.c, &planned.path),
                run_bytes(&fx.c, &["cat-file", "blob", &entry.oid], &[], None).unwrap(),
            )
            .unwrap(),
            None => {
                let _ = std::fs::remove_file(on_disk(&fx.c, &planned.path));
            }
        }
    }
}

fn rule_of<'a>(classified: &'a [Classified], name: &str) -> &'a Classified {
    classified.iter().find(|c| c.path == name).unwrap()
}

fn conflicted_fixture() -> (Fx, Planned) {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED, ("f3", Some("three moved\n"))]);
    write(&fx.c, "f1", "A-mine\nb\nc\nd\ne\n");
    let planned = fx.plan();
    (fx, planned)
}

#[test]
fn before_any_write_every_component_is_at_its_input() {
    let (fx, planned) = conflicted_fixture();

    let classified = classify(&fx.c, &planned.plan, &BTreeSet::new()).unwrap();

    for c in &classified {
        assert_eq!(c.file, Some(Standing::AtInput), "{c:?}");
        assert_eq!(c.index, Standing::AtInput, "{c:?}");
        assert_eq!(c.rule, Rule::Write, "{c:?}");
    }
}

#[test]
fn files_written_and_the_record_not_yet_are_at_target_and_at_input() {
    let (fx, planned) = conflicted_fixture();
    write_files(&fx, &planned.plan);

    let classified = classify(&fx.c, &planned.plan, &BTreeSet::new()).unwrap();

    for c in &classified {
        assert_eq!(c.file, Some(Standing::AtTarget), "{c:?}");
        assert_eq!(c.index, Standing::AtInput, "{c:?}");
        assert_eq!(c.rule, Rule::Write, "{c:?}");
    }
}

#[test]
fn a_touched_but_unchanged_file_is_not_an_edit() {
    let (fx, planned) = conflicted_fixture();
    write(&fx.c, "f3", "three\n");

    let classified = classify(&fx.c, &planned.plan, &BTreeSet::new()).unwrap();

    assert_eq!(rule_of(&classified, "f3").file, Some(Standing::AtInput));
}

#[test]
fn a_file_edited_after_the_stop_becomes_a_stopped_carry_conflict_holding_it_as_stage_three() {
    let (fx, planned) = conflicted_fixture();
    write_files(&fx, &planned.plan);
    write(&fx.c, "f3", "edited after the stop\n");

    let classified = classify(&fx.c, &planned.plan, &BTreeSet::new()).unwrap();

    let f3 = rule_of(&classified, "f3");
    assert_eq!(f3.file, Some(Standing::Changed));
    let p3 = path(&planned, "f3");
    assert_eq!(
        f3.rule,
        Rule::ChangedAfterStop {
            before: p3.before_file.clone(),
            carried: p3.file_target.clone(),
            standing: Some(fx.blob("edited after the stop\n")),
        }
    );
}

#[test]
fn a_file_removed_after_the_stop_is_a_stopped_carry_conflict_with_no_third_stage() {
    let (fx, planned) = conflicted_fixture();
    std::fs::remove_file(fx.c.join("f3")).unwrap();

    let classified = classify(&fx.c, &planned.plan, &BTreeSet::new()).unwrap();

    assert!(matches!(
        rule_of(&classified, "f3").rule,
        Rule::ChangedAfterStop { standing: None, .. }
    ));
}

#[test]
fn a_conflict_the_operator_resolved_and_recorded_is_kept() {
    let (fx, planned) = conflicted_fixture();
    write_files(&fx, &planned.plan);
    write(&fx.c, "f1", "A-resolved\nb\nc\nd\ne\n");
    git(&fx.c, &["add", "f1"]);

    let classified = classify(&fx.c, &planned.plan, &BTreeSet::new()).unwrap();

    assert_eq!(rule_of(&classified, "f1").rule, Rule::Resolved);
}

#[test]
fn a_marker_file_recorded_unchanged_counts_as_input_so_the_stages_are_written() {
    let (fx, planned) = conflicted_fixture();
    write_files(&fx, &planned.plan);
    git(&fx.c, &["add", "f1"]);

    let classified = classify(&fx.c, &planned.plan, &BTreeSet::new()).unwrap();

    let f1 = rule_of(&classified, "f1");
    assert_eq!(
        (f1.file, f1.index),
        (Some(Standing::AtTarget), Standing::AtInput)
    );
    assert_eq!(f1.rule, Rule::Write);
}

#[test]
fn recording_the_pre_carry_file_of_an_unwritten_conflict_is_not_a_resolution() {
    let (fx, planned) = conflicted_fixture();
    git(&fx.c, &["add", "f1"]);

    let classified = classify(&fx.c, &planned.plan, &BTreeSet::new()).unwrap();

    let f1 = rule_of(&classified, "f1");
    assert_eq!(
        (f1.file, f1.index),
        (Some(Standing::AtInput), Standing::Changed)
    );
    let p1 = path(&planned, "f1");
    assert_eq!(
        f1.rule,
        Rule::ChangedAfterStop {
            before: p1.before_index.clone(),
            carried: p1.file_target.clone(),
            standing: Some(fx.blob("A-mine\nb\nc\nd\ne\n")),
        }
    );
}

#[test]
fn a_record_at_its_target_is_at_target() {
    let (fx, planned) = conflicted_fixture();
    write_files(&fx, &planned.plan);
    let f3 = path(&planned, "f3");
    let IndexTarget::Merged(target) = &f3.index_target else {
        panic!("{:?}", f3.index_target)
    };
    let info = format!("{},{},f3", target.mode, target.oid);
    git(&fx.c, &["update-index", "--cacheinfo", &info]);

    let classified = classify(&fx.c, &planned.plan, &BTreeSet::new()).unwrap();

    let f3 = rule_of(&classified, "f3");
    assert_eq!(
        (f3.file, f3.index),
        (Some(Standing::AtTarget), Standing::AtTarget)
    );
    assert_eq!(f3.rule, Rule::Write);
}

#[test]
fn an_intent_to_add_entry_named_at_planning_is_at_input() {
    let fx = fixture(BASE);
    fx.move_branch(&[("added", Some("theirs\n"))]);
    write(&fx.c, "added", "mine\n");
    git(&fx.c, &["add", "-N", "added"]);
    let planned = fx.plan();
    let intent: BTreeSet<String> = planned.intent_to_add.iter().cloned().collect();

    let named = classify(&fx.c, &planned.plan, &intent).unwrap();
    let unnamed = classify(&fx.c, &planned.plan, &BTreeSet::new()).unwrap();

    assert_eq!(rule_of(&named, "added").index, Standing::AtInput);
    assert_eq!(rule_of(&unnamed, "added").index, Standing::Changed);
}

#[test]
fn the_working_copy_tree_holds_untracked_files_and_no_ignored_one() {
    let fx = fixture(BASE);
    fx.move_branch(&[MOVED]);
    std::fs::write(git_path(&fx.c, "info/exclude").unwrap(), "ignored\n").unwrap();
    write(&fx.c, "untracked", "u\n");
    write(&fx.c, "ignored", "i\n");
    write(&fx.c, "f2", "two edited\n");

    let planned = fx.plan();

    let tree = tree_listing(&fx.c, &planned.working_copy).unwrap();
    assert_eq!(tree.get("untracked"), Some(&fx.blob("u\n")));
    assert_eq!(tree.get("f2"), Some(&fx.blob("two edited\n")));
    assert!(!tree.contains_key("ignored"));
}
