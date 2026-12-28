//! What the integrations write beside a change to `rwv.toml`: a part of a file,
//! or the whole of one, for the text of `rwv.toml` that stands where it does.

use super::checkout::{InEach, ProjectAt, Texts, Turn};
use crate::integration::SurfacedSource;
use crate::manifest_commit::{self, OldLocks};
use crate::path_spelling::native_relative;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Bytes, Commit, Content, Draft};
use crate::tree_path::TreePath;
use crate::uncommitted::PathDrift;
use crate::vcs::{Files, Stands};
use crate::whose::change::{LineAt, RefAt, RegionAt};
use crate::whose::parts::ProjectFiles;
use crate::whose::regions::{self, PartLeft};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The mode by which a tree has a link.
const LINK: &str = "120000";

#[derive(Default)]
pub(super) struct Authored {
    pub(super) turns: Vec<Turn>,
    pub(super) old_locks: OldLocks,
    /// What the commit no longer has, since each weave makes its own.
    pub(super) untracked: Vec<String>,
    /// Each file of a folder among them, as it stands.
    pub(super) below: BTreeMap<TreePath, Stands>,
    /// The parts that somebody changed, which stay as they are in the file.
    pub(super) changed: Vec<PartLeft>,
    /// What stays as it is, and why, each after the name of who says so.
    pub(super) left: Vec<String>,
    pub(super) told: Vec<String>,
    /// Each file that was looked at, as it stands then.
    pub(super) then: BTreeMap<String, Option<Vec<u8>>>,
}

impl Authored {
    /// `paths` with each untracked folder once, in place of what is below it.
    pub(super) fn named(&self, paths: &[TreePath]) -> Vec<String> {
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
}

impl ProjectAt<'_> {
    /// What the integrations write where the manifest that is committed comes to
    /// that of `in_commit`, and the one in the file to that of `on_disk`. No part
    /// of a file is written while a member's folder is missing, so none is named
    /// then either.
    pub(super) fn authored(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        in_commit: &ProjectFiles<'_>,
        on_disk: &ProjectFiles<'_>,
        lacks_a_member: bool,
    ) -> anyhow::Result<Authored> {
        let mut authored = Authored::default();
        let per_weave = self.per_weave(asking, on_disk)?;
        let mut paths = per_weave.clone();
        for (path, source) in in_commit.authored().into_iter().chain(on_disk.authored()) {
            if source == SurfacedSource::WrittenAtSource {
                paths.insert(path);
            }
        }
        let links = self.links_among(&paths)?;
        let mut from = BTreeMap::new();
        let mut below = self.below(&per_weave)?;
        for path in &per_weave {
            let (store, line) = (self.store.clone(), format!("/{path}"));
            draft.excludes(LineAt { store, line }, true);
            let was = self.vcs.untouched().recorded(&self.at, path, None)?;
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
                let texts = self.texts(asking, path)?;
                let mut is_rwvs = true;
                for text in [&texts.committed, &texts.staged].into_iter().flatten() {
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
            }
        }
        for path in paths.difference(&per_weave) {
            let texts = match links.contains(path) {
                true => InEach {
                    file: std::fs::read(self.at.0.join(native_relative(path))).ok(),
                    ..InEach::default()
                },
                false => self.texts(asking, path)?,
            };
            from.insert(path.clone(), texts);
        }

        // After every text was asked for: a change that comes between shows then.
        let regions::Changed {
            mut left,
            mut handed_over,
        } = regions::changed(self.vcs, on_disk, self.root)?;
        // What stands there is nobody's change: it comes to the committed text.
        let is_stale =
            |path: &TreePath| self.behind.left_behind(&path.to_lossy()) == Some(PathDrift::Stale);
        left.retain(|part| !is_stale(part.path()));
        handed_over.retain(|part| !is_stale(&part.file.path));
        let stays: BTreeSet<&TreePath> = left.iter().map(PartLeft::path).collect();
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
        let mut new = InEach {
            committed: in_commit.written_into(&texts(|of| &of.committed))?,
            staged: in_commit.written_into(&texts(|of| &of.staged))?,
            file: on_disk.written_into(&texts(|of| &of.file))?,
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
                authored.then.insert(path.clone(), from.file.clone());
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
                parts.insert(path.as_str());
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
                authored.turns.push(Turn { path, from, to });
            }
        }
        authored.old_locks = manifest_commit::old_locks(self.vcs, in_commit, self.root, &parts)?;
        authored.changed = left;
        Ok(authored)
    }

    /// The files that each weave makes for itself, by what the snapshot answers
    /// of each: a person may put settings of their own into one at any time.
    fn per_weave(
        &self,
        asking: &Snapshot<'_>,
        on_disk: &ProjectFiles<'_>,
    ) -> anyhow::Result<BTreeSet<String>> {
        let mut per_weave = on_disk.per_weave();
        for path in per_weave.clone() {
            // A folder, or what lies behind a link, has no text to answer with.
            let Ok(Some(Content::Text(Bytes(text)))) = asking.content_of(&self.file_at(&path))
            else {
                continue;
            };
            if !on_disk.is_per_weave_with(&path, &text)? {
                per_weave.remove(&path);
            }
        }
        Ok(per_weave)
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
        let Some((name, commit)) = self.keeps.keep_state(&self.at, &self.seen)? else {
            return Ok(None);
        };
        let said = crate::activate::written_over(self.project, handed_over, &name);
        let (store, mark) = (self.store.clone(), None);
        let restore_point = RefAt::RestorePoint { store, name, mark };
        draft.moves(restore_point, Some(Commit::There(commit)));
        Ok(Some(said))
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
    fn links_among(&self, paths: &BTreeSet<String>) -> anyhow::Result<BTreeSet<String>> {
        let named: Vec<_> = paths.iter().map(|path| TreePath::of_text(path)).collect();
        let tip = Files::Of(self.tip.clone());
        let committed = self.files.has(&self.store, &tip, &named.iter().collect())?;
        let is_link = |path: &&String| {
            let is = committed.get(&TreePath::of_text(path));
            let is_committed_so = matches!(is, Some(Some(is)) if is.mode == LINK);
            let file = native_relative(path);
            let mut above = file.ancestors().filter(|at| *at != Path::new(""));
            is_committed_so || above.any(|at| self.at.0.join(at).is_symlink())
        };
        Ok(paths.iter().filter(is_link).cloned().collect())
    }
}
