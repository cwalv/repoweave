use super::tests::{commit, git, git_out, id, key, Fixture};
use crate::git::GitVcs;
use crate::jj::write_tests::everything;
use crate::jj::JjVcs;
use crate::remap::{recorded, HeldBy, MemberReplay};
use crate::vcs::{
    CommitId, DerivedContentPolicy, Integrated, Integration, OpRecord, Outcome, RecordKey,
    RecordRelease, Replayed, Resumed, Rewrites, Vcs,
};
use std::path::{Path, PathBuf};

/// `topic`, checked out in a linked worktree, in a replay onto `main`.
struct Replaying {
    vcs: &'static dyn Vcs,
    f: Fixture,
    dir: PathBuf,
    onto: CommitId,
    key: RecordKey,
}

impl Replaying {
    fn started(
        vcs: &'static dyn Vcs,
        prepare: impl Fn(&Path, &Path),
        derived: DerivedContentPolicy,
    ) -> (Self, Integrated) {
        let f = Fixture::new();
        let from = id(f.dir(), "main~1");
        let dir = f.dir().join("it's a seat");
        git(
            f.dir(),
            &["worktree", "add", "-q", dir.to_str().unwrap(), "topic"],
        );
        prepare(f.dir(), &dir);
        let onto = id(&dir, "main");
        let key = key();
        let checkout = vcs.open(&dir).unwrap();
        let how = Integration::Replay {
            onto: onto.clone(),
            from,
            derived,
            key: key.clone(),
        };
        let done = checkout.integrate(&checkout.view().unwrap(), how).unwrap();
        let replaying = Self {
            vcs,
            f,
            dir,
            onto,
            key,
        };
        (replaying, done)
    }

    /// Stopped at the second commit of three.
    fn stopped(vcs: &'static dyn Vcs) -> Self {
        Self::stopped_after(vcs, |_, _| (), DerivedContentPolicy::keep_target_side())
    }

    fn stopped_after(
        vcs: &'static dyn Vcs,
        prepare: impl Fn(&Path, &Path),
        derived: DerivedContentPolicy,
    ) -> Self {
        let (replaying, stopped) = Self::started(vcs, prepare, derived);
        assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
        replaying
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.dir, args)
    }

    fn edit_plan(&self, edit: impl Fn(&str) -> String) {
        let plan = self.git(&["rev-parse", "--git-path", "rebase-merge/git-rebase-todo"]);
        let plan = self.dir.join(plan);
        let text = std::fs::read_to_string(&plan).unwrap();
        let edited = edit(&text);
        assert_ne!(edited, text);
        std::fs::write(plan, edited).unwrap();
    }

    fn records(&self) -> Vec<PathBuf> {
        let private_dir = self.git(&["rev-parse", "--absolute-git-dir"]);
        std::fs::read_dir(private_dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                let name = path.file_name().unwrap().to_string_lossy();
                name.starts_with("rwv-replayed-")
            })
            .collect()
    }

    fn delete_records(&self) {
        let records = self.records();
        assert_eq!(records.len(), 2, "{records:?}");
        for path in records {
            std::fs::remove_file(path).unwrap();
        }
    }

    fn resolve(&self) {
        self.resolve_as("both\n");
    }

    fn resolve_as(&self, text: &str) {
        std::fs::write(self.dir.join("a"), text).unwrap();
        self.git(&["add", "a"]);
    }

    fn finish(&self) {
        self.resolve();
        self.finish_rest();
    }

    fn resume(&self) -> Integrated {
        let checkout = self.vcs.open(&self.dir).unwrap();
        match checkout.resume(&checkout.view().unwrap()).unwrap() {
            Resumed::Integration(integrated) => integrated,
            other => panic!("{other:?}"),
        }
    }

    fn finish_with_rwv(&self) {
        self.resolve();
        self.finish_rest_with_rwv();
    }

    fn finish_rest(&self) {
        self.git(&["rebase", "--continue"]);
    }

    fn finish_rest_with_rwv(&self) {
        let done = self.resume();
        assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
    }

    fn record(&self) -> OpRecord {
        let checkout = self.vcs.open(&self.dir).unwrap();
        checkout.store().record(&self.key).unwrap().unwrap()
    }

    fn rewrites(&self) -> Rewrites {
        match self.record().done {
            Some(Outcome::Integrated { tip, rewrites, .. }) => {
                assert_eq!(tip, id(&self.dir, "topic"));
                rewrites
            }
            other => panic!("{other:?}"),
        }
    }

    fn told(&self) -> Told {
        let subject = |c: &CommitId| self.git(&["log", "-1", "--format=%s", c.as_str()]);
        let rewrites = self.rewrites();
        Told {
            images: rewrites
                .map
                .iter()
                .map(|(was, now)| (subject(was), now.as_ref().map(subject)))
                .collect(),
            written: rewrites.written.iter().map(subject).collect(),
            complete: rewrites.complete,
        }
    }

    /// Where a lock's pin on `pin` goes; `None` where nothing says.
    fn pin(&self, pin: &CommitId) -> Option<CommitId> {
        let rewrites = self.rewrites();
        let replay = MemberReplay {
            replayed: Replayed {
                images: rewrites.map,
                written: rewrites.written,
            },
            onto: self.onto.clone(),
        };
        rewrites.complete.then(|| replay.image_of(pin))?
    }
}

const ENGINES: [&dyn Vcs; 2] = [&GitVcs, &JjVcs];

/// What a record says of a replay, each commit by its subject.
#[derive(Debug, PartialEq, Eq)]
struct Told {
    images: Vec<(String, Option<String>)>,
    written: Vec<String>,
    complete: bool,
}

impl Told {
    fn whole(images: &[(&str, Option<&str>)]) -> Self {
        Self {
            images: images
                .iter()
                .map(|(was, now)| (was.to_string(), now.map(str::to_owned)))
                .collect(),
            written: images
                .iter()
                .filter_map(|(_, now)| now.map(str::to_owned))
                .collect(),
            complete: true,
        }
    }

    fn nothing_of(written: &[&str]) -> Self {
        Self {
            images: Vec::new(),
            written: written.iter().map(ToString::to_string).collect(),
            complete: false,
        }
    }
}

fn on_each_engine(ends: impl Fn(&Replaying), told: &Told) {
    for vcs in ENGINES {
        let replaying = Replaying::stopped(vcs);
        ends(&replaying);
        assert_eq!(&replaying.told(), told, "{}", vcs.identity().name);
    }
}

fn folded(replaying: &Replaying) {
    replaying.edit_plan(|plan| plan.replace("pick ", "fixup -C "));
    replaying.finish();
    assert_eq!(
        replaying.git(&["log", "--format=%s", "main..topic"]),
        "add c\nadd b"
    );
    assert_eq!(replaying.git(&["show", "topic:a"]), "both");
}

#[test]
fn a_pin_on_a_commit_folded_with_git_goes_to_no_commit_without_its_work() {
    let replaying = Replaying::stopped(&JjVcs);
    folded(&replaying);
    if let Some(at) = replaying.pin(&replaying.f.clashing) {
        let work = git_out(&replaying.dir, &["show", &format!("{at}:a")]);
        assert_eq!(
            String::from_utf8_lossy(&work.stdout),
            "both\n",
            "the pin went to {}",
            replaying.git(&["log", "-1", "--format=%s", at.as_str()])
        );
    }
}

#[test]
fn a_replay_finished_with_git_records_every_commit() {
    let all = ["add b", "change a", "add c"].map(|s| (s, Some(s)));
    on_each_engine(Replaying::finish, &Told::whole(&all));
    for finish in [Replaying::finish_rest, Replaying::finish_rest_with_rwv] {
        on_each_engine(
            |replaying| {
                replaying.resolve();
                replaying.git(&["commit", "-q", "-m", "change a"]);
                finish(replaying);
            },
            &Told::whole(&all),
        );
    }
    let replaying = Replaying::stopped(&JjVcs);
    replaying.finish();
    let Fixture {
        apart,
        clashing,
        last,
        ..
    } = &replaying.f;
    for (was, now) in [(apart, "topic~2"), (clashing, "topic~1"), (last, "topic")] {
        assert_eq!(replaying.pin(was), Some(id(&replaying.dir, now)));
    }
}

#[test]
fn a_fold_made_with_git_leaves_the_record_incomplete() {
    on_each_engine(folded, &Told::nothing_of(&["add b", "add c"]));
}

#[test]
fn an_incomplete_record_is_refused_and_moves_no_pin() {
    let replaying = Replaying::stopped(&JjVcs);
    folded(&replaying);
    let refused = recorded(
        &JjVcs,
        &crate::views::Views::new(),
        &replaying.dir,
        "app",
        &replaying.key,
        &id(&replaying.dir, "topic"),
        HeldBy {
            workspace: replaying.f.dir(),
        },
        None,
    )
    .unwrap_err();
    assert_eq!(
        crate::refusal::kind_of(&refused),
        Some(crate::refusal::RefusalKind::ReplayUnrecorded),
        "{refused:#}"
    );
}

#[test]
fn a_commit_skipped_with_git_was_dropped() {
    on_each_engine(
        |replaying| {
            replaying.git(&["rebase", "--skip"]);
        },
        &Told::whole(&[
            ("add b", Some("add b")),
            ("change a", None),
            ("add c", Some("add c")),
        ]),
    );
    let replaying = Replaying::stopped(&JjVcs);
    replaying.git(&["rebase", "--skip"]);
    assert_eq!(
        replaying.pin(&replaying.f.clashing),
        Some(id(&replaying.dir, "topic~1"))
    );
}

fn drop_picks(replaying: &Replaying) {
    replaying.edit_plan(|plan| {
        plan.lines()
            .filter(|line| !line.starts_with("pick "))
            .map(|line| format!("{line}\n"))
            .collect()
    });
}

#[test]
fn a_commit_taken_out_of_the_plan_leaves_the_record_incomplete() {
    let told = Told::nothing_of(&["add b", "change a"]);
    for finish in [Replaying::finish, Replaying::finish_with_rwv] {
        on_each_engine(
            |replaying| {
                drop_picks(replaying);
                finish(replaying);
            },
            &told,
        );
    }
}

#[test]
fn a_commit_the_operator_added_leaves_the_record_incomplete() {
    on_each_engine(
        |replaying| {
            replaying
                .edit_plan(|plan| format!("{plan}exec git commit -q --allow-empty -m by-hand\n"));
            replaying.finish();
        },
        &Told::nothing_of(&["add b", "change a", "add c", "by-hand"]),
    );
    for finish in [Replaying::finish_rest, Replaying::finish_rest_with_rwv] {
        on_each_engine(
            |replaying| {
                replaying.resolve();
                replaying.git(&["commit", "-q", "-m", "change a"]);
                commit(&replaying.dir, "d", "d\n", "by-hand");
                finish(replaying);
            },
            &Told::nothing_of(&["add b", "change a", "by-hand", "add c"]),
        );
    }
}

#[test]
fn a_deleted_record_leaves_every_commit_unknown() {
    let told = Told::nothing_of(&["add b", "change a", "add c"]);
    for finish in [Replaying::finish, Replaying::finish_with_rwv] {
        on_each_engine(
            |replaying| {
                replaying.delete_records();
                finish(replaying);
            },
            &told,
        );
    }
    on_each_engine(
        |replaying| {
            replaying.finish();
            replaying.delete_records();
        },
        &told,
    );
}

#[test]
fn a_replay_aborted_with_git_has_no_outcome_and_its_release_leaves_no_record() {
    for vcs in ENGINES {
        let replaying = Replaying::stopped(vcs);
        replaying.git(&["rebase", "--abort"]);
        assert_eq!(id(&replaying.dir, "topic"), replaying.f.last);
        let record = replaying.record();
        assert!(record.done.is_none(), "{record:?}");
        assert!(record.vcs_stop.is_some(), "{record:?}");
        let checkout = vcs.open(&replaying.dir).unwrap();
        assert!(checkout.view().unwrap().stopped.is_none());
        checkout
            .store()
            .release(&replaying.key, RecordRelease::KeepUnreached)
            .unwrap();
        assert_eq!(replaying.records(), Vec::<PathBuf>::new());
    }
}

#[test]
fn a_verb_that_only_reads_names_what_git_made_of_a_replay_and_writes_nothing() {
    for finished in [true, false] {
        let replaying = Replaying::stopped(&JjVcs);
        match finished {
            true => replaying.finish(),
            false => {
                replaying.git(&["rebase", "--abort"]);
            }
        }
        let before = everything(replaying.f.dir());
        crate::engine::set_access(crate::engine::Access::Reads);
        let record = replaying.record();
        crate::engine::set_access(crate::engine::Access::Writes);
        assert_eq!(record.done.is_some(), finished, "{record:?}");
        let after = everything(replaying.f.dir());
        let changed: Vec<_> = before
            .keys()
            .chain(after.keys())
            .filter(|path| before.get(*path) != after.get(*path))
            .collect();
        assert!(changed.is_empty(), "{changed:?}");
    }
}

#[test]
fn a_replay_git_continued_to_its_next_stop_is_finished_by_rwv() {
    let all = ["add b", "change a", "add c", "again a"].map(|s| (s, Some(s)));
    for vcs in ENGINES {
        let replaying = Replaying::stopped_after(
            vcs,
            |_, dir| {
                commit(dir, "a", "topic again\n", "again a");
            },
            DerivedContentPolicy::keep_target_side(),
        );
        replaying.resolve();
        let stopped = git_out(&replaying.dir, &["rebase", "--continue"]);
        assert!(!stopped.status.success());
        replaying.resolve_as("both again\n");
        replaying.finish_rest_with_rwv();
        assert_eq!(replaying.told(), Told::whole(&all));
        assert_eq!(replaying.git(&["show", "topic~2:a"]), "both");
        assert_eq!(replaying.records(), Vec::<PathBuf>::new());
    }
}

#[test]
fn a_replay_rwv_continued_to_its_next_stop_is_finished_by_git() {
    let all = ["add b", "change a", "add c", "again a"].map(|s| (s, Some(s)));
    for vcs in ENGINES {
        let replaying = Replaying::stopped_after(
            vcs,
            |_, dir| {
                commit(dir, "a", "topic again\n", "again a");
            },
            DerivedContentPolicy::keep_target_side(),
        );
        replaying.resolve();
        let stopped = replaying.resume();
        assert!(matches!(stopped, Integrated::Stopped { .. }), "{stopped:?}");
        replaying.resolve_as("both again\n");
        replaying.finish_rest();
        assert_eq!(replaying.told(), Told::whole(&all));
    }
}

#[test]
fn git_keeps_or_drops_a_commit_left_empty_as_the_replay_said() {
    let nothing = |main: &Path, _: &Path| {
        commit(main, "c", "c\n", "c on main");
    };
    for (derived, last) in [
        (DerivedContentPolicy::keep_target_side(), None),
        (DerivedContentPolicy::rewritten_after(), Some("add c")),
    ] {
        for vcs in ENGINES {
            let replaying = Replaying::stopped_after(vcs, nothing, derived.clone());
            replaying.finish();
            assert_eq!(
                replaying.told(),
                Told::whole(&[
                    ("add b", Some("add b")),
                    ("change a", Some("change a")),
                    ("add c", last),
                ]),
                "{}",
                vcs.identity().name
            );
        }
    }
}

#[test]
fn a_commit_that_was_empty_and_a_merge_are_dropped() {
    let prepare = |_: &Path, dir: &Path| {
        git(dir, &["reset", "-q", "--hard", "topic~2"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "empty"]);
        git(dir, &["switch", "-q", "-c", "side", "main~1"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "beside"]);
        git(dir, &["switch", "-q", "topic"]);
        git(dir, &["merge", "-q", "--no-ff", "-m", "merged", "side"]);
    };
    for vcs in ENGINES {
        let (replaying, done) =
            Replaying::started(vcs, prepare, DerivedContentPolicy::keep_target_side());
        assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
        let told = replaying.told();
        assert!(told.complete, "{told:?}");
        assert_eq!(told.written, ["add b"]);
        let kept: Vec<_> = told
            .images
            .iter()
            .filter(|(_, now)| now.is_some())
            .collect();
        assert_eq!(kept, [&("add b".to_owned(), Some("add b".to_owned()))]);
        assert_eq!(told.images.len(), 4, "{told:?}");
    }
}

#[test]
fn a_replay_of_an_empty_commit_alone_is_whole() {
    let prepare = |_: &Path, dir: &Path| {
        git(dir, &["reset", "-q", "--hard", "main~1"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "empty"]);
    };
    for vcs in ENGINES {
        let (replaying, done) =
            Replaying::started(vcs, prepare, DerivedContentPolicy::keep_target_side());
        assert!(matches!(done, Integrated::Done { .. }), "{done:?}");
        assert_eq!(replaying.told(), Told::whole(&[("empty", None)]));
    }
}

fn everything_under(dir: &Path, found: &mut Vec<(PathBuf, Vec<u8>)>) {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        match path.is_dir() {
            true => everything_under(&path, found),
            false => found.push((path.clone(), std::fs::read(&path).unwrap())),
        }
    }
}

/// The branch, HEAD, the index, the files and each stop's state.
fn standing(replaying: &Replaying) -> (CommitId, Vec<(PathBuf, Vec<u8>)>) {
    let private_dir = PathBuf::from(replaying.git(&["rev-parse", "--absolute-git-dir"]));
    let mut found = Vec::new();
    everything_under(&private_dir, &mut found);
    for name in ["a", "b", "c"] {
        let path = replaying.dir.join(name);
        found.push((path.clone(), std::fs::read(path).unwrap_or_default()));
    }
    (id(&replaying.dir, "topic"), found)
}

fn refused(replaying: &Replaying, line: &str) {
    let checkout = replaying.vcs.open(&replaying.dir).unwrap();
    let seen = checkout.view().unwrap();
    let before = standing(replaying);
    let said = checkout.resume(&seen).unwrap_err().to_string();
    assert!(said.contains(&format!("`{line}`")), "{said}");
    assert!(said.contains("rebase --continue`"), "{said}");
    assert!(
        standing(replaying) == before,
        "{line}: something was written"
    );
}

#[test]
fn a_plan_holding_a_line_only_git_runs_is_refused_with_nothing_written() {
    let replaying = Replaying::stopped(&JjVcs);
    let last = replaying.f.last.clone();
    replaying.resolve();
    let mut added = String::new();
    for line in [
        format!("fixup {last}"),
        format!("f -C {last}"),
        format!("squash {last}"),
        format!("reword {last}"),
        format!("edit {last}"),
        "break".to_owned(),
        "b".to_owned(),
        "exec true".to_owned(),
        "x true".to_owned(),
        "label here".to_owned(),
        "reset here".to_owned(),
        format!("merge -C {last} here"),
        "update-ref refs/heads/main".to_owned(),
    ] {
        replaying.edit_plan(|plan| {
            let own = plan.strip_suffix(added.as_str()).unwrap();
            format!("{own}{line}\n")
        });
        added = format!("{line}\n");
        refused(&replaying, &line);
    }
}

#[test]
fn a_plan_with_lines_that_do_nothing_is_continued() {
    let all = ["add b", "change a", "add c"].map(|s| (s, Some(s)));
    on_each_engine(
        |replaying| {
            replaying.edit_plan(|plan| format!("\n# said by hand\nnoop\n{plan}"));
            replaying.finish_with_rwv();
        },
        &Told::whole(&all),
    );
    on_each_engine(
        |replaying| {
            replaying.edit_plan(|plan| plan.replace("pick ", "drop "));
            replaying.finish_with_rwv();
        },
        &Told::nothing_of(&["add b", "change a"]),
    );
}

/// Continued with rwv, and on the jj engine with git once rwv refused `line`.
fn continued(replaying: &Replaying, line: &str) {
    if replaying.vcs.identity().name != "jj" {
        return replaying.finish_with_rwv();
    }
    replaying.resolve();
    refused(replaying, line);
    replaying.finish_rest();
}

#[test]
fn a_refused_plan_git_then_ran_reads_as_the_git_engine_reads_it() {
    let all = ["add b", "change a", "add c"].map(|s| (s, Some(s)));
    for (line, told) in [
        ("exec true", Told::whole(&all)),
        (
            "exec git commit -q --allow-empty -m by-hand",
            Told::nothing_of(&["add b", "change a", "add c", "by-hand"]),
        ),
    ] {
        on_each_engine(
            |replaying| {
                replaying.edit_plan(|plan| format!("{plan}{line}\n"));
                continued(replaying, line);
            },
            &told,
        );
    }
    on_each_engine(
        |replaying| {
            replaying.edit_plan(|plan| plan.replace("pick ", "fixup "));
            continued(replaying, &format!("fixup {} # add c", replaying.f.last));
            assert_eq!(replaying.git(&["show", "topic:c"]), "c");
        },
        &Told::nothing_of(&["add b", "change a"]),
    );
}
