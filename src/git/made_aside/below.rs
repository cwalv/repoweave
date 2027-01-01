//! What git shows the hooks of a commit that goes on another than the one its
//! branch stands at: the branch where the commit will find it. Only a git
//! directory with refs of its own can say so without a word in the store's.

use super::{Head, Laid};
use crate::git::{scratch, topology, Absent, GitArg, GitVcs, Scratch};
use crate::vcs::{CommitId, VcsError};
use crate::whose::change::CheckoutAt;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

const TABLES: &str = "reftable";
const TABLES_LIST: &str = "tables.list";
const ONE_CHECKOUTS: [&[u8]; 3] = [b"refs/bisect/", b"refs/worktree/", b"refs/rewritten/"];
const STASH: &[u8] = b"refs/stash";

/// Else a gc that a hook starts takes what only a ref or a log leads to that
/// isn't shown here, and a file monitor starts to watch files that soon go.
const SETTINGS: &str = "\n[extensions]\n\tpreciousObjects = true\n[core]\n\tfsmonitor = false\n";

/// A checkout that stands below what its next commit goes on.
pub(super) struct Below {
    pub(super) laid: Laid,
    /// Where the store's git directory is shown.
    pub(super) store: PathBuf,
    led: Vec<Led>,
    config: Vec<u8>,
    refs: Refs,
    head: Head,
    _held: Scratch,
}

type Refs = BTreeMap<Vec<u8>, Ref>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Ref {
    At(Vec<u8>),
    LeadsTo(Vec<u8>),
}

impl Below {
    /// Answers nothing where the checkout at `at` stands at `parent` already.
    pub(super) fn of(
        at: &CheckoutAt,
        laid: &Laid,
        parent: Option<&CommitId>,
    ) -> Result<Option<Self>, VcsError> {
        let head = ["rev-parse", "-q", "--verify", "HEAD"];
        let stands = GitVcs::run_trimmed_or_absent(head, &at.0, Absent::Revision)?;
        if stands.as_deref() == parent.map(CommitId::as_str) {
            return Ok(None);
        }
        let head = match (Head::by(laid)?, parent) {
            (Head::At(_), Some(parent)) => Head::At(parent.to_string()),
            (head, _) => head,
        };
        let of = topology::of(&at.0)?.common_dir.clone();
        let held = Scratch::take(&at.0)?;
        let store = PathBuf::from(held.path("store"));
        let io = |e| VcsError::io(format!("failed to make {}", store.display()), e);
        let mut led = vec![Led::to(&of, store.clone()).map_err(io)?];
        let config = config_beside(&of, &store)?;
        std::fs::create_dir_all(store.join("refs")).map_err(io)?;
        std::fs::copy(of.join("HEAD"), store.join("HEAD")).map_err(io)?;
        if of.join(TABLES).join(TABLES_LIST).is_file() {
            copy_tables(&of.join(TABLES), &store.join(TABLES)).map_err(io)?;
            if let Head::On(branch) = &head {
                let to = match parent {
                    Some(parent) => format!("update {branch} {parent}\n"),
                    None => format!("delete {branch}\n"),
                };
                let moves = ["update-ref", "--no-deref", "--stdin"];
                laid.shown_by(&store).git_unasked(&moves, to.as_bytes())?;
            }
        } else {
            let mut refs = refs_by(laid)?;
            if let Head::On(branch) = &head {
                let name = branch.as_bytes().to_vec();
                match parent {
                    Some(parent) => refs.insert(name, Ref::At(parent.as_str().into())),
                    None => refs.remove(&name),
                };
            }
            write_refs(&refs, &store).map_err(io)?;
            std::fs::create_dir_all(store.join("logs/refs")).map_err(io)?;
            let [log, shown] = [&of, &store].map(|dir| dir.join("logs/refs/stash"));
            copy_if_any(&log, &shown).map_err(io)?;
        }
        let git_dir = if laid.git_dir == of {
            store.clone()
        } else {
            let own = PathBuf::from(held.path("own"));
            led.push(Led::to(&laid.git_dir, own.clone()).map_err(io)?);
            own
        };
        let laid = laid.shown_by(&git_dir);
        match git_dir == store {
            true => laid.stand_at(&head)?,
            false => laid.be_a_checkout_of(&store, &head)?,
        }
        let refs = refs_by(&laid)?;
        Ok(Some(Self {
            laid,
            store,
            led,
            config,
            refs,
            head,
            _held: held,
        }))
    }

    /// Have what the hooks wrote where git showed them the store come to the
    /// store, and answer what of it can't.
    pub(super) fn bring_back(&self, at: &CheckoutAt) -> Result<Vec<String>, VcsError> {
        for led in &self.led {
            let io = |e| VcsError::io(format!("failed to write to {}", led.from.display()), e);
            led.bring_back().map_err(io)?;
        }
        let mut left = Vec::new();
        let config = self.store.join("config");
        let io = |e| VcsError::io(format!("failed to read {}", config.display()), e);
        if std::fs::read(&config).map_err(io)? != self.config {
            left.push("its hooks changed git's configuration, which stays as it was".to_owned());
        }
        let mut now = refs_by(&self.laid)?;
        let branch = match &self.head {
            Head::On(branch) => branch.as_str(),
            Head::At(_) => "",
        };
        let stands = now.remove(branch.as_bytes());
        let head = Head::by(&self.laid)?;
        let moved = if stands.as_ref() != self.refs.get(branch.as_bytes()) {
            let to = stands.map_or("nothing".to_owned(), |to| to.to_string());
            Some((branch, to))
        } else {
            (head != self.head).then(|| ("HEAD", head.to_string()))
        };
        left.extend(
            moved
                .map(|(name, to)| format!("its hooks moved {name} to {to}, which stays as it was")),
        );
        let stash = now.remove(STASH);
        if stash.as_ref() != self.refs.get(STASH) {
            left.push(match stash {
                Some(stash) => {
                    format!("its hooks left a stash, which is commit {stash} and in no list")
                }
                None => "its hooks dropped the last stash, which stands as it was".to_owned(),
            });
        }
        let names = self.refs.keys().chain(now.keys());
        let own =
            |name: &&Vec<u8>| name.as_slice() != branch.as_bytes() && name.as_slice() != STASH;
        let names: BTreeSet<_> = names.filter(own).collect();
        let sides = |name| (name, self.refs.get(name), now.get(name));
        let moved = names
            .into_iter()
            .map(sides)
            .filter(|(_, was, is)| was != is);
        let moved: Vec<_> = moved.collect();
        left.extend(bring_refs(&moved, at, &self.laid.no_hooks()));
        Ok(left)
    }
}

type Moved<'r> = (&'r Vec<u8>, Option<&'r Ref>, Option<&'r Ref>);

/// Move each ref of the store from where it stood, and answer those that git
/// doesn't move, as it does none that stands elsewhere by now.
fn bring_refs(moved: &[Moved<'_>], at: &CheckoutAt, no_hooks: &str) -> Vec<String> {
    let leads = |of: Option<&Ref>| matches!(of, Some(Ref::LeadsTo(_)));
    let (leads, plain): (Vec<Moved<'_>>, Vec<_>) = moved
        .iter()
        .partition(|(_, was, is)| leads(*was) || leads(*is));
    let mut each: Vec<_> = leads
        .iter()
        .map(|one| (one.0, lead(one, at, no_hooks)))
        .collect();
    if !plain.is_empty() && move_all(&plain, at, no_hooks).is_err() {
        each.extend(
            plain
                .iter()
                .map(|one| (one.0, move_all(&[*one], at, no_hooks))),
        );
    }
    let left = each.into_iter().filter_map(|(name, went)| {
        let why = went.err()?;
        let name = String::from_utf8_lossy(name);
        Some(format!(
            "its hooks moved {name}, which can't be done: {why}"
        ))
    });
    left.collect()
}

fn move_all(moved: &[Moved<'_>], at: &CheckoutAt, no_hooks: &str) -> Result<(), VcsError> {
    let id = |of: &Option<&Ref>| of.map_or_else(Vec::new, |of| of.to_string().into_bytes());
    let lines = moved.iter().flat_map(|(name, was, is)| {
        let line = match (was, is) {
            (None, _) => [b"create ", &name[..], b" ", &id(is)].concat(),
            (_, None) => [b"delete ", &name[..], b" ", &id(was)].concat(),
            _ => [b"update ", &name[..], b" ", &id(is), b" ", &id(was)].concat(),
        };
        [line, vec![b'\n']].concat()
    });
    let lines: Vec<u8> = lines.collect();
    let args = ["update-ref", "--no-deref", "-m", "by a hook", "--stdin"];
    let args = [&["-c", no_hooks][..], &args].concat();
    GitVcs::run_bytes_in(&args, &at.0, &lines, &[]).map(drop)
}

/// Move one that leads to another ref, now or before.
fn lead((name, was, is): &Moved<'_>, at: &CheckoutAt, no_hooks: &str) -> Result<(), VcsError> {
    let name = String::from_utf8_lossy(name);
    let stands = ["symbolic-ref", "-q", &name];
    let stands = GitVcs::run_trimmed_or_absent(&stands[..], &at.0, Absent::Revision)?;
    let stood = was.map(Ref::to_string);
    let to = is.map(Ref::to_string);
    if stands != stood {
        let why = format!("{name} stands elsewhere by now");
        return Err(VcsError::unreadable(&at.0, why));
    }
    let args = match &to {
        Some(to) => vec!["-c", no_hooks, "symbolic-ref", &name, to],
        None => vec!["-c", no_hooks, "symbolic-ref", "-d", &name],
    };
    GitVcs::run(args.as_slice(), &at.0).map(drop)
}

impl fmt::Display for Ref {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (Self::At(to) | Self::LeadsTo(to)) = self;
        f.write_str(&String::from_utf8_lossy(to))
    }
}

/// Those that all checkouts of the store share.
fn refs_by(laid: &Laid) -> Result<Refs, VcsError> {
    let format = "--format=%(objectname) %(refname) %(symref)";
    let listed = laid.git(&["for-each-ref", format], &[])?;
    let mut refs = Refs::new();
    for line in listed.split(|byte| *byte == b'\n') {
        let parts: Vec<_> = line.splitn(3, |byte| *byte == b' ').collect();
        let &[id, name, to] = parts.as_slice() else {
            continue;
        };
        if ONE_CHECKOUTS.iter().any(|of| name.starts_with(of)) {
            continue;
        }
        let to = match to {
            [] => Ref::At(id.to_vec()),
            to => Ref::LeadsTo(to.to_vec()),
        };
        refs.insert(name.to_vec(), to);
    }
    Ok(refs)
}

/// A git directory whose folders lead to those of another. Each file beside
/// them is a copy: who replaces one replaces a link to it, and not the file.
struct Led {
    from: PathBuf,
    to: PathBuf,
    texts: BTreeMap<OsString, Vec<u8>>,
}

impl Led {
    fn to(from: &Path, to: PathBuf) -> io::Result<Self> {
        std::fs::create_dir_all(&to)?;
        let mut texts = BTreeMap::new();
        for entry in std::fs::read_dir(from)? {
            let name = entry?.file_name();
            let (at, shown) = (from.join(&name), to.join(&name));
            if is_its_own(&name) {
                continue;
            } else if at.is_dir() {
                crate::symlink::lead_to_folder(&at, &shown)?;
            } else if at.is_file() && copy_if_any(&at, &shown)? {
                texts.insert(name, std::fs::read(shown)?);
            }
        }
        Ok(Self {
            from: from.to_owned(),
            to,
            texts,
        })
    }

    fn bring_back(&self) -> io::Result<()> {
        for entry in std::fs::read_dir(&self.to)? {
            let entry = entry?;
            let (name, kind) = (entry.file_name(), entry.file_type()?);
            if is_its_own(&name) || kind.is_symlink() {
                continue;
            }
            let text = self.texts.get(&name);
            if !kind.is_file() || text != Some(&std::fs::read(entry.path())?) {
                crate::durable_file::rename_over(&entry.path(), &self.from.join(&name))?;
            }
        }
        Ok(())
    }
}

/// Whether what git has under `name` in a git directory says where a checkout
/// stands or what goes on in it, or is a lock, or rwv's.
fn is_its_own(name: &OsStr) -> bool {
    let name = name.to_string_lossy();
    let whole = [
        "refs",
        "packed-refs",
        TABLES,
        "logs",
        "config",
        "commondir",
        "index",
        "AUTO_MERGE",
    ];
    let begins = ["MERGE_", "BISECT_", scratch::PREFIX];
    let ends = ["HEAD", "MSG", ".lock"];
    whole.contains(&&*name)
        || begins.iter().any(|of| name.starts_with(of))
        || ends.iter().any(|of| name.ends_with(of))
}

pub(super) fn copy_if_any(from: &Path, to: &Path) -> io::Result<bool> {
    match std::fs::copy(from, to) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Make the config that git reads in `store`, which is that of `of`, and
/// answer its text. A path in it may be told from the folder it lies in.
fn config_beside(of: &Path, store: &Path) -> Result<Vec<u8>, VcsError> {
    let config = store.join("config");
    let io = |e| VcsError::io(format!("failed to make {}", config.display()), e);
    let mut text = std::fs::read(of.join("config")).map_err(io)?;
    text.extend(SETTINGS.bytes());
    std::fs::write(&config, text).map_err(io)?;
    let file = GitArg::from_path(&config, "config")?;
    let file = ["config", "--file", file.as_str()];
    let asks = ["-z", "--get-regexp", r"^include(if\..*)?\.path$"];
    let asks = [&file[..], &asks].concat();
    let paths = GitVcs::run_or_absent(asks.as_slice(), of, Absent::ConfigKey)?;
    let paths = paths.unwrap_or_default();
    let paths = paths.split('\0').filter_map(|of| of.split_once('\n'));
    let told_from_here =
        |path: &str| !path.starts_with(['~', '%']) && Path::new(path).is_relative();
    for (key, path) in paths.filter(|(_, path)| told_from_here(path)) {
        let whole = of.join(path);
        let whole = GitArg::from_path(&whole, "path")?;
        let sets = ["--fixed-value", "--replace-all", key, whole.as_str(), path];
        GitVcs::run([&file[..], &sets].concat().as_slice(), of)?;
    }
    std::fs::read(&config).map_err(io)
}

/// Write `refs` for git to find in `store`, as it packs them itself: a file for
/// each would cost as much as there are refs.
fn write_refs(refs: &Refs, store: &Path) -> io::Result<()> {
    let mut packed = b"# pack-refs with: sorted \n".to_vec();
    for (name, to) in refs {
        match to {
            Ref::At(id) => packed.extend([&id[..], b" ", name, b"\n"].concat()),
            Ref::LeadsTo(to) => {
                let at = store.join(&*String::from_utf8_lossy(name));
                std::fs::create_dir_all(at.parent().unwrap_or(store))?;
                std::fs::write(at, [b"ref: ", &to[..], b"\n"].concat())?;
            }
        }
    }
    std::fs::write(store.join("packed-refs"), packed)
}

/// Git may put one table in the place of several at any time.
fn copy_tables(from: &Path, to: &Path) -> io::Result<()> {
    let copy = || {
        let list = std::fs::read_to_string(from.join(TABLES_LIST))?;
        for table in list.lines() {
            std::fs::copy(from.join(table), to.join(table))?;
        }
        std::fs::write(to.join(TABLES_LIST), list)
    };
    std::fs::create_dir_all(to)?;
    let mut copied = copy();
    for _ in 0..5 {
        match &copied {
            Err(e) if e.kind() == io::ErrorKind::NotFound => copied = copy(),
            _ => break,
        }
    }
    copied
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_hook_wrote_comes_to_the_store_though_it_is_held_for_a_moment() {
        let tmp = crate::tempdir().unwrap();
        let [from, shown] = ["store", "shown"].map(|name| tmp.path().join(name));
        std::fs::create_dir(&from).unwrap();
        std::fs::write(from.join("description"), "as it was").unwrap();
        let led = Led::to(&from, shown.clone()).unwrap();
        let wrote = shown.join("description");
        std::fs::write(&wrote, "a hook's").unwrap();

        crate::while_held_for_a_moment(&wrote, || led.bring_back()).unwrap();

        let text = std::fs::read_to_string(from.join("description")).unwrap();
        assert_eq!(text, "a hook's");
    }
}
