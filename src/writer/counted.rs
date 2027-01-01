//! How many gits a run starts: for each store and question the same, however
//! many of its refs the run moves.

#[cfg(test)]
#[cfg(feature = "test-pause")]
mod tests {
    use crate::plan::snapshot::Snapshot;
    use crate::plan::{Draft, Otherwise, Planned};
    use crate::vcs::{CommitId, OnDisk, RawRefName, Stands, WriteBit};
    use crate::whose::change::{BranchAt, CheckoutAt, RefAt, StoreAt};
    use crate::writer::effects::SeesEach;
    use crate::writer::entry::Needs;
    use crate::writer::making::tests::Project;
    use crate::writer::on_disk::sample::{git, kept, Kind, Weave};
    use std::path::{Path, PathBuf};

    const DIR: &str = "RWV_TEST_COUNTED_DIR";
    const DEED: &str = "RWV_TEST_COUNTED_DEED";
    const SIZE: &str = "RWV_TEST_COUNTED_SIZE";
    const TRACE: &str = "RWV_TEST_GIT_TRACE";
    const EFFECT: &str = "effect: ";
    const LOOKS: &str = "looks";
    const THROUGH: &str = "through";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Size {
        stores: usize,
        refs: usize,
    }

    /// Notes each effect among the gits, and ends the process before `dies_at`.
    struct Marks {
        trace: PathBuf,
        dies_at: Option<&'static str>,
    }

    impl SeesEach for Marks {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            if self.dies_at == Some(what) {
                std::process::exit(0);
            }
            crate::test_pause::append(&self.trace, &format!("{EFFECT}{what}"));
        }

        fn after(&self, _: usize) {
            crate::test_pause::append(&self.trace, &format!("{EFFECT}{LOOKS}"));
        }
    }

    fn store(weave: &Weave, n: usize) -> StoreAt {
        let store = weave.dir.join(format!("m{n}")).join(".git");
        StoreAt(crate::path_spelling::resolve(&store).unwrap())
    }

    fn branch(n: usize) -> RawRefName {
        RawRefName::new(format!("moves{n}"))
    }

    /// Its own name for the parent to start.
    #[test]
    fn plays_the_counted() {
        let Some(dir) = std::env::var_os(DIR) else {
            return;
        };
        let var = |name| std::env::var(name).unwrap();
        let size = var(SIZE);
        let (stores, refs) = size.split_once(' ').unwrap();
        let size = Size {
            stores: stores.parse().unwrap(),
            refs: refs.parse().unwrap(),
        };
        let weave = Weave {
            dir: Path::new(&dir).join("weave"),
        };
        let deed = var(DEED);
        let marks = Marks {
            trace: PathBuf::from(var(TRACE)),
            dies_at: (deed == "killed").then_some("move the refs"),
        };
        let writer = weave.watched(&marks);
        let two = weave.commit("a", "two");
        let planner = |now: &Snapshot<'_>, mut draft: Draft<CommitId>| {
            for n in 0..size.stores {
                for of_it in 0..size.refs {
                    let at = RefAt::Branch(BranchAt {
                        store: store(&weave, n),
                        branch: branch(of_it),
                    });
                    assert!(now.in_use(&at)?.is_empty());
                    draft.moves(at, Some(two.clone()));
                }
            }
            Ok(Planned::Plan(draft))
        };
        let mut typed = weave.typed(&deed);
        typed.kept_in = Some(store(&weave, 0));
        match deed.as_str() {
            "makes" => {
                let project = Project::of(&weave);
                let went = project.write_with(&writer, &weave, &Otherwise::default());
                assert!(went.this.is_ok(), "{went:?}");
            }
            "asks" | "brings" => {
                let b = weave.dir.join("b");
                let main = (weave.store("b"), RawRefName::new("main"));
                let (at, on, to) = match b.join(SUBMODULE).exists() {
                    true => (
                        CheckoutAt(b.clone()),
                        BranchAt {
                            store: main.0,
                            branch: main.1,
                        },
                        CommitId::parse(&git(&b, &["rev-parse", "refs/x/moves-it"])).unwrap(),
                    ),
                    false => (
                        weave.member(),
                        weave.members_branch(),
                        weave.commit("a", "after"),
                    ),
                };
                let planned = crate::plan::planned(&writer.snapshot(), &|now, mut draft| {
                    let brings = |draft: &mut Draft<CommitId>| {
                        draft.brings(at.clone(), on.clone(), to.clone(), WriteBit::Writable, &[]);
                    };
                    if deed == "asks" {
                        assert_eq!(now.why_not(&at, &brings), None);
                    }
                    brings(&mut draft);
                    Ok(Planned::Plan(draft))
                });
                assert!(matches!(planned, Ok(Planned::Plan(_))), "{planned:?}");
            }
            "end" => {
                let stores = (0..size.stores).map(|n| store(&weave, n).0).collect();
                let weave = false;
                let ended = writer.end_open_in(&Needs { weave, stores }).unwrap();
                assert_eq!(ended.len(), 1);
            }
            "lays" => {
                let plan = weave.plan_of_all(&[Kind::Linked]);
                writer.write(&plan, &typed).this.unwrap().unwrap();
            }
            "files" => {
                let plan = weave.plan_of_all(&[Kind::File]);
                writer.write(&plan, &typed).this.unwrap().unwrap();
            }
            "to the byte" => {
                let b = CheckoutAt(weave.dir.join("b"));
                let stands = |text: &str| {
                    let text = kept(&b.0, "100644", text);
                    Stands {
                        index: Some(text.clone()),
                        file: Some(OnDisk::Bytes(text)),
                    }
                };
                let mut otherwise = Otherwise::default();
                otherwise.taken_up.insert("f".into(), stands("three"));
                otherwise.comes_to.insert("f".into(), stands("theirs"));
                let main = BranchAt {
                    store: weave.store("b"),
                    branch: RawRefName::new("main"),
                };
                let to = weave.commit("b", "three");
                let plan = weave.plan(|draft| {
                    let (at, main, to) = (b.clone(), main.clone(), to.clone());
                    let side = WriteBit::Writable;
                    draft.brings_otherwise(at, main, to, side, &[], otherwise.clone());
                });
                writer.write(&plan, &typed).this.unwrap().unwrap();
                assert_eq!(std::fs::read(b.0.join("f")).unwrap(), b"theirs");
            }
            "undo" => {
                let last = writer.finished(&store(&weave, 0)).unwrap().swap_remove(0);
                let plan = writer.taking_back(&last.unwrap()).unwrap().unwrap();
                writer.write(&plan, &typed).this.unwrap().unwrap();
            }
            _ => {
                let went = writer.write_planned(&planner, &typed);
                assert!(matches!(went.this, Ok(Planned::Plan(Some(_)))), "{went:?}");
            }
        }
        std::fs::write(Path::new(&dir).join(THROUGH), "").unwrap();
    }

    /// A git with what was going on as it was started.
    type Started = (String, String);

    struct Counted {
        dir: tempfile::TempDir,
        weave: Weave,
        size: Size,
    }

    const SUBMODULE: &str = "in-it";

    impl Counted {
        fn new(size: Size, storage: &[&str]) -> Self {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), storage);
            let one = weave.commit("a", "one");
            for n in 0..size.stores {
                let to = format!("m{n}");
                let clone = ["clone", "-q", "--template="];
                git(&weave.dir, &[&clone[..], storage, &["a", &to]].concat());
                for of_it in 0..size.refs {
                    let name = branch(of_it);
                    git(
                        &weave.dir.join(&to),
                        &["branch", name.as_str(), one.as_str()],
                    );
                }
            }
            Self { dir, weave, size }
        }

        fn gits(&self, deed: &str) -> Vec<Started> {
            let name = concat!(module_path!(), "::plays_the_counted");
            let (dir, trace) = (self.dir.path(), self.dir.path().join("trace"));
            for file in [&trace, &dir.join(THROUGH)] {
                let _ = std::fs::remove_file(file);
            }
            let out = crate::test_env::command(std::env::current_exe().unwrap())
                .args(["--exact", name.split_once("::").unwrap().1, "--nocapture"])
                .env(DIR, dir)
                .env(DEED, deed)
                .env(SIZE, format!("{} {}", self.size.stores, self.size.refs))
                .env(TRACE, &trace)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "{deed}: {said}");
            assert_eq!(dir.join(THROUGH).exists(), deed != "killed", "{deed}");
            let mut doing = LOOKS.to_owned();
            let mut started = Vec::new();
            for line in std::fs::read_to_string(&trace).unwrap().lines() {
                match line.strip_prefix(EFFECT) {
                    Some(effect) => doing = effect.to_owned(),
                    None => {
                        let args = line.splitn(3, '\t').nth(2).unwrap().to_owned();
                        started.push((doing.clone(), args));
                    }
                }
            }
            started
        }
    }

    fn by_step(all: &[Started]) -> Vec<(String, usize)> {
        let mut rows: Vec<(String, usize)> = Vec::new();
        for (doing, args) in all {
            let words = args.split_whitespace();
            let words = words.filter(|word| *word != "-c" && !word.contains("core.fsmonitor"));
            let row = format!("{doing}: {}", words.take(3).collect::<Vec<_>>().join(" "));
            match rows.iter_mut().find(|(one, _)| *one == row) {
                Some((_, n)) => *n += 1,
                None => rows.push((row, 1)),
            }
        }
        rows
    }

    /// What a run started in `size`: one that writes, one that takes that back,
    /// and one that ends another that was killed.
    fn runs(size: Size, storage: &[&str]) -> [Vec<Started>; 3] {
        let (writes, killed) = (Counted::new(size, storage), Counted::new(size, storage));
        let (write, undo) = (writes.gits("write"), writes.gits("undo"));
        killed.gits("killed");
        assert_eq!(killed.weave.entry_files().len(), 1);
        [write, undo, killed.gits("end")]
    }

    /// "b" has one whose recorded commit `refs/x/moves-it` moves.
    fn with_a_submodule(weave: &Path) {
        let (b, from) = (weave.join("b"), weave.join("m0"));
        let add = ["-c", "protocol.file.allow=always", "submodule", "-q", "add"];
        let from = from.to_str().unwrap();
        git(&b, &[&add[..], &[from, SUBMODULE]].concat());
        git(&b, &["commit", "-q", "-m", "has it"]);
        let sub = b.join(SUBMODULE);
        git(&sub, &["checkout", "-q", "--detach"]);
        let was = git(&sub, &["rev-parse", "HEAD"]);
        git(&sub, &["commit", "-q", "--allow-empty", "-m", "goes on"]);
        git(&b, &["commit", "-q", "-a", "-m", "moves it"]);
        git(&b, &["update-ref", "refs/x/moves-it", "HEAD"]);
        git(&b, &["reset", "-q", "--hard", "HEAD^"]);
        git(&sub, &["checkout", "-q", &was]);
    }

    #[test]
    fn to_ask_whether_a_checkout_can_be_brought_starts_no_git_twice() {
        let size = Size { stores: 1, refs: 1 };
        let counted = Counted::new(size, &[]);
        let brings = by_step(&counted.gits("brings"));
        assert!(brings.len() > 5, "{brings:?}");
        assert_eq!(by_step(&counted.gits("asks")), brings);
        with_a_submodule(&counted.weave.dir);
        let with_it = by_step(&counted.gits("brings"));
        let reads_it = |(row, _): &(String, usize)| row.contains(".gitmodules");
        assert!(with_it.iter().any(reads_it), "{with_it:?}");
        assert_eq!(by_step(&counted.gits("asks")), with_it);
    }

    #[test]
    fn to_ask_whether_a_clone_has_everything_starts_no_git_where_it_does() {
        let counted = Counted::new(Size { stores: 1, refs: 1 }, &[]);
        for deed in ["brings", "lays"] {
            let gits = counted.gits(deed);
            assert!(gits.len() > 5, "{gits:?}");
            let asks = |(_, args): &&Started| {
                let of = ["config --list", "sparse", "rev-list", "promisor"];
                of.iter().any(|of| args.contains(of))
            };
            assert_eq!(gits.iter().find(asks), None, "{deed}");
        }
    }

    #[test]
    fn to_make_a_commit_without_hooks_starts_a_few_gits() {
        let counted = Counted::new(Size { stores: 1, refs: 1 }, &[]);
        Project::made(&counted.weave);
        let gits = counted.gits("makes");
        let of = |what: &str| gits.iter().filter(|(doing, _)| doing == what).count();
        assert_eq!(
            (of("write pins"), of("make a commit")),
            (5, 2 * 2),
            "{gits:#?}"
        );
    }

    #[test]
    fn files_alone_are_written_and_their_entry_ended_without_a_git_for_it() {
        let counted = Counted::new(Size { stores: 1, refs: 1 }, &[]);
        let gits = counted.gits("files");
        let in_effects = gits.iter().filter(|(doing, _)| doing != LOOKS);
        assert_eq!(in_effects.count(), 0, "{gits:#?}");
        // macOS has a run ask once where the git behind its go-between is.
        let asks = gits.iter().filter(|(_, args)| args != "--exec-path");
        // Whether git has any of them.
        assert_eq!(asks.count(), 1, "{gits:#?}");
    }

    #[test]
    fn each_look_at_files_to_the_byte_asks_git_once_for_their_ids_and_for_no_text() {
        let counted = Counted::new(Size { stores: 1, refs: 1 }, &[]);
        let gits = counted.gits("to the byte");
        let of = |what: &str| {
            let looks = gits.iter().filter(|(doing, _)| doing == LOOKS);
            looks.filter(|(_, args)| args.ends_with(what)).count()
        };
        let of_all = [
            "hash-object --no-filters --stdin-paths",
            "update-index -z --index-info",
            "diff-files --raw --no-abbrev -z",
            "cat-file --batch",
        ];
        // As it's planned, and under the claims.
        assert_eq!(of_all.map(of), [2, 0, 0, 0], "{gits:#?}");
    }

    #[test]
    fn to_lay_a_checkout_starts_eight_gits_at_most_and_one_for_each_it_is_compared_with() {
        let counted = Counted::new(Size { stores: 1, refs: 1 }, &[]);
        let gits = counted.gits("lays");
        // A run asks once which git it has.
        let lays = |(doing, args): &&Started| {
            let effects = ["have the store keep a new checkout", "write its files"];
            effects.contains(&doing.as_str()) && args != "version"
        };
        let laid: Vec<&Started> = gits.iter().filter(lays).collect();
        let adds = |(_, args): &&Started| args.contains("worktree add");
        let starts = laid.iter().enumerate().filter(|(_, one)| adds(one));
        let mut starts: Vec<usize> = starts.map(|(n, _)| n).collect();
        assert!(starts.len() > 1, "{gits:#?}");
        starts.push(laid.len());
        // The store has two before.
        for (others, of) in (2..).zip(starts.windows(2)) {
            let one = &laid[of[0]..of[1]];
            let compares = |(_, args): &&&Started| args.starts_with("hash-object");
            let compared = one.iter().filter(compares).count();
            assert!(compared <= others, "{one:#?}");
            assert!(one.len() - compared <= 8, "{one:#?}");
        }
    }

    #[test]
    fn under_its_claims_git_is_asked_for_the_hook_of_a_checkout_that_comes_and_not_for_its_branch()
    {
        let counted = Counted::new(Size { stores: 1, refs: 1 }, &[]);
        let gits = counted.gits("lays");
        let of = |gits: &[Started], what: &str| {
            let looks = gits.iter().filter(|(doing, _)| doing == LOOKS);
            looks.filter(|(_, args)| args.contains(what)).count()
        };
        let checkouts = gits
            .iter()
            .filter(|(_, args)| args.contains("worktree add"));
        let hooks = of(&gits, "hook list") + of(&gits, "hooks/post-checkout");
        assert_eq!(hooks, checkouts.count(), "{gits:#?}");
        for of_a_branch_in_use in ["core.worktree", "worktree list"] {
            assert_eq!(of(&gits, of_a_branch_in_use), 0, "{gits:#?}");
        }
        let prepared = |(doing, _): &Started| doing == "prepare the refs";
        let after = &gits[gits.iter().rposition(prepared).unwrap()..];
        assert_eq!(of(after, "symbolic-ref"), 0, "{after:#?}");
    }

    #[test]
    fn a_further_ref_starts_no_git_and_a_further_store_a_few() {
        const A_FURTHER_STORE: [usize; 3] = [16, 16, 8];
        for storage in crate::git::ref_storages() {
            let of = |stores, refs| runs(Size { stores, refs }, storage);
            let (one, ten_refs, three_stores) = (of(1, 1), of(1, 10), of(3, 1));
            for (n, most) in A_FURTHER_STORE.into_iter().enumerate() {
                let one = by_step(&one[n]);
                assert!(one.len() > 5, "{one:?}");
                assert_eq!(by_step(&ten_refs[n]), one, "of ten refs and of one");
                let of_one: usize = one.iter().map(|(_, n)| n).sum();
                let further = three_stores[n].len() - of_one;
                let rows = by_step(&three_stores[n]);
                assert!(further <= 2 * most, "{further} for two stores: {rows:#?}");
            }
        }
    }
}
