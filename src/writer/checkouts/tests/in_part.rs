//! A checkout that leaves files out, and one whose clone never got every text.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::plan::linked::{NewCheckout, On};
    use crate::vcs::OnDisk;

    const FROM: [(&str, &[u8]); 3] = [("in/a", b"one\n"), ("out/x", b"x\n"), ("top", b"top\n")];

    fn sparse(at: &Path, rules: &[&str]) {
        git(at, &[&["sparse-checkout", "set"], rules].concat());
    }

    fn marks(at: &Path) -> String {
        git(at, &["ls-files", "-v"])
    }

    /// Whoever fetches into the clone at `at` leaves a file at `told`, and gets
    /// what it asks for from `from`.
    fn promised(at: &Path, from: &Path, told: &Path) {
        let told = told.display();
        let asked = format!("touch '{told}'; git-upload-pack");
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

    #[test]
    fn a_path_a_sparse_checkout_leaves_out_is_refused_by_its_name() {
        const LEFT_OUT: &str = "this sparse checkout leaves it out";
        let changes: Does<'_> = &|b| write(b, &[("in/a", b"two\n"), ("out/x", b"xx\n")]);
        let brings: Does<'_> = &|b| write(b, &[("out/deep/new", b"new\n")]);
        let nothing: Does<'_> = &|_| ();
        let ways: [(&str, &str, Does<'_>, Does<'_>); 5] = [
            ("out/x", LEFT_OUT, changes, nothing),
            ("out/deep/new", LEFT_OUT, brings, nothing),
            ("out/x", LEFT_OUT, changes, &|b| {
                write(b, &[("out/x", b"x\n")]);
                assert_eq!(status(b), "");
            }),
            ("out/x", "it was changed", changes, &|b| {
                write(b, &[("out/x", b"mine\n")]);
            }),
            (
                "in/a",
                "git is told that it's left out here",
                changes,
                &|b| {
                    git(b, &["sparse-checkout", "add", "out"]);
                    git(b, &["update-index", "--skip-worktree", "in/a"]);
                    std::fs::remove_file(b.join("in/a")).unwrap();
                },
            ),
        ];
        for (path, why, to, is) in ways {
            for rules in [&["--cone", "in"][..], &["--no-cone", "/in/", "/top"]] {
                let (_dir, weave) = made();
                let (at, to) = between(&weave, &FROM, to);
                sparse(&at.0, rules);
                is(&at.0);
                let said = refused(&weave, &at, &to);
                let named = format!("{at}: {path}: {why}");
                assert!(said.starts_with(&named), "{rules:?}: {said}");
                let Some((_, line)) = said.split_once(": git -C ") else {
                    assert_eq!(why, "it was changed");
                    continue;
                };
                typed_by_a_person(&format!("git -C {line}"));
                git(&at.0, &["checkout", "-q", "--", "in/a"]);
                brought(&weave, &at, &to);
                assert_eq!(status(&at.0), "", "{said}");
            }
        }
    }

    #[test]
    fn rules_that_came_to_leave_a_path_out_since_it_was_planned_keep_all_as_it_is() {
        let (_dir, weave) = made();
        let (at, to) = between(&weave, &FROM, |b| write(b, &[("in/new", b"new\n")]));
        let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
            panic!("no plan");
        };
        sparse(&at.0, &["--cone", "out"]);
        let before = state(&at);
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        let Err(NotWritten::Moved(said)) = went else {
            panic!("{went:?}");
        };
        let said = said.concat();
        assert!(said.contains("in/new: this sparse checkout"), "{said}");
        assert_eq!(state(&at), before);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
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
    fn a_text_a_partial_clone_lacks_is_refused_by_its_name_and_the_line_has_it_fetched() {
        for (text, path) in LACKING {
            let (_dir, weave) = made();
            let (at, to, told) = with_attributes(&weave);
            lose(&at.0, &git(&at.0, &["rev-parse", text]));
            let said = refused(&weave, &at, &to);
            let named = format!("{at}: {path}: its text isn't in this partial clone");
            assert!(said.starts_with(&named), "{text}: {said}");
            assert!(!told.exists(), "{text}: {said}");

            let (_, line) = said.split_once(": git -C ").unwrap();
            typed_by_a_person(&format!("git -C {line}"));
            assert!(told.exists(), "{text}");
            brought(&weave, &at, &to);
            assert_eq!(std::fs::read(at.0.join("in/a")).unwrap(), b"two\r\n");
            assert_eq!(status(&at.0), "");
        }
    }

    #[test]
    fn what_says_how_git_writes_a_file_is_asked_for_though_it_does_not_change() {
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
            let said = refused(&weave, &at, &to);
            let named = format!("{at}: {path}: its text isn't in this partial clone");
            assert!(said.starts_with(&named), "{said}");
            assert!(!told.exists(), "{said}");
            let (_, line) = said.split_once(": git -C ").unwrap();
            typed_by_a_person(&format!("git -C {line}"));
            brought(&weave, &at, &to);
            assert_eq!(std::fs::read(at.0.join("in/a")).unwrap(), b"two\r\n");
            assert_eq!(status(&at.0), "");
        }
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
        let said = format!("{:?}", writer.taking_back(&done.unwrap()).unwrap_err());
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
    fn no_git_the_writer_starts_fetches_whatever_changes() {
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
            if *kind == Kind::Checkout {
                assert!(went.is_err(), "{went:?}");
            }
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{kind:?}");
        }
    }

    #[test]
    fn no_checkout_is_made_of_a_clone_that_has_not_everything() {
        let ways: [(&str, Does<'_>); 2] = [
            ("its clone is a sparse checkout", &|b| {
                sparse(b, &["--cone", "in"])
            }),
            ("its clone is a partial one", &|b| {
                git(b, &["config", "remote.o.promisor", "true"]);
            }),
        ];
        for (why, is) in ways {
            let (_dir, weave) = made();
            let b = weave.dir.join("b");
            let new = NewCheckout {
                at: CheckoutAt(weave.dir.join("new")),
                on: On::None(weave.store("b"), weave.commit("b", "two")),
                bit: WriteBit::Writable,
                submodules: false,
            };
            let planned = || {
                let planned = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
                    draft.makes_checkout(new.clone());
                    Ok(Planned::Plan(draft))
                });
                planned.unwrap()
            };
            let before = planned();
            let Planned::Plan(plan) = before else {
                panic!("{before:?}");
            };
            let listed = || git(&b, &["worktree", "list", "--porcelain"]);
            let checkouts = listed();
            is(&b);
            match planned() {
                Planned::Refused(said) => assert!(said.contains(why), "{said}"),
                other => panic!("{other:?}"),
            }
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            let said = format!("{:?}", went.unwrap_err());
            assert!(said.contains(why), "{said}");
            assert_eq!(listed(), checkouts);
            assert!(!new.at.0.exists());
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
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
