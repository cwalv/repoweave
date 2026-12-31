//! A root goes with the last of what a plan takes away in it, and stays with
//! whatever somebody has in it.

#[cfg(test)]
pub(super) mod tests {
    use crate::plan::snapshot::Snapshot;
    use crate::plan::{planned, Draft, FileAt, Plan, Planned};
    use crate::vcs::{CommitId, HeldBy};
    use crate::whose::change::{CheckoutAt, EntryAt, RootAt};
    use crate::workspace::WorkweaveMarker;
    use crate::writer::effects::Watch;
    use crate::writer::on_disk::sample::{git, made, Weave};
    use crate::writer::{Became, Ended};
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    const SIDE: &str = "github/one/in-root";
    const CLONE: &str = "github/two/own";

    pub(in crate::writer) fn root(weave: &Weave) -> PathBuf {
        weave.dir.join("seat-of-its-own")
    }

    fn named(weave: &Weave, name: &str) -> EntryAt {
        EntryAt {
            root: RootAt(root(weave)),
            name: name.to_owned(),
        }
    }

    fn marker(weave: &Weave) -> FileAt {
        FileAt::Own(
            WorkweaveMarker::path_in(&root(weave))
                .only_rwv_writes()
                .unwrap(),
        )
    }

    fn ready() -> (tempfile::TempDir, Weave) {
        let (dir, weave) = made();
        make(&weave);
        (dir, weave)
    }

    /// A root with a marker, a checkout, a clone, a file, a link and two folders in it.
    pub(in crate::writer) fn make(weave: &Weave) {
        let root = root(weave);
        for folder in ["scratch/in/deep", "copied/in/deep", "copied/empty"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for file in ["scratch/in/deep/out", "copied/in/deep/out", "plain", "dump"] {
            std::fs::write(root.join(file), "ours").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink("../notes", root.join("link")).unwrap();
        let text = serde_json::to_vec(&weave.marker(&weave.dir)).unwrap();
        std::fs::write(marker(weave).path(), text).unwrap();
        assert_eq!(Weave::IN_A_ROOT.1, format!("seat-of-its-own/{SIDE}"));
        let side = root.join(SIDE);
        let args = ["worktree", "add", "-q", "-b", Weave::IN_A_ROOT.0];
        let to = [side.to_str().unwrap(), "refs/x/two"];
        git(&weave.dir.join("b"), &[&args[..], &to].concat());
        let own = root.join(CLONE);
        std::fs::create_dir_all(&own).unwrap();
        git(&own, &["init", "-q", "--template="]);
        std::fs::write(own.join("ignored"), "own").unwrap();
    }

    pub(in crate::writer) fn takes_all(
        weave: &Weave,
        now: &Snapshot<'_>,
        draft: &mut Draft<CommitId>,
    ) {
        let at = |name: &str| CheckoutAt(root(weave).join(name));
        let none = BTreeSet::new();
        let side = now.checkout_that_goes(&at(SIDE), &weave.store("b"), &none);
        draft.takes_checkout_away(side.unwrap());
        draft.moves(weave.branch("b", Weave::IN_A_ROOT.0), None);
        let own = now.clone_that_goes(&at(CLONE), &none, &[]);
        draft.takes_whole_away(own.unwrap());
        draft.writes(marker(weave), None);
        draft.writes(FileAt::AtRoot(named(weave, "plain")), None);
        #[cfg(unix)]
        draft.writes(FileAt::AtRoot(named(weave, "link")), None);
        for (name, held_by) in [
            ("scratch", HeldBy::Repositories),
            ("copied", HeldBy::AnythingInIt),
            ("dump", HeldBy::AnythingInIt),
        ] {
            let goes = now.entry_that_goes(&named(weave, name), held_by);
            draft.takes_whole_away(goes.unwrap());
        }
        draft.takes_root_away(RootAt(root(weave)));
    }

    fn plan(weave: &Weave) -> Plan {
        let now = weave.writer().snapshot();
        weave.plan(|draft| takes_all(weave, &now, draft))
    }

    struct Before<F: Fn(&str)>(F);

    impl<F: Fn(&str)> Watch for Before<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {}
    }

    fn written(weave: &Weave, plan: &Plan, deed: impl Fn(&str)) -> Ended {
        let watch = Before(deed);
        let went = weave.watched(&watch).write(plan, &weave.typed("write"));
        let ended = went.this.unwrap().unwrap();
        let mut told = ended.told.iter();
        assert!(told.all(|it| it.became == Became::Written), "{ended:?}");
        assert_eq!(ended.still_aside, Vec::<PathBuf>::new());
        assert_eq!(ended.file_stays, None);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        ended
    }

    fn names(ended: &Ended) -> Vec<String> {
        let left = ended.left.iter();
        left.map(|left| format!("{}: {}", left.thing, left.why))
            .collect()
    }

    #[test]
    fn a_root_goes_with_the_last_thing_in_it() {
        let (_dir, weave) = ready();
        let ended = written(&weave, &plan(&weave), |_| {});
        assert_eq!(names(&ended), Vec::<String>::new());
        assert!(!root(&weave).exists());
    }

    #[test]
    fn a_root_stays_with_what_somebody_put_there_on_the_way_and_is_named() {
        for theirs in ["theirs", "github/one/theirs"] {
            let (_dir, weave) = ready();
            let theirs = root(&weave).join(theirs);
            let ended = written(&weave, &plan(&weave), |what| {
                if what == "move what stands at a root" {
                    std::fs::write(&theirs, "theirs").unwrap();
                }
            });
            assert_eq!(std::fs::read(&theirs).unwrap(), b"theirs");
            let left = names(&ended);
            let [root_stays] = &left[..] else {
                panic!("{left:?}");
            };
            assert!(root_stays.contains("seat-of-its-own at"), "{root_stays}");
            assert!(root_stays.contains("is in it"), "{root_stays}");
            let stands = |name: &str| root(&weave).join(name).exists();
            assert!(!["scratch", "copied", "dump", "plain", "link", SIDE, CLONE]
                .into_iter()
                .any(stands));
        }
    }

    #[test]
    fn an_undo_brings_a_root_and_its_checkouts_back_and_names_what_is_gone_for_good() {
        let (_dir, weave) = ready();
        let plan = plan(&weave);
        written(&weave, &plan, |_| {});
        let kept = weave.writer().finished(&weave.store("a")).unwrap();
        let undo = weave.writer().taking_back(kept[0].as_ref().unwrap());
        let undo = undo.unwrap();
        let left: Vec<_> = undo.left().iter().map(|left| &left.why).collect();
        let for_good = left.iter().filter(|why| why.contains("for good"));
        assert_eq!((left.len(), for_good.count()), (5, 4), "{left:?}");
        assert!(left.iter().any(|why| why.contains("git doesn't have")));
        let went = weave.writer().write(&undo, &weave.typed("undo"));
        went.this.unwrap().unwrap();
        let root = root(&weave);
        let on = git(&root.join(SIDE), &["symbolic-ref", "--short", "HEAD"]);
        assert_eq!(on, "in-root");
        assert!(marker(&weave).path().is_file());
        #[cfg(unix)]
        assert!(root.join("link").is_symlink());
        let gone = [CLONE, "scratch", "copied", "dump", "plain"];
        assert!(!gone.into_iter().any(|name| root.join(name).exists()));
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_root_goes_only_with_what_goes_and_beside_no_other_change_in_it() {
        let (_dir, weave) = ready();
        let now = weave.writer().snapshot();
        let refused = |root: PathBuf, draws: &dyn Fn(&mut Draft<CommitId>)| {
            let planned = planned(&now, &|_, mut draft| {
                draws(&mut draft);
                draft.takes_root_away(RootAt(root.clone()));
                Ok(Planned::Plan(draft))
            });
            match planned.unwrap() {
                Planned::Refused(why) => why,
                other => panic!("{other:?}"),
            }
        };
        for at in [root(&weave), weave.dir.join("isn't there")] {
            let nothing = refused(at, &|_| {});
            assert!(nothing.contains("goes only with something"), "{nothing}");
        }
        let comes = refused(root(&weave), &|draft| {
            let at = FileAt::AtRoot(named(&weave, "new"));
            draft.writes(at, crate::writer::on_disk::sample::text("new"));
        });
        assert!(comes.contains("can't be changed in one go"), "{comes}");
        assert!(root(&weave).join("plain").exists());
    }
}
