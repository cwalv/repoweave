//! Each member verb commits its own change and nothing else, and `member add`
//! of a registered member refuses a flag that would change nothing. On an
//! `rwv.toml` laid out and commented by hand, a verb's commit changes only the
//! lines of the entry or key it sets, adds or removes.

use std::path::PathBuf;

use crate::common;

use common::{git_in, rwv, PushWorkspace};

const APP: &str = "github/acme/app";
const LIB: &str = "github/acme/lib";

fn two_members() -> PushWorkspace {
    common::build_workspace("proj", &[(APP, "owned"), (LIB, "owned")])
}

fn project(w: &PushWorkspace) -> PathBuf {
    w.workspace.join("projects").join(&w.project_name)
}

fn run(w: &PushWorkspace, args: &[&str]) -> std::process::Output {
    rwv()
        .args(args)
        .current_dir(&w.workspace)
        .output()
        .expect("rwv runs")
}

fn succeeded(out: &std::process::Output) -> String {
    let text = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "expected success:\n{text}");
    text
}

fn refused(out: &std::process::Output) -> String {
    let text = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(!out.status.success(), "expected a refusal:\n{text}");
    text
}

fn commits(w: &PushWorkspace) -> usize {
    git_in(project(w), &["rev-list", "--count", "HEAD"])
        .parse()
        .unwrap()
}

fn manifest(w: &PushWorkspace) -> String {
    std::fs::read_to_string(project(w).join("rwv.toml")).unwrap()
}

fn committed_manifest(w: &PushWorkspace) -> String {
    git_in(project(w), &["show", "HEAD:rwv.toml"])
}

fn hand_edit_app_role(w: &PushWorkspace) {
    let edited = manifest(w).replace(
        &format!("branch = \"main\"\nrole = \"owned\"\n[repositories.\"{LIB}\"]"),
        &format!("branch = \"main\"\nrole = \"dependency\"\n[repositories.\"{LIB}\"]"),
    );
    assert_ne!(edited, manifest(w), "the hand edit applies");
    std::fs::write(project(w).join("rwv.toml"), edited).unwrap();
}

#[test]
fn set_role_commits_the_role_and_leaves_another_hand_edit_of_the_file_uncommitted() {
    let w = two_members();
    hand_edit_app_role(&w);
    let before = commits(&w);

    succeeded(&run(&w, &["member", "set-role", LIB, "fork"]));

    assert_eq!(commits(&w), before + 1);
    let committed = committed_manifest(&w);
    assert!(committed.contains("role = \"fork\""), "{committed}");
    assert!(
        !committed.contains("role = \"dependency\""),
        "the hand edit of app's role was committed:\n{committed}"
    );
    assert!(manifest(&w).contains("role = \"dependency\""));
    let status = git_in(project(&w), &["status", "--porcelain"]);
    assert!(
        status.contains("M rwv.toml"),
        "the hand edit stays as an uncommitted change:\n{status}"
    );
}

/// Each member a cargo package, `app` with what it `needs`.
fn make_packages(w: &PushWorkspace, needs: &str) {
    for (member, needs) in [(APP, needs), (LIB, "")] {
        let member = w.workspace.join(member);
        let name = member.file_name().unwrap().to_str().unwrap();
        std::fs::create_dir(member.join("src")).unwrap();
        std::fs::write(member.join("src/lib.rs"), "").unwrap();
        let package = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{needs}");
        std::fs::write(member.join("Cargo.toml"), package).unwrap();
        git_in(&member, &["add", "-A"]);
        git_in(&member, &["commit", "-qm", "a package"]);
    }
}

/// Both members are packages, and all that rwv makes of that is committed.
fn two_packages() -> PushWorkspace {
    let w = two_members();
    make_packages(&w, "");
    succeeded(&run(&w, &["member", "set-role", LIB, "owned"]));
    let status = git_in(project(&w), &["status", "--porcelain"]);
    assert_eq!(status, "", "all that was made is committed");
    let text = committed(&w, "Cargo.toml");
    assert!(text.contains(APP) && text.contains(LIB), "{text}");
    w
}

fn committed(w: &PushWorkspace, path: &str) -> String {
    git_in(project(w), &["show", &format!("HEAD:{path}")])
}

fn in_file(w: &PushWorkspace, path: &str) -> String {
    std::fs::read_to_string(project(w).join(path)).unwrap()
}

/// `app` a reference, which no build graph has.
fn with_app_a_reference(w: &PushWorkspace) -> String {
    let text = manifest(w);
    let (before, app) = text
        .split_once(&format!("[repositories.\"{APP}\"]"))
        .unwrap();
    let app = app.replacen("role = \"owned\"", "role = \"reference\"", 1);
    format!("{before}[repositories.\"{APP}\"]{app}")
}

const SETS_LIB: [&str; 4] = ["member", "set-recurse-submodules", LIB, "false"];

#[test]
fn the_commit_has_rwvs_part_by_its_own_manifest_and_the_file_by_the_one_in_the_file() {
    let w = two_packages();
    std::fs::write(project(&w).join("rwv.toml"), with_app_a_reference(&w)).unwrap();
    let before = commits(&w);

    succeeded(&run(&w, &SETS_LIB));

    assert_eq!(commits(&w), before + 1);
    let committed = committed(&w, "Cargo.toml");
    assert!(committed.contains(APP), "{committed}");
    let in_file = in_file(&w, "Cargo.toml");
    assert!(!in_file.contains(APP) && in_file.contains(LIB), "{in_file}");
}

#[test]
fn rwvs_part_that_a_committed_manifest_was_left_without_goes_into_the_one_commit() {
    let w = two_packages();
    std::fs::write(project(&w).join("rwv.toml"), with_app_a_reference(&w)).unwrap();
    git_in(project(&w), &["commit", "-qam", "app is a reference"]);
    let before = commits(&w);

    let said = succeeded(&run(&w, &SETS_LIB));

    assert_eq!(commits(&w), before + 1, "{said}");
    for text in [committed(&w, "Cargo.toml"), in_file(&w, "Cargo.toml")] {
        assert!(!text.contains(APP) && text.contains(LIB), "{text}");
    }
    assert!(said.contains("beside an older Cargo.lock"), "{said}");
}

#[test]
fn a_part_of_rwvs_that_somebody_changed_stays_and_the_setting_is_committed() {
    let w = two_packages();
    let by_hand = in_file(&w, "Cargo.toml").replace(LIB, "github/acme/by-hand");
    std::fs::write(project(&w).join("Cargo.toml"), &by_hand).unwrap();
    let before = commits(&w);

    let out = run(&w, &SETS_LIB);

    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert_eq!(in_file(&w, "Cargo.toml"), by_hand);
    assert_eq!(commits(&w), before + 1);
    assert!(committed_manifest(&w).contains("recurse-submodules = false"));
}

#[cfg(unix)]
#[test]
fn what_each_weave_makes_for_itself_is_untracked_in_the_same_commit_and_its_file_stays() {
    let w = two_packages();
    let text = manifest(&w) + "\n[integrations.cargo-workspace]\nrustc-wrapper = \"env\"\n";
    std::fs::write(project(&w).join("rwv.toml"), text).unwrap();
    git_in(project(&w), &["commit", "-qam", "a wrapper"]);
    succeeded(&run(&w, &["member", "set-role", LIB, "owned"]));
    let config = ".cargo/config.toml";
    let made = in_file(&w, config);
    git_in(project(&w), &["add", "-f", config]);
    git_in(project(&w), &["commit", "-qm", "track it"]);
    let exclude = project(&w).join(".git/info/exclude");
    std::fs::remove_file(&exclude).unwrap();
    let before = commits(&w);

    let said = succeeded(&run(&w, &SETS_LIB));

    assert_eq!(commits(&w), before + 1, "{said}");
    let tracked = git_in(project(&w), &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(!tracked.contains(config), "{tracked}");
    assert!(said.contains(&format!("{config}: untracked")), "{said}");
    assert_eq!(in_file(&w, config), made);
    let excluded = std::fs::read_to_string(&exclude).unwrap();
    assert!(excluded.lines().any(|line| line == "/.cargo/config.toml"));
    assert_eq!(git_in(project(&w), &["status", "--porcelain"]), "");
}

#[test]
fn settings_of_a_person_in_what_each_weave_makes_stay_tracked_and_are_named() {
    for is_committed in [true, false] {
        let w = two_packages();
        let text = manifest(&w) + "\n[integrations.cargo-workspace]\nrustc-wrapper = \"env\"\n";
        std::fs::write(project(&w).join("rwv.toml"), text).unwrap();
        git_in(project(&w), &["commit", "-qam", "a wrapper"]);
        succeeded(&run(&w, &["member", "set-role", LIB, "owned"]));
        let config = ".cargo/config.toml";
        let made = in_file(&w, config);
        git_in(project(&w), &["add", "-f", config]);
        git_in(project(&w), &["commit", "-qm", "track it"]);
        let theirs = format!("{made}\n[alias]\nmine = \"check\"\n");
        std::fs::write(project(&w).join(config), &theirs).unwrap();
        git_in(project(&w), &["add", "-f", config]);
        if is_committed {
            git_in(project(&w), &["commit", "-qm", "an alias"]);
        }
        std::fs::write(project(&w).join(config), &made).unwrap();

        let said = sets_and_leaves_something(&w);

        assert!(said.contains(config), "{said}");
        let marked = git_in(project(&w), &["show", &format!(":{config}")]);
        assert_eq!(marked.trim(), theirs.trim());
        assert_eq!(in_file(&w, config), made);
    }
}

#[test]
fn what_is_tracked_below_a_folder_each_weave_makes_is_untracked_and_stays() {
    let w = two_members();
    let app = w.workspace.join(APP);
    std::fs::write(app.join("package.json"), "{\"name\": \"app\"}\n").unwrap();
    let text = manifest(&w) + "\n[integrations.pnpm-workspaces]\nenabled = true\n";
    std::fs::write(project(&w).join("rwv.toml"), text).unwrap();
    let modules = project(&w).join("node_modules");
    std::fs::create_dir_all(modules.join("deep")).unwrap();
    for file in ["kept", "edited", "gone", "deep/kept"] {
        std::fs::write(modules.join(file), "made\n").unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink("deep", modules.join("link")).unwrap();
    #[cfg(target_os = "linux")]
    let no_text = {
        let name: &std::ffi::OsStr = std::os::unix::ffi::OsStrExt::from_bytes(b"n\xff");
        std::fs::write(modules.join(name), "no text\n").unwrap();
        modules.join(name)
    };
    git_in(project(&w), &["add", "-A", "-f"]);
    git_in(project(&w), &["commit", "-qm", "all of it"]);
    std::fs::write(modules.join("edited"), "by hand\n").unwrap();
    std::fs::remove_file(modules.join("gone")).unwrap();
    std::fs::write(modules.join("marked"), "marked\n").unwrap();
    git_in(project(&w), &["add", "-f", "node_modules/marked"]);

    let said = succeeded(&run(&w, &SETS_LIB));

    let tracked = git_in(project(&w), &["ls-files", "node_modules"]);
    assert_eq!(tracked, "");
    let committed = git_in(project(&w), &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(!committed.contains("node_modules"), "{committed}");
    let text = |file| std::fs::read_to_string(modules.join(file)).unwrap();
    assert_eq!(
        ["kept", "edited", "deep/kept", "marked"].map(text),
        ["made\n", "by hand\n", "made\n", "marked\n"]
    );
    assert!(!modules.join("gone").exists());
    #[cfg(target_os = "linux")]
    assert_eq!(std::fs::read_to_string(no_text).unwrap(), "no text\n");
    #[cfg(unix)]
    assert_eq!(
        std::fs::read_link(modules.join("link")).unwrap(),
        std::path::Path::new("deep")
    );
    assert!(said.contains("node_modules: untracked"), "{said}");
    assert!(!said.contains("node_modules/"), "{said}");
}

#[test]
fn a_value_that_stood_uncommitted_is_said_to_be_committed_and_not_that_nothing_changes() {
    let w = two_packages();
    let by_hand = manifest(&w) + "recurse-submodules = false\n";
    std::fs::write(project(&w).join("rwv.toml"), by_hand).unwrap();

    let said = succeeded(&run(&w, &SETS_LIB));

    assert!(said.contains("Committed rwv.toml"), "{said}");
    assert!(!said.contains("nothing to change"), "{said}");
    assert!(said.contains("had it uncommitted"), "{said}");
    let again = succeeded(&run(&w, &SETS_LIB));
    assert!(again.contains("nothing to change"), "{again}");
}

/// The project's branch is led to a commit with `texts` made elsewhere, and no
/// file here comes along.
fn moved_from_elsewhere(w: &PushWorkspace, texts: &[(&str, &str)]) {
    let other = w.workspace.join("elsewhere");
    let at = other.to_str().unwrap();
    git_in(project(w), &["worktree", "add", "-q", "--detach", at]);
    for (path, text) in texts {
        std::fs::write(other.join(path), text).unwrap();
    }
    git_in(other.clone(), &["commit", "-qam", "elsewhere"]);
    let tip = git_in(other.clone(), &["rev-parse", "HEAD"]);
    git_in(project(w), &["worktree", "remove", at]);
    git_in(project(w), &["update-ref", "refs/heads/main", tip.trim()]);
}

#[test]
fn rwvs_own_old_part_that_a_move_of_the_branch_left_behind_is_nobodys_change() {
    let w = two_packages();
    let both = [manifest(&w), in_file(&w, "Cargo.toml")];
    let lib_alone = both[1].replace(&format!("\"{APP}\", "), "");
    assert_ne!(lib_alone, both[1]);
    let app_apart = with_app_a_reference(&w);
    moved_from_elsewhere(&w, &[("rwv.toml", &app_apart), ("Cargo.toml", &lib_alone)]);
    git_in(project(&w), &["reset", "-q", "--hard"]);
    moved_from_elsewhere(&w, &[("rwv.toml", &both[0]), ("Cargo.toml", &both[1])]);
    let part = || in_file(&w, "Cargo.toml").replace("\r\n", "\n");
    assert_eq!(part(), lib_alone);

    succeeded(&run(&w, &SETS_LIB));

    assert_eq!(part(), both[1]);
}

#[test]
fn no_part_of_rwvs_is_written_while_a_members_folder_is_missing() {
    let w = two_packages();
    std::fs::rename(w.workspace.join(APP), w.workspace.join("aside")).unwrap();
    let parts = || [committed(&w, "Cargo.toml"), in_file(&w, "Cargo.toml")];
    let (before, stood) = (commits(&w), parts());

    let out = run(&w, &SETS_LIB);

    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert!(said.contains(APP), "{said}");
    assert_eq!(parts(), stood);
    assert_eq!(commits(&w), before + 1);
    assert!(committed_manifest(&w).contains("recurse-submodules = false"));
}

fn sets_and_leaves_something(w: &PushWorkspace) -> String {
    let before = commits(w);
    let out = run(w, &SETS_LIB);
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(3), "{said}");
    assert_eq!(commits(w), before + 1, "{said}");
    assert!(committed_manifest(w).contains("recurse-submodules = false"));
    said
}

#[test]
fn a_part_that_a_setter_wrote_into_the_file_alone_is_rwvs_for_the_next_one() {
    let w = two_packages();
    let both = manifest(&w);
    std::fs::write(project(&w).join("rwv.toml"), with_app_a_reference(&w)).unwrap();
    succeeded(&run(&w, &SETS_LIB));
    let lib_alone = both.replace("role = \"owned\"", "role = \"reference\"");
    let lib_alone = lib_alone.replacen("role = \"reference\"", "role = \"owned\"", 1);
    std::fs::write(project(&w).join("rwv.toml"), lib_alone).unwrap();

    succeeded(&run(&w, &["member", "set-recurse-submodules", LIB, "true"]));

    let in_file = in_file(&w, "Cargo.toml");
    assert!(in_file.contains(APP) && !in_file.contains(LIB), "{in_file}");
}

#[test]
fn a_lock_file_that_a_tool_left_in_its_links_place_stays_and_materialize_is_named() {
    let w = two_packages();
    let at_root = w.workspace.join("Cargo.lock");
    let text = std::fs::read_to_string(&at_root).unwrap();
    std::fs::remove_file(&at_root).unwrap();
    std::fs::write(&at_root, &text).unwrap();

    let said = sets_and_leaves_something(&w);

    assert!(said.contains("`Cargo.lock`"), "{said}");
    assert!(said.contains("rwv materialize"), "{said}");
    assert!(at_root.symlink_metadata().unwrap().is_file());
}

#[test]
fn a_part_marked_as_rwvs_by_hand_is_written_and_what_stood_there_is_kept() {
    let w = two_packages();
    let marked = in_file(&w, "Cargo.toml").replace(LIB, "github/acme/by-hand");
    git_in(project(&w), &["rm", "-q", "Cargo.toml"]);
    git_in(project(&w), &["commit", "-qm", "without it"]);
    std::fs::write(project(&w).join("Cargo.toml"), &marked).unwrap();
    let ledger = project(&w).join(".rwv-owned-digests");
    let mut notes: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&ledger).unwrap()).unwrap();
    notes["last-wrote"]["regions"] = serde_json::json!({});
    std::fs::write(&ledger, notes.to_string()).unwrap();

    let said = succeeded(&run(&w, &SETS_LIB));

    assert!(said.contains("marked by hand"), "{said}");
    assert!(in_file(&w, "Cargo.toml").contains(LIB));
    let kept = git_in(
        project(&w),
        &["for-each-ref", "--format=%(refname)", "refs/rwv/"],
    );
    let kept = kept.lines().find(|kept| kept.contains("/main/")).unwrap();
    let text = git_in(project(&w), &["show", &format!("{kept}:Cargo.toml")]);
    assert_eq!(text, marked.trim());
}

#[cfg(unix)]
#[test]
fn a_link_where_a_file_of_rwvs_belongs_stays_and_the_setting_is_committed() {
    let w = two_packages();
    let (cargo, elsewhere) = (
        project(&w).join("Cargo.toml"),
        w.workspace.join("elsewhere"),
    );
    std::fs::rename(&cargo, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &cargo).unwrap();
    git_in(project(&w), &["commit", "-qam", "a link"]);
    std::fs::write(project(&w).join("rwv.toml"), with_app_a_reference(&w)).unwrap();
    let text = std::fs::read_to_string(&elsewhere).unwrap();

    let said = sets_and_leaves_something(&w);

    assert!(said.contains("`Cargo.toml`"), "{said}");
    assert_eq!(std::fs::read_link(&cargo).unwrap(), elsewhere);
    assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), text);
}

#[cfg(unix)]
#[test]
fn a_link_that_each_weave_makes_for_itself_stays_tracked_and_is_named() {
    let w = two_packages();
    let text = manifest(&w) + "\n[integrations.cargo-workspace]\nrustc-wrapper = \"env\"\n";
    std::fs::write(project(&w).join("rwv.toml"), text).unwrap();
    git_in(project(&w), &["commit", "-qam", "a wrapper"]);
    let folder = project(&w).join(".cargo");
    std::fs::create_dir_all(&folder).unwrap();
    std::os::unix::fs::symlink("elsewhere", folder.join("config.toml")).unwrap();
    git_in(project(&w), &["add", "-f", ".cargo/config.toml"]);
    git_in(project(&w), &["commit", "-qm", "a link"]);

    let said = sets_and_leaves_something(&w);

    assert!(said.contains("tracked as a link"), "{said}");
    let tracked = git_in(project(&w), &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(tracked.contains(".cargo/config.toml"), "{tracked}");
}

/// The project is on `main`, and rwv dies once git has moved that branch.
#[cfg(unix)]
fn killed_as_the_branch_moves(w: &PushWorkspace) {
    use std::os::unix::process::ExitStatusExt;
    let hook = project(w).join(".git/hooks/reference-transaction");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let gits_parent = "\"$(ps -o ppid= -p $PPID | tr -d ' ')\"";
    let kills = common::ends_its_own::ends_its_own(gits_parent, "rwv");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q refs/heads/main || exit 0\n\
         rm -f \"$0\"\n{kills}\n"
    );
    common::write_executable(&hook, script);
    let out = run(w, &SETS_LIB);
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.signal(), Some(9), "{said}");
}

/// Every file under `root`, git's and rwv's own with them, but an index, which
/// git rewrites when it looks, and the record of a fetch, which a push asks for.
#[cfg(unix)]
fn files_under(root: &std::path::Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    let mut folders = vec![root.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap) {
            let (at, kind) = (entry.path(), entry.file_type().unwrap());
            let name = entry.file_name();
            if kind.is_dir() {
                folders.push(at);
            } else if kind.is_file() && name != "index" && name != "FETCH_HEAD" {
                files.insert(at.clone(), std::fs::read(&at).unwrap());
            }
        }
    }
    files
}

#[cfg(unix)]
#[test]
fn a_push_that_is_only_shown_names_a_killed_setter_and_writes_nothing_over_it() {
    let w = two_packages();
    killed_as_the_branch_moves(&w);
    let before = files_under(&w.workspace);

    let shown = run(&w, &["push", "--dry-run"]);

    let said = String::from_utf8_lossy(&shown.stderr).into_owned();
    assert!(
        said.contains("was cut short, so what is read now"),
        "{said}"
    );
    assert!(!said.contains("was cut short and"), "{said}");
    let after = files_under(&w.workspace);
    let changed: Vec<_> = before
        .keys()
        .chain(after.keys())
        .filter(|at| before.get(*at) != after.get(*at))
        .collect();
    assert!(changed.is_empty(), "{changed:?}\n{said}");
    let named = String::from_utf8_lossy(&run(&w, &["status"]).stderr).into_owned();
    assert!(named.contains("cut short"), "{named}");
}

#[cfg(unix)]
#[test]
fn a_setter_that_was_killed_is_named_by_a_reading_command_and_ended_by_the_next_that_writes() {
    let w = two_packages();
    std::fs::write(project(&w).join("rwv.toml"), with_app_a_reference(&w)).unwrap();
    git_in(project(&w), &["commit", "-qam", "app is a reference"]);
    killed_as_the_branch_moves(&w);

    let named = String::from_utf8_lossy(&run(&w, &["status"]).stderr).into_owned();
    let typed = format!("rwv member set-recurse-submodules {LIB} false");
    assert!(named.contains(&typed), "{named}");
    let said = succeeded(&run(&w, &["lock"]));

    let ended = said.lines().find(|line| line.contains("was cut short and"));
    let ended = ended.unwrap_or_else(|| panic!("{said}"));
    assert!(ended.contains(&format!("`{typed}` of ")), "{ended}");
    assert!(committed_manifest(&w).contains("recurse-submodules = false"));
    assert!(manifest(&w).contains("recurse-submodules = false"));
    let part = committed(&w, "Cargo.toml");
    assert!(!part.contains(APP), "{part}");
    assert_eq!(in_file(&w, "Cargo.toml").trim(), part);
    let after = String::from_utf8_lossy(&run(&w, &["status"]).stderr).into_owned();
    assert!(!after.contains("cut short"), "{after}");
}

#[cfg(unix)]
#[test]
fn what_an_earlier_run_left_and_nobody_can_read_is_named_by_a_reading_command() {
    let w = two_packages();
    killed_as_the_branch_moves(&w);
    let entries = std::fs::read_dir(w.workspace.join(".rwv-entries")).unwrap();
    let is_entry = |at: &PathBuf| at.extension().is_some_and(|end| end == "json");
    let entry = entries.map(|entry| entry.unwrap().path()).find(is_entry);
    let entry = entry.unwrap();
    std::fs::write(&entry, "{").unwrap();

    let said = String::from_utf8_lossy(&run(&w, &["status"]).stderr).into_owned();

    let name = entry.file_name().unwrap().to_str().unwrap();
    assert!(said.contains(name), "{said}");
}

#[cfg(unix)]
#[test]
fn a_setter_that_was_killed_is_ended_before_anything_is_migrated() {
    let w = two_packages();
    killed_as_the_branch_moves(&w);

    let said = succeeded(&run(&w, &["doctor", "--migrate"]));

    assert!(said.contains("was cut short and"), "{said}");
    assert!(manifest(&w).contains("recurse-submodules = false"));
}

#[cfg(unix)]
#[test]
fn what_cant_be_told_after_the_change_is_made_is_a_warning() {
    let w = two_packages();
    let hook = project(&w).join(".git/hooks/reference-transaction");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    let script = "#!/bin/sh\n[ \"$1\" = committed ] || exit 0\ngrep -q refs/heads/main || exit 0\n\
                  echo broken > \"$(git rev-parse --absolute-git-dir)/index\"\n";
    common::write_executable(&hook, script);

    let said = sets_and_leaves_something(&w);

    assert!(said.contains("the change is made"), "{said}");
}

#[test]
fn a_member_verb_commits_the_generated_files_an_integration_writes_into_a_new_directory() {
    let w = two_members();
    make_packages(&w, "[dependencies]\nlib = \"0.1\"\n");
    let manifest_path = project(&w).join("rwv.toml");
    let mut text = manifest(&w);
    text.push_str(
        "\n[integrations.cargo-workspace]\npatch = \"derived\"\npatch-surface = \"cargo-config\"\n",
    );
    std::fs::write(&manifest_path, text).unwrap();
    git_in(project(&w), &["add", "rwv.toml"]);
    git_in(
        project(&w),
        &["commit", "-qm", "patches in a config of their own"],
    );

    succeeded(&run(
        &w,
        &["member", "set-role", LIB, "fork", "--no-materialize"],
    ));

    assert!(project(&w).join(".cargo/config.toml").is_file());
    let status = git_in(
        project(&w),
        &["status", "--porcelain", "--untracked-files=all"],
    );
    assert_eq!(
        status, "",
        "the commit left a generated file behind:\n{status}"
    );
    let tracked = git_in(project(&w), &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(tracked.contains(".cargo/config.toml"), "{tracked}");
}

#[test]
fn set_recurse_submodules_commits_the_setting() {
    let w = two_members();
    let before = commits(&w);

    succeeded(&run(
        &w,
        &["member", "set-recurse-submodules", LIB, "false"],
    ));

    assert_eq!(commits(&w), before + 1);
    assert!(committed_manifest(&w).contains("recurse-submodules = false"));
    assert_eq!(git_in(project(&w), &["status", "--porcelain"]), "");
}

#[test]
fn remove_commits_the_removal_and_the_dropped_pin() {
    let w = two_members();
    let before = commits(&w);

    succeeded(&run(&w, &["member", "remove", LIB]));

    assert_eq!(commits(&w), before + 1);
    assert!(!committed_manifest(&w).contains(LIB));
    let lock = git_in(project(&w), &["show", "HEAD:rwv.lock"]);
    assert!(!lock.contains(LIB), "{lock}");
    assert!(lock.contains(APP), "{lock}");
    assert_eq!(git_in(project(&w), &["status", "--porcelain"]), "");
}

#[test]
fn a_removal_whose_commit_a_hook_refuses_writes_nothing() {
    let w = two_members();
    let hooks = git_in(project(&w), &["rev-parse", "--git-path", "hooks"]);
    let hook = project(&w).join(hooks.trim()).join("pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    common::write_executable(&hook, "#!/bin/sh\nexit 1\n");
    let texts = || {
        ["rwv.toml", "rwv.lock", "proj.code-workspace"]
            .map(|file| std::fs::read_to_string(project(&w).join(file)).ok())
    };
    let before = (commits(&w), texts());

    let out = run(&w, &["member", "remove", LIB, "--delete"]);

    assert!(!out.status.success(), "{}", common::cli::describe(&out));
    assert_eq!((commits(&w), texts()), before);
    assert_eq!(git_in(project(&w), &["status", "--porcelain"]), "");
    assert!(w.workspace.join(LIB).exists());
}

#[test]
fn a_member_verb_leaves_unrelated_project_edits_out_of_its_commit() {
    let w = two_members();
    std::fs::write(project(&w).join("README"), "edited\n").unwrap();
    git_in(project(&w), &["add", "README"]);
    git_in(project(&w), &["commit", "-qm", "readme"]);
    std::fs::write(project(&w).join("README"), "dirty\n").unwrap();

    for args in [
        &["member", "set-role", LIB, "fork"][..],
        &["member", "set-recurse-submodules", LIB, "false"][..],
        &["member", "remove", LIB][..],
    ] {
        let before = commits(&w);
        let text = succeeded(&run(&w, args));
        assert!(text.contains("README (edited)"), "{args:?}: {text}");
        assert_eq!(commits(&w), before + 1, "{args:?}");
        let committed = git_in(project(&w), &["show", "--name-only", "--format=", "HEAD"]);
        assert!(!committed.contains("README"), "{args:?}: {committed}");
        assert_eq!(
            std::fs::read_to_string(project(&w).join("README")).unwrap(),
            "dirty\n"
        );
    }
}

#[test]
fn add_of_a_registered_member_refuses_a_flag_that_disagrees_and_names_the_setter() {
    let w = two_members();
    let clone = w.workspace.join(LIB);
    let clone = clone.to_str().unwrap();
    let before = (commits(&w), manifest(&w));

    let text = refused(&run(
        &w,
        &["member", "add", "--adopt", clone, "--role", "fork"],
    ));
    assert!(text.contains("rwv member set-role"), "{text}");
    let text = refused(&run(
        &w,
        &["member", "add", "--adopt", clone, "--no-recurse-submodules"],
    ));
    assert!(text.contains("rwv member set-recurse-submodules"), "{text}");
    assert_eq!((commits(&w), manifest(&w)), before);
}

fn url_of(w: &PushWorkspace, repo: &str) -> String {
    w.manifest_bares
        .iter()
        .find(|(p, _)| p == repo)
        .map(|(_, bare)| common::file_url(bare))
        .unwrap()
}

/// `rwv.toml` rewritten as a hand edit leaves it: lib before app, app's keys
/// out of serializer order, comments throughout; committed.
fn hand_laid_out(w: &PushWorkspace) -> String {
    let text = format!(
        "# Members, kept by hand.\n[repositories]\n\n# the library first\n\
         [repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \"{lib}\" # origin\nbranch = \"main\"\n\
         role = \"owned\"\n\n[repositories.\"{APP}\"]\nrole = \"owned\"\ntype = \"git\"\n\
         url = \"{app}\"\nbranch = \"main\"\n# end\n",
        lib = url_of(w, LIB),
        app = url_of(w, APP),
    );
    std::fs::write(project(w).join("rwv.toml"), &text).unwrap();
    git_in(project(w), &["commit", "-qam", "hand: lay out rwv.toml"]);
    text
}

/// The lines the verb's commit removed from and added to `rwv.toml`.
fn changed_lines(w: &PushWorkspace) -> (Vec<String>, Vec<String>) {
    let diff = git_in(
        project(w),
        &["diff", "-U0", "HEAD~1", "HEAD", "--", "rwv.toml"],
    );
    let mut removed = Vec::new();
    let mut added = Vec::new();
    for line in diff.lines() {
        if line.starts_with("---") || line.starts_with("+++") {
            continue;
        }
        if let Some(gone) = line.strip_prefix('-') {
            removed.push(gone.to_owned());
        } else if let Some(new) = line.strip_prefix('+') {
            added.push(new.to_owned());
        }
    }
    (removed, added)
}

fn lines(of: &[&str]) -> Vec<String> {
    of.iter().map(|l| (*l).to_owned()).collect()
}

fn verb_on_hand_laid_out(args: &[&str]) -> (PushWorkspace, Vec<String>, Vec<String>) {
    let w = two_members();
    hand_laid_out(&w);
    let before = commits(&w);
    succeeded(&run(&w, args));
    assert_eq!(commits(&w), before + 1, "{args:?} commits its change");
    assert_eq!(
        committed_manifest(&w),
        manifest(&w).trim_end(),
        "{args:?}: the working file is what was committed"
    );
    let (removed, added) = changed_lines(&w);
    (w, removed, added)
}

#[test]
fn set_role_on_a_hand_laid_out_manifest_changes_only_the_role_line() {
    let (_w, removed, added) = verb_on_hand_laid_out(&["member", "set-role", APP, "fork"]);
    assert_eq!(
        (removed, added),
        (lines(&["role = \"owned\""]), lines(&["role = \"fork\""]))
    );
}

#[test]
fn set_recurse_submodules_on_a_hand_laid_out_manifest_adds_only_its_key() {
    let (_w, removed, added) =
        verb_on_hand_laid_out(&["member", "set-recurse-submodules", LIB, "false"]);
    assert_eq!(
        (removed, added),
        (lines(&[]), lines(&["recurse-submodules = false"]))
    );
}

#[test]
fn set_history_on_a_hand_laid_out_manifest_adds_only_its_key() {
    let (w, removed, added) =
        verb_on_hand_laid_out(&["branch", "set-history", "merge", "--repo", APP]);
    assert_eq!(
        (removed, added),
        (lines(&[]), lines(&["history = \"merge\""]))
    );
    assert!(
        manifest(&w).contains("branch = \"main\"\nhistory = \"merge\"\n# end\n"),
        "app's keys stand out of serializer order, so the key goes at the end of its table:\n{}",
        manifest(&w)
    );

    let (w, removed, added) = verb_on_hand_laid_out(&["branch", "set-history", "linear"]);
    assert_eq!(
        (removed, added),
        (lines(&[]), lines(&["history = \"linear\"", ""]))
    );
    assert!(
        manifest(&w)
            .starts_with("history = \"linear\"\n\n# Members, kept by hand.\n[repositories]\n"),
        "{}",
        manifest(&w)
    );
}

#[test]
fn set_branch_on_a_hand_laid_out_manifest_changes_only_the_branch_line() {
    let w = two_members();
    hand_laid_out(&w);
    let lib = w.workspace.join(LIB);
    git_in(&lib, &["switch", "-q", "-c", "dev"]);
    git_in(&lib, &["push", "-q", "origin", "dev"]);
    git_in(&lib, &["switch", "-q", "main"]);
    succeeded(&run(&w, &["member", "set-branch", LIB, "dev"]));
    assert_eq!(
        changed_lines(&w),
        (lines(&["branch = \"main\""]), lines(&["branch = \"dev\""]))
    );
}

#[test]
fn set_url_on_a_hand_laid_out_manifest_changes_only_the_url_and_keeps_its_comment() {
    let w = two_members();
    hand_laid_out(&w);
    let mirror = w._tmp.path().join("lib-mirror.git");
    let lib_bare = w
        .manifest_bares
        .iter()
        .find(|(p, _)| p == LIB)
        .unwrap()
        .1
        .clone();
    git_in(
        w._tmp.path(),
        &[
            "clone",
            "-q",
            "--bare",
            lib_bare.to_str().unwrap(),
            mirror.to_str().unwrap(),
        ],
    );
    let lib = w.workspace.join(LIB);
    git_in(
        &lib,
        &["remote", "add", "mirror", &common::file_url(&mirror)],
    );
    git_in(&lib, &["fetch", "-q", "mirror"]);
    succeeded(&run(
        &w,
        &["member", "set-url", LIB, &common::file_url(&mirror)],
    ));
    assert_eq!(
        changed_lines(&w),
        (
            vec![format!("url = \"{}\" # origin", url_of(&w, LIB))],
            vec![format!("url = \"{}\" # origin", common::file_url(&mirror))]
        )
    );
}

#[test]
fn member_add_on_a_hand_laid_out_manifest_adds_only_the_new_table_after_the_last_one() {
    let w = two_members();
    let text = hand_laid_out(&w);
    let docs = w._tmp.path().join("docs.git");
    common::init_bare_repo_with_commit(&docs);
    succeeded(&run(&w, &["member", "add", &common::file_url(&docs)]));
    let (removed, added) = changed_lines(&w);
    assert!(removed.is_empty(), "{removed:?}");
    let now = manifest(&w);
    let header = added
        .iter()
        .find(|l| l.starts_with("[repositories."))
        .unwrap_or_else(|| panic!("a table was added: {added:?}"));
    let at = now.find(header.as_str()).unwrap();
    assert!(
        now[..at] == format!("{}\n", &text[..text.find("# end\n").unwrap()]),
        "the new table follows app, the last table, and nothing before it changed:\n{now}"
    );
    assert!(now.ends_with("# end\n"), "{now}");
}

#[test]
fn member_remove_on_a_hand_laid_out_manifest_removes_only_that_table() {
    let (w, removed, added) = verb_on_hand_laid_out(&["member", "remove", APP]);
    assert!(added.is_empty(), "{added:?}");
    assert_eq!(
        removed,
        vec![
            String::new(),
            format!("[repositories.\"{APP}\"]"),
            "role = \"owned\"".to_owned(),
            "type = \"git\"".to_owned(),
            format!("url = \"{}\"", url_of(&w, APP)),
            "branch = \"main\"".to_owned(),
        ]
    );
}

#[test]
fn member_remove_of_the_last_member_works_when_members_are_root_dotted_keys() {
    let w = two_members();
    let mut text = String::new();
    for member in [APP, LIB] {
        for (key, value) in [
            ("type", "git".to_owned()),
            ("url", url_of(&w, member)),
            ("branch", "main".to_owned()),
            ("role", "owned".to_owned()),
        ] {
            text.push_str(&format!("repositories.\"{member}\".{key} = \"{value}\"\n"));
        }
    }
    std::fs::write(project(&w).join("rwv.toml"), &text).unwrap();
    git_in(
        project(&w),
        &["commit", "-qam", "hand: root-dotted members"],
    );

    succeeded(&run(&w, &["member", "remove", APP]));
    succeeded(&run(&w, &["member", "remove", LIB]));
    let now = committed_manifest(&w);
    assert!(!now.contains(APP) && !now.contains(LIB), "{now}");
    assert_eq!(manifest(&w).trim_end(), now);
}

#[test]
fn add_commits_the_member_and_its_pin_and_leaves_another_hand_edit_of_the_file_uncommitted() {
    let w = two_members();
    hand_edit_app_role(&w);
    let before = commits(&w);
    let docs = w._tmp.path().join("docs.git");
    common::init_bare_repo_with_commit(&docs);

    succeeded(&run(&w, &["member", "add", &common::file_url(&docs)]));

    assert_eq!(commits(&w), before + 1);
    let committed = committed_manifest(&w);
    assert!(committed.contains("docs"), "{committed}");
    assert!(
        !committed.contains("role = \"dependency\""),
        "the hand edit of app's role was committed:\n{committed}"
    );
    assert!(manifest(&w).contains("role = \"dependency\""));
    let lock = git_in(project(&w), &["show", "HEAD:rwv.lock"]);
    assert!(
        lock.contains("docs") && lock.contains(APP) && lock.contains(LIB),
        "{lock}"
    );
}

#[test]
fn add_on_an_emptied_manifest_refuses_and_commits_nothing() {
    let w = two_members();
    std::fs::write(project(&w).join("rwv.toml"), "").unwrap();
    let before = commits(&w);
    let docs = w._tmp.path().join("docs.git");
    common::init_bare_repo_with_commit(&docs);

    let text = refused(&run(&w, &["member", "add", &common::file_url(&docs)]));

    assert!(text.contains("holds no `repositories` table"), "{text}");
    assert_eq!(commits(&w), before);
    let committed = committed_manifest(&w);
    assert!(
        committed.contains(APP) && committed.contains(LIB),
        "{committed}"
    );
}

#[test]
fn a_fresh_project_with_no_members_takes_its_first_member() {
    let tmp = common::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let init = rwv()
        .args([
            "-C",
            &ws.to_string_lossy(),
            "init",
            "fresh",
            "--history",
            "linear",
        ])
        .output()
        .unwrap();
    succeeded(&init);
    let docs = tmp.path().join("docs.git");
    common::init_bare_repo_with_commit(&docs);

    let add = rwv()
        .args(["-C", &ws.to_string_lossy(), "member", "add"])
        .arg(common::file_url(&docs))
        .output()
        .unwrap();

    succeeded(&add);
    let project = ws.join("projects").join("fresh");
    let committed = git_in(&project, &["show", "HEAD:rwv.toml"]);
    assert!(committed.contains("[repositories"), "{committed}");
    assert!(committed.contains("docs"), "{committed}");
}

#[cfg(unix)]
mod an_entry_that_stops_every_writing_command {
    use super::*;

    fn entry_file(w: &PushWorkspace) -> PathBuf {
        let entries = std::fs::read_dir(w.workspace.join(".rwv-entries")).unwrap();
        let is_entry = |at: &PathBuf| at.extension().is_some_and(|end| end == "json");
        entries
            .map(|entry| entry.unwrap().path())
            .find(is_entry)
            .unwrap()
    }

    fn id_of(file: &std::path::Path) -> String {
        file.file_stem().unwrap().to_str().unwrap().to_owned()
    }

    fn head_readable_body_not(file: &std::path::Path) {
        let mut entry: serde_json::Value =
            serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        entry["args"] = 7.into();
        std::fs::write(file, entry.to_string()).unwrap();
    }

    fn nothing_readable(file: &std::path::Path) {
        std::fs::write(file, "{").unwrap();
    }

    /// Kill a setter, spoil what it left, and type what the next writing
    /// command prints.
    fn ended_by_the_line_it_prints(
        w: &PushWorkspace,
        spoil: impl FnOnce(&PushWorkspace),
    ) -> String {
        killed_as_the_branch_moves(w);
        let id = id_of(&entry_file(w));
        let manifest_then = manifest(w);
        let main_then = git_in(project(w), &["rev-parse", "main"]);
        spoil(w);

        let doctor = run(w, &["doctor", "--json"]);
        let found = String::from_utf8_lossy(&doctor.stdout).into_owned();
        assert!(found.contains("\"entry-unreadable\""), "{found}");

        let stopped = refused(&run(w, &["lock"]));

        let root = repoweave::path_spelling::resolve(&w.workspace).unwrap();
        let root = root.display();
        let typed = format!("rwv -C {root} doctor --end-where-it-stands {id}");
        assert!(stopped.contains(&format!("`{typed}`")), "{stopped}");
        let words: Vec<&str> = typed.split(' ').skip(1).collect();
        let ended = run(w, &words);
        let said = String::from_utf8_lossy(&ended.stderr).into_owned();
        assert_eq!(ended.status.code(), Some(3), "{said}");
        assert!(!w
            .workspace
            .join(".rwv-entries")
            .join(format!("{id}.json"))
            .exists());
        let _ = std::fs::remove_file(project(w).join(".git/index.lock"));
        git_in(project(w), &["update-ref", "refs/heads/main", &main_then]);
        std::fs::write(project(w).join("rwv.toml"), &manifest_then).unwrap();
        git_in(project(w), &["reset", "-q"]);
        let locked = run(w, &["lock"]);
        let left = String::from_utf8_lossy(&locked.stderr).into_owned();
        assert_eq!(locked.status.code(), Some(3), "{left}");
        let aside = format!(".rwv-{id}");
        assert!(left.contains(&format!("{aside}/old/rwv.toml")), "{left}");
        std::fs::remove_dir_all(project(w).join(aside)).unwrap();
        succeeded(&run(w, &["lock"]));
        said
    }

    #[test]
    fn that_cannot_be_read_but_has_a_head_ends_by_the_line_it_prints() {
        let w = two_packages();

        let said = ended_by_the_line_it_prints(&w, |w| head_readable_body_not(&entry_file(w)));

        assert!(
            said.contains("was ended with everything where it stands."),
            "{said}"
        );
        assert!(said.contains("keeps its text"), "{said}");
    }

    #[test]
    fn a_run_that_can_be_read_is_named_as_open_by_doctor() {
        let w = two_packages();
        killed_as_the_branch_moves(&w);

        let doctor = run(&w, &["doctor"]);

        let said = String::from_utf8_lossy(&doctor.stderr).into_owned();
        assert!(
            said.contains("is still writing here or was cut short"),
            "{said}"
        );
        assert!(said.contains("rwv member set-recurse-submodules"), "{said}");
    }

    #[test]
    fn whose_head_cannot_be_read_either_ends_by_the_line_it_prints() {
        let w = two_packages();

        let said = ended_by_the_line_it_prints(&w, |w| nothing_readable(&entry_file(w)));

        assert!(
            said.contains("nobody can tell what the run was at"),
            "{said}"
        );
    }
}

#[cfg(unix)]
fn wrapper_file(w: &PushWorkspace) -> Option<String> {
    std::fs::read_to_string(project(w).join(".cargo/config.toml")).ok()
}

#[cfg(unix)]
fn sets_wrapper(w: &PushWorkspace, value: &str) {
    let toml = format!("\"{value}\"");
    succeeded(&run(
        w,
        &[
            "integration",
            "set",
            "cargo-workspace",
            "rustc-wrapper",
            &toml,
        ],
    ));
}

#[cfg(unix)]
#[test]
fn a_wrapper_that_a_setting_asks_for_is_made_changed_and_taken_away_beside_the_commit() {
    let w = two_packages();

    sets_wrapper(&w, "env");

    let made = wrapper_file(&w).expect("the file is made");
    assert!(made.contains("rustc-wrapper = \"env\""), "{made}");
    assert_eq!(git_in(project(&w), &["ls-files", ".cargo"]), "");
    assert_eq!(git_in(project(&w), &["status", "--porcelain"]), "");

    sets_wrapper(&w, "nice");
    let changed = wrapper_file(&w).expect("the file stands");
    assert!(changed.contains("rustc-wrapper = \"nice\""), "{changed}");
    assert_eq!(git_in(project(&w), &["status", "--porcelain"]), "");

    let unset = [
        "integration",
        "set",
        "cargo-workspace",
        "rustc-wrapper",
        "--unset",
    ];
    succeeded(&run(&w, &unset));
    assert_eq!(wrapper_file(&w), None);

    sets_wrapper(&w, "env");
    succeeded(&run(
        &w,
        &["integration", "set-enabled", "cargo-workspace", "false"],
    ));
    assert_eq!(wrapper_file(&w), None);
}

#[cfg(unix)]
#[test]
fn a_wrapper_that_is_committed_by_hand_is_made_by_a_member_verb() {
    let sets_role = ["member", "set-role", LIB, "reference"];
    for verb in [&SETS_LIB[..], &sets_role[..]] {
        let w = two_packages();
        let text = manifest(&w) + "\n[integrations.cargo-workspace]\nrustc-wrapper = \"env\"\n";
        std::fs::write(project(&w).join("rwv.toml"), text).unwrap();
        git_in(project(&w), &["commit", "-qam", "a wrapper"]);
        assert_eq!(wrapper_file(&w), None);

        succeeded(&run(&w, verb));

        let made = wrapper_file(&w).expect("the file is made");
        assert!(made.contains("rustc-wrapper = \"env\""), "{made}");
        assert_eq!(git_in(project(&w), &["ls-files", ".cargo"]), "");
    }
}
