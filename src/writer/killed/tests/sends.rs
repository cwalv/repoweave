//! A run killed as it sends to several remotes side by side: whenever it says that
//! one begins or has ended, and while three are at work.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::plan::afterwards::{Act, Ground, Sent};
    use crate::vcs::RemoteHandle;
    use crate::writer::afterwards::{After, Did};
    use crate::writer::on_disk::sample::until;
    use std::collections::BTreeSet;
    use std::io::Read;
    use std::os::unix::process::ExitStatusExt;

    const SENDS_IN: &str = "RWV_TEST_WRITER_SENDS_IN";
    const MEMBERS: [&str; 3] = ["a", "b", "c"];
    const LAST: &str = "last";

    /// A branch of each of [`MEMBERS`], and one that hangs on what each of them sends.
    pub(in super::super) fn plan(weave: &Weave) -> Plan {
        weave.plan(|draft| {
            let sends = |clone: &str, name: &str, to: &str, by_hand: &str, only_if| {
                let to = Sent::OnTop(weave.commit(clone, to));
                (
                    weave.at_origin(clone, name),
                    to,
                    by_hand.to_owned(),
                    only_if,
                )
            };
            let has = |clone: &str| Ground::Has {
                store: weave.store(clone),
                remote: RemoteHandle::new("origin"),
                commit: weave.commit(clone, "apart"),
            };
            let members = MEMBERS.map(|clone| sends(clone, "made", "apart", clone, Vec::new()));
            let last = sends("c", "on", "two", LAST, MEMBERS.map(has).to_vec());
            for (at, to, by_hand, only_if) in members.into_iter().chain([last]) {
                draft.sends(at, to, None, &by_hand, only_if);
            }
        })
    }

    /// Notes each word of the writer, and dies at the one numbered `at`.
    struct Notes {
        dir: PathBuf,
        at: usize,
        heard: RefCell<Vec<String>>,
    }

    impl Notes {
        fn hears(&self, what: String) {
            let mut heard = self.heard.borrow_mut();
            heard.push(what);
            std::fs::write(self.dir.join("heard"), heard.join("\n")).unwrap();
            if heard.len() == self.at {
                kill(std::process::id());
            }
        }
    }

    impl Watch for Notes {
        fn before(&self, _: usize, _: &str, _: &[u32]) {}

        fn after(&self, _: usize) {}

        fn begins(&self, act: &Act) {
            self.hears(format!("begins {}", act.by_hand));
        }

        fn ends(&self, after: &After) {
            assert_eq!(after.did, Did::Done, "{after}");
            self.hears(format!("ends {}", after.act.by_hand));
        }
    }

    #[test]
    fn plays_one_that_sends_side_by_side() {
        let Ok(dir) = std::env::var(SENDS_IN) else {
            return;
        };
        let dir = PathBuf::from(dir);
        let weave = Weave {
            dir: dir.join("weave"),
        };
        let watch = Notes {
            at: std::env::var(STOP).unwrap().parse().unwrap(),
            dir: dir.clone(),
            heard: RefCell::default(),
        };
        let writer = Writer {
            sends_at_once: MEMBERS.len(),
            ..weave.watched(&watch)
        };
        let went = writer.write(&plan(&weave), &weave.typed("write"));
        assert_eq!(went.this.unwrap().unwrap().owed().count(), 0);
        std::fs::write(dir.join(OUTCOME), "written").unwrap();
    }

    fn child(case: &Case, stop: usize) -> std::process::Command {
        let name = concat!(module_path!(), "::plays_one_that_sends_side_by_side");
        let name = name.split_once("::").unwrap().1;
        let mut child = crate::test_env::command(std::env::current_exe().unwrap());
        child
            .args(["--exact", name, "--test-threads=1", "--nocapture"])
            .env("TMPDIR", &case.dir)
            .env(SENDS_IN, &case.dir)
            .env(STOP, stop.to_string());
        child
    }

    /// Each remote notes what it takes, once `first` has run there.
    fn template(first: impl Fn(&str) -> String) -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("template"), &[]).with_remotes_of(&MEMBERS);
        for clone in MEMBERS {
            let hooks = weave.origin(clone).join("hooks");
            std::fs::create_dir_all(&hooks).unwrap();
            let script = format!("#!/bin/sh\n{}cat >> received\n", first(clone));
            crate::write_executable(&hooks.join("pre-receive"), script);
        }
        (dir, weave)
    }

    fn received(case: &Case) -> Vec<String> {
        let noted = MEMBERS.map(|clone| {
            let noted = case.weave.origin(clone).join("received");
            let noted = std::fs::read_to_string(noted).unwrap_or_default();
            let lines = noted.lines().map(|line| format!("{clone} {line}"));
            lines.collect::<Vec<_>>()
        });
        noted.concat()
    }

    /// Run `child` until it and every process it started, which hold the end of a pipe
    /// that it was given, are gone.
    fn to_the_last(mut child: std::process::Command) -> std::process::Output {
        use nix::fcntl::{fcntl, FcntlArg, FdFlag};
        let (mut ends, held) = std::io::pipe().unwrap();
        fcntl(&held, FcntlArg::F_SETFD(FdFlag::empty())).unwrap();
        let out = child.output().unwrap();
        drop(held);
        ends.read_to_end(&mut Vec::new()).unwrap();
        out
    }

    fn acts() -> Vec<String> {
        let all = MEMBERS.iter().chain([&LAST]);
        all.map(|it| (*it).to_owned()).collect()
    }

    fn is_done(case: &Case, of: &str) -> bool {
        let plan = plan(&case.weave);
        let mut acts = plan.afterwards().iter().map(|it| &it.act);
        case.weave
            .is_done(acts.find(|act| act.by_hand == of).unwrap())
    }

    /// The next command names all but `done`, each as not known, and sends nothing;
    /// once that was told nobody names any.
    fn the_next_names_all_but(case: &Case, done: &[String], at: &str) {
        let before = received(case);
        let writer = case.weave.writer();
        let went = case.weave.next(&writer);
        went.this.unwrap();
        let owed: Vec<&After> = went.before.iter().flat_map(Ended::owed).collect();
        let unknown = |after: &&After| matches!(after.did, Did::Unknown(_));
        assert!(owed.iter().all(unknown), "{at}: {owed:?}");
        let named: Vec<String> = owed.iter().map(|it| it.act.by_hand.clone()).collect();
        let mut left = acts();
        left.retain(|act| !done.contains(act));
        assert_eq!(named, left, "{at}");
        for ended in &went.before {
            writer.told(ended).unwrap();
        }
        let last = case.weave.next(&writer);
        last.this.unwrap();
        assert!(last.before.is_empty(), "{at}: {:?}", last.before);
        assert_eq!(received(case), before, "{at}: a later command sent");
        assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new(), "{at}");
    }

    #[test]
    fn a_kill_before_and_after_each_send_leaves_those_named_that_were_not_noted() {
        let (_dir, template) = template(|_| String::new());
        let all = 2 * acts().len();
        for stop in 1..=all + 1 {
            let at = format!("word {stop}");
            let dir = crate::tempdir().unwrap();
            let case = Case::of(&template, dir.path(), SENDS, Dies::Rwv);
            let out = to_the_last(child(&case, stop));
            let heard = std::fs::read_to_string(dir.path().join("heard")).unwrap();
            let of = |word: &str| -> Vec<String> {
                let of = heard.lines().filter_map(|line| line.strip_prefix(word));
                of.map(str::to_owned).collect()
            };
            let (began, ended) = (of("begins "), of("ends "));
            if stop > all {
                let said = String::from_utf8_lossy(&out.stderr);
                assert!(dir.path().join(OUTCOME).exists(), "{at}: {said}");
                assert_eq!(ended.len(), acts().len());
                assert_eq!(case.weave.left_by_rwv(), Vec::<PathBuf>::new());
                continue;
            }
            assert_eq!(out.status.signal(), Some(9), "{at}");
            let (done, others): (Vec<_>, Vec<_>) =
                acts().into_iter().partition(|of| is_done(&case, of));
            assert!(ended.iter().all(|of| done.contains(of)), "{at}: {done:?}");
            assert!(done.iter().all(|of| began.contains(of)), "{at}: {done:?}");
            if let Some(last) = heard.lines().last().unwrap().strip_prefix("begins ") {
                assert!(others.iter().any(|of| of == last), "{at}: {last}");
            }
            the_next_names_all_but(&case, &ended, &at);
            let took = received(&case);
            let once: BTreeSet<&String> = took.iter().collect();
            assert_eq!((took.len(), once.len()), (done.len(), done.len()), "{at}");
        }
    }

    /// What it began goes on by itself, and nobody waits for the answer.
    #[test]
    fn a_kill_with_three_at_work_leaves_all_named_and_none_is_sent_again() {
        let scratch = crate::tempdir().unwrap();
        let (began, go) = (
            |of: &str| scratch.path().join(of),
            scratch.path().join("go"),
        );
        let (_dir, template) = template(|clone| {
            format!(
                "touch '{}'\nn=0\nwhile [ ! -e '{}' ] && [ $n -lt 30000 ]; do\n\
                 n=$((n + 1))\nsleep 0.01\ndone\n",
                began(clone).display(),
                go.display()
            )
        });
        let dir = crate::tempdir().unwrap();
        let case = Case::of(&template, dir.path(), SENDS, Dies::Rwv);
        let mut child = child(&case, usize::MAX);
        let mut child = child.stdout(std::process::Stdio::null()).spawn().unwrap();
        until("three are at work", || {
            MEMBERS.iter().all(|clone| began(clone).exists())
        });
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!acts().iter().any(|of| is_done(&case, of)));
        the_next_names_all_but(&case, &[], "three at work");
        std::fs::write(&go, "").unwrap();
        until("the remotes took them", || {
            MEMBERS.iter().all(|of| is_done(&case, of))
        });
        assert!(!is_done(&case, LAST));
        assert_eq!(received(&case).len(), MEMBERS.len());
    }
}
