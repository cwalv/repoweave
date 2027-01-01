//! A checkout that goes to another branch or onto none, a clone's own or one that is
//! linked.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::writer::heads::tests::{Stage, Way};
    use crate::writer::{ByWord, Way as Goes};

    fn all() -> impl Iterator<Item = (Way, bool, String)> {
        let each = Way::ALL.into_iter();
        let each = each.flat_map(|way| [false, true].map(|is_linked| (way, is_linked)));
        each.map(|(way, is_linked)| (way, is_linked, format!("{SWITCHED}{way:?} {is_linked}")))
    }

    const BOTH: &str = "both";

    /// The linked one, whose branch its clone is on too, and then another clone's own.
    fn both(weave: &Weave) -> [Stage; 2] {
        [true, false].map(|is_linked| Stage::of(weave, is_linked))
    }

    pub(in super::super) fn plan(weave: &Weave, named: &str) -> Plan {
        if named == BOTH {
            return weave.plan(|draft| {
                let stages = both(weave);
                stages
                    .iter()
                    .for_each(|it| it.switches(Way::ToAnother, draft));
            });
        }
        let named = format!("{SWITCHED}{named}");
        let (way, is_linked, _) = all().find(|(.., name)| *name == named).unwrap();
        weave.plan(|draft| Stage::of(weave, is_linked).switches(way, draft))
    }

    pub(in super::super) fn goes_and_comes(weave: &Weave, named: &str) -> Result<(), NotWritten> {
        let (_, is_linked, _) = all().find(|(.., name)| name == named).unwrap();
        // No branch is brought along that another is on, which these commands do.
        let clone = weave.dir.join("a");
        if is_on(&clone) == "own" {
            git(&clone, &["switch", "-q", "--detach"]);
        }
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

    fn is_on(at: &Path) -> String {
        git(at, &["rev-parse", "--abbrev-ref", "HEAD"])
    }

    #[test]
    fn a_checkout_that_leaves_a_branch_another_is_on_killed_anywhere_ends_on_one_side() {
        for way in [Way::OntoNone, Way::ToAnother] {
            storages(|template| {
                let stage = Stage::of(template, true);
                stage.set(way);
                stage.shares_own(template);
                let name = format!("{SWITCHED}{way:?} true");
                for dies in [Dies::Rwv, Dies::GitToo] {
                    let stopped = killed_everywhere(template, &name, dies);
                    assert!(stopped > 20, "{name}: {stopped} effects");
                    undone_everywhere(template, &name, dies);
                }
            });
        }
    }

    /// Killed once the first has left the branch that its clone is on too, and then a
    /// person put the second elsewhere, so that the run can only go back.
    fn killed_to_go_back(template: &Weave, dies: Dies) -> (tempfile::TempDir, Case) {
        let name = format!("{SWITCHED}{BOTH}");
        let is_between = |case: &Case| {
            let [first, second] = both(&case.weave).map(|it| it.name());
            first == "other" && second == "own"
        };
        let (dir, case) = killed_where(template, &name, dies, is_between);
        let b = case.weave.dir.join("b");
        git(&b, &["branch", "-q", "theirs"]);
        git(&b, &["symbolic-ref", "HEAD", "refs/heads/theirs"]);
        (dir, case)
    }

    fn both_made(template: &Weave) {
        let stages = both(template);
        stages.iter().for_each(|it| it.set(Way::ToAnother));
        stages[0].shares_own(template);
    }

    #[test]
    fn a_killed_run_goes_back_onto_a_branch_that_another_was_on_all_the_while() {
        in_files(|template| {
            both_made(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let (_dir, case) = killed_to_go_back(template, dies);
                let weave = &case.weave;

                let went = weave.next(&weave.writer());

                let ways: Vec<_> = went.before.iter().map(|ended| ended.way).collect();
                assert_eq!(ways, [Goes::Back], "{dies:?}: {went:?}");
                assert!(went.this.is_ok(), "{dies:?}: {went:?}");
                assert_eq!(weave.entry_files(), Vec::<PathBuf>::new());
                let [member, clone] = [weave.member().0, weave.dir.join("a")];
                assert_eq!([&member, &clone].map(|at| is_on(at)), ["own", "own"]);
                assert_eq!(git(&member, &["status", "--porcelain"]), "");
            }
        });
    }

    #[test]
    fn a_third_that_took_the_branch_since_keeps_a_killed_run_from_it_until_a_word() {
        in_files(|template| {
            both_made(template);
            let (dir, case) = killed_to_go_back(template, Dies::Rwv);
            let weave = &case.weave;
            let taken = dir.path().join("taken");
            let takes = ["worktree", "add", "-q", "--force", taken.to_str().unwrap()];
            git(&weave.member().0, &[&takes[..], &["own"]].concat());

            let stuck = weave.next(&weave.writer()).this.unwrap_err().to_string();

            let named = stuck.contains("is in use in") && stuck.contains("taken");
            assert!(named, "{stuck}");
            let files = weave.entry_files();
            let id = files[0].file_stem().unwrap().to_str().unwrap();
            let ended = weave.writer().end_by_word(id).unwrap();
            assert!(matches!(ended, ByWord::Stays(_)), "{ended:?}");
            assert_eq!(weave.entry_files(), Vec::<PathBuf>::new());
            assert_eq!(is_on(&weave.member().0), "other");
            assert!(weave.next(&weave.writer()).this.is_ok());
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
