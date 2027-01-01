//! What the integrations write beside a change to `rwv.toml`: a part of a file,
//! or the whole of one, for the text of `rwv.toml` that stands where it does.

use super::checkout::{Comes, InEach, ProjectAt, Site, Texts, Turn};
use super::lock;
use super::off::Off;
use super::tools::Failed;
use crate::activate::LinksToBe;
use crate::integration::SurfacedAuthor;
use crate::manifest::{Manifest, ProjectName};
use crate::manifest_commit::OldLocks;
use crate::owned_state::Generation;
use crate::path_spelling::native_relative;
use crate::plan::snapshot::{Seen, Snapshot};
use crate::plan::{Commit, Draft};
use crate::skipped::SkippedEffect;
use crate::tree_path::TreePath;
use crate::uncommitted::{DriftReading, PathDrift};
use crate::vcs::{Recorded, Stands};
use crate::whose::change::{Region, RegionAt};
use crate::whose::parts::ProjectFiles;
use crate::whose::regions::{self, PartLeft};
use crate::whose::Kept;
use crate::workspace::WorkspaceSession;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The mode by which a tree has a link.
const LINK: &str = "120000";

#[derive(Default)]
pub(crate) struct Authored {
    pub(crate) turns: Vec<Turn>,
    pub(crate) old_locks: OldLocks,
    /// `rwv.lock`, where this changes the file.
    pub(super) lock: Option<lock::Written>,
    /// What the commit no longer has, since each weave makes its own.
    pub(crate) untracked: Vec<String>,
    /// Each file of a folder among them, as it stands.
    pub(crate) below: BTreeMap<TreePath, Stands>,
    /// The parts that somebody changed, which stay as they are in the file.
    pub(crate) changed: Vec<PartLeft>,
    /// What stays as it is, and why, each after the name of who says so.
    pub(crate) left: Vec<String>,
    pub(crate) told: Vec<String>,
    /// Each file that was asked for, as it stands then. A link is none of them: rwv
    /// writes nothing through it, and so notes nothing of what it leads to.
    pub(crate) then: BTreeMap<String, Option<Vec<u8>>>,
    /// The root then shows other files than the committed manifest declares.
    pub(super) shows_others: bool,
    /// Those of the files whose part of rwv's a new commit changes.
    pub(crate) parts: BTreeSet<String>,
    pub(super) off: Off,
    /// The tools' files that are rwv's to note, each by its digest.
    pub(crate) by_tools: BTreeMap<String, String>,
    pub(crate) made: BTreeMap<String, Generation>,
    /// The tools' files that stand at the root in the place of their link.
    pub(crate) from_root: BTreeSet<String>,
    /// Those that the commit has as they were made in this run.
    pub(crate) go_in: BTreeSet<String>,
    /// Those that somebody had changed before their tool went on from them.
    pub(crate) stay_out: Vec<String>,
    /// What was copied from where the workspace was made from, each by its digest.
    pub(crate) copies: BTreeMap<String, String>,
    /// The tools' files that nothing makes any more.
    pub(super) forgotten: Vec<String>,
    /// The line that brings back the locks that were changed before their tools
    /// run, said by a verb once one of them is another.
    pub(crate) kept_before_tools: Option<String>,
    pub(crate) skipped: Vec<SkippedEffect>,
    pub(crate) failed: Vec<Failed>,
}

impl Authored {
    /// `paths` with each untracked folder once, in place of what is below it.
    pub(crate) fn named(&self, paths: &[TreePath]) -> Vec<String> {
        let folders = self.untracked.iter().map(|path| TreePath::of_text(path));
        let folders: Vec<TreePath> = folders.collect();
        let named = paths.iter().map(|path| {
            let folder = folders.iter().find(|folder| path.is_below(folder));
            folder.unwrap_or(path).to_string()
        });
        let mut named: Vec<String> = named.collect();
        named.dedup();
        named
    }

    /// What a commit's message says of the files that it no longer has.
    pub(super) fn untracked_lines(&self) -> String {
        let untracked = self.untracked.iter();
        let lines = untracked.map(|path| format!("\n  - {path}: untracked, each weave's own"));
        lines.collect()
    }

    pub(super) fn takes_said(&mut self, links: &LinksToBe) {
        let left = links.left.iter();
        self.left
            .extend(left.map(|said| format!("core: surfacing: {said}")));
        self.told.extend(links.told.iter().cloned());
    }

    /// Have what an earlier plan of the same run said come before what this says.
    pub(super) fn says_after(&mut self, first: Self) {
        fn added<T: PartialEq>(first: Vec<T>, more: &mut Vec<T>) {
            for it in std::mem::replace(more, first) {
                if !more.contains(&it) {
                    more.push(it);
                }
            }
        }
        added(first.told, &mut self.told);
        added(first.left, &mut self.left);
        added(first.failed, &mut self.failed);
        added(first.skipped, &mut self.skipped);
    }

    /// Say it all, what `says_commit` says after what was skipped.
    pub(crate) fn tells(&self, says_commit: impl FnOnce(), tells_failed: &dyn Fn(&Failed)) {
        self.skipped.iter().for_each(SkippedEffect::report);
        says_commit();
        self.told.iter().for_each(|told| eprintln!("{told}"));
        self.failed.iter().for_each(tells_failed);
        for left in &self.left {
            eprintln!("[warning] {left}");
            crate::exit_status::something_stays();
        }
    }

    /// Say what came along of a move of the branch, and what was committed `on` it.
    pub(super) fn tells_commit(
        &self,
        project: &ProjectName,
        behind: &DriftReading,
        comes: &Comes,
        on: &str,
    ) {
        let brought = brought(project, behind);
        brought.iter().for_each(|line| eprintln!("{line}"));
        if let Comes::ACommit(paths) = comes {
            eprintln!("Committed {}{on}", self.named(paths).join(", "));
            if !self.untracked.is_empty() {
                let untracked = self.untracked.join(", ");
                eprintln!("{untracked}: untracked, since each weave generates its own");
            }
        }
    }
}

/// What came along of a move of the branch from elsewhere.
pub(super) fn brought(project: &ProjectName, behind: &DriftReading) -> Option<String> {
    let label = crate::workspace::project_rel_path(project);
    let brought = behind.brought()?;
    Some(format!("rwv: {label}: {}", brought.describe()))
}

impl Site<'_> {
    /// The files that each weave makes for itself, but for one that a person put
    /// settings of their own into.
    pub(super) fn per_weave(
        &self,
        asking: &Snapshot<'_>,
        on_disk: &ProjectFiles<'_>,
    ) -> anyhow::Result<BTreeSet<String>> {
        asking.judged(&|asked| {
            let mut per_weave = on_disk.per_weave();
            for path in per_weave.clone() {
                if let Seen::Is(Some(text)) = asked.text(&self.file_at(&path)) {
                    if !on_disk.is_per_weave_with(&path, text)? {
                        per_weave.remove(&path);
                    }
                }
            }
            Ok(per_weave)
        })
    }
}

impl ProjectAt<'_> {
    /// What the integrations write where the manifest that is committed comes to
    /// that of `in_commit`, and the one in the file to that of `on_disk`. No part
    /// of a file is written while a member's folder is missing, so none is named
    /// then either. Where `only` names files, no other is looked at.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn authored(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        session: &WorkspaceSession,
        [in_commit, on_disk]: [&ProjectFiles<'_>; 2],
        manifests: [&Manifest; 2],
        lacks_a_member: bool,
        only: Option<&BTreeSet<String>>,
    ) -> anyhow::Result<Authored> {
        let mut authored = Authored::default();
        let is_asked = |path: &String| only.is_none_or(|only| only.contains(path));
        let mut per_weave = self.per_weave(asking, on_disk)?;
        per_weave.retain(is_asked);
        let mut paths = per_weave.clone();
        paths.extend(in_commit.by_rwv());
        paths.extend(on_disk.by_rwv());
        paths.retain(is_asked);
        let links = self.links_among(&paths)?;
        let mut by_tools = in_commit.by_tools();
        by_tools.extend(on_disk.by_tools());
        let recorded = self.recorded(paths.iter().chain(by_tools.keys()))?;
        by_tools.retain(|_, integration| on_disk.goes_off(integration));
        self.keeps_out(draft, &per_weave);
        let sets = (&per_weave, &links, &recorded);
        let mut from = self.own_of_each(asking, on_disk, sets, &mut authored)?;
        for path in paths.difference(&per_weave) {
            let texts = match links.contains(path) {
                true => InEach {
                    file: std::fs::read(self.at.0.join(native_relative(path))).ok(),
                    ..InEach::default()
                },
                false => self.texts_with(asking, path, &recorded[path])?,
            };
            from.insert(path.clone(), texts);
        }

        let regions::Changed {
            mut left,
            mut handed_over,
        } = asking.judged(&|asked| regions::changed(asked, self.vcs, on_disk, self.root))?;
        // What stands there is nobody's change: it comes to the committed text.
        let is_stale =
            |path: &TreePath| self.behind.left_behind(&path.to_lossy()) == Some(PathDrift::Stale);
        // What goes with its integration is asked about by itself.
        let is_asked = |path: &TreePath| is_asked(&path.to_lossy());
        left.retain(|part| is_asked(part.path()));
        handed_over.retain(|part| is_asked(&part.file.path));
        left.retain(|part| !is_stale(part.path()) && !on_disk.goes_off(part.integration()));
        let goes = |of: &Region| matches!(of, Region::Managed(of) if on_disk.goes_off(of));
        handed_over.retain(|part| !is_stale(&part.file.path) && !goes(&part.region));
        let [was, file] = manifests;
        let was = (Some(was), file);
        let off = self.off(asking, draft, session, on_disk, was, &mut authored)?;
        let off_stays = off.paths_that_stay().map(TreePath::of_text);
        let mut stays: BTreeSet<TreePath> = off_stays.filter(|path| !is_stale(path)).collect();
        stays.extend(left.iter().map(|left| left.path().clone()));
        if !lacks_a_member {
            let said = left.iter().map(|left| {
                let integration = left.integration();
                format!("{integration}: {}", left.says(self.root))
            });
            authored.left.extend(said);
            let kept = self.keeps_what_was_there(draft, &handed_over)?;
            authored.told.extend(kept);
        }

        let texts = |of: fn(&Texts) -> &Option<Vec<u8>>| {
            let texts = from.iter();
            texts
                .map(|(path, texts)| (path.clone(), of(texts).clone()))
                .collect()
        };
        let was: InEach<BTreeMap<_, _>> = InEach {
            committed: texts(|of| &of.committed),
            staged: texts(|of| &of.staged),
            file: texts(|of| &of.file),
        };
        let committed = in_commit.written_into(&was.committed)?;
        let mut new = InEach {
            staged: match was.staged == was.committed {
                true => committed.clone(),
                false => in_commit.written_into(&was.staged)?,
            },
            file: on_disk.written_into(&was.file)?,
            committed,
        };
        let mut parts = BTreeSet::new();
        for (path, from) in &from {
            let mut to = from.clone();
            if !stays.contains(&TreePath::of_text(path)) {
                to.file = new.file.remove(path).flatten();
            }
            if links.contains(path) {
                if to.file != from.file {
                    authored.left.push(format!(
                        "core: `{path}` in {} is a link where a file belongs that rwv \
                         writes, so it stays as it is, without what `rwv.toml` asks for: put a \
                         file there, and then run `{}`",
                        self.label(),
                        crate::workspace::rwv_line(self.root, "doctor --fix")
                    ));
                }
                continue;
            }
            let text = new.committed.remove(path).flatten();
            let is_same =
                in_commit.is_same_part(path, from.committed.as_deref(), text.as_deref())?;
            if per_weave.contains(path) {
                (to.committed, to.staged) = (None, None);
                let was_committed = from.committed.is_some();
                authored
                    .untracked
                    .extend(was_committed.then(|| path.clone()));
            } else if !is_same
                && (from.committed.is_some() || !self.keeps.passes_over(&self.at, path)?)
            {
                parts.insert(path.clone());
                to.staged = match from.staged == from.committed {
                    true => text.clone(),
                    false => {
                        let staged = new.staged.remove(path).flatten();
                        staged.filter(|_| from.staged.is_some())
                    }
                };
                to.committed = text;
            }
            authored.then.insert(path.clone(), to.file.clone());
            if to != *from {
                let (path, from) = (path.clone(), from.clone());
                authored.turns.push(Turn::new(path, from, to));
            }
        }
        let of_tools = (&by_tools, &recorded);
        self.tools_files_go(asking, in_commit, of_tools, &off, &mut authored)?;
        Self::tells_of(&off, &mut authored);
        (authored.parts, authored.off, authored.changed) = (parts, off, left);
        Ok(authored)
    }

    /// Each file of `per_weave` as it stands in its three places, but for a folder and
    /// one that stays in the commit, and why: these are noted in `authored`.
    pub(super) fn own_of_each(
        &self,
        asking: &Snapshot<'_>,
        on_disk: &ProjectFiles<'_>,
        (per_weave, links, recorded): (
            &BTreeSet<String>,
            &BTreeSet<String>,
            &BTreeMap<String, Recorded>,
        ),
        authored: &mut Authored,
    ) -> anyhow::Result<BTreeMap<String, Texts>> {
        let mut from = BTreeMap::new();
        let mut below = self.below(per_weave)?;
        for path in per_weave {
            let was = &recorded[path];
            let is_tracked = was.committed.is_some() || was.next.is_some();
            let of_folder = below.remove(path).filter(|_| !links.contains(path));
            if let Some(of_folder) = of_folder {
                let was_committed = was.committed.is_some();
                authored
                    .untracked
                    .extend(was_committed.then(|| path.clone()));
                authored.below.extend(of_folder);
                continue;
            }
            if is_tracked && links.contains(path) {
                authored.left.push(format!(
                    "core: `{path}` is tracked as a link, and stays so, though each \
                     weave makes its own: `git rm --cached {path}` in {} takes it out",
                    self.label()
                ));
            } else if is_tracked {
                let texts = self.texts_with(asking, path, was)?;
                let mut is_rwvs = true;
                let staged = texts.staged.as_ref();
                let staged = staged.filter(|_| texts.staged != texts.committed);
                for text in texts.committed.iter().chain(staged) {
                    is_rwvs &= on_disk.is_per_weave_with(path, text)?;
                }
                if is_rwvs {
                    from.insert(path.clone(), texts);
                    continue;
                }
                authored.left.push(format!(
                    "core: `{path}` is committed, or marked for commit, with settings that are \
                     not rwv's, and stays so, though each weave makes its own: keep them \
                     elsewhere, and `git rm --cached {path}` in {} takes it out",
                    self.label()
                ));
            } else if !links.contains(path) && !self.at.0.join(native_relative(path)).is_dir() {
                from.insert(path.clone(), self.texts_with(asking, path, was)?);
            }
        }
        Ok(from)
    }

    /// Have no commit hold what each weave makes for itself.
    pub(super) fn leaves_to_each(
        &self,
        asking: &Snapshot<'_>,
        on_disk: &ProjectFiles<'_>,
        per_weave: &BTreeSet<String>,
        authored: &mut Authored,
    ) -> anyhow::Result<()> {
        let (links, recorded) = (self.links_among(per_weave)?, self.recorded(per_weave)?);
        let sets = (per_weave, &links, &recorded);
        for (path, from) in self.own_of_each(asking, on_disk, sets, authored)? {
            if from.committed.is_none() && from.staged.is_none() {
                continue;
            }
            let file = match authored.then.get(&path) {
                Some(text) => text.clone(),
                None => from.file.clone(),
            };
            authored.then.insert(path.clone(), file.clone());
            let was_committed = from.committed.is_some();
            let untracked = was_committed.then(|| path.clone());
            authored.untracked.extend(untracked);
            let to = Texts {
                file,
                ..Texts::default()
            };
            authored.turns.push(Turn::new(path, from, to));
        }
        Ok(())
    }

    /// The restore point of what stands where a part is marked as rwv's that
    /// rwv never wrote, for that is written over.
    fn keeps_what_was_there(
        &self,
        draft: &mut Draft<Commit>,
        handed_over: &[RegionAt],
    ) -> anyhow::Result<Option<String>> {
        if handed_over.is_empty() {
            return Ok(None);
        }
        let what: Vec<Kept> = handed_over.iter().cloned().map(Kept::Region).collect();
        let kept = self.restore_point(draft, &what)?;
        Ok(kept.map(|name| crate::activate::written_over(self.project, handed_over, &name)))
    }

    /// The files of the project that the change to what is committed newly shows
    /// at the root, where no commit has them yet: a person's, which go in as they
    /// stand. A link of theirs is none of them.
    pub(crate) fn newly_shown(
        &self,
        asking: &Snapshot<'_>,
        session: &WorkspaceSession,
        [was, committed]: [&Manifest; 2],
        authored: &mut Authored,
    ) -> anyhow::Result<()> {
        let surfaced = |by| crate::activate::surfaced_by(session, self.project, by);
        let (before, mut new) = (surfaced(was), surfaced(committed));
        authored.shows_others = !new.keys().eq(before.keys());
        new.retain(|path, by| *by != SurfacedAuthor::Integration && !before.contains_key(path));
        let new: BTreeSet<String> = new.into_keys().collect();
        let links = self.links_among(&new)?;
        for path in new.difference(&links) {
            let file = self.at.0.join(native_relative(path));
            if !file.is_file() || self.keeps.passes_over(&self.at, path)? {
                continue;
            }
            let from = self.texts(asking, path)?;
            let (None, Some(text)) = (&from.committed, &from.file) else {
                continue;
            };
            let text = self.taken_in(path, text)?;
            let mut to = from.clone();
            to.staged = from.staged.clone().or_else(|| Some(text.clone()));
            to.committed = Some(text);
            let is_program = is_program(&file);
            authored.turns.push(Turn {
                is_program,
                ..Turn::new(path.clone(), from, to)
            });
        }
        Ok(())
    }

    /// The files that the commit or the index has below each of `folders`.
    fn below(
        &self,
        folders: &BTreeSet<String>,
    ) -> anyhow::Result<BTreeMap<String, BTreeMap<TreePath, Stands>>> {
        let mut below: BTreeMap<_, BTreeMap<_, _>> = BTreeMap::new();
        if folders.is_empty() {
            return Ok(below);
        }
        let named = folders.iter().map(|folder| TreePath::of_text(folder));
        let named: BTreeSet<TreePath> = named.collect();
        for (path, stands) in self.keeps.keep_below(&self.at, &self.tip, &named)? {
            let mut folders = folders.iter();
            let folder = folders.find(|folder| path.is_below(&TreePath::of_text(folder)));
            let folder = folder.expect("it was asked for below one of them");
            let files = below.entry(folder.clone()).or_default();
            files.insert(path, stands);
        }
        Ok(below)
    }

    /// Those of `paths` that are links or lie behind one, in the checkout or in
    /// its commit.
    pub(crate) fn links_among(&self, paths: &BTreeSet<String>) -> anyhow::Result<BTreeSet<String>> {
        let is_link = |path: &&String| {
            let is = self.in_tip.get(&TreePath::of_text(path));
            let is_committed_so = matches!(is, Some(Some(is)) if is.mode == LINK);
            let file = native_relative(path);
            let mut above = file.ancestors().filter(|at| *at != Path::new(""));
            is_committed_so || above.any(|at| self.at.0.join(at).is_symlink())
        };
        Ok(paths.iter().filter(is_link).cloned().collect())
    }
}

#[cfg(unix)]
fn is_program(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let read = file.metadata();
    read.is_ok_and(|read| read.permissions().mode() & 0o100 != 0)
}

#[cfg(not(unix))]
fn is_program(_: &Path) -> bool {
    false
}
