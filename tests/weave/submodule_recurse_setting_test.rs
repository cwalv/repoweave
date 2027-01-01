//! git's `submodule.recurse` setting in the operator's own config, on beside
//! off: a verb moves a submodule by its own judgment either way, over no edit,
//! ignored file or unnamed commit in it, and fetches as the operator set.

use std::path::{Path, PathBuf};

use super::submodule_standing_test::{
    assert_left_over, commit_file, commits_in, ignored_file, is_mine, primary_records, seat,
    seat_after, upstream_lib, Seat, ONE,
};
use super::submodule_update_test::{
    git, init_repo, rwv, rwv_output, rwv_output_with, weave, Weave,
};
use crate::common;

const ON_AND_OFF: [&str; 2] = ["true", "false"];

fn each_with<T: Copy>(these: [T; 2]) -> Vec<(&'static str, T)> {
    let pair = |recurse| these.map(|this| (recurse, this));
    ON_AND_OFF.into_iter().flat_map(pair).collect()
}

/// Run rwv where the operator's global config sets `submodule.recurse`, which
/// the git of the fixture around it does not see.
fn rwv_where(recurse: &str, cwd: &Path, args: &[&str]) -> (bool, String) {
    let set = ["config", "--global", "submodule.recurse", recurse];
    git(cwd, &set);
    assert_eq!(git(cwd, &["config", "submodule.recurse"]), recurse);
    let ran = rwv_output(cwd, args);
    git(cwd, &["config", "--global", "--unset", "submodule.recurse"]);
    ran
}

#[derive(Clone, Copy, Debug)]
enum Given {
    InConfigFile,
    InEnvironment,
    ByDashC,
}

/// Run rwv with `submodule.recurse` on, given the way a person gives it: in
/// the config file, in `GIT_CONFIG_*`, or as `git -c` to an alias that runs
/// rwv.
fn rwv_given(given: Given, cwd: &Path, args: &[&str]) -> (bool, String) {
    match given {
        Given::InConfigFile => rwv_where("true", cwd, args),
        Given::InEnvironment => {
            let settings = [
                ("protocol.file.allow", "always"),
                ("submodule.recurse", "true"),
            ];
            rwv_output_with(cwd, &settings, args)
        }
        Given::ByDashC => {
            let rwv = env!("CARGO_BIN_EXE_rwv");
            let alias = format!("!cd \"${{GIT_PREFIX:-.}}\" && '{rwv}'");
            git(cwd, &["config", "--global", "alias.rwv-here", &alias]);
            let out = common::git()
                .envs(common::git_config_env(&[("protocol.file.allow", "always")]))
                .args(["-c", "submodule.recurse=true", "rwv-here"])
                .args(args)
                .current_dir(cwd)
                .output()
                .unwrap();
            git(cwd, &["config", "--global", "--unset", "alias.rwv-here"]);
            let said = [out.stdout, out.stderr].concat();
            (
                out.status.success(),
                String::from_utf8_lossy(&said).into_owned(),
            )
        }
    }
}

fn head(repo: &Path) -> String {
    git(repo, &["rev-parse", "HEAD"])
}

fn bring_to(checkout: &Path, commit: &str) {
    git(checkout, &["fetch", "origin"]);
    git(checkout, &["checkout", "--detach", commit]);
}

/// Has `superproject` record `commit`, which the submodule's upstream has.
fn records(superproject: &Path, submodule: &str, commit: &str) -> String {
    bring_to(&superproject.join(submodule), commit);
    git(superproject, &["commit", "-m", "move it", "--", submodule]);
    head(superproject)
}

/// A sync stopped on a conflict, in the member with the submodules or, with
/// that one moved, in the one beside it; the member's checkout records another
/// commit at [`ONE`], where the submodule stands too.
pub(super) struct Stopped {
    pub(super) seat: Seat,
    pub(super) one: PathBuf,
    /// Where the submodule stood when the sync began.
    began: String,
    moved: String,
}

const CONFLICTS_IN: [&str; 2] = ["app", "web"];

pub(super) fn stopped(recurse: &str, conflicts_in: &str) -> Stopped {
    let seat = seat_after(|weave, _| {
        let web = weave.upstream_app.with_file_name("web");
        init_repo(&web, &["page"]);
        rwv(&weave.primary, &["member", "add", &common::file_url(&web)]);
        weave.lock_and_commit();
    });
    let conflicting = |app: &Path| app.with_file_name(conflicts_in);
    let canonical = seat.weave.canonical(&seat.member);
    for (app, text) in [(&seat.app, "mine\n"), (&canonical, "theirs\n")] {
        std::fs::write(conflicting(app).join("page"), text).unwrap();
        git(&conflicting(app), &["add", "page"]);
        git(&conflicting(app), &["commit", "-m", text.trim()]);
    }
    git(&seat.app, &["commit", "--allow-empty", "-m", "mine"]);
    rwv(&seat.workweave(), &["lock", "--commit"]);
    let one = seat.app.join(ONE);
    let began = head(&one);
    let lib = upstream_lib(&seat.weave);
    commits_in(&lib, 1);
    let moved = head(&lib);
    primary_records(&seat.weave, &seat.member, &moved);

    let (done, said) = rwv_where(recurse, &seat.workweave(), &["sync"]);

    assert!(!done && said.contains("conflict"), "{said}");
    git(&seat.app, &["submodule", "update", "--", ONE]);
    assert_eq!(head(&one), moved, "{said}");
    Stopped {
        seat,
        one,
        began,
        moved,
    }
}

#[test]
fn an_abort_brings_a_clean_submodule_back_with_its_member() {
    for (recurse, conflicts_in) in each_with(CONFLICTS_IN) {
        let Stopped {
            seat, one, began, ..
        } = stopped(recurse, conflicts_in);

        let (done, said) = rwv_where(recurse, &seat.workweave(), &["abort"]);

        assert!(done, "{said}");
        assert_eq!(head(&one), began, "{said}");
        assert_eq!(git(&seat.app, &["status", "--porcelain"]), "", "{said}");
        let all_back = "every repo the operation moved is back as it was";
        assert!(said.contains(all_back), "{said}");
    }
}

fn an_abort_leaves_and_names_a_submodule_with(commits: bool) {
    for (recurse, conflicts_in) in each_with(CONFLICTS_IN) {
        let Stopped {
            seat, one, moved, ..
        } = stopped(recurse, conflicts_in);
        std::fs::write(one.join("lib.txt"), "mine\n").unwrap();
        if commits {
            git(&one, &["commit", "-am", "made at the stop"]);
        }
        let stood = head(&one);
        assert_eq!(stood != moved, commits);

        let (done, said) = rwv_where(recurse, &seat.workweave(), &["abort"]);

        assert!(done, "{said}");
        assert!(is_mine(&one, "lib.txt"), "{said}");
        assert_eq!(head(&one), stood, "{said}");
        let left = format!("{}/{ONE}", seat.member);
        let why = format!("{left}: submodule left where it stands");
        assert!(said.contains(&why), "no `{why}`: {said}");
        let last = format!("left where each stands: {left}\n");
        assert!(said.contains(&last), "no `{last}`: {said}");
    }
}

#[test]
fn an_abort_leaves_and_names_a_submodule_edited_at_the_stop() {
    an_abort_leaves_and_names_a_submodule_with(false);
}

#[test]
fn an_abort_leaves_and_names_a_submodule_committed_in_at_the_stop() {
    an_abort_leaves_and_names_a_submodule_with(true);
}

#[test]
fn an_abort_that_cannot_read_which_submodules_to_bring_says_so() {
    let Stopped { seat, .. } = stopped("false", "app");
    let manifest = seat.workweave().join("projects/proj/rwv.toml");
    std::fs::write(manifest, "not a manifest").unwrap();

    let (_, said) = rwv_output(&seat.workweave(), &["abort"]);

    let all_back = "every repo the operation moved is back as it was";
    assert!(!said.contains(all_back), "{said}");
    assert!(said.contains("the submodules in "), "{said}");
}

#[test]
fn a_switch_moves_a_clean_submodule_and_leaves_one_whose_ignored_file_it_would_overwrite() {
    for recurse in ON_AND_OFF {
        let seat = seat();
        let primary = &seat.weave.primary;
        let one = seat.weave.canonical(&seat.member).join(ONE);
        let before = head(&one);
        rwv(primary, &["branch", "create", "x"]);
        rwv(primary, &["switch", "x"]);
        let recorded = commit_file(&upstream_lib(&seat.weave), ".env");
        primary_records(&seat.weave, &seat.member, &recorded);

        let (done, said) = rwv_where(recurse, primary, &["switch", "main"]);
        assert!(done, "{said}");
        assert_eq!(head(&one), before, "{said}");

        ignored_file(&one, ".env");
        let (done, said) = rwv_where(recurse, primary, &["switch", "x"]);
        assert!(!done && said.contains("switched to x"), "{said}");
        assert_left_over(&said, &one, ".env", ".env", &recorded);
    }
}

#[test]
fn a_switch_leaves_a_submodule_whose_ignored_file_it_would_overwrite_however_the_setting_is_given()
{
    for given in [Given::InConfigFile, Given::InEnvironment, Given::ByDashC] {
        let seat = seat();
        let primary = &seat.weave.primary;
        let one = seat.weave.canonical(&seat.member).join(ONE);
        rwv(primary, &["branch", "create", "x"]);
        rwv(primary, &["switch", "x"]);
        let recorded = commit_file(&upstream_lib(&seat.weave), ".env");
        primary_records(&seat.weave, &seat.member, &recorded);

        let (done, said) = rwv_given(given, primary, &["switch", "main"]);
        assert!(done, "{given:?}: {said}");

        ignored_file(&one, ".env");
        let (done, said) = rwv_given(given, primary, &["switch", "x"]);
        assert!(!done && said.contains("switched to x"), "{given:?}: {said}");
        assert_left_over(&said, &one, ".env", ".env", &recorded);
    }
}

#[test]
fn a_reset_to_upstream_moves_a_clean_submodule_and_leaves_one_whose_ignored_file_it_would_overwrite(
) {
    for recurse in [Some("true"), None] {
        for in_the_way in [false, true] {
            let seat = seat();
            rwv(&seat.weave.primary, &["workweave", "delete", "s"]);
            let canonical = seat.weave.canonical(&seat.member);
            let one = canonical.join(ONE);
            if in_the_way {
                ignored_file(&one, ".env");
            }
            git(&canonical, &["commit", "--allow-empty", "-m", "mine"]);
            seat.weave.lock_and_commit();
            let recorded = commit_file(&upstream_lib(&seat.weave), ".env");
            records(&seat.weave.upstream_app, ONE, &recorded);
            let reset = ["update", "--remote", "--commit", "--reset-to-upstream"];
            let reset = [&reset[..], &[&seat.member]].concat();

            let (done, said) = match recurse {
                Some(recurse) => rwv_where(recurse, &seat.weave.primary, &reset),
                None => rwv_output(&seat.weave.primary, &reset),
            };

            assert!(done, "{said}");
            if in_the_way {
                assert_left_over(&said, &one, ".env", ".env", &recorded);
            } else {
                assert_eq!(head(&one), recorded, "{said}");
            }
        }
    }
}

#[test]
fn a_reset_to_the_target_moves_a_clean_submodule() {
    for recurse in ON_AND_OFF {
        let seat = seat();
        git(&seat.app, &["commit", "--allow-empty", "-m", "mine"]);
        rwv(&seat.workweave(), &["lock", "--commit"]);
        let lib = upstream_lib(&seat.weave);
        commits_in(&lib, 1);
        let recorded = head(&lib);
        primary_records(&seat.weave, &seat.member, &recorded);
        let reset = ["sync", "--reset-to-target", &seat.member];

        let (done, said) = rwv_where(recurse, &seat.workweave(), &reset);

        assert!(done, "{said}");
        assert_eq!(head(&seat.app.join(ONE)), recorded, "{said}");
    }
}

const SUB: &str = "libs/sub";

/// The submodule's own submodule moved upstream onto a commit holding `.env`.
struct Deeper {
    weave: Weave,
    member: String,
    app: PathBuf,
    deep_records: String,
    sub_records: String,
}

impl Deeper {
    fn new() -> Deeper {
        let weave = weave();
        let member = weave.add();
        weave.lock_and_commit();
        let app = weave.seat("s").join(&member);
        let upstream = weave.upstream_app.parent().unwrap();
        let deep_records = commit_file(&upstream.join("deep"), ".env");
        let sub_records = records(&upstream.join("sub"), "deep", &deep_records);
        Deeper {
            weave,
            member,
            app,
            deep_records,
            sub_records,
        }
    }

    /// `app` records the submodule's new commit, checked out whole.
    fn recorded_in(&self, app: &Path) {
        records(app, SUB, &self.sub_records);
        bring_to(&deep_of(app), &self.deep_records);
    }

    fn assert_left(&self, app: &Path, said: &str) {
        let sub = app.join(SUB);
        assert_eq!(head(&sub), self.sub_records, "{said}");
        let deep = sub.join("deep");
        assert_left_over(said, &deep, ".env", ".env", &self.deep_records);
    }
}

fn deep_of(app: &Path) -> PathBuf {
    app.join(SUB).join("deep")
}

#[test]
fn a_sync_overwrites_no_ignored_file_in_a_submodule_of_a_submodule() {
    for recurse in ON_AND_OFF {
        let deeper = Deeper::new();
        // git moves along only a submodule its own `--init` registered.
        let init = ["submodule", "update", "--init", "--recursive"];
        git(&deeper.app, &init);
        ignored_file(&deep_of(&deeper.app), ".env");
        deeper.recorded_in(&deeper.weave.canonical(&deeper.member));
        deeper.weave.lock_and_commit();

        let workweave = deeper.app.ancestors().nth(3).unwrap();
        let (done, said) = rwv_where(recurse, workweave, &["sync"]);

        assert!(done, "{said}");
        deeper.assert_left(&deeper.app, &said);
    }
}

#[test]
fn a_landing_overwrites_no_ignored_file_in_a_submodule_of_a_submodule() {
    for recurse in ON_AND_OFF {
        let deeper = Deeper::new();
        let canonical = deeper.weave.canonical(&deeper.member);
        ignored_file(&deep_of(&canonical), ".env");
        git(&canonical.join(SUB), &["fetch", "origin"]);
        deeper.recorded_in(&deeper.app);
        let workweave = deeper.app.ancestors().nth(3).unwrap();
        rwv(workweave, &["lock", "--commit"]);

        let (done, said) = rwv_where(recurse, workweave, &["land"]);

        assert!(done, "{said}");
        deeper.assert_left(&canonical, &said);
    }
}

#[test]
fn a_pull_overwrites_no_ignored_file_in_a_submodule_of_a_submodule() {
    let deeper = Deeper::new();
    let canonical = deeper.weave.canonical(&deeper.member);
    let project = deeper.weave.project_dir();
    let published = deeper.weave.upstream_app.with_file_name("project.git");
    let url = common::file_url(&published);
    git(
        &project,
        &["clone", "--bare", ".", published.to_str().unwrap()],
    );
    let set_url = ["member", "set-url", "projects/proj", &url];
    rwv(&deeper.weave.primary, &set_url);
    git(&project, &["fetch", "origin"]);
    git(&project, &["branch", "--set-upstream-to", "origin/main"]);
    let upstream = &deeper.weave.upstream_app;
    let now = records(upstream, SUB, &deeper.sub_records);
    let theirs = published.with_file_name("theirs");
    git(upstream, &["clone", &url, theirs.to_str().unwrap()]);
    let app = common::file_url(upstream);
    common::fixture_lock(&theirs, &[(&deeper.member, &app, &now)]);
    git(&theirs, &["commit", "-am", "relock"]);
    git(&theirs, &["push", "origin", "HEAD:main"]);
    ignored_file(&deep_of(&canonical), ".env");

    let (done, said) = rwv_where("true", &deeper.weave.primary, &["pull"]);

    assert!(!done, "{said}");
    assert_eq!(head(&canonical), now, "{said}");
    deeper.assert_left(&canonical, &said);
}

/// Types a line rwv printed, where the operator's git config has the setting on.
fn typed(line: &str, cwd: &Path) {
    git(cwd, &["config", "--global", "submodule.recurse", "true"]);
    let words: Vec<&str> = line.split_whitespace().collect();
    assert_eq!(words[0], "git", "{line}");
    git(cwd, &words[1..]);
    git(cwd, &["config", "--global", "--unset", "submodule.recurse"]);
}

#[test]
fn a_printed_line_that_moves_a_submodule_overwrites_nothing_in_a_submodule_of_it() {
    for (verb, file) in [("update", "deep.txt"), ("lock", ".env")] {
        let deeper = Deeper::new();
        let canonical = deeper.weave.canonical(&deeper.member);
        let (sub, deep) = (canonical.join(SUB), deep_of(&canonical));
        let init = ["submodule", "update", "--init", "--recursive"];
        git(&canonical, &init);
        git(&sub, &["fetch", "origin"]);
        git(&deep, &["fetch", "origin"]);
        match file {
            ".env" => ignored_file(&deep, file),
            _ => std::fs::write(deep.join(file), "mine\n").unwrap(),
        }
        let gitlink = format!("160000,{},{SUB}", deeper.sub_records);
        git(&canonical, &["update-index", "--cacheinfo", &gitlink]);
        git(&canonical, &["commit", "-m", "move it"]);
        let stood = head(&deep);

        let (_, said) = rwv_where("true", &deeper.weave.primary, &[verb]);
        let line = said
            .split(['`', '\n'])
            .map(str::trim)
            .find(|line| line.starts_with("git -C ") && line.contains("submodule"))
            .unwrap_or_else(|| panic!("{verb}: {said}"));
        typed(line, &deeper.weave.primary);

        assert_eq!(head(&sub), deeper.sub_records, "{line}: {said}");
        assert_eq!(head(&deep), stood, "{line}: {said}");
        assert!(is_mine(&deep, file), "{line}: {said}");
    }
}

#[test]
fn a_fetch_brings_the_commit_a_member_records_for_a_submodule() {
    for recurse in [Some("true"), None] {
        let seat = seat();
        let one = seat.weave.canonical(&seat.member).join(ONE);
        let lib = upstream_lib(&seat.weave);
        commits_in(&lib, 1);
        let recorded = head(&lib);
        records(&seat.weave.upstream_app, ONE, &recorded);
        let primary = &seat.weave.primary;

        let (done, said) = match recurse {
            Some(recurse) => rwv_where(recurse, primary, &["fetch"]),
            None => rwv_output(primary, &["fetch"]),
        };

        assert!(done, "{said}");
        git(&one, &["cat-file", "-e", &recorded]);
    }
}
