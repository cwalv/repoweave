//! A compile probe reads the rlibs a test binary was linked against from the
//! shared target directory, and another cargo may build into that directory
//! while the suite runs. The probe holds cargo's own build-directory lock
//! from choosing what it reads to rustc's last read, so such a build waits
//! for it rather than replacing a file between the two.

use crate::common;

use common::compile_probe::{build_dir_lock, compile_with_writer, repoweave_rlib};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::Stdio;

const LEGAL: &str = r#"
    pub fn legal() -> String {
        repoweave::rwv_version_with_build().to_owned()
    }
"#;

/// A build of the library caught between taking the lock and writing its
/// rlib: the one the probe chose is gone until the build is dropped.
struct Rebuilding {
    _lock: std::fs::File,
    rlib: PathBuf,
    aside: PathBuf,
}

impl Rebuilding {
    /// `None` where the lock is held elsewhere, as cargo finds it held.
    #[expect(
        clippy::disallowed_methods,
        reason = "a test acting as the cargo build that takes its own build-directory lock"
    )]
    fn start() -> Option<Self> {
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(build_dir_lock())
            .expect("open the build-directory lock");
        if lock.try_lock().is_err() {
            return None;
        }
        let rlib = repoweave_rlib();
        let aside = rlib.with_extension("rlib.rebuilding");
        std::fs::rename(&rlib, &aside).expect("take the rlib away");
        Some(Self {
            _lock: lock,
            rlib,
            aside,
        })
    }
}

impl Drop for Rebuilding {
    fn drop(&mut self) {
        std::fs::rename(&self.aside, &self.rlib).expect("put the rlib back");
    }
}

#[test]
fn a_build_into_the_target_directory_waits_for_a_probe_reading_it() {
    let mut started = false;
    let (compiled, stderr) = compile_with_writer(LEGAL, || {
        let rebuilding = Rebuilding::start();
        started = rebuilding.is_some();
        rebuilding
    });
    assert!(
        compiled && !started,
        "a build took the build directory while the probe was reading it \
         ({started}), and the probe compiled: {compiled}\n{stderr}"
    );
}

/// The lock the probe holds is the one cargo waits on: a cargo build into
/// the same target directory and profile, started while it is held, says it
/// is blocked on the build directory, and is stopped there, before it writes
/// anything. The build is of a crate with no dependencies, so reaching the
/// lock needs no registry.
#[test]
fn cargo_waits_on_the_lock_a_probe_holds() {
    let profile_dir = build_dir_lock()
        .parent()
        .expect("the lock lives in target/<profile>")
        .to_path_buf();
    let profile = match profile_dir.file_name().and_then(|n| n.to_str()) {
        Some("debug") => "dev".to_owned(),
        Some(other) => other.to_owned(),
        None => panic!("no profile directory in {}", profile_dir.display()),
    };
    let above = profile_dir.parent().expect("target/<profile> has a parent");
    let triples = crate::common::cleared_env::command("rustc")
        .args(["--print", "target-list"])
        .output()
        .expect("list rustc's targets");
    let triples = String::from_utf8_lossy(&triples.stdout).into_owned();
    let above_name = above.file_name().and_then(|n| n.to_str());
    let (target_dir, triple) = match above_name.filter(|name| triples.lines().any(|t| t == *name)) {
        Some(triple) => (
            above.parent().expect("target/<triple> has a parent"),
            Some(triple),
        ),
        None => (above, None),
    };
    let krate = common::tempdir().unwrap();
    std::fs::write(
        krate.path().join("Cargo.toml"),
        "[package]\nname = \"held-build\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n[workspace]\n",
    )
    .unwrap();
    std::fs::create_dir(krate.path().join("src")).unwrap();
    std::fs::write(krate.path().join("src/lib.rs"), "").unwrap();

    let held = common::compile_probe::hold_build_dir();
    let mut command = crate::common::cleared_env::command("cargo");
    command
        .args(["build", "--offline", "--lib", "--profile", &profile])
        .current_dir(krate.path())
        .env("CARGO_TARGET_DIR", target_dir);
    if let Some(triple) = triple {
        command.args(["--target", triple]);
    }
    let mut cargo = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start cargo");
    let mut said = Vec::new();
    let mut blocked = false;
    for line in BufReader::new(cargo.stderr.take().expect("piped stderr")).lines() {
        let line = line.expect("read cargo's stderr");
        if line.contains("Blocking waiting for file lock on build directory") {
            blocked = true;
            break;
        }
        said.push(line);
    }
    cargo.kill().expect("stop cargo");
    cargo.wait().expect("reap cargo");
    drop(held);
    assert!(
        blocked,
        "cargo did not wait on {}:\n{}",
        build_dir_lock().display(),
        said.join("\n")
    );
}
