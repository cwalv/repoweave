//! A checkout's files and index, read and made with git's own tools. Paths go
//! to git by its input and one after the other, never as patterns.

use super::argv::GitArg;
use super::nested::is_repository_folder;
use super::untouched::{changed_between, objects, raw_changes, whole_status, Entry};
use super::{topology, tree_entries, GitVcs};
use crate::path_spelling::native_relative;
use crate::vcs::{
    Bit, Bits, CommitId, Files, FilesOnDisk, OnDisk, Paths, Place, Places, ReadsCheckouts,
    RecordedSubmodule, Stages, Stand, SubmoduleCheckout, Tracked, Vcs, VcsError, WritesCheckouts,
};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::writer::effects::Numbered;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

const LINK: &str = "120000";
const PROGRAM: &str = "100755";

pub fn checkouts() -> &'static dyn WritesCheckouts {
    &GitVcs
}

impl ReadsCheckouts for GitVcs {
    fn brings(
        &self,
        store: &StoreAt,
        from: &Files,
        to: &Files,
    ) -> Result<BTreeMap<String, [Option<Tracked>; 2]>, VcsError> {
        let tracked = |entry: Entry| Tracked {
            mode: entry.mode,
            id: entry.id,
        };
        let changed = changed_between(&store.0, from.as_str(), to.as_str())?;
        let changed = changed.into_iter();
        Ok(changed
            .map(|(path, sides)| (path, sides.map(|side| side.map(tracked))))
            .collect())
    }

    fn has(&self, store: &StoreAt, of: &Files, paths: &BTreeSet<&str>) -> Result<Paths, VcsError> {
        let has = tree_entries(&store.0, of.as_str(), paths)?;
        let tracked = |entry: &String| {
            let mut told = entry.split(' ');
            let (mode, id) = (told.next()?.to_owned(), told.nth(1)?.to_owned());
            Some(Tracked { mode, id })
        };
        let placed = |path: &&str| ((*path).to_owned(), has.get(*path).and_then(tracked));
        Ok(paths.iter().map(placed).collect())
    }

    fn lacks(&self, store: &StoreAt, texts: &BTreeSet<&str>) -> Result<Vec<String>, VcsError> {
        let args = ["cat-file", "--batch-check=%(objecttype)"];
        let ids: String = texts.iter().map(|id| format!("{id}\n")).collect();
        let kinds = GitVcs::run_with_stdin(args, &store.0, ids.as_bytes())?;
        let kinds: Vec<&str> = kinds.lines().collect();
        if kinds.len() != texts.len() {
            let why = format!("git told {} of {} texts", kinds.len(), texts.len());
            return Err(VcsError::unreadable(&store.0, why));
        }
        let lacks = texts.iter().zip(kinds).filter(|(_, kind)| *kind != "blob");
        Ok(lacks.map(|(id, _)| (*id).to_owned()).collect())
    }

    fn stand(&self, at: &CheckoutAt, paths: &Places) -> Result<Stand, VcsError> {
        let mut stand = Stand {
            closed: closed(&at.0)?,
            ..Stand::default()
        };
        let mut noted = entries_in(&at.0, None)?;
        let mut files = FilesOnDisk::new();
        for (path, placed) in paths {
            let on_disk = at.0.join(native_relative(path)).symlink_metadata();
            let side = placed.on_disk();
            let (is_noted, conflict) = match (noted.remove(path), placed) {
                (None, Place::InConflict { .. }) => (false, None),
                (None, _) => (placed.index().is_none(), None),
                (Some(noted), Place::InConflict { stages, .. }) => {
                    (noted.stages.as_ref() == Some(stages), None)
                }
                (Some(noted), Place::Committed(Some(_))) if noted.stages.is_some() => {
                    (true, noted.stages)
                }
                (Some(noted), _) => {
                    let is = placed.index();
                    (is.is_some() && noted.entry.as_ref() == is, None)
                }
            };
            let is_submodule = matches!(placed, Place::Submodule(_));
            let makes_room = side.is_none() && !is_submodule && makes_room(&at.0, path, paths);
            let in_the_way = match placed {
                Place::Submodule(Some(_)) => None,
                Place::Submodule(None) => self.in_a_submodules_way(at, path),
                _ if makes_room => None,
                _ => self.in_the_way(at, path),
            };
            let why = if let Some(why) = in_the_way {
                why
            } else if !is_noted {
                match placed {
                    Place::Committed(_) | Place::Submodule(_) => {
                        "what is staged isn't what the commit has"
                    }
                    Place::Named(_) => "it isn't staged as the plan has it",
                    Place::InConflict { .. } => "it's no longer in conflict as it was",
                }
                .to_owned()
            } else if side.is_none() && !is_submodule && on_disk.is_ok() && !makes_room {
                "a file that git doesn't track stands there".to_owned()
            } else {
                files.extend(side.map(|side| (path.clone(), Some(side))));
                stand
                    .conflicts
                    .extend(conflict.map(|of| (path.clone(), of)));
                continue;
            };
            stand.differ.insert(path.clone(), why);
        }
        for path in changed_since(&at.0, &files)? {
            stand.conflicts.remove(&path);
            let why = "it was changed or removed".to_owned();
            stand.differ.insert(path, why);
        }
        Ok(stand)
    }

    fn bits(&self, at: &CheckoutAt) -> Result<Bits, VcsError> {
        let mut bits = Bits {
            closed: closed(&at.0)?,
            ..Bits::default()
        };
        let mut hidden = BTreeSet::new();
        for (path, noted) in entries_in(&at.0, None)? {
            if path.contains(char::REPLACEMENT_CHARACTER) {
                let why = format!("rwv can't write a name that isn't UTF-8: {path}");
                bits.closed.get_or_insert(why);
                continue;
            }
            let file = at.0.join(native_relative(&path));
            let unread = |e| VcsError::unreadable(&file, format!("{e:#}"));
            if let Some(bit) = Bit::of(&file).map_err(unread)? {
                if noted.assumed {
                    hidden.insert(path.clone());
                }
                bits.files.insert(path, bit);
            }
        }
        // Read after them, so that a later save shows in one or the other.
        for path in edited_in(&at.0)?.into_iter().chain(hidden) {
            if let Some(bit) = bits.files.get_mut(&path) {
                bit.edited = true;
            }
        }
        Ok(bits)
    }

    fn in_the_way(&self, at: &CheckoutAt, path: &str) -> Option<String> {
        let at = at.0.join(native_relative(path));
        let above = above_in_the_way(&at, path);
        above.or_else(|| match at.symlink_metadata() {
            Ok(there) if there.is_dir() => Some(match is_repository_folder(&at) {
                true => format!("{} is a repository", at.display()),
                false => format!("{} is a folder", at.display()),
            }),
            _ => None,
        })
    }

    fn in_a_submodules_way(&self, at: &CheckoutAt, path: &str) -> Option<String> {
        let at = at.0.join(native_relative(path));
        let above = above_in_the_way(&at, path);
        above.or_else(|| {
            let there = at.symlink_metadata().ok()?;
            (!there.is_dir()).then(|| format!("{} is no folder", at.display()))
        })
    }

    fn submodule_stays(
        &self,
        at: &CheckoutAt,
        path: &str,
        to: Option<&Tracked>,
    ) -> Result<Option<String>, VcsError> {
        let folder = at.0.join(native_relative(path));
        let is_empty = std::fs::read_dir(&folder).map_or(true, |mut all| all.next().is_none());
        if is_empty {
            return Ok(None);
        }
        let Some(to) = to else {
            let why = "the submodule's folder stays as it is, and git no longer tracks it";
            return Ok(Some(why.to_owned()));
        };
        if !is_repository_folder(&folder) {
            let why = "what stands in the submodule's folder isn't its checkout, and git status \
                       doesn't show it";
            return Ok(Some(why.to_owned()));
        }
        let unread = |e| VcsError::unreadable(&at.0, format!("{path} is recorded at {e:#}"));
        let recorded = RecordedSubmodule {
            name: path.to_owned(),
            path: path.to_owned(),
            commit: CommitId::parse(&to.id).map_err(unread)?,
            checkout: SubmoduleCheckout::Wanted,
        };
        let store = self.open_store(&at.0)?;
        let Some(nested) = store.nested() else {
            return Ok(None);
        };
        let stands = nested.standing(&at.0, &recorded)?;
        Ok(stands.map(|stands| format!("the submodule stays where it stands, {stands}")))
    }
}

/// What a file or a folder at `at`, which its checkout calls `path`, would be
/// written into.
fn above_in_the_way(at: &Path, path: &str) -> Option<String> {
    let depth = path.matches('/').count();
    let above: Vec<&Path> = at.ancestors().skip(1).take(depth).collect();
    for above in above.into_iter().rev() {
        let there = above.symlink_metadata().ok()?;
        let named = above.display();
        if is_repository_folder(above) {
            return Some(format!("{named} is a repository"));
        }
        if !there.is_dir() {
            return Some(format!("{named} is no folder"));
        }
    }
    None
}

impl WritesCheckouts for GitVcs {
    fn index_of(&self, at: &CheckoutAt) -> Result<PathBuf, VcsError> {
        Ok(topology::of(&at.0)?.git_dir.join("index"))
    }

    fn lay(
        &self,
        _: &Numbered,
        at: &CheckoutAt,
        to: &CommitId,
        files: &FilesOnDisk,
        folder: &Path,
    ) -> Result<String, VcsError> {
        let index = OfItsOwn::with(&at.0, files)?;
        let (by_git, to_the_byte) = apart(files);
        let inside = folder.strip_prefix(&at.0).unwrap_or(folder);
        let inside = GitArg::from_path(inside, "folder")?;
        let inside = inside.as_str().replace(std::path::MAIN_SEPARATOR, "/");
        // Else git goes by the attributes of the commit the files stand at.
        let attributes = format!("--attr-source={to}");
        let prefix = format!("--prefix={inside}/");
        let args = [&attributes, "checkout-index", "-z", "--stdin", &prefix];
        let names: String = by_git.keys().map(|path| format!("{path}\0")).collect();
        let own = GitArg::from_path(&index.at, "index")?;
        let env = [("GIT_INDEX_FILE", own.as_str())];
        let (_, said) = GitVcs::run_heard(&args, &at.0, names.as_bytes(), &env)?;
        for (path, text) in stored(&at.0, &to_the_byte)? {
            let new = folder.join(native_relative(path));
            write_new(&new, &text, to_the_byte[path].mode == PROGRAM)
                .map_err(|e| VcsError::io(format!("failed to write {}", new.display()), e))?;
        }
        Ok(said)
    }

    fn recorded_of(
        &self,
        at: &CheckoutAt,
        to: &CommitId,
        path: &str,
        laid: &Path,
    ) -> Result<String, VcsError> {
        let attributes = format!("--attr-source={to}");
        let path = format!("--path={path}");
        let laid = GitArg::from_path(laid, "file")?;
        let args = [&attributes, "hash-object", &path, "--", laid.as_str()];
        Ok(GitVcs::run(args, &at.0)?.trim_end().to_owned())
    }

    fn note_in(
        &self,
        _: &Numbered,
        at: &CheckoutAt,
        paths: &Places,
        index: &Path,
    ) -> Result<(), VcsError> {
        let marked = entries_in(&at.0, Some(index))?;
        let is_there = |of: &Place| of.index().is_some();
        let marked = marked
            .iter()
            .filter(|(path, noted)| noted.assumed && paths.get(*path).is_some_and(is_there));
        let marked: String = marked.map(|(path, _)| format!("{path}\0")).collect();
        note(&at.0, paths, index)?;
        if !marked.is_empty() {
            let args = ["update-index", "--assume-unchanged", "-z", "--stdin"];
            in_index(&args, &at.0, marked.as_bytes(), index)?;
        }
        Ok(())
    }

    fn refresh(&self, _: &Numbered, at: &CheckoutAt, index: &Path) -> Result<(), VcsError> {
        // One whose filter fails here stays unknown to the index, and its file
        // is no other for that.
        match refresh(&at.0, index) {
            Err(VcsError::Failed { ran: true, .. }) => Ok(()),
            refreshed => refreshed,
        }
    }
}

/// Whether all that stands where a file comes to `path` goes with the same plan,
/// which has it in `paths`: a file above it, or a folder of nothing else.
fn makes_room(root: &Path, path: &str, paths: &Places) -> bool {
    let goes = |path: &str| paths.get(path).is_some_and(|is| is.file().is_some());
    let mut above = path.match_indices('/').map(|(end, _)| &path[..end]);
    above.any(goes) || has_only(&root.join(native_relative(path)), path, &goes)
}

/// Whether the folder at `at`, called `named`, has files and each of them
/// `goes`. One that has an empty folder in it hasn't.
fn has_only(at: &Path, named: &str, goes: &impl Fn(&str) -> bool) -> bool {
    let is_folder = at.symlink_metadata().is_ok_and(|meta| meta.is_dir());
    if !is_folder || is_repository_folder(at) {
        return false;
    }
    let goes_too = |entry: &std::fs::DirEntry| {
        let within = format!("{named}/{}", entry.file_name().to_string_lossy());
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => has_only(&entry.path(), &within, goes),
            Ok(_) => goes(&within),
            Err(_) => false,
        }
    };
    let entries = std::fs::read_dir(at).and_then(Iterator::collect::<std::io::Result<Vec<_>>>);
    entries.is_ok_and(|entries| !entries.is_empty() && entries.iter().all(goes_too))
}

/// What git makes of a checkout that rwv doesn't write in yet, or that is in
/// the middle of something of a person's.
fn closed(dir: &Path) -> Result<Option<String>, VcsError> {
    if GitVcs.mid_op(dir).is_some() {
        return Ok(Some("a git operation is stopped there".to_owned()));
    }
    let settings = GitVcs::run_bytes_in(&["config", "--list", "-z"], dir, &[], &[])?;
    let settings = String::from_utf8_lossy(&settings).into_owned();
    for setting in settings.split('\0') {
        let (key, value) = setting.split_once('\n').unwrap_or((setting, "true"));
        let is_off = ["false", "no", "off", "0", ""].contains(&value.to_lowercase().as_str());
        let promised = key.starts_with("remote.") && key.ends_with(".promisor");
        if key == "core.sparsecheckout" && !is_off {
            return Ok(Some(
                "it's sparse, and rwv can't write in one yet".to_owned(),
            ));
        }
        if key == "extensions.partialclone" || promised && !is_off {
            let why = "its clone is a partial one, and rwv can't write in one yet";
            return Ok(Some(why.to_owned()));
        }
    }
    Ok(None)
}

/// What an index has of a path. `entry` is `None` where it is in conflict, or
/// a sparse checkout leaves it out.
pub(super) struct Noted {
    pub(super) entry: Option<Tracked>,
    stages: Option<Stages>,
    assumed: bool,
}

pub(super) fn entries_in(
    dir: &Path,
    index: Option<&Path>,
) -> Result<BTreeMap<String, Noted>, VcsError> {
    let args = ["ls-files", "-s", "-v", "-z"];
    let printed = match index {
        Some(index) => in_index(&args, dir, &[], index)?,
        None => GitVcs::run_bytes_in(&args, dir, &[], &[])?,
    };
    let mut entries = BTreeMap::new();
    for line in printed.split(|b| *b == 0).filter(|line| !line.is_empty()) {
        let line = String::from_utf8_lossy(line);
        let unread = || VcsError::unreadable(dir, format!("git lists {line:?} in its index"));
        let (told, path) = line.split_once('\t').ok_or_else(unread)?;
        let told: Vec<&str> = told.split(' ').collect();
        let [tag, mode, id, stage] = told[..] else {
            return Err(unread());
        };
        let tracked = Tracked {
            mode: mode.to_owned(),
            id: id.to_owned(),
        };
        let noted = entries.entry(path.to_owned()).or_insert_with(|| Noted {
            entry: None,
            stages: None,
            assumed: tag.chars().all(char::is_lowercase),
        });
        match stage {
            "0" => noted.entry = (!tag.eq_ignore_ascii_case("s")).then_some(tracked),
            _ => {
                let stage: usize = stage.parse().map_err(|_| unread())?;
                let stages = noted.stages.get_or_insert_default();
                *stages.get_mut(stage - 1).ok_or_else(unread)? = Some(tracked);
            }
        }
    }
    Ok(entries)
}

/// The tracked paths that differ from the commit, in the index or in the file.
fn edited_in(dir: &Path) -> Result<Vec<String>, VcsError> {
    let args = [
        "status",
        "--porcelain",
        "-z",
        "--no-renames",
        "--untracked-files=no",
        "--ignore-submodules=all",
    ];
    let printed = whole_status(&args, dir)?;
    let changed = printed.split(|b| *b == 0).filter_map(|line| line.get(3..));
    Ok(changed
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}

/// The files that git writes and compares, and those that are what is stored to
/// the byte. Of a link git changes nothing either.
fn apart(files: &FilesOnDisk) -> (FilesOnDisk, BTreeMap<&str, &Tracked>) {
    let (mut by_git, mut to_the_byte) = (FilesOnDisk::new(), BTreeMap::new());
    for (path, file) in files {
        match file {
            Some(OnDisk::Bytes(text)) if text.mode != LINK => {
                to_the_byte.insert(path.as_str(), text);
            }
            Some(_) => drop(by_git.insert(path.clone(), file.clone())),
            None => {}
        }
    }
    (by_git, to_the_byte)
}

/// Each of `files` with its text.
fn stored<'f>(
    dir: &Path,
    files: &BTreeMap<&'f str, &Tracked>,
) -> Result<Vec<(&'f str, Vec<u8>)>, VcsError> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&str> = files.values().map(|text| text.id.as_str()).collect();
    let texts = objects(dir, &ids, |_, content| {
        let mut text = Vec::new();
        content.read_to_end(&mut text)?;
        Ok(text)
    })?;
    let of_each = files.iter().zip(texts).map(|((path, is), text)| {
        let lost = || VcsError::unreadable(dir, format!("the text {} of {path} is gone", is.id));
        Ok((*path, text.ok_or_else(lost)?))
    });
    of_each.collect()
}

/// As open as git makes one.
fn write_new(at: &Path, text: &[u8], is_program: bool) -> std::io::Result<()> {
    if let Some(folder) = at.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, if is_program { 0o777 } else { 0o666 });
    #[cfg(not(unix))]
    let _ = is_program;
    open.open(at)?.write_all(text)
}

/// Those of `files` whose file isn't what it's to be.
fn changed_since(dir: &Path, files: &FilesOnDisk) -> Result<Vec<String>, VcsError> {
    let (by_git, to_the_byte) = apart(files);
    let mut changed = changed_by_git(dir, &by_git)?;
    changed.extend(changed_to_the_byte(dir, &to_the_byte)?);
    Ok(changed)
}

/// Whether one is a program is git's to say, since a disk may not know. An index
/// that was never refreshed has git tell that and run no filter.
fn changed_to_the_byte(
    dir: &Path,
    files: &BTreeMap<&str, &Tracked>,
) -> Result<Vec<String>, VcsError> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let recorded = |(path, text): (&&str, &&Tracked)| {
        let file = OnDisk::Recorded((*text).clone());
        ((*path).to_owned(), Some(file))
    };
    let index = OfItsOwn::with(dir, &files.iter().map(recorded).collect())?;
    let args = ["diff-files", "--raw", "--no-abbrev", "-z"];
    let told = raw_changes(&args, dir, &index.git(&args, dir, &[])?)?;
    let has_its_mode = |path: &str| match told.get(path) {
        Some([was, is]) => {
            let mode = |of: &Option<Entry>| of.as_ref().map(|of| of.mode.clone());
            mode(was) == mode(is)
        }
        None => true,
    };
    let mut changed = Vec::new();
    for (path, text) in stored(dir, files)? {
        let at = dir.join(native_relative(path));
        let is_as_stored = has_its_mode(path)
            && match std::fs::read(&at) {
                Ok(stands) => stands == text,
                Err(e) if e.kind() == ErrorKind::NotFound => false,
                Err(e) => {
                    return Err(VcsError::io(format!("failed to read {}", at.display()), e));
                }
            };
        if !is_as_stored {
            changed.push(path.to_owned());
        }
    }
    Ok(changed)
}

/// Those that git finds changed. An index that has nothing but `files` knows no
/// stat and no mark, so git reads each.
fn changed_by_git(dir: &Path, files: &FilesOnDisk) -> Result<Vec<String>, VcsError> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let index = OfItsOwn::with(dir, files)?;
    refresh(dir, &index.at)?;
    let args = ["diff-files", "--name-only", "-z"];
    let changed = index.git(&args, dir, &[])?;
    let changed = changed.split(|b| *b == 0).filter(|path| !path.is_empty());
    Ok(changed
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}

/// Git fails here only where it can't tell, such as by a filter that fails.
fn refresh(dir: &Path, index: &Path) -> Result<(), VcsError> {
    let args = ["update-index", "-q", "--unmerged", "--refresh"];
    in_index(&args, dir, &[], index).map(|_| ())
}

fn note(dir: &Path, paths: &Places, index: &Path) -> Result<(), VcsError> {
    let any = paths
        .values()
        .flat_map(|side| side.stages().into_iter().flatten().flatten())
        .chain(paths.values().filter_map(Place::index));
    let nothing = "0".repeat(any.map(|side| side.id.len()).next().unwrap_or(40));
    let goes = paths.iter().filter(|(_, side)| side.index().is_none());
    // A name that goes makes room for one below it, and an entry for stages.
    let goes = goes.map(|(path, _)| format!("0 {nothing}\t{path}\0"));
    let comes = paths.iter().flat_map(|(path, side)| {
        let entry = |stage: usize, of: &Tracked| {
            let Tracked { mode, id } = of;
            format!("{mode} {id} {stage}\t{path}\0")
        };
        match side.stages() {
            Some(stages) => (1..)
                .zip(stages)
                .filter_map(|(n, of)| Some(entry(n, of.as_ref()?)))
                .collect(),
            None => Vec::from_iter(side.index().map(|of| entry(0, of))),
        }
    });
    let lines: String = goes.chain(comes).collect();
    let args = ["update-index", "-z", "--index-info"];
    in_index(&args, dir, lines.as_bytes(), index).map(|_| ())
}

pub(super) fn in_index(
    args: &[&str],
    dir: &Path,
    input: &[u8],
    index: &Path,
) -> Result<Vec<u8>, VcsError> {
    let index = GitArg::from_path(index, "index")?;
    GitVcs::run_bytes_in(args, dir, input, &[("GIT_INDEX_FILE", index.as_str())])
}

/// An index of some paths alone, outside every repository.
struct OfItsOwn {
    at: PathBuf,
    _folder: tempfile::TempDir,
}

impl OfItsOwn {
    fn with(dir: &Path, files: &FilesOnDisk) -> Result<Self, VcsError> {
        let folder = tempfile::TempDir::new_in(std::env::temp_dir())
            .map_err(|e| VcsError::io("failed to make a temporary folder".to_owned(), e))?;
        let index = Self {
            at: folder.path().join("index"),
            _folder: folder,
        };
        let committed = |(path, file): (&String, &Option<OnDisk>)| {
            let text = file.as_ref().map(OnDisk::text);
            (path.clone(), Place::Committed(text.cloned()))
        };
        note(dir, &files.iter().map(committed).collect(), &index.at)?;
        Ok(index)
    }

    fn git(&self, args: &[&str], dir: &Path, input: &[u8]) -> Result<Vec<u8>, VcsError> {
        in_index(args, dir, input, &self.at)
    }
}
