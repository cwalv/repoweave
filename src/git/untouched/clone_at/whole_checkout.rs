//! A linked checkout read as a whole: its folder, and its record in the store.

use super::{
    entries_of, index_holds, is_absent, is_still, is_written_anew, leads_from, metadata_of,
    named_in, once_git_is_through, outputs_in, plain, read_failed, record_in, same, spelled,
    store_path_in, told_as, walk, Files, GitVcs, Others, Part, Telling, Tells, Walked, LEADS,
};
use crate::git::untouched::{
    branch_in, bytes_of, checkout_state, failed, output, record_of, stores, tips_of,
};
use crate::git::{commondir_target, module_stores, stopped, VcsError};
use crate::liveness::has_no_text;
use crate::path_spelling::CanonicalPath;
use crate::tree_path::TreePath;
use crate::vcs::{
    AllInIt, AtCheckout, Bit, CheckoutSeen, CommitId, Goes, GoneRecord, LinkText, OnCommit,
    Outputs, RawRefName, Still, StoreSeen, Which, WholeCheckouts, WriteBit,
};
use crate::whose::change::{CheckoutAt, StoreAt};
use crate::workspace::quoted;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const LOCKED: &str = "locked";
const LEADS_BACK: &str = "gitdir";

fn record(store: &StoreAt, id: &str) -> PathBuf {
    record_in(&store.0, id)
}

fn locked_line(at: &Path, store: &StoreAt, reason: &str) -> String {
    let reason = reason.trim();
    let why = match reason.is_empty() {
        true => String::new(),
        false => format!(" ({reason})"),
    };
    let clone = GitVcs::work_dir_for_store(&store.0);
    let (clone, at) = (quoted(&clone), quoted(at));
    format!("it's locked{why}; `git -C {clone} worktree unlock {at}` unlocks it")
}

impl GitVcs {
    /// What `store` calls the checkout that stands at `at`, `None` where nothing
    /// does, or why what stands there is none of it.
    pub(super) fn id_at(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
    ) -> Result<Result<Option<String>, String>, VcsError> {
        let stays = |why: &str| Ok(Err(why.to_owned()));
        let Some(meta) = metadata_of(&at.0)? else {
            return Ok(Ok(None));
        };
        if meta.is_symlink() {
            return stays("it's a link, and what it leads to lies elsewhere");
        }
        if !meta.is_dir() {
            return stays("a file stands there");
        }
        match metadata_of(&store_path_in(&at.0))? {
            None => return stays("a folder stands there that is no checkout"),
            Some(meta) if meta.is_dir() => return stays("a clone stands there"),
            Some(_) => {}
        }
        let leads = leads_from(&at.0)?.map(|at| plain(&at));
        let id = leads.as_deref().and_then(Path::file_name);
        let id = id.and_then(|id| id.to_str()).unwrap_or_default().to_owned();
        let record = record(store, &id);
        match leads {
            Some(leads) if !same(&leads, &record) => {
                let leads = leads.display();
                return stays(&format!("it's linked to another store, by {leads}"));
            }
            Some(_) if metadata_of(&record)?.is_some() => {}
            _ => return stays("its store has no record of it"),
        }
        if self.record_of(&at.0)?.is_none() {
            let other = self.recorded_at(store, &id)?.unwrap_or_default();
            return stays(&format!("its store has {} for it", other.display()));
        }
        Ok(Ok(Some(id)))
    }
}

impl WholeCheckouts for GitVcs {
    fn checkout_at(
        &self,
        at: &CheckoutAt,
        store: &StoreAt,
        outputs: &BTreeSet<String>,
    ) -> Result<AtCheckout, VcsError> {
        let stays = |why: &str| Ok(AtCheckout::Stays(why.to_owned()));
        let id = match self.id_at(at, store)? {
            Ok(Some(id)) => id,
            Ok(None) => return gone(at, store),
            Err(why) => return Ok(AtCheckout::Stays(why)),
        };
        let record = record(store, &id);
        match std::fs::read_to_string(record.join(LOCKED)) {
            Ok(reason) => return Ok(AtCheckout::Stays(locked_line(&at.0, store, &reason))),
            Err(e) if is_absent(&e) => {}
            Err(e) => return Err(read_failed(&record.join(LOCKED))(e)),
        }
        let folder = StoreSeen::at(&at.0).map_err(read_failed(&at.0))?;
        if folder.is_none() {
            return stays("nothing here tells its folder from another");
        }
        let (branch, Some(commit)) = self.head_in(&at.0)? else {
            return stays("the branch it's on isn't there");
        };
        let (index, listed) = index_holds(&at.0, &record)?;
        let bit = bit_of(&at.0, &listed)?;
        let submodules = !module_stores(&record.join("modules")).is_empty();
        let outputs = outputs_in(&at.0, outputs)?;
        let others = Others::Told(Goes::in_place(&at.0));
        let told = match checkout_files(&at.0, &record, &outputs, Outputs::Searched, others)? {
            Ok(told) => told,
            Err(why) => return Ok(AtCheckout::Stays(why)),
        };
        Ok(AtCheckout::Linked(CheckoutSeen {
            which: Which { id, folder },
            on: OnCommit { branch, commit },
            bit,
            submodules,
            holds: AllInIt {
                files: told.files,
                inside: told.inside,
                index: Some(index),
                outputs,
            },
        }))
    }

    fn checkout_still_holds(
        &self,
        goes: Goes<'_>,
        store: &StoreAt,
        id: &str,
        was: &AllInIt,
        outputs: Outputs,
    ) -> Result<Still, VcsError> {
        let record = record(store, id);
        let (others, lies) = (Others::Told(goes), goes.lies);
        let files = checkout_files(lies, &record, &was.outputs, outputs, others)?;
        is_still(lies, &record, files, was, outputs)
    }

    fn branch_on(&self, folder: &Path) -> Result<Option<RawRefName>, VcsError> {
        let (own, store) = own_and_store(folder)?;
        match head_written(&own, &store)? {
            Some(HeadWritten::On(branch, None)) => Ok(Some(branch)),
            written => branch_of(written.as_ref(), &own),
        }
    }

    fn record_still_holds(
        &self,
        store: &StoreAt,
        id: &str,
        was: &AllInIt,
    ) -> Result<Still, VcsError> {
        let record = record(store, id);
        let files = record_files(&record)?;
        is_still(&record, &record, files, was, Outputs::Searched)
    }

    fn head_in(&self, folder: &Path) -> Result<(Option<RawRefName>, Option<CommitId>), VcsError> {
        let (own, store) = own_and_store(folder)?;
        match head_written(&own, &store)? {
            Some(HeadWritten::On(branch, None)) => Ok((Some(branch), None)),
            _ => head_of(&own, &store),
        }
    }

    fn to_lead(&self, store: &StoreAt, id: &str, folder: &Path) -> Result<Vec<LinkText>, VcsError> {
        let record = record(store, id);
        let link = store_path_in(folder);
        let mut write = Vec::new();
        for (file, begins, to) in [
            (link.clone(), LEADS, &record),
            (record.join(LEADS_BACK), "", &link),
        ] {
            let named = named_in(&file, begins)?;
            if named.as_ref().is_some_and(|(now, _)| same(now, to)) {
                continue;
            }
            let relative = named.is_some_and(|(_, relative)| relative);
            let from = file.parent().unwrap_or(Path::new(""));
            let text = format!("{begins}{}\n", spelled(from, to, relative));
            write.push(LinkText { file, text });
        }
        Ok(write)
    }

    fn lock_of(&self, store: &StoreAt, id: &str) -> PathBuf {
        record(store, id).join(LOCKED)
    }

    /// By the log of its HEAD, which git writes unless it's told to keep none.
    fn keeps(&self, store: &StoreAt, id: &str, commit: &CommitId) -> bool {
        let log = std::fs::read_to_string(record(store, id).join("logs/HEAD"));
        log.is_ok_and(|log| log.contains(commit.as_str()))
    }

    fn record_of(&self, lies: &Path) -> Result<Option<PathBuf>, VcsError> {
        let Some(record) = leads_from(lies)?.map(|at| plain(&at)) else {
            return Ok(None);
        };
        let back = named_in(&record.join(LEADS_BACK), "")?;
        let leads_here = back.is_some_and(|(back, _)| same(&back, &store_path_in(lies)));
        Ok(leads_here.then_some(record))
    }

    fn leads_to(&self, folder: &Path) -> Result<Option<PathBuf>, VcsError> {
        Ok(leads_from(folder)?.map(|at| plain(&at)))
    }

    fn recorded_at(&self, store: &StoreAt, id: &str) -> Result<Option<PathBuf>, VcsError> {
        let named = named_in(&record(store, id).join(LEADS_BACK), "")?;
        let link = named.map(|(link, _)| plain(&link));
        Ok(link.and_then(|link| link.parent().map(Path::to_path_buf)))
    }

    fn waiting_in(&self, store: &StoreAt) -> Result<Vec<(PathBuf, PathBuf)>, VcsError> {
        let mut waiting = Vec::new();
        for entry in entries_of(&store.0.join("worktrees"))? {
            let record = entry.path();
            let Some((link, _)) = named_in(&record.join(LEADS_BACK), "")? else {
                continue;
            };
            let link = plain(&link);
            if crate::writer::is_aside(&link) {
                let lies = link.parent().unwrap_or(&link).to_path_buf();
                waiting.push((record, lies));
            }
        }
        Ok(waiting)
    }

    /// Git writes the two one after the other, so of one that it's at work on they
    /// aren't both there without a text. Where refs are in tables, what the checkout is
    /// at is told there.
    fn blank_in(&self, store: &StoreAt) -> Result<Vec<PathBuf>, VcsError> {
        let records = entries_of(&store.0.join("worktrees"))?;
        let records = records.into_iter().map(|entry| entry.path());
        let is_blank = |file: PathBuf| std::fs::read(file).is_ok_and(|text| has_no_text(&text));
        let blank = records.filter(|record| {
            let all = [LEADS_BACK, "HEAD"].map(|name| record.join(name));
            all.into_iter().all(is_blank) && !record.join("reftable").exists()
        });
        Ok(blank.collect())
    }
}

pub(in crate::git::untouched) enum HeadWritten {
    Lone(CommitId),
    /// With its tip, `None` where no such branch is in the files: one without a commit, or a
    /// name that git takes for none.
    On(RawRefName, Option<CommitId>),
}

/// The folder git keeps for the checkout at `folder`, and the store's.
fn own_and_store(folder: &Path) -> Result<(PathBuf, PathBuf), VcsError> {
    let record = leads_from(folder)?.map(|record| plain(&record));
    let own = record.unwrap_or(store_path_in(folder));
    let store = commondir_target(&own).unwrap_or_else(|| own.clone());
    Ok((own, store))
}

/// The branch and the commit that the checkout of `store` is on whose folder of git's
/// is `own`. Git is asked for what its files don't say.
pub(in crate::git::untouched) fn head_of(
    own: &Path,
    store: &Path,
) -> Result<(Option<RawRefName>, Option<CommitId>), VcsError> {
    match head_written(own, store)? {
        Some(HeadWritten::Lone(tip)) => return Ok((None, Some(tip))),
        Some(HeadWritten::On(branch, Some(tip))) => return Ok((Some(branch), Some(tip))),
        Some(HeadWritten::On(_, None)) | None => {}
    }
    let branch = branch_in(own)?;
    let args = ["rev-parse", "--verify", "-q", "HEAD"];
    let head = output(&args, own, &[])?;
    let printed = String::from_utf8_lossy(&head.printed);
    match head.status.code() {
        Some(0) => CommitId::parse(printed.trim())
            .map(|head| (branch, Some(head)))
            .map_err(|e| VcsError::unreadable(own, format!("{e:#}"))),
        Some(1) => Ok((branch, None)),
        _ => Err(failed(&args, own, &String::from_utf8_lossy(&head.stderr))),
    }
}

/// The branch in what is `written` of the HEAD that git keeps in `own`.
pub(in crate::git::untouched) fn branch_of(
    written: Option<&HeadWritten>,
    own: &Path,
) -> Result<Option<RawRefName>, VcsError> {
    match written {
        Some(HeadWritten::Lone(_)) => Ok(None),
        Some(HeadWritten::On(branch, Some(_))) => Ok(Some(branch.clone())),
        Some(HeadWritten::On(_, None)) | None => branch_in(own),
    }
}

/// What the file says that git keeps the HEAD in of the checkout of `store` whose folder
/// of git's is `own`. None is where git keeps it elsewhere, where the branch it names is
/// another name of one, or where a file isn't one that git writes.
pub(in crate::git::untouched) fn head_written(
    own: &Path,
    store: &Path,
) -> Result<Option<HeadWritten>, VcsError> {
    let file = own.join("HEAD");
    if !metadata_of(&file)?.is_some_and(|meta| meta.is_file()) {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&file).map_err(read_failed(&file))?;
    let text = text.trim_end();
    if text.is_empty() {
        return Err(VcsError::unreadable(&file, "it's empty"));
    }
    Ok(match text.strip_prefix("ref: refs/heads/") {
        // What a store that keeps its refs in tables has there for older gits.
        Some(".invalid") => None,
        Some(branch) => {
            tip_written(store, branch).map(|tip| HeadWritten::On(RawRefName::new(branch), tip))
        }
        None => CommitId::parse(text).ok().map(HeadWritten::Lone),
    })
}

/// The commit that `branch` names itself in the files of `store`, if it's there. `None` is
/// where they don't say. Git goes by a branch's own file before it goes by the packed ones.
fn tip_written(store: &Path, branch: &str) -> Option<Option<CommitId>> {
    let name = format!("refs/heads/{branch}");
    let (file, tip) = (store.join(&name), |id: &str| CommitId::parse(id).ok());
    if file.is_symlink() {
        return None;
    }
    match std::fs::read(&file) {
        Ok(text) => tip(String::from_utf8_lossy(&text).trim_end()).map(Some),
        Err(e) if is_absent(&e) => {
            let packed = bytes_of(&store.join("packed-refs"))
                .ok()?
                .unwrap_or_default();
            let packed = String::from_utf8_lossy(&packed);
            let mut packed = packed.lines().filter_map(|line| line.split_once(' '));
            match packed.find(|(_, of)| *of == name) {
                Some((id, _)) => tip(id).map(Some),
                None => Some(None),
            }
        }
        Err(_) => None,
    }
}

/// A read-only file that is tracked is there only where all of them are.
fn bit_of(at: &Path, listed: &[u8]) -> Result<WriteBit, VcsError> {
    for path in crate::git::checkouts::entries_of(at, listed)?.keys() {
        let Ok(name) = path.on_disk() else { continue };
        let file = at.join(name);
        let bit = Bit::of(&file).map_err(read_failed(&file))?;
        if bit.is_some_and(|bit| bit.holds(WriteBit::ReadOnly)) {
            return Ok(WriteBit::ReadOnly);
        }
    }
    Ok(WriteBit::Writable)
}

/// Every name in the folder and in the record, but for what leads the two to each
/// other and what git writes there for itself.
pub(super) fn checkout_files(
    folder: &Path,
    record: &Path,
    outputs: &BTreeSet<TreePath>,
    how: Outputs,
    others: Others<'_>,
) -> Result<Files, VcsError> {
    let link = store_path_in(folder);
    let mut outputs = told_as(folder, outputs, how);
    outputs.insert(link.clone(), Tells::Nothing);
    let of_folder = |at: &Path| outputs.get(at).copied().unwrap_or(Tells::All);
    let leads = [record.join(LEADS_BACK), record.join(LOCKED)];
    let of_record = |at: &Path| match leads.iter().any(|name| name == at) {
        true => Tells::Nothing,
        false if is_written_anew(record, at) => Tells::Nothing,
        false => Tells::All,
    };
    let own = || CanonicalPath::of(record);
    let parts = [
        Part {
            root: folder,
            store: Some(&link),
            own: own(),
            told: &of_folder,
            others,
        },
        Part {
            root: record,
            store: Some(record),
            own: own(),
            told: &of_record,
            others,
        },
    ];
    once_git_is_through(|| {
        let mut telling = Telling::default();
        for part in &parts {
            match walk(&mut telling, part)? {
                Walked::All(_) => {}
                why => return Ok(why),
            }
        }
        Ok(Walked::All(telling.told()))
    })
}

/// Every name in the record of a checkout whose folder is gone, with those that lead
/// to that or lock it: nobody has a reason to write one.
fn record_files(record: &Path) -> Result<Files, VcsError> {
    let part = Part {
        root: record,
        store: None,
        own: CanonicalPath::of(record),
        told: &|at| match is_written_anew(record, at) {
            true => Tells::Nothing,
            false => Tells::All,
        },
        others: Others::Told(Goes::in_place(record)),
    };
    once_git_is_through(|| walk(&mut Telling::default(), &part))
}

fn gone(at: &CheckoutAt, store: &StoreAt) -> Result<AtCheckout, VcsError> {
    let nothing = || Ok(AtCheckout::Nothing(None));
    let stays = |why: String| {
        let why = format!("its folder is gone, and of its record: {why}");
        Ok(AtCheckout::Stays(why))
    };
    if metadata_of(&store.0)?.is_none() {
        return nothing();
    }
    let Some(record) = record_of(&at.0, &store.0)? else {
        return nothing();
    };
    let id = record.file_name().and_then(|id| id.to_str());
    let id = id.ok_or_else(|| VcsError::unreadable(&record, "its name isn't UTF-8"))?;
    let (state, _) = checkout_state(&at.0, Some(&store.0))?;
    if let Some(reason) = &state.locked {
        return stays(locked_line(&at.0, store, reason));
    }
    let (index, _) = index_holds(&record, &record)?;
    let told = match record_files(&record)? {
        Ok(told) => told,
        Err(why) => return stays(why),
    };
    let holds = stores::record_holds(&at.0, &store.0)?;
    let staged = holds.as_ref().map_or(0, |holds| holds.staged.len());
    let has_submodules = holds.is_some_and(|holds| !holds.submodule_stores.is_empty());
    let has_more = match state.stopped.is_some() {
        true => Some("an operation of git's is stopped in it".to_owned()),
        false => has_submodules.then(|| "the stores of its submodules are in it".to_owned()),
    };
    let alone = only_there(&record, &store.0, state.on.is_none())?;
    let commits = alone.split_first().map(|(first, more)| match more.len() {
        0 => format!("the commit {}, which is on no branch", first.short()),
        n => format!(
            "the commit {} and {n} more, which are on no branch",
            first.short()
        ),
    });
    let staged = (staged > 0).then(|| format!("{staged} paths ready to commit"));
    let keeps = match (staged, commits) {
        (Some(staged), Some(commits)) => Some(format!("{staged}, and {commits}")),
        (staged, commits) => staged.or(commits),
    };
    Ok(AtCheckout::Nothing(Some(GoneRecord {
        id: id.to_owned(),
        keeps,
        has_more,
        holds: AllInIt {
            files: told.files,
            inside: told.inside,
            index: Some(index),
            outputs: BTreeSet::new(),
        },
    })))
}

/// The commits that what only `record` names alone leads to, each a tip: its HEAD where
/// that is on no branch, the places its operations began, what they are to bring in and
/// its own refs.
pub(in crate::git) fn only_there(
    record: &Path,
    store: &Path,
    head: bool,
) -> Result<Vec<CommitId>, VcsError> {
    let named = tips_of(None, record, store)?;
    let mut tips: Vec<String> = named.iter().map(|(_, commit)| commit.to_string()).collect();
    let brought = stopped::brings_in(record)?;
    tips.extend(brought.iter().map(ToString::to_string));
    tips.extend(head.then(|| "HEAD".to_owned()));
    let mut alone = Vec::new();
    for tip in tips {
        let args = [
            "rev-list",
            "-n1",
            &tip,
            "--not",
            "--branches",
            "--tags",
            "--remotes",
        ];
        let first = GitVcs::run_trimmed(args, record)?;
        if !first.is_empty() {
            let commit = CommitId::parse(&first);
            let commit = commit.map_err(|e| VcsError::unreadable(record, format!("{e:#}")))?;
            if !alone.contains(&commit) {
                alone.push(commit);
            }
        }
    }
    Ok(alone)
}
