//! A submodule at another commit than its member records: what is said of
//! where it stands, and that no command named for it takes a commit off the
//! last name it has.

use std::path::{Path, PathBuf};

use super::submodule_update_test::{git, init_repo, rwv, rwv_output, weave, Weave};
use crate::common;

const ONE: &str = "libs/one";
const TWO: &str = "libs/two";

struct Seat {
    weave: Weave,
    member: String,
    /// The member's checkout in the workweave `s`.
    app: PathBuf,
}

/// A seat whose member records the third commit of one repository at [`ONE`]
/// and at [`TWO`].
fn seat() -> Seat {
    seat_after(|_, _| ())
}

/// [`seat`], made once `first` has done its work in the canonical clone of the
/// member it is given.
fn seat_after(first: impl FnOnce(&Weave, &str)) -> Seat {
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

fn upstream_lib(weave: &Weave) -> PathBuf {
    weave.upstream_app.parent().unwrap().join("lib")
}

/// Has the member's canonical clone record `commit`, which the submodule's
/// upstream has, at [`ONE`].
fn primary_records(weave: &Weave, member: &str, commit: &str) {
    let canonical = weave.canonical(member);
    let one = canonical.join(ONE);
    git(&one, &["fetch", "origin"]);
    git(&one, &["checkout", "--detach", commit]);
    git(&canonical, &["commit", "-m", "move one", "--", ONE]);
    weave.lock_and_commit();
}

fn commits_in(sub: &Path, n: usize) {
    for _ in 0..n {
        git(sub, &["commit", "--allow-empty", "-m", "made here"]);
    }
}

fn steps_back(sub: &Path) {
    git(sub, &["checkout", "--detach", "HEAD~1"]);
}

impl Seat {
    fn workweave(&self) -> PathBuf {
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

/// `said` left the submodule at `one` where no ref of its store holds its HEAD,
/// `stands` from `recorded`, and named the move that takes nothing from it.
fn assert_stays_and_moves_by_hand(one: &Path, said: &str, stands: &str, recorded: &str) {
    let at = git(one, &["rev-parse", "HEAD"]);
    assert_eq!(git(one, &["for-each-ref", "--contains", &at]), "");
    assert_ne!(at, recorded);
    let left = format!(
        "{ONE}: submodule left where it stands, {stands}: no branch, tag or remote's copy in its \
         store holds {}; `git -C ",
        &at[..12]
    );
    assert!(said.contains(&left), "no `{left}`: {said}");
    let moves = format!("checkout --detach {recorded}");
    assert!(said.contains(&format!("{moves}` moves it")), "{said}");
    git(one, &moves.split(' ').collect::<Vec<_>>());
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
            format!("submodule update --checkout -- {ONE}"),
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
        [format!("submodule update --checkout -- {TWO}")],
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
            format!("submodule update --checkout -- {TWO}"),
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
fn a_reference_members_submodule_is_not_offered_to_be_recorded() {
    let seat = seat();
    let role = ["member", "set-role", seat.member.as_str(), "reference"];
    rwv(&seat.weave.primary, &role);
    let one = seat.weave.canonical(&seat.member).join(ONE);
    commits_in(&one, 1);

    let remove = ["member", "remove", seat.member.as_str(), "--delete"];
    let (done, said) = rwv_output(&seat.weave.primary, &remove);

    assert!(!done, "{said}");
    assert!(said.contains("edits submodule at another commit"), "{said}");
    assert!(!said.contains("commit -m"), "{said}");
}

#[test]
fn a_submodule_on_a_commit_only_the_recorded_one_holds_stays_with_the_line_that_moves_it() {
    let seat = seat();
    let one = seat.app.join(ONE);
    commits_in(&one, 2);
    let recorded = git(&one, &["rev-parse", "HEAD"]);
    seat.record_in_the_seat();
    steps_back(&one);

    let said = rwv(&seat.workweave(), &["update"]);

    assert_stays_and_moves_by_hand(&one, &said, "1 commit behind the recorded one", &recorded);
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

        let updated = rwv(&seat.workweave(), &["update"]);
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

        let updated = rwv(&seat.workweave(), &["update"]);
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

/// A seat made while its member recorded a published commit, `at`, that the
/// member's canonical clone has since left for the one before, and that no
/// copy of a remote's branch in the submodule has.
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
    let copy = "refs/remotes/origin/main";
    git(&one, &["update-ref", copy, &recorded]);
    assert_eq!(git(&one, &["for-each-ref", "--contains", &at]), "");
    primary_records(&seat.weave, &seat.member, &recorded);
    TakenBack { seat, at, recorded }
}

#[test]
fn a_submodule_its_member_took_back_off_a_published_commit_stays_with_the_line_that_moves_it() {
    let TakenBack { seat, at, recorded } = taken_back();
    let one = seat.app.join(ONE);

    let said = rwv(&seat.workweave(), &["sync"]);

    assert_eq!(git(&one, &["rev-parse", "HEAD"]), at);
    assert_stays_and_moves_by_hand(&one, &said, "1 commit beyond the recorded one", &recorded);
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
            format!("submodule update --checkout -- {ONE}"),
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

    let said = seat.refused_delete();

    assert!(
        said.contains("and its store lacks the recorded one\n"),
        "{said}"
    );
    assert_eq!(
        ways(&said),
        [
            format!("submodule update --checkout -- {ONE}"),
            format!("commit -m <message> -- {ONE}"),
        ],
        "{said}"
    );
    git(&seat.app, &["submodule", "update", "--checkout", "--", ONE]);
    let at = git(&seat.app.join(ONE), &["rev-parse", "HEAD"]);
    assert_eq!(at, recorded);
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

    git(
        &canonical.join(ONE),
        &["remote", "set-url", "origin", "git://127.0.0.1:9/lib"],
    );
    let (done, said) = rwv_output(&seat.weave.primary, &["workweave", "delete", "s"]);
    assert!(done, "nobody worked in it: {said}");
}

#[test]
fn no_move_is_named_off_a_commit_that_only_the_primary_ever_had_on_a_branch() {
    let mut made = Vec::new();
    let seat = seat_after(|weave, member| {
        made = branches_in_the_primary(&weave.canonical(member), &[ONE]);
    });
    let made = made.remove(0);
    let one = seat.app.join(ONE);
    git(&one, &["checkout", "--detach", &made]);
    let primarys = seat.weave.canonical(&seat.member).join(ONE);
    git(
        &primarys,
        &["commit", "--amend", "--allow-empty", "-m", "reworded"],
    );

    let said = seat.refused_delete();

    let unnamed = format!("no branch, tag or remote's copy holds {}", &made[..12]);
    assert!(said.contains(&unnamed), "{said}");
    assert!(said.contains(&format!("branch <branch> {made}")), "{said}");
    assert!(!said.contains("submodule update"), "{said}");
}

/// How the canonical clone's copies of the submodules are published.
#[derive(Clone, Copy, Debug)]
enum Remote {
    FolderHere,
    ServerThatDoesNotAnswer,
}

/// A seat, untouched, made after the canonical clone recorded at [`ONE`] and,
/// two deep, at `libs/sub/deep` commits that only its own branches hold.
fn seat_on_what_only_the_primary_has(remote: Remote) -> Seat {
    seat_after(|weave, member| {
        let canonical = weave.canonical(member);
        let sub = canonical.join("libs/sub");
        branches_in_the_primary(&canonical, &[ONE, "libs/sub/deep"]);
        git(&sub, &["switch", "-c", "mine"]);
        git(&sub, &["commit", "-m", "move deep", "--", "deep"]);
        git(&canonical, &["commit", "-a", "-m", "move both"]);
        weave.lock_and_commit();
        if let Remote::ServerThatDoesNotAnswer = remote {
            for sub in [&canonical.join(ONE), &sub, &sub.join("deep")] {
                let url = ["remote", "set-url", "origin", "git://127.0.0.1:9/lib"];
                git(sub, &url);
            }
        }
    })
}

#[test]
fn a_removal_counts_what_a_branch_of_the_primarys_copy_holds_now() {
    let seat = seat_on_what_only_the_primary_has(Remote::FolderHere);
    let (done, said) = rwv_output(&seat.weave.primary, &["workweave", "delete", "s"]);
    assert!(done, "the primary has it all: {said}");

    let seat = seat_on_what_only_the_primary_has(Remote::FolderHere);
    let remove = ["member", "remove", seat.member.as_str(), "--delete"];
    let (done, said) = rwv_output(&seat.workweave(), &remove);
    assert!(done, "the primary has it all: {said}");
    let (done, said) = rwv_output(&seat.weave.primary, &remove);
    assert!(!done, "nobody else has it: {said}");
}

/// What the primary's copy holds answers for no remote.
#[test]
fn a_removal_refuses_where_a_remote_does_not_answer_though_the_primary_has_it_all() {
    let seat = seat_on_what_only_the_primary_has(Remote::ServerThatDoesNotAnswer);
    let said = seat.refused_delete();
    assert!(said.contains("could not be confirmed"), "{said}");
    let remove = ["member", "remove", seat.member.as_str(), "--delete"];
    let (done, said) = rwv_output(&seat.workweave(), &remove);
    assert!(!done && said.contains("could not be confirmed"), "{said}");
    assert!(seat.app.join(ONE).join(".git").exists());
}

#[test]
fn a_removal_refuses_over_what_the_primarys_copy_no_longer_holds() {
    let amended = |sub: &Path| {
        git(
            sub,
            &["commit", "--amend", "--allow-empty", "-m", "reworded"],
        );
    };
    let store = |sub: &Path| PathBuf::from(git(sub, &["rev-parse", "--absolute-git-dir"]));
    let gone = |sub: &Path| {
        let store = store(sub);
        std::fs::rename(&store, store.with_extension("away")).unwrap();
    };
    let unreadable = |sub: &Path| std::fs::write(store(sub).join("HEAD"), "?\n").unwrap();
    let ways = [
        ("amended", &amended as &dyn Fn(&Path)),
        ("gone", &gone),
        ("unreadable", &unreadable),
    ];
    for remote in [Remote::FolderHere, Remote::ServerThatDoesNotAnswer] {
        for (way, change) in ways {
            for at in [ONE, "libs/sub/deep"] {
                let seat = seat_on_what_only_the_primary_has(remote);
                change(&seat.weave.canonical(&seat.member).join(at));
                let said = seat.refused_delete();
                let named = format!("submodule {at}: 1 commit");
                assert!(said.contains(&named), "{remote:?}, {way}: {said}");
            }
        }
    }
}
