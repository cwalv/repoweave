//! A run that changes nothing in a store: its entry's own file says that it has
//! ended, before anything it took aside goes and before that file does.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::writer::entry::Needs;

    fn ended_by_its_own_word(case: &Case) -> Option<Way> {
        let open = case.weave.writer().entries().open().unwrap().entries;
        open.first()?.ended.as_ref().map(|how| how.way)
    }

    /// Whether the run had ended as effect `n` of it killed it, `None` where it got
    /// through. Then a person has a link lead elsewhere, and the next command removes
    /// the entry and touches nothing. Where `asked` isn't 0 the run is stopped at that
    /// question, so it goes back, and `n` counts from there.
    pub(in super::super) fn left_alone_after_a_kill_at(
        template: &Weave,
        asked: usize,
        n: usize,
    ) -> Option<bool> {
        let dir = crate::tempdir().unwrap();
        let mut case = Case::new(template, dir.path(), &[Kind::File], Dies::Rwv);
        case.asked = asked;
        let (deed, way) = match asked {
            0 => (Deed::Write, Way::On),
            _ => (Deed::Stopped, Way::Back),
        };
        if !case.killed(deed, n) {
            return None;
        }
        let Some(ended) = ended_by_its_own_word(&case) else {
            return Some(false);
        };
        let at = format!("stopped at question {asked}, effect {n}");
        assert_eq!(ended, way, "{at}");
        let link = case.weave.note("link");
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("theirs", &link).unwrap();
        let stood = case.sides();
        let theirs = |side: &&Side| matches!(side, Side::Neither(Some(_)));
        assert_eq!(stood.iter().filter(theirs).count(), 1, "{at}: {stood:?}");

        let needs = Needs {
            weave: true,
            stores: std::collections::BTreeSet::new(),
        };
        let ended = case.weave.writer().end_open_in(&needs).unwrap();

        let [ended] = &ended[..] else {
            panic!("{at}: {ended:?}");
        };
        assert_eq!((ended.way, &ended.kept), (way, &Ok(None)), "{at}");
        assert_eq!(ended.still_aside, Vec::<PathBuf>::new(), "{at}");
        assert_eq!(case.sides(), stood, "{at}");
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            Path::new("theirs"),
            "{at}"
        );
        assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
        let kept = case.weave.writer().ended(&case.weave.store("a")).unwrap();
        assert!(kept.is_empty(), "{at}: {kept:?}");
        Some(true)
    }

    fn killed_after_it_had_ended(template: &Weave, asked: usize) -> usize {
        let had_ended = AtomicUsize::new(0);
        until_through(|n| {
            let left = left_alone_after_a_kill_at(template, asked, n);
            had_ended.fetch_add(usize::from(left == Some(true)), Ordering::SeqCst);
            left.is_some()
        });
        had_ended.into_inner()
    }

    #[test]
    fn a_link_changed_since_a_run_of_files_had_ended_stays_whenever_it_was_killed() {
        in_files(|template| {
            let on = killed_after_it_had_ended(template, 0);
            assert!(on > 5, "{on}");
        });
    }

    #[test]
    fn a_link_changed_since_a_run_of_files_had_gone_back_stays_whenever_it_was_killed() {
        in_files(|template| {
            let mut most = 0;
            for asked in 1.. {
                let dir = crate::tempdir().unwrap();
                let mut case = Case::new(template, dir.path(), &[Kind::File], Dies::Rwv);
                case.asked = asked;
                assert!(!case.killed(Deed::Stopped, usize::MAX));
                if std::fs::read_to_string(dir.path().join(SO)).unwrap() == "true" {
                    break;
                }
                most = most.max(killed_after_it_had_ended(template, asked));
            }
            assert!(most > 5, "{most}");
        });
    }
}
