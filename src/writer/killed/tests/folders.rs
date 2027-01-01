//! Files outside commits whose folder isn't there, and one that leaves its folder
//! empty: a folder goes only where nobody else made it or has anything in it.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::plan::Content;
    use crate::whose::change::{EntryAt, PathAt, RootAt};
    use crate::writer::on_disk::sample::text;

    fn make(weave: &Weave) {
        for folder in ["empty", "kept", "left/alone"] {
            std::fs::create_dir_all(weave.note(folder)).unwrap();
        }
        for file in ["kept/goes", "kept/stays"] {
            std::fs::write(weave.note(file), "was here").unwrap();
        }
        std::os::unix::fs::symlink("../../changes", weave.note("left/alone/link")).unwrap();
        weave.has_git_track_the_notes();
    }

    fn made() -> (tempfile::TempDir, Weave) {
        let (dir, weave) = crate::writer::on_disk::sample::made();
        make(&weave);
        (dir, weave)
    }

    pub(in super::super) fn writes(weave: &Weave, draft: &mut Draft<CommitId>) {
        let at_root = FileAt::AtRoot(EntryAt {
            root: RootAt(weave.dir.join("notes")),
            name: "deep/er/two".to_owned(),
        });
        draft.writes(weave.file("deep/one"), text("one"));
        draft.writes(at_root, Some(Content::Link("../one".into())));
        draft.writes(weave.file("empty/it"), text("it"));
        draft.writes(weave.file("left/alone/link"), None);
        draft.writes(weave.file("kept/goes"), None);
        draft.moves(weave.branch("b", "back"), Some(weave.commit("b", "one")));
    }

    fn is_empty(folder: &Path) -> bool {
        std::fs::read_dir(folder).is_ok_and(|mut all| all.next().is_none())
    }

    pub(in super::super) fn are_at(weave: &Weave, side: &Side, at: &str) {
        let is_from = *side == Side::From;
        assert_eq!(weave.note("deep").exists(), !is_from, "{at}");
        assert_eq!(is_empty(&weave.note("empty")), is_from, "{at}");
        assert_eq!(weave.note("left").exists(), is_from, "{at}");
        assert!(weave.note("kept/stays").exists(), "{at}");
    }

    fn undo(weave: &Weave, at: &str) {
        let writer = weave.writer();
        let kept = writer.finished(&weave.store("a")).unwrap();
        let mut kept = kept.iter().flatten();
        let undo = kept.find(|entry| entry.verb() == "write").unwrap();
        let undo = writer.taking_back(undo).unwrap().unwrap();
        let went = writer.write(&undo, &weave.typed("undo")).this;
        assert!(went.is_ok(), "{at}: {went:?}");
    }

    #[test]
    fn folders_come_and_go_with_their_files_and_one_that_stood_empty_stays() {
        let (_dir, weave) = made();
        let plan = weave.plan(|draft| writes(&weave, draft));
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        went.unwrap();
        are_at(&weave, &Side::To, "written");
        let two = std::fs::read_to_string(weave.note("deep/er/two"));
        assert_eq!(two.unwrap(), "one");
        undo(&weave, "undone");
        are_at(&weave, &Side::From, "undone");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn folders_killed_anywhere_on_and_back_come_and_go_with_their_files() {
        in_files(|template| {
            make(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, FOLDERS, dies);
                assert!(stopped > 20, "{stopped} effects");
                undone_everywhere(template, FOLDERS, dies);
            }
        });
    }

    #[test]
    fn a_record_with_a_stop_or_a_store_in_it_killed_anywhere_goes_whole_or_stays_so() {
        in_files(|template| {
            records::tests::make_with_more(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, RECORDS_WITH_MORE, dies);
                assert!(stopped > 15, "{stopped} effects");
            }
        });
    }

    #[test]
    fn a_root_killed_anywhere_goes_with_all_in_it_and_comes_back() {
        in_files(|template| {
            root_goes::tests::make(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, ROOT_GOES, dies);
                assert!(stopped > 30, "{stopped} effects");
                undone_everywhere(template, ROOT_GOES, dies);
            }
        });
    }

    #[test]
    fn a_root_whose_plan_says_so_comes_back_wherever_it_was_killed_until_it_is_through() {
        in_files(|template| {
            root_goes::tests::make(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, ROOT_GOES_BACK, dies);
                assert!(stopped > 30, "{stopped} effects");
            }
        });
    }

    /// The folder comes with the checkout's own file too, and all lies in one
    /// folder aside, which somebody may have cleaned away since a kill.
    #[test]
    fn a_file_beside_a_checkouts_own_in_a_new_folder_comes_and_goes_with_them() {
        for is_wiped in [false, true] {
            let (_dir, weave) = made();
            let member = weave.member();
            let beside = PathAt {
                checkout: member.clone(),
                path: "made/beside".into(),
            };
            // Else no entry would have its text to lay it again from.
            std::fs::create_dir(member.0.join("made")).unwrap();
            std::fs::write(member.0.join("made/beside"), "").unwrap();
            git(&member.0, &["add", "made/beside"]);
            std::fs::remove_dir_all(member.0.join("made")).unwrap();
            let plan = weave.plan(|draft| {
                weave.sample(&[Kind::Checkout], draft);
                draft.writes(FileAt::InCheckout(beside.clone()), text("beside"));
            });
            if is_wiped {
                let watch = Before(|what: &str| {
                    if what == "take what stands aside" {
                        std::panic::resume_unwind(Box::new("cut short"));
                    }
                });
                let writer = weave.watched(&watch);
                let write = || writer.write(&plan, &weave.typed("write"));
                let write = std::panic::AssertUnwindSafe(write);
                assert!(std::panic::catch_unwind(write).is_err());
                while !weave.left_by_git().is_empty() {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                let mut asides = weave.asides();
                asides.retain(|aside| aside.parent() == Some(&member.0));
                std::fs::remove_dir_all(asides.remove(0)).unwrap();
                assert_eq!(weave.end_open().unwrap()[0].way, Way::On);
            } else {
                let went = weave.writer().write(&plan, &weave.typed("write")).this;
                went.unwrap();
            }
            let sides = weave.sides_of(plan.changes());
            assert_eq!(sides, [Side::To, Side::To], "wiped: {is_wiped}");
            undo(&weave, "undone");
            let sides = weave.sides_of(plan.changes());
            assert_eq!(sides, [Side::From, Side::From], "wiped: {is_wiped}");
            assert!(!member.0.join("made").exists());
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    /// Do `deed` in a new weave before the effect `moment` of a run, which is
    /// stopped there or goes on and is undone. `None` once it has no such effect.
    fn at_a_moment(
        template: &Weave,
        moment: usize,
        stops: bool,
        deed: impl Fn(&Weave),
    ) -> Option<(tempfile::TempDir, Weave)> {
        let dir = crate::tempdir().unwrap();
        let weave = template.copied(&dir.path().join("weave"));
        let plan = weave.plan(|draft| writes(&weave, draft));
        let effects = Cell::new(0);
        let watch = Before(|_: &str| {
            if effects.replace(effects.get() + 1) == moment {
                deed(&weave);
            }
        });
        let stopped = || stops && effects.get() > moment;
        let writer = Writer {
            stopped: &stopped,
            ..weave.watched(&watch)
        };
        let went = writer.write(&plan, &weave.typed("write")).this;
        if effects.get() <= moment {
            return None;
        }
        if went.is_ok() {
            undo(&weave, &format!("before effect {moment}"));
        }
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{moment}");
        Some((dir, weave))
    }

    #[test]
    fn a_folder_a_person_made_at_any_moment_stays_and_only_that() {
        let (_dir, template) = made();
        for stops in [false, true] {
            let mut made = 0;
            for moment in 0.. {
                let is_theirs = Cell::new(false);
                let deed = |weave: &Weave| {
                    is_theirs.set(std::fs::create_dir(weave.note("deep")).is_ok());
                };
                let Some((_dir, weave)) = at_a_moment(&template, moment, stops, deed) else {
                    break;
                };
                made += usize::from(is_theirs.get());
                let deep = weave.note("deep");
                let at = format!("before effect {moment}, stops: {stops}");
                assert_eq!(deep.exists(), is_theirs.get(), "{at}");
                assert!(!deep.exists() || is_empty(&deep), "{at}");
            }
            assert!(made > 5, "{made}");
        }
    }

    #[test]
    fn what_a_person_put_in_a_folder_that_came_stays_with_the_folder() {
        let (_dir, template) = made();
        for stops in [false, true] {
            let mut put = 0;
            for moment in 0.. {
                let is_put = Cell::new(false);
                let deed = |weave: &Weave| {
                    is_put.set(std::fs::write(weave.note("deep/theirs"), "theirs").is_ok());
                };
                let Some((_dir, weave)) = at_a_moment(&template, moment, stops, deed) else {
                    break;
                };
                put += usize::from(is_put.get());
                let theirs = weave.note("deep/theirs").exists();
                assert_eq!(theirs, is_put.get(), "before effect {moment}");
                assert_eq!(weave.note("deep").exists(), theirs, "{moment}");
            }
            assert!(put > 0);
        }
    }

    #[test]
    fn a_folder_a_person_made_since_a_kill_stays_and_only_that() {
        in_files(|template| {
            make(template);
            for closed in [false, true] {
                let theirs = AtomicUsize::new(0);
                until_through(|n| {
                    let dir = crate::tempdir().unwrap();
                    let case = Case::of(template, dir.path(), FOLDERS, Dies::Rwv);
                    if !case.killed(Deed::Write, n) {
                        return false;
                    }
                    case.wait_for_git();
                    let weave = &case.weave;
                    let deep = weave.note("deep");
                    let is_theirs = std::fs::create_dir(&deep).is_ok();
                    theirs.fetch_add(usize::from(is_theirs), Ordering::SeqCst);
                    if closed {
                        at_the_other_store(&case);
                    }
                    let at = format!("effect {n}, closed: {closed}");
                    case.the_next_command_ends_it(&at);
                    let went_on = weave.note("deep/one").exists();
                    if went_on && !closed {
                        undo(weave, &at);
                    }
                    if !(went_on && closed) {
                        assert_eq!(deep.exists(), is_theirs, "{at}");
                        assert!(!is_theirs || is_empty(&deep), "{at}");
                    }
                    true
                });
                assert!(theirs.into_inner() > 5);
            }
        });
    }

    #[test]
    fn nothing_is_written_through_a_link_or_into_a_repository_above() {
        let (dir, weave) = made();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("it"), "theirs").unwrap();
        std::os::unix::fs::symlink(&outside, weave.note("led")).unwrap();
        git(&weave.dir, &["init", "-q", "notes/own"]);
        for (path, said) in [
            ("led/it", "is no folder"),
            ("led/new/it", "is no folder"),
            ("own/it", "is a repository"),
        ] {
            let planned = planned::<CommitId>(&weave.writer().snapshot(), &|_, mut draft| {
                draft.writes(weave.file(path), text("ours"));
                Ok(Planned::Plan(draft))
            });
            let why = format!("{:?}", planned.unwrap_err());
            assert!(why.contains(said), "{path}: {why}");
        }

        for moment in 0.. {
            let outside = dir.path().join(format!("outside-{moment}"));
            std::fs::create_dir(&outside).unwrap();
            let deed = |weave: &Weave| {
                let _ = std::os::unix::fs::symlink(&outside, weave.note("deep"));
            };
            let is_through = at_a_moment(&weave, moment, false, deed).is_none();
            assert!(is_empty(&outside), "before effect {moment}");
            if is_through {
                break;
            }
        }
    }
}
