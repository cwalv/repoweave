//! A clone that a plan takes away lies aside, whole, until its entry has ended,
//! and from then on somebody's work in it still keeps it.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::whose::change::{CheckoutAt, EntryAt, RootAt};
    use crate::writer::ByWord;

    pub(in super::super) fn moves(weave: &Weave) -> Plan {
        let [from, to] = places(weave).map(CheckoutAt);
        let [stands, goes] = ["walks", "new/walks"].map(|name| CheckoutAt(weave.dir.join(name)));
        weave.plan(|draft| {
            draft.moves_clone(from.clone(), to.clone());
            draft.moves_checkout(stands.clone(), weave.store("keeps"), goes.clone());
        })
    }

    fn places(weave: &Weave) -> [PathBuf; 2] {
        ["moves", "new/owner/moves"].map(|name| weave.dir.join(name))
    }

    /// Only its record leads to what is ready to commit in a checkout.
    #[test]
    fn a_prune_after_a_kill_takes_nothing_of_a_checkout_that_moves_or_whose_clone_does() {
        in_files(|template| {
            let ready_in = |weave: &Weave, checkouts: [&str; 3]| {
                checkouts.map(|name| git(&weave.dir.join(name), &["status", "--porcelain"]))
            };
            let stood = ["moves/in/side", "out", "rel"];
            for name in stood {
                let at = template.dir.join(name);
                std::fs::write(at.join("ready"), "only here").unwrap();
                git(&at, &["add", "ready"]);
            }
            template.lock_what_this_git_cannot_find();
            let stopped = until_through(|n| {
                let dir = crate::tempdir().unwrap();
                let case = Case::of(template, dir.path(), MOVES, Dies::Rwv);
                if !case.killed(Deed::Write, n) {
                    return false;
                }
                let (at, weave) = (format!("effect {n}"), &case.weave);
                let prune = || {
                    let places = places(weave);
                    let clone = places.iter().find(|at| at.join(".git").exists());
                    let clone = clone.unwrap().clone();
                    for of in [&clone, &weave.dir.join("keeps")] {
                        git(of, &["worktree", "prune", "--expire=now"]);
                    }
                    clone
                };
                case.wait_for_git();
                prune();
                let to_end_at = case.is_to_end_at(Side::To);
                case.the_next_command_ends_it(&at);
                case.ended_at(to_end_at, &at);
                let side = prune().join("in/side");
                let now = [side.to_str().unwrap(), "out", "rel"];
                assert_eq!(ready_in(weave, now), ["A  ready"; 3], "{at}");
                true
            });
            assert!(stopped > 15, "{stopped} effects");
        });
    }

    fn kinds() -> String {
        name_of(&[Kind::Ref, Kind::Clone])
    }

    fn lies_at(weave: &Weave) -> PathBuf {
        let mut lie = weave.asides().into_iter().map(|at| at.join("old/goes"));
        lie.find(|at| at.exists()).expect("the clone lies aside")
    }

    /// Do `then` for each kill after which all is written and no store says that
    /// the run has ended.
    fn for_each_kill_before_its_end(template: &Weave, then: impl Fn(&Case, &str)) {
        let mut tried = 0;
        for stop in 1.. {
            let (_dir, case) = killed_at(template, &kinds(), Dies::Rwv, stop);
            if kept_and_not_removed(&case, Way::On) {
                break;
            }
            if case.sides().iter().all(|side| *side == Side::To) {
                then(&case, &format!("effect {stop}"));
                tried += 1;
            }
        }
        assert!(tried > 2, "{tried}");
    }

    fn just_ended(template: &Weave) -> (tempfile::TempDir, Case) {
        killed_where(template, &kinds(), Dies::Rwv, |case| {
            kept_and_not_removed(case, Way::On)
        })
    }

    /// A run that lays something in the folder the clone was taken from.
    fn writes_beside(weave: &Weave) -> Ended {
        let at = FileAt::AtRoot(EntryAt {
            root: RootAt(weave.dir.clone()),
            name: "beside".to_owned(),
        });
        let text = crate::writer::on_disk::sample::text("beside");
        let plan = weave.plan(|draft| draft.writes(at.clone(), text.clone()));
        let went = weave.writer().write(&plan, &weave.typed("beside"));
        went.this.unwrap().unwrap()
    }

    fn stays_whole(weave: &Weave, lies: &Path, at: &str) {
        let before = below(lies);
        assert_eq!(writes_beside(weave).still_aside, [lies], "{at}");
        assert_eq!(below(lies), before, "{at}");
        assert_eq!(git(lies, &["log", "--format=%s"]), "goes", "{at}");
        assert_eq!(git(lies, &["status", "--porcelain"]), "", "{at}");
    }

    #[test]
    fn a_clone_whose_place_somebody_took_is_told_with_where_it_lies_and_stays_there() {
        in_files(|template| {
            for_each_kill_before_its_end(template, |case, at| {
                let weave = &case.weave;
                let a = weave.dir.join("a");
                git(&a, &["update-ref", "refs/heads/goes", "refs/x/one"]);
                std::fs::create_dir(weave.dir.join("goes")).unwrap();
                let lies = lies_at(weave);
                let ended = weave.next(&weave.writer()).before.remove(0);
                assert_eq!(ended.way, Way::Back, "{at}");
                assert_eq!(ended.still_aside, std::slice::from_ref(&lies), "{at}");
                let why = left(&ended);
                let named = |why: &String| why.contains(lies.to_str().unwrap());
                assert!(why.iter().any(named), "{at}: {why:?}");
                stays_whole(weave, &lies, at);
            });
        });
    }

    #[test]
    fn a_clone_that_was_taken_when_a_person_ends_the_entry_is_named_and_stays() {
        in_files(|template| {
            for_each_kill_before_its_end(template, |case, at| {
                let weave = &case.weave;
                let branch = weave.store("b").0.join("refs/heads/back");
                let stood = std::fs::read(&branch).unwrap();
                std::fs::write(&branch, "nonsense").unwrap();
                let lies = lies_at(weave);
                let ended = weave.writer().end_by_word(&case.entry_of_it()).unwrap();
                let ByWord::Stays(ended) = ended else {
                    panic!("{at}: {ended:?}");
                };
                assert_eq!(ended.still_aside, std::slice::from_ref(&lies), "{at}");
                let was = format!("{} is what stood at", lies.display());
                assert!(ended.to_string().contains(&was), "{at}: {ended}");
                std::fs::write(&branch, stood).unwrap();
                stays_whole(weave, &lies, at);
            });
        });
    }

    #[test]
    fn a_clone_somebody_worked_in_since_a_kill_after_the_end_is_named_and_stays() {
        in_files(|template| {
            let (_dir, case) = just_ended(template);
            let weave = &case.weave;
            let lies = lies_at(weave);
            std::fs::write(lies.join("ignored"), "a person's").unwrap();
            let ended = weave.next(&weave.writer()).before.remove(0);
            assert_eq!(ended.way, Way::On);
            assert_eq!(ended.still_aside, std::slice::from_ref(&lies));
            assert_eq!(weave.entry_files(), Vec::<PathBuf>::new());
            stays_whole(weave, &lies, "worked in");
            assert_eq!(std::fs::read(lies.join("ignored")).unwrap(), b"a person's");
        });
    }

    /// What a kill in the middle of the deletion leaves, made by hand.
    #[test]
    fn what_is_left_of_a_clone_or_a_folder_being_deleted_goes_with_its_entry_or_without() {
        in_files(|template| {
            let kinds = name_of(&[Kind::Ref, Kind::Folder, Kind::Clone]);
            for has_entry in [true, false] {
                let ended = |case: &Case| kept_and_not_removed(case, Way::On);
                let (_dir, case) = killed_where(template, &kinds, Dies::Rwv, ended);
                let weave = &case.weave;
                let old = lies_at(weave).parent().unwrap().to_path_buf();
                let going = old.with_file_name("going");
                std::fs::create_dir(&going).unwrap();
                std::fs::rename(old.join("dump"), going.join("dump")).unwrap();
                for (name, file) in [
                    ("goes", "ignored"),
                    ("copied", "in/deep/out"),
                    ("scratch", "in/own/.git/HEAD"),
                ] {
                    std::fs::rename(old.join(name), going.join(name)).unwrap();
                    std::fs::remove_file(going.join(name).join(file)).unwrap();
                }
                let still_aside = match has_entry {
                    true => weave.next(&weave.writer()).before.remove(0).still_aside,
                    false => {
                        std::fs::remove_file(&weave.entry_files()[0]).unwrap();
                        writes_beside(weave).still_aside
                    }
                };
                assert_eq!(still_aside, Vec::<PathBuf>::new(), "{has_entry}");
                assert_eq!(weave.asides(), Vec::<PathBuf>::new(), "{has_entry}");
                assert_eq!(weave.entry_files(), Vec::<PathBuf>::new(), "{has_entry}");
            }
        });
    }
}
