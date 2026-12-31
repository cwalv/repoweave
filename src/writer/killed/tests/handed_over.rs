//! A branch that is noted and then handed to git.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::plan::operation::tests::{aborts, hands_over, open};
    use crate::writer::stopped::tests::{Op, Stopped};

    fn named(op: Op) -> String {
        format!("{HANDED_OVER}{op:?}")
    }

    pub(in super::super) fn plan(weave: &Weave, name: &str) -> Plan {
        let mut all = Op::ALL.into_iter();
        let op = all.find(|op| named(*op) == name).unwrap();
        hands_over(weave, &Stopped::of(weave, true), op)
    }

    /// Either nothing says that there was an operation, or its note leads back.
    #[test]
    fn a_command_killed_as_it_hands_over_leaves_nothing_or_what_leads_back() {
        for op in Op::ALL {
            storages(|template| {
                Stopped::of(template, true).branches();
                let noted = AtomicUsize::new(0);
                let stopped = until_through(|n| {
                    let dir = crate::tempdir().unwrap();
                    let case = Case::of(template, dir.path(), &named(op), Dies::Rwv);
                    if !case.killed(Deed::Write, n) {
                        return false;
                    }
                    case.wait_for_git();
                    let weave = &case.weave;
                    weave.next(&weave.writer()).this.unwrap();
                    let stage = Stopped::of(weave, true);
                    if open(weave).is_some() {
                        noted.fetch_add(1, Ordering::SeqCst);
                        aborts(weave);
                    }
                    let at = format!("{op:?}, effect {n}");
                    assert_eq!(open(weave), None, "{at}");
                    assert_eq!(stage.stop(weave), None, "{at}");
                    let git = |args: &[&str]| git(&stage.at.0, args);
                    assert_eq!(git(&["for-each-ref", "refs/rwv/pre-op"]), "", "{at}");
                    assert_eq!(git(&["status", "--porcelain"]), "", "{at}");
                    let own = git(&["rev-parse", "HEAD", "own"]);
                    let first = stage.commit("first-tip");
                    assert_eq!(own, format!("{first}\n{first}"), "{at}");
                    true
                });
                let noted = noted.into_inner();
                assert!(noted > 2 && stopped > noted + 5, "{noted} of {stopped}");
            });
        }
    }
}
