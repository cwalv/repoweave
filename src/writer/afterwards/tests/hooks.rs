//! The hooks that git runs once it's done, and that a plan owes in its place.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::plan::afterwards::{By, Rewritten};
    use crate::plan::linked::{NewCheckout, On};
    use crate::plan::NewCommit;
    use crate::plan::{Commit, PlannedTree};
    use crate::vcs::{RawRefName, TreeId, WriteBit};
    use crate::whose::change::BranchAt;
    use crate::writer::on_disk::sample::until;

    const ALL: [&str; 4] = ["post-checkout", "post-commit", "post-merge", "post-rewrite"];

    fn hooked(storage: &[&str], then: &str) -> (tempfile::TempDir, Weave) {
        let (dir, weave) = made(storage);
        (dir, weave.with_hooks(&ALL, then))
    }

    fn comes(file: &Path) {
        until(&format!("no hook made {}", file.display()), || {
            file.exists()
        });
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
    fn commits(weave: &Weave, at: &CheckoutAt, by: &[By<Commit>]) -> Ended {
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

    fn puts(weave: &Weave, draft: &mut Draft<CommitId>) {
        draft.puts_clone(
            weave.dir.join("brought/new"),
            CheckoutAt(weave.dir.join("made")),
        );
    }

    /// Git runs it at the end of a clone, and nobody does where one is brought aside.
    #[test]
    fn a_clone_that_comes_runs_its_hook_in_its_place_before_the_tools_or_none_without_a_commit() {
        let then = "[ ! -e \"$weave/notes/ran\" ] || echo late >> \"$weave/notes/hooks\"";
        for (has_a_commit, keeps) in [(true, "a"), (true, "made"), (false, "a")] {
            let (_dir, weave) = hooked(&[], then);
            let brought = weave.dir.join("brought/new");
            let hooks = format!("core.hooksPath={}", brought.join(".git/hooks").display());
            git(
                &weave.dir,
                &["-c", &hooks, "clone", "-q", "brought/new", "gits"],
            );
            let mut by_git: Vec<_> = weave.hooks_ran();
            assert_eq!(by_git.len(), 1, "{by_git:?}");
            std::fs::remove_file(weave.note("hooks")).unwrap();
            if !has_a_commit {
                git(&brought, &["symbolic-ref", "HEAD", "refs/heads/none"]);
                by_git.clear();
            }
            let plan = weave.plan(|draft| {
                draft.runs(weave.tool("once"), "type it", Vec::new());
                puts(&weave, draft);
            });
            let mut typed = weave.typed("write");
            typed.kept_in = Some(weave.store(keeps));
            let ended = weave.writer().write(&plan, &typed).this.unwrap().unwrap();

            assert_eq!(ended.owed().count(), 0, "{ended:?}");
            assert_eq!(ended.kept, Ok((keeps == "a").then(|| weave.store("a"))));
            let by_git = by_git.iter().map(|ran| ran.replace(" in gits", " in made"));
            assert_eq!(weave.hooks_ran(), by_git.collect::<Vec<_>>());
            assert_eq!(weave.ran(), ["once"]);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn a_repository_that_was_made_and_not_cloned_comes_without_its_hook() {
        let (_dir, weave) = hooked(&[], "");
        let plan = weave.plan(|draft| {
            let place = CheckoutAt(weave.dir.join("made"));
            draft.puts_new(weave.dir.join("brought/new"), place);
        });
        let ended = write(&weave.writer(), &weave, &plan);

        assert_eq!(ended.owed().count(), 0, "{ended:?}");
        assert!(weave.dir.join("made/.git").is_dir());
        assert_eq!(weave.hooks_ran(), Vec::<String>::new());
    }

    #[test]
    fn a_hook_that_says_no_to_a_clone_is_named_with_its_line_and_the_clone_stays() {
        let (_dir, weave) = hooked(&[], "[ -e \"$store/yes\" ] || exit 7");
        let plan = weave.plan(|draft| puts(&weave, draft));
        let ended = write(&weave.writer(), &weave, &plan);
        assert_eq!(
            why(&ended),
            ["its post-checkout hook ended with exit status: 7"]
        );
        let made = weave.dir.join("made");
        assert_eq!(git(&made, &["status", "--porcelain"]), "");
        let ran = weave.hooks_ran();
        std::fs::write(made.join(".git/yes"), "").unwrap();
        let by_hand = &ended.owed().next().unwrap().act.by_hand;
        let typed = crate::test_env::command("sh")
            .args(["-c", by_hand])
            .status();
        assert!(typed.unwrap().success());
        assert_eq!(weave.hooks_ran(), [&ran[..], &ran[..]].concat());
        weave.writer().told(&ended).unwrap();
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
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
            writer.taking_back(&entry.unwrap()).unwrap().unwrap()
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

        fn sees_each(&self) -> bool {
            true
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
    /// Bring `at` to `to` as git does it by `by`.
    fn goes(weave: &Weave, at: &CheckoutAt, to: &CommitId, by: By) -> Ended {
        let plan = weave.plan(|draft| {
            let head = weave.head_of(at, "a");
            draft.brings(
                at.clone(),
                head,
                to.clone(),
                WriteBit::Writable,
                std::slice::from_ref(&by),
            );
        });
        write(&weave.writer(), weave, &plan)
    }

    /// What git has of its own in the checkout at `at` and in its store besides the
    /// objects, but for what says when something was written.
    fn left_in(at: &CheckoutAt) -> Vec<String> {
        let folder = |arg| PathBuf::from(git(&at.0, &["rev-parse", "--path-format=absolute", arg]));
        let mut left = Vec::new();
        for folder in [folder("--git-dir"), folder("--git-common-dir")] {
            for one in folder.read_dir().unwrap() {
                let name = one.unwrap().file_name().into_string().unwrap();
                let tells = !["COMMIT_EDITMSG", crate::git::HOLD_FILE].contains(&&*name);
                left.extend(tells.then_some(name));
            }
        }
        left.sort();
        left
    }

    fn lines_of_the_log(at: &CheckoutAt, of: &str) -> usize {
        git(&at.0, &["reflog", "show", of]).lines().count()
    }

    #[test]
    fn a_merge_and_a_switch_leave_what_git_leaves_and_run_what_it_runs() {
        for storage in crate::git::ref_storages() {
            let (dir, weave) = hooked(storage, "");
            std::fs::write(weave.store("a").0.join("FETCH_HEAD"), "as it was\n").unwrap();
            let gits = weave.copied(&dir.path().join("gits"));
            let (member, after) = (weave.member(), weave.commit("a", "after"));
            let ours = |weave: &Weave, at: &CheckoutAt| {
                let on = git(&at.0, &["rev-parse", "--abbrev-ref", "HEAD"]);
                let kept = git(&at.0, &["rev-parse", "ORIG_HEAD"]);
                let fetched = std::fs::read_to_string(weave.store("a").0.join("FETCH_HEAD"));
                let lines = [lines_of_the_log(at, "HEAD"), lines_of_the_log(at, &on)];
                (
                    left_in(at),
                    kept,
                    fetched.unwrap(),
                    lines,
                    weave.hooks_ran(),
                )
            };

            assert_eq!(goes(&weave, &member, &after, By::Merge).owed().count(), 0);
            git(
                &gits.member().0,
                &["merge", "-q", "--ff-only", after.as_str()],
            );
            assert_eq!(gits.hooks_ran(), ["post-merge 0 in seat/member"]);
            assert_eq!(ours(&weave, &member), ours(&gits, &gits.member()));
            let stood = weave.commit("a", "before");
            assert_eq!(ours(&weave, &member).1, stood.as_str());

            let own = CheckoutAt(weave.dir.join("a"));
            let gits_own = CheckoutAt(gits.dir.join("a"));
            let main = git(&own.0, &["rev-parse", "HEAD"]);
            for at in [&own, &gits_own] {
                git(&at.0, &["branch", "side", "refs/x/two"]);
                let tree = git(&at.0, &["rev-parse", "side^{tree}"]);
                let side = git(&at.0, &["commit-tree", &tree, "-p", "side", "-m", "side"]);
                git(&at.0, &["branch", "-f", "side", &side]);
            }
            let merged = git(&gits_own.0, &["merge-tree", "--write-tree", "HEAD", "side"]);
            git(&own.0, &["merge-tree", "--write-tree", "HEAD", "side"]);
            let args = ["-p", "HEAD", "-p", "side", "-m", "merge"];
            let merge = git(
                &own.0,
                &[&["commit-tree", merged.as_str()][..], &args].concat(),
            );
            let merge = CommitId::parse(&merge).unwrap();
            assert_eq!(goes(&weave, &own, &merge, By::Merge).owed().count(), 0);
            git(&gits_own.0, &["merge", "-q", "-m", "merge", "side"]);
            assert_eq!(gits.hooks_ran().last().unwrap(), "post-merge 0 in a");
            assert_eq!(ours(&weave, &own), ours(&gits, &gits_own));
            assert_eq!(ours(&weave, &own).1, main);

            for (at, weave) in [(&member, &weave), (&gits.member(), &gits)] {
                git(
                    &at.0,
                    &["-c", "core.hooksPath=/dev/null", "switch", "-q", "--detach"],
                );
                assert_eq!(
                    git(&at.0, &["rev-parse", "HEAD"]),
                    weave.commit("a", "after").as_str()
                );
            }
            let kept = |at: &CheckoutAt| git(&at.0, &["rev-parse", "ORIG_HEAD"]);
            assert_eq!(
                goes(&weave, &member, &stood, By::Checkout).owed().count(),
                0
            );
            git(&gits.member().0, &["checkout", "-q", stood.as_str()]);
            let ran = format!("post-checkout {after} {stood} 1 in seat/member");
            assert_eq!(gits.hooks_ran().last(), Some(&ran));
            assert_eq!(weave.hooks_ran(), gits.hooks_ran());
            assert_eq!(kept(&member), kept(&gits.member()));
            assert_eq!(weave.left_by_git(), Vec::<PathBuf>::new());
        }
    }

    /// Unlike git, which runs a post-checkout at its start and a post-commit for each,
    /// on commits that rwv has nobody see.
    #[test]
    fn a_rebase_runs_one_post_checkout_and_then_tells_what_was_rewritten() {
        for storage in crate::git::ref_storages() {
            let keep = "git rev-parse ORIG_HEAD >> \"$store/kept\"";
            let (_dir, weave) = hooked(storage, keep);
            std::fs::write(weave.store("a").0.join("FETCH_HEAD"), "as it was\n").unwrap();
            std::fs::write(weave.store("a").0.join("kept"), "").unwrap();
            let member = weave.member();
            let named = [
                "one",
                "two",
                "three",
                "apart",
                "before",
                "after",
                "next-after",
            ];
            let [one, two, three, apart, before, after, next] =
                named.map(|it| weave.commit("a", it));
            let lines = || ["member", "HEAD"].map(|of| lines_of_the_log(&member, of));
            let lines_before = lines();
            let told = |pairs: &[Rewritten], of: &str| {
                let stood = CommitId::parse(&git(&member.0, &["rev-parse", "HEAD"])).unwrap();
                let to = match stood == before {
                    true => after.clone(),
                    false => before.clone(),
                };
                let (ran, left) = (weave.hooks_ran().len(), left_in(&member));
                let ended = goes(&weave, &member, &to, By::Rebase(pairs.to_vec()));
                assert_eq!(ended.owed().count(), 0);
                let mut expected = vec![format!("post-checkout {stood} {to} 1 in seat/member")];
                if !of.is_empty() {
                    expected.push(format!("post-rewrite rebase in seat/member of {of}"));
                }
                assert_eq!(weave.hooks_ran()[ran..], expected);
                assert_eq!(left_in(&member), left);
                let kept = std::fs::read_to_string(weave.store("a").0.join("kept")).unwrap();
                assert_eq!(kept.lines().last(), Some(stood.as_str()));
            };
            let several = [
                (one.clone(), Some(three.clone())),
                (two.clone(), None),
                (apart.clone(), Some(apart.clone())),
                (next.clone(), Some(three.clone())),
            ];
            told(&several, &format!("{one} {three};{next} {three};"));
            told(&[(one.clone(), None), (two.clone(), None)], "");
            told(&[], "");
            let fetched = std::fs::read_to_string(weave.store("a").0.join("FETCH_HEAD"));
            assert_eq!(fetched.unwrap(), "as it was\n");
            assert_eq!(lines(), lines_before.map(|n| n + 3));

            let ran = weave.hooks_ran().len();
            let stands = CommitId::parse(&git(&member.0, &["rev-parse", "HEAD"])).unwrap();
            let all = [By::Rebase(several.to_vec()), By::Merge, By::Commit];
            let plan = weave.plan(|draft| {
                let head = weave.head_of(&member, "a");
                draft.brings(
                    member.clone(),
                    head,
                    stands.clone(),
                    WriteBit::Writable,
                    &all,
                );
            });
            assert!(plan.does_nothing(), "{plan}");
            let plan = weave.plan(|draft| {
                let head = weave.head_of(&member, "a");
                draft.brings(
                    member.clone(),
                    head,
                    before.clone(),
                    WriteBit::Writable,
                    &all,
                );
            });
            write(&weave.writer(), &weave, &plan);
            let ran = weave.hooks_ran().split_off(ran);
            let names: Vec<_> = ran
                .iter()
                .filter_map(|line| line.split(' ').next())
                .collect();
            assert_eq!(names, ["post-checkout", "post-rewrite", "post-commit"]);
        }
    }

    #[test]
    fn what_was_rewritten_lies_there_for_the_line_until_the_next_rebase_there() {
        let (_dir, weave) = hooked(&[], "[ -e \"$store/yes\" ] || exit 7");
        let (member, one) = (weave.member(), weave.commit("a", "one"));
        let [before, after] = ["before", "after"].map(|it| weave.commit("a", it));
        let lie = || {
            let folder = weave.store("a").0.join("worktrees/member");
            let all = folder.read_dir().unwrap().map(|one| one.unwrap().path());
            let is_it = |at: &PathBuf| at.to_str().unwrap().contains("rwv-rewritten-");
            all.filter(is_it).collect::<Vec<_>>()
        };
        let by = || By::Rebase(vec![(one.clone(), Some(after.clone()))]);
        let ended = goes(&weave, &member, &after, by());
        let noes = ["post-checkout", "post-rewrite"];
        let noes = noes.map(|it| format!("its {it} hook ended with exit status: 7"));
        assert_eq!(why(&ended), noes);
        let counts = ended.owed().filter(|after| match &after.act.does {
            Does::Hook(hook) => hook.call.counts(),
            other => panic!("{other:?}"),
        });
        assert_eq!(counts.count(), 0);
        weave.writer().told(&ended).unwrap();
        let [first] = &lie()[..] else {
            panic!("{:?}", lie());
        };
        std::fs::write(weave.store("a").0.join("yes"), "").unwrap();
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

        let ended = goes(&weave, &member, &before, by());
        assert_eq!(ended.owed().count(), 0);
        assert!(!first.exists());
        assert_eq!(lie(), Vec::<PathBuf>::new());
    }

    /// One whose rwv is still to run its hook has them all the while.
    #[test]
    fn what_another_run_has_yet_to_tell_of_stays_where_it_lies() {
        let then = "[ -e \"$store/once\" ] || { touch \"$store/once\"; touch \"$store/waits\"; \
                    n=0; while [ ! -e \"$store/go\" ] && [ $n -lt 400 ]; do sleep 0.05; n=$((n+1)); done; }";
        let (_dir, weave) = hooked(&[], then);
        let (member, one) = (weave.member(), weave.commit("a", "one"));
        let [before, after] = ["before", "after"].map(|it| weave.commit("a", it));
        let store = weave.store("a").0;
        std::thread::scope(|scope| {
            let by = |to: &CommitId| By::Rebase(vec![(one.clone(), Some(to.clone()))]);
            let by_first = by(&after);
            let first = scope.spawn(|| goes(&weave, &member, &after, by_first).owed().count());
            comes(&store.join("waits"));
            let second = goes(&weave, &member, &before, by(&before));
            assert_eq!(second.owed().count(), 0);
            std::fs::write(store.join("go"), "").unwrap();
            assert_eq!(first.join().unwrap(), 0);
        });
        let told = |to: &CommitId| format!("post-rewrite rebase in seat/member of {one} {to};");
        let ran = weave.hooks_ran();
        for to in [&after, &before] {
            assert_eq!(
                ran.iter().filter(|line| **line == told(to)).count(),
                1,
                "{ran:?}"
            );
        }
    }

    #[test]
    fn a_merge_that_is_refused_leaves_the_tip_that_was_at_the_one_that_is() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = hooked(storage, "");
            let says_no = "#!/bin/sh\n[ \"$1\" != prepared ] || ! grep -q refs/heads/ || exit 1\n";
            let hook = weave.store("a").0.join("hooks/reference-transaction");
            crate::write_executable(&hook, says_no);
            let (member, after) = (weave.member(), weave.commit("a", "after"));
            let plan = weave.plan(|draft| {
                let head = weave.head_of(&member, "a");
                draft.brings(
                    member.clone(),
                    head,
                    after.clone(),
                    WriteBit::Writable,
                    &[By::Merge],
                );
            });
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            assert!(matches!(went, Err(NotWritten::Refused(_))), "{went:?}");
            let stands = git(&member.0, &["rev-parse", "HEAD"]);
            assert_eq!(git(&member.0, &["rev-parse", "ORIG_HEAD"]), stands);
            assert_eq!(weave.hooks_ran(), Vec::<String>::new());
            assert_eq!(weave.left_by_git(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn what_a_hook_starts_in_the_background_holds_up_nobody() {
        let then =
            "(n=0; while [ ! -e \"$store/go\" ] && [ $n -lt 400 ]; do sleep 0.05; n=$((n+1)); done; touch \"$store/through\") &";
        let (_dir, weave) = hooked(&[], then);
        let store = weave.store("a").0;
        assert_eq!(
            commits(&weave, &weave.member(), &[By::Commit])
                .owed()
                .count(),
            0
        );
        assert!(!store.join("through").exists());
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        std::fs::write(store.join("go"), "").unwrap();
        comes(&store.join("through"));
    }

    /// Bring back what `ended` did.
    fn taken_back(weave: &Weave, ended: &Ended) {
        let writer = weave.writer();
        let all = [weave.store("a"), weave.store("b")].map(|store| writer.finished(&store));
        let mut all = all.into_iter().flat_map(Result::unwrap).flatten();
        let entry = all.find(|entry| entry.id() == ended.id).unwrap();
        let plan = writer.taking_back(&entry).unwrap().unwrap();
        write(&writer, weave, &plan);
    }

    #[test]
    fn a_checkout_that_switches_runs_what_git_switch_runs_there_and_back() {
        use crate::writer::heads::tests::{Stage, Way as Goes};
        for storage in crate::git::ref_storages() {
            for (way, there, back) in [
                (Goes::OntoNone, &["--detach", "other"][..], &["own"][..]),
                (Goes::OntoNew, &["-c", "new", "other"], &["--detach", "own"]),
                (Goes::OntoStanding, &["other"], &["--detach", "own"]),
                (Goes::ToAnother, &["other"], &["own"]),
                (Goes::ToANewOne, &["-c", "new", "other"], &["own"]),
            ] {
                for (is_linked, at) in [(true, "seat/member"), (false, "b")] {
                    let (dir, weave) = made(storage);
                    Stage::of(&weave, is_linked).set(way);
                    let weave = weave.with_hooks(&ALL, "");
                    let gits = weave.copied(&dir.path().join("gits"));
                    let plan =
                        weave.plan(|draft| Stage::of(&weave, is_linked).switches(way, draft));
                    let ended = write(&weave.writer(), &weave, &plan);
                    taken_back(&weave, &ended);
                    for args in [there, back] {
                        git(&gits.dir.join(at), &[&["switch", "-q"], args].concat());
                    }
                    assert_eq!(gits.hooks_ran().len(), 2);
                    assert_eq!(weave.hooks_ran(), gits.hooks_ran(), "{way:?} {at}");
                }
            }
        }
    }

    #[test]
    fn a_checkout_that_moves_runs_no_hook_there_or_back() {
        let (_dir, weave) = hooked(&[], "");
        let [from, to] = ["walks", "new/walks"].map(|name| CheckoutAt(weave.dir.join(name)));
        let plan = weave.plan(|draft| {
            draft.moves_checkout(from.clone(), weave.store("keeps"), to.clone());
        });
        let ended = write(&weave.writer(), &weave, &plan);
        assert!(to.0.exists());
        assert_eq!(weave.hooks_ran(), Vec::<String>::new());
        taken_back(&weave, &ended);
        assert!(from.0.exists());
        assert_eq!(weave.hooks_ran(), Vec::<String>::new());
        git(&from.0, &["switch", "-q", "--detach"]);
        assert_eq!(weave.hooks_ran().len(), 1, "its store has them");
    }

    #[test]
    fn an_undo_of_what_a_checkout_was_brought_runs_no_hook() {
        let (_dir, weave) = hooked(&[], "");
        let (member, after) = (weave.member(), weave.commit("a", "after"));
        for detached in [false, true] {
            if detached {
                git(
                    &member.0,
                    &["-c", "core.hooksPath=/dev/null", "switch", "-q", "--detach"],
                );
            }
            let ended = goes(&weave, &member, &after, By::Merge);
            let ran = weave.hooks_ran();
            taken_back(&weave, &ended);
            assert_eq!(weave.hooks_ran(), ran);
        }
    }
}
