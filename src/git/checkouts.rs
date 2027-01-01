//! A checkout's files and index, read and made with git's own tools. Paths go
//! to git by its input and one after the other, never as patterns.

use super::argv::{Argv, GitArg, FETCHES_NOTHING};
use super::bracket::CheckoutHold;
use super::nested::{holds_a_repository, is_repository_folder};
use super::partial;
use super::stopped;
use super::submodules;
use super::untouched::{changed_between, objects, whole_status, Entry};
use super::{git_dir_link, is_file_of_mode, topology, GitVcs};
use crate::path_spelling::CanonicalPath;
use crate::tree_path::{NoSuchName, TreePath};
use crate::vcs::{
    Bit, Bits, CommitId, Files, FilesOnDisk, Forget, HeldCheckout, Lacks, Looks, Midst, OnDisk,
    Paths, Place, Places, ReadsCheckouts, Stages, Stand, Start, SubmoduleAt, Tracked, VcsError,
    Wanted, WritesCheckouts,
};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::workspace::quoted;
use crate::writer::effects::Numbered;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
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
    ) -> Result<BTreeMap<TreePath, [Option<Tracked>; 2]>, VcsError> {
        let tracked = |entry: Entry| Tracked {
            mode: entry.mode,
            id: entry.id,
        };
        if from == to {
            return Ok(BTreeMap::new());
        }
        let changed = changed_between(&store.0, from.as_str(), to.as_str())?;
        let changed = changed.into_iter();
        Ok(changed
            .map(|(path, sides)| (path, sides.map(|side| side.map(tracked))))
            .collect())
    }

    fn changed_by(
        &self,
        store: &StoreAt,
        commit: &CommitId,
    ) -> Result<BTreeSet<TreePath>, VcsError> {
        let args = [
            "diff-tree",
            "-r",
            "-z",
            "--root",
            "--name-only",
            "--no-commit-id",
            "--no-renames",
            "--diff-merges=first-parent",
            "--ignore-submodules=none",
            commit.as_str(),
        ];
        let changed = git(&args, &store.0, &[])?;
        let changed = changed.split(|b| *b == 0).filter(|path| !path.is_empty());
        Ok(changed.map(TreePath::of_bytes).collect())
    }

    fn has(
        &self,
        store: &StoreAt,
        of: &Files,
        paths: &BTreeSet<&TreePath>,
    ) -> Result<Paths, VcsError> {
        let mut has: Paths = paths
            .iter()
            .map(|path| (TreePath::clone(path), None))
            .collect();
        has.extend(files_of(store, of, |path| paths.contains(path))?);
        Ok(has)
    }

    fn all(&self, store: &StoreAt, of: &Files) -> Result<Paths, VcsError> {
        files_of(store, of, |_| true)
    }

    fn left_out(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<BTreeSet<TreePath>, VcsError> {
        if paths.is_empty() || !is_sparse(&at.0, &topology::of(&at.0)?.git_dir)? {
            return Ok(BTreeSet::new());
        }
        outside_the_rules(&at.0, paths)
    }

    fn why_left_out(&self, at: &CheckoutAt, path: &TreePath, by_rule: bool) -> String {
        let named = |path: &TreePath| quoted(Path::new(&path.to_lossy()));
        let dir = quoted(&at.0);
        match by_rule {
            true => format!(
                "this sparse checkout leaves it out. To have its folder too: git -C {dir} \
                 sparse-checkout add {}",
                named(&path.above().last().unwrap_or_else(|| path.clone()))
            ),
            false => format!(
                "git is told that it's left out here (skip-worktree). To take that back: git -C \
                 {dir} update-index --no-skip-worktree -- {}",
                named(path)
            ),
        }
    }

    fn stand_outside(&self, at: &CheckoutAt) -> Result<BTreeMap<TreePath, Tracked>, VcsError> {
        if !is_sparse(&at.0, &topology::of(&at.0)?.git_dir)? {
            return Ok(BTreeMap::new());
        }
        let is_there = |(path, noted): (TreePath, Noted)| {
            let entry = noted.entry.filter(|entry| !entry.is_submodule());
            // What git was told to take for unchanged may be edited all the same.
            entry.filter(|_| !noted.assumed).map(|entry| (path, entry))
        };
        let entries = entries_in(&at.0, None)?.into_iter();
        let mut stand: BTreeMap<_, _> = entries.filter_map(is_there).collect();
        let outside = self.left_out(at, &stand.keys().cloned().collect())?;
        stand.retain(|path, _| outside.contains(path));
        if !stand.is_empty() {
            for edited in edited_in(&at.0)? {
                stand.remove(&edited);
            }
        }
        Ok(stand)
    }

    fn is_partial(&self, store: &StoreAt) -> Result<bool, VcsError> {
        partial::is_partial(&store.0)
    }

    fn lacks_for(&self, store: &StoreAt, wanted: &Wanted) -> Result<Lacks, VcsError> {
        partial::lacks_for(store, wanted)
    }

    fn gets_folders(&self, store: &StoreAt, sides: &[Files]) -> Result<Option<String>, VcsError> {
        partial::gets_folders(store, sides)
    }

    fn lacks(&self, store: &StoreAt, texts: &BTreeSet<&str>) -> Result<Vec<String>, VcsError> {
        let args = ["cat-file", "--batch-check=%(objecttype)"];
        let ids: String = texts.iter().map(|id| format!("{id}\n")).collect();
        let kinds = git(&args, &store.0, ids.as_bytes())?;
        let kinds: Vec<&[u8]> = kinds.split_inclusive(|b| *b == b'\n').collect();
        if kinds.len() != texts.len() {
            let why = format!("git told {} of {} texts", kinds.len(), texts.len());
            return Err(VcsError::unreadable(&store.0, why));
        }
        let lacks = texts
            .iter()
            .zip(kinds)
            .filter(|(_, kind)| kind.ends_with(b" missing\n"));
        Ok(lacks.map(|(id, _)| (*id).to_owned()).collect())
    }

    fn tracked(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<BTreeSet<TreePath>, VcsError> {
        let args = ["ls-files", "-z", "--with-tree=HEAD"];
        let listed = git(&args, &at.0, &[])?;
        Ok(listed_among(paths, &listed))
    }

    fn passed_over(
        &self,
        at: &CheckoutAt,
        paths: &BTreeSet<TreePath>,
    ) -> Result<BTreeSet<TreePath>, VcsError> {
        const NONE_OF_THEM: i32 = 1;
        let args = ["check-ignore", "-z", "--stdin"];
        let told = GitVcs::run_fed(&args, &at.0, &listed(paths.iter()), &FETCHES_NOTHING)?;
        match told.status.success() || told.status.code() == Some(NONE_OF_THEM) {
            true => Ok(listed_among(paths, &told.stdout)),
            false => {
                let said = String::from_utf8_lossy(&told.stderr).into_owned();
                let args = args.map(str::to_owned).to_vec();
                Err(VcsError::command_failed(args, &at.0, said))
            }
        }
    }

    fn is_as_written(
        &self,
        at: &CheckoutAt,
        path: &TreePath,
        text: &Tracked,
        to: &CommitId,
    ) -> Result<bool, VcsError> {
        if text.mode == LINK {
            return Ok(true);
        }
        let io = |e| VcsError::io(format!("failed to read {path}"), e);
        let file = at.0.join(path.on_disk().map_err(|why| io(why.into()))?);
        let stands = std::fs::read(file).map_err(io)?;
        let attributes = format!("--attr-source={to}");
        let args = [&attributes, "cat-file", "--batch", "--filters", "-z"];
        let asked = [text.id.as_bytes(), b" ", path.as_bytes(), b"\0"].concat();
        let printed = git(&args, &at.0, &asked)?;
        let mut told = printed.splitn(2, |b| *b == b'\n').skip(1);
        let written = told.next().and_then(|text| text.strip_suffix(b"\n"));
        Ok(written == Some(&stands[..]))
    }

    fn stand(&self, at: &CheckoutAt, paths: &Places) -> Result<Stand, VcsError> {
        let closed = is_stopped(&at.0);
        self.stand_by(at, paths, closed, entries_in(&at.0, None)?)
    }

    fn keeps_from_switching(&self, at: &CheckoutAt) -> Result<Option<String>, VcsError> {
        match stopped_in(at) {
            Some(why) => Ok(Some(why)),
            None => Ok(in_conflict_in(&entries_in(&at.0, None)?)),
        }
    }

    fn stand_to_switch(
        &self,
        at: &CheckoutAt,
        paths: &Places,
    ) -> Result<(Option<String>, Result<Stand, VcsError>), VcsError> {
        let (closed, stopped) = (is_stopped(&at.0), stopped_in(at));
        let noted = entries_in(&at.0, None)?;
        let keeps = stopped.or_else(|| in_conflict_in(&noted));
        Ok((keeps, self.stand_by(at, paths, closed, noted)))
    }

    fn midst(&self, at: &CheckoutAt, looks: &Looks) -> Result<Midst, VcsError> {
        stopped::midst(&at.0, looks)
    }

    fn has_taken_in(&self, it: &Start, tip: &CommitId) -> Result<bool, VcsError> {
        stopped::has_taken_in(it, tip)
    }

    fn bits(&self, at: &CheckoutAt) -> Result<Bits, VcsError> {
        let mut bits = Bits {
            closed: is_stopped(&at.0),
            ..Bits::default()
        };
        let mut hidden = BTreeSet::new();
        for (path, noted) in entries_in(&at.0, None)? {
            let Ok(named) = path.on_disk() else {
                continue;
            };
            let file = at.0.join(named);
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

    fn in_the_way(&self, at: &CheckoutAt, path: &TreePath) -> Option<String> {
        let at = at.0.join(path.on_disk().ok()?);
        let above = above_in_the_way(&at, path);
        above.or_else(|| is_a_folder(&at))
    }

    fn in_a_submodules_way(&self, at: &CheckoutAt, path: &TreePath) -> Option<String> {
        let at = match path.on_disk() {
            Ok(path) => at.0.join(path),
            Err(why) => return Some(why.to_string()),
        };
        let above = above_in_the_way(&at, path);
        above.or_else(|| {
            let there = at.symlink_metadata().ok()?;
            (!there.is_dir()).then(|| format!("{} is no folder", at.display()))
        })
    }

    fn submodule_at(
        &self,
        at: &CheckoutAt,
        path: &TreePath,
        to: Option<&Tracked>,
    ) -> Result<SubmoduleAt, VcsError> {
        let Ok(folder) = path.on_disk() else {
            return Ok(SubmoduleAt::Nothing);
        };
        let folder = at.0.join(folder);
        let is_empty = std::fs::read_dir(&folder).map_or(true, |mut all| all.next().is_none());
        if is_empty {
            return Ok(SubmoduleAt::Nothing);
        }
        let Some(to) = to else {
            let why = "the submodule's folder stays as it is, and git no longer tracks it";
            return Ok(SubmoduleAt::Apart(why.to_owned()));
        };
        if !is_repository_folder(&folder) {
            let why = "what stands in the submodule's folder isn't its checkout, and git status \
                       doesn't show it";
            return Ok(SubmoduleAt::Apart(why.to_owned()));
        }
        let unread = |e| VcsError::unreadable(&at.0, format!("{path} is recorded at {e:#}"));
        let commit = CommitId::parse(&to.id).map_err(unread)?;
        if !submodules::is_to_be_updated(&at.0, path)? {
            return Ok(SubmoduleAt::Nothing);
        }
        submodules::behind(&folder, commit)
            .map(|it| it.map_or(SubmoduleAt::Nothing, SubmoduleAt::Behind))
    }
}

impl GitVcs {
    /// As [`stand`](ReadsCheckouts::stand), of an index that has `noted`.
    fn stand_by(
        &self,
        at: &CheckoutAt,
        paths: &Places,
        closed: Option<String>,
        mut noted: BTreeMap<TreePath, Noted>,
    ) -> Result<Stand, VcsError> {
        let mut stand = Stand {
            closed,
            ..Stand::default()
        };
        let mut files = FilesOnDisk::new();
        let mut above = BTreeMap::new();
        for (path, placed) in paths {
            let stands = path
                .on_disk()
                .is_ok_and(|path| at.0.join(path).symlink_metadata().is_ok());
            let side = placed.on_disk();
            let noted = noted.remove(path);
            let left_out = noted.as_ref().and_then(|noted| noted.left_out.clone());
            let is_marked = left_out.is_some() && left_out.as_ref() == placed.index();
            let (is_noted, conflict) = match (noted, placed) {
                (None, Place::InConflict { .. }) => (false, None),
                (None, _) => (placed.index().is_none(), None),
                (Some(noted), Place::InConflict { stages, .. }) => {
                    (noted.stages.as_ref() == Some(stages), None)
                }
                (Some(noted), Place::Committed(Some(_))) if noted.stages.is_some() => {
                    (true, noted.stages)
                }
                (Some(_), Place::LeftOut(_)) => (is_marked, None),
                (Some(noted), _) => {
                    let is = placed.index();
                    (is.is_some() && noted.entry.as_ref() == is, None)
                }
            };
            let is_submodule = placed.is_a_submodules();
            let makes_room = side.is_none() && !is_submodule && makes_room(&at.0, path, paths);
            let in_the_way = match placed {
                Place::Submodule(Some(_)) => None,
                _ if is_submodule => self.in_a_submodules_way(at, path),
                _ if makes_room => None,
                _ => path.on_disk().ok().and_then(|named| {
                    let file = at.0.join(named);
                    let folder = file.parent().map(Path::to_path_buf);
                    let above = above.entry(folder);
                    let above = above.or_insert_with(|| above_in_the_way(&file, path));
                    above.clone().or_else(|| is_a_folder(&file))
                }),
            };
            let why = if let Some(why) = in_the_way {
                why
            } else if is_marked && stands && !is_submodule {
                "git is told that it's left out here, and a file stands there".to_owned()
            } else if is_marked {
                if !matches!(placed, Place::LeftOut(_)) {
                    stand.left_out.insert(path.clone());
                }
                continue;
            } else if !is_noted {
                match placed {
                    Place::Committed(_) | Place::Submodule(_) => format!(
                        "it has something staged that isn't committed yet. To look at it: git -C \
                         {} diff --cached -- {}",
                        quoted(&at.0),
                        quoted(Path::new(&path.to_lossy()))
                    ),
                    Place::Named(_) => "it isn't staged as the plan has it".to_owned(),
                    Place::LeftOut(_) => "git no longer leaves it out as it did".to_owned(),
                    Place::InConflict { .. } => "it's no longer in conflict as it was".to_owned(),
                }
            } else if side.is_none() && !is_submodule && stands && !makes_room {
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
}

/// Those of `paths` that git `listed`.
fn listed_among(paths: &BTreeSet<TreePath>, listed: &[u8]) -> BTreeSet<TreePath> {
    let listed = listed.split(|b| *b == 0).map(TreePath::of_bytes);
    listed.filter(|path| paths.contains(path)).collect()
}

fn is_a_folder(at: &Path) -> Option<String> {
    let there = at.symlink_metadata().ok()?;
    there.is_dir().then(|| match holds_a_repository(at) {
        true => format!("{} is a repository", at.display()),
        false => format!("{} is a folder", at.display()),
    })
}

/// What a file or a folder at `at`, which its checkout calls `path`, would be
/// written into.
fn above_in_the_way(at: &Path, path: &TreePath) -> Option<String> {
    let depth = path.above().count();
    let above: Vec<&Path> = at.ancestors().skip(1).take(depth).collect();
    for above in above.into_iter().rev() {
        let there = above.symlink_metadata().ok()?;
        let named = above.display();
        if !there.is_dir() {
            return Some(format!("{named} is no folder"));
        }
        if holds_a_repository(above) {
            return Some(format!("{named} is a repository"));
        }
    }
    None
}

impl WritesCheckouts for GitVcs {
    fn bring_over(
        &self,
        _: &Numbered,
        store: &StoreAt,
        from: &StoreAt,
        commit: &CommitId,
    ) -> Result<(), VcsError> {
        submodules::bring_over(&store.0, &from.0, commit)
    }

    fn fetch_texts(
        &self,
        _: &Numbered,
        store: &StoreAt,
        texts: &BTreeSet<String>,
    ) -> Result<(), VcsError> {
        partial::fetch(&store.0, texts)
    }

    fn hold(
        &self,
        _: &Numbered,
        all: &BTreeSet<CheckoutAt>,
    ) -> Result<Vec<HeldCheckout>, VcsError> {
        // By its own folder: a second hold of one, by another spelling, would be refused.
        let stand = all.iter().filter_map(|CheckoutAt(dir)| {
            let private_dir = CanonicalPath::of(git_dir_link(dir)?.git_dir());
            let stands = private_dir.as_path().is_dir();
            stands.then_some((private_dir, dir))
        });
        let stand: BTreeMap<_, _> = stand.collect();
        let held = stand.into_iter().map(|(private_dir, dir)| {
            let hold = CheckoutHold::take_now(dir, private_dir.as_path())?;
            let _hold = Box::new(hold);
            Ok(HeldCheckout { private_dir, _hold })
        });
        held.collect()
    }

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
        if files.is_empty() {
            return Ok(String::new());
        }
        let index = OfItsOwn::with(&at.0, files)?;
        let (by_git, to_the_byte) = apart(files);
        let inside = folder.strip_prefix(&at.0).unwrap_or(folder);
        let inside = GitArg::from_path(inside, "folder")?;
        let inside = inside.as_str().replace(std::path::MAIN_SEPARATOR, "/");
        // Else git goes by the attributes of the commit the files stand at.
        let attributes = format!("--attr-source={to}");
        let prefix = format!("--prefix={inside}/");
        let workers = workers_for(by_git.len(), &at.0);
        let lays = ["checkout-index", "-z", "--stdin", &prefix];
        let said_first = [attributes.as_str()].into_iter();
        let args = said_first.chain(workers.iter().map(String::as_str));
        let args: Vec<&str> = args.chain(lays).collect();
        let names = listed(by_git.keys());
        let own = GitArg::from_path(&index.at, "index")?;
        let env = [("GIT_INDEX_FILE", own.as_str())];
        let (_, said) = heard(&args, &at.0, &names, &env)?;
        for (path, text) in stored(&at.0, &to_the_byte)? {
            let io = |e| VcsError::io(format!("failed to write {path}"), e);
            let new = folder.join(path.on_disk().map_err(|why| io(why.into()))?);
            write_new(&new, &text, to_the_byte[path].mode == PROGRAM).map_err(io)?;
        }
        Ok(said)
    }

    fn recorded_of(
        &self,
        at: &CheckoutAt,
        to: &CommitId,
        path: &TreePath,
        laid: &Path,
    ) -> Result<String, VcsError> {
        let args = [&format!("--attr-source={to}"), "hash-object"];
        let args = Argv::from(args).recorded("--path=", path.as_bytes());
        let io = |e| VcsError::io(format!("failed to read {}", laid.display()), e);
        let args = args.ok_or_else(|| io(NoSuchName.into()))?.text("--stdin");
        let laid = std::fs::File::open(laid).map_err(io)?;
        let id = GitVcs::run_reading(args, &at.0, laid.into(), &FETCHES_NOTHING)?;
        Ok(id.trim_end().to_owned())
    }

    fn note_in(
        &self,
        _: &Numbered,
        at: &CheckoutAt,
        paths: &Places,
        index: &Path,
    ) -> Result<(), VcsError> {
        if paths.is_empty() {
            return Ok(());
        }
        let marked = entries_in(&at.0, Some(index))?;
        let is_there = |of: &Place| of.index().is_some();
        let marked = marked
            .iter()
            .filter(|(path, noted)| noted.assumed && paths.get(*path).is_some_and(is_there));
        let marked = listed(marked.map(|(path, _)| path));
        note(&at.0, paths, index)?;
        if !marked.is_empty() {
            let args = ["update-index", "--assume-unchanged", "-z", "--stdin"];
            in_index(&args, &at.0, &marked, index)?;
        }
        let left_out = paths
            .iter()
            .filter(|(_, side)| matches!(side, Place::LeftOut(_)));
        mark_left_out(&at.0, left_out.map(|(path, _)| path), index)
    }

    fn give_back(
        &self,
        by: &Numbered,
        at: &CheckoutAt,
        index: &Path,
        [from, to]: &[Places; 2],
        has: &Paths,
    ) -> Result<Vec<TreePath>, VcsError> {
        let noted = entries_in(&at.0, Some(index))?;
        let mut back = Places::new();
        for (path, ours) in to {
            let (ours, before) = (ours.index(), from.get(path));
            let holds = noted.get(path);
            let in_conflict = holds.is_some_and(|it| it.stages.is_some());
            let holds = holds.and_then(|it| it.entry.as_ref().or(it.left_out.as_ref()));
            let is_to_be = has.get(path).and_then(Option::as_ref);
            if in_conflict
                || holds != ours
                || is_to_be == ours
                || before.is_some_and(|before| before.index() == ours)
            {
                continue;
            }
            back.insert(
                path.clone(),
                match (before, is_to_be) {
                    // What somebody had staged there before is theirs.
                    (Some(Place::Named(was)), _) => Place::Committed(was.index.clone()),
                    (Some(Place::LeftOut(_)), Some(is)) => Place::LeftOut(is.clone()),
                    _ => Place::Committed(is_to_be.cloned()),
                },
            );
        }
        self.note_in(by, at, &back, index)?;
        Ok(back.into_keys().collect())
    }

    fn refresh(&self, _: &Numbered, at: &CheckoutAt, index: &Path) -> Result<(), VcsError> {
        // One whose filter fails here stays unknown to the index, and its file
        // is no other for that.
        match refresh(&at.0, index) {
            Err(VcsError::Failed { ran: true, .. }) => Ok(()),
            refreshed => refreshed,
        }
    }

    fn note_answers(&self, _: &Numbered, at: &CheckoutAt) -> Result<(), VcsError> {
        stopped::note_answers(&at.0)
    }

    fn start(&self, _: &Numbered, it: &Start) -> Result<(), VcsError> {
        stopped::start(it)
    }

    fn forget(&self, _: &Numbered, at: &CheckoutAt, part: Forget) -> Result<(), VcsError> {
        stopped::forget(&at.0, part)
    }
}

/// From as many files on git itself takes its workers to be worth their start.
const FILES_FOR_WORKERS: usize = 100;

/// What has git lay `files` texts in `dir` with several workers, where the person has set
/// no number of them.
fn workers_for(files: usize, dir: &Path) -> Vec<String> {
    let is_set = || git(&["config", "--get", "checkout.workers"], dir, &[]).is_ok();
    if files < FILES_FOR_WORKERS || is_set() {
        return Vec::new();
    }
    let workers = crate::parallel::resolve_jobs(None);
    vec!["-c".to_owned(), format!("checkout.workers={workers}")]
}

/// Whether all that stands where a file comes to `path` goes with the same plan,
/// which has it in `paths`: a file above it, or a folder of nothing else.
fn makes_room(root: &Path, path: &TreePath, paths: &Places) -> bool {
    let goes = |path: &TreePath| paths.get(path).is_some_and(|is| is.file().is_some());
    let has_only = |at: PathBuf| has_only(&root.join(at), path, &goes);
    path.above().any(|above| goes(&above)) || path.on_disk().is_ok_and(has_only)
}

/// Whether the folder at `at`, called `named`, has files and each of them
/// `goes`. One that has an empty folder in it hasn't.
fn has_only(at: &Path, named: &TreePath, goes: &impl Fn(&TreePath) -> bool) -> bool {
    let is_folder = at.symlink_metadata().is_ok_and(|meta| meta.is_dir());
    if !is_folder || is_repository_folder(at) {
        return false;
    }
    let goes_too = |entry: &std::fs::DirEntry| {
        let within = named.join(entry.file_name().as_encoded_bytes());
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => has_only(&entry.path(), &within, goes),
            Ok(_) => goes(&within),
            Err(_) => false,
        }
    };
    let entries = std::fs::read_dir(at).and_then(Iterator::collect::<std::io::Result<Vec<_>>>);
    entries.is_ok_and(|entries| !entries.is_empty() && entries.iter().all(goes_too))
}

fn stopped_in(at: &CheckoutAt) -> Option<String> {
    let stopped = GitVcs::mid_op_state(&at.0)?;
    Some(format!("a {} is stopped in it", stopped.operation()))
}

fn in_conflict_in(noted: &BTreeMap<TreePath, Noted>) -> Option<String> {
    let conflict = noted.iter().find(|(_, noted)| noted.stages.is_some());
    conflict.map(|(path, _)| format!("{path} is in conflict in it"))
}

/// What a person is in the middle of there.
fn is_stopped(dir: &Path) -> Option<String> {
    let mid_op = GitVcs.mid_op(dir);
    mid_op.map(|_| "a git operation is stopped there".to_owned())
}

/// Whether the checkout at `dir`, whose own folder of git's is `git_dir`, leaves
/// files out. Git goes by a file it writes there, and leaves none out without it.
pub(super) fn is_sparse(dir: &Path, git_dir: &Path) -> Result<bool, VcsError> {
    if !git_dir.join("info").join("sparse-checkout").exists() {
        return Ok(false);
    }
    let sparse = "core.sparseCheckout";
    let args = ["config", "--type=bool", "--default=false", "--get", sparse];
    Ok(git(&args, dir, &[])?.trim_ascii() == b"true")
}

/// Those of `paths` that the rules of the sparse checkout at `dir` leave out.
pub(super) fn outside_the_rules(
    dir: &Path,
    paths: &BTreeSet<TreePath>,
) -> Result<BTreeSet<TreePath>, VcsError> {
    let args = ["sparse-checkout", "check-rules", "-z"];
    let inside = git(&args, dir, &listed(paths.iter()))?;
    let inside: BTreeSet<_> = inside.split(|b| *b == 0).map(TreePath::of_bytes).collect();
    Ok(paths.difference(&inside).cloned().collect())
}

pub(super) fn mark_left_out<'p>(
    dir: &Path,
    paths: impl Iterator<Item = &'p TreePath>,
    index: &Path,
) -> Result<(), VcsError> {
    let paths = listed(paths);
    if !paths.is_empty() {
        let args = ["update-index", "--skip-worktree", "-z", "--stdin"];
        in_index(&args, dir, &paths, index)?;
    }
    Ok(())
}

/// What an index has of a path. `entry` is `None` where it is in conflict, or
/// it's marked as left out.
pub(super) struct Noted {
    pub(super) entry: Option<Tracked>,
    pub(super) stages: Option<Stages>,
    assumed: bool,
    pub(super) left_out: Option<Tracked>,
}

pub(super) fn entries_in(
    dir: &Path,
    index: Option<&Path>,
) -> Result<BTreeMap<TreePath, Noted>, VcsError> {
    entries_of(dir, &listed_in(dir, index)?)
}

/// All that an index says of its paths but how their files stood.
pub(super) fn listed_in(dir: &Path, index: Option<&Path>) -> Result<Vec<u8>, VcsError> {
    let args = ["ls-files", "-s", "-v", "-z"];
    match index {
        Some(index) => in_index(&args, dir, &[], index),
        None => git(&args, dir, &[]),
    }
}

/// The same of the checkout at `dir` that git keeps in `own`, whatever its link says.
pub(super) fn listed_of(own: &Path, dir: &Path) -> Result<Vec<u8>, VcsError> {
    let args = ["ls-files", "-s", "-v", "-z"];
    let (own, files) = (
        GitArg::from_path(own, "store")?,
        GitArg::from_path(dir, "folder")?,
    );
    let env = [("GIT_DIR", own.as_str()), ("GIT_WORK_TREE", files.as_str())];
    heard(&args, dir, &[], &env).map(|(printed, _)| printed)
}

pub(super) fn entries_of(
    dir: &Path,
    printed: &[u8],
) -> Result<BTreeMap<TreePath, Noted>, VcsError> {
    let mut entries = BTreeMap::new();
    for line in printed.split(|b| *b == 0).filter(|line| !line.is_empty()) {
        let unread = || unlisted(dir, line);
        let (told, path) = told_of(line).ok_or_else(unread)?;
        let [tag, mode, id, stage] = told[..] else {
            return Err(unread());
        };
        let tracked = Tracked {
            mode: mode.to_owned(),
            id: id.to_owned(),
        };
        let noted = entries.entry(path).or_insert_with(|| Noted {
            entry: None,
            stages: None,
            assumed: tag.chars().all(char::is_lowercase),
            left_out: None,
        });
        match stage {
            "0" if tag.eq_ignore_ascii_case("s") => noted.left_out = Some(tracked),
            "0" => noted.entry = Some(tracked),
            _ => {
                let stage: usize = stage.parse().map_err(|_| unread())?;
                let stages = noted.stages.get_or_insert_default();
                *stages.get_mut(stage - 1).ok_or_else(unread)? = Some(tracked);
            }
        }
    }
    Ok(entries)
}

pub(super) fn files_of(
    store: &StoreAt,
    of: &Files,
    wanted: impl Fn(&TreePath) -> bool,
) -> Result<Paths, VcsError> {
    let mut files = Paths::new();
    let args = ["ls-tree", "-r", "-z", "--full-tree", of.as_str()];
    let listed = git(&args, &store.0, &[])?;
    for line in listed.split(|b| *b == 0).filter(|line| !line.is_empty()) {
        let (told, path) = told_of(line).ok_or_else(|| unlisted(&store.0, line))?;
        if wanted(&path) {
            let [mode, _, id] = told[..] else {
                return Err(unlisted(&store.0, line));
            };
            let (mode, id) = (mode.to_owned(), id.to_owned());
            files.insert(path, Some(Tracked { mode, id }));
        }
    }
    Ok(files)
}

/// The words git tells of a path and, after a tab, the path itself.
fn told_of(line: &[u8]) -> Option<(Vec<&str>, TreePath)> {
    let tab = line.iter().position(|b| *b == b'\t')?;
    let told = std::str::from_utf8(&line[..tab]).ok()?;
    let path = TreePath::of_bytes(&line[tab + 1..]);
    Some((told.split(' ').collect(), path))
}

fn unlisted(dir: &Path, line: &[u8]) -> VcsError {
    let line = String::from_utf8_lossy(line);
    VcsError::unreadable(dir, format!("git lists {line:?}"))
}

/// As git takes names by its input.
pub(super) fn listed<'p>(paths: impl Iterator<Item = &'p TreePath>) -> Vec<u8> {
    paths
        .flat_map(|path| [path.as_bytes(), b"\0"])
        .flatten()
        .copied()
        .collect()
}

/// The tracked paths that differ from the commit, in the index or in the file.
fn edited_in(dir: &Path) -> Result<Vec<TreePath>, VcsError> {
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
    Ok(changed.map(TreePath::of_bytes).collect())
}

/// The files that git writes and compares, and those that are what is stored to
/// the byte. Of a link git changes nothing either.
fn apart(files: &FilesOnDisk) -> (FilesOnDisk, BTreeMap<&TreePath, &Tracked>) {
    let (mut by_git, mut to_the_byte) = (FilesOnDisk::new(), BTreeMap::new());
    for (path, file) in files {
        match file {
            Some(OnDisk::Bytes(text)) if text.mode != LINK => {
                to_the_byte.insert(path, text);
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
    files: &BTreeMap<&'f TreePath, &Tracked>,
) -> Result<Vec<(&'f TreePath, Vec<u8>)>, VcsError> {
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
fn changed_since(dir: &Path, files: &FilesOnDisk) -> Result<Vec<TreePath>, VcsError> {
    let (by_git, to_the_byte) = apart(files);
    let mut changed = changed_by_git(dir, &by_git)?;
    changed.extend(changed_to_the_byte(dir, &to_the_byte)?);
    Ok(changed)
}

/// A file that has the id has the text.
fn changed_to_the_byte(
    dir: &Path,
    files: &BTreeMap<&TreePath, &Tracked>,
) -> Result<Vec<TreePath>, VcsError> {
    let mut file_mode = None;
    let holding = holding_their_ids(dir, files, |path, text| {
        let named = path.on_disk();
        named.is_ok_and(|named| is_file_of_mode(dir, named, &text.mode, &mut file_mode))
    })?;
    let changed = files.keys().filter(|path| !holding.contains(*path));
    Ok(changed.map(|path| TreePath::clone(path)).collect())
}

/// Those of `files` that `stands` and have the very bytes. Git ends at a file it can't
/// open, so where one went meanwhile the others are asked about again.
fn holding_their_ids<'f>(
    dir: &Path,
    files: &BTreeMap<&'f TreePath, &'f Tracked>,
    mut stands: impl FnMut(&TreePath, &Tracked) -> bool,
) -> Result<BTreeSet<&'f TreePath>, VcsError> {
    let mut asked: Vec<_> = files.iter().map(|(path, text)| (*path, *text)).collect();
    asked.retain(|(path, text)| stands(path, text));
    let ids = loop {
        let paths: Vec<_> = asked.iter().map(|(path, _)| path).collect();
        match GitVcs::unfiltered_hashes(dir, &paths) {
            Ok(ids) => break ids,
            Err(why) => {
                let before = asked.len();
                asked.retain(|(path, text)| stands(path, text));
                if asked.len() == before {
                    return Err(why);
                }
            }
        }
    };
    let holding = asked.into_iter().zip(ids);
    let holding = holding.filter(|((_, text), id)| text.id == *id);
    Ok(holding.map(|((path, _), _)| path).collect())
}

/// From as many files on another git that reads them beside this one is worth its start.
const FILES_FOR_A_GIT: usize = 500;

/// Those that git finds changed. Git reads one file after the other, so several gits
/// read many.
fn changed_by_git(dir: &Path, files: &FilesOnDisk) -> Result<Vec<TreePath>, VcsError> {
    let jobs = crate::parallel::resolve_jobs(None);
    let for_each = files.len().div_ceil(jobs).max(FILES_FOR_A_GIT);
    let files: Vec<_> = files.iter().collect();
    let parts: Vec<FilesOnDisk> = files
        .chunks(for_each)
        .map(|part| {
            let part = part.iter().copied();
            part.map(|(path, file)| (path.clone(), file.clone()))
                .collect()
        })
        .collect();
    let changed =
        crate::parallel::run_in_parallel(&parts, jobs, |_, part| changed_among(dir, part));
    let changed: Vec<Vec<TreePath>> = changed.into_iter().collect::<Result<_, _>>()?;
    Ok(changed.into_iter().flatten().collect())
}

/// An index that has nothing but `files` knows no stat and no mark, so git reads each.
fn changed_among(dir: &Path, files: &FilesOnDisk) -> Result<Vec<TreePath>, VcsError> {
    let index = OfItsOwn::with(dir, files)?;
    refresh(dir, &index.at)?;
    let args = ["diff-files", "--name-only", "-z"];
    let changed = index.git(&args, dir, &[])?;
    let changed = changed.split(|b| *b == 0).filter(|path| !path.is_empty());
    Ok(changed.map(TreePath::of_bytes).collect())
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
    let goes = goes.map(|(path, _)| (format!("0 {nothing}\t"), path));
    let comes = paths.iter().flat_map(|(path, side)| {
        let entry = |stage: usize, of: &Tracked| {
            let Tracked { mode, id } = of;
            (format!("{mode} {id} {stage}\t"), path)
        };
        match side.stages() {
            Some(stages) => (1..)
                .zip(stages)
                .filter_map(|(n, of)| Some(entry(n, of.as_ref()?)))
                .collect(),
            None => Vec::from_iter(side.index().map(|of| entry(0, of))),
        }
    });
    let mut lines = Vec::new();
    for (told, path) in goes.chain(comes) {
        lines.extend_from_slice(told.as_bytes());
        lines.extend(listed([path].into_iter()));
    }
    let args = ["update-index", "-z", "--index-info"];
    in_index(&args, dir, &lines, index).map(|_| ())
}

pub(super) fn in_index(
    args: &[&str],
    dir: &Path,
    input: &[u8],
    index: &Path,
) -> Result<Vec<u8>, VcsError> {
    let index = GitArg::from_path(index, "index")?;
    heard(args, dir, input, &[("GIT_INDEX_FILE", index.as_str())]).map(|(printed, _)| printed)
}

pub(super) fn git(args: &[&str], dir: &Path, input: &[u8]) -> Result<Vec<u8>, VcsError> {
    heard(args, dir, input, &[]).map(|(printed, _)| printed)
}

/// As every git here runs, for the writer may hold its locks by then.
fn heard(
    args: &[&str],
    dir: &Path,
    input: &[u8],
    env: &[(&str, &str)],
) -> Result<(Vec<u8>, String), VcsError> {
    GitVcs::run_heard(args, dir, input, &[&FETCHES_NOTHING, env].concat())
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
        let committed = |(path, file): (&TreePath, &Option<OnDisk>)| {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::writer::on_disk::sample::{git, made};

    #[test]
    fn git_lays_many_texts_with_several_workers_unless_the_person_says_how_many() {
        let (_dir, weave) = made();
        let c = weave.dir.join("c");
        let workers = format!("checkout.workers={}", crate::parallel::resolve_jobs(None));
        assert_eq!(workers_for(FILES_FOR_WORKERS, &c), ["-c", &workers]);
        assert_eq!(workers_for(FILES_FOR_WORKERS - 1, &c), [""; 0]);
        git(&c, &["config", "checkout.workers", "1"]);
        assert_eq!(workers_for(FILES_FOR_WORKERS, &c), [""; 0]);
    }

    #[test]
    fn a_file_that_goes_as_git_reads_is_changed_and_the_others_are_still_told() {
        let (_dir, weave) = made();
        let c = weave.dir.join("c");
        let is = crate::writer::on_disk::sample::kept(&c, "100644", "its text");
        let named = ["gone", "changed", "stays"].map(TreePath::from).into_iter();
        #[cfg(unix)]
        let named = named.chain(["\"quoted\\", "two\nlines", "ends in\r"].map(TreePath::from));
        #[cfg(all(unix, not(target_vendor = "apple")))]
        let named = named.chain([TreePath::of_bytes(*b"no text \xff")]);
        let named: Vec<_> = named.collect();
        for path in &named {
            std::fs::write(c.join(path.on_disk().unwrap()), "its text").unwrap();
        }
        std::fs::write(c.join("changed"), "another").unwrap();
        let files: BTreeMap<_, _> = named.iter().map(|path| (path, &is)).collect();
        let goes_once_it_was_seen = |path: &TreePath, _: &Tracked| {
            let at = c.join(path.on_disk().unwrap());
            let stands = at.exists();
            if stands && path.as_bytes() == b"gone" {
                std::fs::remove_file(at).unwrap();
            }
            stands
        };
        let holding = holding_their_ids(&c, &files, goes_once_it_was_seen).unwrap();
        let expected = named.iter().filter(|path| {
            let path = path.as_bytes();
            path != b"gone" && path != b"changed"
        });
        assert_eq!(holding, expected.collect());

        std::fs::create_dir(c.join("gone")).unwrap();
        assert!(holding_their_ids(&c, &files, |_, _| true).is_err());
    }

    #[test]
    fn a_path_is_tracked_by_the_index_or_the_commit_and_passed_over_by_neither() {
        let (_dir, weave) = made();
        let c = weave.dir.join("c");
        std::fs::write(c.join(".gitignore"), "ignored*\n").unwrap();
        let files = [
            "taken-out",
            "[f]",
            "ignored-and-forced",
            "ignored",
            "staged",
            "unknown",
            "in/it",
        ];
        std::fs::create_dir(c.join("in")).unwrap();
        for file in files {
            std::fs::write(c.join(file), file).unwrap();
        }
        let named = [
            "add",
            "-f",
            "taken-out",
            ":(literal)[f]",
            "ignored-and-forced",
            "in",
        ];
        git(&c, &named);
        git(&c, &["commit", "-q", "-m", "has them"]);
        git(&c, &["rm", "-q", "--cached", "taken-out"]);
        git(&c, &["add", "staged"]);
        let at = CheckoutAt(c.clone());
        let asked = files.into_iter().chain(["f", "in", "nowhere"]);
        let asked: BTreeSet<TreePath> = asked.map(TreePath::from).collect();
        let said = |of: BTreeSet<TreePath>| {
            let said = of.iter().map(ToString::to_string).collect::<Vec<_>>();
            said.join(" ")
        };
        let tracked = said(checkouts().tracked(&at, &asked).unwrap());
        assert_eq!(tracked, "[f] f ignored-and-forced in/it staged taken-out");
        assert_eq!(
            said(checkouts().passed_over(&at, &asked).unwrap()),
            "ignored"
        );

        // Longer together than a command line can be.
        let named = |of: &str| {
            let long = "long/".repeat(40);
            let all = (0..6000).map(|n| TreePath::of_text(&format!("{long}{of}{n}")));
            all.collect::<Vec<_>>()
        };
        let [ignored, others] = ["ignored", "other"].map(named);
        let f = TreePath::from("f");
        let many = ignored.iter().chain(&others).chain([&f]);
        let many: BTreeSet<TreePath> = many.cloned().collect();
        assert_eq!(checkouts().tracked(&at, &many).unwrap(), [f].into());
        let passed_over = checkouts().passed_over(&at, &many).unwrap();
        assert_eq!(passed_over, ignored.into_iter().collect());

        let unborn = CheckoutAt(weave.dir.join("in"));
        git(&unborn.0, &["init", "-q"]);
        assert!(checkouts().tracked(&unborn, &asked).is_err());
    }
}
