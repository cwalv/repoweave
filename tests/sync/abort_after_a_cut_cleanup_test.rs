//! `rwv abort` of a landing killed in its last cleanup, where the starting
//! states of some repos are gone: it names what stays where the landing put
//! it, exits 3, and prints the commands that go on with the landing.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;
use crate::common::cli::{describe, run, succeed};

const PROJECT: &str = "app";
/// Moved on both sides, so the landing rebases it, and first in the cleanup.
const REBASED: &str = "local/owner/a";
const LANDED: &str = "local/owner/b";
/// Moved in the primary alone.
const FOLLOWS: &str = "local/owner/c";
const UNTOUCHED: &str = "local/owner/d";
const MEMBERS: [&str; 4] = [REBASED, LANDED, FOLLOWS, UNTOUCHED];

struct Weave {
    _tmp: tempfile::TempDir,
    primary: PathBuf,
    seat: PathBuf,
}

type Heads = Vec<(String, String, String)>;

impl Weave {
    fn new() -> Weave {
        let tmp = common::tempdir().unwrap();
        let primary = tmp.path().join("ws");
        let project = primary.join("projects").join(PROJECT);
        let mut entries = "history = \"linear\"\n\n".to_owned();
        for member in MEMBERS {
            let upstream = common::under(tmp.path().join("upstream"), member);
            std::fs::create_dir_all(&upstream).unwrap();
            common::git_in(&upstream, &["init", "-b", "main"]);
            commit_file(&upstream, "README.md", "initial");
            let clone = common::under(&primary, member);
            let url = common::file_url(&upstream);
            common::git_in(tmp.path(), &["clone", &url, &clone.to_string_lossy()]);
            entries.push_str(&format!(
                "[repositories.\"{member}\"]\ntype = \"git\"\nurl = \"{url}\"\n\
                 branch = \"main\"\nrole = \"owned\"\n"
            ));
        }
        std::fs::create_dir_all(&project).unwrap();
        common::git_in(&project, &["init", "-b", "main"]);
        common::record_trunk(&project);
        common::set_up_lock_driver(&project);
        std::fs::write(project.join(".gitignore"), "*.code-workspace\n").unwrap();
        std::fs::write(project.join("rwv.toml"), entries).unwrap();
        std::fs::write(primary.join(".rwv-active"), format!("{PROJECT}\n")).unwrap();
        common::pin_every_member(&primary);
        common::git_in(&project, &["add", "-A"]);
        common::git_in(&project, &["commit", "-m", "initial"]);
        succeed(
            &["workweave", "create", "--project", PROJECT, "s1"],
            &primary,
        );
        let seat = tmp.path().join(".workweaves").join("app--s1");
        for member in [REBASED, LANDED] {
            commit_file(&common::under(&seat, member), "seat.txt", "seat");
        }
        succeed(&["lock", "--commit"], &seat);
        for member in [REBASED, FOLLOWS] {
            commit_file(&common::under(&primary, member), "main.txt", "main");
        }
        succeed(&["lock", "--commit"], &primary);
        Weave {
            _tmp: tmp,
            primary,
            seat,
        }
    }

    /// A landing killed once it dropped the starting states of the first member
    /// alone, and where every checkout stood before it.
    fn killed_in_its_cleanup() -> (Weave, Heads) {
        let weave = Weave::new();
        let before = weave.heads();
        let mut land = common::rwv_std();
        land.arg("land").current_dir(&weave.seat);
        common::pause::Paused::spawn(
            land,
            "member-starting-states-dropped",
            &weave._tmp.path().join("pause"),
        )
        .unwrap_or_else(|e| panic!("{e}"))
        .kill();
        (weave, before)
    }

    /// The same landing, with every other starting state gone too, as a kill
    /// later in that cleanup leaves it.
    fn killed_as_its_cleanup_ends() -> (Weave, Heads) {
        let (weave, before) = Weave::killed_in_its_cleanup();
        let project = weave.primary.join("projects").join(PROJECT);
        let stores = MEMBERS.map(|member| common::under(&weave.primary, member));
        let mut dropped = 0;
        for store in stores.iter().chain([&project]) {
            let format = ["for-each-ref", "--format=%(refname)", "refs/rwv/pre-op"];
            for saved in common::git_in(store, &format).lines() {
                common::git_in(store, &["update-ref", "-d", saved]);
                dropped += 1;
            }
        }
        assert!(dropped > 0, "the kill left no starting state");
        (weave, before)
    }

    fn heads(&self) -> Heads {
        let mut heads = Vec::new();
        for workspace in [&self.primary, &self.seat] {
            let named = workspace
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let mut push = |repo: &str, dir: &Path| {
                let head = common::git_in(dir, &["rev-parse", "HEAD"]);
                heads.push((named.clone(), repo.to_owned(), head.trim().to_owned()));
            };
            push("projects/app", &workspace.join("projects").join(PROJECT));
            for member in MEMBERS {
                push(member, &common::under(workspace, member));
            }
        }
        heads
    }

    /// The checkouts that stand elsewhere than in `before`, sorted.
    fn moved_since(&self, before: &Heads) -> Vec<(String, String, String)> {
        let mut moved: Heads = self
            .heads()
            .into_iter()
            .filter(|now| !before.contains(now))
            .collect();
        moved.sort();
        moved
    }

    /// Run each command `out` prints on a line of its own from a directory
    /// that is in no workspace, as pasted.
    fn run_what_it_prints(&self, out: &Output) -> Vec<String> {
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        let lines: Vec<String> = said
            .lines()
            .filter_map(|line| line.strip_prefix("\trwv "))
            .map(str::to_owned)
            .collect();
        let outside = common::no_workspace_dir();
        for line in &lines {
            let words: Vec<&str> = line
                .split_whitespace()
                .map(|word| word.trim_matches(['"', '\'']))
                .collect();
            succeed(&words, outside);
        }
        lines
    }

    fn assert_landed_whole(&self) {
        for member in MEMBERS {
            let [main, seat] = [&self.primary, &self.seat]
                .map(|ws| common::git_in(common::under(ws, member), &["rev-parse", "HEAD"]));
            assert_eq!(main, seat, "{member}");
        }
        for (member, wants) in [
            (REBASED, ["seat", "main", "initial"].as_slice()),
            (LANDED, &["seat", "initial"]),
            (FOLLOWS, &["main", "initial"]),
        ] {
            let log = common::git_in(
                common::under(&self.primary, member),
                &["log", "--format=%s"],
            );
            assert_eq!(log.lines().collect::<Vec<_>>(), wants, "{member}");
        }
        assert!(!self.seat.join(".rwv-op").exists());
        succeed(&["doctor", "--all"], &self.primary);
    }
}

fn commit_file(repo: &Path, file: &str, message: &str) {
    std::fs::write(repo.join(file), format!("{message}\n")).unwrap();
    common::git_in(repo, &["add", file]);
    common::git_in(repo, &["commit", "-m", message]);
}

fn needs_pause_points() -> bool {
    if cfg!(feature = "test-pause") {
        return true;
    }
    common::report_skip("kills rwv land at a pause point, which needs --features test-pause");
    false
}

fn envelope(out: &Output) -> serde_json::Value {
    let doc: serde_json::Value =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {}", describe(out)));
    let schema = common::json_schema::committed_schema("abort");
    let (errors, _) = common::json_schema::conform(&doc, &schema);
    assert!(errors.is_empty(), "{errors:?}\n{doc}");
    doc
}

#[test]
fn an_abort_names_what_stays_landed_and_the_commands_it_prints_finish_the_landing() {
    if !needs_pause_points() {
        return;
    }
    let (weave, before) = Weave::killed_in_its_cleanup();

    let out = run(&["abort"], &weave.seat);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(!said.contains("every repo the operation moved"), "{said}");
    let stays = weave.moved_since(&before);
    let named: Vec<(&str, &str)> = stays
        .iter()
        .map(|(ws, repo, _)| (ws.as_str(), repo.as_str()))
        .collect();
    assert_eq!(named, [("app--s1", REBASED), ("ws", REBASED)], "{said}");
    let (_, list) = said
        .split_once("rwv abort: done in part")
        .unwrap_or_else(|| panic!("{said}"));
    let (list, _) = list.split_once("everything else").unwrap();
    for (at, on, (_, _, head)) in [
        (&weave.seat, "app--s1", &stays[0]),
        (&weave.primary, "main", &stays[1]),
    ] {
        let line = format!("{REBASED} in {}: '{on}' at {}", at.display(), &head[..12]);
        assert!(common::says(list, &line), "{line}\n{said}");
    }
    for back in [LANDED, FOLLOWS, UNTOUCHED, "projects/app"] {
        assert!(!list.contains(back), "{back}\n{said}");
    }

    let lines = weave.run_what_it_prints(&out);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        lines[0].contains(&format!("member pin {REBASED} ")),
        "{lines:?}"
    );
    weave.assert_landed_whole();
}

#[test]
fn an_abort_of_a_landing_that_went_through_says_so_and_prints_what_ends_it() {
    if !needs_pause_points() {
        return;
    }
    let (weave, before) = Weave::killed_as_its_cleanup_ends();
    let landed = weave.moved_since(&before);

    let out = run(&["abort"], &weave.seat);

    let said = describe(&out);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(said.contains("the landing went through"), "{said}");
    assert!(!said.contains("back as it was"), "{said}");
    assert_eq!(weave.moved_since(&before), landed, "{said}");
    let lines = weave.run_what_it_prints(&out);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].ends_with(" update"), "{lines:?}");
    weave.assert_landed_whole();
}

#[test]
fn the_envelope_of_a_cut_cleanups_abort_lists_what_stays() {
    if !needs_pause_points() {
        return;
    }
    let (weave, before) = Weave::killed_in_its_cleanup();
    let out = run(&["abort", "--json"], &weave.seat);
    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let doc = envelope(&out);
    assert_eq!(doc["how"], "partly-restored");
    let mut listed: Vec<(String, String)> = doc["stays"]
        .as_array()
        .unwrap()
        .iter()
        .map(|stay| {
            assert_eq!(stay["path"], REBASED, "{doc}");
            let workspace = stay["workspace"].as_str().unwrap();
            let name = workspace.rsplit('/').next().unwrap().to_owned();
            (name, stay["commit"].as_str().unwrap().to_owned())
        })
        .collect();
    listed.sort();
    let stands: Vec<(String, String)> = weave
        .moved_since(&before)
        .into_iter()
        .map(|(ws, _, head)| (ws, head))
        .collect();
    assert_eq!(listed, stands, "{doc}");

    let (weave, _) = Weave::killed_as_its_cleanup_ends();
    let out = run(&["abort", "--json"], &weave.seat);
    assert_eq!(out.status.code(), Some(3), "{}", describe(&out));
    let doc = envelope(&out);
    assert_eq!(doc["how"], "landed");
    assert!(doc.get("stays").is_none(), "{doc}");
}
