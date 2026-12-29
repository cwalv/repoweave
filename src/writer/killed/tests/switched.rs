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

    pub(in super::super) fn goes_and_comes(weave: &Weave, named: &str) -> Result<(), NotWritten> {
        let (_, is_linked, _) = all().find(|(.., name)| name == named).unwrap();
        Stage::of(weave, is_linked).goes_and_comes(weave)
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

    /// Git tells them to remove it.
    #[test]
    fn a_commit_after_a_person_removed_the_lock_has_what_its_branch_had() {
        in_files(|template| {
            let way = Way::ToANewOne;
            Stage::of(template, true).set(way);
            let name = format!("{SWITCHED}{way:?} true");
            let refs_alone = |case: &Case| {
                let at = case.weave.member().0;
                let made = ["for-each-ref", "--format=%(refname)", "refs/heads/new"];
                let is_on = ["symbolic-ref", "--short", "HEAD"];
                !git(&at, &made).is_empty() && git(&at, &is_on) == "own"
            };
            let (_dir, case) = killed_where(template, &name, Dies::GitToo, refs_alone);
            let at = case.weave.member().0;
            let mut locks = case.weave.left_by_rwv();
            locks.retain(|lock| lock.ends_with("index.lock"));
            assert_eq!(locks.len(), 1, "{locks:?}");
            std::fs::remove_file(&locks[0]).unwrap();
            git(&at, &["commit", "-q", "--allow-empty", "-m", "theirs"]);
            let theirs = git(&at, &["rev-parse", "own"]);

            let writer = case.the_next_commands(&name);
            case.weave.next(&writer).this.unwrap();
            assert_eq!(case.weave.entry_files(), Vec::<PathBuf>::new());
            assert_eq!(git(&at, &["rev-parse", "own"]), theirs);
            for branch in ["own", "other"] {
                assert_eq!(git(&at, &["show", &format!("{branch}:changes")]), branch);
            }
            assert_eq!(git(&at, &["status", "--porcelain"]), "");
        });
    }
}
