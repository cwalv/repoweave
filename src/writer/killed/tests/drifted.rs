//! A checkout whose branch was moved from elsewhere: its index and files stand
//! as the commit before has them.

#[cfg(test)]
pub(super) mod tests {
    use super::super::beside::tests::{list, make_swept, tracked, with};
    use super::super::*;
    use crate::vcs::{OnDisk, Stands};

    /// What each commit has of a file, `None` where it has none.
    type Texts = [(&'static str, Option<&'static str>); 4];

    const OLD: Texts = [
        ("changed", Some("one\n\n\n\nedit = 0")),
        ("comes", None),
        ("goes", Some("goes")),
        ("later", Some("one")),
    ];
    const MOVED: Texts = [
        ("changed", Some("two\n\n\n\nedit = 0")),
        ("comes", Some("comes")),
        ("goes", None),
        ("later", Some("one")),
    ];
    const NEW: Texts = [
        ("changed", Some("three\n\n\n\nedit = 0")),
        ("comes", Some("comes")),
        ("goes", None),
        ("later", Some("two")),
    ];
    const EDIT: (&str, &str) = ("edit = 0", "edit = 1");

    fn make(weave: &Weave) -> PathBuf {
        let b = weave.dir.join("b");
        for (name, texts) in [("old", OLD), ("moved", MOVED), ("new", NEW)] {
            for (path, text) in texts {
                match text {
                    Some(text) => std::fs::write(b.join(path), text).unwrap(),
                    None => drop(std::fs::remove_file(b.join(path))),
                }
            }
            git(&b, &["add", "-A"]);
            git(&b, &["commit", "-q", "-m", name]);
            git(&b, &["update-ref", &format!("refs/x/{name}"), "HEAD"]);
            make_swept(&b, name);
        }
        list(weave);
        git(&b, &["reset", "-q", "--hard", "refs/x/old"]);
        git(&b, &["update-ref", "refs/heads/main", "refs/x/moved"]);
        b
    }

    /// The old commit's texts stand, and `edits` in the files besides.
    fn otherwise(b: &Path, edits: bool) -> Otherwise {
        let mut otherwise = Otherwise::default();
        for ((path, old), (_, new)) in OLD.into_iter().zip(NEW) {
            let stands = |text: Option<&str>| {
                let is = |text: &str| tracked(b, text);
                let edited = |text: &str| match edits && path == "changed" {
                    true => is(&with(EDIT, text)),
                    false => is(text),
                };
                let (index, file) = (text.and_then(is), text.and_then(edited));
                Stands {
                    index,
                    file: file.map(OnDisk::Recorded),
                }
            };
            otherwise.taken_up.insert(path.into(), stands(old));
            if edits && path == "changed" {
                otherwise.comes_to.insert(path.into(), stands(new));
            }
        }
        otherwise
    }

    pub(in super::super) fn brings(weave: &Weave, draft: &mut Draft<CommitId>, to: &str) {
        let otherwise = otherwise(&weave.dir.join("b"), false);
        weave.brings_clone(draft, "b", to, otherwise);
    }

    fn made() -> (tempfile::TempDir, Weave, PathBuf) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let b = make(&weave);
        (dir, weave, b)
    }

    fn status(b: &Path) -> String {
        git(b, &["status", "--porcelain"])
    }

    #[test]
    fn what_a_moved_branch_left_behind_comes_along_with_a_commit_or_alone_and_goes_back() {
        for to in ["new", "moved"] {
            let (_dir, weave, b) = made();
            let before = status(&b);
            assert!(before.contains("changed"), "{before}");
            let plan = weave.plan(|draft| brings(&weave, draft, to));
            let writer = weave.writer();
            let logged = || {
                git(&b, &["log", "-g", "--format=%H", "HEAD"])
                    .lines()
                    .count()
            };
            let had = logged();
            writer.write(&plan, &weave.typed("write")).this.unwrap();
            assert_eq!(logged() - had, usize::from(to == "new"));
            assert_eq!(status(&b), "", "{to}");
            let tip = git(&b, &["rev-parse", "HEAD"]);
            assert_eq!(tip, weave.commit("b", to).as_str());

            let kept = writer.finished(&weave.store("a")).unwrap();
            let undo = writer
                .taking_back(kept[0].as_ref().unwrap())
                .unwrap()
                .unwrap();
            writer.write(&undo, &weave.typed("undo")).this.unwrap();
            assert_eq!(status(&b), before, "{to}");
        }
    }

    #[test]
    fn the_commit_it_stayed_on_is_held_so_that_it_goes_back_when_nothing_else_has_it() {
        let (_dir, weave, b) = made();
        let before = status(&b);
        let plan = weave.plan(|draft| brings(&weave, draft, "moved"));
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        let moved = weave.commit("b", "moved");
        git(&b, &["reset", "-q", "--hard", "refs/x/old"]);
        for name in ["moved", "new", "swept-moved", "swept-new"] {
            git(&b, &["update-ref", "-d", &format!("refs/x/{name}")]);
        }
        let now = ["--expire=now", "--expire-unreachable=now"];
        git(&b, &["reflog", "expire", now[0], now[1], "HEAD", "main"]);
        git(&b, &["update-ref", "-d", "ORIG_HEAD"]);
        git(&b, &["gc", "-q", "--prune=now"]);
        git(&b, &["reset", "-q", "--hard", moved.as_str()]);

        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(status(&b), before);
    }

    #[test]
    fn a_persons_edit_in_what_was_left_behind_stays_beside_the_new_commit() {
        let (_dir, weave, b) = made();
        let [old, new] = [OLD, NEW].map(|texts| with(EDIT, texts[0].1.unwrap()));
        std::fs::write(b.join("changed"), old).unwrap();
        let otherwise = otherwise(&b, true);
        let plan = weave.plan(|draft| weave.brings_clone(draft, "b", "new", otherwise.clone()));
        weave
            .writer()
            .write(&plan, &weave.typed("write"))
            .this
            .unwrap();
        assert_eq!(std::fs::read_to_string(b.join("changed")).unwrap(), new);
        assert_eq!(status(&b), "M changed");
    }

    /// Without what stands there being named, it's a person's.
    #[test]
    fn a_checkout_left_behind_is_brought_along_only_where_its_texts_are_named() {
        let (_dir, weave, b) = made();
        let before = status(&b);
        std::fs::write(b.join("changed"), "somebody's").unwrap();
        let planned = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
            brings(&weave, &mut draft, "moved");
            Ok(Planned::Plan(draft))
        });
        let Planned::Refused(why) = planned.unwrap() else {
            panic!("it was planned");
        };
        assert!(why.contains("changed: it was changed"), "{why}");
        assert_ne!(status(&b), before);
    }

    /// Without a commit no ref of ours is locked, so a branch may move again right
    /// up to the end.
    #[test]
    fn a_branch_moved_again_meanwhile_is_named_or_leaves_the_checkout_whole_where_it_led() {
        let (_dir, template, _) = made();
        let mut refused = 0;
        for moment in 0.. {
            let dir = crate::tempdir().unwrap();
            let weave = template.copied(&dir.path().join("weave"));
            let b = weave.dir.join("b");
            let stands = || {
                let text = |path| std::fs::read_to_string(b.join(path)).ok();
                let staged = git(&b, &["ls-files", "-s"]);
                (OLD.map(|(path, _)| text(path)), staged)
            };
            let before = stands();
            let plan = weave.plan(|draft| brings(&weave, draft, "moved"));
            let effects = Cell::new(0);
            let watch = Before(|_: &str| {
                if effects.replace(effects.get() + 1) == moment {
                    git(&b, &["update-ref", "refs/heads/main", "refs/x/new"]);
                }
            });
            let writer = weave.watched(&watch);
            let went = writer.write(&plan, &weave.typed("write")).this;
            if effects.get() <= moment {
                break;
            }
            let new = weave.commit("b", "new");
            assert_eq!(git(&b, &["rev-parse", "main"]), new.as_str());
            if let Err(why) = went {
                refused += 1;
                assert_eq!(stands(), before, "before effect {moment}: {why}");
                assert!(why.to_string().contains("main"), "{moment}: {why}");
            } else {
                let has = MOVED.map(|(_, text)| text.map(str::to_owned));
                assert_eq!(stands().0, has, "before effect {moment}");
                let moved = ["diff", "--cached", "--name-only", "refs/x/moved"];
                assert_eq!(git(&b, &moved), "", "before effect {moment}");
            }
        }
        assert!(refused > 0);
    }

    /// What moved the branch is no part of what the run does, so that it moves
    /// again takes nothing back.
    #[test]
    fn what_a_killed_run_brings_along_comes_whole_though_the_branch_was_moved_again() {
        in_files(|template| {
            make(template);
            let plan = format!("{DRIFTED}moved");
            let open = AtomicUsize::new(0);
            until_through(|n| {
                let dir = crate::tempdir().unwrap();
                let case = Case::of(template, dir.path(), &plan, Dies::Rwv);
                if !case.killed(Deed::Write, n) {
                    return false;
                }
                case.wait_for_git();
                let is_open = !case.weave.entry_files().is_empty();
                open.fetch_add(usize::from(is_open), Ordering::SeqCst);
                let came = is_open || case.sides() == [Side::To];
                let b = case.weave.dir.join("b");
                git(&b, &["update-ref", "refs/heads/main", "refs/x/new"]);
                let went = case.weave.next(&case.weave.writer());
                assert!(went.this.is_ok(), "effect {n}: {went:?}");
                let whole = ["refs/x/old", "refs/x/moved"][usize::from(came)];
                let staged = git(&b, &["diff", "--cached", "--name-only", whole]);
                let edited = git(&b, &["diff", "--name-only"]);
                assert_eq!([staged, edited], ["", ""], "effect {n}: {went:?}");
                true
            });
            assert!(open.into_inner() > 0);
        });
    }

    #[test]
    fn a_checkout_left_behind_killed_anywhere_on_and_back_ends_on_one_side() {
        in_files(|template| {
            make(template);
            for to in ["moved", "new"] {
                let plan = format!("{DRIFTED}{to}");
                for dies in [Dies::Rwv, Dies::GitToo] {
                    let stopped = killed_everywhere(template, &plan, dies);
                    assert!(stopped > 20, "{stopped} effects");
                    undone_everywhere(template, &plan, dies);
                }
            }
        });
    }
}
