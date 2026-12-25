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

#[cfg(windows)]
#[test]
fn a_home_another_program_has_a_file_of_open_is_removed_once_it_is_let_go() {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FILE_SHARE_READ: u32 = 1;
    let (home, holder) = std::thread::spawn(|| {
        let home = cleared_env::fresh_home();
        let mut opened = std::fs::OpenOptions::new();
        let held = opened.read(true).share_mode(FILE_SHARE_READ);
        let held = held.open(home.join(".gitconfig")).unwrap();
        let (holds, held_now) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            holds.send(()).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(held);
        });
        held_now.recv().unwrap();
        (home, holder)
    })
    .join()
    .unwrap();
    holder.join().unwrap();
    assert!(!home.exists(), "{} outlived its thread", home.display());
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
fn a_home_whose_thread_is_still_alive_is_removed_as_the_process_exits() {
    const CHILD: &str = "RWV_TEST_PARK_A_HOME";
    const SAYS: &str = "parked home: ";
    if std::env::var_os(CHILD).is_some() {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            send.send(cleared_env::fresh_home()).unwrap();
            loop {
                std::thread::park();
            }
        });
        println!("\n{SAYS}{}", receive.recv().unwrap().display());
        return;
    }
    let this =
        common::test_name(a_home_whose_thread_is_still_alive_is_removed_as_the_process_exits);
    let not_inherited = common::tempdir().unwrap();
    let out = cleared_env::command(std::env::current_exe().unwrap())
        .args(this.selector())
        .arg("--nocapture")
        .env("HOME", not_inherited.path())
        .env(CHILD, "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let home = stdout
        .lines()
        .find_map(|line| line.strip_prefix(SAYS))
        .unwrap_or_else(|| panic!("the child named no home: {out:?}"));
    assert!(out.status.success(), "{out:?}");
    assert!(
        !std::path::Path::new(home).exists(),
        "{home} outlived the process that made it"
    );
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
    assert!(common::names_path(&message, weave.path()), "{message}");
}

#[test]
fn a_temp_root_outside_any_weave_is_accepted() {
    let bare = common::tempdir().unwrap();
    assert_eq!(common::temp_root_at(bare.path()), bare.path());
}
