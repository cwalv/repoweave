//! A kill at a few chosen effects for each kind of change, which is what runs
//! with the unit tests; the other tests of this module kill at every effect.

#[cfg(test)]
mod tests {
    use super::super::*;

    /// The effects of one run, by name.
    #[derive(Default)]
    struct Names(std::cell::RefCell<Vec<String>>);

    impl SeesEach for Names {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            self.0.borrow_mut().push(what.to_owned());
        }

        fn after(&self, _: usize) {}
    }

    /// The number of the effect that writes the entry, in a run that gets
    /// through.
    fn entry_at(effects: &Names) -> usize {
        let names = effects.0.borrow();
        let entry = names.iter().position(|what| what == "write the entry");
        let entry = entry.unwrap() + 1;
        assert!(entry > 2 && entry + 1 < names.len(), "{names:?}");
        entry
    }

    /// The effect before the one that writes the entry, the one after it and
    /// the last but one.
    fn around_the_entry(effects: &Names) -> [usize; 3] {
        let entry = entry_at(effects);
        [entry - 1, entry + 1, effects.0.borrow().len() - 1]
    }

    fn effects_of(template: &Weave, plan: &str) -> Names {
        let dir = crate::tempdir().unwrap();
        let case = Case::of(template, dir.path(), plan, Dies::Rwv);
        let effects = Names::default();
        let writer = case.weave.watched(&effects);
        let went = writer.write(
            &plan_named(&case.weave, plan),
            &typed_for(&case.weave, plan),
        );
        assert!(went.this.is_ok(), "{plan}: {went:?}");
        effects
    }

    fn run_to_its_end(template: &Weave, plan: &str) -> [usize; 3] {
        around_the_entry(&effects_of(template, plan))
    }

    #[test]
    fn a_file_of_two_names_is_one_in_every_copy_of_a_template_that_was_planned_in() {
        in_files(|template| {
            template.plan_of_all(&[Kind::Bits]);
            let effects = effects_of(template, &name_of(&[Kind::Bits])).0.into_inner();
            let laid = |what: &String| what == "lay a copy of its own aside";
            assert!(effects.iter().any(laid), "{}: {effects:?}", effects.len());
        });
    }

    fn killed_at_a_few(template: &Weave, plan: &str) {
        for n in run_to_its_end(template, plan) {
            assert!(killed_once(template, plan, Dies::Rwv, n), "{plan}: {n}");
        }
    }

    fn of_the_kind(kind: Kind) {
        in_files(|template| killed_at_a_few(template, &name_of(&[kind])));
    }

    #[test]
    fn a_ref_killed_at_a_few_effects_ends_on_one_side() {
        of_the_kind(Kind::Ref);
    }

    #[test]
    fn a_file_killed_at_a_few_effects_ends_on_one_side() {
        of_the_kind(Kind::File);
    }

    #[test]
    fn a_checkout_killed_at_a_few_effects_ends_on_one_side() {
        of_the_kind(Kind::Checkout);
    }

    #[test]
    fn a_config_killed_at_a_few_effects_ends_on_one_side() {
        of_the_kind(Kind::Config);
    }

    #[test]
    fn an_excluded_line_killed_at_a_few_effects_ends_on_one_side() {
        of_the_kind(Kind::Excluded);
    }

    #[test]
    fn a_region_killed_at_a_few_effects_ends_on_one_side() {
        of_the_kind(Kind::Region);
    }

    #[test]
    fn a_folder_at_a_root_killed_at_a_few_effects_ends_on_one_side() {
        of_the_kind(Kind::Folder);
    }

    /// There and back.
    #[test]
    fn a_root_that_goes_killed_at_a_few_effects_ends_on_one_side() {
        in_files(|template| {
            root_goes::tests::make(template);
            killed_at_a_few(template, ROOT_GOES);
            for n in [7, 14, 21] {
                assert!(undone_once(template, ROOT_GOES, Dies::Rwv, n), "{n}");
            }
        });
    }

    #[test]
    fn a_clone_killed_at_a_few_effects_ends_on_one_side() {
        of_the_kind(Kind::Clone);
    }

    #[test]
    fn a_record_of_a_gone_checkout_killed_at_a_few_effects_ends_on_one_side() {
        of_the_kind(Kind::Record);
    }

    #[test]
    fn a_record_with_more_in_it_killed_at_a_few_effects_ends_on_one_side() {
        in_files(|template| {
            records::tests::make_with_more(template);
            killed_at_a_few(template, RECORDS_WITH_MORE);
        });
    }

    #[test]
    fn a_linked_checkout_killed_at_a_few_effects_ends_on_one_side() {
        of_the_kind(Kind::Linked);
    }

    #[test]
    fn a_switch_with_a_persons_files_killed_at_a_few_effects_on_and_back_ends_on_one_side() {
        in_files(|template| {
            beside::tests::make_start(template);
            killed_at_a_few(template, GOES_WITH_THEIRS);
            for n in [7, 14, 21] {
                let is_killed = undone_once(template, GOES_WITH_THEIRS, Dies::Rwv, n);
                assert!(is_killed, "{n}");
            }
        });
    }

    /// By a kill as it's laid too, which is most of the time it takes.
    #[test]
    fn a_root_beside_the_weave_killed_at_a_few_effects_is_whole_or_not_there() {
        in_files(|template| {
            let [before, _, last] = run_to_its_end(template, BESIDE_THE_WEAVE);
            for n in [before / 3, before / 2, before, before + 2, before + 6, last] {
                let is_killed = killed_once(template, BESIDE_THE_WEAVE, Dies::Rwv, n);
                assert!(is_killed, "{n}");
            }
            for n in [2, 7, 12] {
                assert!(undone_once(template, BESIDE_THE_WEAVE, Dies::Rwv, n), "{n}");
            }
        });
    }

    #[test]
    fn a_secret_of_a_run_killed_at_a_few_effects_on_and_back_is_nowhere_else() {
        in_files(|template| {
            kept_out::tests::make(template);
            killed_at_a_few(template, KEPT_OUT);
            for n in [5, 15, 25] {
                assert!(undone_once(template, KEPT_OUT, Dies::Rwv, n), "{n}");
            }
        });
    }

    #[test]
    fn write_bits_killed_at_a_few_effects_end_on_one_side() {
        of_the_kind(Kind::Bits);
    }

    #[test]
    fn submodules_killed_at_a_few_effects_end_on_one_side_untouched() {
        in_files(|template| {
            submodules::tests::with_submodules(template);
            killed_at_a_few(template, SUBMODULES);
        });
    }

    #[test]
    fn a_run_killed_while_it_makes_commits_at_a_few_effects_has_changed_nothing() {
        in_files(|template| {
            let before = stands_before_making(template);
            let dir = crate::tempdir().unwrap();
            let case = Case::of(template, dir.path(), "", Dies::Rwv);
            let effects = Names::default();
            let writer = case.weave.watched(&effects);
            let project = Project::of(&case.weave);
            let went = project.write_with(&writer, &case.weave, &Otherwise::default());
            assert!(went.this.is_ok(), "{went:?}");
            let entry = entry_at(&effects);
            for n in [1, entry / 2, entry - 1] {
                assert!(killed_making(template, &before, n), "{n}");
            }
        });
    }

    /// Before the first's entry, between the two steps, once the second's entry is
    /// out, and once that has ended.
    #[test]
    fn two_steps_killed_at_a_few_effects_are_named_or_through() {
        use goes_on::tests::{both_steps, first_step, Across, Came, TwoSteps};
        in_files(|template| {
            let dir = crate::tempdir().unwrap();
            let weave = template.copied(&dir.path().join("first"));
            let effects = Names::default();
            first_step(&weave, &effects).this.unwrap();
            let between = effects.0.into_inner().len() + 1;
            let weave = template.copied(&dir.path().join("weave"));
            let effects = Names::default();
            both_steps(&weave, &Across::of(&effects)).this.unwrap();
            let names = effects.0.into_inner();
            let last = |what: &str| names.iter().rposition(|one| one == what).unwrap() + 1;
            let entry = names.iter().position(|one| one == "write the entry");
            for (n, came) in [
                (entry.unwrap() + 1, Came::ToNothing),
                (between, Came::ToItsFirst),
                (last("write the entry") + 1, Came::Through),
                (last("say that it's through"), Came::Through),
                (last("say that it's through") + 1, Came::Through),
            ] {
                let two = TwoSteps::of(template);
                assert!(two.killed(Deed::TwoSteps, n), "{n}");
                assert_eq!(two.ends(&format!("effect {n}")), came, "{n}: {names:?}");
            }
        });
    }

    /// Right after its own file says so, and before that file goes.
    #[test]
    fn a_link_changed_since_a_run_of_files_had_ended_stays_with_all_it_wrote() {
        in_files(|template| {
            let names = effects_of(template, &name_of(&[Kind::File])).0.into_inner();
            let last = |what: &str| names.iter().rposition(|one| one == what).unwrap() + 1;
            let says_so = last("write the entry again");
            for (n, has_ended) in [
                (says_so, false),
                (says_so + 1, true),
                (last("remove the entry"), true),
            ] {
                let left = in_no_store::tests::left_alone_after_a_kill_at(template, 0, n);
                assert_eq!(left, Some(has_ended), "{n}: {names:?}");
            }
        });
    }

    #[test]
    fn a_clone_that_comes_to_a_weave_without_a_store_comes_whole_or_not_at_all() {
        use comes_alone::tests::{ended_after_a_kill_at, without_a_store, Left, PLACES};
        let (_dir, template) = without_a_store();
        for place in PLACES {
            let names = effects_of(&template, &format!("{COMES_ALONE}{place}"));
            let names = names.0.into_inner();
            let last = |what: &str| names.iter().rposition(|one| one == what).unwrap() + 1;
            let says_so = last("write the entry again");
            for (n, left) in [
                (last("make a folder aside") + 1, Left::NoEntry),
                (last("move the clone"), Left::Open),
                (last("move the clone") + 1, Left::Open),
                (says_so, Left::Open),
                (says_so + 1, Left::Ended),
                (last("remove the entry"), Left::Ended),
            ] {
                let now = ended_after_a_kill_at(&template, place, 0, n);
                assert_eq!(now, Some(left), "{place}, {n}: {names:?}");
            }
        }
    }

    #[test]
    fn what_a_kill_at_a_few_effects_leaves_undone_is_named() {
        let (_dir, template) = afterwards::tests::with_remotes(&[]);
        let plan = afterwards::tests::tools_after_files();
        for n in run_to_its_end(&template, &plan) {
            afterwards::tests::named_after_a_kill_at(&template, &plan, n);
        }
    }

    /// By every way a person has, for each place in the code that leaves a name empty.
    #[test]
    fn what_a_person_puts_where_a_kill_left_nothing_costs_no_text() {
        use in_the_gap::tests::{texts_lost, Of};
        let lost: Vec<String> = Of::ALL.into_iter().flat_map(texts_lost).collect();
        assert_eq!(lost, Vec::<String>::new());
    }

    /// An edit of a checkout's file is taken by the same code as a file of no commit.
    #[test]
    fn an_entry_that_can_go_neither_way_says_where_the_text_it_took_lies() {
        use in_the_gap::tests::{says_where_it_lies_while_the_entry_stands as says, Of};
        [Of::Region, Of::LineThatComes, Of::FileGitHasNot]
            .into_iter()
            .for_each(says);
    }
}
