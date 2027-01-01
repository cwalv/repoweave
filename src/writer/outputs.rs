//! What tools write in a checkout or a clone, and what git writes there for itself,
//! changes all the while somebody works in it. Neither keeps one from going.

#[cfg(test)]
mod tests {
    use crate::plan::snapshot::Snapshot;
    use crate::plan::{Change, Draft, Planned};
    use crate::vcs::{CommitId, HeldBy};
    use crate::whose::change::CheckoutAt;
    use crate::writer::effects::SeesEach;
    use crate::writer::on_disk::sample::{git, made, Weave};
    use crate::writer::{Became, Ended, NotWritten, Outcome};
    use std::cell::Cell;
    use std::path::{Path, PathBuf};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Goes {
        Checkout,
        Clone,
        Declared,
        AsItStands,
        File,
    }

    const BOTH: [Goes; 2] = [Goes::Checkout, Goes::Clone];
    const WITH_OUTPUT: [Goes; 3] = [Goes::Checkout, Goes::Clone, Goes::Declared];
    const ALL: [Goes; 5] = [
        Goes::Checkout,
        Goes::Clone,
        Goes::Declared,
        Goes::AsItStands,
        Goes::File,
    ];

    impl Goes {
        fn place(self) -> &'static str {
            match self {
                Self::Checkout => "leaves",
                Self::Clone => "goes",
                Self::Declared => "scratch",
                Self::AsItStands => "copied",
                Self::File => "dump",
            }
        }

        fn held_by(self) -> Option<HeldBy> {
            match self {
                Self::Checkout | Self::Clone => None,
                Self::Declared => Some(HeldBy::Repositories),
                Self::AsItStands | Self::File => Some(HeldBy::AnythingInIt),
            }
        }

        /// Whether what somebody does in `file` keeps it.
        fn is_held_by(self, file: &str) -> bool {
            match self {
                Self::Checkout | Self::Clone => file != ITSELF,
                Self::Declared => file == REPOSITORY,
                Self::AsItStands => !["index", ITSELF].contains(&file),
                Self::File => file == ITSELF,
            }
        }

        /// The clone it's of, or is.
        fn clone(self) -> &'static str {
            match self {
                Self::Checkout => "b",
                Self::Clone => "goes",
                Self::Declared | Self::AsItStands | Self::File => unreachable!("it's of none"),
            }
        }

        /// What git keeps for it alone.
        fn own(self, weave: &Weave) -> PathBuf {
            match self {
                Self::Checkout => weave.store("b").0.join("worktrees/leaves"),
                Self::Clone => lies(weave, self).join(".git"),
                Self::Declared | Self::AsItStands | Self::File => {
                    unreachable!("git keeps nothing for it")
                }
            }
        }

        /// What is done right before each look at it once it was moved: one turns the
        /// run back, one puts it back alone, and by the last it stays aside.
        fn before_the_looks(self) -> [&'static str; 3] {
            let moves = match self {
                Self::Checkout => "move the checkout aside",
                Self::Clone => "move the clone",
                Self::Declared | Self::AsItStands | Self::File => "move what stands at a root",
            };
            [moves, "move the refs", "say that it goes on"]
        }
    }

    /// With something in the output, of which a tool is the author.
    fn ready(goes: Goes) -> (tempfile::TempDir, Weave) {
        let (dir, weave) = made();
        let at = weave.dir.join(goes.place());
        if goes == Goes::File {
            return (dir, weave);
        }
        if goes.held_by().is_none() {
            let info = weave.store(goes.clone()).0.join("info");
            std::fs::create_dir_all(&info).unwrap();
            std::fs::write(info.join("exclude"), "target\nkept-out\n").unwrap();
        }
        if goes != Goes::Checkout {
            std::fs::write(at.join("f"), "f").unwrap();
        }
        if goes == Goes::Clone {
            git(&at, &["add", "f"]);
            git(&at, &["commit", "-q", "-m", "f"]);
        }
        std::fs::create_dir_all(at.join("target/debug")).unwrap();
        std::fs::write(at.join(OUT), "first").unwrap();
        (dir, weave)
    }

    const OUT: &str = "target/debug/out";

    /// Where it is now, on its way or not.
    fn lies(weave: &Weave, goes: Goes) -> PathBuf {
        let at = weave.dir.join(goes.place());
        let aside = weave.asides().into_iter();
        let mut aside = aside.map(|aside| aside.join("old").join(goes.place()));
        aside.find(|at| at.exists()).unwrap_or(at)
    }

    struct Before<F: Fn(&str)>(F);

    impl<F: Fn(&str)> SeesEach for Before<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {}
    }

    /// Plan as a verb does, and again if need be, that it goes with a branch, and do
    /// `deed` before each effect.
    fn takes(weave: &Weave, goes: Goes, deed: impl Fn(&str)) -> Outcome<Planned<Option<Ended>>> {
        let planner = |now: &Snapshot<'_>, mut draft: Draft<CommitId>| {
            has_it_go(weave, goes, now, &mut draft);
            draft.moves(weave.branch("a", "goes"), None);
            Ok(Planned::Plan(draft))
        };
        let watch = Before(deed);
        let writer = weave.watched(&watch);
        writer.write_planned(&planner, &weave.typed("write")).this
    }

    fn has_it_go(weave: &Weave, goes: Goes, now: &Snapshot<'_>, draft: &mut Draft<CommitId>) {
        let at = CheckoutAt(weave.dir.join(goes.place()));
        let outputs = ["target".to_owned()].into();
        match goes {
            Goes::Clone => {
                let going = now.clone_that_goes(&at, &outputs, &[]);
                draft.takes_whole_away(going.unwrap());
            }
            Goes::Checkout => {
                let going = now.checkout_that_goes(&at, &weave.store("b"), &outputs);
                draft.takes_checkout_away(going.unwrap());
            }
            Goes::Declared | Goes::AsItStands | Goes::File => {
                let held_by = goes.held_by().unwrap();
                let going = now.entry_that_goes(&weave.at_root(goes.place()), held_by);
                draft.takes_whole_away(going.unwrap());
            }
        }
    }

    fn went(weave: &Weave, goes: Goes, ended: Outcome<Planned<Option<Ended>>>) {
        let Ok(Planned::Plan(Some(ended))) = ended else {
            panic!("{goes:?}: {ended:?}");
        };
        let all_are = |told: &Became| *told == Became::Written;
        assert!(ended.told.iter().all(|it| all_are(&it.became)), "{ended:?}");
        assert_eq!(ended.still_aside, Vec::<PathBuf>::new(), "{goes:?}");
        assert_eq!(ended.file_stays, None, "{goes:?}");
        assert!(!weave.dir.join(goes.place()).exists(), "{goes:?}");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{goes:?}");
    }

    #[test]
    fn what_a_tool_writes_all_the_while_holds_no_checkout_no_clone_and_no_declared_folder() {
        for goes in WITH_OUTPUT {
            let (_dir, weave) = ready(goes);
            let written = Cell::new(0);
            let ended = takes(&weave, goes, |_| {
                let out = lies(&weave, goes).join(OUT);
                if std::fs::write(&out, "x".repeat(written.get())).is_ok() {
                    let new = out.with_file_name(format!("new-{}", written.get()));
                    std::fs::write(new, "new").unwrap();
                    written.set(written.get() + 1);
                }
            });
            went(&weave, goes, ended);
            assert!(written.get() > 10, "{goes:?}: {}", written.get());
        }
    }

    /// Its folder goes with it, so that the tool writes on where it lies aside, and
    /// while it's deleted.
    #[cfg(unix)]
    #[test]
    fn a_server_that_runs_in_its_output_holds_no_checkout_no_clone_and_no_declared_folder() {
        for goes in WITH_OUTPUT {
            let (_dir, weave) = ready(goes);
            let writes =
                "n=0; while [ $n -lt 6000 ] && : > out-$n; do n=$((n+1)); sleep 0.005; done";
            let mut server = crate::test_env::command("sh");
            server
                .args(["-c", writes])
                .stderr(std::process::Stdio::null());
            server.current_dir(lies(&weave, goes).join("target/debug"));
            let mut server = server.spawn().unwrap();
            let first = lies(&weave, goes).join("target/debug/out-0");
            while !first.exists() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let ended = takes(&weave, goes, |_| {});
            server.kill().unwrap();
            server.wait().unwrap();
            went(&weave, goes, ended);
        }
    }

    #[test]
    fn an_index_that_git_writes_anew_as_it_was_holds_neither() {
        for goes in BOTH {
            let (_dir, weave) = ready(goes);
            let written = Cell::new(0);
            // The number of an index's form is the last of its first eight bytes.
            let form = || Some(*std::fs::read(goes.own(&weave).join("index")).ok()?.get(7)?);
            let ended = takes(&weave, goes, |_| {
                let at = lies(&weave, goes);
                let Some(before) = form() else {
                    return;
                };
                if !at.join("f").exists() {
                    return;
                }
                // In the other of two forms, or git may find that it needn't.
                let other = if before == 4 { "2" } else { "4" };
                let args = ["update-index", "--index-version", other];
                let mut refresh = crate::git::git_command_in_test();
                refresh.args(args).current_dir(at).output().unwrap();
                let _ = std::fs::write(
                    goes.own(&weave).join("FETCH_HEAD"),
                    written.get().to_string(),
                );
                written.set(written.get() + usize::from(form() != Some(before)));
            });
            went(&weave, goes, ended);
            assert!(written.get() > 5, "{goes:?}: {}", written.get());
        }
    }

    #[test]
    fn a_lock_that_git_has_on_the_index_for_a_moment_is_waited_for_and_one_that_stays_is_named() {
        for goes in BOTH {
            for stays in [false, true] {
                let (_dir, weave) = ready(goes);
                let lock = goes.own(&weave).join("index.lock");
                std::fs::write(&lock, "").unwrap();
                let ended = std::thread::scope(|scope| {
                    if !stays {
                        scope.spawn(|| {
                            std::thread::sleep(std::time::Duration::from_millis(200));
                            std::fs::remove_file(&lock).unwrap();
                        });
                    }
                    takes(&weave, goes, |_| {})
                });
                if !stays {
                    went(&weave, goes, ended);
                    continue;
                }
                let Ok(Planned::Refused(why)) = ended else {
                    panic!("{goes:?}: {ended:?}");
                };
                assert!(why.contains("git is at work in it"), "{why}");
                assert!(why.contains("index.lock"), "{why}");
            }
        }
    }

    type Deed = fn(&Path);

    /// The file that goes, and none in it.
    const ITSELF: &str = "itself";
    const REPOSITORY: &str = "target/of-theirs/own";

    /// What a person does, and the file that has it.
    const THEIRS: [(&str, &str, Deed); 6] = [
        ("a tracked file", "f", |at| {
            std::fs::write(at.join("f"), "theirs").unwrap();
        }),
        ("a new file", "own", |at| {
            std::fs::write(at.join("own"), "theirs").unwrap();
        }),
        ("an ignored file that nobody declares", "kept-out", |at| {
            std::fs::write(at.join("kept-out"), "theirs").unwrap();
        }),
        ("a text that only the index has", "index", |at| {
            let dir = crate::tempdir().unwrap();
            let blob = dir.path().join("blob");
            std::fs::write(&blob, "theirs").unwrap();
            let blob = git(at, &["hash-object", "-w", blob.to_str().unwrap()]);
            let entry = format!("100644,{blob},f");
            let _ = crate::git::git_command_in_test()
                .args(["update-index", "--cacheinfo", &entry])
                .current_dir(at)
                .output();
        }),
        ("another text in it", ITSELF, |at| {
            std::fs::write(at, "theirs").unwrap();
        }),
        ("a repository in the output", REPOSITORY, |at| {
            let own = at.join("target/of-theirs");
            std::fs::create_dir(&own).unwrap();
            git(&own, &["init", "-q"]);
            std::fs::write(own.join("own"), "theirs").unwrap();
        }),
    ];

    fn at_or_in(place: &Path, file: &str) -> PathBuf {
        match file {
            ITSELF => place.to_path_buf(),
            file => place.join(file),
        }
    }

    /// Nobody can read the first, and whoever opened the second would wait for ever.
    #[cfg(unix)]
    #[test]
    fn a_file_a_pipe_and_a_socket_at_a_root_go_and_none_is_opened() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, weave) = made();
        let [file, pipe, socket] = ["file", "pipe", "s"].map(|name| weave.dir.join(name));
        std::fs::write(&file, "closed").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        nix::unistd::mkfifo(&pipe, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
        // Its path may be longer than a socket's can be.
        let short = crate::tempdir().unwrap();
        let _listens = std::os::unix::net::UnixListener::bind(short.path().join("s")).unwrap();
        std::fs::rename(short.path().join("s"), &socket).unwrap();
        let now = weave.writer().snapshot();
        let plan = weave.plan(|draft| {
            for (name, held_by) in [
                ("file", HeldBy::AnythingInIt),
                ("pipe", HeldBy::AnythingInIt),
                ("s", HeldBy::Repositories),
            ] {
                let goes = now.entry_that_goes(&weave.at_root(name), held_by);
                draft.takes_whole_away(goes.unwrap());
            }
        });
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        let ended = went.unwrap().unwrap();
        assert!(ended.told.iter().all(|it| it.became == Became::Written));
        for at in [file, pipe, socket] {
            assert!(at.symlink_metadata().is_err(), "{}", at.display());
        }
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn what_a_person_saves_as_it_goes_has_it_stay_and_is_named() {
        for goes in ALL {
            for when in goes.before_the_looks() {
                for (what, file, deed) in THEIRS.iter().filter(|it| goes.is_held_by(it.1)) {
                    let case = format!("{goes:?}, {what}, before `{when}`");
                    let (_dir, weave) = ready(goes);
                    let is_done = Cell::new(false);
                    let ended = takes(&weave, goes, |at| {
                        if at == when && !is_done.replace(true) {
                            deed(&lies(&weave, goes));
                        }
                    });
                    assert!(is_done.get(), "{case}");
                    let place = lies(&weave, goes);
                    let theirs = match *file {
                        "index" => git(&place, &["show", ":f"]),
                        file => std::fs::read_to_string(at_or_in(&place, file))
                            .unwrap_or_else(|e| panic!("{case}: {e}: {ended:?}")),
                    };
                    assert_eq!(theirs, "theirs", "{case}: {ended:?}");
                    let is_whole = goes == Goes::File || place.join("f").exists();
                    assert!(is_whole, "{case}: {ended:?}");
                    let is_named = match &ended {
                        Err(NotWritten::WentBack(ended)) => !ended.why.is_empty(),
                        Ok(Planned::Plan(Some(ended))) => {
                            let left = |became: &Became| matches!(became, Became::Left(_));
                            ended.told.iter().any(|it| left(&it.became))
                                || ended.still_aside == [place]
                        }
                        _ => false,
                    };
                    assert!(is_named, "{case}: {ended:?}");
                }
            }
        }
    }

    /// Where tools clone, and a person too: what git knows nothing of, what it ignores,
    /// and what is a tool's output.
    const OTHERS: [&str; 3] = ["modules/one", "kept-out", "target/_deps/one"];

    /// With a commit, a repository in it and a checkout linked to it.
    fn make_another(at: &Path) {
        std::fs::create_dir_all(at).unwrap();
        git(at, &["init", "-q", "--template="]);
        std::fs::write(at.join("f"), "f").unwrap();
        git(at, &["add", "f"]);
        git(at, &["commit", "-q", "-m", "f"]);
        git(at, &["worktree", "add", "-q", "linked"]);
        git(at, &["init", "-q", "--template=", "deep/in-it"]);
    }

    #[test]
    fn another_repository_in_a_checkout_or_a_clone_goes_along_while_nobody_works_there() {
        for goes in BOTH {
            for other in OTHERS {
                let (_dir, weave) = ready(goes);
                make_another(&weave.dir.join(goes.place()).join(other));
                let ended = takes(&weave, goes, |_| {
                    let anew = ["update-index", "--index-version", "4"];
                    let mut index = crate::git::git_command_in_test();
                    let _ = index.args(anew).current_dir(lies(&weave, goes)).output();
                });
                went(&weave, goes, ended);
            }
        }
    }

    #[test]
    fn what_somebody_does_in_another_repository_there_keeps_it_all_and_is_named() {
        let deeds: [(&str, Deed); 3] = [
            ("theirs", |at| {
                std::fs::write(at.join("theirs"), "").unwrap()
            }),
            (".git/refs/heads/theirs", |at| {
                let _ = crate::git::git_command_in_test()
                    .args(["branch", "theirs"])
                    .current_dir(at)
                    .output();
            }),
            ("deep/in-it/theirs", |at| {
                std::fs::write(at.join("deep/in-it/theirs"), "").unwrap();
            }),
        ];
        for goes in BOTH {
            for other in OTHERS {
                for when in goes.before_the_looks() {
                    for (file, deed) in &deeds {
                        let case = format!("{goes:?}, {file} in {other}, before `{when}`");
                        let (_dir, weave) = ready(goes);
                        make_another(&weave.dir.join(goes.place()).join(other));
                        let is_done = Cell::new(false);
                        let ended = takes(&weave, goes, |at| {
                            if at == when && !is_done.replace(true) {
                                deed(&lies(&weave, goes).join(other));
                            }
                        });
                        assert!(is_done.get(), "{case}");
                        let place = lies(&weave, goes);
                        assert!(place.join(other).join(file).exists(), "{case}: {ended:?}");
                        assert!(place.join("f").exists(), "{case}: {ended:?}");
                        let named = format!("the repository {other} in it changed");
                        let is_named = match &ended {
                            Err(NotWritten::WentBack(ended)) => {
                                ended.why.iter().any(|why| why.contains(&named))
                            }
                            Ok(Planned::Plan(Some(ended))) => {
                                let left = |became: &Became| matches!(became, Became::Left(why) if why.contains(&named));
                                ended.told.iter().any(|it| left(&it.became))
                                    || ended.still_aside == [place]
                            }
                            _ => false,
                        };
                        assert!(is_named, "{case}: {ended:?}");
                    }
                }
            }
        }
    }

    /// A verb judges in between, and what it judged is older than the file.
    #[test]
    fn what_a_person_saves_once_it_was_asked_for_and_before_it_is_planned_keeps_it() {
        for goes in ALL {
            let (_dir, weave) = ready(goes);
            let file = match goes {
                Goes::Declared => REPOSITORY,
                Goes::File => ITSELF,
                _ => "own",
            };
            let (_, _, deed) = THEIRS.iter().find(|it| it.1 == file).unwrap();
            let now = weave.writer().snapshot();
            let plan = crate::plan::planned(&now, &|now, mut draft| {
                has_it_go(&weave, goes, now, &mut draft);
                deed(&weave.dir.join(goes.place()));
                Ok(Planned::Plan(draft))
            });
            let Ok(Planned::Plan(plan)) = plan else {
                panic!("{goes:?}: {plan:?}");
            };
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            assert!(
                matches!(went, Err(NotWritten::Moved(_))),
                "{goes:?}: {went:?}"
            );
            let theirs = at_or_in(&weave.dir.join(goes.place()), file);
            assert_eq!(std::fs::read(theirs).unwrap(), b"theirs", "{goes:?}");
        }
    }

    #[test]
    fn only_what_git_ignores_whole_under_a_declared_name_is_output() {
        for goes in BOTH {
            let (_dir, weave) = ready(goes);
            let at = weave.dir.join(goes.place());
            let info = weave.store(goes.clone()).0.join("info/exclude");
            std::fs::write(info, "target\nkept-out\n").unwrap();
            for file in ["web/target/x", "has/target/tracked", "kept-out/target/x"] {
                let file = at.join(file);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, "x").unwrap();
            }
            git(&at, &["add", "-f", "has/target/tracked"]);
            git(&at, &["commit", "-q", "-m", "has one"]);
            std::fs::write(at.join("has/target/beside"), "x").unwrap();
            let now = weave.writer().snapshot();
            let plan = weave.plan(|draft| has_it_go(&weave, goes, &now, draft));
            let holds = match &plan.changes()[0] {
                Change::Linked(it) => it.holds.clone(),
                Change::Clone(it) => it.holds.clone(),
                other => panic!("{other:?}"),
            };
            let outputs = holds.unwrap().outputs;
            let outputs: Vec<_> = outputs.iter().map(|path| path.to_string()).collect();
            assert_eq!(outputs, ["target", "web/target"], "{goes:?}");
        }
    }
}
