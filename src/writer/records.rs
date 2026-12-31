//! What a store still has of a checkout that is gone. What nothing else leads to is kept
//! before an entry stands, and the record goes once that has ended, so nothing in
//! between has to be brought on or back.

use super::linked::linked_of;
use super::{disk, Entry, Run, Way};
use crate::path_spelling::CanonicalPath;
use crate::plan::records::OfRecord;
use crate::plan::{Change, Left};
use crate::vcs::AtCheckout;
use crate::whose::change::{CheckoutAt, StoreAt};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn records(entry: &Entry) -> impl Iterator<Item = &OfRecord> {
    entry.changes.iter().filter_map(|change| match change {
        Change::Record(it) => Some(it),
        _ => None,
    })
}

/// Those that go for themselves, where `entry` went on.
fn that_go(entry: &Entry) -> impl Iterator<Item = &OfRecord> {
    let went_on = matches!(&entry.ended, Some(how) if how.way == Way::On);
    records(entry).filter(move |_| went_on)
}

/// Where the checkouts of `entry`'s records stood by what their stores say, as long as
/// nothing is there again: nobody works on the branch that such a record still has.
pub(super) fn still_gone<'e>(
    entry: &'e Entry,
    root: &'e Path,
) -> impl Iterator<Item = CheckoutAt> + 'e {
    let gone = records(entry).filter(|it| !is_back(it));
    gone.map(|it| stood(it, entry, root))
}

/// No git writes a record anew where the weave was moved since.
fn stood(it: &OfRecord, entry: &Entry, root: &Path) -> CheckoutAt {
    CheckoutAt(entry.head.stood_at(&it.at.0, root))
}

fn is_back(it: &OfRecord) -> bool {
    !matches!(disk::exists(&it.at.0), Ok(false))
}

/// Those whose folder came back after the last look, each named.
pub(super) fn that_stay(entry: &Entry) -> impl Iterator<Item = Left> + '_ {
    that_go(entry).filter(|it| is_back(it)).map(|it| Left {
        thing: it.thing(),
        why: "its folder was gone and is there again, so its store still has it".to_owned(),
    })
}

/// Those of `entry`, which nobody goes on with.
pub(super) fn all_stay(entry: &Entry) -> Vec<Left> {
    let stays = records(entry).map(|it| Left {
        thing: it.thing(),
        why: "its folder is gone, and its store still has it".to_owned(),
    });
    stays.collect()
}

impl Run<'_, '_> {
    /// Have a restore point keep what only the records of checkouts that are gone
    /// lead to: of those that go, and of those that new ones take the place of.
    pub(super) fn keep_what_is_gone(&self, entry: &Entry) -> Result<(), String> {
        let gone = entry.changes.iter().filter_map(|change| match change {
            Change::Record(it) => Some((&it.at, &it.store)),
            change => linked_of(change)
                .filter(|it| it.gone.is_some())
                .map(|it| (&it.sides.at, &it.store)),
        });
        for (at, store) in gone {
            self.keep_of_gone(at, store)
                .map_err(|e| format!("{at}: {e:#}"))?;
        }
        Ok(())
    }

    fn keep_of_gone(&self, at: &CheckoutAt, store: &StoreAt) -> Result<(), crate::vcs::VcsError> {
        let (files, untouched) = (self.writer.files, self.writer.untouched);
        let found = untouched.checkout_at(at, store, &BTreeSet::new())?;
        match found {
            AtCheckout::Nothing(Some(gone)) if gone.keeps.is_some() => self
                .effects
                .make("keep what a checkout that is gone left", |by| {
                    files.keep_of_gone(by, store, at)
                }),
            _ => Ok(()),
        }
    }

    /// The folders of the records that are still to be removed for `entry`.
    pub(super) fn records_that_go(&self, entry: &Entry) -> Vec<PathBuf> {
        let is_here = |it: &&OfRecord| {
            let root = &self.entries.root;
            let mut places = [&it.at.0, &it.store.0].into_iter();
            places.all(|at| !entry.head.is_elsewhere(at, root))
        };
        let gone = that_go(entry).filter(is_here).filter(|it| !is_back(it));
        gone.filter_map(|it| {
            self.record_at(&it.store, &it.id, &stood(it, entry, &self.entries.root))
        })
        .collect()
    }

    /// The folder that `store` has as the record `id`, if that is of a checkout at `at`.
    pub(super) fn record_at(&self, store: &StoreAt, id: &str, at: &CheckoutAt) -> Option<PathBuf> {
        let untouched = self.writer.untouched;
        let record = untouched.lock_of(store, id).parent()?.to_path_buf();
        let leads = untouched.recorded_at(store, id).ok()??;
        (CanonicalPath::of(&leads) == CanonicalPath::of(&at.0)).then_some(record)
    }

    pub(super) fn clear_folders_of_records(&self, entry: &Entry) {
        for it in that_go(entry) {
            if !entry.head.is_elsewhere(&it.at.0, &self.entries.root) {
                self.clear_folders(&it.at.0, it.makes.len());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::plan::{planned, Draft, Plan, Planned};
    use crate::vcs::CommitId;
    use crate::whose::change::{CheckoutAt, RootAt};
    use crate::writer::effects::SeesEach;
    use crate::writer::on_disk::sample::{git, made, Weave};
    use crate::writer::{Ended, NotWritten, Outcome};
    use std::path::{Path, PathBuf};

    /// A checkout of "b" at `at` with something staged, whose folder lies elsewhere now.
    fn removed(weave: &Weave, at: &str, is_staged: bool) -> PathBuf {
        let at = weave.dir.join(at);
        let args = ["worktree", "add", "-q", "-b", "side"];
        let args = [&args[..], &[at.to_str().unwrap(), "refs/x/two"]].concat();
        git(&weave.dir.join("b"), &args);
        if is_staged {
            std::fs::write(at.join("staged"), "only there").unwrap();
            git(&at, &["add", "staged"]);
        }
        let away = weave.dir.join("away");
        std::fs::rename(&at, &away).unwrap();
        away
    }

    fn goes(weave: &Weave, at: &str, draft: &mut Draft<CommitId>) {
        let at = CheckoutAt(weave.dir.join(at));
        let now = weave.writer().snapshot();
        let goes = now.record_that_goes(&at, &weave.store("b")).unwrap();
        draft.takes_record_away(goes);
        draft.moves(weave.branch("b", "side"), None);
    }

    fn plan(weave: &Weave, at: &str) -> Plan {
        weave.plan(|draft| goes(weave, at, draft))
    }

    struct Before<F: Fn(&str)>(F);

    impl<F: Fn(&str)> SeesEach for Before<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {}
    }

    fn write(weave: &Weave, plan: &Plan, deed: impl Fn(&str)) -> Outcome<Option<Ended>> {
        let watch = Before(deed);
        let writer = weave.watched(&watch);
        writer.write(plan, &weave.typed("write")).this
    }

    fn has_a_record(weave: &Weave) -> bool {
        let list = ["worktree", "list", "--porcelain"];
        let list = git(&weave.dir.join("b"), &list);
        list.contains("branch refs/heads/side") || list.contains("/side\n")
    }

    fn points(weave: &Weave) -> String {
        let points = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
        git(&weave.dir.join("b"), &points)
    }

    #[test]
    fn a_record_goes_with_its_branch_and_only_what_nothing_else_leads_to_is_kept() {
        for is_staged in [true, false] {
            let (_dir, weave) = made();
            removed(&weave, "side", is_staged);
            assert_eq!(points(&weave), "");
            let plan = plan(&weave, "side");
            let named: Vec<String> = plan.left().iter().map(ToString::to_string).collect();
            assert_eq!(named.len(), usize::from(is_staged), "{named:?}");
            let ended = write(&weave, &plan, |_| {}).unwrap().unwrap();
            assert_eq!(ended.left, []);
            assert!(!has_a_record(&weave));
            assert_eq!(weave.stands("b", "refs/heads/side"), None);
            assert_eq!(points(&weave).is_empty(), !is_staged);
            if is_staged {
                let points = git(
                    &weave.dir.join("b"),
                    &["rev-list", "--objects", "--glob=refs/rwv/backup"],
                );
                assert!(points.contains(" staged"), "{points}");
            }

            let id = weave.store("a");
            let entry = weave.writer().finished(&id).unwrap().remove(0).unwrap();
            let back = weave.writer().taking_back(&entry).unwrap();
            let why: Vec<String> = back.left().iter().map(ToString::to_string).collect();
            assert!(why[0].contains("nothing to bring back"), "{why:?}");
            write(&weave, &back, |_| {}).unwrap();
            assert!(weave.stands("b", "refs/heads/side").is_some());
            assert!(!has_a_record(&weave));
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn a_checkout_whose_folder_comes_back_keeps_its_record() {
        let (_dir, weave) = made();
        let away = removed(&weave, "side", true);
        let side = weave.dir.join("side");
        let comes_back = |at: &Path| std::fs::rename(&away, at).unwrap();
        let first = plan(&weave, "side");
        comes_back(&side);
        let went = write(&weave, &first, |_| {});
        assert!(matches!(went, Err(NotWritten::Moved(_))), "{went:?}");
        assert!(has_a_record(&weave));

        std::fs::rename(&side, &away).unwrap();
        let went = write(&weave, &plan(&weave, "side"), |what| {
            if what == "keep what a checkout that is gone left" {
                comes_back(&side);
            }
        });
        let why = went.unwrap_err().to_string();
        assert!(why.contains("is in use in"), "{why}");
        assert!(has_a_record(&weave) && weave.stands("b", "refs/heads/side").is_some());
    }

    #[test]
    fn a_checkout_whose_folder_comes_back_after_the_last_look_is_named_and_has_all_it_had() {
        for when in ["write the entry", "move the refs"] {
            let (_dir, weave) = made();
            let away = removed(&weave, "side", true);
            let side = weave.dir.join("side");
            let ended = write(&weave, &plan(&weave, "side"), |what| {
                if what == when {
                    std::fs::rename(&away, &side).unwrap();
                }
            });
            let ended = ended.unwrap().unwrap();
            let [stays] = &ended.left[..] else {
                panic!("{when}: {ended:?}");
            };
            assert!(stays.why.contains("is there again"), "{when}: {stays}");
            assert_eq!(std::fs::read(side.join("staged")).unwrap(), b"only there");
            let staged = ["diff", "--cached", "--name-only", "refs/x/two"];
            assert_eq!(git(&side, &staged), "staged", "{when}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_weave_that_was_moved_after_a_kill_still_has_the_record_go_with_its_branch() {
        for what in [
            "move the refs",
            "remove the record of a checkout that was gone",
        ] {
            let (dir, weave) = made();
            removed(&weave, "side", true);
            weave.cut_short_before(&plan(&weave, "side"), what, 1);
            let moved = Weave {
                dir: dir.path().join("moved"),
            };
            std::fs::rename(&weave.dir, &moved.dir).unwrap();
            moved.link_member();
            let went = moved.next(&moved.writer());
            went.this.unwrap();
            assert!(!has_a_record(&moved), "{what}");
            assert_eq!(moved.stands("b", "refs/heads/side"), None, "{what}");
            assert_eq!(moved.left_by_rwv(), Vec::<PathBuf>::new(), "{what}");
        }
    }

    #[test]
    fn a_record_that_is_none_or_that_git_is_to_keep_is_refused() {
        let (_dir, weave) = made();
        let away = removed(&weave, "side", false);
        let why = |at: &str| {
            let planned = planned(&weave.writer().snapshot(), &|_, mut draft| {
                goes(&weave, at, &mut draft);
                Ok(Planned::Plan(draft))
            });
            match planned.unwrap() {
                Planned::Refused(why) => why,
                other => panic!("{other:?}"),
            }
        };
        assert!(why("nowhere").contains("has no record of a checkout at"));
        let side = weave.dir.join("side");
        let b = weave.dir.join("b");
        git(&b, &["worktree", "lock", side.to_str().unwrap()]);
        assert!(why("side").contains("it's locked"), "{}", why("side"));
        git(&b, &["worktree", "unlock", side.to_str().unwrap()]);
        std::fs::rename(away, &side).unwrap();
        assert!(why("side").contains("a checkout is at"), "{}", why("side"));
    }

    /// What was above it may have gone with it, or not.
    #[test]
    fn a_root_goes_whose_checkout_somebody_removed_by_hand() {
        for stays in ["", "of-hand", "of-hand/github", "of-hand/github/one"] {
            let (_dir, weave) = made();
            removed(&weave, "of-hand/github/one/side", true);
            let root = weave.dir.join("of-hand");
            std::fs::remove_dir_all(&root).unwrap();
            std::fs::create_dir_all(weave.dir.join(stays)).unwrap();
            let plan = weave.plan(|draft| {
                goes(&weave, "of-hand/github/one/side", draft);
                draft.takes_root_away(RootAt(root.clone()));
            });
            let ended = write(&weave, &plan, |_| {}).unwrap().unwrap();
            assert_eq!(ended.left, [], "{stays}");
            assert!(!root.exists() && !has_a_record(&weave), "{stays}");
        }
    }
}
