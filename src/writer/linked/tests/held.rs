//! What a store is made to hold for a checkout that comes or goes, and what it
//! keeps without.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::on_disk::sample::text;
    use crate::writer::{Way, Went};

    /// A commit in "b" that nothing leads to.
    fn lone(weave: &Weave) -> CommitId {
        let b = weave.dir.join("b");
        let tree = git(&b, &["rev-parse", "refs/x/one^{tree}"]);
        let commit = git(&b, &["commit-tree", "-m", "lone", &tree]);
        CommitId::parse(&commit).unwrap()
    }

    fn on_new(weave: &Weave) -> On {
        On::New(branch(weave, "b", "fresh"), lone(weave))
    }

    fn on_none(weave: &Weave) -> On {
        On::None(weave.store("b"), lone(weave))
    }

    type OnWhat = fn(&Weave) -> On;

    fn comes(weave: &Weave, on: &On) -> Plan {
        weave.plan(|draft| {
            draft.makes_checkout(new(at(weave, "fresh/b"), on.clone()));
            let keeps = On::None(weave.store("keeps"), head(weave, "keeps"));
            draft.makes_checkout(new(at(weave, "fresh/keeps"), keeps));
        })
    }

    fn head(weave: &Weave, clone: &str) -> CommitId {
        CommitId::parse(&git(&weave.dir.join(clone), &["rev-parse", "HEAD"])).unwrap()
    }

    fn cleans(weave: &Weave) {
        let b = weave.dir.join("b");
        git(&b, &["-c", "gc.packRefs=false", "gc", "-q", "--prune=now"]);
    }

    fn has(weave: &Weave, commit: &CommitId) -> bool {
        let mut asks = crate::test_env::command("git");
        let asks = asks.current_dir(weave.dir.join("b"));
        let asks = asks.args(["cat-file", "-e", commit.as_str()]);
        asks.output().unwrap().status.success()
    }

    fn held_in(weave: &Weave, clone: &str) -> String {
        git(&weave.dir.join(clone), &["for-each-ref", "refs/rwv"])
    }

    #[test]
    fn a_checkout_that_comes_keeps_its_commit_itself_there_and_back() {
        // Where git keeps no logs, one for a new branch has nothing that leads to it.
        for (on, logs) in [
            (on_new as OnWhat, true),
            (on_new, false),
            (on_none, true),
            (on_none, false),
        ] {
            let (_dir, weave) = made();
            let logged = ["config", "core.logAllRefUpdates", &logs.to_string()];
            git(&weave.dir.join("b"), &logged);
            let on = on(&weave);
            let is_held = !logs && matches!(on, On::New(..));
            let commit = lone_of(&on);
            // What holds them isn't held itself until the entry can stand.
            let from = match is_held {
                true => "write the entry",
                false => "write its files",
            };
            let is_laid = Cell::new(false);
            let watch = Before(|what: &str| {
                if is_laid.get() {
                    cleans(&weave);
                }
                is_laid.set(is_laid.get() || what == from);
            });
            // The whole of git's cleaning writes the log of a checkout anew each time,
            // for which one that goes stays.
            let has_begun = Cell::new(false);
            let prunes = Before(|what: &str| {
                has_begun.set(has_begun.get() || what == "write the entry");
                if has_begun.get() {
                    git(&weave.dir.join("b"), &["prune", "--expire=now"]);
                }
            });
            let plan = comes(&weave, &on);
            let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
            assert_eq!(went.this.unwrap().unwrap().way, Way::On, "{on:?}");
            assert_eq!(weave.sides_of(plan.changes())[0], Side::To, "{on:?}");
            assert!(has(&weave, &commit), "{on:?}");
            assert_eq!(!held_in(&weave, "b").is_empty(), is_held, "{on:?}");
            assert_eq!(held_in(&weave, "keeps"), "", "{on:?}");
            let back = undo(&weave);
            let went = weave.watched(&prunes).write(&back, &weave.typed("undo"));
            assert_eq!(went.this.unwrap().unwrap().way, Way::On, "{on:?}");
            assert_eq!(weave.sides_of(plan.changes())[0], Side::From, "{on:?}");
            assert!(has(&weave, &commit), "{on:?}");
        }
    }

    fn lone_of(on: &On) -> CommitId {
        match on {
            On::New(_, commit) | On::None(_, commit) => commit.clone(),
            other => panic!("{other:?}"),
        }
    }

    /// As of `git worktree add`, which holds nothing before either.
    #[test]
    fn a_commit_that_is_cleaned_away_before_it_is_laid_refuses_unless_a_ref_leads_there() {
        for is_led_to in [false, true] {
            let (_dir, weave) = made();
            let on = on_none(&weave);
            let commit = lone_of(&on);
            if is_led_to {
                let b = weave.dir.join("b");
                git(&b, &["update-ref", "refs/x/theirs", commit.as_str()]);
            }
            let watch = Before(|what: &str| {
                if what == "say that it lays" {
                    cleans(&weave);
                }
            });
            let plan = comes(&weave, &on);
            let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
            match (is_led_to, went.this) {
                (true, Ok(Some(ended))) => assert_eq!(ended.way, Way::On),
                (false, Err(NotWritten::Refused(why))) => {
                    assert!(why.contains(commit.as_str()), "{why}");
                    assert!(!weave.dir.join("fresh").exists());
                }
                (_, other) => panic!("{other:?}"),
            }
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn where_a_checkout_and_its_commit_are_gone_all_of_the_run_goes_back_and_that_is_named() {
        for on in [on_new as OnWhat, on_none] {
            let (_dir, weave) = made();
            let on = on(&weave);
            let plan = comes(&weave, &on);
            let dies = Before(|what: &str| {
                if what == "bring the checkout to its place" {
                    std::panic::resume_unwind(Box::new("killed"));
                }
            });
            let writer = weave.watched(&dies);
            let write_it = || writer.write(&plan, &weave.typed("write"));
            let went = std::panic::catch_unwind(std::panic::AssertUnwindSafe(write_it));
            assert!(went.is_err(), "it got through");
            let listed = records(&weave, "b");
            let mut lies = listed.lines().filter_map(|it| it.strip_prefix("worktree "));
            let lies = lies.find(|at| at.contains("/.rwv-")).unwrap();
            let b = weave.dir.join("b");
            git(&b, &["worktree", "remove", "-f", "-f", lies]);
            cleans(&weave);
            assert!(!has(&weave, &lone_of(&on)));
            let other = weave.plan(|draft| draft.writes(weave.file("other"), text("other")));
            let Went { before, this, .. } = weave.writer().write(&other, &weave.typed("other"));
            assert_eq!(this.unwrap().unwrap().way, Way::On);
            let [ended] = &before[..] else {
                panic!("{before:?}");
            };
            assert_eq!(ended.way, Way::Back, "{ended:?}");
            assert!(ended.why.concat().contains("fresh/b"), "{:?}", ended.why);
            let sides = weave.sides_of(plan.changes());
            assert!(sides.iter().all(|side| *side == Side::From), "{sides:?}");
            assert!(!weave.dir.join("fresh").exists());
            for clone in ["b", "keeps"] {
                assert!(!records(&weave, clone).contains("fresh"));
            }
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn a_run_that_goes_on_from_another_holds_nothing_where_only_that_wrote() {
        let (_dir, weave) = made();
        let first = weave.plan(|draft| {
            let on = On::None(weave.store("b"), head(&weave, "b"));
            draft.makes_checkout(new(at(&weave, "fresh/b"), on));
            draft.goes_on("again");
        });
        let writer = weave.writer();
        let went = writer.write(&first, &weave.typed("write"));
        went.this.unwrap();
        let goes_on = went.goes_on.expect("it can go on");
        let mut typed = weave.typed("write");
        typed.goes_on_from = Some(goes_on.id().to_owned());
        let rest = weave.plan(|draft| draft.writes(weave.file("other"), text("other")));
        let needs_it = Cell::new(false);
        let watch = Before(|what: &str| {
            if what == "sweep what killed runs left" {
                let store = weave.store("b").0.join(crate::writer::CLAIM);
                needs_it.set(store.exists());
            }
        });
        weave.watched(&watch).write(&rest, &typed).this.unwrap();
        assert!(needs_it.get());
        assert_eq!(held_in(&weave, "b"), "");
        assert_ne!(held_in(&weave, "a"), "");
    }
}
