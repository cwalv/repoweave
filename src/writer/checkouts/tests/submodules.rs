//! A checkout in which a submodule's commit changes, held against what git makes
//! of the same in a copy, with submodules left where they stand.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::on_disk::sample::copy;

    /// Where the submodule is, and what the person did in its folder.
    type Folder<'t> = (&'t str, Does<'t>);

    const FOLDER: &str = "in/sub";

    fn head(dir: &Path) -> String {
        git(dir, &["rev-parse", "HEAD"])
    }

    fn check_out(b: &Path) {
        let update = ["submodule", "-q", "update", "--init"];
        git(
            b,
            &[&["-c", "protocol.file.allow=always"], &update[..]].concat(),
        );
    }

    fn clone_there(b: &Path) {
        let source = b.with_file_name("source");
        std::fs::create_dir_all(b.join("in")).unwrap();
        git(b, &["clone", "-q", source.to_str().unwrap(), FOLDER]);
    }

    /// The submodule's repository, with three commits.
    fn source(weave: &Weave) -> [String; 3] {
        let source = weave.dir.join("source");
        std::fs::create_dir(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        ["1", "2", "3"].map(|text| {
            write(&source, &[("f", text.as_bytes())]);
            git(&source, &["add", "f"]);
            git(&source, &["commit", "-q", "-m", text]);
            head(&source)
        })
    }

    /// A commit on top of the one "b" is at that has the submodule at `sub`.
    fn commit(b: &Path, sub: Option<&str>, files: &[(&str, &[u8])]) -> CommitId {
        git(b, &["rm", "-r", "-q", "--cached", "--ignore-unmatch", "."]);
        write(b, files);
        for (path, _) in files {
            git(b, &["add", path]);
        }
        if let Some(id) = sub {
            let source = b.with_file_name("source");
            let section = format!(
                "[submodule \"sub\"]\n\tpath = {FOLDER}\n\turl = {}\n",
                source.display().to_string().replace('\\', "/")
            );
            write(b, &[(".gitmodules", section.as_bytes())]);
            git(b, &["add", ".gitmodules"]);
            let entry = format!("160000,{id},{FOLDER}");
            git(b, &["update-index", "--add", "--cacheinfo", &entry]);
        }
        git(b, &["commit", "-q", "-m", "one"]);
        CommitId::parse(&head(b)).unwrap()
    }

    /// The clone "b" with the submodule at `from`, and a commit that has it at `to`.
    fn moves(weave: &Weave, from: Option<&str>, to: Option<&str>) -> (CheckoutAt, CommitId) {
        let b = weave.dir.join("b");
        let then = commit(&b, from, &[("f", b"one")]);
        let to = commit(&b, to, &[("f", b"two")]);
        git(&b, &["reset", "-q", "--hard", then.as_str()]);
        (CheckoutAt(b), to)
    }

    /// Every file and empty folder of the checkout, the index, and git's status.
    fn all_of(b: &Path) -> (Vec<(PathBuf, String)>, String, String) {
        fn within(root: &Path, dir: &Path, all: &mut Vec<(PathBuf, String)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let at = entry.unwrap().path();
                let named = at.strip_prefix(root).unwrap().to_path_buf();
                if named == Path::new(".git") {
                    continue;
                }
                if at.is_dir() && !at.is_symlink() {
                    all.push((named, "folder".to_owned()));
                    within(root, &at, all);
                } else {
                    all.push((named, format!("{:?}", std::fs::read(&at).unwrap())));
                }
            }
        }
        let mut all = Vec::new();
        within(b, b, &mut all);
        all.sort();
        (all, git(b, &["ls-files", "-s"]), status(b))
    }

    /// The submodule's folder and git's folder for it, but for its index, which a
    /// `git status` writes.
    fn of_the_submodule(b: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = below(&b.join(FOLDER));
        files.extend(below(&b.join(".git/modules")));
        files.retain(|file| !file.ends_with("index"));
        let read = |file: PathBuf| (file.clone(), std::fs::read(file).unwrap());
        files.into_iter().map(read).collect()
    }

    fn left_of(plan: &Plan) -> Vec<String> {
        plan.left().iter().map(ToString::to_string).collect()
    }

    const NOT_CHECKED_OUT: Folder<'_> = ("not checked out", &|_| {});
    const CHECKED_OUT: Folder<'_> = ("checked out", &check_out);
    const EDITED: Folder<'_> = ("edited", &|b| {
        check_out(b);
        write(&b.join(FOLDER), &[("f", b"a person's"), ("new", b"theirs")]);
    });
    const WITH_A_COMMIT: Folder<'_> = ("with a commit", &|b| {
        check_out(b);
        write(&b.join(FOLDER), &[("own", b"a person's")]);
        git(&b.join(FOLDER), &["add", "own"]);
        git(&b.join(FOLDER), &["commit", "-q", "-m", "own"]);
    });
    const ELSEWHERE: Folder<'_> = ("elsewhere", &|b| {
        check_out(b);
        git(&b.join(FOLDER), &["checkout", "-q", "main"]);
    });
    const LOOSE: Folder<'_> = ("with files alone", &|b| {
        write(&b.join(FOLDER), &[("theirs", b"a person's")]);
    });
    const ITS_CLONE: Folder<'_> = ("a clone of its own", &|b| clone_there(b));
    const EMPTY: Folder<'_> = ("empty", &|b| {
        std::fs::create_dir_all(b.join(FOLDER)).unwrap();
    });

    /// Held against git in each of `folders`, which are given with what the person
    /// is told of them, for the submodule at one of the source's commits, or at
    /// none, and then at another.
    fn as_git_has_it(sides: [Option<usize>; 2], folders: &[(Folder<'_>, &str)]) {
        for ((named, does), told) in folders {
            let (_dir, weave) = made();
            let commits = source(&weave);
            let [from, to] = sides.map(|side| side.map(|n| commits[n].as_str()));
            let (at, to) = moves(&weave, from, to);
            does(&at.0);
            let of_git = weave.dir.join("by-git");
            copy(&at.0, &of_git);
            git(&of_git, &["merge", "-q", "--ff-only", to.as_str()]);

            let before = all_of(&at.0);
            let own = of_the_submodule(&at.0);
            let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
                panic!("{named}: no plan");
            };
            let left = left_of(&plan);
            assert_eq!(left.is_empty(), told.is_empty(), "{named}: {left:?}");
            for left in left {
                let of = format!("{FOLDER} in {at}: ");
                assert!(left.starts_with(&of) && left.contains(told), "{left}");
            }
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            went.unwrap();
            assert_eq!(all_of(&at.0), all_of(&of_git), "{named}");
            assert_eq!(of_the_submodule(&at.0), own, "{named}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());

            undo(&weave);
            let mut now = all_of(&at.0);
            if *named == EMPTY.0 {
                let folders = before.0.iter().filter(|(_, is)| is == "folder");
                let gone = folders.filter(|all| !now.0.contains(all));
                let gone: Vec<_> = gone.cloned().collect();
                now.0.extend(gone);
                now.0.sort();
            }
            assert_eq!(now, before, "{named}, back");
            assert_eq!(of_the_submodule(&at.0), own, "{named}, back");
        }
    }

    #[test]
    fn a_submodule_moves_as_git_has_it_and_back_with_its_folder_untouched() {
        let folders = [
            (NOT_CHECKED_OUT, ""),
            (CHECKED_OUT, "1 commit behind the recorded one"),
            (EDITED, "1 commit behind the recorded one"),
            (WITH_A_COMMIT, "no branch, tag or remote's copy holds"),
            (ELSEWHERE, "1 commit beyond the recorded one"),
            (LOOSE, "isn't its checkout"),
        ];
        as_git_has_it([Some(0), Some(1)], &folders);
    }

    #[test]
    fn a_submodule_comes_as_git_has_it_and_goes_again_with_what_stands_there_untouched() {
        let folders = [
            (NOT_CHECKED_OUT, ""),
            (EMPTY, ""),
            (LOOSE, "isn't its checkout"),
            (ITS_CLONE, "1 commit beyond the recorded one"),
        ];
        as_git_has_it([None, Some(1)], &folders);
    }

    #[test]
    fn a_submodule_goes_as_git_has_it_and_comes_back_to_its_untouched_folder() {
        let stays = "git no longer tracks it";
        let folders = [
            (NOT_CHECKED_OUT, ""),
            (CHECKED_OUT, stays),
            (EDITED, stays),
            (WITH_A_COMMIT, stays),
            (ELSEWHERE, stays),
            (LOOSE, stays),
        ];
        as_git_has_it([Some(0), None], &folders);
    }

    #[test]
    fn a_submodule_is_recorded_at_another_path_and_both_folders_are_as_git_has_them() {
        let (_dir, weave) = made();
        let commits = source(&weave);
        let (at, _) = moves(&weave, Some(&commits[0]), Some(&commits[0]));
        check_out(&at.0);
        let then = head(&at.0);
        git(&at.0, &["checkout", "-q", "--detach"]);
        let moved = format!("160000,{},other", commits[0]);
        git(&at.0, &["rm", "-q", "--cached", FOLDER]);
        git(&at.0, &["update-index", "--add", "--cacheinfo", &moved]);
        git(
            &at.0,
            &["config", "-f", ".gitmodules", "submodule.sub.path", "other"],
        );
        git(&at.0, &["add", ".gitmodules"]);
        git(&at.0, &["commit", "-q", "-m", "moved"]);
        let to = CommitId::parse(&head(&at.0)).unwrap();
        git(&at.0, &["checkout", "-q", "main"]);
        git(&at.0, &["reset", "-q", "--hard", &then]);
        let own = of_the_submodule(&at.0);
        brought(&weave, &at, &to);
        assert_eq!(status(&at.0), format!("?? {FOLDER}/"));
        assert!(at.0.join("other").is_dir());
        assert_eq!(of_the_submodule(&at.0), own);
    }

    #[test]
    fn what_is_told_of_a_submodule_is_of_where_both_plans_lead() {
        let (_dir, weave) = made();
        let commits = source(&weave);
        let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
        check_out(&at.0);
        let now = weave.writer().snapshot();
        let ends = [
            (Some(&commits[2]), "2 commits behind"),
            (Some(&commits[0]), ""),
        ];
        for (last, told) in ends {
            let then = head(&at.0);
            git(&at.0, &["checkout", "-q", "--detach", to.as_str()]);
            let last = commit(&at.0, last.map(String::as_str), &[("f", b"three")]);
            git(&at.0, &["checkout", "-q", "main"]);
            assert_eq!(head(&at.0), then);
            let Planned::Plan(first) = plan_to(&weave, &at, &to) else {
                panic!("no plan");
            };
            let next = planned_after(&now.after(&first), &|_, mut draft| {
                draft.brings(
                    at.clone(),
                    main_of_b(&weave),
                    last.clone(),
                    WriteBit::Writable,
                );
                Ok(Planned::Plan(draft))
            });
            let Ok(Planned::Plan(next)) = next else {
                panic!("{next:?}");
            };
            let Ok(Planned::Plan(both)) = first.and(&now, next) else {
                panic!("no plan");
            };
            let left = left_of(&both);
            assert_eq!(left.len(), usize::from(!told.is_empty()), "{left:?}");
            assert!(left.iter().all(|left| left.contains(told)), "{left:?}");
        }
    }

    #[test]
    fn a_submodule_and_a_file_or_folder_that_change_places_are_refused_by_name() {
        type Files<'t> = &'t [(&'t str, &'t [u8])];
        let others: [(Files<'_>, &str); 3] = [
            (&[(FOLDER, b"a file")], FOLDER),
            (&[("in/sub/it", b"in a folder")], "in/sub/it"),
            (&[("in", b"a file")], "in"),
        ];
        for (files, other) in others {
            for turned in [false, true] {
                for (_, does) in [NOT_CHECKED_OUT, EDITED] {
                    let (_dir, weave) = made();
                    let commits = source(&weave);
                    let b = weave.dir.join("b");
                    let sub = |b: &Path| commit(b, Some(&commits[0]), &[("f", b"one")]);
                    let clears = |b: &Path| {
                        let _ = std::fs::remove_dir_all(b.join("in"));
                        let _ = std::fs::remove_file(b.join("in"));
                    };
                    let with_files = |b: &Path| {
                        clears(b);
                        commit(b, None, files)
                    };
                    let (from, to) = match turned {
                        false => (sub(&b), with_files(&b)),
                        true => {
                            let from = with_files(&b);
                            clears(&b);
                            (from, sub(&b))
                        }
                    };
                    git(&b, &["reset", "-q", "--hard", from.as_str()]);
                    let at = CheckoutAt(b);
                    if !turned {
                        does(&at.0);
                    }
                    let before = all_of(&at.0);
                    let why = refused(&weave, &at, &to);
                    let of = format!("{at}: {FOLDER}: ");
                    assert!(why.starts_with(&of), "{why}");
                    assert!(why.contains(&format!("at {other} change places")), "{why}");
                    assert_eq!(all_of(&at.0), before, "{why}");
                }
            }
        }
    }

    #[test]
    fn a_submodule_that_is_staged_or_kept_from_its_folder_is_refused_by_name() {
        let ways: [([Option<usize>; 2], Does<'_>, &str); 4] = [
            (
                [Some(0), Some(1)],
                &|b| {
                    check_out(b);
                    git(&b.join(FOLDER), &["checkout", "-q", "main"]);
                    git(b, &["add", FOLDER]);
                },
                "what is staged",
            ),
            (
                [None, Some(1)],
                &|b| {
                    clone_there(b);
                    git(b, &["add", FOLDER]);
                },
                "what is staged",
            ),
            (
                [None, Some(1)],
                &|b| write(b, &[(FOLDER, b"a person's")]),
                "is no folder",
            ),
            (
                [None, Some(1)],
                &|b| drop(git(b, &["init", "-q", "in"])),
                "is a repository",
            ),
        ];
        for (sides, does, said) in ways {
            let (_dir, weave) = made();
            let commits = source(&weave);
            let [from, to] = sides.map(|side| side.map(|n| commits[n].as_str()));
            let (at, to) = moves(&weave, from, to);
            does(&at.0);
            let before = all_of(&at.0);
            let why = refused(&weave, &at, &to);
            assert!(why.starts_with(&format!("{at}: {FOLDER}: ")), "{why}");
            assert!(why.contains(said), "{why}");
            assert_eq!(all_of(&at.0), before, "{why}");
        }
    }

    /// The plan rests on none of it.
    #[test]
    fn a_commit_made_in_the_submodule_after_the_plan_keeps_nobody_from_writing_it() {
        let (_dir, weave) = made();
        let commits = source(&weave);
        let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
        check_out(&at.0);
        let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
            panic!("no plan");
        };
        let sub = at.0.join(FOLDER);
        write(&sub, &[("own", b"a person's")]);
        git(&sub, &["add", "own"]);
        git(&sub, &["commit", "-q", "-m", "own"]);
        let (theirs, own) = (head(&sub), of_the_submodule(&at.0));
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        went.unwrap();
        assert_eq!(head(&sub), theirs);
        assert_eq!(of_the_submodule(&at.0), own);
        undo(&weave);
        assert_eq!(head(&sub), theirs);
        assert_eq!(status(&at.0), format!("M {FOLDER}"));
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf_8_is_refused_with_its_repo_and_path() {
        let (_dir, weave) = made();
        let (at, _) = between(&weave, &[("f", b"one")], |b| write(b, &[("f", b"two")]));
        let tree = crate::test_env::command("sh")
            .args([
                "-c",
                "printf '100644 blob %s\\tna\\377me\\n' \"$0\" | git mktree",
            ])
            .arg(git(&at.0, &["rev-parse", "HEAD:f"]))
            .current_dir(&at.0)
            .output()
            .unwrap();
        let tree = String::from_utf8(tree.stdout).unwrap();
        let to = git(
            &at.0,
            &["commit-tree", "-p", "HEAD", "-m", "to", tree.trim()],
        );
        let why = refused(&weave, &at, &CommitId::parse(&to).unwrap());
        let of = format!("{at}: na{}me: ", char::REPLACEMENT_CHARACTER);
        assert!(why.starts_with(&of) && why.contains("UTF-8"), "{why}");
    }
}
