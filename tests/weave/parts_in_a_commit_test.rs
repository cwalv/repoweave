//! What a commit of rwv's holds of a file it shares with a person: its own part,
//! made from the `rwv.toml` committed beside it, and never the person's, which
//! stays as it was, staged or not, and is named.

use std::path::{Path, PathBuf};
use std::process::Output;

use crate::common;

use common::{git_in, rwv, PushWorkspace};

const PROJECT: &str = "p";
const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";

/// Each file, and what a person adds to it: from, to.
const SHARED: [(&str, &str, &str); 3] = [
    ("Cargo.toml", "", "[profile.release]\nlto = true\n"),
    (
        "package.json",
        "{",
        "{\n  \"scripts\": {\"mine\": \"true\"},",
    ),
    (
        "p.code-workspace",
        "{",
        "{\n  \"extensions\": {\"mine\": []},",
    ),
];

/// Each file, and a change of a person's to what rwv wrote in it.
const INSIDE: [(&str, &str, &str); 3] = [
    (
        "Cargo.toml",
        APP_LISTED,
        "\"github/acme/app\", \"tools/mine\"",
    ),
    (
        "package.json",
        APP_LISTED,
        "\"github/acme/app\", \"tools/mine\"",
    ),
    ("p.code-workspace", "p (primary)", "p (mine)"),
];
const APP_LISTED: &str = "\"github/acme/app\"";

fn lists_members(file: &str) -> bool {
    !file.ends_with(".code-workspace")
}

struct Weave(PushWorkspace);

impl Weave {
    /// A project whose shared files are written and committed.
    fn new() -> Self {
        let w = common::build_workspace(PROJECT, &[(APP, "owned"), (LIB, "owned")]);
        let weave = Self(w);
        for member in [APP, LIB] {
            let (dir, name) = (
                weave.root().join(member),
                member.rsplit('/').next().unwrap(),
            );
            let crate_ =
                format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
            std::fs::create_dir_all(dir.join("src")).unwrap();
            std::fs::write(dir.join("Cargo.toml"), crate_).unwrap();
            std::fs::write(dir.join("src/lib.rs"), "").unwrap();
            let package = format!("{{\"name\": \"{name}\", \"version\": \"0.1.0\"}}\n");
            std::fs::write(dir.join("package.json"), package).unwrap();
            git_in(&dir, &["add", "-A"]);
            git_in(&dir, &["commit", "-qm", "a package"]);
        }
        let manifest = weave.project().join("rwv.toml");
        let on = "\n[integrations.npm-workspaces]\nenabled = true\n";
        let text = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, text + on).unwrap();
        weave.done(&["lock", "--commit"]);
        weave.run(&["doctor", "--fix"]);
        git_in(weave.project(), &["add", "-A"]);
        common::commit_staged(weave.project(), "the shared files");
        for (file, ..) in SHARED {
            let committed = weave.committed(file);
            assert_eq!(
                lists_members(file),
                committed.contains("acme/lib"),
                "{file}"
            );
        }
        weave
    }

    fn root(&self) -> &Path {
        &self.0.workspace
    }

    fn project(&self) -> PathBuf {
        self.root().join("projects").join(PROJECT)
    }

    fn run(&self, args: &[&str]) -> Output {
        rwv().args(args).current_dir(self.root()).output().unwrap()
    }

    #[track_caller]
    fn done(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let said = common::cli::describe(&out);
        assert!(out.status.success(), "rwv {args:?}: {said}");
        said
    }

    /// The command did all it could, and names what of its work stays undone.
    #[track_caller]
    fn leaves_some(&self, args: &[&str]) -> String {
        let out = self.run(args);
        let said = common::cli::describe(&out);
        assert_eq!(out.status.code(), Some(3), "rwv {args:?}: {said}");
        said
    }

    fn on_disk(&self, file: &str) -> String {
        std::fs::read_to_string(self.project().join(file)).unwrap()
    }

    /// What git brings back has the line endings of the checkout.
    #[track_caller]
    fn is_back(&self, file: &str, stood: &str, said: &str) {
        let now = self.on_disk(file);
        assert!(now.lines().eq(stood.lines()), "{said}: {now}");
    }

    fn committed(&self, file: &str) -> String {
        git_in(self.project(), &["show", &format!("HEAD:{file}")])
    }

    fn staged(&self, file: &str) -> String {
        git_in(self.project(), &["show", &format!(":{file}")])
    }

    fn edit(&self, file: &str, from: &str, to: &str) {
        let text = self.on_disk(file);
        let text = match from {
            "" => text + to,
            _ => text.replacen(from, to, 1),
        };
        assert!(text.contains(to), "{file} takes the edit");
        std::fs::write(self.project().join(file), text).unwrap();
    }

    fn change_inside(&self) -> [String; 3] {
        INSIDE.map(|(file, from, to)| {
            self.edit(file, from, to);
            self.on_disk(file)
        })
    }

    /// rwv's part of each file is as the person left it, and named with the
    /// line the change is in.
    #[track_caller]
    fn stands_as_changed(&self, changed: &[String; 3], said: &str) {
        for ((file, _, to), changed) in INSIDE.iter().zip(changed) {
            assert_eq!(&self.on_disk(file), changed, "{file}: {said}");
            let theirs = to.rsplit(", ").next().unwrap().trim_matches('"');
            let at = changed.lines().position(|line| line.contains(theirs));
            let line = format!("line {} (`{theirs}`", at.unwrap() + 1);
            let named = |said: &str| said.contains(&format!("rwv's part of {file}"));
            let mut said_of_it = said.lines().filter(|line| named(line));
            assert!(
                said_of_it.any(|said| said.contains(&line)),
                "{file}, {line}: {said}"
            );
        }
    }

    /// Whether the restore point `said` names has `text` in a version of `file`,
    /// on disk or staged.
    #[track_caller]
    fn keeps(&self, said: &str, file: &str, text: &str) -> bool {
        let kept = said.split("is kept as restore point ").nth(1);
        let kept = kept.and_then(|said| said.split_whitespace().next());
        let kept = kept.unwrap_or_else(|| panic!("{said}"));
        let of_kept = format!("refs/rwv/backup/{kept}");
        let parents = ["rev-list", "--parents", "-n1", &of_kept];
        let has_it = |commit: &str| {
            let shown = common::git()
                .args(["show", &format!("{commit}:{file}")])
                .current_dir(self.project())
                .output()
                .unwrap();
            String::from_utf8_lossy(&shown.stdout).contains(text)
        };
        git_in(self.project(), &parents).split(' ').any(has_it)
    }

    fn edit_all(&self) {
        for (file, from, to) in SHARED {
            self.edit(file, from, to);
        }
    }

    fn stage(&self, file: &str) {
        git_in(self.project(), &["add", file]);
    }

    /// The parts of the persons are where they were and in no commit, and
    /// `gone` is out of rwv's part, on disk and committed.
    #[track_caller]
    fn theirs_stayed(&self, said: &str, gone: &str) {
        for (file, ..) in SHARED {
            let (disk, committed) = (self.on_disk(file), self.committed(file));
            let mine = |text: &str| text.contains("mine") || text.contains("profile.release");
            assert!(mine(&disk), "{file} on disk: {disk}");
            assert!(!mine(&committed), "{file} committed: {committed}");
            assert!(!disk.contains(gone), "{file} on disk: {disk}");
            assert!(!committed.contains(gone), "{file} committed: {committed}");
            let app = committed.contains("acme/app");
            assert_eq!(lists_members(file), app, "{file}: {committed}");
            assert!(said.contains(file), "{file} is named: {said}");
        }
    }
}

fn without_lib(manifest: &str) -> String {
    let at = manifest.find(&format!("[repositories.\"{LIB}\"]")).unwrap();
    let end = at + manifest[at..].find("\n[integrations").unwrap();
    format!("{}{}", &manifest[..at], &manifest[end..])
}

const REMOVE: &[&str] = &["member", "remove", LIB, "--no-materialize"];

#[test]
fn a_setter_commits_its_part_of_each_shared_file_and_leaves_the_persons() {
    let weave = Weave::new();
    weave.edit_all();
    let said = weave.done(REMOVE);
    weave.theirs_stayed(&said, "acme/lib");
    for (file, ..) in SHARED {
        assert_eq!(weave.staged(file), weave.committed(file), "{file}");
        assert!(said.contains(&format!("{file} (edited)")), "{said}");
    }
}

#[test]
fn what_a_person_staged_in_a_shared_file_stays_staged_beside_the_new_part() {
    let weave = Weave::new();
    weave.edit_all();
    SHARED.iter().for_each(|(file, ..)| weave.stage(file));
    let said = weave.done(REMOVE);
    weave.theirs_stayed(&said, "acme/lib");
    for (file, ..) in SHARED {
        let bare = |text: String| text.split_whitespace().collect::<String>();
        assert_eq!(
            bare(weave.staged(file)),
            bare(weave.on_disk(file)),
            "{file}"
        );
        assert!(
            said.contains(&format!("{file} (marked for commit")),
            "{said}"
        );
    }
}

#[test]
fn a_setter_beside_another_edit_of_the_manifest_commits_the_part_the_committed_one_asks_for() {
    let weave = Weave::new();
    let edit = "\n[workweave]\ncopy = [\".env\"]\n";
    weave.edit("rwv.toml", "", edit);
    weave.edit_all();
    let said = weave.done(REMOVE);
    weave.theirs_stayed(&said, "acme/lib");
    assert!(!weave.committed("rwv.toml").contains(".env"));
    assert!(!weave.committed("rwv.toml").contains("acme/lib"));
    assert!(weave.on_disk("rwv.toml").contains(".env"));
    assert!(said.contains("rwv.toml (edited)"), "{said}");
}

/// The file on disk goes by the `rwv.toml` on disk, the committed one by the
/// committed: a member taken out by hand is still in the commit's.
#[test]
fn each_version_of_a_shared_file_goes_by_the_manifest_beside_it() {
    let weave = Weave::new();
    let (before, manifest) = (weave.committed("Cargo.toml"), weave.on_disk("rwv.toml"));
    let without = without_lib(&manifest);
    std::fs::write(weave.project().join("rwv.toml"), &without).unwrap();
    let said = weave.done(&["member", "set-role", APP, "fork", "--no-materialize"]);
    assert!(!weave.on_disk("Cargo.toml").contains("acme/lib"));
    assert_eq!(weave.committed("Cargo.toml"), before);
    assert!(said.contains("rwv.toml (edited)"), "{said}");
    assert!(
        !said.contains("Cargo.toml (edited)"),
        "it is rwv's own: {said}"
    );
}

#[test]
fn lock_commit_takes_the_manifest_whole_and_no_persons_part_of_another_file() {
    let weave = Weave::new();
    weave.edit("rwv.toml", "", "\n[workweave]\ncopy = [\".env\"]\n");
    weave.edit_all();
    let said = weave.done(&["lock", "--commit"]);
    weave.theirs_stayed(&said, "no such thing");
    assert!(weave.committed("rwv.toml").contains(".env"));
}

#[test]
fn an_edit_hidden_from_git_stays_and_is_named_and_rwvs_part_beside_it_goes_in() {
    let weave = Weave::new();
    let hide = ["update-index", "--assume-unchanged", "Cargo.toml"];
    git_in(weave.project(), &hide);
    weave.edit("Cargo.toml", "", SHARED[0].2);
    let said = weave.done(REMOVE);
    assert!(!weave.committed("Cargo.toml").contains("profile.release"));
    assert!(!weave.committed("Cargo.toml").contains("acme/lib"));
    assert!(weave.on_disk("Cargo.toml").contains("profile.release"));
    assert!(said.contains("Cargo.toml"), "{said}");

    let hide = ["update-index", "--assume-unchanged", "rwv.toml"];
    git_in(weave.project(), &hide);
    weave.edit("rwv.toml", "", "\n[workweave]\ncopy = [\".env\"]\n");
    weave.done(&["lock", "--commit"]);
    assert!(weave.committed("rwv.toml").contains(".env"));
}

#[test]
fn member_pin_commits_the_pin_alone() {
    let weave = Weave::new();
    weave.edit("rwv.toml", "", "\n[workweave]\ncopy = [\".env\"]\n");
    weave.edit_all();
    let app = weave.root().join(APP);
    git_in(&app, &["commit", "-q", "--allow-empty", "-m", "work"]);
    let tip = git_in(&app, &["rev-parse", "HEAD"]);
    let said = weave.done(&["member", "pin", APP, "HEAD", "--commit"]);
    assert!(weave.committed("rwv.lock").contains(&tip));
    assert!(!weave.committed("rwv.toml").contains(".env"));
    assert!(said.contains("rwv.toml (edited)"), "{said}");
    let of = ["show", "--name-only", "--format=", "HEAD"];
    assert_eq!(git_in(weave.project(), &of), "rwv.lock");
}

#[test]
fn what_a_person_staged_in_the_manifest_or_the_lock_stays_staged_with_the_change_in_it() {
    let weave = Weave::new();
    let app = weave.root().join(APP);
    let was = git_in(&app, &["rev-parse", "HEAD"]);
    let to = git_in(&app, &["rev-parse", "HEAD~1"]);
    let [manifest, lock] = ["rwv.toml", "rwv.lock"].map(|file| weave.on_disk(file));
    weave.edit("rwv.toml", "", "# staged\n");
    weave.edit("rwv.lock", &was, &to);
    ["rwv.toml", "rwv.lock"]
        .iter()
        .for_each(|file| weave.stage(file));
    std::fs::write(weave.project().join("rwv.toml"), manifest + "# after\n").unwrap();
    // raw lock bytes: the lock as rwv wrote it, put back under what was staged.
    std::fs::write(weave.project().join("rwv.lock"), lock).unwrap();
    let said = weave.done(REMOVE);
    for (file, theirs) in [("rwv.toml", "# staged"), ("rwv.lock", to.as_str())] {
        let staged = weave.staged(file);
        assert!(staged.contains(theirs), "{file}: {staged}");
        assert!(!staged.contains("acme/lib"), "{file}: {staged}");
        assert!(!weave.committed(file).contains(theirs), "{file}");
        assert!(!weave.on_disk(file).contains(theirs), "{file}");
        assert!(
            said.contains(&format!("{file} (marked for commit and edited)")),
            "{said}"
        );
    }
    assert!(weave.on_disk("rwv.toml").contains("# after"));
    assert!(!weave.committed("rwv.toml").contains("# after"));
}

#[test]
fn a_staged_manifest_that_does_not_parse_is_kept_before_the_change_takes_its_place() {
    let weave = Weave::new();
    let manifest = weave.on_disk("rwv.toml");
    weave.edit("rwv.toml", "", "<<<<<<< staged\n");
    weave.stage("rwv.toml");
    std::fs::write(weave.project().join("rwv.toml"), manifest).unwrap();
    let url = common::file_url(weave.root().join("elsewhere"));
    let said = weave.done(&["member", "set-url", LIB, &url]);
    assert!(weave.keeps(&said, "rwv.toml", "<<<<<<< staged"), "{said}");
    assert_eq!(weave.staged("rwv.toml"), weave.committed("rwv.toml"));
}

/// Nothing of the index changes where the person's hook takes no commit.
#[test]
fn a_commit_a_hook_refuses_leaves_marked_what_was_marked() {
    for args in [
        REMOVE,
        &["lock", "--commit"],
        &["member", "pin", APP, "HEAD~1", "--commit"],
    ] {
        let weave = Weave::new();
        weave.edit("rwv.toml", "", "\n[workweave]\ncopy = [\".env\"]\n");
        weave.edit_all();
        SHARED.iter().for_each(|(file, ..)| weave.stage(file));
        weave.stage("rwv.toml");
        git_in(weave.project(), &["rm", "-q", "--cached", "rwv.lock"]);
        let before = git_in(weave.project(), &["ls-files", "--stage"]);
        let head = git_in(weave.project(), &["rev-parse", "HEAD"]);
        let hooks = weave.root().join("hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        common::write_program(
            &hooks.join("pre-commit"),
            b"#!/bin/sh\necho not today >&2\nexit 1\n",
            0o755,
        );
        let hooks = hooks.to_str().unwrap();
        git_in(weave.project(), &["config", "core.hooksPath", hooks]);
        let out = weave.run(args);
        assert!(!out.status.success());
        let said = common::cli::describe(&out);
        assert!(said.contains("not today"), "{said}");
        assert_eq!(git_in(weave.project(), &["rev-parse", "HEAD"]), head);
        let now = git_in(weave.project(), &["ls-files", "--stage"]);
        assert_eq!(now, before, "{args:?}: {said}");
    }
}

#[test]
fn a_setter_leaves_and_names_a_pin_typed_into_the_lock() {
    let weave = Weave::new();
    let app = weave.root().join(APP);
    let was = git_in(&app, &["rev-parse", "HEAD"]);
    let to = git_in(&app, &["rev-parse", "HEAD~1"]);
    weave.edit("rwv.lock", &was, &to);
    let said = weave.done(REMOVE);
    assert!(said.contains("rwv.lock (edited)"), "{said}");
    assert!(weave.committed("rwv.lock").contains(&was));
    assert!(!weave.committed("rwv.lock").contains("acme/lib"));
    assert!(weave.on_disk("rwv.lock").contains(&to));
}

#[test]
fn a_change_inside_rwvs_part_stays_on_disk_and_out_of_the_commit_the_part_goes_into() {
    let weave = Weave::new();
    let changed = weave.change_inside();
    let said = weave.leaves_some(REMOVE);
    weave.stands_as_changed(&changed, &said);
    for (file, ..) in INSIDE {
        let committed = weave.committed(file);
        assert!(!committed.contains("mine"), "{file}: {committed}");
        assert!(!committed.contains("acme/lib"), "{file}: {committed}");
        assert_eq!(weave.staged(file), committed, "{file}");
        assert!(said.contains(&format!("{file} (edited)")), "{said}");
    }

    let said = weave.leaves_some(&["member", "set-role", APP, "fork", "--no-materialize"]);
    weave.stands_as_changed(&changed, &said);
}

#[test]
fn a_member_a_changed_part_has_no_room_for_is_named_with_the_change() {
    let weave = Weave::new();
    let role = |role| ["member", "set-role", LIB, role, "--no-materialize"];
    weave.done(&role("reference"));
    let changed = weave.change_inside();
    let said = weave.leaves_some(&role("owned"));
    weave.stands_as_changed(&changed, &said);
    let line = |file: &str| {
        format!("`{LIB}` isn't in rwv's part of {file}, because of a change of yours there")
    };
    for (file, ..) in INSIDE.iter().filter(|(file, ..)| lists_members(file)) {
        assert!(said.contains(&line(file)), "{file}: {said}");
        assert!(weave.committed(file).contains("acme/lib"), "{file}");
    }

    for (file, from, to) in INSIDE {
        weave.edit(file, to, from);
    }
    weave.done(&["doctor", "--fix"]);
    for (file, ..) in INSIDE {
        assert_eq!(weave.on_disk(file).trim(), weave.committed(file), "{file}");
    }
}

#[test]
fn doctor_and_activation_leave_a_change_inside_rwvs_part() {
    let weave = Weave::new();
    let changed = weave.change_inside();
    let head = git_in(weave.project(), &["rev-parse", "HEAD"]);
    for args in [&["activate", PROJECT][..], &["materialize"], &["doctor"]] {
        weave.run(args);
        for ((file, ..), changed) in INSIDE.iter().zip(&changed) {
            assert_eq!(&weave.on_disk(file), changed, "{args:?} {file}");
        }
    }
    let out = weave.run(&["doctor", "--fix"]);
    let said = common::cli::describe(&out);
    weave.stands_as_changed(&changed, &said);
    assert!(!said.contains("[fixed] core: regenerated"), "{said}");
    assert_eq!(git_in(weave.project(), &["rev-parse", "HEAD"]), head);
}

/// `rwv doctor` tells a person to write the marker where rwv is to take a file
/// over.
#[test]
fn a_part_a_person_marks_as_rwvs_is_kept_and_then_written() {
    let weave = Weave::new();
    let mine = "[workspace]\nmembers = [\"tools/mine\"]\n";
    std::fs::write(weave.project().join("Cargo.toml"), mine).unwrap();
    git_in(weave.project(), &["add", "Cargo.toml"]);
    common::commit_staged(weave.project(), "my workspace");
    weave.done(REMOVE);
    assert!(weave.on_disk("Cargo.toml").starts_with(mine));

    let marked = mine.replace("members", "# managed by rwv\nmembers");
    let marked = marked.replace("mine", "mine-too");
    std::fs::write(weave.project().join("Cargo.toml"), marked).unwrap();
    let said = weave.done(&["doctor", "--fix"]);
    assert!(!weave.on_disk("Cargo.toml").contains("tools/mine"));
    assert!(weave.on_disk("Cargo.toml").contains("acme/app"), "{said}");
    let kept = said.split("is kept as restore point ").nth(1);
    let kept = kept.and_then(|said| said.split_whitespace().next());
    let kept = kept.unwrap_or_else(|| panic!("{said}"));
    let of_kept = format!("refs/rwv/backup/{kept}:Cargo.toml");
    assert!(git_in(weave.project(), &["show", &of_kept]).contains("mine-too"));
}

#[test]
fn a_part_marked_by_hand_is_kept_where_git_is_told_not_to_look_at_it() {
    for hide in ["--assume-unchanged", "--skip-worktree"] {
        let weave = Weave::new();
        let mine = "[workspace]\nmembers = [\"tools/mine\"]\n";
        std::fs::write(weave.project().join("Cargo.toml"), mine).unwrap();
        git_in(weave.project(), &["add", "Cargo.toml"]);
        common::commit_staged(weave.project(), "my workspace");
        weave.done(REMOVE);
        git_in(weave.project(), &["update-index", hide, "Cargo.toml"]);
        let marked = mine.replace("members", "# managed by rwv\nmembers");
        let marked = marked.replace("mine", "mine-too");
        std::fs::write(weave.project().join("Cargo.toml"), marked).unwrap();

        let setter = ["member", "set-role", APP, "fork", "--no-materialize"];
        let said = common::cli::describe(&weave.run(&setter));

        let is_there = weave.on_disk("Cargo.toml").contains("mine-too");
        assert!(
            is_there || weave.keeps(&said, "Cargo.toml", "mine-too"),
            "{hide}: {said}"
        );
        assert!(!is_there, "{hide}: {said}");
    }
}

/// Without rwv's notes of what it wrote, a part no commit has is nobody's word.
#[test]
fn a_part_nobody_can_say_who_changed_stays_until_it_is_said() {
    for (are_gone, is_committed_as_it_is) in [(false, false), (false, true), (true, false)] {
        let weave = Weave::new();
        let (file, from, to) = INSIDE[0];
        let written = weave.on_disk(file);
        git_in(weave.project(), &["rm", "-q", "--cached", file]);
        common::commit_staged(weave.project(), "without it");
        weave.run(&["doctor", "--fix"]);
        weave.edit(file, from, to);
        let changed = weave.on_disk(file);
        let notes = weave.project().join(".rwv-owned-digests");
        if are_gone {
            std::fs::remove_file(notes).unwrap();
        } else {
            std::fs::write(notes, "{ not json").unwrap();
            weave.done(&["materialize"]);
        }

        for args in [
            &["doctor", "--fix"][..],
            &["member", "set-role", APP, "fork"],
        ] {
            let said = common::cli::describe(&weave.run(args));
            assert_eq!(weave.on_disk(file), changed, "{args:?}: {said}");
            for word in [
                "nobody can say",
                "`tools/mine`",
                "commit Cargo.toml as it is",
            ] {
                assert!(said.contains(word), "{args:?}: no {word} in {said}");
            }
            assert!(!said.contains("restore point"), "{args:?}: {said}");
        }

        if is_committed_as_it_is {
            git_in(weave.project(), &["add", file]);
            common::commit_staged(weave.project(), "as it is");
        } else {
            weave.edit(file, to, from);
        }
        let said = common::cli::describe(&weave.run(&["doctor", "--fix"]));
        assert_eq!(weave.on_disk(file), written, "{said}");
        if is_committed_as_it_is {
            weave.edit(file, from, to);
            let said = common::cli::describe(&weave.run(&["doctor", "--fix"]));
            assert!(said.contains("because of a change of yours"), "{said}");
        }
    }
}

/// The notes a first verb writes anew name the other parts and not this one;
/// the next verb must not take the part for one a person handed over.
#[test]
fn a_part_left_for_want_of_notes_is_left_again_by_the_next_verb() {
    let weave = Weave::new();
    let (file, from, to) = INSIDE[0];
    git_in(weave.project(), &["rm", "-q", "--cached", file]);
    common::commit_staged(weave.project(), "without it");
    weave.run(&["doctor", "--fix"]);
    weave.edit(file, from, to);
    let changed = weave.on_disk(file);
    std::fs::remove_file(weave.project().join(".rwv-owned-digests")).unwrap();

    for (time, role) in [("first", "fork"), ("second", "owned")] {
        let said = common::cli::describe(&weave.run(&["member", "set-role", APP, role]));
        assert_eq!(weave.on_disk(file), changed, "{time}: {said}");
        assert!(!said.contains("restore point"), "{time}: {said}");
    }
}

#[test]
fn doctor_repairs_the_other_files_beside_a_change_inside_rwvs_part() {
    let weave = Weave::new();
    let (file, from, to) = INSIDE[0];
    weave.edit(file, from, to);
    let changed = weave.on_disk(file);
    std::fs::remove_file(weave.project().join("package.json")).unwrap();
    let said = common::cli::describe(&weave.run(&["doctor", "--fix"]));
    assert_eq!(weave.on_disk(file), changed);
    assert!(weave.on_disk("package.json").contains("acme/lib"), "{said}");
}

/// The manifest is the committed one again, and rwv's part of the file is still
/// the one a setter made for what the manifest was in between.
fn made_for_another_manifest() -> (Weave, String) {
    let weave = Weave::new();
    let (before, manifest) = (weave.committed("Cargo.toml"), weave.on_disk("rwv.toml"));
    let without = without_lib(&manifest);
    std::fs::write(weave.project().join("rwv.toml"), &without).unwrap();
    weave.done(&["member", "set-role", APP, "fork", "--no-materialize"]);
    assert!(!weave.on_disk("Cargo.toml").contains("acme/lib"));
    assert_eq!(weave.committed("Cargo.toml"), before);
    let committed = weave.committed("rwv.toml");
    std::fs::write(weave.project().join("rwv.toml"), committed + "\n").unwrap();
    (weave, before)
}

#[test]
fn lock_commit_brings_rwvs_part_along_once_the_manifest_is_the_committed_one_again() {
    let (weave, before) = made_for_another_manifest();
    let said = weave.done(&["lock", "--commit"]);
    assert!(
        !said.contains("Cargo.toml (edited)"),
        "it's rwv's own: {said}"
    );
    let line = "rwv's part of Cargo.toml, package.json is written anew, as rwv.toml has it";
    assert!(said.contains(line), "{said}");
    assert!(!weave.done(&["lock", "--commit"]).contains("written anew"));
    assert_eq!(weave.on_disk("Cargo.toml").trim(), before);
    assert_eq!(git_in(weave.project(), &["status", "--porcelain"]), "");
}

#[test]
fn lock_commit_takes_in_a_part_the_committed_manifest_was_ahead_of() {
    let (weave, _) = made_for_another_manifest();
    let made = weave.on_disk("Cargo.toml");
    let manifest = weave.on_disk("rwv.toml");
    let without = without_lib(&manifest);
    std::fs::write(weave.project().join("rwv.toml"), without).unwrap();
    git_in(weave.project(), &["add", "rwv.toml"]);
    common::commit_staged(weave.project(), "lib is out");
    weave.done(&["lock", "--commit"]);
    assert_eq!(weave.committed("Cargo.toml"), made.trim());
    let subject = git_in(weave.project(), &["log", "-1", "--format=%s"]);
    assert_eq!(
        subject,
        format!("lock: drop {LIB}, record Cargo.toml, package.json")
    );
    assert_eq!(git_in(weave.project(), &["status", "--porcelain"]), "");
}

#[test]
fn lock_commit_makes_no_part_from_the_members_that_happen_to_be_there() {
    let (weave, before) = made_for_another_manifest();
    let stands = weave.on_disk("Cargo.toml");
    std::fs::rename(weave.root().join(LIB), weave.root().join("elsewhere")).unwrap();
    let said = weave.done(&["lock", "--commit", "--repo", APP]);
    assert_eq!(weave.committed("Cargo.toml"), before, "{said}");
    assert_eq!(weave.on_disk("Cargo.toml"), stands);
}

#[test]
fn lock_commit_leaves_a_change_inside_a_part_it_would_bring_along() {
    let (weave, before) = made_for_another_manifest();
    let (file, from, to) = INSIDE[0];
    weave.edit(file, from, to);
    let changed = weave.on_disk(file);
    let said = weave.leaves_some(&["lock", "--commit"]);
    assert_eq!(weave.on_disk(file), changed, "{said}");
    assert_eq!(weave.committed(file), before);
    assert!(
        said.contains(&format!("`{LIB}` isn't in rwv's part")),
        "{said}"
    );
}

/// A file nobody committed yet, and one the person took rwv's part out of.
#[test]
fn lock_commit_commits_no_part_that_is_not_in_the_commit_and_the_file() {
    let weave = Weave::new();
    let shared = "p.code-workspace";
    git_in(weave.project(), &["rm", "-q", "--cached", shared]);
    common::commit_staged(weave.project(), "a file of this checkout alone");
    let mine = "[profile.release]\nlto = true\n";
    std::fs::write(weave.project().join("Cargo.toml"), mine).unwrap();
    weave.done(&["lock", "--commit"]);
    assert_eq!(git_in(weave.project(), &["ls-files", shared]), "");
    assert_eq!(weave.on_disk("Cargo.toml"), mine);
    assert!(weave.committed("Cargo.toml").contains("acme/lib"));
}

#[test]
fn the_other_file_of_an_integration_is_written_beside_a_changed_part() {
    let weave = Weave::new();
    let app = weave.root().join(APP).join("Cargo.toml");
    let package = std::fs::read_to_string(&app).unwrap();
    std::fs::write(&app, package + "\n[dependencies]\nlib = \"0.1\"\n").unwrap();
    let set = |key, value| ["integration", "set", "cargo-workspace", key, value];
    weave.done(&set("patch-surface", "\"cargo-config\""));
    let (file, from, to) = INSIDE[0];
    weave.edit(file, from, to);
    let changed = weave.on_disk(file);
    let said = weave.leaves_some(&set("patch", "\"derived\""));
    assert_eq!(weave.on_disk(file), changed, "{said}");
    let patched = weave.on_disk(".cargo/config.toml");
    assert!(patched.contains("acme/lib"), "{patched}");
}

#[test]
fn a_setter_commits_no_other_layout_of_a_file_it_changes_nothing_in() {
    let weave = Weave::new();
    let spaced = weave.on_disk("package.json").replace("  ", "      ");
    std::fs::write(weave.project().join("package.json"), &spaced).unwrap();
    git_in(weave.project(), &["add", "package.json"]);
    common::commit_staged(weave.project(), "my layout");
    weave.done(&["member", "set-role", APP, "fork", "--no-materialize"]);
    assert_eq!(weave.committed("package.json"), spaced.trim());
}

#[test]
fn lock_commit_commits_no_other_layout_of_a_file_it_has_nothing_to_write_in() {
    let weave = Weave::new();
    let spaced = weave.on_disk("package.json").replace("  ", "      ");
    std::fs::write(weave.project().join("package.json"), &spaced).unwrap();
    git_in(weave.project(), &["add", "package.json"]);
    common::commit_staged(weave.project(), "my layout");
    weave.edit("package.json", SHARED[1].1, SHARED[1].2);
    let edited = weave.on_disk("package.json");
    weave.done(&["lock", "--commit"]);
    assert_eq!(weave.committed("package.json"), spaced.trim());
    assert_eq!(weave.on_disk("package.json"), edited);
}

const LOCK: &str = "Cargo.lock";
const REMOVE_AND_RUN: &[&str] = &["member", "remove", LIB];
const LISTS_LIB: &str = "name = \"lib\"";
const OLD_LOCK: &str = " beside an older ";

impl Weave {
    /// [`Self::new`] with the lock cargo made committed.
    fn with_a_lock() -> Option<Self> {
        if common::skip_without_tool("cargo") {
            return None;
        }
        let weave = Self::new();
        assert!(weave.committed(LOCK).contains(LISTS_LIB));
        Some(weave)
    }

    fn commit_a_lock_of_npm(&self) {
        let lock = "{\"lockfileVersion\": 3, \"name\": \"p\"}\n";
        std::fs::write(self.project().join("package-lock.json"), lock).unwrap();
        self.stage("package-lock.json");
        common::commit_staged(self.project(), "the lock of npm");
    }

    #[track_caller]
    fn leaves_the_lock(&self, args: &[&str], committed: &str) -> String {
        let said = self.done(args);
        self.left_the_lock(&said, committed);
        said
    }

    #[track_caller]
    fn left_the_lock(&self, said: &str, committed: &str) {
        assert_eq!(self.committed(LOCK), committed, "{said}");
        let how = ["edited", "untracked"].map(|how| format!("{LOCK} ({how})"));
        assert!(how.iter().any(|how| said.contains(how)), "{said}");
    }
}

#[test]
fn a_setter_commits_the_lock_its_run_of_the_tool_made() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    let said = weave.done(REMOVE_AND_RUN);
    assert!(!weave.committed(LOCK).contains(LISTS_LIB), "{said}");
    assert!(!said.contains("uncommitted"), "{said}");
    assert_eq!(git_in(weave.project(), &["status", "--porcelain"]), "");

    git_in(weave.project(), &["rm", "-q", "--cached", LOCK]);
    common::commit_staged(weave.project(), "no lock");
    weave.done(&["member", "set-role", APP, "fork"]);
    assert!(weave.committed(LOCK).contains("name = \"app\""));
}

/// The tool goes on from it all the same.
#[test]
fn a_lock_somebody_changed_stays_out_of_every_commit_until_they_commit_it() {
    for is_noted in [true, false] {
        let Some(weave) = Weave::with_a_lock() else {
            return;
        };
        let committed = weave.committed(LOCK);
        weave.edit(LOCK, "", "\n# mine\n");
        if !is_noted {
            std::fs::remove_file(weave.project().join(".rwv-owned-digests")).unwrap();
        }
        let said = weave.leaves_the_lock(REMOVE_AND_RUN, &committed);
        assert!(said.contains(OLD_LOCK), "{said}");
        assert!(!weave.on_disk(LOCK).contains(LISTS_LIB), "{said}");
        let said = weave.leaves_the_lock(&["member", "set-role", APP, "fork"], &committed);
        assert!(!said.contains(OLD_LOCK), "{said}");
        weave.stage(LOCK);
        common::commit_staged(weave.project(), "my lock");
        let said = weave.done(&["member", "set-role", APP, "owned"]);
        assert!(!said.contains("Cargo.lock ("), "{said}");
        assert!(!weave.committed(LOCK).contains(LISTS_LIB), "{said}");
    }
}

#[test]
fn lock_commit_runs_no_tool_and_takes_in_no_lock_of_one() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    let committed = weave.committed(LOCK);
    let manifest = without_lib(&weave.on_disk("rwv.toml"));
    std::fs::write(weave.project().join("rwv.toml"), manifest).unwrap();
    let at = committed.find("\n[[package]]\nname = \"lib\"").unwrap();
    std::fs::write(weave.project().join(LOCK), &committed[..at]).unwrap();
    let said = weave.leaves_the_lock(&["lock", "--commit"], &committed);
    assert!(said.contains(OLD_LOCK), "{said}");
    assert!(!weave.committed("Cargo.toml").contains("acme/lib"));
    let said = weave.leaves_the_lock(&["lock", "--commit"], &committed);
    assert!(!said.contains(OLD_LOCK), "{said}");

    git_in(weave.project(), &["rm", "-q", "--cached", LOCK]);
    common::commit_staged(weave.project(), "no lock");
    let said = weave.done(&["lock", "--commit"]);
    assert!(said.contains("Cargo.lock (untracked)"), "{said}");
}

/// Nor where it is rwv's own, from the tool's last run.
#[test]
fn lock_commit_leaves_the_lock_an_earlier_command_had_made() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    let committed = weave.committed(LOCK);
    let manifest = without_lib(&weave.on_disk("rwv.toml"));
    std::fs::write(weave.project().join("rwv.toml"), manifest).unwrap();
    let said = weave.done(&["lock", "--commit"]);
    assert!(said.contains(OLD_LOCK), "{said}");
    weave.done(&["materialize"]);
    assert!(!weave.on_disk(LOCK).contains(LISTS_LIB));
    let said = weave.leaves_the_lock(&["lock", "--commit"], &committed);
    assert!(!said.contains(OLD_LOCK), "{said}");
}

#[test]
fn every_lock_older_than_the_new_part_is_in_the_one_line_that_commits_them() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    weave.commit_a_lock_of_npm();
    let said = weave.done(REMOVE);
    let older =
        "new part of Cargo.toml, package.json beside an older Cargo.lock, package-lock.json:";
    assert!(said.contains(older), "{said}");
    assert_eq!(said.matches("\n    rwv materialize\n").count(), 1, "{said}");
    let commit = " commit -m \"Cargo.lock, package-lock.json\" -- Cargo.lock package-lock.json";
    assert!(said.contains(commit), "{said}");
    assert_eq!(said.matches(OLD_LOCK).count(), 1, "{said}");
}

const OFF: [&[&str]; 3] = [
    &["integration", "set-enabled", "cargo-workspace", "false"],
    &["lock", "--commit"],
    &["materialize"],
];

/// What rwv wrote where nothing stood, and a person's from then on.
const SEEDED: &str = "[workspace]\nresolver = \"2\"\n";

impl Weave {
    /// Turned off by the command, or by hand before it.
    fn turn_cargo_off(&self, command: &[&str]) -> String {
        if command[0] != "integration" {
            self.edit(
                "rwv.toml",
                "",
                "\n[integrations.cargo-workspace]\nenabled = false\n",
            );
        }
        self.done(command)
    }
}

/// And nothing of the person's in the files goes with them.
#[test]
fn what_was_changed_in_the_files_of_an_integration_turned_off_is_kept_before_they_go() {
    for command in OFF {
        let Some(weave) = Weave::with_a_lock() else {
            return;
        };
        weave.edit(LOCK, "", "\n# mine\n");
        weave.edit(INSIDE[0].0, INSIDE[0].1, INSIDE[0].2);
        weave.edit(SHARED[0].0, SHARED[0].1, SHARED[0].2);
        let stood = weave.on_disk("Cargo.toml");
        let said = weave.turn_cargo_off(command);
        assert!(!weave.project().join(LOCK).exists(), "{command:?}: {said}");
        let left = weave.on_disk("Cargo.toml");
        assert_eq!(
            left,
            format!("{SEEDED}{}", SHARED[0].2),
            "{command:?}: {said}"
        );
        assert!(!said.contains("goes in as made"), "{command:?}: {said}");
        assert!(!weave.committed("Cargo.toml").contains("profile"), "{said}");
        for file in ["took its part out of Cargo.toml", "removed Cargo.lock"] {
            assert!(said.contains(file), "{file}, {command:?}: {said}");
        }
        let point = said.split("kept as restore point ").nth(1);
        let point = point.unwrap_or_else(|| panic!("{command:?}: {said}"));
        let point = point.split([':', ' ']).next().unwrap();
        weave.done(&["restore-point", "restore", "projects/p", point]);
        weave.is_back("Cargo.toml", &stood, &said);
        assert!(weave.on_disk(LOCK).contains("# mine"), "{command:?}");
    }
}

#[test]
fn the_files_of_an_integration_turned_off_go_unasked_where_nobody_changed_them() {
    for command in OFF {
        let Some(weave) = Weave::with_a_lock() else {
            return;
        };
        let said = weave.turn_cargo_off(command);
        assert!(!weave.project().join(LOCK).exists(), "{command:?}: {said}");
        assert_eq!(git_in(weave.project(), &["ls-files", LOCK]), "", "{said}");
        assert_eq!(weave.on_disk("Cargo.toml"), SEEDED, "{command:?}: {said}");
        assert_eq!(weave.committed("Cargo.toml"), SEEDED.trim(), "{command:?}");
        let went = "took its part out of Cargo.toml, removed Cargo.lock";
        assert!(said.contains(went), "{said}");
        assert!(!said.contains("restore point"), "{command:?}: {said}");
        let left = match command[0] {
            "materialize" => "M rwv.toml",
            _ => "",
        };
        assert_eq!(git_in(weave.project(), &["status", "--porcelain"]), left);
    }
}

/// The commit before says it is rwv's, or rwv's notes do. Where neither does,
/// nobody has.
#[test]
fn what_an_integration_left_goes_only_where_something_says_it_is_rwvs() {
    for (is_committed_off, is_noted) in [(true, true), (false, false), (true, false)] {
        let Some(weave) = Weave::with_a_lock() else {
            return;
        };
        let off = "\n[integrations.cargo-workspace]\nenabled = false\n";
        weave.edit("rwv.toml", "", off);
        if is_committed_off {
            weave.stage("rwv.toml");
            common::commit_staged(weave.project(), "off");
        }
        weave.edit(LOCK, "", "\n# mine\n");
        if !is_noted {
            std::fs::remove_file(weave.project().join(".rwv-owned-digests")).unwrap();
        }
        let stays = is_committed_off && !is_noted;
        let out = weave.run(&["materialize"]);
        let said = common::cli::describe(&out);
        assert_eq!(out.status.code(), Some(if stays { 3 } else { 0 }), "{said}");
        assert_eq!(weave.project().join(LOCK).exists(), stays, "{said}");
        let has_part = weave.on_disk("Cargo.toml").contains("members");
        assert_eq!(has_part, stays, "{said}");
        for file in ["Cargo.toml", LOCK] {
            let line = format!("what stands in {file} stays, for rwv has no note");
            assert_eq!(said.contains(&line), stays, "{said}");
        }
        assert_eq!(said.contains("kept as restore point"), !stays, "{said}");
    }
}

#[test]
fn what_a_person_puts_where_the_files_of_an_integration_were_is_theirs() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    let was = ["Cargo.toml", LOCK].map(|file| (file, weave.on_disk(file)));
    weave.turn_cargo_off(OFF[0]);
    for (file, text) in &was {
        std::fs::write(weave.project().join(file), text).unwrap();
    }
    let said = weave.leaves_some(&["materialize"]);
    for (file, text) in &was {
        assert_eq!(&weave.on_disk(file), text, "{said}");
    }
}

/// So that they are not listed among those that hold a person's work.
#[test]
fn a_restore_point_of_a_lock_alone_is_marked_as_one_of_a_generated_file() {
    for (file, is_marked) in [(LOCK, true), ("Cargo.toml", false)] {
        let Some(weave) = Weave::with_a_lock() else {
            return;
        };
        match is_marked {
            true => weave.edit(file, "", "\n# mine\n"),
            false => weave.edit(INSIDE[0].0, INSIDE[0].1, INSIDE[0].2),
        }
        let said = weave.turn_cargo_off(OFF[0]);
        let point = said.split("kept as restore point ").nth(1).unwrap();
        let point = point.split(':').next().unwrap();
        let of_it = format!("refs/rwv/backup/{point}");
        git_in(weave.project(), &["rev-parse", "--verify", &of_it]);
        assert_eq!(point.contains("/generated-"), is_marked, "{point}");
    }
}

/// The words of the line of `said` that brings back what was kept.
fn way_back(said: &str) -> Vec<&str> {
    let mut lines = said.lines().map(str::trim);
    let line = lines.find_map(|line| line.strip_prefix("rwv restore-point restore "));
    let line = line.unwrap_or_else(|| panic!("no way back: {said}"));
    let words = ["restore-point", "restore"].into_iter();
    words.chain(line.split_whitespace()).collect()
}

#[test]
fn an_ignored_file_of_an_integration_turned_off_stays_only_where_it_was_off_before_and_changed() {
    for (is_committed_off, is_changed) in
        [(false, true), (false, false), (true, true), (true, false)]
    {
        let Some(weave) = Weave::with_a_lock() else {
            return;
        };
        std::fs::write(weave.project().join(".gitignore"), "/Cargo.lock\n").unwrap();
        weave.stage(".gitignore");
        git_in(weave.project(), &["rm", "-q", "--cached", LOCK]);
        common::commit_staged(weave.project(), "my own lock");
        let off = "\n[integrations.cargo-workspace]\nenabled = false\n";
        weave.edit("rwv.toml", "", off);
        if is_committed_off {
            weave.stage("rwv.toml");
            common::commit_staged(weave.project(), "off");
        }
        if is_changed {
            weave.edit(LOCK, "", "\n# mine\n");
        }
        let stays = is_committed_off && is_changed;
        let out = weave.run(&["materialize"]);
        let said = common::cli::describe(&out);
        assert_eq!(out.status.code(), Some(if stays { 3 } else { 0 }), "{said}");
        assert_eq!(weave.project().join(LOCK).exists(), stays, "{said}");
        let line = "what stands in Cargo.lock stays, for it is not as rwv last wrote it";
        assert_eq!(said.contains(line), stays, "{said}");
        assert_eq!(said.contains("removed Cargo.lock"), !stays, "{said}");
        assert!(!said.contains("restore point"), "{said}");
    }
}

/// The key is set and committed all the same, and the next run asks anew.
#[test]
fn where_nobody_can_say_whose_a_part_is_it_stays_and_the_verb_leaves_part_of_its_work() {
    let swap: &[&str] = &["integration", "swap", "npm-workspaces", "pnpm-workspaces"];
    let cargo = (INSIDE[0], "cargo-workspace");
    let of_cargo = OFF.map(|command| (command, cargo));
    for (command, ((file, from, to), name)) in of_cargo
        .into_iter()
        .chain([(swap, (INSIDE[1], "npm-workspaces"))])
    {
        let Some(weave) = Weave::with_a_lock() else {
            return;
        };
        std::fs::write(weave.project().join(".rwv-owned-digests"), "<<<<").unwrap();
        weave.done(&["materialize"]);
        weave.edit(file, from, to);
        if command[0] != "integration" {
            let off = "\n[integrations.cargo-workspace]\nenabled = false\n";
            weave.edit("rwv.toml", "", off);
        }
        let mut whys = Vec::new();
        for command in [command, &["materialize"]] {
            let out = weave.run(command);
            let said = common::cli::describe(&out);
            assert_eq!(out.status.code(), Some(3), "{command:?}: {said}");
            let line = format!("{name}: disabled, but what stands in {file} stays, for ");
            assert!(said.contains(&line), "{command:?}: {said}");
            assert!(weave.on_disk(file).contains("tools/mine"), "{said}");
            whys.push(said.contains(&format!("{line}nobody can say")));
        }
        assert!(whys[0], "{command:?}");
        assert!(
            weave.committed("rwv.toml").contains("enabled = false") || command[0] == "materialize"
        );
        assert!(!weave.committed(file).contains("tools/mine"), "{command:?}");
    }
}

#[test]
fn a_changed_file_of_an_integration_turned_off_stays_where_it_can_be_kept_nowhere() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    weave.edit(LOCK, "", "\n# mine\n");
    std::fs::remove_dir_all(weave.project().join(".git")).unwrap();
    let off = "\n[integrations.cargo-workspace]\nenabled = false\n";
    weave.edit("rwv.toml", "", off);
    let said = weave.leaves_some(&["materialize"]);
    let line = "Cargo.lock stays, for it was changed, and there is no repository";
    assert!(said.contains(line), "{said}");
    assert!(weave.on_disk(LOCK).contains("# mine"));
}

#[test]
fn turned_on_again_an_integration_writes_its_part_and_what_was_changed_comes_back_by_its_line() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    let (file, from, to) = SHARED[0];
    weave.edit(file, from, to);
    weave.stage(file);
    common::commit_staged(weave.project(), "mine");
    weave.edit(INSIDE[0].0, INSIDE[0].1, INSIDE[0].2);
    let stood = weave.on_disk(file);
    let said = weave.turn_cargo_off(OFF[0]);
    let back = way_back(&said);
    weave.done(&["integration", "set-enabled", "cargo-workspace", "true"]);
    let anew = weave.on_disk(file);
    assert!(anew.contains(to) && anew.contains(APP_LISTED), "{anew}");
    assert!(!anew.contains("tools/mine"), "{anew}");
    weave.done(&back);
    weave.is_back(file, &stood, &said);
}

#[test]
fn what_was_changed_in_the_part_of_an_integration_swapped_for_another_is_kept() {
    let weave = Weave::new();
    weave.commit_a_lock_of_npm();
    weave.edit("package-lock.json", "3", "2");
    let (file, from, to) = INSIDE[1];
    weave.edit(file, from, to);
    let said = weave.done(&["integration", "swap", "npm-workspaces", "pnpm-workspaces"]);
    assert!(
        !weave.project().join("package-lock.json").exists(),
        "{said}"
    );
    let is_still_npms = weave.on_disk(file).contains("tools/mine");
    assert!(!is_still_npms, "{said}");
    let back = way_back(&said);
    let point = format!("refs/rwv/backup/{}", back.last().unwrap());
    for (file, mine) in [(file, "tools/mine"), ("package-lock.json", "2")] {
        let kept = git_in(weave.project(), &["show", &format!("{point}:{file}")]);
        assert!(kept.contains(mine), "{file}: {kept}");
    }
}

#[test]
fn no_older_lock_is_told_of_where_none_was_ever_committed() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    let tracked = git_in(weave.project(), &["ls-files", "*lock*"]);
    for lock in tracked.lines().filter(|lock| *lock != "rwv.lock") {
        git_in(weave.project(), &["rm", "-q", "--cached", lock]);
    }
    common::commit_staged(weave.project(), "no lock");
    let said = weave.done(REMOVE);
    assert!(!weave.committed("Cargo.toml").contains("acme/lib"));
    assert!(!said.contains(OLD_LOCK), "{said}");
}

#[test]
fn beside_an_older_lock_somebody_changed_the_output_says_that_it_goes_in_with_it() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    weave.commit_a_lock_of_npm();
    weave.edit("package-lock.json", "\"p\"", "\"mine\"");
    let said = weave.done(REMOVE);
    assert!(said.contains(OLD_LOCK), "{said}");
    let theirs = "  package-lock.json holds a change that rwv can't call its own";
    assert!(said.contains(theirs), "{said}");
    assert!(said.contains(" commit -m "), "{said}");
}

/// No run of the tool would make a new one.
#[test]
fn an_integration_turned_off_by_hand_leaves_no_word_of_an_older_lock() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    weave.commit_a_lock_of_npm();
    let off = "\n[integrations.cargo-workspace]\nenabled = false\n";
    let manifest = without_lib(&weave.on_disk("rwv.toml")) + off;
    std::fs::write(weave.project().join("rwv.toml"), manifest).unwrap();
    let said = weave.done(&["lock", "--commit"]);
    assert!(said.contains(OLD_LOCK), "npm's is one: {said}");
    assert!(!said.contains("older Cargo.lock"), "{said}");
}

/// Its own part of `Cargo.toml` is held back, so the tool ran over another one
/// than the commit has.
#[test]
fn a_lock_made_from_a_part_the_commit_does_not_have_stays_out() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    let mine = weave.root().join("tools/mine");
    std::fs::create_dir_all(mine.join("src")).unwrap();
    std::fs::write(mine.join("src/lib.rs"), "").unwrap();
    let package = "[package]\nname = \"mine\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    std::fs::write(mine.join("Cargo.toml"), package).unwrap();
    let committed = weave.committed(LOCK);
    let (file, from, to) = INSIDE[0];
    weave.edit(file, from, to);
    let said = weave.leaves_some(REMOVE_AND_RUN);
    weave.left_the_lock(&said, &committed);
    assert!(weave.on_disk(LOCK).contains("name = \"mine\""));
    assert!(!weave.committed(file).contains("acme/lib"));
}

/// The tool read the person's edit, and the lock is still the one the members
/// committed beside it need.
#[test]
fn a_lock_made_beside_a_persons_part_goes_in_and_the_output_says_with_what() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    let mine = weave.root().join("tools/mine");
    std::fs::create_dir_all(mine.join("src")).unwrap();
    std::fs::write(mine.join("src/lib.rs"), "").unwrap();
    let package = "[package]\nname = \"mine\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    std::fs::write(mine.join("Cargo.toml"), package).unwrap();
    let patch = "\n[patch.crates-io]\nmine = { path = \"tools/mine\" }\n";
    weave.edit("Cargo.toml", "", patch);
    let said = weave.done(REMOVE_AND_RUN);
    let committed = weave.committed(LOCK);
    assert!(!committed.contains(LISTS_LIB), "{said}");
    assert!(committed.contains("name = \"mine\""), "{committed}");
    assert!(!weave.committed("Cargo.toml").contains("tools/mine"));
    let line = "Cargo.lock goes in as made with your uncommitted edit of Cargo.toml";
    assert!(said.contains(line), "{said}");
}

#[test]
fn an_integration_turned_off_takes_its_tools_lock_out_of_the_commit_too() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    weave.done(&["integration", "set-enabled", "cargo-workspace", "false"]);
    assert_eq!(git_in(weave.project(), &["ls-files", LOCK]), "");
    assert_eq!(git_in(weave.project(), &["status", "--porcelain"]), "");
}

impl Weave {
    fn kept_of_tools(&self) -> usize {
        let points = git_in(self.project(), &["for-each-ref", "refs/rwv/backup"]);
        points.matches("/generated-").count()
    }

    /// With a member gone that the lock still lists, so that cargo writes it.
    fn change_the_lock_and_give_cargo_work(&self) -> String {
        self.edit(LOCK, "", "\n# mine\n");
        let stood = self.on_disk(LOCK);
        self.edit(&format!("../../{APP}/Cargo.toml"), "0.1.0", "0.2.0");
        stood
    }
}

/// An edit of the lock that cargo leaves as it is.
const FORMAT: (&str, &str) = ("\nversion = 4\n", "\nversion = 3\n");

const RUN_TOOLS: [&[&str]; 4] = [
    &["materialize"],
    &["activate", PROJECT],
    &["member", "set-role", APP, "fork"],
    &["materialize", "--regenerate"],
];

#[test]
fn a_tool_goes_on_from_a_changed_lock_and_what_stood_there_comes_back_by_the_line_printed() {
    for command in RUN_TOOLS {
        let Some(weave) = Weave::with_a_lock() else {
            return;
        };
        let stood = weave.change_the_lock_and_give_cargo_work();
        let said = weave.done(command);
        assert_ne!(weave.on_disk(LOCK), stood, "{command:?}: {said}");
        assert!(weave.on_disk(LOCK).contains("0.2.0"), "{command:?}: {said}");
        assert_eq!(weave.kept_of_tools(), 1, "{command:?}: {said}");
        weave.done(&way_back(&said));
        weave.is_back(LOCK, &stood, &said);
    }
}

#[test]
fn a_change_a_tool_leaves_as_it_is_brings_no_line_and_one_restore_point_however_often_it_runs() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    weave.edit(LOCK, FORMAT.0, FORMAT.1);
    for _ in 0..3 {
        let said = weave.done(&["materialize"]);
        assert!(!said.contains("restore point"), "{said}");
        assert!(weave.on_disk(LOCK).contains(FORMAT.1), "{said}");
        // The same state is the same commit within one second.
        std::thread::sleep(std::time::Duration::from_millis(1100));
    }
    assert_eq!(weave.kept_of_tools(), 1);
}

#[test]
fn a_lock_nobody_changed_is_kept_nowhere_before_a_tool_runs() {
    for command in RUN_TOOLS {
        let Some(weave) = Weave::with_a_lock() else {
            return;
        };
        let said = weave.done(command);
        assert_eq!(weave.kept_of_tools(), 0, "{command:?}: {said}");
        assert!(!said.contains("restore point"), "{command:?}: {said}");
    }
}

#[test]
fn a_lock_made_from_nothing_is_rwvs_even_where_it_is_what_somebody_had_made() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    weave.edit(&format!("../../{APP}/Cargo.toml"), "0.1.0", "0.2.0");
    let out = common::cleared_env::command("cargo")
        .args(["generate-lockfile"])
        .current_dir(weave.root())
        .output();
    assert!(out.unwrap().status.success());
    let made = weave.on_disk(LOCK);
    weave.done(&["materialize", "--regenerate"]);
    assert_eq!(weave.on_disk(LOCK), made);
    let said = weave.done(&["member", "set-role", APP, "fork"]);
    assert_eq!(weave.committed(LOCK), made.trim(), "{said}");
}

#[test]
fn a_lock_no_tool_made_anew_stands_as_it_stood() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    let stood = weave.change_the_lock_and_give_cargo_work();
    let member = format!("../../{APP}/Cargo.toml");
    weave.edit(
        &member,
        "",
        "\n[dependencies]\nnone = { path = \"../none\" }\n",
    );
    let out = weave.run(&["materialize", "--regenerate"]);
    let said = common::cli::describe(&out);
    assert_eq!(out.status.code(), Some(1), "{said}");
    assert_eq!(weave.on_disk(LOCK), stood, "{said}");
    assert!(!said.contains("restore point"), "{said}");
}

/// The tools of the other integrations are.
#[test]
fn a_tool_is_not_run_over_a_changed_lock_that_can_be_kept_nowhere() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    let stood = weave.change_the_lock_and_give_cargo_work();
    let npm = weave.project().join("package-lock.json");
    let _ = std::fs::remove_file(&npm);
    std::fs::remove_dir_all(weave.project().join(".git")).unwrap();
    for command in [&["materialize"][..], &["materialize", "--regenerate"]] {
        let said = weave.leaves_some(command);
        let line = "cargo-workspace: its tool was not run, for Cargo.lock was changed";
        assert!(said.contains(line), "{command:?}: {said}");
        assert_eq!(weave.on_disk(LOCK), stood, "{command:?}: {said}");
        assert_eq!(
            npm.exists(),
            which::which("npm").is_ok(),
            "{command:?}: {said}"
        );
    }
}

#[test]
fn doctor_says_nothing_of_a_lock_somebody_changed_and_its_repair_goes_on_from_it() {
    let Some(weave) = Weave::with_a_lock() else {
        return;
    };
    let clean = weave.done(&["doctor"]);
    weave.edit(LOCK, FORMAT.0, FORMAT.1);
    assert_eq!(weave.done(&["doctor"]), clean);
    std::fs::remove_file(weave.project().join("Cargo.toml")).unwrap();
    let said = weave.done(&["doctor", "--fix"]);
    assert!(weave.on_disk("Cargo.toml").contains(APP), "{said}");
    assert!(weave.on_disk(LOCK).contains(FORMAT.1), "{said}");
}

#[test]
fn no_part_is_made_without_a_member_whose_folder_is_missing() {
    let weave = Weave::new();
    let lists = ["Cargo.toml", "package.json"];
    let stood = || lists.map(|file| (weave.on_disk(file), weave.committed(file)));
    let before = stood();
    let (clone, elsewhere) = (weave.root().join(LIB), weave.root().join("elsewhere"));
    std::fs::rename(&clone, &elsewhere).unwrap();

    let fixed = common::cli::describe(&weave.run(&["doctor", "--fix"]));
    let turned = ["integration", "set-enabled", "vscode-workspace", "false"];
    let set = weave.leaves_some(&turned);

    assert_eq!(stood(), before, "{fixed}{set}");
    for said in [&fixed, &set] {
        let named = format!("made without {LIB}, whose folder is missing; `rwv ");
        assert!(said.contains(&named), "{said}");
    }
    std::fs::rename(&elsewhere, &clone).unwrap();
    weave.done(&["doctor", "--fix"]);
    weave.done(REMOVE);
    assert!(!weave.committed("Cargo.toml").contains("acme/lib"));
}

/// Of a file rwv rewrites in a commit of its own: `old` committed, one text of a
/// person's staged on it and another on disk.
fn staged_and_changed_again(weave: &Weave, file: &str, old: &str) {
    std::fs::write(weave.project().join(file), old).unwrap();
    weave.stage(file);
    common::commit_staged(weave.project(), "as an earlier rwv had it");
    weave.edit(file, "", "# staged\n");
    weave.stage(file);
    weave.edit(file, "# staged", "# saved");
}

#[test]
fn what_is_staged_in_a_file_doctor_rewrites_is_kept_before_its_text_goes_in() {
    for (file, args) in [
        (".gitattributes", ["doctor", "--fix"]),
        ("rwv.toml", ["doctor", "--migrate"]),
    ] {
        let weave = Weave::new();
        let old = match file {
            "rwv.toml" => weave.on_disk(file).replacen("branch = ", "version = ", 1),
            _ => "*.png binary\n".to_owned(),
        };
        staged_and_changed_again(&weave, file, &old);
        let out = common::cli::describe(&weave.run(&args));

        assert_ne!(weave.committed(file), old, "{out}");
        assert!(!weave.committed(file).contains("# s"), "{out}");
        assert!(weave.on_disk(file).contains("# saved"), "{out}");
        let named = format!("what was marked for commit of {file} is kept");
        assert!(out.contains(&named), "{out}");
        assert!(weave.keeps(&out, file, "# staged"), "{out}");
    }
}
