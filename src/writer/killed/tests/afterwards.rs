//! What a run has to do once its entry has ended, with a kill before each of
//! it, and beside others that write meanwhile.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::plan::afterwards::{Act, Does, HookCall, Sent, Tool};
    use crate::writer::afterwards::{After, Did};
    use crate::writer::on_disk::sample::{text, until};
    use crate::writer::ByWord;

    fn acts(case: &Case) -> Vec<Act> {
        if case.weave.has_hook("post-commit") {
            let plan = plan_named(&case.weave, &case.plan);
            return plan.afterwards().iter().map(|it| it.act.clone()).collect();
        }
        let is_change = |name: &&str| Kind::ALL.iter().any(|kind| format!("{kind:?}") == **name);
        let named: Vec<_> = case.plan.split(',').filter(|it| !is_change(it)).collect();
        let plan = plan_named(&case.weave, &named.join(","));
        plan.afterwards().iter().map(|it| it.act.clone()).collect()
    }

    fn owed(before: &[Ended]) -> Vec<After> {
        let mut owed: Vec<After> = before.iter().flat_map(Ended::owed).cloned().collect();
        for after in &mut owed {
            let Does::Hook(mut hook) = after.act.does.clone() else {
                continue;
            };
            if let HookCall::PostRewrite { lie_in, .. } = &mut hook.call {
                let file = lie_in.take().unwrap();
                assert!(file.exists(), "what {after} reads is gone");
                assert!(after.act.by_hand.contains(file.to_str().unwrap()));
                after.act = Act::hook(hook);
            }
        }
        owed
    }

    /// Before the entry stands it's the tip the checkout still has.
    fn the_tip_that_was_is_known(case: &Case, is_moved: bool, at: &str) {
        if ["post-rewrite", "post-merge"]
            .iter()
            .any(|hook| case.weave.has_hook(hook))
        {
            let known = git(&case.weave.member().0, &["rev-parse", "ORIG_HEAD"]);
            let is = |name: &str| known == case.weave.commit("a", name).as_str();
            assert!(is("before") || (!is_moved && is("after")), "{at}: {known}");
        }
    }

    fn done(weave: &Weave, acts: &[Act]) -> Vec<bool> {
        acts.iter().map(|act| weave.is_done(act)).collect()
    }

    /// Every kind by itself, beside files, which no store keeps the entry of, or with
    /// nothing else in the plan, and all of them in one that changes everything.
    fn plans_with_acts() -> Vec<String> {
        let each = ActKind::ALL.iter().map(|kind| match kind {
            ActKind::Tool => tools_after_files(),
            ActKind::Remote => name_of(&[*kind]),
        });
        each.chain([all_and_acts()]).collect()
    }

    pub(in super::super) fn tools_after_files() -> String {
        format!("{:?},{:?}", Kind::File, ActKind::Tool)
    }

    fn all_and_acts() -> String {
        format!("{},{}", name_of(Kind::ALL), name_of(ActKind::ALL))
    }

    /// The next command names what isn't done and does none of it, and so does the
    /// one after it, until the person has been told.
    fn names_what_is_not_done(case: &Case, acts: &[Act], to: &Side, at: &str) {
        let stood = !case.weave.entry_files().is_empty();
        let were = done(&case.weave, acts);
        let writer = case.weave.writer();
        let went = case.weave.next(&writer);
        went.this.unwrap();
        assert_eq!(
            done(&case.weave, acts),
            were,
            "{at}: the next command did it"
        );
        let named = owed(&went.before);
        if !stood {
            assert_eq!(named, [], "{at}");
            let all_or_none = were.iter().all(|done| *done == were[0]);
            assert!(all_or_none, "{at}: {were:?} with no entry that says so");
            return;
        }
        case.all_are(to, at);
        let named_acts: Vec<&Act> = named.iter().map(|after| &after.act).collect();
        let undone = acts.iter().zip(&were).filter(|(_, done)| !**done);
        for (act, _) in undone {
            assert!(named_acts.contains(&act), "{at}: nobody names {act}");
        }
        let mut done_all_the_same = 0;
        for after in &named {
            assert!(acts.contains(&after.act), "{at}: {after}");
            if case.weave.is_done(&after.act) {
                done_all_the_same += 1;
                assert!(matches!(after.did, Did::Unknown(_)), "{at}: {after}");
            }
        }
        assert!(done_all_the_same < 2, "{at}: {named:?}");
        let again = case.weave.next(&writer);
        again.this.unwrap();
        assert_eq!(named.len(), owed(&again.before).len(), "{at}");
        for ended in &again.before {
            writer.told(ended).unwrap();
        }
        let last = case.weave.next(&writer);
        last.this.unwrap();
        assert!(last.before.is_empty(), "{at}: {:?}", last.before);
        assert_eq!(
            done(&case.weave, acts),
            were,
            "{at}: a later command did it"
        );
        assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
    }

    /// Whether `plan` killed at effect `n` left some of its acts done and some
    /// not; nothing where it got through.
    pub(in super::super) fn named_after_a_kill_at(
        template: &Weave,
        plan: &str,
        n: usize,
    ) -> Option<bool> {
        let dir = crate::tempdir().unwrap();
        let case = Case::of(template, dir.path(), plan, Dies::Rwv);
        named_after(&case, Deed::Write, &acts(&case), n)
    }

    /// Likewise, there or back; what it moved stands on one side then.
    pub(in super::super) fn named_and_whole_after_a_kill_at(
        template: &Weave,
        plan: &str,
        deed: Deed,
        n: usize,
    ) -> Option<bool> {
        let dir = crate::tempdir().unwrap();
        let mut case = Case::of(template, dir.path(), plan, Dies::Rwv);
        let mut owes = acts(&case);
        if deed == Deed::Undo {
            assert!(!case.killed(Deed::Write, usize::MAX));
            let writer = case.weave.writer();
            let entries = writer.finished(&case.weave.store("a")).unwrap();
            let back = writer
                .taking_back(entries[0].as_ref().unwrap())
                .unwrap()
                .unwrap();
            owes = back.afterwards().iter().map(|it| it.act.clone()).collect();
            case.changes = that_go_back(&case.changes);
        }
        assert!(!owes.is_empty(), "{plan}, {deed:?}");
        let named = named_after(&case, deed, &owes, n);
        case.ended_at(None, &format!("{plan}, {deed:?}, effect {n}"));
        named
    }

    fn named_after(case: &Case, deed: Deed, acts: &[Act], n: usize) -> Option<bool> {
        let at = format!("{}, {deed:?}, effect {n}", case.plan);
        let to = match deed {
            Deed::Undo => Side::From,
            _ => Side::To,
        };
        if !case.killed(deed, n) {
            assert!(done(&case.weave, acts).iter().all(|done| *done), "{at}");
            assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
            the_tip_that_was_is_known(case, true, &at);
            return None;
        }
        case.wait_for_git();
        let were = done(&case.weave, acts);
        let some = were.contains(&true) && were.contains(&false);
        the_tip_that_was_is_known(case, !case.weave.entry_files().is_empty(), &at);
        names_what_is_not_done(case, acts, &to, &at);
        Some(some)
    }

    pub(in super::super) fn with_remotes(storage: &[&str]) -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("template"), storage).with_remotes();
        (dir, weave)
    }

    #[test]
    fn what_a_kill_leaves_undone_is_named_whatever_it_is_and_whenever() {
        for storage in crate::git::ref_storages() {
            let (_dir, template) = with_remotes(storage);
            for plan in plans_with_acts() {
                let mid_way = AtomicUsize::new(0);
                until_through(|n| {
                    let named = named_after_a_kill_at(&template, &plan, n);
                    mid_way.fetch_add(usize::from(named == Some(true)), Ordering::SeqCst);
                    named.is_some()
                });
                assert!(mid_way.into_inner() > 1, "{plan}: no kill among its acts");
            }
        }
    }

    /// Of a checkout that is made, of a commit, of both with all else, of a clone that
    /// comes, and of a merge and a rebase.
    #[test]
    fn a_hook_a_kill_leaves_undone_is_named_and_none_runs_twice() {
        for storage in crate::git::ref_storages() {
            let all = [
                "Linked",
                "Checkout",
                "Checkout,Linked,Tool",
                "Clone,Linked,Tool",
            ];
            let moves = ["post-checkout", "post-commit"];
            let rebases = [&moves[..], &["post-rewrite"]].concat();
            let merges = ["post-merge", "post-commit"];
            let made = [
                (&moves[..], &all[..]),
                (&rebases, &all[1..2]),
                (&merges, &all[1..2]),
            ];
            for (hooks, plan) in made
                .iter()
                .flat_map(|(hooks, all)| all.iter().map(|it| (*hooks, *it)))
            {
                let (_dir, template) = with_remotes(storage);
                let template = template.with_hooks(hooks, "");
                let mid_way = AtomicUsize::new(0);
                until_through(|n| {
                    let named = named_after_a_kill_at(&template, plan, n);
                    mid_way.fetch_add(usize::from(named == Some(true)), Ordering::SeqCst);
                    named.is_some()
                });
                let several = plan != "Checkout" || *hooks != moves[..];
                assert_eq!(mid_way.into_inner() > 1, several, "{plan}");
            }
        }
    }

    #[test]
    fn the_hook_of_a_checkout_that_switched_there_or_back_is_named_where_a_kill_leaves_it_undone() {
        use crate::writer::heads::tests::{Stage, Way as Goes};
        let ways = [
            (Goes::ToANewOne, true),
            (Goes::ToAnother, false),
            (Goes::OntoNone, false),
        ];
        for storage in crate::git::ref_storages() {
            for (way, is_linked) in ways {
                let (_dir, template) = with_remotes(storage);
                Stage::of(&template, is_linked).set(way);
                let template = template.with_hooks(&["post-checkout", "post-commit"], "");
                let plan = format!("{SWITCHED}{way:?} {is_linked}");
                for deed in [Deed::Write, Deed::Undo] {
                    let named = |n| named_and_whole_after_a_kill_at(&template, &plan, deed, n);
                    until_through(|n| named(n).is_some());
                }
            }
        }
    }

    #[test]
    fn tools_alone_killed_anywhere_leave_nothing_and_nobody_names_them() {
        let (_dir, template) = with_remotes(&[]);
        let plan = name_of(&[ActKind::Tool]);
        let stopped = until_through(|n| {
            let dir = crate::tempdir().unwrap();
            let case = Case::of(&template, dir.path(), &plan, Dies::Rwv);
            if !case.killed(Deed::Write, n) {
                assert_eq!(case.weave.ran(), ["first", "second"]);
                return false;
            }
            let ran = case.weave.ran();
            assert_eq!(case.weave.entry_files(), Vec::<PathBuf>::new(), "{n}");
            let went = case.weave.next(&case.weave.writer());
            went.this.unwrap();
            assert!(went.before.is_empty(), "{n}: {:?}", went.before);
            assert_eq!(case.weave.ran(), ran, "{n}");
            assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new(), "{n}");
            true
        });
        assert!(stopped > 1, "{stopped}");
    }

    fn some_are_done(case: &Case) -> bool {
        let kept = kept_and_not_removed(case, Way::On);
        let ran = case.weave.ran();
        kept && ran.len() == 1
    }

    fn kept_and_its_file_does_not_say_so(case: &Case) -> bool {
        let open = case.weave.writer().open().unwrap().entries;
        kept_and_not_removed(case, Way::On) && open.iter().all(|entry| entry.ended.is_none())
    }

    #[test]
    fn a_command_killed_as_it_finds_them_leaves_them_to_the_next() {
        let (_dir, template) = with_remotes(&[]);
        let plan = format!("{:?},{}", Kind::Ref, tools_after_files());
        let states: [fn(&Case) -> bool; 3] = [
            entered_and_nothing_moved,
            kept_and_its_file_does_not_say_so,
            some_are_done,
        ];
        for (which, state) in states.into_iter().enumerate() {
            let (first, _) = first_killed_where(&template, &plan, Dies::Rwv, state);
            let second = until_through(|second| {
                let dir = crate::tempdir().unwrap();
                let case = Case::of(&template, dir.path(), &plan, Dies::Rwv);
                let acts = acts(&case);
                assert!(case.killed(Deed::Write, first));
                case.wait_for_git();
                let killed = case.killed(Deed::Next, second);
                case.wait_for_git();
                let at = format!("state {which}, effects {first} and {second}");
                assert!(!case.weave.entry_files().is_empty(), "{at}");
                names_what_is_not_done(&case, &acts, &Side::To, &at);
                killed
            });
            assert!(second > 5, "{second}");
        }
    }

    #[test]
    fn a_run_that_is_taken_back_owes_nothing() {
        let (_dir, template) = with_remotes(&[]);
        let template = template.with_hooks(&["post-checkout", "post-commit"], "");
        let plan = all_and_acts();
        let (_dir, case) = killed_where(&template, &plan, Dies::Rwv, entered_and_nothing_moved);
        let acts = acts(&case);
        let b = case.weave.dir.join("b");
        git(&b, &["update-ref", "refs/heads/back", "refs/x/apart"]);
        let went = case.weave.next(&case.weave.writer());
        went.this.unwrap();
        assert_eq!(went.before[0].way, Way::Back);
        assert_eq!(went.before[0].afterwards, []);
        assert!(!done(&case.weave, &acts).contains(&true));
        assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    /// What a shell does that says it began and then waits to be let go: five
    /// minutes at the most, for a test that was killed lets nobody go.
    fn waits(dir: &Path) -> String {
        let (began, go) = (dir.join("began"), dir.join("go"));
        format!(
            "touch '{}'\nn=0\nwhile [ ! -e '{}' ] && [ $n -lt 30000 ]; do\n\
             n=$((n + 1))\nsleep 0.01\ndone\n",
            began.display(),
            go.display()
        )
    }

    /// Whatever comes in between, the one that waits is let go.
    struct LetsGo<'a>(&'a Path);

    impl Drop for LetsGo<'_> {
        fn drop(&mut self) {
            std::fs::write(self.0.join("go"), "").unwrap();
        }
    }

    fn in_a_shell(weave: &Weave, script: &str) -> Tool {
        Tool {
            program: "sh".to_owned(),
            args: vec!["-c".to_owned(), script.to_owned()],
            dir: weave.dir.clone(),
        }
    }

    /// A tool, a hook of the person's own before a push, which their settings name
    /// from where they stand, and a remote.
    #[test]
    fn another_command_passes_by_what_is_still_at_work_without_a_word() {
        for slow in ["tool", "hook", "remote"] {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), &[]).with_remotes();
            let a = weave.dir.join("a");
            let script = waits(dir.path());
            match slow {
                "tool" => {}
                "hook" => {
                    std::fs::create_dir(a.join("my-hooks")).unwrap();
                    let hook = a.join("my-hooks/pre-push");
                    crate::write_executable(&hook, format!("#!/bin/sh\n{script}"));
                    git(&a, &["config", "core.hooksPath", "my-hooks"]);
                }
                _ => {
                    let hooks = weave.origin("a").join("hooks");
                    std::fs::create_dir_all(&hooks).unwrap();
                    let hook = hooks.join("pre-receive");
                    crate::write_executable(&hook, format!("#!/bin/sh\n{script}"));
                }
            }
            let two = weave.commit("a", "two");
            let plan = weave.plan(|draft| match slow {
                "tool" => {
                    draft.writes(weave.file("made"), text("made"));
                    draft.runs(in_a_shell(&weave, &script), "type it", Vec::new());
                }
                _ => {
                    let at = weave.at_origin("a", "on");
                    draft.sends(at, Sent::OnTop(two.clone()), None, "type it", Vec::new());
                }
            });
            std::thread::scope(|scope| {
                let run = scope.spawn(|| weave.writer().write(&plan, &weave.typed("write")).this);
                let lets_go = LetsGo(dir.path());
                until(slow, || dir.path().join("began").exists());
                let writer = weave.writer();
                for _ in 0..2 {
                    let went = weave.next(&writer);
                    assert!(went.this.unwrap().is_some(), "{slow}");
                    assert!(went.before.is_empty(), "{slow}: {:?}", went.before);
                }
                assert!(writer.open().unwrap().entries.is_empty(), "{slow}");
                let file = weave.entry_files().remove(0);
                let id = file.file_stem().unwrap().to_str().unwrap();
                let by_word = writer.end_by_word(id);
                assert!(
                    matches!(&by_word, Err(NotWritten::Refused(why)) if why.contains("still works")),
                    "{slow}: {by_word:?}"
                );
                assert_eq!(weave.entry_files().len(), 1, "{slow}");
                drop(lets_go);
                let ended = run.join().unwrap().unwrap().unwrap();
                assert_eq!(ended.afterwards[0].did, Did::Done, "{slow}");
            });
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{slow}");
        }
    }

    #[test]
    fn a_tool_that_starts_a_writing_rwv_has_it_write_and_name_nothing() {
        let (_dir, template) = with_remotes(&[]);
        let dir = crate::tempdir().unwrap();
        let case = Case::of(&template, dir.path(), "", Dies::Rwv);
        let line = typed_in_a_shell(&case.child(Deed::Next, 0));
        let told = dir.path().join("told");
        let script = format!(
            "echo \"${{RWV_WRITING-nothing}}\" > '{}'\n{line} >/dev/null",
            told.display()
        );
        let plan = case.weave.plan(|draft| {
            let tool = in_a_shell(&case.weave, &script);
            draft.runs(tool, "type it", Vec::new());
            draft.runs(case.weave.tool("after it"), "type it", Vec::new());
        });
        let went = case.weave.writer().write(&plan, &case.weave.typed("write"));
        assert_eq!(went.this.unwrap().unwrap().owed().count(), 0);
        let read = |name: &str| std::fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(
            (read(OUTCOME).as_str(), read(NAMED).as_str()),
            ("written", "")
        );
        assert_eq!(read("told").trim(), "nothing");
        assert_eq!(case.weave.ran(), ["after it"]);
        assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    fn began_and_did_nothing(case: &Case) -> bool {
        let goes_on = |entry: &PathBuf| crate::liveness::beside(entry).exists();
        case.weave.entry_files().iter().any(goes_on) && case.weave.ran().is_empty()
    }

    /// The file that says it goes on can't be opened, so nobody is named by it.
    #[test]
    fn what_nobody_can_tell_the_end_of_is_named_by_every_command_and_stays() {
        let (_dir, template) = with_remotes(&[]);
        let (_dir, case) = killed_where(&template, &tools_after_files(), Dies::Rwv, |case| {
            let all = case.weave.writer().entries().open().unwrap().entries;
            began_and_did_nothing(case) && all[0].ended.is_some()
        });
        let goes_on = crate::liveness::beside(&case.weave.entry_files()[0]);
        std::fs::remove_file(&goes_on).unwrap();
        std::os::unix::fs::symlink(&goes_on, &goes_on).unwrap();
        let writer = case.weave.writer();
        let open = writer.open().unwrap().entries.remove(0);
        let why = format!(
            "whether rwv on {} (process {}) still works on it can't be told from here",
            open.head.who.host, open.head.who.pid
        );
        let says_so = |named: &[After]| {
            assert_eq!(named.len(), acts(&case).len());
            assert!(named
                .iter()
                .all(|after| after.did == Did::Unknown(why.clone())));
        };
        says_so(&writer.owed_by(&open));
        for _ in 0..2 {
            let went = case.weave.next(&writer);
            assert!(went.this.unwrap().is_some());
            says_so(&owed(&went.before));
            assert_eq!(went.before[0].file_stays.as_ref(), Some(&why));
            writer.told(&went.before[0]).unwrap();
            assert_eq!(case.weave.entry_files().len(), 1);
            assert!(goes_on.symlink_metadata().is_ok());
        }
        assert!(case.weave.ran().is_empty());
        let ByWord::Whole(ended) = writer.end_by_word(open.id()).unwrap() else {
            panic!("it had ended");
        };
        says_so(&owed(std::slice::from_ref(&ended)));
        writer.told(&ended).unwrap();
        assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn what_never_ran_is_named_where_a_person_ends_the_entry_it_was_to_come_after() {
        let (_dir, template) = with_remotes(&[]);
        let (_dir, case) = killed_where(&template, &all_and_acts(), Dies::Rwv, halfway);
        for (clone, branch, at) in [("a", "moves", "three"), ("b", "back", "apart")] {
            let (branch, at) = (format!("refs/heads/{branch}"), format!("refs/x/{at}"));
            git(&case.weave.dir.join(clone), &["update-ref", &branch, &at]);
        }
        let writer = case.weave.writer();
        let id = writer.open().unwrap().entries[0].id().to_owned();
        let ByWord::Stays(stays) = writer.end_by_word(&id).unwrap() else {
            panic!("it could go on or back");
        };
        let acts = acts(&case);
        let never_ran = &stays.was.as_ref().unwrap().never_ran;
        let named: Vec<&Act> = never_ran.iter().map(|after| &after.act).collect();
        assert_eq!(named, acts.iter().collect::<Vec<_>>());
        let said = stays.to_string();
        assert!(acts.iter().all(|act| said.contains(&act.to_string())));
        assert!(!done(&case.weave, &acts).contains(&true));
        assert!(case.weave.entry_files().is_empty());
    }

    /// No file there can be locked, so what the file says is all there is.
    #[cfg(feature = "test-pause")]
    #[test]
    fn without_locks_only_a_run_that_is_gone_from_this_host_has_ended() {
        let (_dir, template) = with_remotes(&[]);
        let here = std::process::id();
        let this_host = crate::liveness::host();
        for (who, can_tell) in [
            (Some((1, "elsewhere.invalid")), false),
            (Some((here, this_host.as_str())), false),
            (None, true),
        ] {
            let plan = tools_after_files();
            let (_dir, case) = killed_where(&template, &plan, Dies::Rwv, began_and_did_nothing);
            let goes_on = crate::liveness::beside(&case.weave.entry_files()[0]);
            if let Some((pid, host)) = who {
                std::fs::write(&goes_on, crate::liveness::body_of(pid, host)).unwrap();
            }
            for time in 0..2 {
                let mut child = case.child(Deed::NextAndTold, usize::MAX);
                let child = child.env("RWV_TEST_WITHHOLD", "advisory-lock").output();
                assert!(child.unwrap().status.success());
                let read = |name| std::fs::read_to_string(case.dir.join(name)).unwrap();
                assert_eq!(read(OUTCOME), "written", "{who:?}");
                let named = read(NAMED);
                let names = named.lines().filter(|line| match who {
                    Some((pid, host)) => line.contains(&format!(
                        "whether rwv on {host} (process {pid}) still works on it can't be told"
                    )),
                    None => line.contains("rwv was cut short"),
                });
                let every_time = !can_tell || time == 0;
                let expected = acts(&case).len() * usize::from(every_time);
                assert_eq!(names.count(), expected, "{who:?}, {time}: {named}");
                assert_eq!(case.weave.left_by_rwv().is_empty(), can_tell, "{who:?}");
            }
            assert!(case.weave.ran().is_empty());
        }
    }

    /// Of a hook that ended long ago, whose rwv this one was told of.
    #[test]
    fn a_tool_is_not_told_that_anybody_writes() {
        let (_dir, template) = with_remotes(&[]);
        let dir = crate::tempdir().unwrap();
        let case = Case::of(&template, dir.path(), TOLD, Dies::Rwv);
        let mut child = case.child(Deed::Write, usize::MAX);
        assert!(child
            .env("RWV_WRITING", "no number")
            .output()
            .unwrap()
            .status
            .success());
        let told = std::fs::read_to_string(case.weave.note("told")).unwrap();
        assert_eq!(told.trim(), "nothing");
    }

    fn hook(at: &Path, script: &str) {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        crate::write_executable(at, format!("#!/bin/sh\n{script}\n"));
    }

    #[test]
    fn a_remote_says_yes_or_no_or_nothing_and_the_copy_moves_with_a_yes_alone() {
        let kills = crate::ends_its_own::ends_its_own("$PPID", "git*");
        let cuts = &format!("[ \"$1\" = committed ] || exit 0\n{kills}");
        for (at, script, takes) in [
            ("remotes/a/hooks/pre-receive", "exit 1", false),
            ("a/.git/hooks/pre-push", "exit 1", false),
            ("remotes/a/hooks/reference-transaction", cuts, true),
        ] {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), &[]).with_remotes();
            hook(&weave.dir.join(at), script);
            let plan = weave.plan(|draft| weave.sample_acts(&[ActKind::Remote], draft));
            let ended = weave.writer().write(&plan, &weave.typed("write"));
            let ended = ended.this.unwrap().unwrap();
            let (of_a, of_b) = ended.afterwards.split_at(4);
            for after in of_a {
                assert_eq!(weave.is_done(&after.act), takes, "{at}: {after}");
                match (&after.did, takes) {
                    (Did::Unknown(why), true) => assert!(why.contains("hung up"), "{why}"),
                    (Did::Not(_), false) => {}
                    _ => panic!("{at}: {after}"),
                }
            }
            let why = of_b[0].to_string();
            assert!(why.contains("isn't known here to have"), "{at}: {why}");
            assert!(!weave.is_done(&of_b[0].act), "{at}");

            let copy = || weave.stands("a", "refs/remotes/origin/over");
            assert_eq!(copy(), Some(weave.commit("a", "three").to_string()), "{at}");
            git(&weave.dir.join("a"), &["fetch", "-q", "origin"]);
            let apart = Some(weave.commit("a", "apart").to_string());
            assert_eq!(copy() == apart, takes, "{at}: the next look at the remote");
            weave.writer().told(&ended).unwrap();
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    /// The git it started goes on by itself, and nobody waits for its answer.
    #[test]
    fn a_push_whose_rwv_is_killed_while_the_remote_is_slow_is_named() {
        let (_dir, template) = with_remotes(&[]);
        let dir = crate::tempdir().unwrap();
        let case = Case::of(&template, dir.path(), "Remote", Dies::Rwv);
        let receives = case.weave.origin("a").join("hooks/pre-receive");
        hook(&receives, &waits(dir.path()));
        let acts = acts(&case);
        let mut child = case.child(Deed::Write, usize::MAX);
        let mut child = child.stdout(std::process::Stdio::null()).spawn().unwrap();
        let lets_go = LetsGo(dir.path());
        until("the remote began", || dir.path().join("began").exists());
        child.kill().unwrap();
        child.wait().unwrap();
        let went = case.weave.next(&case.weave.writer());
        went.this.unwrap();
        let named = owed(&went.before);
        assert_eq!(named.len(), acts.len());
        assert!(named
            .iter()
            .all(|after| matches!(after.did, Did::Unknown(_))));
        drop(lets_go);
        until("the remote took it", || case.weave.is_done(&acts[0]));
        assert_eq!(done(&case.weave, &acts[1..]), vec![false; acts.len() - 1]);
    }

    #[test]
    fn every_kind_of_act_has_a_sample() {
        let (_dir, weave) = with_remotes(&[]);
        for kind in ActKind::ALL {
            let plan = weave.plan(|draft| weave.sample_acts(&[*kind], draft));
            assert!(plan.afterwards().len() > 1);
            let of_it = |does: &Does| ActKind::of(does) == *kind;
            assert!(plan.afterwards().iter().all(|it| of_it(&it.act.does)));
        }
    }
}
