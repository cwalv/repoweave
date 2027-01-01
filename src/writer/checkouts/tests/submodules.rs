//! A checkout in which a submodule's commit changes, held against what git makes
//! of the same in a copy: one that nobody is at work in comes along, any other is
//! left where it stands.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::plan::linked::On;
    use crate::plan::{snapshot, HeadAt, ToBring};
    use crate::whose::change::StoreAt;
    use crate::writer::on_disk::sample::copy;
    use std::slice;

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
            if text == "2" {
                write(&source, &[("comes", b"comes")]);
            }
            git(&source, &["add", "."]);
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
            let follows = *named == CHECKED_OUT.0 && sides[1].is_some();
            if follows {
                check_out(&of_git);
            }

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
            match follows {
                true => assert_eq!(status(&at.0), "", "{named}"),
                false => assert_eq!(of_the_submodule(&at.0), own, "{named}"),
            }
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
            if !follows {
                assert_eq!(of_the_submodule(&at.0), own, "{named}, back");
            }
        }
    }

    #[test]
    fn a_submodule_moves_as_git_has_it_and_back_and_one_at_work_in_is_untouched() {
        let folders = [
            (NOT_CHECKED_OUT, ""),
            (CHECKED_OUT, ""),
            (EDITED, "1 commit behind the recorded one"),
            (WITH_A_COMMIT, "no branch, tag or remote's copy holds"),
            (ELSEWHERE, "1 commit beyond the recorded one"),
            (LOOSE, "isn't its checkout"),
        ];
        as_git_has_it([Some(0), Some(1)], &folders);
    }

    /// Whoever leads what it's in, and whether anybody takes it back by itself. One that
    /// somebody works in by then keeps nothing else from going back.
    #[test]
    fn a_submodule_goes_back_with_what_it_is_in_whatever_leads_that() {
        let ways = [(true, true), (true, false), (false, true), (false, false)];
        let ways = ways.into_iter().flat_map(|way| [(way, false), (way, true)]);
        for ((leads, takes_it_too), is_worked_in) in ways {
            let (_dir, weave) = made();
            let commits = source(&weave);
            let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
            check_out(&at.0);
            let (before, stood) = (all_of(&at.0), CommitId::parse(&head(&at.0)).unwrap());
            brought(&weave, &at, &to);
            let sub = at.0.join(FOLDER);
            assert_eq!(head(&sub), commits[1]);
            if is_worked_in {
                write(&sub, &[("f", b"a person's")]);
            }
            let writer = weave.writer();
            let kept = writer.finished(&weave.store("a")).unwrap();
            let (reached, _) = writer.within_reach(kept[0].as_ref().unwrap());
            let is_whole = |thing: Thing| thing == Thing::Checkout(at.clone());
            let undo = weave.plan(|draft| {
                for change in &reached {
                    match is_whole(change.change().thing()) {
                        true if leads => {
                            let main = main_of_b(&weave);
                            let bit = WriteBit::Writable;
                            draft.brings(at.clone(), main, stood.clone(), bit, &[]);
                        }
                        false if !takes_it_too => {}
                        _ => draft.takes_back(change.clone()),
                    }
                }
            });
            assert_eq!(undo.left().len(), usize::from(is_worked_in), "{undo}");
            assert_eq!(undo.changes().len(), 2 - undo.left().len(), "{undo}");
            writer.write(&undo, &weave.typed("undo")).this.unwrap();
            assert_eq!(head(&at.0), stood.as_str());
            if is_worked_in {
                assert_eq!(std::fs::read(sub.join("f")).unwrap(), b"a person's");
                assert_eq!(head(&sub), commits[1]);
                continue;
            }
            assert_eq!(all_of(&at.0), before);
            assert_eq!(status(&at.0), "");
            assert_eq!(head(&sub), commits[0]);
        }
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
    fn a_submodule_comes_to_where_both_plans_lead() {
        let (_dir, weave) = made();
        let commits = source(&weave);
        let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
        check_out(&at.0);
        let now = weave.writer().snapshot();
        for end in [&commits[2], &commits[0]] {
            let last = Some(end);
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
                    &[],
                );
                Ok(Planned::Plan(draft))
            });
            let Ok(Planned::Plan(next)) = next else {
                panic!("{next:?}");
            };
            let Ok(Planned::Plan(both)) = first.and(&now, next) else {
                panic!("no plan");
            };
            assert_eq!(left_of(&both), Vec::<String>::new());
            let sub = snapshot::checkout_named(&CheckoutAt(at.0.join(FOLDER)));
            let mut comes = both.changes().iter().filter_map(|change| match change {
                Change::Checkout(it) if it.at == sub => Some(it),
                _ => None,
            });
            let ends = comes.next().map(|it| {
                let head = &it.head;
                [&head.from, &head.to].map(|on| on.commit.as_str().to_owned())
            });
            let moves = (*end != commits[0]).then(|| [commits[0].clone(), end.clone()]);
            assert_eq!(ends, moves);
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
                "it has something staged",
            ),
            (
                [None, Some(1)],
                &|b| {
                    clone_there(b);
                    git(b, &["add", FOLDER]);
                },
                "it has something staged",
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

    /// Of a merge, which leaves it where it is, and then of `git submodule update`.
    #[cfg(unix)]
    #[test]
    fn a_submodule_that_comes_along_runs_its_post_checkout_after_its_members_hook_and_back() {
        use crate::plan::afterwards::By;
        let (_dir, weave) = made();
        let commits = source(&weave);
        let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
        check_out(&at.0);
        let sub = at.0.join(FOLDER);
        let said = weave.dir.join("said");
        for (of, hook) in [
            (&at.0, "post-merge"),
            (&at.0, "post-checkout"),
            (&sub, "post-checkout"),
        ] {
            let hooks = git(
                of,
                &["rev-parse", "--path-format=absolute", "--git-path", "hooks"],
            );
            std::fs::create_dir_all(&hooks).unwrap();
            let named = of.file_name().unwrap().to_str().unwrap();
            let script = format!(
                "#!/bin/sh\necho \"{hook} $* in {named} at $(git -C '{}' rev-parse HEAD)\" >> '{}'\n",
                sub.display(),
                said.display()
            );
            crate::write_executable(&Path::new(&hooks).join(hook), script);
        }
        let plan = weave.plan(|draft| {
            draft.brings(
                at.clone(),
                main_of_b(&weave),
                to.clone(),
                WriteBit::Writable,
                &[By::Merge],
            );
        });
        weave
            .writer()
            .write(&plan, &weave.typed("write"))
            .this
            .unwrap();
        let [one, two] = [&commits[0], &commits[1]];
        let ran = || std::fs::read_to_string(&said).unwrap();
        let named = sub.file_name().unwrap().to_str().unwrap();
        let there = format!(
            "post-merge 0 in b at {two}\npost-checkout {one} {two} 1 in {named} at {two}\n"
        );
        assert_eq!(ran(), there);
        assert_eq!(undone(&weave), Vec::<String>::new());
        assert_eq!(
            ran(),
            format!("{there}post-checkout {two} {one} 1 in {named} at {one}\n")
        );
    }

    fn undone(weave: &Weave) -> Vec<String> {
        let writer = weave.writer();
        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        let went = writer.write(&undo, &weave.typed("undo"));
        went.this.unwrap();
        went.left.iter().map(ToString::to_string).collect()
    }

    fn commits_in(sub: &Path) -> String {
        write(sub, &[("own", b"a person's")]);
        git(sub, &["add", "own"]);
        git(sub, &["commit", "-q", "-m", "own"]);
        head(sub)
    }

    #[test]
    fn what_a_person_does_in_a_submodule_after_the_plan_has_it_stay_and_the_rest_go_on() {
        let (_dir, weave) = made();
        let commits = source(&weave);
        let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
        check_out(&at.0);
        let sub = at.0.join(FOLDER);
        let (rounds, theirs) = (std::cell::Cell::new(0), std::cell::RefCell::default());
        let planner = |_: &snapshot::Snapshot<'_>, mut draft: Draft<CommitId>| {
            rounds.set(rounds.get() + 1);
            draft.brings(
                at.clone(),
                main_of_b(&weave),
                to.clone(),
                WriteBit::Writable,
                &[],
            );
            Ok(Planned::Plan(draft))
        };
        let watch = Once(std::cell::Cell::new(false), &|| {
            theirs.replace(commits_in(&sub));
        });
        let went = weave
            .watched(&watch)
            .write_planned(&planner, &weave.typed("write"));
        assert!(matches!(went.this, Ok(Planned::Plan(Some(_)))), "{went:?}");
        assert_eq!(rounds.get(), 2);
        assert_eq!(head(&at.0), to.as_str());
        assert_eq!(head(&sub), *theirs.borrow());
        let left: Vec<_> = went.left.iter().map(ToString::to_string).collect();
        assert!(left[0].contains("copy holds"), "{left:?}");
        undone(&weave);
        assert_eq!(head(&sub), *theirs.borrow());
        assert_eq!(status(&at.0), format!("M {FOLDER}"));
    }

    /// Does it before the first effect.
    struct Once<'t>(std::cell::Cell<bool>, &'t dyn Fn());

    impl crate::writer::effects::SeesEach for Once<'_> {
        fn before(&self, _: usize, _: &str, _: &[u32]) {
            if !self.0.replace(true) {
                self.1();
            }
        }

        fn after(&self, _: usize) {}
    }

    /// Looks at the submodule before each effect.
    struct Looks<'t>(&'t Path);

    impl crate::writer::effects::SeesEach for Looks<'_> {
        fn before(&self, n: usize, what: &str, _: &[u32]) {
            let shown = status(self.0);
            assert!(!shown.contains(".rwv-"), "{n}, {what}: {shown}");
        }

        fn after(&self, _: usize) {}
    }

    /// A kill may leave it so, and then it would keep the submodule for good.
    #[test]
    fn a_folder_of_rwvs_own_is_an_edit_in_a_submodule_at_no_pause() {
        let (_dir, weave) = made();
        let commits = source(&weave);
        let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
        check_out(&at.0);
        let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
            panic!("no plan");
        };
        let sub = at.0.join(FOLDER);
        let looks = Looks(&sub);
        let writer = weave.watched(&looks);
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        assert_eq!(head(&sub), commits[1]);
    }

    #[test]
    fn an_undo_leaves_a_submodule_that_a_person_is_at_work_in_since_and_takes_back_the_rest() {
        let ways: [(Does<'_>, &str); 3] = [
            (&|sub| drop(commits_in(sub)), "copy holds"),
            (&|sub| write(sub, &[("new", b"theirs")]), "it holds edits"),
            (
                &|sub| drop(git(sub, &["switch", "-q", "-c", "theirs"])),
                "on branch theirs",
            ),
        ];
        for (does, told) in ways {
            let (_dir, weave) = made();
            let commits = source(&weave);
            let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
            check_out(&at.0);
            let then = head(&at.0);
            brought(&weave, &at, &to);
            let sub = at.0.join(FOLDER);
            assert_eq!(head(&sub), commits[1]);
            does(&sub);
            let own = of_the_submodule(&at.0);
            let left = undone(&weave);
            assert_eq!(head(&at.0), then, "{told}");
            assert_eq!(of_the_submodule(&at.0), own, "{told}");
            assert!(left.len() == 1 && left[0].contains(told), "{left:?}");
        }
    }

    /// What a person reads of one that stays, and that the line there does it.
    #[test]
    fn a_submodule_stays_for_each_reason_in_words_that_can_be_printed_and_run() {
        let stops = |sub: &Path| {
            git(sub, &["switch", "-q", "-c", "side"]);
            write(sub, &[("f", b"side")]);
            git(sub, &["commit", "-q", "-a", "-m", "side"]);
            git(sub, &["checkout", "-q", "--detach", "main~2"]);
            let mut picks = crate::git::git_command_in_test();
            write(sub, &[("f", b"other")]);
            git(sub, &["commit", "-q", "-a", "-m", "other"]);
            picks.args(["cherry-pick", "side"]).current_dir(sub);
            assert!(!picks.output().unwrap().status.success());
        };
        let ways: [(Does<'_>, &str, &str); 5] = [
            (
                &|sub| drop(git(sub, &["switch", "-q", "-c", "theirs"])),
                "stays on branch theirs, 1 commit behind the recorded one. To move it: ",
                "",
            ),
            (
                &|sub| write(sub, &[("new", b"theirs")]),
                "stays 1 commit behind the recorded one, for it holds edits. To move it: ",
                "?? new",
            ),
            (
                &|sub| drop(commits_in(sub)),
                "stays parted from the recorded one, 1 commit beyond it and 1 commit behind it, \
                 for no branch, tag or remote's copy holds ",
                "",
            ),
            (
                &stops,
                "1 commit behind it, for a cherry-pick is stopped in it. How it ends: ",
                "UU f",
            ),
            (
                &|sub| {
                    let of = ["rev-parse", "--path-format=absolute", "--git-path", "info"];
                    let info = PathBuf::from(git(sub, &of));
                    write(&info, &[("exclude", b"comes\n")]);
                    write(sub, &[("comes", b"theirs")]);
                },
                "the submodule stays: comes: a file that git doesn't track stands there",
                "",
            ),
        ];
        for (does, told, own) in ways {
            for bit in [WriteBit::Writable, WriteBit::ReadOnly] {
                let (_dir, weave) = made();
                let commits = source(&weave);
                let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
                check_out(&at.0);
                let sub = at.0.join(FOLDER);
                does(&sub);
                let before = of_the_submodule(&at.0);
                let plan = weave.plan(|draft| {
                    let (at, to) = (at.clone(), to.clone());
                    draft.brings(at, main_of_b(&weave), to, bit, &[]);
                });
                let left = left_of(&plan);
                assert!(left.len() == 1 && left[0].contains(told), "{left:?}");
                let lines: Vec<_> = left[0].lines().collect();
                let records = "Until then git commit --all in ";
                let is_ignored = told.contains("git doesn't track");
                let says_so = lines.get(1).is_some_and(|line| line.starts_with(records));
                let is_writable = bit == WriteBit::Writable && !is_ignored;
                assert_eq!(says_so, is_writable, "{left:?}");
                let went = weave.writer().write(&plan, &weave.typed("write")).this;
                went.unwrap();
                assert_eq!(of_the_submodule(&at.0), before, "{told}");
                assert_eq!(status(&sub), own, "{told}");
                let Some((_, run)) = lines[0].split_once(": git -C ") else {
                    assert!(is_ignored, "{left:?}");
                    continue;
                };
                let run = format!("git -C {run}").replace("<branch>", "kept");
                let ran = crate::test_env::command("sh").args(["-c", &run]).output();
                assert!(ran.unwrap().status.success(), "{run}");
                if run.contains("checkout --detach") {
                    assert_eq!(head(&sub), commits[1], "{told}");
                }
            }
        }
    }

    /// "b" with its submodule at a commit that was never pushed and that only "b" records,
    /// and a commit of "b" that has it at `to` of the source's.
    fn at_a_lone_commit(weave: &Weave, to: usize) -> (CheckoutAt, CommitId, [String; 3], String) {
        let commits = source(weave);
        let (at, _) = moves(weave, Some(&commits[0]), Some(&commits[0]));
        check_out(&at.0);
        let lone = commits_in(&at.0.join(FOLDER));
        let (at, to) = moves(weave, Some(&lone), Some(&commits[to]));
        (at, to, commits, lone)
    }

    /// Also once git has thrown out all that nothing leads to.
    fn stays_at_the_lone_one(at: &CheckoutAt, lone: &str, left: &[String]) {
        let sub = at.0.join(FOLDER);
        assert_eq!(head(&sub), lone, "{left:?}");
        let names_it = format!("branch <branch> {lone}");
        assert!(left.len() == 1 && left[0].contains(&names_it), "{left:?}");
        git(&sub, &["reflog", "expire", "--expire=now", "--all"]);
        git(&sub, &["gc", "-q", "--prune=now"]);
        git(&sub, &["cat-file", "-e", lone]);
    }

    fn write_it(weave: &Weave, plan: &Plan) -> Vec<String> {
        let went = weave.writer().write(plan, &weave.typed("write"));
        went.this.unwrap();
        went.left.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_submodule_stays_at_a_commit_that_only_its_member_records_until_it_has_a_name() {
        for switches in [false, true] {
            let (_dir, weave) = made();
            let (at, to, commits, lone) = at_a_lone_commit(&weave, 1);
            git(&at.0, &["branch", "other", to.as_str()]);
            let other = BranchAt {
                store: weave.store("b"),
                branch: RawRefName::new("other"),
            };
            let plan = |from: BranchAt, to: CommitId| {
                weave.plan(|draft| match switches {
                    true => {
                        let on = On::Standing(other.clone());
                        draft.switches(at.clone(), from.clone(), on, WriteBit::Writable);
                    }
                    false => {
                        let (from, to) = (from.clone(), to.clone());
                        draft.brings(at.clone(), from, to, WriteBit::Writable, &[]);
                    }
                })
            };
            let left = write_it(&weave, &plan(main_of_b(&weave), to.clone()));
            assert_eq!(head(&at.0), to.as_str());
            stays_at_the_lone_one(&at, &lone, &left);
            assert_eq!(undone(&weave), Vec::<String>::new());
            assert_eq!(status(&at.0), "");

            git(&at.0.join(FOLDER), &["branch", "kept", &lone]);
            let left = write_it(&weave, &plan(main_of_b(&weave), to));
            assert_eq!(left, Vec::<String>::new());
            assert_eq!(head(&at.0.join(FOLDER)), commits[1]);
            assert_eq!(undone(&weave), Vec::<String>::new());
            assert_eq!(head(&at.0.join(FOLDER)), lone);
        }
    }

    #[test]
    fn an_undo_leaves_a_submodule_at_a_commit_that_only_its_member_records() {
        let (_dir, weave) = made();
        let (at, _, commits, lone) = at_a_lone_commit(&weave, 1);
        git(&at.0.join(FOLDER), &["checkout", "-q", &commits[1]]);
        let (at, to) = moves(&weave, Some(&commits[1]), Some(&lone));
        brought(&weave, &at, &to);
        assert_eq!(head(&at.0.join(FOLDER)), lone);
        let left = undone(&weave);
        assert_ne!(head(&at.0), to.as_str());
        stays_at_the_lone_one(&at, &lone, &left);
    }

    /// Each of the two alone would take it on, the first to one built on it.
    #[test]
    fn a_submodule_is_moved_off_a_commit_without_a_name_by_no_plan_that_follows_another() {
        let (_dir, weave) = made();
        let (at, _, commits, lone) = at_a_lone_commit(&weave, 1);
        let sub = at.0.join(FOLDER);
        git(&sub, &["commit", "-q", "--allow-empty", "-m", "on it"]);
        let on_it = head(&sub);
        git(&sub, &["checkout", "-q", &lone]);
        let then = head(&at.0);
        let first = commit(&at.0, Some(&on_it), &[("f", b"two")]);
        let last = commit(&at.0, Some(&commits[1]), &[("f", b"three")]);
        git(&at.0, &["reset", "-q", "--hard", &then]);
        assert_eq!((head(&at.0), status(&at.0)), (then, String::new()));
        let now = weave.writer().snapshot();
        let Planned::Plan(one) = plan_to(&weave, &at, &first) else {
            panic!("no plan");
        };
        assert_eq!(left_of(&one), Vec::<String>::new());
        let next = planned_after(&now.after(&one), &|_, mut draft| {
            let (at, to) = (at.clone(), last.clone());
            draft.brings(at, main_of_b(&weave), to, WriteBit::Writable, &[]);
            Ok(Planned::Plan(draft))
        });
        let Ok(Planned::Plan(next)) = next else {
            panic!("{next:?}");
        };
        let Ok(Planned::Plan(both)) = one.and(&now, next) else {
            panic!("no plan");
        };
        let left = write_it(&weave, &both);
        assert_eq!(head(&at.0), last.as_str());
        assert_eq!(head(&sub), on_it, "{left:?}");
        assert!(
            left.len() == 1 && left[0].contains("copy holds"),
            "{left:?}"
        );
        git(&sub, &["merge-base", "--is-ancestor", &lone, "HEAD"]);
    }

    #[test]
    fn a_submodule_that_git_is_told_not_to_update_stays_with_no_line() {
        let (_dir, weave) = made();
        let commits = source(&weave);
        let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
        check_out(&at.0);
        git(&at.0, &["config", "submodule.sub.update", "none"]);
        let own = of_the_submodule(&at.0);
        let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
            panic!("no plan");
        };
        assert_eq!(left_of(&plan), Vec::<String>::new());
        assert_eq!(plan.changes().len(), 1);
        brought(&weave, &at, &to);
        assert_eq!(of_the_submodule(&at.0), own);
    }

    /// The clone "b" with a submodule that has one of its own, both of which its
    /// next commit moves, and the commits they come from and go to.
    fn nested(weave: &Weave) -> (CheckoutAt, CommitId, [[String; 2]; 2]) {
        let inner = source(weave);
        let outer = weave.dir.join("outer");
        std::fs::create_dir(&outer).unwrap();
        git(&outer, &["init", "-q", "-b", "main"]);
        let allow = ["-c", "protocol.file.allow=always"];
        let add = |at: &Path, from: &str| {
            let from = weave.dir.join(from);
            let add = ["submodule", "-q", "add", from.to_str().unwrap(), FOLDER];
            git(at, &[&allow[..], &add].concat());
        };
        let records = |at: &Path, commit: &str| {
            git(&at.join(FOLDER), &["checkout", "-q", commit]);
            git(at, &["commit", "-q", "-a", "-m", "records"]);
            head(at)
        };
        add(&outer, "source");
        let of_outer = [0, 1].map(|n| records(&outer, &inner[n]));
        let b = weave.dir.join("b");
        add(&b, "outer");
        let [then, to] = [0, 1].map(|n| records(&b, &of_outer[n]));
        git(&b, &["reset", "-q", "--hard", &then]);
        let all = ["submodule", "-q", "update", "--init", "--recursive"];
        git(&b, &[&allow[..], &all].concat());
        let to = CommitId::parse(&to).unwrap();
        let [first, second, _] = inner;
        (CheckoutAt(b), to, [of_outer, [first, second]])
    }

    #[test]
    fn a_submodule_in_a_submodule_comes_along_and_goes_back() {
        for (bit, both) in [(WriteBit::Writable, true), (WriteBit::ReadOnly, false)] {
            let (_dir, weave) = made();
            let (at, to, [of_outer, of_inner]) = nested(&weave);
            let [outer, inner] = [FOLDER.to_owned(), format!("{FOLDER}/{FOLDER}")];
            let [outer, inner] = [outer, inner].map(|folder| at.0.join(folder));
            if !both {
                write(&inner, &[("new", b"theirs")]);
            }
            let before = (all_of(&at.0), all_of(&outer), all_of(&inner));
            let plan = weave.plan(|draft| {
                draft.brings(at.clone(), main_of_b(&weave), to.clone(), bit, &[]);
            });
            weave
                .writer()
                .write(&plan, &weave.typed("write"))
                .this
                .unwrap();
            // An edit in the inner one is one in the outer one too.
            let n = usize::from(both);
            assert_eq!(head(&outer), of_outer[n]);
            assert_eq!(head(&inner), of_inner[n]);
            let file = inner.join("f").metadata().unwrap();
            assert!(!file.permissions().readonly());
            assert_eq!(status(&at.0).is_empty(), both);
            assert_eq!(undone(&weave), Vec::<String>::new());
            let now = (all_of(&at.0), all_of(&outer), all_of(&inner));
            assert_eq!(now, before);
        }
    }

    #[test]
    fn a_submodules_files_come_as_the_members_are_to_be() {
        let (_dir, weave) = made();
        let commits = source(&weave);
        let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
        check_out(&at.0);
        let store = weave.store("b");
        write(&at.0, &[("theirs", b"untracked")]);
        let plan = weave.plan(|draft| {
            let on = crate::plan::linked::On::None(store.clone(), to.clone());
            draft.switches(at.clone(), main_of_b(&weave), on, WriteBit::ReadOnly);
            draft.has_files(at.clone(), store.clone(), WriteBit::ReadOnly);
        });
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        went.unwrap();
        let sub = at.0.join(FOLDER);
        assert_eq!(head(&sub), commits[1]);
        for file in [at.0.join("f"), sub.join("f")] {
            assert!(file.metadata().unwrap().permissions().readonly());
        }
        undone(&weave);
        assert_eq!(head(&sub), commits[0]);
        for file in [at.0.join("f"), sub.join("f")] {
            assert!(!file.metadata().unwrap().permissions().readonly());
        }
        assert_eq!(status(&at.0), "?? theirs");
    }

    #[test]
    fn a_checkout_that_keeps_its_submodules_moves_without_them_and_none_is_named_or_lacks_anything()
    {
        let both = |weave: &Weave, [first, next]: [&CommitId; 2], at: &CheckoutAt, on: HeadAt| {
            let now = weave.writer().snapshot();
            let leads = |draft: &mut Draft, to: &CommitId| {
                draft.keeps_submodules(at);
                draft.brings(at.clone(), on.clone(), to.clone(), WriteBit::Writable, &[]);
            };
            let first = weave.plan(|draft| leads(draft, first));
            let next = planned_after(&now.after(&first), &|_, mut draft| {
                leads(&mut draft, next);
                Ok(Planned::Plan(draft))
            });
            let Ok(Planned::Plan(next)) = next else {
                panic!("{next:?}");
            };
            let Ok(Planned::Plan(both)) = first.clone().and(&now, next) else {
                panic!("no plan");
            };
            [first, both]
        };
        let stays = |weave: &Weave, plan: &Plan, at: &CheckoutAt| {
            let own = of_the_submodule(&at.0);
            assert_eq!(left_of(plan), Vec::<String>::new());
            assert_eq!((plan.to_bring(), plan.to_fetch()), (&[][..], &[][..]));
            assert_eq!(write_it(weave, plan), Vec::<String>::new());
            assert_eq!(of_the_submodule(&at.0), own);
        };
        for (_, does) in [CHECKED_OUT, EDITED, WITH_A_COMMIT, ELSEWHERE] {
            for n in [0, 1] {
                let (_dir, weave) = made();
                let commits = source(&weave);
                let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
                git(&at.0, &["checkout", "-q", "--detach", to.as_str()]);
                let last = commit(&at.0, Some(&commits[2]), &[("f", b"three")]);
                git(&at.0, &["checkout", "-q", "main"]);
                does(&at.0);
                let plans = both(&weave, [&to, &last], &at, main_of_b(&weave).into());
                stays(&weave, &plans[n], &at);
                assert_eq!(head(&at.0), [to, last][n].as_str());
            }
        }

        let (_dir, weave) = made();
        let (at, to, [_, of_inner]) = nested(&weave);
        let inner = at.0.join(FOLDER).join(FOLDER);
        let plan = weave.plan(|draft| {
            draft.keeps_submodules(&at);
            let on = main_of_b(&weave);
            draft.brings(at.clone(), on, to.clone(), WriteBit::Writable, &[]);
        });
        stays(&weave, &plan, &at);
        assert_eq!(head(&inner), of_inner[0]);

        let (_dir, weave) = made();
        let (at, to, _) = in_a_workweave(&weave);
        assert_eq!(to_that(&weave, &at, &to).to_fetch().len(), 1);
        let plan = weave.plan(|draft| {
            draft.keeps_submodules(&at);
            let on = on_with_sub(&weave);
            draft.brings(at.clone(), on, to.clone(), WriteBit::Writable, &[]);
        });
        stays(&weave, &plan, &at);
    }

    /// The member of the workweave with the submodule at the first commit, its
    /// clone "a" with its own copy, and a commit that has it at one that neither
    /// has yet.
    fn in_a_workweave(weave: &Weave) -> (CheckoutAt, CommitId, CommitId) {
        let commits = source(weave);
        let member = weave.member();
        let beside_it = member.0.with_file_name("source");
        std::fs::rename(weave.dir.join("source"), &beside_it).unwrap();
        git(&member.0, &["switch", "-q", "--orphan", "with-sub"]);
        let then = commit(&member.0, Some(&commits[0]), &[("f", b"one")]);
        check_out(&member.0);
        git(&weave.dir.join("a"), &["checkout", "-q", then.as_str()]);
        check_out(&weave.dir.join("a"));
        write(&beside_it, &[("f", b"4")]);
        git(&beside_it, &["commit", "-q", "-a", "-m", "4"]);
        let new = head(&beside_it);
        let to = commit(&member.0, Some(&new), &[("f", b"two")]);
        git(&member.0, &["reset", "-q", "--hard", then.as_str()]);
        (member, to, CommitId::parse(&new).unwrap())
    }

    fn store_of(at: &Path) -> StoreAt {
        let dir = git(at, &["rev-parse", "--path-format=absolute", "--git-dir"]);
        StoreAt(PathBuf::from(dir))
    }

    fn on_with_sub(weave: &Weave) -> BranchAt {
        BranchAt {
            store: weave.store("a"),
            branch: RawRefName::new("with-sub"),
        }
    }

    fn to_that(weave: &Weave, at: &CheckoutAt, to: &CommitId) -> Plan {
        weave.plan(|draft| {
            let on = on_with_sub(weave);
            draft.brings(at.clone(), on, to.clone(), WriteBit::Writable, &[]);
        })
    }

    #[test]
    fn a_commit_the_clones_copy_has_is_to_be_brought_and_one_held_nowhere_is_named() {
        let (_dir, weave) = made();
        let (at, to, new) = in_a_workweave(&weave);
        let plan = to_that(&weave, &at, &to);
        assert_eq!(plan.to_bring(), []);
        let left = left_of(&plan);
        let short = new.short();
        let told =
            format!("for the recorded one, {short}, is held nowhere here. To fetch it: git -C ");
        assert!(left.len() == 1 && left[0].contains(&told), "{left:?}");
        let (a, sub) = (weave.dir.join("a").join(FOLDER), at.0.join(FOLDER));
        let expected = ToBring {
            at: snapshot::checkout_named(&CheckoutAt(sub.clone())),
            store: store_of(&sub),
            commit: new.clone(),
            from: store_of(&a),
            follows: true,
        };
        assert_eq!(plan.to_fetch(), slice::from_ref(&expected));
        git(&sub, &["switch", "-q", "-c", "theirs"]);
        assert!(!to_that(&weave, &at, &to).to_fetch()[0].follows);
        git(&sub, &["checkout", "-q", "--detach"]);

        let fetch = ["fetch", "-q", "origin"];
        git(&a, &fetch);
        let plan = to_that(&weave, &at, &to);
        assert_eq!(left_of(&plan), Vec::<String>::new());
        assert_eq!(
            (plan.to_bring(), plan.to_fetch()),
            (&[expected][..], &[][..])
        );
        assert!(
            plan.to_string()
                .contains(&format!("follows once it has {short}")),
            "{plan}"
        );
        git(&sub, &["switch", "-q", "theirs"]);
        let on_a_branch = to_that(&weave, &at, &to);
        assert!(!on_a_branch.to_bring()[0].follows);
        let left = left_of(&on_a_branch);
        assert!(left[0].contains("on branch theirs"), "{left:?}");
        git(&sub, &["checkout", "-q", "--detach"]);

        let then = head(&sub);
        let went = weave.writer().write(&plan, &weave.typed("write"));
        went.this.unwrap();
        assert_eq!(head(&sub), then);
        let said = went.left[0].to_string();
        assert!(
            said.contains(&format!("the recorded commit {short}, which")),
            "{said}"
        );
    }

    /// A clone's own checkout has no other copy.
    #[test]
    fn what_is_nowhere_here_follows_once_it_is_fetched_where_the_plan_says_and_brought_over() {
        for is_its_clones_own in [false, true] {
            let (_dir, weave) = made();
            let (member, to, _) = in_a_workweave(&weave);
            let source = member.0.with_file_name("source");
            let (at, on) = match is_its_clones_own {
                true => (
                    CheckoutAt(weave.dir.join("a")),
                    HeadAt::Lone(weave.store("a")),
                ),
                false => (member, on_with_sub(&weave).into()),
            };
            let plan = |weave: &Weave| {
                weave.plan(|draft| {
                    draft.brings(at.clone(), on.clone(), to.clone(), WriteBit::Writable, &[]);
                })
            };
            let lacks = plan(&weave).to_fetch().to_vec();
            assert_eq!(lacks.len(), 1);
            assert_eq!(lacks[0].from == lacks[0].store, is_its_clones_own);
            let fetch = ["fetch", "-q", source.to_str().unwrap()];
            git(
                &lacks[0].from.0,
                &[&fetch[..], &[lacks[0].commit.as_str()]].concat(),
            );
            assert_eq!(weave.writer().bring_over(&lacks), []);
            let plan = plan(&weave);
            assert_eq!((plan.to_fetch(), plan.left()), (&[][..], &[][..]));
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            went.unwrap();
            assert_eq!(head(&at.0.join(FOLDER)), lacks[0].commit.as_str());
        }
    }

    #[test]
    fn a_commit_no_branch_has_comes_by_the_line_that_is_printed_and_then_follows() {
        let (_dir, weave) = made();
        let (at, to, new) = in_a_workweave(&weave);
        let source = at.0.with_file_name("source");
        git(&source, &["reset", "-q", "--hard", "HEAD~1"]);
        let sub = at.0.join(FOLDER);
        git(&sub, &["fetch", "-q"]);
        let left = left_of(&to_that(&weave, &at, &to));
        let line = left[0].lines().next().unwrap();
        let (_, run) = line.split_once("To fetch it: ").unwrap();
        let ran = crate::test_env::command("sh").args(["-c", run]).output();
        assert!(ran.unwrap().status.success(), "{run}");
        let plan = to_that(&weave, &at, &to);
        assert_eq!((plan.to_bring(), plan.left()), (&[][..], &[][..]));
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        went.unwrap();
        assert_eq!(head(&sub), new.as_str());
        assert_eq!(status(&at.0), "");
    }

    /// Every file below `dir` but for the objects of the stores.
    fn but_for_objects(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = below(dir);
        files.retain(|file| file.components().all(|part| part.as_os_str() != "objects"));
        let read = |file: PathBuf| (file.clone(), std::fs::read(file).unwrap());
        files.into_iter().map(read).collect()
    }

    /// Whoever asks the remote of the submodule at `at` leaves a file there.
    fn tells_who_asks(at: &Path, told: &Path) {
        let asked = format!("touch '{}'; false", told.display());
        git(at, &["config", "remote.origin.uploadpack", &asked]);
    }

    #[test]
    fn what_a_plan_lacks_comes_from_the_clones_copy_as_objects_alone_and_then_follows() {
        let (_dir, weave) = made();
        let (at, to, new) = in_a_workweave(&weave);
        let [copy, sub] = [weave.dir.join("a"), at.0.clone()].map(|at| at.join(FOLDER));
        git(&copy, &["fetch", "-q", "origin"]);
        let told = weave.dir.join("asked");
        for at in [&copy, &sub] {
            tells_who_asks(at, &told);
        }
        git(&copy, &["config", "remote.origin.promisor", "true"]);
        let writer = weave.writer();
        let plan = to_that(&weave, &at, &to);
        let (all, copys) = (
            but_for_objects(&weave.dir),
            below(&weave.dir.join("a/.git/modules")),
        );
        assert_eq!(writer.bring_over(plan.to_bring()), []);
        assert_eq!(but_for_objects(&weave.dir), all);
        assert_eq!(below(&weave.dir.join("a/.git/modules")), copys);
        let everything = below(&weave.dir);
        assert_eq!(writer.bring_over(plan.to_bring()), []);
        assert_eq!(below(&weave.dir), everything);

        git(&sub, &["gc", "-q"]);
        let again = to_that(&weave, &at, &to);
        assert_eq!((again.to_bring(), again.left()), (&[][..], &[][..]));
        git(&sub, &["gc", "-q", "--prune=now"]);
        let lacks = to_that(&weave, &at, &to);
        assert_eq!(lacks.to_bring(), plan.to_bring());

        assert_eq!(writer.bring_over(lacks.to_bring()), []);
        let plan = to_that(&weave, &at, &to);
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        assert_eq!(head(&sub), new.as_str());
        assert_eq!(status(&at.0), "");
        assert!(!told.exists());
    }

    #[test]
    fn a_submodule_in_a_submodule_has_what_it_lacks_in_a_round_of_its_own() {
        let (_dir, weave) = made();
        let member = weave.member();
        let [outer, inner] = ["source", "inner"].map(|name| member.0.with_file_name(name));
        let allow = ["-c", "protocol.file.allow=always"];
        for at in [&outer, &inner] {
            std::fs::create_dir(at).unwrap();
            git(at, &["init", "-q", "-b", "main"]);
        }
        let commits = |at: &Path, text: &str| {
            write(at, &[("f", text.as_bytes())]);
            git(at, &["add", "f"]);
            git(at, &["commit", "-q", "-a", "-m", text]);
            head(at)
        };
        commits(&inner, "one");
        let add = ["submodule", "-q", "add", inner.to_str().unwrap(), "inner"];
        git(&outer, &[&allow[..], &add].concat());
        let first = commits(&outer, "one");
        git(&member.0, &["switch", "-q", "--orphan", "with-sub"]);
        let then = commit(&member.0, Some(&first), &[("f", b"one")]);
        let a = weave.dir.join("a");
        git(&a, &["checkout", "-q", then.as_str()]);
        let all = ["submodule", "-q", "update", "--init", "--recursive"];
        for at in [&a, &member.0] {
            git(at, &[&allow[..], &all].concat());
        }
        let of_inner = commits(&inner, "two");
        git(&outer.join("inner"), &["fetch", "-q"]);
        git(&outer.join("inner"), &["checkout", "-q", &of_inner]);
        let of_outer = commits(&outer, "two");
        for copy in [a.join(FOLDER), a.join(FOLDER).join("inner")] {
            git(&copy, &["fetch", "-q", "--no-recurse-submodules", "origin"]);
        }
        let to = commit(&member.0, Some(&of_outer), &[("f", b"two")]);
        git(&member.0, &["reset", "-q", "--hard", then.as_str()]);

        let writer = weave.writer();
        let sub = snapshot::checkout_named(&CheckoutAt(member.0.join(FOLDER)));
        for lacks in [sub.0.clone(), sub.0.join("inner")] {
            let plan = to_that(&weave, &member, &to);
            assert_eq!(left_of(&plan), Vec::<String>::new());
            let [it] = plan.to_bring() else {
                panic!("{plan}");
            };
            assert_eq!(it.at.0, lacks);
            assert_eq!(writer.bring_over(plan.to_bring()), []);
        }
        let plan = to_that(&weave, &member, &to);
        assert_eq!(plan.to_bring(), []);
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        assert_eq!(head(&sub.0), of_outer);
        assert_eq!(head(&sub.0.join("inner")), of_inner);
        assert_eq!(status(&member.0), "");
    }

    #[test]
    fn what_a_partial_copy_lacks_itself_is_named_and_its_remote_is_not_asked() {
        let (_dir, weave) = made();
        let (at, to, new) = in_a_workweave(&weave);
        let copy = weave.dir.join("a").join(FOLDER);
        git(&copy, &["fetch", "-q", "origin"]);
        let plan = to_that(&weave, &at, &to);
        let text = git(&copy, &["rev-parse", &format!("{new}:f")]);
        let (folder, file) = text.split_at(2);
        let objects = weave.dir.join("a/.git/modules/sub/objects");
        std::fs::remove_file(objects.join(folder).join(file)).unwrap();
        let told = weave.dir.join("asked");
        let asked = format!("touch '{}'; false", told.display());
        for (key, value) in [
            ("remote.origin.url", "ssh://nobody.invalid/sub"),
            ("remote.origin.promisor", "true"),
            ("core.sshCommand", &asked),
        ] {
            git(&copy, &["config", key, value]);
        }
        let left = weave.writer().bring_over(plan.to_bring());
        assert!(!told.exists());
        let said = left[0].to_string();
        let short = new.short();
        assert!(
            said.contains(&format!("{short} couldn't be brought over: ")),
            "{said}"
        );
    }

    #[test]
    fn a_submodule_whose_recorded_commit_comes_to_be_in_conflict_stays_with_no_line() {
        let (_dir, weave) = made();
        let commits = source(&weave);
        let (at, to) = moves(&weave, Some(&commits[0]), Some(&commits[1]));
        check_out(&at.0);
        let before = (all_of(&at.0), of_the_submodule(&at.0));
        let stage = |id: &String| {
            Some(Tracked {
                mode: "160000".to_owned(),
                id: id.clone(),
            })
        };
        let stages = [stage(&commits[0]), stage(&commits[1]), stage(&commits[2])];
        let otherwise = Otherwise {
            conflicts: BTreeMap::from([(FOLDER.into(), (stages, stage(&commits[1])))]),
            ..Otherwise::default()
        };
        let planned = plan_otherwise(&weave, &at, &to, &otherwise);
        let Planned::Plan(plan) = planned else {
            panic!("{planned:?}");
        };
        assert_eq!(left_of(&plan), Vec::<String>::new());
        assert_eq!(plan.changes().len(), 1);
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        went.unwrap();
        assert_eq!(status(&at.0), format!("UU {FOLDER}"));
        assert_eq!(of_the_submodule(&at.0), before.1);
        undone(&weave);
        assert_eq!((all_of(&at.0), of_the_submodule(&at.0)), before);
    }
}
