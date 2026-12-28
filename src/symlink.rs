//! The one place a platform symlink API is called.
//!
//! Unix creates a symbolic link with a single call that takes no
//! directory-vs-file argument; Windows has two calls, and a link made with the
//! wrong one does not resolve. Every rwv site that creates a link therefore
//! makes a kind decision, whether or not it looks like one, and routing them
//! all through [`create`] puts that decision in code Unix compiles, reads and
//! tests rather than inside a `#[cfg(windows)]` arm nothing here can run.
//!
//! Failure returns rather than warning. rwv reads its own links back as
//! structural facts — doctor's surfacing check asks the filesystem what is at
//! each weave-root name — so a link that silently failed to appear is a
//! workspace that misreports what it contains.
//! The argument is in `docs/explanation/joints/symlinks-as-structure.md`.

use std::path::Path;

/// Which of Windows' two symlink constructors a link needs.
///
/// Carried on every platform, and read only on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkTarget {
    Directory,
    File,
}

impl LinkTarget {
    /// Classify by what `source` is on disk at this moment.
    ///
    /// A path that does not exist yet is a [`LinkTarget::File`]: the links rwv
    /// creates ahead of their target are ecosystem lock files, written later
    /// through the dangling link. A target that changes kind after the link is
    /// made is out of reach of any creation-time rule.
    pub fn on_disk(source: &Path) -> LinkTarget {
        if source.is_dir() {
            LinkTarget::Directory
        } else {
            LinkTarget::File
        }
    }
}

/// Remove the symlink at `link`, whatever it points at.
///
/// Windows types a symlink at creation: one made for a directory is refused
/// by `remove_file` (`Access is denied`) and unlinked with `remove_dir`.
/// Both spellings are one unlink everywhere else, so the fallback fires only
/// where the path really is a symlink — a real directory is never removed
/// here, and a real file keeps `remove_file`'s exact behavior and error.
pub fn remove(link: &Path) -> std::io::Result<()> {
    let Err(primary_err) = std::fs::remove_file(link) else {
        return Ok(());
    };
    let is_symlink = std::fs::symlink_metadata(link)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    if cfg!(windows) && is_symlink {
        std::fs::remove_dir(link).map_err(|_| primary_err)
    } else {
        Err(primary_err)
    }
}

/// What an operator does when Windows refuses to create a symbolic link.
///
/// Developer Mode is a machine-wide policy an administrator sets once, not a
/// privilege a process can ask for, so this offers only what a person can act
/// on and never suggests rwv could grant itself the capability.
pub const WINDOWS_PERMISSION_REMEDY: &str =
    "Windows creates symbolic links only for an elevated process, or on a machine with Developer \
     Mode enabled: enable Developer Mode (Settings > System > For developers; one-time, requires \
     an administrator) or re-run rwv from an elevated prompt";

/// Create a symbolic link at `link` pointing at `target`.
pub fn create(target: &Path, link: &Path, kind: LinkTarget) -> anyhow::Result<()> {
    platform_symlink(target, link, kind).map_err(|e| {
        let message = not_made(&e, target, link, cfg!(windows));
        crate::untokened!(EnvironmentPassthrough, "{message}")
    })
}

/// The sentence an operator reads when a link could not be created.
///
/// `on_windows` names the platform the refusal is *for*, not the one this is
/// compiled on. A permission failure only happens where these tests never run,
/// so taking the platform as an argument is what lets a Linux run read the
/// text a Windows operator would get.
fn not_made(error: &std::io::Error, target: &Path, link: &Path, on_windows: bool) -> String {
    let mut message = format!(
        "failed to create symlink {} -> {}: {error:#}",
        link.display(),
        target.display()
    );
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        message.push_str("; ");
        message.push_str(&occupied_path_remedy(link));
        return message;
    }
    if on_windows {
        message.push_str("; ");
        message.push_str(WINDOWS_PERMISSION_REMEDY);
    }
    message
}

/// What an operator does when something already sits where a link belongs.
///
/// rwv never overwrites what it did not put there, so removing it is the one
/// thing that moves the state forward, and the sentence has to name which
/// path it means. `EEXIST` does not distinguish a file from a directory or
/// a foreign link, so the occupant is classified here by looking again —
/// which of those it is decides what the operator just protected.
pub fn occupied_path_remedy(link: &Path) -> String {
    format!(
        "rwv does not overwrite {}; remove it and re-run",
        described(link)
    )
}

/// What stands at `path`, with the path.
pub(crate) fn described(path: &Path) -> String {
    let what = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => match std::fs::read_link(path) {
            Ok(target) => format!("a link to {}", target.display()),
            Err(_) => "a link that can't be read".to_string(),
        },
        Ok(meta) if meta.file_type().is_dir() => "a folder".to_string(),
        Ok(_) => "a file".to_string(),
        Err(_) => "something that is gone again".to_string(),
    };
    format!("{} ({what})", path.display())
}

/// Rust's `symlink_file` and `symlink_dir` both pass
/// `SYMBOLIC_LINK_FLAG_ALLOW_UNPRIVILEGED_CREATE`, which is the opt-in that
/// makes Developer Mode apply, so the happy path needs no privilege code here.
#[cfg(windows)]
fn platform_symlink(target: &Path, link: &Path, kind: LinkTarget) -> std::io::Result<()> {
    // The stored target is resolved by the NT kernel, which — unlike the
    // Win32 layer every path rwv passes normally crosses — does not accept
    // `/` as a separator. A target carrying one is stored verbatim and the
    // link is then unreadable (ERROR_INVALID_NAME) even though creating it
    // succeeded. The stored spelling is a filesystem artifact, not an
    // identity, so the platform separator is the correct one here.
    let native: std::path::PathBuf = match target.to_str() {
        Some(s) => s.replace('/', "\\").into(),
        None => target.to_path_buf(),
    };
    match kind {
        LinkTarget::Directory => std::os::windows::fs::symlink_dir(&native, link),
        LinkTarget::File => std::os::windows::fs::symlink_file(&native, link),
    }
}

#[cfg(unix)]
fn platform_symlink(target: &Path, link: &Path, _kind: LinkTarget) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Have `link` lead to the folder at `target`, an absolute path, on Windows by
/// a junction: that takes no privilege, as a symbolic link does.
#[cfg(unix)]
pub(crate) fn lead_to_folder(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
pub(crate) fn lead_to_folder(target: &Path, link: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    use windows::Win32::System::IO::DeviceIoControl;

    const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;

    let target = target.to_string_lossy().replace('/', "\\");
    let shown = target.strip_prefix(r"\\?\").unwrap_or(&target);
    let wide = |text: &str| -> Vec<u8> {
        let units = std::ffi::OsStr::new(text).encode_wide();
        units.flat_map(u16::to_le_bytes).collect()
    };
    let (leads, shown) = (wide(&format!(r"\??\{shown}")), wide(shown));
    let size = |bytes: usize| {
        let size = u16::try_from(bytes).map_err(std::io::Error::other)?;
        Ok::<_, std::io::Error>(size.to_le_bytes())
    };
    let point = [
        &IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes()[..],
        &size(8 + leads.len() + 2 + shown.len() + 2)?,
        &[0; 2],
        &[0; 2],
        &size(leads.len())?,
        &size(leads.len() + 2)?,
        &size(shown.len())?,
        &leads,
        &[0; 2],
        &shown,
        &[0; 2],
    ]
    .concat();
    std::fs::create_dir(link)?;
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let folder = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(flags.0)
        .open(link)?;
    let length = u32::try_from(point.len()).map_err(std::io::Error::other)?;
    // SAFETY: `point` and `folder` outlive the call, which writes to neither.
    unsafe {
        DeviceIoControl(
            HANDLE(folder.as_raw_handle()),
            FSCTL_SET_REPARSE_POINT,
            Some(point.as_ptr().cast()),
            length,
            None,
            0,
            None,
            None,
        )
    }
    .map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_source_yields_a_directory_link() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path().join("claude");
        std::fs::create_dir(&dir).unwrap();
        assert_eq!(LinkTarget::on_disk(&dir), LinkTarget::Directory);
    }

    #[test]
    fn a_folder_is_led_to_and_stays_whole_when_the_link_to_it_goes() {
        let tmp = crate::tempdir().unwrap();
        let [kept, holds] = ["a folder", "holds"].map(|name| tmp.path().join(name));
        std::fs::create_dir_all(kept.join("deep")).unwrap();
        std::fs::create_dir(&holds).unwrap();
        lead_to_folder(&kept, &holds.join("link")).unwrap();
        std::fs::write(holds.join("link/deep/text"), "kept").unwrap();
        let link = std::fs::symlink_metadata(holds.join("link")).unwrap();
        assert!(link.file_type().is_symlink());
        std::fs::remove_dir_all(&holds).unwrap();
        let text = std::fs::read_to_string(kept.join("deep/text")).unwrap();
        assert_eq!(text, "kept");
    }

    #[test]
    fn a_file_source_yields_a_file_link() {
        let tmp = crate::tempdir().unwrap();
        let file = tmp.path().join("Cargo.toml");
        std::fs::write(&file, "").unwrap();
        assert_eq!(LinkTarget::on_disk(&file), LinkTarget::File);
    }

    #[test]
    fn an_absent_source_yields_a_file_link() {
        let tmp = crate::tempdir().unwrap();
        assert_eq!(
            LinkTarget::on_disk(&tmp.path().join("Cargo.lock")),
            LinkTarget::File,
            "surfacing creates links ahead of lock files that do not exist yet"
        );
    }

    #[test]
    fn a_symlink_to_a_directory_yields_a_directory_link() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path().join("canonical");
        std::fs::create_dir(&dir).unwrap();
        let alias = tmp.path().join("alias");
        create(&dir, &alias, LinkTarget::Directory).unwrap();
        assert_eq!(
            LinkTarget::on_disk(&alias),
            LinkTarget::Directory,
            "a nested workweave classifies a parent's alias, which resolves to a directory"
        );
    }

    #[test]
    fn an_occupied_link_path_returns_the_failure() {
        let tmp = crate::tempdir().unwrap();
        let link = tmp.path().join("occupied");
        std::fs::write(&link, "user content").unwrap();
        let err = create(Path::new("target"), &link, LinkTarget::File).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("occupied") && msg.contains("target"),
            "the refusal must name both paths: {msg}"
        );
        assert_eq!(
            std::fs::read_to_string(&link).unwrap(),
            "user content",
            "a refused link must leave what was there alone"
        );
    }

    fn denied() -> std::io::Error {
        std::io::Error::from(std::io::ErrorKind::PermissionDenied)
    }

    fn exists() -> std::io::Error {
        std::io::Error::from(std::io::ErrorKind::AlreadyExists)
    }

    #[test]
    fn a_windows_permission_failure_carries_the_remedy() {
        let message = not_made(&denied(), Path::new("t"), Path::new("l"), true);
        assert!(
            message.contains(WINDOWS_PERMISSION_REMEDY),
            "a Windows operator must be told what to do: {message}"
        );
    }

    #[test]
    fn a_unix_permission_failure_carries_no_windows_remedy() {
        let message = not_made(&denied(), Path::new("t"), Path::new("l"), false);
        assert!(
            !message.contains("Developer Mode"),
            "without this the test above passes on a remedy pasted onto every \
             failure, which is not what it claims: {message}"
        );
    }

    #[test]
    fn an_occupied_path_reads_the_same_on_either_platform() {
        for on_windows in [true, false] {
            let message = not_made(&exists(), Path::new("t"), Path::new("l"), on_windows);
            assert!(
                message.contains(&occupied_path_remedy(Path::new("l"))),
                "on_windows={on_windows}: {message}"
            );
            assert!(
                !message.contains("Developer Mode"),
                "an occupied path is not a privilege problem, and offering \
                 Developer Mode for it sends the operator somewhere useless: \
                 {message}"
            );
        }
    }

    #[test]
    fn create_refuses_through_the_shared_sentence() {
        // The helper above is only evidence if the real error path is the same
        // path. Both calls hit one occupied link, so the two errors agree and
        // the strings may be compared whole.
        let tmp = crate::tempdir().unwrap();
        let link = tmp.path().join("occupied");
        std::fs::write(&link, "user content").unwrap();
        let target = Path::new("target");

        let raw = platform_symlink(target, &link, LinkTarget::File).unwrap_err();
        let err = create(target, &link, LinkTarget::File).unwrap_err();

        let said = not_made(&raw, target, &link, cfg!(windows));
        assert_eq!(err.to_string(), said);
    }

    #[test]
    fn the_windows_remedy_names_both_actions_and_claims_neither_for_rwv() {
        let remedy = WINDOWS_PERMISSION_REMEDY.to_lowercase();
        assert!(remedy.contains("developer mode"));
        assert!(remedy.contains("elevated"));
        assert!(
            remedy.contains("administrator"),
            "enabling Developer Mode is an administrator action, and saying so is what \
             stops a reader hunting for a per-user setting"
        );
    }
}
