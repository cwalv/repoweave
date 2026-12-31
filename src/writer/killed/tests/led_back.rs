//! A branch that goes back from the middle of what git was to do with it.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::plan::back::Back;
    use crate::writer::stopped::tests::{Op, Stopped};

    fn all() -> impl Iterator<Item = (Op, bool, String)> {
        let each = Op::ALL.into_iter();
        let each = each.flat_map(|op| [false, true].map(|is_linked| (op, is_linked)));
        each.map(|(op, is_linked)| (op, is_linked, format!("{LED_BACK}{op:?} {is_linked}")))
    }

    fn of(weave: &Weave, named: &str) -> (Op, Stopped) {
        let (op, is_linked, _) = all().find(|(.., name)| name == named).unwrap();
        (op, Stopped::of(weave, is_linked))
    }

    pub(in super::super) fn plan(weave: &Weave, named: &str) -> Plan {
        let (op, stage) = of(weave, named);
        let (plan, back) = stage.led_back(weave, op);
        assert_eq!(back, Back::Whole);
        plan
    }

    /// Commands that write in it, which sweeps what a killed run laid there. Where git
    /// is stopped there, only the one that leads back can.
    pub(in super::super) fn goes_and_comes(weave: &Weave, named: &str) -> Result<(), NotWritten> {
        let (op, stage) = of(weave, named);
        if stage.stop(weave).is_some() {
            let plan = plan(weave, named);
            weave.writer().write(&plan, &weave.typed("other")).this?;
        }
        stage.goes_and_comes(weave, op)
    }

    pub(in super::super) fn is_at(weave: &Weave, named: &str, side: &Side, at: &str) {
        let (op, stage) = of(weave, named);
        match side {
            Side::From => assert!(stage.stop(weave).is_some(), "{at}"),
            _ => stage.is_as_before_the_start(weave, op, at),
        }
    }

    fn each(test: impl Fn(&Weave, &str)) {
        for (op, is_linked, name) in all() {
            storages(|template| {
                let stage = Stopped::of(template, is_linked);
                stage.set(op);
                stage.half_answered(op);
                test(template, &name);
            });
        }
    }

    #[test]
    fn a_branch_led_back_from_a_stop_and_killed_anywhere_ends_where_it_was() {
        each(|template, name| {
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, name, dies);
                assert!(stopped > 20, "{name}: {stopped} effects");
            }
        });
    }

    #[test]
    fn a_way_back_that_a_person_stops_and_that_is_killed_leaves_the_stop_as_it_was() {
        for (op, is_linked, name) in all() {
            in_files(|template| {
                let stage = Stopped::of(template, is_linked);
                stage.set(op);
                stage.half_answered(op);
                stopped_everywhere(template, &name);
            });
        }
    }

    /// Of git's state alone, which goes after all else.
    #[test]
    fn what_git_had_stopped_goes_last_and_is_gone_after_a_kill_among_it() {
        for (op, is_linked, name) in all() {
            in_files(|template| {
                let stage = Stopped::of(template, is_linked);
                stage.set(op);
                stage.half_answered(op);
                let led = |case: &Case| {
                    let (_, stage) = of(&case.weave, &name);
                    let sides = case.sides();
                    sides.iter().all(|side| *side == Side::To) && stage.stop(&case.weave).is_some()
                };
                let (_dir, case) = killed_where(template, &name, Dies::Rwv, led);
                let writer = case.the_next_commands(&name);
                case.weave.next(&writer).this.unwrap();
                case.all_are(&Side::To, &name);
            });
        }
    }
}
