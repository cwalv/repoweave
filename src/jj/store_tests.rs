use super::engine::Session;
use super::jj_vcs;
use super::present::head::RefMove;
use crate::git::shared::RwvRef;
use crate::registry::{CloneUrl, RecordedRemote};
use crate::vcs::{
    AbsentRemote, CommitId, CommitIn, Effect, LocalRefName, Publish, PublishRef, RawRefName,
    RegistrationRepair, RemoteHandle, Repaired, Replace, Store, Unclaimed, Vcs,
};
use jj_lib::config::StackedConfig;
use jj_lib::default_backend_factories::{
    default_backend_factories, default_working_copy_factories,
};
use jj_lib::settings::UserSettings;
use jj_lib::workspace::{DefaultWorkspaceLoaderFactory, WorkspaceLoaderFactory};
use pollster::FutureExt as _;
use std::path::{Path, PathBuf};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::test_env::command("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn git_fails(dir: &Path, args: &[&str]) -> bool {
    !crate::test_env::command("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status
        .success()
}

fn name(branch: &str) -> RawRefName {
    RawRefName::new(branch)
}

fn id(text: &str) -> CommitId {
    CommitId::parse(text).unwrap()
}

fn url_of(dir: &Path) -> CloneUrl {
    match RecordedRemote::read(dir.to_str().unwrap().to_owned()) {
        RecordedRemote::Url(url) => url,
        RecordedRemote::RelativePath(path) => panic!("{path} is relative"),
    }
}

fn repo_with_commit(parent: &Path, leaf: &str) -> (PathBuf, CommitId) {
    let dir = parent.join(leaf);
    jj_vcs().init_repo(&dir).unwrap();
    git(&dir, &["commit", "-q", "--allow-empty", "-m", leaf]);
    let tip = id(&git(&dir, &["rev-parse", "HEAD"]));
    (dir, tip)
}

fn store_at(dir: &Path) -> Store {
    jj_vcs().open_store(dir).unwrap()
}

fn as_jj_reads(home: &Path) -> std::sync::Arc<jj_lib::repo::ReadonlyRepo> {
    let settings = UserSettings::from_config_and_home_dir(StackedConfig::with_defaults(), None)
        .expect("jj settings");
    DefaultWorkspaceLoaderFactory
        .create(home)
        .unwrap()
        .load(
            &settings,
            &default_backend_factories(),
            &default_working_copy_factories(),
        )
        .unwrap()
        .load_at_head()
        .block_on()
        .unwrap()
}

fn bookmarks_jj_holds(home: &Path) -> (Vec<String>, Vec<String>) {
    let repo = as_jj_reads(home);
    let view = repo.view();
    let local = view
        .local_bookmarks()
        .map(|(name, _)| name.as_str().to_owned())
        .collect();
    let remote = view
        .all_remote_bookmarks()
        .filter(|(symbol, _)| symbol.remote.as_str() != "git")
        .map(|(symbol, _)| format!("{}@{}", symbol.name.as_str(), symbol.remote.as_str()))
        .collect();
    (local, remote)
}

#[test]
fn a_repo_is_made_as_git_makes_it_and_a_bare_one_opens_as_a_store() {
    let tmp = crate::tempdir().unwrap();
    let (home, _) = repo_with_commit(tmp.path(), "home");
    assert_eq!(git(&home, &["symbolic-ref", "HEAD"]), "refs/heads/main");
    assert!(store_at(&home).view().unwrap().checkouts[0].home);

    let bare = tmp.path().join("bare");
    jj_vcs().init_bare_repo(&bare).unwrap();
    assert_eq!(git(&bare, &["rev-parse", "--is-bare-repository"]), "true");
    assert!(store_at(&bare).view().unwrap().checkouts.is_empty());
}

#[test]
fn a_checkout_is_named_by_its_path_as_this_system_spells_it() {
    let tmp = crate::tempdir().unwrap();
    let (home, _) = repo_with_commit(tmp.path(), "home");
    let side = tmp.path().join("side");
    let add = ["worktree", "add", "-q", "-b", "side"];
    git(&home, &[&add[..], &[side.to_str().unwrap()]].concat());
    for opened in [&home, &side] {
        let repo = super::gix_at(opened).unwrap();
        let named = super::store::registered(&repo).unwrap();
        let named: Vec<_> = named.iter().map(|at| at.dir.as_os_str()).collect();
        assert_eq!(named, [home.as_os_str(), side.as_os_str()]);
    }
}

#[test]
fn a_commit_identity_outside_any_repo_is_what_git_finds() {
    let found = jj_vcs().has_commit_identity(CommitIn::NewRepo).unwrap();
    let git_found = crate::git::shared::running_git::GitVcs
        .has_commit_identity(CommitIn::NewRepo)
        .unwrap();
    assert_eq!(found, git_found);
}

#[test]
fn a_remote_is_added_and_repointed_as_git_does() {
    let tmp = crate::tempdir().unwrap();
    let (home, _) = repo_with_commit(tmp.path(), "home");
    let store = store_at(&home);
    let origin = RemoteHandle::new("origin");
    let first = tmp.path().join("first");
    let (handle, effect) = store
        .add_remote(&AbsentRemote::new(origin.clone(), url_of(&first)))
        .unwrap();
    assert_eq!(handle, origin);
    assert!(matches!(effect, Effect::RemoteAdded(_)));
    assert_eq!(
        git(&home, &["config", "remote.origin.fetch"]),
        "+refs/heads/*:refs/remotes/origin/*"
    );
    let added = git(&home, &["remote", "get-url", "origin"]);
    assert!(added.ends_with("/first"), "{added}");
    assert!(store
        .add_remote(&AbsentRemote::new(origin.clone(), url_of(&first)))
        .is_err());

    let facts = store
        .view()
        .unwrap()
        .remotes
        .into_iter()
        .find(|r| r.handle == origin)
        .unwrap();
    let second = tmp.path().join("second");
    store.repoint_remote(&facts, &url_of(&second)).unwrap();
    let repointed = git(&home, &["remote", "get-url", "origin"]);
    assert!(repointed.ends_with("/second"), "{repointed}");
    let absent = remote_facts_named("elsewhere");
    assert!(store.repoint_remote(&absent, &url_of(&second)).is_err());
}

fn remote_facts_named(remote: &str) -> crate::vcs::RemoteFacts {
    crate::vcs::RemoteFacts {
        handle: RemoteHandle::new(remote),
        urls: Vec::new(),
        copies: Default::default(),
        default: None,
    }
}

#[test]
fn a_push_reaches_the_remote_and_is_taken_into_jj() {
    let tmp = crate::tempdir().unwrap();
    let (home, tip) = repo_with_commit(tmp.path(), "home");
    let bare = tmp.path().join("bare");
    jj_vcs().init_bare_repo(&bare).unwrap();
    let store = store_at(&home);
    let origin = RemoteHandle::new("origin");
    store
        .add_remote(&AbsentRemote::new(origin.clone(), url_of(&bare)))
        .unwrap();
    Session::open(&home).unwrap();
    assert!(bookmarks_jj_holds(&home).1.is_empty());

    let effect = store
        .push(Publish::Tip {
            remote: origin.clone(),
            r: PublishRef::judged(&LocalRefName::of_branch(&name("main")), tip.clone().into()),
            replace: Replace::FastForwardOnly,
        })
        .unwrap();

    assert_eq!(git(&bare, &["rev-parse", "main"]), tip.as_str());
    assert_eq!(
        effect,
        Effect::Copies {
            remote: origin,
            copies: [(name("main"), Some(tip))].into(),
        }
    );
    assert_eq!(bookmarks_jj_holds(&home).1, ["main@origin"]);
}

#[test]
fn a_rename_carries_the_branch_its_settings_its_reflog_and_the_checkout_holding_it() {
    let tmp = crate::tempdir().unwrap();
    let (home, tip) = repo_with_commit(tmp.path(), "home");
    git(&home, &["branch", "side", tip.as_str()]);
    git(&home, &["branch", "taken", tip.as_str()]);
    git(&home, &["config", "branch.side.remote", "origin"]);
    git(&home, &["config", "branch.side.merge", "refs/heads/side"]);
    git(&home, &["config", "branch.side.description", "kept"]);
    let linked = tmp.path().join("linked");
    git(
        &home,
        &["worktree", "add", "-q", linked.to_str().unwrap(), "side"],
    );
    Session::open(&linked).unwrap();
    let store = store_at(&home);
    let later = id(&{
        git(&home, &["commit", "-q", "--allow-empty", "-m", "later"]);
        git(&home, &["rev-parse", "HEAD"])
    });

    assert!(store
        .rename_branch(&name("side"), &name("taken"), &tip)
        .is_err());
    assert!(store
        .rename_branch(&name("side"), &name("new"), &later)
        .is_err());
    assert_eq!(git(&linked, &["symbolic-ref", "HEAD"]), "refs/heads/side");

    let effect = store
        .rename_branch(&name("side"), &name("new"), &tip)
        .unwrap();

    assert_eq!(
        effect,
        Effect::Renamed {
            from: name("side"),
            to: name("new"),
        }
    );
    assert_eq!(git(&home, &["rev-parse", "new"]), tip.as_str());
    assert!(git_fails(&home, &["rev-parse", "--verify", "-q", "side"]));
    assert_eq!(git(&linked, &["symbolic-ref", "HEAD"]), "refs/heads/new");
    assert_eq!(git(&home, &["config", "branch.new.description"]), "kept");
    assert!(git_fails(&home, &["config", "branch.new.merge"]));
    assert!(git_fails(&home, &["config", "branch.new.remote"]));
    assert!(git_fails(&home, &["config", "branch.side.description"]));
    let reflog = git(&home, &["log", "-g", "--format=%gs", "new"]);
    assert!(reflog.contains("Created from"), "{reflog}");
    assert!(
        reflog.contains("renamed refs/heads/side to refs/heads/new"),
        "{reflog}"
    );
    let (local, _) = bookmarks_jj_holds(&home);
    assert!(local.contains(&"new".to_owned()) && !local.contains(&"side".to_owned()));
    assert!(Session::open(&linked).is_ok());
}

#[test]
fn a_renamed_branch_keeps_its_checkout_where_commits_of_it_are_new_to_jj() {
    let tmp = crate::tempdir().unwrap();
    let (home, _) = repo_with_commit(tmp.path(), "home");
    let linked = tmp.path().join("linked");
    let at = linked.to_str().unwrap();
    git(&home, &["worktree", "add", "-q", "-b", "side", at]);
    Session::open(&linked).unwrap();
    git(&linked, &["commit", "-q", "--allow-empty", "-m", "since"]);
    let tip = id(&git(&linked, &["rev-parse", "HEAD"]));

    store_at(&home)
        .rename_branch(&name("side"), &name("new"), &tip)
        .unwrap();
    Session::open(&linked).unwrap();

    assert_eq!(git(&linked, &["symbolic-ref", "HEAD"]), "refs/heads/new");
    assert_eq!(id(&git(&linked, &["rev-parse", "HEAD"])), tip);
}

#[test]
fn a_ref_the_log_or_a_wait_holds_is_no_unclaimed_one_on_either_engine() {
    let tmp = crate::tempdir().unwrap();
    let (home, tip) = repo_with_commit(tmp.path(), "home");
    crate::jj::log_ref::hold(&home, "one", std::slice::from_ref(&tip)).unwrap();
    let waits = format!("{}home", RwvRef::Waits.prefix());
    git(&home, &["update-ref", &waits, tip.as_str()]);
    for held in [RwvRef::Log, RwvRef::Waits] {
        assert!(!git(&home, &["for-each-ref", &held.prefix()]).is_empty());
    }
    let by_git = crate::git::GitVcs.open_store(&home).unwrap();
    for store in [&store_at(&home), &by_git] {
        assert_eq!(store.view().unwrap().kept.unclaimed, []);
    }
}

#[test]
fn an_unclaimed_ref_is_dropped_and_what_only_it_reached_is_kept() {
    let tmp = crate::tempdir().unwrap();
    let (home, tip) = repo_with_commit(tmp.path(), "home");
    let loose = id(&git(
        &home,
        &[
            "commit-tree",
            "-p",
            tip.as_str(),
            "-m",
            "loose",
            "HEAD^{tree}",
        ],
    ));
    git(&home, &["update-ref", "refs/rwv/stray", loose.as_str()]);
    git(&home, &["update-ref", "refs/rwv/reached", tip.as_str()]);
    let store = store_at(&home);
    let unclaimed = |spelled: &str, tip: &CommitId| Unclaimed {
        spelled: spelled.to_owned(),
        tip: Some(tip.clone()),
        earlier: false,
    };
    let backups = || git(&home, &["for-each-ref", "refs/rwv/backup"]);

    assert!(store
        .drop_unclaimed(&unclaimed("refs/heads/main", &tip))
        .is_err());
    assert!(store
        .drop_unclaimed(&Unclaimed {
            tip: None,
            ..unclaimed("refs/rwv/stray", &loose)
        })
        .is_err());

    let reached = store
        .drop_unclaimed(&unclaimed("refs/rwv/reached", &tip))
        .unwrap();
    assert_eq!(
        reached,
        Effect::Many(vec![Effect::UnclaimedDropped(
            "refs/rwv/reached".to_owned()
        )])
    );
    assert!(git_fails(
        &home,
        &["rev-parse", "--verify", "-q", "refs/rwv/reached"]
    ));
    assert_eq!(backups(), "");

    let stray = store
        .drop_unclaimed(&unclaimed("refs/rwv/stray", &loose))
        .unwrap();
    let Effect::Many(effects) = stray else {
        panic!("{stray:?}")
    };
    assert!(matches!(effects[0], Effect::Backup { kept: true, .. }));
    assert_eq!(
        effects[1],
        Effect::UnclaimedDropped("refs/rwv/stray".to_owned())
    );
    assert!(git_fails(
        &home,
        &["rev-parse", "--verify", "-q", "refs/rwv/stray"]
    ));
    assert!(backups().contains(loose.as_str()), "{}", backups());
}

#[test]
fn commits_are_taken_from_another_store() {
    let tmp = crate::tempdir().unwrap();
    let (here, _) = repo_with_commit(tmp.path(), "here");
    let (there, theirs) = repo_with_commit(tmp.path(), "there");
    let (store, from) = (store_at(&here), store_at(&there));
    assert!(git_fails(&here, &["cat-file", "-e", theirs.as_str()]));

    store
        .take_from(from.as_ref(), std::slice::from_ref(&theirs))
        .unwrap();

    git(&here, &["cat-file", "-e", theirs.as_str()]);
    store.take_from(store.as_ref(), &[theirs]).unwrap();
}

fn store_jj_links(checkout: &Path) -> PathBuf {
    let workspace = checkout.join(".jj");
    let link = std::fs::read_to_string(workspace.join("repo")).unwrap();
    crate::path_spelling::resolve(&workspace.join(link)).unwrap()
}

fn jj_store_of(home: &Path) -> PathBuf {
    crate::path_spelling::resolve(&home.join(".jj").join("repo")).unwrap()
}

#[test]
fn a_moved_checkout_and_a_moved_store_are_relinked_in_jj_too() {
    let tmp = crate::tempdir().unwrap();
    let (home, _) = repo_with_commit(tmp.path(), "home");
    let linked = tmp.path().join("linked");
    git(
        &home,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            linked.to_str().unwrap(),
        ],
    );
    Session::open(&linked).unwrap();

    let moved = tmp.path().join("deeper").join("moved");
    std::fs::create_dir(moved.parent().unwrap()).unwrap();
    std::fs::rename(&linked, &moved).unwrap();
    let repaired = store_at(&home)
        .linked()
        .unwrap()
        .repair_registrations(RegistrationRepair::RecordMoved { checkout: &moved })
        .unwrap()
        .0;
    assert_eq!(repaired, Repaired::Done);
    assert_eq!(store_jj_links(&moved), jj_store_of(&home));
    Session::open(&moved).unwrap();

    let new_home = tmp.path().join("deeper").join("new-home");
    std::fs::rename(&home, &new_home).unwrap();
    assert!(Session::open(&moved).is_err());
    let repaired = store_at(&new_home)
        .linked()
        .unwrap()
        .repair_registrations(RegistrationRepair::StoreMoved)
        .unwrap()
        .0;
    assert_eq!(repaired, Repaired::Done);
    assert_eq!(store_jj_links(&moved), jj_store_of(&new_home));
    Session::open(&moved).unwrap();
}

fn tree_bytes(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(&next).unwrap() {
            let path = entry.unwrap().path();
            match path.is_dir() {
                true => pending.push(path),
                false => found.push((path.clone(), std::fs::read(&path).unwrap())),
            }
        }
    }
    found.sort();
    found
}

#[test]
fn removing_a_copied_checkout_leaves_the_original_checkout_alone() {
    let tmp = crate::tempdir().unwrap();
    let original = tmp.path().join("original");
    std::fs::create_dir(&original).unwrap();
    let (home, _) = repo_with_commit(&original, "home");
    let linked = original.join("linked");
    git(
        &home,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            linked.to_str().unwrap(),
        ],
    );
    Session::open(&linked).unwrap();
    let copy = tmp.path().join("copy");
    let copied = crate::test_env::command("cp")
        .arg("-R")
        .arg(&original)
        .arg(&copy)
        .status()
        .unwrap();
    assert!(copied.success());
    std::fs::write(copy.join("linked").join("unsaved"), "work").unwrap();
    let before = (
        tree_bytes(&home),
        tree_bytes(&linked),
        git(&copy.join("home"), &["for-each-ref"]),
    );

    let copy_store = store_at(&copy.join("home"));
    let copy_checkout = jj_vcs().open(&copy.join("linked")).unwrap();
    let seen = copy_checkout.view().unwrap();
    let refused = copy_store
        .linked()
        .unwrap()
        .remove_checkout(copy_checkout, &seen, None)
        .unwrap_err();

    assert!(
        refused.to_string().contains("is not this store's"),
        "{refused}"
    );
    assert!(copy.join("linked").join("unsaved").exists());
    assert_eq!(
        (
            tree_bytes(&home),
            tree_bytes(&linked),
            git(&copy.join("home"), &["for-each-ref"])
        ),
        before
    );
    assert!(home.join(".git/worktrees/linked/gitdir").exists());
    Session::open(&linked).unwrap();
    assert_eq!(
        git(&home, &["worktree", "list", "--porcelain"])
            .matches("worktree ")
            .count(),
        2
    );
}

#[test]
fn a_checkout_whose_registration_names_another_directory_is_not_removed() {
    let tmp = crate::tempdir().unwrap();
    let (home, _) = repo_with_commit(tmp.path(), "home");
    let linked = tmp.path().join("linked");
    git(
        &home,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            linked.to_str().unwrap(),
        ],
    );
    Session::open(&linked).unwrap();
    std::fs::write(
        home.join(".git/worktrees/linked/gitdir"),
        tmp.path().join("elsewhere/.git").to_str().unwrap(),
    )
    .unwrap();

    let checkout = jj_vcs().open(&linked).unwrap();
    let seen = checkout.view().unwrap();
    let refused = store_at(&home)
        .linked()
        .unwrap()
        .remove_checkout(checkout, &seen, None)
        .unwrap_err();

    assert!(
        refused.to_string().contains("does not point back"),
        "{refused}"
    );
    assert!(linked.exists());
    assert!(home.join(".git/worktrees/linked").exists());
}

fn records_a_landing(primary: &Path) {
    use crate::oplog::running::{self, Goes, Verb};
    running::writes(Verb {
        primary: primary.to_path_buf(),
        workspace: primary.to_path_buf(),
        name: "land",
        goes: Goes::Fresh,
        tips: Box::new(Vec::new),
    });
}

#[test]
fn the_entry_holds_all_that_a_checkout_that_goes_held() {
    use crate::oplog::{running, Change};
    let tmp = crate::tempdir().unwrap();
    let (home, _) = repo_with_commit(tmp.path(), "home");
    for path in ["edited", "deleted", "staged"] {
        std::fs::write(home.join(path), "committed\n").unwrap();
    }
    std::fs::write(home.join(".gitignore"), "ignored\n").unwrap();
    git(&home, &["add", "."]);
    git(&home, &["commit", "-qm", "files"]);
    let linked = tmp.path().join("linked");
    let at = linked.to_str().unwrap();
    git(&home, &["worktree", "add", "-q", "-b", "side", at]);
    let write = |path: &str, text: &str| std::fs::write(linked.join(path), text).unwrap();
    write("edited", "edited\n");
    write("staged", "staged\n");
    git(&linked, &["add", "staged"]);
    write("staged", "later\n");
    write("mine", "mine\n");
    write("ignored", "ignored\n");
    std::fs::remove_file(linked.join("deleted")).unwrap();
    records_a_landing(tmp.path());

    let checkout = jj_vcs().open(&linked).unwrap();
    let seen = checkout.view().unwrap();
    let removed = store_at(&home)
        .linked()
        .unwrap()
        .remove_checkout(checkout, &seen, None)
        .unwrap();

    let entry = running::returned(None).unwrap().unwrap();
    let changes = entry.changes();
    let Change::WorkingCopy {
        checkout,
        old: Some(kept),
        new: None,
        ..
    } = &changes[0]
    else {
        panic!("{changes:?}");
    };
    assert_eq!(checkout, "linked");
    assert!(
        matches!(&changes[1], Change::Checkout { new: None, .. }),
        "an undo makes the checkout again before it fills it: {changes:?}"
    );
    let point = removed.kept.unwrap().name;
    let point = format!("{}{point}", RwvRef::Backup.prefix());
    git(&home, &["update-ref", "-d", &point]);
    let held = format!("{}{}", RwvRef::Log.prefix(), entry.head.id);
    git(&home, &["merge-base", "--is-ancestor", kept, &held]);
    let text = |of: &str| git(&home, &["show", &format!("{kept}{of}")]);
    let names = |of: &str| {
        git(
            &home,
            &["ls-tree", "-r", "--name-only", &format!("{kept}{of}")],
        )
    };
    assert_eq!(text(":edited"), "edited");
    assert_eq!(text(":staged"), "later");
    assert_eq!(text(":mine"), "mine");
    assert_eq!(text("^2:edited"), "committed");
    assert_eq!(text("^2:staged"), "staged");
    let files = names("");
    let is_file = |name: &str| files.lines().any(|line| line == name);
    assert!(!is_file("deleted") && !is_file("ignored"), "{files}");
    let index = names("^2");
    let is_staged = |name: &str| index.lines().any(|line| line == name);
    assert!(is_staged("deleted") && !is_staged("mine"), "{index}");
}

#[test]
fn a_change_the_store_cannot_hold_is_said_to_be_taken_back() {
    use crate::oplog::running;
    let tmp = crate::tempdir().unwrap();
    let (home, tip) = repo_with_commit(tmp.path(), "home");
    let mut session = Session::of_store(&home.join(".git")).unwrap();
    records_a_landing(tmp.path());
    let logs = home.join(".git").join(RwvRef::Log.namespace());
    std::fs::create_dir_all(logs.parent().unwrap()).unwrap();
    std::fs::write(&logs, "no directory of refs").unwrap();

    let made = session.move_refs(
        "rwv: make a branch",
        &[RefMove::branch(&RawRefName::new("made"), None, Some(&tip))],
        &[],
    );

    made.unwrap_err();
    assert!(git_fails(&home, &["rev-parse", "--verify", "-q", "made"]));
    std::fs::remove_file(&logs).unwrap();
    let entry = running::returned(None).unwrap().unwrap();
    let [made, back] = &entry.changes()[..] else {
        panic!("{entry:?}");
    };
    assert_eq!(*back, made.inverted());
}

#[cfg(unix)]
#[test]
fn a_checkout_is_removed_through_a_store_reached_by_another_spelling() {
    let tmp = crate::tempdir().unwrap();
    let (home, _) = repo_with_commit(tmp.path(), "home");
    let linked = tmp.path().join("linked");
    git(
        &home,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "side",
            linked.to_str().unwrap(),
        ],
    );
    Session::open(&linked).unwrap();
    let alias = tmp.path().join("alias");
    std::os::unix::fs::symlink(&home, &alias).unwrap();

    let checkout = jj_vcs().open(&linked).unwrap();
    let seen = checkout.view().unwrap();
    store_at(&alias)
        .linked()
        .unwrap()
        .remove_checkout(checkout, &seen, None)
        .unwrap();

    assert!(!linked.exists());
    assert!(!home.join(".git/worktrees/linked").exists());
}

#[test]
fn a_checkout_its_repos_hook_refuses_is_told_what_the_hook_said_and_leaves_nothing_once_dropped() {
    let tmp = crate::tempdir().unwrap();
    let (home, tip) = repo_with_commit(tmp.path(), "home");
    let at = tmp.path().join("made");
    let hook = home.join(".git/hooks/post-checkout");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    crate::write_executable(&hook, "#!/bin/sh\ncat .git\necho \"$@\"\nexit 1\n");
    let store = store_at(&home);
    let views = crate::views::Views::new();
    let vcs = jj_vcs();
    let found = crate::vcs::FoundBranch::named(home.join(".git"), "made", tip.clone().into());

    let refused = crate::vcs::create_on(
        vcs.as_ref(),
        &views,
        &found,
        &at,
        crate::vcs::CheckoutFiles::Written,
        None,
    )
    .unwrap_err();

    let link = std::fs::read_to_string(at.join(".git")).unwrap();
    let null = "0".repeat(40);
    assert_eq!(
        refused.hook_said(),
        Some(format!("{link}{null} {tip} 1\n").as_str()),
        "{refused}"
    );
    let workspaces = || {
        let names = as_jj_reads(&home).view().wc_commit_ids().clone();
        names
            .into_keys()
            .map(|name| name.as_str().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(workspaces(), ["default", "made"]);
    std::fs::remove_dir_all(&at).unwrap();
    let gone = RegistrationRepair::DropGone { checkout: &at };
    let (dropped, _) = store.linked().unwrap().repair_registrations(gone).unwrap();
    assert_eq!(dropped, Repaired::Done);
    assert_eq!(workspaces(), ["default"]);
    assert!(!home.join(".git/worktrees/made").exists());
}

/// A checkout with one commit, and its store beside it.
fn a_store_apart(under: &Path) -> (PathBuf, PathBuf) {
    let home = under.join("home");
    let apart = under.join("apart.git");
    git(
        under,
        &[
            "init",
            "-q",
            "-b",
            "main",
            "--separate-git-dir",
            apart.to_str().unwrap(),
            home.to_str().unwrap(),
        ],
    );
    git(&home, &["commit", "-q", "--allow-empty", "-m", "one"]);
    (home, apart)
}

#[test]
fn a_verb_that_only_reads_refuses_a_store_apart_that_lacks_a_commit_jj_names() {
    let tmp = crate::tempdir().unwrap();
    let (home, apart) = a_store_apart(tmp.path());
    let objects = || super::present::index::files_under(&apart, "objects");
    let kept = objects();
    git(&home, &["commit", "-q", "--allow-empty", "-m", "two"]);
    drop(Session::open(&home).unwrap());
    git(&home, &["update-ref", "refs/heads/main", "HEAD~1"]);
    for since in objects().iter().filter(|path| !kept.contains(path)) {
        std::fs::remove_file(apart.join(since)).unwrap();
    }

    crate::engine::set_access(crate::engine::Access::Reads);
    let refused = jj_vcs().open(&home).unwrap_err().to_string();

    assert!(refused.contains("does not hold"), "{refused}");
}

#[test]
fn a_store_apart_from_its_checkout_knows_the_one_it_was_opened_in() {
    let tmp = crate::tempdir().unwrap();
    let (home, _) = a_store_apart(tmp.path());
    let store = store_at(&home);

    assert_eq!(store.view().unwrap().home(), Some(home.as_path()));

    assert_eq!(super::store::home(store.as_ref()).unwrap(), home);
    let session = Session::open(&home).unwrap();
    assert!(home.join(".jj/repo").exists());
    drop(session);
    assert_eq!(
        store_at(&home).view().unwrap().holders(&name("main")),
        [home]
    );
}
