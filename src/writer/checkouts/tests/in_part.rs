//! A checkout that leaves files out, and one whose clone never got every text.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::plan::linked::{NewCheckout, On};
    use crate::vcs::{Files, OnDisk, Wanted};
    use crate::writer::effects::Watch;
    use crate::writer::entry::Entry;
    use crate::writer::on_disk::sample::copy;
    use crate::writer::{Went, Writer};
    use std::collections::BTreeSet;

    const FROM: [(&str, &[u8]); 3] = [("in/a", b"one\n"), ("out/x", b"x\n"), ("top", b"top\n")];

    fn sparse(at: &Path, rules: &[&str]) {
        git(at, &[&["sparse-checkout", "set"], rules].concat());
    }

    fn marks(at: &Path) -> String {
        git(at, &["ls-files", "-v"])
    }

    /// Whoever fetches into the clone at `at` leaves a line in `told`, and gets
    /// what it asks for from `from`.
    fn promised(at: &Path, from: &Path, told: &Path) {
        let told = told.display();
        let asked = format!("echo >> '{told}'; git-upload-pack");
        for (key, value) in [
            ("remote.origin.url", from.to_str().unwrap()),
            ("remote.origin.uploadpack", &asked),
            ("remote.origin.promisor", "true"),
            ("remote.origin.partialclonefilter", "blob:none"),
        ] {
            git(at, &["config", key, value]);
        }
    }

    fn promised_from_itself(weave: &Weave, at: &Path) -> PathBuf {
        let (from, told) = (weave.dir.join("whole"), weave.dir.join("told"));
        let to = from.to_str().unwrap();
        git(at, &["clone", "-q", "--mirror", ".", to]);
        git(&from, &["config", "uploadpack.allowFilter", "true"]);
        git(&from, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
        promised(at, &from, &told);
        told
    }

    fn fetches(told: &Path) -> usize {
        let told = std::fs::read_to_string(told).unwrap_or_default();
        told.lines().count()
    }

    /// Lead the clone "b" to `to`, planned by the writer itself.
    fn leads(
        weave: &Weave,
        writer: &Writer<'_>,
        at: &CheckoutAt,
        to: &CommitId,
    ) -> Went<Planned<Option<Ended>>> {
        let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
            let (at, on, to) = (at.clone(), main_of_b(weave), to.clone());
            draft.brings(at, on, to, WriteBit::Writable, &[]);
            Ok(Planned::Plan(draft))
        };
        writer.write_planned(&planner, &weave.typed("write"))
    }

    fn led(weave: &Weave, at: &CheckoutAt, to: &CommitId) {
        let went = leads(weave, &weave.writer(), at, to).this;
        assert!(matches!(went, Ok(Planned::Plan(Some(_)))), "{went:?}");
    }

    /// Why it stays, which is so with nothing written.
    fn stays(weave: &Weave, at: &CheckoutAt, to: &CommitId) -> String {
        let before = everything(&at.0);
        let Ok(Planned::Refused(why)) = leads(weave, &weave.writer(), at, to).this else {
            panic!("it wasn't refused");
        };
        assert_eq!(everything(&at.0), before, "{why}");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{why}");
        why
    }

    fn lose(at: &Path, id: &str) {
        let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let objects = Path::new(&git(at, &common)).join("objects");
        std::fs::remove_file(objects.join(&id[..2]).join(&id[2..])).unwrap();
    }

    fn lose_every_text(at: &Path) -> usize {
        let args = [
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objecttype) %(objectname)",
        ];
        let all = git(at, &args);
        let texts: Vec<_> = all
            .lines()
            .filter_map(|line| line.strip_prefix("blob "))
            .collect();
        texts.iter().for_each(|id| lose(at, id));
        texts.len()
    }

    fn typed_by_a_person(line: &str) {
        let ran = crate::test_env::command("sh").args(["-c", line]).output();
        let ran = ran.unwrap();
        assert!(ran.status.success(), "{line}: {ran:?}");
    }

    #[test]
    fn a_sparse_checkout_goes_there_and_back_where_no_path_is_left_out() {
        for rules in [
            &["--cone", "in"][..],
            &["--cone", "--sparse-index", "in"],
            &["--no-cone", "/in/", "/top"],
        ] {
            let (_dir, weave) = made();
            let (at, to) = between(&weave, &FROM, |b| {
                write(
                    b,
                    &[("in/a", b"two\n"), ("in/new", b"n\n"), ("top", b"2\n")],
                );
            });
            sparse(&at.0, rules);
            assert!(!at.0.join("out").exists());
            let before = (state(&at), marks(&at.0));
            brought(&weave, &at, &to);
            assert_eq!(status(&at.0), "", "{rules:?}");
            assert_eq!(std::fs::read(at.0.join("in/new")).unwrap(), b"n\n");
            assert!(!at.0.join("out").exists(), "{rules:?}");
            assert!(marks(&at.0).contains("S out/x"), "{rules:?}");
            undo(&weave);
            assert_eq!((state(&at), marks(&at.0)), before, "{rules:?}");
        }
    }

    /// Each changes, goes, comes or stays where it is, inside and outside.
    fn between_all(weave: &Weave) -> (CheckoutAt, CommitId) {
        let outside: [(&str, &[u8]); 3] = [
            ("out/goes", b"goes\n"),
            ("out/stays", b"stays\n"),
            ("far/deep/stays", b"stays\n"),
        ];
        between(weave, &[&FROM[..], &outside].concat(), |b| {
            write(b, &[("in/a", b"two\n"), ("in/new", b"new\n")]);
            write(b, &[("out/x", b"xx\n"), ("out/deep/new", b"new\n")]);
            std::fs::remove_file(b.join("out/goes")).unwrap();
        })
    }

    const RULES: [&[&str]; 3] = [
        &["--cone", "in"],
        &["--cone", "--sparse-index", "in"],
        &["--no-cone", "/in/", "/top"],
    ];

    fn files(at: &Path) -> BTreeMap<PathBuf, String> {
        let mut files = below(at);
        files.retain(|file| file.strip_prefix(at.join(".git")).is_err());
        let read = |file: PathBuf| {
            let text = std::fs::read_to_string(&file).unwrap();
            (file.strip_prefix(at).unwrap().to_owned(), text)
        };
        files.into_iter().map(read).collect()
    }

    fn entries(at: &Path) -> String {
        git(at, &["ls-files", "-s", "-v"])
    }

    /// As one that rwv made before it went by the rules: no file is left out, though
    /// they say so.
    fn has_every_file(at: &Path) {
        let all = git(at, &["ls-files"]);
        for path in all.lines() {
            git(at, &["update-index", "--no-skip-worktree", path]);
        }
        git(at, &["checkout-index", "-a", "-q", "-u"]);
        assert_eq!(status(at), "");
        assert!(!entries(at).contains("S "));
    }

    #[test]
    fn what_is_left_out_changes_in_the_index_alone_as_git_has_it() {
        for rules in RULES {
            let (_dir, weave) = made();
            let (at, to) = between_all(&weave);
            sparse(&at.0, rules);
            let by_git = weave.dir.join("by-git");
            copy(&at.0, &by_git);
            git(&by_git, &["merge", "-q", "--ff-only", to.as_str()]);

            let before = (files(&at.0), entries(&at.0));
            brought(&weave, &at, &to);
            assert_eq!(files(&at.0), files(&by_git), "{rules:?}");
            assert_eq!(entries(&at.0), entries(&by_git), "{rules:?}");
            assert_eq!(status(&at.0), "", "{rules:?}");
            assert!(marks(&at.0).contains("S out/deep/new"), "{rules:?}");
            assert!(!at.0.join("out").exists(), "{rules:?}");

            undo(&weave);
            assert_eq!((files(&at.0), entries(&at.0)), before, "{rules:?}");
            assert_eq!(status(&at.0), "", "{rules:?}");
        }
    }

    /// Held against what git makes of the same, at paths that change and at others.
    #[test]
    fn unchanged_files_outside_go_as_with_git_and_an_undo_brings_them_back() {
        for rules in RULES {
            for is_edited in [false, true] {
                let (_dir, weave) = made();
                let (at, to) = between_all(&weave);
                sparse(&at.0, rules);
                has_every_file(&at.0);
                write(&at.0, &[("out/theirs", b"theirs\n")]);
                if is_edited {
                    write(&at.0, &[("out/stays", b"mine\n")]);
                }
                let by_git = weave.dir.join("by-git");
                copy(&at.0, &by_git);
                git(&by_git, &["merge", "-q", "--ff-only", to.as_str()]);

                let before = (files(&at.0), entries(&at.0), status(&at.0));
                brought(&weave, &at, &to);
                let of = format!("{rules:?}, {is_edited}");
                assert_eq!(files(&at.0), files(&by_git), "{of}");
                assert_eq!(entries(&at.0), entries(&by_git), "{of}");
                assert_eq!(status(&at.0), status(&by_git), "{of}");
                let left = below(&at.0.join("out")).len();
                assert_eq!(left, 1 + usize::from(is_edited), "{of}");

                undo(&weave);
                let is = (files(&at.0), entries(&at.0), status(&at.0));
                assert_eq!(is, before, "{of}");
            }
        }
    }

    #[test]
    fn a_text_written_by_its_name_leaves_the_files_outside_where_they_are() {
        let (_dir, weave) = made();
        let (at, _) = between_all(&weave);
        sparse(&at.0, RULES[0]);
        has_every_file(&at.0);
        let own = CommitId::parse(&git(&at.0, &["rev-parse", "HEAD"])).unwrap();
        let text = Tracked {
            mode: "100644".to_owned(),
            id: git(&at.0, &["rev-parse", "HEAD:top"]),
        };
        let stands = crate::vcs::Stands::alike(Some(text));
        let otherwise = Otherwise {
            comes_to: [("in/named".into(), stands)].into(),
            ..Otherwise::default()
        };
        let mut before = files(&at.0);
        let Planned::Plan(plan) = plan_otherwise(&weave, &at, &own, &otherwise) else {
            panic!("no plan");
        };
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        went.unwrap();
        before.insert("in/named".into(), "top\n".to_owned());
        assert_eq!(files(&at.0), before);
        assert!(!marks(&at.0).contains("S "));
    }

    #[test]
    fn what_a_clone_lacks_is_told_of_a_commit_a_tree_and_any_name() {
        let (_dir, weave) = made();
        let names = ["in/a", "-- out"];
        #[cfg(unix)]
        let names = [&names[..], &["in/[a]*", "a\"b", ":!in", "two\nlines"]].concat();
        let from: Vec<_> = names.iter().map(|name| (*name, name.as_bytes())).collect();
        let b = weave.dir.join("b");
        write(&b, &from);
        git(&b, &["add", "-A"]);
        git(&b, &["commit", "-q", "-m", "all"]);
        let of = |what: &str| git(&b, &["rev-parse", what]);
        let commit = Files::Of(CommitId::parse(&of("HEAD")).unwrap());
        let tree = Files::Planned(crate::vcs::TreeId::from_object_name(&of("HEAD^{tree}")));
        promised(&b, &weave.dir.join("nowhere"), &weave.dir.join("told"));
        for name in &names {
            lose(&b, &of(&format!("HEAD:{name}")));
        }
        for side in [commit, tree] {
            for name in &names {
                let paths: BTreeSet<TreePath> = [TreePath::from(*name)].into();
                let wanted = Wanted::Led([side.clone(), side.clone()], paths.clone());
                let files = weave.writer().files;
                let lacks = files.lacks_for(&weave.store("b"), &wanted).unwrap();
                assert!(lacks.keys().eq(&paths), "{side:?}: {lacks:?}");
            }
        }
        assert!(!weave.dir.join("told").exists());
    }

    #[test]
    fn a_persons_file_where_it_is_left_out_is_refused_by_its_name() {
        let ways: [(&str, &str, Does<'_>); 5] = [
            ("out/x", "it was changed", &|b| {
                write(b, &[("out/x", b"mine\n")])
            }),
            ("out/x", "it has something staged", &|b| {
                write(b, &[("out/x", b"mine\n")]);
                git(b, &["add", "--sparse", "out/x"]);
            }),
            ("out/goes", "it was changed", &|b| {
                write(b, &[("out/goes", b"mine\n")])
            }),
            ("out/deep/new", "a file that git doesn't track", &|b| {
                write(b, &[("out/deep/new", b"mine\n")])
            }),
            ("out/x", "it was changed", &|b| {
                has_every_file(b);
                write(b, &[("out/x", b"mine\n")]);
            }),
        ];
        for (path, why, does) in ways {
            for rules in RULES {
                let (_dir, weave) = made();
                let (at, to) = between_all(&weave);
                sparse(&at.0, rules);
                does(&at.0);
                let said = refused(&weave, &at, &to);
                let named = format!("{at}: {path}: {why}");
                assert!(said.starts_with(&named), "{rules:?}: {said}");
            }
        }
    }

    fn not_back(writer: &Writer<'_>, entry: &Entry) -> String {
        let Err(NoneBack::For(not_back)) = writer.taking_back(entry).unwrap() else {
            panic!("it goes back");
        };
        not_back.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn what_a_person_no_longer_has_left_out_keeps_the_way_back_from_it() {
        let ways: [(&str, Does<'_>); 3] = [
            ("out/x: git no longer leaves it out", &|b| {
                git(b, &["sparse-checkout", "add", "out"]);
            }),
            ("out/x: git no longer leaves it out", &|b| {
                git(b, &["update-index", "--no-skip-worktree", "out/x"]);
            }),
            ("in/a: it has no file since", &|b| {
                sparse(b, &["--cone", "far"]);
            }),
        ];
        for (why, does) in ways {
            let (_dir, weave) = made();
            let (at, to) = between_all(&weave);
            sparse(&at.0, RULES[0]);
            brought(&weave, &at, &to);
            does(&at.0);
            let before = (files(&at.0), entries(&at.0));
            let writer = weave.writer();
            let kept = writer.finished(&weave.store("a")).unwrap();
            let said = not_back(&writer, kept[0].as_ref().unwrap());
            assert!(said.contains(why), "{said}");
            assert_eq!((files(&at.0), entries(&at.0)), before);
        }
    }

    #[test]
    fn a_file_marked_as_left_out_that_no_rule_leaves_out_is_refused_by_its_name() {
        for rules in [None, Some(RULES[0])] {
            let (_dir, weave) = made();
            let (at, to) = between_all(&weave);
            if let Some(rules) = rules {
                sparse(&at.0, rules);
            }
            git(&at.0, &["update-index", "--skip-worktree", "in/a"]);
            std::fs::remove_file(at.0.join("in/a")).unwrap();
            let said = refused(&weave, &at, &to);
            let named = format!("{at}: in/a: git is told that it's left out here");
            assert!(said.starts_with(&named), "{said}");
            let (_, line) = said.split_once(": git -C ").unwrap();
            typed_by_a_person(&format!("git -C {line}"));
            git(&at.0, &["checkout", "-q", "--", "in/a"]);
            brought(&weave, &at, &to);
            assert_eq!(status(&at.0), "", "{said}");
        }
    }

    #[test]
    fn a_text_that_is_named_comes_where_it_is_left_out_and_an_undo_marks_it_again() {
        let (_dir, weave) = made();
        let (at, _) = between_all(&weave);
        sparse(&at.0, RULES[0]);
        let own = CommitId::parse(&git(&at.0, &["rev-parse", "HEAD"])).unwrap();
        let mine = weave.dir.join("mine");
        std::fs::write(&mine, "mine\n").unwrap();
        let text = |id| Tracked {
            mode: "100644".to_owned(),
            id,
        };
        let edited = git(&at.0, &["hash-object", "-w", mine.to_str().unwrap()]);
        let stands = crate::vcs::Stands {
            index: Some(text(git(&at.0, &["rev-parse", "HEAD:out/x"]))),
            file: Some(OnDisk::Recorded(text(edited))),
        };
        let otherwise = Otherwise {
            comes_to: [("out/x".into(), stands)].into(),
            ..Otherwise::default()
        };
        let before = (files(&at.0), entries(&at.0));
        let Planned::Plan(plan) = plan_otherwise(&weave, &at, &own, &otherwise) else {
            panic!("no plan");
        };
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        went.unwrap();
        assert_eq!(files(&at.0)[Path::new("out/x")], "mine\n");
        assert_eq!(status(&at.0), "M out/x");
        undo(&weave);
        assert_eq!((files(&at.0), entries(&at.0)), before);
        assert!(marks(&at.0).contains("S out/x"));
    }

    #[test]
    fn a_submodule_that_is_left_out_is_refused_by_its_name() {
        let (_dir, weave) = made();
        let commits = ["one", "two"].map(|name| weave.commit("b", name).to_string());
        let recorded = |b: &Path, id: &str| {
            let entry = format!("160000,{id},out/sub");
            git(b, &["update-index", "--add", "--cacheinfo", &entry]);
        };
        let b = weave.dir.join("b");
        write(&b, &FROM);
        git(&b, &["add", "-A"]);
        recorded(&b, &commits[0]);
        git(&b, &["commit", "-q", "-m", "from"]);
        recorded(&b, &commits[1]);
        git(&b, &["commit", "-q", "-m", "to"]);
        let to = CommitId::parse(&git(&b, &["rev-parse", "HEAD"])).unwrap();
        git(&b, &["reset", "-q", "--hard", "HEAD~1"]);
        let at = CheckoutAt(b);
        sparse(&at.0, RULES[0]);
        let said = refused(&weave, &at, &to);
        let named = format!("{at}: out/sub: rwv moves no submodule that is left out yet");
        assert!(said.starts_with(&named), "{said}");
    }

    #[test]
    fn a_text_that_is_left_out_need_not_be_in_a_partial_clone() {
        let (_dir, weave) = made();
        let (at, to) = between_all(&weave);
        let told = promised_from_itself(&weave, &at.0);
        sparse(&at.0, RULES[0]);
        let of = |text: String| git(&at.0, &["rev-parse", &text]);
        for text in ["HEAD:out/x".to_owned(), format!("{to}:out/x")] {
            lose(&at.0, &of(text));
        }
        let before = (files(&at.0), entries(&at.0));
        brought(&weave, &at, &to);
        assert_eq!(status(&at.0), "");
        undo(&weave);
        assert_eq!((files(&at.0), entries(&at.0)), before);
        assert!(!told.exists());
    }

    #[test]
    fn rules_that_a_person_changed_since_it_was_planned_keep_all_as_it_is() {
        for (since, said_of) in [
            (
                &["add", "out"][..],
                "now the checkout {at}: it leaves out none of",
            ),
            (
                &["set", "--cone", "far"],
                "now the checkout {at}: it leaves out in/a",
            ),
            (&["disable"], "now the checkout {at}: it leaves out none of"),
        ] {
            let (_dir, weave) = made();
            let (at, to) = between_all(&weave);
            sparse(&at.0, RULES[0]);
            let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
                panic!("no plan");
            };
            git(&at.0, &[&["sparse-checkout"], since].concat());
            let before = (state(&at), marks(&at.0));
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            let Err(NotWritten::Moved(said)) = went else {
                panic!("{went:?}");
            };
            let said = said.join("\n");
            let said_of = said_of.replace("{at}", &at.to_string());
            assert!(said.contains(&said_of), "{since:?}: {said}");
            assert_eq!((state(&at), marks(&at.0)), before, "{since:?}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn a_file_outside_that_came_to_stand_since_it_was_planned_has_it_planned_again() {
        let (_dir, weave) = made();
        let (at, to) = between_all(&weave);
        sparse(&at.0, RULES[0]);
        let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
            panic!("no plan");
        };
        write(&at.0, &[("out/stays", b"stays\n")]);
        let before = (files(&at.0), entries(&at.0));
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        let Err(NotWritten::Moved(said)) = went else {
            panic!("{went:?}");
        };
        let said = said.concat();
        assert!(said.contains("out/stays stand though it leaves"), "{said}");
        assert_eq!((files(&at.0), entries(&at.0)), before);
        brought(&weave, &at, &to);
        assert!(!at.0.join("out").exists());
        assert_eq!(status(&at.0), "");
    }

    /// Whether the file went with the move, or none stood there before it.
    #[test]
    fn a_persons_file_that_came_since_where_it_is_left_out_keeps_the_way_back_from_it() {
        for has_every in [false, true] {
            for path in ["out/x", "out/goes", "out/deep/new"] {
                let (_dir, weave) = made();
                let (at, to) = between_all(&weave);
                sparse(&at.0, RULES[0]);
                if has_every {
                    has_every_file(&at.0);
                }
                brought(&weave, &at, &to);
                write(&at.0, &[(path, b"mine\n")]);
                let before = (files(&at.0), entries(&at.0));
                let writer = weave.writer();
                let kept = writer.finished(&weave.store("a")).unwrap();
                let said = not_back(&writer, kept[0].as_ref().unwrap());
                assert!(said.contains(path), "{has_every}: {said}");
                let is = (files(&at.0), entries(&at.0));
                assert_eq!(is, before, "{has_every}: {path}");
            }
        }
    }

    #[test]
    fn a_partial_clone_goes_there_and_back_where_every_text_is_there() {
        let (_dir, weave) = made();
        let (at, to) = between(&weave, &FROM, |b| write(b, &[("in/a", b"two\n")]));
        let told = promised_from_itself(&weave, &at.0);
        lose(&at.0, &git(&at.0, &["rev-parse", "HEAD:out/x"]));
        let before = state(&at);
        brought(&weave, &at, &to);
        assert_eq!(status(&at.0), "");
        undo(&weave);
        assert_eq!(state(&at), before);
        assert!(!told.exists());
    }

    /// Of either side, and of what says how git writes a file there.
    const LACKING: [(&str, &str); 4] = [
        ("HEAD:in/a", "in/a"),
        ("to:in/a", "in/a"),
        ("to:in/.gitattributes", "in/.gitattributes"),
        ("HEAD:.gitattributes", ".gitattributes"),
    ];

    fn with_attributes(weave: &Weave) -> (CheckoutAt, CommitId, PathBuf) {
        let from = [&FROM[..], &[(".gitattributes", b"* text\n")]].concat();
        let (at, to) = between(weave, &from, |b| {
            write(
                b,
                &[("in/a", b"two\n"), (".gitattributes", b"* text=auto\n")],
            );
            write(b, &[("in/.gitattributes", b"* text eol=crlf\n")]);
        });
        git(&at.0, &["tag", "to", to.as_str()]);
        let told = promised_from_itself(weave, &at.0);
        (at, to, told)
    }

    #[test]
    fn what_a_partial_clone_lacks_comes_in_one_fetch_and_no_other_is_needed_after_it() {
        let (_dir, weave) = made();
        let (at, to, told) = with_attributes(&weave);
        for (text, _) in LACKING {
            lose(&at.0, &git(&at.0, &["rev-parse", text]));
        }
        let before = files(&at.0);
        led(&weave, &at, &to);
        assert_eq!(fetches(&told), 1);
        assert_eq!(std::fs::read(at.0.join("in/a")).unwrap(), b"two\r\n");
        assert_eq!(status(&at.0), "");
        std::fs::rename(weave.dir.join("whole"), weave.dir.join("gone")).unwrap();
        undo(&weave);
        assert_eq!(files(&at.0), before);
        led(&weave, &at, &to);
        assert_eq!(status(&at.0), "");
        assert_eq!(fetches(&told), 1);
    }

    #[test]
    fn a_text_that_does_not_come_is_named_with_gits_words_and_the_line_has_it_fetched() {
        for (text, path) in LACKING {
            let (_dir, weave) = made();
            let (at, to, told) = with_attributes(&weave);
            lose(&at.0, &git(&at.0, &["rev-parse", text]));
            let [from, away] = ["whole", "away"].map(|name| weave.dir.join(name));
            std::fs::rename(&from, &away).unwrap();
            let said = stays(&weave, &at, &to);
            let named = format!("{at}: {path}: its text isn't in this partial clone");
            assert!(said.starts_with(&named), "{text}: {said}");
            let by_git = "does not appear to be a git repository";
            assert!(said.contains(by_git), "{text}: {said}");
            assert_eq!(fetches(&told), 1, "{text}: {said}");

            std::fs::rename(&away, &from).unwrap();
            let (_, line) = said.split_once(": git -C ").unwrap();
            typed_by_a_person(&format!("git -C {line}"));
            assert_eq!(fetches(&told), 2, "{text}");
            brought(&weave, &at, &to);
            assert_eq!(std::fs::read(at.0.join("in/a")).unwrap(), b"two\r\n");
            assert_eq!(status(&at.0), "");
        }
    }

    #[test]
    fn what_says_how_git_writes_a_file_is_fetched_though_it_does_not_change() {
        for path in [".gitattributes", "in/.gitattributes"] {
            let (_dir, weave) = made();
            let says: [(&str, &[u8]); 2] = [
                (".gitattributes", b"* text\n"),
                ("in/.gitattributes", b"* eol=crlf\n"),
            ];
            let from = [&FROM[..], &says].concat();
            let (at, to) = between(&weave, &from, |b| write(b, &[("in/a", b"two\n")]));
            let told = promised_from_itself(&weave, &at.0);
            lose(&at.0, &git(&at.0, &["rev-parse", &format!("HEAD:{path}")]));
            led(&weave, &at, &to);
            assert_eq!(fetches(&told), 1, "{path}");
            assert_eq!(std::fs::read(at.0.join("in/a")).unwrap(), b"two\r\n");
            assert_eq!(status(&at.0), "");
        }
    }

    #[test]
    fn a_member_with_a_text_that_does_not_come_can_be_left_where_it_is() {
        let (_dir, weave) = made();
        let (at, to, told) = with_attributes(&weave);
        lose(&at.0, &git(&at.0, &["rev-parse", "to:in/a"]));
        std::fs::remove_dir_all(weave.dir.join("whole")).unwrap();
        let whys = std::cell::RefCell::new(Vec::new());
        let planner = |now: &Snapshot<'_>, mut draft: Draft<CommitId>| {
            let goes = |draft: &mut Draft<CommitId>| {
                let (on, to) = (main_of_b(&weave), to.clone());
                draft.brings(at.clone(), on, to, WriteBit::Writable, &[]);
            };
            let why = now.why_not(&at, &goes);
            if why.is_none() {
                goes(&mut draft);
            }
            whys.borrow_mut().push(why.map(|why| why.to_string()));
            let next = weave.branch("a", "next");
            draft.moves(next, Some(weave.commit("a", "one")));
            Ok(Planned::Plan(draft))
        };
        let went = weave
            .writer()
            .write_planned(&planner, &weave.typed("write"));
        assert!(matches!(went.this, Ok(Planned::Plan(Some(_)))), "{went:?}");
        assert!(weave.stands("a", "refs/heads/next").is_some());
        assert_eq!(fetches(&told), 1);
        let whys = whys.into_inner();
        let [None, Some(why)] = &whys[..] else {
            panic!("{whys:?}");
        };
        assert!(why.starts_with("in/a: its text isn't"), "{why}");
        assert!(why.contains("couldn't fetch it: fatal"), "{why}");
    }

    #[test]
    fn for_a_move_that_is_only_asked_about_nothing_is_fetched() {
        let (_dir, weave) = made();
        let (at, to, told) = with_attributes(&weave);
        lose(&at.0, &git(&at.0, &["rev-parse", "to:in/a"]));
        let planner = |now: &Snapshot<'_>, draft: Draft<CommitId>| {
            let why = now.why_not(&at, &|draft: &mut Draft<CommitId>| {
                let (on, to) = (main_of_b(&weave), to.clone());
                draft.brings(at.clone(), on, to, WriteBit::Writable, &[]);
            });
            assert_eq!(why, None);
            Ok(Planned::Plan(draft))
        };
        let went = weave
            .writer()
            .write_planned(&planner, &weave.typed("write"));
        assert!(matches!(went.this, Ok(Planned::Plan(None))), "{went:?}");
        assert_eq!(fetches(&told), 0);
    }

    /// Each with what the clone is set to, and what is said of it.
    const PROMISED_OTHERWISE: [(&[(&str, &str)], &str); 2] = [
        (
            &[("remote.two.promisor", "true")],
            "from one remote alone, and origin and two are both set",
        ),
        (
            &[("remote.origin.promisor", "false")],
            "no remote is set to give what it lacks",
        ),
    ];

    #[test]
    fn a_clone_that_has_not_one_remote_to_get_its_texts_from_stays_and_is_told_so() {
        for (sets, why) in PROMISED_OTHERWISE {
            let (_dir, weave) = made();
            let (at, to, told) = with_attributes(&weave);
            lose(&at.0, &git(&at.0, &["rev-parse", "to:in/a"]));
            for (key, value) in sets {
                git(&at.0, &["config", key, value]);
            }
            let said = stays(&weave, &at, &to);
            assert!(said.contains(why), "{said}");
            assert_eq!(fetches(&told), 0, "{said}");
        }
    }

    /// As git before 2.25 named it.
    #[test]
    fn the_remote_that_the_clone_as_a_whole_names_gives_its_texts() {
        let (_dir, weave) = made();
        let (at, to, told) = with_attributes(&weave);
        lose(&at.0, &git(&at.0, &["rev-parse", "to:in/a"]));
        git(&at.0, &["config", "--unset", "remote.origin.promisor"]);
        git(&at.0, &["config", "core.repositoryFormatVersion", "1"]);
        git(&at.0, &["config", "extensions.partialClone", "origin"]);
        led(&weave, &at, &to);
        assert_eq!(fetches(&told), 1);
    }

    #[test]
    fn a_clone_that_lacks_folders_is_told_so_and_the_line_has_them_fetched() {
        let (_dir, weave) = made();
        let (at, to, _) = with_attributes(&weave);
        let all = "+refs/*:refs/remotes/origin/*";
        git(&at.0, &["config", "remote.origin.fetch", all]);
        lose(&at.0, &git(&at.0, &["rev-parse", "to:in"]));
        let at_new = weave.dir.join("new");
        let makes = weave.writer().snapshot();
        let makes = crate::plan::planned(&makes, &|_, mut draft: Draft<CommitId>| {
            draft.makes_checkout(NewCheckout {
                at: CheckoutAt(at_new.clone()),
                on: On::None(weave.store("b"), to.clone()),
                bit: WriteBit::Writable,
                submodules: false,
            });
            Ok(Planned::Plan(draft))
        });
        let planned = weave.writer().snapshot();
        let planned = crate::plan::planned(&planned, &|_, mut draft: Draft<CommitId>| {
            let (at, on, to) = (at.clone(), main_of_b(&weave), to.clone());
            draft.brings(at, on, to, WriteBit::Writable, &[]);
            Ok(Planned::Plan(draft))
        });
        for planned in [makes, planned] {
            let said = crate::plan::snapshot::said(&planned.unwrap_err());
            assert!(said.contains("lacks folders, and not only texts"), "{said}");
            let (_, line) = said.split_once("them: git -C ").unwrap();
            typed_by_a_person(&format!("git -C {line}"));
        }
        led(&weave, &at, &to);
        assert_eq!(status(&at.0), "");
    }

    /// What is held outside the writer, and what the writer holds itself as it does
    /// each thing.
    struct Holding<'w> {
        weave: &'w Weave,
        outside: Cell<bool>,
        fetched: Cell<usize>,
    }

    impl Watch for Holding<'_> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            if what == "fetch texts" {
                assert!(!self.outside.get());
                assert_eq!(self.weave.left_by_rwv(), Vec::<PathBuf>::new());
                self.fetched.set(self.fetched.get() + 1);
            } else {
                assert!(self.outside.get(), "{what}");
            }
        }

        fn after(&self, _: usize) {}

        fn before_a_wait(&self) {
            self.outside.set(false);
        }

        fn after_a_wait(&self) {
            self.outside.set(true);
        }
    }

    #[test]
    fn nothing_is_held_while_texts_are_fetched() {
        let (_dir, weave) = made();
        let (at, to, _) = with_attributes(&weave);
        lose(&at.0, &git(&at.0, &["rev-parse", "to:in/a"]));
        let holding = Holding {
            weave: &weave,
            outside: Cell::new(true),
            fetched: Cell::new(0),
        };
        let went = leads(&weave, &weave.watched(&holding), &at, &to).this;
        assert!(matches!(went, Ok(Planned::Plan(Some(_)))), "{went:?}");
        assert_eq!(holding.fetched.get(), 1);
    }

    #[test]
    fn a_tree_is_written_of_a_commit_whose_texts_a_partial_clone_lacks() {
        let (_dir, weave) = made();
        let (at, to, told) = with_attributes(&weave);
        lose(&at.0, &git(&at.0, &["rev-parse", "to:out/x"]));
        let goes = [("top".into(), None)].into();
        let kept = crate::git::kept_texts();
        let store = weave.store("b");
        let all = crate::git::checkouts().all(&store, &Files::Of(to)).unwrap();
        let tree = kept.keep_tree(&store, &all, &goes).unwrap();
        let has = git(&at.0, &["ls-tree", "-r", "--name-only", tree.as_str()]);
        assert!(has.contains("out/x") && !has.contains("top"), "{has}");
        assert_eq!(fetches(&told), 0);
    }

    /// As where a restore point has it otherwise.
    #[test]
    fn what_stood_where_a_file_is_written_by_its_name_is_fetched_first() {
        let (_dir, weave) = made();
        let (at, _, told) = with_attributes(&weave);
        let own = CommitId::parse(&git(&at.0, &["rev-parse", "HEAD"])).unwrap();
        lose(&at.0, &git(&at.0, &["rev-parse", "HEAD:in/a"]));
        let text = Tracked {
            mode: "100644".to_owned(),
            id: git(&at.0, &["rev-parse", "HEAD:top"]),
        };
        let stands = crate::vcs::Stands::alike(Some(text));
        let otherwise = Otherwise {
            comes_to: [("in/a".into(), stands)].into(),
            ..Otherwise::default()
        };
        let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
            let (at, on, to) = (at.clone(), main_of_b(&weave), own.clone());
            draft.brings_otherwise(at, on, to, WriteBit::Writable, &[], otherwise.clone());
            Ok(Planned::Plan(draft))
        };
        let went = weave.writer();
        let went = went.write_planned(&planner, &weave.typed("write")).this;
        assert!(matches!(went, Ok(Planned::Plan(Some(_)))), "{went:?}");
        assert_eq!(files(&at.0)[Path::new("in/a")], "top\n");
        assert_eq!(fetches(&told), 1);
        undo(&weave);
        assert_eq!(files(&at.0)[Path::new("in/a")], "one\n");
        assert_eq!(fetches(&told), 1);
    }

    #[test]
    fn a_plan_that_lacks_texts_is_not_written_as_it_is() {
        let (_dir, weave) = made();
        let (at, to, told) = with_attributes(&weave);
        lose(&at.0, &git(&at.0, &["rev-parse", "to:in/a"]));
        let before = state(&at);
        let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
            panic!("no plan");
        };
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        let said = went.unwrap_err().to_string();
        assert!(said.contains("1 texts aren't in"), "{said}");
        assert_eq!(state(&at), before);
        assert_eq!(fetches(&told), 0);
    }

    #[test]
    fn a_text_gone_since_it_was_planned_keeps_all_as_it_is_and_is_not_fetched() {
        for (text, path) in LACKING {
            let (_dir, weave) = made();
            let (at, to, told) = with_attributes(&weave);
            let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
                panic!("no plan");
            };
            lose(&at.0, &git(&at.0, &["rev-parse", text]));
            let before = state(&at);
            let writer = weave.writer();
            let went = writer.write(&plan, &weave.typed("write")).this;
            let said = format!("{:?}", went.unwrap_err());
            assert!(said.contains(path), "{text}: {said}");
            assert_eq!(state(&at), before, "{text}");
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{text}");
            assert!(!told.exists(), "{text}: {said}");
        }
    }

    #[test]
    fn what_leads_back_is_asked_for_its_texts_too() {
        let (_dir, weave) = made();
        let (at, to, told) = with_attributes(&weave);
        brought(&weave, &at, &to);
        lose(&at.0, &git(&at.0, &["rev-parse", "HEAD~1:in/a"]));
        let before = state(&at);
        let writer = weave.writer();
        let done = writer.finished(&weave.store("a")).unwrap().swap_remove(0);
        let said = format!(
            "{:?}",
            writer.taking_back(&done.unwrap()).unwrap().unwrap_err()
        );
        assert!(said.contains("in/a: its text isn't in this"), "{said}");
        assert_eq!(state(&at), before);
        assert!(!told.exists());
    }

    /// Of a conflict or a file that was made, whose texts no commit has to have.
    #[test]
    fn a_text_a_plan_names_by_itself_is_not_fetched_either() {
        let (_dir, weave) = made();
        let (at, to, told) = with_attributes(&weave);
        let lost = git(&at.0, &["rev-parse", "HEAD:out/x"]);
        lose(&at.0, &lost);
        let text = Tracked {
            mode: "100644".to_owned(),
            id: lost,
        };
        let stands = crate::vcs::Stands {
            index: None,
            file: Some(OnDisk::Recorded(text)),
        };
        let otherwise = Otherwise {
            comes_to: [("made".into(), stands)].into(),
            ..Otherwise::default()
        };
        let before = state(&at);
        let snapshot = weave.writer().snapshot();
        let planned = crate::plan::planned(&snapshot, &|_, mut draft| {
            let (on, to, otherwise) = (main_of_b(&weave), to.clone(), otherwise.clone());
            draft.brings_otherwise(at.clone(), on, to, WriteBit::Writable, &[], otherwise);
            Ok(Planned::Plan(draft))
        });
        assert!(!matches!(planned, Ok(Planned::Plan(_))), "{planned:?}");
        assert_eq!(state(&at), before);
        assert!(!told.exists(), "{planned:?}");
    }

    #[test]
    fn no_git_the_writer_starts_fetches_once_there_is_a_plan() {
        for kind in Kind::ALL {
            let (_dir, weave) = made();
            let plan = weave.plan_of_all(&[*kind]);
            let told = weave.dir.join("told");
            for clone in ["a", "b", "c"].map(|clone| weave.dir.join(clone)) {
                promised(&clone, &weave.dir.join("nowhere"), &told);
                assert!(lose_every_text(&clone) > 0);
            }
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            assert!(!told.exists(), "{kind:?}: {went:?}");
            if [Kind::Checkout, Kind::Linked].contains(kind) {
                assert!(went.is_err(), "{went:?}");
            }
            if *kind == Kind::Record {
                assert!(went.is_ok(), "{went:?}");
            }
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{kind:?}");
        }
    }

    /// One at `to` beside the clone "b", by the writer.
    fn made_of_b(weave: &Weave, to: CommitId, bit: WriteBit) -> CheckoutAt {
        let at = CheckoutAt(weave.dir.join("new"));
        let new = NewCheckout {
            at: at.clone(),
            on: On::None(weave.store("b"), to),
            bit,
            submodules: false,
        };
        let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
            draft.makes_checkout(new.clone());
            Ok(Planned::Plan(draft))
        };
        let went = weave.writer();
        let went = went.write_planned(&planner, &weave.typed("write")).this;
        assert!(matches!(went, Ok(Planned::Plan(Some(_)))), "{went:?}");
        at
    }

    #[test]
    fn a_checkout_made_of_a_sparse_clone_goes_by_its_rules_as_git_has_it() {
        for rules in RULES {
            for (is_sparse, bit) in [
                (true, WriteBit::Writable),
                (true, WriteBit::ReadOnly),
                (false, WriteBit::Writable),
            ] {
                let (_dir, weave) = made();
                let (b, to) = between_all(&weave);
                for path in ["in/sub", "out/sub"] {
                    let entry = format!("160000,{to},{path}");
                    git(&b.0, &["update-index", "--add", "--cacheinfo", &entry]);
                }
                git(&b.0, &["commit", "-q", "-m", "with submodules"]);
                let on = CommitId::parse(&git(&b.0, &["rev-parse", "HEAD"])).unwrap();
                sparse(&b.0, rules);
                if !is_sparse {
                    // Its rules stay in their file, and git doesn't go by them.
                    let off = ["config", "--worktree", "core.sparseCheckout", "false"];
                    git(&b.0, &off);
                }
                let by_git = weave.dir.join("by-git");
                let to = by_git.to_str().unwrap();
                git(&b.0, &["worktree", "add", "-q", "--detach", to]);

                let at = made_of_b(&weave, on, bit);
                let of = format!("{rules:?}, {is_sparse}, {bit:?}");
                assert_eq!(files(&at.0), files(&by_git), "{of}");
                assert_eq!(entries(&at.0), entries(&by_git), "{of}");
                assert_eq!(status(&at.0), "", "{of}");
                assert_eq!(at.0.join("out").exists(), !is_sparse, "{of}");
                let is_marked = ["S out/sub", "S out/x"].map(|line| marks(&at.0).contains(line));
                assert_eq!(is_marked, [is_sparse; 2], "{of}");
                let file = at.0.join("in/a").metadata().unwrap();
                let is_read_only = file.permissions().readonly();
                assert_eq!(is_read_only, bit == WriteBit::ReadOnly, "{of}");
                undo(&weave);
                assert!(!at.0.exists(), "{of}");
            }
        }
    }

    #[test]
    fn a_made_checkout_with_a_persons_file_outside_its_rules_stays_as_it_is_taken_back() {
        for (path, text) in [("out/x", "mine\n"), ("out/theirs", "mine\n")] {
            let (_dir, weave) = made();
            let (b, to) = between_all(&weave);
            sparse(&b.0, RULES[0]);
            let at = made_of_b(&weave, to, WriteBit::Writable);
            write(&at.0, &[(path, text.as_bytes())]);
            let writer = weave.writer();
            let kept = writer.finished(&weave.store("a")).unwrap();
            let undo = writer
                .taking_back(kept[0].as_ref().unwrap())
                .unwrap()
                .unwrap();
            let left: Vec<_> = undo.left().iter().map(ToString::to_string).collect();
            assert!(left.concat().contains(path), "{left:?}");
            assert!(undo.changes().is_empty(), "{undo:?}");
            assert_eq!(files(&at.0)[Path::new(path)], text);
        }
    }

    #[test]
    fn of_a_partial_clone_a_made_checkout_has_what_it_has_a_file_of_fetched_in_one_go() {
        for (is_sparse, comes) in [
            (true, ["in/a", "in/new", "top"]),
            (false, ["out/x", "in/a", "out/deep/new"]),
        ] {
            let (_dir, weave) = made();
            let (b, to) = between_all(&weave);
            let of = |path: &str| git(&b.0, &["rev-parse", &format!("{to}:{path}")]);
            let ids = comes.map(of);
            let outside = of("out/x");
            let told = promised_from_itself(&weave, &b.0);
            if is_sparse {
                sparse(&b.0, RULES[0]);
                lose(&b.0, &outside);
            }
            ids.iter().for_each(|id| lose(&b.0, id));
            let at = made_of_b(&weave, to, WriteBit::Writable);
            assert_eq!(files(&at.0)[Path::new("in/a")], "two\n");
            assert_eq!(status(&at.0), "");
            assert_eq!(fetches(&told), 1, "{is_sparse}");
            let all = git(&b.0, &["cat-file", "--batch-all-objects", "--batch-check"]);
            assert_eq!(all.contains(&outside), !is_sparse, "{all}");
        }
    }

    #[test]
    fn a_role_is_set_in_a_clone_that_has_not_everything() {
        let (_dir, weave) = made();
        let (at, _) = between(&weave, &FROM, |b| write(b, &[("in/a", b"two\n")]));
        let told = promised_from_itself(&weave, &at.0);
        sparse(&at.0, &["--cone", "in"]);
        lose(&at.0, &git(&at.0, &["rev-parse", "HEAD:out/x"]));
        let plan = weave.plan(|draft| {
            draft.has_files(at.clone(), weave.store("b"), WriteBit::ReadOnly);
        });
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        went.unwrap();
        let is_read_only = |path: &str| {
            let file = at.0.join(path).metadata().unwrap();
            file.permissions().readonly()
        };
        assert_eq!(["in/a", "top"].map(is_read_only), [true; 2]);
        assert!(!at.0.join("out").exists());
        assert!(!told.exists());
    }
}
