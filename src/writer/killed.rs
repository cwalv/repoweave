//! The writer killed before every effect it makes, whatever they are, and the
//! next command after it.
//!
//! The run numbers its effects itself, and a case ends where a run gets through
//! without being stopped, so no effect is chosen and none left out. The kill is
//! one the process sends itself, which lets nothing in it tidy up. What it
//! can't show is a kill inside an effect: that the files of
//! [`durable_file`](crate::durable_file) appear whole, and what a git killed in
//! the middle of its commit leaves.

#![cfg(unix)]

#[cfg(test)]
mod tests {
    use crate::plan::Change;
    use crate::writer::effects::Watch;
    use crate::writer::on_disk::sample::{git, Kind, Side, Weave};
    use crate::writer::{NotWritten, Way, Went, Writer};
    use std::cell::Cell;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const DEED: &str = "RWV_TEST_WRITER_DEED";
    const DIR: &str = "RWV_TEST_WRITER_DIR";
    const KINDS: &str = "RWV_TEST_WRITER_KINDS";
    const STOP: &str = "RWV_TEST_WRITER_STOP";
    const DIES: &str = "RWV_TEST_WRITER_DIES";
    const OUTCOME: &str = "outcome";
    const GIT: &str = "git-that-ran";
    const SO: &str = "went-on";
    const CHILD: &str = "child";
    const ASKED: &str = "RWV_TEST_WRITER_ASKED";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Dies {
        /// rwv alone; git sees its input end and removes its locks itself.
        Rwv,
        /// Git first, with its locks left where they are.
        GitToo,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Deed {
        Write,
        Undo,
        Next,
        NextAtLast,
        WithAChild,
        Stopped,
    }

    struct Kill {
        at: usize,
        /// How many effects came before the first that counts.
        since: Cell<Option<usize>>,
        dies: Dies,
        /// Beside the weave, where no test looks for what is left.
        noted_in: PathBuf,
        made: Cell<usize>,
    }

    impl Watch for Kill {
        fn before(&self, n: usize, _: &str, git: &[u32]) {
            if self.since.get().is_none_or(|since| n != since + self.at) {
                self.made.set(n);
                return;
            }
            let ran: Vec<String> = git.iter().map(ToString::to_string).collect();
            std::fs::write(self.noted_in.join(GIT), ran.join("\n")).unwrap();
            if self.dies == Dies::GitToo {
                for process in git {
                    kill(*process);
                }
            }
            kill(std::process::id());
        }

        fn after(&self, _: usize) {}
    }

    fn kill(process: u32) {
        let process = nix::unistd::Pid::from_raw(i32::try_from(process).unwrap());
        nix::sys::signal::kill(process, nix::sys::signal::Signal::SIGKILL).unwrap();
        while process == nix::unistd::getpid() {
            std::thread::park();
        }
        // It's a child of this process, and gone only once that has asked.
        let _ = nix::sys::wait::waitpid(process, None);
    }

    /// Its own name for the parent to start, checked by the outcome it must leave.
    #[test]
    fn plays_the_writer() {
        let Ok(deed) = std::env::var(DEED) else {
            return;
        };
        let var = |name| std::env::var(name).unwrap();
        let dir = PathBuf::from(var(DIR));
        let weave = Weave {
            dir: dir.join("weave"),
        };
        let watch = Kill {
            at: var(STOP).parse().unwrap(),
            since: Cell::new((deed != "stopped").then_some(0)),
            made: Cell::new(0),
            dies: match var(DIES).as_str() {
                "rwv" => Dies::Rwv,
                _ => Dies::GitToo,
            },
            noted_in: dir.clone(),
        };
        let writer = weave.watched(&watch);
        let went = match deed.as_str() {
            "write" => writer.write(
                &weave.plan_of_all(&kinds_named(&var(KINDS))),
                &weave.typed("write"),
            ),
            "undo" => {
                let entries = writer.finished(&weave.store("a")).unwrap();
                let last = entries[0].as_ref().unwrap();
                assert_eq!(last.verb(), "write");
                let plan = writer.taking_back(last).unwrap();
                let mut typed = weave.typed("undo");
                typed.takes_back = Some(last.id().to_owned());
                writer.write(&plan, &typed)
            }
            "next" => weave.next(&writer),
            "nextatlast" => loop {
                let went = weave.next(&writer);
                if !matches!(went.this, Err(NotWritten::Moved(_))) {
                    break went;
                }
            },
            "stopped" => {
                let asked = Cell::new(var(ASKED).parse::<usize>().unwrap());
                let stopped = || {
                    asked.set(asked.get().saturating_sub(1));
                    if asked.get() == 0 && watch.since.get().is_none() {
                        watch.since.set(Some(watch.made.get()));
                    }
                    asked.get() == 0
                };
                let writer = Writer {
                    stopped: &stopped,
                    ..writer
                };
                let plan = weave.plan_of_all(&kinds_named(&var(KINDS)));
                let went = writer.write(&plan, &weave.typed("write"));
                assert!(matches!(went.this, Err(NotWritten::WentBack(_)) | Ok(_)));
                std::fs::write(dir.join(SO), format!("{}", went.this.is_ok())).unwrap();
                Went {
                    before: Vec::new(),
                    this: Ok(None),
                }
            }
            "withachild" => {
                let watch = WithAChild(&dir);
                let plan = weave.plan_of_all(&kinds_named(&var(KINDS)));
                weave.watched(&watch).write(&plan, &weave.typed("write"))
            }
            other => panic!("{other}"),
        };
        let went = went.this;
        let went = went.map_or_else(|e| format!("{e:#}"), |_| "written".to_owned());
        std::fs::write(dir.join(OUTCOME), went).unwrap();
    }

    fn kinds_named(names: &str) -> Vec<Kind> {
        let named = |kind: &&Kind| names.split(',').any(|name| name == format!("{kind:?}"));
        Kind::ALL.iter().filter(named).copied().collect()
    }

    struct Case {
        dir: PathBuf,
        weave: Weave,
        kinds: Vec<Kind>,
        changes: Vec<Change>,
        dies: Dies,
        /// Whether to stop is answered with yes from the time it is asked for
        /// the `asked`th time.
        asked: usize,
    }

    impl Case {
        fn new(template: &Weave, dir: &Path, kinds: &[Kind], dies: Dies) -> Self {
            let weave = template.copied(&dir.join("weave"));
            Self {
                changes: weave.plan_of_all(kinds).changes().to_vec(),
                dir: dir.to_path_buf(),
                kinds: kinds.to_vec(),
                weave,
                dies,
                asked: 0,
            }
        }

        fn child(&self, deed: Deed, stop: usize) -> std::process::Command {
            let kinds: Vec<String> = self.kinds.iter().map(|kind| format!("{kind:?}")).collect();
            let name = concat!(module_path!(), "::plays_the_writer");
            let name = name.split_once("::").unwrap().1;
            let mut child = crate::test_env::command(std::env::current_exe().unwrap());
            child
                .args(["--exact", name, "--test-threads=1", "--nocapture"])
                // The homes a killed process leaves go with the case.
                .env("TMPDIR", &self.dir)
                .env(DEED, format!("{deed:?}").to_lowercase())
                .env(DIR, &self.dir)
                .env(KINDS, kinds.join(","))
                .env(STOP, stop.to_string())
                .env(DIES, format!("{:?}", self.dies).to_lowercase())
                .env(ASKED, self.asked.to_string());
            child
        }

        /// Whether `deed` was killed at effect `stop`, or got through before it.
        fn killed(&self, deed: Deed, stop: usize) -> bool {
            let _ = std::fs::remove_file(self.dir.join(OUTCOME));
            let out = self.child(deed, stop).output().unwrap();
            match std::fs::read_to_string(self.dir.join(OUTCOME)) {
                Ok(went) => {
                    assert_eq!(went, "written", "{deed:?}");
                    false
                }
                Err(_) => {
                    use std::os::unix::process::ExitStatusExt;
                    let said = String::from_utf8_lossy(&out.stderr);
                    assert_eq!(out.status.signal(), Some(9), "{deed:?} at {stop}: {said}");
                    true
                }
            }
        }

        /// Take what the changes led to for where they come from.
        fn turn_round(&mut self) {
            for change in &mut self.changes {
                *change = change.clone().reversed();
            }
        }

        fn sides(&self) -> Vec<Side> {
            self.weave.sides_of(&self.changes)
        }

        fn all_stand_at_a_side(&self, at: &str) {
            for (change, side) in self.changes.iter().zip(self.sides()) {
                assert!(
                    !matches!(side, Side::Neither(_)),
                    "{at}: {change}: {side:?}"
                );
            }
        }

        /// The files that git left and a standing entry says were its own.
        fn noted(&self) -> Vec<PathBuf> {
            let open = self.weave.writer().open().unwrap();
            assert!(open.unreadable.is_empty(), "{:?}", open.unreadable);
            let git = open.entries.into_iter().flat_map(|entry| entry.git);
            let files = git.flat_map(|held| held.files);
            let still = files.filter(crate::writer::disk::FileSeen::stands);
            still.map(|file| file.path).collect()
        }

        /// Whether an entry was written since the last git took its locks.
        fn the_entry_knows_every_git(&self) -> bool {
            let open = self.weave.writer().open().unwrap().entries.into_iter();
            let noted: Vec<String> = open
                .flat_map(|entry| entry.git)
                .map(|held| held.process.pid.to_string())
                .collect();
            let ran = std::fs::read_to_string(self.dir.join(GIT)).unwrap();
            ran.lines().count() > 0 && ran.lines().all(|pid| noted.iter().any(|one| one == pid))
        }

        /// The next command ends whatever stands open. Where git died before an
        /// entry could note its locks they are nobody's, so a person removes those
        /// it names.
        fn the_next_command_ends_it(&self, at: &str) {
            if self.weave.entry_files().is_empty() {
                self.wait_for_git();
            }
            let noted = self.noted();
            if self.the_entry_knows_every_git() {
                let left = self.weave.left_by_git();
                let unknown: Vec<_> = left.iter().filter(|file| !noted.contains(file)).collect();
                assert!(unknown.is_empty(), "{at}: no entry notes {unknown:?}");
            }
            let mut tries = 0;
            while let Err(why) = self.weave.next(&self.weave.writer()).this {
                let why = why.to_string();
                tries += 1;
                assert!(self.dies == Dies::GitToo && tries < 9, "{at}: {why}");
                let mut named = self.weave.left_by_git();
                named.retain(|file| why.contains(file.to_str().unwrap()));
                assert!(!named.is_empty(), "{at}: {why}");
                for file in named {
                    assert!(!noted.contains(&file), "{at}: {} is ours", file.display());
                    std::fs::remove_file(file).unwrap();
                }
            }
            let left = self.weave.left_by_git();
            let nobodys = |file: &PathBuf| self.dies == Dies::GitToo && !noted.contains(file);
            assert!(left.iter().all(nobodys), "{at}: {left:?}");
            assert_eq!(self.weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
        }

        /// Git goes by itself, but only after rwv has.
        fn wait_for_git(&self) {
            let ran = std::fs::read_to_string(self.dir.join(GIT)).unwrap();
            for process in ran.lines() {
                let holder =
                    crate::liveness::body_of(process.parse().unwrap(), &crate::liveness::host());
                while !crate::liveness::holder_is_gone(&holder) {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }

        fn all_are(&self, side: &Side, at: &str) {
            let sides = self.sides();
            assert!(sides.iter().all(|now| now == side), "{at}: {sides:?}");
        }
    }

    /// Every kind by itself, and all of them in one plan.
    fn plans() -> Vec<Vec<Kind>> {
        let each = Kind::ALL.iter().map(|kind| vec![*kind]);
        each.chain([Kind::ALL.to_vec()]).collect()
    }

    /// Run `case` for 1, 2, 3 and so on until one answers that nothing was
    /// stopped, some at a time, and answer how many were.
    fn until_through(case: impl Fn(usize) -> bool + Sync) -> usize {
        let (next, through) = (AtomicUsize::new(1), AtomicUsize::new(usize::MAX));
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get().min(8));
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    let n = next.fetch_add(1, Ordering::SeqCst);
                    if n >= through.load(Ordering::SeqCst) {
                        break;
                    }
                    if !case(n) {
                        through.fetch_min(n, Ordering::SeqCst);
                    }
                });
            }
        });
        through.into_inner() - 1
    }

    fn storages(test: impl Fn(&Weave)) {
        for storage in crate::git::ref_storages() {
            let dir = crate::tempdir().unwrap();
            test(&Weave::make(&dir.path().join("template"), storage));
        }
    }

    /// For what no storage of refs has a part in.
    fn in_files(test: impl Fn(&Weave)) {
        let dir = crate::tempdir().unwrap();
        test(&Weave::make(&dir.path().join("template"), &[]));
    }

    fn forward(dies: Dies) {
        storages(|template| {
            for kinds in plans() {
                let stopped = until_through(|n| {
                    let dir = crate::tempdir().unwrap();
                    let case = Case::new(template, dir.path(), &kinds, dies);
                    let at = format!("{kinds:?}, {dies:?} dies, effect {n}");
                    if !case.killed(Deed::Write, n) {
                        case.all_are(&Side::To, &at);
                        return false;
                    }
                    case.all_stand_at_a_side(&at);
                    let stood_open = !case.weave.entry_files().is_empty();
                    case.the_next_command_ends_it(&at);
                    match (stood_open, dies) {
                        (true, Dies::Rwv) => case.all_are(&Side::To, &at),
                        _ => case.all_are(&case.sides()[0], &at),
                    }
                    true
                });
                assert!(stopped > 5 + kinds.len(), "{kinds:?}: {stopped} effects");
            }
        });
    }

    #[test]
    fn a_run_killed_before_any_effect_is_all_or_nothing_after_the_next_command() {
        forward(Dies::Rwv);
    }

    #[test]
    fn a_run_killed_with_its_git_is_all_or_nothing_after_the_next_command() {
        forward(Dies::GitToo);
    }

    /// The first effect after the stop is the one that has the entry say so.
    #[test]
    fn what_a_person_stopped_goes_back_though_it_is_killed_on_the_way() {
        in_files(|template| {
            for asked in 1.. {
                let through = AtomicUsize::new(0);
                let stopped = until_through(|n| {
                    let dir = crate::tempdir().unwrap();
                    let mut case = Case::new(template, dir.path(), Kind::ALL, Dies::Rwv);
                    case.asked = asked;
                    let at = format!("stopped at question {asked}, effect {n} since");
                    if !case.killed(Deed::Stopped, n) {
                        let went_on = std::fs::read_to_string(dir.path().join(SO)).unwrap();
                        through.fetch_add(usize::from(went_on == "true"), Ordering::SeqCst);
                        return false;
                    }
                    case.the_next_command_ends_it(&at);
                    match n {
                        1 => case.all_are(&case.sides()[0], &at),
                        _ => case.all_are(&Side::From, &at),
                    }
                    true
                });
                if through.into_inner() > 0 {
                    assert!(asked > 4, "{asked}");
                    break;
                }
                assert!(stopped > 3, "{stopped}");
            }
        });
    }

    /// This test's process, which runs all the while, stands for whatever got the
    /// number of the git that was killed.
    #[test]
    fn a_process_that_got_the_number_of_a_killed_git_does_not_hold_up_the_entry() {
        in_files(|template| {
            let mut stop = 0;
            let (_dir, case) = loop {
                stop += 1;
                let dir = crate::tempdir().unwrap();
                let case = Case::new(template, dir.path(), Kind::ALL, Dies::GitToo);
                assert!(
                    case.killed(Deed::Write, stop),
                    "no kill left a lock an entry notes"
                );
                if !case.weave.entry_files().is_empty() && !case.noted().is_empty() {
                    break (dir, case);
                }
            };
            let file = &case.weave.entry_files()[0];
            let text = std::fs::read(file).unwrap();
            let mut entry: serde_json::Value = serde_json::from_slice(&text).unwrap();
            for held in entry["git"].as_array_mut().unwrap() {
                if held["process"]["born"].is_null() {
                    return crate::report_skip("this platform doesn't say when a process began");
                }
                held["process"]["pid"] = std::process::id().into();
            }
            std::fs::write(file, entry.to_string()).unwrap();
            case.the_next_command_ends_it("its git's number taken again");
            case.all_are(&Side::To, "its git's number taken again");
        });
    }

    /// Of a store whose git was killed among its refs.
    #[test]
    fn refs_of_which_git_moved_only_some_are_all_moved_by_the_next_command() {
        in_files(|template| {
            let mut stop = 0;
            let (_dir, case) = loop {
                stop += 1;
                let dir = crate::tempdir().unwrap();
                let case = Case::new(template, dir.path(), Kind::ALL, Dies::GitToo);
                assert!(
                    case.killed(Deed::Write, stop),
                    "no kill was after the files"
                );
                let sides = case.changes.iter().zip(case.sides());
                let mut notes = sides.filter(|(change, _)| Kind::of(change) == Kind::Note);
                if notes.all(|(_, side)| side == Side::To) {
                    break (dir, case);
                }
            };
            let a = case.weave.dir.join("a");
            std::fs::remove_file(a.join(".git/refs/heads/moves.lock")).unwrap();
            git(&a, &["update-ref", "refs/heads/moves", "refs/x/two"]);
            case.the_next_command_ends_it("one of a store's refs moved");
            case.all_are(&Side::To, "one of a store's refs moved");
        });
    }

    /// Each is what a kill within one effect can leave: a file on its way to
    /// its name, and a claim whose process wrote nothing in it.
    #[test]
    fn what_a_kill_within_an_effect_leaves_is_gone_after_the_next_command() {
        in_files(|template| {
            let entries = template.dir.join(crate::writer::ENTRIES_DIR);
            std::fs::create_dir_all(&entries).unwrap();
            let temp = format!("0000000000001-00000000.json.tmp.1.{:016x}.0", 7);
            std::fs::write(entries.join(temp), "{\"head").unwrap();
            for at in [entries, template.store("a").0] {
                std::fs::write(at.join(crate::writer::CLAIM), "").unwrap();
            }
            template.next(&template.writer()).this.unwrap();
            assert_eq!(template.left_by_rwv(), Vec::<PathBuf>::new());
        });
    }

    /// The place in the sample of one change of each kind.
    fn one_of_each_kind(changes: &[Change]) -> Vec<usize> {
        let first = |kind| changes.iter().position(|change| Kind::of(change) == kind);
        Kind::ALL.iter().map(|kind| first(*kind).unwrap()).collect()
    }

    /// What a person put at the change `theirs` stands, and all the rest is on one
    /// side: the one it came from, but for a file changed once a ref had moved.
    fn theirs_stands(case: &Case, theirs: usize, on: bool, at: &str) {
        let mut sides = case.sides();
        let stands = sides.remove(theirs);
        assert!(matches!(stands, Side::Neither(_)), "{at}: {stands:?}");
        let expected = if on { Side::To } else { Side::From };
        assert!(
            sides.iter().all(|side| *side == expected),
            "{at}: {sides:?}"
        );
    }

    /// A person at work once rwv and its git are gone. Answers whether the next
    /// command goes on all the same.
    fn disturb(case: &Case, theirs: usize, at: &str) -> bool {
        let sides = case.changes.iter().zip(case.sides());
        let mut refs = sides.filter(|(change, _)| Kind::of(change) == Kind::Ref);
        let moved = refs.any(|(_, side)| side == Side::To);
        let at_a_file = Kind::of(&case.changes[theirs]) != Kind::Ref;
        case.wait_for_git();
        assert!(case.weave.disturb(&case.changes[theirs]), "{at}");
        moved && at_a_file
    }

    #[test]
    fn what_a_person_did_since_the_kill_stands_whatever_it_was_and_whenever() {
        in_files(|template| {
            let plan = template.plan_of_all(Kind::ALL);
            let each = (0..plan.changes().len()).collect();
            let undone = one_of_each_kind(plan.changes());
            for (deed, of) in [(Deed::Write, each), (Deed::Undo, undone)] {
                for theirs in of {
                    until_through(|n| {
                        let dir = crate::tempdir().unwrap();
                        let mut case = Case::new(template, dir.path(), Kind::ALL, Dies::Rwv);
                        if deed == Deed::Undo {
                            assert!(!case.killed(Deed::Write, usize::MAX));
                            case.turn_round();
                        }
                        if !case.killed(deed, n) {
                            return false;
                        }
                        if !case.weave.entry_files().is_empty() {
                            let at = format!("{deed:?}, effect {n}, {}", case.changes[theirs]);
                            let on = disturb(&case, theirs, &at);
                            case.the_next_command_ends_it(&at);
                            theirs_stands(&case, theirs, on, &at);
                        }
                        true
                    });
                }
            }
        });
    }

    /// The first kill at every effect that leaves an entry, and the second at every
    /// effect of the command that ends it, up to where that entry is gone, where a person may have been at the
    /// change `theirs` in between.
    fn twice(template: &Weave, dies: Dies, theirs: Option<usize>) -> usize {
        let went = AtomicUsize::new(0);
        let kinds = Kind::ALL;
        let mut first = 0;
        loop {
            first += 1;
            let dir = crate::tempdir().unwrap();
            let once = Case::new(template, dir.path(), kinds, dies);
            if !once.killed(Deed::Write, first) {
                return went.into_inner();
            }
            if once.weave.entry_files().is_empty() {
                continue;
            }
            until_through(|second| {
                let dir = crate::tempdir().unwrap();
                let case = Case::new(template, dir.path(), kinds, dies);
                let at = format!("{dies:?} dies, effects {first} and {second}, {theirs:?}");
                assert!(case.killed(Deed::Write, first), "{at}");
                let on = theirs.map(|theirs| disturb(&case, theirs, &at));
                let entry = case.weave.entry_files();
                let killed = case.killed(Deed::Next, second);
                let still = entry.iter().all(|file| file.exists());
                went.fetch_add(1, Ordering::SeqCst);
                if killed {
                    case.the_next_command_ends_it(&at);
                }
                match theirs {
                    Some(theirs) => theirs_stands(&case, theirs, on == Some(true), &at),
                    None if dies == Dies::Rwv => case.all_are(&Side::To, &at),
                    None => case.all_are(&case.sides()[0], &at),
                }
                killed && still
            });
        }
    }

    #[test]
    fn going_on_killed_before_any_effect_still_goes_on() {
        in_files(|template| assert!(twice(template, Dies::Rwv, None) > 50));
    }

    #[test]
    fn going_on_killed_with_its_git_is_all_or_nothing_after_the_next_command() {
        in_files(|template| assert!(twice(template, Dies::GitToo, None) > 50));
    }

    #[test]
    fn an_end_killed_before_any_effect_leaves_what_a_person_did_in_between() {
        in_files(|template| {
            for theirs in one_of_each_kind(template.plan_of_all(Kind::ALL).changes()) {
                assert!(twice(template, Dies::Rwv, Some(theirs)) > 50);
            }
        });
    }

    #[test]
    fn an_undo_killed_before_any_effect_is_all_or_nothing_after_the_next_command() {
        let undone = |template: &Weave, dies: Dies| {
            until_through(|n| {
                let dir = crate::tempdir().unwrap();
                let case = Case::new(template, dir.path(), Kind::ALL, dies);
                let at = format!("undo, {dies:?} dies, effect {n}");
                assert!(!case.killed(Deed::Write, usize::MAX));
                case.all_are(&Side::To, &at);
                if !case.killed(Deed::Undo, n) {
                    case.all_are(&Side::From, &at);
                    return false;
                }
                case.all_stand_at_a_side(&at);
                let stood_open = !case.weave.entry_files().is_empty();
                case.the_next_command_ends_it(&at);
                match (stood_open, dies) {
                    (true, Dies::Rwv) => case.all_are(&Side::From, &at),
                    _ => case.all_are(&case.sides()[0], &at),
                }
                true
            });
        };
        storages(|template| undone(template, Dies::Rwv));
        in_files(|template| undone(template, Dies::GitToo));
    }

    /// Git keeps its locks for as long as anybody holds the end of the pipe it
    /// reads, so no other child of rwv's may.
    #[test]
    fn a_child_that_outlives_the_writer_keeps_no_ref_locked() {
        storages(|template| {
            let dir = crate::tempdir().unwrap();
            let case = Case::new(template, dir.path(), Kind::ALL, Dies::Rwv);
            assert!(case.killed(Deed::WithAChild, 0));
            let child = std::fs::read_to_string(dir.path().join(CHILD)).unwrap();
            let child = nix::unistd::Pid::from_raw(child.parse().unwrap());
            case.wait_for_git();
            assert_eq!(
                nix::sys::signal::kill(child, None),
                Ok(()),
                "it ended first"
            );
            let left = case.weave.left_by_git();
            nix::sys::signal::kill(child, nix::sys::signal::Signal::SIGKILL).unwrap();
            assert_eq!(left, Vec::<PathBuf>::new());
        });
    }

    /// Dies once git has the refs locked and another child runs.
    struct WithAChild<'d>(&'d Path);

    impl Watch for WithAChild<'_> {
        fn before(&self, _: usize, _: &str, git: &[u32]) {
            if git.is_empty() {
                return;
            }
            let ran: Vec<String> = git.iter().map(ToString::to_string).collect();
            std::fs::write(self.0.join(GIT), ran.join("\n")).unwrap();
            let null = std::process::Stdio::null;
            let mut other = crate::test_env::command("sleep");
            let other = other.arg("120").stdin(null()).stdout(null()).stderr(null());
            // It's to outlive this process, so nobody waits for it.
            let other = Box::leak(Box::new(other.spawn().unwrap()));
            std::fs::write(self.0.join(CHILD), other.id().to_string()).unwrap();
            kill(std::process::id());
        }

        fn after(&self, _: usize) {}
    }

    /// Each adds one `+` to what it read, so one lost to another would be missing.
    #[test]
    fn processes_that_write_at_once_lose_nothing_of_each_others() {
        in_files(|template| {
            const AT_ONCE: usize = 6;
            let dir = crate::tempdir().unwrap();
            let case = Case::new(template, dir.path(), Kind::ALL, Dies::Rwv);
            let mut running: Vec<_> = (0..AT_ONCE)
                .map(|_| {
                    let mut child = case.child(Deed::NextAtLast, 0);
                    child.stdout(std::process::Stdio::null()).spawn().unwrap()
                })
                .collect();
            assert!(running
                .iter_mut()
                .all(|child| child.wait().unwrap().success()));
            let said = std::fs::read_to_string(case.weave.note("next")).unwrap();
            assert_eq!(said, "+".repeat(AT_ONCE));
            assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
        });
    }

    /// One store's refs moved and the other's not, and then a person at both.
    #[test]
    fn what_can_go_neither_on_nor_back_stays_and_keeps_out_only_who_needs_it() {
        in_files(|template| {
            let halfway = |case: &Case| {
                let sides = case.sides();
                let refs = case.changes.iter().zip(sides);
                let refs = refs.filter(|(change, _)| Kind::of(change) == Kind::Ref);
                let of = |to: Side| refs.clone().any(|(_, side)| side == to);
                of(Side::From) && of(Side::To)
            };
            let mut stop = 1;
            let (_dir, case) = loop {
                let dir = crate::tempdir().unwrap();
                let case = Case::new(template, dir.path(), Kind::ALL, Dies::Rwv);
                assert!(
                    case.killed(Deed::Write, stop),
                    "no kill was between the stores"
                );
                if halfway(&case) {
                    break (dir, case);
                }
                stop += 1;
            };
            case.wait_for_git();
            let weave = &case.weave;
            let (a, b) = (weave.dir.join("a"), weave.dir.join("b"));
            let stood = weave.stands("b", "refs/heads/back").unwrap();
            let three = weave.commit("a", "three");
            git(&a, &["update-ref", "refs/heads/moves", three.as_str()]);
            git(&b, &["update-ref", "refs/heads/back", "refs/x/apart"]);
            let sides = case.sides();

            let why = weave.next(&weave.writer()).this.unwrap_err();
            assert!(matches!(why, NotWritten::Stuck { .. }), "{why}");
            let why = why.to_string();
            assert!(why.contains("went on from branch moves"), "{why}");
            assert!(why.contains("branch back in"), "{why}");
            assert_eq!(case.sides(), sides);
            assert_eq!(weave.entry_files().len(), 1);

            let elsewhere = weave.plan(|draft| {
                draft.moves(weave.branch("c", "moves"), Some(weave.commit("c", "two")));
            });
            let mut typed = weave.typed("elsewhere");
            typed.kept_in = weave.store("c");
            let went = weave.writer().write(&elsewhere, &typed);
            assert_eq!(
                (went.before.len(), went.this.unwrap().unwrap().way),
                (0, Way::On)
            );

            git(&b, &["update-ref", "refs/heads/back", &stood]);
            let went = weave.next(&weave.writer());
            went.this.unwrap();
            assert_eq!(went.before.len(), 1);
            assert_eq!(went.before[0].way, Way::On);
            assert_eq!(
                weave.stands("a", "refs/heads/moves").as_deref(),
                Some(three.as_str())
            );
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        });
    }

    /// The sample is of every kind, and each kind's part of it changes that kind.
    #[test]
    fn every_kind_has_a_sample_that_changes_it() {
        storages(|weave| {
            for kind in Kind::ALL {
                let plan = weave.plan_of_all(&[*kind]);
                assert!(plan.changes().len() > 1);
                assert!(plan
                    .changes()
                    .iter()
                    .all(|change| Kind::of(change) == *kind));
            }
            let ended = weave
                .writer()
                .write(&weave.plan_of_all(Kind::ALL), &weave.typed("write"));
            assert_eq!(ended.this.unwrap().unwrap().way, Way::On);
        });
    }
}
