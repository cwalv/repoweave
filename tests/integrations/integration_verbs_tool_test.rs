//! `rwv integration set-enabled`, `swap` and `set`, and `rwv member remove`, `move`
//! and `set-branch`, where an integration's tool has work: the files first, then the tool,
//! then the one commit, a move's in each of its projects. A stand-in on `PATH` is
//! the tool.
#![cfg(unix)]

use std::path::PathBuf;
use std::process::{Command, Output};

use crate::common;
use common::{git_in, PushWorkspace};

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";
const REMOVE: &[&str] = &["member", "remove", LIB, "--delete"];
const MOVE: &[&str] = &["member", "move", LIB, "--to", "tools"];
const NPM: &str = "npm-workspaces";
const ON: &[&str] = &["integration", "set-enabled", NPM, "true"];
const OFF: &[&str] = &["integration", "set-enabled", NPM, "false"];
const LOCK: &str = "package-lock.json";
const PNPM: &str = "#!/bin/sh\n[ \"$1\" = --version ] && echo 12.0.0 && exit 0\n\
                    echo \"by pnpm\" > projects/proj/pnpm-lock.yaml\n";
/// What a stand-in does to the rwv that runs it.
const KILLS_RWV: &str = "kill -9 $PPID; sleep 1";
const BY_HAND: &str = "# by hand\n";
const GOES_ON: &str = "go on with the rest of the command";
/// As `member set-recurse-submodules` and its two arguments.
const SETS_APP: [&str; 3] = ["member", "set-recurse-submodules", APP];

struct Weave {
    w: PushWorkspace,
    bin: PathBuf,
}

impl Weave {
    /// `npm-workspaces` is off in the commit, and the app has a `package.json`.
    fn new() -> Self {
        Self::of(common::build_workspace("proj", &[(APP, "owned")]))
    }

    fn of(w: PushWorkspace) -> Self {
        let app = w.workspace.join(APP).join("package.json");
        std::fs::write(app, "{\"name\": \"app\", \"version\": \"1.0.0\"}\n").unwrap();
        let bin = w.workspace.parent().unwrap().join("stand-ins");
        std::fs::create_dir_all(&bin).unwrap();
        let weave = Self { w, bin };
        weave.npm("echo made > package-lock.json");
        weave.done(OFF);
        weave.commit_all("off");
        assert_eq!(weave.ran(), Vec::<String>::new());
        weave
    }

    /// Where it's on for the app and for a library that its remote has.
    fn with_a_library() -> Self {
        let members = [(APP, "owned"), (LIB, "owned")];
        let weave = Self::of(common::build_workspace("proj", &members));
        let lib = weave.library();
        std::fs::write(
            lib.join("package.json"),
            "{\"name\": \"lib\", \"version\": \"1.0.0\"}\n",
        )
        .unwrap();
        git_in(&lib, &["add", "-A"]);
        git_in(&lib, &["commit", "-q", "-m", "a package"]);
        git_in(&lib, &["push", "-q", "origin", "HEAD:main"]);
        weave.done(ON);
        assert!(weave.committed("package.json").contains(LIB));
        weave
    }

    fn library(&self) -> PathBuf {
        self.w.workspace.join(LIB)
    }

    /// Where it's on, with a lock that its tool made.
    fn with_npm() -> Self {
        let weave = Self::new();
        weave.done(ON);
        assert_eq!(weave.committed(LOCK), "made\n");
        weave
    }

    fn npm(&self, does: &str) {
        let ran = self.bin.join("ran");
        let script = format!("#!/bin/sh\necho \"$@\" >> '{}'\n{does}\n", ran.display());
        common::write_executable(&self.bin.join("npm"), script);
    }

    fn ran(&self) -> Vec<String> {
        let ran = std::fs::read_to_string(self.bin.join("ran")).unwrap_or_default();
        ran.lines().map(str::to_owned).collect()
    }

    fn rwv(&self, args: &[&str]) -> Command {
        let path = std::env::var("PATH").unwrap_or_default();
        let path = format!("{}:{path}", self.bin.display());
        let mut rwv = common::rwv_std();
        rwv.args(args)
            .current_dir(&self.w.workspace)
            .env("PATH", path);
        rwv
    }

    fn run(&self, args: &[&str]) -> Output {
        self.rwv(args).output().expect("rwv runs")
    }

    fn sets_app(&self, recurse: &str) -> String {
        self.done(&[&SETS_APP[..], &[recurse]].concat())
    }

    fn names_nothing_cut_short(&self) {
        let told = self.done(&["status"]);
        assert!(!told.contains("cut short"), "{told}");
    }

    /// What a command says that comes upon a run cut short before its commit.
    fn names_the_rest_of_it(told: &str) {
        assert!(told.contains("cut short"), "{told}");
        assert!(told.contains(GOES_ON), "{told}");
        assert!(told.contains(&format!("rwv {}", ON.join(" "))), "{told}");
    }

    fn done(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert_eq!(out.status.code(), Some(0), "{}", said(&out));
        said(&out)
    }

    fn project(&self) -> PathBuf {
        self.w.workspace.join("projects/proj")
    }

    fn git(&self, args: &[&str]) -> String {
        git_in(self.project(), args)
    }

    fn commit_all(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
    }

    fn commits(&self) -> usize {
        self.git(&["rev-list", "--count", "HEAD"])
            .trim()
            .parse()
            .unwrap()
    }

    fn committed(&self, file: &str) -> String {
        self.git(&["show", &format!("HEAD:{file}")]) + "\n"
    }

    fn tracks(&self, file: &str) -> bool {
        !self.git(&["ls-tree", "HEAD", "--", file]).trim().is_empty()
    }

    fn file(&self, file: &str) -> String {
        std::fs::read_to_string(self.project().join(file)).unwrap()
    }

    fn write(&self, file: &str, text: &str) {
        std::fs::write(self.project().join(file), text).unwrap();
    }

    fn status(&self) -> String {
        self.git(&["status", "--porcelain", "--untracked-files=all"])
    }

    fn pre_commit(&self, does: &str) -> PathBuf {
        let hooks = self.git(&["rev-parse", "--git-path", "hooks"]);
        let hook = self.project().join(hooks.trim()).join("pre-commit");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        common::write_executable(&hook, format!("#!/bin/sh\n{does}\n"));
        hook
    }

    fn edits_the_manifest(&self) {
        self.write("rwv.toml", &(self.file("rwv.toml") + BY_HAND));
    }

    /// The commit has npm on, and the person's edit is where it was.
    fn has_npm_and_the_edit_stays(&self) {
        let committed = self.committed("rwv.toml");
        assert!(committed.contains(&format!("[integrations.{NPM}]\nenabled = true")));
        assert!(!committed.contains(BY_HAND), "{committed}");
        assert!(self.file("rwv.toml").ends_with(BY_HAND));
        assert_eq!(self.file("rwv.toml").replace(BY_HAND, ""), committed);
    }
}

fn said(out: &Output) -> String {
    let of = |text: &[u8]| String::from_utf8_lossy(text).into_owned();
    of(&out.stdout) + &of(&out.stderr)
}

#[test]
fn the_one_commit_has_the_setting_the_files_and_what_the_tool_made() {
    let weave = Weave::new();
    let before = weave.commits();

    let said = weave.done(ON);

    assert_eq!(weave.ran(), ["install"]);
    assert_eq!(weave.commits(), before + 1, "{said}");
    assert_eq!(weave.committed(LOCK), "made\n");
    assert!(weave.committed("package.json").contains(APP));
    assert_eq!(weave.status(), "", "{said}");
    assert!(said.contains(&format!("Set enabled = true for the integration {NPM}")));

    let said = weave.done(ON);

    assert_eq!(weave.ran(), ["install", "install"]);
    assert_eq!(weave.commits(), before + 1);
    weave.names_nothing_cut_short();
    let nothing = format!("[integrations.{NPM}] already has enabled = true; nothing to change");
    assert!(said.contains(&nothing), "{said}");
    assert_eq!(weave.status(), "");
}

#[test]
fn a_persons_edit_stays_out_of_the_commit_that_comes_after_the_tool() {
    let weave = Weave::new();
    weave.edits_the_manifest();

    let said = weave.done(ON);

    weave.has_npm_and_the_edit_stays();
    assert_eq!(weave.committed(LOCK), "made\n", "{said}");
    assert_eq!(weave.status(), "M rwv.toml");
}

#[test]
fn a_tool_that_fails_is_named_with_what_the_commit_has_then() {
    let weave = Weave::new();
    weave.npm("echo half > package-lock.json; exit 7");
    let before = weave.commits();

    let said = weave.done(ON);

    assert_eq!(weave.commits(), before + 1);
    assert!(!weave.tracks(LOCK));
    assert_eq!(weave.file(LOCK), "half\n");
    for part in [
        format!("{NPM}: the install hook failed"),
        "npm install failed: npm ended with exit status: 7".to_owned(),
        format!("the commit has no {LOCK}"),
        "rwv materialize".to_owned(),
        format!("Set enabled = true for the integration {NPM}"),
    ] {
        assert!(said.contains(&part), "{part}\n{said}");
    }
    assert!(!said.contains("cut short"), "{said}");
    assert!(!weave.done(&["status"]).contains("cut short"));

    let weave = Weave::with_npm();
    weave.npm("exit 7");
    let said = weave.done(&["integration", "set", NPM, "locked", "true"]);
    assert!(said.contains("npm ci failed"), "{said}");
    assert!(
        said.contains(&format!("the commit has the old {LOCK}")),
        "{said}"
    );
    assert_eq!(weave.committed(LOCK), "made\n");
    assert_eq!(weave.status(), "");
}

#[test]
fn where_no_tool_is_to_run_the_change_is_one_commit_without_its_file() {
    for args in [
        &[
            "integration",
            "set-enabled",
            NPM,
            "true",
            "--no-materialize",
        ][..],
        &["integration", "set", NPM, "install", "false"],
    ] {
        let weave = Weave::new();
        if args.contains(&"install") {
            weave.done(&[
                "integration",
                "set-enabled",
                NPM,
                "true",
                "--no-materialize",
            ]);
        }
        let before = weave.commits();

        let said = weave.done(args);

        assert_eq!(weave.ran(), Vec::<String>::new());
        assert_eq!(weave.commits(), before + 1);
        assert!(!weave.tracks(LOCK));
        assert_eq!(weave.status(), "");
        assert!(said.contains("[skipped]"), "{said}");
    }
}

#[test]
fn what_a_killed_run_left_is_committed_by_the_same_line_without_a_persons_edit() {
    for (does, is_left) in [
        (KILLS_RWV.to_owned(), false),
        (format!("echo half > {LOCK}; {KILLS_RWV}"), true),
    ] {
        let weave = Weave::new();
        weave.npm(&does);
        weave.edits_the_manifest();
        let before = weave.commits();

        assert_eq!(weave.run(ON).status.code(), None);

        assert_eq!(weave.commits(), before);
        assert!(weave.file("rwv.toml").contains("enabled = true"));
        let line = format!("rwv integration set-enabled {NPM} true");
        let told = weave.done(&["status"]);
        assert!(told.contains("npm install"), "{told}");
        assert!(told.contains(&line), "{told}");

        weave.npm("echo made > package-lock.json");
        let said = weave.done(ON);

        weave.has_npm_and_the_edit_stays();
        assert_eq!(weave.commits(), before + 1, "{said}");
        assert_eq!(weave.file(LOCK), "made\n");
        assert_eq!(weave.tracks(LOCK), !is_left, "{said}");
        assert_eq!(
            said.contains("so it is not in the commit"),
            is_left,
            "{said}"
        );
        assert_eq!(said.contains("restore point"), is_left, "{said}");
    }
}

#[test]
fn a_run_killed_after_its_tool_is_named_and_the_same_line_makes_the_one_commit() {
    let weave = Weave::new();
    weave.edits_the_manifest();
    let gits_parent = "\"$(ps -o ppid= -p $PPID | tr -d ' ')\"";
    let kills = common::ends_its_own::ends_its_own(gits_parent, "rwv");
    let hook = weave.pre_commit(&format!("{kills}\nsleep 1"));
    let before = weave.commits();

    assert_eq!(weave.run(ON).status.code(), None);

    assert_eq!(weave.commits(), before);
    assert_eq!(weave.file(LOCK), "made\n");
    std::fs::remove_file(hook).unwrap();
    Weave::names_the_rest_of_it(&weave.done(&["status"]));
    Weave::names_the_rest_of_it(&weave.sets_app("true"));
    assert_eq!(weave.commits(), before);
    weave.names_nothing_cut_short();

    let said = weave.done(ON);
    weave.has_npm_and_the_edit_stays();
    assert_eq!(weave.commits(), before + 1, "{said}");
}

#[test]
fn a_commit_that_a_hook_refuses_leaves_the_change_in_the_files_with_the_line_that_commits_it() {
    let weave = Weave::new();
    weave.edits_the_manifest();
    let hook = weave.pre_commit("exit 1");
    let before = weave.commits();

    let out = weave.run(ON);

    assert_eq!(out.status.code(), Some(1), "{}", said(&out));
    let line = format!("`rwv integration set-enabled {NPM} true` commits it");
    assert!(said(&out).contains(&line), "{}", said(&out));
    assert_eq!(weave.commits(), before);
    assert!(weave.file("rwv.toml").contains("enabled = true"));
    weave.names_nothing_cut_short();

    std::fs::remove_file(hook).unwrap();
    weave.done(ON);
    weave.has_npm_and_the_edit_stays();
    assert_eq!(weave.committed(LOCK), "made\n");
}

#[test]
fn a_setting_changed_while_the_tool_runs_stays_and_nothing_is_committed() {
    let weave = Weave::new();
    weave.npm("sed -i.was 's/enabled = true/enabled = false/' projects/proj/rwv.toml");
    let before = weave.commits();

    let out = weave.run(ON);

    assert_eq!(out.status.code(), Some(3), "{}", said(&out));
    assert_eq!(weave.commits(), before);
    assert!(weave.file("rwv.toml").contains("enabled = false"));
    let line = format!("rwv integration set-enabled {NPM} true");
    assert!(said(&out).contains(&line), "{}", said(&out));
    weave.names_nothing_cut_short();

    let weave = Weave::new();
    weave.npm("sed -i.was 's/enabled = true/enabled = false/' projects/proj/rwv.toml; exit 7");
    let out = weave.run(ON);
    assert_eq!(out.status.code(), Some(3), "{}", said(&out));
    assert!(said(&out).contains("npm install failed"), "{}", said(&out));
}

#[test]
fn another_rwv_writes_the_project_while_the_tool_runs_and_both_changes_are_committed() {
    let weave = Weave::new();
    let another = weave.bin.join("another");
    let as_the_tool_ends = weave.bin.join("as-the-tool-ends");
    weave.npm(&format!(
        "('{}' {} false > '{another}' 2>&1; echo \"exit $?\" >> '{another}') &\n\
         n=0\nuntil grep -qs '^exit' '{another}' || [ $n = 600 ]; do sleep 0.1; n=$((n + 1)); done\n\
         cp '{another}' '{}'\necho made > package-lock.json",
        common::rwv_binary().display(),
        SETS_APP.join(" "),
        as_the_tool_ends.display(),
        another = another.display()
    ));
    let before = weave.commits();

    let said = weave.done(ON);

    let another = std::fs::read_to_string(as_the_tool_ends).unwrap();
    assert!(another.ends_with("exit 0\n"), "{another}");
    assert!(!another.contains("cut short"), "{another}");
    assert_eq!(weave.commits(), before + 2, "{said}\n{another}");
    let npm_is_on = format!("[integrations.{NPM}]\nenabled = true");
    let theirs = weave.git(&["show", "HEAD~1:rwv.toml"]);
    assert!(theirs.contains("recurse-submodules = false"), "{theirs}");
    assert!(!theirs.contains(&npm_is_on), "{theirs}");
    let both = weave.committed("rwv.toml");
    assert!(both.contains("recurse-submodules = false"), "{both}");
    assert!(both.contains(&npm_is_on), "{both}");
    assert_eq!(weave.committed(LOCK), "made\n");
    assert_eq!(weave.status(), "", "{said}");
}

#[test]
fn ctrl_c_while_the_tool_runs_leaves_no_commit_and_the_line_that_makes_it() {
    use std::os::unix::process::ExitStatusExt;
    let weave = Weave::new();
    weave.npm("trap '' INT; kill -INT 0; echo made > package-lock.json");
    let before = weave.commits();

    let out = common::job::as_foreground_job(&mut weave.rwv(ON))
        .output()
        .unwrap();

    assert_eq!(out.status.signal(), Some(2), "{}", said(&out));
    assert_eq!(weave.commits(), before);
    assert!(weave.file("rwv.toml").contains("enabled = true"));
    Weave::names_the_rest_of_it(&weave.done(&["status"]));

    weave.npm("echo made > package-lock.json");
    weave.done(ON);
    assert_eq!(weave.commits(), before + 1);
    weave.names_nothing_cut_short();
}

#[test]
fn a_commit_made_while_the_tool_runs_leaves_its_file_alone_to_commit() {
    let weave = Weave::new();
    weave.npm(
        "git -C projects/proj commit -q -a -m theirs && git -C projects/proj add package.json && \
         git -C projects/proj commit -q -m 'theirs too'; echo made > package-lock.json",
    );

    let said = weave.done(ON);

    assert_eq!(
        weave.git(&["log", "-1", "--format=%s", "HEAD~1"]),
        "theirs too"
    );
    assert_eq!(
        weave
            .git(&["show", "--format=", "--name-only", "HEAD"])
            .trim(),
        LOCK
    );
    assert_eq!(weave.status(), "", "{said}");
}

#[test]
fn what_a_tool_put_in_its_links_place_goes_to_the_project_and_the_link_is_back() {
    let weave = Weave::new();
    weave.npm("rm -f package-lock.json; echo made > package-lock.json");

    let said = weave.done(ON);

    let at_root = weave.w.workspace.join(LOCK);
    assert!(at_root.is_symlink(), "{said}");
    assert_eq!(std::fs::read_to_string(at_root).unwrap(), "made\n");
    assert_eq!(weave.committed(LOCK), "made\n");
    assert_eq!(weave.status(), "");
}

#[test]
fn a_lock_a_person_changed_is_kept_and_stays_out_with_the_lines_that_commit_it() {
    let weave = Weave::with_npm();
    weave.write(LOCK, "mine\n");
    weave.npm("echo again > package-lock.json");

    let said = weave.done(&["integration", "set", NPM, "install", "true"]);

    assert_eq!(weave.committed(LOCK), "made\n");
    assert_eq!(weave.file(LOCK), "again\n");
    let restore = said
        .lines()
        .find(|line| line.contains("restore-point restore"));
    assert!(restore.is_some(), "{said}");
    let lines: Vec<&str> = said
        .lines()
        .filter(|line| line.starts_with("    git "))
        .collect();
    assert_eq!(lines.len(), 2, "{said}");
    for line in lines {
        let words: Vec<&str> = line.trim().split(' ').skip(1).collect();
        git_in(&weave.w.workspace, &words);
    }
    assert_eq!(weave.committed(LOCK), "again\n");
    assert_eq!(weave.status(), "");
}

#[test]
fn an_integration_goes_off_with_its_files_and_a_persons_change_there_is_kept() {
    let weave = Weave::with_npm();
    let mine = weave.file("package.json").replace(APP, "github/acme/mine");
    weave.write("package.json", &mine);
    weave.write(LOCK, "mine\n");
    let before = weave.commits();

    let said = weave.done(OFF);

    assert_eq!(weave.commits(), before + 1);
    assert!(
        !weave.tracks(LOCK) && !weave.project().join(LOCK).exists(),
        "{said}"
    );
    assert!(!weave.w.workspace.join(LOCK).is_symlink());
    assert_eq!(weave.status(), "", "{said}");
    let line = said
        .lines()
        .find(|line| line.contains("restore-point restore"));
    let line = line.unwrap_or_else(|| panic!("{said}")).trim();
    let words: Vec<&str> = line.split(' ').skip(1).collect();
    weave.done(&words);
    let restored = |file| common::read_normalized(weave.project().join(file));
    assert_eq!(restored(LOCK), "mine\n");
    assert_eq!(restored("package.json"), mine);
}

#[test]
fn a_swap_is_one_commit_with_the_files_of_both_and_the_new_tools_lock() {
    let weave = Weave::with_npm();
    common::write_executable(&weave.bin.join("pnpm"), PNPM);
    let before = weave.commits();
    let swap = &["integration", "swap", NPM, "pnpm-workspaces"];

    let said = weave.done(swap);

    assert_eq!(weave.commits(), before + 1, "{said}");
    assert!(!weave.tracks(LOCK) && !weave.project().join(LOCK).exists());
    assert_eq!(weave.committed("pnpm-lock.yaml"), "by pnpm\n");
    assert!(weave.tracks("pnpm-workspace.yaml"));
    assert_eq!(weave.status(), "", "{said}");

    let changed = PNPM.replace("by pnpm", "by pnpm again");
    common::write_executable(&weave.bin.join("pnpm"), changed);
    let said = weave.done(swap);
    assert!(said.contains("already off"), "{said}");
    assert_eq!(weave.committed("pnpm-lock.yaml"), "by pnpm again\n");
}

#[test]
fn what_another_integration_s_table_has_wrong_refuses_before_anything_is_written() {
    let malformed = "\n[integrations.cargo-workspace]\nexclude = 7\n";
    let rivals = "\n[integrations.pnpm-workspaces]\nenabled = true\n";
    let vscode_off = &["integration", "set-enabled", "vscode-workspace", "false"];
    for (weave, by_hand, args) in [
        (Weave::new(), malformed, ON),
        (Weave::with_npm(), rivals, vscode_off),
    ] {
        weave.write("rwv.toml", &(weave.file("rwv.toml") + by_hand));
        let before = (weave.file("rwv.toml"), weave.status(), weave.commits());

        let out = weave.run(args);

        assert_eq!(out.status.code(), Some(1), "{}", said(&out));
        assert!(said(&out).contains("nothing was changed"), "{}", said(&out));
        let after = (weave.file("rwv.toml"), weave.status(), weave.commits());
        assert_eq!(after, before);
    }
}

#[test]
fn a_file_the_change_newly_shows_goes_in_as_it_stands_and_a_tracked_one_keeps_its_edit() {
    let weave = Weave::new();
    weave.write("tracked", "committed\n");
    weave.commit_all("a file");
    weave.write("tracked", "edited\n");
    common::write_executable(&weave.project().join("new"), "new\n");
    let files = "[\"new\", \"tracked\"]";

    weave.done(&["integration", "set", "static-files", "files", files]);
    assert!(!weave.tracks("new"));

    let said = weave.done(&["integration", "set-enabled", "static-files", "true"]);

    assert!(weave
        .git(&["ls-tree", "HEAD", "--", "new"])
        .starts_with("100755"));
    assert_eq!(weave.committed("new"), "new\n");
    assert_eq!(weave.committed("tracked"), "committed\n");
    assert_eq!(weave.status(), "M tracked", "{said}");
}

#[test]
fn the_one_commit_of_a_removal_has_the_lock_without_the_pin_and_what_the_tool_made() {
    let weave = Weave::with_a_library();
    weave.npm("echo without > package-lock.json");
    let before = weave.commits();

    let said = weave.done(&REMOVE[..3]);

    assert_eq!(weave.commits(), before + 1, "{said}");
    for file in ["rwv.toml", "rwv.lock", "package.json"] {
        assert!(!weave.committed(file).contains(LIB), "{file}\n{said}");
    }
    assert_eq!(weave.committed(LOCK), "without\n", "{said}");
    assert_eq!(weave.status(), "", "{said}");
    assert!(weave.library().exists());
}

#[test]
fn a_pin_that_moves_starts_the_tool_though_no_file_that_it_reads_changed() {
    let weave = Weave::with_a_library();
    let lib = weave.library();
    git_in(&lib, &["branch", "-q", "dev"]);
    git_in(&lib, &["switch", "-q", "dev"]);
    std::fs::write(lib.join("index.js"), "another\n").unwrap();
    git_in(&lib, &["add", "-A"]);
    git_in(&lib, &["commit", "-q", "-m", "of dev"]);
    git_in(&lib, &["switch", "-q", "main"]);
    weave.done(ON);
    weave.npm("echo of dev > package-lock.json");
    let before = weave.commits();

    let said = weave.done(&["member", "set-branch", LIB, "dev"]);

    assert_eq!(weave.commits(), before + 1, "{said}");
    assert_eq!(weave.committed(LOCK), "of dev\n", "{said}");
    let dev = git_in(&lib, &["rev-parse", "dev"]);
    assert!(weave.committed("rwv.lock").contains(&dev), "{said}");
    assert_eq!(weave.status(), "", "{said}");
}

#[test]
fn a_removal_killed_in_its_tool_keeps_the_clone_and_the_line_it_names_ends_both() {
    let weave = Weave::with_a_library();
    weave.npm(KILLS_RWV);
    let before = weave.commits();

    assert_eq!(weave.run(REMOVE).status.code(), None);

    assert_eq!(weave.commits(), before);
    assert!(!weave.file("rwv.toml").contains(LIB));
    assert!(!weave.file("rwv.lock").contains(LIB));
    assert!(weave.library().exists());
    let told = weave.done(&["status"]);
    let line = format!("rwv {}", REMOVE.join(" "));
    assert!(told.contains(&line), "{told}");

    weave.npm("echo without > package-lock.json");
    let said = weave.done(REMOVE);

    assert_eq!(weave.commits(), before + 1, "{said}");
    assert!(!weave.committed("rwv.lock").contains(LIB));
    assert!(!weave.library().exists(), "{said}");
    assert_eq!(weave.status(), "", "{said}");
}

#[test]
fn a_member_put_back_on_the_list_while_the_tool_runs_keeps_its_clone() {
    let weave = Weave::with_a_library();
    std::fs::write(weave.bin.join("as-it-was"), weave.file("rwv.toml")).unwrap();
    weave.npm(&format!(
        "cp '{}' projects/proj/rwv.toml",
        weave.bin.join("as-it-was").display()
    ));
    let before = weave.commits();

    let out = weave.run(REMOVE);

    assert_eq!(out.status.code(), Some(3), "{}", said(&out));
    assert_eq!(weave.commits(), before);
    assert!(weave.file("rwv.toml").contains(LIB));
    assert!(weave.library().exists(), "{}", said(&out));
}

/// Where a second project stands, which the root does not show.
fn with_tools() -> (Weave, PathBuf) {
    let weave = Weave::with_a_library();
    weave.done(&["init", "tools", "--history", "linear"]);
    weave.done(&["activate", "proj"]);
    let tools = weave.w.workspace.join("projects/tools");
    (weave, tools)
}

fn commits_in(dir: &PathBuf) -> usize {
    let count = git_in(dir, &["rev-list", "--count", "HEAD"]);
    count.trim().parse().unwrap()
}

#[test]
fn a_move_killed_in_the_tool_is_one_commit_in_each_project_by_the_line_it_names() {
    let (weave, tools) = with_tools();
    weave.npm(KILLS_RWV);
    let before = (weave.commits(), commits_in(&tools));

    assert_eq!(weave.run(MOVE).status.code(), None);

    assert_eq!((weave.commits(), commits_in(&tools)), before);
    let in_tools = |file: &str| std::fs::read_to_string(tools.join(file)).unwrap();
    for file in ["rwv.toml", "rwv.lock"] {
        assert!(!weave.file(file).contains(LIB), "{file}");
        assert!(in_tools(file).contains(LIB), "{file}");
    }
    let told = weave.done(&["status"]);
    let line = format!("rwv {}", MOVE.join(" "));
    assert!(told.contains(&line), "{told}");

    weave.npm("echo without > package-lock.json");
    let said = weave.done(MOVE);

    let after = (weave.commits(), commits_in(&tools));
    assert_eq!(after, (before.0 + 1, before.1 + 1), "{said}");
    assert_eq!(weave.committed(LOCK), "without\n", "{said}");
    for file in ["rwv.toml", "rwv.lock"] {
        assert!(!weave.committed(file).contains(LIB), "{file}\n{said}");
        let there = git_in(&tools, &["show", &format!("HEAD:{file}")]);
        assert!(there.contains(LIB), "{file}\n{said}");
    }
    assert_eq!(weave.status(), "", "{said}");
    assert_eq!(git_in(&tools, &["status", "--porcelain"]), "", "{said}");
}

#[test]
fn a_move_that_somebody_takes_back_in_either_project_as_the_tool_runs_is_committed_in_none() {
    for project in ["proj", "tools"] {
        let (weave, tools) = with_tools();
        let file = weave
            .w
            .workspace
            .join("projects")
            .join(project)
            .join("rwv.toml");
        let kept = weave.bin.join("as-it-was");
        std::fs::copy(&file, &kept).unwrap();
        weave.npm(&format!("cp '{}' '{}'", kept.display(), file.display()));
        let before = (weave.commits(), commits_in(&tools));

        let out = weave.run(MOVE);

        let said = said(&out);
        assert_eq!(out.status.code(), Some(3), "{project}: {said}");
        let named = format!("projects/{project}/rwv.toml was changed");
        assert!(said.contains(&named), "{project}: {said}");
        assert_eq!((weave.commits(), commits_in(&tools)), before, "{project}");
        assert_eq!(std::fs::read(&file).unwrap(), std::fs::read(&kept).unwrap());
    }
}
