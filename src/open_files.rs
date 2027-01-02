//! How many files this process may have open at once. A command that writes keeps a git
//! with its pipes and a claim for each store until it is through, and the limit that a
//! shell sets at first is met by some tens of them.

/// The most that macOS lets a process ask for where nobody set a bound. Whatever this
/// starts inherits it, and no program is known to mind so few.
#[cfg(unix)]
const ENOUGH: nix::sys::resource::rlim_t = 10240;

/// Raise what this process sets itself, as far as it may.
#[cfg(unix)]
pub(crate) fn allow_many() {
    use nix::sys::resource::{getrlimit, setrlimit, Resource::RLIMIT_NOFILE};
    if let Ok((now, most)) = getrlimit(RLIMIT_NOFILE) {
        let wanted = most.min(ENOUGH);
        if now < wanted {
            let _ = setrlimit(RLIMIT_NOFILE, wanted, most);
        }
    }
}

/// Windows sets no such limit.
#[cfg(not(unix))]
pub(crate) fn allow_many() {}

/// What helps where `said`, an error as it is printed, is of too many of them.
#[cfg(unix)]
pub(crate) fn what_helps(said: &str) -> Option<String> {
    use nix::sys::resource::{getrlimit, Resource::RLIMIT_NOFILE};
    if !said.contains("Too many open files") {
        return None;
    }
    let (now, _) = getrlimit(RLIMIT_NOFILE).ok()?;
    Some(format!(
        "\nNo more than {now} files may be open at once here, and that is too few for so many \
         repos. The shell sets it: `ulimit -H -n` shows how far it may go, and a login with a \
         higher one runs this.\n"
    ))
}

#[cfg(not(unix))]
pub(crate) fn what_helps(_said: &str) -> Option<String> {
    None
}
