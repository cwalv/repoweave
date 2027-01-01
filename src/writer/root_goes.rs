//! A root goes with the last of what a plan takes away in it, and stays with
//! whatever somebody has in it.

#[cfg(test)]
pub(super) mod tests {
    use crate::plan::snapshot::Snapshot;
    use crate::plan::{planned, Draft, FileAt, Plan, Planned};
    use crate::vcs::{CommitId, HeldBy};
    use crate::whose::change::{CheckoutAt, EntryAt, RootAt};
    use crate::workspace::WorkweaveMarker;
    use crate::writer::effects::SeesEach;
    use crate::writer::on_disk::sample::{below, git, made, Weave};
    use crate::writer::{Became, Ended, NotWritten};
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    const SIDE: &str = "github/one/in-root";
    const GONE: &str = "github/one/gone";
    const CLONE: &str = "github/two/own";
    /// Git filled it, so its link is written relative and its store lies with the record
    /// of its checkout.
    const SUB: &str = "github/one/in-root/sub";
    const JJS: &str = "scratch/jjs/.jj/repo/store/git";

    /// Each with where it leads: past the root, into each thing that goes with it, and to
    /// a folder around some.
    #[cfg(unix)]
    const LINKS: [(&str, &str); 6] = [
        ("link", "../notes"),
        ("into-checkout", "github/one/in-root/f"),
        ("into-gone", "github/one/gone/f"),
        ("into-clone", "github/two/own/ignored"),
        ("into-folder", "copied/in/deep/out"),
        ("around", "github/one"),
    ];

    pub(in crate::writer) fn root(weave: &Weave) -> PathBuf {
        weave.dir.join("seat-of-its-own")
    }

    fn named(weave: &Weave, name: &str) -> EntryAt {
        EntryAt {
            root: RootAt(root(weave)),
            name: name.to_owned(),
        }
    }

    fn marker(weave: &Weave) -> FileAt {
        FileAt::Own(
            WorkweaveMarker::path_in(&root(weave))
                .only_rwv_writes()
                .unwrap(),
        )
    }

    fn ready() -> (tempfile::TempDir, Weave) {
        let (dir, weave) = made();
        make(&weave);
        (dir, weave)
    }

    /// A root with a marker, a checkout, the place of one somebody removed, a clone, a
    /// file, links and two folders in it.
    pub(in crate::writer) fn make(weave: &Weave) {
        let root = root(weave);
        for folder in ["scratch/in/deep", "copied/in/deep", "copied/empty"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        for file in ["scratch/in/deep/out", "copied/in/deep/out", "plain", "dump"] {
            std::fs::write(root.join(file), "ours").unwrap();
        }
        #[cfg(unix)]
        for (name, to) in LINKS {
            std::os::unix::fs::symlink(to, root.join(name)).unwrap();
        }
        let text = serde_json::to_vec(&weave.marker(&weave.dir)).unwrap();
        std::fs::write(marker(weave).path(), text).unwrap();
        for ((branch, at), name) in Weave::IN_A_ROOT.into_iter().zip([SIDE, GONE]) {
            assert_eq!(at, format!("seat-of-its-own/{name}"));
            let side = root.join(name);
            let args = ["worktree", "add", "-q", "-b", branch];
            let to = [side.to_str().unwrap(), "refs/x/two"];
            git(&weave.dir.join("b"), &[&args[..], &to].concat());
        }
        let gone = root.join(GONE);
        weave.stage_what_only_it_has(&gone);
        std::fs::remove_dir_all(gone).unwrap();
        let own = root.join(CLONE);
        std::fs::create_dir_all(&own).unwrap();
        git(&own, &["init", "-q", "--template="]);
        std::fs::write(own.join("ignored"), "own").unwrap();
        git(&root, &["init", "-q", "--bare", "--template=", JJS]);
        let c = weave.dir.join("c");
        let add = ["submodule", "-q", "add", c.to_str().unwrap(), "sub"];
        let allow = ["-c", "protocol.file.allow=always"];
        git(&root.join(SIDE), &[&allow[..], &add].concat());
        git(&root.join(SIDE), &["commit", "-q", "-m", "sub"]);
        write_objects(weave, "there");
    }

    /// In each store that goes: git gives one that is there already a new time.
    pub(in crate::writer) fn write_objects(weave: &Weave, text: &str) {
        let file = weave.dir.join("text");
        std::fs::write(&file, text).unwrap();
        for store in [SUB, CLONE, JJS] {
            let args = ["hash-object", "-w", file.to_str().unwrap()];
            git(&root(weave).join(store), &args);
        }
        std::fs::remove_file(file).unwrap();
    }

    pub(in crate::writer) fn takes_all(
        weave: &Weave,
        now: &Snapshot<'_>,
        draft: &mut Draft<CommitId>,
    ) {
        let at = |name: &str| CheckoutAt(root(weave).join(name));
        let none = BTreeSet::new();
        let side = now.checkout_that_goes(&at(SIDE), &weave.store("b"), &none);
        draft.takes_checkout_away(side.unwrap());
        let gone = now.record_that_goes(&at(GONE), &weave.store("b"));
        draft.takes_record_away(gone.unwrap());
        for (branch, _) in Weave::IN_A_ROOT {
            draft.moves(weave.branch("b", branch), None);
        }
        let own = now.clone_that_goes(&at(CLONE), &none, &[]);
        draft.takes_whole_away(own.unwrap());
        draft.writes(marker(weave), None);
        draft.writes(FileAt::AtRoot(named(weave, "plain")), None);
        #[cfg(unix)]
        for (name, _) in LINKS {
            draft.writes(FileAt::AtRoot(named(weave, name)), None);
        }
        for (name, held_by) in [
            ("scratch", HeldBy::Repositories),
            ("copied", HeldBy::AnythingInIt),
            ("dump", HeldBy::AnythingInIt),
        ] {
            let goes = now.entry_that_goes(&named(weave, name), held_by);
            draft.takes_whole_away(goes.unwrap());
        }
        draft.takes_root_away(RootAt(root(weave)));
    }

    /// With an object written again once it's made, as a look at a clone of jj's does.
    pub(in crate::writer) fn plan(weave: &Weave) -> Plan {
        let now = weave.writer().snapshot();
        let plan = weave.plan(|draft| takes_all(weave, &now, draft));
        write_objects(weave, "there");
        plan
    }

    /// As [`plan`], and it goes back where it's cut short.
    #[cfg(unix)]
    pub(in crate::writer) fn plan_that_goes_back(weave: &Weave) -> Plan {
        let now = weave.writer().snapshot();
        weave.plan(|draft| {
            takes_all(weave, &now, draft);
            draft.goes_back_where_cut_short();
        })
    }

    struct Before<F: Fn(&str)>(F);

    impl<F: Fn(&str)> SeesEach for Before<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {}
    }

    fn written(weave: &Weave, plan: &Plan, deed: impl Fn(&str)) -> Ended {
        let watch = Before(deed);
        let went = weave.watched(&watch).write(plan, &weave.typed("write"));
        let ended = went.this.unwrap().unwrap();
        let mut told = ended.told.iter();
        assert!(told.all(|it| it.became == Became::Written), "{ended:?}");
        assert_eq!(ended.still_aside, Vec::<PathBuf>::new());
        assert_eq!(ended.file_stays, None);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        ended
    }

    fn names(ended: &Ended) -> Vec<String> {
        let left = ended.left.iter();
        left.map(|left| format!("{}: {}", left.thing, left.why))
            .collect()
    }

    #[test]
    fn a_root_goes_with_the_last_thing_in_it() {
        let (_dir, weave) = ready();
        let ended = written(&weave, &plan(&weave), |_| {});
        assert_eq!(names(&ended), Vec::<String>::new());
        assert!(!root(&weave).exists());
    }

    #[test]
    fn a_root_stays_with_what_somebody_put_there_on_the_way_and_is_named() {
        for theirs in ["theirs", "github/one/theirs"] {
            let (_dir, weave) = ready();
            let theirs = root(&weave).join(theirs);
            let ended = written(&weave, &plan(&weave), |what| {
                if what == "move what stands at a root" {
                    std::fs::write(&theirs, "theirs").unwrap();
                }
            });
            assert_eq!(std::fs::read(&theirs).unwrap(), b"theirs");
            let left = names(&ended);
            let [root_stays] = &left[..] else {
                panic!("{left:?}");
            };
            assert!(root_stays.contains("seat-of-its-own at"), "{root_stays}");
            assert!(root_stays.contains("is in it"), "{root_stays}");
            let stands = |name: &str| root(&weave).join(name).exists();
            assert!(!["scratch", "copied", "dump", "plain", "link", SIDE, CLONE]
                .into_iter()
                .any(stands));
        }
    }

    /// As on Windows, where no folder goes that a program stands in.
    #[cfg(unix)]
    #[test]
    fn a_root_that_cant_be_removed_stays_empty_and_is_named_and_nothing_is_taken_back() {
        use std::os::unix::fs::PermissionsExt;
        struct Refuses<'w>(&'w Weave, std::cell::Cell<bool>);
        impl Refuses<'_> {
            fn has(&self, mode: u32) {
                let mode = std::fs::Permissions::from_mode(mode);
                std::fs::set_permissions(&self.0.dir, mode).unwrap();
            }
        }
        impl SeesEach for Refuses<'_> {
            fn before(&self, _: usize, what: &str, _: &[u32]) {
                if what == "clear the folders it leaves empty" {
                    self.has(0o555);
                    self.1.set(true);
                }
            }
            fn after(&self, _: usize) {
                if self.1.replace(false) {
                    self.has(0o755);
                }
            }
        }
        let (_dir, weave) = ready();
        let plan = plan_that_goes_back(&weave);
        let watch = Refuses(&weave, std::cell::Cell::default());
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        let ended = went.this.unwrap().unwrap();
        let mut told = ended.told.iter();
        assert!(told.all(|it| it.became == Became::Written), "{ended:?}");
        let left = names(&ended);
        assert!(
            left.len() == 1 && left[0].contains("it's empty and can't be removed"),
            "{left:?}"
        );
        assert_eq!(std::fs::read_dir(root(&weave)).unwrap().count(), 0);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        let next = weave.plan(|draft| {
            let text = crate::writer::on_disk::sample::text("next");
            draft.writes(weave.file("changes"), text);
        });
        let next = weave.writer().write(&next, &weave.typed("write"));
        assert!(next.before.is_empty(), "{next:?}");
    }

    /// Each once it's planned, and once all lies aside.
    #[test]
    fn a_new_object_or_an_edit_in_a_submodule_has_what_it_is_in_stay_and_is_named() {
        // Beside what has the text "there".
        let object = "objects/c7/3456789012345678901234567890123456789a";
        let of_sub = "../b/.git/worktrees/in-root/modules/sub";
        for (goes, file) in [
            (SIDE, format!("{SUB}/f")),
            (SIDE, format!("{of_sub}/{object}")),
            (CLONE, format!("{CLONE}/.git/{object}")),
            ("scratch", format!("{JJS}/{object}")),
        ] {
            let (_dir, weave) = ready();
            let plan = plan(&weave);
            let save = |at: &PathBuf| {
                std::fs::create_dir_all(at.parent().unwrap()).unwrap();
                std::fs::write(at, "theirs").unwrap();
            };
            save(&root(&weave).join(&file));
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            let Err(NotWritten::Moved(why)) = went else {
                panic!("{file}: {went:?}");
            };
            assert!(why.iter().any(|why| why.contains(goes)), "{file}: {why:?}");

            let (_dir, weave) = ready();
            let plan = self::plan(&weave);
            let watch = Before(|what: &str| {
                if what == "move the refs" {
                    let lies = weave.asides().into_iter().map(|at| at.join("old"));
                    let places = lies.map(|old| match file.starts_with("..") {
                        true => root(&weave).join(&file),
                        false => old.join("seat-of-its-own").join(&file),
                    });
                    let mut places = places.filter(|at| at.ancestors().nth(3).unwrap().exists());
                    save(&places.next().unwrap());
                }
            });
            let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
            let ended = went.this.unwrap().unwrap();
            let left = ended.told.iter().filter_map(|it| match &it.became {
                Became::Left(why) => Some(format!("{}: {why}", it.thing)),
                _ => None,
            });
            let aside = ended.still_aside.iter().map(|at| at.display().to_string());
            let left: Vec<String> = left.chain(aside).collect();
            assert!(
                left.len() == 1 && left[0].contains(goes),
                "{file}: {left:?}"
            );
            let is_theirs = |at: &PathBuf| std::fs::read(at).unwrap() == b"theirs";
            let theirs = below(&weave.dir).into_iter().filter(is_theirs);
            assert_eq!(theirs.count(), 1, "{file}");
        }
    }

    #[test]
    fn an_undo_brings_a_root_and_its_checkouts_back_and_names_what_is_gone_for_good() {
        let (_dir, weave) = ready();
        let plan = plan(&weave);
        written(&weave, &plan, |_| {});
        let kept = weave.writer().finished(&weave.store("a")).unwrap();
        let undo = weave.writer().taking_back(kept[0].as_ref().unwrap());
        let undo = undo.unwrap().unwrap();
        let left: Vec<_> = undo.left().iter().map(|left| &left.why).collect();
        let for_good = left.iter().filter(|why| why.contains("for good"));
        assert_eq!((left.len(), for_good.count()), (6, 4), "{left:?}");
        assert!(left.iter().any(|why| why.contains("git doesn't have")));
        let went = weave.writer().write(&undo, &weave.typed("undo"));
        went.this.unwrap().unwrap();
        let root = root(&weave);
        let on = git(&root.join(SIDE), &["symbolic-ref", "--short", "HEAD"]);
        assert_eq!(on, "in-root");
        assert!(marker(&weave).path().is_file());
        #[cfg(unix)]
        for (name, to) in LINKS {
            let leads = std::fs::read_link(root.join(name)).unwrap();
            assert_eq!(leads, PathBuf::from(to), "{name}");
        }
        let gone = [CLONE, "scratch", "copied", "dump", "plain"];
        assert!(!gone.into_iter().any(|name| root.join(name).exists()));
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_in_what_comes_or_goes_is_refused_beside_it_by_whichever_way_it_is_named() {
        use crate::plan::linked::{NewCheckout, On};
        use crate::whose::change::PathAt;
        let (_dir, weave) = ready();
        let now = weave.writer().snapshot();
        let below = |folder: &str, name: &str| {
            FileAt::AtRoot(EntryAt {
                root: RootAt(root(&weave).join(folder)),
                name: name.to_owned(),
            })
        };
        let tracked = |checkout: &str, name: &'static str| {
            FileAt::InCheckout(PathAt {
                checkout: CheckoutAt(root(&weave).join(checkout)),
                path: name.into(),
            })
        };
        for at in [
            tracked(SIDE, "f"),
            tracked("around/in-root", "f"),
            below("", "github/one/gone/f"),
            below("around", "gone/f"),
            below("", "github/one/new/f"),
            below("around", "new/f"),
            tracked(CLONE, "ignored"),
            below("", "copied/in/deep/out"),
        ] {
            let planned = planned(&now, &|_, mut draft: Draft<CommitId>| {
                takes_all(&weave, &now, &mut draft);
                draft.makes_checkout(NewCheckout {
                    at: CheckoutAt(root(&weave).join("github/one/new")),
                    on: On::None(weave.store("b"), weave.commit("b", "one")),
                    bit: crate::vcs::WriteBit::Writable,
                    submodules: false,
                });
                let text = crate::writer::on_disk::sample::text("new");
                draft.writes(at.clone(), text);
                Ok(Planned::Plan(draft))
            });
            let Planned::Refused(why) = planned.unwrap() else {
                panic!("{at}");
            };
            let goes_with_it = ["made or taken away whole", "goes with the other's folder"];
            let is_named = goes_with_it.iter().any(|said| why.contains(said));
            assert!(is_named, "{at}: {why}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn what_a_link_says_is_known_after_a_plan_that_changes_what_it_leads_into() {
        use crate::plan::{planned_after, Content};
        let (_dir, weave) = ready();
        let now = weave.writer().snapshot();
        let first = weave.plan(|draft| {
            let at = CheckoutAt(root(&weave).join(SIDE));
            let none = BTreeSet::new();
            let side = now.checkout_that_goes(&at, &weave.store("b"), &none);
            draft.takes_checkout_away(side.unwrap());
            let own = CheckoutAt(root(&weave).join(CLONE));
            let own = now.clone_that_goes(&own, &none, &[]);
            draft.takes_whole_away(own.unwrap());
            let gone = CheckoutAt(root(&weave).join(GONE));
            let gone = now.record_that_goes(&gone, &weave.store("b"));
            draft.takes_record_away(gone.unwrap());
        });
        let after = planned_after(&now.after(&first), &|now, draft: Draft<CommitId>| {
            for (name, to) in LINKS {
                let says = now.content_of(&FileAt::AtRoot(named(&weave, name)))?;
                assert_eq!(says, Some(Content::Link(to.into())), "{name}");
            }
            Ok(Planned::Plan(draft))
        });
        assert!(matches!(after, Ok(Planned::Plan(_))), "{:?}", after.err());
    }

    #[test]
    fn a_root_goes_only_with_what_goes_and_beside_no_other_change_in_it() {
        let (_dir, weave) = ready();
        let now = weave.writer().snapshot();
        let refused = |root: PathBuf, draws: &dyn Fn(&mut Draft<CommitId>)| {
            let planned = planned(&now, &|_, mut draft| {
                draws(&mut draft);
                draft.takes_root_away(RootAt(root.clone()));
                Ok(Planned::Plan(draft))
            });
            match planned.unwrap() {
                Planned::Refused(why) => why,
                other => panic!("{other:?}"),
            }
        };
        for at in [root(&weave), weave.dir.join("isn't there")] {
            let nothing = refused(at, &|_| {});
            assert!(nothing.contains("goes only with something"), "{nothing}");
        }
        let comes = refused(root(&weave), &|draft| {
            let at = FileAt::AtRoot(named(&weave, "new"));
            draft.writes(at, crate::writer::on_disk::sample::text("new"));
        });
        assert!(comes.contains("can't be changed in one go"), "{comes}");
        assert!(root(&weave).join("plain").exists());
    }
}
