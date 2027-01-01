//! What a restore point holds that comes back in a checkout: the edits of a
//! set-aside, whose name says so from then on, by themselves or merged into what
//! stands there, or the checkout whole, from one conflict to another.

#[cfg(test)]
pub(super) mod tests {
    use super::super::beside::tests::{list, make_swept, tracked};
    use super::super::*;
    use crate::backup::restore::ItsCheckout;
    use crate::vcs::{
        BackupName, BackupRestore, CheckoutView, Keeps, Place, ToRestore, Version, WriteBit,
    };
    use crate::whose::change::CheckoutAt;
    use crate::writer::on_disk::sample::{has_in_store, LEFT_OUT};
    use crate::writer::stopped::tests::git_ends;

    const EDITS: &str = "edits";
    const MERGED: &str = "merged";
    const WHOLE: &str = "whole";
    const OUTSIDE: &str = "outside";
    const IGNORED: &str = "ignored";
    const NAMED: &str = "named";
    const POINT: &str = "main/set-aside-0123";
    const BACK: &str = "main/set-aside-taken-back-0123";
    const KEPT: &str = "main/kept-before-restore-0123";
    const MARKED: &str = "<<<<<<<\nmine\n=======\ntwo\n>>>>>>>";

    fn seen(b: &Path) -> CheckoutView {
        let vcs = crate::vcs::project_vcs();
        let views = crate::views::Views::new();
        let seen = views.checkout(vcs.as_ref(), b).unwrap();
        (*seen).clone()
    }

    fn write(b: &Path, texts: &[(&str, Option<&str>)]) {
        for (path, text) in texts {
            match text {
                Some(text) => std::fs::write(b.join(path), text).unwrap(),
                None => std::fs::remove_file(b.join(path)).unwrap(),
            }
        }
    }

    fn point(name: &str) -> String {
        format!("refs/rwv/backup/{name}")
    }

    pub(in super::super) fn make(weave: &Weave, way: &str) -> PathBuf {
        let b = weave.dir.join("b");
        let commit = |name: &str| {
            git(&b, &["add", "-A"]);
            git(&b, &["commit", "-q", "-m", name]);
            git(&b, &["update-ref", &format!("refs/x/{name}"), "HEAD"]);
            make_swept(&b, name);
        };
        let conflicts = |half_answered: &str| {
            if way == WHOLE {
                assert!(!git_ends(&b, &["cherry-pick", "-n", "refs/x/theirs"]));
                write(&b, &[("clash", Some(half_answered))]);
            }
        };
        write(&b, &[("clash", Some("base"))]);
        commit("base");
        write(&b, &[("clash", Some("theirs"))]);
        commit("theirs");
        git(&b, &["reset", "-q", "--hard", "refs/x/base"]);
        write(&b, &[("edited", Some("one")), ("goes", Some("goes"))]);
        write(&b, &[("staged", Some("one")), ("clash", Some("ours"))]);
        commit("was");
        conflicts("half of ours");
        write(&b, &[("edited", Some("two")), ("goes", None)]);
        write(&b, &[("comes", Some("comes"))]);
        if way == IGNORED {
            write(&b, &[("env", Some("of the point"))]);
        }
        if way == WHOLE {
            write(&b, &[("staged", Some("two"))]);
            git(&b, &["add", "staged"]);
            write(&b, &[("staged", Some("three"))]);
        }
        let keeps = crate::git::kept_texts();
        let of = |b: &Path| {
            let kept = keeps.keep_state(&CheckoutAt(b.to_path_buf()), Keeps::Edits(&seen(b)));
            kept.unwrap().unwrap().1.to_string()
        };
        git(&b, &["update-ref", &point(POINT), &of(&b)]);
        git(&b, &["reset", "-q", "--hard"]);
        std::fs::remove_file(b.join("comes")).unwrap();
        if way == IGNORED {
            std::fs::write(b.join(".git/info/exclude"), "env\n").unwrap();
            write(&b, &[("env", Some("mine"))]);
        }
        if way == WHOLE {
            write(&b, &[("edited", Some("since")), ("since", Some("since"))]);
            write(&b, &[("clash", Some("ours since"))]);
            commit("since");
            conflicts("half of ours since");
        }
        if way == OUTSIDE {
            git(
                &b,
                &["sparse-checkout", "set", "--no-cone", "/*", "!/edited"],
            );
            std::fs::write(weave.dir.join(LEFT_OUT), "0 edited\n").unwrap();
            write(&b, &[("untracked", Some("mine"))]);
        } else {
            write(&b, &[("edited", Some("mine")), ("untracked", Some("mine"))]);
        }
        // Made anew it would have another id each second.
        git(&b, &["update-ref", "refs/x/kept", &of(&b)]);
        list(weave);
        b
    }

    fn comes_back(b: &Path, way: &str) -> (CheckoutView, ToRestore) {
        let what = match way {
            WHOLE => BackupRestore::Whole,
            _ => BackupRestore::Paths {
                paths: (way == NAMED).then(|| vec!["comes".parse().unwrap()]),
                typed_in: None,
                version: Version::Working,
                merge: way == MERGED,
                resolve: false,
            },
        };
        let seen = seen(b);
        let tip = CommitId::parse(&git(b, &["rev-parse", &point(POINT)])).unwrap();
        let of = (&BackupName::new(POINT), &tip);
        let restores =
            crate::git::kept_texts().to_restore(&CheckoutAt(b.to_path_buf()), &seen, of, &what);
        (seen, restores.unwrap())
    }

    pub(in super::super) fn plan(weave: &Weave, draft: &mut Draft<CommitId>, way: &str) {
        let b = weave.dir.join("b");
        let (seen, mut restores) = comes_back(&b, way);
        let (_, kept) = restores.kept.as_mut().unwrap();
        *kept = weave.commit("b", "kept");
        if let Some(whole) = &mut restores.whole {
            assert!(whole.record.is_some());
            whole.record = Some(b"set back".to_vec());
        }
        restores.kept.as_mut().unwrap().0 = BackupName::new(KEPT);
        assert_eq!(restores.renamed.is_some(), way == EDITS || way == OUTSIDE);
        if way == MERGED {
            let [_, comes] = restores.paths.get_mut(&"edited".into()).unwrap();
            let Place::InConflict { file, .. } = comes else {
                panic!("{comes:?}");
            };
            // Its marks name commits that are made anew each second.
            *file = tracked(&b, MARKED);
        }
        restore(weave, draft, &seen, &restores);
    }

    fn restore(
        weave: &Weave,
        draft: &mut Draft<CommitId>,
        seen: &CheckoutView,
        restores: &ToRestore,
    ) {
        let b = weave.dir.join("b");
        let place = ItsCheckout {
            private_dir: b.join(".git"),
            at: CheckoutAt(b.clone()),
            store: weave.store("b"),
            bit: WriteBit::Writable,
            keeps_submodules: false,
        };
        let tip = CommitId::parse(&git(&b, &["rev-parse", &point(POINT)])).unwrap();
        let head = place.head(seen).unwrap();
        place.plans(draft, head, (&BackupName::new(POINT), &tip), restores);
    }

    fn stands(b: &Path) -> (String, Vec<Option<String>>, bool) {
        let named = [
            "edited",
            "goes",
            "comes",
            "staged",
            "since",
            "clash",
            "untracked",
            "env",
        ];
        let texts = named.map(|name| std::fs::read_to_string(b.join(name)).ok());
        let is_on_a_branch = b.join(".git/HEAD");
        let is_on_a_branch = std::fs::read_to_string(is_on_a_branch).unwrap();
        let marked = git(b, &["ls-files", "-v"]);
        let marked: Vec<&str> = marked
            .lines()
            .filter(|line| line.starts_with("S "))
            .collect();
        (
            format!(
                "{}{}",
                git(b, &["status", "--porcelain"]),
                marked.join("\n")
            ),
            texts.to_vec(),
            is_on_a_branch.starts_with("ref: "),
        )
    }

    fn names(b: &Path) -> Vec<String> {
        let all = [
            "for-each-ref",
            "--format=%(refname:strip=3)",
            "refs/rwv/backup",
        ];
        git(b, &all).lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_restore_brings_all_of_it_in_one_change_and_an_undo_takes_all_of_it_back() {
        for way in [EDITS, MERGED, WHOLE] {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), &[]);
            let b = make(&weave, way);
            let had = stands(&b);
            let writer = weave.writer();
            let plan = weave.plan(|draft| plan(&weave, draft, way));
            writer.write(&plan, &weave.typed("write")).this.unwrap();
            let some = |text: &str| Some(text.to_owned());
            let (status, texts, is_on_a_branch) = stands(&b);
            let staged = if way == WHOLE { "three" } else { "one" };
            let edited = if way == MERGED { MARKED } else { "two" };
            let back = [some(edited), None, some("comes"), some(staged), None];
            assert_eq!(texts[..5], back, "{way}");
            assert_eq!(is_on_a_branch, way != WHOLE);
            assert_eq!(status.contains("UU edited"), way == MERGED, "{status}");
            assert_eq!(status.contains("UU clash"), way == WHOLE, "{status}");
            let clash = if way == WHOLE { "half of ours" } else { "ours" };
            assert_eq!(texts[5], some(clash));
            let record = b.join(".git/rwv-record");
            assert_eq!(record.exists(), way == WHOLE);
            assert_eq!(status.contains("MM staged"), way == WHOLE, "{status}");
            let named = if way == EDITS { BACK } else { POINT };
            assert_eq!(names(&b), [KEPT, named]);

            let kept = writer.finished(&weave.store("a")).unwrap();
            let undo = writer
                .taking_back(kept[0].as_ref().unwrap())
                .unwrap()
                .unwrap();
            writer.write(&undo, &weave.typed("undo")).this.unwrap();
            assert_eq!(stands(&b), had, "{way}");
            assert_eq!(names(&b), [POINT], "{way}");
        }
    }

    #[test]
    fn a_restore_outside_the_sparse_part_comes_there_marked_and_an_undo_takes_it_back() {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let b = make(&weave, OUTSIDE);
        let had = stands(&b);
        assert!(!b.join("edited").exists() && had.0.contains("S edited"));
        let writer = weave.writer();
        let plan = weave.plan(|draft| plan(&weave, draft, OUTSIDE));
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        let (status, texts, _) = stands(&b);
        assert_eq!(texts[0].as_deref(), Some("two"));
        assert!(
            status.contains("M edited") && !status.contains("S edited"),
            "{status}"
        );

        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(stands(&b), had);
    }

    /// It was told to ignore the file after the set-aside was made.
    #[test]
    fn a_text_that_git_ignores_is_held_by_the_restore_point_alone() {
        const SECRET: &str = "made-up-secret";
        for is_dropped in [false, true] {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), &[]);
            let b = make(&weave, EDITS);
            std::fs::create_dir_all(b.join(".git/info")).unwrap();
            std::fs::write(b.join(".git/info/exclude"), "comes\n").unwrap();
            write(&b, &[("comes", Some(SECRET))]);
            let (seen, restores) = comes_back(&b, NAMED);
            let plan = weave.plan(|draft| restore(&weave, draft, &seen, &restores));
            let writer = weave.writer();
            writer.write(&plan, &weave.typed("write")).this.unwrap();
            let comes = || std::fs::read_to_string(b.join("comes")).unwrap();
            assert_eq!(comes(), "comes");
            assert!(has_in_store(&b, SECRET));
            if is_dropped {
                for name in names(&b) {
                    git(&b, &["update-ref", "-d", &point(&name)]);
                }
                git(&b, &["gc", "-q", "--prune=now"]);
                assert!(!has_in_store(&b, SECRET));
            }

            let kept = writer.finished(&weave.store("a")).unwrap();
            let undo = writer.taking_back(kept[0].as_ref().unwrap()).unwrap();
            let Err(none_back) = undo else {
                assert!(!is_dropped);
                let undone = writer.write(&undo.unwrap(), &weave.typed("undo"));
                undone.this.unwrap();
                assert_eq!(comes(), SECRET);
                assert_eq!(names(&b), [POINT]);
                git(&b, &["gc", "-q", "--prune=now"]);
                assert!(!has_in_store(&b, SECRET), "the file has it, and no store");
                continue;
            };
            assert!(is_dropped, "{none_back:?}");
            let NoneBack::For(not_back) = none_back else {
                panic!("{none_back:?}");
            };
            let [NotBack {
                change: Change::Checkout(_),
                why: WhyNotBack::Paths(paths),
            }] = &not_back[..]
            else {
                panic!("{not_back:?}");
            };
            assert!(paths[&"comes".into()].contains("the restore point"));
            let (reached, _) = writer.within_reach(kept[0].as_ref().unwrap());
            let takes = |draft: &mut Draft<CommitId>| {
                for change in &reached {
                    draft.takes_back(change.clone());
                }
            };
            let all = writer.snapshot().why_not_back(&takes).unwrap();
            let is_the_set_aside =
                |it: &NotBack| matches!(it.change, Change::Ref(_)) && it.why == WhyNotBack::NotKept;
            assert_eq!(all.iter().filter(|it| is_the_set_aside(it)).count(), 0);
            assert_eq!(comes(), "comes");
        }
    }

    #[test]
    fn a_restore_leaves_an_ignored_file_no_path_names_and_an_undo_leaves_it_too() {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let b = make(&weave, IGNORED);
        let had = stands(&b);
        let writer = weave.writer();
        let plan = weave.plan(|draft| plan(&weave, draft, IGNORED));
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        let (_, texts, _) = stands(&b);
        assert_eq!(texts[0].as_deref(), Some("two"));
        assert_eq!(texts[7].as_deref(), Some("mine"));
        let kept = names(&b).into_iter().find(|name| name == KEPT).unwrap();
        let held = git(&b, &["ls-tree", "-r", "--name-only", &point(&kept)]);
        assert!(!held.lines().any(|line| line == "env"), "{held}");

        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(stands(&b), had);
    }

    fn killed_on_and_back(way: &str) {
        in_files(|template| {
            make(template, way);
            let plan = format!("{RESTORED}{way}");
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, &plan, dies);
                assert!(stopped > 15, "{stopped} effects");
                undone_everywhere(template, &plan, dies);
            }
        });
    }

    #[test]
    fn a_restore_of_edits_killed_anywhere_on_and_back_ends_on_one_side() {
        killed_on_and_back(EDITS);
    }

    #[test]
    fn a_restore_that_leaves_a_conflict_killed_anywhere_on_and_back_ends_on_one_side() {
        killed_on_and_back(MERGED);
    }

    #[test]
    fn a_restore_leaves_an_ignored_file_no_path_names_and_all_else_killed_anywhere_ends_on_one_side(
    ) {
        killed_on_and_back(IGNORED);
    }

    #[test]
    fn a_restore_outside_the_sparse_part_killed_anywhere_on_and_back_ends_on_one_side() {
        killed_on_and_back(OUTSIDE);
    }

    #[test]
    fn a_restore_of_a_whole_checkout_killed_anywhere_on_and_back_ends_on_one_side() {
        killed_on_and_back(WHOLE);
    }

    /// Somebody clones into the place of a file between the kill and the next command.
    #[test]
    fn a_clone_made_since_the_kill_is_in_nobodys_way_and_stays() {
        in_files(|template| {
            make(template, EDITS);
            let plan = format!("{RESTORED}{EDITS}");
            for deed in [Deed::Write, Deed::Undo] {
                let written_first = matches!(deed, Deed::Undo);
                let file = if written_first { "goes" } else { "comes" };
                let met = AtomicUsize::new(0);
                until_through(|n| {
                    let dir = crate::tempdir().unwrap();
                    let mut case = Case::of(template, dir.path(), &plan, Dies::Rwv);
                    if written_first {
                        assert!(!case.killed(Deed::Write, usize::MAX));
                        case.changes = that_go_back(&case.changes);
                    }
                    if !case.killed(deed, n) {
                        return false;
                    }
                    let nest = case.weave.dir.join("b").join(file);
                    if nest.exists() || case.weave.entry_files().is_empty() {
                        return true;
                    }
                    std::fs::create_dir(&nest).unwrap();
                    git(&nest, &["init", "-q"]);
                    std::fs::write(nest.join("z"), "mine").unwrap();
                    met.fetch_add(1, Ordering::Relaxed);
                    let at = format!("{deed:?}, effect {n}");
                    let writer = case.the_next_commands(&at);
                    let went = case.weave.next(&writer);
                    let z = std::fs::read_to_string(nest.join("z"));
                    assert_eq!(z.unwrap(), "mine", "{at}: {went:?}");
                    std::fs::rename(&nest, case.dir.join("moved out")).unwrap();
                    case.the_next_command_ends_it(&at);
                    case.ended_at(None, &at);
                    true
                });
                assert!(met.into_inner() > 0, "{deed:?}");
            }
        });
    }
}
