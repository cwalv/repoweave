//! Named places where a test can hold rwv still while it changes the world
//! around it, so a race inside one verb can be driven from outside the
//! process.
//!
//! A [`point`] compiles to nothing unless the crate is built with the
//! `test-pause` feature. Built with it, a point still does nothing unless
//! `RWV_TEST_PAUSE` is `<point>@<dir>` and names that point. The first pass
//! through the named point then writes `<dir>/paused` and waits until
//! `<dir>/release` exists; every pass after the release proceeds. The driver
//! holds a lock on `<dir>/driver` for as long as it holds the process, and a
//! process that finds that lock free, or the file gone, without a release
//! stops where it stands: its driver has ended, however it ended, and nothing
//! is left to release it. No clock ends a wait. A value of any other shape
//! stops the process rather than running unpaused.
//!
//! `RWV_TEST_PAUSE_TRACE=<file>` makes every pass through any point append
//! the point's name to `<file>`, one per line, so a test can learn which
//! points a run reaches without holding it at each.
//!
//! `RWV_TEST_PAUSE_IN=<checkout>` narrows the points a verb passes once for each
//! checkout it writes to that one; the trace says `<point>@<checkout>` for them.
//! `log-at-a-change`, passed at each change a verb records, is narrowed by the
//! number of that change in the same way.
//!
//! `RWV_TEST_GIT_TRACE=<file>` makes every git the process starts append the
//! program it starts from, the directory it runs in and its arguments,
//! tab-separated, to `<file>`, one start per line, so a test can count them
//! and say where they ran and which git ran.
//!
//! `RWV_TEST_FSYNC=0` makes every file and directory fsync rwv itself issues
//! when it publishes a file a no-op, as git's `GIT_TEST_FSYNC=0` does for its
//! suite. Any other value, or none, leaves them on.
//!
//! `RWV_TEST_EUID=<uid>` names the user id a workweave removal reads as its
//! own, so a directory the test owns reads as another user's.
//!
//! `RWV_TEST_ASK_MS=<n>` gives the remotes of the clones in a checkout `<n>`
//! milliseconds to answer, so a test need not wait for the limit.

pub(crate) fn point(name: &str) {
    #[cfg(feature = "test-pause")]
    {
        armed::trace(name);
        armed::wait_at(name);
    }
    #[cfg(not(feature = "test-pause"))]
    let _ = name;
}

/// [`point`], for a step one verb takes in several checkouts:
/// `RWV_TEST_PAUSE_IN`, where set, names the one it is held in.
#[cfg(feature = "jj-engine")]
pub(crate) fn point_in(name: &str, checkout: &std::path::Path) {
    #[cfg(feature = "test-pause")]
    {
        armed::trace(&format!("{name}@{}", checkout.display()));
        if armed::holds_in(std::env::var_os("RWV_TEST_PAUSE_IN").as_deref(), checkout) {
            armed::wait_at(name);
        }
    }
    #[cfg(not(feature = "test-pause"))]
    let _ = (name, checkout);
}

pub(crate) fn git_started(command: &std::process::Command) {
    #[cfg(feature = "test-pause")]
    if let Some(file) = std::env::var_os("RWV_TEST_GIT_TRACE") {
        let args: Vec<_> = command.get_args().map(|a| a.to_string_lossy()).collect();
        let dir = command
            .get_current_dir()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_default();
        armed::trace_to(
            std::path::Path::new(&file),
            &format!(
                "{}\t{dir}\t{}",
                command.get_program().to_string_lossy(),
                args.join(" ")
            ),
        );
    }
    #[cfg(not(feature = "test-pause"))]
    let _ = command;
}

/// Whether a test withholds the filesystem capability `capability` from the
/// publish of `path`, as if the filesystem it writes to lacked it:
/// `RWV_TEST_WITHHOLD` lists the withheld ones, comma-separated, and
/// `RWV_TEST_WITHHOLD_UNDER`, where set, narrows them to the paths that begin
/// with it, so a test can withhold a capability from one directory and leave
/// it to every other. Always false unless the crate is built with the
/// `test-pause` feature.
pub(crate) fn withheld_at(capability: &str, path: &std::path::Path) -> bool {
    #[cfg(feature = "test-pause")]
    return std::env::var("RWV_TEST_WITHHOLD")
        .is_ok_and(|listed| listed.split(',').any(|named| named == capability))
        && std::env::var_os("RWV_TEST_WITHHOLD_UNDER").is_none_or(|under| {
            path.to_string_lossy()
                .starts_with(under.to_string_lossy().as_ref())
        });
    #[cfg(not(feature = "test-pause"))]
    {
        let _ = (capability, path);
        false
    }
}

/// Whether a test keeps a build that holds the jj engine on git's:
/// `RWV_TEST_ENGINE=git`.
pub(crate) fn kept_on_git() -> bool {
    #[cfg(feature = "test-pause")]
    return std::env::var("RWV_TEST_ENGINE").is_ok_and(|engine| engine == "git");
    #[cfg(not(feature = "test-pause"))]
    false
}

/// Whether a test turned rwv's publish fsyncs off with `RWV_TEST_FSYNC=0`.
/// Always false unless the crate is built with the `test-pause` feature.
pub(crate) fn fsync_skipped() -> bool {
    #[cfg(feature = "test-pause")]
    return std::env::var("RWV_TEST_FSYNC").is_ok_and(|value| value == "0");
    #[cfg(not(feature = "test-pause"))]
    false
}

/// The user id a removal reads as this process's own: `RWV_TEST_EUID`, where a
/// test names one so that a directory it owns reads as another user's, and the
/// real effective user id otherwise. Always the real one unless the crate is
/// built with the `test-pause` feature.
#[cfg(unix)]
pub(crate) fn effective_uid() -> u32 {
    #[cfg(feature = "test-pause")]
    if let Some(named) = std::env::var("RWV_TEST_EUID")
        .ok()
        .and_then(|text| text.parse().ok())
    {
        return named;
    }
    nix::unistd::geteuid().as_raw()
}

/// `limit`, or the shorter one a test names with `RWV_TEST_ASK_MS`. Always
/// `limit` unless the crate is built with the `test-pause` feature.
pub(crate) fn asking_limit(limit: std::time::Duration) -> std::time::Duration {
    #[cfg(feature = "test-pause")]
    if let Some(named) = std::env::var("RWV_TEST_ASK_MS")
        .ok()
        .and_then(|text| text.parse().ok())
    {
        return std::time::Duration::from_millis(named);
    }
    limit
}

#[cfg(feature = "test-pause")]
mod armed {
    use std::path::Path;

    pub(super) fn trace(name: &str) {
        if let Some(file) = std::env::var_os("RWV_TEST_PAUSE_TRACE") {
            trace_to(Path::new(&file), name);
        }
    }

    pub(super) fn trace_to(file: &Path, name: &str) {
        use std::io::Write;
        let mut out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(file)
            .unwrap_or_else(|e| panic!("cannot open {}: {e:#}", file.display()));
        out.write_all(format!("{name}\n").as_bytes())
            .expect("a trace line is written");
    }

    #[cfg(any(feature = "jj-engine", test))]
    pub(super) fn holds_in(only: Option<&std::ffi::OsStr>, checkout: &Path) -> bool {
        only.is_none_or(|only| Path::new(only) == checkout)
    }

    pub(super) fn wait_at(name: &str) {
        let Some(arming) = std::env::var_os("RWV_TEST_PAUSE") else {
            return;
        };
        let Some(arming) = arming.to_str() else {
            panic!("RWV_TEST_PAUSE={arming:?} is not <point>@<dir>");
        };
        for armed in arming.split(';') {
            let Some((point, dir)) = armed.split_once('@') else {
                panic!("RWV_TEST_PAUSE={arming:?} is not <point>@<dir>[;<point>@<dir>]");
            };
            if point == name {
                wait_in(name, Path::new(dir));
            }
        }
    }

    fn wait_in(name: &str, dir: &Path) {
        let paused = dir.join("paused");
        std::fs::write(&paused, std::process::id().to_string())
            .unwrap_or_else(|e| panic!("cannot write {}: {e:#}", paused.display()));
        if let Ended::DriverGone = held_in(dir) {
            panic!(
                "paused at {name} and its driver is gone: {} is held by no one and {} never appeared",
                dir.join(DRIVER).display(),
                dir.join(RELEASE).display()
            );
        }
    }

    pub(super) const DRIVER: &str = "driver";
    const RELEASE: &str = "release";

    #[derive(Debug, PartialEq, Eq)]
    pub(super) enum Ended {
        Released,
        DriverGone,
    }

    pub(super) fn held_in(dir: &Path) -> Ended {
        let release = dir.join(RELEASE);
        let driver = dir.join(DRIVER);
        loop {
            if release.exists() {
                return Ended::Released;
            }
            if driver_gone(&driver) {
                return match release.exists() {
                    true => Ended::Released,
                    false => Ended::DriverGone,
                };
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn driver_gone(driver: &Path) -> bool {
        let file = match std::fs::File::open(driver) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
            Err(e) => panic!("cannot open {}: {e:#}", driver.display()),
        };
        match crate::liveness::LockedFile::new(file).try_shared() {
            Ok(()) => true,
            Err(std::fs::TryLockError::WouldBlock) => false,
            Err(std::fs::TryLockError::Error(e)) => {
                panic!("cannot read the lock on {}: {e:#}", driver.display())
            }
        }
    }
}

#[cfg(all(test, feature = "test-pause"))]
mod tests {
    use super::armed::{held_in, Ended, DRIVER};

    #[test]
    fn a_checkout_is_the_one_named_however_its_separators_are_spelled() {
        let (named, checkout) = match cfg!(windows) {
            true => (r"C:\ws\github/o/app", r"C:\ws\github\o\app"),
            false => ("/ws//github/o/app/", "/ws/github/o/app"),
        };
        let holds = |only: Option<&str>| {
            super::armed::holds_in(only.map(std::ffi::OsStr::new), checkout.as_ref())
        };
        assert!(holds(Some(named)));
        assert!(holds(None));
        assert!(!holds(Some("/ws/github/o/other")));
    }

    #[test]
    fn a_traced_pass_through_a_point_appends_its_name() {
        let dir = crate::tempdir().unwrap();
        let file = dir.path().join("trace");
        for name in ["first-point", "second-point", "first-point"] {
            super::armed::trace_to(&file, name);
        }
        let traced = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            traced.lines().collect::<Vec<_>>(),
            ["first-point", "second-point", "first-point"]
        );
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "a test acting as the process that holds the lock another rwv meets"
    )]
    fn driven(dir: &std::path::Path) -> std::fs::File {
        let driver = std::fs::File::create(dir.join(DRIVER)).unwrap();
        driver.lock().unwrap();
        driver
    }

    #[test]
    fn a_held_point_goes_on_once_its_driver_releases_it() {
        let dir = crate::tempdir().unwrap();
        let driver = driven(dir.path());
        let held = std::thread::spawn({
            let dir = dir.path().to_path_buf();
            move || held_in(&dir)
        });
        std::fs::write(dir.path().join("release"), b"").unwrap();
        assert_eq!(held.join().unwrap(), Ended::Released);
        drop(driver);
    }

    #[test]
    fn a_held_point_whose_driver_lets_go_without_a_release_finds_its_driver_gone() {
        let dir = crate::tempdir().unwrap();
        let driver = driven(dir.path());
        let held = std::thread::spawn({
            let dir = dir.path().to_path_buf();
            move || held_in(&dir)
        });
        drop(driver);
        assert_eq!(held.join().unwrap(), Ended::DriverGone);
    }

    #[test]
    fn a_held_point_with_no_driver_file_finds_its_driver_gone() {
        let dir = crate::tempdir().unwrap();
        assert_eq!(held_in(dir.path()), Ended::DriverGone);
    }
}
