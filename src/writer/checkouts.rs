//! A checkout on its way from a commit to another: each file by itself, as
//! every name that a person may write under, and its index, which is replaced
//! whole.
//!
//! The index is held by a lock of the VCS's own kind that this run makes, with
//! the run's id in it, so that one left by a kill is known for ours. While it
//! stands nobody else writes there, and whether the new index still waits tells
//! how far the run came.

use super::aside::{Aside, Side, Swap, Writes};
use super::effects::Makes;
use super::gits_file::GitsFile;
use super::{disk, Laid, Run, Stands};
use crate::parallel;
use crate::path_spelling::{command_word, shell_word};
use crate::plan::OfCheckout;
use crate::tree_path::{NoSuchName, TreePath};
use crate::vcs::{Files, Paths, Place, VcsError, WriteBit};
use crate::whose::change::{CheckoutAt, PathAt, StoreAt};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The very bytes under a name, and whether they're a link's or a program's:
/// what the VCS calls no change is one here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Seen(String);

impl Seen {
    /// A folder is no file.
    pub(super) fn at(at: &Path) -> Result<Option<Self>, String> {
        disk::digest_at(at).map(|digest| digest.map(Self))
    }
}

impl Side for Seen {
    fn stands_at(&self, at: &Path) -> Result<bool, String> {
        Ok(Self::at(at)?.as_ref() == Some(self))
    }
}

/// What a checkout's change found on the disk and laid there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OnDisk {
    pub(super) index: PathBuf,
    /// The index as it stood.
    was: Option<Seen>,
    /// Of each file that the change writes or takes away.
    #[serde(with = "super::entry::shared")]
    paths: Arc<BTreeMap<TreePath, [Option<Seen>; 2]>>,
}

impl OnDisk {
    pub(super) fn paths(&self) -> impl Iterator<Item = &TreePath> {
        self.paths.keys()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OfPath {
    pub(super) at: PathAt,
    /// Whether a commit has the text it had.
    pub(super) was_committed: bool,
    sides: [Option<Seen>; 2],
}

#[derive(Debug, Clone)]
pub(super) struct OfIndex {
    of: OfCheckout,
    index: PathBuf,
    was: Option<Seen>,
}

impl OfPath {
    pub(super) fn told(&self) -> (String, String) {
        let [from, to] = [("the text it had", 0), ("its new text", 1)];
        let told = |(text, n): (&str, usize)| match &self.sides[n] {
            Some(_) => text.to_owned(),
            None => "nothing".to_owned(),
        };
        (told(from), told(to))
    }

    /// What git is given to have here again what the commit has that the checkout came
    /// from, be it nothing.
    pub(super) fn line_back(&self) -> Option<String> {
        let does = match &self.sides[0] {
            _ if !self.was_committed => return None,
            Some(_) => "restore --source=HEAD --staged --worktree",
            None => "clean -f -x",
        };
        let dir = command_word(&self.at.checkout.0);
        let path = self.at.path.to_string();
        let path = shell_word(&path);
        Some(format!("git -C {dir} --literal-pathspecs {does} -- {path}"))
    }

    pub(super) fn swap(&self, id: &str) -> Swap<'_, Seen> {
        let root = &self.at.checkout.0;
        let name = self.at.name();
        let [from, to] = &self.sides;
        Swap::of(
            Aside::within(root, id),
            &name,
            Writes::InCheckout(root.clone()),
            root.join(&name),
            [from.as_ref(), to.as_ref()],
        )
    }
}

impl OfIndex {
    pub(super) fn put(&self, by: &impl Makes, id: &str) -> Result<(), String> {
        let (file, new) = (self.file(id), self.lies(self.aside(id).new_texts()));
        let [old, was] =
            [self.aside(id).old_texts(), self.aside(id).texts_before()].map(|of| self.lies(of));
        let is_still = || Ok(Seen::at(&self.index)? == self.was);
        match file.put_over(by, is_still, [&new, &was, &old])? {
            true => Ok(()),
            false => Err("it was changed in between".to_owned()),
        }
    }

    pub(super) fn put_back(&self, by: &impl Makes, id: &str) -> Result<(), String> {
        let file = self.file(id);
        file.lock(by)?;
        let old = self.lies(self.aside(id).old_texts());
        match Seen::at(&old)? == self.was {
            true => file.put(by, &old),
            false => Err(format!("what stood isn't at {}", old.display())),
        }
    }

    /// Have an index that somebody may have written hold nothing of this run's that the
    /// commit beside it, which `has` the paths so, hasn't. Which those were.
    pub(super) fn gives_back(
        &self,
        run: &Run<'_, '_>,
        id: &str,
        has: &Paths,
    ) -> Result<Vec<TreePath>, String> {
        let (file, files) = (self.file(id), run.writer.files);
        let said = |e: VcsError| format!("{e:#}");
        file.lock(&run.effects)?;
        let stood = Seen::at(&self.index)?;
        let made = self.lies(self.aside(id).texts_before());
        run.clear_if_there(&disk::with_end(&made, ".lock"))
            .map_err(|e| format!("{e:#}"))?;
        run.effects
            .make("copy the index", |by| disk::keep(by, &self.index, &made))
            .map_err(|e| format!("{e:#}"))?;
        let ours = [0, 1].map(|n| self.of.side(n));
        let given = run.effects.make("take the run's texts out of it", |by| {
            files.give_back(by, &self.of.at, &made, &ours, has)
        });
        let given = given.map_err(said)?;
        if given.is_empty() {
            return Ok(given);
        }
        let refreshed = run.effects.make("have it know the files", |by| {
            files.refresh(by, &self.of.at, &made)
        });
        refreshed.map_err(said)?;
        match Seen::at(&self.index)? == stood {
            true => file.put(&run.effects, &made).map(|()| given),
            false => Err("it was changed in between".to_owned()),
        }
    }

    pub(super) fn of(&self) -> &OfCheckout {
        &self.of
    }

    pub(super) fn checkout(&self) -> &CheckoutAt {
        &self.of.at
    }

    pub(super) fn store(&self) -> &StoreAt {
        self.of.store()
    }

    pub(super) fn is_of_a_switch(&self) -> bool {
        self.of.switches()
    }

    fn aside(&self, id: &str) -> Aside {
        Aside::beside(&self.index, id)
    }

    fn file(&self, id: &str) -> GitsFile {
        GitsFile::index(&self.index, id)
    }

    fn lies(&self, folder: PathBuf) -> PathBuf {
        folder.join(self.index.file_name().unwrap_or_default())
    }
}

/// The files of `it` in the order they change: what goes makes room.
pub(super) fn paths_of(it: &OfCheckout, on_disk: &OnDisk) -> Vec<OfPath> {
    let was_own = |(_, [was, _]): &(&TreePath, &[Place; 2])| !matches!(was, Place::Committed(_));
    let own: BTreeSet<&TreePath> = it
        .paths
        .iter()
        .filter(was_own)
        .map(|(path, _)| path)
        .collect();
    let path = |(path, sides): (&TreePath, &[Option<Seen>; 2])| OfPath {
        was_committed: !own.contains(path),
        at: PathAt {
            checkout: it.at.clone(),
            path: path.clone(),
        },
        sides: sides.clone(),
    };
    let mut paths: Vec<OfPath> = on_disk.paths.iter().map(path).collect();
    paths.sort_by_key(|path| path.sides[1].is_some());
    paths
}

pub(super) fn index_of(it: &OfCheckout, on_disk: &OnDisk) -> OfIndex {
    OfIndex {
        of: it.clone(),
        index: on_disk.index.clone(),
        was: on_disk.was.clone(),
    }
}

/// Below this many more a thread costs more than it brings.
const FILES_FOR_A_THREAD: usize = 32;

/// `work` for each of `files`, in their order, side by side where there are many.
pub(super) fn beside_each_other<T: Sync, R: Send>(
    files: &[T],
    work: impl Fn(&T) -> R + Send + Sync,
) -> Vec<R> {
    let jobs = files.len().div_ceil(FILES_FOR_A_THREAD);
    let jobs = jobs.min(parallel::resolve_jobs(None));
    parallel::run_in_parallel(files, jobs, |_, file| work(file))
}

impl Run<'_, '_> {
    fn index_of(&self, at: &CheckoutAt) -> Result<PathBuf, String> {
        let index = self.writer.files.index_of(at);
        index.map_err(|e| format!("{at}: {e:#}"))
    }

    /// The folders aside that `it` needs: that of its files, and its index's.
    pub(super) fn asides_of(&self, it: &OfCheckout, id: &str) -> Result<[Aside; 2], String> {
        let index = self.index_of(&it.at)?;
        Ok([Aside::within(&it.at.0, id), Aside::beside(&index, id)])
    }

    /// Lay the new texts of `all` aside, each as it's to stand.
    pub(super) fn lay_checkouts(&self, all: &[OfCheckout], id: &str) -> Result<(), String> {
        let files = self.writer.files;
        let said = self.make_each("lay the texts of a checkout aside", all, |by, it| {
            let new = Aside::within(&it.at.0, id).new_texts();
            let said = files.lay(by, &it.at, &it.head.to.commit, &it.files(), &new);
            said.map_err(|e| format!("{}: {e:#}", it.at))
        })?;
        let mut laid = all.iter().zip(said);
        laid.try_for_each(|(it, said)| self.is_laid(it, &said, id))
    }

    /// Have what was laid of `it` read-only where it's to be, and tell what git `said`.
    fn is_laid(&self, it: &OfCheckout, said: &str, id: &str) -> Result<(), String> {
        let new = Aside::within(&it.at.0, id).new_texts();
        if !said.trim().is_empty() {
            eprintln!("{}: {}", it.at, said.trim());
        }
        let read_only = self
            .laid_read_only(it, &new)
            .map_err(|e| format!("{}: {e:#}", it.at))?;
        if !read_only.is_empty() {
            self.effects
                .make("have them read-only", |by| {
                    read_only.iter().try_for_each(|path| {
                        let laid = new.join(path.on_disk()?);
                        match laid.is_symlink() {
                            true => Ok(()),
                            false => disk::set_write_bit(by, &laid, WriteBit::ReadOnly),
                        }
                    })
                })
                .map_err(|e| format!("{}: {e:#}", it.at))?;
        }
        Ok(())
    }

    fn laid_read_only<'o>(
        &self,
        it: &'o OfCheckout,
        new: &Path,
    ) -> Result<BTreeSet<&'o TreePath>, VcsError> {
        let mut read_only = it.read_only();
        let named = it.named();
        if it.bit == WriteBit::Writable || named.is_empty() {
            return Ok(read_only);
        }
        let (files, to) = (self.writer.files, &it.head.to.commit);
        let paths = named.keys().copied().collect();
        let committed = files.has(it.store(), &Files::Of(to.clone()), &paths)?;
        for (path, index) in named {
            let unnamed =
                |why: NoSuchName| VcsError::io(format!("failed to read {path}"), why.into());
            let laid = new.join(path.on_disk().map_err(unnamed)?);
            let is_committed = committed[path].as_ref() == Some(index);
            if is_committed
                && !laid.is_symlink()
                && files.recorded_of(&it.at, to, path, &laid)? == index.id
            {
                read_only.insert(path);
            }
        }
        Ok(read_only)
    }

    /// Hold the index of each checkout of `laid`, and say what stands there and
    /// was laid. Whatever changes after this is told by its bytes.
    pub(super) fn hold_checkouts(&self, laid: &Laid) -> Result<Vec<OnDisk>, String> {
        let hold = |it: &OfCheckout| {
            let index = self.index_of(&it.at)?;
            GitsFile::index(&index, &laid.id).lock(&self.effects)?;
            let new = Aside::within(&it.at.0, &laid.id).new_texts();
            let (from, files) = (it.side(0), it.files());
            let files: Vec<_> = files.into_iter().collect();
            let read = |(path, to): &(TreePath, Option<crate::vcs::OnDisk>)| {
                let said = |why| format!("{path} in {}: {why}", it.at);
                let name = path.on_disk().map_err(|why| said(why.to_string()))?;
                let laid = Seen::at(&new.join(&name)).map_err(said)?;
                if laid.is_some() != to.is_some() {
                    return Err(said("its new text wasn't laid".to_owned()));
                }
                // One that can't be read is the look's to name, and so is one that
                // stands where none is to.
                let stood = from[path].file().is_some();
                let stands = stood.then(|| Seen::at(&it.at.0.join(&name)).unwrap_or(None));
                Ok((path.clone(), [stands.flatten(), laid]))
            };
            let paths = beside_each_other(&files, read);
            let paths = paths.into_iter().collect::<Result<_, String>>();
            let paths = Arc::new(paths?);
            let was = Seen::at(&index)?;
            Ok(OnDisk { index, was, paths })
        };
        laid.checkouts.iter().map(hold).collect()
    }

    /// The new indexes, each made of the one that stands and is held.
    pub(super) fn make_indexes(&self, laid: &Laid, on_disk: &[OnDisk]) -> Result<(), String> {
        let indexes = laid.checkouts.iter().zip(on_disk);
        let indexes = indexes.map(|(it, on_disk)| index_of(it, on_disk));
        self.make_those(&indexes.collect::<Vec<_>>(), &laid.id)
    }

    /// Each comes to its name once it's whole, by which a run knows it for made.
    fn make_those(&self, all: &[OfIndex], id: &str) -> Result<(), String> {
        let made = |it: &OfIndex| it.lies(it.aside(id).texts_before());
        let said = |it: &OfIndex, why: String| format!("the index of {}: {why}", it.of.at);
        for it in all {
            self.clear_if_there(&disk::with_end(&made(it), ".lock"))
                .map_err(|e| said(it, format!("{e:#}")))?;
            self.effects
                .make("copy the index", |by| disk::keep(by, &it.index, &made(it)))
                .map_err(|e| said(it, format!("{e:#}")))?;
        }
        let files = self.writer.files;
        self.make_each("note the new files in it", all, |by, it| {
            let noted = files.note_in(by, &it.of.at, &it.of.side(1), &made(it));
            noted.map_err(|e| said(it, format!("{e:#}")))
        })?;
        all.iter().try_for_each(|it| {
            let new = it.lies(it.aside(id).new_texts());
            self.effects
                .make("have the new index whole", |by| {
                    disk::put_into(by, &made(it), &new)
                })
                .map_err(|why| said(it, why))
        })
    }

    /// Without an entry all that lies aside is new, and the lock holds nothing.
    pub(super) fn let_go_of_checkouts(&self, laid: &Laid) {
        for it in &laid.checkouts {
            let Ok(asides) = self.asides_of(it, &laid.id) else {
                continue;
            };
            for aside in asides {
                for laid in [aside.new_texts(), aside.texts_before()] {
                    let _ = self.effects.make("sweep new texts nobody waits for", |by| {
                        disk::sweep_aside(by, &laid)
                    });
                }
            }
        }
    }

    pub(super) fn unlock_all(&self, laid: &Laid) {
        for it in &laid.checkouts {
            if let Ok(index) = self.index_of(&it.at) {
                GitsFile::index(&index, &laid.id).unlock(&self.effects);
            }
        }
    }

    pub(super) fn index_stands(&self, it: &OfIndex, id: &str) -> Result<Stands, String> {
        let waits = disk::exists(&it.lies(it.aside(id).new_texts()));
        let waits = waits.map_err(|e| format!("{e:#}"))?;
        let is_as_it_was = Seen::at(&it.index)? == it.was;
        Ok(match (is_as_it_was, it.file(id).is_locked_by_us()) {
            (true, _) => Stands::From,
            (false, true) if !waits => Stands::To { ours: true },
            (false, false) if !waits => Stands::Beyond,
            _ => Stands::Theirs(format!("the index of {} was changed", it.of.at)),
        })
    }

    pub(super) fn index_on(&self, it: &OfIndex, id: &str) -> Result<(), String> {
        self.ready_indexes(std::slice::from_ref(it), id, |_, why| why)?;
        it.put(&self.effects, id)
    }

    /// Have the new indexes know the files that stand now. Why one can't is told as
    /// `named` says.
    pub(super) fn ready_indexes(
        &self,
        all: &[OfIndex],
        id: &str,
        named: impl Fn(&OfIndex, String) -> String + Send + Sync,
    ) -> Result<(), String> {
        let new = |it: &OfIndex| it.lies(it.aside(id).new_texts());
        let made = |it: &OfIndex| {
            it.file(id).lock(&self.effects)?;
            match disk::exists(&new(it)).map_err(|e| format!("{e:#}"))? {
                true => Ok(()),
                false => self.make_those(std::slice::from_ref(it), id),
            }
        };
        for it in all {
            made(it).map_err(|why| named(it, why))?;
        }
        let files = self.writer.files;
        let refreshed = self.make_each("have it know the new files", all, |by, it| {
            let refreshed = files.refresh(by, &it.of.at, &new(it));
            refreshed.map_err(|e| named(it, format!("{e:#}")))
        });
        refreshed.map(drop)
    }

    /// Git has an empty folder for a submodule that isn't checked out, and calls
    /// the submodule deleted without one.
    fn folders_of_submodules(&self, it: &OfCheckout) {
        for (path, sides) in &*it.paths {
            let [Place::Submodule(from), Place::Submodule(to)] = sides else {
                continue;
            };
            let in_the_way = self.writer.files.in_a_submodules_way(&it.at, path);
            let (None, Ok(named)) = (in_the_way, path.on_disk()) else {
                continue;
            };
            let (root, at) = (&it.at.0, it.at.0.join(named));
            match (from, to) {
                (None, Some(_)) => {
                    let made = self
                        .effects
                        .make("make a submodule's folder", |by| disk::make_folder(by, &at));
                    if let Err(e) = made {
                        eprintln!("{}: {path}: its folder can't be made: {e:#}", it.at);
                    }
                }
                (Some(_), None) => self.effects.make("clear a submodule's empty folder", |by| {
                    disk::clear_folder(by, &at, root)
                }),
                _ => {}
            }
        }
    }

    /// Both indexes are the run's own, and so is the lock. The one that stood
    /// stays where the run ended with everything where it was.
    pub(super) fn let_go_of_index(&self, it: &OfIndex, id: &str, keeps: bool) -> Option<PathBuf> {
        let went_on = Seen::at(&it.index).is_ok_and(|now| now != it.was);
        if went_on && it.file(id).is_locked_by_us() {
            self.folders_of_submodules(&it.of);
        }
        it.file(id).unlock(&self.effects);
        let aside = it.aside(id);
        let folders = [aside.new_texts(), aside.old_texts(), aside.texts_before()];
        let [new, old, was] = folders.map(|of| it.lies(of));
        let stays = (keeps && matches!(disk::exists(&old), Ok(true))).then(|| old.clone());
        if stays.is_none() {
            let _ = self.clear_if_there(&old);
        }
        let _ = self.effects.make("clear the copies aside", |by| {
            disk::clear_copies(by, &was, &new)
        });
        self.remove_if_ours(&aside);
        stays
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    mod bytes;
    mod in_part;
    mod many;
    mod submodules;
    mod to_the_byte;

    use crate::plan::afterwards::Ground;
    use crate::plan::back::{NotBack, WhyNotBack};
    use crate::plan::snapshot::Snapshot;
    use crate::plan::{
        planned_after, Bytes, Change, Draft, FileAt, NoneBack, OfCheckout, Otherwise, Plan,
        Planned, WhyNot,
    };
    use crate::tree_path::TreePath;
    use crate::vcs::{CommitId, OnDisk, RawRefName, Stands, Tracked, WriteBit};
    use crate::whose::change::{BranchAt, CheckoutAt, PathAt, RefAt, Region, RegionAt, Thing};
    use crate::writer::effects::SeesEach;
    use crate::writer::on_disk::sample::{below, git, made, text, Kind, Side, Weave};
    use crate::writer::{Became, Ended, NotWritten};
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    type Does<'t> = &'t dyn Fn(&Path);

    struct Before<F: Fn(usize, &str)>(F);

    impl<F: Fn(usize, &str)> SeesEach for Before<F> {
        fn before(&self, n: usize, what: &str, _: &[u32]) {
            (self.0)(n, what);
        }

        fn after(&self, _: usize) {}
    }

    fn write(dir: &Path, files: &[(&str, &[u8])]) {
        for (path, bytes) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }

    /// The clone "b" on its branch, one commit behind what `to` made of it.
    fn between(
        weave: &Weave,
        from: &[(&str, &[u8])],
        to: impl Fn(&Path),
    ) -> (CheckoutAt, CommitId) {
        let b = weave.dir.join("b");
        write(&b, from);
        git(&b, &["add", "-A"]);
        git(&b, &["commit", "-q", "-m", "from"]);
        to(&b);
        git(&b, &["add", "-A"]);
        git(&b, &["commit", "-q", "-m", "to"]);
        let to = CommitId::parse(&git(&b, &["rev-parse", "HEAD"])).unwrap();
        git(&b, &["reset", "-q", "--hard", "HEAD~1"]);
        (CheckoutAt(b), to)
    }

    fn main_of_b(weave: &Weave) -> BranchAt {
        BranchAt {
            store: weave.store("b"),
            branch: RawRefName::new("main"),
        }
    }

    fn plan_to(weave: &Weave, at: &CheckoutAt, to: &CommitId) -> Planned<Plan> {
        plan_otherwise(weave, at, to, &Otherwise::default())
    }

    fn plan_otherwise(
        weave: &Weave,
        at: &CheckoutAt,
        to: &CommitId,
        otherwise: &Otherwise,
    ) -> Planned<Plan> {
        let planned = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
            let (at, branch) = (at.clone(), main_of_b(weave));
            draft.brings_otherwise(
                at,
                branch,
                to.clone(),
                WriteBit::Writable,
                &[],
                otherwise.clone(),
            );
            Ok(Planned::Plan(draft))
        });
        planned.unwrap()
    }

    #[test]
    fn what_comes_after_a_checkout_can_ask_for_it_and_for_its_branch() {
        let (_dir, weave) = made();
        let (at, to) = between(&weave, &[("f", b"one")], |b| write(b, &[("f", b"two")]));
        let main = weave.branch("b", "main");
        let RefAt::Branch(branch) = main.clone() else {
            unreachable!();
        };
        let grounds = [Thing::Checkout(at.clone()), Thing::Ref(main)].map(Ground::Written);
        let plan = weave.plan(|draft| {
            draft.brings(
                at.clone(),
                branch.clone(),
                to.clone(),
                WriteBit::Writable,
                &[],
            );
            draft.runs(weave.tool("after"), "type it", grounds.to_vec());
        });
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        assert_eq!(went.unwrap().unwrap().way, crate::writer::Way::On);
        assert_eq!(weave.ran(), ["after"]);
    }

    #[test]
    fn a_file_a_checkout_brings_is_not_changed_beside_it_in_one_go() {
        let (_dir, weave) = made();
        let texts = [&b"brought = 0\nown = 0\n"[..], b"brought = 1\nown = 0\n"];
        let [from, to] = texts.map(|text| [("top", text), ("in/a", text)]);
        let (at, to) = between(&weave, &from, |b| write(b, &to));
        for path in ["top", "in/a"] {
            let file = PathAt {
                checkout: at.clone(),
                path: path.into(),
            };
            let region = |draft: &mut Draft<CommitId>| {
                let region = Region::Managed("own".to_owned());
                let region = RegionAt {
                    file: file.clone(),
                    region,
                };
                let [from, to] = ["own = 0\n", "own = 1\n"].map(|text| Bytes(text.into()));
                draft.region(region, vec![(from, to)]);
            };
            let whole = |draft: &mut Draft<CommitId>| {
                draft.writes(FileAt::InCheckout(file.clone()), text("mine"));
            };
            for beside in [&region as &dyn Fn(&mut Draft<CommitId>), &whole] {
                let planned = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
                    draft.brings(
                        at.clone(),
                        main_of_b(&weave),
                        to.clone(),
                        WriteBit::Writable,
                        &[],
                    );
                    beside(&mut draft);
                    Ok(Planned::Plan(draft))
                });
                let why = match planned.unwrap() {
                    Planned::Refused(why) => why,
                    Planned::Plan(plan) => {
                        let went = weave.writer().write(&plan, &weave.typed("write")).this;
                        let stands = std::fs::read_to_string(at.0.join(path)).unwrap();
                        panic!(
                            "{path}: {went:?}, and {stands:?} stands, {:?}",
                            status(&at.0)
                        );
                    }
                    other => panic!("{other:?}"),
                };
                assert!(why.contains(path) && why.contains("in one go"), "{why}");
            }
        }
    }

    fn brought(weave: &Weave, at: &CheckoutAt, to: &CommitId) -> Ended {
        let Planned::Plan(plan) = plan_to(weave, at, to) else {
            panic!("no plan");
        };
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        went.unwrap().unwrap()
    }

    #[test]
    fn what_somebody_stages_once_the_lock_is_gone_is_not_written_over() {
        let (_dir, weave) = made();
        let (at, to) = between(&weave, &[("f", b"one")], |b| write(b, &[("f", b"two")]));
        let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
            panic!("no plan");
        };
        let watch = Before(|_, what: &str| {
            if what == "keep a copy aside" {
                std::fs::remove_file(at.0.join(".git/index.lock")).unwrap();
                write(&at.0, &[("mine", b"mine")]);
                git(&at.0, &["add", "mine"]);
            }
        });
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        assert!(
            matches!(went.this, Err(NotWritten::WentBack(_))),
            "{went:?}"
        );
        assert_eq!(status(&at.0), "A  mine");
        assert_eq!(std::fs::read(at.0.join("f")).unwrap(), b"one");
    }

    fn refused(weave: &Weave, at: &CheckoutAt, to: &CommitId) -> String {
        let all = everything(&at.0);
        let Planned::Refused(why) = plan_to(weave, at, to) else {
            panic!("it was planned");
        };
        assert_eq!(everything(&at.0), all, "{why}");
        why
    }

    /// Every file with its bytes, but for git's own beside the index and HEAD.
    fn everything(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = below(dir);
        files.retain(|file| {
            let within = file.strip_prefix(dir).unwrap();
            let gits = within.strip_prefix(".git");
            gits.is_err()
                || ["index", "HEAD"]
                    .iter()
                    .any(|own| gits == Ok(Path::new(own)))
        });
        let read = |file: PathBuf| {
            let bytes = match std::fs::read_link(&file) {
                Ok(to) => to.into_os_string().into_encoded_bytes(),
                Err(_) => std::fs::read(&file).unwrap(),
            };
            (file, bytes)
        };
        files.into_iter().map(read).collect()
    }

    fn status(dir: &Path) -> String {
        git(dir, &["status", "--porcelain", "--untracked-files=all"])
    }

    #[test]
    fn what_differs_on_the_disk_afterwards_is_what_the_plan_names_and_git_finds_it_clean() {
        let (_dir, weave) = made();
        let member = weave.member().0;
        write(&member, &[("theirs", b"untracked"), ("stays", b"edited")]);
        std::fs::write(member.join("staged"), "staged").unwrap();
        git(&member, &["add", "staged"]);
        let theirs = status(&member);
        let before = everything(&member);
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        let ended = weave.writer().write(&plan, &weave.typed("write")).this;
        let ended = ended.unwrap().unwrap();
        assert!(
            ended.told.iter().all(|told| told.became == Became::Written),
            "{ended:?}"
        );
        let after = everything(&member);
        let mut differ: Vec<_> = before.keys().chain(after.keys()).collect();
        differ.retain(|file| before.get(*file) != after.get(*file));
        differ.sort();
        differ.dedup();
        let Change::Checkout(OfCheckout { paths, .. }) = &plan.changes()[0] else {
            panic!("{plan}");
        };
        let named: Vec<_> = paths
            .keys()
            .map(|path| member.join(path.on_disk().unwrap()))
            .collect();
        assert_eq!(differ, named.iter().collect::<Vec<_>>());
        assert!(!member.join("goes").exists());
        assert_eq!(status(&member), theirs);
        assert_eq!(git(&member, &["diff-files", "--name-only"]), "stays");
        let log = git(&member, &["reflog", "-1", "--format=%gs", "HEAD"]);
        assert!(log.contains(&ended.id), "{log}");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        assert_eq!(
            git(&member, &["rev-parse", "HEAD"]),
            weave.commit("a", "after").as_str()
        );
    }

    #[test]
    fn an_undo_brings_every_byte_and_the_index_back() {
        let (_dir, weave) = made();
        let member = weave.member().0;
        let before = everything(&member);
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(everything(&member), before);
        assert_eq!(status(&member), "");
        assert!(!member.join("made").exists());
    }

    #[test]
    fn an_entry_ends_with_the_paths_it_moved_before_any_of_them_is_shared() {
        let (_dir, weave) = made();
        let from: [(&str, &[u8]); 2] = [("kept", b"same\n"), ("changes", b"one\n")];
        let (at, to) = between(&weave, &from, |b| write(b, &[("changes", b"two\n")]));
        let ended = brought(&weave, &at, &to);
        assert_eq!(ended.way, crate::writer::Way::On);
        assert_eq!(
            ended.moved,
            BTreeMap::from([(at.clone(), vec![TreePath::of_text("changes")])])
        );
        assert_eq!(ended.placed, BTreeMap::new());
        assert_eq!(ended.file_stays, None);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        assert_eq!(std::fs::read(at.0.join("changes")).unwrap(), b"two\n");
        assert_eq!(status(&at.0), "");
        let kept = weave.writer().finished(&weave.store("a")).unwrap();
        assert!(kept[0].is_ok(), "the entry is kept to be taken back");
    }

    #[test]
    fn a_module_goes_into_a_folder_of_its_name_and_back() {
        let (_dir, weave) = made();
        let from: [(&str, &[u8]); 1] = [("src/foo.rs", b"mod foo\n")];
        let (at, to) = between(&weave, &from, |b| {
            std::fs::create_dir(b.join("src/foo")).unwrap();
            std::fs::rename(b.join("src/foo.rs"), b.join("src/foo/mod.rs")).unwrap();
        });
        let before = state(&at);
        brought(&weave, &at, &to);
        assert_eq!(
            std::fs::read(at.0.join("src/foo/mod.rs")).unwrap(),
            b"mod foo\n"
        );
        assert!(!at.0.join("src/foo.rs").exists());
        assert_eq!(status(&at.0), "");
        undo(&weave);
        assert_eq!(state(&at), before);
        assert!(!at.0.join("src/foo").exists());
    }

    /// A file that becomes a folder, a folder that becomes a file, and a link
    /// that becomes a folder with the very text it led to.
    fn turned(weave: &Weave) -> (CheckoutAt, CommitId) {
        let from: [(&str, &[u8]); 4] = [
            (".gitignore", b"ignored"),
            ("both", b"a file\n"),
            ("turns/deep/it", b"in a folder\n"),
            ("led/it", b"the same\n"),
        ];
        #[cfg(unix)]
        std::os::unix::fs::symlink("led", weave.dir.join("b/link")).unwrap();
        between(weave, &from, |b| {
            std::fs::remove_file(b.join("both")).unwrap();
            std::fs::remove_dir_all(b.join("turns")).unwrap();
            #[cfg(unix)]
            std::fs::remove_file(b.join("link")).unwrap();
            write(b, &[("both/it", b"in a folder\n"), ("turns", b"a file\n")]);
            write(b, &[("link/it", b"the same\n")]);
        })
    }

    #[test]
    fn a_file_and_a_folder_of_one_name_change_places_and_back() {
        let (_dir, weave) = made();
        let (at, to) = turned(&weave);
        let before = state(&at);
        let ended = brought(&weave, &at, &to);
        assert_eq!(ended.still_aside, Vec::<PathBuf>::new());
        let read = |path: &str| std::fs::read_to_string(at.0.join(path)).unwrap();
        let texts = ["both/it", "turns", "link/it", "led/it"].map(read);
        assert_eq!(
            texts,
            ["in a folder\n", "a file\n", "the same\n", "the same\n"]
        );
        assert_eq!(status(&at.0), "");
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        undo(&weave);
        assert_eq!(state(&at), before);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_file_is_not_written_in_one_go_with_one_above_or_below_its_name() {
        let (_dir, weave) = made();
        let (at, to) = between(&weave, &[("turns/it", b"in a folder")], |b| {
            std::fs::remove_dir_all(b.join("turns")).unwrap();
            write(b, &[("turns", b"a file"), ("made/deep/it", b"new")]);
        });
        for (path, brought) in [("turns/theirs", "turns"), ("made", "made/deep/it")] {
            let file = PathAt {
                checkout: at.clone(),
                path: path.into(),
            };
            let planned = crate::plan::planned(&weave.writer().snapshot(), &|_, mut draft| {
                draft.brings(
                    at.clone(),
                    main_of_b(&weave),
                    to.clone(),
                    WriteBit::Writable,
                    &[],
                );
                draft.writes(FileAt::InCheckout(file.clone()), text("mine"));
                Ok(Planned::Plan(draft))
            });
            let Planned::Refused(why) = planned.unwrap() else {
                panic!("{path} was planned");
            };
            assert!(why.contains(&format!("brings {brought} itself")), "{why}");
        }
    }

    #[test]
    fn a_folder_with_more_in_it_than_goes_is_named_and_stays() {
        let ways: [(&str, Does<'_>); 6] = [
            ("turns", &|at| write(at, &[("turns/theirs", b"untracked")])),
            ("turns", &|at| write(at, &[("turns/deep/ignored", b"")])),
            ("turns", &|at| {
                std::fs::create_dir(at.join("turns/empty")).unwrap()
            }),
            ("turns", &|at| {
                drop(git(at, &["init", "-q", "turns/deep/theirs"]))
            }),
            ("turns/deep/it", &|at| {
                write(at, &[("turns/deep/it", b"edited")])
            }),
            ("both", &|at| write(at, &[("both", b"edited")])),
        ];
        for (n, (path, disturbs)) in ways.into_iter().enumerate() {
            let (_dir, weave) = made();
            let (at, to) = turned(&weave);
            disturbs(&at.0);
            let folders = || {
                let empty = at.0.join("turns/empty").is_dir();
                (empty, at.0.join("turns/deep/theirs/.git/HEAD").exists())
            };
            let before = folders();
            let why = refused(&weave, &at, &to);
            assert!(why.contains(path), "{n}: {why}");
            assert_eq!(folders(), before, "{n}");
        }
    }

    /// The workweave's checkout of "a" and that clone itself, brought on as one.
    fn both_of_a(weave: &Weave) -> Plan {
        weave.plan(|draft| {
            weave.sample(&[Kind::Checkout], draft);
            weave.brings_clone(draft, "a", "two", Otherwise::default());
        })
    }

    #[test]
    fn two_checkouts_of_one_store_move_in_one_go_and_back() {
        for storage in crate::git::ref_storages() {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), storage);
            let both = [weave.member(), CheckoutAt(weave.dir.join("a"))];
            let before = both.each_ref().map(state);
            let went = weave
                .writer()
                .write(&both_of_a(&weave), &weave.typed("write"));
            let id = went.this.unwrap().unwrap().id;
            for (at, to) in both.iter().zip(["after", "two"]) {
                assert_eq!(
                    git(&at.0, &["rev-parse", "HEAD"]),
                    weave.commit("a", to).as_str()
                );
                assert_eq!(status(&at.0), "");
                // In tables git writes the log of the checkout alone that it runs in.
                let log = match storage {
                    [] => "HEAD",
                    _ => "@{0}",
                };
                let log = git(&at.0, &["reflog", "-1", "--format=%gs", log]);
                assert!(log.contains(&id), "{storage:?} {at}: {log}");
            }
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
            undo(&weave);
            assert_eq!(both.each_ref().map(state), before);
        }
    }

    #[test]
    fn a_checkout_that_is_on_another_branch_by_then_has_neither_branch_moved() {
        for storage in crate::git::ref_storages() {
            let dir = crate::tempdir().unwrap();
            let weave = Weave::make(&dir.path().join("weave"), storage);
            let a = weave.dir.join("a");
            let plan = both_of_a(&weave);
            let switches = Before(|_, what: &str| {
                if what == "prepare the refs" {
                    git(&a, &["symbolic-ref", "HEAD", "refs/heads/back"]);
                }
            });
            let writer = weave.watched(&switches);
            let went = writer.write(&plan, &weave.typed("write")).this;
            assert!(went.is_err(), "{went:?}");
            for branch in ["main", "back"] {
                let stands = git(&a, &["rev-parse", branch]);
                assert_eq!(stands, weave.commit("a", "three").as_str(), "{branch}");
            }
            let member = git(&weave.member().0, &["rev-parse", "HEAD"]);
            assert_eq!(member, weave.commit("a", "before").as_str());
            assert_eq!(std::fs::read_to_string(a.join("f")).unwrap(), "three");
        }
    }

    /// Git knows such an edit only by the index being no newer than the file.
    #[test]
    fn an_edit_as_long_and_as_old_as_the_text_before_is_still_seen_afterwards() {
        let (_dir, weave) = made();
        let member = weave.member().0;
        let index = weave.store("a").0.join("worktrees/member/index");
        let then = std::time::SystemTime::now() - std::time::Duration::from_secs(1000);
        let stamp = |file: &Path| {
            let file = std::fs::OpenOptions::new().append(true).open(file).unwrap();
            file.set_modified(then).unwrap();
        };
        git(&member, &["config", "core.trustctime", "false"]);
        stamp(&member.join("stays"));
        git(&member, &["update-index", "--refresh"]);
        write(&member, &[("stays", b"STAYS\n")]);
        [member.join("stays"), index]
            .iter()
            .for_each(|file| stamp(file));
        let sees = || git(&member, &["diff-files", "--name-only"]);
        assert_eq!(sees(), "stays");
        let writer = weave.writer();
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        assert_eq!(sees(), "stays");
    }

    #[test]
    fn an_edit_in_the_way_is_named_and_nothing_is_written() {
        let staged = |at: &Path| {
            std::fs::write(at.join("changes"), "staged").unwrap();
            git(at, &["add", "changes"]);
            std::fs::write(at.join("changes"), "one").unwrap();
        };
        let ways: [(&str, Does<'_>); 8] = [
            ("changes", &|at| {
                drop(git(at, &["rm", "-q", "--cached", "changes"]))
            }),
            ("changes", &|at| {
                std::fs::write(at.join("changes"), "a person's").unwrap()
            }),
            ("changes", &staged),
            ("changes", &|at| {
                git(at, &["update-index", "--assume-unchanged", "changes"]);
                std::fs::write(at.join("changes"), "hidden").unwrap();
            }),
            ("changes", &|at| {
                std::fs::remove_file(at.join("changes")).unwrap()
            }),
            ("made/it", &|at| write(at, &[("made/it", b"untracked")])),
            ("made/it", &|at| drop(git(at, &["init", "-q", "made"]))),
            ("dir/it", &|at| drop(git(at, &["init", "-q", "dir"]))),
        ];
        for (n, (path, disturbs)) in ways.into_iter().enumerate() {
            let (_dir, weave) = made();
            let from: [(&str, &[u8]); 2] = [("changes", b"one"), ("dir/it", b"one")];
            let (at, to) = between(&weave, &from, |b| {
                write(
                    b,
                    &[("changes", b"two"), ("dir/it", b"two"), ("made/it", b"new")],
                );
            });
            disturbs(&at.0);
            let why = refused(&weave, &at, &to);
            assert!(why.contains(path), "{n}: {why}");
        }
    }

    /// A text in the store of "b" that no commit has.
    fn text_of_none(weave: &Weave, text: &str) -> Tracked {
        let file = weave.dir.join("text-of-none");
        std::fs::write(&file, text).unwrap();
        let args = ["hash-object", "-w", "--no-filters", file.to_str().unwrap()];
        Tracked {
            mode: "100644".to_owned(),
            id: git(&weave.dir.join("b"), &args),
        }
    }

    fn named<T: Clone>(all: &[(&str, T)]) -> BTreeMap<TreePath, T> {
        let all = all.iter();
        all.map(|(path, is)| (TreePath::of_text(path), is.clone()))
            .collect()
    }

    /// The clone "b" with paths of every sort beside what a commit has, the
    /// commit it can go to with them named, and one after that.
    struct Sorts {
        at: CheckoutAt,
        to: CommitId,
        then: CommitId,
        otherwise: Otherwise,
    }

    fn sorts(weave: &Weave) -> Sorts {
        let from: [(&str, &[u8]); 8] = [
            ("added", b"marks\n"),
            ("answered", b"marks\n"),
            ("conflict", b"tip\n"),
            ("generated", b"old\n"),
            ("goes", b"tip\n"),
            ("same", b"same\n"),
            ("staged", b"tip\n"),
            ("stays", b"stays\n"),
        ];
        let (at, to) = between(weave, &from, |b| {
            write(
                b,
                &[
                    ("added", b"answer and more\n"),
                    ("answered", b"answer\n"),
                    ("conflict", b"<<<\n"),
                    ("copied", b"copied\n"),
                    ("generated", b"new\n"),
                    ("goes", b"still\n"),
                    ("onesided", b"<<< gone\n"),
                    ("staged", b"from to\n"),
                ],
            );
        });
        let b = &at.0;
        git(b, &["checkout", "-q", "--detach", to.as_str()]);
        write(b, &[("conflict", b"resolved\n"), ("same", b"changed\n")]);
        git(b, &["rm", "-q", "onesided"]);
        git(b, &["commit", "-q", "-a", "-m", "then"]);
        let then = CommitId::parse(&git(b, &["rev-parse", "HEAD"])).unwrap();
        git(b, &["checkout", "-q", "main"]);

        let answer: &[u8] = b"answer\n";
        write(b, &[("added", answer), ("answered", answer)]);
        write(b, &[("staged", b"answer\nother\n")]);
        git(b, &["add", "added", "answered", "staged"]);
        git(b, &["rm", "-q", "goes"]);
        write(b, &[("generated", b"rwv's\n"), ("copied", b"copied\n")]);

        let of = |text| Some(text_of_none(weave, text));
        let [base, ours, theirs] = ["base", "ours", "theirs"].map(of);
        let alike = |text| Stands::alike(of(text));
        let apart = |index, file: Option<_>| Stands {
            index,
            file: file.map(OnDisk::Recorded),
        };
        let otherwise = Otherwise {
            conflicts: named(&[
                (
                    "conflict",
                    ([base.clone(), ours.clone(), theirs.clone()], of("<<<\n")),
                ),
                ("onesided", ([base, None, theirs.clone()], of("<<< gone\n"))),
                ("same", ([None, ours, theirs], of("same\n"))),
            ]),
            taken_up: named(&[
                ("added", alike("answer\n")),
                ("answered", alike("answer\n")),
                ("copied", apart(None, of("copied\n"))),
                ("generated", apart(of("old\n"), of("rwv's\n"))),
                ("goes", Stands::alike(None)),
                ("staged", alike("answer\nother\n")),
            ]),
            comes_to: named(&[("goes", Stands::alike(None)), ("staged", alike("mended\n"))]),
            ..Otherwise::default()
        };
        Sorts {
            at,
            to,
            then,
            otherwise,
        }
    }

    /// The files, what the index has, and what git makes of both.
    fn state(at: &CheckoutAt) -> (BTreeMap<PathBuf, Vec<u8>>, String, String) {
        let mut files = everything(&at.0);
        files.retain(|file, _| file.strip_prefix(at.0.join(".git")).is_err());
        (files, git(&at.0, &["ls-files", "-s"]), status(&at.0))
    }

    fn undo(weave: &Weave) {
        let writer = weave.writer();
        let kept = writer.finished(&weave.store("a")).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
    }

    #[test]
    fn conflicts_and_staged_texts_come_to_stand_as_named_and_an_undo_takes_them_back() {
        let (_dir, weave) = made();
        let Sorts {
            at,
            to,
            then,
            otherwise,
        } = sorts(&weave);
        let first = state(&at);
        let Planned::Plan(plan) = plan_otherwise(&weave, &at, &to, &otherwise) else {
            panic!("no plan");
        };
        let said = plan.to_string();
        let named = "added ready to commit, copied not tracked, generated edited, \
                     staged ready to commit to ";
        assert!(said.contains(named), "{said}");
        let named = "conflict in conflict, onesided in conflict, same in conflict, \
                     staged ready to commit, on main, with 7 paths";
        assert!(said.contains(named), "{said}");
        let since = |path: &str| at.0.join(path).metadata().unwrap().modified().unwrap();
        let untouched = ["answered", "copied", "same"];
        let before = untouched.map(since);
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        let told = went.unwrap().unwrap().told;
        assert!(told.iter().all(|told| told.became == Became::Written));
        let second = state(&at);
        assert_eq!(
            second.2, "UU conflict\nD  goes\nDU onesided\nAA same\nM  staged",
            "{said}"
        );
        for (path, text) in [
            ("added", "answer and more\n"),
            ("conflict", "<<<\n"),
            ("generated", "new\n"),
            ("onesided", "<<< gone\n"),
            ("staged", "mended\n"),
        ] {
            assert_eq!(std::fs::read_to_string(at.0.join(path)).unwrap(), text);
        }
        assert_eq!(untouched.map(since), before);
        for (n, stage) in otherwise.conflicts[&"conflict".into()].0.iter().enumerate() {
            let id = git(&at.0, &["rev-parse", &format!(":{}:conflict", n + 1)]);
            assert_eq!(id, stage.as_ref().unwrap().id);
        }

        brought(&weave, &at, &then);
        assert_eq!(status(&at.0), "D  goes\nM  staged");
        undo(&weave);
        assert_eq!(state(&at), second);
        // Nothing but what an entry holds has the person's texts by now.
        git(&at.0, &["gc", "-q", "--prune=now"]);
        let writer = weave.writer();
        let finished = writer.finished(&weave.store("a")).unwrap();
        let of_first = finished
            .iter()
            .flatten()
            .find(|entry| entry.takes_back().is_none() && entry.changes() == plan.changes());
        let back = writer.taking_back(of_first.unwrap()).unwrap().unwrap();
        writer.write(&back, &weave.typed("undo")).this.unwrap();
        assert_eq!(state(&at), first);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_run_that_goes_back_leaves_every_sort_as_it_was_and_the_index_to_the_byte() {
        let (_dir, weave) = made();
        let Sorts {
            at, to, otherwise, ..
        } = sorts(&weave);
        let again = weave.dir.join("again");
        let add = ["worktree", "add", "-q", "--detach", again.to_str().unwrap()];
        git(&at.0, &add);
        let before = everything(&at.0);
        let Planned::Plan(plan) = plan_otherwise(&weave, &at, &to, &otherwise) else {
            panic!("no plan");
        };
        let watch = Before(|_, what: &str| {
            if what == "put git's file in its place" {
                git(&again, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            }
        });
        let writer = weave.watched(&watch);
        let went = writer.write(&plan, &weave.typed("write")).this;
        assert!(matches!(went, Err(NotWritten::WentBack(_))), "{went:?}");
        assert_eq!(everything(&at.0), before);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_conflict_that_was_resolved_since_is_not_gone_on_from() {
        let (_dir, weave) = made();
        let Sorts {
            at,
            to,
            then,
            otherwise,
        } = sorts(&weave);
        let Planned::Plan(plan) = plan_otherwise(&weave, &at, &to, &otherwise) else {
            panic!("no plan");
        };
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        let Planned::Plan(plan) = plan_to(&weave, &at, &then) else {
            panic!("no plan");
        };
        git(&at.0, &["add", "conflict"]);
        let before = everything(&at.0);
        let went = writer.write(&plan, &weave.typed("write")).this;
        assert!(matches!(went, Err(NotWritten::Moved(_))), "{went:?}");
        assert_eq!(everything(&at.0), before);
        brought(&weave, &at, &then);
        assert_eq!(status(&at.0), "D  goes\nM  staged");
    }

    /// No path of the entry's has it, for it stands the same before and after.
    #[test]
    fn an_answer_that_was_staged_and_went_into_the_commit_is_staged_again() {
        let (_dir, weave) = made();
        let from: [(&str, &[u8]); 2] = [("answered", b"<<<\n"), ("f", b"from\n")];
        let (at, to) = between(&weave, &from, |b| {
            write(b, &[("answered", b"answer\n"), ("f", b"to\n")]);
        });
        write(&at.0, &[("answered", b"answer\n")]);
        git(&at.0, &["add", "answered"]);
        let answer = Stands::alike(Some(text_of_none(&weave, "answer\n")));
        let otherwise = Otherwise {
            taken_up: named(&[("answered", answer)]),
            ..Otherwise::default()
        };
        let before = state(&at);
        assert_eq!(before.2, "M  answered");
        let Planned::Plan(plan) = plan_otherwise(&weave, &at, &to, &otherwise) else {
            panic!("no plan");
        };
        let writer = weave.writer();
        writer.write(&plan, &weave.typed("write")).this.unwrap();
        assert_eq!(status(&at.0), "");
        let kept = writer.finished(&weave.store("a")).unwrap();
        let (reached, _) = writer.within_reach(kept[0].as_ref().unwrap());
        let [change] = &reached[..] else {
            panic!("{reached:?}");
        };
        let Change::Checkout(it) = change.change() else {
            panic!("{change:?}");
        };
        assert!(it.paths.keys().eq([&"f".into()]));
        let undo = weave.plan(|draft| draft.takes_back(change.clone()));
        writer.write(&undo, &weave.typed("undo")).this.unwrap();
        assert_eq!(state(&at), before);
    }

    /// File and index are as the commit has them then, so nothing of a person's is in
    /// the way.
    #[test]
    fn a_conflict_put_back_to_the_commits_own_goes_back_and_an_answer_to_it_does_not() {
        let ways: [(&[&str], Option<&[u8]>); 4] = [
            (&["reset", "-q", "--hard"], None),
            (&["add", "conflict"], None),
            (&["add", "conflict"], Some(b"an answer\n")),
            (&["status"], Some(b"an answer\n")),
        ];
        for (args, answer) in ways {
            let (_dir, weave) = made();
            let from: [(&str, &[u8]); 1] = [("conflict", b"tip\n")];
            let (at, to) = between(&weave, &from, |b| write(b, &[("conflict", b"<<<\n")]));
            let of = |text| Some(text_of_none(&weave, text));
            let otherwise = Otherwise {
                conflicts: named(&[(
                    "conflict",
                    ([of("base"), of("ours"), of("theirs")], of("<<<\n")),
                )]),
                ..Otherwise::default()
            };
            let first = state(&at);
            let Planned::Plan(plan) = plan_otherwise(&weave, &at, &to, &otherwise) else {
                panic!("no plan");
            };
            let writer = weave.writer();
            writer.write(&plan, &weave.typed("write")).this.unwrap();
            if let Some(answer) = answer {
                write(&at.0, &[("conflict", answer)]);
            }
            git(&at.0, args);
            let before = state(&at);
            let kept = writer.finished(&weave.store("a")).unwrap();
            match writer.taking_back(kept[0].as_ref().unwrap()).unwrap() {
                Ok(back) => {
                    assert_eq!(answer, None, "{args:?}");
                    writer.write(&back, &weave.typed("undo")).this.unwrap();
                    assert_eq!(state(&at), first, "{args:?}");
                    undo(&weave);
                    assert_eq!(state(&at), before, "{args:?}");
                }
                Err(NoneBack::For(not_back)) => {
                    assert!(answer.is_some(), "{not_back:?}");
                    let [NotBack { why, .. }] = &not_back[..] else {
                        panic!("{not_back:?}");
                    };
                    let is_it =
                        |paths: &BTreeMap<TreePath, String>| paths.keys().eq([&"conflict".into()]);
                    assert!(matches!(why, WhyNotBack::Paths(paths) if is_it(paths)));
                    assert_eq!(state(&at), before, "{args:?}");
                }
                Err(other) => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn a_plan_on_top_of_one_that_leaves_conflicts_goes_on_from_them() {
        let (_dir, weave) = made();
        let Sorts {
            at,
            to,
            then,
            otherwise,
        } = sorts(&weave);
        let first_of_all = state(&at);
        let writer = weave.writer();
        let now = writer.snapshot();
        let Planned::Plan(first) = plan_otherwise(&weave, &at, &to, &otherwise) else {
            panic!("no plan");
        };
        let next = planned_after(&now.after(&first), &|_, mut draft| {
            draft.brings(
                at.clone(),
                main_of_b(&weave),
                then.clone(),
                WriteBit::Writable,
                &[],
            );
            Ok(Planned::Plan(draft))
        });
        let Ok(Planned::Plan(next)) = next else {
            panic!("{next:?}");
        };
        let said = next.plan().to_string();
        assert!(said.contains("conflict in conflict"), "{said}");
        let both = first.and(&now, next);
        let Ok(Planned::Plan(both)) = both else {
            panic!("{both:?}");
        };
        writer.write(&both, &weave.typed("write")).this.unwrap();
        assert_eq!(status(&at.0), "D  goes\nM  staged");
        assert_eq!(git(&at.0, &["rev-parse", "HEAD"]), then.as_str());
        undo(&weave);
        assert_eq!(state(&at), first_of_all);
    }

    #[test]
    fn what_cannot_be_brought_as_named_is_refused_in_the_words_the_question_gives() {
        type Changes<'t> = &'t dyn Fn(&Path, &mut Otherwise);
        let submodule = || {
            Some(Tracked {
                mode: "160000".to_owned(),
                id: "1".repeat(40),
            })
        };
        let ways: [(&str, Changes<'_>); 11] = [
            ("conflict: it was changed", &|b, _| {
                write(b, &[("conflict", b"edited\n")]);
            }),
            ("conflict can't be in conflict and come", &|_, named| {
                let none = Stands::alike(None);
                named.comes_to.insert("conflict".into(), none);
            }),
            ("conflict is in conflict, and no side", &|_, named| {
                named
                    .conflicts
                    .insert("conflict".into(), ([None, None, None], None));
            }),
            ("conflict: rwv can't take up a submodule", &|_, named| {
                named.conflicts.get_mut(&"conflict".into()).unwrap().0[1] = submodule();
            }),
            ("staged: its text 2222", &|_, named| {
                let staged = named.comes_to.get_mut(&"staged".into()).unwrap();
                staged.index.as_mut().unwrap().id = "2".repeat(40);
            }),
            ("generated: its text 2222", &|_, named| {
                let generated = named.taken_up.get_mut(&"generated".into()).unwrap();
                let id = "2".repeat(40);
                let mode = "100644".to_owned();
                generated.file = Some(OnDisk::Recorded(Tracked { mode, id }));
            }),
            ("answered: it was changed", &|b, _| {
                write(b, &[("answered", b"another\n")]);
            }),
            ("answered: it isn't staged", &|b, _| {
                drop(git(b, &["reset", "-q", "answered"]));
            }),
            ("copied: it isn't staged", &|b, _| {
                drop(git(b, &["add", "copied"]));
            }),
            ("added: it has something staged", &|_, named| {
                named.taken_up.remove(&"added".into());
            }),
            ("goes: a file", &|b, _| write(b, &[("goes", b"again\n")])),
        ];
        for (said, changes) in ways {
            let (_dir, weave) = made();
            let Sorts {
                at,
                to,
                mut otherwise,
                ..
            } = sorts(&weave);
            let writer = weave.writer();
            let now = writer.snapshot();
            let asks = |now: &Snapshot<'_>, otherwise: &Otherwise| {
                now.why_not(&at, &|draft: &mut Draft<CommitId>| {
                    let (to, otherwise) = (to.clone(), otherwise.clone());
                    let on = main_of_b(&weave);
                    draft.brings_otherwise(at.clone(), on, to, WriteBit::Writable, &[], otherwise);
                })
            };
            assert_eq!(asks(&now, &otherwise), None);
            changes(&at.0, &mut otherwise);
            let before = everything(&at.0);
            let Planned::Refused(why) = plan_otherwise(&weave, &at, &to, &otherwise) else {
                panic!("{said}: it was planned");
            };
            assert!(why.contains(said), "{said}: {why}");
            let named = format!("{at}: ");
            let why = why.strip_prefix(&named).map_or(why.clone(), str::to_owned);
            let asked = asks(&writer.snapshot(), &otherwise);
            assert_eq!(asked, Some(WhyNot::Refused(why)));
            assert_eq!(everything(&at.0), before, "{said}");
        }
    }

    #[test]
    fn a_file_comes_to_be_in_conflict_where_the_checkout_stays_on_its_commit_and_an_undo_ends_it() {
        let (_dir, weave) = made();
        let Sorts { at, otherwise, .. } = sorts(&weave);
        let tip = CommitId::parse(&git(&at.0, &["rev-parse", "main"])).unwrap();
        let (stages, _) = otherwise.conflicts[&"same".into()].clone();
        let marked = Some(text_of_none(&weave, "<<< marked\n"));
        let before = state(&at);
        let of_its_own = Otherwise {
            conflicts: named(&[
                ("same", (stages.clone(), marked)),
                ("stays", (stages, None)),
            ]),
            ..Otherwise::default()
        };
        let Planned::Plan(plan) = plan_otherwise(&weave, &at, &tip, &of_its_own) else {
            panic!("no plan");
        };
        weave
            .writer()
            .write(&plan, &weave.typed("write"))
            .this
            .unwrap();
        let same = std::fs::read_to_string(at.0.join("same")).unwrap();
        assert_eq!(same, "<<< marked\n");
        assert!(!at.0.join("stays").exists());
        let stands = status(&at.0);
        let is_both = |path: &str| stands.contains(&format!("AA {path}"));
        assert!(is_both("same") && is_both("stays"), "{stands}");
        undo(&weave);
        assert_eq!(state(&at), before);
        let Planned::Plan(nothing) = plan_to(&weave, &at, &tip) else {
            panic!("no plan");
        };
        assert!(nothing.does_nothing(), "{nothing}");
    }

    #[test]
    fn a_name_that_reads_as_a_pattern_is_one_file() {
        let (_dir, weave) = made();
        let from: [(&str, &[u8]); 4] = [
            ("[id].tsx", b"one"),
            ("i.tsx", b"one"),
            ("d.tsx", b"one"),
            (":(top)x", b"one"),
        ];
        let from = &from[..if cfg!(windows) { 3 } else { 4 }];
        let (at, to) = between(&weave, from, |b| {
            write(b, &[("[id].tsx", b"two")]);
            #[cfg(unix)]
            write(b, &[("*", b"star"), (":(top)x", b"two")]);
        });
        write(&at.0, &[("i.tsx", b"edited")]);
        brought(&weave, &at, &to);
        assert_eq!(std::fs::read(at.0.join("i.tsx")).unwrap(), b"edited");
        assert_eq!(std::fs::read(at.0.join("[id].tsx")).unwrap(), b"two");
        assert_eq!(status(&at.0), "M i.tsx");
    }

    /// As git itself writes them in a clone of its own.
    #[test]
    fn texts_are_written_as_git_writes_them_there() {
        let set = |b: &Path, key: &str, value: &str| drop(git(b, &["config", key, value]));
        let ways: [(&str, Does<'_>, &str); 3] = [
            ("autocrlf", &|b| set(b, "core.autocrlf", "true"), ""),
            (
                "an attribute that comes with the commit",
                &|_| {},
                "*.txt text eol=crlf\n",
            ),
            (
                "a filter",
                &|b| {
                    set(b, "filter.up.smudge", "tr a-z A-Z");
                    set(b, "filter.up.clean", "tr A-Z a-z");
                    set(b, "filter.up.required", "true");
                },
                "*.txt filter=up\n",
            ),
        ];
        for (named, sets, attributes) in ways {
            let (_dir, weave) = made();
            let from: [(&str, &[u8]); 2] = [("in/a.txt", b"one\nmore\n"), ("bin", b"\0\n")];
            let (at, to) = between(&weave, &from, |b| {
                write(b, &[("in/a.txt", b"two\nmore\n"), ("bin", b"\0\n\n")]);
                write(b, &[(".gitattributes", attributes.as_bytes())]);
            });
            sets(&at.0);
            let laid_by_git = || {
                git(&at.0, &["rm", "-r", "-q", "--cached", "."]);
                git(&at.0, &["reset", "-q", "--hard"]);
            };
            laid_by_git();
            let texts = || {
                let mut texts = everything(&at.0);
                texts.retain(|file, _| file.strip_prefix(at.0.join(".git")).is_err());
                texts
            };
            let before = texts();
            brought(&weave, &at, &to);
            assert_eq!(status(&at.0), "", "{named}");
            undo(&weave);
            assert_eq!(status(&at.0), "", "{named}");
            assert_eq!(texts(), before, "{named}");
            brought(&weave, &at, &to);
            assert_eq!(status(&at.0), "", "{named}");
            let of_ours = texts();
            laid_by_git();
            assert_eq!(texts(), of_ours, "{named}");
            let text = std::fs::read(at.0.join("in/a.txt")).unwrap();
            assert_ne!(text, b"two\nmore\n", "{named}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn programs_and_links_come_as_what_they_are() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let (_dir, weave) = made();
        let from: [(&str, &[u8]); 2] = [("run", b"run"), ("link", b"a file")];
        let (at, to) = between(&weave, &from, |b| {
            std::fs::set_permissions(b.join("run"), PermissionsExt::from_mode(0o755)).unwrap();
            std::fs::remove_file(b.join("link")).unwrap();
            symlink("run", b.join("link")).unwrap();
        });
        brought(&weave, &at, &to);
        assert_eq!(status(&at.0), "");
        assert_ne!(
            at.0.join("run").metadata().unwrap().permissions().mode() & 0o100,
            0
        );
        assert_eq!(
            std::fs::read_link(at.0.join("link")).unwrap(),
            Path::new("run")
        );
    }

    #[test]
    fn a_mark_of_a_persons_and_a_submodule_beside_it_stay() {
        let (_dir, weave) = made();
        let sub = weave.dir.join("c");
        let (at, to) = between(&weave, &[("marked", b"one")], |b| {
            write(b, &[("marked", b"two")]);
        });
        let b = &at.0;
        let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
        git(b, &[&add[..], &[sub.to_str().unwrap(), "sub"]].concat());
        git(b, &["update-index", "--assume-unchanged", "marked"]);
        write(b, &[("sub/f", b"edited")]);
        let of_sub = everything(&b.join("sub"));
        brought(&weave, &at, &to);
        assert_eq!(everything(&b.join("sub")), of_sub);
        assert_eq!(git(b, &["ls-files", "-v", "marked"]), "h marked");
        assert_eq!(
            git(b, &["ls-files", "-s", "sub"]).split(' ').next(),
            Some("160000")
        );
    }

    #[test]
    fn a_checkout_rwv_does_not_write_in_is_refused_by_name() {
        let ways: [(&str, Does<'_>); 2] = [
            ("stopped", &|b| {
                let head = git(b, &["rev-parse", "HEAD"]);
                std::fs::write(b.join(".git/MERGE_HEAD"), head + "\n").unwrap();
            }),
            ("is in use in", &|b| {
                let add = ["worktree", "add", "-q", "--force", "../again", "main"];
                git(b, &add);
            }),
        ];
        for (said, is) in ways {
            let (_dir, weave) = made();
            let (at, to) = between(&weave, &[("x", b"one")], |b| write(b, &[("x", b"two")]));
            is(&at.0);
            let why = refused(&weave, &at, &to);
            assert!(why.contains(said), "{said}: {why}");
        }
    }

    /// The branch moves only while no other checkout comes to be on it.
    #[test]
    fn a_second_checkout_that_comes_onto_the_branch_meanwhile_has_all_go_back() {
        let (_dir, weave) = made();
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        let again = weave.dir.join("again");
        let add = ["worktree", "add", "-q", "--detach", again.to_str().unwrap()];
        git(&weave.dir.join("a"), &add);
        let watch = Before(|_, what: &str| {
            if what == "put git's file in its place" {
                git(&again, &["symbolic-ref", "HEAD", "refs/heads/member"]);
            }
        });
        let went = weave
            .watched(&watch)
            .write(&plan, &weave.typed("write"))
            .this;
        let Err(NotWritten::WentBack(ended)) = went else {
            panic!("{went:?}");
        };
        assert!(ended.why[0].contains("again"), "{ended:?}");
        assert_eq!(weave.sides_of(plan.changes()), [Side::From]);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    /// Of four files one is new, and ignored, one changed, one lies aside just then, and
    /// one is not come to yet.
    #[cfg(unix)]
    #[test]
    fn what_could_not_be_put_back_is_told_as_rwvs_with_the_line_that_brings_the_older_back() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, weave) = made();
        let old: [(&str, &[u8]); 4] = [
            (".gitignore", b"a*\n"),
            ("in/b [it's] changed", b"old\n"),
            ("in/c half", b"old\n"),
            ("in/d", b"old\n"),
        ];
        let (at, to) = between(&weave, &old, |b| {
            write(b, &[("in/a new", b"new\n")]);
            for (path, _) in &old[1..] {
                write(b, &[(path, b"new\n")]);
            }
            git(b, &["add", "-A", "-f"]);
        });
        let before = everything(&at.0);
        let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
            panic!("no plan");
        };
        let folder = at.0.join("in");
        let may = |mode| {
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        let puts = Cell::new(0);
        let watch = Before(|_, what: &str| {
            puts.set(puts.get() + usize::from(what == "put it in its place"));
            if puts.get() == 3 {
                may(0o555);
            }
        });
        let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
        let closed = std::fs::write(folder.join("probe"), "").is_err();
        may(0o755);
        if !closed {
            return crate::report_skip("this user writes in every folder");
        }
        let why = went.this.unwrap_err();
        assert!(matches!(why, NotWritten::WentBack(_)), "{why}");
        assert!(weave.entry_files().is_empty());
        assert_ne!(everything(&at.0), before);

        let why = why.to_string();
        let each: Vec<&str> = why.split("left: ").skip(1).collect();
        let whose = [
            "is rwv's, not yours. Once nothing is in the way there, this removes it",
            "is rwv's, not yours. Once nothing is in the way there, this brings back",
            "nothing stands there now. Once nothing is in the way there, this brings back",
        ];
        assert_eq!(each.len(), whose.len(), "{why}");
        for (said, whose) in each.iter().zip(whose) {
            assert!(said.contains(whose), "{why}");
            let line = said.split('`').nth(1).unwrap();
            let typed = crate::test_env::command("sh").args(["-c", line]).output();
            let typed = typed.unwrap();
            assert!(typed.status.success(), "{line}: {typed:?}");
        }
        let files = |all: BTreeMap<PathBuf, Vec<u8>>| all.into_keys().collect::<Vec<_>>();
        assert_eq!(files(everything(&at.0)), files(before));
        assert_eq!(status(&at.0), "");
        for (path, text) in old {
            assert_eq!(std::fs::read(at.0.join(path)).unwrap(), text, "{path}");
        }
        brought(&weave, &at, &to);
    }

    /// In a folder of a person's, whichever way the run goes from there.
    #[test]
    fn a_repository_made_where_a_file_goes_or_comes_once_the_look_is_over_stays_whole() {
        for path in ["made", "goes"] {
            let (_dir, weave) = made();
            let plan = weave.plan_of_all(&[Kind::Checkout]);
            let theirs = weave.member().0.join(path);
            let watch = Before(|_, what: &str| {
                if what == "write the entry" {
                    std::fs::create_dir_all(&theirs).unwrap();
                    git(&theirs, &["init", "-q"]);
                }
            });
            let went = weave
                .watched(&watch)
                .write(&plan, &weave.typed("write"))
                .this;
            let Err(NotWritten::WentBack(ended)) = went else {
                panic!("{path}: {went:?}");
            };
            assert!(ended.why[0].contains("is a repository"), "{ended:?}");
            assert!(theirs.join(".git/HEAD").exists());
            assert!(!theirs.join("deep").exists() || path == "goes");
            assert_eq!(weave.sides_of(plan.changes()), [Side::From]);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    /// The branch stands behind the files while the index is still held, so
    /// nothing a person types there can make a commit of the half.
    #[cfg(unix)]
    #[test]
    fn a_kill_before_the_branch_moves_lets_nobody_commit_until_the_next_command() {
        let (_dir, weave) = made();
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        weave.cut_short(&plan, 1);
        let commits = crate::git::git_command_in_test()
            .args(["commit", "-q", "-a", "-m", "theirs"])
            .current_dir(weave.member().0)
            .output()
            .unwrap();
        assert!(!commits.status.success());
        let ended = weave.end_open().unwrap();
        assert_eq!(ended[0].way, crate::writer::Way::On);
        assert_eq!(weave.sides_of(plan.changes()), [Side::To]);
        assert_eq!(weave.left_by_git(), Vec::<PathBuf>::new());
    }

    #[test]
    fn a_lock_of_gits_own_on_the_index_is_named_and_stays() {
        let (_dir, weave) = made();
        let plan = weave.plan_of_all(&[Kind::Checkout]);
        let lock = weave
            .store("a")
            .0
            .join(crate::path_spelling::native_relative(
                "worktrees/member/index.lock",
            ));
        for text in ["", "rwv another\nno process of ours"] {
            std::fs::write(&lock, text).unwrap();
            let went = weave.writer().write(&plan, &weave.typed("write")).this;
            let why = went.unwrap_err().to_string();
            assert!(why.contains(lock.to_str().unwrap()), "{why}");
            assert_eq!(std::fs::read_to_string(&lock).unwrap(), text);
            assert_eq!(weave.sides_of(plan.changes()), [Side::From]);
            assert_eq!(weave.asides(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn as_many_effects_of_gits_are_made_for_many_paths_as_for_one() {
        let made_for = |paths: usize| {
            let (_dir, weave) = made();
            let names: Vec<String> = (0..paths).map(|n| format!("in/{n}")).collect();
            let files = |bytes: &'static [u8]| -> Vec<(&str, &[u8])> {
                names.iter().map(|name| (name.as_str(), bytes)).collect()
            };
            let (at, to) = between(&weave, &files(b"one"), |b| write(b, &files(b"two")));
            let Planned::Plan(plan) = plan_to(&weave, &at, &to) else {
                panic!("no plan");
            };
            let made = Cell::new(0);
            let of_a_path = [
                "take what stands aside",
                "put it in its place",
                "clear a text aside",
            ];
            let watch = Before(|_, what: &str| {
                made.set(made.get() + usize::from(!of_a_path.contains(&what)));
            });
            let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
            went.this.unwrap();
            assert_eq!(status(&at.0), "");
            made.get()
        };
        assert_eq!(made_for(1), made_for(100));
    }
}
