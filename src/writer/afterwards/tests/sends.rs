//! What a caller says of a send and hears of it: the folder it runs in, what was
//! said, when each begins and ends, and how many are on their way at once.

#[cfg(test)]
mod tests {
    use super::super::*;
    use crate::writer::on_disk::sample::until;

    fn hook(at: &Path, script: &str) {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        crate::write_executable(at, format!("#!/bin/sh\n{script}\n"));
    }

    fn before_a_push(weave: &Weave, clone: &str, script: &str) {
        hook(&weave.store(clone).0.join("hooks/pre-push"), script);
    }

    fn of_three() -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), &[]);
        (dir, weave.with_remotes_of(&["a", "b", "c"]))
    }

    /// To a new branch, and no other there has that commit.
    fn sends_new(weave: &Weave, clone: &str, draft: &mut Draft<CommitId>, only_if: Vec<Ground>) {
        let to = Sent::OnTop(weave.commit(clone, "apart"));
        draft.sends(weave.at_origin(clone, "made"), to, None, clone, only_if);
    }

    /// By a name of the store that isn't the one a plan has for it.
    fn has_it(weave: &Weave, clone: &str) -> Ground {
        Ground::Has {
            store: StoreAt(weave.dir.join("notes/..").join(clone).join(".git")),
            remote: crate::vcs::RemoteHandle::new("origin"),
            commit: weave.commit(clone, "apart"),
        }
    }

    /// Hears each act by its line, which is the clone it's of.
    #[derive(Default)]
    struct Hears<'f> {
        heard: RefCell<Vec<String>>,
        then: Option<&'f dyn Fn(&str)>,
    }

    impl Hears<'_> {
        fn hears(&self, what: String) {
            self.heard.borrow_mut().push(what.clone());
            if let Some(then) = self.then {
                then(&what);
            }
        }
    }

    impl Watch for Hears<'_> {
        fn before(&self, _: usize, _: &str, _: &[u32]) {}

        fn after(&self, _: usize) {}

        fn begins(&self, act: &Act) {
            self.hears(format!("{} begins", act.by_hand));
        }

        fn ends(&self, after: &After) {
            let how = match after.did {
                Did::Done => "is done",
                Did::Not(_) => "is not",
                Did::HeldBack(_) => "is held back",
                Did::Unknown(_) => "is unknown",
            };
            self.hears(format!("{} {how}", after.act.by_hand));
        }
    }

    fn write_at_once(weave: &Weave, watch: &dyn Watch, at_once: usize, plan: &Plan) -> Ended {
        let writer = Writer {
            sends_at_once: at_once,
            ..weave.watched(watch)
        };
        write(&writer, weave, plan)
    }

    #[test]
    fn a_hook_before_a_push_looks_at_the_checkout_the_act_names() {
        let (_dir, weave) = made(&[]);
        // A path in it is looked for from wherever git runs.
        let url = weave.origin("a");
        let url = ["config", "remote.origin.url", url.to_str().unwrap()];
        git(&weave.dir.join("a"), &url);
        let says = "echo \"in $(git rev-parse --show-toplevel) at $(git rev-parse HEAD)\"";
        before_a_push(&weave, "a", says);
        let own = CheckoutAt(weave.dir.join("a"));
        let sides = [
            ("on", Some(weave.member()), weave.member()),
            ("made", None, own),
        ];
        for (name, run_in, sees) in sides {
            let plan = weave.plan(|draft| {
                let to = Sent::OnTop(weave.commit("a", "two"));
                let at = weave.at_origin("a", name);
                draft.sends(at, to, run_in.clone(), "type it", Vec::new());
            });
            let ended = write(&weave.writer(), &weave, &plan);
            assert_eq!(ended.owed().count(), 0, "{:?}", ended.afterwards);
            let top = git(&sees.0, &["rev-parse", "--show-toplevel"]);
            let head = git(&sees.0, &["rev-parse", "HEAD"]);
            let words = &ended.afterwards[0].said.words;
            assert!(words.contains(&format!("in {top} at {head}\n")), "{words}");
        }
    }

    #[test]
    fn nothing_is_sent_from_a_checkout_of_another_store() {
        let (_dir, weave) = made(&[]);
        let plan = weave.plan(|draft| {
            let others = Some(CheckoutAt(weave.dir.join("b")));
            let at = weave.at_origin("a", "gone");
            draft.sends(at, Sent::Gone, others, "type it", Vec::new());
        });
        // So that git there would take the lease for met.
        let (a, b) = (weave.commit("a", "two"), weave.origin("b"));
        let objects = weave.store("a").0.join("objects");
        let info = b.join("objects/info");
        std::fs::create_dir_all(&info).unwrap();
        std::fs::write(info.join("alternates"), format!("{}\n", objects.display())).unwrap();
        git(&b, &["update-ref", "refs/heads/gone", a.as_str()]);
        let told = why(&write(&weave.writer(), &weave, &plan));
        assert!(told[0].contains("it's no checkout of"), "{told:?}");
        for clone in ["a", "b"] {
            assert_eq!(weave.origin_has(clone, "gone"), Some(a.to_string()));
        }
    }

    #[test]
    fn what_hooks_and_the_remote_said_comes_back_with_the_tags_that_went_along() {
        let (_dir, weave) = made(&[]);
        let a = weave.dir.join("a");
        git(&a, &["config", "push.followTags", "true"]);
        git(&a, &["tag", "-a", "-m", "v1", "v1", "refs/x/two"]);
        let says = "echo on stdout\necho on stderr >&2\n\
                    echo https://u:secret@host/x && echo https://u:secret@host/x >&2";
        before_a_push(&weave, "a", says);
        hook(
            &weave.origin("a").join("hooks/post-receive"),
            "echo of the remote",
        );
        let two = weave.commit("a", "two");
        let plan = sends(&weave, "on", Sent::OnTop(two));
        let ended = write(&weave.writer(), &weave, &plan);
        let after = &ended.afterwards[0];
        assert_eq!(after.did, Did::Done);
        for said in ["on stdout\n", "on stderr\n", "remote: of the remote"] {
            assert!(after.said.words.contains(said), "{said}: {after:?}");
        }
        assert!(!after.said.words.contains("refs/heads/on"), "{after:?}");
        let hidden = after.said.words.matches("https://***@host/x\n");
        assert_eq!(hidden.count(), 2, "{after:?}");
        let tags = &after.said.tags;
        assert!(tags.contains(&"v1".to_owned()), "{tags:?}");

        before_a_push(&weave, "a", &format!("{says}\nexit 1"));
        let three = weave.commit("a", "three");
        let plan = sends(&weave, "on", Sent::OnTop(three));
        let ended = write(&weave.writer(), &weave, &plan);
        let after = &ended.afterwards[0];
        assert_eq!(after.said.words, "on stdout\nhttps://***@host/x\n");
        assert_eq!(after.said.tags, Vec::<String>::new());
        let told = why(&ended);
        assert!(
            told[0].contains("on stderr\nhttps://***@host/x"),
            "{told:?}"
        );
        assert!(!told[0].contains("on stdout"), "{told:?}");
    }

    #[test]
    fn a_tag_that_the_remote_refuses_is_named() {
        let (_dir, weave) = made(&[]);
        let a = weave.dir.join("a");
        git(&a, &["config", "push.followTags", "true"]);
        git(&a, &["tag", "-a", "-m", "v1", "v1", "refs/x/two"]);
        let refuses = "case \"$1\" in refs/tags/v1) exit 1 ;; esac";
        hook(&weave.origin("a").join("hooks/update"), refuses);
        let plan = sends(&weave, "on", Sent::OnTop(weave.commit("a", "two")));
        let told = why(&write(&weave.writer(), &weave, &plan));
        assert!(told[0].contains("(hook declined) refs/tags/v1"), "{told:?}");
    }

    #[test]
    fn a_caller_hears_each_act_begin_and_end_one_after_the_other_without_a_word_of_its_own() {
        let (_dir, weave) = of_three();
        before_a_push(&weave, "b", "exit 1");
        let noted = |what: &str| {
            if let Some(done) = what.strip_suffix(" is done") {
                let entry = std::fs::read_to_string(&weave.entry_files()[0]).unwrap();
                let names = format!("\"by_hand\": \"{done}\"");
                assert!(!entry.contains(&names), "{what}: {entry}");
            }
        };
        let hears = Hears {
            then: Some(&noted),
            ..Hears::default()
        };
        let plan = weave.plan(|draft| {
            draft.runs(weave.tool("first"), "first", Vec::new());
            for clone in ["a", "b"] {
                sends_new(&weave, clone, draft, Vec::new());
            }
            sends_new(&weave, "c", draft, vec![has_it(&weave, "b")]);
        });
        let went = weave.watched(&hears).write(&plan, &weave.typed("write"));
        let ended = went.this.unwrap().unwrap();
        let heard = [
            "first begins",
            "first is done",
            "a begins",
            "a is done",
            "b begins",
            "b is not",
            "c is held back",
        ];
        assert_eq!(hears.heard.into_inner(), heard);
        let did = ended.afterwards.iter().map(|after| &after.did);
        let did: Vec<_> = did.collect();
        assert!(
            matches!(
                did[..],
                [Did::Done, Did::Done, Did::Not(_), Did::HeldBack(_)]
            ),
            "{did:?}"
        );
    }

    /// The first is let go once the two after it have ended, which a caller that
    /// heard of them only in their order would never say.
    #[test]
    fn sends_go_side_by_side_and_what_depends_on_them_waits() {
        let (dir, weave) = of_three();
        let let_go = dir.path().join("go");
        let waits = format!(
            "n=0\nwhile [ ! -e '{}' ]; do\nn=$((n + 1))\n[ $n -lt 3000 ] || exit 1\n\
             sleep 0.01\ndone",
            let_go.display()
        );
        before_a_push(&weave, "a", &waits);
        let ended = RefCell::new(BTreeSet::new());
        let lets_go = |what: &str| {
            if what.ends_with(" is done") {
                ended.borrow_mut().insert(what.to_owned());
                if ended.borrow().len() == 2 {
                    std::fs::write(&let_go, "").unwrap();
                }
            }
        };
        let hears = Hears {
            then: Some(&lets_go),
            ..Hears::default()
        };
        let plan = weave.plan(|draft| {
            for clone in ["a", "b", "c"] {
                sends_new(&weave, clone, draft, Vec::new());
            }
            let has = ["a", "b", "c"].map(|clone| has_it(&weave, clone));
            let to = Sent::OnTop(weave.commit("c", "two"));
            let at = weave.at_origin("c", "on");
            draft.sends(at, to, None, "last", has.to_vec());
        });
        let went = write_at_once(&weave, &hears, 3, &plan);
        assert_eq!(went.owed().count(), 0, "{:?}", went.afterwards);
        let order = went.afterwards.iter().map(|it| it.act.by_hand.as_str());
        assert_eq!(order.collect::<Vec<_>>(), ["a", "b", "c", "last"]);
        let heard = hears.heard.into_inner();
        assert_eq!(heard[..3], ["a begins", "b begins", "c begins"]);
        assert_eq!(heard[5..], ["a is done", "last begins", "last is done"]);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn no_more_go_at_once_than_the_caller_says_and_never_two_of_one_store() {
        let (_dir, weave) = of_three();
        let plan = weave.plan(|draft| {
            for clone in ["a", "b", "c"] {
                sends_new(&weave, clone, draft, Vec::new());
                let to = Sent::OnTop(weave.commit(clone, "two"));
                let at = weave.at_origin(clone, "on");
                draft.sends(at, to, None, clone, Vec::new());
            }
        });
        let at_work = RefCell::new(Vec::<String>::new());
        let most = Cell::new(0);
        let counts = |what: &str| {
            let mut at_work = at_work.borrow_mut();
            let (clone, how) = what.split_once(' ').unwrap();
            if how == "begins" {
                assert!(!at_work.iter().any(|one| one == clone), "{what}");
                at_work.push(clone.to_owned());
            } else {
                at_work.retain(|one| one != clone);
            }
            most.set(most.get().max(at_work.len()));
        };
        let hears = Hears {
            then: Some(&counts),
            ..Hears::default()
        };
        let ended = write_at_once(&weave, &hears, 2, &plan);
        assert_eq!(ended.owed().count(), 0, "{:?}", ended.afterwards);
        assert_eq!(most.get(), 2);
    }

    #[test]
    fn what_a_person_stops_waits_for_those_on_their_way_and_begins_no_other() {
        let (dir, weave) = of_three();
        let began = dir.path().join("began");
        before_a_push(&weave, "a", &format!("touch '{}'", began.display()));
        let is_stopped = Cell::new(false);
        let stops = |what: &str| {
            if what == "b begins" {
                until("the first is on its way", || began.exists());
                is_stopped.set(true);
            }
        };
        let hears = Hears {
            then: Some(&stops),
            ..Hears::default()
        };
        let plan = weave.plan(|draft| {
            for clone in ["a", "b", "c"] {
                sends_new(&weave, clone, draft, Vec::new());
            }
        });
        let writer = Writer {
            sends_at_once: 2,
            stopped: &|| is_stopped.get(),
            ..weave.watched(&hears)
        };
        let ended = write(&writer, &weave, &plan);
        let did = ended.afterwards.iter().map(|after| after.did.clone());
        let stopped = Did::Not("it was stopped".to_owned());
        assert_eq!(did.collect::<Vec<_>>(), [Did::Done, Did::Done, stopped]);
        assert_eq!(why(&ended).len(), 1);
    }
}
