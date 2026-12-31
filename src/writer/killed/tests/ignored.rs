//! A file that git ignores in one commit and has in the other, with the very text that
//! has: it stands where it is while its checkout goes there and back.

#[cfg(test)]
pub(super) mod tests {
    use super::super::beside::tests::{list, make_swept};
    use super::super::*;
    use crate::plan::linked::On;
    use crate::plan::{Commit, NewCommit, PlannedTree};
    use crate::vcs::{OnDisk, RawRefName, Stands, Tracked, TreeId, WriteBit};
    use crate::whose::change::{BranchAt, CheckoutAt};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use WriteBit::{ReadOnly, Writable};

    /// Each with what stands there, which is what git writes of it.
    const FILES: [(&str, &str); 2] = [("in/crlf", "one\r\ntwo\r\n"), ("lock", "one\ntwo\n")];
    const ATTRIBUTES: &str = "* -text\nin/crlf text eol=crlf\n";
    const MODE: u32 = 0o600;

    /// The clone "b" on "ignores", beside a branch "tracks" that has [`FILES`].
    fn make(weave: &Weave) -> PathBuf {
        let b = weave.dir.join("b");
        let commits = |name: &str| {
            git(&b, &["add", "."]);
            git(&b, &["commit", "-q", "-m", name]);
            git(&b, &["update-ref", &format!("refs/x/{name}"), "HEAD"]);
            make_swept(&b, name);
        };
        std::fs::write(b.join(".gitattributes"), ATTRIBUTES).unwrap();
        std::fs::write(b.join(".gitignore"), "in/\nlock\n").unwrap();
        commits("ignores");
        git(&b, &["switch", "-q", "-c", "tracks"]);
        std::fs::remove_file(b.join(".gitignore")).unwrap();
        std::fs::create_dir(b.join("in")).unwrap();
        for (path, text) in FILES {
            std::fs::write(b.join(path), text).unwrap();
        }
        commits("tracks");
        git(&b, &["switch", "-q", "main"]);
        std::fs::create_dir(b.join("in")).unwrap();
        for (path, text) in FILES {
            std::fs::write(b.join(path), text).unwrap();
            std::fs::set_permissions(b.join(path), PermissionsExt::from_mode(MODE)).unwrap();
        }
        list(weave);
        b
    }

    fn made() -> (tempfile::TempDir, Weave, PathBuf) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let b = make(&weave);
        (dir, weave, b)
    }

    /// As git records each now, which it keeps out of the index.
    fn as_they_stand(b: &Path) -> Otherwise {
        let mut otherwise = Otherwise::default();
        for (path, _) in FILES {
            let is_program = b.join(path).metadata().unwrap().mode() & 0o100 != 0;
            let mode = if is_program { "100755" } else { "100644" };
            let file = Tracked {
                mode: mode.to_owned(),
                id: git(b, &["hash-object", "-w", path]),
            };
            let stands = Stands {
                index: None,
                file: Some(OnDisk::Recorded(file)),
            };
            otherwise.taken_up.insert(path.into(), stands);
        }
        otherwise
    }

    fn switched(weave: &Weave, draft: &mut Draft<CommitId>, bit: WriteBit) {
        let at = CheckoutAt(weave.dir.join("b"));
        let (store, branch) = (weave.store("b"), RawRefName::new("tracks"));
        let on = On::Standing(BranchAt { store, branch });
        let (leaves, otherwise) = (weave.head_of(&at, "b"), as_they_stand(&at.0));
        draft.switches_otherwise(at, leaves, on, bit, otherwise);
    }

    pub(in super::super) fn switches(weave: &Weave, draft: &mut Draft<CommitId>) {
        switched(weave, draft, Writable);
    }

    pub(in super::super) fn stand(weave: &Weave, at: &str) {
        for (path, text) in FILES {
            let file = weave.dir.join("b").join(path);
            let stands = std::fs::read_to_string(&file).unwrap_or_default();
            assert_eq!(stands, text, "{at}: {path}");
            let mode = file.metadata().unwrap().mode() & 0o777;
            assert_eq!(mode, MODE, "{at}: {path}");
        }
    }

    fn status(b: &Path) -> String {
        git(b, &["status", "--porcelain", "--ignored"])
    }

    #[test]
    fn an_ignored_file_with_the_new_commits_text_is_tracked_there_and_ignored_again_after() {
        let (_dir, weave, b) = made();
        let files = || FILES.map(|(path, _)| b.join(path).metadata().unwrap().ino());
        let (before, were) = (status(&b), files());
        assert_eq!(before, "!! in/\n!! lock");
        let plan = weave.plan(|draft| switches(&weave, draft));
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        assert_eq!(git(&b, &["rev-parse", "--abbrev-ref", "HEAD"]), "tracks");
        assert_eq!(status(&b), "");
        assert_eq!(git(&b, &["ls-files", "in", "lock"]), "in/crlf\nlock");
        stand(&weave, "there");

        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer.taking_back(kept[0].as_ref().unwrap()).unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(git(&b, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
        assert_eq!((status(&b), files()), (before, were));
        stand(&weave, "back");
    }

    fn why_refused(weave: &Weave, bit: WriteBit) -> String {
        let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
            switched(weave, &mut draft, bit);
            Ok(Planned::Plan(draft))
        };
        match planned(&weave.writer().snapshot(), &planner).unwrap() {
            Planned::Refused(why) => why,
            other => panic!("{other:?}"),
        }
    }

    type Does<'t> = &'t dyn Fn(&Path);

    #[test]
    fn an_ignored_file_that_is_not_as_git_would_write_it_is_refused_by_name_and_stays() {
        let puts = |b: &Path, path: &str, text: &str| std::fs::write(b.join(path), text).unwrap();
        let nothing: Does<'_> = &|_| ();
        let cases: [(&str, WriteBit, Does<'_>); 5] = [
            ("lock", Writable, &|b| puts(b, "lock", "a person's\n")),
            ("in/crlf", Writable, &|b| puts(b, "in/crlf", "one\ntwo\n")),
            ("lock", Writable, &|b| {
                let mode = PermissionsExt::from_mode(0o700);
                std::fs::set_permissions(b.join("lock"), mode).unwrap();
            }),
            ("lock", Writable, &|b| {
                std::fs::create_dir_all(b.join(".git/info")).unwrap();
                puts(b, ".git/info/attributes", "lock filter=fails\n");
                git(b, &["config", "filter.fails.smudge", "false"]);
                git(b, &["config", "filter.fails.required", "true"]);
                git(b, &["config", "filter.fails.clean", "cat"]);
            }),
            ("in/crlf", ReadOnly, nothing),
        ];
        for (n, (path, bit, does)) in cases.into_iter().enumerate() {
            let (_dir, weave, b) = made();
            does(&b);
            let texts = || FILES.map(|(path, _)| std::fs::read(b.join(path)).unwrap());
            let before = (status(&b), texts());
            let why = why_refused(&weave, bit);
            assert!(
                why.contains(&format!("git is told to ignore {path},")),
                "{n}: {why}"
            );
            assert_eq!((status(&b), texts()), before, "{n}");
            assert_eq!(git(&b, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
        }
    }

    /// Git has no such word: to it what is ignored may go.
    #[test]
    fn gits_own_switch_writes_over_the_ignored_file_that_ours_is_refused_for() {
        let (_dir, weave, b) = made();
        let read = || std::fs::read_to_string(b.join("lock")).unwrap();
        std::fs::write(b.join("lock"), "a person's\n").unwrap();
        why_refused(&weave, Writable);
        assert_eq!(read(), "a person's\n");
        git(&b, &["switch", "-q", "tracks"]);
        assert_eq!(read(), "one\ntwo\n");
    }

    #[test]
    fn an_ignored_file_whose_text_only_a_commit_of_the_plans_own_has_is_not_taken_in() {
        let (_dir, weave, b) = made();
        let planner = |_: &Snapshot<'_>, mut draft: Draft<Commit>| {
            let tree = git(&b, &["rev-parse", "refs/x/tracks^{tree}"]);
            let new = draft.commit(NewCommit {
                store: weave.store("b"),
                parents: vec![weave.commit("b", "ignores").into()],
                message: "takes it in".to_owned(),
                tree: PlannedTree {
                    planned: TreeId::from_object_name(&tree),
                    pins: Vec::new(),
                },
            });
            let at = CheckoutAt(b.clone());
            let head = weave.head_of(&at, "b");
            draft.brings_otherwise(at, head, new, Writable, &[], as_they_stand(&b));
            Ok(Planned::Plan(draft))
        };
        let went = planned(&weave.writer().snapshot(), &planner).unwrap();
        assert!(
            matches!(&went, Planned::Refused(why) if why.contains("told to ignore in/crlf,")),
            "{went:?}"
        );
    }

    #[test]
    fn an_ignored_file_that_changes_between_plan_and_write_keeps_all_where_it_is() {
        let (_dir, weave, b) = made();
        let plan = weave.plan(|draft| switches(&weave, draft));
        std::fs::write(b.join("lock"), "a person's\n").unwrap();
        let before = status(&b);
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        let Err(NotWritten::Moved(what)) = went else {
            panic!("{went:?}");
        };
        assert!(what.concat().contains("lock: it was changed"), "{what:?}");
        assert_eq!(status(&b), before);
        let text = std::fs::read_to_string(b.join("lock")).unwrap();
        assert_eq!(text, "a person's\n");
        assert_eq!(git(&b, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    }

    #[test]
    fn an_ignored_file_killed_anywhere_on_and_back_stands_as_it_stood() {
        in_files(|template| {
            make(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, IGNORED, dies);
                assert!(stopped > 10, "{stopped} effects");
                undone_everywhere(template, IGNORED, dies);
            }
        });
    }
}
