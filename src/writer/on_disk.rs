//! A weave of three clones for the tests of plans and of the writer, and one
//! sample of each kind of change in it.

#[cfg(test)]
pub(crate) mod sample {
    use crate::git::{git_command_in_test, git_vcs, ref_writes};
    use crate::naming::{ProjectName, WorkweaveName};
    #[cfg(unix)]
    use crate::path_spelling::CanonicalPath;
    use crate::plan::snapshot::Snapshot;
    use crate::plan::{planned, Bytes, Change, Content, Draft, FileAt, LeadsTo, Plan, Planned};
    use crate::state_file::StateFile;
    #[cfg(unix)]
    use crate::vcs::RemoteHandle;
    use crate::vcs::{CommitId, RawRefName, Vcs};
    #[cfg(unix)]
    use crate::whose::change::RemoteBranchAt;
    use crate::whose::change::{BranchAt, CheckoutAt, PathAt, RefAt, StoreAt};
    use crate::workspace::{WorkspaceContext, WorkweaveMarker};
    use crate::writer::effects::{Unwatched, Watch};
    use crate::writer::entry;
    #[cfg(unix)]
    use crate::writer::{Ended, Outcome};
    use crate::writer::{Typed, Went, Writer, CLAIM};
    use std::path::{Path, PathBuf};

    /// Each kind of change is a line here: every test that goes through the kinds
    /// takes it in by that. [`Kind::of`] doesn't compile for one that has none.
    macro_rules! kinds {
        ($($kind:ident),*) => {
            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub(crate) enum Kind { $($kind),* }

            impl Kind {
                pub(crate) const ALL: &'static [Kind] = &[$(Kind::$kind),*];

                #[cfg(unix)]
                pub(crate) fn of<C>(change: &Change<C>) -> Kind {
                    match change { $(Change::$kind(_) => Kind::$kind),* }
                }
            }
        };
    }
    kinds!(Ref, File);

    pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
        let out = git_command_in_test()
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    pub(crate) struct Weave {
        pub(crate) dir: PathBuf,
    }

    pub(crate) const CLONES: [&str; 3] = ["a", "b", "c"];

    impl Weave {
        pub(crate) fn make(dir: &Path, storage: &[&str]) -> Weave {
            let weave = Weave {
                dir: dir.to_path_buf(),
            };
            for folder in ["projects", "notes", "in", "seat/in"] {
                std::fs::create_dir_all(weave.dir.join(folder)).unwrap();
            }
            for clone in CLONES {
                let at = weave.dir.join(clone);
                std::fs::create_dir(&at).unwrap();
                let args = ["init", "-q", "--initial-branch=main", "--template="];
                git(&at, &[&args[..], storage].concat());
                for text in ["one", "two", "three"] {
                    std::fs::write(at.join("f"), text).unwrap();
                    git(&at, &["add", "f"]);
                    git(&at, &["commit", "-q", "-m", text]);
                    git(&at, &["update-ref", &format!("refs/x/{text}"), "HEAD"]);
                }
                git(&at, &["checkout", "-q", "--orphan", "aside"]);
                git(&at, &["commit", "-q", "-m", "apart"]);
                git(&at, &["update-ref", "refs/x/apart", "HEAD"]);
                git(&at, &["checkout", "-q", "main"]);
                git(&at, &["branch", "-D", "-q", "aside"]);
                for (branch, stands) in [("moves", "one"), ("back", "three"), ("goes", "two")] {
                    git(&at, &["branch", branch, &format!("refs/x/{stands}")]);
                }
                git(&at, &["tag", "-a", "-m", "tag", "tag", "refs/x/one"]);
                git(&at, &["pack-refs", "--all"]);
                let listed = [
                    "for-each-ref",
                    "--format=%(refname) %(objectname)",
                    "refs/x",
                ];
                std::fs::write(
                    weave.dir.join(format!("{clone}-commits")),
                    git(&at, &listed),
                )
                .unwrap();
            }
            std::fs::write(weave.note("changes"), "old").unwrap();
            std::fs::write(weave.note("goes"), "was here").unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink("changes", weave.note("link")).unwrap();
            weave.mark();
            weave
        }

        /// The workweave of the weave. Were its marker gone, the walk from it
        /// would end at the weave's own root.
        pub(crate) fn seat(&self) -> PathBuf {
            self.dir.join("seat")
        }

        fn mark(&self) {
            self.marker(&self.dir).write(&self.seat()).unwrap();
        }

        pub(crate) fn marker(&self, parent: &Path) -> WorkweaveMarker {
            let project = ProjectName::new("p").unwrap();
            WorkweaveMarker::new(
                &self.dir,
                project,
                WorkweaveName::new("seat").unwrap(),
                parent,
            )
        }

        pub(crate) fn marker_file(&self) -> FileAt {
            let marker = WorkweaveMarker::path_in(&self.seat());
            FileAt::Own(marker.only_rwv_writes().unwrap())
        }

        /// The same at `dir`, where no file yet says where it stands.
        pub(crate) fn copied(&self, dir: &Path) -> Weave {
            copy(&self.dir, dir);
            let copied = Weave {
                dir: dir.to_path_buf(),
            };
            copied.mark();
            copied
        }

        pub(crate) fn note(&self, name: &str) -> PathBuf {
            self.dir.join("notes").join(name)
        }

        pub(crate) fn file(&self, name: &str) -> FileAt {
            FileAt::InCheckout(PathAt {
                checkout: CheckoutAt(self.dir.join("notes")),
                path: name.to_owned(),
            })
        }

        pub(crate) fn store(&self, clone: &str) -> StoreAt {
            StoreAt(self.dir.join(clone).join(".git"))
        }

        pub(crate) fn branch(&self, clone: &str, name: &str) -> RefAt {
            RefAt::Branch(BranchAt {
                store: self.store(clone),
                branch: RawRefName::new(name),
            })
        }

        #[cfg(unix)]
        pub(crate) fn of_origin(&self, clone: &str, name: &str) -> RefAt {
            RefAt::RemoteCopy(RemoteBranchAt {
                store: self.store(clone),
                remote: RemoteHandle::new("origin"),
                branch: RawRefName::new(name),
            })
        }

        /// As they were listed when the clone was made: asking git in each of the
        /// runs of a kill test is most of what it takes.
        pub(crate) fn commit(&self, clone: &str, text: &str) -> CommitId {
            let listed =
                std::fs::read_to_string(self.dir.join(format!("{clone}-commits"))).unwrap();
            let of = format!("refs/x/{text} ");
            let id = listed.lines().find_map(|line| line.strip_prefix(&of));
            CommitId::parse(id.unwrap()).unwrap()
        }

        /// Where git itself says `name` stands.
        pub(crate) fn stands(&self, clone: &str, name: &str) -> Option<String> {
            let args = ["for-each-ref", "--format=%(objectname)", name];
            Some(git(&self.dir.join(clone), &args)).filter(|id| !id.is_empty())
        }

        pub(crate) fn sample(&self, kinds: &[Kind], draft: &mut Draft<CommitId>) {
            for kind in kinds {
                match kind {
                    Kind::Ref => {
                        let to = |clone, text| Some(self.commit(clone, text));
                        draft.moves(self.branch("a", "moves"), to("a", "two"));
                        draft.moves(self.branch("a", "goes"), None);
                        draft.moves(self.branch("a", "made"), to("a", "three"));
                        draft.moves(self.branch("b", "back"), to("b", "one"));
                        draft.moves(self.branch("b", "goes"), None);
                    }
                    Kind::File => {
                        draft.writes(self.file("changes"), text("new"));
                        draft.writes(self.file("made"), text("made"));
                        let marker = self.marker(&self.dir.join("elsewhere"));
                        let marker = serde_json::to_string_pretty(&marker).unwrap();
                        draft.writes(self.marker_file(), text(&format!("{marker}\n")));
                        draft.writes(self.file("goes"), None);
                        #[cfg(unix)]
                        draft.writes(self.file("link"), Some(Content::Link("goes".into())));
                    }
                }
            }
        }

        /// Have a person's work stand where `change` is of, if git lets them and
        /// they'd write there at all.
        pub(crate) fn disturb(&self, change: &Change) -> bool {
            match change {
                Change::Ref(it) => {
                    let clone = it.at.store().0.parent().unwrap();
                    let name = clone.file_name().unwrap().to_str().unwrap();
                    let apart = self.commit(name, "apart");
                    let args = ["update-ref", &name_of(&it.at), apart.as_str()];
                    let mut git = git_command_in_test();
                    let out = git.args(args).current_dir(clone).output().unwrap();
                    out.status.success()
                }
                Change::File(it) => {
                    if matches!(it.sides.at, FileAt::Own(_)) {
                        return false;
                    }
                    let at = &it.sides.at.path();
                    if at.is_symlink() {
                        std::fs::remove_file(at).unwrap();
                    }
                    std::fs::write(at, "a person's").unwrap();
                    true
                }
            }
        }

        /// What git and the files themselves say of `changes`.
        pub(crate) fn sides_of(&self, changes: &[Change]) -> Vec<Side> {
            let mut stand = std::collections::BTreeMap::new();
            for change in changes {
                if let Change::Ref(it) = change {
                    let store = it.at.store();
                    stand.entry(store.clone()).or_insert_with(|| {
                        let listed = ["for-each-ref", "--format=%(refname) %(objectname)"];
                        git(&store.0, &listed)
                    });
                }
            }
            let side = |change: &Change| {
                let (now, from, to) = match change {
                    Change::Ref(it) => {
                        let name = format!("{} ", name_of(&it.at));
                        let lines = stand[it.at.store()].lines();
                        let now = lines.filter_map(|line| line.strip_prefix(&name)).next();
                        let id = |of: &Option<CommitId>| of.as_ref().map(ToString::to_string);
                        (now.map(str::to_owned), id(&it.from), id(&it.to))
                    }
                    Change::File(it) => {
                        let said = |of: &Option<Content>| of.as_ref().map(|it| format!("{it:?}"));
                        let at = it.sides.at.path();
                        let now = match std::fs::read_link(&at) {
                            Ok(to) => Some(Content::Link(to)),
                            Err(_) => std::fs::read(&at)
                                .ok()
                                .map(|text| Content::Text(Bytes(text))),
                        };
                        (said(&now), said(&it.sides.from), said(&it.sides.to))
                    }
                };
                match now {
                    now if now == from => Side::From,
                    now if now == to => Side::To,
                    now => Side::Neither(now),
                }
            };
            changes.iter().map(side).collect()
        }

        pub(crate) fn writer(&self) -> Writer<'static> {
            self.watched(&Unwatched)
        }

        pub(crate) fn watched<'a>(&self, watch: &'a dyn Watch) -> Writer<'a> {
            static VCS: std::sync::OnceLock<Box<dyn Vcs>> = std::sync::OnceLock::new();
            Writer {
                root: WorkspaceContext::resolve_unbound(&self.dir)
                    .unwrap()
                    .weave_root(),
                untouched: VCS.get_or_init(git_vcs).untouched(),
                refs: ref_writes(),
                watch,
                stopped: &|| false,
            }
        }

        /// The writer of a command that is started somewhere in `workspace` and
        /// has the disk alone to find its way by.
        #[cfg(unix)]
        pub(crate) fn started_in(&self, workspace: &Path) -> Writer<'static> {
            let found = WorkspaceContext::resolve_unbound(&workspace.join("in")).unwrap();
            assert_eq!(found.active_root(), &CanonicalPath::of(workspace));
            Writer {
                root: found.weave_root(),
                ..self.writer()
            }
        }

        pub(crate) fn typed(&self, verb: &str) -> Typed {
            Typed {
                verb: verb.to_owned(),
                args: vec!["--flag".to_owned()],
                workspace: self.dir.clone(),
                kept_in: self.store("a"),
                takes_back: None,
            }
        }

        pub(crate) fn plan(&self, draft: impl Fn(&mut Draft<CommitId>)) -> Plan {
            plan_of(self, draft)
        }

        pub(crate) fn plan_of_all(&self, kinds: &[Kind]) -> Plan {
            self.plan(|draft| self.sample(kinds, draft))
        }

        /// The next command of a person's, which needs all that a sample does.
        pub(crate) fn next(&self, writer: &Writer<'_>) -> Went {
            let planner = |_: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                for clone in ["a", "b"] {
                    let one = self.commit(clone, "one");
                    let stands = self.stands(clone, "refs/heads/next");
                    let to = match stands.as_deref() == Some(one.as_str()) {
                        true => self.commit(clone, "two"),
                        false => one,
                    };
                    draft.moves(self.branch(clone, "next"), Some(to));
                }
                let own = StateFile::OwnedDigests.in_dir(&self.seat());
                let own = FileAt::Own(own.only_rwv_writes().unwrap());
                for at in [self.file("next"), own] {
                    let stands = std::fs::read(at.path()).unwrap_or_default();
                    let next = Bytes([&stands[..], b"+"].concat());
                    draft.writes(at, Some(Content::Text(next)));
                }
                Ok(Planned::Plan(draft))
            };
            let went = writer.write_planned(&planner, &self.typed("next"));
            Went {
                before: went.before,
                this: went.this.map(|planned| match planned {
                    Planned::Plan(ended) => ended,
                    other => panic!("{other:?}"),
                }),
            }
        }

        /// Write `plan` up to where the refs of its `store`th store would move,
        /// and leave there what a killed process leaves.
        #[cfg(unix)]
        pub(crate) fn cut_short(&self, plan: &Plan, store: usize) {
            struct Until(std::cell::Cell<usize>);
            impl Watch for Until {
                fn before(&self, _: usize, what: &str, _: &[u32]) {
                    let moves = usize::from(what == "move the refs");
                    self.0.set(self.0.get() - moves);
                    if self.0.get() == 0 {
                        std::panic::resume_unwind(Box::new("cut short"));
                    }
                }
                fn after(&self, _: usize) {}
            }
            let until = Until(std::cell::Cell::new(store));
            let writer = self.watched(&until);
            let write = std::panic::AssertUnwindSafe(|| writer.write(plan, &self.typed("write")));
            assert!(std::panic::catch_unwind(write).is_err(), "it got through");
            assert_eq!(self.entry_files().len(), 1);
            while !self.left_by_git().is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }

        /// End what stands open in the first clone, and do nothing else.
        #[cfg(unix)]
        pub(crate) fn end_open(&self) -> Outcome<Vec<Ended>> {
            self.writer().end_open_in(&entry::Needs {
                weave: false,
                stores: [crate::path_spelling::resolve(&self.store("a").0).unwrap()].into(),
            })
        }

        /// The verbs of what can be taken back, the newest first.
        #[cfg(unix)]
        pub(crate) fn finished_verbs(&self) -> Vec<String> {
            let finished = self.writer().finished(&self.store("a")).unwrap();
            let verb = |entry: Result<entry::Entry, _>| entry.unwrap().verb().to_owned();
            finished.into_iter().map(verb).collect()
        }

        /// The folders aside, wherever a sample has a file.
        pub(crate) fn asides(&self) -> Vec<PathBuf> {
            let folders = [self.dir.join("notes"), self.seat()];
            let all = folders.iter().flat_map(std::fs::read_dir).flatten();
            let mut all: Vec<_> = all.map(|entry| entry.unwrap().path()).collect();
            all.retain(|at| {
                let name = at.file_name().unwrap().to_string_lossy();
                name.starts_with(".rwv-") && at.is_dir()
            });
            all
        }

        pub(crate) fn entry_files(&self) -> Vec<PathBuf> {
            let mut files = below(&self.dir.join(entry::DIR));
            files.retain(|file| file.extension().is_some_and(|e| e == "json"));
            files
        }

        /// What git left that would stand in its own way.
        #[cfg(unix)]
        pub(crate) fn left_by_git(&self) -> Vec<PathBuf> {
            let mut files = below(&self.dir);
            files.retain(|file| {
                file.extension().is_some_and(|e| e == "lock")
                    || file
                        .file_name()
                        .is_some_and(|name| name == "packed-refs.new")
            });
            files
        }

        /// What is left of rwv's own once nothing is being written.
        pub(crate) fn left_by_rwv(&self) -> Vec<PathBuf> {
            let mut files = below(&self.dir);
            files.retain(|file| {
                let name = file.file_name().unwrap().to_string_lossy();
                name == CLAIM || name.contains(".tmp.")
            });
            files.extend(self.entry_files());
            files.extend(self.asides());
            files
        }
    }

    fn name_of(at: &RefAt) -> String {
        match at {
            RefAt::Branch(at) => format!("refs/heads/{}", at.branch),
            RefAt::RemoteCopy(at) => format!("refs/remotes/{}/{}", at.remote.name(), at.branch),
            other => panic!("no sample moves {other}"),
        }
    }

    pub(crate) fn plan_of<C: LeadsTo>(weave: &Weave, draft: impl Fn(&mut Draft<C>)) -> Plan<C> {
        let planned = planned(&weave.writer().snapshot(), &|_, mut empty| {
            draft(&mut empty);
            Ok(Planned::Plan(empty))
        });
        match planned.unwrap() {
            Planned::Plan(plan) => plan,
            other => panic!("{other:?}"),
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum Side {
        From,
        To,
        Neither(Option<String>),
    }

    pub(crate) fn text(text: &str) -> Option<Content> {
        Some(Content::Text(Bytes(text.as_bytes().to_vec())))
    }

    /// Every file below `dir`.
    pub(crate) fn below(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut folders = vec![dir.to_path_buf()];
        while let Some(folder) = folders.pop() {
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries {
                let entry = entry.unwrap();
                match entry.file_type().unwrap().is_dir() {
                    true => folders.push(entry.path()),
                    false => found.push(entry.path()),
                }
            }
        }
        found.sort();
        found
    }

    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let to = to.join(entry.file_name());
            match entry.file_type().unwrap().is_dir() {
                true => copy(&entry.path(), &to),
                #[cfg(unix)]
                false if entry.file_type().unwrap().is_symlink() => {
                    std::os::unix::fs::symlink(std::fs::read_link(entry.path()).unwrap(), to)
                        .unwrap();
                }
                false => drop(std::fs::copy(entry.path(), to).unwrap()),
            }
        }
    }
}
