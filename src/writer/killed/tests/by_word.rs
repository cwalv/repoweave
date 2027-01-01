//! An entry that a person ends by their word, and that end killed on its way.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::whose::change::RefAt;
    use crate::writer::entry::{DIR as ENTRIES, VERSION};
    use crate::writer::{ByWord, Kept, Piece, Stays};
    use std::collections::BTreeSet;

    type Entry = serde_json::Value;

    /// One store's refs moved and the other's not, and then a person at both: a run
    /// of every kind of change that can go neither on nor back.
    fn stuck(template: &Weave) -> (tempfile::TempDir, Case) {
        let (dir, case) = killed_where(template, &all(), Dies::Rwv, halfway);
        let weave = &case.weave;
        git(
            &weave.dir.join("a"),
            &["update-ref", "refs/heads/moves", "refs/x/three"],
        );
        git(
            &weave.dir.join("b"),
            &["update-ref", "refs/heads/back", "refs/x/apart"],
        );
        (dir, case)
    }

    fn id_of(weave: &Weave) -> String {
        let files = weave.entry_files();
        assert_eq!(files.len(), 1);
        files[0].file_stem().unwrap().to_str().unwrap().to_owned()
    }

    fn rewritten(weave: &Weave, change: impl FnOnce(&mut Entry)) {
        let file = &weave.entry_files()[0];
        let mut entry = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        change(&mut entry);
        std::fs::write(file, entry.to_string()).unwrap();
    }

    fn of_another_version(weave: &Weave) {
        rewritten(weave, |entry| {
            entry["head"]["version"] = (VERSION + 1).into()
        });
    }

    fn cut_off(weave: &Weave) {
        let file = &weave.entry_files()[0];
        let text = std::fs::read(file).unwrap();
        std::fs::write(file, &text[..text.len() / 2]).unwrap();
    }

    /// Every ref of a person's and every note, wherever they stand.
    fn all_that_stands(weave: &Weave) -> Vec<String> {
        let mut stands = Vec::new();
        for clone in ["a", "b", "c"] {
            let listed = ["for-each-ref", "--format=%(refname) %(objectname)"];
            let listed = git(&weave.dir.join(clone), &listed);
            let theirs = listed.lines().filter(|line| !line.starts_with("refs/rwv/"));
            stands.extend(theirs.map(|line| format!("{clone} {line}")));
        }
        for note in ["changes", "made", "goes"] {
            let text = std::fs::read_to_string(weave.note(note)).ok();
            stands.push(format!("{note} {text:?}"));
        }
        for path in ["changes", "made/deep/it", "goes/deep/it"] {
            let text = std::fs::read_to_string(weave.member().0.join(path)).ok();
            stands.push(format!("the member's {path} {text:?}"));
        }
        stands
    }

    fn kept_texts(weave: &Weave) -> Vec<String> {
        let store = weave.store("a");
        crate::git::ref_writes().held_texts(&store).unwrap()
    }

    fn stays(ended: ByWord) -> Stays {
        match ended {
            ByWord::Stays(stays) => stays,
            ByWord::Whole(ended) => panic!("{ended:?}"),
        }
    }

    #[test]
    fn an_entry_that_can_go_neither_way_ends_by_word_with_all_of_it_named() {
        storages(|template| {
            let (_dir, case) = stuck(template);
            let weave = &case.weave;
            let (id, stands) = (id_of(weave), all_that_stands(weave));
            let stuck = weave.next(&weave.writer()).this.unwrap_err().to_string();
            let pieces = weave.writer().open().unwrap().entries[0].pieces();
            let ended = stays(weave.writer().end_by_word(&id).unwrap());
            assert_eq!(all_that_stands(weave), stands);

            let told = &ended.was.as_ref().unwrap().told;
            let things: Vec<Thing> = pieces.iter().map(Piece::thing).collect();
            assert!(things.len() > case.changes.len());
            assert!(told.iter().map(|told| &told.thing).eq(&things));
            let left = |change: &Change| {
                let told = told.iter().find(|told| told.thing == change.thing());
                matches!(told.unwrap().became, Became::Left(_))
            };
            for (change, side) in case.changes.iter().zip(case.sides()) {
                if let Change::Record(_) = change {
                    let said = format!("{}: its folder is gone", change.thing());
                    assert!(ended.to_string().contains(&said), "{ended}");
                    assert_eq!(side, Side::From);
                    continue;
                }
                let beyond = change.thing() == Thing::Ref(weave.branch("a", "moves"));
                assert_eq!(
                    left(change),
                    side != Side::To && !beyond,
                    "{change}: {side:?}"
                );
            }
            let is_left = |piece: &&Piece| {
                let told = told.iter().find(|told| told.thing == piece.thing());
                matches!(told.unwrap().became, Became::Left(_))
            };
            for said in [stuck, ended.to_string()] {
                assert!(said.contains(&id), "{said}");
                for piece in pieces.iter().filter(is_left) {
                    let (from, to) = piece.sides();
                    let was_to = format!("{}: from {from} to {to}", piece.thing());
                    assert!(said.contains(&piece.thing().to_string()), "{said}");
                    assert!(said.contains(&was_to), "{said}");
                }
            }

            assert!(matches!(
                ended.kept,
                Kept::InStore {
                    file_stays: None,
                    ..
                }
            ));
            let kept = weave.writer().ended(&weave.store("a")).unwrap();
            let kept = kept[0].as_ref().unwrap();
            assert_eq!(kept.id(), id);
            assert_eq!(kept.ended.as_ref().unwrap().way, Way::Neither);
            assert_eq!(kept.changes().len(), case.changes.len());
            assert_eq!(weave.finished_verbs(), Vec::<String>::new());
            let names = |dir: &PathBuf| {
                ended
                    .still_aside
                    .iter()
                    .any(|text| text.ancestors().any(|at| at == dir))
            };
            let left = weave.left_by_rwv();
            assert!(!left.is_empty() && left.iter().all(names), "{left:?}");

            let went = weave.next(&weave.writer());
            assert!(went.this.is_ok() && went.before.is_empty(), "{went:?}");
        });
    }

    /// What the refusal says of a ref somebody else moved is true: put back, the
    /// next command that writes ends the run by itself.
    #[test]
    fn a_ref_put_back_where_the_refusal_says_lets_the_next_command_end_the_run() {
        storages(|template| {
            let (_dir, case) = stuck(template);
            let weave = &case.weave;
            let said = weave.next(&weave.writer()).this.unwrap_err().to_string();
            let then = "Then the next rwv command that writes here ends the run by itself.";
            assert!(said.contains(then), "{said}");
            for change in &case.changes {
                let Change::Ref(it) = change else { continue };
                if let (RefAt::Branch(branch), Some(from)) = (&it.at, &it.from) {
                    let name = format!("refs/heads/{}", branch.branch.as_str());
                    git(&branch.store.0, &["update-ref", &name, &from.to_string()]);
                }
            }

            let went = weave.next(&weave.writer());

            assert!(went.this.is_ok(), "{went:?}");
        });
    }

    /// Git lets a log's old lines go, and one an entry began with may be old by the
    /// time a person ends it.
    #[test]
    fn what_an_old_entry_held_outlives_its_end_by_word_and_the_cleaning_of_its_stores() {
        in_files(|template| {
            let (_dir, case) = stuck(template);
            let weave = &case.weave;
            for clone in ["a", "b"] {
                let log = weave.store(clone).0.join("logs/refs/rwv/entries/log");
                let lines = std::fs::read_to_string(&log).unwrap();
                let aged = lines.lines().map(|line| {
                    let (who, rest) = line.split_once("> ").unwrap();
                    let (_, why) = rest.split_once(' ').unwrap();
                    format!("{who}> 1000000000 {why}\n")
                });
                std::fs::write(&log, aged.collect::<String>()).unwrap();
            }
            stays(weave.writer().end_by_word(&id_of(weave)).unwrap());
            for clone in ["a", "b"] {
                let at = weave.dir.join(clone);
                let empty = git(&at, &["hash-object", "-w", "-t", "tree", "/dev/null"]);
                let later = git(&at, &["commit-tree", "-m", "a later run's", empty.trim()]);
                git(&at, &["update-ref", "refs/rwv/entries/log", later.trim()]);
                let refs = git(&at, &["for-each-ref", "--format=%(refname)"]);
                for name in refs.lines().filter(|name| !name.starts_with("refs/rwv/")) {
                    if name != "refs/heads/main" {
                        git(&at, &["update-ref", "-d", name]);
                    }
                }
                git(&at, &["checkout", "-q", "--orphan", "bare"]);
                git(&at, &["branch", "-D", "-q", "main"]);
                std::fs::remove_dir_all(weave.store(clone).0.join("logs/refs/heads")).unwrap();
                std::fs::remove_file(weave.store(clone).0.join("logs/HEAD")).unwrap();
                git(&at, &["rm", "-rfq", "--cached", "."]);
                git(&at, &["gc", "-q", "--prune=now"]);
            }
            for change in &case.changes {
                let Change::Ref(it) = change else { continue };
                for side in [&it.from, &it.to].into_iter().flatten() {
                    git(&it.at.store().0, &["cat-file", "-e", side.as_str()]);
                }
            }
        });
    }

    #[test]
    fn an_entry_that_can_still_go_on_is_not_ended_where_it_stands() {
        in_files(|template| {
            let (_dir, case) = killed_where(template, &all(), Dies::Rwv, halfway);
            let ended = case
                .weave
                .writer()
                .end_by_word(&id_of(&case.weave))
                .unwrap();
            let ByWord::Whole(ended) = ended else {
                panic!("{ended:?}");
            };
            assert_eq!(ended.way, Way::On);
            case.all_are(&Side::To, "by word");
        });
    }

    #[test]
    fn the_word_for_one_entry_ends_no_other() {
        in_files(|template| {
            let (_dir, case) = stuck(template);
            let file = case.weave.entry_files().remove(0);
            let text = std::fs::read(&file).unwrap();
            for id in ["", "another", "0000000000007-0badcafe"] {
                let why = case.weave.writer().end_by_word(id).unwrap_err();
                assert!(matches!(why, NotWritten::Refused(_)), "{why}");
            }
            assert_eq!(std::fs::read(&file).unwrap(), text);

            let torn = file.with_file_name("0000000000008-0badcafe.json");
            std::fs::write(&torn, "{").unwrap();
            case.weave
                .writer()
                .end_by_word("0000000000008-0badcafe")
                .unwrap();
            assert_eq!(case.weave.entry_files(), [file]);
        });
    }

    type Unread = fn(&Weave);

    /// The way in which an entry can't be read, and whether its store is known.
    const UNREAD: [(Unread, bool); 3] = [
        (of_another_version, true),
        (
            |weave| {
                rewritten(weave, |entry| {
                    entry["changes"][0]["kind"] = "of-tomorrow".into();
                })
            },
            true,
        ),
        (cut_off, false),
    ];

    #[test]
    fn an_entry_that_cannot_be_read_ends_by_word_and_its_text_is_kept() {
        storages(|template| {
            for (unread, keeps) in UNREAD {
                let (_dir, case) = stuck(template);
                let weave = &case.weave;
                let id = id_of(weave);
                unread(weave);
                let file = weave.entry_files().remove(0);
                let text = std::fs::read_to_string(&file).unwrap();
                let stands = all_that_stands(weave);
                let why = weave.next(&weave.writer()).this.unwrap_err();
                assert!(matches!(why, NotWritten::Unreadable(_)), "{why}");
                assert!(why.to_string().contains(&id), "{why}");

                let ended = stays(weave.writer().end_by_word(&id).unwrap());
                assert!(ended.was.is_none());
                assert_eq!(ended.locked.is_some(), keeps);
                assert_eq!(all_that_stands(weave), stands);
                match (&ended.kept, keeps) {
                    (Kept::InStore { .. }, true) => {
                        let kept = &kept_texts(weave)[0];
                        assert!(kept.starts_with("ended by a person's word"), "{kept}");
                        let json = |text: &str| -> serde_json::Value {
                            serde_json::from_str(text).unwrap()
                        };
                        let kept = kept.split_once("\n\n").unwrap().1;
                        assert_eq!(json(kept), json(&text));
                        let listed = weave.writer().ended(&weave.store("a")).unwrap();
                        assert_eq!(listed.len(), 0);
                    }
                    (Kept::AsFile { file: at, .. }, false) => {
                        assert_eq!(std::fs::read_to_string(at).unwrap(), text);
                        assert!(ended.to_string().contains(at.to_str().unwrap()), "{ended}");
                    }
                    (kept, _) => panic!("{kept:?}"),
                }
                let went = weave.next(&weave.writer());
                assert!(went.this.is_ok() && went.before.is_empty(), "{went:?}");
            }
        });
    }

    #[test]
    fn an_entry_whose_store_is_gone_keeps_its_text_as_a_file() {
        in_files(|template| {
            let (_dir, case) = stuck(template);
            let weave = &case.weave;
            let id = id_of(weave);
            let text = std::fs::read(&weave.entry_files()[0]).unwrap();
            std::fs::remove_dir_all(weave.dir.join("a")).unwrap();
            let on = weave.writer().end_by_word(&id).unwrap();
            // With that store gone nothing of it had moved, so it goes back.
            assert!(matches!(on, ByWord::Whole(_)), "{on:?}");
            std::fs::write(weave.dir.join(ENTRIES).join(format!("{id}.json")), &text).unwrap();
            of_another_version(weave);
            let store_b = |entry: &mut Entry| {
                entry["head"]["needs"]["stores"] = serde_json::json!(["a/.git"]);
            };
            rewritten(weave, store_b);
            let ended = stays(weave.writer().end_by_word(&id).unwrap());
            let Kept::AsFile { file, why } = &ended.kept else {
                panic!("{ended:?}");
            };
            assert!(file.exists() && why.contains("a/.git"), "{ended}");
            assert_eq!(weave.entry_files(), Vec::<PathBuf>::new());
        });
    }

    #[test]
    fn a_lock_that_git_left_for_it_is_named_and_stays() {
        storages(|template| {
            for unread in [None, Some(of_another_version as Unread)] {
                let noted = |case: &Case| !case.noted().is_empty();
                let (_dir, case) = killed_where(template, &all(), Dies::GitToo, noted);
                let locks = case.noted();
                rewritten(&case.weave, |entry| {
                    entry["head"]["who"]["host"] = "another".into()
                });
                let id = id_of(&case.weave);
                if let Some(unread) = unread {
                    unread(&case.weave);
                }
                let ended = stays(case.weave.writer().end_by_word(&id).unwrap());
                assert_eq!(ended.was.is_some(), unread.is_none(), "{ended}");
                assert_eq!(ended.locked.as_ref(), Some(&locks));
                for lock in &locks {
                    assert!(lock.exists());
                    assert!(
                        ended.to_string().contains(lock.to_str().unwrap()),
                        "{ended}"
                    );
                }
            }
        });
    }

    /// Killed before each effect: nothing of a person's has moved, and the entry
    /// either has ended, with its text kept, or still stands open for the same word.
    fn killed_on_its_way(template: &Weave, dies: Dies, as_it_is: fn(&Weave)) -> (usize, usize) {
        let (_dir, stuck) = stuck(template);
        as_it_is(&stuck.weave);
        let id = id_of(&stuck.weave);
        let kept_and_open = AtomicUsize::new(0);
        let kills = until_through(|n| {
            let dir = crate::tempdir().unwrap();
            let case = Case {
                dir: dir.path().to_path_buf(),
                weave: stuck.weave.copied(&dir.path().join("weave")),
                plan: stuck.plan.clone(),
                changes: Vec::new(),
                dies,
                asked: 0,
            };
            let weave = &case.weave;
            let stands = all_that_stands(weave);
            let at = format!("{dies:?} dies, effect {n}");
            let killed = case.killed(Deed::ByWord, n);
            assert_eq!(all_that_stands(weave), stands, "{at}");
            if killed {
                case.wait_for_git();
                // Of a git that was killed here no entry could note the lock.
                for lock in weave.left_by_git() {
                    assert_eq!(dies, Dies::GitToo, "{at}: {}", lock.display());
                    std::fs::remove_file(lock).unwrap();
                }
            }
            let is_kept = |text: &String| text.contains("neither") || text.starts_with("ended by");
            let kept = kept_texts(weave).iter().any(is_kept);
            let renamed = below(&weave.dir.join(ENTRIES));
            let renamed = renamed
                .iter()
                .any(|file| file.extension().is_some_and(|e| e == "ended"));
            let open = !weave.entry_files().is_empty();
            assert!(kept || renamed || open, "{at}: its text is gone");
            kept_and_open.fetch_add(usize::from(kept && open), Ordering::SeqCst);
            if killed && case.had_no_git_to_kill() {
                return true;
            }
            if let Err(why) = weave.next(&weave.writer()).this {
                assert!(open && !kept, "{at}: {why}");
                let left = matches!(why, NotWritten::Stuck { .. } | NotWritten::Unreadable(_));
                assert!(left, "{at}: {why}");
                stays(weave.writer().end_by_word(&id).unwrap());
                assert_eq!(all_that_stands(weave), stands, "{at}");
                weave.next(&weave.writer()).this.unwrap();
            }
            assert_eq!(weave.entry_files(), Vec::<PathBuf>::new(), "{at}");
            killed
        });
        (kills, kept_and_open.into_inner())
    }

    #[test]
    fn an_end_by_word_killed_before_any_effect_leaves_the_entry_open_or_its_text_kept() {
        for dies in [Dies::Rwv, Dies::GitToo] {
            storages(|template| {
                let (kills, kept_and_open) = killed_on_its_way(template, dies, |_| {});
                assert!(kills > 8 && kept_and_open > 0, "{kills}, {kept_and_open}");
            });
        }
    }

    #[test]
    fn an_end_by_word_of_what_cannot_be_read_is_killed_before_any_effect_likewise() {
        in_files(|template| {
            for (unread, keeps) in UNREAD {
                let (kills, kept_and_open) = killed_on_its_way(template, Dies::Rwv, unread);
                assert!(kills > 2, "{kills}");
                assert_eq!(kept_and_open > 0, keeps, "{kept_and_open}");
            }
        });
    }

    /// Whoever writes there would else have the entry ended under it.
    #[test]
    fn an_end_by_word_claims_the_entries_and_every_store_it_names() {
        in_files(|template| {
            for unread in [None, Some(of_another_version as Unread)] {
                let (_dir, case) = stuck(template);
                let weave = &case.weave;
                let id = id_of(weave);
                if let Some(unread) = unread {
                    unread(weave);
                }
                let stores = ["a", "b"].map(|clone| weave.store(clone).0);
                let places = [&stores[..], &[weave.dir.join(ENTRIES)]].concat();
                let claimed = |place: &PathBuf| place.join(crate::writer::CLAIM).exists();
                let looked = Cell::new(0);
                let clears = Cell::new(false);
                let watch = Before(|what: &str| {
                    // What the run had laid has a claim of its own, and nobody waits for it.
                    if what == "claim what a run had laid" {
                        assert!(!places.iter().any(claimed), "before {what}");
                        clears.set(true);
                    }
                    let claims = ["make the entries' folder", "claim", "release"].contains(&what);
                    if !claims && !clears.get() {
                        assert!(places.iter().all(claimed), "before {what}");
                        looked.set(looked.get() + 1);
                    }
                });
                stays(weave.watched(&watch).end_by_word(&id).unwrap());
                assert!(looked.get() > 3 && clears.get());
                assert!(!places.iter().any(claimed));
            }
        });
    }

    #[test]
    fn a_hook_of_a_run_that_writes_ends_nothing_by_word() {
        in_files(|template| {
            let (_dir, case) = stuck(template);
            let mut child = case.child(Deed::ByWord, 0);
            let child = child.env("RWV_WRITING", std::process::id().to_string());
            assert!(child.output().unwrap().status.success());
            let said = std::fs::read_to_string(case.dir.join(OUTCOME)).unwrap();
            assert!(said.contains("hook started this"), "{said}");
            assert_eq!(case.weave.entry_files().len(), 1);
        });
    }

    #[test]
    fn an_entry_whose_file_does_not_open_is_named_and_ends_by_word() {
        use std::os::unix::fs::PermissionsExt;
        in_files(|template| {
            let (_dir, case) = stuck(template);
            let weave = &case.weave;
            let (id, file) = (id_of(weave), weave.entry_files().remove(0));
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::File::open(&file).is_ok() {
                return crate::report_skip("this user opens every file");
            }
            let why = weave.next(&weave.writer()).this.unwrap_err();
            assert!(matches!(why, NotWritten::Unreadable(_)), "{why}");
            assert!(why.to_string().contains(file.to_str().unwrap()), "{why}");
            let ended = stays(weave.writer().end_by_word(&id).unwrap());
            assert!(matches!(ended.kept, Kept::AsFile { .. }), "{ended}");
            weave.next(&weave.writer()).this.unwrap();
        });
    }
    /// What stood there is nowhere else a person would look.
    #[test]
    fn a_file_between_its_two_moves_ends_by_word_and_what_stood_there_is_named() {
        in_files(|template| {
            for keeps in [true, false] {
                let taken = |case: &Case| {
                    let files = case.sides_of_kind(Kind::File).into_iter();
                    let mut between = files.filter(|(_, side)| *side == Side::Neither(None));
                    between.next().map(|(change, _)| change)
                };
                let (_dir, case) =
                    killed_where(template, &all(), Dies::Rwv, |case| taken(case).is_some());
                let weave = &case.weave;
                let Some(Change::File(it)) = taken(&case) else {
                    unreachable!()
                };
                let at = it.sides.at.path();
                let old = case.aside().join("old").join(at.file_name().unwrap());
                let was = std::fs::read(&old).unwrap();
                std::fs::write(weave.store("b").0.join("refs/heads/back"), "nonsense").unwrap();
                if !keeps {
                    std::fs::remove_dir_all(weave.dir.join("a")).unwrap();
                }

                let ended = stays(weave.writer().end_by_word(&id_of(weave)).unwrap());
                assert_eq!(matches!(ended.kept, Kept::InStore { .. }), keeps, "{ended}");
                assert_eq!(std::fs::read(&old).unwrap(), was);
                assert!(!at.exists());
                assert!(ended.still_aside.contains(&old), "{ended}");
                let said = ended.to_string();
                for named in [
                    format!("{} is what stood at {}", old.display(), at.display()),
                    "it was taken away and nothing was put there".to_owned(),
                ] {
                    assert!(said.contains(&named), "{named}: {said}");
                }
            }
        });
    }

    /// The next command finds the entry kept and its file still there.
    #[test]
    fn what_a_file_said_before_a_region_of_it_was_written_stays_and_is_named() {
        in_files(|template| {
            let kinds = name_of(&[Kind::Ref, Kind::Region]);
            let (_dir, case) = killed_where(template, &kinds, Dies::Rwv, |case| {
                let mut regions = case.sides_of_kind(Kind::Region).into_iter();
                regions.any(|(_, side)| side == Side::To)
            });
            let weave = &case.weave;
            let manifest = weave.manifest();
            let old = case.aside().join("old").join(manifest.file_name().unwrap());
            let [was, now] = [&old, &manifest].map(|at| std::fs::read(at).unwrap());
            std::fs::write(weave.store("b").0.join("refs/heads/back"), "nonsense").unwrap();

            let ended = stays(weave.writer().end_by_word(&id_of(weave)).unwrap());
            assert!(ended.still_aside.contains(&old), "{ended}");
            assert_eq!(
                [&old, &manifest].map(|at| std::fs::read(at).unwrap()),
                [was, now]
            );
        });
    }

    #[test]
    fn a_ref_that_cant_be_read_is_not_called_undone_and_goes_on_once_it_can() {
        in_files(|template| {
            let (_dir, case) = killed_where(template, &all(), Dies::Rwv, halfway);
            let weave = &case.weave;
            let branch = weave.store("b").0.join("refs/heads/back");
            let stood = git(&weave.dir.join("b"), &["rev-parse", "refs/heads/back"]);
            std::fs::write(&branch, "nonsense").unwrap();

            let said = weave.next(&weave.writer()).this.unwrap_err().to_string();

            let (told, ways) = said.split_once("\nOnce branch back in ").unwrap();
            let (_, unread) = told
                .split_once("Whether these are done can't be read:\n")
                .unwrap();
            assert!(unread.starts_with("  branch back in "), "{said}");
            let goes_on = "can be read again, the next rwv command that writes here carries it on.";
            assert!(ways.contains(goes_on), "{said}");
            let root = crate::workspace::quoted(&weave.dir);
            let ends = format!("`rwv -C {root} doctor --end-where-it-stands ");
            assert!(ways.contains(&ends), "{said}");
            std::fs::write(&branch, stood).unwrap();
            assert_eq!(weave.next(&weave.writer()).before[0].way, Way::On, "{said}");
        });
    }

    fn kind_and_folder(piece: &Piece) -> (&'static str, PathBuf) {
        let above = |file: PathBuf| file.parent().unwrap().to_path_buf();
        match piece {
            Piece::Ref(it, _) => ("ref", it.at.store().0.clone()),
            Piece::Head(_, at, _) => ("head", at.0.clone()),
            Piece::File(it) => ("file", above(it.sides.at.path())),
            Piece::Path(it) => ("path", it.at.checkout.0.clone()),
            Piece::Index(it) => ("index", it.checkout().0.clone()),
            Piece::Part(it) => ("part", above(it.sides.at.file())),
            Piece::Clone(it) => {
                let stands = it.places().find(|at| at.exists());
                ("clone", stands.unwrap_or(Path::new("")).to_path_buf())
            }
            Piece::Linked(it) => ("linked", it.sides.at.0.clone()),
            Piece::Bits(it) => ("bits", it.of.sides.at.0.clone()),
            Piece::Stop(it) => ("stop", it.at.0.clone()),
        }
    }

    #[test]
    fn what_cannot_be_read_is_told_as_that_with_the_next_command_before_the_word() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |at: &Path, mode| {
            std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        in_files(|template| {
            let (_dir, case) = stuck(template);
            let weave = &case.weave;
            let file = weave.entry_files().remove(0);
            let pieces = weave.writer().open().unwrap().entries[0].pieces();
            let root = crate::path_spelling::resolve(&weave.dir).unwrap();
            let folders = pieces.iter().map(|piece| kind_and_folder(piece).1);
            let folders = folders.filter(|at| at.is_dir() && root.strip_prefix(at).is_err());
            let folders: BTreeSet<PathBuf> = folders.collect();
            let word = "doctor --end-where-it-stands ";
            let mut unread = BTreeSet::new();
            for folder in folders {
                mode(&folder, 0o000);
                let opens = std::fs::read_dir(&folder).is_ok();
                let went = weave.end_open();
                mode(&folder, 0o755);
                if opens {
                    return crate::report_skip("this user reads every folder");
                }
                let why = went.unwrap_err();
                let said = why.to_string();
                let NotWritten::Stuck { told, .. } = why else {
                    panic!("{}: {said}", folder.display());
                };
                let ways = said.split_once("\nOnce ").map_or("", |(_, ways)| ways);
                let (goes_on, ends) = ways.split_once(word).unwrap_or_default();
                assert!(!ends.is_empty(), "{said}");
                for (piece, told) in pieces.iter().zip(&told) {
                    let blocked = told.blocked.as_ref();
                    if blocked.is_some_and(|it| it.why.contains("Permission denied")) {
                        let thing = told.thing.to_string();
                        assert!(goes_on.contains(&thing), "{thing}: {said}");
                        assert!(!said.contains(&format!("Put {thing} back")), "{said}");
                        unread.insert(kind_and_folder(piece).0);
                    }
                }
            }
            let all = [
                "bits", "clone", "file", "index", "linked", "part", "path", "ref",
            ];
            assert_eq!(unread, BTreeSet::from(all));

            mode(&file, 0o000);
            let said = weave.end_open().unwrap_err().to_string();
            mode(&file, 0o644);
            let (goes_on, _) = said.split_once(word).unwrap();
            for part in [
                "can't be read (",
                "Permission denied",
                "Once the file can be read again, the next rwv command that writes here ends",
            ] {
                assert!(goes_on.contains(part), "{said}");
            }
            assert!(!said.contains("isn't whole"), "{said}");
        });
    }

    #[test]
    fn what_a_word_left_aside_stays_when_the_next_command_removes_the_entry() {
        in_files(|template| {
            let is_between = |case: &Case| {
                let mut files = case.sides_of_kind(Kind::File).into_iter();
                files.any(|(_, side)| side == Side::Neither(None))
            };
            let (_dir, case) = killed_where(template, &all(), Dies::Rwv, is_between);
            let weave = &case.weave;
            let branch = weave.store("b").0.join("refs/heads/back");
            std::fs::write(&branch, "nonsense").unwrap();
            let file = weave.entry_files().remove(0);
            let open = std::fs::read(&file).unwrap();
            let ended = stays(weave.writer().end_by_word(&id_of(weave)).unwrap());
            std::fs::write(&file, open).unwrap();
            std::fs::remove_file(&branch).unwrap();
            weave.next(&weave.writer()).this.unwrap();
            assert_eq!(weave.entry_files(), Vec::<PathBuf>::new());
            assert!(!ended.still_aside.is_empty());
            assert!(ended.still_aside.iter().all(|text| text.exists()));
        });
    }
}
