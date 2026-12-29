//! The hooks that git runs once it's done, and that a plan owes in its place.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::plan::afterwards::By;
    use crate::plan::linked::{NewCheckout, On};
    use crate::plan::NewCommit;
    use crate::plan::{Commit, PlannedTree};
    use crate::vcs::{RawRefName, TreeId, WriteBit};
    use crate::whose::change::BranchAt;

    fn hooked(storage: &[&str], then: &str) -> (tempfile::TempDir, Weave) {
        let (dir, weave) = made(storage);
        (dir, weave.with_hooks(then))
    }

    fn new(weave: &Weave, name: &str, on: On) -> NewCheckout {
        NewCheckout {
            at: CheckoutAt(weave.dir.join(name)),
            on,
            bit: WriteBit::Writable,
            submodules: false,
        }
    }

    fn on_a_new_branch(weave: &Weave, name: &str) -> On {
        let at = BranchAt {
            store: weave.store("b"),
            branch: RawRefName::new(name),
        };
        On::New(at, weave.commit("b", "two"))
    }

    fn on_none(weave: &Weave) -> On {
        On::None(weave.store("b"), weave.commit("b", "one"))
    }

    fn makes_two(weave: &Weave) -> Plan {
        weave.plan(|draft| {
            draft.makes_checkout(new(weave, "one", on_a_new_branch(weave, "one")));
            draft.makes_checkout(new(weave, "two", on_none(weave)));
        })
    }

    /// Write a new commit onto the checkout at `at` of clone "a", which has the
    /// files of the one before.
    fn commits(weave: &Weave, at: &CheckoutAt, by: &[By]) -> Ended {
        let tree = git(&at.0, &["rev-parse", "HEAD^{tree}"]);
        let stands = CommitId::parse(&git(&at.0, &["rev-parse", "HEAD"])).unwrap();
        let typed = weave.typed("write");
        let writer = weave.writer();
        let went = writer.write_planned(
            &|_, mut draft: Draft<Commit>| {
                let commit = draft.commit(NewCommit {
                    store: weave.store("a"),
                    parents: vec![Commit::There(stands.clone())],
                    message: "new".to_owned(),
                    tree: PlannedTree {
                        planned: TreeId::from_object_name(&tree),
                        pins: Vec::new(),
                    },
                });
                let head = weave.head_of(at, "a");
                draft.brings(at.clone(), head, commit, WriteBit::Writable, by);
                Ok(Planned::Plan(draft))
            },
            &typed,
        );
        match went.this.unwrap() {
            Planned::Plan(Some(ended)) => ended,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_hook_is_called_as_git_itself_calls_it() {
        for storage in crate::git::ref_storages() {
            let (dir, weave) = hooked(storage, "echo \"by ${GIT_EDITOR-none}\" >> \"$store/said\"");
            let gits = weave.copied(&dir.path().join("gits"));
            assert_eq!(
                write(&weave.writer(), &weave, &makes_two(&weave))
                    .owed()
                    .count(),
                0
            );
            let (own, linked) = (CheckoutAt(weave.dir.join("a")), weave.member());
            for at in [&own, &linked] {
                assert_eq!(commits(&weave, at, &[By::Commit]).owed().count(), 0);
            }

            let b = gits.dir.join("b");
            let (one, two) = (gits.commit("b", "one"), gits.commit("b", "two"));
            let add = ["worktree", "add", "-q"];
            git(
                &b,
                &[&add[..], &["-b", "one", "../one", two.as_str()]].concat(),
            );
            git(
                &b,
                &[&add[..], &["--detach", "../two", one.as_str()]].concat(),
            );
            for at in [gits.dir.join("a"), gits.member().0] {
                git(&at, &["commit", "-q", "--allow-empty", "-m", "new"]);
            }
            assert_eq!(gits.hooks_ran().len(), 4);
            assert_eq!(weave.hooks_ran(), gits.hooks_ran());
            let said = |weave: &Weave, clone: &str| {
                std::fs::read_to_string(weave.store(clone).0.join("said")).unwrap()
            };
            assert_eq!(said(&weave, "a"), said(&gits, "a"));
            assert_eq!(said(&weave, "a"), "by :\nby :\n");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn a_hook_that_says_no_is_named_with_its_line_and_changes_nothing() {
        let (_dir, weave) = hooked(&[], "[ -e \"$store/yes\" ] || exit 7");
        let ended = write(&weave.writer(), &weave, &makes_two(&weave));
        assert_eq!(ended.way, Way::On);
        assert!(ended.told.iter().all(|told| told.became == Became::Written));
        let counts = |ended: &Ended| {
            let owed = ended.owed().map(|after| match &after.act.does {
                Does::Hook(hook) => hook.call.counts(),
                other => panic!("{other:?}"),
            });
            owed.collect::<Vec<_>>()
        };
        assert_eq!(counts(&ended), [true, true]);
        let told = why(&ended);
        assert_eq!(told.len(), 2, "{told:?}");
        for why in &told {
            assert_eq!(why, "its post-checkout hook ended with exit status: 7");
        }
        for name in ["one", "two"] {
            assert_eq!(git(&weave.dir.join(name), &["status", "--porcelain"]), "");
        }
        std::fs::write(weave.store("b").0.join("yes"), "").unwrap();
        let ran = weave.hooks_ran();
        for after in ended.owed() {
            let mut typed = crate::test_env::command("sh");
            assert!(typed
                .args(["-c", &after.act.by_hand])
                .status()
                .unwrap()
                .success());
        }
        assert_eq!(weave.hooks_ran(), [&ran[..], &ran[..]].concat());
        weave.writer().told(&ended).unwrap();
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());

        std::fs::write(
            weave.store("a").0.join("hooks/post-commit"),
            "#!/bin/sh\nexit 7\n",
        )
        .unwrap();
        let ended = commits(&weave, &weave.member(), &[By::Commit]);
        assert_eq!(
            why(&ended),
            ["its post-commit hook ended with exit status: 7"]
        );
        assert_eq!(counts(&ended), [false]);
    }

    #[test]
    fn no_hook_runs_for_what_did_not_happen_or_git_has_none_for() {
        let (_dir, weave) = hooked(&[], "");
        let member = weave.member();
        assert!(commits(&weave, &member, &[]).afterwards.is_empty());

        let stays = CommitId::parse(&git(&member.0, &["rev-parse", "HEAD"])).unwrap();
        let plan = weave.plan(|draft| {
            draft.writes(weave.file("made"), text("made"));
            let head = weave.head_of(&member, "a");
            let bit = WriteBit::Writable;
            draft.brings(member.clone(), head, stays.clone(), bit, &[By::Commit]);
        });
        assert_eq!(plan.afterwards(), []);
        write(&weave.writer(), &weave, &plan);

        let plan = makes_two(&weave);
        assert_eq!(plan.afterwards().len(), 2);
        let stands = weave.commit("b", "one").to_string();
        git(
            &weave.dir.join("b"),
            &["update-ref", "refs/heads/one", &stands],
        );
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        assert!(matches!(went, Err(NotWritten::Moved(_))), "{went:?}");
        git(
            &weave.dir.join("b"),
            &["update-ref", "-d", "refs/heads/one"],
        );

        let entered = Cell::new(false);
        let watch = Before(|what: &str| entered.set(entered.get() || what == "write the entry"));
        let writer = Writer {
            stopped: &|| entered.get(),
            ..weave.watched(&watch)
        };
        let went = writer.write(&plan, &weave.typed("write")).this;
        assert!(!matches!(went, Ok(Some(_))), "{went:?}");
        assert_eq!(weave.hooks_ran(), Vec::<String>::new());
    }

    #[test]
    fn a_plan_that_takes_a_checkout_back_owes_it_nothing_and_one_that_brings_it_back_does() {
        let (_dir, weave) = hooked(&[], "");
        let writer = weave.writer();
        let ended = write(&writer, &weave, &makes_two(&weave));
        let back = |id: &str| {
            let all = writer.finished(&weave.store("a")).unwrap();
            let entry = all.into_iter().flatten().find(|entry| entry.id() == id);
            writer.taking_back(&entry.unwrap()).unwrap()
        };
        let plan = back(&ended.id);
        assert_eq!(plan.afterwards(), []);
        let ended = write(&writer, &weave, &plan);
        assert_eq!(weave.hooks_ran().len(), 2);
        let plan = back(&ended.id);
        assert_eq!(plan.afterwards().len(), 2);
        write(&writer, &weave, &plan);
        let mut ran = weave.hooks_ran();
        ran.sort();
        let twice = [&ran[0], &ran[2]];
        assert_eq!(
            ran.iter().collect::<Vec<_>>(),
            [twice[0], twice[0], twice[1], twice[1]]
        );
    }

    /// The person's settings name a folder in the checkout, and only the commit that
    /// it's made on has a hook there.
    #[test]
    fn a_hook_that_comes_with_the_checkout_runs_and_one_that_is_not_there_is_not_owed() {
        let (_dir, weave) = made(&[]);
        let b = weave.dir.join("b");
        std::fs::create_dir(b.join(".hooks")).unwrap();
        let script = "#!/bin/sh\necho ran > ran-here\n";
        crate::write_executable(&b.join(".hooks/post-checkout"), script);
        git(&b, &["add", "."]);
        git(&b, &["commit", "-q", "-m", "hooks"]);
        let with = CommitId::parse(&git(&b, &["rev-parse", "HEAD"])).unwrap();
        git(&b, &["reset", "-q", "--hard", "HEAD~1"]);
        git(&b, &["config", "core.hooksPath", ".hooks"]);
        let plan = weave.plan(|draft| {
            draft.makes_checkout(new(
                &weave,
                "with",
                On::None(weave.store("b"), with.clone()),
            ));
            draft.makes_checkout(new(&weave, "without", on_none(&weave)));
        });
        assert_eq!(plan.afterwards().len(), 2);
        let let_go = LetGo::default();
        let ended = write(&weave.watched(&let_go), &weave, &plan);
        assert_eq!(ended.afterwards.len(), 1, "{:?}", ended.afterwards);
        assert_eq!(ended.afterwards[0].did, Did::Done);
        assert!(weave.dir.join("with/ran-here").exists());
        assert_eq!(let_go.0.get(), 1);

        let without = weave.plan(|draft| {
            draft.makes_checkout(new(&weave, "again", on_none(&weave)));
        });
        let ended = write(&weave.watched(&let_go), &weave, &without);
        assert_eq!(ended.afterwards, []);
        assert_eq!(let_go.0.get(), 1, "nothing comes afterwards");
    }

    #[derive(Default)]
    struct LetGo(Cell<usize>);

    impl Watch for LetGo {
        fn before(&self, _: usize, _: &str, _: &[u32]) {}
        fn after(&self, _: usize) {}
        fn let_go(&self) {
            self.0.set(self.0.get() + 1);
        }
    }

    /// Before the tools, which may want what the hook makes, and with git free to
    /// write in the same checkout.
    #[test]
    fn a_hook_runs_before_any_tool_and_may_commit_where_it_runs() {
        let then = "git -c core.hooksPath=/dev/null commit -q --allow-empty -m by-hook\n\
                    echo \"${RWV_WRITING-nobody}, $(cat \"$store/../../notes/ran\")\" >> \"$store/told\"";
        let (_dir, weave) = hooked(&[], then);
        let plan = weave.plan(|draft| {
            draft.runs(weave.tool("tool"), "type it", Vec::new());
            draft.makes_checkout(new(&weave, "one", on_a_new_branch(&weave, "one")));
        });
        let ended = write(&weave.writer(), &weave, &plan);
        assert_eq!(ended.owed().count(), 0, "{:?}", ended.afterwards);
        assert_eq!(weave.ran(), ["tool"]);
        let told = std::fs::read_to_string(weave.store("b").0.join("told")).unwrap();
        assert_eq!(told.trim_end(), "nobody,");
        let subject = ["log", "-1", "--format=%s"];
        assert_eq!(git(&weave.dir.join("one"), &subject), "by-hook");
    }
}
