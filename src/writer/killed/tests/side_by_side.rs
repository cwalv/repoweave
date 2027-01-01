//! A run killed with several checkouts under way, as every command makes them.
//! Where it is then is a state that the test holds, and no number of an effect.

#[cfg(test)]
pub(super) mod tests {
    use super::super::*;
    use crate::plan::linked::On;
    use crate::vcs::{RawRefName, WriteBit};
    use crate::whose::change::{BranchAt, CheckoutAt};
    use nix::sys::signal::{kill, killpg, Signal};
    use nix::unistd::Pid;
    use std::os::unix::process::{CommandExt, ExitStatusExt};

    const WRITES: &str = "RWV_TEST_WRITER_WRITES";
    const TAKES_BACK: &str = "RWV_TEST_WRITER_TAKES_BACK";
    /// Of the plan that is laid, in its order.
    const CLONES: [&str; 3] = ["a", "b", "keeps"];
    const SWITCH: [&str; 2] = ["a", "b"];

    /// Each of [`SWITCH`] to a new branch at another commit.
    pub(in super::super) fn switches(weave: &Weave) -> Plan {
        weave.plan(|draft| {
            for clone in SWITCH {
                let at = CheckoutAt(weave.dir.join(clone));
                let branch = BranchAt {
                    store: weave.store(clone),
                    branch: RawRefName::new("new"),
                };
                let on = On::New(branch, weave.commit(clone, "two"));
                let leaves = weave.head_of(&at, clone);
                draft.switches(at, leaves, on, WriteBit::Writable);
            }
        })
    }

    /// Stands before git, and waits before it has a store keep a checkout, before it
    /// writes the files of one, before it notes them in a new index or refreshes that,
    /// before it puts a checkout on its branch, and before it makes what holds a store's commits or has a ref hold that, each
    /// time for as long as the test holds it there.
    const HOLDS: &str = r#"#!/bin/sh
PATH=${PATH#*:}
case " $* " in
  *" worktree add "*) does=add ;;
  *" checkout-index "*) does=fill ;;
  *" update-index "*" --refresh "*) does=refresh ;;
  *" update-index "*) does=note ;;
  *" mktree "*) does=make ;;
  *" symbolic-ref -m "*) does=turn ;;
  *" update-ref "*"--stdin "*) does=hold ;;
  *) exec git "$@" ;;
esac
case "$does $GIT_INDEX_FILE" in
  note*/.rwv-*|refresh*/.rwv-*|add*|fill*|make*|hold*|turn*) ;;
  *) exec git "$@" ;;
esac
of="${PWD%/.git}"
one="${0%/*}/$does-${of##*/}"
[ -e "$one.holds" ] || exec git "$@"
echo $$ > "$one.new" && mv "$one.new" "$one.runs"
while [ -e "$one.holds" ]; do sleep 0.02; done
git "$@"
went=$?
rm -f "$one.runs"
exit $went
"#;

    #[test]
    fn plays_one_with_several_under_way() {
        let Ok(dir) = std::env::var(WRITES) else {
            return;
        };
        let weave = Weave {
            dir: PathBuf::from(dir),
        };
        let writer = weave.writer();
        let plan = match std::env::var_os(TAKES_BACK) {
            None => plan_named(&weave, &std::env::var(PLAN).unwrap()),
            Some(_) => {
                let entries = writer.finished(&weave.store("a")).unwrap();
                let last = entries[0].as_ref().unwrap();
                writer.taking_back(last).unwrap().unwrap()
            }
        };
        let went = writer.write(&plan, &weave.typed("write")).this;
        panic!("it was to be killed: {went:?}");
    }

    fn wait_until(what: &str, is_so: impl Fn() -> bool) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while !is_so() {
            assert!(std::time::Instant::now() < until, "never: {what}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Kill the run of `case` once every git in `waits` runs and is held, ask `then`
    /// how it is, and let the gits that live on do their work.
    fn killed_while(case: &Case, waits: &[String], at: &str, then: impl FnOnce()) {
        killed_once(case, &[], waits, at, || true, then);
    }

    /// As [`killed_while`], of a run that has `env` too, and not before it `is_so`.
    fn killed_once(
        case: &Case,
        env: &[(&str, &str)],
        waits: &[String],
        at: &str,
        is_so: impl Fn() -> bool,
        then: impl FnOnce(),
    ) {
        let held = case.dir.join("held");
        std::fs::create_dir(&held).unwrap();
        crate::write_executable(&held.join("git"), HOLDS);
        for one in waits {
            std::fs::write(held.join(format!("{one}.holds")), "").unwrap();
        }
        let name = concat!(module_path!(), "::plays_one_with_several_under_way");
        let name = name.split_once("::").unwrap().1;
        let path = format!("{}:{}", held.display(), std::env::var("PATH").unwrap());
        let mut child = crate::test_env::command(std::env::current_exe().unwrap())
            .args(["--exact", name, "--test-threads=1", "--nocapture"])
            .env("TMPDIR", &case.dir)
            .env("PATH", path)
            .env(WRITES, &case.weave.dir)
            .env(PLAN, &case.plan)
            .envs(env.iter().copied())
            .process_group(0)
            .spawn()
            .unwrap();
        let runs = |one: &String| held.join(format!("{one}.runs"));
        wait_until(at, || waits.iter().all(|one| runs(one).exists()) && is_so());
        let pids = waits.iter().map(|one| std::fs::read_to_string(runs(one)));
        let pids: String = pids.map(Result::unwrap).collect();
        std::fs::write(case.dir.join(GIT), pids).unwrap();
        let own = Pid::from_raw(i32::try_from(child.id()).unwrap());
        match case.dies {
            Dies::Rwv => kill(own, Signal::SIGKILL).unwrap(),
            Dies::GitToo => killpg(own, Signal::SIGKILL).unwrap(),
        }
        assert_eq!(child.wait().unwrap().signal(), Some(9), "{at}");
        then();
        for one in waits {
            std::fs::remove_file(held.join(format!("{one}.holds"))).unwrap();
        }
        if case.dies == Dies::Rwv {
            wait_until(at, || !waits.iter().any(|one| runs(one).exists()));
        }
    }

    /// Kill a run in which `kept` stores have a record of what is made for them and
    /// each git is held: that of the other stores before the record.
    fn killed_with(template: &Weave, kept: usize, dies: Dies) {
        let at = format!("{kept} of {} have a record, {dies:?} dies", CLONES.len());
        let dir = crate::tempdir().unwrap();
        let case = Case::of(template, dir.path(), BESIDE_THE_WEAVE, dies);
        let does = |n| if n < kept { "fill" } else { "add" };
        let waits = CLONES.iter().enumerate();
        let waits: Vec<_> = waits
            .map(|(n, clone)| format!("{}-{clone}", does(n)))
            .collect();
        killed_while(&case, &waits, &at, || {
            let recorded = CLONES.map(|clone| {
                let list = ["worktree", "list", "--porcelain"];
                git(&case.weave.dir.join(clone), &list).contains("/.rwv-")
            });
            assert_eq!(recorded.iter().filter(|is| **is).count(), kept, "{at}");
            assert_eq!(case.weave.entry_files(), Vec::<PathBuf>::new(), "{at}");
        });
        case.the_next_command_ends_it(&at);
        case.all_are(&Side::From, &at);
    }

    #[test]
    fn a_run_killed_with_several_checkouts_under_way_leaves_nothing_of_any() {
        if crate::parallel::resolve_jobs(None) < CLONES.len() {
            return crate::report_skip("this machine makes fewer checkouts at once");
        }
        in_files(|template| {
            for dies in [Dies::Rwv, Dies::GitToo] {
                for kept in 1..=CLONES.len() {
                    killed_with(template, kept, dies);
                }
            }
        });
    }

    #[test]
    fn a_run_killed_with_several_indexes_under_way_ends_on_one_side() {
        if crate::parallel::resolve_jobs(None) < SWITCH.len() {
            return crate::report_skip("this machine makes fewer indexes at once");
        }
        in_files(|template| {
            for dies in [Dies::Rwv, Dies::GitToo] {
                for (does, side) in [("note", Side::From), ("refresh", Side::To)] {
                    let at = format!("each git is to {does}, {dies:?} dies");
                    let dir = crate::tempdir().unwrap();
                    let case = Case::of(template, dir.path(), SEVERAL_SWITCH, dies);
                    let waits = SWITCH.map(|name| format!("{does}-{name}"));
                    killed_while(&case, &waits, &at, || {
                        let has_entry = !case.weave.entry_files().is_empty();
                        assert_eq!(has_entry, side == Side::To, "{at}");
                    });
                    case.the_next_command_ends_it(&at);
                    case.all_are(&side, &at);
                }
            }
        });
    }

    /// On the way there and on the way back: none of them turned, and then the first alone.
    #[test]
    fn a_run_killed_with_several_heads_under_way_has_each_go_on_from_where_it_is() {
        if crate::parallel::resolve_jobs(None) < SWITCH.len() {
            return crate::report_skip("this machine turns fewer checkouts at once");
        }
        let on = |case: &Case| {
            SWITCH.map(|name| {
                let at = case.weave.dir.join(name);
                git(&at, &["rev-parse", "--abbrev-ref", "HEAD"])
            })
        };
        let ways: [(&[(&str, &str)], Side); 2] =
            [(&[], Side::To), (&[(TAKES_BACK, "")], Side::From)];
        in_files(|template| {
            for dies in [Dies::Rwv, Dies::GitToo] {
                for ((env, side), held) in ways.iter().flat_map(|way| [(way, 2), (way, 1)]) {
                    let at = format!("{held} are to turn to {side:?}, {dies:?} dies");
                    let dir = crate::tempdir().unwrap();
                    let case = Case::of(template, dir.path(), SEVERAL_SWITCH, dies);
                    let was = on(&case);
                    if *side == Side::From {
                        let plan = plan_named(&case.weave, SEVERAL_SWITCH);
                        let typed = case.weave.typed("write");
                        case.weave.writer().write(&plan, &typed).this.unwrap();
                    }
                    let (before, waits) = (on(&case), &SWITCH[SWITCH.len() - held..]);
                    let waits: Vec<_> = waits.iter().map(|name| format!("turn-{name}")).collect();
                    let first_turns = || held == SWITCH.len() || on(&case)[0] != before[0];
                    killed_once(&case, env, &waits, &at, first_turns, || {
                        let now = on(&case);
                        let stay = [0, 1].map(|n| now[n] == before[n]);
                        assert_eq!(stay, [held == SWITCH.len(), true], "{at}");
                        assert_eq!(case.weave.entry_files().len(), 1, "{at}");
                    });
                    case.the_next_command_ends_it(&at);
                    case.all_are(side, &at);
                    let ends_as_it_was = on(&case) == was;
                    assert_eq!(ends_as_it_was, *side == Side::From, "{at}");
                }
            }
        });
    }

    #[test]
    fn several_checkouts_that_switch_killed_anywhere_all_end_on_one_side() {
        in_files(|template| {
            for dies in [Dies::Rwv, Dies::GitToo] {
                let stopped = killed_everywhere(template, SEVERAL_SWITCH, dies);
                assert!(stopped > 20, "{stopped} effects");
            }
        });
    }

    /// Of the stores "a" and "b" the first has its hold before the last one's.
    #[test]
    fn a_run_killed_among_the_holds_of_its_stores_leaves_what_others_hold() {
        if crate::parallel::resolve_jobs(None) < 2 {
            return crate::report_skip("this machine makes one store's hold at once");
        }
        let clones = ["a", "b"];
        in_files(|template| {
            let gone = clones.map(|clone| {
                let at = template.dir.join(clone);
                git(&at, &["checkout", "-q", "--detach"]);
                let tree = git(&at, &["rev-parse", "HEAD^{tree}"]);
                let commit = git(&at, &["commit-tree", &tree, "-m", "held by a run alone"]);
                git(&at, &["update-ref", "refs/heads/gone", &commit]);
                commit
            });
            git(&template.member().0, &["checkout", "-q", "--detach"]);
            let plan = template.plan(|draft| {
                for clone in clones {
                    draft.moves(template.branch(clone, "gone"), None);
                }
            });
            let typed = template.typed("write");
            template.writer().write(&plan, &typed).this.unwrap();
            for dies in [Dies::Rwv, Dies::GitToo] {
                for (waits, held) in [
                    (&["make-a", "make-b"][..], [false; 2]),
                    (&["hold-b"], [true, false]),
                ] {
                    let at = format!("{waits:?} wait, {dies:?} dies");
                    let dir = crate::tempdir().unwrap();
                    let case = Case::of(template, dir.path(), LONE, dies);
                    let holds = || {
                        clones
                            .map(|clone| case.weave.stands(clone, "refs/rwv/entries/log").unwrap())
                    };
                    let before = holds();
                    let waits: Vec<_> = waits.iter().map(|&one| one.to_owned()).collect();
                    let first_is_held = || !held[0] || holds()[0] != before[0];
                    killed_once(&case, &[], &waits, &at, first_is_held, || {
                        let now = holds();
                        assert_eq!([0, 1].map(|n| now[n] != before[n]), held, "{at}");
                        assert_eq!(case.weave.entry_files(), Vec::<PathBuf>::new(), "{at}");
                    });
                    case.the_next_command_ends_it(&at);
                    case.all_are(&Side::From, &at);
                    for (clone, commit) in clones.iter().zip(&gone) {
                        let at = case.weave.dir.join(clone);
                        git(&at, &["gc", "-q", "--prune=now"]);
                        git(&at, &["cat-file", "-e", commit]);
                    }
                    let write = case
                        .weave
                        .writer()
                        .write(&plan_named(&case.weave, LONE), &typed_in(&case.weave, "a"));
                    write.this.unwrap();
                    case.all_are(&Side::To, &at);
                }
            }
        });
    }
}
