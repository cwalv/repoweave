//! A clone that a plan takes away lies aside, whole, until its entry has ended,
//! and from then on somebody's work in it still keeps it.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::whose::change::{EntryAt, RootAt};
    use crate::writer::ByWord;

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
    fn what_is_left_of_a_clone_being_deleted_goes_with_its_entry_or_without() {
        in_files(|template| {
            for has_entry in [true, false] {
                let (_dir, case) = just_ended(template);
                let weave = &case.weave;
                let lies = lies_at(weave);
                std::fs::rename(lies.join(".git"), lies.join(crate::writer::disk::NO_STORE))
                    .unwrap();
                std::fs::remove_file(lies.join("ignored")).unwrap();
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
