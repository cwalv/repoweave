use super::engine::Session;
use super::jj_vcs;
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

fn bookmarks_jj_holds(home: &Path) -> (Vec<String>, Vec<String>) {
    let settings = UserSettings::from_config_and_home_dir(StackedConfig::with_defaults(), None)
        .expect("jj settings");
    let repo = DefaultWorkspaceLoaderFactory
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
        .unwrap();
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
fn a_commit_identity_outside_any_repo_is_what_git_finds() {
    let found = jj_vcs().has_commit_identity(CommitIn::NewRepo).unwrap();
    let git_found = crate::git::shared::GitVcs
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
    let reflog = git(&home, &["reflog", "show", "new"]);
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

    store.take_from(from.as_ref(), &[theirs.clone()]).unwrap();

    git(&here, &["cat-file", "-e", theirs.as_str()]);
    store.take_from(store.as_ref(), &[theirs]).unwrap();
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
    assert!(Session::open(&moved).is_err());
    let repaired = store_at(&home)
        .linked()
        .unwrap()
        .repair_registrations(RegistrationRepair::RecordMoved { checkout: &moved })
        .unwrap()
        .0;
    assert_eq!(repaired, Repaired::Done);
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
    Session::open(&moved).unwrap();
}
