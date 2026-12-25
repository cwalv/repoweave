//! `scripts/windows-wine.sh` starts a persistent wineserver on each prefix it
//! runs tests in. A wineserver daemonizes out of the run's process group, so
//! these pin what the script does about one: it stops its servers however its
//! run ends short of SIGKILL, it stops a server an ended run left before
//! starting its own, it refuses naming the command when one will not stop, and
//! it refuses a second run on the cache while the first holds it, leaving the
//! first's servers alone.
//!
//! The script runs for real against a cache it finds already provisioned, with
//! stubs on `PATH` for the tools that would build or download. The stub
//! `wineserver` is a detached process per prefix, recorded in the prefix, so it
//! outlives its run's process group as the real one does.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use nix::sys::signal::{self, Signal};
use nix::unistd::Pid;

use crate::common;

const JOBS: usize = 2;

/// Stops a test that hangs, and asserts nothing: how long a run takes to end
/// depends on the host, and what the tests hold is that it ends and leaves
/// nothing running. Far above any run's time, so a loaded host never reaches it.
const HUNG_AFTER: Duration = Duration::from_secs(600);

/// Whether the process `pid` runs: one that has ended and not yet been
/// reaped by whatever adopted it is gone, though `kill -0` still finds it.
fn running(pid: u32) -> bool {
    let table = crate::common::cleared_env::command("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&table.stdout);
    !stat.trim().is_empty() && !stat.trim().starts_with('Z')
}

const STUB_WINESERVER: &str = r#"#!/bin/sh
state="$WINEPREFIX/.stub-server"
alive() {
    [ -f "$state" ] || return 1
    pid="$(cat "$state")"
    kill -0 "$pid" 2>/dev/null || return 1
    case "$(ps -o stat= -p "$pid" 2>/dev/null)" in Z*|'') return 1 ;; esac
}
printf '%s %s\n' "$WINEPREFIX" "$*" >> "$WW_LOG"
case "$1" in
    -p)
        alive && exit 2
        rm -f "$state"
        perl -MPOSIX -e 'POSIX::setsid(); open(my $f, ">", "$ARGV[0].new") or die; print $f "$$\n"; close $f; rename("$ARGV[0].new", $ARGV[0]) or die; exec "sleep", "600"' "$state" </dev/null >/dev/null 2>&1 &
        while [ ! -f "$state" ]; do sleep 0.02; done
        ;;
    -k)
        alive || { rm -f "$state"; exit 1; }
        [ -n "${WW_STUCK:-}" ] && exit 0
        kill "$(cat "$state")"
        while alive; do sleep 0.02; done
        rm -f "$state"
        ;;
esac
exit 0
"#;

const STUB_WINE: &str = r#"#!/bin/sh
if [ -n "${WW_HOLD:-}" ]; then
    exec perl -e 'open(my $f, ">", "$ARGV[0].started") or die; close $f; select(undef, undef, undef, 0.05) while -e $ARGV[0]; print "test result: ok. 0 passed; 0 failed\n"' "$WW_HOLD"
fi
printf 'test result: ok. 0 passed; 0 failed\n'
"#;

const STUB_CARGO: &str = r#"#!/bin/sh
if [ "$1" = metadata ]; then
    printf '{"target_directory":"%s"}\n' "$WW_TARGET"
    exit 0
fi
printf '{"reason":"compiler-artifact","executable":"%s/fake-0.exe","profile":{"test":true},"target":{"name":"fake","kind":["test"],"src_path":"%s/src/fake.rs"}}\n' "$WW_TARGET" "$WW_TARGET"
"#;

struct Fixture {
    _root: tempfile::TempDir,
    package: PathBuf,
    target: PathBuf,
    bin: PathBuf,
    log: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = common::tempdir().expect("tempdir");
        let package = root.path().join("package");
        let target = root.path().join("target");
        let bin = root.path().join("bin");
        let store = root.path().join("store");
        let cache = target.join("windows-wine");
        for dir in [
            package.clone(),
            bin.clone(),
            store.join("bin"),
            target.join("src"),
            cache.join("mingit/cmd"),
            cache.join("mingit/etc"),
            cache.join("binutils"),
            cache.join("rustup/toolchains/1.0.0-x86_64-pc-windows-gnu/bin"),
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        for slot in 0..JOBS {
            std::fs::create_dir_all(cache.join(format!("prefix-{slot}/drive_c"))).unwrap();
        }
        for file in [
            "mingit/cmd/git.exe",
            "mingit/etc/fstab.dist",
            "binutils/dlltool.exe",
            "rustup/toolchains/1.0.0-x86_64-pc-windows-gnu/bin/cargo.exe",
        ] {
            std::fs::write(cache.join(file), "").unwrap();
        }
        std::fs::write(
            package.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"1.0.0\"\n",
        )
        .unwrap();
        common::write_executable(&bin.join("cargo"), STUB_CARGO);
        common::write_executable(
            &bin.join("rustup"),
            "#!/bin/sh\n[ \"$*\" = \"target list --installed\" ] && echo x86_64-pc-windows-gnu\nexit 0\n",
        );
        common::write_executable(
            &bin.join("nix"),
            format!("#!/bin/sh\necho '{}'\n", store.display()),
        );
        for tool in ["curl", "unzip", "zstd"] {
            common::write_executable(&bin.join(tool), "#!/bin/sh\nexit 127\n");
        }
        common::write_executable(&store.join("bin/wineserver"), STUB_WINESERVER);
        common::write_executable(&store.join("bin/wine"), STUB_WINE);
        common::write_executable(&store.join("bin/wineboot"), "#!/bin/sh\nexit 127\n");
        let log = root.path().join("wineserver.log");
        Fixture {
            _root: root,
            package,
            target,
            bin,
            log,
        }
    }

    fn prefix(&self, slot: usize) -> PathBuf {
        self.target.join(format!("windows-wine/prefix-{slot}"))
    }

    fn server(&self, slot: usize) -> Option<u32> {
        let pid: u32 = std::fs::read_to_string(self.prefix(slot).join(".stub-server"))
            .ok()?
            .trim()
            .parse()
            .ok()?;
        running(pid).then_some(pid)
    }

    fn live_servers(&self) -> Vec<usize> {
        (0..JOBS)
            .filter(|slot| self.server(*slot).is_some())
            .collect()
    }

    fn leave_a_server_on(&self, slot: usize) {
        let out = self.wineserver(slot, "-p");
        assert!(out.status.success(), "{out:?}");
        assert!(self.server(slot).is_some());
    }

    fn wineserver(&self, slot: usize, flag: &str) -> Output {
        crate::common::cleared_env::command(
            self.target.parent().unwrap().join("store/bin/wineserver"),
        )
        .arg(flag)
        .env("WINEPREFIX", self.prefix(slot))
        .env("WW_LOG", &self.log)
        .output()
        .unwrap()
    }

    fn command(&self, env: &[(&str, &str)]) -> Command {
        let path = format!(
            "{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut cmd =
            crate::common::cleared_env::command(repo_root().join("scripts/windows-wine.sh"));
        cmd.arg("--lib")
            .current_dir(&self.package)
            .env("PATH", path)
            .env("WINE_JOBS", JOBS.to_string())
            .env("WW_TARGET", &self.target)
            .env("WW_LOG", &self.log)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd
    }

    fn run(&self, env: &[(&str, &str)]) -> Output {
        self.command(env).output().unwrap()
    }

    fn start_held(&self, hold: &Path) -> HeldRun {
        use std::os::unix::process::CommandExt;
        let stdout = hold.with_extension("stdout");
        let stderr = hold.with_extension("stderr");
        let mut command = self.command(&[("WW_HOLD", hold.to_str().unwrap())]);
        // A job started in the background, or under nohup, hands its children
        // SIGINT ignored, and a shell cannot trap a signal it inherited
        // ignored, so the run would never see the SIGINT these tests send it.
        // SAFETY: signal is async-signal-safe, and nothing else runs between
        // fork and exec.
        unsafe {
            command.pre_exec(|| {
                for signal in [Signal::SIGINT, Signal::SIGTERM] {
                    signal::signal(signal, signal::SigHandler::SigDfl)?;
                }
                Ok(())
            });
        }
        let child = command
            .stdout(std::fs::File::create(&stdout).unwrap())
            .stderr(std::fs::File::create(&stderr).unwrap())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut run = HeldRun {
            child,
            stdout,
            stderr,
        };
        let started = hold.with_extension("started");
        crate::common::waiting::wait_until_ready(
            &mut run.child,
            HUNG_AFTER,
            "the run reached its stub wine",
            || started.exists(),
            |_| {
                format!(
                    "{}{}",
                    std::fs::read_to_string(&run.stdout).unwrap_or_default(),
                    std::fs::read_to_string(&run.stderr).unwrap_or_default()
                )
            },
        );
        run
    }
}

/// A run started in a process group of its own, writing to files rather than
/// pipes, so that waiting on it is bounded even when a process of the run
/// outlives the run itself.
struct HeldRun {
    child: Child,
    stdout: PathBuf,
    stderr: PathBuf,
}

impl HeldRun {
    fn id(&self) -> u32 {
        self.child.id()
    }

    fn group(&self) -> Pid {
        Pid::from_raw(i32::try_from(self.child.id()).unwrap())
    }

    /// Waits for the run and for every process of its group to end, failing
    /// in seconds rather than hanging when one does not.
    fn ended(mut self) -> Output {
        let deadline = Instant::now() + HUNG_AFTER;
        let status = loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = signal::killpg(self.group(), Signal::SIGKILL);
                let _ = self.child.wait();
                panic!("the run did not end: {}", self.read(&self.stderr));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        while self.live_in_group() {
            if Instant::now() >= deadline {
                let _ = signal::killpg(self.group(), Signal::SIGKILL);
                panic!(
                    "a process of the run outlived it ({status}): {}",
                    self.read(&self.stderr)
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Output {
            status,
            stdout: std::fs::read(&self.stdout).unwrap_or_default(),
            stderr: std::fs::read(&self.stderr).unwrap_or_default(),
        }
    }

    fn live_in_group(&self) -> bool {
        let table = crate::common::cleared_env::command("ps")
            .args(["-axo", "pgid=,stat="])
            .output()
            .unwrap();
        String::from_utf8_lossy(&table.stdout).lines().any(|line| {
            let mut fields = line.split_whitespace();
            fields.next() == Some(&self.child.id().to_string())
                && fields.next().is_some_and(|stat| !stat.starts_with('Z'))
        })
    }

    fn read(&self, path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for slot in 0..JOBS {
            if let Some(pid) = self.server(slot) {
                let _ = signal::kill(Pid::from_raw(i32::try_from(pid).unwrap()), Signal::SIGTERM);
            }
        }
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn stderr_of(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn signal_group(run: &HeldRun, signal: Signal) {
    signal::killpg(run.group(), signal).unwrap();
}

fn hold_in(fixture: &Fixture) -> PathBuf {
    let hold = fixture.target.join("hold");
    std::fs::write(&hold, "").unwrap();
    hold
}

#[test]
fn a_run_that_ends_stops_every_wineserver_it_started() {
    let fixture = Fixture::new();
    let out = fixture.run(&[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert_eq!(fixture.live_servers(), Vec::<usize>::new());
}

#[test]
fn a_run_stopped_by_its_process_group_leaves_no_wineserver() {
    for signal in [Signal::SIGTERM, Signal::SIGINT] {
        let fixture = Fixture::new();
        let hold = hold_in(&fixture);
        let run = fixture.start_held(&hold);
        assert_eq!(fixture.live_servers(), vec![0, 1]);
        signal_group(&run, signal);
        let out = run.ended();
        assert!(!out.status.success(), "{signal:?}: {}", stderr_of(&out));
        assert_eq!(
            fixture.live_servers(),
            Vec::<usize>::new(),
            "{signal:?} left a wineserver: {}",
            stderr_of(&out)
        );
    }
}

#[test]
fn a_wineserver_an_ended_run_left_is_stopped_before_the_run_starts_its_own() {
    let fixture = Fixture::new();
    fixture.leave_a_server_on(1);
    let out = fixture.run(&[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert!(
        common::says(
            &stderr_of(&out),
            &format!(
                "windows-wine: stopped the wineserver an ended run left on {}",
                fixture.prefix(1).display()
            )
        ),
        "{}",
        stderr_of(&out)
    );
    assert_eq!(fixture.live_servers(), Vec::<usize>::new());
}

#[test]
fn a_run_killed_outright_leaves_servers_the_next_run_stops() {
    let fixture = Fixture::new();
    let hold = hold_in(&fixture);
    let run = fixture.start_held(&hold);
    signal_group(&run, Signal::SIGKILL);
    run.ended();
    std::fs::remove_file(&hold).unwrap();
    assert_eq!(fixture.live_servers(), vec![0, 1]);
    let out = fixture.run(&[]);
    assert!(out.status.success(), "{}", stderr_of(&out));
    for slot in 0..JOBS {
        assert!(
            common::says(
                &stderr_of(&out),
                &format!(
                    "stopped the wineserver an ended run left on {}",
                    fixture.prefix(slot).display()
                )
            ),
            "{}",
            stderr_of(&out)
        );
    }
    assert_eq!(fixture.live_servers(), Vec::<usize>::new());
}

#[test]
fn a_wineserver_that_will_not_stop_is_refused_naming_the_command_that_stops_it() {
    let fixture = Fixture::new();
    fixture.leave_a_server_on(0);
    let out = fixture.run(&[("WW_STUCK", "1")]);
    assert_eq!(out.status.code(), Some(1), "{}", stderr_of(&out));
    let prefix = fixture.prefix(0);
    assert!(
        common::says(&stderr_of(&out), &format!(
            "windows-wine: wineserver -p failed on {p}; stop the server there with WINEPREFIX={p} wineserver -k",
            p = prefix.display()
        )),
        "{}",
        stderr_of(&out)
    );
}

#[test]
fn a_second_run_on_the_cache_is_refused_and_leaves_the_first_runs_servers() {
    let fixture = Fixture::new();
    let hold = hold_in(&fixture);
    let first = fixture.start_held(&hold);
    let servers: Vec<_> = (0..JOBS).map(|slot| fixture.server(slot)).collect();

    let second = fixture.run(&[]);

    assert_eq!(second.status.code(), Some(1), "{}", stderr_of(&second));
    assert!(
        common::says(
            &stderr_of(&second),
            &format!(
                "windows-wine: another run holds {} (pid {},",
                fixture.target.join("windows-wine").display(),
                first.id()
            )
        ),
        "{}",
        stderr_of(&second)
    );
    assert_eq!(
        (0..JOBS)
            .map(|slot| fixture.server(slot))
            .collect::<Vec<_>>(),
        servers
    );
    std::fs::remove_file(&hold).unwrap();
    let out = first.ended();
    assert!(out.status.success(), "{}", stderr_of(&out));
    assert_eq!(fixture.live_servers(), Vec::<usize>::new());
}
