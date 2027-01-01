//! A name that changes by two moves has nothing under it between them. A kill there
//! leaves it so, and a person who sees their file gone puts something there.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::writer::stopped::tests::git_ends;

    const THEIRS: &str = "theirs, from before\n";

    /// A name by the code that moves what stands there.
    #[derive(Debug, Clone, Copy)]
    pub(in super::super) enum Of {
        Region,
        Excluded,
        /// Any new file is as it was before this one.
        LineThatComes,
        FileGitHasNot,
        EditedInCheckout,
        IgnoredInCheckout,
    }

    /// Where the kill comes, and where the next command leads.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Gap {
        On,
        OnThenCalledOff,
        /// The run was called off once the new text stood.
        Back,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Puts {
        Restored,
        ByAnEditor,
        /// The very text that the run was to put there.
        Built,
        Folder,
    }

    impl Of {
        pub(in super::super) const ALL: [Self; 6] = [
            Self::Region,
            Self::Excluded,
            Self::LineThatComes,
            Self::FileGitHasNot,
            Self::EditedInCheckout,
            Self::IgnoredInCheckout,
        ];

        fn make(self, template: &Weave) {
            let add = |at: PathBuf| {
                let text = std::fs::read_to_string(&at).unwrap();
                std::fs::write(at, format!("{text}\n# {THEIRS}")).unwrap();
            };
            match self {
                Self::Region => {
                    template.has_git_track_the_notes();
                    add(template.manifest());
                }
                Self::Excluded | Self::LineThatComes => add(template.excluded("b")),
                Self::FileGitHasNot => kept_out::tests::make(template),
                Self::EditedInCheckout => drop(beside::tests::make(template)),
                Self::IgnoredInCheckout => {
                    let b = restored::tests::make(template, "edits");
                    std::fs::write(template.excluded("b"), "comes\n").unwrap();
                    std::fs::write(b.join("comes"), THEIRS).unwrap();
                }
            }
        }

        fn plan(self) -> String {
            match self {
                Self::Region => name_of(&[Kind::Ref, Kind::Region]),
                Self::Excluded => name_of(&[Kind::Ref, Kind::Excluded]),
                Self::LineThatComes => LINE_COMES.to_owned(),
                Self::FileGitHasNot => KEPT_OUT.to_owned(),
                Self::EditedInCheckout => BESIDE.to_owned(),
                Self::IgnoredInCheckout => format!("{RESTORED}named"),
            }
        }

        fn at(self, weave: &Weave) -> PathBuf {
            match self {
                Self::Region => weave.manifest(),
                Self::Excluded | Self::LineThatComes => weave.excluded("b"),
                Self::FileGitHasNot => weave.note("replaced.env"),
                Self::EditedInCheckout => weave.dir.join("b/edited"),
                Self::IgnoredInCheckout => weave.dir.join("b/comes"),
            }
        }

        /// What lies aside for it in the folder `of`, which an entry is open for.
        fn lies(self, weave: &Weave, of: &str, end: &str) -> Option<PathBuf> {
            let at = self.at(weave);
            let (folder, name) = (at.parent()?, at.file_name()?.to_str()?);
            let mut asides = weave.asides();
            asides.retain(|aside| aside.parent() == Some(folder));
            let mut lie = asides
                .iter()
                .map(|aside| aside.join(of).join(format!("{name}{end}")));
            lie.find(|lies| lies.is_file() && !weave.entry_files().is_empty())
        }

        fn taken(self, weave: &Weave) -> Option<PathBuf> {
            if self.at(weave).symlink_metadata().is_ok() {
                return None;
            }
            self.lies(weave, "new", "")?;
            let taken = self.lies(weave, "was", ".back");
            taken.or_else(|| self.lies(weave, "old", ""))
        }

        fn is_put(self, weave: &Weave) -> bool {
            let (old, new) = (self.lies(weave, "old", ""), self.lies(weave, "new", ""));
            self.at(weave).is_file() && old.is_some() && new.is_none()
        }
    }

    impl Puts {
        const ALL: [Self; 4] = [Self::Restored, Self::ByAnEditor, Self::Built, Self::Folder];

        fn put(self, of: Of, weave: &Weave, older: &[u8]) {
            let at = of.at(weave);
            let (folder, name) = (at.parent().unwrap(), at.file_name().unwrap());
            let name = name.to_str().unwrap();
            match self {
                // Where a lock of the run's stops git, they have it print the text.
                Self::Restored if git_ends(folder, &["restore", "--", name]) => {}
                Self::Restored => {
                    let committed = format!("HEAD:./{name}");
                    let text = match git_ends(folder, &["cat-file", "-e", &committed]) {
                        true => git(folder, &["cat-file", "blob", &committed]).into_bytes(),
                        false => older.to_vec(),
                    };
                    std::fs::write(&at, text).unwrap();
                }
                Self::ByAnEditor => {
                    let new = folder.join("an-editor-saves");
                    std::fs::write(&new, "typed anew\n").unwrap();
                    std::fs::rename(new, &at).unwrap();
                }
                Self::Built => {
                    let new = of.lies(weave, "new", "").unwrap();
                    std::fs::write(&at, std::fs::read(new).unwrap()).unwrap();
                }
                Self::Folder => {
                    std::fs::create_dir(&at).unwrap();
                    std::fs::write(at.join("in-it"), "in a folder\n").unwrap();
                }
            }
        }
    }

    /// Each text that a run took from a name and has put nothing for, and the name. An
    /// empty one says that nothing stood there.
    fn taken(weave: &Weave) -> Vec<(PathBuf, Vec<u8>)> {
        let of_it = |file: PathBuf| {
            let is_aside = |at: &&Path| {
                let name = at.file_name().unwrap_or_default().to_string_lossy();
                name.starts_with(".rwv-")
            };
            let aside = file.ancestors().skip(1).find(is_aside)?;
            let lies = |of: &str, name: &Path| aside.join(of).join(name);
            let is_back = file.extension().is_some_and(|end| end == "back");
            let name = match is_back {
                true => file
                    .strip_prefix(aside.join("was"))
                    .ok()?
                    .with_extension(""),
                false => file.strip_prefix(aside.join("old")).ok()?.to_path_buf(),
            };
            let text = std::fs::read(&file).ok()?;
            // The way back lays its text while that of the way there still lies in `old/`.
            let made_from = std::fs::read(lies("was", &name)).ok();
            let went_on = !is_back && made_from.is_some_and(|made_from| made_from != text);
            // Git's own are copied, and never away from their names.
            let is_gits = ["config", "index"].iter().any(|own| name == Path::new(own));
            let waits = lies("new", &name).symlink_metadata().is_ok();
            let at = aside.parent()?.join(name);
            let is_one = waits && !went_on && !is_gits && !text.is_empty();
            is_one.then_some((at, text))
        };
        below(&weave.dir).into_iter().filter_map(of_it).collect()
    }

    /// Those whose name a person has filled since.
    pub(in super::super) fn taken_where_something_stands(weave: &Weave) -> Vec<(PathBuf, Vec<u8>)> {
        let mut taken = taken(weave);
        taken.retain(|(at, _)| at.symlink_metadata().is_ok());
        taken
    }

    /// At `name` or aside from there, in an entry that a store keeps, or in an object
    /// that a ref leads to. Another file may have the same text and is no copy of it.
    pub(in super::super) fn is_kept(weave: &Weave, name: &Path, text: &[u8]) -> bool {
        let asides = weave.asides().into_iter();
        let aside = asides.filter_map(|aside| {
            let name = name.strip_prefix(aside.parent()?).ok()?;
            Some(aside.join("old").join(name))
        });
        let mut places = aside.chain([name.to_path_buf()]);
        if places.any(|at| std::fs::read(at).is_ok_and(|it| it == text)) {
            return true;
        }
        let clones = ["a", "b"].map(|clone| weave.store(clone));
        let writer = weave.writer();
        let ended = clones.iter().flat_map(|store| writer.ended(store).unwrap());
        let mut changes = ended.flatten().flat_map(|entry| entry.changes);
        let has_it = |change: Change| {
            let was = crate::plan::Content::Text(crate::plan::Bytes(text.to_vec()));
            let Change::File(it) = change else {
                return false;
            };
            // Its digest alone brings nothing back.
            it.sides
                .from
                .is_some_and(|from| !from.is_by_digest() && from == was)
        };
        changes.any(has_it) || clones.iter().any(|store| is_led_to(&store.0, text))
    }

    fn is_led_to(store: &Path, text: &[u8]) -> bool {
        let file = tempfile::NamedTempFile::new_in(store).unwrap();
        std::fs::write(file.path(), text).unwrap();
        let id = git(
            store,
            &["hash-object", "--no-filters", file.path().to_str().unwrap()],
        );
        let all = git(store, &["rev-list", "--objects", "--all"]);
        all.lines().any(|line| line.starts_with(&id))
    }

    fn call_off(weave: &Weave) {
        let file = weave.entry_files().remove(0);
        let text = std::fs::read(&file).unwrap();
        let mut entry: serde_json::Value = serde_json::from_slice(&text).unwrap();
        entry["called_off"] = true.into();
        std::fs::write(file, entry.to_string()).unwrap();
    }

    fn all_at(at: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let files = match at.is_dir() {
            true => below(at),
            false => vec![at.to_path_buf()],
        };
        let read = |file: PathBuf| (file.clone(), std::fs::read(file).unwrap_or_default());
        files.into_iter().map(read).collect()
    }

    /// The effects that leave the name empty, by which any number of cases is made.
    struct Cut<'t> {
        template: &'t Weave,
        of: Of,
        gap: Gap,
        first: usize,
        second: Option<usize>,
    }

    impl<'t> Cut<'t> {
        fn find(template: &'t Weave, of: Of, gap: Gap) -> Self {
            let plan = of.plan();
            let is_it = |case: &Case| match gap {
                Gap::On | Gap::OnThenCalledOff => of.taken(&case.weave).is_some(),
                Gap::Back => of.is_put(&case.weave),
            };
            let (first, (_dir, case)) = first_killed_where(template, &plan, Dies::Rwv, is_it);
            let mut cut = Self {
                template,
                of,
                gap,
                first,
                second: None,
            };
            if gap == Gap::Back {
                call_off(&case.weave);
                let is_it = || of.taken(&case.weave).is_some();
                let next = |watch: &dyn Watch| drop(case.weave.next(&case.weave.watched(watch)));
                let from = first_where(is_it, next).unwrap_or(1);
                cut.second = (from..).find(|second| {
                    let (_dir, case) = cut.killed_twice(*second);
                    of.taken(&case.weave).is_some()
                });
            }
            cut
        }

        fn killed_twice(&self, second: usize) -> (tempfile::TempDir, Case) {
            let (dir, case) = killed_at(self.template, &self.of.plan(), Dies::Rwv, self.first);
            call_off(&case.weave);
            assert!(case.killed(Deed::Next, second), "{:?}", self.of);
            case.wait_for_git();
            (dir, case)
        }

        /// With the older text that lies aside.
        fn case(&self) -> (tempfile::TempDir, Case, Vec<u8>) {
            let (dir, case) = match self.second {
                Some(second) => self.killed_twice(second),
                None => killed_at(self.template, &self.of.plan(), Dies::Rwv, self.first),
            };
            if self.gap == Gap::OnThenCalledOff {
                call_off(&case.weave);
            }
            let taken = self.of.taken(&case.weave).unwrap();
            let older = std::fs::read(taken).unwrap();
            (dir, case, older)
        }
    }

    /// By a command that changes nothing itself.
    fn end_all(weave: &Weave) -> Vec<Ended> {
        let store = |clone: &str| crate::path_spelling::resolve(&weave.store(clone).0).unwrap();
        let needs = crate::writer::entry::Needs {
            weave: true,
            stores: ["a", "b"].map(store).into(),
        };
        weave.writer().end_open_in(&needs).unwrap()
    }

    fn types(line: &str) -> std::process::Output {
        let mut shell = crate::test_env::command("sh");
        shell.args(["-c", line]).output().unwrap()
    }

    /// Whether the person reads where it lies, and what they are told to type shows
    /// both.
    fn is_named(ended: &Ended, lies: &Path, at: &Path) -> bool {
        let named = lies.display().to_string();
        let left = crate::open_entries::left_by(ended).into_iter();
        let mut left = left.filter(|it| it.at.as_deref() == Some(at) && it.why.contains(&named));
        let Some(of_it) = left.next() else {
            return false;
        };
        let compares = "To compare the two: ";
        let line = of_it.why.lines().find_map(|it| it.strip_prefix(compares));
        let shows_both = |line| {
            let shown = types(line);
            shown.status.code() == Some(1) && !shown.stdout.is_empty()
        };
        at.is_dir() || line.is_some_and(shows_both)
    }

    /// Each case in which one is, or is not named.
    pub(in super::super) fn texts_lost(of: Of) -> Vec<String> {
        let lost = RefCell::new(Vec::new());
        in_files(|template| {
            of.make(template);
            for gap in [Gap::On, Gap::OnThenCalledOff, Gap::Back] {
                let cut = Cut::find(template, of, gap);
                for puts in Puts::ALL {
                    let says = format!("{of:?}, {gap:?}, {puts:?}");
                    let (_dir, case, older) = cut.case();
                    let (weave, at) = (&case.weave, of.at(&case.weave));
                    puts.put(of, weave, &older);
                    let put = all_at(&at);

                    let all_ended = end_all(weave);

                    let is_untouched = all_at(&at) == put;
                    let has_it = |lies: &Path| std::fs::read(lies).is_ok_and(|it| it == older);
                    let ended = all_ended.iter();
                    let mut aside =
                        ended.flat_map(|it| it.still_aside.iter().map(move |at| (it, at)));
                    let aside = aside.find(|(_, lies)| has_it(lies));
                    let stands_there = has_it(&at);
                    let is_told = aside.is_some_and(|(ended, lies)| is_named(ended, lies, &at));
                    let again = weave.next(&weave.writer());
                    let can_read = again.this.is_ok() || puts == Puts::Folder;
                    assert!(can_read, "{says}: {again:?}");
                    let is_kept = match aside {
                        Some((_, lies)) => has_it(lies) && is_told,
                        None => stands_there,
                    };
                    if !is_kept || !is_untouched {
                        lost.borrow_mut().push(says);
                    }
                }
            }
        });
        lost.into_inner()
    }

    /// Where it can go neither on nor back.
    pub(in super::super) fn says_where_it_lies_while_the_entry_stands(of: Of) {
        in_files(|template| {
            of.make(template);
            let (_dir, case, _) = Cut::find(template, of, Gap::On).case();
            let weave = &case.weave;
            let lies = of.taken(weave).unwrap();
            std::fs::write(weave.store("b").0.join("refs/heads/back"), "nonsense").unwrap();
            for puts in [None, Some(Puts::ByAnEditor)] {
                if let Some(puts) = puts {
                    puts.put(of, weave, &[]);
                }
                let why = weave.next(&weave.writer()).this.unwrap_err();
                assert!(matches!(why, NotWritten::Stuck { .. }), "{of:?}: {why}");
                let says = format!("what stood there lies at {}", lies.display());
                assert!(why.to_string().contains(&says), "{of:?}, {puts:?}: {why}");
                assert!(lies.exists(), "{of:?}, {puts:?}");
            }
        });
    }

    /// The command that finds it so is killed too.
    fn no_kill_after_it_loses_one(of: Of) {
        in_files(|template| {
            of.make(template);
            for gap in [Gap::On, Gap::Back] {
                let cut = Cut::find(template, of, gap);
                let stopped = until_through(|n| {
                    let says = format!("{of:?}, {gap:?}, effect {n}");
                    let (_dir, case, older) = cut.case();
                    let (weave, at) = (&case.weave, of.at(&case.weave));
                    Puts::ByAnEditor.put(of, weave, &older);
                    let killed = case.killed(Deed::Next, n);
                    case.wait_for_git();
                    let went = weave.next(&weave.writer());
                    assert!(went.this.is_ok(), "{says}: {went:?}");
                    // That command has a part of its own in the same file.
                    let now = std::fs::read_to_string(&at).unwrap();
                    assert!(now.contains("typed anew\n"), "{says}: {now}");
                    let mut all = below(&weave.dir).into_iter();
                    let is_there = all.any(|it| std::fs::read(it).is_ok_and(|it| it == older));
                    assert!(is_there, "{says}: lost");
                    killed
                });
                assert!(stopped > 5, "{of:?}, {gap:?}: {stopped} effects");
            }
        });
    }

    /// A line more is no other side of a part, and another text of a file. Answers how
    /// many names were filled.
    fn fills_every_gap(template: &Weave, plan: &str, deed: Deed) -> usize {
        let filled = AtomicUsize::new(0);
        until_through(|n| {
            let dir = crate::tempdir().unwrap();
            let case = Case::of(template, dir.path(), plan, Dies::Rwv);
            if deed == Deed::Undo {
                assert!(!case.killed(Deed::Write, usize::MAX));
            }
            if !case.killed(deed, n) {
                return false;
            }
            case.wait_for_git();
            let mut taken = taken(&case.weave);
            taken.retain(|(at, _)| at.symlink_metadata().is_err());
            if case.weave.entry_files().is_empty() || taken.is_empty() {
                return true;
            }
            for (at, text) in &taken {
                let text = [&text[..], b"\n# put back\n"].concat();
                std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                std::fs::write(at, text).unwrap();
                filled.fetch_add(1, Ordering::SeqCst);
            }
            let says = format!("{plan}, {deed:?}, effect {n}");
            case.the_next_command_ends_it(&says);
            for (at, _) in taken {
                let now = std::fs::read(&at).unwrap_or_default();
                let now = String::from_utf8_lossy(&now);
                assert!(now.contains("# put back"), "{says}: {at:?}: {now}");
            }
            true
        });
        filled.into_inner()
    }

    #[test]
    fn every_name_a_kill_leaves_empty_can_be_filled_whatever_kinds_there_are() {
        in_files(|template| {
            for deed in [Deed::Write, Deed::Undo] {
                let filled = fills_every_gap(template, &all(), deed);
                assert!(filled > 3, "{deed:?}: {filled}");
            }
        });
    }

    #[test]
    fn every_name_of_a_file_git_has_not_can_be_filled_where_a_kill_leaves_it_empty() {
        in_files(|template| {
            kept_out::tests::make(template);
            let filled = fills_every_gap(template, KEPT_OUT, Deed::Write);
            assert!(filled > 1, "{filled}");
        });
    }

    #[test]
    fn the_rest_of_a_file_a_line_comes_to_outlives_a_kill_of_the_next_command_too() {
        no_kill_after_it_loses_one(Of::LineThatComes);
    }

    #[test]
    fn a_file_git_has_not_outlives_a_kill_of_the_next_command_too() {
        no_kill_after_it_loses_one(Of::FileGitHasNot);
    }

    #[test]
    fn an_ignored_file_of_a_checkout_outlives_a_kill_of_the_next_command_too() {
        no_kill_after_it_loses_one(Of::IgnoredInCheckout);
    }
}
