//! A command of two steps, killed at every effect of both and between them, and
//! the next command after it.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;

    pub(in super::super) const AGAIN: &str = "type all of it again";

    /// The effects of several runs of one process, numbered on.
    pub(in super::super) struct Across<'w> {
        of: &'w dyn Watch,
        made: Cell<usize>,
    }

    impl<'w> Across<'w> {
        pub(in super::super) fn of(of: &'w dyn Watch) -> Self {
            let made = Cell::new(0);
            Self { of, made }
        }
    }

    impl SeesEach for Across<'_> {
        fn before(&self, _: usize, what: &str, git: &[u32]) {
            self.made.set(self.made.get() + 1);
            self.of.before(self.made.get(), what, git);
        }

        fn after(&self, _: usize) {
            self.of.after(self.made.get());
        }
    }

    const FIRST: [Kind; 3] = [Kind::File, Kind::Clone, Kind::Linked];

    fn first(weave: &Weave) -> Plan {
        weave.plan(|draft| {
            draft.goes_on(AGAIN);
            weave.sample(&FIRST, draft);
            draft.runs(weave.tool("first"), AGAIN, Vec::new());
        })
    }

    fn rest(weave: &Weave) -> Plan {
        weave.plan_of_all(&[Kind::Ref])
    }

    pub(in super::super) fn first_step(weave: &Weave, watch: &dyn Watch) -> Went {
        let writer = weave.watched(watch);
        writer.write(&first(weave), &weave.typed("write"))
    }

    pub(in super::super) fn both_steps(weave: &Weave, watch: &dyn Watch) -> Went {
        let writer = weave.watched(watch);
        let went = first_step(weave, watch);
        let goes_on = went.goes_on.expect("it can go on");
        let typed = Typed {
            goes_on_from: Some(goes_on.id().to_owned()),
            ..weave.typed("write")
        };
        let mut rest = writer.write(&rest(weave), &typed);
        rest.before.extend(went.before);
        drop(goes_on);
        rest
    }

    pub(in super::super) fn with_nothing_more(weave: &Weave, watch: &dyn Watch) -> Went {
        let writer = weave.watched(watch);
        let mut went = first_step(weave, watch);
        let goes_on = went.goes_on.take().expect("it can go on");
        writer.through(goes_on).unwrap();
        went
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in super::super) enum Came {
        ToNothing,
        ToItsFirst,
        Through,
    }

    pub(in super::super) struct TwoSteps {
        _dir: tempfile::TempDir,
        case: Case,
        rest: Vec<Change>,
    }

    impl TwoSteps {
        pub(in super::super) fn of(template: &Weave) -> Self {
            let dir = crate::tempdir().unwrap();
            let case = Case::of(template, dir.path(), &name_of(&FIRST), Dies::Rwv);
            let rest = rest(&case.weave).changes().to_vec();
            Self {
                _dir: dir,
                case,
                rest,
            }
        }

        pub(in super::super) fn killed(&self, deed: Deed, n: usize) -> bool {
            let killed = self.case.killed(deed, n);
            if killed {
                self.case.wait_for_git();
            }
            killed
        }

        fn side(&self, changes: &[Change], at: &str) -> Side {
            let mut sides = self.case.weave.sides_of(changes);
            let one = sides.pop().unwrap();
            assert!(sides.iter().all(|side| *side == one), "{at}: {sides:?}");
            one
        }

        fn names_the_rest(&self, named: &[String]) -> bool {
            let goes_on = |line: &&String| line.starts_with("go on with the rest of the command: ");
            let lines: Vec<_> = named.iter().filter(goes_on).collect();
            assert!(lines.len() < 2, "{lines:?}");
            assert!(named.iter().all(|line| line.contains(AGAIN)), "{named:?}");
            !lines.is_empty()
        }

        /// What a command that only reads finds owed.
        fn read(&self) -> Vec<String> {
            let writer = self.case.weave.writer();
            let open = writer.open().unwrap().entries;
            let owed = open.iter().flat_map(|entry| writer.owed_by(entry));
            owed.map(|after| after.to_string()).collect()
        }

        /// What the next command brings it to and names, once.
        pub(in super::super) fn ends(&self, at: &str) -> Came {
            let weave = &self.case.weave;
            let ran = weave.ran();
            let read = self.names_the_rest(&self.read());
            let writer = weave.writer();
            let went = weave.next(&writer);
            went.this.unwrap();
            assert_eq!(weave.ran(), ran, "{at}: the next command ran a tool");
            let named = went.before.iter().flat_map(Ended::owed);
            let named: Vec<String> = named.map(ToString::to_string).collect();
            let came = match (self.side(&self.case.changes, at), self.side(&self.rest, at)) {
                (Side::From, Side::From) => Came::ToNothing,
                (Side::To, Side::From) => Came::ToItsFirst,
                (Side::To, Side::To) => Came::Through,
                other => panic!("{at}: {other:?}"),
            };
            let names = self.names_the_rest(&named);
            assert_eq!(names, came == Came::ToItsFirst, "{at}, {came:?}: {named:?}");
            assert!(names || named.is_empty(), "{at}, {came:?}: {named:?}");
            assert!(names || !read, "{at}, {came:?}: a reading command named it");
            if names && ran.is_empty() {
                assert_eq!(named.len(), 2, "{at}: nobody names the tool: {named:?}");
            }
            for ended in &went.before {
                writer.told(ended).unwrap();
            }
            let again = weave.next(&writer);
            again.this.unwrap();
            assert!(again.before.is_empty(), "{at}: {:?}", again.before);
            if came == Came::ToNothing && !weave.left_by_rwv().is_empty() {
                weave.has_a_checkout_for_a_while().unwrap();
            }
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
            came
        }

        fn is_through(&self, at: &str) {
            let weave = &self.case.weave;
            assert_eq!(self.side(&self.case.changes, at), Side::To, "{at}");
            let named = std::fs::read_to_string(self.case.dir.join(NAMED)).unwrap();
            assert_eq!(named, "", "{at}: it named its own first step");
            assert_eq!(weave.ran(), ["first"], "{at}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
        }

        fn both_entries_stand(&self) -> bool {
            self.case.weave.entry_files().len() == 2
        }
    }

    #[test]
    fn two_steps_killed_anywhere_are_not_begun_or_named_or_through() {
        for storage in crate::git::ref_storages() {
            let dir = crate::tempdir().unwrap();
            let template = Weave::make(&dir.path().join("template"), storage);
            let came = std::sync::Mutex::new(Vec::new());
            until_through(|n| {
                let two = TwoSteps::of(&template);
                let at = format!("effect {n}");
                if !two.killed(Deed::TwoSteps, n) {
                    two.is_through(&at);
                    assert_eq!(two.side(&two.rest, &at), Side::To);
                    return false;
                }
                came.lock().unwrap().push(two.ends(&at));
                true
            });
            let came = came.into_inner().unwrap();
            for one in [Came::ToNothing, Came::ToItsFirst, Came::Through] {
                let times = came.iter().filter(|came| **came == one).count();
                assert!(times > 2, "{one:?}: {times} of {came:?}");
            }
        }
    }

    #[test]
    fn a_command_with_nothing_more_to_write_is_through_once_it_says_so() {
        in_files(|template| {
            until_through(|n| {
                let two = TwoSteps::of(template);
                let at = format!("effect {n}");
                if !two.killed(Deed::NothingMore, n) {
                    two.is_through(&at);
                    return false;
                }
                assert_ne!(two.ends(&at), Came::Through, "{at}");
                true
            });
        });
    }

    /// The kills that leave the entries of both steps.
    fn with_both_entries(template: &Weave) -> Vec<usize> {
        let two = TwoSteps::of(template);
        let (made, found) = (Cell::new(0), RefCell::new(Vec::new()));
        let watch = Before(|_: &str| {
            made.set(made.get() + 1);
            if two.both_entries_stand() {
                found.borrow_mut().push(made.get());
            }
        });
        both_steps(&two.case.weave, &watch).this.unwrap();
        let found = found.into_inner();
        assert!(found.len() > 5, "{found:?}");
        found
    }

    #[test]
    fn the_first_step_is_named_where_the_second_goes_back() {
        in_files(|template| {
            let mut went_back = 0;
            for n in with_both_entries(template) {
                let two = TwoSteps::of(template);
                assert!(two.killed(Deed::TwoSteps, n) && two.both_entries_stand());
                let sides = two.case.weave.sides_of(&two.rest);
                if sides.iter().any(|side| *side != Side::From) {
                    break;
                }
                let b = two.case.weave.dir.join("b");
                git(&b, &["update-ref", "refs/heads/back", "refs/x/apart"]);
                let writer = two.case.weave.writer();
                let went = two.case.weave.next(&writer);
                went.this.unwrap();
                let ways: Vec<Way> = went.before.iter().map(|ended| ended.way).collect();
                assert_eq!(ways, [Way::Back, Way::On], "effect {n}");
                assert_eq!(went.before[0].afterwards, []);
                let named = went.before[1].owed().map(ToString::to_string);
                assert!(two.names_the_rest(&named.collect::<Vec<_>>()), "effect {n}");
                let stay = two.case.weave.entry_files().len();
                assert_eq!(stay, 1, "effect {n}: gone before the person was told");
                went_back += 1;
            }
            assert!(went_back > 0);
        });
    }

    #[test]
    fn a_command_killed_as_it_finds_both_steps_leaves_them_to_the_next() {
        in_files(|template| {
            let both = with_both_entries(template);
            for first in [both[0], both[both.len() / 2], both[both.len() - 1]] {
                let kills = until_through(|second| {
                    let two = TwoSteps::of(template);
                    let at = format!("effects {first} and {second}");
                    assert!(two.killed(Deed::TwoSteps, first) && two.both_entries_stand());
                    let killed = two.killed(Deed::Next, second);
                    let came = two.ends(&at);
                    assert_eq!(came, Came::Through, "{at}");
                    killed
                });
                assert!(kills > 5, "{kills}");
            }
        });
    }

    /// The second step writes in two stores and in no file of the weave's own, as the
    /// first did.
    #[test]
    fn a_command_that_needs_only_what_the_first_step_did_comes_upon_the_second_too() {
        in_files(|template| {
            let last = with_both_entries(template).pop().unwrap();
            let two = TwoSteps::of(template);
            assert!(two.killed(Deed::TwoSteps, last) && two.both_entries_stand());
            let needs = crate::writer::entry::Needs {
                weave: true,
                stores: std::collections::BTreeSet::new(),
            };
            let ended = two.case.weave.writer().end_open_in(&needs).unwrap();
            let owed: Vec<_> = ended.iter().flat_map(Ended::owed).collect();
            assert!(owed.is_empty(), "{owed:?}");
            assert_eq!(two.case.weave.left_by_rwv(), Vec::<PathBuf>::new());
        });
    }

    /// Where no file can be locked, a file says who is at work, and a command
    /// knows itself in it.
    #[cfg(feature = "test-pause")]
    #[test]
    fn without_locks_a_command_does_not_name_its_own_first_step() {
        in_files(|template| {
            for deed in [Deed::TwoSteps, Deed::NothingMore] {
                let two = TwoSteps::of(template);
                let mut child = two.case.child(deed, usize::MAX);
                let child = child.env("RWV_TEST_WITHHOLD", "advisory-lock").output();
                assert!(child.unwrap().status.success());
                two.is_through(&format!("{deed:?}"));
            }
        });
    }
}
