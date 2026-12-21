//! A test's home is removed when the test ends, and a temp root inside a
//! weave is refused before any test runs.

use crate::common::{self, cleared_env};
use std::path::PathBuf;

#[test]
fn a_home_is_removed_when_its_thread_ends() {
    let home = std::thread::spawn(|| {
        let home = cleared_env::fresh_home();
        assert!(home.join(".gitconfig").is_file());
        home
    })
    .join()
    .unwrap();
    assert!(!home.exists(), "{} outlived its thread", home.display());
}

#[test]
fn a_home_is_removed_when_its_thread_panics() {
    let payload = std::thread::spawn(|| {
        let home = cleared_env::fresh_home();
        std::panic::panic_any(home);
    })
    .join()
    .unwrap_err()
    .downcast::<PathBuf>()
    .unwrap();
    assert!(
        !payload.exists(),
        "{} outlived its panicked thread",
        payload.display()
    );
}

#[test]
fn the_home_a_spawned_command_gets_is_removed_when_its_thread_ends() {
    let home = std::thread::spawn(|| {
        let cmd = cleared_env::command("true");
        let home = cmd
            .get_envs()
            .find(|(name, _)| *name == "HOME")
            .and_then(|(_, value)| value)
            .map(PathBuf::from)
            .expect("the command carries a HOME");
        assert!(home.is_dir());
        home
    })
    .join()
    .unwrap();
    assert!(!home.exists(), "{} outlived its thread", home.display());
}

#[test]
fn a_temp_root_inside_a_weave_is_refused() {
    let weave = common::tempdir().unwrap();
    std::fs::create_dir_all(weave.path().join("projects")).unwrap();
    let nested = weave.path().join("tmp/deeper");
    std::fs::create_dir_all(&nested).unwrap();
    let panic = std::panic::catch_unwind(|| common::temp_root_at(&nested)).unwrap_err();
    let message = panic
        .downcast_ref::<String>()
        .cloned()
        .expect("a formatted message");
    assert!(message.contains("is inside a weave"), "{message}");
    assert!(
        message.contains(&weave.path().display().to_string()),
        "{message}"
    );
}

#[test]
fn a_temp_root_outside_any_weave_is_accepted() {
    let bare = common::tempdir().unwrap();
    assert_eq!(common::temp_root_at(bare.path()), bare.path());
}
