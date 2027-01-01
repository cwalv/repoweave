//! Which setters start an integration's tool: those whose own change touches what
//! the tool reads, or that can't tell. A stand-in on `PATH` is cargo.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::common;
use common::{git_in, PushWorkspace};

const APP: &str = "github/acme/app";
pub(super) const LIB: &str = "github/acme/lib";
/// No crate at first.
const TOOL: &str = "github/acme/tool";
pub(super) const LOCK: &str = "Cargo.lock";
const LEDGER: &str = ".rwv-owned-digests";
const TO_DEPENDENCY: &[&str] = &["member", "set-role", LIB, "dependency"];
const TO_OWNED: &[&str] = &["member", "set-role", LIB, "owned"];
const TO_REFERENCE: &[&str] = &["member", "set-role", LIB, "reference"];
const SET: [&str; 2] = ["integration", "set"];
const LOCKED: &[&str] = &[SET[0], SET[1], "cargo-workspace", "locked", "true"];
pub(super) const CONFIG: &str = ".cargo/config.toml";
const SHOWS_THE_CONFIG: &[&str] = &[
    SET[0],
    SET[1],
    "static-files",
    "files",
    "[\".cargo/config.toml\"]",
];
/// The lock it makes says which members it was made from.
pub(super) const MAKES_THE_LOCK: &str =
    "{ echo 'version = 4'; grep '^members' Cargo.toml | sed 's/^/# /'; } > made && \
     cat made > Cargo.lock && rm made";

pub(super) struct Weave {
    pub(super) w: PushWorkspace,
    bin: PathBuf,
}

impl Weave {
    /// Two crates, and the lock that cargo made of them in the commit.
    pub(super) fn new() -> Self {
        let w = common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned"), (TOOL, "owned")]);
        let bin = w.workspace.parent().unwrap().join("stand-ins");
        std::fs::create_dir_all(&bin).unwrap();
        let weave = Self { w, bin };
        weave.cargo(MAKES_THE_LOCK);
        for member in [APP, LIB] {
            weave.has_version(member, "0.1.0");
        }
        weave.done(&["lock", "--commit"]);
        weave.done(&["doctor", "--fix"]);
        weave.commit_all("as made");
        assert!(weave.lock().contains(LIB));
        assert_eq!(weave.stale(), Vec::<String>::new());
        weave.starts();
        weave
    }

    /// With a config of cargo's in the commit that the root doesn't show.
    fn with_a_config() -> Self {
        let weave = Self::new();
        weave.done(&["integration", "set-enabled", "static-files", "true"]);
        let config = weave.project().join(CONFIG);
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(config, "[net]\n").unwrap();
        weave.commit_all("a config");
        weave.starts();
        weave
    }

    fn has_version(&self, member: &str, version: &str) {
        let (dir, name) = (self.w.workspace.join(member), &member[12..]);
        let package = format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\n");
        std::fs::write(dir.join("Cargo.toml"), package).unwrap();
        git_in(&dir, &["add", "-A"]);
        git_in(&dir, &["commit", "-q", "-m", version]);
    }

    pub(super) fn tool(&self, name: &str, does: &str) {
        let ran = self.bin.join("ran");
        let script = format!(
            "#!/bin/sh\necho \"{name} $@\" >> '{}'\n{does}\n",
            ran.display()
        );
        common::write_executable(&self.bin.join(name), script);
    }

    pub(super) fn cargo(&self, does: &str) {
        self.tool("cargo", does);
    }

    /// What was started since this was asked last.
    pub(super) fn starts(&self) -> Vec<String> {
        let ran = self.bin.join("ran");
        let text = std::fs::read_to_string(&ran).unwrap_or_default();
        let _ = std::fs::remove_file(ran);
        text.lines().map(str::to_owned).collect()
    }

    fn rwv(&self, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap_or_default();
        let mut rwv = common::rwv_std();
        rwv.args(args)
            .current_dir(&self.w.workspace)
            .env("PATH", format!("{}:{path}", self.bin.display()));
        rwv
    }

    pub(super) fn run(&self, args: &[&str]) -> Output {
        self.rwv(args).output().expect("rwv runs")
    }

    #[track_caller]
    pub(super) fn done(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let said = common::cli::describe(&out);
        assert_eq!(out.status.code(), Some(0), "rwv {args:?}: {said}");
        said
    }

    pub(super) fn project(&self) -> PathBuf {
        self.w.workspace.join("projects/proj")
    }

    pub(super) fn git(&self, args: &[&str]) -> String {
        git_in(self.project(), args)
    }

    pub(super) fn commit_all(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
    }

    pub(super) fn lock(&self) -> String {
        std::fs::read_to_string(self.project().join(LOCK)).unwrap()
    }

    fn append(&self, file: &Path, text: &str) {
        let was = std::fs::read_to_string(file).unwrap();
        std::fs::write(file, was + text).unwrap();
    }

    /// How many entries the project's store keeps, one of each plan that changed
    /// something in a store.
    pub(super) fn entries(&self) -> usize {
        let log = self.project().join(".git/logs/refs/rwv/entries/log");
        let log = std::fs::read_to_string(log).unwrap_or_default();
        let ids = log.lines().map(|line| line.split(' ').nth(1).unwrap());
        let kept: Vec<String> = ids
            .map(|id| self.git(&["show", "-s", "--format=%B", id]))
            .collect();
        kept.iter().filter(|text| text.contains("\"verb\"")).count()
    }

    pub(super) fn commits(&self) -> usize {
        let count = self.git(&["rev-list", "--count", "HEAD"]);
        count.trim().parse().unwrap()
    }

    fn ledger(&self) -> serde_json::Value {
        let text = std::fs::read_to_string(self.project().join(LEDGER)).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn notes(&self, inputs: &serde_json::Value) {
        let mut ledger = self.ledger();
        ledger["generated"][LOCK]["inputs"] = inputs.clone();
        std::fs::write(self.project().join(LEDGER), ledger.to_string()).unwrap();
    }

    /// The remedy of each lock that doctor says no longer follows.
    fn stale(&self) -> Vec<String> {
        let out = self.run(&["doctor", "--json"]);
        let said: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let advisories = said["advisories"].as_array().unwrap().iter();
        let stale = advisories.filter(|it| it["kind"] == "derived-state-stale");
        stale
            .map(|it| it["remedy"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[test]
fn a_role_that_leaves_what_cargo_reads_as_it_is_starts_no_tool_and_is_one_entry() {
    for has_a_wrapper in [false, true] {
        let weave = Weave::new();
        if has_a_wrapper {
            weave.tool("sccache", "");
            let wrapper = ["cargo-workspace", "rustc-wrapper", "\"sccache\""];
            weave.done(&[&SET[..], &wrapper].concat());
            assert!(weave.w.workspace.join(CONFIG).exists());
            weave.starts();
        }
        is_one_entry_for_each_role(&weave);
    }
}

fn is_one_entry_for_each_role(weave: &Weave) {
    for role in [TO_DEPENDENCY, TO_OWNED] {
        let (entries, commits, lock) = (weave.entries(), weave.commits(), weave.lock());

        let said = weave.done(role);

        assert_eq!(weave.starts(), Vec::<String>::new(), "{role:?}: {said}");
        assert_eq!(weave.entries(), entries + 1, "{role:?}: {said}");
        assert_eq!(weave.commits(), commits + 1, "{role:?}: {said}");
        assert_eq!(weave.lock(), lock);
        assert_eq!(weave.git(&["status", "--porcelain"]), "", "{said}");
        assert_eq!(weave.stale(), Vec::<String>::new(), "{role:?}");
    }
}

#[test]
fn a_change_to_what_cargo_reads_starts_it() {
    // What the plan after the tool changes in a store is the lock's commit, if any.
    for (args, starts, kept) in [
        (TO_REFERENCE, "cargo fetch", 2),
        (LOCKED, "cargo fetch --locked", 1),
        (SHOWS_THE_CONFIG, "cargo fetch", 1),
    ] {
        let weave = Weave::with_a_config();
        let entries = weave.entries();

        let said = weave.done(args);

        assert_eq!(weave.starts(), [starts], "{args:?}: {said}");
        assert_eq!(weave.entries(), entries + kept, "{args:?}: {said}");
        assert_eq!(weave.stale(), Vec::<String>::new(), "{args:?}");
        assert_eq!(weave.git(&["status", "--porcelain"]), "", "{said}");
    }
}

/// The one status left is that of what stays uncommitted once all is written.
#[test]
fn what_cargo_cannot_have_changed_is_not_asked_again_once_it_ran() {
    let weave = Weave::new();
    let trace = weave.w.workspace.parent().unwrap().join("trace");
    let before = trace.with_extension("before");
    weave.cargo(&format!(
        "{MAKES_THE_LOCK}\ncp '{}' '{}'",
        trace.display(),
        before.display()
    ));

    let out = weave
        .rwv(TO_REFERENCE)
        .env("GIT_TRACE2_EVENT", &trace)
        .output();

    let said = common::cli::describe(&out.expect("rwv runs"));
    assert_eq!(weave.starts(), ["cargo fetch"], "{said}");
    let starts = |of: &Path, git: &str| {
        let text = std::fs::read_to_string(of).unwrap();
        let events = text.lines().map(|line| serde_json::from_str(line).unwrap());
        let starts = events.filter(|event: &serde_json::Value| event["event"] == "start");
        let args = starts.map(|event| event["argv"].as_array().unwrap().clone());
        args.filter(|args| args.iter().any(|arg| arg == git))
            .count()
    };
    for (git, again) in [("status", 1), ("ls-tree", 0)] {
        let first = starts(&before, git);
        assert!(first > 0, "{git}: {said}");
        assert_eq!(starts(&trace, git), first + again, "{git}: {said}");
    }
    assert!(!weave.git(&["show", "HEAD:Cargo.lock"]).contains(LIB));
    assert_eq!(weave.git(&["status", "--porcelain"]), "", "{said}");
}

#[test]
fn what_a_person_does_to_the_project_while_cargo_runs_is_seen() {
    let meanwhile = |does: &str| {
        let weave = Weave::new();
        let project = weave.project();
        std::fs::write(project.join("notes"), "old\n").unwrap();
        weave.commit_all("notes");
        weave.cargo(&format!(
            "{MAKES_THE_LOCK}\ncd '{}' && {does}",
            project.display()
        ));
        let out = weave.run(TO_REFERENCE);
        assert_eq!(weave.starts(), ["cargo fetch"]);
        (weave, out.status.success(), common::cli::describe(&out))
    };
    let role = "role = \"reference\"";

    let (weave, is_done, said) = meanwhile("echo '# mine' >> rwv.toml && echo mine > notes");
    assert!(is_done, "{said}");
    for recorded in ["HEAD:rwv.toml", ":rwv.toml"] {
        let text = weave.git(&["show", recorded]);
        assert!(
            text.contains(role) && !text.contains("# mine"),
            "{recorded}"
        );
    }
    let file = std::fs::read_to_string(weave.project().join("rwv.toml")).unwrap();
    assert!(file.contains(role) && file.contains("# mine"), "{file}");
    assert_eq!(weave.git(&["show", "HEAD:notes"]), "old");
    assert_eq!(
        weave.git(&["diff", "--name-only", "HEAD"]),
        "notes\nrwv.toml"
    );

    let (weave, is_done, said) = meanwhile("echo '# mine' >> rwv.toml && git add rwv.toml");
    assert!(is_done, "{said}");
    let committed = weave.git(&["show", "HEAD:rwv.toml"]);
    let staged = weave.git(&["show", ":rwv.toml"]);
    assert!(committed.contains(role) && !committed.contains("# mine"));
    assert!(staged.contains(role) && staged.contains("# mine"));
    assert_eq!(weave.git(&["status", "--porcelain"]), "M  rwv.toml");

    let (weave, is_done, said) = meanwhile("git commit -q --allow-empty -m theirs");
    assert!(is_done, "{said}");
    assert_eq!(weave.git(&["log", "-1", "--format=%s", "HEAD~1"]), "theirs");
    assert!(weave.git(&["show", "HEAD:rwv.toml"]).contains(role));
    assert_eq!(weave.git(&["status", "--porcelain"]), "", "{said}");

    let (weave, is_done, said) = meanwhile("git rev-parse HEAD > .git/MERGE_HEAD");
    assert!(!is_done, "{said}");
    assert!(said.contains("is not committed"), "{said}");
    assert!(!weave.git(&["show", "HEAD:rwv.toml"]).contains(role));
}

/// A hook of the commit runs once all was looked at, and before anything is claimed.
#[test]
fn what_a_person_does_once_the_look_after_cargo_was_made_is_seen() {
    for stages in [false, true] {
        let weave = Weave::new();
        let project = weave.project();
        let ran = weave.bin.join("hook-ran");
        let adds = if stages { "git add rwv.toml" } else { ":" };
        let hook = project.join(".git/hooks/pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        let script = format!(
            "#!/bin/sh\n[ -e '{ran}' ] && exit 0\n: > '{ran}'\nunset GIT_DIR GIT_INDEX_FILE \
             GIT_WORK_TREE\ncd '{}' && echo '# mine' >> rwv.toml && {adds}\n",
            project.display(),
            ran = ran.display()
        );
        common::write_executable(&hook, script);

        let said = weave.done(TO_REFERENCE);

        assert!(ran.exists(), "{said}");
        let text = |of: &str| weave.git(&["show", of]);
        let [committed, staged] = ["HEAD:rwv.toml", ":rwv.toml"].map(text);
        let file = std::fs::read_to_string(project.join("rwv.toml")).unwrap();
        for (text, is_mine) in [(committed, false), (staged, stages), (file, true)] {
            assert!(text.contains("role = \"reference\""), "{stages}: {text}");
            assert_eq!(text.contains("# mine"), is_mine, "{stages}: {text}");
        }
    }
}

#[test]
fn a_pin_that_moves_starts_it_though_no_file_that_rwv_writes_for_it_changed() {
    let weave = Weave::new();
    let app = weave.w.workspace.join(APP);
    git_in(&app, &["switch", "-q", "-c", "dev"]);
    weave.has_version(APP, "0.2.0");
    git_in(&app, &["switch", "-q", "main"]);
    let part = weave.git(&["show", "HEAD:Cargo.toml"]);

    let said = weave.done(&["member", "set-branch", APP, "dev"]);

    assert_eq!(weave.starts(), ["cargo fetch"], "{said}");
    assert_eq!(weave.git(&["show", "HEAD:Cargo.toml"]), part);
    assert_eq!(weave.git(&["status", "--porcelain"]), "", "{said}");
}

/// Every branch stands by then, so the line that is named is the one that commits.
#[test]
fn a_split_whose_commit_fails_once_cargo_ran_is_committed_by_the_line_it_names() {
    let weave = Weave::new();
    let app = weave.w.workspace.join(APP);
    weave.done(&["branch", "create", "env", "--declared"]);
    weave.has_version(APP, "0.2.0");
    let hook = weave.project().join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    common::write_executable(&hook, "#!/bin/sh\nexit 1\n");
    weave.starts();

    let out = weave.run(&["member", "split-branch", APP]);

    let said = common::cli::describe(&out);
    assert!(!out.status.success(), "{said}");
    assert_eq!(weave.starts(), ["cargo fetch"], "{said}");
    assert!(
        said.contains("stands in the files and the members' clones"),
        "{said}"
    );
    let on = git_in(&app, &["branch", "--show-current"]);
    let shared = git_in(&app, &["rev-parse", "main"]);
    assert_eq!(
        (on, shared),
        ("env".to_owned(), git_in(&app, &["rev-parse", "env^"]))
    );
    std::fs::remove_file(hook).unwrap();
    let line = common::cli::printed_rwv_command(&said, "lock --commit", &[]);
    let line: Vec<&str> = line.iter().map(String::as_str).collect();
    weave.done(&line);
    assert!(weave.git(&["show", "HEAD:rwv.toml"]).contains("\"env\""));
    assert_eq!(weave.git(&["status", "--porcelain"]), "");
}

#[test]
fn where_it_cannot_be_told_that_the_lock_follows_cargo_is_started() {
    type Stands = fn(&Weave);
    let cases: [(&str, Stands, &str); 8] = [
        (
            "the lock is missing",
            |weave| {
                std::fs::remove_file(weave.project().join(LOCK)).unwrap();
            },
            "cargo generate-lockfile",
        ),
        (
            "no commit has the lock",
            |weave| {
                weave.git(&["rm", "-q", "--cached", LOCK]);
                common::commit_staged(weave.project(), "no lock");
            },
            "cargo fetch",
        ),
        (
            "the lock does not read",
            |weave| {
                std::fs::write(weave.project().join(LOCK), "<<<\n").unwrap();
                weave.commit_all("no TOML");
            },
            "cargo generate-lockfile",
        ),
        (
            "a person edited Cargo.toml",
            |weave| weave.append(&weave.project().join("Cargo.toml"), "\n[profile.dev]\n"),
            "cargo fetch",
        ),
        (
            "a pin was moved, and no commit has it",
            |weave| {
                weave.has_version(APP, "0.2.0");
                weave.done(&["lock"]);
            },
            "cargo fetch",
        ),
        (
            "a member has become a crate since",
            |weave| {
                let tool = weave.w.workspace.join(TOOL);
                std::fs::write(tool.join("Cargo.toml"), "[package]\nname = \"tool\"\n").unwrap();
                git_in(&tool, &["add", "-A"]);
                git_in(&tool, &["commit", "-q", "-m", "a crate"]);
                weave.done(&["lock", "--commit"]);
            },
            "cargo fetch",
        ),
        (
            "the root shows no Cargo.toml",
            |weave| std::fs::remove_file(weave.w.workspace.join("Cargo.toml")).unwrap(),
            "cargo fetch",
        ),
        (
            "another lock stands in the place of its link",
            |weave| {
                let at_root = weave.w.workspace.join(LOCK);
                std::fs::remove_file(&at_root).unwrap();
                std::fs::write(at_root, "version = 4\n").unwrap();
            },
            "cargo fetch",
        ),
    ];
    for (what, stands, starts) in cases {
        let weave = Weave::new();
        stands(&weave);

        let said = weave.run(TO_DEPENDENCY);

        let said = common::cli::describe(&said);
        assert_eq!(weave.starts(), [starts], "{what}: {said}");
        assert!(weave.lock().contains(LIB), "{what}: {said}");
    }
}

#[test]
fn a_run_killed_before_cargo_wrote_the_lock_starts_it_again_by_the_same_line() {
    for (args, starts) in [
        (TO_REFERENCE, "cargo fetch"),
        (LOCKED, "cargo fetch --locked"),
        (SHOWS_THE_CONFIG, "cargo fetch"),
    ] {
        let weave = Weave::with_a_config();
        weave.cargo("kill -9 $PPID; sleep 1");
        assert_eq!(weave.run(args).status.code(), None);
        weave.starts();

        weave.cargo(MAKES_THE_LOCK);
        let said = weave.done(args);

        assert_eq!(weave.starts(), [starts], "{args:?}: {said}");
        assert_eq!(weave.lock().contains(LIB), args != TO_REFERENCE, "{said}");
        assert_eq!(weave.git(&["status", "--porcelain"]), "", "{said}");
    }
}

#[test]
fn a_wrong_note_of_what_the_lock_was_made_from_changes_nothing_about_who_starts_cargo() {
    let weave = Weave::new();
    let inputs = |weave: &Weave| weave.ledger()["generated"][LOCK]["inputs"].clone();
    let with_lib = inputs(&weave);
    weave.done(TO_REFERENCE);
    let without_lib = inputs(&weave);
    assert_ne!(with_lib, without_lib);
    weave.done(TO_OWNED);
    weave.starts();

    weave.notes(&without_lib);
    let said = weave.done(TO_DEPENDENCY);
    assert_eq!(weave.starts(), Vec::<String>::new(), "{said}");

    weave.notes(&without_lib);
    let said = weave.done(TO_REFERENCE);
    assert_eq!(weave.starts(), ["cargo fetch"], "{said}");
    assert!(!weave.lock().contains(LIB), "{said}");
}

#[test]
fn a_lock_that_was_out_of_date_before_stays_so_and_doctor_goes_on_saying_it() {
    let weave = Weave::new();
    weave.has_version(APP, "0.2.0");
    weave.done(&["lock", "--commit"]);
    assert_eq!(weave.stale(), ["rwv materialize"]);

    let said = weave.done(TO_DEPENDENCY);

    assert_eq!(weave.starts(), Vec::<String>::new(), "{said}");
    assert_eq!(weave.stale(), ["rwv materialize"], "{said}");
    weave.done(&["materialize"]);
    assert_eq!(weave.starts(), ["cargo fetch"]);
    assert_eq!(weave.stale(), Vec::<String>::new());
}

/// Doctor has no word for a lock of npm's that no longer follows.
#[test]
fn a_tool_whose_lock_doctor_cannot_call_out_of_date_is_started_by_every_role() {
    let weave = Weave::new();
    let package = "{\"name\": \"app\", \"version\": \"1.0.0\"}\n";
    let app = weave.w.workspace.join(APP);
    std::fs::write(app.join("package.json"), package).unwrap();
    git_in(&app, &["add", "-A"]);
    git_in(&app, &["commit", "-q", "-m", "a package"]);
    weave.tool("npm", "echo '{}' > package-lock.json");
    weave.done(&["lock", "--commit"]);
    weave.done(&["integration", "set-enabled", "npm-workspaces", "true"]);
    weave.done(&["materialize"]);
    weave.commit_all("with npm");
    let package = package.replace("1.0.0", "2.0.0");
    std::fs::write(app.join("package.json"), package).unwrap();
    git_in(&app, &["commit", "-q", "-a", "-m", "another version"]);
    weave.done(&["lock", "--commit"]);
    let out = common::cli::describe(&weave.run(&["doctor"]));
    assert!(!out.contains("package-lock.json"), "{out}");
    weave.starts();

    let said = weave.done(TO_DEPENDENCY);

    assert_eq!(weave.starts(), ["npm install"], "{said}");
}
