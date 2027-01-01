//! Files that stand as their person wrote them, where git would write them
//! otherwise, beside one that a commit brings and git lays.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::on_disk::sample::kept;

    /// What git is told of the files, and how the person has written theirs.
    struct Way {
        named: &'static str,
        set: fn(&Path),
        written: fn(&str) -> String,
        /// Whether git finds the person's file to be what is committed.
        is_clean: bool,
    }

    const TEXTS: [&str; 2] = ["key = 0\nother\n", "key = 1\nother\n"];
    const THEIRS: [&str; 2] = ["in/keeps", "run"];
    const FROM: [(&str, &[u8]); 2] = [
        ("in/keeps", TEXTS[0].as_bytes()),
        ("brought", b"one\ntwo\n"),
    ];
    const TO: [(&str, &[u8]); 3] = [
        ("in/keeps", TEXTS[1].as_bytes()),
        ("run", TEXTS[1].as_bytes()),
        ("brought", b"one\ntwo\nthree\n"),
    ];

    fn set(b: &Path, key: &str, value: &str) {
        git(b, &["config", key, value]);
    }

    fn converts(b: &Path) {
        set(b, "core.autocrlf", "true");
    }

    fn has_attribute(b: &Path, attribute: &str) {
        write(
            &b.join(".git"),
            &[("info/attributes", format!("* {attribute}\n").as_bytes())],
        );
    }

    fn has_filter(b: &Path) {
        set(b, "filter.up.smudge", "tr a-z A-Z");
        set(b, "filter.up.clean", "tr A-Z a-z");
        set(b, "filter.up.required", "true");
    }

    /// Git takes a file of another length for changed until it's added again.
    fn has_git_read(b: &Path, path: &str) {
        let entry = || git(b, &["ls-files", "-s", path]);
        let was = entry();
        git(b, &["add", path]);
        assert_eq!(entry(), was);
    }

    fn with_lf(text: &str) -> String {
        text.to_owned()
    }

    fn with_crlf(text: &str) -> String {
        text.replace('\n', "\r\n")
    }

    fn with_a_capital(text: &str) -> String {
        text.replace("key", "Key")
    }

    const LF_WHERE_GIT_WRITES_CRLF: Way = Way {
        named: "LF under core.autocrlf",
        set: converts,
        written: with_lf,
        is_clean: true,
    };

    const CRLF_IN_THE_FILE_ALONE: Way = Way {
        named: "CRLF under core.autocrlf",
        set: converts,
        written: with_crlf,
        is_clean: true,
    };

    fn ways() -> [Way; 7] {
        [
            LF_WHERE_GIT_WRITES_CRLF,
            CRLF_IN_THE_FILE_ALONE,
            Way {
                named: "CRLF that git knows nothing of",
                set: |_| {},
                written: with_crlf,
                is_clean: false,
            },
            Way {
                named: "CRLF with a text attribute",
                set: |b| has_attribute(b, "text"),
                written: with_crlf,
                is_clean: true,
            },
            Way {
                named: "LF with an eol attribute",
                set: |b| has_attribute(b, "text eol=crlf"),
                written: with_lf,
                is_clean: true,
            },
            Way {
                named: "a filter of the clone's",
                set: |b| {
                    has_filter(b);
                    has_attribute(b, "filter=up");
                },
                written: with_a_capital,
                is_clean: true,
            },
            Way {
                named: "a filter of the person's",
                set: |b| {
                    has_filter(b);
                    let attributes = b.join(".git/attributes-of-theirs");
                    std::fs::write(&attributes, "* filter=up\n").unwrap();
                    set(b, "core.attributesFile", attributes.to_str().unwrap());
                },
                written: with_a_capital,
                is_clean: true,
            },
        ]
    }

    struct Theirs {
        _dir: tempfile::TempDir,
        weave: Weave,
        at: CheckoutAt,
        to: CommitId,
        otherwise: Otherwise,
    }

    impl Theirs {
        fn made(way: &Way) -> Self {
            Self::made_in(way, &[])
        }

        fn made_in(way: &Way, storage: &[&str]) -> Self {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), storage);
            let b = weave.dir.join("b");
            write(&b, &[("run", TEXTS[0].as_bytes())]);
            #[cfg(unix)]
            make_a_program(&b.join("run"));
            let (at, to) = between(&weave, &FROM, |b| write(b, &TO));
            (way.set)(&b);
            let mut otherwise = Otherwise::default();
            for path in THEIRS {
                write(&b, &[(path, (way.written)(TEXTS[0]).as_bytes())]);
                if way.is_clean {
                    has_git_read(&b, path);
                }
                let entry = git(&b, &["ls-files", "-s", path]);
                let mode = entry.split(' ').next().unwrap();
                let [now, then] = TEXTS.map(|text| Stands {
                    index: Some(kept(&b, mode, text)),
                    file: Some(OnDisk::Bytes(kept(&b, mode, &(way.written)(text)))),
                });
                otherwise.taken_up.insert(path.into(), now);
                otherwise.comes_to.insert(path.into(), then);
            }
            Self {
                _dir: dir,
                weave,
                at,
                to,
                otherwise,
            }
        }

        fn plan(&self) -> Planned<Plan> {
            plan_otherwise(&self.weave, &self.at, &self.to, &self.otherwise)
        }

        fn planned(&self) -> Plan {
            match self.plan() {
                Planned::Plan(plan) => plan,
                other => panic!("{other:?}"),
            }
        }

        fn write(&self, plan: &Plan) -> Result<Option<Ended>, NotWritten> {
            let writer = self.weave.writer();
            writer.write(plan, &self.weave.typed("write")).this
        }

        fn taking_back(&self) -> Result<Plan, NoneBack> {
            let writer = self.weave.writer();
            let done = writer.finished(&self.weave.store("a")).unwrap();
            writer.taking_back(done[0].as_ref().unwrap()).unwrap()
        }

        fn take_back(&self) -> Result<Option<Ended>, NotWritten> {
            self.write(&self.taking_back().unwrap())
        }

        fn read(&self, path: &str) -> String {
            std::fs::read_to_string(self.at.0.join(path)).unwrap()
        }

        /// Asked before anything has git look at the files anew.
        fn changed(&self) -> Vec<String> {
            let changed = git(&self.at.0, &["diff-files", "--name-only"]);
            changed.lines().map(str::to_owned).collect()
        }

        fn stands_with(&self, way: &Way, text: &str) {
            let named = way.named;
            let changed = self.changed();
            for path in THEIRS {
                assert_eq!(self.read(path), (way.written)(text), "{named}: {path}");
                assert_eq!(changed.contains(&path.to_owned()), !way.is_clean, "{named}");
                let index = git(&self.at.0, &["show", &format!(":{path}")]);
                assert_eq!(index, text.trim(), "{named}: {path}");
            }
            assert!(!changed.contains(&"brought".to_owned()), "{named}");
            #[cfg(unix)]
            assert_eq!(
                ["in/keeps", "run"].map(|path| is_a_program(&self.at.0.join(path))),
                [false, true],
                "{named}"
            );
            let clean = status(&self.at.0).is_empty();
            assert_eq!(clean, way.is_clean, "{named}: {}", status(&self.at.0));
        }
    }

    #[cfg(unix)]
    fn make_a_program(at: &Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(at, PermissionsExt::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    fn is_a_program(at: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        at.metadata().unwrap().permissions().mode() & 0o100 != 0
    }

    #[test]
    fn a_file_ends_with_its_very_bytes_and_so_it_does_taken_back_in_a_later_run() {
        for way in ways() {
            let of = Theirs::made(&way);
            status(&of.at.0);
            of.stands_with(&way, TEXTS[0]);
            of.write(&of.planned()).unwrap();
            of.stands_with(&way, TEXTS[1]);
            of.take_back().unwrap();
            of.stands_with(&way, TEXTS[0]);
        }
    }

    #[test]
    fn a_store_of_longer_ids_has_its_files_to_the_byte_as_any_other() {
        let way = &LF_WHERE_GIT_WRITES_CRLF;
        let of = Theirs::made_in(way, &["--object-format=sha256"]);
        assert_eq!(of.to.as_str().len(), 64);
        of.stands_with(way, TEXTS[0]);
        of.write(&of.planned()).unwrap();
        of.stands_with(way, TEXTS[1]);
        of.take_back().unwrap();
        of.stands_with(way, TEXTS[0]);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_bit_is_an_edit_only_where_git_reads_it_from_the_disk() {
        for (reads_it, stays) in [("true", true), ("false", false)] {
            let of = Theirs::made(&LF_WHERE_GIT_WRITES_CRLF);
            set(&of.at.0, "core.fileMode", reads_it);
            let plan = of.planned();
            make_a_program(&of.at.0.join("in/keeps"));
            let went = of.write(&plan);
            assert_eq!(went.is_err(), stays, "{reads_it}: {went:?}");
            assert_eq!(of.read("in/keeps"), TEXTS[usize::from(!stays)]);
            if let Err(why) = went {
                let why = why.to_string();
                assert!(why.contains("in/keeps: it was changed or removed"), "{why}");
            }
        }
    }

    #[test]
    fn in_a_read_only_checkout_a_file_to_the_byte_is_so_unless_git_finds_it_edited() {
        let read_only = |of: &Theirs| {
            ["brought", "in/keeps", "run"].map(|path| {
                let file = of.at.0.join(path).metadata().unwrap();
                file.permissions().readonly()
            })
        };
        for (way, with_the_rest) in ways().iter().flat_map(|way| [(way, false), (way, true)]) {
            let of = Theirs::made(way);
            let plan = of.weave.plan(|draft| {
                let (main, to) = (main_of_b(&of.weave), of.to.clone());
                let side = WriteBit::ReadOnly;
                draft.brings_otherwise(of.at.clone(), main, to, side, &[], of.otherwise.clone());
                if with_the_rest {
                    draft.has_files(of.at.clone(), of.weave.store("b"), side);
                }
            });
            of.write(&plan).unwrap();
            of.stands_with(way, TEXTS[1]);
            let expected = [true, way.is_clean, way.is_clean];
            assert_eq!(read_only(&of), expected, "{}", way.named);
            of.take_back().unwrap();
            of.stands_with(way, TEXTS[0]);
            let expected = expected.map(|it| it && !with_the_rest);
            assert_eq!(read_only(&of), expected, "{}", way.named);
        }
    }

    #[test]
    fn a_file_that_a_commit_brings_beside_one_to_the_byte_is_laid_by_git() {
        let of = Theirs::made(&LF_WHERE_GIT_WRITES_CRLF);
        of.write(&of.planned()).unwrap();
        assert_eq!(of.read("brought"), "one\r\ntwo\r\nthree\r\n");
        assert_eq!(of.read("in/keeps"), TEXTS[1]);
    }

    #[test]
    fn a_run_that_goes_back_leaves_a_file_to_the_byte() {
        for way in ways() {
            let of = Theirs::made(&way);
            let again = of.weave.dir.join("again");
            let add = ["worktree", "add", "-q", "--detach", again.to_str().unwrap()];
            git(&of.at.0, &add);
            let before = everything(&of.at.0);
            let plan = of.planned();
            let watch = Before(|_, what: &str| {
                if what == "put git's file in its place" {
                    git(&again, &["symbolic-ref", "HEAD", "refs/heads/main"]);
                }
            });
            let writer = of.weave.watched(&watch);
            let went = writer.write(&plan, &of.weave.typed("write")).this;
            assert!(matches!(went, Err(NotWritten::WentBack(_))), "{went:?}");
            assert_eq!(everything(&of.at.0), before, "{}", way.named);
        }
    }

    #[test]
    fn a_plan_says_which_files_stand_to_the_byte() {
        for (way, is) in [
            (LF_WHERE_GIT_WRITES_CRLF, "ready to commit to the byte"),
            (CRLF_IN_THE_FILE_ALONE, "edited to the byte"),
        ] {
            let said = Theirs::made(&way).planned().to_string();
            let named = format!("in/keeps {is}, run {is}");
            assert_eq!(said.matches(&named).count(), 2, "{said}");
        }
    }

    #[test]
    fn line_ends_that_a_person_changes_meanwhile_are_an_edit_and_stay() {
        let of = Theirs::made(&LF_WHERE_GIT_WRITES_CRLF);
        let plan = of.planned();
        let change = |text: &str| {
            write(&of.at.0, &[("in/keeps", with_crlf(text).as_bytes())]);
            has_git_read(&of.at.0, "in/keeps");
            assert_eq!(status(&of.at.0), "");
        };
        let is_kept = |why: String, text: &str| {
            assert!(why.contains("in/keeps: it was changed"), "{why}");
            assert_eq!(of.read("in/keeps"), with_crlf(text));
        };
        change(TEXTS[0]);
        is_kept(of.write(&plan).unwrap_err().to_string(), TEXTS[0]);
        write(&of.at.0, &[("in/keeps", TEXTS[0].as_bytes())]);
        of.write(&plan).unwrap();
        change(TEXTS[1]);
        let Err(NoneBack::For(not_back)) = of.taking_back() else {
            panic!("it goes back");
        };
        is_kept(not_back[0].to_string(), TEXTS[1]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_the_same_bytes_and_a_file_made_a_program_are_changed() {
        let links: Does<'_> = &|b| {
            std::fs::rename(b.join("in/keeps"), b.join("in/moved")).unwrap();
            std::os::unix::fs::symlink("moved", b.join("in/keeps")).unwrap();
        };
        let ways: [Does<'_>; 3] = [links, &|b| make_a_program(&b.join("in/keeps")), &|b| {
            std::fs::remove_file(b.join("in/keeps")).unwrap()
        }];
        for change in ways {
            let of = Theirs::made(&LF_WHERE_GIT_WRITES_CRLF);
            change(&of.at.0);
            let before = everything(&of.at.0);
            let Planned::Refused(why) = of.plan() else {
                panic!("it was planned");
            };
            assert!(why.contains("in/keeps: it was changed or removed"), "{why}");
            assert_eq!(everything(&of.at.0), before);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_hook_that_changes_the_text_has_the_file_to_the_byte_follow_or_is_refused() {
        use crate::plan::{Commit, NewCommit, PlannedTree};
        for (way, follows) in [
            (LF_WHERE_GIT_WRITES_CRLF, true),
            (CRLF_IN_THE_FILE_ALONE, false),
        ] {
            let of = Theirs::made(&way);
            let hook = "#!/bin/sh\necho by-a-hook >> in/keeps\ngit add in/keeps\n";
            let at = of.at.0.join(".git/hooks/pre-commit");
            write(&of.at.0, &[(".git/hooks/pre-commit", hook.as_bytes())]);
            make_a_program(&at);
            let tree = git(&of.at.0, &["rev-parse", &format!("{}^{{tree}}", of.to)]);
            let from = CommitId::parse(&git(&of.at.0, &["rev-parse", "HEAD"])).unwrap();
            let planner = |_: &Snapshot<'_>, mut draft: Draft<Commit>| {
                let new = draft.commit(NewCommit {
                    store: of.weave.store("b"),
                    parents: vec![from.clone().into()],
                    message: "to".to_owned(),
                    tree: PlannedTree {
                        planned: crate::vcs::TreeId::from_object_name(&tree),
                        pins: Vec::new(),
                    },
                });
                let (at, main) = (of.at.clone(), main_of_b(&of.weave));
                draft.brings_otherwise(
                    at,
                    main,
                    new,
                    WriteBit::Writable,
                    &[],
                    of.otherwise.clone(),
                );
                Ok(Planned::Plan(draft))
            };
            let writer = of.weave.writer();
            let went = writer
                .write_planned(&planner, &of.weave.typed("commit"))
                .this;
            assert_eq!(went.is_ok(), follows, "{went:?}");
            assert_eq!(status(&of.at.0), "");
            match went {
                Ok(_) => {
                    let text = format!("{}by-a-hook\n", TEXTS[1]);
                    assert_eq!(of.read("in/keeps"), text);
                    assert_eq!(git(&of.at.0, &["show", "HEAD:in/keeps"]), text.trim());
                }
                Err(why) => {
                    let why = why.to_string();
                    let named = "in/keeps: it was changed as the commit was made";
                    assert!(why.contains(named), "{why}");
                    assert_eq!(of.read("in/keeps"), with_crlf(TEXTS[0]));
                }
            }
        }
    }
}
