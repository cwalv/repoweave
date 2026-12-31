//! A landing from a workweave whose project has taken the target in and whose
//! member has not. It refuses and names `rwv sync`; where somebody put the
//! member back, it offers what it offers for any pin put back.

use crate::common;
use common::scenario_runner::{self as runner, Exit, Scenario, Step};
use common::scenario_sandbox::{Repo, Sandbox, Seed};
use common::scenario_steps::{a, create, ww};
use repoweave::diagnosis::State;

const TAKES_IT_BACK: [&str; 2] = ["--allow-member-change local/remotes/lib", "rwv member pin"];

fn main_goes_on() -> Vec<Step> {
    vec![
        create("w"),
        Step::commit(&ww("w"), Repo::App, "w-app"),
        in_seat(&["lock", "--commit"]),
        Step::commit(&a(), Repo::Lib, "main-lib"),
        Step::rwv(&a(), &["lock", "--commit"]).expect(Exit::Succeeds),
    ]
}

fn in_seat(args: &[&str]) -> Step {
    Step::rwv(&ww("w"), args).expect(Exit::Succeeds)
}

fn synced() -> Vec<Step> {
    let mut steps = main_goes_on();
    steps.push(in_seat(&["sync"]).may_rewrite(&[Repo::App, Repo::Proj]));
    steps
}

/// The project alone is merged with main, by git, and keeps its own lock.
fn merged_by_hand() -> Vec<Step> {
    let mut steps = main_goes_on();
    let merge = ["merge", "-q", "--no-edit", "-s", "ours", "main"];
    steps.push(Step::git(&ww("w"), Repo::Proj, &merge));
    steps
}

struct Seat {
    sb: Sandbox,
    /// What main pins lib at.
    lib: String,
}

impl Seat {
    fn after(steps: Vec<Step>) -> Self {
        let sb = Sandbox::new(Seed::default().history("linear"));
        let scenario = Scenario {
            name: "a seat about to land",
            seed: Seed::default().history("linear"),
            steps,
        };
        runner::run_in(&sb, scenario).assert_green();
        let lib = pin_in(&sb, "main");
        Self { sb, lib }
    }

    fn rwv(&self, args: &[&str]) -> std::process::Output {
        self.sb.rwv(&self.sb.place_root(&ww("w")), args)
    }

    fn main_holds_its_pin(&self) -> bool {
        let is = pin_in(&self.sb, "main");
        let holds = ["merge-base", "--is-ancestor", &self.lib, &is];
        let main = self.sb.checkout(&a(), Repo::Lib);
        self.sb.git(&main, &holds).status.success()
    }
}

/// What `commit` of the project pins lib at.
fn pin_in(sb: &Sandbox, commit: &str) -> String {
    let main = sb.checkout(&a(), Repo::Proj);
    let lock = sb.git_ok(&main, &["show", &format!("{commit}:rwv.lock")]);
    let lock: serde_json::Value = serde_json::from_str(&lock).unwrap();
    let pin = &lock["repositories"][Repo::Lib.rel_path()]["version"];
    pin.as_str().unwrap().to_owned()
}

/// What each line that `said` offers gives rwv.
fn printed(said: &str) -> Vec<Vec<&str>> {
    let lines = said.lines().map(str::trim);
    assert!(
        !lines.clone().any(|line| line.starts_with("git ")),
        "{said}"
    );
    let lines = lines.filter_map(|line| line.strip_prefix("rwv "));
    let lines = lines.map(|line| line.split_whitespace().collect::<Vec<_>>());
    lines.filter(|line| !line[0].ends_with(':')).collect()
}

#[test]
fn a_member_the_project_went_past_is_brought_along_and_no_printed_line_takes_mains_pin_back() {
    let role = |repo: Repo| in_seat(&["member", "set-role", &repo.rel_path(), "fork"]);
    for changed in [None, Some(Repo::Docs), Some(Repo::Lib)] {
        let seat = || {
            let mut steps = merged_by_hand();
            steps.extend(changed.map(role));
            Seat::after(steps)
        };
        let first = seat();
        assert_ne!(pin_in(&first.sb, "proj--w"), first.lib);

        let said = common::cli::refused(&first.rwv(&["land"]), State::TargetNotTakenIn);

        for line in TAKES_IT_BACK {
            assert!(!said.contains(line), "{said}");
        }
        assert_eq!(pin_in(&first.sb, "main"), first.lib, "{said}");
        let lines = printed(&said);
        assert!(lines.contains(&vec!["sync"]), "{said}");
        for line in &lines {
            let seat = seat();
            let typed = common::cli::describe(&seat.rwv(line));
            assert!(seat.main_holds_its_pin(), "{line:?}: {typed}");
        }

        let synced = first.rwv(&["sync"]);
        assert!(synced.status.success(), "{synced:?}");
        let lib = Repo::Lib.rel_path();
        let mut land = vec!["land"];
        if changed == Some(Repo::Lib) {
            land.extend(["--allow-member-change", &lib]);
        }
        if changed != Some(Repo::Docs) {
            let landed = first.rwv(&land);
            assert!(landed.status.success(), "{landed:?}");
        }
        assert!(first.main_holds_its_pin());
    }
}

#[test]
fn naming_the_member_does_not_take_mains_pin_back() {
    let seat = Seat::after(merged_by_hand());
    let named = ["land", "--allow-member-change", &Repo::Lib.rel_path()];
    common::cli::refused(&seat.rwv(&named), State::TargetNotTakenIn);
    assert_eq!(pin_in(&seat.sb, "main"), seat.lib);
}

#[test]
fn a_member_that_nothing_took_in_is_landed_past() {
    let seat = Seat::after(main_goes_on());
    let landed = seat.rwv(&["land"]);
    assert!(landed.status.success(), "{landed:?}");
    assert_eq!(pin_in(&seat.sb, "main"), seat.lib);
}

#[test]
fn a_member_that_took_its_branch_in_is_not_sent_to_the_sync_for_a_pin_off_that_branch() {
    let back = ["branch", "-q", "-f", "main", "HEAD~1"];
    let mut steps = main_goes_on();
    steps.extend([
        Step::git(&a(), Repo::Lib, &["switch", "-q", "--detach"]),
        Step::git(&a(), Repo::Lib, &back)
            .may_rewind(&[Repo::Lib])
            .may_rewrite(&[Repo::Lib]),
        Step::commit(&ww("w"), Repo::Lib, "w-lib"),
        in_seat(&["sync"]).may_rewrite(&[Repo::App, Repo::Lib, Repo::Proj]),
        in_seat(&["member", "pin", &Repo::Lib.rel_path(), "HEAD", "--commit"])
            .may_rewind(&[Repo::Lib]),
    ]);
    let seat = Seat::after(steps);

    let said = common::cli::refused(&seat.rwv(&["land"]), State::PinNotOnDeclaredBranch);

    assert!(!said.contains("not taken in"), "{said}");
    assert_eq!(pin_in(&seat.sb, "main"), seat.lib);
}

#[test]
fn a_member_that_somebody_put_back_is_offered_what_it_was() {
    let lib = Repo::Lib.rel_path();
    let reset = ["reset", "-q", "--hard", "HEAD~1"];
    for put_back in [
        vec![
            Step::git(&ww("w"), Repo::Lib, &reset).may_rewind(&[Repo::Lib]),
            in_seat(&["member", "pin", &lib, "HEAD", "--commit"]).may_rewind(&[Repo::Lib]),
        ],
        vec![in_seat(&["member", "pin", &lib, "HEAD~1", "--commit"]).may_rewind(&[Repo::Lib])],
    ] {
        let mut steps = synced();
        steps.extend(put_back);
        let seat = Seat::after(steps);

        let said = common::cli::refused(&seat.rwv(&["land"]), State::TargetMemberChanges);

        for line in TAKES_IT_BACK {
            assert!(said.contains(line), "{said}");
        }
        assert!(!printed(&said).contains(&vec!["sync"]), "{said}");
    }
}
