//! `rwv switch` is whole or not done: the project and every member come onto the
//! branch together, and what is a person's stays.

use std::path::{Path, PathBuf};

use super::branch_create_whole_test::{write, Weave, APP, LIB, PROJECT};
use crate::common;
use common::{cli::describe, git_in};

impl Weave {
    fn stores(&self) -> [PathBuf; 3] {
        [self.project(), self.at.join(APP), self.lib()]
    }

    /// On `main`, with a branch `feat` on which the second member has `new.txt`.
    fn with_feat() -> Self {
        let weave = Self::new();
        weave.done(&["branch", "create", "feat"]);
        let lib = weave.lib();
        write(&lib, "new.txt", "brought\n");
        git_in(&lib, &["add", "-A"]);
        git_in(&lib, &["commit", "-qm", "a new file"]);
        weave.done(&["lock", "--commit"]);
        weave.done(&["switch", "main"]);
        weave
    }

    #[cfg(unix)]
    fn generated(&self) -> PathBuf {
        self.project().join(format!("{PROJECT}.code-workspace"))
    }

    /// [`Weave::with_feat`], where only the remotes have the branch, and a generated
    /// file is tracked on it that stands untracked on `main`.
    #[cfg(unix)]
    fn with_feat_at_the_remotes() -> Self {
        let weave = Self::with_feat();
        weave.done(&["switch", "feat"]);
        weave.done(&["doctor", "--fix"]);
        let generated = weave.generated();
        let file = generated.file_name().unwrap().to_str().unwrap();
        git_in(weave.project(), &["add", "-f", file]);
        git_in(weave.project(), &["commit", "-qm", "the generated file"]);
        weave.done(&["switch", "main"]);
        assert!(generated.exists());
        for dir in weave.stores() {
            git_in(&dir, &["push", "-q", "origin", "feat"]);
            git_in(&dir, &["branch", "-q", "-D", "feat"]);
            git_in(&dir, &["fetch", "-q", "origin"]);
        }
        weave
    }

    /// On `main`, with a branch `feat` whose `rwv.toml` has `is` for the second
    /// member where that of `main` has `was`.
    fn with_feat_where_lib(was: &str, is: &str) -> Self {
        let weave = Self::new();
        weave.done(&["branch", "create", "feat"]);
        weave.has_lib_with(was, is);
        weave.done(&["switch", "main"]);
        weave
    }

    /// The branch `dev` of the second member, which takes in from `origin/main`.
    fn with_dev_from_main(&self) {
        let lib = self.lib();
        git_in(&lib, &["branch", "-q", "dev", "main"]);
        git_in(&lib, &["branch", "-q", "-u", "origin/main", "dev"]);
    }

    #[track_caller]
    pub(super) fn is_on(&self, branch: &str, said: &str) {
        assert_eq!(self.on(), [branch; 3].map(str::to_owned), "{said}");
    }

    #[track_caller]
    pub(super) fn ends_in_3(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let said = describe(&out);
        assert_eq!(out.status.code(), Some(3), "{said}");
        said
    }

    #[track_caller]
    fn refuses(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let said = describe(&out);
        assert_eq!(out.status.code(), Some(1), "{said}");
        said
    }
}

fn is_writable(file: &Path) -> bool {
    !file.metadata().unwrap().permissions().readonly()
}

#[cfg(unix)]
#[test]
fn a_switch_killed_midway_is_whole_or_not_done_with_the_next_command() {
    let mut halfway = 0;
    for killed_in in [
        PathBuf::from("projects").join(PROJECT),
        APP.into(),
        LIB.into(),
    ] {
        let weave = Weave::with_feat_at_the_remotes();
        write(&weave.lib(), "mine.txt", "mine\n");

        super::branch_create_whole_test::killed_once_a_branch_moved_in(
            &weave,
            &weave.at.join(&killed_in),
            &["switch", "feat"],
        );

        let named = |dir: PathBuf| !git_in(dir, &["branch", "--list", "feat"]).is_empty();
        let stood = weave.stores().map(named);
        halfway += usize::from(stood.contains(&true) && stood.contains(&false));
        let said = weave.done(&["status"]);
        let said = said + &weave.done(&["lock"]);
        assert!(said.contains("was cut short and"), "{killed_in:?}: {said}");
        let on = weave.on();
        let is_done = on[0] == "feat";
        weave.is_on(if is_done { "feat" } else { "main" }, &said);
        assert_eq!(weave.lib().join("new.txt").exists(), is_done, "{said}");
        assert!(weave.generated().exists(), "{said}");
        let stands = git_in(weave.lib(), &["status", "--porcelain"]);
        assert_eq!(stands, "?? mine.txt", "{said}");

        let said = weave.done(&["switch", "feat"]);

        weave.is_on("feat", &said);
        let stands = git_in(weave.project(), &["status", "--porcelain"]);
        assert_eq!(stands, "", "{said}");
        for dir in weave.stores() {
            let upstream = ["rev-parse", "--abbrev-ref", "feat@{upstream}"];
            assert_eq!(git_in(dir, &upstream), "origin/feat", "{said}");
        }
    }
    assert!(halfway > 0);
}

/// One stopped with Ctrl-Z lives on, and with it what it holds.
#[test]
fn whoever_waits_for_another_rwv_says_once_which_process_that_is_and_goes_on_after_it() {
    let weave = Weave::with_feat();
    let beside = common::tempdir().unwrap();
    let switches = |to: &str| {
        let mut rwv = common::rwv_std();
        rwv.args(["switch", to]).current_dir(&weave.at);
        rwv
    };
    let trace = beside.path().join("trace");
    let traced = switches("feat")
        .env("RWV_TEST_PAUSE_TRACE", &trace)
        .output();
    assert!(traced.unwrap().status.success());
    weave.done(&["switch", "main"]);
    let trace = std::fs::read_to_string(trace).unwrap();
    let mut points = trace.lines().filter_map(|line| line.split_once(": "));
    let (writes, _) = points.find(|(_, what)| *what == "write the entry").unwrap();
    let pause = beside.path().join("pause");
    let held = common::pause::Paused::spawn(switches("feat"), writes, &pause).unwrap();

    let said = beside.path().join("said");
    let mut waits = common::rwv_std();
    waits.arg("lock").current_dir(&weave.at);
    waits.stdout(std::process::Stdio::piped());
    waits.stderr(std::fs::File::create(&said).unwrap());
    let mut waits = waits.spawn().unwrap();
    let told = || {
        let said = std::fs::read_to_string(&said).unwrap();
        let told = said.matches("waiting for another rwv").count();
        (told, said)
    };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while told().0 == 0 && waits.try_wait().unwrap().is_none() {
        let is_early = std::time::Instant::now() < until;
        assert!(is_early, "it waits without a word: {}", told().1);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let is_waiting = waits.try_wait().unwrap().is_none();
    let process = format!("(pid {} ", held.pid());
    let first = held.release();
    let out = waits.wait_with_output().unwrap();

    let (times, said) = told();
    assert!(is_waiting, "{said}");
    assert_eq!(times, 1, "{said}");
    assert!(said.contains(&process), "{process}: {said}");
    assert!(first.status.success(), "{}", describe(&first));
    assert!(out.status.success(), "{}{said}", describe(&out));
    assert!(!describe(&out).contains("waiting for"), "{said}");
    weave.is_on("feat", &said);
}

#[test]
fn a_branch_whose_member_has_another_role_switches_that_members_write_bits_there_and_back() {
    let weave = Weave::with_feat_where_lib("role = \"owned\"", "role = \"reference\"");
    let file = weave.lib().join("README");
    assert!(is_writable(&file));

    let said = weave.done(&["switch", "feat"]);
    assert!(!is_writable(&file), "{said}");

    let said = weave.done(&["switch", "main"]);
    assert!(is_writable(&file), "{said}");
}

#[test]
fn a_create_from_a_branch_whose_member_is_a_reference_takes_that_members_write_bits() {
    let weave = Weave::with_feat_where_lib("role = \"owned\"", "role = \"reference\"");
    let file = weave.lib().join("README");
    assert!(is_writable(&file));

    let said = weave.done(&["branch", "create", "other", "--at", "feat"]);

    assert!(!is_writable(&file), "{said}");
}

#[test]
fn an_edited_file_of_a_member_that_becomes_a_reference_stays_writable_and_is_no_remainder() {
    let weave = Weave::with_feat_where_lib("role = \"owned\"", "role = \"reference\"");
    write(&weave.lib(), "README", "mine\n");

    let said = weave.done(&["switch", "feat"]);

    let file = weave.lib().join("README");
    assert_eq!(common::read_normalized(&file), "mine\n", "{said}");
    assert!(is_writable(&file), "{said}");
}

#[test]
fn a_member_that_only_the_branch_lists_and_the_presented_project_holds_refuses_before_a_move() {
    let weave = Weave::with_feat();
    let toml = weave.project().join("rwv.toml");
    let text = std::fs::read_to_string(&toml).unwrap();
    let (before, of_lib) = text
        .split_once(&format!("[repositories.\"{LIB}\"]"))
        .unwrap();
    std::fs::write(&toml, before).unwrap();
    git_in(weave.project(), &["commit", "-qam", "without the second"]);
    weave.done(&["lock", "--commit"]);
    weave.done(&["init", "q", "--history", "linear"]);
    let other = weave.at.join("projects").join("q");
    let has = std::fs::read_to_string(other.join("rwv.toml")).unwrap();
    let lists = format!("{has}\n[repositories.\"{LIB}\"]{of_lib}");
    std::fs::write(other.join("rwv.toml"), lists).unwrap();
    git_in(&other, &["add", "-A"]);
    git_in(&other, &["commit", "-qm", "lists the second"]);
    weave.done(&["lock", "--project", "q", "--commit"]);
    weave.done(&["activate", "q"]);

    let said = weave.refuses(&["switch", "feat", "--project", PROJECT]);

    assert!(said.contains(LIB), "{said}");
    weave.is_on("main", &said);
}

#[cfg(unix)]
#[test]
fn a_detached_switch_that_leaves_a_member_still_has_the_workspace_detached() {
    let mut weave = Weave::new();
    weave.done(&["workweave", "create", "w"]);
    weave.goes_into("w");
    let lib = weave.lib();
    let aside = lib.with_file_name("aside");
    std::fs::rename(&lib, &aside).unwrap();
    std::os::unix::fs::symlink(&aside, &lib).unwrap();

    let said = weave.ends_in_3(&["switch", "--detach", "HEAD"]);

    assert!(said.contains(LIB), "{said}");
    assert_eq!(weave.on()[..2], ["", ""], "{said}");
    std::fs::remove_file(&lib).unwrap();
    std::fs::rename(&aside, &lib).unwrap();
    let said = weave.done(&["update"]);
    assert_eq!(weave.on()[..2], ["", ""], "{said}");
}

#[test]
fn an_edit_outside_the_sparse_part_is_there_after_a_switch_or_in_a_restore_point() {
    let weave = Weave::new();
    let lib = weave.lib();
    let folder = lib.join("out");
    std::fs::create_dir(&folder).unwrap();
    write(&folder, "tracked", "committed\n");
    git_in(&lib, &["add", "-A"]);
    git_in(&lib, &["commit", "-qm", "a folder"]);
    weave.done(&["lock", "--commit"]);
    weave.done(&["branch", "create", "feat"]);
    git_in(&lib, &["sparse-checkout", "set", "--cone", "in"]);
    std::fs::create_dir_all(&folder).unwrap();
    write(&folder, "tracked", "mine\n");

    let said = weave.done(&["switch", "main"]);

    weave.is_on("main", &said);
    assert_eq!(
        common::read_normalized(folder.join("tracked")),
        "mine\n",
        "{said}"
    );
}

#[test]
fn a_record_that_another_workspace_changed_is_told_once_by_the_switch_onto_its_branch() {
    let mut weave = Weave::with_feat();
    let primary = weave.at.clone();
    weave.done(&["workweave", "create", "w"]);
    weave.goes_into("w");
    let own = weave.on()[0].clone();
    weave.done(&["switch", "feat"]);
    weave.done(&["switch", &own]);
    let workweave = std::mem::replace(&mut weave.at, primary);
    weave.done(&["branch", "set-mode", "feat", "declared"]);
    weave.at = workweave;

    let said = weave.done(&["switch", "feat"]);

    assert!(said.contains("record changed"), "{said}");
    assert!(said.contains("accepted the new record of 'feat'"), "{said}");
    weave.done(&["switch", &own]);
    let said = weave.done(&["switch", "feat"]);
    assert!(!said.contains("record changed"), "{said}");
}

#[test]
fn an_entry_not_yet_published_is_told_by_each_switch_onto_its_branch() {
    let weave = Weave::with_feat();
    weave.done(&["switch", "feat"]);
    git_in(weave.project(), &["push", "-q", "origin", "feat"]);
    weave.has_lib_with("role = \"owned\"", "role = \"dependency\"");

    for _ in 0..2 {
        weave.done(&["switch", "main"]);
        let said = weave.done(&["switch", "feat"]);
        let changed = format!("{LIB}: member-changed role: owned -> dependency");
        assert!(said.contains(&changed), "{said}");
    }
}

#[test]
fn a_text_saved_over_a_generated_file_that_makes_room_outlives_a_switch() {
    let weave = Weave::new();
    let file = weave.with_a_generated_file_tracked_elsewhere();

    weave.keeps_what_is_saved_once_judged((&weave.project(), &file), &["switch", "tracks"]);
}

#[test]
fn a_text_saved_over_a_members_file_that_makes_room_refuses_the_switch_and_stays() {
    let weave = Weave::with_feat();
    let lib = weave.lib();
    write(&lib, "new.txt", "brought\n");

    let out = weave.keeps_what_is_saved_once_judged((&lib, "new.txt"), &["switch", "feat"]);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert!(said.contains("new.txt"), "{said}");
    weave.is_on("main", &said);
}

#[test]
fn gits_own_way_back_leads_to_the_branch_a_switch_left() {
    let weave = Weave::with_feat();
    weave.done(&["switch", "feat"]);

    for dir in weave.stores() {
        git_in(&dir, &["switch", "-q", "-"]);
    }

    weave.is_on("main", "git switch -");
}

#[test]
fn a_member_that_would_go_to_a_branch_that_takes_in_from_another_name_refuses_the_whole_switch() {
    let weave = Weave::with_feat_where_lib("branch = \"main\"", "branch = \"dev\"");
    weave.with_dev_from_main();
    weave.done(&["branch", "set-mode", "feat", "declared"]);

    let said = weave.refuses(&["switch", "feat"]);

    assert!(said.contains("dev takes in from origin/main"), "{said}");
    weave.is_on("main", &said);
}

#[test]
fn a_member_that_is_on_a_branch_that_takes_in_from_another_name_is_named_and_the_switch_ends_in_3()
{
    let weave = Weave::with_feat_where_lib("branch = \"main\"", "branch = \"dev\"");
    weave.with_dev_from_main();
    weave.done(&["branch", "set-mode", "feat", "declared"]);
    git_in(weave.lib(), &["switch", "-q", "dev"]);

    let said = weave.ends_in_3(&["switch", "feat"]);

    assert!(said.contains("dev takes in from origin/main"), "{said}");
    assert_eq!(weave.on(), ["feat", "main", "dev"], "{said}");
}

#[test]
fn a_pin_the_primarys_clone_lacks_is_named_and_the_switch_ends_in_3() {
    let weave = Weave::new();
    let project = weave.project();
    let stood = git_in(weave.lib(), &["rev-parse", "HEAD"]);
    git_in(&project, &["branch", "-q", "behind"]);
    weave.done(&["branch", "set-mode", "behind", "declared"]);
    weave.done(&["switch", "behind"]);
    weave.pins_lib_at_nobodys_commit();
    weave.done(&["switch", "main"]);

    let said = weave.ends_in_3(&["switch", "behind"]);

    assert!(said.contains("rwv fetch"), "{said}");
    assert_eq!(weave.on(), ["behind", "main", "main"], "{said}");
    assert_eq!(git_in(weave.lib(), &["rev-parse", "HEAD"]), stood);
}

#[test]
fn pins_that_only_the_remotes_have_are_fetched_together_and_told_in_the_members_order() {
    let mut weave = Weave::new();
    weave.done(&["workweave", "create", "w"]);
    let primary = weave.stores();
    weave.goes_into("w");
    let lock = weave.project().join("rwv.lock");
    let mut text = std::fs::read_to_string(&lock).unwrap();
    let pins = [&primary[1], &primary[2]].map(|clone| {
        let elsewhere = weave.at.with_file_name("elsewhere");
        let url = git_in(clone, &["remote", "get-url", "origin"]);
        let to = elsewhere.to_str().unwrap();
        git_in(weave.project(), &["clone", "-q", &url, to]);
        write(&elsewhere, "new.txt", &url);
        git_in(&elsewhere, &["add", "-A"]);
        git_in(&elsewhere, &["commit", "-qm", "made elsewhere"]);
        git_in(&elsewhere, &["push", "-q", "origin", "HEAD:main"]);
        let pin = git_in(&elsewhere, &["rev-parse", "HEAD"]);
        std::fs::remove_dir_all(&elsewhere).unwrap();
        let path = if clone.ends_with("app") { APP } else { LIB };
        let was = git_in(clone, &["rev-parse", "HEAD"]);
        let (before, of_it) = text.split_once(path).unwrap();
        // raw lock bytes: one pin of a lock that rwv wrote is another, and all else stays.
        text = format!("{before}{path}{}", of_it.replacen(&was, &pin, 1));
        pin
    });
    let own = weave.on()[0].clone();
    git_in(weave.project(), &["switch", "-q", "-c", "ahead"]);
    std::fs::write(&lock, text).unwrap();
    git_in(weave.project(), &["commit", "-qam", "pins from elsewhere"]);
    git_in(weave.project(), &["switch", "-q", &own]);

    let said = weave.done(&["switch", "--detach", "ahead"]);

    let at = [weave.at.join(APP), weave.lib()].map(|dir| git_in(dir, &["rev-parse", "HEAD"]));
    assert_eq!(at, pins, "{said}");
    let told = pins.map(|pin| said.find(&format!("fetching {pin}")));
    assert!(told[0].is_some() && told[0] < told[1], "{said}");
}

#[test]
fn a_pin_the_primarys_clone_lacks_is_named_and_a_set_mode_ends_in_3() {
    let weave = Weave::new();
    weave.done(&["branch", "create", "feat"]);
    weave.pins_lib_at_nobodys_commit();

    let said = weave.ends_in_3(&["branch", "set-mode", "feat", "declared"]);

    assert!(said.contains("rwv fetch"), "{said}");
    assert_eq!(weave.on(), ["feat", "main", "feat"], "{said}");
}

#[test]
fn a_set_mode_leaves_a_member_on_a_branch_without_a_commit_which_an_update_brings() {
    let weave = Weave::new();
    weave.done(&["branch", "create", "feat"]);
    git_in(weave.lib(), &["switch", "-q", "--orphan", "scratch"]);

    let said = weave.ends_in_3(&["branch", "set-mode", "feat", "declared"]);

    assert!(
        said.contains(&format!("left as it stands: {LIB}")),
        "{said}"
    );
    assert!(said.contains("has no commit yet"), "{said}");
    assert_eq!(weave.on(), ["feat", "main", "scratch"], "{said}");

    let said = weave.done(&["update"]);

    assert_eq!(weave.on(), ["feat", "main", "main"], "{said}");
}

#[test]
fn a_switch_takes_a_member_off_a_branch_that_a_raw_worktree_is_on_too_and_back_to_its_commit() {
    for in_a_workweave in [false, true] {
        let mut weave = Weave::with_feat();
        let mut from = "main";
        if in_a_workweave {
            weave.done(&["workweave", "create", "w"]);
            weave.goes_into("w");
            from = "p--w";
        }
        let stray = weave.with_a_raw_worktree_on_libs_branch();
        let stood = git_in(weave.lib(), &["rev-parse", "HEAD"]);

        let said = weave.done(&["switch", "feat"]);

        weave.is_on("feat", &said);
        assert!(weave.lib().join("new.txt").exists(), "{said}");

        let said = weave.done(&["switch", from]);

        assert_eq!(weave.on(), [from, from, ""], "{said}");
        let stands = git_in(weave.lib(), &["rev-parse", "HEAD"]);
        assert_eq!(stands, stood, "{said}");
        assert_eq!(git_in(&stray, &["branch", "--show-current"]), from);
    }
}

#[test]
fn a_branch_that_is_checked_out_has_its_members_come_along() {
    let weave = Weave::with_feat();
    git_in(weave.project(), &["switch", "-q", "feat"]);

    let said = weave.done(&["switch", "feat"]);

    weave.is_on("feat", &said);
    assert!(weave.lib().join("new.txt").exists(), "{said}");
}
