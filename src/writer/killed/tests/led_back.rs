//! A branch that goes back from the middle of what git was to do with it.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::plan::led_back::Back;
    use crate::plan::operation::tests::operation;
    use crate::plan::Planned;
    use crate::writer::stopped::tests::{git_ends, Op, Stopped};

    fn all() -> impl Iterator<Item = (Op, bool, String)> {
        let each = Op::ALL.into_iter();
        let each = each.flat_map(|op| [false, true].map(|is_linked| (op, is_linked)));
        each.map(|(op, is_linked)| (op, is_linked, format!("{LED_BACK}{op:?} {is_linked}")))
    }

    fn of(weave: &Weave, named: &str) -> (Op, Stopped) {
        let (op, is_linked, _) = all().find(|(.., name)| name == named).unwrap();
        (op, Stopped::of(weave, is_linked))
    }

    fn leaves_out(stage: &Stopped) -> bool {
        git_ends(&stage.at.0, &["config", "--get", "core.sparseCheckout"])
    }

    const TWO: &str = "led back two";

    fn both(weave: &Weave) -> [Stopped; 2] {
        [false, true].map(|is_linked| Stopped::of(weave, is_linked))
    }

    pub(in super::super) fn plan(weave: &Weave, named: &str) -> Plan {
        if named == TWO {
            let writer = weave.writer();
            let planned = crate::plan::planned(&writer.snapshot(), &|asking, mut draft| {
                for stage in both(weave) {
                    let keeps = crate::git::kept_texts();
                    let operation = operation(weave, stage.target(Op::Pick));
                    let handed = stage.handed_over(weave);
                    let back = draft.leads_back(asking, keeps, &operation, &handed)?;
                    assert_eq!(back, Back::Whole);
                }
                Ok(Planned::Plan(draft))
            });
            let Ok(Planned::Plan(plan)) = planned else {
                panic!("{planned:?}");
            };
            return plan;
        }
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
            _ => {
                stage.is_as_before_the_start(weave, op, at);
                assert_ne!(stage.at.0.join("goes").exists(), leaves_out(&stage), "{at}");
                let git = |args: &[&str]| git(&stage.at.0, args);
                let kept = git(&["for-each-ref", "--format=%(refname)", "refs/rwv/backup"]);
                let has = |of: &str| git(&["show", &format!("{of}:both")]) == "half";
                assert!(kept.lines().any(has), "{at}: {kept}");
            }
        }
    }

    /// Each in a clone's own checkout or in a linked one, and with refs kept the other
    /// way in the other.
    fn each(test: impl Fn(&Weave, &str)) {
        for (n, op) in Op::ALL.into_iter().enumerate() {
            let m = Cell::new(n);
            storages(|template| {
                let is_linked = m.replace(m.get() + 1) % 2 == 0;
                let stage = Stopped::of(template, is_linked);
                stage.set(op);
                stage.half_answered(op);
                let mut all = all().filter(|(of, linked, _)| (*of, *linked) == (op, is_linked));
                test(template, &all.next().unwrap().2);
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
    fn a_sparse_checkout_led_back_and_killed_anywhere_leaves_out_what_it_did() {
        for (n, (op, is_linked, name)) in all().enumerate() {
            if n % 4 == 0 || n % 4 == 3 {
                in_files(|template| {
                    let stage = Stopped::of(template, is_linked);
                    stage.branches();
                    let set = ["sparse-checkout", "set", "--no-cone"];
                    let rules = ["/*", "!/goes", "!/first"];
                    git(&stage.at.0, &[&set[..], &rules].concat());
                    stage.stops(op);
                    stage.half_answered(op);
                    assert!(leaves_out(&stage));
                    let stopped = killed_everywhere(template, &name, Dies::Rwv);
                    assert!(stopped > 20, "{name}: {stopped} effects");
                });
            }
        }
    }

    #[test]
    fn a_way_back_that_a_person_stops_and_that_is_killed_leaves_the_stop_as_it_was() {
        for (n, (op, is_linked, name)) in all().enumerate() {
            if n % 4 == 0 || n % 4 == 3 {
                in_files(|template| {
                    let stage = Stopped::of(template, is_linked);
                    stage.set(op);
                    stage.half_answered(op);
                    stopped_everywhere(template, &name);
                });
            }
        }
    }

    /// Killed once all is as it's to be but for what git has stopped.
    fn killed_before_the_stop_goes(op: Op, is_linked: bool, name: &str, then: impl Fn(&Case)) {
        in_files(|template| {
            let stage = Stopped::of(template, is_linked);
            stage.set(op);
            stage.half_answered(op);
            let led = |case: &Case| {
                let stage = Stopped::of(&case.weave, is_linked);
                let is_led = |side: &Side| *side == Side::To;
                case.sides().iter().all(is_led) && stage.stop(&case.weave).is_some()
            };
            let (_dir, case) = killed_where(template, name, Dies::Rwv, led);
            then(&case);
        });
    }

    #[test]
    fn what_git_had_stopped_goes_last_and_is_gone_after_a_kill_among_it() {
        for (op, is_linked, name) in all() {
            killed_before_the_stop_goes(op, is_linked, &name, |case| {
                case.weave.next(&case.weave.writer()).this.unwrap();
                case.all_are(&Side::To, &name);
            });
        }
    }

    /// Nothing is to be kept there, and no ref moves.
    #[test]
    fn a_stop_that_a_person_answered_with_what_the_branch_has_stays_gone_after_a_kill() {
        for (op, is_linked, name) in all() {
            if !matches!(op, Op::Merge | Op::Pick) {
                continue;
            }
            in_files(|template| {
                let stage = Stopped::of(template, is_linked);
                stage.set(op);
                git(&stage.at.0, &["read-tree", "--reset", "-u", "HEAD"]);
                assert!(stage.stop(template).is_some(), "{name}");
                let is_gone = |case: &Case| {
                    let stage = Stopped::of(&case.weave, is_linked);
                    stage.stop(&case.weave).is_none() && !case.weave.entry_files().is_empty()
                };
                let (_dir, case) = killed_where(template, &name, Dies::Rwv, is_gone);
                case.weave.next(&case.weave.writer()).this.unwrap();
                assert!(case.weave.entry_files().is_empty(), "{name}");
                let stage = Stopped::of(&case.weave, is_linked);
                stage.goes_and_comes(&case.weave, op).unwrap();
                assert_eq!(stage.commit("own"), stage.commit("first-tip"), "{name}");
            });
        }
    }

    #[test]
    fn what_a_person_begins_after_a_kill_between_two_stops_stays_and_the_run_ends() {
        in_files(|template| {
            for stage in both(template) {
                stage.set(Op::Pick);
                git(&stage.at.0, &["read-tree", "--reset", "-u", "HEAD"]);
            }
            let left = |case: &Case| {
                let stages = both(&case.weave).into_iter();
                stages
                    .filter(|stage| stage.stop(&case.weave).is_some())
                    .collect::<Vec<_>>()
            };
            let (_dir, case) = killed_where(template, TWO, Dies::Rwv, |case| left(case).len() == 1);
            let stage = left(&case).remove(0);
            let at = &stage.at.0;
            let own = git(at, &["rev-parse", "--absolute-git-dir"]);
            let _ = std::fs::remove_file(Path::new(&own).join("index.lock"));
            git(at, &["cherry-pick", "--quit"]);
            assert!(!git_ends(at, &["cherry-pick", "first-tip"]));
            let theirs = stage.stop(&case.weave);
            case.weave.next(&case.weave.writer()).this.unwrap();
            assert_eq!(stage.stop(&case.weave), theirs);
            assert!(case.weave.entry_files().is_empty());
        });
    }

    /// Git's own words are followed, and what the run was to do is done by then.
    #[test]
    fn a_stop_that_a_person_called_off_after_a_kill_is_not_taken_for_the_runs_own_doing() {
        for (op, calls_off) in [
            (Op::Merge, ["merge", "--abort"]),
            (Op::Pick, ["cherry-pick", "--abort"]),
        ] {
            in_files(|template| {
                let name = format!("{LED_BACK}{op:?} false");
                Stopped::of(template, false).set(op);
                let only_entered = |case: &Case| {
                    let stops = Stopped::of(&case.weave, false).stop(&case.weave).is_some();
                    stops && !case.weave.entry_files().is_empty()
                };
                let (_dir, case) = killed_where(template, &name, Dies::Rwv, only_entered);
                let stage = Stopped::of(&case.weave, false);
                let at = &stage.at.0;
                std::fs::remove_file(at.join(".git/index.lock")).unwrap();
                // Git calls nothing off over a file it has to look at anew.
                git(at, &["status"]);
                git(at, &calls_off);

                let went = case.weave.next(&case.weave.writer());

                let ways: Vec<_> = went.before.iter().map(|ended| ended.way).collect();
                assert_eq!(ways, [crate::writer::Way::Back], "{name}: {went:?}");
                assert!(case.weave.entry_files().is_empty(), "{name}");
                assert_eq!(stage.commit("own"), stage.commit("first-tip"), "{name}");
                assert_eq!(git(at, &["status", "--porcelain"]), "", "{name}");
            });
        }
    }

    /// The index is as it was, so only the commit tells the two apart.
    #[test]
    fn an_empty_pick_that_a_person_begins_after_the_kill_stays_stopped() {
        for (op, is_linked, name) in all() {
            killed_before_the_stop_goes(op, is_linked, &name, |case| {
                let stage = Stopped::of(&case.weave, is_linked);
                let at = &stage.at.0;
                // Git tells them to remove it.
                let own = git(at, &["rev-parse", "--absolute-git-dir"]);
                let _ = std::fs::remove_file(Path::new(&own).join("index.lock"));
                git(at, &["cherry-pick", "--quit"]);
                if op == Op::Rebase {
                    git(at, &["rebase", "--quit"]);
                }
                assert!(!git_ends(at, &["cherry-pick", "first-tip"]), "{name}");
                let theirs = stage.stop(&case.weave);
                assert!(theirs.is_some(), "{name}");
                let _ = case.weave.next(&case.weave.writer()).this;
                assert_eq!(stage.stop(&case.weave), theirs, "{name}");
            });
        }
    }
}
