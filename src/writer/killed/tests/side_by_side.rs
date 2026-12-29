//! A run killed with several checkouts under way, as every command makes them.
//! Where it is then is a state that the test holds, and no number of an effect.

#[cfg(test)]
mod tests {
    use super::super::*;
    use nix::sys::signal::{kill, killpg, Signal};
    use nix::unistd::Pid;
    use std::os::unix::process::{CommandExt, ExitStatusExt};

    const LAYS: &str = "RWV_TEST_WRITER_LAYS";
    /// Of the plan that is laid, in its order.
    const CLONES: [&str; 3] = ["a", "b", "keeps"];

    /// Stands before git, and waits before it has a store keep a checkout and before
    /// it writes the files of one, each time for as long as the test holds it there.
    const HOLDS: &str = r#"#!/bin/sh
PATH=${PATH#*:}
case " $* " in
  *" worktree add "*) does=add ;;
  *" checkout-index "*) does=fill ;;
  *) exec git "$@" ;;
esac
one="${0%/*}/$does-${PWD##*/}"
echo $$ > "$one.new" && mv "$one.new" "$one.runs"
while [ -e "$one.holds" ]; do sleep 0.02; done
git "$@"
went=$?
rm -f "$one.runs"
exit $went
"#;

    #[test]
    fn plays_one_that_lays() {
        let Ok(dir) = std::env::var(LAYS) else {
            return;
        };
        let weave = Weave {
            dir: PathBuf::from(dir),
        };
        let plan = plan_named(&weave, BESIDE_THE_WEAVE);
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        panic!("it was to be killed: {went:?}");
    }

    fn wait_until(what: &str, is_so: impl Fn() -> bool) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(120);
        while !is_so() {
            assert!(std::time::Instant::now() < until, "never: {what}");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Kill a run in which `kept` stores have a record of what is made for them and
    /// each git is held: that of the other stores before the record.
    fn killed_with(template: &Weave, kept: usize, dies: Dies) {
        let at = format!("{kept} of {} have a record, {dies:?} dies", CLONES.len());
        let dir = crate::tempdir().unwrap();
        let case = Case::of(template, dir.path(), BESIDE_THE_WEAVE, dies);
        let held = dir.path().join("held");
        std::fs::create_dir(&held).unwrap();
        crate::write_executable(&held.join("git"), HOLDS);
        let waits: Vec<String> = CLONES
            .iter()
            .enumerate()
            .map(|(n, clone)| format!("{}-{clone}", if n < kept { "fill" } else { "add" }))
            .collect();
        for one in &waits {
            std::fs::write(held.join(format!("{one}.holds")), "").unwrap();
        }
        let name = concat!(module_path!(), "::plays_one_that_lays");
        let name = name.split_once("::").unwrap().1;
        let path = format!("{}:{}", held.display(), std::env::var("PATH").unwrap());
        let mut child = crate::test_env::command(std::env::current_exe().unwrap())
            .args(["--exact", name, "--test-threads=1", "--nocapture"])
            .env("TMPDIR", dir.path())
            .env("PATH", path)
            .env(LAYS, &case.weave.dir)
            .process_group(0)
            .spawn()
            .unwrap();
        let runs = |one: &String| held.join(format!("{one}.runs"));
        wait_until(&at, || waits.iter().all(|one| runs(one).exists()));
        let recorded = CLONES.map(|clone| {
            let list = ["worktree", "list", "--porcelain"];
            git(&case.weave.dir.join(clone), &list).contains("/.rwv-")
        });
        assert_eq!(recorded.iter().filter(|is| **is).count(), kept, "{at}");
        let pids = waits.iter().map(|one| std::fs::read_to_string(runs(one)));
        let pids: String = pids.map(Result::unwrap).collect();
        std::fs::write(case.dir.join(GIT), pids).unwrap();
        let own = Pid::from_raw(i32::try_from(child.id()).unwrap());
        match dies {
            Dies::Rwv => kill(own, Signal::SIGKILL).unwrap(),
            Dies::GitToo => killpg(own, Signal::SIGKILL).unwrap(),
        }
        assert_eq!(child.wait().unwrap().signal(), Some(9), "{at}");
        assert_eq!(case.weave.entry_files(), Vec::<PathBuf>::new(), "{at}");
        // Where its gits live on they do their work only now.
        for one in &waits {
            std::fs::remove_file(held.join(format!("{one}.holds"))).unwrap();
        }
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
}
