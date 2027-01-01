//! A checkout that stays on its commit, where only the index or a file changes:
//! somebody typed and staged what rwv takes back, beside edits of theirs.

#[cfg(test)]
pub(super) mod tests {
    use super::super::beside::tests::{list, make_swept, tracked, with};
    use super::super::*;
    use crate::vcs::{OnDisk, Stands};

    const COMMITTED: &str = "ours = 1\n\n\n\nstaged = 0\n\n\n\nedited = 0";
    const TYPED: (&str, &str) = ("ours = 1", "ours = 0");
    const STAGED: (&str, &str) = ("staged = 0", "staged = 1");
    const EDITED: (&str, &str) = ("edited = 0", "edited = 1");

    /// What the person changed in the index and in the file. Of the last one no
    /// text in the index is to change.
    type Changed = &'static [(&'static str, &'static str)];
    const FILES: [(&str, [Changed; 2]); 5] = [
        ("beside", [&[TYPED], &[TYPED, EDITED]]),
        ("both", [&[TYPED, STAGED], &[TYPED, STAGED, EDITED]]),
        ("only-index", [&[TYPED], &[]]),
        ("staged", [&[TYPED], &[TYPED]]),
        ("only-file", [&[], &[TYPED, EDITED]]),
    ];

    fn text_of(changed: Changed) -> String {
        let text = COMMITTED.to_owned();
        changed
            .iter()
            .fold(text, |text, change| with(*change, &text))
    }

    fn make(weave: &Weave) -> PathBuf {
        let b = weave.dir.join("b");
        for (path, _) in FILES {
            std::fs::write(b.join(path), COMMITTED).unwrap();
        }
        git(&b, &["add", "."]);
        git(&b, &["commit", "-q", "-m", "committed"]);
        git(&b, &["update-ref", "refs/x/committed", "HEAD"]);
        std::fs::write(b.join("further"), "further").unwrap();
        git(&b, &["add", "further"]);
        git(&b, &["commit", "-q", "-m", "further"]);
        git(&b, &["update-ref", "refs/x/further", "HEAD"]);
        git(&b, &["reset", "-q", "--hard", "HEAD~1"]);
        make_swept(&b, "committed");
        list(weave);
        for (path, [index, file]) in FILES {
            std::fs::write(b.join(path), text_of(index)).unwrap();
            git(&b, &["add", path]);
            std::fs::write(b.join(path), text_of(file)).unwrap();
        }
        b
    }

    /// What a planner says to have rwv's part read as committed again, in every
    /// file or in the one whose index has it so.
    pub(in super::super) fn says_ours(weave: &Weave, draft: &mut Draft<CommitId>, plan: &str) {
        let b = weave.dir.join("b");
        let mut otherwise = Otherwise::default();
        for (path, texts) in FILES {
            if plan == FILE_ALONE && path != "only-file" {
                continue;
            }
            let stands = |of: &dyn Fn(String) -> String| {
                let [index, file] = texts.map(|text| tracked(&b, &of(text_of(text))));
                Stands {
                    index,
                    file: file.map(OnDisk::Recorded),
                }
            };
            otherwise.taken_up.insert(path.into(), stands(&|text| text));
            let ours = stands(&|text| text.replace(TYPED.1, TYPED.0));
            otherwise.comes_to.insert(path.into(), ours);
        }
        let to = match plan {
            INDEX_FURTHER => "further",
            _ => "committed",
        };
        weave.brings_clone(draft, "b", to, otherwise);
    }

    fn texts(b: &Path) -> Vec<[String; 2]> {
        let of = |(path, _): (&str, _)| {
            let index = git(b, &["cat-file", "blob", &format!(":{path}")]);
            [index, std::fs::read_to_string(b.join(path)).unwrap()]
        };
        FILES.into_iter().map(of).collect()
    }

    #[test]
    fn what_was_staged_goes_and_an_edit_beside_it_stays_without_a_commit() {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let b = make(&weave);
        let had = texts(&b);
        let logged = || git(&b, &["log", "-g", "--format=%H %gs", "HEAD"]);
        let log = logged();
        let plan = weave.plan(|draft| says_ours(&weave, draft, INDEX_ALONE));
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        let ours = |text: &String| text.replace(TYPED.1, TYPED.0);
        let expected: Vec<_> = had.iter().map(|texts| texts.each_ref().map(ours)).collect();
        assert_eq!(texts(&b), expected);
        let status = git(&b, &["status", "--porcelain"]);
        assert_eq!(status, "M beside\nMM both\n M only-file");
        assert_eq!(logged(), log);

        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(texts(&b), had);
    }

    #[test]
    fn an_index_or_a_file_that_changes_alone_killed_anywhere_on_and_back_ends_on_one_side() {
        in_files(|template| {
            make(template);
            for plan in [INDEX_ALONE, FILE_ALONE] {
                for dies in [Dies::Rwv, Dies::GitToo] {
                    let stopped = killed_everywhere(template, plan, dies);
                    assert!(stopped > 10, "{stopped} effects");
                    undone_everywhere(template, plan, dies);
                }
            }
        });
    }

    /// Killed once `is_it` is so, with the lock removed as git tells them to.
    fn killed_and_unlocked(
        template: &Weave,
        plan: &str,
        is_it: impl Fn(&Path) -> bool,
    ) -> (tempfile::TempDir, Case, PathBuf) {
        let at = |case: &Case| case.weave.dir.join("b");
        let stands = |case: &Case| !case.weave.entry_files().is_empty() && is_it(&at(case));
        let (dir, case) = killed_where(template, plan, Dies::Rwv, stands);
        let b = at(&case);
        std::fs::remove_file(b.join(".git/index.lock")).unwrap();
        (dir, case, b)
    }

    #[test]
    fn an_edit_that_lay_aside_as_they_committed_what_the_run_wrote_is_kept_and_named() {
        in_files(|template| {
            make(template);
            let [_, had] = FILES[4].1.map(text_of);
            let ours = had.replace(TYPED.1, TYPED.0);
            let file = |b: &Path| std::fs::read_to_string(b.join("only-file")).unwrap_or_default();
            let (_dir, case, b) = killed_and_unlocked(template, FILE_ALONE, |b| file(b) == ours);
            git(&b, &["commit", "-q", "-a", "-m", "theirs"]);

            let went = case.weave.next(&case.weave.writer());

            assert_eq!(file(&b), ours);
            let aside = went.before.iter().flat_map(|ended| &ended.still_aside);
            let aside: Vec<_> = aside
                .map(|at| std::fs::read_to_string(at).unwrap())
                .collect();
            assert_eq!(aside, [had], "{went:?}");
        });
    }

    #[test]
    fn what_was_staged_before_the_run_is_staged_again_where_it_goes_back() {
        in_files(|template| {
            make(template);
            let [had, _] = FILES[1].1.map(text_of);
            let ours = had.replace(TYPED.1, TYPED.0);
            let staged = |b: &Path| git(b, &["cat-file", "blob", ":both"]);
            let (_dir, case, b) =
                killed_and_unlocked(template, INDEX_FURTHER, |b| staged(b) == ours);
            std::fs::write(b.join("mine"), "mine").unwrap();
            git(&b, &["add", "mine"]);
            git(&b, &["commit", "-q", "-m", "theirs", "--", "mine"]);

            let went = case.weave.next(&case.weave.writer());

            assert_eq!(staged(&b), had, "{went:?}");
            assert_eq!(went.before[0].way, Way::Back, "{went:?}");
        });
    }

    /// Every index in a folder aside of the first clone's checkouts.
    fn indexes_aside(weave: &Weave) -> Vec<PathBuf> {
        let mut files = below(&weave.store("a").0.join("worktrees"));
        files.retain(|at| at.ends_with("index") && crate::writer::is_aside(at));
        files
    }

    /// Somebody cleaned the folder aside, and the next command, which makes the index
    /// anew, is killed as well: once it's copied, in the middle of that, and later.
    #[test]
    fn an_index_that_a_second_kill_leaves_half_made_is_made_once_more() {
        in_files(|template| {
            let member = |weave: &Weave| weave.member().0;
            std::fs::write(member(template).join("marked"), "marked").unwrap();
            git(&member(template), &["add", "marked"]);
            let plan = name_of(&[Kind::Checkout]);
            let has_entry = |case: &Case| !case.weave.entry_files().is_empty();
            let cleaned = |stop: usize| {
                let (dir, case) = killed_at(template, &plan, Dies::Rwv, stop);
                let mut aside = indexes_aside(&case.weave);
                aside.retain(|at| at.ends_with("new/index"));
                assert_eq!(aside.len(), 1, "{aside:?}");
                std::fs::remove_file(&aside[0]).unwrap();
                (dir, case)
            };
            let (stop, _) = first_killed_where(template, &plan, Dies::Rwv, has_entry);
            let (_dir, case) = cleaned(stop);
            let effects = RefCell::new(Vec::new());
            let names = Before(|what: &str| effects.borrow_mut().push(what.to_owned()));
            let went = case.weave.next(&case.weave.watched(&names));
            assert!(went.this.is_ok(), "{went:?}");
            let copied = effects
                .borrow()
                .iter()
                .position(|it| it == "copy the index");
            let copied = copied.unwrap() + 1;

            for (after, is_half) in [(1, false), (1, true), (2, false), (3, false)] {
                let at = format!("{after} after the copy, half of it: {is_half}");
                let (_dir, case) = cleaned(stop);
                assert!(case.killed(Deed::Next, copied + after), "{at}");
                for half in indexes_aside(&case.weave).iter().filter(|_| is_half) {
                    let text = std::fs::read(half).unwrap();
                    std::fs::write(half, &text[..text.len() / 2]).unwrap();
                }
                case.the_next_command_ends_it(&at);
                case.all_are(&Side::To, &at);
                let staged = ["diff", "--cached", "--name-only"];
                assert_eq!(git(&member(&case.weave), &staged), "marked", "{at}");
            }
        });
    }

    #[test]
    fn a_text_a_person_stages_or_saves_at_any_moment_stands_or_is_named() {
        let dir = crate::tempdir().unwrap();
        let template = Weave::make(&dir.path().join("weave"), &[]);
        make(&template);
        for stages in [false, true] {
            let mut done = 0;
            for moment in 0.. {
                let dir = crate::tempdir().unwrap();
                let weave = template.copied(&dir.path().join("weave"));
                let b = weave.dir.join("b");
                let plan = weave.plan(|draft| says_ours(&weave, draft, INDEX_ALONE));
                let theirs = tracked(&b, "theirs").unwrap().id;
                let (effects, is_done) = (Cell::new(0), Cell::new(false));
                let watch = Before(|_: &str| {
                    if effects.replace(effects.get() + 1) != moment {
                        return;
                    }
                    is_done.set(match stages {
                        false => std::fs::write(b.join("beside"), "theirs").is_ok(),
                        true => {
                            let entry = format!("100644,{theirs},beside");
                            let args = ["update-index", "--cacheinfo", &entry];
                            let mut git = crate::test_env::command("git");
                            let out = git.args(args).current_dir(&b).output().unwrap();
                            out.status.success()
                        }
                    });
                });
                let writer = weave.watched(&watch);
                let went = writer.write(&plan, &weave.typed("write")).this;
                if effects.get() <= moment {
                    break;
                }
                done += usize::from(is_done.get());
                let [index, file] = texts(&b).swap_remove(0);
                let said = format!("{went:?}");
                let is_theirs =
                    |at: &str| std::fs::read_to_string(at).is_ok_and(|text| text == "theirs");
                let stands = match stages {
                    true => index == "theirs",
                    false => file == "theirs" || said.split('"').any(is_theirs),
                };
                assert!(stands || !is_done.get(), "before effect {moment}: {said}");
            }
            assert!(done > 5, "{done}");
        }
    }
}
