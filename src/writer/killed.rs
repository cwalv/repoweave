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
    mod afterwards;
    mod beside;
    mod by_word;
    #[cfg(not(target_vendor = "apple"))]
    mod bytes;
    mod clones;
    mod comes_alone;
    mod committed_since;
    mod drifted;
    mod filters;
    mod folders;
    mod goes_on;
    mod handed_over;
    mod hooks;
    mod ignored;
    mod in_no_store;
    mod in_part;
    mod in_the_gap;
    mod index_alone;
    mod kept_out;
    mod laid;
    mod led_back;
    mod line_endings;
    mod locks;
    mod lone;
    mod manifest;
    mod outputs;
    mod quick;
    mod restored;
    mod sends;
    mod side_by_side;
    mod submodules;
    mod switched;
    mod to_the_byte;
    mod turned;
    mod with_bits;

    use crate::plan::back::{NotBack, WhyNotBack};
    use crate::plan::part::{OfPart, PartAt};
    use crate::plan::snapshot::Snapshot;
    use crate::plan::{
        planned, Change, Draft, FileAt, ForThePerson, Lack, NoneBack, Otherwise, Plan, Planned,
    };
    use crate::vcs::CommitId;
    use crate::whose::change::Thing;
    use crate::whose::facts::Unread;
    use crate::writer::effects::{SeesEach, Watch};
    use crate::writer::entry::Entry;
    use crate::writer::making::tests::Project;
    use crate::writer::on_disk::sample::{
        below, git, has_a_third_side, one_of_each_kind, that_go_back, ActKind, Kind, Side, Weave,
    };
    use crate::writer::{records, root_goes};
    use crate::writer::{Became, Ended, NotWritten, Told, Typed, Way, Went, Writer};
    use std::cell::{Cell, RefCell};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    const DEED: &str = "RWV_TEST_WRITER_DEED";
    const DIR: &str = "RWV_TEST_WRITER_DIR";
    const PLAN: &str = "RWV_TEST_WRITER_PLAN";
    const FETCH: &str = "fetch";
    const STORES: &str = "stores";
    const TURNED: &str = "turned";
    const SUBMODULES: &str = "submodules";
    const FOLLOWS: &str = "follows";
    const BESIDE: &str = "beside";
    const UNTRACKED: &str = "untracked";
    const IGNORED: &str = "ignored";
    const GOES_WITH_THEIRS: &str = "goes to a branch with theirs";
    const FOLDERS: &str = "folders";
    const ROOT_GOES: &str = "a root goes";
    const ROOT_GOES_BACK: &str = "a root goes, or back";
    const RECORDS_WITH_MORE: &str = "records with more in them";
    const KEPT_OUT: &str = "kept out";
    const LINE_COMES: &str = "a line comes";
    const INDEX_ALONE: &str = "index alone";
    const FILE_ALONE: &str = "file alone";
    const INDEX_FURTHER: &str = "index and a commit";
    const LONE: &str = "lone";
    const SEVERAL_SWITCH: &str = "several switch";
    const BESIDE_THE_WEAVE: &str = "beside the weave";
    const TO_THE_BYTE: &str = "to the byte";
    const BYTES: &str = "bytes";
    const WITH_BITS: &str = "with bits";
    const SWITCHED: &str = "switched ";
    const LED_BACK: &str = "led back ";
    const HANDED_OVER: &str = "handed over ";
    const DRIFTED: &str = "drifted to ";
    const SENDS: &str = "sends side by side";
    const RESTORED: &str = "restored ";
    const LOCKED: &str = "locked";
    const MOVES: &str = "a clone and a checkout move";
    const COMES_ALONE: &str = "alone comes ";
    const TOLD: &str = "told";
    const STOP: &str = "RWV_TEST_WRITER_STOP";
    const DIES: &str = "RWV_TEST_WRITER_DIES";
    const OUTCOME: &str = "outcome";
    const GIT: &str = "git-that-ran";
    const SO: &str = "went-on";
    const CLAIMS: &str = "came-to-its-claims";
    const CHILD: &str = "child";
    const ASKED: &str = "RWV_TEST_WRITER_ASKED";
    const NAMED: &str = "named";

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
        Makes,
        Undo,
        Next,
        NextAtLast,
        #[cfg(feature = "test-pause")]
        NextAndTold,
        WithAChild,
        Stopped,
        Other,
        ByWord,
        TwoSteps,
        NothingMore,
    }

    /// Does `deed` before each effect, by its name.
    struct Before<F: Fn(&str)>(F);

    impl<F: Fn(&str)> SeesEach for Before<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {}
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

    impl SeesEach for Kill {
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
            "write" => {
                let (name, typed) = (var(PLAN), typed_for(&weave, &var(PLAN)));
                let plan = plan_named(&weave, &name);
                match plan.to_get().is_empty() {
                    true => writer.write(&plan, &typed),
                    false => in_part::tests::fetches(&weave, &writer, &typed),
                }
            }
            "makes" => {
                let went = Project::of(&weave).write_with(&writer, &weave, &Otherwise::default());
                Went {
                    before: went.before,
                    left: went.left,
                    this: went.this.map(|_| None),
                    goes_on: None,
                }
            }
            "undo" => {
                let entries = writer.finished(&weave.store("a")).unwrap();
                let last = entries[0].as_ref().unwrap();
                assert_eq!(last.verb(), "write");
                let mut typed = weave.typed("undo");
                if var(PLAN) == KEPT_OUT {
                    kept_out::tests::types_the_old_addresses(&weave);
                    typed.args.push(kept_out::tests::ADDRESS.to_owned());
                }
                let plan = writer.taking_back(last).unwrap().unwrap();
                typed.takes_back = Some(last.id().to_owned());
                writer.write(&plan, &typed)
            }
            "next" => weave.next(&writer),
            "byword" => {
                let file = weave.entry_files().remove(0);
                let id = file.file_stem().unwrap().to_str().unwrap();
                Went {
                    before: Vec::new(),
                    left: Vec::new(),
                    this: writer.end_by_word(id).map(|_| None),
                    goes_on: None,
                }
            }
            "nextandtold" => {
                let went = weave.next(&writer);
                for ended in &went.before {
                    writer.told(ended).unwrap();
                }
                went
            }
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
                let plan = plan_named(&weave, &var(PLAN));
                let went = writer.write(&plan, &typed_for(&weave, &var(PLAN)));
                let stopped = matches!(
                    went.this,
                    Err(NotWritten::WentBack(_) | NotWritten::Refused(_)) | Ok(_)
                );
                assert!(stopped, "{:?}", went.this);
                std::fs::write(dir.join(SO), format!("{}", went.this.is_ok())).unwrap();
                Went {
                    before: Vec::new(),
                    left: Vec::new(),
                    this: Ok(None),
                    goes_on: None,
                }
            }
            "other" => {
                let claims = Before(|what: &str| {
                    if what == "claim" {
                        std::fs::write(dir.join(CLAIMS), "").unwrap();
                    }
                });
                let one = weave.commit("b", "one");
                let plan = weave.plan(|draft| {
                    draft.moves(weave.branch("b", "back"), Some(one.clone()));
                });
                weave.watched(&claims).write(&plan, &typed_in(&weave, "b"))
            }
            "twosteps" => goes_on::tests::both_steps(&weave, &goes_on::tests::Across::of(&watch)),
            "nothingmore" => {
                goes_on::tests::with_nothing_more(&weave, &goes_on::tests::Across::of(&watch))
            }
            "withachild" => {
                let watch = WithAChild(&dir);
                let plan = plan_named(&weave, &var(PLAN));
                weave.watched(&watch).write(&plan, &weave.typed("write"))
            }
            other => panic!("{other}"),
        };
        let named = went.before.iter().flat_map(Ended::owed);
        let named: Vec<String> = named.map(ToString::to_string).collect();
        std::fs::write(dir.join(NAMED), named.join("\n")).unwrap();
        let went = went.this;
        let went = went.map_or_else(|e| format!("{e:#}"), |_| "written".to_owned());
        std::fs::write(dir.join(OUTCOME), went).unwrap();
    }

    fn typed_for(weave: &Weave, plan: &str) -> Typed {
        let mut typed = weave.typed("write");
        if let Some(place) = plan.strip_prefix(COMES_ALONE) {
            typed.kept_in = Some(weave.store(place));
        }
        if plan == KEPT_OUT {
            typed.args.push(kept_out::tests::ADDRESS.to_owned());
        }
        typed
    }

    /// The plan of a case, by the name its child is given.
    fn plan_named(weave: &Weave, name: &str) -> Plan {
        if name == TOLD {
            let mut tool = weave.tool("");
            tool.program = "sh".to_owned();
            let says = "echo \"${RWV_WRITING-nothing}\" > told";
            tool.args = vec!["-c".to_owned(), says.to_owned()];
            return weave.plan(|draft| draft.runs(tool.clone(), "type it", Vec::new()));
        }
        if name == SENDS {
            return sends::tests::plan(weave);
        }
        if name == FETCH {
            let two = weave.commit("a", "two");
            return weave.plan(|draft| {
                for branch in ["main", "topic"] {
                    draft.moves(weave.of_origin("a", branch), Some(two.clone()));
                }
            });
        }
        if name == LOCKED {
            return locks::tests::plan(weave);
        }
        if name == MOVES {
            return clones::tests::moves(weave);
        }
        if let Some(place) = name.strip_prefix(COMES_ALONE) {
            return comes_alone::tests::puts(weave, place);
        }
        if name == STORES {
            return weave.plan(|draft| weave.sample_of_stores(draft));
        }
        if [TURNED, SUBMODULES, FOLLOWS].contains(&name) {
            let otherwise = Otherwise::default;
            return weave.plan(|draft| weave.brings_clone(draft, "b", name, otherwise()));
        }
        if name == BESIDE {
            return weave.plan(|draft| beside::tests::brings_ours(weave, draft));
        }
        #[cfg(not(target_vendor = "apple"))]
        if name == BYTES {
            return weave.plan(|draft| bytes::tests::brings(weave, draft));
        }
        if name == TO_THE_BYTE {
            return weave.plan(|draft| to_the_byte::tests::brings(weave, draft));
        }
        if name == WITH_BITS {
            return weave.plan(|draft| with_bits::tests::brings(weave, draft));
        }
        if name == UNTRACKED {
            return weave.plan(|draft| beside::tests::untracks(weave, draft));
        }
        if name == IGNORED {
            return weave.plan(|draft| ignored::tests::switches(weave, draft));
        }
        if name == GOES_WITH_THEIRS {
            return weave.plan(|draft| beside::tests::switches(weave, draft));
        }
        if name == BESIDE_THE_WEAVE {
            return weave.plan(|draft| laid::tests::makes(weave, draft));
        }
        if name == FOLDERS {
            return weave.plan(|draft| folders::tests::writes(weave, draft));
        }
        if name == ROOT_GOES {
            return root_goes::tests::plan(weave);
        }
        if name == ROOT_GOES_BACK {
            return root_goes::tests::plan_that_goes_back(weave);
        }
        if name == RECORDS_WITH_MORE {
            return weave.plan(|draft| records::tests::with_more_go(weave, draft));
        }
        if name == LINE_COMES {
            return weave.plan(|draft| {
                draft.excludes(weave.line("b", "made/"), true);
                draft.moves(weave.branch("b", "back"), Some(weave.commit("b", "one")));
            });
        }
        if name == KEPT_OUT {
            return weave.plan(|draft| kept_out::tests::writes(weave, draft));
        }
        if [INDEX_ALONE, FILE_ALONE, INDEX_FURTHER].contains(&name) {
            return weave.plan(|draft| index_alone::tests::says_ours(weave, draft, name));
        }
        if let Some(to) = name.strip_prefix(DRIFTED) {
            return weave.plan(|draft| drifted::tests::brings(weave, draft, to));
        }
        if let Some(way) = name.strip_prefix(RESTORED) {
            return weave.plan(|draft| restored::tests::plan(weave, draft, way));
        }
        if let Some(way) = name.strip_prefix(SWITCHED) {
            return switched::tests::plan(weave, way);
        }
        if name.starts_with(HANDED_OVER) {
            return handed_over::tests::plan(weave, name);
        }
        if name.starts_with(LED_BACK) {
            return led_back::tests::plan(weave, name);
        }
        if name == SEVERAL_SWITCH {
            return side_by_side::tests::switches(weave);
        }
        if name == LONE {
            return weave.plan(|draft| {
                weave.sample(&[Kind::Checkout], draft);
                for clone in ["a", "b"] {
                    weave.brings_clone(draft, clone, "two", Otherwise::default());
                }
            });
        }
        if let Some(name) = name.strip_prefix(manifest::tests::NAMED) {
            return manifest::tests::plan(weave, name);
        }
        let named = |kind: &&Kind| name.split(',').any(|name| name == format!("{kind:?}"));
        let kinds: Vec<Kind> = Kind::ALL.iter().filter(named).copied().collect();
        let named = |kind: &&ActKind| name.split(',').any(|name| name == format!("{kind:?}"));
        let acts: Vec<ActKind> = ActKind::ALL.iter().filter(named).copied().collect();
        weave.plan(|draft| {
            weave.sample(&kinds, draft);
            weave.sample_acts(&acts, draft);
        })
    }

    fn name_of(kinds: &[impl std::fmt::Debug]) -> String {
        let names: Vec<String> = kinds.iter().map(|kind| format!("{kind:?}")).collect();
        names.join(",")
    }

    struct Case {
        dir: PathBuf,
        weave: Weave,
        plan: String,
        changes: Vec<Change>,
        dies: Dies,
        /// Whether to stop is answered with yes from the time it is asked for
        /// the `asked`th time.
        asked: usize,
    }

    impl Case {
        fn new(template: &Weave, dir: &Path, kinds: &[Kind], dies: Dies) -> Self {
            Self::of(template, dir, &name_of(kinds), dies)
        }

        fn of(template: &Weave, dir: &Path, plan: &str, dies: Dies) -> Self {
            let at = dir.join("weave");
            let weave = match plan.starts_with(COMES_ALONE) {
                true => comes_alone::tests::copied(template, &at),
                false => template.copied(&at),
            };
            let mut changes = plan_named(&weave, plan).changes().to_vec();
            // Its commit has the second it was made in, which is another for the child.
            changes.retain(|change| {
                !matches!(change, Change::Ref(it) if matches!(it.at, crate::whose::change::RefAt::RestorePoint { .. }))
            });
            Self {
                changes,
                dir: dir.to_path_buf(),
                plan: plan.to_owned(),
                weave,
                dies,
                asked: 0,
            }
        }

        fn child(&self, deed: Deed, stop: usize) -> std::process::Command {
            let name = concat!(module_path!(), "::plays_the_writer");
            let name = name.split_once("::").unwrap().1;
            let mut child = crate::test_env::command(std::env::current_exe().unwrap());
            child
                .args(["--exact", name, "--test-threads=1", "--nocapture"])
                // The homes a killed process leaves go with the case.
                .env("TMPDIR", &self.dir)
                .env(DEED, format!("{deed:?}").to_lowercase())
                .env(DIR, &self.dir)
                .env(PLAN, &self.plan)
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

        /// Take what the changes led to for where they come from. A clone that was
        /// taken away has no way back.
        fn turn_round(&mut self) {
            self.changes = that_go_back(&self.changes);
            for change in &mut self.changes {
                *change = change.clone().reversed();
            }
        }

        fn sides(&self) -> Vec<Side> {
            self.weave.sides_of(&self.changes)
        }

        /// Asks git about no other kind.
        fn sides_of_kind(&self, kind: Kind) -> Vec<(Change, Side)> {
            let of_it = self.changes.iter().filter(|it| Kind::of(it) == kind);
            let of_it: Vec<Change> = of_it.cloned().collect();
            let sides = self.weave.sides_of(&of_it);
            of_it.into_iter().zip(sides).collect()
        }

        fn all_stand_at_a_side(&self, at: &str) {
            for (change, side) in self.changes.iter().zip(self.sides()) {
                if let Change::Checkout(it) = change {
                    let old = it.at.0.join(format!(".rwv-{}/old", self.entry_of_it()));
                    for path in it.paths.keys() {
                        let is_at = |n| self.weave.file_is(it, path, n);
                        let name = path.on_disk().unwrap();
                        let is_gap = !it.at.0.join(&name).exists() && old.join(name).exists();
                        assert!(is_at(0) || is_at(1) || is_gap, "{at}: {path}");
                    }
                    continue;
                }
                let file = match change {
                    Change::File(it) => Some(it.sides.at.path()),
                    Change::Part(it) => Some(it.sides.at.file()),
                    Change::Ref(_)
                    | Change::Checkout(_)
                    | Change::Clone(_)
                    | Change::Linked(_)
                    | Change::Record(_)
                    | Change::Bits(_) => None,
                };
                let lies = |of: &str| {
                    let at = file.as_ref().unwrap();
                    let lies_in = |aside: &PathBuf| {
                        let name = at.strip_prefix(aside.parent().unwrap());
                        name.is_ok_and(|name| aside.join(of).join(name).symlink_metadata().is_ok())
                    };
                    self.weave.asides().iter().any(lies_in)
                };
                let is_between = side == Side::Neither(None)
                    && (matches!(
                        change,
                        Change::Clone(_) | Change::Linked(_) | Change::Bits(_)
                    ) || has_a_third_side(change) && lies("old") && lies("new"));
                assert!(
                    is_between || !matches!(side, Side::Neither(_)),
                    "{at}: {change}: {side:?}"
                );
            }
        }

        /// The id of the open entry, or nothing's.
        fn entry_of_it(&self) -> String {
            let files = self.weave.entry_files();
            let id = files.first().and_then(|file| file.file_stem());
            id.unwrap_or_default().to_string_lossy().into_owned()
        }

        fn lies_in_the_store(&self, of: &str, name: &str) -> bool {
            let store = self.weave.store("a").0;
            let asides = self.weave.asides().into_iter();
            let mut asides = asides.filter(|aside| aside.parent() == Some(&store));
            asides.any(|aside| aside.join(of).join(name).exists())
        }

        /// The one folder that lies beside the notes.
        fn aside(&self) -> PathBuf {
            let mut asides = self.weave.asides();
            let notes = self.weave.dir.join("notes");
            asides.retain(|at| at.parent() == Some(&notes));
            assert_eq!(asides.len(), 1, "{asides:?}");
            asides.remove(0)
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

        /// Whether its git was to die too and none ran when it was killed: then it
        /// is the kill of rwv alone, which every test makes as well that makes this.
        fn had_no_git_to_kill(&self) -> bool {
            let ran = || std::fs::read_to_string(self.dir.join(GIT)).unwrap();
            self.dies == Dies::GitToo && ran().is_empty()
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

        /// Where the next command has to bring all of a run that leads to `there`.
        /// Without an entry it's either side, and so it is where a git was killed
        /// with locks that the entry doesn't know: those are in the way of going
        /// on until a person removes them.
        fn is_to_end_at(&self, there: Side) -> Option<Side> {
            let ran = std::fs::read_to_string(self.dir.join(GIT)).unwrap();
            let knows =
                self.dies == Dies::Rwv || ran.is_empty() || self.the_entry_knows_every_git();
            let stands = !self.weave.entry_files().is_empty();
            let is_there = self.sides().iter().all(|side| *side == there);
            (stands && (knows || is_there)).then_some(there)
        }

        fn ended_at(&self, side: Option<Side>, at: &str) {
            let side = side.unwrap_or_else(|| self.sides().swap_remove(0));
            self.all_are(&side, at);
        }

        /// The next command ends whatever stands open. Where git died before an
        /// entry could note its locks they are nobody's, so a person removes those
        /// it names.
        fn the_next_command_ends_it(&self, at: &str) -> Vec<Told> {
            if self.weave.entry_files().is_empty() {
                self.wait_for_git();
            }
            let noted = self.noted();
            if self.the_entry_knows_every_git() {
                let left = self.weave.left_by_git();
                let unknown: Vec<_> = left.iter().filter(|file| !noted.contains(file)).collect();
                assert!(unknown.is_empty(), "{at}: no entry notes {unknown:?}");
            }
            let writer = self.the_next_commands(at);
            let taken = in_the_gap::tests::taken_where_something_stands(&self.weave);
            let next = || {
                let mut went = self.weave.next(&writer);
                let elsewhere = [
                    STORES,
                    TURNED,
                    SUBMODULES,
                    FOLLOWS,
                    BESIDE,
                    UNTRACKED,
                    IGNORED,
                    GOES_WITH_THEIRS,
                    INDEX_ALONE,
                    FILE_ALONE,
                    LONE,
                    SEVERAL_SWITCH,
                    TO_THE_BYTE,
                    BYTES,
                ]
                .contains(&self.plan.as_str())
                    || [DRIFTED, SWITCHED, LED_BACK, RESTORED]
                        .iter()
                        .any(|of| self.plan.starts_with(of));
                let has = |kind| self.changes.iter().any(|it| Kind::of(it) == kind);
                let (has_bits, has_linked) = (has(Kind::Bits), has(Kind::Linked));
                let elsewhere = elsewhere || has_bits || has_linked;
                let is_left = || elsewhere && !self.weave.left_by_rwv().is_empty();
                if went.this.is_ok() && is_left() {
                    let goes = |ends| beside::tests::goes_and_comes(&self.weave, ends);
                    let swept = match self.plan.as_str() {
                        BESIDE | INDEX_ALONE | FILE_ALONE | TO_THE_BYTE | BYTES => {
                            goes(["committed", "ours"])
                        }
                        UNTRACKED => goes(["committed", "untracked"]),
                        IGNORED => goes(["ignores", "tracks"]),
                        GOES_WITH_THEIRS => goes(["committed", "start"]),
                        FOLLOWS => goes(["straight", FOLLOWS]),
                        plan if plan.starts_with(SWITCHED) => {
                            switched::tests::goes_and_comes(&self.weave, plan)
                        }
                        plan if plan.starts_with(LED_BACK) => {
                            led_back::tests::goes_and_comes(&self.weave, plan)
                        }
                        plan if plan.starts_with(DRIFTED) => goes(["moved", "new"]),
                        plan if plan.starts_with(RESTORED) => goes(["was", "since"]),
                        _ if has_bits => self.weave.turns_write_bits(),
                        _ => self.weave.goes_and_comes_in_the_clones(),
                    };
                    let swept = match has_linked {
                        true => swept.and_then(|()| self.weave.has_a_checkout_for_a_while()),
                        false => swept,
                    };
                    if let Err(why) = swept {
                        went.this = Err(why);
                    }
                }
                went
            };
            let mut tries = 0;
            let (mut aside, mut told) = (Vec::new(), Vec::new());
            loop {
                let went = next();
                let ended = went
                    .before
                    .into_iter()
                    .chain(went.this.as_ref().ok().cloned().flatten());
                for ended in ended {
                    aside.extend(ended.still_aside);
                    told.extend(ended.told);
                }
                let Err(why) = went.this else { break };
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
            let mut left = self.weave.left_by_rwv();
            // What a person had is nowhere else once they saved another text in its
            // place, and is named.
            left.retain(|left| {
                !aside
                    .iter()
                    .any(|lies| lies.strip_prefix(left.join("old")).is_ok())
            });
            // A claim goes along with a store that somebody moves.
            let elsewhere = self.weave.dir.join("elsewhere");
            left.retain(|left| left.strip_prefix(&elsewhere).is_err());
            assert_eq!(left, Vec::<PathBuf>::new(), "{at}");
            for (name, text) in taken {
                let is_there = in_the_gap::tests::is_kept(&self.weave, &name, &text);
                assert!(is_there, "{at}: what was taken from {name:?} is lost");
            }
            told
        }

        /// It may start in the weave or in the workweave, and is through with
        /// where that was once it has the root.
        fn the_next_commands(&self, at: &str) -> Writer<'static> {
            let in_weave = self.weave.started_in(&self.weave.dir);
            let in_seat = self.weave.started_in(&self.weave.seat());
            assert_eq!(in_weave.root, in_seat.root, "{at}");
            in_seat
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
            if self.changes.iter().any(|it| Kind::of(it) == Kind::Bits) {
                assert_eq!(self.weave.with_another_bit_than_f(), [], "{at}");
            }
            if self.plan == FOLLOWS {
                submodules::tests::are_at(&self.weave, side, at);
            }
            if self.plan == SUBMODULES {
                submodules::tests::are_untouched(&self.weave, at);
            }
            if self.plan.starts_with(LED_BACK) {
                led_back::tests::is_at(&self.weave, &self.plan, side, at);
            }
            if self.plan == IGNORED {
                ignored::tests::stand(&self.weave, at);
            }
            if self.plan == FOLDERS {
                folders::tests::are_at(&self.weave, side, at);
            }
            if [ROOT_GOES, ROOT_GOES_BACK].contains(&self.plan.as_str()) {
                let stands = root_goes::tests::root(&self.weave).exists();
                assert_eq!(stands, *side == Side::From, "{at}");
            }
            if self.plan == KEPT_OUT {
                kept_out::tests::is_nowhere_else(&self.weave, at);
            }
            if self.plan == BESIDE_THE_WEAVE {
                laid::tests::is_at(&self.weave, side, at);
            }
        }
    }

    /// The first effect of `run` before which `is_it` answers yes.
    fn first_where(is_it: impl Fn() -> bool, run: impl FnOnce(&dyn Watch)) -> Option<usize> {
        let (made, found) = (Cell::new(0), Cell::new(None));
        run(&Before(|_: &str| {
            made.set(made.get() + 1);
            if found.get().is_none() && is_it() {
                found.set(Some(made.get()));
            }
        }));
        found.get()
    }

    /// The same of a run of `plan` that nobody kills.
    fn first_written_where(
        template: &Weave,
        plan: &str,
        is_it: impl Fn(&Case) -> bool,
    ) -> Option<usize> {
        let dir = crate::tempdir().unwrap();
        let case = Case::of(template, dir.path(), plan, Dies::Rwv);
        let write = |watch: &dyn Watch| {
            let plan = plan_named(&case.weave, plan);
            let writer = case.weave.watched(watch);
            let went = writer.write(&plan, &case.weave.typed("write"));
            assert!(went.this.is_ok(), "{went:?}");
        };
        first_where(|| is_it(&case), write)
    }

    /// The first case of `plan` that a kill leaves as `is_it` wants it, with no
    /// git of it running any more.
    fn killed_where(
        template: &Weave,
        plan: &str,
        dies: Dies,
        is_it: impl Fn(&Case) -> bool,
    ) -> (tempfile::TempDir, Case) {
        first_killed_where(template, plan, dies, is_it).1
    }

    /// With the effect it was killed at. A run that is looked on at tells from
    /// where to try, and what a kill leaves is asked again.
    fn first_killed_where(
        template: &Weave,
        plan: &str,
        dies: Dies,
        is_it: impl Fn(&Case) -> bool,
    ) -> (usize, (tempfile::TempDir, Case)) {
        let from = first_written_where(template, plan, &is_it).unwrap_or(1);
        let mut each = (from..).map(|stop| (stop, killed_at(template, plan, dies, stop)));
        each.find(|(_, (_, case))| is_it(case)).unwrap()
    }

    fn killed_at(
        template: &Weave,
        plan: &str,
        dies: Dies,
        stop: usize,
    ) -> (tempfile::TempDir, Case) {
        let dir = crate::tempdir().unwrap();
        let case = Case::of(template, dir.path(), plan, dies);
        assert!(case.killed(Deed::Write, stop), "no kill left it so");
        case.wait_for_git();
        (dir, case)
    }

    /// One store's refs moved and the other's not.
    fn halfway(case: &Case) -> bool {
        let refs = case.sides_of_kind(Kind::Ref);
        let of = |side: Side| refs.iter().any(|(_, at)| *at == side);
        of(Side::From) && of(Side::To)
    }

    fn entered_and_nothing_moved(case: &Case) -> bool {
        !case.weave.entry_files().is_empty() && case.sides().iter().all(|at| *at == Side::From)
    }

    /// Every kind by itself, and all of them in one plan.
    fn plans() -> Vec<Vec<Kind>> {
        let each = Kind::ALL.iter().map(|kind| vec![*kind]);
        each.chain([Kind::ALL.to_vec()]).collect()
    }

    /// What each of the tests that nextest runs at once can take of them.
    fn share_of_the_cores() -> usize {
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        let tests = std::env::var("NEXTEST_TEST_THREADS").ok();
        let tests = tests.and_then(|n| n.parse().ok()).unwrap_or(1);
        (cores / tests).clamp(1, 8)
    }

    /// Run `case` for 1, 2, 3 and so on until one answers that nothing was
    /// stopped, some at a time, and answer how many were.
    fn until_through(case: impl Fn(usize) -> bool + Sync) -> usize {
        let (next, through) = (AtomicUsize::new(1), AtomicUsize::new(usize::MAX));
        std::thread::scope(|scope| {
            for _ in 0..share_of_the_cores() {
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

    /// Whether `plan` was killed at effect `n`; where it got through, all of it
    /// is done.
    fn killed_once(template: &Weave, plan: &str, dies: Dies, n: usize) -> bool {
        let dir = crate::tempdir().unwrap();
        let case = Case::of(template, dir.path(), plan, dies);
        let at = format!("{plan}, {dies:?} dies, effect {n}");
        if !case.killed(Deed::Write, n) {
            case.all_are(&Side::To, &at);
            return false;
        }
        if case.had_no_git_to_kill() {
            return true;
        }
        case.all_stand_at_a_side(&at);
        let goes_back = plan == ROOT_GOES_BACK && !kept_and_not_removed(&case, Way::On);
        let to_end_at = case.is_to_end_at(if goes_back { Side::From } else { Side::To });
        case.the_next_command_ends_it(&at);
        case.ended_at(to_end_at, &at);
        true
    }

    /// Answers how many effects `plan` has.
    fn killed_everywhere(template: &Weave, plan: &str, dies: Dies) -> usize {
        until_through(|n| killed_once(template, plan, dies, n))
    }

    fn forward(dies: Dies) {
        storages(|template| {
            for kinds in plans() {
                let stopped = killed_everywhere(template, &name_of(&kinds), dies);
                assert!(stopped > 5 + kinds.len(), "{kinds:?}: {stopped} effects");
            }
        });
    }

    #[test]
    fn checkouts_of_two_stores_killed_anywhere_all_end_on_one_side() {
        storages(|template| {
            template.make_ready_for_stores();
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, STORES, dies);
                assert!(stopped > 20, "{stopped} effects");
            }
        });
    }

    /// How the project of a run that makes commits stands before it, with a hook
    /// that adds a file.
    fn stands_before_making(template: &Weave) -> [String; 6] {
        let project = Project::made(template);
        project.hook("pre-commit", "echo added > by-hook; git add by-hook");
        project.stands(template)
    }

    /// Whether the run that makes commits was killed at effect `n`; one killed
    /// before its entry has changed nothing, and one after goes on.
    fn killed_making(template: &Weave, before: &[String; 6], n: usize) -> bool {
        let dir = crate::tempdir().unwrap();
        let case = Case::of(template, dir.path(), "", Dies::Rwv);
        case.killed(Deed::Makes, n);
        if !case.weave.entry_files().is_empty() {
            return false;
        }
        let project = Project::of(&case.weave);
        assert_eq!(&project.stands(&case.weave), before, "{n}");
        let went = project.write_with(
            &case.the_next_commands(&n.to_string()),
            &case.weave,
            &Otherwise::default(),
        );
        assert!(went.this.is_ok(), "{n}: {went:?}");
        assert!(project.is_at_the_new_ones(&case.weave), "{n}");
        assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new(), "{n}");
        true
    }

    /// From the entry on it's a run like any other.
    #[test]
    fn a_run_killed_while_it_makes_commits_has_changed_nothing() {
        in_files(|template| {
            let before = stands_before_making(template);
            let made = until_through(|n| killed_making(template, &before, n));
            assert!(made > 15, "{made} effects");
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

    #[test]
    fn what_a_person_stopped_goes_back_though_it_is_killed_on_the_way() {
        in_files(|template| stopped_everywhere(template, &name_of(Kind::ALL)));
    }

    /// The first effect after the stop is the one that has the entry say so.
    fn stopped_everywhere(template: &Weave, plan: &str) {
        let mut most = 0;
        for asked in 1.. {
            let through = AtomicUsize::new(0);
            let stopped = until_through(|n| {
                let dir = crate::tempdir().unwrap();
                let mut case = Case::of(template, dir.path(), plan, Dies::Rwv);
                case.asked = asked;
                let at = format!("stopped at question {asked}, effect {n} since");
                if !case.killed(Deed::Stopped, n) {
                    let went_on = std::fs::read_to_string(dir.path().join(SO)).unwrap();
                    through.fetch_add(usize::from(went_on == "true"), Ordering::SeqCst);
                    return false;
                }
                let is_led = plan.starts_with(LED_BACK) && case.weave.entry_files().is_empty();
                case.the_next_command_ends_it(&at);
                match n {
                    _ if is_led => case.ended_at(None, &at),
                    1 => case.all_are(&case.sides()[0], &at),
                    _ => case.all_are(&Side::From, &at),
                }
                true
            });
            if through.into_inner() > 0 {
                assert!(asked > 4, "{asked}");
                break;
            }
            // Before there's an entry only what was laid has to go.
            assert!(stopped > 1, "{stopped}");
            most = most.max(stopped);
        }
        assert!(most > 3, "{most}");
    }

    /// This test's process, which runs all the while, stands for whatever got the
    /// number of the git that was killed.
    #[test]
    fn a_process_that_got_the_number_of_a_killed_git_does_not_hold_up_the_entry() {
        in_files(|template| {
            let (_dir, case) = killed_where(template, &name_of(Kind::ALL), Dies::GitToo, |case| {
                !case.weave.entry_files().is_empty() && !case.noted().is_empty()
            });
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
            let (_dir, case) = killed_where(template, &name_of(Kind::ALL), Dies::GitToo, |case| {
                let mut notes = case.sides_of_kind(Kind::File).into_iter();
                notes.all(|(_, side)| side == Side::To)
            });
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
            let entries = template.dir.join(crate::writer::entry::DIR);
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

    /// What a person put at the change `theirs` stands, and all the rest is on one
    /// side: the one it came from, but for a file changed once a ref had moved.
    fn theirs_stands(case: &Case, theirs: usize, on: bool, at: &str) {
        let (stands, sides) = case.weave.sides_beside(&case.changes, theirs);
        assert!(matches!(stands, Side::Neither(_)), "{at}: {stands:?}");
        let expected = if on { Side::To } else { Side::From };
        assert!(
            sides.iter().all(|side| *side == expected),
            "{at}: {sides:?}"
        );
    }

    /// By an editor, which heeds no lock.
    fn edited(case: &Case, change: &Change, value: &str) -> bool {
        let Change::Part(OfPart { sides, .. }) = change else {
            return false;
        };
        let PartAt::Config(at) = &sides.at else {
            return false;
        };
        let theirs = case.dir.join("edited");
        std::fs::copy(sides.at.file(), &theirs).unwrap();
        let file = theirs.to_str().unwrap();
        let set = ["config", "--file", file, "--replace-all", &at.key];
        git(&case.dir, &[&set[..], &[value]].concat());
        std::fs::rename(theirs, sides.at.file()).unwrap();
        true
    }

    /// A person at work once rwv and its git are gone. Answers whether the next
    /// command goes on all the same: in a run that was through, at a file once a
    /// ref has moved or once the run was done with it, at a linked checkout once it
    /// had come or gone, and at a ref the run had moved itself, unless that took its log away.
    fn disturb(case: &Case, theirs: usize, at: &str) -> bool {
        let sides = case.sides();
        let refs = case.changes.iter().zip(&sides);
        let mut refs = refs.filter(|(change, _)| Kind::of(change) == Kind::Ref);
        let moved = refs.any(|(_, side)| *side == Side::To);
        case.wait_for_git();
        let through = kept_and_not_removed(case, Way::On);
        let was_put = |at: &Path| {
            let aside = at.join(format!(".rwv-{}", case.entry_of_it()));
            let [new, old] = ["new", "old"].map(|of| aside.join(of).join("changes").exists());
            old && !new
        };
        let was_put = match &case.changes[theirs] {
            Change::Checkout(it) => was_put(&it.at.0),
            Change::Linked(it) => it.sides.at.0.exists() != it.is_taken_away(),
            _ => false,
        };
        let change = &case.changes[theirs];
        assert!(
            case.weave.disturb(change) || edited(case, change, "a person's"),
            "{at}"
        );
        match &case.changes[theirs] {
            _ if through => true,
            Change::Ref(it) => sides[theirs] == Side::To && it.to.is_some(),
            Change::Checkout(_) => moved || was_put,
            Change::Linked(_) => was_put,
            Change::File(_) | Change::Part(_) => moved || sides[theirs] == Side::To,
            // What stands in none of its places closes no way.
            Change::Clone(_) | Change::Record(_) | Change::Bits(_) => true,
        }
    }

    /// At each change of one kind in a plan of all of them.
    mod a_person_at {
        use super::*;

        fn killed_and_then_disturbed(kind: Kind) {
            in_files(|template| {
                let plan = template.plan_of_all(Kind::ALL);
                let changes = plan.changes();
                let each = (0..changes.len()).filter(|n| has_a_third_side(&changes[*n]));
                let each: Vec<usize> = each.filter(|n| Kind::of(&changes[*n]) == kind).collect();
                let back = that_go_back(changes);
                let undone = one_of_each_kind(&back).into_iter();
                let undone = undone.filter(|n| Kind::of(&back[*n]) == kind);
                assert!(!each.is_empty());
                for (deed, of) in [(Deed::Write, each), (Deed::Undo, undone.collect())] {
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
                                let was_through = kept_and_not_removed(&case, Way::On);
                                let on = disturb(&case, theirs, &at);
                                let told = case.the_next_command_ends_it(&at);
                                theirs_stands(&case, theirs, on, &at);
                                if on && kind == Kind::Ref {
                                    // No warning, by choice: they moved it themselves
                                    // once it was made, and git status shows it.
                                    let became = match was_through {
                                        true => Became::Written,
                                        false => Became::AlreadySo,
                                    };
                                    let thing = case.changes[theirs].thing();
                                    let of_it = told.into_iter().filter(|it| it.thing == thing);
                                    let of_it: Vec<_> = of_it.map(|it| it.became).collect();
                                    assert_eq!(of_it, [became], "{at}");
                                }
                            }
                            true
                        });
                    }
                }
            });
        }

        macro_rules! each_by_itself {
            ($($kind:ident in $named:ident),*) => {
                const TRIED: &[Kind] = &[$(Kind::$kind),*];

                $(mod $named {
                    use super::*;

                    #[test]
                    fn what_they_did_since_the_kill_stands_whenever() {
                        killed_and_then_disturbed(Kind::$kind);
                    }
                })*
            };
        }

        each_by_itself!(
            Ref in refs, File in files, Checkout in checkouts, Config in configs,
            Region in regions, Folder in folders_at_a_root, Clone in clones, Linked in linked,
            Record in records, Bits in write_bits
        );

        #[test]
        fn no_kind_is_left_out() {
            in_files(|template| {
                let plan = template.plan_of_all(Kind::ALL);
                let each = one_of_each_kind(plan.changes()).into_iter();
                let kinds: Vec<Kind> = each.map(|n| Kind::of(&plan.changes()[n])).collect();
                assert_eq!(TRIED, kinds);
            });
        }
    }

    /// Killed with a copy of the config in `old/` and the new one still in `new/`.
    fn killed_with_a_config_that_waits(template: &Weave) -> (tempfile::TempDir, Case, usize) {
        let kinds = name_of(&[Kind::Ref, Kind::Config]);
        let (dir, case) = killed_where(template, &kinds, Dies::Rwv, |case| {
            let lies = |of: &str| case.lies_in_the_store(of, "config");
            lies("old") && lies("new")
        });
        let mut changes = case.changes.iter();
        let changes = changes.position(|change| change.to_string().starts_with("rwv.changes "));
        (dir, case, changes.unwrap())
    }

    #[test]
    fn a_value_somebody_set_while_the_new_config_waited_leads_back() {
        in_files(|template| {
            let (_dir, case, theirs) = killed_with_a_config_that_waits(template);
            assert!(edited(&case, &case.changes[theirs], "a person's"));
            let ended = case.weave.end_open().unwrap();
            assert_eq!(ended[0].way, Way::Back);
            theirs_stands(&case, theirs, false, "waits");
        });
    }

    #[test]
    fn a_value_somebody_set_to_what_the_run_wanted_is_not_taken_back() {
        in_files(|template| {
            let (_dir, case, theirs) = killed_with_a_config_that_waits(template);
            assert!(edited(&case, &case.changes[theirs], "new"));
            assert_eq!(case.sides()[theirs], Side::To);
            assert!(case.weave.disturb(&case.changes[0]));
            let ended = case.weave.end_open().unwrap();
            assert_eq!(ended[0].way, Way::Back);
            assert_eq!(case.sides()[theirs], Side::To);
            let left = left(&ended[0]);
            assert!(
                left.iter().any(|left| left.contains("rwv.changes")),
                "{left:?}"
            );
        });
    }

    /// In each file of which the run writes a part.
    #[test]
    fn what_a_person_wrote_beside_it_since_the_kill_stays() {
        let kinds = [Kind::Ref, Kind::Config, Kind::Excluded, Kind::Region];
        storages(|template| {
            let stopped = until_through(|n| {
                let dir = crate::tempdir().unwrap();
                let case = Case::new(template, dir.path(), &kinds, Dies::Rwv);
                if !case.killed(Deed::Write, n) {
                    return false;
                }
                let at = format!("effect {n}");
                let config = case.weave.store("a").0.join("config");
                let mut text = std::fs::read_to_string(&config).unwrap();
                text.push_str("[person]\n\tk = v ; theirs\n");
                std::fs::write(&config, &text).unwrap();
                let excluded = case.weave.excluded("b");
                let is_there = excluded.exists();
                if is_there {
                    let mut text = std::fs::read_to_string(&excluded).unwrap();
                    text.insert_str(0, "# theirs\n");
                    std::fs::write(&excluded, text).unwrap();
                }
                let manifest = case.weave.manifest();
                let of_theirs = std::fs::read_to_string(&manifest);
                let is_manifest = of_theirs.is_ok();
                if let Ok(text) = of_theirs {
                    let text = text.replace("\"mine\"", "\"theirs\"") + "[person]\n";
                    std::fs::write(&manifest, format!("# theirs\n{text}")).unwrap();
                }
                let to_end_at = case.is_to_end_at(Side::To);
                case.the_next_command_ends_it(&at);
                case.ended_at(to_end_at, &at);
                let text = std::fs::read_to_string(&manifest).unwrap();
                for theirs in ["# theirs\n[workspace]", "\"theirs\"", "[person]\n"] {
                    assert_eq!(text.contains(theirs), is_manifest, "{at}: {text}");
                }
                let text = std::fs::read_to_string(&config).unwrap();
                assert!(text.contains("\tk = v ; theirs\n"), "{at}: {text}");
                let text = std::fs::read_to_string(&excluded).unwrap();
                assert_eq!(text.starts_with("# theirs\n"), is_there, "{at}: {text}");
                assert!(text.contains("stays/\n"), "{at}: {text}");
                true
            });
            assert!(stopped > 20, "{stopped}");
        });
    }

    /// Two kills in a row. Their pairs grow with the square of the effects, so each
    /// plan has refs, by which a run is halfway, and at most one kind beside them,
    /// and the first kills are dealt out among tests; a plan of all kinds is only
    /// killed once.
    mod twice {
        use super::*;

        /// Every `of`th first kill, from the one after `skipped`.
        #[derive(Clone, Copy)]
        struct Share {
            skipped: usize,
            of: usize,
        }

        /// The first kill at every effect of `share` that leaves an entry, and the
        /// second at every effect of the command that ends it, up to where that entry
        /// is gone, where a person may have been at the change `theirs` in between.
        fn tried(
            template: &Weave,
            kinds: &[Kind],
            dies: Dies,
            theirs: Option<usize>,
            share: Share,
        ) -> usize {
            let went = AtomicUsize::new(0);
            for first in (share.skipped + 1..).step_by(share.of) {
                let dir = crate::tempdir().unwrap();
                let once = Case::new(template, dir.path(), kinds, dies);
                if !once.killed(Deed::Write, first) {
                    break;
                }
                if once.weave.entry_files().is_empty() {
                    continue;
                }
                until_through(|second| {
                    let dir = crate::tempdir().unwrap();
                    let case = Case::new(template, dir.path(), kinds, dies);
                    let at = format!("{dies:?} dies, effects {first} and {second}, {theirs:?}");
                    assert!(case.killed(Deed::Write, first), "{at}");
                    let had_no_git = case.had_no_git_to_kill();
                    let on = theirs.map(|theirs| disturb(&case, theirs, &at));
                    let entry = case.weave.entry_files();
                    let killed = case.killed(Deed::Next, second);
                    let still = entry.iter().all(|file| file.exists());
                    went.fetch_add(1, Ordering::SeqCst);
                    if had_no_git && (!killed || case.had_no_git_to_kill()) {
                        return killed && still;
                    }
                    let mut to_end_at = (dies == Dies::Rwv).then_some(Side::To);
                    if killed {
                        to_end_at = to_end_at.or_else(|| case.is_to_end_at(Side::To));
                        case.the_next_command_ends_it(&at);
                    }
                    match theirs {
                        Some(theirs) => theirs_stands(&case, theirs, on == Some(true), &at),
                        None => case.ended_at(to_end_at, &at),
                    }
                    killed && still
                });
            }
            went.into_inner()
        }

        fn with_refs(kind: Kind) -> Vec<Kind> {
            let mut kinds = vec![Kind::Ref, kind];
            kinds.dedup();
            kinds
        }

        fn goes_on(kind: Kind, dies: Dies, share: Share) {
            in_files(|template| {
                assert!(tried(template, &with_refs(kind), dies, None, share) > 50);
            });
        }

        fn leaves_what_a_person_did_to(kind: Kind, share: Share) {
            in_files(|template| {
                let kinds = with_refs(kind);
                let plan = template.plan_of_all(&kinds);
                let theirs = one_of_each_kind(plan.changes()).pop();
                assert!(tried(template, &kinds, Dies::Rwv, theirs, share) > 50);
            });
        }

        macro_rules! each_by_itself {
            ($($kind:ident in $named:ident: $shares:tt),*) => {
                const TRIED: &[Kind] = &[$(Kind::$kind),*];

                $(mod $named {
                    use super::*;

                    const KIND: Kind = Kind::$kind;
                    dealt_out!($shares);
                })*
            };
        }

        macro_rules! dealt_out {
            (($($share:ident)*)) => {
                const SHARES: &[&str] = &[$(stringify!($share)),*];

                $(mod $share {
                    use super::*;

                    fn share() -> Share {
                        let mut shares = SHARES.iter();
                        Share {
                            skipped: shares.position(|it| *it == stringify!($share)).unwrap(),
                            of: SHARES.len(),
                        }
                    }

                    #[test]
                    fn going_on_killed_before_any_effect_still_goes_on() {
                        goes_on(KIND, Dies::Rwv, share());
                    }

                    #[test]
                    fn going_on_killed_with_its_git_is_all_or_nothing_after_the_next_command() {
                        goes_on(KIND, Dies::GitToo, share());
                    }

                    #[test]
                    fn an_end_killed_before_any_effect_leaves_what_a_person_did_in_between() {
                        leaves_what_a_person_did_to(KIND, share());
                    }
                })*
            };
        }

        each_by_itself!(
            Ref in refs_alone: (a), File in files: (a b), Checkout in checkouts: (a b c),
            Config in configs: (a b c d), Excluded in excluded_lines: (a b c),
            Region in regions: (a), Folder in folders_at_a_root: (a b),
            Clone in clones: (a b c d e f),
            Linked in linked: (a b c d), Record in records: (a), Bits in write_bits: (a b)
        );

        #[test]
        fn no_kind_is_left_out() {
            assert_eq!(TRIED, Kind::ALL);
        }
    }

    #[test]
    fn an_undo_killed_before_any_effect_is_all_or_nothing_after_the_next_command() {
        storages(|template| undone_everywhere(template, &name_of(Kind::ALL), Dies::Rwv));
        in_files(|template| undone_everywhere(template, &name_of(Kind::ALL), Dies::GitToo));
    }

    fn undone_everywhere(template: &Weave, plan: &str, dies: Dies) {
        until_through(|n| undone_once(template, plan, dies, n));
    }

    /// As [`killed_once`], on the way back.
    fn undone_once(template: &Weave, plan: &str, dies: Dies, n: usize) -> bool {
        let dir = crate::tempdir().unwrap();
        let mut case = Case::of(template, dir.path(), plan, dies);
        let at = format!("undo of {plan}, {dies:?} dies, effect {n}");
        assert!(!case.killed(Deed::Write, usize::MAX));
        case.all_are(&Side::To, &at);
        case.changes = that_go_back(&case.changes);
        if !case.killed(Deed::Undo, n) {
            case.all_are(&Side::From, &at);
            return false;
        }
        if case.had_no_git_to_kill() {
            return true;
        }
        case.all_stand_at_a_side(&at);
        let to_end_at = case.is_to_end_at(Side::From);
        case.the_next_command_ends_it(&at);
        case.ended_at(to_end_at, &at);
        true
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

    impl SeesEach for WithAChild<'_> {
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
            // Else `c` would be of the entry too.
            let mut kinds = Kind::ALL.to_vec();
            kinds.retain(|kind| *kind != Kind::Bits);
            let (_dir, case) = killed_where(template, &name_of(&kinds), Dies::Rwv, halfway);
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
            typed.kept_in = Some(weave.store("c"));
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

    /// What becomes of an open entry once a person has moved refs, each line one
    /// way a ref can stand. `moves` goes from one to two, and `back` in the
    /// other store, which a person has moved apart, closes the way on.
    #[test]
    fn how_a_ref_stands_is_told_by_its_own_log() {
        const APART: [&str; 3] = ["b", "back", "apart"];
        type Row = (
            &'static str,
            fn(&Case) -> bool,
            &'static [[&'static str; 3]],
            Result<Way, &'static str>,
            &'static str,
        );
        let rows: &[Row] = &[
            ("ours", halfway, &[APART], Ok(Way::Back), "one"),
            (
                "moved on from ours",
                halfway,
                &[["a", "moves", "three"], APART],
                Err("somebody went on from branch moves"),
                "three",
            ),
            (
                "moved on from ours and to where it began",
                halfway,
                &[["a", "moves", "three"], ["a", "moves", "one"], APART],
                Err("somebody went on from branch moves"),
                "one",
            ),
            (
                "moved on from ours, and the way on is open",
                halfway,
                &[["a", "moves", "apart"]],
                Ok(Way::On),
                "apart",
            ),
            (
                "where it leads, by somebody else",
                entered_and_nothing_moved,
                &[["a", "moves", "two"]],
                Ok(Way::On),
                "two",
            ),
            (
                "where it leads, by somebody else, and the way on is closed",
                entered_and_nothing_moved,
                &[["a", "moves", "two"], APART],
                Ok(Way::Back),
                "two",
            ),
            (
                "elsewhere, by somebody else",
                entered_and_nothing_moved,
                &[["a", "moves", "three"]],
                Ok(Way::Back),
                "three",
            ),
        ];
        storages(|template| {
            for (name, when, deeds, ends, stands) in rows {
                let (_dir, case) = killed_where(template, &name_of(Kind::ALL), Dies::Rwv, when);
                let weave = &case.weave;
                for [clone, branch, to] in *deeds {
                    let args = [
                        "update-ref",
                        &format!("refs/heads/{branch}"),
                        &format!("refs/x/{to}"),
                    ];
                    git(&weave.dir.join(clone), &args);
                }
                let ended = weave.end_open();
                let now = weave.stands("a", "refs/heads/moves");
                assert_eq!(
                    now.as_deref(),
                    Some(weave.commit("a", stands).as_str()),
                    "{name}"
                );
                match (ends, ended) {
                    (Ok(way), Ok(ended)) => {
                        assert_eq!(ended[0].way, *way, "{name}: {:?}", ended[0]);
                        let moves = weave.branch("a", "moves").to_string();
                        let told = ended[0].told.iter();
                        let left = told.filter(|told| matches!(told.became, Became::Left(_)));
                        let left: Vec<_> = left.map(|told| told.thing.to_string()).collect();
                        let somebodys = *way == Way::Back && *stands != "one";
                        assert_eq!(left.contains(&moves), somebodys, "{name}: {left:?}");
                        // It goes with its log, so there's none to ask.
                        let goes = weave.stands("a", "refs/heads/goes");
                        assert_eq!(goes.is_some(), *way == Way::Back, "{name}");
                    }
                    (Err(said), Err(why)) => {
                        assert!(why.to_string().contains(said), "{name}: {why}");
                        assert_eq!(weave.entry_files().len(), 1, "{name}");
                    }
                    (_, ended) => panic!("{name}: {ended:?}"),
                }
            }
        });
    }

    /// Git writes the line first, and in reftable both at once.
    #[test]
    fn a_ref_that_git_logged_and_did_not_move_is_moved_by_the_next_command() {
        in_files(|template| {
            let (_dir, case) = killed_where(template, &name_of(Kind::ALL), Dies::Rwv, halfway);
            let one = case.weave.commit("a", "one");
            let moves = case.weave.dir.join("a/.git/refs/heads/moves");
            std::fs::write(moves, format!("{one}\n")).unwrap();
            assert_eq!(case.weave.end_open().unwrap()[0].way, Way::On);
            case.all_are(&Side::To, "logged and not moved");
        });
    }

    #[test]
    fn a_ref_whose_log_expired_since_is_left_and_named() {
        storages(|template| {
            let (_dir, case) = killed_where(template, &name_of(Kind::ALL), Dies::Rwv, halfway);
            let weave = &case.weave;
            let expire = ["reflog", "expire", "--expire=now", "refs/heads/moves"];
            git(&weave.dir.join("a"), &expire);
            git(
                &weave.dir.join("b"),
                &["update-ref", "refs/heads/back", "refs/x/apart"],
            );
            let ended = weave.end_open().unwrap();
            assert_eq!(ended[0].way, Way::Back);
            let left = |told: &Told| matches!(&told.became, Became::Left(why) if why.contains("somebody else"));
            assert!(left(&ended[0].told[0]), "{:?}", ended[0].told);
            let stands = weave.stands("a", "refs/heads/moves");
            assert_eq!(stands.as_deref(), Some(weave.commit("a", "two").as_str()));
        });
    }

    #[test]
    fn an_entry_waits_for_a_log_that_cannot_be_read() {
        use std::os::unix::fs::PermissionsExt;
        storages(|template| {
            let (_dir, case) = killed_where(template, &name_of(Kind::ALL), Dies::Rwv, halfway);
            let store = case.weave.dir.join("a/.git");
            let tables = store.join("reftable/tables.list");
            let log = match tables.exists() {
                true => tables,
                false => store.join("logs/refs/heads/moves"),
            };
            let mode = |mode| {
                std::fs::set_permissions(&log, std::fs::Permissions::from_mode(mode)).unwrap();
            };
            mode(0o000);
            if std::fs::File::open(&log).is_ok() {
                return crate::report_skip("this user reads every file");
            }
            // The checkout's side is asked of the store that can't be read.
            let others = case.changes.iter().skip(3);
            let others = others.filter(|change| Kind::of(change) != Kind::Checkout);
            let others: Vec<Change> = others.cloned().collect();
            let sides = |case: &Case| case.weave.sides_of(&others);
            let before = sides(&case);
            let ended = case.weave.end_open();
            assert_eq!(sides(&case), before);
            mode(0o644);
            let why = ended.unwrap_err();
            assert!(matches!(why, NotWritten::Stuck { .. }), "{why}");
            assert!(why.to_string().contains("can't be read"), "{why}");
            assert_eq!(case.weave.end_open().unwrap()[0].way, Way::On);
            case.all_are(&Side::To, "the log reads again");
        });
    }

    /// A fetch killed before it moved anything, and then a person's own.
    #[test]
    fn an_entry_that_moved_nothing_ends_whatever_was_fetched_since() {
        storages(|template| {
            let at = |weave: &Weave, [main, topic]: [&str; 2]| {
                for (name, to) in [("main", main), ("topic", topic)] {
                    let name = format!("refs/remotes/origin/{name}");
                    git(
                        &weave.dir.join("a"),
                        &["update-ref", &name, &format!("refs/x/{to}")],
                    );
                }
            };
            at(template, ["one", "one"]);
            let (_dir, case) = killed_where(template, FETCH, Dies::Rwv, entered_and_nothing_moved);
            at(&case.weave, ["three", "apart"]);
            let ended = case.weave.end_open().unwrap();
            assert_eq!(ended[0].way, Way::Back);
            assert!(ended[0]
                .told
                .iter()
                .all(|told| matches!(told.became, Became::Left(_))));
            assert!(case.weave.entry_files().is_empty());
            for (name, to) in [("main", "three"), ("topic", "apart")] {
                let stands = case
                    .weave
                    .stands("a", &format!("refs/remotes/origin/{name}"));
                assert_eq!(stands.as_deref(), Some(case.weave.commit("a", to).as_str()));
            }
        });
    }

    /// Whether the run is through in that its store keeps the entry whose file
    /// still stands.
    fn kept_and_not_removed(case: &Case, way: Way) -> bool {
        let kept = case.weave.writer().ended(&case.weave.store("a")).unwrap();
        let of_it = |entry: &&Entry| {
            let mut files = case.weave.entry_files().into_iter();
            files.any(|file| file.file_stem().unwrap() == entry.id())
        };
        let mut of_it = kept.iter().flatten().filter(of_it);
        of_it.any(|entry| entry.ended.as_ref().is_some_and(|how| how.way == way))
    }

    #[test]
    fn a_run_that_was_through_stays_so_whatever_a_person_did_since() {
        storages(|template| {
            let all = name_of(Kind::ALL);
            let (_dir, case) = killed_where(template, &all, Dies::Rwv, |case| {
                kept_and_not_removed(case, Way::On)
            });
            // A record goes once the rest is through.
            let is_through = |(change, side): (&Change, Side)| {
                let is_to_go = matches!(change, Change::Record(_)) && side == Side::From;
                side == Side::To || is_to_go
            };
            let sides = case.changes.iter().zip(case.sides());
            assert!(sides.into_iter().all(is_through), "{:?}", case.sides());
            let a = case.weave.dir.join("a");
            git(&a, &["update-ref", "refs/heads/moves", "refs/x/apart"]);
            let ended = case.weave.end_open().unwrap();
            assert_eq!(ended[0].way, Way::On);
            let is_told = |change: &Change| {
                let mut told = ended[0].told.iter();
                told.any(|told| told.thing == change.thing())
            };
            let is_no_record = |change: &&Change| Kind::of(change) != Kind::Record;
            let mut told = case.changes.iter().filter(is_no_record);
            assert!(told.all(is_told), "{ended:?}");
            let sides = case.sides();
            assert!(sides[1..].iter().all(|side| *side == Side::To), "{sides:?}");
            assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
        });
    }

    #[test]
    fn a_run_that_the_store_says_was_through_ends_so_though_a_branch_it_moved_is_gone() {
        in_files(|template| {
            let all = name_of(Kind::ALL);
            let (_dir, case) = killed_where(template, &all, Dies::Rwv, |case| {
                kept_and_not_removed(case, Way::On)
            });
            git(&case.weave.dir.join("a"), &["branch", "-D", "moves"]);
            let ended = case.weave.end_open().unwrap();
            assert_eq!(ended[0].way, Way::On);
            let sides = case.sides();
            assert!(sides[1..].iter().all(|side| *side == Side::To), "{sides:?}");
        });
    }

    #[test]
    fn a_run_that_was_taken_back_is_not_made_so_after_all() {
        in_files(|template| {
            let back = |case: &Case, to: &str| {
                let b = case.weave.dir.join("b");
                git(
                    &b,
                    &["update-ref", "refs/heads/back", &format!("refs/x/{to}")],
                );
            };
            let is_back = |case: &Case| kept_and_not_removed(case, Way::Back);
            let (first, (_dir, case)) = first_killed_where(template, &all(), Dies::Rwv, halfway);
            back(&case, "apart");
            let from = first_where(
                || is_back(&case),
                |watch| {
                    let went = case.weave.next(&case.weave.watched(watch));
                    went.this.unwrap();
                },
            );
            for second in from.unwrap_or(1).. {
                let (_dir, case) = killed_at(template, &all(), Dies::Rwv, first);
                back(&case, "apart");
                assert!(
                    case.killed(Deed::Next, second),
                    "no kill was before its file went"
                );
                if !is_back(&case) {
                    continue;
                }
                back(&case, "three");
                assert_eq!(case.weave.end_open().unwrap()[0].way, Way::Back);
                case.all_are(&Side::From, "taken back");
                assert_eq!(case.weave.finished_verbs(), Vec::<String>::new());
                break;
            }
        });
    }

    #[test]
    fn going_back_names_the_branch_that_stands_on_what_it_takes_a_ref_from() {
        storages(|template| {
            let (_dir, case) = killed_where(template, &name_of(Kind::ALL), Dies::Rwv, halfway);
            let weave = &case.weave;
            git(&weave.dir.join("a"), &["branch", "mine", "moves"]);
            git(
                &weave.dir.join("b"),
                &["update-ref", "refs/heads/back", "refs/x/apart"],
            );
            let ended = weave.end_open().unwrap();
            assert_eq!(ended[0].way, Way::Back);
            let mine = weave.branch("a", "mine").to_string();
            let named = &ended[0].others_on_it;
            let names = |said: &String| said.starts_with(&mine) && said.contains("branch moves");
            assert!(named.iter().any(names), "{named:?}");
            let two = weave.commit("a", "two");
            assert_eq!(
                weave.stands("a", "refs/heads/mine").as_deref(),
                Some(two.as_str())
            );
        });
    }

    /// One store is ahead, and a person at the other has the run go back.
    #[test]
    fn a_checkout_that_goes_to_a_ref_on_its_way_back_keeps_it_there() {
        in_files(|template| {
            let (_dir, case) = killed_where(template, &all(), Dies::Rwv, halfway);
            let weave = &case.weave;
            let b = weave.dir.join("b");
            git(&b, &["update-ref", "refs/heads/back", "refs/x/apart"]);
            let a = weave.dir.join("a");
            let watch = Before(|what: &str| {
                if what == "prepare the refs" {
                    git(&a, &["switch", "-q", "moves"]);
                }
            });
            let sides = case.sides();
            let why = weave.next(&weave.watched(&watch)).this.unwrap_err();
            assert!(matches!(why, NotWritten::Stuck { .. }), "{why}");
            assert!(why.to_string().contains("is in use in"), "{why}");
            assert_eq!(case.sides(), sides);
            assert_eq!(git(&a, &["status", "--porcelain"]), "");
            git(&a, &["switch", "-q", "main"]);
            assert_eq!(weave.end_open().unwrap()[0].way, Way::Back);
        });
    }

    #[test]
    fn a_git_that_still_runs_is_waited_for() {
        in_files(|template| {
            let noted = |case: &Case| !case.noted().is_empty();
            let (_dir, case) = killed_where(template, &all(), Dies::GitToo, noted);
            let mut git = crate::test_env::command("sleep");
            let mut git = git.arg("2").spawn().unwrap();
            let runs = crate::liveness::body_of(git.id(), &crate::liveness::host());
            let file = &case.weave.entry_files()[0];
            let mut entry: serde_json::Value =
                serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
            for held in entry["git"].as_array_mut().unwrap() {
                held["process"] = serde_json::json!({ "pid": git.id(), "born": null });
            }
            std::fs::write(file, entry.to_string()).unwrap();
            let removes = Cell::new(0);
            let watch = Before(|what: &str| {
                if what == "remove what a killed git left" {
                    assert!(crate::liveness::holder_is_gone(&runs), "it still ran");
                    removes.set(removes.get() + 1);
                }
            });
            std::thread::scope(|scope| {
                scope.spawn(|| git.wait().unwrap());
                let went = case.weave.next(&case.weave.watched(&watch));
                assert_eq!(went.before[0].way, Way::On);
            });
            assert!(removes.get() > 0);
        });
    }

    #[test]
    fn a_lock_that_came_to_stand_where_a_killed_git_left_one_is_somebodys() {
        in_files(|template| {
            let noted = |case: &Case| !case.noted().is_empty();
            let (_dir, case) = killed_where(template, &all(), Dies::GitToo, noted);
            let lock = case.weave.store("a").0.join("refs/heads/moves.lock");
            assert!(case.noted().contains(&lock));
            std::fs::rename(&lock, case.dir.join("git-left-it")).unwrap();
            std::fs::write(&lock, "a person's").unwrap();
            let ended = &case.weave.end_open().unwrap()[0];
            assert_eq!(ended.way, Way::Back);
            let why = ended.why.join("\n");
            assert!(why.contains(lock.to_str().unwrap()), "{why}");
            assert_eq!(std::fs::read(&lock).unwrap(), b"a person's");
            case.all_are(&Side::From, "somebody's lock");
        });
    }

    /// As a newer rwv may, which knows nothing of this entry.
    #[test]
    fn what_another_rwv_wrote_in_a_file_of_rwvs_own_since_the_kill_stays() {
        in_files(|template| {
            let own_is_written = |case: &Case| {
                let own = case.weave.marker_file();
                let mut files = case.sides_of_kind(Kind::File).into_iter();
                files.any(|(change, side)| {
                    side == Side::To && matches!(change, Change::File(it) if it.sides.at == own)
                })
            };
            let lefts: [&dyn Fn(&Case) -> bool; 3] =
                [&halfway, &entered_and_nothing_moved, &own_is_written];
            for (n, left) in lefts.into_iter().enumerate() {
                let (_dir, case) = killed_where(template, &all(), Dies::Rwv, left);
                if n == 2 {
                    let refs = |change: &&Change| Kind::of(change) == Kind::Ref;
                    let moved = case.changes.iter().find(refs).unwrap();
                    assert!(case.weave.disturb(moved));
                }
                let other = case.weave.marker(Path::new("/another"));
                other.write(&case.weave.seat()).unwrap();
                let ended = &case.weave.end_open().unwrap()[0];
                let marker = case.weave.marker_file().path();
                let why = format!("{ended:?}");
                assert!(why.contains(marker.to_str().unwrap()), "{why}");
                let stands = std::fs::read_to_string(marker).unwrap();
                assert!(stands.contains("/another"), "{stands}");
                assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
            }
        });
    }

    #[test]
    fn whatever_a_person_put_in_a_notes_place_stays_and_the_entry_ends() {
        in_files(|template| {
            for left in [halfway as fn(&Case) -> bool, entered_and_nothing_moved] {
                for put in ["link", "dangling link", "folder", "no folder"] {
                    let (dir, case) = killed_where(template, &all(), Dies::Rwv, left);
                    let notes = ["changes", "made", "goes"].map(|of| case.weave.note(of));
                    let theirs = dir.path().join("theirs");
                    std::fs::write(&theirs, "a person's").unwrap();
                    let folder = notes[0].parent().unwrap();
                    std::fs::remove_dir_all(folder).unwrap();
                    if put != "no folder" {
                        std::fs::create_dir(folder).unwrap();
                    }
                    for at in &notes {
                        let nowhere = dir.path().join("nowhere");
                        match put {
                            "link" => std::os::unix::fs::symlink(&theirs, at).unwrap(),
                            "dangling link" => std::os::unix::fs::symlink(nowhere, at).unwrap(),
                            "folder" => std::fs::create_dir(at).unwrap(),
                            _ => {}
                        }
                    }
                    let kinds = || {
                        let kind = |at: &PathBuf| at.symlink_metadata().map(|it| it.file_type());
                        notes.iter().map(|at| kind(at).ok()).collect::<Vec<_>>()
                    };
                    let stood = kinds();
                    assert_eq!(case.weave.end_open().unwrap().len(), 1, "{put}");
                    assert_eq!(kinds(), stood, "{put}");
                    assert_eq!(std::fs::read(&theirs).unwrap(), b"a person's");
                    assert_eq!(case.weave.entry_files(), Vec::<PathBuf>::new());
                }
            }
        });
    }

    /// Killed from outside, at no effect: each round a little later in the one
    /// move of all of them.
    #[test]
    fn a_git_killed_among_many_refs_leaves_them_all_on_one_side() {
        struct KillsGit<'s, 'e> {
            scope: &'s std::thread::Scope<'s, 'e>,
            moves_early: PathBuf,
            waits: std::time::Duration,
            did: Cell<bool>,
        }
        impl SeesEach for KillsGit<'_, '_> {
            fn before(&self, _: usize, what: &str, git: &[u32]) {
                if what != "move the refs" || self.did.replace(true) {
                    return;
                }
                let (process, file, waits) = (git[0], self.moves_early.clone(), self.waits);
                let stood = std::fs::read(&file).unwrap();
                let born = crate::git::process_birth(process);
                self.scope.spawn(move || {
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
                    while std::fs::read(&file).is_ok_and(|now| now == stood) {
                        if std::time::Instant::now() > until {
                            return;
                        }
                    }
                    std::thread::sleep(waits);
                    // Once git has ended, its number may be anybody's.
                    if born.is_none() || crate::git::process_birth(process) != born {
                        return;
                    }
                    let process = nix::unistd::Pid::from_raw(i32::try_from(process).unwrap());
                    let _ = nix::sys::signal::kill(process, nix::sys::signal::Signal::SIGKILL);
                });
            }

            fn after(&self, _: usize) {}
        }
        const MANY: usize = 400;
        in_files(|template| {
            let left_some = (0..4).filter(|round| {
                let dir = crate::tempdir().unwrap();
                let weave = template.copied(&dir.path().join("weave"));
                let a = weave.dir.join("a");
                let one = weave.commit("a", "one");
                let two = weave.commit("a", "two");
                let name = |n: usize| format!("many/{n:03}");
                std::fs::create_dir(a.join(".git/refs/heads/many")).unwrap();
                for n in 0..MANY {
                    let file = a.join(".git/refs/heads").join(name(n));
                    std::fs::write(file, format!("{one}\n")).unwrap();
                }
                let plan = weave.plan(|draft| {
                    for n in 0..MANY {
                        let to = (n % 3 != 0).then(|| two.clone());
                        draft.moves(weave.branch("a", &name(n)), to);
                    }
                });
                let went = std::thread::scope(|scope| {
                    let watch = KillsGit {
                        scope,
                        moves_early: a.join(".git/refs/heads").join(name(1)),
                        waits: std::time::Duration::from_micros(1500 * round),
                        did: Cell::new(false),
                    };
                    let writer = weave.watched(&watch);
                    writer.write(&plan, &weave.typed("many")).this
                });
                let sides = weave.sides_of(plan.changes());
                assert!(sides.iter().all(|side| *side == sides[0]), "{went:?}");
                assert_eq!(weave.left_by_git(), Vec::<PathBuf>::new());
                assert_eq!(weave.entry_files(), Vec::<PathBuf>::new());
                let ended = went.ok().flatten();
                let ended = ended.map(|ended| ended.told).unwrap_or_default();
                ended.iter().any(|told| told.became == Became::AlreadySo)
            });
            println!("killed among them {} times", left_some.count());
        });
    }

    /// Whether a git still runs on another machine can't be told from here. That
    /// a machine was given another name since looks the same.
    #[test]
    fn locks_that_another_host_took_stay_and_are_named_with_it() {
        storages(|template| {
            let noted = |case: &Case| !case.noted().is_empty();
            let (_dir, case) = killed_where(template, &all(), Dies::GitToo, noted);
            let locks = case.noted();
            let file = &case.weave.entry_files()[0];
            let mut entry: serde_json::Value =
                serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
            entry["head"]["who"]["host"] = "another-host".into();
            std::fs::write(file, entry.to_string()).unwrap();
            let why = case.weave.end_open().unwrap_err();
            assert!(matches!(why, NotWritten::Stuck { .. }), "{why}");
            let said = why.to_string();
            let of_one_store = |lock: &&PathBuf| said.contains(lock.to_str().unwrap());
            assert!(locks.iter().any(|lock| of_one_store(&lock)), "{said}");
            for part in ["another-host", "removed once no git runs there"] {
                assert!(said.contains(part), "{said}");
            }
            assert_eq!(case.noted(), locks);
            for lock in locks {
                std::fs::remove_file(lock).unwrap();
            }
            assert_eq!(case.weave.end_open().unwrap()[0].way, Way::On);
            case.all_are(&Side::To, "the locks were removed");
        });
    }

    fn typed_in_a_shell(child: &std::process::Command) -> String {
        let told = child
            .get_envs()
            .filter(|(name, _)| name.to_str().unwrap().starts_with("RWV_TEST_WRITER"));
        let mut line = String::new();
        for (name, value) in told {
            let (name, value) = (name.to_str().unwrap(), value.unwrap());
            line += &format!("{name}='{}' ", value.to_str().unwrap());
        }
        let words = std::iter::once(child.get_program()).chain(child.get_args());
        for word in words {
            line += &format!("'{}' ", word.to_str().unwrap());
        }
        line
    }

    /// The outer run waits for its hook, and the hook for what it started: were
    /// that to wait for the outer run's claims, none would end.
    #[test]
    fn a_hook_that_starts_a_writing_rwv_has_it_refuse_and_the_first_goes_on() {
        in_files(|template| {
            let dir = crate::tempdir().unwrap();
            let case = Case::new(template, dir.path(), Kind::ALL, Dies::Rwv);
            let hooks = case.weave.dir.join("a/.git/hooks");
            std::fs::create_dir_all(&hooks).unwrap();
            let line = typed_in_a_shell(&case.child(Deed::Next, 0));
            let (said, outcome) = (dir.path().join("said"), dir.path().join(OUTCOME));
            let script = format!(
                "#!/bin/sh\n[ \"$1\" = prepared ] && grep -q refs/heads/moves || exit 0\n\
                 {line} >/dev/null 2>&1\nmv '{}' '{}'\n",
                outcome.display(),
                said.display()
            );
            crate::write_executable(&hooks.join("reference-transaction"), &script);
            let mut outer = case.child(Deed::Write, 0);
            let mut outer = outer.stdout(std::process::Stdio::null()).spawn().unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(90);
            while outer.try_wait().unwrap().is_none() {
                if std::time::Instant::now() > until {
                    outer.kill().unwrap();
                    outer.wait().unwrap();
                    panic!("the two wait for each other");
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let said = std::fs::read_to_string(said).unwrap();
            assert!(said.contains("a git hook started this"), "{said}");
            assert_eq!(std::fs::read_to_string(outcome).unwrap(), "written");
            case.all_are(&Side::To, "a hook ran rwv");
        });
    }

    /// Left in the environment of something a hook started and nobody ended.
    #[test]
    fn what_a_hook_once_started_writes_when_the_rwv_it_was_told_of_has_ended() {
        in_files(|template| {
            let us = std::process::id();
            for (told, refuses) in [
                (format!("{us}"), true),
                (format!("{us} when another began"), false),
                ("no number".to_owned(), false),
            ] {
                let dir = crate::tempdir().unwrap();
                let case = Case::new(template, dir.path(), Kind::ALL, Dies::Rwv);
                let mut child = case.child(Deed::Next, 0);
                assert!(child
                    .env("RWV_WRITING", &told)
                    .output()
                    .unwrap()
                    .status
                    .success());
                let said = std::fs::read_to_string(dir.path().join(OUTCOME)).unwrap();
                assert_eq!(
                    said.contains("hook started this"),
                    refuses,
                    "{told}: {said}"
                );
                assert_eq!(said == "written", !refuses, "{told}: {said}");
            }
        });
    }

    /// A person's command that only looks at where `back` in `b` stands, and
    /// writes in `c`.
    fn relying(weave: &Weave) -> Plan {
        let two = weave.commit("c", "two");
        let planner = |now: &Snapshot<'_>, mut draft: Draft<CommitId>| {
            now.tip(&weave.branch("b", "back"))?;
            draft.moves(weave.branch("c", "moves"), Some(two.clone()));
            Ok(Planned::Plan(draft))
        };
        match planned(&weave.writer().snapshot(), &planner).unwrap() {
            Planned::Plan(plan) => plan,
            other => panic!("{other:?}"),
        }
    }

    fn typed_in(weave: &Weave, clone: &str) -> Typed {
        Typed {
            kept_in: Some(weave.store(clone)),
            ..weave.typed("relies")
        }
    }

    /// The other is a process of its own, and has come to where it takes its
    /// claims before the first moves anything.
    #[test]
    fn what_a_run_relies_on_is_not_moved_by_another_until_it_is_through() {
        in_files(|template| {
            let dir = crate::tempdir().unwrap();
            let case = Case::new(template, dir.path(), Kind::ALL, Dies::Rwv);
            let weave = &case.weave;
            let plan = relying(weave);
            let stood = weave.stands("b", "refs/heads/back");
            let other = RefCell::new(None);
            let watch = Before(|what: &str| match what {
                "prepare the refs" => {
                    let mut child = case.child(Deed::Other, 0);
                    let child = child.stdout(std::process::Stdio::null()).spawn();
                    *other.borrow_mut() = Some(child.unwrap());
                    while !dir.path().join(CLAIMS).exists() {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                }
                "move the refs" => {
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
                    while std::time::Instant::now() < until {
                        assert_eq!(weave.stands("b", "refs/heads/back"), stood);
                    }
                }
                _ => {}
            });
            let went = weave.watched(&watch).write(&plan, &typed_in(weave, "c"));
            assert_eq!(went.this.unwrap().unwrap().way, Way::On);
            let other = other.into_inner().unwrap().wait_with_output().unwrap();
            assert!(other.status.success());
            let one = weave.commit("b", "one");
            assert_eq!(
                weave.stands("b", "refs/heads/back").as_deref(),
                Some(one.as_str())
            );
        });
    }

    #[test]
    fn an_entry_that_stands_in_what_a_plan_only_looked_at_is_ended_first() {
        in_files(|template| {
            let (_dir, case) = killed_where(template, &all(), Dies::Rwv, halfway);
            let weave = &case.weave;
            let went = weave.writer().write(&relying(weave), &typed_in(weave, "c"));
            assert_eq!((went.before.len(), went.before[0].way), (1, Way::On));
            assert!(
                matches!(went.this, Err(NotWritten::Moved(_))),
                "{:?}",
                went.this
            );
            case.all_are(&Side::To, "looked at");
        });
    }

    /// The first two fit neither before a run nor after it: read halfway, there's
    /// nothing to do, or a question that nobody could answer.
    #[test]
    fn what_was_planned_on_a_half_written_state_is_planned_anew() {
        in_files(|template| {
            for lacks in [false, true] {
                let (_dir, case) = killed_where(template, &all(), Dies::Rwv, halfway);
                let weave = &case.weave;
                let plans = Cell::new(0);
                let planner = |now: &Snapshot<'_>, draft: Draft<CommitId>| {
                    plans.set(plans.get() + 1);
                    let tip = |clone: &str, name: &str| {
                        let tip = now.tip(&weave.branch(clone, name))?;
                        Ok::<_, Unread>(tip == Some(weave.commit(clone, "two").into()))
                    };
                    let (a, b) = (tip("a", "moves")?, now.tip(&weave.branch("b", "goes"))?);
                    if a == b.is_none() {
                        return Ok(Planned::Plan(draft));
                    }
                    let about = Thing::Ref(weave.branch("b", "goes"));
                    let why = "they don't fit".to_owned();
                    Ok(match lacks {
                        true => Planned::Lacks(vec![Lack {
                            of: about,
                            what: why,
                        }]),
                        false => Planned::Questions(vec![ForThePerson {
                            about,
                            why,
                            answers: Vec::new(),
                        }]),
                    })
                };
                let went = weave.writer().write_planned(&planner, &weave.typed("asks"));
                assert!(
                    matches!(went.this, Ok(Planned::Plan(None))),
                    "{:?}",
                    went.this
                );
                assert_eq!((plans.get(), went.before.len()), (2, 1));
                case.all_are(&Side::To, "asked about");
            }
        });
    }

    #[test]
    fn a_command_with_nothing_to_do_does_not_pass_over_an_open_entry() {
        in_files(|template| {
            let (_dir, case) = killed_where(template, &all(), Dies::Rwv, halfway);
            let weave = &case.weave;
            let two = weave.commit("a", "two");
            let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                draft.moves(weave.branch("a", "moves"), Some(two.clone()));
                Ok(Planned::Plan(draft))
            };
            let b = weave.dir.join("b");
            git(&b, &["update-ref", "refs/heads/back", "refs/x/apart"]);
            let went = weave
                .writer()
                .write_planned(&planner, &weave.typed("moves"));
            assert_eq!((went.before.len(), went.before[0].way), (1, Way::Back));
            assert!(
                matches!(went.this, Ok(Planned::Plan(Some(_)))),
                "{:?}",
                went.this
            );
            let stands = weave.stands("a", "refs/heads/moves");
            assert_eq!(stands.as_deref(), Some(two.as_str()));
        });
    }

    fn all() -> String {
        name_of(Kind::ALL)
    }

    fn copy_whole(from: &Path, to: &Path) {
        let copied = crate::test_env::command("cp")
            .args(["-Rp", from.to_str().unwrap(), to.to_str().unwrap()])
            .status();
        assert!(copied.unwrap().success());
    }

    /// Lead the checkouts of the clones "b" and "keeps" in `copy` to them, by hand: `git worktree
    /// repair` can write in the weave it was copied from.
    fn lead_checkouts(weave: &Weave, copy: &Weave) {
        let [from, to] = [weave, copy].map(|of| crate::path_spelling::resolve(&of.dir).unwrap());
        let records = ["b", "keeps"].map(|clone| to.join(clone).join(".git/worktrees"));
        let records = records.iter().flat_map(|at| std::fs::read_dir(at).unwrap());
        for record in records {
            let record = record.unwrap().path();
            let text = std::fs::read_to_string(record.join("gitdir")).unwrap();
            let link = to.join(Path::new(text.trim()).strip_prefix(&from).unwrap());
            std::fs::write(record.join("gitdir"), format!("{}\n", link.display())).unwrap();
            std::fs::write(link, format!("gitdir: {}\n", record.display())).unwrap();
        }
    }

    /// Those a plan made, the new branch of one, and the one that moved.
    const LED_TO_THE_FIRST: usize = 4 + MOVED;

    /// A checkout whose store lies in the weave whatever `b` does.
    const MOVED: usize = 1;

    /// How many of the samples' changes are in the store `b`.
    const IN_B: usize = 10;

    fn left(ended: &Ended) -> Vec<String> {
        let told = ended.told.iter().filter_map(|told| match &told.became {
            Became::Left(why) => Some(format!("{}: {why}", told.thing)),
            _ => None,
        });
        told.collect()
    }

    #[test]
    fn a_command_in_a_workweave_ends_what_stands_open_in_its_weave() {
        in_files(|template| {
            let (dir, case) = killed_where(template, &all(), Dies::Rwv, halfway);
            let workweave = dir.path().join("weave--feature");
            std::fs::create_dir(&workweave).unwrap();
            let marker = crate::workspace::WorkweaveMarker::new(
                &case.weave.dir,
                crate::manifest::ProjectName::new("p").unwrap(),
                crate::manifest::WorkweaveName::new("feature").unwrap(),
                &case.weave.dir,
            );
            marker.write(&workweave).unwrap();
            let there = crate::workspace::WorkspaceContext::resolve_unbound(&workweave).unwrap();
            let writer = Writer {
                root: there.weave_root(),
                ..case.weave.writer()
            };
            let went = case.weave.next(&writer);
            went.this.unwrap();
            assert_eq!(went.before.len(), 1);
            case.all_are(&Side::To, "ended from a workweave");
            assert_eq!(std::fs::read_dir(&workweave).unwrap().count(), 1);
        });
    }

    #[test]
    fn a_store_that_is_gone_is_left_and_named_and_the_rest_goes_on() {
        in_files(|template| {
            for (dies, when) in [
                (Dies::Rwv, halfway as fn(&Case) -> bool),
                (Dies::Rwv, entered_and_nothing_moved),
                (Dies::GitToo, |case| !case.noted().is_empty()),
            ] {
                let (_dir, case) = killed_where(template, &all(), dies, when);
                let b = case.weave.store("b").0;
                let of_b = |file: &PathBuf| file.strip_prefix(&b).is_ok();
                let locked: Vec<PathBuf> = case.noted().into_iter().filter(of_b).collect();
                assert_eq!(locked.is_empty(), dies == Dies::Rwv);
                std::fs::remove_dir_all(case.weave.dir.join("b")).unwrap();
                let ended = &case.weave.end_open().unwrap()[0];
                assert_eq!(ended.way, Way::On);
                let left = left(ended);
                assert_eq!(left.len(), IN_B, "{left:?}");
                assert!(left.iter().all(|left| left.contains("its store is gone")));
                for file in locked {
                    assert!(left[0].contains(file.to_str().unwrap()), "{left:?}");
                }
                let in_b = |change: &Change| match change {
                    Change::Ref(it) => it.at.store().0 == b,
                    Change::Part(it) => it.sides.at.store().is_some_and(|store| store.0 == b),
                    Change::Checkout(it) => it.store().0 == b,
                    Change::Bits(it) => it.store.0 == b,
                    Change::Linked(it) => it.store.0 == b,
                    Change::Record(it) => it.store.0 == b,
                    Change::File(_) | Change::Clone(_) => false,
                };
                let rest: Vec<Change> = case
                    .changes
                    .iter()
                    .filter(|it| !in_b(it))
                    .cloned()
                    .collect();
                let sides = case.weave.sides_of(&rest);
                assert!(sides.iter().all(|side| *side == Side::To), "{sides:?}");
                // What nobody can tell without its store stays, and is named.
                let mut asides = case.weave.left_by_rwv();
                asides.retain(|at| {
                    !ended
                        .still_aside
                        .iter()
                        .any(|it| it.strip_prefix(at).is_ok())
                });
                assert_eq!(asides, Vec::<PathBuf>::new());
                assert_eq!(ended.afterwards, Vec::new());
                let is_a_checkout = |at: &PathBuf| at.join("f").exists();
                assert!(ended.still_aside.iter().all(is_a_checkout), "{ended:?}");
                assert_eq!(case.weave.left_by_git(), Vec::<PathBuf>::new());
            }
        });
    }

    /// A folder that doesn't open, a link that leads nowhere for now, and a
    /// disk that isn't there, whose folder is missing with all that was in it.
    #[test]
    fn a_store_that_cannot_be_read_keeps_its_entry_open_and_is_named() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |at: &Path, mode| {
            std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        in_files(|template| {
            for how in ["closed", "dangling"] {
                let (dir, case) = killed_where(template, &all(), Dies::Rwv, halfway);
                let b = case.weave.dir.join("b");
                let away = dir.path().join("away");
                match how {
                    "closed" => mode(&b, 0o000),
                    _ => {
                        std::fs::rename(b.join(".git"), &away).unwrap();
                        std::os::unix::fs::symlink(dir.path().join("nowhere"), b.join(".git"))
                            .unwrap();
                    }
                }
                if how == "closed" && std::fs::read_dir(&b).is_ok() {
                    continue;
                }
                let ended = case.weave.end_open();
                match how {
                    "closed" => mode(&b, 0o755),
                    _ => {
                        std::fs::remove_file(b.join(".git")).unwrap();
                        std::fs::rename(&away, b.join(".git")).unwrap();
                    }
                }
                let why = ended.unwrap_err();
                let NotWritten::Stuck { id, .. } = &why else {
                    panic!("{how}: {why}");
                };
                let said = why.to_string();
                for part in [id.as_str(), b.join(".git").to_str().unwrap()] {
                    assert!(said.contains(part), "{how}: {said}");
                }
                assert_eq!(case.weave.end_open().unwrap()[0].way, Way::On, "{how}");
                case.all_are(&Side::To, how);
            }
        });
        let dir = crate::tempdir().unwrap();
        let store = dir.path().join("disk/github/x/a/.git");
        let gone = |store: &Path| crate::writer::disk::is_gone(store).map_err(|e| e.kind());
        assert_eq!(gone(&store), Err(std::io::ErrorKind::NotFound));
        std::fs::create_dir_all(dir.path().join("disk/github/x")).unwrap();
        assert_eq!(
            gone(&store),
            Ok(true),
            "its clone is gone from where it was"
        );
        assert_eq!(
            gone(&dir.path().join("disk/bare/a")),
            Err(std::io::ErrorKind::NotFound)
        );
        assert_eq!(gone(&dir.path().join("disk/a")), Ok(true));
        std::fs::create_dir_all(&store).unwrap();
        assert_eq!(gone(&store), Ok(false));
    }

    #[test]
    fn a_weave_that_was_moved_finds_its_entry_whole() {
        storages(|template| {
            for dies in [Dies::Rwv, Dies::GitToo] {
                let when = |case: &Case| match dies {
                    Dies::Rwv => halfway(case),
                    Dies::GitToo => !case.noted().is_empty(),
                };
                let (dir, case) = killed_where(template, &all(), dies, when);
                let moved = Weave {
                    dir: dir.path().join("moved"),
                };
                std::fs::rename(&case.weave.dir, &moved.dir).unwrap();
                moved.link_member();
                let went = moved.next(&moved.writer());
                went.this.unwrap();
                assert_eq!((went.before.len(), went.before[0].way), (1, Way::On));
                let kept = moved.writer().finished(&moved.store("a")).unwrap();
                let entry = kept.iter().flatten().find(|entry| entry.verb() == "write");
                let sides = moved.sides_of(entry.unwrap().changes());
                assert!(sides.iter().all(|side| *side == Side::To), "{sides:?}");
                assert_eq!(moved.left_by_rwv(), Vec::<PathBuf>::new());
                assert_eq!(moved.left_by_git(), Vec::<PathBuf>::new());
            }
        });
    }

    /// The clone `b` lies outside the weave, where a link leads.
    fn with_a_clone_outside(dir: &Path) -> Weave {
        let weave = Weave::make(&dir.join("weave"), &[]);
        let outside = dir.join("outside");
        std::fs::rename(weave.dir.join("b"), &outside).unwrap();
        std::os::unix::fs::symlink(&outside, weave.dir.join("b")).unwrap();
        weave
    }

    #[test]
    fn a_copy_of_a_weave_with_an_open_entry_ends_its_own_and_nothing_of_the_first() {
        let moments = [("move the refs", 2), ("bring the checkout to its place", 1)];
        for (outside, (what, nth)) in [false, true]
            .into_iter()
            .flat_map(|outside| moments.map(|moment| (outside, moment)))
        {
            let dir = crate::tempdir().unwrap();
            let weave = match outside {
                true => with_a_clone_outside(dir.path()),
                false => Weave::make(&dir.path().join("weave"), &[]),
            };
            let plan = weave.plan_of_all(Kind::ALL);
            weave.cut_short_before(&plan, what, nth);
            let before = weave.sides_of(plan.changes());
            let records = || {
                let files = below(&weave.store("b").0.join("worktrees")).into_iter();
                let files = files.map(|at| (std::fs::read_to_string(&at).ok(), at));
                files.collect::<Vec<_>>()
            };
            let recorded = records();
            let is_locked = |(_, at): &(_, PathBuf)| at.ends_with("locked");
            assert!(recorded.iter().any(is_locked));
            let copy = Weave {
                dir: dir.path().join("copy"),
            };
            copy_whole(&weave.dir, &copy.dir);
            copy.link_member();
            let ended = &copy.end_open().unwrap()[0];
            assert_eq!(ended.way, Way::On);
            let now = records();
            let changed = recorded.iter().filter(|it| !now.contains(it));
            let changed: Vec<_> = changed.map(|(_, at)| at).collect();
            assert_eq!(changed, Vec::<&PathBuf>::new(), "{outside}, {what}");
            assert_eq!(now.len(), recorded.len(), "{outside}, {what}");
            assert_eq!(weave.sides_of(plan.changes()), before);
            assert_eq!(weave.entry_files().len(), 1);
            let left = left(ended);
            let is_linked = |change: &&Change| Kind::of(change) == Kind::Linked;
            let (expected, why) = match outside {
                true => (IN_B, "lies outside this weave"),
                false => {
                    let linked = plan.changes().iter().filter(is_linked);
                    (linked.count(), "is linked to another store")
                }
            };
            assert_eq!(left.len(), expected, "{left:?}");
            assert!(left.iter().all(|left| left.contains(why)), "{left:?}");
            let to = copy.stands("a", "refs/heads/moves");
            assert_eq!(to.as_deref(), Some(copy.commit("a", "two").as_str()));

            assert_eq!(weave.end_open().unwrap()[0].way, Way::On);
            let sides = weave.sides_of(plan.changes());
            assert!(sides.iter().all(|side| *side == Side::To), "{sides:?}");
        }
    }

    #[test]
    fn what_waits_in_a_weave_is_nothing_to_a_command_in_a_copy_of_it() {
        in_files(|template| {
            let kinds = name_of(&[Kind::Linked]);
            let (_dir, case) = killed_where(template, &kinds, Dies::Rwv, entered_and_nothing_moved);
            let copy = Weave {
                dir: case.dir.join("copy"),
            };
            copy_whole(&case.weave.dir, &copy.dir);
            copy.link_member();
            let all = || {
                let files = below(&case.weave.dir).into_iter();
                files.map(|at| (std::fs::read(&at).ok(), at)).collect()
            };
            let before: Vec<_> = all();
            for file in copy.entry_files() {
                std::fs::remove_file(file).unwrap();
            }
            copy.next(&copy.writer()).this.unwrap();
            assert!(all() == before);
            case.the_next_command_ends_it("copied");
            case.all_are(&Side::To, "copied");
        });
    }

    #[test]
    fn an_undo_in_a_copy_of_a_weave_takes_nothing_back_in_the_first() {
        for outside in [false, true] {
            let dir = crate::tempdir().unwrap();
            let weave = match outside {
                true => with_a_clone_outside(dir.path()),
                false => Weave::make(&dir.path().join("weave"), &[]),
            };
            let plan = weave.plan_of_all(Kind::ALL);
            weave
                .writer()
                .write(&plan, &weave.typed("write"))
                .this
                .unwrap();
            let copy = Weave {
                dir: dir.path().join("copy"),
            };
            copy_whole(&weave.dir, &copy.dir);
            let writer = copy.writer();
            let kept = writer.finished(&copy.store("a")).unwrap();
            let entry = kept[0].as_ref().unwrap();
            let (reached, mut stay) = writer.within_reach(entry);
            let takes = |draft: &mut Draft| {
                for change in &reached {
                    draft.takes_back(change.clone());
                }
            };
            // Git in the copy's checkout is that of the first until it's mended.
            let not_back = writer.snapshot().why_not_back(&takes).unwrap();
            stay.extend(not_back.into_iter().filter(|it| it.lets_the_rest_go()));
            stay.retain(|it| match it.change.thing() {
                Thing::Checkout(at) => !at.0.ends_with(Weave::BY_HAND),
                Thing::Store(_) | Thing::Entry(_) => false,
                _ => true,
            });
            let expected = match outside {
                true => IN_B + MOVED,
                false => LED_TO_THE_FIRST,
            };
            assert_eq!(stay.len(), expected, "{stay:?}");
            let undo = writer.taking_back(entry).unwrap();
            let Err(NoneBack::For(not_back)) = undo else {
                panic!("{undo:?}");
            };
            assert!(
                matches!(
                    not_back[..],
                    [NotBack {
                        why: WhyNotBack::NotOn(_),
                        ..
                    }]
                ),
                "{not_back:?}"
            );
            copy.link_member();
            if !outside {
                lead_checkouts(&weave, &copy);
            }
            let undo = writer
                .taking_back(kept[0].as_ref().unwrap())
                .unwrap()
                .unwrap();
            writer.write(&undo, &copy.typed("undo")).this.unwrap();
            let sides = weave.sides_of(plan.changes());
            assert!(sides.iter().all(|side| *side == Side::To), "{sides:?}");
            let sides = copy.sides_of(undo.changes());
            assert!(sides.iter().all(|side| *side == Side::To), "{sides:?}");
        }
    }

    /// By a planner's own call, which has no word on where the change lies.
    #[test]
    fn a_plan_in_a_copy_of_a_weave_takes_nothing_back_in_a_store_of_the_first() {
        let dir = crate::tempdir().unwrap();
        let weave = with_a_clone_outside(dir.path());
        let plan = weave.plan_of_all(&[Kind::Ref, Kind::Config, Kind::Checkout]);
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        let copy = Weave {
            dir: dir.path().join("copy"),
        };
        copy_whole(&weave.dir, &copy.dir);
        copy.link_member();
        let writer = copy.writer();
        let kept = writer.finished(&copy.store("a")).unwrap();
        let (reached, out_of_reach) = writer.within_reach(kept[0].as_ref().unwrap());
        assert_eq!(out_of_reach.len(), 3, "{out_of_reach:?}");
        for it in out_of_reach {
            assert!(matches!(it.why, WhyNotBack::OutOfReach(_)), "{it}");
            assert!(it.lets_the_rest_go());
        }
        let undo = copy.plan(|draft| {
            for change in &reached {
                draft.takes_back(change.clone());
            }
        });
        writer.write(&undo, &copy.typed("undo")).this.unwrap();
        let sides = copy.sides_of(undo.changes());
        assert!(sides.iter().all(|side| *side == Side::To), "{sides:?}");
        let sides = weave.sides_of(plan.changes());
        assert!(sides.iter().all(|side| *side == Side::To), "{sides:?}");
    }

    /// Closes the way on for whatever has moved nothing yet.
    fn at_the_other_store(case: &Case) {
        let b = case.weave.dir.join("b");
        git(&b, &["update-ref", "refs/heads/back", "refs/x/apart"]);
    }

    /// What a run leads to, typed by a person before the run came to it.
    #[test]
    fn a_text_is_not_ours_for_being_the_same_as_ours() {
        in_files(|template| {
            let (_dir, case) = killed_where(template, &all(), Dies::Rwv, entered_and_nothing_moved);
            std::fs::write(case.weave.note("changes"), "new").unwrap();
            std::fs::write(case.weave.note("made"), "made").unwrap();
            std::fs::remove_file(case.weave.note("goes")).unwrap();
            at_the_other_store(&case);
            let ended = &case.weave.end_open().unwrap()[0];
            assert_eq!(ended.way, Way::Back);
            let left = left(ended);
            for name in ["changes", "made", "goes"] {
                let at = case.weave.file(name).to_string();
                assert!(left.iter().any(|left| left.starts_with(&at)), "{left:?}");
            }
            let read = |name: &str| std::fs::read_to_string(case.weave.note(name)).ok();
            assert_eq!(read("changes").as_deref(), Some("new"));
            assert_eq!(read("made").as_deref(), Some("made"));
            assert_eq!(read("goes"), None);
            assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
        });
    }

    /// Each time the run was killed with the file taken and nothing put, and a
    /// person did what the case says to that.
    #[test]
    fn a_name_that_is_empty_for_a_moment_is_not_taken_for_a_persons_deletion() {
        in_files(|template| {
            let between = |case: &Case| {
                let taken = || case.aside().join("old/changes").exists();
                !case.weave.entry_files().is_empty()
                    && taken()
                    && !case.weave.note("changes").exists()
            };
            for (closed, stands, way) in [(false, "new", Way::On), (true, "old", Way::Back)] {
                let (_dir, case) = killed_where(template, &all(), Dies::Rwv, between);
                if closed {
                    at_the_other_store(&case);
                }
                assert_eq!(case.weave.end_open().unwrap()[0].way, way);
                let now = std::fs::read_to_string(case.weave.note("changes"));
                assert_eq!(now.unwrap(), stands);
            }
        });
    }

    /// The run was killed right after it took a text that somebody had saved
    /// since its look.
    #[test]
    fn a_persons_text_that_a_kill_left_aside_comes_back_to_its_place() {
        in_files(|template| {
            for name in ["changes", "goes"] {
                let (_dir, case) =
                    killed_where(template, &all(), Dies::Rwv, entered_and_nothing_moved);
                let (at, old) = (case.weave.note(name), case.aside().join("old").join(name));
                std::fs::write(&at, "a person's").unwrap();
                std::fs::rename(&at, &old).unwrap();
                let ended = &case.weave.end_open().unwrap()[0];
                assert_eq!(ended.way, Way::Back);
                assert!(!left(ended).is_empty());
                assert_eq!(std::fs::read_to_string(&at).unwrap(), "a person's");
                assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
            }
        });
    }

    /// By a person, wholly, or by the next kill while it was laid again.
    #[test]
    fn texts_that_were_cleaned_away_since_the_kill_are_laid_again() {
        in_files(|template| {
            for torn in [false, true] {
                let (_dir, case) =
                    killed_where(template, &all(), Dies::Rwv, entered_and_nothing_moved);
                let aside = case.aside();
                std::fs::remove_dir_all(&aside).unwrap();
                if torn {
                    std::fs::create_dir_all(aside.join("new")).unwrap();
                    std::fs::write(aside.join("new/made"), "ma").unwrap();
                }
                assert_eq!(case.weave.end_open().unwrap()[0].way, Way::On);
                case.all_are(&Side::To, "laid again");
                assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
            }
        });
    }

    /// Where a file system moves by a link and a removal, a kill in between
    /// leaves both names.
    #[test]
    fn a_second_name_that_a_move_left_is_no_text_aside() {
        in_files(|template| {
            for name in ["old", "new"] {
                let when = match name {
                    "old" => entered_and_nothing_moved as fn(&Case) -> bool,
                    _ => halfway,
                };
                let (_dir, case) = killed_where(template, &all(), Dies::Rwv, when);
                let aside = case.aside().join(name).join("changes");
                std::fs::hard_link(case.weave.note("changes"), &aside).unwrap();
                assert_eq!(case.weave.end_open().unwrap()[0].way, Way::On);
                case.all_are(&Side::To, name);
                assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
            }
        });
    }

    /// The sample is of every kind, and each kind's part of it changes that kind.
    #[test]
    fn every_kind_has_a_sample_that_changes_it() {
        storages(|weave| {
            for kind in Kind::ALL {
                let plan = weave.plan_of_all(&[*kind]);
                let has_one = matches!(kind, Kind::Checkout | Kind::Bits | Kind::Record);
                assert!(plan.changes().len() > usize::from(!has_one));
                let its_branch = Thing::Ref(weave.branch("b", "linked"));
                assert!(plan.changes().iter().all(|change| {
                    Kind::of(change) == *kind
                        || *kind == Kind::Linked && change.thing() == its_branch
                }));
            }
            let ended = weave
                .writer()
                .write(&weave.plan_of_all(Kind::ALL), &weave.typed("write"));
            assert_eq!(ended.this.unwrap().unwrap().way, Way::On);
        });
    }
}
