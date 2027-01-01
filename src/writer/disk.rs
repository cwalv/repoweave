//! What the writer does to files and has a tool do, each deed numbered.

use super::effects::Numbered;
use super::CLAIM;
use crate::durable_file::{self, ClaimError, ClaimFile, CreateNewError};
use crate::liveness::Running;
use crate::plan::{afterwards::Tool, Content};
use crate::symlink::{self, LinkTarget};
use crate::tool_program::ToolProgram;
use crate::vcs::WriteBit;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

const IGNORES: &str = ".gitignore";

/// A file told from any other that may come to stand under its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FileSeen {
    pub(super) path: PathBuf,
    /// Without its device, whose number may be another after a restart.
    inode: Option<String>,
    /// When it was made, where the file system knows, since git writes into
    /// some of its locks later; else when it was last written.
    at_ns: Option<u64>,
}

impl FileSeen {
    pub(super) fn of(path: &Path) -> std::io::Result<Option<Self>> {
        let gone = |e: std::io::Error| match e.kind() {
            ErrorKind::NotFound => Ok(None),
            _ => Err(e),
        };
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) => return gone(e),
        };
        let inode = match crate::liveness::identity_at(path) {
            Ok(identity) => identity.map(|(_, inode)| inode.to_string()),
            Err(e) => return gone(e),
        };
        let at = meta.created().or_else(|_| meta.modified())?;
        let since = at.duration_since(std::time::UNIX_EPOCH).ok();
        Ok(Some(Self {
            path: path.to_path_buf(),
            inode,
            at_ns: since.and_then(|since| u64::try_from(since.as_nanos()).ok()),
        }))
    }

    /// Whether this very file still stands there. One that can't be told from
    /// another never does.
    pub(super) fn stands(&self) -> bool {
        self.inode.is_some()
            && self.at_ns.is_some()
            && Self::of(&self.path).is_ok_and(|now| now.as_ref() == Some(self))
    }
}

/// Whether the store or the folder that stood at `at` is gone, and not only out of
/// reach: the folder that held it, or its clone, still stands and can be read. What
/// stands there and leads nowhere is an error of whoever asks it something.
pub(super) fn is_gone(at: &Path) -> std::io::Result<bool> {
    let missing = match at.symlink_metadata() {
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == ErrorKind::NotFound => e,
        Err(e) => return Err(e),
    };
    let clone = at
        .parent()
        .filter(|_| at.file_name() == Some(OsStr::new(".git")));
    let held_by = [at.parent(), clone.and_then(Path::parent)];
    for folder in held_by.into_iter().flatten() {
        match std::fs::read_dir(folder) {
            Ok(_) => return Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Err(missing)
}

pub(super) fn exists(at: &Path) -> std::io::Result<bool> {
    match at.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if [ErrorKind::NotFound, ErrorKind::NotADirectory].contains(&e.kind()) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether a file or a link stands at `at`. A folder may be there for others.
pub(super) fn is_file(at: &Path) -> std::io::Result<bool> {
    match at.symlink_metadata() {
        Ok(meta) => Ok(!meta.is_dir()),
        Err(e) if [ErrorKind::NotFound, ErrorKind::NotADirectory].contains(&e.kind()) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether the checkout at `root` has a file at `at`. What a link above it leads
/// to is elsewhere.
pub(super) fn is_file_in(at: &Path, root: &Path) -> std::io::Result<bool> {
    let above = at.ancestors().skip(1).take_while(|above| *above != root);
    for above in above {
        if is_file(above)? {
            return Ok(false);
        }
    }
    is_file(at)
}

/// Whether two names are of one file, which a move by a link leaves for a
/// moment.
pub(super) fn is_one_file(one: &Path, other: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let id = |at: &Path| at.symlink_metadata().ok().map(|it| (it.dev(), it.ino()));
        id(one).is_some_and(|of_one| id(other) == Some(of_one))
    }
    #[cfg(not(unix))]
    {
        let id = |at: &Path| {
            let is_file = at.symlink_metadata().is_ok_and(|meta| meta.is_file());
            is_file.then(|| crate::liveness::identity_at(at).ok().flatten())
        };
        id(one)
            .flatten()
            .is_some_and(|of_one| id(other) == Some(Some(of_one)))
    }
}

/// Make the folder `dir` of a run in the weave at `root`, and claim it. Whoever
/// sweeps may take one that has no claim yet for a killed run's.
pub(super) fn make_aside(_: &Numbered, dir: &Path, root: &Path) -> Result<ClaimFile, ClaimError> {
    loop {
        match std::fs::create_dir(dir) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(ClaimError::Io(e)),
            _ => {}
        }
        let hidden = hide(dir, root).map_err(ClaimError::Io);
        match hidden.and_then(|()| durable_file::claim(&dir.join(CLAIM))) {
            Err(ClaimError::Io(e)) if e.kind() == ErrorKind::NotFound => {}
            claim => return claim,
        }
    }
}

/// No tool of a person's that heeds `.gitignore` goes into `dir` from above, while
/// one that a hook starts further in sees what lies there. A folder that a kill
/// leaves, even with its claim alone, is taken for no edit of theirs. A comment
/// says which weave it's of.
fn hide(dir: &Path, root: &Path) -> std::io::Result<()> {
    let hides = hides(root)?;
    durable_file::outlasting_a_hold(|| std::fs::write(dir.join(IGNORES), &hides))
}

fn hides(root: &Path) -> std::io::Result<String> {
    Ok(format!("# {}\n/*\n", serde_json::to_string(root)?))
}

/// Whether the folder aside `dir` says that it's of the weave at `root`.
pub(super) fn is_of_weave(dir: &Path, root: &Path) -> bool {
    let says = std::fs::read_to_string(dir.join(IGNORES));
    says.is_ok_and(|says| hides(root).is_ok_and(|ours| says == ours))
}

/// The folder it's in isn't made again where somebody took that away.
pub(super) fn fill_aside(_: &Numbered, dir: &Path, new: &Path, root: &Path) -> std::io::Result<()> {
    for folder in [dir, new] {
        match std::fs::create_dir(folder) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
    }
    hide(dir, root)
}

pub(super) fn finish_aside(_: &Numbered, old: &Path) -> std::io::Result<()> {
    std::fs::create_dir(old)
}

/// What is still in it stays, and the folder with that.
pub(super) fn remove_aside(_: &Numbered, dir: &Path, folders: &[PathBuf]) {
    let mut emptied = true;
    for folder in folders {
        remove_empty_below(folder);
        emptied &= std::fs::remove_dir(folder).is_ok() || !folder.is_dir();
    }
    if emptied {
        let _ = std::fs::remove_file(dir.join(IGNORES));
        let _ = std::fs::remove_dir(dir);
    }
}

fn remove_empty_below(folder: &Path) {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        // Git takes no folder for a store that lacks one it left empty.
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) && !is_clone(&entry.path()) {
            remove_empty_below(&entry.path());
            let _ = std::fs::remove_dir(entry.path());
        }
    }
}

pub(super) fn sweep_aside(_: &Numbered, laid: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(laid) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Lay at `new` what is to stand at `at`, where whoever can't read what stands
/// now can't read this either. Where nothing does, `mode` says it.
pub(super) fn lay(
    _: &Numbered,
    new: &Path,
    at: &Path,
    content: &Content,
    mode: Option<u32>,
) -> Result<(), String> {
    make_folder_of(new).map_err(|e| format!("{e:#}"))?;
    let text = match content {
        Content::Text(text) => text,
        Content::Digest(it) => it
            .text()
            .ok_or_else(|| "its text is nowhere any more".to_owned())?,
        Content::Link(to) => {
            let leads = at.parent().unwrap_or(Path::new("")).join(to);
            let kind = LinkTarget::on_disk(&leads);
            return symlink::create(to, new, kind).map_err(|e| format!("{e:#}"));
        }
    };
    let write = || {
        let stands = at.symlink_metadata().ok().filter(|meta| meta.is_file());
        let stands = stands.map(|meta| meta.permissions());
        #[cfg(unix)]
        let stands = stands.or_else(|| mode.map(std::os::unix::fs::PermissionsExt::from_mode));
        #[cfg(not(unix))]
        let _ = mode;
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        if stands.is_some() {
            std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
        }
        let mut file = open.open(new)?;
        if let Some(stands) = stands {
            file.set_permissions(stands)?;
        }
        file.write_all(&text.0)
    };
    write().map_err(|e| format!("{e:#}"))
}

/// Move what stands at `at` to `aside`. What has that name already is this very
/// file.
pub(super) fn take(_: &Numbered, at: &Path, aside: &Path) -> std::io::Result<()> {
    if exists(aside)? {
        durable_file::remove_named(aside)?;
    }
    move_aside(at, aside)
}

/// Most files have their folder there already, made for one before them.
fn move_aside(at: &Path, aside: &Path) -> std::io::Result<()> {
    match durable_file::rename_over(at, aside) {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            make_folder_of(aside)?;
            durable_file::rename_over(at, aside)
        }
        moved => moved,
    }
}

/// [`take`] of a file in the checkout at `root`, where a folder goes with its
/// last file as it does in git.
pub(super) fn take_from(_: &Numbered, at: &Path, aside: &Path, root: &Path) -> std::io::Result<()> {
    if exists(aside)? {
        durable_file::remove_named(aside)?;
    }
    move_aside(at, aside)?;
    remove_empty(at.ancestors().skip(1).take_while(|at| *at != root));
    Ok(())
}

/// Remove the submodule's folder at `at` where nothing is in it, and those
/// above it that this leaves empty.
pub(super) fn clear_folder(_: &Numbered, at: &Path, root: &Path) {
    remove_empty(at.ancestors().take_while(|at| *at != root));
}

/// Remove the `count` folders above `at` as far as nothing is in them.
pub(super) fn clear_above(_: &Numbered, at: &Path, count: usize) {
    remove_empty(at.ancestors().skip(1).take(count));
}

fn remove_empty<'p>(folders: impl Iterator<Item = &'p Path>) {
    for folder in folders {
        match std::fs::remove_dir(folder) {
            Err(e) if e.kind() != ErrorKind::NotFound => break,
            _ => {}
        }
    }
}

/// Copy the file at `at` to `new`, which is no other name of it.
pub(super) fn lay_own_copy(
    _: &Numbered,
    at: &Path,
    new: &Path,
    side: WriteBit,
) -> std::io::Result<()> {
    if exists(new)? {
        durable_file::remove_named(new)?;
    }
    if let Some(folder) = new.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::copy(at, new)?;
    give_write_bit(new, side)
}

fn give_write_bit(at: &Path, side: WriteBit) -> std::io::Result<()> {
    let meta = at.symlink_metadata()?;
    match meta.is_file() {
        true => crate::settle::set_writable(at, &meta, side == WriteBit::Writable),
        false => Err(std::io::Error::other("no file stands there any more")),
    }
}

pub(crate) fn set_write_bit(_: &Numbered, at: &Path, side: WriteBit) -> std::io::Result<()> {
    give_write_bit(at, side)
}

pub(super) fn has_another_name(at: &Path) -> bool {
    at.symlink_metadata()
        .is_ok_and(|meta| crate::settle::shares_inode(&meta))
}

pub(super) fn with_end(file: &Path, end: &str) -> PathBuf {
    let mut name = file.as_os_str().to_os_string();
    name.push(end);
    name.into()
}

/// Lay `text` at `was`, and once more at `new` to be changed there. Nobody else
/// reads either, and a new file nobody has written in is as open as any.
pub(super) fn lay_copy(
    _: &Numbered,
    was: &Path,
    new: &Path,
    text: Option<&[u8]>,
) -> std::io::Result<()> {
    clear_all_of(was, new)?;
    make_folder_of(was)?;
    write_own(was, text.unwrap_or_default())?;
    match text {
        Some(text) => write_own(new, text),
        None => std::fs::write(new, ""),
    }
}

pub(super) fn clear_copies(_: &Numbered, was: &Path, new: &Path) -> std::io::Result<()> {
    clear_all_of(was, new)
}

/// With what a git that was killed left at `new`, and a run at `was`.
fn clear_all_of(was: &Path, new: &Path) -> std::io::Result<()> {
    for file in [was, new] {
        for file in ["", ".lock", ".old", ".held"].map(|end| with_end(file, end)) {
            if exists(&file)? {
                durable_file::remove_named(&file)?;
            }
        }
    }
    Ok(())
}

/// [`put`] of a file with the mode it has, in the folders it needs.
pub(super) fn put_into(_: &Numbered, aside: &Path, at: &Path) -> Result<(), String> {
    let mut moved = durable_file::move_where_nothing_stands(aside, at);
    if matches!(&moved, Err(CreateNewError::Io(e)) if e.kind() == ErrorKind::NotFound) {
        let folder = at.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(folder).map_err(|e| format!("{e:#}"))?;
        moved = durable_file::move_where_nothing_stands(aside, at);
    }
    moved.map_err(|e| said(&e))
}

/// The bytes of a file or a link by their digest, `None` where nothing stands or a
/// folder does.
pub(super) fn digest_at(at: &Path) -> Result<Option<String>, String> {
    let said = |e: std::io::Error| format!("{e:#}");
    let meta = match at.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if [ErrorKind::NotFound, ErrorKind::NotADirectory].contains(&e.kind()) => {
            return Ok(None)
        }
        Err(e) => return Err(said(e)),
    };
    if meta.is_dir() {
        return Ok(None);
    }
    let mut hash = Sha256::new();
    let kind = if meta.is_symlink() {
        let to = std::fs::read_link(at).map_err(said)?;
        hash.update(to.as_os_str().as_encoded_bytes());
        "link"
    } else if meta.is_file() {
        let mut file = std::fs::File::open(at).map_err(said)?;
        std::io::copy(&mut file, &mut hash).map_err(said)?;
        match is_program(&meta) {
            true => "program",
            false => "file",
        }
    } else {
        return Err("what stands there is neither a file nor a link".to_owned());
    };
    Ok(Some(format!("{kind} {:x}", hash.finalize())))
}

#[cfg(unix)]
fn is_program(meta: &std::fs::Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o100 != 0
}

#[cfg(not(unix))]
fn is_program(_: &std::fs::Metadata) -> bool {
    false
}

fn write_own(at: &Path, text: &[u8]) -> std::io::Result<()> {
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    open.open(at)?.write_all(text)
}

pub(super) fn write_copy(_: &Numbered, new: &Path, text: &[u8]) -> std::io::Result<()> {
    durable_file::outlasting_a_hold(|| std::fs::write(new, text))
}

pub(super) fn lay_lock(_: &Numbered, laid: &Path, says: &[u8]) -> std::io::Result<()> {
    make_folder_of(laid)?;
    if exists(laid)? {
        durable_file::remove_named(laid)?;
    }
    write_own(laid, says)
}

/// Move what stands at `at` to `aside`, where nothing may lie. Where nothing
/// stands an empty text says so.
pub(super) fn take_text(_: &Numbered, at: &Path, aside: &Path) -> std::io::Result<()> {
    if exists(aside)? {
        let lies = format!("a text taken before lies at {}", aside.display());
        return Err(std::io::Error::new(ErrorKind::AlreadyExists, lies));
    }
    match exists(at)? {
        true => durable_file::rename_over(at, aside),
        false => write_own(aside, b""),
    }
}

/// Lay a copy of what stands at `at` aside, over what lies there. `was` is where
/// it's made.
pub(super) fn keep_over(_: &Numbered, at: &Path, [was, aside]: [&Path; 2]) -> std::io::Result<()> {
    make_folder_of(was)?;
    let made = with_end(was, ".old");
    copy_own(at, &made)?;
    durable_file::rename_over(&made, aside)
}

pub(super) fn keep(_: &Numbered, at: &Path, aside: &Path) -> std::io::Result<()> {
    make_folder_of(aside)?;
    copy_own(at, aside)
}

/// With the time it was written: git reads a file again that is no older than
/// its index, and trusts any other.
fn copy_own(at: &Path, to: &Path) -> std::io::Result<()> {
    if exists(to)? {
        durable_file::remove_named(to)?;
    }
    std::fs::copy(at, to)?;
    let open = || std::fs::OpenOptions::new().append(true).open(to);
    let copy = durable_file::outlasting_a_hold(open)?;
    copy.set_modified(at.metadata()?.modified()?)
}

fn make_folder_of(file: &Path) -> std::io::Result<()> {
    let above = file.ancestors().skip(1);
    let missing: Vec<&Path> = above.take_while(|at| !at.exists()).collect();
    for folder in missing.into_iter().rev() {
        match std::fs::create_dir(folder) {
            Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn make_folders(_: &Numbered, nearest: &Path) -> std::io::Result<()> {
    make_folder_of(&nearest.join("in"))
}

pub(super) fn put_over(_: &Numbered, aside: &Path, at: &Path) -> std::io::Result<()> {
    give_mode_of(at, aside)?;
    durable_file::rename_over(aside, at)
}

fn give_mode_of(went: &Path, comes: &Path) -> std::io::Result<()> {
    let [went, stands] = [went.symlink_metadata()?, comes.symlink_metadata()?];
    let are_files = went.is_file() && stands.is_file();
    match !are_files || went.permissions() == stands.permissions() {
        true => Ok(()),
        false => std::fs::set_permissions(comes, went.permissions()),
    }
}

/// Move `aside` to `at`, where nothing may stand. It gets the mode of `went`,
/// the one it takes the place of.
pub(super) fn put(
    _: &Numbered,
    aside: &Path,
    at: &Path,
    went: Option<&Path>,
) -> Result<(), String> {
    went.map_or(Ok(()), |went| give_mode_of(went, aside))
        .and_then(|()| make_folder_of(at))
        .map_err(|e| format!("{e:#}"))?;
    durable_file::move_where_nothing_stands(aside, at).map_err(|e| said(&e))
}

/// Move the folder `from`, and all in it, to `to`, where nothing may stand.
pub(super) fn move_folder(_: &Numbered, from: &Path, to: &Path) -> Result<(), String> {
    durable_file::move_folder_where_nothing_stands(from, to).map_err(|e| said(&e))
}

pub(super) fn is_clone(at: &Path) -> bool {
    !matches!(exists(&crate::git::store_path_in(at)), Ok(false))
}

/// Move what lies aside at `lies` to where it's deleted.
pub(super) fn put_to_go(_: &Numbered, lies: &Path, going: &Path) -> std::io::Result<()> {
    make_folder_of(going)?;
    durable_file::rename_over(lies, going)
}

/// Delete what was moved to `going`, and before it the `record` that a store has of it,
/// which nothing leads to any more once that is gone.
pub(super) fn delete_gone(
    _: &Numbered,
    going: &Path,
    record: Option<&Path>,
) -> std::io::Result<()> {
    for at in record.into_iter().chain([going]) {
        match at.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Ok(meta) if !meta.is_dir() => {
                durable_file::outlasting_a_hold(|| std::fs::remove_file(at))?
            }
            _ => crate::workweave::delete_tree(at)?,
        }
    }
    Ok(())
}

/// Delete what a store has of a checkout that is gone.
pub(super) fn delete_record(_: &Numbered, record: &Path) -> std::io::Result<()> {
    crate::workweave::delete_tree(record)
}

pub(super) fn said(e: &CreateNewError) -> String {
    match e {
        CreateNewError::AlreadyExists => "something came to stand there".to_owned(),
        CreateNewError::Io(e) => format!("{e:#}"),
        CreateNewError::NoExclusivePublish(e) => format!("{e:#}"),
    }
}

/// The files beside `file` that are called `named` and then what `is_it` says yes to.
pub(super) fn beside(file: &Path, named: &str, is_it: &dyn Fn(&str) -> bool) -> Vec<PathBuf> {
    let all = file.parent().and_then(|folder| folder.read_dir().ok());
    let all = all.into_iter().flatten().flatten();
    let wanted = all.filter(|one| {
        let name = one.file_name();
        name.to_str()
            .and_then(|name| name.strip_prefix(named))
            .is_some_and(is_it)
    });
    wanted.map(|one| one.path()).collect()
}

/// Remove a file or a link of the writer's own.
pub(super) fn clear(_: &Numbered, file: &Path) -> std::io::Result<()> {
    match file.is_symlink() {
        true => symlink::remove(file),
        false => durable_file::remove_named(file),
    }
}

pub(super) fn rename(_: &Numbered, file: &Path, to: &Path) -> std::io::Result<()> {
    durable_file::rename_over(file, to)
}

pub(super) fn make_folder(_: &Numbered, folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)
}

/// Remove what killed runs staged in `folder` for their entries, whose names
/// don't come again.
pub(super) fn sweep(_: &Numbered, folder: &Path) {
    durable_file::sweep_temps_of(folder, "");
}

pub(super) fn publish(_: &Numbered, file: &Path, text: &[u8]) -> Result<(), CreateNewError> {
    durable_file::create_new_unforced(file, text)
}

/// The file of an entry, which its owner alone may read where it has a secret.
pub(super) fn publish_entry(
    _: &Numbered,
    file: &Path,
    text: &[u8],
    has_a_secret: bool,
) -> Result<(), CreateNewError> {
    durable_file::create_new_unforced_as(file, text, closed(has_a_secret))
}

/// [`publish_entry`] over what stands there.
pub(super) fn publish_entry_again(
    _: &Numbered,
    file: &Path,
    text: &[u8],
    has_a_secret: bool,
) -> anyhow::Result<()> {
    durable_file::replace_unforced_as(file, text, closed(has_a_secret))
}

#[cfg(unix)]
fn closed(is_closed: bool) -> Option<std::fs::Permissions> {
    is_closed.then(|| std::os::unix::fs::PermissionsExt::from_mode(0o600))
}

#[cfg(not(unix))]
fn closed(_: bool) -> Option<std::fs::Permissions> {
    None
}

pub(super) fn publish_again(_: &Numbered, file: &Path, text: &[u8]) -> anyhow::Result<()> {
    durable_file::replace_unforced(file, text)
}

pub(super) fn hold_beside(_: &Numbered, file: &Path) -> std::io::Result<Option<Running>> {
    Running::hold_beside(file)
}

/// Standard output is the command's own, which may owe it to a machine.
pub(super) fn run(_: &Numbered, tool: &Tool) -> Result<(), String> {
    let name = &tool.program;
    let found = ToolProgram::find(name).ok_or_else(|| format!("{name} isn't on PATH"))?;
    let mut runs = found.command();
    #[cfg(test)]
    crate::test_env::clear(&mut runs)
        .envs(std::env::var_os("RWV_WRITING").map(|told| ("RWV_WRITING", told)));
    let ended = runs
        .args(&tool.args)
        .current_dir(&tool.dir)
        .env_remove("RWV_WRITING")
        .stdout(crate::stdout::with_the_messages())
        .status()
        .map_err(|e| format!("{name} can't be run: {e:#}"))?;
    match ended.success() {
        true => Ok(()),
        false => Err(format!("{name} ended with {ended}")),
    }
}

pub(super) fn claim(_: &Numbered, file: &Path) -> Result<ClaimFile, ClaimError> {
    durable_file::claim(file)
}

pub(super) fn claim_telling(
    _: &Numbered,
    file: &Path,
    tells: &dyn Fn(&str),
) -> Result<ClaimFile, ClaimError> {
    durable_file::claim_telling(file, tells)
}

pub(super) fn claim_unless_held(_: &Numbered, file: &Path) -> Result<ClaimFile, ClaimError> {
    durable_file::claim_unless_held(file)
}

pub(super) fn release(_: &Numbered, claim: ClaimFile) -> std::io::Result<()> {
    claim.release()
}

#[cfg(test)]
mod tests {
    /// As scanners, indexers and editors' watchers hold one.
    #[cfg(windows)]
    #[test]
    fn a_file_held_for_a_moment_by_one_who_shares_reading_alone_is_waited_for() {
        use super::*;
        use crate::writer::effects::{Effects, Unwatched};
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x1;
        const HOLD: std::time::Duration = std::time::Duration::from_millis(300);

        type Deed<'d> = &'d dyn Fn(&Numbered, &Path, &Path) -> std::io::Result<()>;
        let deeds: [(&str, Deed<'_>); 10] = [
            ("take", &|by, at, to| take(by, at, to)),
            ("take from a checkout", &|by, at, to| {
                take_from(by, at, to, at.ancestors().nth(2).unwrap())
            }),
            ("take over what lies there", &|by, at, to| {
                std::fs::write(to, "new")?;
                take(by, to, at)
            }),
            ("rename", &|by, at, to| rename(by, at, to)),
            ("put to go", &|by, at, to| put_to_go(by, at, to)),
            ("put its folder to go", &|by, at, to| {
                put_to_go(by, at.parent().unwrap(), to)
            }),
            ("delete", &|by, at, _| delete_gone(by, at, None)),
            ("clear", &|by, at, _| clear(by, at)),
            ("write again", &|by, at, _| write_copy(by, at, b"new")),
            ("hide again", &|by, at, _| {
                let dir = at.parent().unwrap();
                fill_aside(by, dir, &dir.join("new"), dir)
            }),
        ];
        let effects = Effects::new(&Unwatched);
        let mut refused = Vec::new();
        for (name, deed) in deeds {
            let dir = crate::tempdir().unwrap();
            let at = dir.path().join("in").join(IGNORES);
            std::fs::create_dir(at.parent().unwrap()).unwrap();
            std::fs::write(&at, "old").unwrap();
            let holder = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(&at)
                .unwrap();
            let done = std::thread::scope(|threads| {
                threads.spawn(move || {
                    std::thread::sleep(HOLD);
                    drop(holder);
                });
                effects.make(name, |by| deed(by, &at, &dir.path().join("to")))
            });
            refused.extend(done.err().map(|e| format!("{name}: {e}")));
        }
        assert_eq!(refused, Vec::<String>::new());
    }
}
