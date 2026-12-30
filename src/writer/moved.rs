//! A linked checkout that moves to another folder and leaves its store where it
//! is, by what git and every file say of it before and after.

#[cfg(test)]
mod tests {
    use crate::plan::{planned, Draft, Plan, Planned};
    use crate::vcs::{CommitId, WriteBit};
    use crate::whose::change::CheckoutAt;
    use crate::writer::effects::SeesEach;
    use crate::writer::on_disk::sample::{below, git, Side, Weave};
    use crate::writer::{Became, Ended, NotWritten, Outcome, Way, Writer};
    #[cfg(unix)]
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    const PLACES: [&str; 2] = ["walks", "new/walks"];

    fn made() -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        (dir, weave)
    }

    /// Does `deed` before each effect, by its name.
    struct Before<F: Fn(&str)>(F);

    impl<F: Fn(&str)> SeesEach for Before<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {}
    }

    fn at(weave: &Weave, name: &str) -> CheckoutAt {
        CheckoutAt(weave.dir.join(name))
    }

    fn moves_to(weave: &Weave, draft: &mut Draft<CommitId>, to: &str) {
        draft.moves_checkout(at(weave, "walks"), weave.store("keeps"), at(weave, to));
    }

    fn moves(weave: &Weave) -> Plan {
        weave.plan(|draft| moves_to(weave, draft, PLACES[1]))
    }

    fn write(weave: &Weave, writer: &Writer<'_>, plan: &Plan) -> Outcome<Option<Ended>> {
        writer.write(plan, &weave.typed("write")).this
    }

    fn written(weave: &Weave, plan: &Plan) {
        let ended = write(weave, &weave.writer(), plan).unwrap().unwrap();
        let mut became = ended.told.iter().map(|told| &told.became);
        assert!(became.all(|it| *it == Became::Written), "{ended:?}");
        assert_eq!(weave.asides(), Vec::<PathBuf>::new());
    }

    fn undo(weave: &Weave) -> Plan {
        let kept = weave.writer().finished(&weave.store("a")).unwrap();
        let last = kept[0].as_ref().unwrap();
        weave.writer().taking_back(last).unwrap().unwrap()
    }

    fn records(weave: &Weave) -> PathBuf {
        weave.dir.join("keeps/.git/worktrees")
    }

    /// Every file of the checkout at `at` and of its record: which one it is, when
    /// it was written, and its text.
    #[cfg(unix)]
    fn all_of(weave: &Weave, at: &str) -> BTreeMap<PathBuf, (u64, std::time::SystemTime, Vec<u8>)> {
        use std::os::unix::fs::MetadataExt;
        let of = |root: PathBuf| {
            let read = move |file: PathBuf| {
                let meta = file.symlink_metadata().unwrap();
                let bytes = std::fs::read(&file).unwrap();
                let name = file.strip_prefix(&root).unwrap().to_path_buf();
                (name, (meta.ino(), meta.modified().unwrap(), bytes))
            };
            move |file| read(file)
        };
        let (checkout, records) = (weave.dir.join(at), records(weave));
        let files = below(&checkout).into_iter().map(of(checkout.clone()));
        let kept = below(&records).into_iter().map(of(records.clone()));
        files.chain(kept).collect()
    }

    /// Work of every sort: an edit, an untracked file, a write bit, a stopped rebase
    /// and a lock with its reason.
    #[cfg(unix)]
    fn work_in(weave: &Weave) {
        let (keeps, walks) = (weave.dir.join("keeps"), weave.dir.join("walks"));
        std::fs::write(keeps.join(".gitignore"), "ignored\nin\nmain\n").unwrap();
        git(&keeps, &["commit", "-q", "-a", "-m", "main"]);
        git(&walks, &["commit", "-q", "-m", "ready"]);
        std::fs::write(walks.join(".gitignore"), "ignored\nin\nwalks\n").unwrap();
        git(&walks, &["commit", "-q", "-a", "-m", "walks"]);
        let mut rebase = crate::git::git_command_in_test();
        let rebase = rebase.args(["rebase", "main"]).current_dir(&walks);
        assert!(!rebase.output().unwrap().status.success());
        std::fs::write(walks.join("ready"), "edited").unwrap();
        std::fs::write(walks.join("untracked"), "theirs").unwrap();
        let ignored = walks.join("ignored");
        let mut bits = ignored.metadata().unwrap().permissions();
        bits.set_readonly(true);
        std::fs::set_permissions(&ignored, bits).unwrap();
        let lock = ["worktree", "lock", "--reason", "on a stick"];
        git(&keeps, &[&lock[..], &[walks.to_str().unwrap()]].concat());
    }

    #[cfg(unix)]
    #[test]
    fn all_that_is_in_it_goes_along_as_it_is_there_and_back() {
        let (_dir, weave) = made();
        work_in(&weave);
        git(
            &weave.dir.join("keeps"),
            &["worktree", "add", "-q", "-b", "third", "../third"],
        );
        let before = all_of(&weave, "walks");
        let status = || {
            let stands = PLACES.map(|name| weave.dir.join(name));
            let stands = stands.iter().find(|at| at.exists()).unwrap();
            let args = [
                "--no-optional-locks",
                "status",
                "--porcelain=v2",
                "--branch",
            ];
            [stands.clone(), stands.join("in/inner")].map(|at| git(&at, &args))
        };
        let stood = status();
        let led = |name: &Path| {
            let of_record = ["walks/gitdir", "inner/gitdir"].map(Path::new);
            of_record.contains(&name)
        };
        for place in [PLACES[1], PLACES[0]] {
            let plan = match place == PLACES[1] {
                true => moves(&weave),
                false => undo(&weave),
            };
            written(&weave, &plan);
            let now = all_of(&weave, place);
            assert_eq!(
                before.keys().collect::<Vec<_>>(),
                now.keys().collect::<Vec<_>>()
            );
            for (name, was) in &before {
                assert!(
                    led(name) || *was == now[name],
                    "{place}: {}",
                    name.display()
                );
            }
            for (file, text) in weave.links_of_walks(&weave.dir.join(place)) {
                assert_eq!(std::fs::read_to_string(file).unwrap(), text);
            }
            assert_eq!(status(), stood, "{place}");
            let lock = records(&weave).join("walks/locked");
            assert_eq!(std::fs::read_to_string(lock).unwrap(), "on a stick\n");
        }
    }

    fn is_at(weave: &Weave, plan: &Plan, side: Side) {
        assert_eq!(weave.sides_of(plan.changes()), [side]);
        let keeps = weave.dir.join("keeps");
        let all = git(&keeps, &["worktree", "list", "--porcelain"]);
        assert_eq!(all.matches("worktree ").count(), 3, "{all}");
        assert!(!all.contains("prunable"), "{all}");
    }

    #[test]
    fn it_and_the_one_in_it_outlive_a_prune_at_any_moment() {
        let (_dir, weave) = made();
        let keeps = weave.dir.join("keeps");
        let prunes = Before(|_: &str| {
            git(&keeps, &["worktree", "prune", "--expire=now"]);
        });
        let plan = moves(&weave);
        write(&weave, &weave.watched(&prunes), &plan).unwrap();
        is_at(&weave, &plan, Side::To);
        write(&weave, &weave.watched(&prunes), &undo(&weave)).unwrap();
        is_at(&weave, &plan, Side::From);
    }

    /// At another depth the relative path leads to a store that has a record of the
    /// same name.
    #[test]
    fn what_is_written_relative_stays_so_and_leads_to_its_own_store() {
        let (_dir, weave) = made();
        let walks = weave.dir.join("walks");
        let record = records(&weave).join("walks");
        std::fs::write(
            walks.join(".git"),
            "gitdir: ../keeps/.git/worktrees/walks\n",
        )
        .unwrap();
        std::fs::write(record.join("gitdir"), "../../../../walks/.git\n").unwrap();
        let other = weave.dir.join("new/keeps");
        std::fs::create_dir_all(&other).unwrap();
        git(&other, &["init", "-q"]);
        git(&other, &["commit", "-q", "--allow-empty", "-m", "other"]);
        git(&other, &["worktree", "add", "-q", "../../walks-of-another"]);
        let records = other.join(".git/worktrees");
        std::fs::rename(records.join("walks-of-another"), records.join("walks")).unwrap();
        let relative = || {
            let link = PLACES.map(|name| weave.dir.join(name).join(".git"));
            let link = link.iter().find_map(|at| std::fs::read_to_string(at).ok());
            let back = std::fs::read_to_string(record.join("gitdir")).unwrap();
            [link.unwrap(), back]
        };
        let stood = relative();
        written(&weave, &moves(&weave));
        let led = [
            "gitdir: ../../keeps/.git/worktrees/walks\n",
            "../../../../new/walks/.git\n",
        ];
        assert_eq!(relative(), led);
        let now = weave.dir.join(PLACES[1]);
        assert_eq!(git(&now, &["status", "--porcelain"]), "A  ready");
        written(&weave, &undo(&weave));
        assert_eq!(relative(), stood);
        assert_eq!(git(&walks, &["status", "--porcelain"]), "A  ready");
    }

    type Puts = fn(&Path);
    const PUTS: [Puts; 3] = [
        |at| std::fs::create_dir(at).unwrap(),
        |at| std::fs::write(at, "theirs").unwrap(),
        |at| {
            std::fs::create_dir(at).unwrap();
            std::fs::write(at.join("theirs"), "theirs").unwrap();
        },
    ];

    #[test]
    fn what_comes_to_stand_in_its_new_place_stays_and_so_does_the_checkout() {
        for puts in PUTS {
            let (_dir, weave) = made();
            let to = weave.dir.join(PLACES[1]);
            let comes = Before(|what: &str| {
                if what == "move the checkout" && !to.exists() {
                    puts(&to);
                }
            });
            let plan = moves(&weave);
            let why = write(&weave, &weave.watched(&comes), &plan).unwrap_err();
            assert!(matches!(why, NotWritten::WentBack(_)), "{why}");
            let theirs = below(&to);
            assert!(
                to.exists()
                    && theirs
                        .iter()
                        .all(|at| std::fs::read(at).unwrap() == b"theirs")
            );
            match to.is_dir() {
                true => std::fs::remove_dir_all(&to).unwrap(),
                false => std::fs::remove_file(&to).unwrap(),
            }
            is_at(&weave, &plan, Side::From);
        }
    }

    #[test]
    fn one_with_no_way_back_is_led_to_where_it_stays() {
        for puts in PUTS {
            let (_dir, weave) = made();
            let [was, now] = PLACES.map(|name| weave.dir.join(name));
            let writer = Writer {
                stopped: &|| {
                    let has_moved = now.exists();
                    if has_moved && !was.exists() {
                        puts(&was);
                    }
                    has_moved
                },
                ..weave.writer()
            };
            let plan = moves(&weave);
            let went = write(&weave, &writer, &plan);
            let Err(NotWritten::WentBack(ended)) = went else {
                panic!("{went:?}");
            };
            assert_eq!(ended.way, Way::Back);
            let Became::Left(why) = &ended.told[0].became else {
                panic!("{ended:?}");
            };
            assert!(why.contains(now.to_str().unwrap()), "{why}");
            assert!(was.exists());
            std::fs::rename(&was, weave.dir.join("theirs")).unwrap();
            is_at(&weave, &plan, Side::To);
        }
    }

    #[test]
    fn a_lock_that_somebody_sets_as_it_moves_stays_with_its_reason() {
        let (_dir, weave) = made();
        let inner = weave.dir.join("walks/in/inner");
        let sets = Before(|what: &str| {
            let is_free = || !records(&weave).join("inner/locked").exists();
            if what == "lock the checkout" && inner.exists() && is_free() {
                let lock = ["worktree", "lock", "--reason", "on a stick"];
                let lock = [&lock[..], &[inner.to_str().unwrap()]].concat();
                git(&weave.dir.join("keeps"), &lock);
            }
        });
        write(&weave, &weave.watched(&sets), &moves(&weave)).unwrap();
        let reason = |id| std::fs::read_to_string(records(&weave).join(id).join("locked")).ok();
        assert_eq!(reason("inner").as_deref(), Some("on a stick\n"));
        assert_eq!(reason("walks"), None);
    }

    /// Git's own repair finds it again, with what only its record leads to.
    #[cfg(unix)]
    #[test]
    fn one_that_somebody_takes_along_after_a_kill_is_left_and_nothing_holds_its_record() {
        for goes_back in [false, true] {
            let (_dir, weave) = made();
            let mut plan = moves(&weave);
            if goes_back {
                written(&weave, &plan);
                plan = undo(&weave);
            }
            weave.cut_short_before(&plan, "lead a checkout and its clone to each other", 1);
            assert!(weave.disturb(&plan.changes()[0]));
            let ended = weave.end_open().unwrap();
            let became = &ended[0].told[0].became;
            assert!(matches!(became, Became::Left(_)), "{ended:?}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{goes_back}");
            let taken = weave.dir.join("elsewhere");
            let repair = ["worktree", "repair", taken.to_str().unwrap()];
            git(&weave.dir.join("keeps"), &repair);
            assert_eq!(git(&taken, &["status", "--porcelain"]), "A  ready");
        }
    }

    #[test]
    fn a_checkout_in_it_whose_folder_is_gone_is_named_and_the_rest_moves() {
        let (_dir, weave) = made();
        std::fs::remove_dir_all(weave.dir.join("walks/in/inner")).unwrap();
        let record = records(&weave).join("inner/gitdir");
        let stood = std::fs::read(&record).unwrap();
        let plan = moves(&weave);
        let left = plan.left()[0].to_string();
        assert!(
            left.contains("inner") && left.contains("isn't there"),
            "{left}"
        );
        written(&weave, &plan);
        assert_eq!(std::fs::read(&record).unwrap(), stood);
        let now = weave.dir.join(PLACES[1]);
        assert_eq!(git(&now, &["status", "--porcelain"]), "A  ready");
    }

    fn why_not(weave: &Weave, leads: &dyn Fn(&mut Draft<CommitId>)) -> String {
        let plan = planned(&weave.writer().snapshot(), &|_, mut draft| {
            leads(&mut draft);
            Ok(Planned::<Draft<CommitId>>::Plan(draft))
        });
        match plan.unwrap() {
            Planned::Refused(why) => why,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn what_does_not_move_is_refused_by_name_before_anything_is_written() {
        type Deed = fn(&Path);
        let deeds: Vec<(Deed, &str)> = vec![
            (
                |dir| std::fs::create_dir_all(dir.join("new/walks")).unwrap(),
                "something stands at",
            ),
            (
                |dir| drop(git(&dir.join("walks"), &["init", "-q", "in/clone"])),
                "another repository is in it",
            ),
            (
                |dir| {
                    let to = dir.join("walks/in/of-another");
                    let add = ["worktree", "add", "-q", "--detach", to.to_str().unwrap()];
                    git(&dir.join("c"), &add);
                },
                "another repository is in it",
            ),
            (
                |dir| {
                    let modules = dir.join("keeps/.git/worktrees/inner/modules");
                    std::fs::create_dir(&modules).unwrap();
                    git(&modules, &["init", "-q", "--bare", "sub"]);
                },
                "git moves no such checkout either",
            ),
            (
                |dir| {
                    std::fs::write(dir.join("keeps/.git/worktrees/walks/index.lock"), "").unwrap()
                },
                "git is at work in it",
            ),
            (
                |dir| std::fs::rename(dir.join("walks"), dir.join("elsewhere")).unwrap(),
                "no checkout stands at",
            ),
            (
                |dir| {
                    let link = dir.join("walks/.git");
                    std::fs::write(link, "gitdir: ../c/.git/worktrees/walks\n").unwrap();
                },
                "another store",
            ),
            (
                |dir| {
                    let record = dir.join("keeps/.git/worktrees/walks/gitdir");
                    std::fs::write(record, dir.join("there/.git").to_str().unwrap()).unwrap();
                },
                "for it",
            ),
            #[cfg(unix)]
            (
                |dir| {
                    std::fs::rename(dir.join("walks"), dir.join("there")).unwrap();
                    std::os::unix::fs::symlink("there", dir.join("walks")).unwrap();
                },
                "link",
            ),
        ];
        for (deed, says) in deeds {
            let (_dir, weave) = made();
            deed(&weave.dir);
            let why = why_not(&weave, &|draft| moves_to(&weave, draft, PLACES[1]));
            assert!(why.contains(says) && why.contains("walks"), "{says}: {why}");
        }
        let (_dir, weave) = made();
        let why = why_not(&weave, &|draft| moves_to(&weave, draft, "walks/in/deeper"));
        assert!(why.contains("lies in"), "{why}");
        // A disk of its own on every unix.
        #[cfg(unix)]
        {
            let why = why_not(&weave, &|draft| moves_to(&weave, draft, "/dev/rwv-walks"));
            assert!(why.contains("another disk"), "{why}");
        }
        let why = why_not(&weave, &|draft| {
            let [clone, to] = ["keeps", "there"].map(|name| at(&weave, name));
            draft.moves_checkout(clone, weave.store("keeps"), to);
        });
        assert!(why.contains("a clone stands there"), "{why}");
        let store = || weave.store("keeps");
        let with_its_clone: &dyn Fn(&mut Draft<CommitId>) =
            &|draft| draft.moves_clone(at(&weave, "keeps"), at(&weave, "there"));
        let with_its_files: &dyn Fn(&mut Draft<CommitId>) =
            &|draft| draft.has_files(at(&weave, "walks"), store(), WriteBit::ReadOnly);
        for beside in [with_its_clone, with_its_files] {
            let why = why_not(&weave, &|draft| {
                moves_to(&weave, draft, PLACES[1]);
                beside(draft);
            });
            assert!(why.contains("in one go"), "{why}");
        }
    }
}
