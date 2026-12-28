//! A kill at a few chosen effects for each kind of change, which is what runs
//! with the unit tests; the other tests of this module kill at every effect.

#[cfg(test)]
mod tests {
    use super::super::*;

    /// Early, in the middle and late in a run of one kind of change; a run with
    /// fewer effects gets through, and is held to its end instead.
    const EFFECTS: [usize; 3] = [2, 6, 12];

    fn killed_at_a_few(template: &Weave, plan: &str) {
        for n in EFFECTS {
            killed_once(template, plan, Dies::Rwv, n);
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
    fn a_clone_killed_at_a_few_effects_ends_on_one_side() {
        of_the_kind(Kind::Clone);
    }

    #[test]
    fn write_bits_killed_at_a_few_effects_end_on_one_side() {
        // The 18th is between the file that was taken and its copy.
        in_files(|template| {
            for n in [2, 18, 24] {
                assert!(killed_once(template, &name_of(&[Kind::Bits]), Dies::Rwv, n));
            }
        });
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
            for n in EFFECTS {
                killed_making(template, &before, n);
            }
        });
    }

    #[test]
    fn what_a_kill_at_a_few_effects_leaves_undone_is_named() {
        let (_dir, template) = afterwards::tests::with_remotes(&[]);
        let plan = name_of(&[ActKind::Tool]);
        for n in EFFECTS {
            afterwards::tests::named_after_a_kill_at(&template, &plan, n);
        }
    }
}
