//! What abort keeps before its first write: every edit it goes over, those git
//! is told not to look at among them.

use super::git_init_inside_test::{read, write, Weave, APP, KEPT, LIB};

fn hide(weave: &Weave, repo: &str, flag: &str, path: &str) {
    let at = weave.at(repo);
    for flag in flag.split(' ') {
        weave.sb.git_ok(&at, &["update-index", flag, path]);
    }
    write(&at, path, "hidden\n");
}

fn holds(weave: &Weave, repo: &str, point: &str, path: &str, text: &str) -> bool {
    let named = format!("refs/rwv/backup/{point}:{path}");
    let shown = weave.sb.git(&weave.at(repo), &["show", &named]);
    shown.status.success() && shown.stdout == text.as_bytes()
}

/// The commit the restore point of `repo`'s last abort is, or nothing.
#[cfg(feature = "test-pause")]
fn slot(weave: &Weave, repo: &str) -> String {
    let refname = format!("refs/rwv/backup/{KEPT}");
    let shown = ["for-each-ref", "--format=%(objectname)", &refname];
    weave.sb.git_ok(&weave.at(repo), &shown)
}

fn mark(weave: &Weave, repo: &str, path: &str) -> String {
    let listed = weave
        .sb
        .git_ok(&weave.at(repo), &["ls-files", "-v", "--", path]);
    listed.trim().to_owned()
}

/// Runs each command `said` prints to hide `path` again.
fn hide_as_said(weave: &Weave, repo: &str, said: &str, path: &str) {
    let told = format!("{path} had an edit hidden from view: it is kept in restore point {KEPT}");
    let (_, after) = said
        .split_once(&told)
        .unwrap_or_else(|| panic!("no line for {path}:\n{said}"));
    let (_, commands) = after.split_once("this hides it again:").unwrap();
    let (first, below) = commands.split_once('\n').unwrap();
    let listed = below
        .lines()
        .take_while(|line| line.starts_with("    git "));
    for command in [first].into_iter().chain(listed).map(str::trim) {
        let words: Vec<&str> = command.split_whitespace().collect();
        let [_, _, at, git @ ..] = &words[..] else {
            continue;
        };
        assert_eq!(std::path::Path::new(at), weave.at(repo));
        weave.sb.git_ok(&weave.at(repo), git);
    }
}

const BOTH: &str = "--assume-unchanged --skip-worktree";

const HIDDEN: [(&str, &str, &str, &str, &str); 5] = [
    (APP, "both", BOTH, "s both", "first\n"),
    (APP, "both", "--assume-unchanged", "h both", "first\n"),
    (APP, "both", "--skip-worktree", "S both", "first\n"),
    (LIB, "README", "--assume-unchanged", "h README", "lib\n"),
    (LIB, "lib.txt", "--assume-unchanged", "h lib.txt", "mine\n"),
];

#[test]
fn abort_keeps_a_hidden_edit_it_goes_over_and_says_how_to_hide_the_file_again() {
    for (repo, path, flag, marked, began) in HIDDEN {
        let weave = Weave::stopped_sync();
        if path == "lib.txt" {
            write(&weave.at(repo), path, "settled\n");
            weave.sb.git_ok(&weave.at(repo), &["add", path]);
        }
        hide(&weave, repo, flag, path);

        let said = weave.ends(&weave.seat, &["abort"]);

        assert_eq!(read(&weave.at(repo), path), began, "{flag}: {said}");
        assert!(holds(&weave, repo, KEPT, path, "hidden\n"), "{said}");
        assert_eq!(mark(&weave, repo, path), format!("H {path}"));
        hide_as_said(&weave, repo, &said, path);
        assert_eq!(mark(&weave, repo, path), marked);
        for flag in flag.split(' ') {
            let look = flag.replacen("--", "--no-", 1);
            let look = ["update-index", look.as_str(), path];
            weave.sb.git_ok(&weave.at(repo), &look);
        }
        let restore = ["restore-point", "restore", repo, KEPT, "--", path];
        weave.ends(&weave.seat, &restore);
        assert_eq!(read(&weave.at(repo), path), "hidden\n");
    }
}

#[test]
fn abort_leaves_a_hidden_edit_it_does_not_go_over() {
    for (repo, flag) in [(APP, "--assume-unchanged"), (LIB, "--skip-worktree")] {
        let weave = Weave::stopped_sync();
        hide(&weave, repo, flag, "README");
        let marked = mark(&weave, repo, "README");

        let said = weave.ends(&weave.seat, &["abort"]);

        assert_eq!(read(&weave.at(repo), "README"), "hidden\n");
        assert_eq!(mark(&weave, repo, "README"), marked);
        assert!(!said.contains("hidden from view"), "{said}");
    }
}

#[test]
fn abort_keeps_an_edit_and_a_file_in_its_way_in_one_restore_point() {
    let weave = Weave::stopped_sync();
    for (repo, edited, in_the_way) in [(APP, "both", "gone"), (LIB, "README", "later")] {
        write(&weave.at(repo), edited, "edited\n");
        write(&weave.at(repo), in_the_way, "in the way\n");
    }

    weave.ends(&weave.seat, &["abort"]);

    for (repo, edited, in_the_way) in [(APP, "both", "gone"), (LIB, "README", "later")] {
        assert!(holds(&weave, repo, KEPT, edited, "edited\n"));
        assert!(holds(&weave, repo, KEPT, in_the_way, "in the way\n"));
    }
}

#[test]
fn abort_keeps_a_file_no_longer_tracked_and_ignored_where_it_puts_it_back() {
    let weave = Weave::stopped_sync();
    let app = weave.at(APP);
    weave.sb.git_ok(&app, &["rm", "-q", "--cached", "both"]);
    write(&app, ".gitignore", "both\n");
    write(&app, "both", "mine\n");

    weave.ends(&weave.seat, &["abort"]);

    assert_eq!(read(&app, "both"), "first\n");
    assert!(holds(&weave, APP, KEPT, "both", "mine\n"));
}

#[test]
fn abort_keeps_an_ignored_file_in_a_folder_that_stands_in_a_files_place() {
    let weave = Weave::stopped_sync();
    let app = weave.at(APP);
    std::fs::remove_file(app.join("both")).unwrap();
    write(&app, "both/ignored", "mine\n");
    write(&app, ".gitignore", "ignored\n");

    weave.ends(&weave.seat, &["abort"]);

    assert_eq!(read(&app, "both"), "first\n");
    assert!(holds(&weave, APP, KEPT, "both/ignored", "mine\n"));
}

#[test]
fn abort_ends_over_a_file_outside_the_sparse_part() {
    for (repo, is_staged) in [(APP, false), (LIB, false), (APP, true)] {
        let weave = Weave::stopped_sync();
        let at = weave.at(repo);
        let sparse = ["sparse-checkout", "set", "--no-cone", "/*", "!/out/"];
        weave.sb.git_ok(&at, &sparse);
        write(&at, "out/new", "mine\n");
        if is_staged {
            weave.sb.git_ok(&at, &["add", "--sparse", "out/new"]);
        }

        weave.ends(&weave.seat, &["abort"]);

        let stands = if is_staged { "(gone)" } else { "mine\n" };
        assert_eq!(read(&at, "out/new"), stands);
        assert!(holds(&weave, repo, KEPT, "out/new", "mine\n"));
    }
}

#[test]
fn how_many_edits_are_hidden_starts_no_git_more() {
    let gits = |hidden: usize| {
        let weave = Weave::stopped_sync();
        let lib = weave.at(LIB);
        let names: Vec<String> = (0..hidden).map(|n| format!("many{n}")).collect();
        for name in &names {
            write(&lib, name, "before\n");
        }
        weave.sb.git_ok(&lib, &["add", "."]);
        for name in &names {
            hide(&weave, LIB, "--assume-unchanged", name);
        }
        weave.gits(&weave.seat, &["abort"])
    };
    assert_eq!(gits(40), gits(2));
}

/// A stopped sync whose `app` and `lib` each hold a hidden edit abort goes over.
#[cfg(feature = "test-pause")]
fn both_hidden() -> Weave {
    let weave = Weave::stopped_sync();
    hide(&weave, APP, "--assume-unchanged", "both");
    hide(&weave, LIB, "--assume-unchanged", "README");
    weave
}

#[cfg(feature = "test-pause")]
#[test]
fn an_abort_killed_at_or_after_its_keep_and_taken_up_again_keeps_the_hidden_edits() {
    for point in ["restore-backup", "restore-marked", "restore-files"] {
        let weave = both_hidden();
        weave.killed_at(point, &weave.seat, &["abort"]);
        let kept = [APP, LIB].map(|repo| slot(&weave, repo));

        let said = weave.ends(&weave.seat, &["abort"]);

        for (repo, kept) in [APP, LIB].into_iter().zip(kept) {
            let stands = slot(&weave, repo);
            assert!(kept.is_empty() || kept == stands, "{point} {repo}: {said}");
        }
        for (repo, path, began) in [(APP, "both", "first\n"), (LIB, "README", "lib\n")] {
            assert_eq!(read(&weave.at(repo), path), began, "{point}: {said}");
            assert!(
                holds(&weave, repo, KEPT, path, "hidden\n"),
                "{point}: {said}"
            );
            hide_as_said(&weave, repo, &said, path);
        }
    }
}

#[cfg(feature = "test-pause")]
#[test]
fn an_edit_hidden_after_a_killed_abort_is_kept_beside_what_that_abort_kept() {
    for point in ["restore-marked", "restore-files"] {
        let weave = both_hidden();
        weave.killed_at(point, &weave.seat, &["abort"]);
        for (repo, path) in [(APP, "both"), (LIB, "README")] {
            hide(&weave, repo, "--assume-unchanged", path);
            write(&weave.at(repo), path, "hidden since\n");
        }

        let said = weave.ends(&weave.seat, &["abort"]);

        for (repo, path) in [(APP, "both"), (LIB, "README")] {
            let named = [
                "for-each-ref",
                "--format=%(refname:lstrip=3)",
                "refs/rwv/backup/",
            ];
            let named = weave.sb.git_ok(&weave.at(repo), &named);
            let held = |text| {
                named
                    .lines()
                    .any(|name| holds(&weave, repo, name, path, text))
            };
            assert!(held("hidden since\n"), "{point} {repo}: {said}");
        }
        let earlier = [(APP, "both"), (LIB, "README")]
            .into_iter()
            .filter(|(repo, path)| holds(&weave, repo, KEPT, path, "hidden\n"));
        assert_eq!(earlier.count(), 1, "{point}: {said}");
    }
}
