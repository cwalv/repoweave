//! A clone read as a whole. Git has no command that moves one, and its `worktree
//! repair` mends neither a checkout inside the clone nor a link that is
//! written relative, so both files of each link are read and spelled here.

use super::{
    entries_of, is_absent, metadata_of, printed_path, read_failed, status, store_path_in, GitVcs,
};
use crate::git::checkouts::listed_in;
use crate::git::untouched::is_a_store;
use crate::git::{commondir_target, module_stores, nested, GIT_DIR_ENTRY_NAME, HOLD_FILE};
use crate::liveness::{Running, Runs};
use crate::path_spelling::{weave_relative, wire_path, CanonicalPath};
use crate::tree_path::TreePath;
use crate::vcs::{
    AllInIt, AtPlace, CloneSeen, Goes, HeldBy, IndexAsRead, LinkText, Linked, LinkedAt, Look,
    Outputs, Still, StoreSeen, VcsError, WholeClones,
};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::whose::facts::PathTexts;
use crate::whose::readers::is_tool_output;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::Metadata;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

mod folder;
mod whole_checkout;

pub(in crate::git) use whole_checkout::only_there;
pub(super) use whole_checkout::{branch_of, head_of, head_written, HeadWritten};

const LEADS: &str = "gitdir: ";
const INDEX: &str = "index";
/// How long a git that writes in what is looked at is waited for.
const GIT_IS_THROUGH_WITHIN: Duration = Duration::from_secs(1);

impl WholeClones for GitVcs {
    fn clone_at(
        &self,
        at: &Path,
        look: Look,
        outputs: &BTreeSet<String>,
        beside: &BTreeSet<PathBuf>,
    ) -> Result<AtPlace, VcsError> {
        let stays = |why: String| Ok(AtPlace::Stays(why));
        let Some(meta) = metadata_of(at)? else {
            return Ok(AtPlace::Nothing);
        };
        if meta.is_symlink() {
            return stays("it's a link, and what it leads to lies elsewhere".to_owned());
        }
        let store = store_path_in(at);
        match metadata_of(&store)? {
            Some(meta) if meta.is_dir() => {}
            Some(_) => return stays("the store of what stands there lies elsewhere".to_owned()),
            None => return stays("what stands there is no clone".to_owned()),
        }
        let Some(seen) = self.store_at(at)? else {
            return stays("nothing here tells its store from another".to_owned());
        };
        let others = match look {
            Look::TakesAway => Others::Told(Goes::in_place(at)),
            Look::Puts => Others::HaveItStay,
            Look::Moves => Others::MoveAlong,
        };
        let holds = match clone_holds(at, outputs, beside, others)? {
            Ok(holds) => holds,
            Err(why) => return stays(why),
        };
        let (linked, missing) = found_and_missing(linked_to(&store, at)?, &store, at, beside)?;
        if look == Look::TakesAway {
            if let Some(one) = linked.first() {
                let folder = one.folder(at);
                return stays(format!("the checkout {} is linked to it", folder.display()));
            }
        } else {
            let elsewhere = |one: &&Linked| matches!(one.at, LinkedAt::Elsewhere(_));
            for one in linked.iter().filter(elsewhere) {
                if has_submodules(&store, one) {
                    let folder = one.folder(at).display().to_string();
                    return stays(format!(
                        "the checkout {folder}, which is linked to it, has a submodule"
                    ));
                }
            }
            if let Some(why) = borrows_what_moves(&store, at)? {
                return stays(format!("it {why}"));
            }
        }
        Ok(AtPlace::Clone(Box::new(CloneSeen {
            store: seen,
            holds: (look != Look::Moves).then_some(holds),
            linked,
            missing,
            on: (look == Look::Puts)
                .then(|| crate::git::linked::head_of(at))
                .flatten(),
        })))
    }

    fn moving_checkout_at(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
        beside: &BTreeSet<PathBuf>,
    ) -> Result<AtPlace, VcsError> {
        let stays = |why: String| Ok(AtPlace::Stays(why));
        match self.id_at(at, store)? {
            Ok(Some(_)) => {}
            Ok(None) => return Ok(AtPlace::Nothing),
            Err(why) => return stays(why),
        }
        let Some(seen) = StoreSeen::at(&at.0).map_err(read_failed(&at.0))? else {
            return stays("nothing here tells its folder from another".to_owned());
        };
        let mut inside = linked_to(&store.0, &at.0)?;
        inside.retain(|one| matches!(one.at, LinkedAt::Inside(_)));
        let (linked, missing) = found_and_missing(inside, &store.0, &at.0, beside)?;
        if let Some(one) = linked.iter().find(|one| has_submodules(&store.0, one)) {
            let folder = one.folder(&at.0).display().to_string();
            return stays(format!(
                "a submodule in {folder} leads by path to its store and back, and git moves no \
                 such checkout either"
            ));
        }
        let link = store_path_in(&at.0);
        let records = linked.iter().map(|one| record_in(&store.0, &one.id));
        let records: Vec<PathBuf> = records.collect();
        let folders = [(&at.0, &link)].into_iter();
        for (root, own) in folders.chain(records.iter().map(|record| (record, record))) {
            let part = Part {
                root,
                store: Some(own),
                own: CanonicalPath::of(&store.0.join("worktrees")),
                told: &|_| Tells::Below,
                others: Others::HaveItStay,
            };
            if let Err(why) = once_git_is_through(|| walk(&mut Telling::default(), &part))? {
                return stays(why);
            }
        }
        Ok(AtPlace::Clone(Box::new(CloneSeen {
            store: seen,
            holds: None,
            linked,
            missing,
            on: None,
        })))
    }

    fn store_at(&self, at: &Path) -> Result<Option<StoreSeen>, VcsError> {
        let store = store_path_in(at);
        StoreSeen::at(&store).map_err(read_failed(&store))
    }

    fn holds(&self, at: &Path) -> Result<AllInIt, VcsError> {
        let none = (&BTreeSet::new(), &BTreeSet::new());
        let holds = clone_holds(at, none.0, none.1, Others::HaveItStay)?;
        holds.map_err(|why| VcsError::unreadable(at, why))
    }

    fn still_holds(
        &self,
        goes: Goes<'_>,
        was: &AllInIt,
        outputs: Outputs,
    ) -> Result<Still, VcsError> {
        let at = goes.lies;
        // A checkout that goes with it lies aside by then, and one that comes with it still does.
        let beside = BTreeSet::new();
        let files = clone_files(at, &was.outputs, outputs, &beside, Others::Told(goes))?;
        is_still(at, &store_path_in(at), files, was, outputs)
    }

    fn entry_at(&self, at: &Path, held_by: HeldBy) -> Result<AtPlace, VcsError> {
        folder::at(at, held_by)
    }

    fn entry_still_holds(
        &self,
        goes: Goes<'_>,
        was: &AllInIt,
        held_by: HeldBy,
    ) -> Result<Still, VcsError> {
        let files = folder::files_in(goes, held_by)?;
        Ok(compared(&files, was, Outputs::Searched))
    }

    fn links_to_write(
        &self,
        linked: &[Linked],
        store: Option<&StoreAt>,
        stood: &Path,
        stands: &Path,
    ) -> Result<Vec<LinkText>, VcsError> {
        let store_in = |clone: &Path| store.map_or_else(|| store_path_in(clone), |it| it.0.clone());
        let mut write = Vec::new();
        for one in linked {
            let (folder, stood_in) = (one.folder(stands), one.folder(stood));
            let [record, was] = [stands, stood].map(|at| record_in(&store_in(at), &one.id));
            let link = store_path_in(&folder);
            if let Some((now, relative)) = named_in(&link, LEADS)? {
                // What is written relative says another place once its file has moved.
                let then = named_from(&link, LEADS, &stood_in)?.map(|(then, _)| then);
                let says_so_still = relative && then.is_some_and(|then| same(&then, &was));
                if is_ours(&now, &was, &record) || says_so_still && !same(&now, &record) {
                    let text = spelled(&folder, &record, relative);
                    write.push(LinkText {
                        file: link.clone(),
                        text: format!("{LEADS}{text}\n"),
                    });
                }
            }
            let back = record.join("gitdir");
            if let Some((now, relative)) = named_in(&back, "")? {
                let was = store_path_in(&stood_in);
                if is_ours(&now, &was, &link) {
                    let text = spelled(&record, &link, relative);
                    write.push(LinkText {
                        file: back,
                        text: format!("{text}\n"),
                    });
                }
            }
        }
        Ok(write)
    }
}

impl Linked {
    fn folder(&self, clone: &Path) -> PathBuf {
        match &self.at {
            LinkedAt::Inside(path) if path.as_os_str().is_empty() => clone.to_path_buf(),
            LinkedAt::Inside(path) => clone.join(path),
            LinkedAt::Elsewhere(at) => at.clone(),
        }
    }
}

/// Whether the checkout at `folder` is one of `beside`, or in the folder of some
/// run.
fn is_beside(folder: &Path, beside: &BTreeSet<PathBuf>) -> bool {
    beside.contains(folder) || crate::writer::is_aside(folder)
}

/// Whether a link that names `now` has still to be led to `is`: it leads
/// nowhere, or to where that `was`.
fn is_ours(now: &Path, was: &Path, is: &Path) -> bool {
    !same(now, is) && (same(now, was) || now.symlink_metadata().is_err())
}

fn same(one: &Path, other: &Path) -> bool {
    CanonicalPath::of(&plain(one)) == CanonicalPath::of(&plain(other))
}

/// `at` without its `..`, of which the folders before may be gone.
fn plain(at: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in at.components() {
        match part {
            Component::ParentDir => drop(plain.pop()),
            Component::CurDir => {}
            part => plain.push(part),
        }
    }
    plain
}

fn record_in(store: &Path, id: &str) -> PathBuf {
    store.join("worktrees").join(id)
}

fn has_submodules(store: &Path, one: &Linked) -> bool {
    !module_stores(&record_in(store, &one.id).join("modules")).is_empty()
}

/// Those of `linked`, as seen from `home`, that lead to `store` too, and the
/// folders of those that aren't there.
fn found_and_missing(
    linked: Vec<Linked>,
    store: &Path,
    home: &Path,
    beside: &BTreeSet<PathBuf>,
) -> Result<(Vec<Linked>, Vec<PathBuf>), VcsError> {
    let (mut found, mut missing) = (Vec::new(), Vec::new());
    for one in linked {
        let folder = one.folder(home);
        if is_beside(&folder, beside) {
            continue;
        }
        match leads_from(&folder)? {
            None => missing.push(folder),
            Some(to) if same(&to, &record_in(store, &one.id)) => found.push(one),
            Some(_) => {}
        }
    }
    Ok((found, missing))
}

/// The path that `file` names after `begins`, and whether it's written relative
/// to the file's folder. `None` where no such file stands.
fn named_in(file: &Path, begins: &str) -> Result<Option<(PathBuf, bool)>, VcsError> {
    named_from(file, begins, file.parent().unwrap_or(Path::new("")))
}

/// The same as if the file stood in `folder`.
fn named_from(
    file: &Path,
    begins: &str,
    folder: &Path,
) -> Result<Option<(PathBuf, bool)>, VcsError> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        // Windows says of a folder that it may not be read.
        Err(e) if is_absent(&e) || file.is_dir() => return Ok(None),
        Err(e) => return Err(read_failed(file)(e)),
    };
    let named = text.strip_prefix(begins).map(|named| named.trim_end());
    Ok(named.map(|named| {
        let named = printed_path(named);
        (folder.join(&named), named.is_relative())
    }))
}

fn leads_from(checkout: &Path) -> Result<Option<PathBuf>, VcsError> {
    let named = named_in(&store_path_in(checkout), LEADS)?;
    Ok(named.map(|(named, _)| named))
}

fn spelled(folder: &Path, to: &Path, relative: bool) -> String {
    if !relative {
        return wire_path(to);
    }
    let (folder, to) = (CanonicalPath::of(folder), CanonicalPath::of(to));
    let (mut from, mut to) = (
        folder.as_path().components().peekable(),
        to.as_path().components().peekable(),
    );
    while from.peek().is_some() && from.peek() == to.peek() {
        from.next();
        to.next();
    }
    let up = from.map(|_| Component::ParentDir);
    weave_relative(&up.chain(to).collect::<PathBuf>())
}

/// The checkouts that `store` has a record of, as seen from the folder `home`.
fn linked_to(store: &Path, home: &Path) -> Result<Vec<Linked>, VcsError> {
    let records = store.join("worktrees");
    let home = CanonicalPath::of(home);
    let mut linked = Vec::new();
    for entry in entries_of(&records)? {
        let Ok(id) = entry.file_name().into_string() else {
            let not_text = "the name of one of its checkouts isn't UTF-8";
            return Err(VcsError::unreadable(store, not_text));
        };
        let Some((link, _)) = named_in(&entry.path().join("gitdir"), "")? else {
            continue;
        };
        let link = plain(&link);
        let folder = CanonicalPath::of(link.parent().unwrap_or(&link)).into_path_buf();
        let at = match folder.strip_prefix(home.as_path()) {
            Ok(inside) => LinkedAt::Inside(inside.to_path_buf()),
            Err(_) => LinkedAt::Elsewhere(folder),
        };
        linked.push(Linked { id, at });
    }
    Ok(linked)
}

/// Where `store` borrows objects from that it would not find once the folder `goes` has
/// moved with it, in words that go on from "it".
fn borrows_what_moves(store: &Path, goes: &Path) -> Result<Option<String>, VcsError> {
    let list = store.join("objects/info/alternates");
    let listed = match std::fs::read_to_string(&list) {
        Ok(listed) => listed,
        Err(e) if is_absent(&e) => return Ok(None),
        Err(e) => return Err(read_failed(&list)(e)),
    };
    let goes = CanonicalPath::of(goes);
    let mut from = listed.lines().filter(|line| !line.starts_with('#'));
    let why = from.find_map(|line| {
        let from = printed_path(line.trim_matches('"'));
        if line.is_empty() {
            None
        } else if from.is_relative() {
            Some("borrows objects from a path written relative to it".to_owned())
        } else {
            goes.contains(&CanonicalPath::of(&from)).then(|| {
                let from = from.display();
                format!("borrows objects from {from}, which would not be there any more")
            })
        }
    });
    Ok(why)
}

enum Walked {
    All(Told),
    /// Something came or went as it was read.
    InMotion(String),
    Stays(String),
}

/// What tells one state of a folder from another: its own files, and by itself each
/// repository in it that is none of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Told {
    files: String,
    inside: BTreeSet<(TreePath, String)>,
}

/// What is told by now.
#[derive(Default)]
struct Telling {
    files: Sha256,
    inside: BTreeSet<(TreePath, String)>,
}

impl Telling {
    fn told(&self) -> Told {
        Told {
            files: format!("{:x}", self.files.clone().finalize()),
            inside: self.inside.clone(),
        }
    }
}

/// What tells the files from any other state of them, or why they stay.
type Files = Result<Told, String>;

/// What becomes of a repository that is found in the folder and is none of its own.
#[derive(Clone, Copy)]
enum Others<'a> {
    HaveItStay,
    /// It goes along where all of it is in its folder, for nothing tells it of a move.
    MoveAlong,
    /// It goes along, and is looked at whole.
    Told(Goes<'a>),
}

impl Goes<'_> {
    /// Where the link of the repository in `folder` led as all of it stood. Git writes
    /// some relative, and those lead elsewhere from where it lies aside.
    fn led(&self, folder: &Path) -> Option<PathBuf> {
        let below = folder.strip_prefix(self.lies).ok();
        let stood = below.map_or_else(|| folder.to_path_buf(), |below| self.stood.join(below));
        let (led, _) = named_from(&store_path_in(folder), LEADS, &stood).ok()??;
        let led = CanonicalPath::of(&plain(&led)).into_path_buf();
        let stood = CanonicalPath::of(self.stood);
        // What went along is where the rest of it is.
        Some(match led.strip_prefix(stood.as_path()) {
            Ok(below) => self.lies.join(below),
            Err(_) => led,
        })
    }
}

/// What `look` finds once nothing is in motion any more: whoever only asks git how
/// files stand has it lock the index for a moment.
fn once_git_is_through(look: impl Fn() -> Result<Walked, VcsError>) -> Result<Files, VcsError> {
    let until = Instant::now() + GIT_IS_THROUGH_WITHIN;
    loop {
        match look()? {
            Walked::All(files) => return Ok(Ok(files)),
            Walked::Stays(why) => return Ok(Err(why)),
            Walked::InMotion(why) if Instant::now() >= until => return Ok(Err(why)),
            Walked::InMotion(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn clone_holds(
    clone: &Path,
    outputs: &BTreeSet<String>,
    beside: &BTreeSet<PathBuf>,
    others: Others<'_>,
) -> Result<Result<AllInIt, String>, VcsError> {
    let (index, _) = index_holds(clone, &store_path_in(clone))?;
    let outputs = outputs_in(clone, outputs)?;
    let files = clone_files(clone, &outputs, Outputs::Searched, beside, others)?;
    Ok(files.map(|told| AllInIt {
        files: told.files,
        inside: told.inside,
        index: Some(index),
        outputs,
    }))
}

/// The index of the checkout at `folder`, which git keeps in `own`, with what it
/// lists. When it was written is read first, so that a later writing is seen.
fn index_holds(folder: &Path, own: &Path) -> Result<(IndexAsRead, Vec<u8>), VcsError> {
    let stood = index_stands(own)?;
    let listed = listed_in(folder, None)?;
    let lists = digest(&listed);
    Ok((IndexAsRead { stood, lists }, listed))
}

fn digest(text: &[u8]) -> String {
    format!("{:x}", Sha256::digest(text))
}

fn index_stands(own: &Path) -> Result<Option<String>, VcsError> {
    let index = own.join(INDEX);
    let Some(meta) = metadata_of(&index)? else {
        return Ok(None);
    };
    let written = meta.modified().map_err(read_failed(&index))?;
    let since = written.duration_since(UNIX_EPOCH).unwrap_or_default();
    Ok(Some(format!("{} at {}", meta.len(), since.as_nanos())))
}

/// Whether what the checkout at `folder` has is what it had, with its `files` as
/// they are now. Git is asked only about an index that was written since.
fn is_still(
    folder: &Path,
    own: &Path,
    files: Files,
    was: &AllInIt,
    outputs: Outputs,
) -> Result<Still, VcsError> {
    let still = compared(&files, was, outputs);
    let Some(index) = was.index.as_ref().filter(|_| still == Still::AsItWas) else {
        return Ok(still);
    };
    let lists_it_all =
        index_stands(own)? == index.stood || digest(&listed_in(folder, None)?) == index.lists;
    Ok(match lists_it_all {
        true => Still::AsItWas,
        false => Still::Changed(None),
    })
}

/// What is in outputs that were passed over isn't asked for.
fn compared(files: &Files, was: &AllInIt, how: Outputs) -> Still {
    let Ok(now) = files else {
        return Still::Changed(None);
    };
    let is_asked = |at: &TreePath| {
        let mut outputs = was.outputs.iter();
        how == Outputs::Searched || !outputs.any(|output| at == output || at.is_below(output))
    };
    let mut others = was.inside.symmetric_difference(&now.inside);
    match others.find(|(at, _)| is_asked(at)) {
        Some((at, _)) => Still::Changed(Some(at.clone())),
        None if now.files != was.files => Still::Changed(None),
        None => Still::AsItWas,
    }
}

/// What git ignores in the checkout at `folder` under one of `names`.
fn outputs_in(folder: &Path, names: &BTreeSet<String>) -> Result<BTreeSet<TreePath>, VcsError> {
    let mut found = BTreeMap::new();
    if !names.is_empty() {
        status(folder, &mut found)?;
    }
    let ignored = found
        .into_iter()
        .filter(|(_, texts)| matches!(texts, PathTexts::Ignored { .. }));
    let paths = ignored.map(|(path, _)| TreePath::of_lossy(&path));
    Ok(paths.filter(|path| is_tool_output(path, names)).collect())
}

/// How each of `outputs` is told below `root`.
fn told_as(root: &Path, outputs: &BTreeSet<TreePath>, how: Outputs) -> BTreeMap<PathBuf, Tells> {
    let tells = match how {
        Outputs::PassedOver => Tells::Nothing,
        Outputs::Searched => Tells::Repositories,
    };
    let places = outputs.iter().filter_map(|path| path.on_disk().ok());
    places.map(|path| (root.join(path), tells)).collect()
}

/// Whether git writes `at`, in the folder `own` that it keeps for one checkout,
/// without anything of a person's in it that nothing else tells: what the index has
/// is told by what it lists. What a killed rwv worked out there is as little, and so is
/// the empty file that it holds.
fn is_written_anew(own: &Path, at: &Path) -> bool {
    let name = at.file_name().and_then(|name| name.to_str());
    at.parent() == Some(own)
        && name.is_some_and(|name| {
            let begins = ["sharedindex.", crate::git::scratch::PREFIX];
            [INDEX, "FETCH_HEAD", HOLD_FILE].contains(&name)
                || begins.iter().any(|of| name.starts_with(of))
        })
}

/// Every name in `clone`, but for the records of the checkouts in `beside`.
fn clone_files(
    clone: &Path,
    outputs: &BTreeSet<TreePath>,
    how: Outputs,
    beside: &BTreeSet<PathBuf>,
    others: Others<'_>,
) -> Result<Files, VcsError> {
    let store = store_path_in(clone);
    let records = store.join("worktrees");
    let of_beside = linked_to(&store, clone)?.into_iter().filter_map(|one| {
        is_beside(&one.folder(clone), beside).then(|| record_in(&store, &one.id))
    });
    let of_beside: BTreeSet<PathBuf> = of_beside.collect();
    let outputs = told_as(clone, outputs, how);
    let part = Part {
        root: clone,
        store: Some(&store),
        own: CanonicalPath::of(clone),
        told: &|at| match outputs.get(at) {
            Some(tells) => *tells,
            None if at == records => Tells::Below,
            None if of_beside.contains(at) || is_written_anew(&store, at) => Tells::Nothing,
            None => Tells::All,
        },
        others,
    };
    once_git_is_through(|| walk(&mut Telling::default(), &part))
}

/// How much of a name and of what is below it tells one state from another.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tells {
    All,
    Below,
    /// Only which repositories are there.
    Repositories,
    Nothing,
}

struct Part<'a> {
    root: &'a Path,
    /// Where the VCS's own files are, `None` where no VCS is waited for to be through.
    store: Option<&'a Path>,
    /// A repository in it is part of it if its store is in here.
    own: CanonicalPath,
    told: &'a dyn Fn(&Path) -> Tells,
    others: Others<'a>,
}

/// Whether a repository is in `folder` that is no part of the one that is told. A bare
/// one matters only where nothing but repositories does.
fn has_another(folder: &Path, names: &[std::fs::DirEntry], part: &Part<'_>, bare: bool) -> bool {
    let has = |name: &str| names.iter().any(|entry| entry.file_name() == name);
    if has(GIT_DIR_ENTRY_NAME) {
        let goes = match part.others {
            Others::Told(goes) => goes,
            Others::HaveItStay | Others::MoveAlong => Goes::in_place(folder),
        };
        if let Some(to) = goes.led(folder) {
            // The link of a checkout leads nowhere once both lie aside.
            let is_checkout_told =
                matches!(part.others, Others::Told(_)) && commondir_target(&to).is_some();
            if part.own.contains(&CanonicalPath::of(&to)) && !is_checkout_told {
                return false;
            }
        }
    }
    let is_moved_along = !matches!(part.others, Others::Told(_)) && !has(GIT_DIR_ENTRY_NAME);
    let has_files = has(GIT_DIR_ENTRY_NAME) || has(nested::JJ) && !is_moved_along;
    has_files && nested::holds_a_repository(folder) || bare && has("HEAD") && is_a_store(folder)
}

/// Why the repository in `folder` would not work on where `root`, which it is in, is moved.
fn breaks_by_a_move(folder: &Path, root: &Path) -> Result<Option<String>, VcsError> {
    let store = store_path_in(folder);
    let shown = folder.display();
    if !metadata_of(&store)?.is_some_and(|meta| meta.is_dir()) {
        return Ok(Some(format!("another repository is in it: {shown}")));
    }
    if let Some(one) = linked_to(&store, folder)?.first() {
        return Ok(Some(format!(
            "the checkout {} is linked to another repository in it, {shown}",
            one.folder(folder).display()
        )));
    }
    let borrows = borrows_what_moves(&store, root)?;
    Ok(borrows.map(|why| format!("another repository in it, {shown}, {why}")))
}

/// Whether `folder` is one in which a store keeps its objects.
fn holds_objects(folder: &Path) -> bool {
    let objects = folder.parent();
    let objects = objects.filter(|at| at.file_name().is_some_and(|name| name == "objects"));
    objects.and_then(Path::parent).is_some_and(is_a_store)
}

/// Whether what the file `at` has in it is what it's called, in a folder that
/// [`holds_objects`]. Git gives such a one a new time when it's to write it again.
fn is_called_by_what_it_has(at: &Path) -> bool {
    let names = at.parent().and_then(Path::file_name).zip(at.file_name());
    let names = names.and_then(|(folder, name)| folder.to_str().zip(name.to_str()));
    let Some((folder, name)) = names else {
        return false;
    };
    let is_hex = |digit: u8| matches!(digit, b'0'..=b'9' | b'a'..=b'f');
    let is_id = |text: &str| [40, 64].contains(&text.len()) && text.bytes().all(is_hex);
    let of_pack = name.strip_prefix("pack-").and_then(|it| it.split_once('.'));
    match (folder, of_pack) {
        ("pack", Some((id, "pack" | "idx" | "rev"))) => is_id(id),
        _ => folder.len() == 2 && is_id(&format!("{folder}{name}")),
    }
}

/// Look at every name below a folder, no link followed. What tells one state
/// from another is where each file is, how long it is and when it was written, and
/// of an object in a store that it's there.
fn walk(telling: &mut Telling, part: &Part<'_>) -> Result<Walked, VcsError> {
    let stays = |why: String| Ok(Walked::Stays(why));
    let root = part.root;
    let mut stores = Vec::from_iter(part.store.map(Path::to_path_buf));
    if let Some(at) = mounted_below(&CanonicalPath::of(root))? {
        return stays(format!("another disk is mounted in it at {}", at.display()));
    }
    let disk = disk_of(root)?;
    let mut folders = vec![(root.to_path_buf(), false)];
    while let Some((folder, is_searched)) = folders.pop() {
        let mut entries = entries_of(&folder)?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        if folder != root && has_another(&folder, &entries, part, is_searched) {
            match part.others {
                Others::HaveItStay => {
                    return stays(format!("another repository is in it: {}", folder.display()))
                }
                Others::MoveAlong => match breaks_by_a_move(&folder, root)? {
                    Some(why) => return stays(why),
                    None => stores.push(store_path_in(&folder)),
                },
                Others::Told(all_that_goes) => {
                    match folder::whole(&folder, all_that_goes)? {
                        Ok(holds) => {
                            let name = folder.strip_prefix(root).unwrap_or(&folder);
                            let name = TreePath::of_lossy(&weave_relative(name));
                            telling.inside.insert((name, holds));
                        }
                        Err(why) => return stays(why),
                    }
                    continue;
                }
            }
        }
        let holds_objects = holds_objects(&folder);
        for entry in entries {
            let at = entry.path();
            let tells = match (part.told)(&at) {
                Tells::All if is_searched => Tells::Repositories,
                tells => tells,
            };
            if tells == Tells::Nothing {
                continue;
            }
            if tells == Tells::Repositories {
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    if disk_of(&at).is_ok_and(|other| other != disk) {
                        return stays(format!("another disk is mounted in it at {}", at.display()));
                    }
                    if is_closed_by_another(&at) {
                        return stays(of_another_user(&at));
                    }
                    folders.push((at, true));
                }
                continue;
            }
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(e) if is_absent(&e) => {
                    let why = format!("{} went as it was read", at.display());
                    return Ok(Walked::InMotion(why));
                }
                Err(e) => return Err(read_failed(&at)(e)),
            };
            let is_in = |store: &Path| folder.strip_prefix(store).is_ok();
            let in_store = stores.iter().any(|store| is_in(store));
            if in_store && entry.file_name() == crate::writer::CLAIM {
                let is_of_this_run = part.store.is_some_and(is_in);
                if !is_of_this_run && Running::asks(&at) != Runs::No {
                    let at = at.display();
                    return Ok(Walked::InMotion(format!(
                        "rwv is at work in it: it holds {at}"
                    )));
                }
                continue;
            }
            if in_store && meta.is_file() && at.extension().is_some_and(|ext| ext == "lock") {
                return Ok(Walked::InMotion(format!(
                    "git is at work in it, or was cut short: {} stands there",
                    at.display()
                )));
            }
            if meta.is_dir() {
                if disk_of(&at)? != disk {
                    return stays(format!("another disk is mounted in it at {}", at.display()));
                }
                if tells == Tells::All && is_closed_by_another(&at) {
                    return stays(of_another_user(&at));
                }
                folders.push((at.clone(), false));
            }
            if tells == Tells::All {
                let name = at.strip_prefix(root).unwrap_or(&at);
                if holds_objects && meta.is_file() && is_called_by_what_it_has(&at) {
                    name_of(&mut telling.files, name);
                    telling.files.update(b"object");
                } else {
                    line_of(&mut telling.files, &at, name, &meta)?;
                }
            }
        }
    }
    Ok(Walked::All(telling.told()))
}

fn name_of(all: &mut Sha256, name: &Path) {
    let text = name.as_os_str().as_encoded_bytes();
    all.update((text.len() as u64).to_le_bytes());
    all.update(text);
}

/// A folder is told by its name alone: what comes and goes in it touches its
/// own time.
fn line_of(all: &mut Sha256, at: &Path, name: &Path, meta: &Metadata) -> Result<(), VcsError> {
    name_of(all, name);
    if meta.is_dir() {
        all.update(b"folder");
    } else if meta.is_symlink() {
        let to = std::fs::read_link(at).map_err(read_failed(at))?;
        let to = to.as_os_str().as_encoded_bytes();
        all.update((to.len() as u64).to_le_bytes());
        all.update(to);
    } else {
        let written = meta.modified().map_err(read_failed(at))?;
        let since = written.duration_since(UNIX_EPOCH).unwrap_or_default();
        all.update(meta.len().to_le_bytes());
        all.update(since.as_nanos().to_le_bytes());
    }
    Ok(())
}

#[cfg(unix)]
fn disk_of(at: &Path) -> Result<Option<u64>, VcsError> {
    use std::os::unix::fs::MetadataExt;
    let meta = at.symlink_metadata().map_err(read_failed(at))?;
    Ok(Some(meta.dev()))
}

fn of_another_user(at: &Path) -> String {
    let at = at.display();
    format!("the folder {at} belongs to another user, who lets nobody else delete what is in it")
}

/// The owner of a folder can open it, whatever its mode says.
#[cfg(unix)]
fn is_closed_by_another(at: &Path) -> bool {
    use nix::unistd::{access, AccessFlags};
    use std::os::unix::fs::MetadataExt;
    let of = at.symlink_metadata().map(|meta| meta.uid());
    of.is_ok_and(|of| of != crate::test_pause::effective_uid())
        && access(at, AccessFlags::all()).is_err()
}

#[cfg(not(unix))]
fn is_closed_by_another(_: &Path) -> bool {
    false
}

/// A disk mounted in a folder is a link of its own kind there, which no walk
/// follows.
#[cfg(not(unix))]
fn disk_of(_: &Path) -> Result<Option<u64>, VcsError> {
    Ok(None)
}

/// A folder of the same disk can be mounted there too, which its number
/// doesn't show.
#[cfg(target_os = "linux")]
fn mounted_below(home: &CanonicalPath) -> Result<Option<PathBuf>, VcsError> {
    use std::os::unix::ffi::OsStringExt;
    let list = Path::new("/proc/self/mountinfo");
    let listed = match std::fs::read(list) {
        Ok(listed) => listed,
        Err(e) if is_absent(&e) => return Ok(None),
        Err(e) => return Err(read_failed(list)(e)),
    };
    let places = listed.split(|b| *b == b'\n').filter_map(|line| {
        let spelled = line.split(|b| *b == b' ').nth(4)?;
        let (mut place, mut rest) = (Vec::new(), spelled);
        while let Some((first, after)) = rest.split_first() {
            let octal = (*first == b'\\').then(|| after.get(..3)).flatten();
            let octal = octal.and_then(|digits| std::str::from_utf8(digits).ok());
            match octal.and_then(|digits| u8::from_str_radix(digits, 8).ok()) {
                Some(byte) => {
                    place.push(byte);
                    rest = &after[3..];
                }
                None => {
                    place.push(*first);
                    rest = after;
                }
            }
        }
        Some(PathBuf::from(std::ffi::OsString::from_vec(place)))
    });
    let mut below = places.filter(|at| at.strip_prefix(home.as_path()).is_ok());
    Ok(below.next())
}

#[cfg(not(target_os = "linux"))]
fn mounted_below(_: &CanonicalPath) -> Result<Option<PathBuf>, VcsError> {
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_in_its_checkout_leads_nowhere_and_a_file_that_cannot_be_read_is_an_error() {
        let dir = crate::tempdir().unwrap();
        assert_eq!(leads_from(dir.path()).unwrap(), None);
        let at = store_path_in(dir.path());
        std::fs::create_dir(&at).unwrap();
        assert_eq!(leads_from(dir.path()).unwrap(), None);
        std::fs::remove_dir(&at).unwrap();
        std::fs::write(&at, b"gitdir: \xff\n").unwrap();
        leads_from(dir.path()).unwrap_err();
    }
}
