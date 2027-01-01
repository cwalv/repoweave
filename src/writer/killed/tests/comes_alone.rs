//! A clone that comes to a weave without a store: no other could keep the entry, and
//! so its own file says that the run has ended.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::whose::change::{CheckoutAt, EntryAt, RootAt};
    use crate::writer::on_disk::sample::{copy, text};

    const WAITS: &str = "brought/new";

    /// Where the folder above it stands, and where that comes too.
    pub(in super::super) const PLACES: [&str; 2] = ["projects/new", "projects/org/new"];

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in super::super) enum Left {
        NoEntry,
        Open,
        Ended,
    }

    pub(in super::super) fn puts(weave: &Weave, place: &str) -> Plan {
        let place = CheckoutAt(weave.dir.join(place));
        weave.plan(|draft| draft.puts_clone(weave.dir.join(WAITS), place.clone()))
    }

    pub(in super::super) fn without_a_store() -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let whole = Weave::make(&dir.path().join("whole"), &[]);
        let weave = Weave {
            dir: dir.path().join("template"),
        };
        std::fs::create_dir_all(weave.dir.join("projects")).unwrap();
        copy(&whole.dir.join(WAITS), &weave.dir.join(WAITS));
        (dir, weave)
    }

    pub(in super::super) fn copied(template: &Weave, dir: &Path) -> Weave {
        copy(&template.dir, dir);
        Weave {
            dir: dir.to_path_buf(),
        }
    }

    fn case_of(template: &Weave, dir: &Path, place: &str, asked: usize) -> Case {
        let plan = format!("{COMES_ALONE}{place}");
        Case {
            asked,
            ..Case::of(template, dir, &plan, Dies::Rwv)
        }
    }

    /// A person's next command, which has nothing to do with the clone.
    fn writes_a_file(weave: &Weave) -> Vec<Ended> {
        let at = FileAt::AtRoot(EntryAt {
            root: RootAt(weave.dir.clone()),
            name: "beside".to_owned(),
        });
        let plan = weave.plan(|draft| draft.writes(at.clone(), text("beside")));
        let typed = Typed {
            kept_in: None,
            ..weave.typed("beside")
        };
        let went = weave.writer().write(&plan, &typed);
        went.this.unwrap().unwrap();
        went.before
    }

    /// A claim of a run that is dead is free, and goes with the next one there.
    fn claim_in(clone: &Path) -> PathBuf {
        clone.join(".git").join(crate::writer::CLAIM)
    }

    fn texts_in(clone: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let claim = claim_in(clone);
        let files = below(clone).into_iter().filter(|file| *file != claim);
        files
            .map(|file| (file.clone(), std::fs::read(file).unwrap()))
            .collect()
    }

    /// What effect `n` left when it killed the run, `None` where that got through.
    /// The next command then has the clone whole at its place or where it was brought.
    /// Where the run had ended a person commits in the clone before that, and it
    /// touches nothing. Where `asked` isn't 0 the run is stopped at that question, so
    /// it goes back, and `n` counts from there.
    pub(in super::super) fn ended_after_a_kill_at(
        template: &Weave,
        place: &str,
        asked: usize,
        n: usize,
    ) -> Option<Left> {
        let dir = crate::tempdir().unwrap();
        let case = case_of(template, dir.path(), place, asked);
        let deed = match asked {
            0 => Deed::Write,
            _ => Deed::Stopped,
        };
        if !case.killed(deed, n) {
            return None;
        }
        let at = format!("{place}, stopped at question {asked}, effect {n}");
        let weave = &case.weave;
        let open = weave.writer().entries().open().unwrap().entries;
        let left = match open.first().map(|entry| entry.ended.is_some()) {
            None => Left::NoEntry,
            Some(false) => Left::Open,
            Some(true) => Left::Ended,
        };
        let [place, waits] = [place, WAITS].map(|at| weave.dir.join(at));
        let stands = || match [&place, &waits].map(|at| at.exists()) {
            [true, false] => (Way::On, &place),
            [false, true] => (Way::Back, &waits),
            both => panic!("{at}: {both:?}"),
        };
        let theirs = (left == Left::Ended).then(|| {
            let clone = stands().1;
            std::fs::write(clone.join("mine"), "a person's").unwrap();
            git(clone, &["add", "mine"]);
            git(clone, &["commit", "-q", "-m", "a person's"]);
            texts_in(clone)
        });

        let ended = writes_a_file(weave);

        let (way, clone) = stands();
        assert_eq!(ended.len(), usize::from(left != Left::NoEntry), "{at}");
        for ended in ended {
            assert_eq!((ended.way, ended.kept), (way, Ok(None)), "{at}");
            assert_eq!(ended.still_aside, Vec::<PathBuf>::new(), "{at}");
        }
        if let Some(theirs) = theirs {
            assert!(texts_in(clone) == theirs, "{at}");
        }
        assert_eq!(git(clone, &["fsck", "--strict"]), "", "{at}");
        assert_eq!(git(clone, &["status", "--porcelain"]), "", "{at}");
        assert_eq!(git(clone, &["for-each-ref", "refs/rwv"]), "", "{at}");
        let ignored = std::fs::read_to_string(clone.join("ignored"));
        assert_eq!(ignored.unwrap(), WAITS, "{at}");
        let org = weave.dir.join("projects/org");
        assert_eq!(
            org.exists(),
            place.parent() == Some(&*org) && way == Way::On,
            "{at}"
        );
        let mut lies = weave.left_by_rwv();
        lies.retain(|file| left != Left::NoEntry || *file != claim_in(&waits));
        assert_eq!(lies, Vec::<PathBuf>::new(), "{at}");
        Some(left)
    }

    /// How many kills left no entry, an open one and one that had ended.
    fn killed_at_every_effect(template: &Weave, place: &str, asked: usize) -> [usize; 3] {
        let seen = [(); 3].map(|()| AtomicUsize::new(0));
        until_through(|n| {
            let left = ended_after_a_kill_at(template, place, asked, n);
            if let Some(left) = left {
                seen[left as usize].fetch_add(1, Ordering::SeqCst);
            }
            left.is_some()
        });
        seen.map(AtomicUsize::into_inner)
    }

    #[test]
    fn it_comes_whole_or_not_at_all_whenever_its_run_is_killed() {
        let (_dir, template) = without_a_store();
        for place in PLACES {
            let seen = killed_at_every_effect(&template, place, 0);
            assert!(seen.iter().all(|seen| *seen > 1), "{place}: {seen:?}");
        }
    }

    #[test]
    fn it_goes_back_whole_whenever_its_run_is_killed_after_a_stop() {
        let (_dir, template) = without_a_store();
        for place in PLACES {
            let mut most = [0; 3];
            for asked in 1.. {
                assert!(
                    asked < 50,
                    "{place}: no run that is asked so often gets through"
                );
                let dir = crate::tempdir().unwrap();
                let case = case_of(&template, dir.path(), place, asked);
                assert!(!case.killed(Deed::Stopped, usize::MAX));
                if std::fs::read_to_string(dir.path().join(SO)).unwrap() == "true" {
                    break;
                }
                let seen = killed_at_every_effect(&template, place, asked);
                most = std::array::from_fn(|n| most[n].max(seen[n]));
            }
            assert!(most.iter().all(|seen| *seen > 0), "{place}: {most:?}");
        }
    }
}
