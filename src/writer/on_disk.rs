//! A weave of three clones for the tests of plans and of the writer, and one
//! sample of each kind of change in it.

#[cfg(test)]
pub(crate) mod sample {
    use crate::git::{
        checkouts, config_file, git_command_in_test, git_vcs, ref_writes, remote_writes,
    };
    use crate::naming::{ProjectName, WorkweaveName};
    use crate::path_spelling::native_relative;
    #[cfg(unix)]
    use crate::path_spelling::CanonicalPath;
    use crate::plan::afterwards::{Act, By, Does, Ground, Hook, HookCall, Sent, Tool};
    use crate::plan::clones::{Is, OfClone};
    use crate::plan::linked::{NewCheckout, OfLinked, On};
    use crate::plan::part::{OfPart, PartAt};
    use crate::plan::records::OfRecord;
    use crate::plan::snapshot::Snapshot;
    use crate::plan::{
        planned, Between, Bytes, Change, Content, Draft, FileAt, HeadAt, LeadsTo, OfCheckout, Plan,
        Planned,
    };
    use crate::state_file::StateFile;
    use crate::tree_path::TreePath;
    use crate::vcs::{
        CommitId, HeldBy, OnDisk, Place, RawRefName, RemoteHandle, Tracked, Vcs, WriteBit,
    };
    use crate::whose::change::{
        BranchAt, CheckoutAt, ConfigAt, EntryAt, LineAt, PathAt, RefAt, Region, RegionAt,
        RemoteBranchAt, RootAt, StoreAt, Thing,
    };
    use crate::workspace::{WorkspaceContext, WorkweaveMarker};
    use crate::writer::effects::{Unwatched, Watch};
    use crate::writer::entry;
    #[cfg(unix)]
    use crate::writer::{Ended, Outcome};
    use crate::writer::{Typed, Went, Writer, CLAIM};
    use std::path::{Path, PathBuf};

    /// Each kind of change is named here, and each of what comes afterwards:
    /// every test that goes through the kinds takes it in by that. `of` doesn't
    /// compile for one that has none.
    macro_rules! kinds {
        ($kinds:ident of $thing:ident: $($kind:ident: $change:pat),* $(,)?) => {
            #[derive(Debug, Clone, Copy, PartialEq, Eq)]
            pub(crate) enum $kinds { $($kind),* }

            impl $kinds {
                pub(crate) const ALL: &'static [$kinds] = &[$($kinds::$kind),*];

                #[cfg_attr(not(unix), allow(dead_code))]
                pub(crate) fn of<C>(it: &$thing<C>) -> $kinds {
                    match it { $($change => $kinds::$kind),* }
                }
            }
        };
    }
    kinds!(
        Kind of Change:
        Ref: Change::Ref(_),
        File: Change::File(_),
        Checkout: Change::Checkout(_),
        Config: Change::Part(OfPart { sides: Between { at: PartAt::Config(_), .. }, .. }),
        Excluded: Change::Part(OfPart { sides: Between { at: PartAt::Excluded(_), .. }, .. }),
        Region: Change::Part(OfPart { sides: Between { at: PartAt::Region(_), .. }, .. }),
        Folder: Change::Clone(OfClone { is: Is::AtRoot(_), .. }),
        Clone: Change::Clone(_),
        Linked: Change::Linked(_),
        Record: Change::Record(_),
        Bits: Change::Bits(_),
    );
    kinds!(
        ActKind of Does:
        // A hook comes with a change, and what goes on is the command's.
        Tool: Does::Tool(_) | Does::Hook(_) | Does::Start(_) | Does::GoesOn,
        Remote: Does::Remote(_),
    );

    /// The path in a line of `ls-files -s`.
    fn listed_path(line: &str) -> TreePath {
        let (_, path) = line.split_once('\t').unwrap();
        TreePath::of_bytes(crate::tree_path::unquoted(path).unwrap())
    }

    /// Have the next commit of `clone` have `text` at `path`, which the disk may
    /// have no file for.
    #[cfg(unix)]
    pub(crate) fn note(clone: &Path, path: &TreePath, text: Option<&str>) {
        use std::os::unix::ffi::OsStrExt;
        let path = std::ffi::OsStr::from_bytes(path.as_bytes());
        let Some(text) = text else {
            let args = ["update-index", "--force-remove", "--"].map(std::ffi::OsStr::new);
            git(clone, &[&args[..], &[path]].concat());
            return;
        };
        let Tracked { mode, id } = kept(clone, "100644", text);
        let mut entry = std::ffi::OsString::from(format!("{mode},{id},"));
        entry.push(path);
        git(
            clone,
            &[
                "update-index".as_ref(),
                "--add".as_ref(),
                "--cacheinfo".as_ref(),
                &*entry,
            ],
        );
    }

    pub(crate) fn git<S: AsRef<std::ffi::OsStr> + std::fmt::Debug>(
        dir: &Path,
        args: &[S],
    ) -> String {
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

    /// Whether an object of the store at `dir` has `text`, one that nothing leads to too.
    #[cfg(unix)]
    pub(crate) fn has_in_store(dir: &Path, text: &str) -> bool {
        let mut asks = git_command_in_test();
        asks.args(["cat-file", "--batch-all-objects", "--batch"]);
        let all = asks.current_dir(dir).output().unwrap();
        assert!(all.status.success() && !all.stdout.is_empty(), "{all:?}");
        let mut windows = all.stdout.windows(text.len());
        windows.any(|window| window == text.as_bytes())
    }

    /// For a minute at the most.
    #[cfg(unix)]
    pub(crate) fn until(what: &str, is_so: impl Fn() -> bool) {
        use std::time::{Duration, Instant};
        let until = Instant::now() + Duration::from_secs(60);
        while !is_so() {
            assert!(Instant::now() < until, "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Many weaves at once in one process, each with gits and pipes, pass the
    /// limit that Linux sets a process at first.
    #[cfg(unix)]
    fn open_as_many_files_as_may_be() {
        use nix::sys::resource::{getrlimit, setrlimit, Resource::RLIMIT_NOFILE};
        static RAISED: std::sync::Once = std::sync::Once::new();
        RAISED.call_once(|| {
            if let Ok((_, most)) = getrlimit(RLIMIT_NOFILE) {
                let _ = setrlimit(RLIMIT_NOFILE, most, most);
            }
        });
    }

    pub(crate) fn made() -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        (dir, weave)
    }

    /// `text` in the store of `clone` as it is, by no filter and no setting.
    pub(crate) fn kept(clone: &Path, mode: &str, text: &str) -> Tracked {
        let file = clone.join(".git/a-text");
        std::fs::write(&file, text).unwrap();
        let args = ["hash-object", "-w", "--no-filters", file.to_str().unwrap()];
        Tracked {
            mode: mode.to_owned(),
            id: git(clone, &args),
        }
    }

    pub(crate) struct Weave {
        pub(crate) dir: PathBuf,
    }

    /// The files of the workweave's checkout before and after its sample, as
    /// paths with their texts.
    pub(crate) const FILES: [&[(&str, &str)]; 2] = [
        &[
            ("changes", "old\n"),
            ("goes/deep/it", "was here\n"),
            ("stays", "stays\n"),
        ],
        &[
            ("changes", "new\n"),
            ("made/deep/it", "made\n"),
            ("stays", "stays\n"),
        ],
    ];

    /// Stands in a weave whose workweave's checkout has CRLF on the disk.
    pub(crate) const CRLF: &str = "crlf";

    /// Has a line for each file that its workweave's checkout leaves out, and before
    /// it when that is so: before the sample, "0", after it, "1", or once the next
    /// command brought the checkout on to one more commit, "next".
    pub(crate) const LEFT_OUT: &str = "left-out";

    const MANIFEST: &str = "\
[workspace]
# rwv's
members = [
  \"a\",
]
exclude = [
  \"mine\",
]
# rwv's
goes = 1
# a person's
[next]
next = 0
[tool]
[last]
";

    /// One changes, one goes and one comes.
    const STRETCHES: [(&str, &str); 3] = [
        (
            "# rwv's\nmembers = [\n  \"a\",\n]\n",
            "# rwv's\nmembers = [\n  \"a\",\n  \"b\",\n]\n",
        ),
        ("# rwv's\ngoes = 1\n# a person's\n", "# a person's\n"),
        ("[last]\n", "[last]\n# rwv's\ncomes = 1\n"),
    ];

    pub(crate) const CLONES: [&str; 3] = ["a", "b", "c"];

    impl Weave {
        pub(crate) fn make(dir: &Path, storage: &[&str]) -> Weave {
            #[cfg(unix)]
            open_as_many_files_as_may_be();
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
                crate::git::LineEndings::Verbatim.pin(&at);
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
                if clone == "a" {
                    weave.make_member();
                }
                if clone == "b" {
                    weave.make_linked(&at);
                }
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
            weave.make_whole_clones(storage);
            weave.make_folders();
            std::fs::hard_link(weave.dir.join("c/f"), weave.dir.join("second-name")).unwrap();
            std::fs::write(weave.note("changes"), "old").unwrap();
            std::fs::write(weave.note("goes"), "was here").unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink("changes", weave.note("link")).unwrap();
            for (key, value) in [("changes", "old"), ("goes", "was here")] {
                git(
                    &weave.dir.join("a"),
                    &["config", &format!("rwv.{key}"), value],
                );
            }
            std::fs::create_dir(weave.store("b").0.join("info")).unwrap();
            std::fs::write(weave.excluded("b"), "goes/\nstays/").unwrap();
            std::fs::write(weave.manifest(), MANIFEST).unwrap();
            std::fs::write(weave.note("made"), "in git and not on the disk").unwrap();
            let args = ["init", "-q", "--initial-branch=main", "--template="];
            git(&weave.dir.join("notes"), &[&args[..], storage].concat());
            weave.has_git_track_the_notes();
            std::fs::remove_file(weave.note("made")).unwrap();
            weave.marker(&weave.dir).write(&weave.seat()).unwrap();
            weave.leads_to_itself(&weave.dir);
            for (file, text) in weave.links(&weave.dir.join("moves")) {
                std::fs::write(file, text).unwrap();
            }
            weave
        }

        /// A checkout of the first clone in the workweave, on a branch with one
        /// commit for the next command after each side of the sample.
        fn make_member(&self) {
            let member = self.member().0;
            let at = member.to_str().unwrap();
            let add = ["worktree", "add", "-q", "-b", "member", at, "refs/x/apart"];
            git(&self.dir.join("a"), &add);
            for (files, name) in FILES.iter().zip(["before", "after"]) {
                git(&member, &["rm", "-r", "-q", "."]);
                for (path, text) in *files {
                    let path = member.join(path);
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::write(path, text).unwrap();
                }
                git(&member, &["add", "."]);
                git(&member, &["commit", "-q", "-m", name]);
                git(&member, &["update-ref", &format!("refs/x/{name}"), "HEAD"]);
                std::fs::write(member.join("next"), "next\n").unwrap();
                git(&member, &["add", "next"]);
                git(&member, &["commit", "-q", "-m", "next"]);
                let next = format!("refs/x/next-{name}");
                git(&member, &["update-ref", &next, "HEAD"]);
                git(
                    &member,
                    &["reset", "-q", "--hard", &format!("refs/x/{name}")],
                );
            }
            git(&member, &["reset", "-q", "--hard", "refs/x/before"]);
        }

        /// Branches of clone "b", each with the place of its checkout.
        const LINKED: [(&'static str, &'static str); 3] = [
            ("leaves", "leaves"),
            ("again", "seat/deep/again"),
            ("by-hand", Self::BY_HAND),
        ];

        /// Where a checkout stood whose folder somebody removed, with what only the
        /// record leads to.
        pub(crate) const BY_HAND: &'static str = "by-hand";
        const ONLY_THERE: &'static str = "only in the record";

        /// Two that only some tests make, in a root that goes, the second by hand. Their
        /// records have the names of their folders.
        pub(crate) const IN_A_ROOT: [(&'static str, &'static str); 2] = [
            ("in-root", "seat-of-its-own/github/one/in-root"),
            ("gone", "seat-of-its-own/github/one/gone"),
        ];

        /// Those that only some tests make, whose folder is gone and whose record has more
        /// in it than an index.
        pub(crate) const WITH_MORE: [&'static str; 3] = ["rebases", "merges", "has-a-store"];

        /// A checkout that goes, two whose folder is gone, and a branch no checkout
        /// is on.
        fn make_linked(&self, clone: &Path) {
            for (name, at) in Self::LINKED {
                let to = format!("../{at}");
                git(
                    clone,
                    &["worktree", "add", "-q", "-b", name, &to, "refs/x/two"],
                );
            }
            self.make_output("leaves", Self::OUTPUTS[0]);
            std::fs::remove_dir_all(self.dir.join("seat/deep")).unwrap();
            let by_hand = self.dir.join(Self::BY_HAND);
            self.stage_what_only_it_has(&by_hand);
            std::fs::remove_dir_all(by_hand).unwrap();
            git(clone, &["branch", "joins", "refs/x/three"]);
        }

        /// The checkout's record has the name of its folder.
        pub(crate) fn stage_what_only_it_has(&self, checkout: &Path) {
            let name = checkout.file_name().unwrap().to_string_lossy();
            let text = format!("{} {name}", Self::ONLY_THERE);
            std::fs::write(checkout.join("staged"), text).unwrap();
            git(checkout, &["add", "staged"]);
        }

        /// What tools write in the checkout and in the clone that go, a repository too.
        pub(crate) const OUTPUTS: [&'static str; 2] = ["stays", "tooled"];

        fn make_output(&self, of: &str, name: &str) {
            let folder = self.dir.join(of).join(name).join("deep");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("out"), "a tool's").unwrap();
            let own = folder.with_file_name("own");
            git(
                &folder,
                &["init", "-q", "--template=", own.to_str().unwrap()],
            );
        }

        /// Have every checkout and every record here that leads into `first`, which this
        /// is a copy of, lead to the same place in this one. One that led out of it would
        /// have its index and its hold there, shared with every other copy.
        pub(crate) fn leads_to_itself(&self, first: &Path) {
            use crate::path_spelling::CanonicalPath;
            let [here, first] = [&self.dir, first].map(CanonicalPath::of);
            let is_record = |file: &Path| {
                let of = file.parent().and_then(Path::parent);
                file.ends_with("gitdir") && of.is_some_and(|of| of.ends_with("worktrees"))
            };
            let mut links = below(&self.dir);
            links.retain(|file| file.ends_with(".git") || is_record(file));
            for link in links {
                let text = std::fs::read_to_string(&link).unwrap();
                let (says, to) = match text.strip_prefix("gitdir: ") {
                    Some(to) => ("gitdir: ", to),
                    None => ("", &*text),
                };
                let to = Path::new(to.trim_end());
                let led = crate::path_spelling::by_name(&link.parent().unwrap().join(to));
                let within = if to.is_relative() { &here } else { &first };
                let inside = CanonicalPath::of(&led).into_path_buf();
                let Ok(inside) = inside.strip_prefix(within.as_path()) else {
                    panic!("{} leads out of the copy: {text}", link.display());
                };
                if to.is_relative() {
                    continue;
                }
                let to = here.as_path().join(inside).display().to_string();
                std::fs::write(link, format!("{says}{}\n", to.replace('\\', "/"))).unwrap();
            }
        }

        /// What goes from the root.
        pub(crate) const AT_ROOT: [(&'static str, HeldBy); 3] = [
            ("copied", HeldBy::AnythingInIt),
            ("dump", HeldBy::AnythingInIt),
            ("scratch", HeldBy::Repositories),
        ];

        fn make_folders(&self) {
            for name in ["copied", "scratch"] {
                self.make_output(name, "in");
            }
            std::fs::write(self.dir.join("dump"), "as it stood").unwrap();
        }

        /// Have the clone at `at` go, which has no output.
        pub(crate) fn takes_clone(&self, draft: &mut Draft<CommitId>, at: &CheckoutAt) {
            let now = self.writer().snapshot();
            let goes = now.clone_that_goes(at, &Default::default(), &[]);
            draft.takes_whole_away(goes.unwrap());
        }

        pub(crate) fn at_root(&self, name: &str) -> EntryAt {
            EntryAt {
                root: RootAt(self.dir.clone()),
                name: name.to_owned(),
            }
        }

        /// The places of the checkouts that the sample makes.
        pub(crate) const MADE: [&'static str; 3] = ["linked", "seat/deep/again", "pinned"];

        pub(crate) fn member(&self) -> CheckoutAt {
            CheckoutAt(self.seat().join("member"))
        }

        /// What the checkout at `at` of `clone` is on by now.
        pub(crate) fn head_of(&self, at: &CheckoutAt, clone: &str) -> HeadAt {
            let store = self.store(clone);
            let name = git(&at.0, &["rev-parse", "--abbrev-ref", "HEAD"]);
            match name.as_str() {
                "HEAD" => HeadAt::Lone(store),
                branch => HeadAt::Branch(BranchAt {
                    store,
                    branch: RawRefName::new(branch),
                }),
            }
        }

        pub(crate) fn members_branch(&self) -> BranchAt {
            BranchAt {
                store: self.store("a"),
                branch: RawRefName::new("member"),
            }
        }

        /// Whether it's the sample's change of the member, and not one of a branch that
        /// was laid there since.
        fn is_the_members_own(&self, it: &OfCheckout) -> bool {
            let laid = it
                .head
                .to
                .branch
                .as_ref()
                .is_some_and(|on| on.as_str() == "own");
            it.at == self.member() && !it.switches() && !laid
        }

        /// Whether the text at `path` in the checkout of `it` is that of the side
        /// `n`.
        pub(crate) fn file_is(&self, it: &OfCheckout, path: &TreePath, n: usize) -> bool {
            match self.is_the_members_own(it) {
                true => self.members_file_is(path, n),
                false => {
                    let place = &it.paths[path][n];
                    let at = it.at.0.join(path.on_disk().unwrap());
                    if let Place::Submodule(is) = place {
                        return self.submodules_folder_is(&at, is.is_some());
                    }
                    let as_a_path = format!("--path={path}");
                    let shown = place.on_disk().map(|file| {
                        let how = match &file {
                            OnDisk::Recorded(_) => &["--filters", &as_a_path][..],
                            OnDisk::Bytes(_) => &["blob"],
                        };
                        let args = [&["cat-file"], how, &[&file.text().id]].concat();
                        git(&it.at.0, &args)
                    });
                    std::fs::read_to_string(at).ok() == shown
                }
            }
        }

        /// Git has one for each submodule, and leaves none that is empty.
        fn submodules_folder_is(&self, at: &Path, is_recorded: bool) -> bool {
            let is_empty = std::fs::read_dir(at)
                .ok()
                .map(|mut all| all.next().is_none());
            match is_recorded {
                true => is_empty.is_some(),
                false => is_empty != Some(true),
            }
        }

        fn members_file_is(&self, path: &TreePath, n: usize) -> bool {
            let is = |(at, _): &&(&str, &str)| Some(*at) == path.as_text();
            let ends = match self.dir.join(CRLF).exists() {
                true => "\r\n",
                false => "\n",
            };
            let text = FILES[n].iter().find(is).map(|(_, text)| *text);
            let text = text.filter(|_| !self.leaves_out(path, n));
            let expected = text.map(|text| text.replace('\n', ends));
            std::fs::read_to_string(self.member().0.join(path.on_disk().unwrap())).ok() == expected
        }

        fn leaves_out(&self, path: &TreePath, n: usize) -> bool {
            let Ok(all) = std::fs::read_to_string(self.dir.join(LEFT_OUT)) else {
                return false;
            };
            let tip = git(&self.member().0, &["rev-parse", "HEAD"]);
            let is_on = |name| self.commit("a", name).as_str() == tip;
            let is_next = ["next-before", "next-after"].into_iter().any(is_on);
            all.lines().any(|line| {
                line == format!("{n} {path}") || is_next && line == format!("next {path}")
            })
        }

        /// Of the paths of `it` that the index has, whether just those left out are
        /// marked so.
        fn members_marks_are(&self, it: &OfCheckout, n: usize) -> bool {
            let marks = git(&self.member().0, &["ls-files", "-v"]);
            let mut marks = marks.lines().map(|line| line.split_at(2));
            marks.all(|(mark, path)| {
                let path = TreePath::of_bytes(path.as_bytes());
                !it.paths.contains_key(&path) || (mark == "S ") == self.leaves_out(&path, n)
            })
        }

        fn checkout_stands(&self, it: &OfCheckout) -> Side {
            if self.is_the_members_own(it) {
                return self.member_stands(it);
            }
            let tip = git(&it.at.0, &["rev-parse", "HEAD"]);
            let name = git(&it.at.0, &["rev-parse", "--abbrev-ref", "HEAD"]);
            let index = git(&it.at.0, &["ls-files", "-s"]);
            let is_its = |line: &&str| it.paths.contains_key(&listed_path(line));
            let index: Vec<_> = index.lines().filter(is_its).collect();
            let is_at = |n: usize| {
                let noted = |(path, place): (TreePath, Place)| {
                    let entries = [place.index().cloned()].into_iter();
                    let entries = entries.chain(place.stages().into_iter().flatten().cloned());
                    let line = |(stage, of): (usize, Option<Tracked>)| {
                        of.map(|of| format!("{} {} {stage}\t{path}", of.mode, of.id))
                    };
                    Vec::from_iter(entries.enumerate().filter_map(line))
                };
                let noted: Vec<_> = it.side(n).into_iter().flat_map(noted).collect();
                let on = [&it.head.from, &it.head.to][n];
                let branch = on.branch.as_ref().map_or("HEAD", |branch| branch.as_str());
                tip == on.commit.as_str()
                    && branch == name
                    && index.iter().copied().eq(noted.iter().map(String::as_str))
                    && it.paths.keys().all(|path| self.file_is(it, path, n))
            };
            match (is_at(0), is_at(1)) {
                (true, _) => Side::From,
                (_, true) => Side::To,
                _ => Side::Neither(Some(format!("{tip} on {name} {index:?}"))),
            }
        }

        fn member_stands(&self, it: &OfCheckout) -> Side {
            let index = git(&self.member().0, &["ls-files", "-s"]);
            let index: Vec<_> = index
                .lines()
                .filter(|line| !line.ends_with("\tnext"))
                .collect();
            let tip = git(&self.member().0, &["rev-parse", "HEAD"]);
            let is_at = |n: usize| {
                let listed: Vec<_> = it
                    .side(n)
                    .into_iter()
                    .filter_map(|(path, side)| {
                        side.index()
                            .map(|side| format!("{} {} 0\t{path}", side.mode, side.id))
                    })
                    .collect();
                let others = |line: &&&str| !it.paths.contains_key(&listed_path(line));
                let ends = [&it.head.from.commit, &it.head.to.commit];
                let name = ["before", "after"]
                    .into_iter()
                    .find(|name| self.commit("a", name) == *ends[n]);
                let next = name.map(|name| self.commit("a", &format!("next-{name}")));
                let on = |commit: &CommitId| tip == commit.as_str();
                // One that is taken back leads the other way.
                let side = usize::from(name == Some("after"));
                (on(ends[n]) || next.as_ref().is_some_and(on))
                    && it.paths.keys().all(|path| self.members_file_is(path, side))
                    && self.members_marks_are(it, side)
                    && listed.iter().all(|line| index.contains(&line.as_str()))
                    && index.len() == listed.len() + index.iter().filter(others).count()
            };
            match (is_at(0), is_at(1)) {
                (true, _) => Side::From,
                (_, true) => Side::To,
                _ => Side::Neither(Some(format!("{tip} {index:?}"))),
            }
        }

        /// The workweave of the weave. Were its marker gone, the walk from it
        /// would end at the weave's own root.
        pub(crate) fn seat(&self) -> PathBuf {
            self.dir.join("seat")
        }

        /// One that moves, with checkouts linked to it in it and beside it, one
        /// brought aside, one that goes, and one that stays, whose checkout moves with
        /// another one in it. Each has a file git ignores, and to what is ready to
        /// commit in the checkouts that move only their records lead.
        fn make_whole_clones(&self, storage: &[&str]) {
            for name in ["moves", "brought/new", "goes", "keeps"] {
                let at = self.dir.join(name);
                std::fs::create_dir_all(&at).unwrap();
                let args = ["init", "-q", "--initial-branch=main", "--template="];
                git(&at, &[&args[..], storage].concat());
                std::fs::write(at.join(".gitignore"), "ignored\nin\ntooled\n").unwrap();
                std::fs::write(at.join("ignored"), name).unwrap();
                git(&at, &["add", ".gitignore"]);
                git(&at, &["commit", "-q", "-m", name]);
            }
            self.make_output("goes", Self::OUTPUTS[1]);
            let moves = self.dir.join("moves");
            for (branch, to) in [("side", "in/side"), ("out", "../out"), ("rel", "../rel")] {
                git(&moves, &["worktree", "add", "-q", "-b", branch, to]);
            }
            let keeps = self.dir.join("keeps");
            for (branch, to) in [("walks", "../walks"), ("inner", "../walks/in/inner")] {
                git(&keeps, &["worktree", "add", "-q", "-b", branch, to]);
                let at = keeps.join(to);
                std::fs::write(at.join("ready"), branch).unwrap();
                git(&at, &["add", "ready"]);
                std::fs::write(at.join("ignored"), branch).unwrap();
            }
        }

        /// A git before 2.48 clears a record away for being written relative alone, so
        /// a person who has one there locks it.
        pub(crate) fn lock_what_this_git_cannot_find(&self) {
            let all = git(
                &self.dir.join("moves"),
                &["worktree", "list", "--porcelain"],
            );
            if all.contains("prunable") {
                let record = self.dir.join("moves/.git/worktrees/rel");
                std::fs::write(record.join("locked"), "a person's\n").unwrap();
            }
        }

        /// What leads the checkout that moves, at `at`, and the one in it to their
        /// records and back.
        pub(crate) fn links_of_walks(&self, at: &Path) -> Vec<(PathBuf, String)> {
            let at = crate::path_spelling::CanonicalPath::of(at).into_path_buf();
            let store = crate::path_spelling::CanonicalPath::of(&self.dir.join("keeps/.git"));
            let records = store.into_path_buf().join("worktrees");
            let slashed = |at: &Path| at.display().to_string().replace('\\', "/");
            let mut links = Vec::new();
            for (id, folder) in [
                ("walks", at.clone()),
                ("inner", at.join("in").join("inner")),
            ] {
                let (record, link) = (records.join(id), folder.join(".git"));
                links.push((record.join("gitdir"), format!("{}\n", slashed(&link))));
                links.push((link, format!("gitdir: {}\n", slashed(&record))));
            }
            links
        }

        /// What leads the checkouts of the clone `moves` to it at `clone`, and it to
        /// them: one of them is linked by relative paths.
        pub(crate) fn links(&self, clone: &Path) -> Vec<(PathBuf, String)> {
            let clone = crate::path_spelling::CanonicalPath::of(clone).into_path_buf();
            let dir = crate::path_spelling::CanonicalPath::of(&self.dir).into_path_buf();
            let records = clone.join(".git/worktrees");
            let slashed = |at: &Path| at.display().to_string().replace('\\', "/");
            let mut links = Vec::new();
            for (id, folder) in [("side", clone.join("in/side")), ("out", dir.join("out"))] {
                let link = folder.join(".git");
                let record = records.join(id);
                links.push((record.join("gitdir"), format!("{}\n", slashed(&link))));
                links.push((link, format!("gitdir: {}\n", slashed(&record))));
            }
            let down = slashed(clone.strip_prefix(&dir).unwrap());
            let up = "../".repeat(down.split('/').count() + 3);
            links.push((records.join("rel/gitdir"), format!("{up}rel/.git\n")));
            let text = format!("gitdir: ../{down}/.git/worktrees/rel\n");
            links.push((dir.join("rel/.git"), text));
            links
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

        /// What `git worktree repair` does once a weave was moved or copied.
        #[cfg(unix)]
        pub(crate) fn link_member(&self) {
            let member = self.member().0.join(".git");
            let record = self.store("a").0.join("worktrees/member");
            std::fs::write(&member, format!("gitdir: {}\n", record.display())).unwrap();
            std::fs::write(record.join("gitdir"), format!("{}\n", member.display())).unwrap();
        }

        /// The same at `dir`, where no file yet says where it stands.
        pub(crate) fn copied(&self, dir: &Path) -> Weave {
            copy(&self.dir, dir);
            let copied = Weave {
                dir: dir.to_path_buf(),
            };
            copied.marker(&copied.dir).write(&copied.seat()).unwrap();
            copied.leads_to_itself(&self.dir);
            copied
        }

        /// A text that git has may stand in an entry, and is brought back from there.
        pub(crate) fn has_git_track_the_notes(&self) {
            let notes = self.dir.join("notes");
            git(&notes, &["add", "-A"]);
            git(&notes, &["commit", "-q", "-m", "notes"]);
        }

        pub(crate) fn note(&self, name: &str) -> PathBuf {
            self.dir.join("notes").join(name)
        }

        pub(crate) fn file(&self, name: &str) -> FileAt {
            FileAt::InCheckout(PathAt {
                checkout: CheckoutAt(self.dir.join("notes")),
                path: TreePath::of_text(name),
            })
        }

        pub(crate) fn store(&self, clone: &str) -> StoreAt {
            StoreAt(self.dir.join(clone).join(".git"))
        }

        /// A file of a person's that rwv writes parts of.
        pub(crate) fn manifest(&self) -> PathBuf {
            self.note("manifest")
        }

        pub(crate) fn region_at(&self, name: &str) -> RegionAt {
            RegionAt {
                file: PathAt {
                    checkout: CheckoutAt(self.dir.join("notes")),
                    path: "manifest".into(),
                },
                region: Region::Managed(name.to_owned()),
            }
        }

        /// `a` was cloned from a template that has no such file.
        pub(crate) fn excluded(&self, clone: &str) -> PathBuf {
            self.store(clone).0.join("info/exclude")
        }

        pub(crate) fn key(&self, clone: &str, name: &str) -> ConfigAt {
            ConfigAt {
                store: self.store(clone),
                key: format!("rwv.{name}"),
            }
        }

        pub(crate) fn line(&self, clone: &str, line: &str) -> LineAt {
            LineAt {
                store: self.store(clone),
                line: line.to_owned(),
            }
        }

        pub(crate) fn values(&self, clone: &str, key: &str) -> Vec<String> {
            values_in(&self.store(clone).0, key)
        }

        pub(crate) fn branch(&self, clone: &str, name: &str) -> RefAt {
            RefAt::Branch(BranchAt {
                store: self.store(clone),
                branch: RawRefName::new(name),
            })
        }

        pub(crate) fn at_origin(&self, clone: &str, name: &str) -> RemoteBranchAt {
            RemoteBranchAt {
                store: self.store(clone),
                remote: RemoteHandle::new("origin"),
                branch: RawRefName::new(name),
            }
        }

        #[cfg(unix)]
        pub(crate) fn of_origin(&self, clone: &str, name: &str) -> RefAt {
            RefAt::RemoteCopy(self.at_origin(clone, name))
        }

        pub(crate) fn origin(&self, clone: &str) -> PathBuf {
            self.dir.join("remotes").join(clone)
        }

        /// A bare repository of its own for each of the first two clones, which
        /// finds it from wherever the weave is copied to.
        pub(crate) fn with_remotes(self) -> Weave {
            self.with_remotes_of(&["a", "b"])
        }

        pub(crate) fn with_remotes_of(self, clones: &[&str]) -> Weave {
            for clone in clones {
                let (at, origin) = (self.dir.join(clone), self.origin(clone));
                std::fs::create_dir_all(&origin).unwrap();
                git(&origin, &["init", "-q", "--bare", "--template="]);
                let url = format!("../remotes/{clone}");
                git(&at, &["remote", "add", "origin", &url]);
                let branches = [("on", "one"), ("over", "three"), ("gone", "two")];
                let branches = branches.map(|(name, at)| format!("refs/x/{at}:refs/heads/{name}"));
                let branches = branches.iter().map(String::as_str);
                let push: Vec<_> = ["push", "-q", "origin"]
                    .into_iter()
                    .chain(branches)
                    .collect();
                git(&at, &push);
            }
            self
        }

        /// Where the remote of `clone` itself has its branch `name`.
        pub(crate) fn origin_has(&self, clone: &str, name: &str) -> Option<String> {
            let name = format!("refs/heads/{name}");
            let args = ["for-each-ref", "--format=%(objectname)", &name];
            Some(git(&self.origin(clone), &args)).filter(|id| !id.is_empty())
        }

        /// A tool that notes each of its runs under `name`.
        pub(crate) fn tool(&self, name: &str) -> Tool {
            let args = ["config", "--file", "ran", "--add", "ran.tool", name];
            Tool {
                program: "git".to_owned(),
                args: args.map(str::to_owned).to_vec(),
                dir: self.dir.join("notes"),
            }
        }

        /// Every run of a tool, in their order.
        pub(crate) fn ran(&self) -> Vec<String> {
            let noted = std::fs::read_to_string(self.note("ran")).unwrap_or_default();
            let runs = noted
                .lines()
                .filter_map(|line| line.trim().strip_prefix("tool = "));
            runs.map(str::to_owned).collect()
        }

        /// The hooks that git runs once it's done, in clones with checkouts, each of
        /// which notes what it's given and where it runs, and ends as `then` has it.
        #[cfg(unix)]
        pub(crate) fn with_hooks(self, named: &[&str], then: &str) -> Weave {
            for clone in ["a", "b", "keeps", "brought/new"] {
                Self::lays_hooks(&self.store(clone).0, named, then);
            }
            self
        }

        #[cfg(unix)]
        pub(crate) fn lays_hooks(store: &Path, named: &[&str], then: &str) {
            let hooks = store.join("hooks");
            std::fs::create_dir_all(&hooks).unwrap();
            for hook in named {
                let told = match *hook {
                    "post-rewrite" => " of $(tr '\\n' ';')",
                    _ => "",
                };
                let script = format!(
                    "#!/bin/sh\nset -u\n\
                     store=$(git rev-parse --path-format=absolute --git-common-dir)\n\
                     weave=${{store:?}}\n\
                     while [ ! -d \"$weave/notes\" ] && [ \"$weave\" != / ]; do\n\
                     weave=$(dirname \"$weave\")\ndone\n\
                     at=$(git rev-parse --show-toplevel)\n\
                     echo \"{hook} $* in $at{told}\" >> \"$weave/notes/hooks\"\n{then}\n"
                );
                crate::write_executable(&hooks.join(hook), script);
            }
        }

        pub(crate) fn has_hook(&self, name: &str) -> bool {
            self.store("a").0.join("hooks").join(name).exists()
        }

        /// Every call of one of [those](Self::with_hooks), in their order.
        pub(crate) fn hooks_ran(&self) -> Vec<String> {
            let noted = std::fs::read_to_string(self.note("hooks")).unwrap_or_default();
            let root = format!(" in {}/", resolved(&self.dir).display());
            noted
                .lines()
                .map(|ran| ran.replace(&root, " in "))
                .collect()
        }

        fn hook_said(&self, hook: &Hook) -> String {
            // One that is still to be made is at no other name than its own.
            let at = crate::path_spelling::resolve(&hook.at.0);
            let at = at.unwrap_or_else(|_| hook.at.0.clone());
            let of_it = [resolved(&self.dir), self.dir.clone()];
            let mut within = of_it.iter().filter_map(|dir| at.strip_prefix(dir).ok());
            let at = within.next().unwrap_or(&at);
            let args = hook.call.args().join(" ");
            let mut said = format!("{} {args} in {}", hook.call.name(), at.display());
            if let HookCall::PostRewrite { became, .. } = &hook.call {
                said.push_str(" of ");
                for (was, is) in became {
                    said.push_str(&format!("{was} {};", is.as_ref().unwrap()));
                }
            }
            said
        }

        /// What comes last is told first, for the plan to put right.
        pub(crate) fn sample_acts(&self, kinds: &[ActKind], draft: &mut Draft<CommitId>) {
            for kind in kinds.iter().rev() {
                match kind {
                    ActKind::Tool => {
                        draft.runs(self.tool("first"), "type first", Vec::new());
                        draft.runs(self.tool("second"), "type second", Vec::new());
                    }
                    ActKind::Remote => {
                        let of_a = |text| self.commit("a", text);
                        let mut sends = |clone, name, to, only_if| {
                            let by_hand = format!("type {clone} {name}");
                            let at = self.at_origin(clone, name);
                            draft.sends(at, to, None, &by_hand, only_if);
                        };
                        sends("a", "on", Sent::OnTop(of_a("two")), Vec::new());
                        sends("a", "over", Sent::Over(of_a("apart")), Vec::new());
                        sends("a", "made", Sent::OnTop(of_a("three")), Vec::new());
                        sends("a", "gone", Sent::Gone, Vec::new());
                        let has = Ground::Has {
                            store: self.store("a"),
                            remote: RemoteHandle::new("origin"),
                            commit: of_a("apart"),
                        };
                        let to = Sent::OnTop(self.commit("b", "two"));
                        sends("b", "on", to, vec![has]);
                    }
                }
            }
        }

        /// Whether a tool ran for `act` or the remote itself has what it leads to.
        pub(crate) fn is_done(&self, act: &Act) -> bool {
            match &act.does {
                Does::Tool(tool) => {
                    let of_it = tool.args.last().unwrap();
                    let times = self.ran().iter().filter(|ran| *ran == of_it).count();
                    assert!(times < 2, "{act}: {times} times");
                    times == 1
                }
                Does::Hook(hook) => {
                    let of_it = self.hook_said(hook);
                    let times = self.hooks_ran().iter().filter(|ran| **ran == of_it).count();
                    assert!(times < 2, "{act}: {times} times");
                    times == 1
                }
                Does::Remote(it) => {
                    let clone = it.at.store.0.parent().unwrap().file_name().unwrap();
                    let has = self.origin_has(clone.to_str().unwrap(), it.at.branch.as_str());
                    has == it.to.commit().map(ToString::to_string)
                }
                Does::Start(_) | Does::GoesOn => false,
            }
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
                    Kind::Checkout => {
                        let after = self.commit("a", "after");
                        let head = self.head_of(&self.member(), "a");
                        let by = match (self.has_hook("post-rewrite"), self.has_hook("post-merge"))
                        {
                            (true, _) => {
                                let stood = self.commit("a", "before");
                                vec![By::Rebase(vec![(stood, Some(after.clone()))]), By::Commit]
                            }
                            (_, true) => vec![By::Merge, By::Commit],
                            _ => vec![By::Commit],
                        };
                        draft.brings(self.member(), head, after, WriteBit::Writable, &by);
                    }
                    Kind::Config => {
                        let value = |text: &str| Bytes(text.as_bytes().to_vec());
                        draft.sets(self.key("a", "changes"), vec![value("new")]);
                        draft.sets(self.key("a", "made"), vec![value("-one"), value("two")]);
                        draft.sets(self.key("a", "goes"), Vec::new());
                        draft.sets(self.key("b", "made"), vec![value("made")]);
                    }
                    Kind::Excluded => {
                        draft.excludes(self.line("a", "made/"), true);
                        draft.excludes(self.line("b", "made/"), true);
                        draft.excludes(self.line("b", "goes/"), false);
                    }
                    Kind::Region => {
                        let bytes = |text: &str| Bytes(text.as_bytes().to_vec());
                        let stretches = STRETCHES.map(|(from, to)| (bytes(from), bytes(to)));
                        draft.region(self.region_at("cargo"), stretches.to_vec());
                        let tool = vec![(bytes("[tool]\n"), bytes("[tool]\n# uv's\nuv = 1\n"))];
                        draft.region(self.region_at("uv"), tool);
                    }
                    Kind::Folder => {
                        let now = self.writer().snapshot();
                        for (name, held_by) in Self::AT_ROOT {
                            let goes = now.entry_that_goes(&self.at_root(name), held_by);
                            draft.takes_whole_away(goes.unwrap());
                        }
                    }
                    Kind::Clone => {
                        let at = |name: &str| CheckoutAt(self.dir.join(name));
                        draft.moves_clone(at("moves"), at("new/owner/moves"));
                        draft.moves_checkout(at("walks"), self.store("keeps"), at("new/walks"));
                        draft.puts_clone(self.dir.join("brought/new"), at("made"));
                        let outputs = [Self::OUTPUTS[1].to_owned()].into();
                        let now = self.writer().snapshot();
                        let goes = now.clone_that_goes(&at("goes"), &outputs, &[]);
                        draft.takes_whole_away(goes.unwrap());
                    }
                    Kind::Linked => {
                        let in_b = |name: &str| BranchAt {
                            store: self.store("b"),
                            branch: RawRefName::new(name),
                        };
                        let ons = [
                            On::New(in_b("linked"), self.commit("b", "two")),
                            On::Standing(in_b("again")),
                            On::None(self.store("b"), self.commit("b", "one")),
                        ];
                        for (name, on) in Self::MADE.into_iter().zip(ons) {
                            let bit = match on {
                                On::None(..) => WriteBit::ReadOnly,
                                _ => WriteBit::Writable,
                            };
                            draft.makes_checkout(NewCheckout {
                                at: CheckoutAt(self.dir.join(native_relative(name))),
                                on,
                                bit,
                                submodules: false,
                            });
                        }
                        let leaves = CheckoutAt(self.dir.join("leaves"));
                        let now = self.writer().snapshot();
                        let goes = now.checkout_that_goes(
                            &leaves,
                            &self.store("b"),
                            &[Self::OUTPUTS[0].to_owned()].into(),
                        );
                        draft.takes_checkout_away(goes.unwrap());
                    }
                    Kind::Record => {
                        let at = CheckoutAt(self.dir.join(Self::BY_HAND));
                        let now = self.writer().snapshot();
                        let goes = now.record_that_goes(&at, &self.store("b"));
                        draft.takes_record_away(goes.unwrap());
                    }
                    Kind::Bits => {
                        let at = CheckoutAt(self.dir.join("c"));
                        draft.has_files(at, self.store("c"), WriteBit::ReadOnly);
                    }
                }
            }
        }

        /// Bring the clone itself, which is on its main, to the commit `to`.
        pub(crate) fn brings_clone(
            &self,
            draft: &mut Draft<CommitId>,
            clone: &str,
            to: &str,
            otherwise: crate::plan::Otherwise,
        ) {
            let at = CheckoutAt(self.dir.join(clone));
            let head = self.head_of(&at, clone);
            draft.brings_otherwise(
                at,
                head,
                self.commit(clone, to),
                WriteBit::Writable,
                &[],
                otherwise,
            );
        }

        /// Commands that write where [`next`](Self::next) doesn't, and by that
        /// sweep there what a killed run laid for an entry that never came.
        #[cfg(unix)]
        pub(crate) fn goes_and_comes_in_the_clones(&self) -> Outcome<()> {
            let clones = ["a", "b"].map(|clone| (clone, CheckoutAt(self.dir.join(clone))));
            let stood = clones.map(|(clone, at)| {
                let stands = CommitId::parse(&git(&at.0, &["rev-parse", "HEAD"])).unwrap();
                (clone, at, [self.commit(clone, "one"), stands])
            });
            for n in 0..2 {
                let plan = self.plan(|draft| {
                    for (clone, at, ends) in &stood {
                        draft.brings(
                            at.clone(),
                            self.head_of(at, clone),
                            ends[n].clone(),
                            WriteBit::Writable,
                            &[],
                        );
                    }
                });
                self.writer().write(&plan, &self.typed("other")).this?;
            }
            Ok(())
        }

        /// As [`goes_and_comes_in_the_clones`](Self::goes_and_comes_in_the_clones),
        /// beside the checkouts of the sample.
        #[cfg(unix)]
        pub(crate) fn has_a_checkout_for_a_while(&self) -> Outcome<()> {
            let at = ["while", "seat/while"]
                .map(|name| CheckoutAt(self.dir.join(native_relative(name))));
            let store = self.store("b");
            let make = self.plan(|draft| {
                for at in &at {
                    draft.makes_checkout(NewCheckout {
                        at: at.clone(),
                        on: On::None(store.clone(), self.commit("b", "one")),
                        bit: WriteBit::Writable,
                        submodules: false,
                    });
                }
            });
            self.writer().write(&make, &self.typed("other")).this?;
            let take = self.plan(|draft| {
                let now = self.writer().snapshot();
                for at in &at {
                    draft.takes_checkout_away(
                        now.checkout_that_goes(at, &store, &Default::default())
                            .unwrap(),
                    );
                }
            });
            self.writer().write(&take, &self.typed("other")).this?;
            Ok(())
        }

        /// As [`goes_and_comes_in_the_clones`](Self::goes_and_comes_in_the_clones),
        /// in the clone whose files change their write bits: two runs of them, which
        /// leave them as they found them.
        #[cfg(unix)]
        pub(crate) fn turns_write_bits(&self) -> Outcome<()> {
            let file = self.dir.join("c/f").metadata();
            let stands = match file.is_ok_and(|file| file.permissions().readonly()) {
                true => WriteBit::ReadOnly,
                false => WriteBit::Writable,
            };
            for side in [stands.other(), stands] {
                let at = CheckoutAt(self.dir.join("c"));
                let plan = self.plan(|draft| draft.has_files(at.clone(), self.store("c"), side));
                self.writer().write(&plan, &self.typed("other")).this?;
            }
            Ok(())
        }

        /// The files of clone "c" that aren't as writable as its `f`.
        #[cfg(unix)]
        pub(crate) fn with_another_bit_than_f(&self) -> Vec<TreePath> {
            let c = self.dir.join("c");
            let is_read_only = |file: PathBuf| file.metadata().unwrap().permissions().readonly();
            let of_f = is_read_only(c.join("f"));
            let listed = git(&c, &["ls-files", "-s"]);
            let mut paths: Vec<_> = listed.lines().map(listed_path).collect();
            paths.retain(|path| is_read_only(c.join(path.on_disk().unwrap())) != of_f);
            paths
        }

        /// What [`sample_of_stores`](Self::sample_of_stores) finds beside commits.
        #[cfg(unix)]
        pub(crate) fn make_ready_for_stores(&self) {
            let conflict = ["update-ref", "refs/jj/conflicts/goes", "refs/x/one"];
            git(&self.dir.join("a"), &conflict);
            let b = self.dir.join("b");
            for text in ["mended", "own"] {
                std::fs::write(b.join("own"), text).unwrap();
                let id = git(&b, &["hash-object", "-w", "own"]);
                git(&b, &["update-ref", &format!("refs/x/{text}"), &id]);
            }
        }

        /// Two checkouts of one store, with refs beside their branches, and one of
        /// another, which comes to stand in conflict and with a text of its own
        /// staged.
        #[cfg(unix)]
        pub(crate) fn sample_of_stores(&self, draft: &mut Draft<CommitId>) {
            self.sample(&[Kind::Checkout], draft);
            let text = |of: &str| {
                Some(Tracked {
                    mode: "100644".to_owned(),
                    id: git(&self.dir.join("b"), &["rev-parse", of]),
                })
            };
            let stages = ["one", "three", "two"].map(|of| text(&format!("refs/x/{of}:f")));
            let (index, own) = (None, TreePath::from("own"));
            let stands = crate::vcs::Stands {
                index,
                file: text("refs/x/own").map(crate::vcs::OnDisk::Recorded),
            };
            let otherwise = crate::plan::Otherwise {
                conflicts: [("f".into(), (stages, text("refs/x/two:f")))].into(),
                taken_up: [(own.clone(), stands)].into(),
                comes_to: [(own, crate::vcs::Stands::alike(text("refs/x/mended")))].into(),
                ..Default::default()
            };
            self.brings_clone(draft, "a", "two", crate::plan::Otherwise::default());
            self.brings_clone(draft, "b", "two", otherwise);
            for (name, to) in [("made", Some("three")), ("goes", None)] {
                let at = RefAt::Other {
                    store: self.store("a"),
                    spelled: format!("refs/jj/conflicts/{name}"),
                };
                draft.moves(at, to.map(|to| self.commit("a", to)));
            }
        }

        /// Have a person's work stand where `change` is of, if git lets them and
        /// they'd write there at all. A line has no third side.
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
                Change::Checkout(it) => {
                    std::fs::write(it.at.0.join("changes"), "a person's").unwrap();
                    true
                }
                Change::Part(it) => match &it.sides.at {
                    PartAt::Config(at) => {
                        let args = ["config", "--replace-all", &at.key, "a person's"];
                        let mut git = git_command_in_test();
                        let out = git.args(args).current_dir(&at.store.0).output();
                        out.unwrap().status.success()
                    }
                    PartAt::Excluded(_) => false,
                    PartAt::Region(_) => {
                        // An editor saves what it holds though the file is away.
                        let manifest = self.manifest();
                        let name = manifest.file_name().unwrap();
                        let asides = self.asides().into_iter();
                        let asides = asides.filter(|aside| aside.parent() == manifest.parent());
                        let taken = asides.map(|aside| aside.join("old").join(name));
                        let mut texts = std::iter::once(manifest.clone()).chain(taken);
                        let text = texts.find_map(|at| std::fs::read_to_string(at).ok());
                        let text = text.unwrap();
                        let is_uv = change.thing() == Thing::Region(self.region_at("uv"));
                        let theirs = match is_uv {
                            true => text.replace("[tool]\n", "[tool] # a person's\n"),
                            false => text.replace("  \"a\",\n", "  \"a person's\",\n"),
                        };
                        std::fs::write(self.manifest(), theirs).unwrap();
                        true
                    }
                },
                Change::Bits(it) => {
                    let saved = self.dir.join("saved");
                    std::fs::write(&saved, "a person's").unwrap();
                    std::fs::rename(saved, it.sides.at.0.join("f")).unwrap();
                    true
                }
                Change::Linked(OfLinked {
                    sides: Between { at, .. },
                    ..
                })
                | Change::Record(OfRecord { at, .. }) => {
                    std::fs::create_dir_all(&at.0).unwrap();
                    std::fs::write(at.0.join("theirs"), "a person's").unwrap();
                    true
                }
                Change::Clone(it) => {
                    let mut places = it.places();
                    let stands = places.find(|at| at.exists());
                    let at = stands.or(it.places().next()).unwrap();
                    if stands.is_some() {
                        std::fs::rename(at, self.dir.join("elsewhere")).unwrap();
                    }
                    std::fs::create_dir_all(at).unwrap();
                    std::fs::write(at.join("theirs"), "a person's").unwrap();
                    true
                }
            }
        }

        /// There only whole, and gone only where one restore point has what nothing else
        /// led to.
        fn side_of_record(&self, it: &OfRecord) -> Side {
            if let Ok(theirs) = std::fs::read_to_string(it.at.0.join("theirs")) {
                return Side::Neither(Some(theirs));
            }
            if it.store.0.join("worktrees").join(&it.id).is_dir() {
                let untouched = self.writer().untouched;
                let still = untouched.record_still_holds(&it.store, &it.id, &it.holds);
                return match matches!(still, Ok(crate::vcs::Still::AsItWas)) {
                    true => Side::From,
                    false => Side::Neither(None),
                };
            }
            let points = ["for-each-ref", "--format=%(refname)", "refs/rwv/backup"];
            let points = git(&it.store.0, &points);
            let has_it = |point: &str| {
                let listed = git(&it.store.0, &["rev-list", "--objects", point]);
                let mut names = listed.lines().filter_map(|line| line.split_once(' '));
                names.any(|(id, name)| {
                    let text = || git(&it.store.0, &["cat-file", "blob", id]);
                    name == "staged" && text() == format!("{} {}", Self::ONLY_THERE, it.id)
                })
            };
            match points.lines().filter(|at| has_it(at)).count() {
                1 => Side::To,
                _ => Side::Neither(None),
            }
        }

        /// By what git says of the checkout and of its store. Where somebody moved its
        /// branch to `moved` beneath it, its files stay as they were written.
        fn side_of_linked(&self, it: &OfLinked, moved: Option<&str>) -> Side {
            let at = &it.sides.at.0;
            if let Ok(theirs) = std::fs::read_to_string(at.join("theirs")) {
                return Side::Neither(Some(theirs));
            }
            let (there, gone) = match it.is_taken_away() {
                true => (Side::From, Side::To),
                false => (Side::To, Side::From),
            };
            if !at.exists() {
                return gone;
            }
            let says = |dir: &Path, args: &[&str]| {
                let mut git = git_command_in_test();
                // A look that writes the index would be a change.
                let git = git.arg("--no-optional-locks").args(args);
                let out = git.current_dir(dir).output();
                let out = out.unwrap();
                let said = String::from_utf8(out.stdout).unwrap().trim().to_owned();
                out.status.success().then_some(said)
            };
            let on = it.on();
            let branch = on.branch.as_ref().map(|branch| branch.as_str());
            let name = says(at, &["rev-parse", "--abbrev-ref", "HEAD"]);
            let is_on = name.as_deref() == Some(branch.unwrap_or("HEAD"));
            let written = on.commit.as_str();
            let head = says(at, &["rev-parse", "HEAD"]);
            let is_at = head.as_deref() == Some(moved.unwrap_or(written));
            let staged = says(at, &["diff-index", "--cached", "--name-only", written]);
            let beside = says(at, &["status", "--porcelain=v2", "--ignored"]);
            let is_only_staged =
                |line: &str| matches!(line.as_bytes(), [b'1' | b'2', b' ', _, b'.', ..]);
            let is_output = |line: &str| line == format!("! {}/", Self::OUTPUTS[0]);
            let is_clean = staged.as_deref() == Some("")
                && beside.is_some_and(|all| {
                    all.lines()
                        .all(|line| is_only_staged(line) || is_output(line))
                });
            let records = below(&it.store.0.join("worktrees"));
            let of_it = records.iter().filter(|file| {
                let of = std::fs::read_to_string(file).unwrap_or_default();
                let link = Path::new(of.trim()).to_path_buf();
                file.ends_with("gitdir") && link == resolved(at).join(".git")
            });
            let is_free = |file: &&PathBuf| !file.with_file_name("locked").exists();
            let is_kept = of_it.filter(is_free).count() > 0;
            match is_on && is_at && is_clean && is_kept {
                true => there,
                false => Side::Neither(None),
            }
        }

        /// Whether `file` says `text`, or leads nowhere in this weave: in a copy of
        /// one it may lead to the first.
        fn leads_by(&self, file: &Path, text: &str) -> bool {
            let stands = std::fs::read_to_string(file).unwrap();
            let dir = crate::path_spelling::resolve(&self.dir).unwrap();
            let of_this = [dir.to_str().unwrap(), ".."];
            stands == text || !of_this.iter().any(|dir| stands.contains(dir))
        }

        /// By what git says of the checkout that moves and of the one in it.
        fn side_of_walks(&self, it: &OfClone) -> Side {
            let [from, to] = [&it.sides.from, &it.sides.to].map(|at| at.clone().unwrap().0);
            let stands: Vec<_> = [&from, &to].into_iter().filter(|at| at.exists()).collect();
            let [at] = stands[..] else {
                return Side::Neither(None);
            };
            if let Ok(theirs) = std::fs::read_to_string(at.join("theirs")) {
                return Side::Neither(Some(theirs));
            }
            let is_whole = |of: &str| {
                let ready = git(&at.join(of), &["status", "--porcelain"]);
                ready == "A  ready" && at.join(of).join("ignored").is_file()
            };
            let links = self.links_of_walks(at);
            let is_led = links.iter().all(|(file, text)| self.leads_by(file, text));
            let records = below(&self.dir.join("keeps/.git/worktrees"));
            let is_free = !records.iter().any(|file| is_our_lock(file));
            match is_led && is_free && ["", "in/inner"].into_iter().all(is_whole) {
                true if *at == from => Side::From,
                true => Side::To,
                false => Side::Neither(None),
            }
        }

        /// By what stands in its places, and where each link leads that leads
        /// anywhere in this weave. Halfway it's neither, with nothing to name.
        fn side_of_clone(&self, it: &OfClone) -> Side {
            let mut theirs = it
                .places()
                .map(|at| std::fs::read_to_string(at.join("theirs")));
            if let Some(Ok(theirs)) = theirs.find(Result::is_ok) {
                return Side::Neither(Some(theirs));
            }
            let from = it.sides.from.as_ref().map(|at| at.0.clone());
            let from = from.or(it.waits.clone()).unwrap();
            let to = it.sides.to.as_ref().map(|at| at.0.clone());
            let lies = |at: &Path| match it.is {
                Is::AtRoot(_) => at.is_file() || at.join("in/deep/out").is_file(),
                Is::Clone | Is::CheckoutOf(_) => {
                    at.join(".git/HEAD").exists() && at.join("ignored").is_file()
                }
            };
            let is_free = |at: &Path| {
                let records = below(&at.join(".git/worktrees"));
                !records.iter().any(|file| is_our_lock(file))
            };
            let is_led = |at: &Path| {
                it.linked.is_empty()
                    || self
                        .links(at)
                        .iter()
                        .all(|(file, text)| self.leads_by(file, text))
                        && is_free(at)
            };
            match to {
                _ if lies(&from) && to.as_ref().is_none_or(|to| !to.exists()) => {
                    match is_led(&from) {
                        true => Side::From,
                        false => Side::Neither(None),
                    }
                }
                Some(to) if lies(&to) && !from.exists() && is_led(&to) => Side::To,
                None if !from.exists() => Side::To,
                // An undo has nowhere to put back one that was made.
                Some(to) if it.waits.is_some() && !to.exists() && !from.exists() => Side::From,
                _ => Side::Neither(None),
            }
        }

        /// Where the one at `theirs` stands, which somebody changed, and where each
        /// other does. A checkout is beside the branch that they moved beneath it.
        pub(crate) fn sides_beside(&self, changes: &[Change], theirs: usize) -> (Side, Vec<Side>) {
            let mut sides = self.sides_of(changes);
            if let (Change::Ref(of), Side::Neither(moved)) = (&changes[theirs], &sides[theirs]) {
                let moved = moved.clone();
                for (change, side) in changes.iter().zip(&mut sides) {
                    let Change::Linked(it) = change else { continue };
                    if it.branch().map(RefAt::Branch).as_ref() == Some(&of.at) {
                        *side = self.side_of_linked(it, moved.as_deref());
                    }
                }
            }
            (sides.remove(theirs), sides)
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
                    Change::Clone(it) if it.is.store().is_some() => return self.side_of_walks(it),
                    Change::Clone(it) => return self.side_of_clone(it),
                    Change::Linked(it) => return self.side_of_linked(it, None),
                    Change::Record(it) => return self.side_of_record(it),
                    Change::Bits(it) => {
                        let name = if it.sides.at == self.member() {
                            "stays"
                        } else {
                            "f"
                        };
                        let file = it.sides.at.0.join(name);
                        let text = std::fs::read_to_string(&file).ok();
                        if text.as_ref().is_none_or(|text| text == "a person's") {
                            return Side::Neither(text);
                        }
                        let is_read_only = file.metadata().unwrap().permissions().readonly();
                        let is_to = is_read_only == (it.sides.to == WriteBit::ReadOnly);
                        return if is_to { Side::To } else { Side::From };
                    }
                    Change::Ref(it) => {
                        let name = format!("{} ", name_of(&it.at));
                        let lines = stand[it.at.store()].lines();
                        let now = lines.filter_map(|line| line.strip_prefix(&name)).next();
                        let id = |of: &Option<CommitId>| of.as_ref().map(ToString::to_string);
                        (now.map(str::to_owned), id(&it.from), id(&it.to))
                    }
                    Change::File(it) => {
                        let at = it.sides.at.path();
                        let now = match std::fs::read_link(&at) {
                            Ok(to) => Some(Content::Link(to)),
                            Err(_) => std::fs::read(&at)
                                .ok()
                                .map(|text| Content::Text(Bytes(text))),
                        };
                        return match (now == it.sides.from, now == it.sides.to) {
                            (true, _) => Side::From,
                            (_, true) => Side::To,
                            _ => Side::Neither(now.map(|now| format!("{now:?}"))),
                        };
                    }
                    Change::Checkout(it) => return self.checkout_stands(it),
                    Change::Part(it) => {
                        let now = match &it.sides.at {
                            PartAt::Region(_) => {
                                let Ok(text) = std::fs::read_to_string(self.manifest()) else {
                                    return Side::Neither(None);
                                };
                                let said = |one: &Bytes| String::from_utf8(one.0.clone()).unwrap();
                                let of = |side: &[Bytes]| side.iter().map(said).collect::<Vec<_>>();
                                let (from, to) = (of(&it.sides.from), of(&it.sides.to));
                                let is_at = |side: &[String]| {
                                    side.iter().all(|stretch| text.contains(stretch))
                                };
                                // A side that is part of the other stands with it.
                                let longer = |a: &[String], b: &[String]| {
                                    a.concat().len() > b.concat().len()
                                };
                                match (is_at(&from), is_at(&to)) {
                                    (true, true) if longer(&from, &to) => from,
                                    (_, true) => to,
                                    (true, false) => from,
                                    _ => return Side::Neither(Some(text)),
                                }
                            }
                            PartAt::Config(at) => values_in(&at.store.0, &at.key),
                            PartAt::Excluded(at) => {
                                let text = std::fs::read_to_string(it.sides.at.file());
                                let text = text.unwrap_or_default();
                                let lines = text.lines().filter(|line| *line == at.line);
                                lines.map(str::to_owned).collect()
                            }
                        };
                        let said = |of: &Vec<Bytes>| {
                            let text = |one: &Bytes| String::from_utf8(one.0.clone()).unwrap();
                            Some(format!("{:?}", of.iter().map(text).collect::<Vec<_>>()))
                        };
                        let now = Some(format!("{now:?}"));
                        (now, said(&it.sides.from), said(&it.sides.to))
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
                remotes: remote_writes(),
                sends_at_once: 1,
                files: checkouts(),
                config: config_file(),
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
                kept_in: Some(self.store("a")),
                takes_back: None,
                goes_on_from: None,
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
            let planner = |now: &Snapshot<'_>, mut draft: Draft<CommitId>| {
                for clone in [
                    "moves",
                    "new/owner/moves",
                    "brought/new",
                    "made",
                    "goes",
                    "keeps",
                    "c",
                    "seat-of-its-own/github/two/own",
                ] {
                    if self.store(clone).0.exists() {
                        now.tip(&self.branch(clone, "next"))?;
                    }
                }
                for clone in ["a", "b"] {
                    let one = self.commit(clone, "one");
                    let stands = self.stands(clone, "refs/heads/next");
                    let to = match stands.as_deref() == Some(one.as_str()) {
                        true => self.commit(clone, "two"),
                        false => one,
                    };
                    draft.moves(self.branch(clone, "next"), Some(to));
                    let has = self.values(clone, "rwv.next").concat() + "+";
                    draft.sets(self.key(clone, "next"), vec![Bytes(has.into_bytes())]);
                    let excluded = std::fs::read_to_string(self.excluded(clone));
                    let stands = excluded.is_ok_and(|text| text.contains("next/"));
                    draft.excludes(self.line(clone, "next/"), !stands);
                }
                let turns = [Bytes(b"next = 0\n".to_vec()), Bytes(b"next = 1\n".to_vec())];
                let [zero, one] = turns;
                let text = std::fs::read_to_string(self.manifest()).unwrap_or_default();
                match (text.contains("next = 0\n"), text.contains("next = 1\n")) {
                    (true, _) => draft.region(self.region_at("next"), vec![(zero, one)]),
                    (_, true) => draft.region(self.region_at("next"), vec![(one, zero)]),
                    _ => {}
                }
                let own = StateFile::OwnedDigests.in_dir(&self.seat());
                let own = FileAt::Own(own.only_rwv_writes().unwrap());
                for at in [self.file("next"), own] {
                    let stands = std::fs::read(at.path()).unwrap_or_default();
                    let next = Bytes([&stands[..], b"+"].concat());
                    draft.writes(at, Some(Content::Text(next)));
                }
                let member = git(&self.member().0, &["rev-parse", "HEAD"]);
                for of in ["before", "after"] {
                    let ends = [of.to_owned(), format!("next-{of}")];
                    let [stands, next] = ends.map(|name| self.commit("a", &name));
                    let to = match member {
                        _ if member == stands.as_str() => next,
                        _ if member == next.as_str() => stands,
                        _ => continue,
                    };
                    let head = self.head_of(&self.member(), "a");
                    draft.brings(self.member(), head, to, WriteBit::Writable, &[]);
                }
                Ok(Planned::Plan(draft))
            };
            let went = writer.write_planned(&planner, &self.typed("next"));
            Went {
                before: went.before,
                left: went.left,
                goes_on: went.goes_on,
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
            self.cut_short_before(plan, "move the refs", store);
        }

        /// The same up to where it would do `what` for the `nth` time.
        #[cfg(unix)]
        pub(crate) fn cut_short_before(&self, plan: &Plan, what: &'static str, nth: usize) {
            struct Until(std::cell::Cell<usize>, &'static str);
            impl crate::writer::effects::SeesEach for Until {
                fn before(&self, _: usize, what: &str, _: &[u32]) {
                    let does = usize::from(what == self.1);
                    self.0.set(self.0.get() - does);
                    if self.0.get() == 0 {
                        std::panic::resume_unwind(Box::new("cut short"));
                    }
                }
                fn after(&self, _: usize) {}
            }
            let until = Until(std::cell::Cell::new(nth), what);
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
            let record = self.store("a").0.join("worktrees/member");
            let mut folders = vec![
                self.dir.join("notes"),
                self.seat(),
                self.member().0,
                record,
                self.dir.clone(),
                self.dir.join("projects"),
            ];
            for clone in ["a", "b"] {
                let store = self.store(clone).0;
                folders.extend([self.dir.join(clone), store.join("info"), store]);
            }
            let all = folders.iter().flat_map(std::fs::read_dir).flatten();
            let mut all: Vec<_> = all.map(|entry| entry.unwrap().path()).collect();
            all.retain(|at| {
                let name = at.file_name().unwrap().to_string_lossy();
                name.starts_with(".rwv-") && name != entry::DIR && at.is_dir()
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
                file.extension().is_some_and(|e| e == "lock") && !is_ours(file)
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
                name == CLAIM
                    || crate::writer::lays::laid_by(file).is_some()
                    || name.contains(".tmp.")
                    || name.ends_with(".running")
                    || is_our_lock(file)
                    || is_ours(file)
            });
            files.extend(self.entry_files());
            files.extend(self.asides());
            files
        }
    }

    fn resolved(at: &Path) -> PathBuf {
        crate::path_spelling::resolve(at).unwrap()
    }

    /// Whether it's the writer's word to git to keep a record, and not a person's.
    pub(crate) fn is_our_lock(file: &Path) -> bool {
        let says = |text: Vec<u8>| text.starts_with(b"rwv is ");
        file.ends_with("locked") && std::fs::read(file).is_ok_and(says)
    }

    fn is_ours(lock: &Path) -> bool {
        lock.extension().is_some_and(|e| e == "lock")
            && std::fs::read(lock).is_ok_and(|text| text.starts_with(b"rwv "))
    }

    /// Every value git itself finds.
    fn values_in(store: &Path, key: &str) -> Vec<String> {
        let args = ["config", "--local", "--get-all", key];
        let mut git = git_command_in_test();
        let out = git.args(args).current_dir(store).output().unwrap();
        let said = String::from_utf8(out.stdout).unwrap();
        said.lines().map(str::to_owned).collect()
    }

    fn name_of(at: &RefAt) -> String {
        match at {
            RefAt::Branch(at) => format!("refs/heads/{}", at.branch),
            RefAt::RemoteCopy(at) => format!("refs/remotes/{}/{}", at.remote.name(), at.branch),
            RefAt::Other { spelled, .. } => spelled.clone(),
            RefAt::RestorePoint { name, .. } => format!("refs/rwv/backup/{name}"),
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

    /// A person can bring it to where neither the run nor nobody does.
    pub(crate) fn has_a_third_side(change: &Change) -> bool {
        match change {
            Change::File(it) => !matches!(it.sides.at, FileAt::Own(_)),
            _ => Kind::of(change) != Kind::Excluded,
        }
    }

    /// The place in the sample of one change of each kind.
    pub(crate) fn one_of_each_kind(changes: &[Change]) -> Vec<usize> {
        let is_of =
            |kind| move |change: &Change| Kind::of(change) == kind && has_a_third_side(change);
        let first = |kind: &Kind| changes.iter().position(is_of(*kind));
        Kind::ALL.iter().filter_map(first).collect()
    }

    /// All but the clones that were taken away and what is kept nowhere, the text of a
    /// file or the password of an address, which have no way back.
    pub(crate) fn that_go_back(changes: &[Change]) -> Vec<Change> {
        let is_for_good = |change: &Change| match change {
            Change::Clone(it) => it.is_taken_away(),
            Change::File(it) => it.sides.from.as_ref().is_some_and(Content::is_by_digest),
            Change::Record(_) => true,
            Change::Part(it) => {
                let mut texts = it.sides.from.iter().chain(&it.sides.to);
                texts.any(|text| {
                    let text = String::from_utf8_lossy(&text.0);
                    crate::address::hidden(&text) != text
                })
            }
            _ => false,
        };
        let back = changes.iter().filter(|change| !is_for_good(change));
        back.cloned().collect()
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

    /// Every file below `dir`, but for the empty one that a checkout is held by, which
    /// stays wherever it was once made.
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
        found.retain(|file| !file.ends_with(crate::git::HOLD_FILE));
        found.sort();
        found
    }

    /// Two names of one file are two of one in the copy too.
    pub(crate) fn copy(from: &Path, to: &Path) {
        copy_beside(from, to, &mut std::collections::BTreeMap::new());
    }

    fn copy_beside(
        from: &Path,
        to: &Path,
        copied: &mut std::collections::BTreeMap<crate::liveness::Identity, PathBuf>,
    ) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let (from, to) = (entry.path(), to.join(entry.file_name()));
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                copy_beside(&from, &to, copied);
                continue;
            }
            #[cfg(unix)]
            if kind.is_symlink() {
                std::os::unix::fs::symlink(std::fs::read_link(from).unwrap(), to).unwrap();
                continue;
            }
            let file = crate::liveness::identity_at(&from).unwrap();
            match file.and_then(|file| copied.insert(file, to.clone())) {
                Some(first) => std::fs::hard_link(first, to).unwrap(),
                None => drop(std::fs::copy(from, to).unwrap()),
            }
        }
    }
}
