//! A checkout that goes to another branch or onto none, a clone's own or one that is
//! linked.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::writer::heads::tests::{Stage, Way};

    fn all() -> impl Iterator<Item = (Way, bool, String)> {
        let each = Way::ALL.into_iter();
        let each = each.flat_map(|way| [false, true].map(|is_linked| (way, is_linked)));
        each.map(|(way, is_linked)| (way, is_linked, format!("{SWITCHED}{way:?} {is_linked}")))
    }

    pub(in super::super) fn plan(weave: &Weave, named: &str) -> Plan {
        let named = format!("{SWITCHED}{named}");
        let (way, is_linked, _) = all().find(|(.., name)| *name == named).unwrap();
        weave.plan(|draft| Stage::of(weave, is_linked).switches(way, draft))
    }

    fn each(test: impl Fn(&Weave, &str)) {
        for (way, is_linked, name) in all() {
            storages(|template| {
                Stage::of(template, is_linked).set(way);
                test(template, &name);
            });
        }
    }

    #[test]
    fn a_checkout_that_switches_killed_anywhere_ends_on_what_it_goes_to() {
        each(|template, name| {
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, name, dies);
                assert!(stopped > 20, "{name}: {stopped} effects");
            }
        });
    }

    #[test]
    fn a_checkout_that_switches_back_killed_anywhere_ends_on_what_it_left() {
        each(|template, name| {
            for dies in [Dies::Rwv, Dies::GitToo] {
                undone_everywhere(template, name, dies);
            }
        });
    }
}
