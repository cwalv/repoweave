//! A submodule at another commit than its member records: what is said of
//! where it stands, and that no command named for it takes a commit off the
//! last name it has.

use std::path::{Path, PathBuf};

use super::submodule_update_test::{git, init_repo, leaves_some, rwv, rwv_output, weave, Weave};
use crate::common;

pub(super) const ONE: &str = "libs/one";
const TWO: &str = "libs/two";

pub(super) struct Seat {
    pub(super) weave: Weave,
    pub(super) member: String,
    /// The member's checkout in the workweave `s`.
    pub(super) app: PathBuf,
}

/// A seat whose member records the third commit of one repository at [`ONE`]
/// and at [`TWO`].
pub(super) fn seat() -> Seat {
    seat_after(|_, _| ())
}

/// [`seat`], made once `first` has done its work in the canonical clone of the
/// member it is given.
pub(super) fn seat_after(first: impl FnOnce(&Weave, &str)) -> Seat {
    let weave = weave();
    let lib = upstream_lib(&weave);
    init_repo(&lib, &["lib.txt"]);
    for commit in ["second", "third"] {
        git(&lib, &["commit", "--allow-empty", "-m", commit]);
    }
    let url = common::file_url(&lib);
    for path in [ONE, TWO] {
        git(&weave.upstream_app, &["submodule", "add", &url, path]);
    }
    git(&weave.upstream_app, &["commit", "-m", "add libs"]);
    let member = weave.add();
    weave.lock_and_commit();
    first(&weave, &member);
    let app = weave.seat("s").join(&member);
    Seat { weave, member, app }
}

pub(super) fn upstream_lib(weave: &Weave) -> PathBuf {
    weave.upstream_app.parent().unwrap().join("lib")
}

/// Has the member's canonical clone record `commit`, which the submodule's
/// upstream has, at [`ONE`].
pub(super) fn primary_records(weave: &Weave, member: &str, commit: &str) {
    let canonical = weave.canonical(member);
    let one = canonical.join(ONE);
    git(&one, &["fetch", "origin"]);
    git(&one, &["checkout", "--detach", commit]);
    git(&canonical, &["commit", "-m", "move one", "--", ONE]);
    weave.lock_and_commit();
}

pub(super) fn commits_in(sub: &Path, n: usize) {
    for _ in 0..n {
        git(sub, &["commit", "--allow-empty", "-m", "made here"]);
    }
}

fn steps_back(sub: &Path) {
    git(sub, &["checkout", "--detach", "HEAD~1"]);
}

impl Seat {
    pub(super) fn workweave(&self) -> PathBuf {
        let ww = self.app.ancestors().nth(3).unwrap().to_path_buf();
        assert!(ww.join(".rwv-workweave").exists(), "{}", ww.display());
        ww
    }

    fn record_in_the_seat(&self) {
        git(&self.app, &["commit", "-m", "record it", "--", ONE]);
        rwv(&self.workweave(), &["lock", "--commit"]);
    }

    /// What the refused delete of the workweave says.
    fn refused_delete(&self) -> String {
        let (done, said) = rwv_output(&self.weave.primary, &["workweave", "delete", "s"]);
        assert!(!done, "{said}");
        said
    }
}

/// The git commands `said` prints, each from the member's checkout on.
fn ways(said: &str) -> Vec<&str> {
    let lines = said.lines().map(str::trim);
    let commands = lines.filter(|line| line.starts_with("git -C "));
    commands
        .map(|line| line.split_once("/app").unwrap().1.trim())
        .collect()
}

#[test]
fn commits_made_in_a_submodule_are_counted_and_no_move_off_them_is_named() {
    for parted in [false, true] {
        let seat = seat();
        let one = seat.app.join(ONE);
        if parted {
            steps_back(&one);
        }
        commits_in(&one, 2);
        let at = git(&one, &["rev-parse", "HEAD"]);

        let said = seat.refused_delete();

        let stands = match parted {
            false => "2 commits beyond the recorded one",
            true => "parted from the recorded one, 2 commits beyond it and 1 commit behind it",
        };
        let line = format!(
            "{ONE}: {stands}; no branch, tag or remote's copy holds {}",
            &at[..12]
        );
        assert!(said.contains(&line), "no `{line}`: {said}");
        assert!(said.contains("edits submodule at another commit"), "{said}");
        assert_eq!(
            ways(&said),
            [
                format!("/{ONE} branch <branch> {at}"),
                format!("/{ONE} push -u origin <branch>"),
                format!("commit -m <message> -- {ONE}"),
            ],
            "{said}"
        );
        assert!(!said.contains("--discard-uncommitted"), "{said}");
    }
}

#[test]
fn a_submodule_whose_commits_a_branch_holds_may_be_moved_or_recorded() {
    let seat = seat();
    let one = seat.app.join(ONE);
    git(&one, &["switch", "-c", "mine"]);
    commits_in(&one, 1);

    let said = seat.refused_delete();

    let line = format!("{ONE}: 1 commit beyond the recorded one\n");
    assert!(said.contains(&line), "{said}");
    assert_eq!(
        ways(&said),
        [
            format!("-c submodule.recurse=false submodule update --checkout -- {ONE}"),
            format!("commit -m <message> -- {ONE}"),
        ],
        "{said}"
    );
}

#[test]
fn a_submodule_is_behind_where_the_recorded_commit_has_all_it_has() {
    let seat = seat();
    steps_back(&seat.app.join(TWO));

    let said = seat.refused_delete();

    assert!(said.contains("edits submodule behind"), "{said}");
    let line = format!("{TWO}: 1 commit behind the recorded one\n");
    assert!(said.contains(&line), "{said}");
    assert_eq!(
        ways(&said),
        [format!(
            "-c submodule.recurse=false submodule update --checkout -- {TWO}"
        )],
        "{said}"
    );
}

#[test]
fn of_two_submodules_only_the_one_a_move_takes_nothing_from_is_named_to_move() {
    let seat = seat();
    let one = seat.app.join(ONE);
    commits_in(&one, 1);
    steps_back(&seat.app.join(TWO));
    let at = git(&one, &["rev-parse", "HEAD"]);

    let said = seat.refused_delete();

    assert!(!said.contains("edits submodule behind"), "{said}");
    for line in [
        format!("{ONE}: 1 commit beyond the recorded one; no branch"),
        format!("{TWO}: 1 commit behind the recorded one\n"),
    ] {
        assert!(said.contains(&line), "no `{line}`: {said}");
    }
    assert_eq!(
        ways(&said),
        [
            format!("/{ONE} branch <branch> {at}"),
            format!("/{ONE} push -u origin <branch>"),
            format!("-c submodule.recurse=false submodule update --checkout -- {TWO}"),
            format!("commit -m <message> -- {ONE}"),
        ],
        "{said}"
    );
}

#[test]
fn no_verb_names_a_command_that_leaves_a_submodules_commit_without_a_name() {
    let seat = seat();
    let ww = seat.workweave();
    let canonical = seat.weave.canonical(&seat.member);
    let subs = [seat.app.join(ONE), canonical.join(ONE)];
    let made: Vec<String> = subs
        .iter()
        .map(|sub| {
            commits_in(sub, 1);
            git(sub, &["rev-parse", "HEAD"])
        })
        .collect();
    let primary = seat.weave.primary.as_path();
    let remove = ["member", "remove", seat.member.as_str(), "--delete"];
    let mut judged = 0;
    for (at, args) in [
        (ww.as_path(), &["status"][..]),
        (&ww, &["lock"]),
        (&ww, &["update"]),
        (&ww, &["sync"]),
        (&ww, &["land"]),
        (&ww, &["doctor"]),
        (&ww, &["doctor", "--fix"]),
        (primary, &["status"]),
        (primary, &["lock"]),
        (primary, &["update"]),
        (primary, &["update", "--remote"]),
        (primary, &["doctor", "--fix"]),
        (primary, &["workweave", "delete", "s"]),
        (primary, &remove),
    ] {
        let (_, said) = rwv_output(at, args);
        judged += usize::from(said.contains("edits submodule at another commit"));
        for lost in ["submodule behind", "submodule update", "checkout --detach"] {
            assert!(!said.contains(lost), "`{lost}`, {args:?}: {said}");
        }
    }
    assert!(judged >= 3, "only {judged} verbs said how it stands");
    for (sub, made) in subs.iter().zip(&made) {
        assert_eq!(&git(sub, &["rev-parse", "HEAD"]), made);
    }
}

#[test]
fn a_submodule_on_a_commit_only_the_recorded_one_holds_is_moved_and_not_moved_back_off_the_recorded_one(
) {
    let seat = seat();
    let one = seat.app.join(ONE);
    let earlier = git(&one, &["rev-parse", "HEAD"]);
    commits_in(&one, 2);
    let recorded = git(&one, &["rev-parse", "HEAD"]);
    seat.record_in_the_seat();
    steps_back(&one);

    let said = rwv(&seat.workweave(), &["update"]);

    assert_eq!(git(&one, &["rev-parse", "HEAD"]), recorded, "{said}");
    assert!(
        said.contains(&format!("{ONE}: submodule moved to")),
        "{said}"
    );

    let gitlink = format!("160000,{earlier},{ONE}");
    git(&seat.app, &["update-index", "--cacheinfo", &gitlink]);
    git(&seat.app, &["commit", "-m", "take it back"]);

    let said = leaves_some(&seat.workweave(), &["update"]);

    assert_eq!(git(&one, &["rev-parse", "HEAD"]), recorded, "{said}");
    let unnamed = format!("no branch, tag or remote's copy holds {}", &recorded[..12]);
    assert!(said.contains(&unnamed), "{said}");
    assert!(!said.contains("checkout --detach"), "{said}");
}

#[test]
fn a_commit_only_a_ref_that_comes_and_goes_holds_has_no_name() {
    for holder in ["refs/stash", "refs/rwv/kept"] {
        let seat = seat();
        let one = seat.app.join(ONE);
        commits_in(&one, 1);
        let made = git(&one, &["rev-parse", "HEAD"]);
        if holder == "refs/stash" {
            std::fs::write(one.join("lib.txt"), "set aside\n").unwrap();
            git(&one, &["stash", "push"]);
        } else {
            git(&one, &["update-ref", holder, &made]);
        }
        let held = git(&one, &["for-each-ref", "--contains", &made]);
        assert!(held.contains(holder), "{held}");

        let updated = leaves_some(&seat.workweave(), &["update"]);
        let said = seat.refused_delete();

        assert_eq!(git(&one, &["rev-parse", "HEAD"]), made, "{updated}");
        let unnamed = format!("no branch, tag or remote's copy holds {}", &made[..12]);
        let keeps = format!("branch <branch> {made}");
        for said in [&updated, &said] {
            assert!(said.contains(&unnamed), "{holder}: {said}");
            assert!(said.contains(&keeps), "{holder}: {said}");
            assert!(!said.contains("submodule update"), "{holder}: {said}");
            assert!(!said.contains("checkout --detach"), "{holder}: {said}");
        }
        if holder == "refs/stash" {
            git(&one, &["stash", "pop"]);
            assert_eq!(git(&one, &["for-each-ref", "--contains", &made]), "");
        }
        let keeps = keeps.replace("<branch>", "mine");
        git(&one, &keeps.split(' ').collect::<Vec<_>>());
        let held = git(&one, &["for-each-ref", "--contains", &made]);
        assert!(held.contains("refs/heads/mine"), "{held}");
    }
}

#[test]
fn a_submodule_whose_commit_a_branch_holds_beside_a_stash_is_moved() {
    let seat = seat();
    let one = seat.app.join(ONE);
    let recorded = git(&one, &["rev-parse", "HEAD"]);
    commits_in(&one, 1);
    git(&one, &["branch", "mine"]);
    std::fs::write(one.join("lib.txt"), "set aside\n").unwrap();
    git(&one, &["stash", "push"]);

    let said = rwv(&seat.workweave(), &["update"]);

    assert!(
        said.contains(&format!("{ONE}: submodule moved to")),
        "{said}"
    );
    assert_eq!(git(&one, &["rev-parse", "HEAD"]), recorded);
}

#[test]
fn a_submodule_with_an_operation_in_progress_is_left_and_only_ending_it_is_named() {
    for (op, begins) in [
        (
            "rebase",
            &[&["rebase", "--exec", "false", "HEAD~2"][..]][..],
        ),
        (
            "bisect",
            &[
                &["bisect", "start"],
                &["bisect", "bad"],
                &["bisect", "good", "HEAD~2"],
            ],
        ),
    ] {
        let seat = seat();
        let one = seat.app.join(ONE);
        commits_in(&one, 2);
        let recorded = git(&one, &["rev-parse", "HEAD"]);
        seat.record_in_the_seat();
        for args in begins {
            common::git()
                .current_dir(&one)
                .args(*args)
                .output()
                .unwrap();
        }
        let at = git(&one, &["rev-parse", "HEAD"]);
        assert_ne!(at, recorded);

        let updated = leaves_some(&seat.workweave(), &["update"]);
        let said = seat.refused_delete();

        assert_eq!(git(&one, &["rev-parse", "HEAD"]), at, "{updated}");
        for said in [&updated, &said] {
            assert!(
                said.contains(&format!("a {op} is in progress in it")),
                "{said}"
            );
            for moves in ["submodule update", "checkout --detach", "commit -m"] {
                assert!(!said.contains(moves), "`{moves}`, {op}: {said}");
            }
        }
        assert!(
            ways(&said).contains(&format!("/{ONE} status").as_str()),
            "{said}"
        );
        assert!(!said.contains("--discard-uncommitted"), "{said}");
    }
}

#[test]
fn a_switch_names_each_submodule_that_comes_along_with_its_member() {
    let seat = seat();
    let (weave, member) = (&seat.weave, &seat.member);
    let one = weave.canonical(member).join(ONE);
    let on_main = git(&one, &["rev-parse", "HEAD"]);
    rwv(&weave.primary, &["branch", "create", "dev"]);
    let on_dev = git(&one, &["rev-parse", "HEAD~1"]);
    primary_records(weave, member, &on_dev);

    for (branch, recorded) in [("main", on_main), ("dev", on_dev)] {
        let said = rwv(&weave.primary, &["switch", branch]);

        assert_eq!(git(&one, &["rev-parse", "HEAD"]), recorded, "{said}");
        let moved = format!("rwv switch: {member}/{ONE}: submodule moved to");
        assert_eq!(said.matches(&moved).count(), 1, "{said}");
        assert!(!said.contains(TWO), "{said}");
    }
}

/// A seat made while its member recorded a published commit, `at`, that the
/// member's canonical clone has since left for the one before.
struct TakenBack {
    seat: Seat,
    at: String,
    recorded: String,
}

fn taken_back() -> TakenBack {
    let mut at = String::new();
    let mut recorded = String::new();
    let seat = seat_after(|weave, member| {
        let lib = upstream_lib(weave);
        recorded = git(&lib, &["rev-parse", "HEAD"]);
        commits_in(&lib, 1);
        at = git(&lib, &["rev-parse", "HEAD"]);
        primary_records(weave, member, &at);
    });
    let one = seat.app.join(ONE);
    assert_eq!(git(&one, &["rev-parse", "HEAD"]), at);
    primary_records(&seat.weave, &seat.member, &recorded);
    TakenBack { seat, at, recorded }
}

#[test]
fn a_submodule_its_member_took_back_off_a_commit_a_remotes_copy_holds_is_moved_along() {
    let TakenBack { seat, recorded, .. } = taken_back();
    let one = seat.app.join(ONE);

    let said = rwv(&seat.workweave(), &["sync"]);

    assert_eq!(git(&one, &["rev-parse", "HEAD"]), recorded);
    assert!(
        said.contains(&format!("{ONE}: submodule moved to")),
        "{said}"
    );
}

#[test]
fn a_commit_made_in_a_submodule_and_recorded_unpublished_stays_when_the_member_takes_it_back() {
    let seat = seat();
    let one = seat.app.join(ONE);
    let third = git(&one, &["rev-parse", "HEAD"]);
    git(&one, &["commit", "--allow-empty", "-m", "only here"]);
    let made = git(&one, &["rev-parse", "HEAD"]);
    git(&seat.app, &["commit", "-m", "record it", "--", ONE]);
    let gitlink = format!("160000,{third},{ONE}");
    git(&seat.app, &["update-index", "--cacheinfo", &gitlink]);
    git(&seat.app, &["commit", "-m", "take it back"]);
    main_records_a_new_commit(&seat);

    let (_, said) = rwv_output(&seat.workweave(), &["sync"]);

    assert_eq!(git(&one, &["rev-parse", "HEAD"]), made, "{said}");
    assert!(!said.contains("checkout --detach"), "{said}");
    assert!(!said.contains("submodule update"), "{said}");
}

/// Moves the upstream library on a commit, has the member's canonical clone
/// record it, and returns it.
fn main_records_a_new_commit(seat: &Seat) -> String {
    let lib = upstream_lib(&seat.weave);
    commits_in(&lib, 1);
    let commit = git(&lib, &["rev-parse", "HEAD"]);
    primary_records(&seat.weave, &seat.member, &commit);
    commit
}

#[test]
fn a_clean_submodule_main_moves_again_and_again_goes_along_each_time() {
    for by_rebase in [false, true] {
        let seat = seat();
        let one = seat.app.join(ONE);
        if by_rebase {
            git(&seat.app, &["commit", "--allow-empty", "-m", "mine"]);
            rwv(&seat.workweave(), &["lock", "--commit"]);
        }
        for _ in 0..3 {
            let recorded = main_records_a_new_commit(&seat);

            let said = rwv(&seat.workweave(), &["sync"]);

            assert_eq!(git(&one, &["rev-parse", "HEAD"]), recorded, "{said}");
            let moved = format!("{ONE}: submodule moved to {}", &recorded[..12]);
            assert!(said.contains(&moved), "{said}");
            assert!(!said.contains("left where it stands"), "{said}");
        }
        rwv(&seat.workweave(), &["lock", "--commit"]);
    }
}

#[test]
fn moving_a_submodule_its_member_took_back_is_named_before_recording_it() {
    let TakenBack { seat, at, .. } = taken_back();
    git(&seat.app, &["merge", "--ff-only", "main"]);

    let said = seat.refused_delete();

    let line = format!("{ONE}: 1 commit beyond the recorded one\n");
    assert!(said.contains(&line), "{at}: {said}");
    assert_eq!(
        ways(&said),
        [
            format!("-c submodule.recurse=false submodule update --checkout -- {ONE}"),
            format!("commit -m <message> -- {ONE}"),
        ],
        "{said}"
    );
    let record = "in place of the commit it records now, the one each submodule named stands at, \
                  and publish that one";
    assert!(said.contains(record), "{said}");
}

#[test]
fn fetching_a_recorded_commit_the_submodule_lacks_is_named_before_recording_it() {
    let seat = seat();
    let lib = upstream_lib(&seat.weave);
    commits_in(&lib, 1);
    let recorded = git(&lib, &["rev-parse", "HEAD"]);
    let gitlink = format!("160000,{recorded},{ONE}");
    git(&seat.app, &["update-index", "--cacheinfo", &gitlink]);
    git(&seat.app, &["commit", "-m", "as a pull brings it"]);

    let (done, said) = rwv_output(&seat.app, &["lock"]);
    assert!(!done, "{said}");

    assert!(
        said.contains(
            "and its store lacks the recorded one; moving it overwrites an ignored file that \
             commit has under the same name\n"
        ),
        "{said}"
    );
    assert_eq!(
        ways(&said),
        [
            format!("-c submodule.recurse=false submodule update --checkout -- {ONE}"),
            format!("commit -m <message> -- {ONE}"),
        ],
        "{said}"
    );
    git(&seat.app, &["submodule", "update", "--checkout", "--", ONE]);
    let at = git(&seat.app.join(ONE), &["rev-parse", "HEAD"]);
    assert_eq!(at, recorded);
}

/// Has git ignore `path` in `checkout`, and puts a file of mine there.
pub(super) fn ignored_file(checkout: &Path, path: &str) {
    let at = ["rev-parse", "--path-format=absolute", "--git-path"];
    let exclude = PathBuf::from(git(checkout, &[&at[..], &["info/exclude"]].concat()));
    std::fs::create_dir_all(exclude.parent().unwrap()).unwrap();
    std::fs::write(exclude, format!("{path}\n")).unwrap();
    let file = common::under(checkout, path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "mine\n").unwrap();
    assert_eq!(git(checkout, &["status", "--porcelain"]), "");
}

pub(super) fn commit_file(repo: &Path, path: &str) -> String {
    let file = common::under(repo, path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, "theirs\n").unwrap();
    git(repo, &["add", "-f", "--", path]);
    git(repo, &["commit", "-m", path]);
    git(repo, &["rev-parse", "HEAD"])
}

pub(super) fn is_mine(checkout: &Path, path: &str) -> bool {
    std::fs::read_to_string(common::under(checkout, path)).is_ok_and(|text| text == "mine\n")
}

/// `said` leaves `submodule` over `named`, and the line it gives refuses while
/// what is `mine` stands there, and moves the submodule once it is gone.
pub(super) fn assert_left_over(
    said: &str,
    submodule: &Path,
    mine: &str,
    named: &str,
    recorded: &str,
) {
    let stood = git(submodule, &["rev-parse", "HEAD"]);
    let left = format!(
        "1 commit behind the recorded one: it has untracked file(s) that would be overwritten: \
         {named}. Move or remove them first; `git -C "
    );
    assert!(said.contains(&left), "no `{left}`: {said}");
    assert!(is_mine(submodule, mine), "{said}");
    let line = common::advised_command(said, "git -C ");
    assert!(!common::run_advised(&line, submodule).status.success());
    assert!(is_mine(submodule, mine), "{line}");
    assert_eq!(git(submodule, &["rev-parse", "HEAD"]), stood);

    std::fs::remove_file(common::under(submodule, mine)).unwrap();
    assert!(
        common::run_advised(&line, submodule).status.success(),
        "{line}"
    );
    assert_eq!(git(submodule, &["rev-parse", "HEAD"]), recorded);
}

#[test]
fn a_move_leaves_a_submodule_whose_ignored_file_it_would_overwrite_and_no_way_named_takes_it() {
    for (theirs, mine, named) in [
        (".env", ".env", ".env"),
        ("out/f", "out/f", "out/f"),
        ("out", "out/f", "out"),
        ("x/y", "x", "x"),
    ] {
        let seat = seat();
        let one = seat.app.join(ONE);
        ignored_file(&one, mine);
        let recorded = commit_file(&upstream_lib(&seat.weave), theirs);
        primary_records(&seat.weave, &seat.member, &recorded);

        let synced = rwv(&seat.workweave(), &["sync"]);

        let refused = seat.refused_delete();
        let line = format!(
            "{ONE}: 1 commit behind the recorded one; it has untracked file(s) that would be \
             overwritten: {named}. Move or remove them first\n"
        );
        assert!(refused.contains(&line), "no `{line}`: {refused}");
        assert_eq!(ways(&refused), [""; 0], "{refused}");
        assert_left_over(&synced, &one, mine, named, &recorded);
    }
}

#[test]
fn the_line_that_moves_submodules_names_none_whose_ignored_file_it_would_overwrite() {
    let seat = seat();
    ignored_file(&seat.app.join(ONE), "f");
    let lib = upstream_lib(&seat.weave);
    let recorded = commit_file(&lib, "f");
    for path in [ONE, TWO] {
        git(&seat.app.join(path), &["fetch", "origin"]);
        let gitlink = format!("160000,{recorded},{path}");
        git(&seat.app, &["update-index", "--cacheinfo", &gitlink]);
    }
    git(&seat.app, &["commit", "-m", "as a merge brings it"]);

    let said = seat.refused_delete();

    assert_eq!(
        ways(&said),
        [format!(
            "-c submodule.recurse=false submodule update --checkout -- {TWO}"
        )],
        "{said}"
    );
}

#[test]
fn an_ignored_file_the_recorded_commit_lacks_does_not_hold_a_submodule() {
    let seat = seat();
    let one = seat.app.join(ONE);
    ignored_file(&one, "out/f");
    let recorded = commit_file(&upstream_lib(&seat.weave), "out/g");
    primary_records(&seat.weave, &seat.member, &recorded);

    let said = rwv(&seat.workweave(), &["sync"]);

    assert_eq!(git(&one, &["rev-parse", "HEAD"]), recorded, "{said}");
    assert!(is_mine(&one, "out/f"), "{said}");
}

#[test]
fn a_switch_fills_the_submodule_of_a_member_that_stands_and_lacks_its_files() {
    let seat = seat();
    let one = seat.app.join(ONE);
    git(&seat.app, &["submodule", "deinit", ONE]);
    let modules = git(&seat.app, &["rev-parse", "--absolute-git-dir"]);
    std::fs::remove_dir_all(Path::new(&modules).join("modules").join(ONE)).unwrap();
    assert!(!one.join("lib.txt").exists());

    let said = rwv(&seat.workweave(), &["switch", "--detach", "HEAD"]);

    assert!(one.join("lib.txt").exists(), "{said}");
}

#[test]
fn a_landing_leaves_the_targets_submodule_whose_ignored_file_it_would_overwrite() {
    let seat = seat();
    let lib = upstream_lib(&seat.weave);
    let recorded = commit_file(&lib, ".env");
    let one = seat.app.join(ONE);
    git(&one, &["fetch", "origin"]);
    git(&one, &["checkout", "--detach", &recorded]);
    seat.record_in_the_seat();
    let landed_on = seat.weave.canonical(&seat.member).join(ONE);
    git(&landed_on, &["fetch", "origin"]);
    ignored_file(&landed_on, ".env");

    let said = rwv(&seat.workweave(), &["land"]);

    assert_left_over(&said, &landed_on, ".env", ".env", &recorded);
}

/// Commits on a branch `mine` in the canonical clone's copy of each of `subs`,
/// published nowhere, and stands it there; the commits, in order.
fn branches_in_the_primary(canonical: &Path, subs: &[&str]) -> Vec<String> {
    let made = subs.iter().map(|sub| {
        let sub = canonical.join(sub);
        git(&sub, &["switch", "-c", "mine"]);
        commits_in(&sub, 1);
        git(&sub, &["rev-parse", "HEAD"])
    });
    made.collect()
}

#[test]
fn a_seats_submodule_has_the_copies_its_remote_has_and_no_branch_of_the_primarys() {
    const RELATIVE: &str = "libs/relative";
    const NESTED: &str = "libs/sub/deep";
    let subs = [ONE, RELATIVE, NESTED];
    let seat = seat_after(|weave, member| {
        git(
            &weave.upstream_app,
            &["submodule", "add", "../lib", RELATIVE],
        );
        git(&weave.upstream_app, &["commit", "-m", "add relative"]);
        rwv(&weave.primary, &["update", "--remote"]);
        weave.lock_and_commit();
        let canonical = weave.canonical(member);
        git(
            &canonical,
            &["submodule", "update", "--init", "--", RELATIVE],
        );
        branches_in_the_primary(&canonical, &subs);
    });
    let canonical = seat.weave.canonical(&seat.member);
    let refs = |sub: &Path| -> Vec<String> {
        let listed = git(
            sub,
            &["for-each-ref", "--format=%(refname) %(objectname)%(symref)"],
        );
        let listed = listed.lines().map(str::to_owned);
        listed.filter(|r| !r.contains("/HEAD ")).collect()
    };
    for sub in subs {
        let mut published = refs(&canonical.join(sub));
        published.retain(|r| !r.starts_with("refs/heads/"));
        assert!(!published.is_empty(), "{sub}");
        assert_eq!(refs(&seat.app.join(sub)), published, "{sub}");
    }
}

#[test]
fn an_update_takes_the_member_along_and_leaves_a_submodule_with_work_of_a_persons() {
    let update: &[&str] = &["update"];
    let remote: &[&str] = &["update", "--remote"];
    let works = [Some("lib.txt"), Some("mine.txt"), None];
    for (verb, work) in works.iter().flat_map(|w| [(update, *w), (remote, *w)]) {
        let seat = seat();
        let canonical = seat.weave.canonical(&seat.member);
        let one = canonical.join(ONE);
        commits_in(&upstream_lib(&seat.weave), 1);
        let upstream = &seat.weave.upstream_app;
        git(&upstream.join(ONE), &["pull", "-q", "origin", "main"]);
        git(upstream, &["commit", "-qam", "move one"]);
        git(&canonical, &["pull", "-q", "--no-recurse-submodules"]);
        seat.weave.lock_and_commit_with(&["--dirty"]);
        let recorded = git(&canonical, &["rev-parse", "HEAD"]);
        git(&canonical, &["reset", "-q", "--hard", "HEAD~1"]);
        match work {
            Some(file) => std::fs::write(one.join(file), "mine\n").unwrap(),
            None => drop(git(&one, &["commit", "--allow-empty", "-m", "mine"])),
        }
        let stood = git(&one, &["rev-parse", "HEAD"]);

        let (done, said) = rwv_output(&seat.weave.primary, verb);

        assert_eq!(done, verb == remote, "{said}");
        assert_eq!(git(&canonical, &["rev-parse", "HEAD"]), recorded, "{said}");
        assert_eq!(git(&one, &["rev-parse", "HEAD"]), stood, "{said}");
        if let Some(file) = work {
            let text = std::fs::read_to_string(one.join(file)).unwrap();
            assert_eq!(text, "mine\n", "{said}");
        }
        for line in [
            format!("{ONE}: submodule left where it stands"),
            format!("`git commit --all` in {}", seat.member),
        ] {
            assert!(said.contains(&line), "no `{line}`: {said}");
        }
    }
}
