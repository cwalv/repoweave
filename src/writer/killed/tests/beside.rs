//! A person's edit in a file that a commit of rwv's changes too: the commit has
//! rwv's part alone, and theirs stays where it was, staged or not.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::plan::linked::On;
    use crate::plan::{Commit, NewCommit, PlannedTree};
    use crate::vcs::{OnDisk, RawRefName, Stands, Tracked, TreeId, WriteBit};
    use crate::whose::change::{BranchAt, CheckoutAt};

    /// The first is what a commit has. Of each file, what the person staged of
    /// theirs and what they have in the file.
    const COMMITTED: &str = "ours = 0\n\n\n\nstaged = 0\n\n\n\nedited = 0";
    const STAGED: (&str, &str) = ("staged = 0", "staged = 1");
    const EDITED: (&str, &str) = ("edited = 0", "edited = 1");
    const OURS: (&str, &str) = ("ours = 0", "ours = 1");
    const FILES: [(&str, [bool; 2]); 4] = [
        ("both", [true, true]),
        ("clean", [false, false]),
        ("edited", [false, true]),
        ("staged", [true, false]),
    ];

    pub(in super::super) fn with((from, to): (&str, &str), text: &str) -> String {
        assert!(text.contains(from), "{text}");
        text.replace(from, to)
    }

    fn id_of(b: &Path, text: &str) -> String {
        let file = b.join(".git/a-text");
        std::fs::write(&file, text).unwrap();
        git(b, &["hash-object", "-w", file.to_str().unwrap()])
    }

    pub(in super::super) fn tracked(b: &Path, text: &str) -> Option<Tracked> {
        let mode = "100644".to_owned();
        let id = id_of(b, text);
        Some(Tracked { mode, id })
    }

    /// The clone "b" one commit behind rwv's change, and one behind a commit that
    /// has none of [`FILES`], with the person's in them. After each commit there
    /// is one that only changes "f".
    pub(in super::super) fn make(weave: &Weave) -> PathBuf {
        let b = weave.dir.join("b");
        let commits = |name: &str, text: &str| {
            for (path, _) in FILES {
                std::fs::write(b.join(path), text).unwrap();
            }
            git(&b, &["add", "."]);
            git(&b, &["commit", "-q", "-m", name]);
            git(&b, &["update-ref", &format!("refs/x/{name}"), "HEAD"]);
            make_swept(&b, name);
        };
        commits("committed", COMMITTED);
        commits("ours", &with(OURS, COMMITTED));
        git(&b, &["reset", "-q", "--hard", "refs/x/committed"]);
        git(
            &b,
            &[&["rm", "-q"], &FILES.map(|(path, _)| path)[..]].concat(),
        );
        git(&b, &["commit", "-q", "-m", "untracked"]);
        git(&b, &["update-ref", "refs/x/untracked", "HEAD"]);
        make_swept(&b, "untracked");
        git(&b, &["reset", "-q", "--hard", "refs/x/committed"]);
        for (path, [staged, edited]) in FILES {
            let mut text = COMMITTED.to_owned();
            if staged {
                text = with(STAGED, &text);
                std::fs::write(b.join(path), &text).unwrap();
                git(&b, &["add", path]);
            }
            if edited {
                std::fs::write(b.join(path), with(EDITED, &text)).unwrap();
            }
        }
        list(weave);
        b
    }

    /// A commit after `name`, which is here, that only changes "f".
    pub(in super::super) fn make_swept(b: &Path, name: &str) {
        std::fs::write(b.join("f"), name).unwrap();
        git(b, &["commit", "-q", "-a", "-m", "swept"]);
        git(b, &["update-ref", &format!("refs/x/swept-{name}"), "HEAD"]);
        git(b, &["reset", "-q", "--hard", &format!("refs/x/{name}")]);
    }

    pub(in super::super) fn list(weave: &Weave) {
        let listed = [
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/x",
        ];
        let listed = git(&weave.dir.join("b"), &listed);
        std::fs::write(weave.dir.join("b-commits"), listed).unwrap();
    }

    /// What a planner does that has read what the person has: rwv's change goes
    /// into each text by itself.
    fn otherwise(b: &Path) -> Otherwise {
        let mut otherwise = Otherwise::default();
        for (path, _) in FILES {
            let staged = git(b, &["cat-file", "blob", &format!(":{path}")]);
            let edited = std::fs::read_to_string(b.join(path)).unwrap();
            let stands = |of: &dyn Fn(&str) -> String| Stands {
                index: tracked(b, &of(&staged)),
                file: tracked(b, &of(&edited)).map(OnDisk::Recorded),
            };
            let now = stands(&str::to_owned);
            otherwise.taken_up.insert(path.into(), now);
            let then = stands(&|text| with(OURS, text));
            otherwise.comes_to.insert(path.into(), then);
        }
        otherwise
    }

    /// Once rwv's part is in, nothing is left to do.
    pub(in super::super) fn brings_ours(weave: &Weave, draft: &mut Draft<CommitId>) {
        let otherwise = otherwise(&weave.dir.join("b"));
        weave.brings_clone(draft, "b", "ours", otherwise);
    }

    /// The files stay where they are, as the person has them.
    pub(in super::super) fn untracks(weave: &Weave, draft: &mut Draft<CommitId>) {
        let mut otherwise = otherwise(&weave.dir.join("b"));
        for (path, now) in &otherwise.taken_up {
            let (index, file) = (None, now.file.clone());
            let then = Stands { index, file };
            otherwise.comes_to.insert(path.clone(), then);
        }
        weave.brings_clone(draft, "b", "untracked", otherwise);
    }

    pub(in super::super) fn goes_and_comes(
        weave: &Weave,
        ends: [&str; 2],
    ) -> Result<(), NotWritten> {
        let at = git(&weave.dir.join("b"), &["rev-parse", "HEAD"]);
        let is_at = |name: &&str| weave.commit("b", name).as_str() == at;
        let name = ends.into_iter().find(is_at).unwrap();
        for to in [format!("swept-{name}"), name.to_owned()] {
            let plan = weave.plan(|draft| {
                weave.brings_clone(draft, "b", &to, Otherwise::default());
            });
            weave.writer().write(&plan, &weave.typed("other")).this?;
        }
        Ok(())
    }

    /// What the commit "start" has besides, each with what the person has there,
    /// which git doesn't track.
    const BESIDES: [(&str, &str, &str); 2] = [
        ("generated", "generated", "generated"),
        (
            "noted",
            "ours = 1\n\n\n\nedited = 0",
            "ours = 1\n\n\n\nedited = 1",
        ),
    ];

    /// As [`make`], with a commit "start" on top of rwv's change.
    pub(in super::super) fn make_start(weave: &Weave) {
        let b = make(weave);
        let theirs = FILES.map(|(path, _)| (path, std::fs::read(b.join(path)).unwrap()));
        let index = std::fs::read(b.join(".git/index")).unwrap();
        git(&b, &["reset", "-q", "--hard", "refs/x/ours"]);
        for (path, text, _) in BESIDES {
            std::fs::write(b.join(path), text).unwrap();
        }
        git(&b, &["add", "."]);
        git(&b, &["commit", "-q", "-m", "start"]);
        git(&b, &["update-ref", "refs/x/start", "HEAD"]);
        make_swept(&b, "start");
        git(&b, &["reset", "-q", "--hard", "refs/x/committed"]);
        std::fs::write(b.join(".git/index"), index).unwrap();
        for (path, text) in theirs {
            std::fs::write(b.join(path), text).unwrap();
        }
        for (path, _, text) in BESIDES {
            std::fs::write(b.join(path), text).unwrap();
        }
        list(weave);
    }

    /// To a new branch at "start". The edit in "edited" makes room for what that
    /// has, and every other stays.
    pub(in super::super) fn switches(weave: &Weave, draft: &mut Draft<CommitId>) {
        let at = CheckoutAt(weave.dir.join("b"));
        let mut otherwise = otherwise(&at.0);
        otherwise.comes_to.remove(&"edited".into());
        for (path, text, theirs) in BESIDES {
            let stands = |index| Stands {
                index,
                file: tracked(&at.0, theirs).map(OnDisk::Recorded),
            };
            otherwise.taken_up.insert(path.into(), stands(None));
            if text != theirs {
                let then = stands(tracked(&at.0, text));
                otherwise.comes_to.insert(path.into(), then);
            }
        }
        let store = weave.store("b");
        let branch = RawRefName::new("new");
        let on = On::New(BranchAt { store, branch }, weave.commit("b", "start"));
        let leaves = weave.head_of(&at, "b");
        draft.switches_otherwise(at, leaves, on, WriteBit::Writable, otherwise);
    }

    fn made() -> (tempfile::TempDir, Weave, PathBuf) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        let b = make(&weave);
        (dir, weave, b)
    }

    /// The person's part, staged and not, as git shows it.
    fn theirs(b: &Path) -> [String; 3] {
        let changed = |args: &[&str]| {
            let shown = git(b, &[&["diff", "-U0"], args].concat());
            let of_a_line = |line: &&str| ["-", "+"].iter().any(|sign| line.starts_with(sign));
            Vec::from_iter(shown.lines().filter(of_a_line)).join("\n")
        };
        let status = git(b, &["status", "--porcelain"]);
        [changed(&["--cached"]), changed(&[]), status]
    }

    #[test]
    fn a_persons_part_is_the_same_before_and_after_and_the_commit_has_ours_alone() {
        let (_dir, weave, b) = made();
        let before = theirs(&b);
        assert!(before[0].contains("staged = 1") && before[1].contains("edited = 1"));
        assert_eq!(before[2], "MM both\n M edited\nM  staged");
        let plan = weave.plan(|draft| brings_ours(&weave, draft));
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        assert_eq!(theirs(&b), before);
        let changed = git(&b, &["diff", "-U0", "HEAD~1", "HEAD", "--", "both"]);
        let changed: Vec<_> = changed.lines().skip(5).collect();
        assert_eq!(changed, ["-ours = 0", "+ours = 1"]);

        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(theirs(&b), before);
        assert!(!std::fs::read_to_string(b.join("both"))
            .unwrap()
            .contains(OURS.1));
    }

    #[test]
    fn a_persons_part_beside_ours_killed_anywhere_on_and_back_is_whole() {
        in_files(|template| {
            make(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, BESIDE, dies);
                assert!(stopped > 20, "{stopped} effects");
                undone_everywhere(template, BESIDE, dies);
            }
        });
    }

    #[test]
    fn a_switch_takes_a_persons_files_along_or_keeps_them_and_goes_back() {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        make_start(&weave);
        let b = weave.dir.join("b");
        let paths = ["both", "edited", "staged", "generated", "noted"];
        let texts = || paths.map(|path| std::fs::read_to_string(b.join(path)).unwrap());
        let (before, had) = (theirs(&b), texts());
        assert_eq!(
            before[2],
            "MM both\n M edited\nM  staged\n?? generated\n?? noted"
        );
        let plan = weave.plan(|draft| switches(&weave, draft));
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        let on = || git(&b, &["rev-parse", "--abbrev-ref", "HEAD"]);
        assert_eq!(on(), "new");
        assert_eq!(theirs(&b)[2], "MM both\n M noted\nM  staged");
        let [both, _, staged, generated, noted] = had.clone();
        let ours = |text: &str| with(OURS, text);
        let now = [
            ours(&both),
            ours(COMMITTED),
            ours(&staged),
            generated,
            noted,
        ];
        assert_eq!(texts(), now);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());

        let kept = writer.finished(&weave.store("a")).unwrap();
        let kept = kept[0].as_ref().unwrap();
        assert_eq!(kept.changes(), plan.changes());
        let undo = writer.taking_back(kept).unwrap().unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(on(), "main");
        assert_eq!((theirs(&b), texts()), (before, had));
        assert_eq!(weave.stands("b", "refs/heads/new"), None);
    }

    fn switches_killed(ends: impl Fn(&Weave, Dies)) {
        in_files(|template| {
            make_start(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                ends(template, dies);
            }
        });
    }

    #[test]
    fn a_switch_with_a_persons_files_killed_anywhere_ends_on_its_branch() {
        switches_killed(|template, dies| {
            let stopped = killed_everywhere(template, GOES_WITH_THEIRS, dies);
            assert!(stopped > 20, "{stopped} effects");
        });
    }

    #[test]
    fn a_switch_with_a_persons_files_killed_anywhere_on_the_way_back_is_undone_whole() {
        switches_killed(|template, dies| undone_everywhere(template, GOES_WITH_THEIRS, dies));
    }

    #[test]
    fn files_that_are_untracked_stay_as_the_person_has_them_and_are_tracked_again_on_the_way_back()
    {
        let (_dir, weave, b) = made();
        let texts = || FILES.map(|(path, _)| std::fs::read_to_string(b.join(path)).unwrap());
        let (before, had) = (theirs(&b), texts());
        let plan = weave.plan(|draft| untracks(&weave, draft));
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        assert_eq!(texts(), had);
        let status = git(&b, &["status", "--porcelain"]);
        assert_eq!(status, "?? both\n?? clean\n?? edited\n?? staged");
        let tip = git(&b, &["rev-parse", "HEAD"]);
        assert_eq!(tip, weave.commit("b", "untracked").as_str());

        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(texts(), had);
        assert_eq!(theirs(&b), before);
    }

    #[test]
    fn files_that_are_untracked_killed_anywhere_on_and_back_stay_as_the_person_has_them() {
        in_files(|template| {
            make(template);
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, UNTRACKED, dies);
                assert!(stopped > 10, "{stopped} effects");
                undone_everywhere(template, UNTRACKED, dies);
            }
        });
    }

    const LAYS: &str = "lay the texts of a checkout aside";

    fn planned_and_saved_again(times: usize) -> (Went<Planned<Option<Ended>>>, String, String) {
        let (_dir, weave, b) = made();
        let saves = Cell::new(0);
        let newest = std::cell::RefCell::new(String::new());
        let watch = Before(|what: &str| {
            if what == LAYS && saves.get() < times {
                saves.set(saves.get() + 1);
                let edited = format!("edited = again {}", saves.get());
                let text = std::fs::read_to_string(b.join("edited")).unwrap();
                let text = text.replace("edited = ", &format!("{edited} "));
                std::fs::write(b.join("edited"), &text).unwrap();
                newest.replace(text);
            }
        });
        let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
            brings_ours(&weave, &mut draft);
            Ok(Planned::Plan(draft))
        };
        let writer = weave.watched(&watch);
        let went = writer.write_planned(&planner, &weave.typed("write"));
        let stands = std::fs::read_to_string(b.join("edited")).unwrap();
        (went, stands, newest.take())
    }

    #[test]
    fn a_file_saved_once_more_before_the_write_is_planned_anew_and_goes_through_whole() {
        let (went, stands, newest) = planned_and_saved_again(1);
        assert!(
            matches!(went.this, Ok(Planned::Plan(Some(_)))),
            "{:?}",
            went.this
        );
        assert_eq!(stands, with(OURS, &newest));
    }

    #[test]
    fn a_file_saved_at_every_look_is_refused_by_name_and_stays_as_saved() {
        let (went, stands, newest) = planned_and_saved_again(9);
        let Err(NotWritten::Moved(what)) = went.this else {
            panic!("{:?}", went.this);
        };
        assert!(what.concat().contains("edited: it was changed"), "{what:?}");
        assert_eq!(stands, newest);
    }

    /// Whether the text stands in its place, or where what is said names.
    fn is_found(b: &Path, text: &str, said: &str) -> bool {
        let is_it = |at: &Path| std::fs::read_to_string(at).is_ok_and(|it| it == text);
        let named = said.split(['"', ' ', ',', '\n']);
        is_it(&b.join("edited")) || named.map(Path::new).any(is_it)
    }

    #[test]
    fn what_an_editor_saves_at_any_moment_of_a_run_stands_or_is_named() {
        let (_dir, template, _) = made();
        for renames in [false, true] {
            let mut went_back = 0;
            for moment in 0.. {
                let dir = crate::tempdir().unwrap();
                let weave = template.copied(&dir.path().join("weave"));
                let b = weave.dir.join("b");
                let plan = weave.plan(|draft| brings_ours(&weave, draft));
                let saved = "saved\n";
                let effects = Cell::new(0);
                let watch = Before(|_: &str| {
                    if effects.replace(effects.get() + 1) == moment {
                        let at = b.join(if renames { "edited.new" } else { "edited" });
                        std::fs::write(&at, saved).unwrap();
                        std::fs::rename(&at, b.join("edited")).unwrap();
                    }
                });
                let writer = weave.watched(&watch);
                let went = writer.write(&plan, &weave.typed("write")).this;
                if effects.get() <= moment {
                    break;
                }
                let said = format!("{went:?}");
                assert!(is_found(&b, saved, &said), "before effect {moment}: {said}");
                went_back += usize::from(went.is_err());
                let commit = git(&b, &["rev-parse", "HEAD"]);
                let to = ["committed", "ours"][usize::from(went.is_ok())];
                assert_eq!(commit, weave.commit("b", to).as_str(), "{moment}: {said}");
            }
            assert!(went_back > 0);
        }
    }

    fn committed(weave: &Weave, b: &Path, otherwise: &Otherwise) -> Went<Planned<Option<Ended>>> {
        let planner = |_: &Snapshot<'_>, mut draft: Draft<Commit>| {
            let tree = git(b, &["rev-parse", "refs/x/ours^{tree}"]);
            let new = draft.commit(NewCommit {
                store: weave.store("b"),
                parents: vec![weave.commit("b", "committed").into()],
                message: "ours".to_owned(),
                tree: PlannedTree {
                    planned: TreeId::from_object_name(&tree),
                    pins: Vec::new(),
                },
            });
            let at = CheckoutAt(b.to_owned());
            let head = weave.head_of(&at, "b");
            draft.brings_otherwise(at, head, new, WriteBit::Writable, &[], otherwise.clone());
            Ok(Planned::Plan(draft))
        };
        let writer = weave.writer();
        writer.write_planned(&planner, &weave.typed("commit"))
    }

    #[test]
    fn a_hook_that_changes_what_a_person_edits_too_is_refused_and_any_other_goes_through() {
        use std::os::unix::fs::PermissionsExt;
        for (path, goes) in [("f", true), ("edited", false)] {
            let (_dir, weave, b) = made();
            let hook = b.join(".git/hooks/pre-commit");
            std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
            let script = format!("#!/bin/sh\necho by-a-hook >> {path}\ngit add {path}\n");
            std::fs::write(&hook, script).unwrap();
            std::fs::set_permissions(&hook, PermissionsExt::from_mode(0o755)).unwrap();
            let before = theirs(&b);
            let went = committed(&weave, &b, &otherwise(&b)).this;
            assert_eq!(went.is_ok(), goes, "{went:?}");
            assert_eq!(theirs(&b), before);
            let said = went.map_or_else(|e| e.to_string(), |_| String::new());
            assert!(
                goes || said.contains("edited: it was changed as the commit was made"),
                "{said}"
            );
        }
    }
}
