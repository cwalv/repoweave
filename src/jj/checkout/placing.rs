//! A checkout's files placed from the repository's other checkouts, where git
//! writes a file as it stores it. jj reads each placed file once, and records
//! its size and time, so its next command has nothing to read again.

use crate::jj::change::NotWritten;
use crate::jj::engine::Session;
use crate::jj::present::converting::{self, commit_holding, unwritten_since};
use crate::jj::present::filters::{stat_of, Converter};
use crate::jj::present::names::Names;
use crate::jj::present::{index, modes, sparse};
use crate::jj::{failed, file_reads, gix_at, pending, OrFailed};
use crate::vcs::{ContentIdentity, Placed, Placer, Placing, ShareableFile, VcsError};
use gix::index::entry::{Mode, Stage, Stat};
use gix::index::fs::Metadata;
use jj_lib::commit::Commit;
use jj_lib::gitignore::GitIgnoreFile;
use jj_lib::matchers::NothingMatcher;
use jj_lib::merged_tree_builder::MergedTreeBuilder;
use jj_lib::repo_path::RepoPathBuf;
use jj_lib::working_copy::{LockedWorkingCopy, SnapshotOptions};
use pollster::FutureExt as _;
use std::collections::BTreeMap;
use std::path::Path;

const WHAT: &str = "place the files";
/// In a checkout's `.jj`: files placed there first, to stand in place of its
/// own.
const PLACED: &str = "rwv-placed";

/// Each path placed, with the file's stat data as it was placed.
type Stood = BTreeMap<String, Stat>;

/// Places the files a write brings where none stands, under the note of that
/// write, which names each of them.
pub(in crate::jj) struct Fill<'a> {
    placer: &'a mut dyn Placer,
    placed: &'a mut Placed,
    gains: index::Entries,
    stood: Stood,
}

impl<'a> Fill<'a> {
    /// What it comes to is left in `placed`.
    pub(in crate::jj) fn by(placer: &'a mut dyn Placer, placed: &'a mut Placed) -> Self {
        Self {
            placer,
            placed,
            gains: index::Entries::new(),
            stood: Stood::new(),
        }
    }

    /// The files placed, once jj has read them and written those anew that
    /// held something else.
    pub(in crate::jj) fn read(&self) -> index::Read {
        let of = |(path, stood): (&String, &Stat)| {
            let file = self.gains.get(path)?;
            Some((path.clone(), (*file, *stood)))
        };
        self.stood.iter().filter_map(of).collect()
    }

    /// Place what can be of `gains`, the files the move of `files` from one
    /// commit to another adds, and have jj hold each as it reads it: one that
    /// holds something else is written over by the move, as an edit would be.
    pub(in crate::jj) fn place(
        &mut self,
        git: &gix::Repository,
        gains: index::Entries,
        (from, to): (&Commit, &Commit),
        files: &mut dyn LockedWorkingCopy,
    ) -> Result<(), VcsError> {
        self.gains = gains;
        let (from, to) = (from.tree(), to.tree());
        if !to.tree_ids().is_resolved() {
            return Ok(());
        }
        let mut converter = Converter::of_tree(git, &from, &to)?;
        let wanted = shareable(&self.gains, &mut converter)?;
        let dir = git.workdir().expect("a checkout has files");
        self.stood = placed_by(self.placer, dir, &wanted)?;
        if self.stood.is_empty() {
            return Ok(());
        }
        let mut held = MergedTreeBuilder::new(from);
        for path in self.stood.keys() {
            let path = RepoPathBuf::from_internal_string(path.as_str()).or_failed(WHAT)?;
            let value = to.path_value(&path).block_on().or_failed(WHAT)?;
            held.set_or_remove_merge(path, value).or_failed(WHAT)?;
        }
        let held = held.write_tree().block_on().or_failed(WHAT)?;
        files
            .reset(&commit_holding(to.store(), &held))
            .block_on()
            .or_failed(WHAT)?;
        let options = SnapshotOptions {
            base_ignores: GitIgnoreFile::empty(),
            progress: None,
            start_tracking_matcher: &NothingMatcher,
            force_tracking_matcher: &NothingMatcher,
            max_new_file_size: u64::MAX,
        };
        files
            .snapshot(&options)
            .block_on()
            .map(drop)
            .or_failed(WHAT)
    }

    /// Tell of the checkout at `dir`, now that all its files are written.
    pub(in crate::jj) fn count(
        &mut self,
        dir: &Path,
        files: &dyn LockedWorkingCopy,
    ) -> Result<(), VcsError> {
        for path in converting::without_a_file(files)? {
            self.gains.remove(&path);
        }
        let stands = |path: &String, stood: &Stat| {
            self.gains.contains_key(path) && unwritten_since(Some(*stood), stat_of(&dir.join(path)))
        };
        let kept = self
            .stood
            .iter()
            .filter(|(path, stood)| stands(path, stood));
        let kept: Vec<String> = kept.map(|(path, _)| path.clone()).collect();
        *self.placed = Placed {
            written: self.gains.len() - kept.len(),
            kept,
            backup: None,
        };
        Ok(())
    }
}

/// Replace each of `only` that holds what the checkout at `dir` records with
/// one `placer` places. Each is placed apart and read there first, so what
/// stands in the checkout is never anything but the file recorded.
pub(super) fn over(
    dir: &Path,
    placer: &mut dyn Placer,
    only: &[String],
) -> Result<Placed, VcsError> {
    let repo = gix_at(dir)?;
    let _hold = pending::enter(&repo)?;
    let index = index::open(&repo)?;
    let staged = index::staged(&index);
    let names = Names::new(dir, staged.keys());
    let mut files = index::Entries::new();
    let mut seen = BTreeMap::new();
    for path in only {
        if let Some(entry) = staged.get(path).filter(|(mode, _)| *mode != Mode::COMMIT) {
            if sparse::stands(dir, path) && !names.is_shadowed(path) {
                files.insert(path.clone(), *entry);
                seen.insert(path.clone(), stat_of(&dir.join(path)));
            }
        }
    }
    let all_written = Placed {
        written: files.len(),
        ..Placed::default()
    };
    let wanted = shareable(&files, &mut Converter::beside(&repo, &index)?)?;
    let wanted = holding(dir, &wanted.iter().collect::<Vec<_>>())?;
    if wanted.is_empty() {
        return Ok(all_written);
    }
    let (mut placed, apart) = converting::Repairs::ready_in(dir, PLACED)?;
    let stood = placed_by(placer, &apart, &wanted)?;
    let wanted: Vec<_> = wanted
        .iter()
        .filter(|file| stood.contains_key(&file.path))
        .collect();
    for file in holding(&apart, &wanted)? {
        let (mode, id) = files[&file.path];
        placed.files.push(converting::Repair {
            mode,
            id,
            seen: seen[&file.path],
            whole: Some(apart.join(&file.path)),
            path: file.path,
        });
    }
    if placed.files.is_empty() {
        return Ok(all_written);
    }
    let mut session = Session::open(dir)?;
    match session.replace(&placed, "rwv: share the files of a checkout") {
        Err(NotWritten::Held(_) | NotWritten::Moved { .. }) => return Ok(all_written),
        done => done?,
    }
    session.snapshot()?;
    let replaced = placed.files.iter().map(|file| &file.path);
    let kept: Vec<String> = replaced
        .filter(|path| {
            let now = stat_of(&dir.join(path));
            unwritten_since(stood.get(*path).copied(), now)
        })
        .cloned()
        .collect();
    Ok(Placed {
        written: files.len() - kept.len(),
        kept,
        backup: None,
    })
}

/// Those of `files` a checkout writes as git stores them.
fn shareable(
    files: &index::Entries,
    converter: &mut Converter<'_>,
) -> Result<Vec<ShareableFile>, VcsError> {
    let mut found = Vec::new();
    for (path, (mode, id)) in files {
        if *mode == Mode::SYMLINK || converter.rewrites(path)? {
            continue;
        }
        found.push(ShareableFile {
            path: path.clone(),
            executable: *mode == Mode::FILE_EXECUTABLE,
            identity: ContentIdentity::new(id.to_hex().to_string()),
        });
    }
    Ok(found)
}

/// Those of `wanted` the checkout at `dir` holds, bytes and executable bit.
fn holding(dir: &Path, wanted: &[&ShareableFile]) -> Result<Vec<ShareableFile>, VcsError> {
    let mut held = Vec::new();
    for file in wanted {
        let at = dir.join(&file.path);
        let is_it = at
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file() && modes::is_as(&meta, file.executable));
        if !is_it {
            continue;
        }
        file_reads::is_read(&at);
        let Ok(bytes) = std::fs::read(&at) else {
            continue;
        };
        if index::blob_id(&bytes)?.to_hex().to_string() == file.identity.minted() {
            held.push((*file).clone());
        }
    }
    Ok(held)
}

/// Those of `wanted` to be had from the checkout at `dir`: unread where its
/// index has the wanted file with the stat data it has now, and else where it
/// holds it. That stat data can be wrong, so whoever takes a file reads it.
fn offered(dir: &Path, wanted: &[&ShareableFile]) -> Result<Vec<ShareableFile>, VcsError> {
    let repo = gix_at(dir)?;
    let index = index::open(&repo)?;
    let options = repo.stat_options().or_failed("read git's settings")?;
    let is_indexed = |file: &&&ShareableFile| {
        let entry = index.entry_by_path_and_stage(file.path.as_str().into(), Stage::Unconflicted);
        let meta = Metadata::from_path_no_follow(&dir.join(&file.path));
        entry.zip(meta.ok()).is_some_and(|(entry, meta)| {
            entry.id.to_hex() == *file.identity.minted()
                && modes::is_file_as(&meta, file.executable)
                && Stat::from_fs(&meta).is_ok_and(|now| entry.stat.matches(&now, options))
        })
    };
    let (indexed, others): (Vec<_>, Vec<_>) = wanted.iter().partition(is_indexed);
    let mut held = holding(dir, &others)?;
    held.extend(indexed.into_iter().cloned());
    Ok(held)
}

fn placed_by(
    placer: &mut dyn Placer,
    dir: &Path,
    wanted: &[ShareableFile],
) -> Result<Stood, VcsError> {
    let every: Vec<&ShareableFile> = wanted.iter().collect();
    placer.plan(dir, &every, Placing::IntoEmpty, &|at, wanted| {
        offered(at, wanted).or_else(|_| holding(at, wanted))
    });
    let mut stood = Stood::new();
    for file in wanted {
        if placer.place(dir, &file.path, Placing::IntoEmpty) {
            let stat = stat_of(&dir.join(&file.path))
                .ok_or_else(|| failed(WHAT, format!("{} is gone again", file.path)))?;
            stood.insert(file.path.clone(), stat);
        }
    }
    Ok(stood)
}
