use super::engine::Session;
use super::jj_vcs;
use super::long_paths::is_beyond_git;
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
    assert_eq!(dir.as_os_str().len(), length);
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

#[test]
fn a_path_is_beyond_git_by_its_file_or_by_a_directory_git_would_make() {
    let tmp = crate::tempdir().unwrap();
    let top = crate::path_spelling::resolve(tmp.path()).unwrap();
    let below = top.to_str().unwrap().encode_utf16().count() + 1;
    let up_to = |whole: usize, unit: &str| unit.repeat(whole - below);

    assert!(!is_beyond_git(&top, &up_to(259, "f")));
    assert!(is_beyond_git(&top, &up_to(260, "f")));
    assert!(!is_beyond_git(&top, &up_to(259, "\u{e9}")));
    assert!(!is_beyond_git(&top, &format!("{}/f", up_to(247, "d"))));
    let dir = up_to(248, "d");
    assert!(is_beyond_git(&top, &format!("{dir}/f")));
    std::fs::create_dir(top.join(&dir)).unwrap();
    assert!(!is_beyond_git(&top, &format!("{dir}/f")));
}

#[cfg(windows)]
#[test]
fn a_write_git_could_not_read_is_refused_by_gits_setting_and_sparse_set() {
    let tmp = crate::tempdir().unwrap();
    let repo = tmp.path().join("r");
    repo_at(&repo);
    let long = |dir: &str| format!("{dir}/{}", "f".repeat(240));
    let paths = ["short".to_owned(), long("in"), long("out"), long("out2")];
    let refused = |paths: &[String]| {
        let done = super::long_paths::refuse_beyond_git(&repo, &repo, paths.iter());
        done.err().map(|e| e.to_string())
    };

    let said = refused(&paths).expect("unset is off");
    assert!(said.contains(&format!("{} and 2 more", paths[1])), "{said}");
    assert_eq!(refused(&paths[..1]), None);

    git(
        &repo,
        &["sparse-checkout", "set", "--no-cone", "/*", "!/out*/"],
    );
    let said = refused(&paths).expect("one is in the sparse set");
    assert!(said.contains(&paths[1]) && !said.contains("more"), "{said}");
    assert_eq!(refused(&paths[2..]), None);

    git(&repo, &["config", "core.longpaths", "true"]);
    assert_eq!(refused(&paths), None);
}

/// `jj new <to>`, run by a person in `dir`.
#[cfg(windows)]
fn users_jj_new(dir: &Path, to: &str) {
    use jj_lib::repo::Repo as _;
    let backends = default_backend_factories();
    let copies = default_working_copy_factories();
    let loader = DefaultWorkspaceLoaderFactory.create(dir).unwrap();
    let mut ws = loader.load(&settings(), &backends, &copies).unwrap();
    let repo = ws.load_at_head().block_on().unwrap();
    let to = jj_lib::backend::CommitId::try_from_hex(to).unwrap();
    let to = repo.store().get_commit(&to).unwrap();
    let mut tx = repo.start_transaction();
    let name = ws.workspace_name().to_owned();
    let made = tx.repo_mut().check_out(name.clone(), &to);
    let made = made.block_on().unwrap();
    jj_lib::git::reset_head(tx.repo_mut(), &name, dir, (None, &made))
        .block_on()
        .unwrap();
    tx.repo_mut().rebase_descendants().block_on().unwrap();
    let repo = tx.commit("new empty commit").block_on().unwrap();
    ws.check_out(repo.op_id().clone(), None, &made)
        .block_on()
        .unwrap();
}

#[cfg(windows)]
#[test]
fn a_long_file_a_users_jj_wrote_as_git_cannot_read_it_is_converted_where_it_stands() {
    let tmp = crate::tempdir().unwrap();
    let dir = crate::path_spelling::resolve(tmp.path()).unwrap().join("r");
    repo_at(&dir);
    let long = dir.join("f".repeat(240));
    git(&dir, &["config", "core.longpaths", "true"]);
    git(&dir, &["switch", "-q", "-c", "long"]);
    let wide: Vec<u8> = b"long\n".iter().flat_map(|byte| [*byte, 0]).collect();
    let encoded = "f* -text working-tree-encoding=UTF-16LE\n";
    std::fs::write(dir.join(".gitattributes"), encoded).unwrap();
    std::fs::write(&long, &wide).unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "long"]);
    let to = super::gix_at(&dir).unwrap().head_id().unwrap().to_string();
    git(&dir, &["switch", "-q", "-"]);
    Session::open(&dir).unwrap();
    git(&dir, &["config", "core.longpaths", "false"]);

    users_jj_new(&dir, &to);
    assert_eq!(std::fs::read(&long).unwrap(), b"long\n");
    Session::open(&dir).unwrap();

    assert_eq!(std::fs::read(&long).unwrap(), wide);
}
