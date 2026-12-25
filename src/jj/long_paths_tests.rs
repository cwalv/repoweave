use super::engine::Session;
use super::jj_vcs;
use jj_lib::config::StackedConfig;
use jj_lib::default_backend_factories::{
    default_backend_factories, default_working_copy_factories,
};
use jj_lib::ref_name::WorkspaceName;
use jj_lib::settings::UserSettings;
use jj_lib::workspace::{DefaultWorkspaceLoaderFactory, Workspace, WorkspaceLoaderFactory as _};
use pollster::FutureExt as _;
use std::path::{Path, PathBuf};

fn git(dir: &Path, args: &[&str]) {
    let out = crate::test_env::command("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
}

fn settings() -> UserSettings {
    UserSettings::from_config_and_home_dir(StackedConfig::with_defaults(), None).unwrap()
}

fn repo_at(dir: &Path) {
    jj_vcs().init_repo(dir).unwrap();
    git(dir, &["commit", "-q", "--allow-empty", "-m", "one"]);
}

/// A directory to be made under `root`, its path `length` characters long.
fn of_length(root: &Path, length: usize) -> PathBuf {
    let root = crate::path_spelling::resolve(root).unwrap();
    let left = length - root.to_str().unwrap().len() - 1;
    let dir = root.join("d".repeat(left - 2)).join("c");
    std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
    assert_eq!(dir.to_str().unwrap().len(), length);
    dir
}

fn a_plain_jj_opens(dir: &Path) {
    DefaultWorkspaceLoaderFactory
        .create(dir)
        .unwrap()
        .load(
            &settings(),
            &default_backend_factories(),
            &default_working_copy_factories(),
        )
        .unwrap()
        .load_at_head()
        .block_on()
        .unwrap();
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path());
    entries
        .flat_map(|at| match at.is_dir() {
            true => files_under(&at),
            false => vec![at],
        })
        .collect()
}

fn assert_no_verbatim_path_in(dir: &Path) {
    for file in files_under(dir) {
        let holds = std::fs::read(&file).unwrap();
        let found = holds.windows(4).any(|part| part == br"\\?\");
        assert!(!found, "a verbatim path in {}", file.display());
    }
}

#[test]
fn a_store_is_made_and_written_to_in_a_checkout_with_a_long_path() {
    let tmp = crate::tempdir().unwrap();
    let home = of_length(tmp.path(), 180);
    let side = of_length(tmp.path(), 170);
    repo_at(&home);
    let at = side.to_str().unwrap();
    git(&home, &["worktree", "add", "-q", "-b", "side", at]);

    for dir in [&home, &side] {
        std::fs::write(dir.join("f"), "edited\n").unwrap();
        Session::open(dir).unwrap();
        Session::open(dir).unwrap();
        a_plain_jj_opens(dir);
    }

    assert_no_verbatim_path_in(&home.join(".jj"));
    assert_no_verbatim_path_in(&side.join(".jj"));
    assert_no_verbatim_path_in(&home.join(".git"));
}

#[test]
fn a_store_is_made_as_jj_makes_it_and_either_opens_the_others() {
    let tmp = crate::tempdir().unwrap();
    let (ours, jjs) = (tmp.path().join("ours"), tmp.path().join("jjs"));
    repo_at(&ours);
    repo_at(&jjs);

    Session::open(&ours).unwrap();
    Workspace::init_external_git(&settings(), &jjs, WorkspaceName::DEFAULT, &jjs.join(".git"))
        .block_on()
        .unwrap();

    for kept in [
        "store/git_target",
        "store/type",
        "workspace_store/index",
        "workspace_store/type",
        "op_store/type",
        "op_heads/type",
        "index/type",
        "submodule_store/type",
    ] {
        let read = |dir: &Path| std::fs::read(dir.join(".jj/repo").join(kept)).unwrap();
        assert_eq!(read(&ours), read(&jjs), "{kept}");
    }
    a_plain_jj_opens(&ours);
    Session::open(&jjs).unwrap();
}
