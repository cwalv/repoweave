use super::GitVcs;
use crate::liveness::{self, Hold};
use crate::path_spelling::printed_path;
use crate::vcs::VcsError;
use std::path::{Path, PathBuf};

pub(super) const PREFIX: &str = "rwv-scratch-";

/// The scratch files of one call in a checkout's git dir, each named for the
/// process beside an owner file the process holds locked while it runs. The
/// lock ends with the process, so what a killed call left is removed by the
/// next call to start. Where the filesystem has no locks a call is never
/// refused for want of one; a dead holder is then recognized by its pid on
/// this host only.
pub(super) struct Scratch {
    dir: PathBuf,
    stem: String,
    _owner: liveness::LockedFile,
}

impl Scratch {
    pub(super) fn take(repo: &Path) -> Result<Self, VcsError> {
        let owner = printed_path(GitVcs::run_trimmed(
            ["rev-parse", "--path-format=absolute", "--git-path", PREFIX],
            repo,
        )?);
        Self::take_in(owner.parent().unwrap_or(Path::new("")))
    }

    /// [`take`](Self::take) where the git dir itself is known.
    pub(super) fn take_in(git_dir: &Path) -> Result<Self, VcsError> {
        static TAKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = TAKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let stem = format!("{PREFIX}{}-{n}", std::process::id());
        let (dir, owner) = (git_dir.to_path_buf(), git_dir.join(&stem));
        let io = |e: std::io::Error| VcsError::io(format!("failed to hold {}", owner.display()), e);
        let abandoned: Vec<String> = std::fs::read_dir(&dir)
            .map_err(io)?
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| *name != stem && is_owner_name(name))
            .collect();
        for name in abandoned {
            liveness::with_abandoned(&dir.join(&name), || remove_scratch_files(&dir, &name));
        }
        let file = hold_owner(&owner).map_err(io)?;
        crate::test_pause::point("scratch-taken");
        Ok(Self {
            dir,
            stem,
            _owner: file,
        })
    }

    pub(super) fn path(&self, name: &str) -> String {
        self.dir
            .join(format!("{}-{name}", self.stem))
            .display()
            .to_string()
    }
}

/// Copy the index at `index` to `copy`, stamped with `index`'s own
/// modification time. Git takes a file whose size and whole-second times match
/// its entry as unchanged without reading it, unless the entry is no older
/// than the index file; a copy stamped when it was made is newer than every
/// entry, so a same-size edit saved in the second its entry was recorded would
/// read as unchanged through it. Git replaces an index by rename, so the time
/// read from the open file belongs to the bytes copied.
pub(super) fn copy_index(index: &Path, copy: &Path) -> std::io::Result<()> {
    let mut from = std::fs::File::open(index)?;
    let written = from.metadata()?.modified()?;
    let mut to = std::fs::File::create(copy)?;
    std::io::copy(&mut from, &mut to)?;
    to.set_modified(written)
}

/// `<PREFIX><pid>-<n>`: each take in a process names its own owner, so a
/// take nested in another, or on another thread, never waits on its own
/// process.
fn is_owner_name(name: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix(PREFIX)
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(pid, n)| digits(pid) && digits(n))
}

/// Create `owner` and lock it. A sweep that found the file between its
/// creation and the lock may have removed it, so the lock counts only on the
/// file still standing.
fn hold_owner(owner: &Path) -> std::io::Result<liveness::LockedFile> {
    hold_owner_within(owner, crate::durable_file::CLAIM_WAIT)
}

fn hold_owner_within(
    owner: &Path,
    wait: std::time::Duration,
) -> std::io::Result<liveness::LockedFile> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        let mut file = liveness::LockedFile::new(
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(owner)?,
        );
        match liveness::try_hold(&file, owner) {
            Hold::Taken if !liveness::is_current(file.file(), owner) => {
                if std::time::Instant::now() >= deadline {
                    return Err(std::io::Error::other(format!(
                        "{} was replaced under its lock at every attempt for {}s",
                        owner.display(),
                        wait.as_secs()
                    )));
                }
            }
            Hold::Busy => {
                if std::time::Instant::now() >= deadline {
                    return Err(std::io::Error::other(format!(
                        "{} stayed locked by another holder for {}s",
                        owner.display(),
                        wait.as_secs()
                    )));
                }
                std::thread::sleep(crate::durable_file::CLAIM_POLL)
            }
            Hold::Taken | Hold::Unavailable => {
                std::io::Write::write_all(file.file_mut(), liveness::holder_body().as_bytes())?;
                return Ok(file);
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        remove_scratch_files(&self.dir, &self.stem);
    }
}

/// Remove the owner file `stem` in `dir` and every scratch file or directory
/// named for it.
fn remove_scratch_files(dir: &Path, stem: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let named = format!("{stem}-");
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with(&named) {
            if entry.path().is_dir() {
                let _ = std::fs::remove_dir_all(entry.path());
            } else {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let _ = std::fs::remove_file(dir.join(stem));
}

/// Edit `path` in `checkout` as a save landing in the second git recorded its
/// entry does: same size, same whole-second times, under an index no newer
/// than the entry. Change time cannot be set, so the checkout stops trusting
/// it, as git does where a filesystem does not keep one.
#[cfg(test)]
pub(super) fn edit_within_the_second_its_entry_was_recorded(checkout: &Path, path: &str) {
    let git = |args: &[&str]| {
        let out = super::git_command_in_test()
            .args(args)
            .current_dir(checkout)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let one_second = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    let stamp = |file: &Path| {
        std::fs::File::options()
            .write(true)
            .open(file)
            .unwrap()
            .set_modified(one_second)
            .unwrap()
    };
    let file = checkout.join(path);
    let index = PathBuf::from(git(&[
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "index",
    ]));
    git(&["config", "core.trustctime", "false"]);
    stamp(&file);
    git(&["update-index", "--refresh"]);
    stamp(&index);
    let mut bytes = std::fs::read(&file).unwrap();
    bytes[0] = if bytes[0] == b'#' { b'%' } else { b'#' };
    std::fs::write(&file, bytes).unwrap();
    stamp(&file);
    assert_eq!(
        git(&["diff-files", "--name-only"]),
        path,
        "git itself reads the edit"
    );
    assert_eq!(
        std::fs::metadata(&index).unwrap().modified().unwrap(),
        one_second
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> tempfile::TempDir {
        let tmp = crate::tempdir().unwrap();
        let status = crate::test_env::command("git")
            .args(["init", "-q"])
            .arg(tmp.path())
            .status()
            .unwrap();
        assert!(status.success());
        tmp
    }

    fn plant(dir: &Path, pid: u32) -> (PathBuf, PathBuf) {
        let owner = dir.join(format!("{PREFIX}{pid}-0"));
        std::fs::write(&owner, liveness::holder_body()).unwrap();
        let index = dir.join(format!("{PREFIX}{pid}-0-index"));
        std::fs::write(&index, "").unwrap();
        let checkout = dir.join(format!("{PREFIX}{pid}-0-merge"));
        std::fs::create_dir(&checkout).unwrap();
        std::fs::write(checkout.join("file"), "").unwrap();
        (owner, checkout)
    }

    #[test]
    fn a_dead_runs_files_and_checkouts_are_swept_and_a_running_ones_are_left() {
        let tmp = repo();
        let git_dir = tmp.path().join(".git");
        let (dead_owner, dead_checkout) = plant(&git_dir, 4_000_001);
        let (live_owner, live_checkout) = plant(&git_dir, 4_000_002);
        let live = liveness::LockedFile::new(
            std::fs::OpenOptions::new()
                .write(true)
                .open(&live_owner)
                .unwrap(),
        );
        assert!(matches!(
            liveness::try_hold(&live, &live_owner),
            Hold::Taken
        ));

        let scratch = Scratch::take(tmp.path()).unwrap();

        assert!(!dead_owner.exists() && !dead_checkout.exists());
        assert!(live_owner.exists() && live_checkout.exists());
        let own = git_dir.join(&scratch.stem);
        assert!(own.exists());
        drop(scratch);
        assert!(!own.exists());
    }

    #[test]
    fn a_sweep_drops_no_git_record_of_a_checkout_whose_folder_is_gone() {
        let tmp = repo();
        let git = |args: &[&str]| {
            let out = crate::test_env::command("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(tmp.path())
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        let git_dir = tmp.path().join(".git");
        let (_, dead_checkout) = plant(&git_dir, 4_000_001);
        let other = tmp.path().join("other");
        let beside = tmp.path().join("beside");
        git(&["worktree", "add", "-q", "--detach", other.to_str().unwrap()]);
        git(&[
            "worktree",
            "add",
            "-q",
            "--detach",
            beside.to_str().unwrap(),
        ]);
        std::fs::remove_dir_all(&other).unwrap();
        assert!(dead_checkout.is_dir());

        drop(Scratch::take(tmp.path()).unwrap());

        let listed = git(&["worktree", "list", "--porcelain"]);
        assert!(listed.contains("other"), "{listed}");
        assert!(listed.contains("beside"), "{listed}");
        assert!(!dead_checkout.exists());
    }

    /// Giving every take of a process the pid alone as its stem reddens
    /// this test: the inner take waits on the outer's lock.
    #[test]
    fn a_take_nested_in_another_in_one_process_takes_its_own_owner() {
        let tmp = repo();
        let outer = Scratch::take(tmp.path()).unwrap();
        let inner = Scratch::take(tmp.path()).unwrap();
        assert_ne!(outer.stem, inner.stem);
        let git_dir = tmp.path().join(".git");
        drop(inner);
        assert!(
            git_dir.join(&outer.stem).exists(),
            "the inner take swept the outer's"
        );
    }

    /// Dropping the deadline from the `Busy` arm of `hold_owner_within`
    /// makes this test hang.
    #[test]
    fn an_owner_another_holds_past_the_wait_is_an_error() {
        let tmp = repo();
        let owner = tmp.path().join(".git").join(format!("{PREFIX}4000003-0"));
        std::fs::write(&owner, "").unwrap();
        let held = liveness::LockedFile::new(
            std::fs::OpenOptions::new()
                .write(true)
                .open(&owner)
                .unwrap(),
        );
        assert!(matches!(liveness::try_hold(&held, &owner), Hold::Taken));
        let e = hold_owner_within(&owner, std::time::Duration::from_millis(50)).unwrap_err();
        assert!(e.to_string().contains("stayed locked"), "{e}");
    }

    #[test]
    fn a_copy_of_an_index_keeps_the_time_the_index_was_written() {
        let tmp = repo();
        let index = tmp.path().join(".git/index");
        std::fs::write(tmp.path().join("f"), "1").unwrap();
        let status = crate::test_env::command("git")
            .args(["add", "f"])
            .current_dir(tmp.path())
            .status()
            .unwrap();
        assert!(status.success());
        let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        std::fs::File::options()
            .write(true)
            .open(&index)
            .unwrap()
            .set_modified(long_ago)
            .unwrap();
        let copy = tmp.path().join(".git/copy");

        copy_index(&index, &copy).unwrap();

        assert_eq!(
            std::fs::read(&copy).unwrap(),
            std::fs::read(&index).unwrap()
        );
        assert_eq!(
            std::fs::metadata(&copy).unwrap().modified().unwrap(),
            long_ago
        );
    }

    #[test]
    fn names_that_are_not_an_owner_are_never_swept() {
        assert!(is_owner_name("rwv-scratch-123-4"));
        assert!(!is_owner_name("rwv-scratch-123"));
        assert!(!is_owner_name("rwv-scratch-123-4-index"));
        assert!(!is_owner_name("rwv-scratch-123-index"));
        assert!(!is_owner_name("rwv-scratch-"));
        assert!(!is_owner_name("rwv-replayed-123"));
    }
}
