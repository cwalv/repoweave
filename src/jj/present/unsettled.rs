//! A commit jj holds in conflict, named with the way to settle it. Carried onto
//! another parent, what a commit above it says there can come out as the text
//! before either.

mod at_open;

use super::names::Names;
use super::{blobs, head, index, status};
use crate::jj::engine::is_conflicted;
use crate::jj::{commit_id, failed, gix_at, moved_elsewhere, oid, reach, records, OrFailed};
use crate::manifest::{LockFile, Manifest};
use crate::vcs::{CommitId, Edit, Held, HeldWhy, Joining, VcsError, Why};
use gix::bstr::ByteSlice as _;
use jj_lib::merge::{Merge, SameChange};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use at_open::files_at;
pub(in crate::jj) use at_open::{but_jjs_own, AtOpen};

const READ_BY_RWV: [&str; 2] = [Manifest::FILE_NAME, LockFile::FILE_NAME];
const READ: &str = "read a commit in conflict";

/// How the folders begin in which git finds the sides of a commit in conflict.
const SIDES: &str = ".jjconflict";
const README: &str = "JJ-CONFLICT-README";

/// Whether `path` of a commit in conflict is one jj writes for git alone.
pub(in crate::jj) fn is_a_side(path: &str) -> bool {
    path.starts_with(SIDES) || path == README
}

/// A commit, and the one its change is taken against where a step asks.
pub(in crate::jj) struct Asked {
    pub(in crate::jj) commit: CommitId,
    pub(in crate::jj) against: Option<CommitId>,
}

/// Whom a commit above one in conflict settles it for.
#[derive(Clone, Copy)]
pub(in crate::jj) enum Settling {
    ForAll,
    /// Two branches come of it, and the other may settle it otherwise.
    OneOfTwo,
}

impl Asked {
    pub(in crate::jj) fn alone(commit: CommitId) -> Self {
        Self {
            commit,
            against: None,
        }
    }
}

type Entry = Option<(gix::object::tree::EntryMode, gix::ObjectId)>;

fn entry_at(git: &gix::Repository, tree: gix::ObjectId, path: &str) -> Result<Entry, VcsError> {
    let tree = git.find_tree(tree).or_failed(READ)?;
    let entry = tree.lookup_entry_by_path(path).or_failed(READ)?;
    Ok(entry.map(|entry| (entry.mode(), entry.object_id())))
}

/// The trees jj has of `commit`, in conflict: its sides and their bases.
fn trees_of(git: &gix::Repository, commit: &CommitId) -> Result<Vec<gix::ObjectId>, VcsError> {
    let read = git.find_commit(oid(commit)).or_failed(READ)?;
    let read = read.decode().or_failed(READ)?;
    let Some(trees) = read.extra_headers().find("jj:trees") else {
        return Ok(Vec::new());
    };
    trees
        .split_str(" ")
        .map(gix::ObjectId::from_hex)
        .collect::<Result<_, _>>()
        .or_failed(READ)
}

/// Those of `files`, in conflict in `at`, that are a submodule on some side.
fn submodules_of(
    git: &gix::Repository,
    at: &CommitId,
    files: &BTreeSet<String>,
) -> Result<Vec<String>, VcsError> {
    let trees = trees_of(git, at)?;
    let mut found = Vec::new();
    for path in files {
        for tree in &trees {
            if entry_at(git, *tree, path)?.is_some_and(|(mode, _)| mode.is_commit()) {
                found.push(quoted(path));
                break;
            }
        }
    }
    Ok(found)
}

/// The files `commit` holds in conflict: none where jj does not hold it in one.
pub(in crate::jj) fn files_of(
    git: &gix::Repository,
    commit: &CommitId,
) -> Result<BTreeSet<String>, VcsError> {
    let trees = trees_of(git, commit)?;
    let Some((first, others)) = trees.split_first() else {
        return Ok(BTreeSet::new());
    };
    let mut differ = BTreeSet::new();
    for tree in others {
        let changed = blobs::changes(git, Some(*first), *tree)?;
        differ.extend(changed.into_iter().map(|(path, ..)| path));
    }
    let mut judged = BTreeMap::new();
    for path in &differ {
        let folders = path.match_indices('/').map(|(at, _)| &path[..at]);
        for named in folders.chain([path.as_str()]) {
            if !judged.contains_key(named) {
                judged.insert(named.to_owned(), differs_there(git, &trees, named)?);
            }
            if judged[named] {
                break;
            }
        }
    }
    let found = judged.into_iter().filter(|(_, differs)| *differs);
    Ok(found.map(|(path, _)| path).collect())
}

/// The files one of `from` and `to` holds in conflict, where the other says
/// something else of them. Git may read the same there in both.
pub(in crate::jj) fn open_otherwise(
    git: &gix::Repository,
    from: &CommitId,
    to: &CommitId,
) -> Result<BTreeSet<String>, VcsError> {
    let says = |commit: &CommitId, path: &str| {
        let trees = match trees_of(git, commit)? {
            trees if trees.is_empty() => {
                let read = git.find_commit(oid(commit)).or_failed(READ)?;
                vec![read.tree_id().or_failed(READ)?.detach()]
            }
            trees => trees,
        };
        let entries = trees.iter().map(|tree| entry_at(git, *tree, path));
        let entries = entries.collect::<Result<Vec<_>, _>>()?;
        Ok::<_, VcsError>(Merge::from_vec(entries).simplify())
    };
    let mut open = files_of(git, from)?;
    open.append(&mut files_of(git, to)?);
    let mut differ = BTreeSet::new();
    for path in open {
        if says(from, &path)? != says(to, &path)? {
            differ.insert(path);
        }
    }
    Ok(differ)
}

/// Whether `trees`, a merge as jj writes one, leave `path` open: a file in one
/// and another file, a folder or nothing in others. Where all have a folder
/// there, what is in it is asked instead.
fn differs_there(
    git: &gix::Repository,
    trees: &[gix::ObjectId],
    path: &str,
) -> Result<bool, VcsError> {
    let mut entries = Vec::new();
    for tree in trees {
        entries.push(entry_at(git, *tree, path)?);
    }
    let a_file = entries.iter().flatten().any(|(mode, _)| !mode.is_tree());
    let entries = Merge::from_vec(entries);
    Ok(a_file && entries.resolve_trivial(SameChange::Accept).is_none())
}

/// Those of `paths` that are at one of `open`, or a folder over or under one:
/// the edits that no merge with a tree in conflict there takes along.
pub(in crate::jj) fn meeting<'p>(
    paths: impl IntoIterator<Item = &'p String>,
    open: &BTreeSet<String>,
) -> BTreeSet<String> {
    let within = |path: &str, of: &str| {
        let rest = path.strip_prefix(of);
        rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    };
    let meets = |path: &&String| open.iter().any(|at| within(path, at) || within(at, path));
    paths.into_iter().filter(meets).cloned().collect()
}

/// [`meeting`], of paths in the checkout at `dir`, by the names its disk has.
pub(in crate::jj) fn meeting_here<'p>(
    git: &gix::Repository,
    dir: &Path,
    paths: impl IntoIterator<Item = &'p String>,
    open: &BTreeSet<String>,
) -> BTreeSet<String> {
    let names = Names::new(dir, []);
    let folds = git.config_snapshot().boolean("core.ignoreCase") == Some(true);
    let meets = |path: &&String| open.iter().any(|open| names.meet(path, open, folds));
    paths.into_iter().filter(meets).cloned().collect()
}

/// Edits that meet no file in conflict in the commits they were asked of.
pub(in crate::jj) struct Apart(());

/// Whether `edits` meet no file that jj holds in conflict in one of `commits`:
/// else the first such commit, and those that meet one there.
pub(in crate::jj) fn apart(
    git: &gix::Repository,
    edits: &BTreeSet<String>,
    commits: &[&CommitId],
) -> Result<Result<Apart, (CommitId, BTreeSet<String>)>, VcsError> {
    let met = open_at(git, commits, edits)?;
    Ok(match met {
        Some((at, open)) => Err((at, meeting(edits, &open))),
        None => Ok(Apart(())),
    })
}

fn is_plain(path: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-".contains(c);
    path.chars().all(plain) && !path.starts_with('-')
}

/// `word` as one word to a shell.
fn quoted(word: &str) -> String {
    match cfg!(windows) {
        _ if is_plain(word) => word.to_owned(),
        true => format!("\"{word}\""),
        false => format!("'{}'", word.replace('\'', r"'\''")),
    }
}

/// `path` of a repository as an argument of a `jj` command run anywhere in it.
fn argument(path: &str) -> String {
    if is_plain(path) {
        return format!("root:{path}");
    }
    if cfg!(windows) {
        return quoted(&format!("root:'{path}'"));
    }
    let held = path.replace('\\', r"\\").replace('"', "\\\"");
    quoted(&format!("root:\"{held}\""))
}

fn arguments_of(files: &BTreeSet<String>) -> String {
    let arguments: Vec<String> = files.iter().map(|path| argument(path)).collect();
    arguments.join(" ")
}

/// The first commit among `asked`, the lowest first, that jj holds in conflict,
/// or that one of them is taken against, said with the way to settle it that
/// keeps what the commits above it say.
pub(in crate::jj) fn first_in(
    git: &gix::Repository,
    asked: &[Asked],
) -> Result<Option<String>, VcsError> {
    for (n, one) in asked.iter().enumerate() {
        for at in one.against.iter().chain([&one.commit]) {
            if git.has_object(oid(at)) && is_conflicted(git, oid(at))? {
                let above: Vec<&CommitId> = asked[n..].iter().map(|one| &one.commit).collect();
                return said(git, at, &above, Settling::ForAll).map(Some);
            }
        }
    }
    Ok(None)
}

/// What a commit above one in conflict says of the files in conflict there.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Says {
    /// Something else than git reads in the commit in conflict.
    Its,
    /// In some file what git reads there: an answer that takes the first side,
    /// or what a commit made with git has where nobody looked.
    TheSame,
}

/// What `above`, a commit over `at`, says of `files`, in conflict in `at`;
/// `None` where one is in conflict in it too.
fn says(
    git: &gix::Repository,
    above: &CommitId,
    at: &CommitId,
    files: &BTreeSet<String>,
) -> Result<Option<Says>, VcsError> {
    if above == at
        || !meeting(&files_of(git, above)?, files).is_empty()
        || !reach::merge_bases(git, at, above)?.contains(at)
    {
        return Ok(None);
    }
    let (at, above) = (blobs::tree_of(git, at)?, blobs::tree_of(git, above)?);
    for path in files {
        if entry_at(git, above, path)? == entry_at(git, at, path)? {
            return Ok(Some(Says::TheSame));
        }
    }
    Ok(Some(Says::Its))
}

/// A tag or a branch of a remote that reaches `at`: others have it, and jj
/// refuses to change it.
fn published_at(git: &gix::Repository, at: &CommitId) -> Result<Option<String>, VcsError> {
    const LIST: &str = "list what is published";
    let refs = git.references().or_failed(LIST)?;
    for prefix in ["refs/remotes/", "refs/tags/"] {
        for found in refs.prefixed(prefix).or_failed(LIST)? {
            let mut found = found.map_err(|e| failed(LIST, format!("{e:#}")))?;
            let name = found.name().shorten().to_string();
            if name.ends_with("/HEAD") {
                continue;
            }
            let Ok(tip) = found.peel_to_id() else {
                continue;
            };
            if git.find_commit(tip).is_ok() && !records::none_reaches(git, at, vec![tip.detach()])?
            {
                return Ok(Some(name));
            }
        }
    }
    Ok(None)
}

/// The checkout, one jj knows, that stands at `tip` or where jj moved its
/// branch to `tip`: the one `git` is of before any other.
fn checkout_at(git: &gix::Repository, tip: &CommitId) -> Result<Option<PathBuf>, VcsError> {
    const LIST: &str = "list the checkouts";
    let main = git.main_repo().or_failed(LIST)?;
    let linked = main.worktrees().or_failed(LIST)?;
    let others = linked
        .into_iter()
        .filter_map(|proxy| proxy.into_repo_with_possibly_inaccessible_worktree().ok());
    let all = [git.clone()]
        .into_iter()
        .chain(others)
        .chain([main.clone()]);
    for repo in all {
        let Some(dir) = repo.workdir().filter(|dir| dir.join(".jj").exists()) else {
            continue;
        };
        let on = match moved_elsewhere::moved_to(&repo, dir) {
            Ok(Some(on)) => on,
            _ => head::on(&repo)?,
        };
        if on.commit() == Some(tip) {
            return Ok(Some(dir.to_path_buf()));
        }
    }
    Ok(None)
}

/// `at`, in conflict, and the way to settle it: by the first of `above` that
/// has, the last of them the tip of its branch.
fn said(
    git: &gix::Repository,
    at: &CommitId,
    above: &[&CommitId],
    settling: Settling,
) -> Result<String, VcsError> {
    let files = files_of(git, at)?;
    let id = at.short();
    if files.is_empty() {
        return Ok(format!(
            "jj holds {id} in conflict; resolve it with jj first"
        ));
    }
    let named = files.iter().cloned().collect::<Vec<_>>().join(", ");
    let holds = format!("jj holds {id} in conflict in {named}");
    if let Some(name) = published_at(git, at)? {
        return Ok(format!(
            "{holds}, and {name} has it: to settle it is to rewrite what others may have, which is \
             yours to decide"
        ));
    }
    let into = format!("--into {id} --restore-descendants {}", arguments_of(&files));
    let then = match settling {
        Settling::ForAll => "",
        Settling::OneOfTwo => {
            ". Where the other branch settles it otherwise, the merge then takes that"
        }
    };
    let from = |one: &str| format!("`jj restore --from {one} {into}`");
    let mut unsure = None;
    for one in above {
        match says(git, one, at, &files)? {
            Some(Says::Its) => {
                let one = one.short();
                return Ok(format!(
                    "{holds}. {one} above it settles that; put it into {id}: {}{then}",
                    from(one)
                ));
            }
            Some(Says::TheSame) => unsure = unsure.or(Some(one.short())),
            None => {}
        }
    }
    let tip = above.last().copied().unwrap_or(at);
    let by_hand = by_hand(git, at, tip, &files, &into)?;
    Ok(match unsure {
        Some(one) => format!(
            "{holds}. {one} above it has no conflict there, which may be your answer or what git \
             showed. If what it says is right, put it into {id}: {}. If not, {by_hand}{then}",
            from(one)
        ),
        None => format!("{holds}. To settle it, {by_hand}{then}"),
    })
}

/// A branch that stands at `at`.
fn branch_at(git: &gix::Repository, at: &CommitId) -> Result<Option<String>, VcsError> {
    const LIST: &str = "list the branches";
    let refs = git.references().or_failed(LIST)?;
    for found in refs.local_branches().or_failed(LIST)? {
        let found = found.map_err(|e| failed(LIST, format!("{e:#}")))?;
        if found.try_id().map(|id| id.detach()) == Some(oid(at)) {
            return Ok(Some(found.name().shorten().to_string()));
        }
    }
    Ok(None)
}

/// The way to say in the checkout at `tip` what `files`, in conflict in `at`,
/// are to be. `into` ends the command that puts it there.
fn by_hand(
    git: &gix::Repository,
    at: &CommitId,
    tip: &CommitId,
    files: &BTreeSet<String>,
    into: &str,
) -> Result<String, VcsError> {
    let id = at.short();
    let of_a_submodule = submodules_of(git, at, files)?;
    if !of_a_submodule.is_empty() {
        return Ok(format!(
            "stage the commit each submodule is to be at (`git add {}`) where its branch is \
             checked out, commit that with git, with `--allow-empty` where git sees no change, and \
             run this again",
            of_a_submodule.join(" ")
        ));
    }
    let found = checkout_at(git, tip)?;
    let is_nowhere = found.is_none();
    let is_read = files.iter().any(|file| READ_BY_RWV.contains(&&**file));
    let own = git.workdir().map(Path::to_path_buf).filter(|_| is_read);
    let Some(dir) = found.or(own) else {
        return Ok(
            "open its branch, which is checked out nowhere, put that right in a commit there, and \
             run this again"
                .to_owned(),
        );
    };
    let shown_by_git = is_nowhere || dir.join(format!("{SIDES}-base-0")).exists();
    let dir = dir.display().to_string();
    // Git shows one side, which reads, and jj the markers, which do not.
    let first = match is_nowhere {
        true => format!(
            "open it with git: `git -C {} switch {}`. Then ",
            quoted(&dir),
            branch_at(git, tip)?.map_or_else(|| format!("--detach {id}"), |name| quoted(&name))
        ),
        false => String::new(),
    };
    let typed = quoted(&dir);
    let (shown, tidied) = match shown_by_git {
        true => (
            format!(
                " (git shows one side of it there; `jj -R {typed} file show -r {id} {}` shows them \
                 all)",
                arguments_of(files)
            ),
            format!(
                ". Then `jj -R {typed} restore {} root:{README}` takes away what git \
                 wrote there of the other sides",
                quoted(&format!("root-glob:{SIDES}-*/**"))
            ),
        ),
        false => Default::default(),
    };
    Ok(format!(
        "{first}edit that in {dir} until it is right{shown}, and put it into {id}: `jj -R {typed} \
         restore --from @ {into}`{tidied}"
    ))
}

/// The refusal to do `what` from `at`, in conflict, with the way to settle it:
/// by the lowest commit of the branch at `tip` that has, where one has.
pub(in crate::jj) fn refusal(
    git: &gix::Repository,
    what: &str,
    at: &CommitId,
    tip: Option<&CommitId>,
    settling: Settling,
) -> VcsError {
    let above = tip.map_or(Ok(Vec::new()), |tip| commits_beyond(git, tip, at));
    let said = above.and_then(|above| {
        let above: Vec<&CommitId> = above.iter().map(|one| &one.commit).collect();
        said(git, at, &above, settling)
    });
    match said {
        Ok(said) => failed(what, said),
        Err(e) => e,
    }
}

/// Refuse to do `what`, which brings `theirs` to `ours`, where a commit it
/// brings is in conflict, or one of the three the two are merged of.
pub(in crate::jj) fn refuse_to_join(
    git: &gix::Repository,
    what: &str,
    ours: &CommitId,
    theirs: &CommitId,
    by: Joining,
) -> Result<(), VcsError> {
    if let Joining::Copy { mainline } = by {
        let read = git.find_commit(oid(theirs)).or_failed(READ)?;
        let nth = mainline.unwrap_or(1).saturating_sub(1);
        let copied = Asked {
            commit: theirs.clone(),
            against: read.parent_ids().nth(nth).map(|id| commit_id(id.detach())),
        };
        refuse(git, what.to_owned(), &[Asked::alone(ours.clone())])?;
        return refuse(git, what.to_owned(), &[copied]);
    }
    let brought = commits_beyond(git, theirs, ours)?;
    refuse(git, what.to_owned(), &brought)?;
    match by {
        Joining::Merge => refuse_terms(git, what, ours, theirs),
        Joining::Move | Joining::Copy { .. } => Ok(()),
    }
}

/// Refuse to do `what` where `ours` and `theirs` are merged and one of them is
/// in conflict, or one they both come of, or one two of those come of. Where
/// one side holds the other nothing is merged.
pub(in crate::jj) fn refuse_terms(
    git: &gix::Repository,
    what: &str,
    ours: &CommitId,
    theirs: &CommitId,
) -> Result<(), VcsError> {
    let bases = reach::merge_bases(git, ours, theirs)?;
    if bases.iter().any(|base| base == ours || base == theirs) {
        return Ok(());
    }
    for side in [ours, theirs] {
        refuse(git, what.to_owned(), &[Asked::alone(side.clone())])?;
    }
    match open_among(git, bases)? {
        Some(at) => Err(refusal(git, what, &at, Some(ours), Settling::OneOfTwo)),
        None => Ok(()),
    }
}

/// The commits `tip` has and `base` has not, the lowest first.
fn commits_beyond(
    git: &gix::Repository,
    tip: &CommitId,
    base: &CommitId,
) -> Result<Vec<Asked>, VcsError> {
    let beyond = reach::beyond(git, [oid(tip)], [oid(base)], reach::Parents::All)?;
    let mut found = beyond
        .map(|info| Ok(Asked::alone(commit_id(info?.id))))
        .collect::<Result<Vec<_>, VcsError>>()?;
    found.reverse();
    Ok(found)
}

/// The first commit in conflict among `bases` and what each two of them come
/// of.
fn open_among(
    git: &gix::Repository,
    mut bases: Vec<CommitId>,
) -> Result<Option<CommitId>, VcsError> {
    let mut asked = BTreeSet::new();
    while !bases.is_empty() {
        for at in &bases {
            if git.has_object(oid(at)) && is_conflicted(git, oid(at))? {
                return Ok(Some(at.clone()));
            }
        }
        let mut below = BTreeSet::new();
        for (n, one) in bases.iter().enumerate() {
            for other in &bases[..n] {
                below.extend(reach::merge_bases(git, one, other)?);
            }
        }
        below.retain(|at| asked.insert(at.clone()));
        bases = below.into_iter().collect();
    }
    Ok(None)
}

/// The files the edits in the checkout at `dir` change by git, or those in
/// conflict in `from` where it says none.
fn edited(git: &gix::Repository, dir: &Path, files: BTreeSet<String>) -> BTreeSet<String> {
    let head = head::on(git).ok().and_then(|on| on.commit().cloned());
    let here = gix_at(dir).and_then(|here| status::edits(&here, head.as_ref(), false));
    let edits = here.unwrap_or_default();
    let edits: BTreeSet<String> = edits
        .into_iter()
        .filter(Edit::is_tracked)
        .map(|edit| edit.path)
        .collect();
    match edits.is_empty() {
        true => files,
        false => edits,
    }
}

/// The refusal to carry the edits in the checkout at `dir` from the commit they
/// were made on to another: those `met` are of a file in conflict in one of the
/// two. The files stay.
pub(in crate::jj) fn edits_refused(
    git: &gix::Repository,
    dir: &Path,
    (from, to): (Option<&CommitId>, Option<&CommitId>),
    met: &BTreeSet<String>,
) -> VcsError {
    let stands_on = gix_at(dir).map_or_else(|_| from.cloned(), |here| files_at(&here, from));
    let from = stands_on.as_ref();
    let ends: Vec<&CommitId> = from.into_iter().chain(to).collect();
    let mut found = None;
    for at in ends {
        let open = match files_of(git, at) {
            Ok(open) => open,
            Err(e) => return e,
        };
        if !meeting_here(git, dir, met, &open).is_empty() {
            found = Some((at.clone(), open));
            break;
        }
    }
    let Some((at, open)) = found else {
        return VcsError::refused(dir, Why::EditsHeld(unresolved(met)));
    };
    let named = open.iter().cloned().collect::<Vec<_>>().join(", ");
    let (typed, dir_shown) = (quoted(&dir.display().to_string()), dir.display());
    let onto = to.map_or(String::new(), |to| format!(" to {}", to.short()));
    let what = format!("carry the edits in {dir_shown}{onto}");
    let id = at.short();
    let (loose, is_on) = (unknown_to_git(dir, met), from == Some(&at));
    if !loose.is_empty() {
        let all: Vec<String> = met.iter().map(|path| pathspec(path)).collect();
        let (all, loose) = (all.join(" "), loose.join(", "));
        let aside = format!(
            "git does not track {loose}, and jj holds {named} in conflict in {id}. The files stay \
             as they are. Set them aside with `git -C {typed} stash push --all -- {all}`; `git -C \
             {typed} stash pop` brings them back"
        );
        if is_on {
            return failed(what, format!("{aside} where the checkout stands then"));
        }
        return match said(git, &at, &[], Settling::ForAll) {
            Ok(settle) => failed(what, format!("{aside} once that is settled. {settle}")),
            Err(e) => e,
        };
    }
    if from != Some(&at) {
        let settle = match said(git, &at, &[], Settling::ForAll) {
            Ok(said) => said,
            Err(e) => return e,
        };
        let edited = met.iter().cloned().collect::<Vec<_>>().join(", ");
        return failed(
            what,
            format!(
                "the edits of {edited} would go onto {id}, and the files stay as they are. Commit \
                 them where they stand, or set them aside: `git -C {typed} stash push`; other \
                 edits go along. {settle}"
            ),
        );
    }
    let edits = arguments_of(&edited(git, dir, open));
    failed(
        what,
        format!(
            "they were made on {id}, which jj holds in conflict in {named}; its files stay as they \
             are. Keep them in a commit of their own, there: `jj commit -m \"<what they say>\"`, \
             then `rwv update`, and give that commit the branch it asks for. From that branch they \
             come into the files again with `jj -R {typed} restore --from <branch> {edits}`"
        ),
    )
}

/// Refuse to bring the checkout of `git` from `from`, the commit its files are
/// of, to `to`, where something is somebody's at a file in conflict in one.
pub(in crate::jj) fn refuse_somebodys(
    git: &gix::Repository,
    from: Option<&CommitId>,
    to: Option<&CommitId>,
) -> Result<(), VcsError> {
    refuse_markers_rwv_reads(git, from, to)?;
    let met = AtOpen::between(git, from, to)?;
    if met.is_empty() {
        return Ok(());
    }
    let dir = git.workdir().expect("a checkout has files");
    Err(edits_refused(git, dir, (from, to), &met.paths()))
}

/// Refuse to bring a checkout to `to` where that holds in conflict a file every
/// command reads: with markers in it none could.
fn refuse_markers_rwv_reads(
    git: &gix::Repository,
    from: Option<&CommitId>,
    to: Option<&CommitId>,
) -> Result<(), VcsError> {
    let Some(to) = to else {
        return Ok(());
    };
    let open = files_of(git, to)?;
    if !READ_BY_RWV.iter().any(|file| open.contains(*file)) {
        return Ok(());
    }
    let from = files_at(git, from);
    let is_moved = match &from {
        Some(from) => trees_of(git, from)? != trees_of(git, to)?,
        None => true,
    };
    match is_moved {
        true => {
            let dir = git.workdir().expect("a checkout has files").display();
            let what = format!("bring {dir} to {}", to.short());
            Err(failed(what, said(git, to, &[], Settling::ForAll)?))
        }
        false => Ok(()),
    }
}

/// Those of `paths` that stand in the checkout at `dir` and are in no index.
fn unknown_to_git(dir: &Path, paths: &BTreeSet<String>) -> Vec<String> {
    let tracked: Option<BTreeSet<String>> = gix_at(dir).ok().and_then(|here| {
        let state = index::open(&here).ok()?;
        let entries = state.entries().iter();
        Some(entries.map(|e| e.path(&state).to_string()).collect())
    });
    let tracked = tracked.unwrap_or_default();
    let is_loose = |path: &&String| {
        !tracked.contains(*path) && dir.join(path.as_str()).symlink_metadata().is_ok()
    };
    paths.iter().filter(is_loose).cloned().collect()
}

/// `path` as an argument of a git command run at the top of the checkout.
pub(in crate::jj) fn pathspec(path: &str) -> String {
    match is_plain(path) {
        true => path.to_owned(),
        false => quoted(&format!(":(literal){path}")),
    }
}

fn unresolved(paths: &BTreeSet<String>) -> Vec<Held> {
    let held = paths.iter().cloned().map(|path| Held {
        path,
        why: HeldWhy::Unresolved,
    });
    held.collect()
}

/// The first of `commits` in conflict in a file that one of `edits` meets, with
/// the files in conflict there.
fn open_at(
    git: &gix::Repository,
    commits: &[&CommitId],
    edits: &BTreeSet<String>,
) -> Result<Option<(CommitId, BTreeSet<String>)>, VcsError> {
    for at in commits {
        let open = files_of(git, at)?;
        if !meeting(edits, &open).is_empty() {
            return Ok(Some(((*at).clone(), open)));
        }
    }
    Ok(None)
}

/// The refusal to merge the edits a restore point holds with what stands in the
/// checkout at `dir`: a file of theirs is in conflict in `at`, the commit they
/// were made on, or the one that stands there.
pub(in crate::jj) fn kept_edits_refused(
    git: &gix::Repository,
    dir: &Path,
    (made_on, at): (&CommitId, &CommitId),
) -> VcsError {
    let files = match files_of(git, at) {
        Ok(files) => files.into_iter().collect::<Vec<_>>().join(", "),
        Err(e) => return e,
    };
    let stand = match made_on == at {
        true => "they were made",
        false => "the checkout stands",
    };
    failed(
        format!("merge the edits into {}", dir.display()),
        format!(
            "{stand} on {}, which jj holds in conflict in {files}. Nothing was written; without \
             `--merge` the same command brings them back whole, and keeps first what stands",
            at.short()
        ),
    )
}

/// Refuse to do `what` with `asked`, the lowest first, where [`first_in`] finds
/// one.
pub(in crate::jj) fn refuse(
    git: &gix::Repository,
    what: String,
    asked: &[Asked],
) -> Result<(), VcsError> {
    match first_in(git, asked)? {
        Some(said) => Err(failed(what, said)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::{argument, files_of, said, Settling};
    use crate::jj::present::index;
    use crate::jj::{commit_id, oid};
    use crate::vcs::CommitId;
    use gix::index::entry::Mode;
    use gix::prelude::Write as _;

    /// The files of a side and what they say, a submodule by the commit it is
    /// at.
    type Side<'a> = &'a [(&'a str, &'a str)];

    /// A commit that merges `sides` from `base` and holds it in conflict.
    fn open(
        base: Side<'_>,
        sides: [Side<'_>; 2],
    ) -> (tempfile::TempDir, gix::Repository, CommitId) {
        let root = crate::tempdir().unwrap();
        let git = gix::init(root.path()).unwrap();
        let trees = [sides[0], base, sides[1]].map(|files| {
            let version = |text: &str| match gix::ObjectId::from_hex(text.as_bytes()) {
                Ok(at) => (Mode::COMMIT, at),
                Err(_) => (Mode::FILE, git.write_blob(text).unwrap().detach()),
            };
            let files = files
                .iter()
                .map(|(path, text)| ((*path).to_owned(), version(text)));
            index::write_tree(&git, &files.collect())
                .unwrap()
                .to_string()
        });
        let who = "Ann <ann@example.com> 1700000000 +0000";
        let text = format!(
            "tree {}\nauthor {who}\ncommitter {who}\njj:trees {}\n\nopen\n",
            trees[0],
            trees.join(" ")
        );
        let made = git.write_buf(gix::objs::Kind::Commit, text.as_bytes());
        let made = commit_id(made.unwrap());
        (root, git, made)
    }

    fn open_in(base: Side<'_>, sides: [Side<'_>; 2]) -> Vec<String> {
        let (_root, git, commit) = open(base, sides);
        files_of(&git, &commit).unwrap().into_iter().collect()
    }

    #[test]
    fn a_submodule_is_settled_with_git_for_no_checkout_of_jj_holds_it() {
        let at = [1, 2, 3].map(|n: u8| format!("{n:040x}"));
        let [one, was, other] = at.each_ref().map(|at| [("s", at.as_str())]);
        let (_root, git, commit) = open(&was, [&one, &other]);
        let said = said(&git, &commit, &[], Settling::ForAll).unwrap();
        assert!(said.contains("(`git add s`)"), "{said}");
        assert!(!said.contains("jj restore"), "{said}");
    }

    #[test]
    fn a_submodule_left_as_git_has_it_is_asked_about() {
        let at = [1, 2, 3].map(|n: u8| format!("{n:040x}"));
        let [one, was, other] = at.each_ref().map(|at| [("s", at.as_str())]);
        let (_root, git, commit) = open(&was, [&one, &other]);
        let who = "Ann <ann@example.com> 1700000000 +0000";
        let tree = git.find_commit(oid(&commit)).unwrap().tree_id().unwrap();
        let text = format!("tree {tree}\nparent {commit}\nauthor {who}\ncommitter {who}\n\nkept\n");
        let made = git.write_buf(gix::objs::Kind::Commit, text.as_bytes());
        let above = commit_id(made.unwrap());
        let said = said(&git, &commit, &[&above], Settling::ForAll).unwrap();
        let from = format!("`jj restore --from {} ", above.short());
        let (first, then) = said.split_once("If not, ").expect(&said);
        assert!(first.contains(&from), "{said}");
        assert!(then.contains("(`git add s`)"), "{said}");
    }

    #[test]
    fn a_file_where_another_side_has_a_folder_is_in_conflict() {
        let folder = [("a/b", "in"), ("o", "o")];
        for (base, sides, open) in [
            (&[][..], [&[("a", "one")][..], &[("a", "two")]], &["a"][..]),
            (&[], [&[("a", "one")], &folder], &["a"]),
            (&[("a", "was")], [&[("a", "one")], &folder], &["a"]),
            (&[("a", "was")], [&[("a/b", "one")], &folder], &["a"]),
            (&[("a/b", "was")], [&[("a/b", "one")], &folder], &["a/b"]),
            (&[("a", "was")], [&[("a", "was")], &folder], &[]),
        ] {
            assert_eq!(open_in(base, sides), open, "{base:?} {sides:?}");
        }
    }

    #[test]
    fn a_path_is_an_argument_a_shell_and_jj_read_back() {
        assert_eq!(argument("src/a-b_c.rs"), "root:src/a-b_c.rs");
        let odd = match cfg!(windows) {
            true => "\"root:'a b/c'\"",
            false => "'root:\"a b/c\"'",
        };
        assert_eq!(argument("a b/c"), odd);
        #[cfg(unix)]
        assert_eq!(argument(r#"it's "c"\d"#), r#"'root:"it'\''s \"c\"\\d"'"#);
    }
}
