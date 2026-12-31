//! Two commits of one plan, each in a checkout of its own where hooks have a say.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::effects::{SeesEach, Unwatched, Watch};
    use crate::writer::on_disk::sample::text;
    use std::cell::Cell;

    /// A checkout, with the clone that is its store and the branch it's on.
    struct One {
        at: CheckoutAt,
        clone: &'static str,
        branch: &'static str,
    }

    impl One {
        fn stands(&self) -> [String; 4] {
            let head = ["rev-parse", "HEAD"];
            let tracked = ["status", "--porcelain", "--untracked-files=no"];
            [
                git(&self.at.0, &head),
                git(&self.at.0, &["ls-files", "-s"]),
                git(&self.at.0, &tracked),
                std::fs::read_to_string(self.at.0.join("comes")).unwrap_or_default(),
            ]
        }

        /// Hooks of this checkout alone, though its store may have another.
        fn hook(&self, script: &str) {
            let asks = format!(
                "[ \"$(git symbolic-ref --short HEAD)\" = {} ] || exit 0",
                self.branch
            );
            let hooks = PathBuf::from(git(&self.at.0, &["rev-parse", "--git-path", "hooks"]));
            let hooks = self.at.0.join(hooks);
            let earlier = std::fs::read_to_string(hooks.join("pre-commit")).unwrap_or_default();
            let earlier = earlier.trim_start_matches("#!/bin/sh\n");
            hook_in(
                &hooks,
                "pre-commit",
                &format!("{earlier}({asks}\n{script}) || exit 1"),
            );
        }

        fn comes(&self, weave: &Weave, draft: &mut Draft<Commit>) {
            let store = weave.store(self.clone);
            std::fs::write(self.at.0.join("comes"), "comes\n").unwrap();
            git(&self.at.0, &["add", "comes"]);
            let planned = TreeId::from_object_name(&git(&self.at.0, &["write-tree"]));
            git(&self.at.0, &["reset", "-q", "--hard"]);
            let head = CommitId::parse(&git(&self.at.0, &["rev-parse", "HEAD"])).unwrap();
            let new = draft.commit(NewCommit {
                store: store.clone(),
                parents: vec![Commit::There(head)],
                message: format!("in {}", self.branch),
                tree: PlannedTree {
                    planned,
                    pins: Vec::new(),
                },
            });
            let branch = BranchAt {
                store,
                branch: RawRefName::new(self.branch),
            };
            draft.brings(self.at.clone(), branch, new, WriteBit::Writable, &[]);
        }
    }

    fn two_stores(weave: &Weave) -> [One; 2] {
        ["a", "b"].map(|clone| One {
            at: CheckoutAt(weave.dir.join(clone)),
            clone,
            branch: "main",
        })
    }

    fn one_store(weave: &Weave) -> [One; 2] {
        let member = One {
            at: weave.member(),
            clone: "a",
            branch: "member",
        };
        let [clone, _] = two_stores(weave);
        [clone, member]
    }

    type Two = fn(&Weave) -> [One; 2];

    const WAYS: [(&str, Two); 2] = [("two stores", two_stores), ("one store", one_store)];

    fn write(weave: &Weave, two: &[One; 2], watch: &dyn Watch) -> Result<(), String> {
        let planner = |_: &Snapshot<'_>, mut draft: Draft<Commit>| {
            draft.writes(weave.file("beside"), text("beside"));
            two.iter().for_each(|one| one.comes(weave, &mut draft));
            Ok(Planned::Plan(draft))
        };
        let went = weave
            .watched(watch)
            .write_planned(&planner, &weave.typed("write"));
        match went.this {
            Ok(Planned::Plan(Some(_))) => Ok(()),
            Err(NotWritten::Refused(why)) => Err(why),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn each_is_asked_of_its_own_hooks_and_one_that_refuses_holds_back_both() {
        for (way, two) in WAYS {
            for refuses in [None, Some(0), Some(1)] {
                let case = format!("{way}, {refuses:?}");
                let (_dir, weave) = made();
                let two = two(&weave);
                for (n, one) in two.iter().enumerate() {
                    let then = if refuses == Some(n) {
                        "exit 1"
                    } else {
                        "exit 0"
                    };
                    one.hook(&format!(
                        "echo asked >> '{}'\n{then}",
                        one.asked(&weave).display()
                    ));
                }
                let before = two.each_ref().map(One::stands);

                let went = write(&weave, &two, &Unwatched);

                let stands = two.each_ref().map(One::stands);
                assert_eq!(went.is_err(), refuses.is_some(), "{case}: {went:?}");
                assert_eq!(stands == before, refuses.is_some(), "{case}: {stands:?}");
                assert_eq!(weave.note("beside").exists(), refuses.is_none(), "{case}");
                let asked = two.each_ref().map(|one| one.asked(&weave).exists());
                assert_eq!(asked, [true, refuses != Some(0)], "{case}");
                for one in two.iter().filter(|_| refuses.is_none()) {
                    assert_eq!(one.stands()[3], "comes\n", "{case}");
                    let subject = git(&one.at.0, &["log", "-1", "--format=%s"]);
                    assert_eq!(subject, format!("in {}", one.branch), "{case}");
                }
                assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{case}");
            }
        }
    }

    impl One {
        fn asked(&self, weave: &Weave) -> PathBuf {
            weave
                .dir
                .join(format!("asked-{}-{}", self.clone, self.branch))
        }
    }

    /// Ends the run where the refs are to move for the `n`th time.
    struct EndsAt(Cell<usize>);

    impl SeesEach for EndsAt {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            self.0
                .set(self.0.get() - usize::from(what == "move the refs"));
            if self.0.get() == 0 {
                std::panic::resume_unwind(Box::new("cut short"));
            }
        }

        fn after(&self, _: usize) {}
    }

    #[test]
    fn a_run_cut_short_between_the_two_is_ended_with_both_at_their_new_commits() {
        for (way, two, nth) in [
            ("two stores", two_stores as Two, 2),
            ("one store", one_store, 1),
        ] {
            let (_dir, weave) = made();
            let two = two(&weave);
            two.iter().for_each(|one| one.hook("exit 0"));
            let before = two.each_ref().map(|one| one.stands()[0].clone());
            let ends = EndsAt(Cell::new(nth));
            let run = std::panic::AssertUnwindSafe(|| write(&weave, &two, &ends));
            assert!(
                std::panic::catch_unwind(run).is_err(),
                "{way}: it got through"
            );
            while !weave.left_by_git().is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let tips = {
                two.each_ref()
                    .map(|one| git(&weave.store(one.clone).0, &["rev-parse", one.branch]))
            };
            let moved = tips.iter().zip(&before).filter(|(now, was)| now != was);
            assert_eq!(moved.count(), nth - 1, "{way}");

            let ended = weave.end_open().unwrap();

            assert_eq!(ended.len(), 1, "{way}");
            for one in &two {
                assert_eq!(one.stands()[2..], ["", "comes\n"], "{way}: {ended:?}");
                let subject = git(&one.at.0, &["log", "-1", "--format=%s"]);
                assert_eq!(subject, format!("in {}", one.branch), "{way}");
            }
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{way}");
        }
    }
}
