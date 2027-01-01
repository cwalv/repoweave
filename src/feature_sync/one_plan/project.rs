//! The project's own commits taken onto the target's, and one of the lock on
//! top, which pins each member where the same plan brings it.

use super::screen::{listed, Told};
use super::{Became, Goes, Not, Taking};
use crate::branch_ref::BranchRef;
use crate::feature_sync::{lock_at, manifest_at, Sync};
use crate::git::{tree_with_changes, with_trailers};
use crate::lock_merge::{merge_pins, Held, PinMerge};
use crate::manifest::{LockEntry, LockFile, Manifest, RepoEntry, RepoKey, RepoPath, Role};
use crate::plan::afterwards::By;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Bytes, Commit, Content, Draft, FileAt, NewCommit, PlannedTree};
use crate::repin::{self, Repin};
use crate::state_file::OwnFile;
use crate::unmerged::held_at;
use crate::vcs::{
    CommitId, CommitInfo, FileChange, History, Range, ResolvedRevisionId, VcsError, WriteBit,
};
use crate::whose::change::{BranchAt, CheckoutAt, RootAt};
use crate::works_out::{Decided, Moving, OpenEntries, Repo, Signs, WorksOut, WouldStop};
use crate::writer::NotWritten;
use std::collections::{BTreeMap, BTreeSet};

const LOCK_MESSAGE: &str = "lock: relock after sync from ";

/// Whether `commit` is a lock commit that a sync made for the lock alone.
pub(crate) fn is_syncs_lock(history: &dyn History, commit: &CommitInfo) -> anyhow::Result<bool> {
    let [parent] = &commit.parents[..] else {
        return Ok(false);
    };
    Ok(commit.message.starts_with(LOCK_MESSAGE)
        && commit.annotations.iter().all(|note| note.key == repin::KEY)
        && (history.changed_paths(parent, &commit.id)?.iter())
            .all(|path| path == LockFile::FILE_NAME))
}

pub(super) struct Project {
    pub(super) label: String,
    pub(super) at: CheckoutAt,
    branch: BranchAt,
    was: CommitId,
    /// Where its own commits come to stand, that of the lock not among them.
    became: Became,
    lock: Option<NewCommit>,
    /// What that commit holds, or what is locked already.
    pub(super) locked: LockFile,
    /// The members whose pins that commit moves: all the way, or up to a conflict.
    repinned: [Vec<String>; 2],
    took_in: Option<(OwnFile, Vec<u8>)>,
}

pub(in crate::feature_sync) fn refused<T>(why: String) -> anyhow::Result<T> {
    Err(NotWritten::Refused(why).into())
}

/// What becomes of the project once `members` are where they come to stand. It
/// goes with them or nothing goes: its lock would pin what no branch has.
pub(super) fn planned(
    now: &Snapshot<'_>,
    by: &dyn WorksOut,
    sync: &Sync<'_>,
    planned: &crate::feature_sync::Planned,
    members: &[(RepoPath, Became)],
    root: &RootAt,
    signs: Option<Signs<'_>>,
) -> anyhow::Result<Result<Project, WouldStop>> {
    let (views, vcs, dir) = (sync.views, &*sync.vcs, sync.dir.as_path());
    let label = sync.label();
    let was = views.head(vcs, dir)?.id().clone();
    let source = &planned.source;
    let Some(branch) = super::branch_at(now, views, vcs, dir, &was)? else {
        return refused(format!("{label}: its branch moved while rwv looked at it"));
    };
    let became = match taken_along(now, by, sync, planned, members, root, signs)? {
        Ok(became) => became,
        Err(stop) => return Ok(Err(stop)),
    };
    let mut project = Project {
        lock: None,
        locked: LockFile::default(),
        repinned: Default::default(),
        at: CheckoutAt(dir.to_path_buf()),
        took_in: took_in(sync, source, members)?,
        label,
        branch,
        was,
        became,
    };
    project.locked = lock(by, sync, &mut project, planned, members)?;
    Ok(Ok(project))
}

/// The project taken along, an answer to what was open put in, and the files
/// that rwv merges itself decided for each of its commits.
fn taken_along(
    now: &Snapshot<'_>,
    by: &dyn WorksOut,
    sync: &Sync<'_>,
    planned: &crate::feature_sync::Planned,
    members: &[(RepoPath, Became)],
    root: &RootAt,
    signs: Option<Signs<'_>>,
) -> anyhow::Result<Result<Became, WouldStop>> {
    let (vcs, dir, label) = (&*sync.vcs, sync.dir.as_path(), sync.label());
    let repo = Repo {
        views: sync.views,
        vcs,
        dir,
        label: &label,
        is_project: true,
    };
    let became = super::became(
        now,
        sync.views,
        by,
        root,
        &Taking {
            repo,
            act: &planned.project,
            was: sync.views.head(vcs, dir)?.id(),
            already_holds: Some(&planned.source),
            lands_on: sync.source_name(),
            decide: &|moving| {
                let image = |path: &RepoPath, pin: &CommitId| {
                    let goes = members.iter().find(|(member, _)| member == path);
                    Ok(Some(match goes {
                        Some((_, Became::Goes(goes))) => goes.image_of(pin),
                        _ => pin.clone(),
                    }))
                };
                decided(by, repo, &image, moving)
            },
            signs,
            becomes: None,
        },
    )?;
    match became {
        Ok(became) => Ok(Ok(became)),
        Err(Not::Stops(stop)) => Ok(Err(stop)),
        Err(Not::Left(why)) => refused(format!("{label}: {why}")),
    }
}

/// `rwv.toml` as the project comes to have it, or has it where it stops, and what is
/// open in it then.
pub(super) fn manifest_to_be(
    now: &Snapshot<'_>,
    by: &dyn WorksOut,
    sync: &Sync<'_>,
    planned: &crate::feature_sync::Planned,
    root: &RootAt,
) -> anyhow::Result<(Manifest, OpenEntries, Option<WouldStop>)> {
    let (vcs, dir) = (&*sync.vcs, sync.dir.as_path());
    let (to, stops) = match taken_along(now, by, sync, planned, &[], root, None)? {
        Ok(Became::Goes(goes)) => (goes.to, None),
        stays => (sync.views.head(vcs, dir)?.id().clone(), stays.err()),
    };
    let text = crate::vcs::text_at(vcs, dir, &to, Manifest::FILE_NAME).unwrap_or_default();
    let open = by.open_entries(&text, dir, sync.source_name());
    match Manifest::at_commit(&text, dir, &to) {
        Ok(manifest) => Ok((manifest, open, stops)),
        Err(why) => refused(format!(
            "{}: `{}` with what both sides changed in it doesn't read: {why:#}",
            sync.label(),
            Manifest::FILE_NAME
        )),
    }
}

type Pins = BTreeMap<RepoPath, LockEntry>;

/// What a member's pin comes to be, `None` where the lock below is to have its say.
type Image<'a> = dyn Fn(&RepoPath, &CommitId) -> anyhow::Result<Option<CommitId>> + 'a;

/// The files rwv merges itself, as a commit of the project's own comes to hold them.
pub(in crate::feature_sync) fn decided(
    by: &dyn WorksOut,
    project: Repo<'_>,
    image: &Image<'_>,
    moving: &Moving<'_>,
) -> Result<Vec<(String, Decided)>, VcsError> {
    let Repo {
        views, vcs, dir, ..
    } = project;
    let store = views.store_handle(vcs, dir)?;
    let commit = store.history().commits(&Range::only(moving.commit))?;
    let below = match moving.is_merge {
        true => store.history().merge_bases(moving.commit, moving.onto)?,
        false => commit
            .into_iter()
            .flat_map(|commit| commit.parents)
            .collect(),
    };
    let texts = [below.first(), Some(moving.commit), Some(moving.onto)];
    let texts = texts.map(|at| crate::vcs::text_at(vcs, dir, at?, Manifest::FILE_NAME));
    let failed = |file: &str, e: anyhow::Error| VcsError::Failed {
        what: format!("merge {file}"),
        detail: format!("{e:#}"),
        ran: false,
    };
    let [toml, lock] = [Manifest::FILE_NAME, LockFile::FILE_NAME];
    let [before, own, onto] = &texts;
    let manifest = match own == before || onto == before || own == onto {
        true => None,
        false => {
            let texts = texts.map(Option::unwrap_or_default);
            let manifest = by.manifest(project, moving.commit, texts);
            Some(manifest.map_err(|e| failed(toml, e))?)
        }
    };
    let locked = lock_of(project, image, moving).map_err(|e| failed(lock, e))?;
    let files = [(toml, manifest), (lock, locked.map(Decided::File))].into_iter();
    let files = files.filter_map(|(name, answer)| Some((name.to_owned(), answer?)));
    Ok(files.collect())
}

/// The lock as it is to stand in a commit of the project's own that changed it:
/// what the commit below has, and what the commit itself changed in it.
fn lock_of(
    Repo {
        views, vcs, dir, ..
    }: Repo<'_>,
    image: &Image<'_>,
    moving: &Moving<'_>,
) -> anyhow::Result<Option<String>> {
    let pins = |at: &CommitId| -> anyhow::Result<Pins> {
        let lock = lock_at(vcs, dir, at)?;
        Ok(lock.map(|lock| lock.repositories).unwrap_or_default())
    };
    let store = views.store_handle(vcs, dir)?;
    let commit = store.history().commits(&Range::only(moving.commit))?;
    let before = commit.iter().flat_map(|commit| commit.parents.first());
    let before = before.map(pins).next().transpose()?.unwrap_or_default();
    let own = pins(moving.commit)?;
    let says = |pins: &Pins, path| {
        let entry: Option<&LockEntry> = pins.get(path);
        entry.map(|entry| (entry.url.to_string(), entry.version.clone()))
    };
    let paths: BTreeSet<_> = before.keys().chain(own.keys()).collect();
    let changed = paths.into_iter();
    let changed = changed.filter(|path| says(&before, path) != says(&own, path));
    let changed: Vec<_> = changed.collect();
    if changed.is_empty() {
        let text = |at: &CommitId| crate::vcs::text_at(vcs, dir, at, LockFile::FILE_NAME);
        let before = commit.iter().flat_map(|commit| commit.parents.first());
        if before.map(text).next().flatten() == text(moving.commit) {
            return Ok(None);
        }
        // Only spelled otherwise, and the spelling is rwv's.
        return Ok(text(moving.onto));
    }
    let mut repositories = pins(moving.onto)?;
    for path in changed {
        match own.get(path) {
            None => drop(repositories.remove(path)),
            Some(entry) => {
                if let Some(version) = image(path, &entry.version)? {
                    let entry = entry.clone();
                    repositories.insert(path.clone(), LockEntry { version, ..entry });
                }
            }
        }
    }
    crate::lock::render(&LockFile { repositories }).map(Some)
}

/// The lock with `members` where they come to stand. Where it doesn't say so already
/// `project` gets the commit that brings it there, which takes the place of the last
/// sync's, with its notes.
fn lock(
    by: &dyn WorksOut,
    sync: &Sync<'_>,
    project: &mut Project,
    planned: &crate::feature_sync::Planned,
    members: &[(RepoPath, Became)],
) -> anyhow::Result<LockFile> {
    let (views, vcs, dir) = (sync.views, &*sync.vcs, sync.dir.as_path());
    let message = format!("{LOCK_MESSAGE}{}", sync.source_name());
    let last = project.last_lock(sync, &message)?;
    let taken = project.taken();
    let followed = planned.followed.iter();
    let followed = followed.map(|it| (it.repo.clone(), it.checkout.clone()));
    let Some(manifest) = manifest_at(vcs, dir, taken) else {
        return refused(format!("{}: its rwv.toml doesn't parse", project.label));
    };
    let moved = members.iter();
    let moved = moved.filter_map(|(path, became)| Some((path.clone(), became.pin()?)));
    let moved: BTreeMap<_, _> = followed.chain(moved).collect();
    let is_own = |path: &&RepoPath| {
        let role = manifest.get_entry(path).map(|entry| entry.role);
        role.is_some_and(|role| !super::pinned::is_read(role))
    };
    let owned_again: Vec<_> = planned.by_role.iter().filter(is_own).collect();
    if moved.is_empty() && owned_again.is_empty() && *taken == project.was {
        return Ok(lock_at(vcs, dir, taken)?.unwrap_or_default());
    }
    let held = |commit: &CommitId| held_at(vcs, dir, commit);
    let bases = views.store_handle(vcs, dir)?;
    let bases = bases.history().merge_bases(&project.was, &planned.source)?;
    let base = bases.first().map(held).transpose()?;
    let (mut mine, theirs) = (held(&project.was)?, held(&planned.source)?);
    // While its entry was open a repo kept its pin, and so did one that couldn't go onto
    // its branch yet; nobody chose that over main's.
    let was = crate::vcs::text_at(vcs, dir, &project.was, Manifest::FILE_NAME);
    let open = by.open_entries(&was.unwrap_or_default(), dir, sync.source_name());
    let kept = open.repos.iter().map(String::as_str);
    for repo in kept.chain(owned_again.into_iter().map(RepoPath::as_str)) {
        let of_theirs = theirs.pins.iter().find(|(path, _)| path.as_str() == repo);
        mine.pins
            .extend(of_theirs.map(|(path, pin)| (path.clone(), pin.clone())));
    }
    let merged = merge_pins(
        &PinMerge {
            base: base.as_ref(),
            first: &mine,
            second: &theirs,
            merged_declared: &Held::declaring(&manifest).declared,
            member_merges: &moved,
        },
        &crate::project_merge::MemberReach {
            views,
            root: sync.ctx.active_path(),
            manifest: &manifest,
        },
    );
    let pins = merged.pins.into_iter();
    let pins: BTreeMap<_, _> = pins
        .map(|(path, pin)| (path, ResolvedRevisionId::from(pin)))
        .collect();
    let locked = crate::lock::with_pins(&manifest, None, &pins);
    let text = crate::lock::render(&locked)?;
    let stands = crate::vcs::text_at(vcs, dir, taken, LockFile::FILE_NAME);
    if stands.as_ref() == Some(&text) {
        return Ok(locked);
    }
    let onto = last.as_ref().map_or(taken, |last| &last.parents[0]);
    let before = held(onto)?.pins;
    let said = last
        .iter()
        .flat_map(|last| last.annotation_values(repin::KEY));
    let said = said.filter_map(Repin::parse).filter_map(|note| {
        let to = pins.get(&note.member)?.id().clone();
        let is_from = before.get(&note.member) == note.from.as_ref();
        is_from.then_some(Repin { to, ..note })
    });
    let mut notes: Vec<_> = said.collect();
    for (path, became) in members {
        let (Some(from), Some(to)) = (before.get(path), pins.get(path)) else {
            continue;
        };
        let is_anew = match became {
            Became::Goes(goes) if goes.became.iter().any(|(was, _)| was == from) => true,
            _ if planned.followed.iter().any(|it| it.repo == *path) => {
                let member = sync.ctx.active_path().join(path.as_path());
                let store = views.store_handle(vcs, &member)?;
                !store.history().is_ancestor(from, to.id())?
            }
            _ => false,
        };
        if is_anew && notes.iter().all(|note| note.member != *path) {
            notes.push(Repin {
                member: path.clone(),
                from: Some(from.clone()),
                to: to.id().clone(),
                verb: crate::remap::REBASE_VERB.to_owned(),
            });
        }
    }
    let notes: Vec<_> = notes.iter().map(Repin::annotation).collect();
    let before = held(taken)?.pins;
    let mut repinned: [Vec<String>; 2] = Default::default();
    for (path, _) in pins
        .iter()
        .filter(|(path, pin)| before.get(path) != Some(pin.id()))
    {
        let became = members.iter().find(|(member, _)| member == path);
        let is_open = matches!(became, Some((_, Became::Goes(goes))) if goes.own.first().is_some());
        repinned[usize::from(is_open)].push(path.to_string());
    }
    let lock = FileChange {
        path: LockFile::FILE_NAME.into(),
        content: Some(text.into_bytes()),
    };
    project.lock = Some(NewCommit {
        store: project.branch.store.clone(),
        parents: vec![Commit::There(onto.clone())],
        message: with_trailers(&message, &notes),
        tree: PlannedTree {
            planned: tree_with_changes(dir, onto, &[lock])?,
            pins: Vec::new(),
        },
    });
    if let Became::Goes(goes) = &mut project.became {
        goes.own.and_the_lock = true;
        if last.is_some() {
            let copy = goes.to.clone();
            for (_, is) in &mut goes.became {
                is.take_if(|is| *is == copy);
            }
        }
    }
    project.repinned = repinned;
    Ok(locked)
}

/// rwv's note of what the branch took in last, with the project and each member
/// that goes; one that is left has taken in nothing.
fn took_in(
    sync: &Sync<'_>,
    source: &CommitId,
    members: &[(RepoPath, Became)],
) -> anyhow::Result<Option<(OwnFile, Vec<u8>)>> {
    let key = |repo: &RepoKey| crate::alignment::took_in_key(repo, &sync.project);
    let tips = members.iter().filter_map(|(path, became)| {
        let onto = match became {
            Became::Goes(goes) => goes.onto.clone(),
            Became::Stays(onto) => onto.clone()?,
            Became::Pinned(_)
            | Became::Comes(_)
            | Became::Left { .. }
            | Became::Waits(_)
            | Became::Dropped(_) => return None,
        };
        Some((key(&RepoKey::Member(path.clone())), onto))
    });
    let tips = tips.chain([(key(&RepoKey::Project), source.clone())]);
    let (vcs, dir, branch) = (&*sync.vcs, &sync.dir, &sync.branch);
    crate::alignment::with_took_in(vcs, sync.views, dir, branch, tips.collect())
}

impl Goes {
    /// What `pin` became, never a commit in conflict; itself where the move left
    /// it as it was.
    fn image_of(&self, pin: &CommitId) -> CommitId {
        let Some(n) = self.became.iter().position(|(was, _)| was == pin) else {
            return pin.clone();
        };
        let below = self.became[..=n].iter().rev();
        let is = below.filter_map(|(_, is)| is.as_ref()).next();
        let is = is.unwrap_or(&self.onto);
        let place = self.own.commits.iter().position(|own| own.id == *is);
        let first = self.own.first();
        match place >= first && first.is_some() {
            true => self.pin(),
            false => is.clone(),
        }
    }
}

impl Project {
    /// Each member that isn't there and that no plan makes, or that the move of the project
    /// gives another entry, or a pin that no plan takes it to; and each of `listed` that it lists no more. One
    /// of `members` that is in conflict or left is in neither.
    pub(super) fn moves_members(
        &self,
        sync: &Sync<'_>,
        [listed, to_be]: [&Manifest; 2],
        members: &[(RepoPath, Became)],
    ) -> [Vec<RepoPath>; 2] {
        let (vcs, dir) = (&*sync.vcs, sync.dir.as_path());
        let changed = crate::update::changed_between(vcs, dir, &self.was, self.taken(), []);
        let changed = changed.unwrap_or_default();
        let became = |path: &RepoPath| {
            let of_it = members.iter().find(|(member, _)| member == path);
            of_it.map(|(_, became)| became)
        };
        let is_open = |path: &RepoPath| {
            became(path).is_some_and(|became| match became {
                Became::Stays(_) | Became::Pinned(_) | Became::Comes(_) => false,
                Became::Goes(goes) => goes.is_open(),
                Became::Left { .. } | Became::Waits(_) | Became::Dropped(_) => true,
            })
        };
        let root = sync.ctx.active_path();
        let entry = |of: &Manifest, path: &RepoPath| {
            // The plan takes each where its role has it.
            let entry = of.get_entry(path).map(|entry| RepoEntry {
                role: Role::Owned,
                ..entry.clone()
            });
            entry.and_then(|entry| serde_json::to_value(entry).ok())
        };
        let is_to_align = |path: &&RepoPath| {
            let is_moved = match became(path) {
                Some(Became::Goes(_) | Became::Pinned(_)) => {
                    entry(listed, path) != entry(to_be, path)
                }
                Some(Became::Comes(_)) => return false,
                _ => changed.contains(path),
            };
            (is_moved || !root.join(path.as_path()).exists()) && !is_open(path)
        };
        let to_align = to_be.iter_repo_paths().filter(is_to_align).cloned();
        let is_unlisted =
            |path: &&RepoPath| !to_be.contains_repo(path) && root.join(path.as_path()).exists();
        let unlisted = listed.iter_repo_paths().filter(is_unlisted).cloned();
        [to_align.collect(), unlisted.collect()]
    }

    /// The branch's last commit, which is told of no more, where a sync made it under
    /// `message` for the lock alone and nobody else has it.
    fn last_lock(&mut self, sync: &Sync<'_>, message: &str) -> anyhow::Result<Option<CommitInfo>> {
        let (views, vcs, dir) = (sync.views, &*sync.vcs, sync.dir.as_path());
        let store = views.store_handle(vcs, dir)?;
        let history = store.history();
        let last = history.commits(&Range::only(&self.was))?.pop();
        let last = last.filter(|last| last.message == message);
        let Some(last) = last else { return Ok(None) };
        if !is_syncs_lock(history, &last)? {
            return Ok(None);
        }
        let mut others = views.store(vcs, dir)?.branch_tips();
        others.retain(|tip| tip.branch != BranchRef::Local(self.branch.branch.clone()));
        let others: Vec<_> = others.iter().map(|tip| tip.tip.id().clone()).collect();
        if !history
            .contained(std::slice::from_ref(&self.was), &others)?
            .is_empty()
        {
            return Ok(None);
        }
        let Became::Goes(goes) = &mut self.became else {
            return Ok(Some(last));
        };
        let own = &mut goes.own.commits;
        let copy = own.pop_if(|own| own.message == message);
        if copy.is_some() {
            goes.own.and_the_lock = true;
            goes.kept.take_if(|_| own.is_empty() && goes.had == 0);
        }
        Ok(copy)
    }

    /// Whether its commit of the lock takes the place of the last one, which goes.
    pub(super) fn replaces_its_last(&self) -> bool {
        let lock = self.lock.as_ref();
        lock.is_some_and(|lock| lock.parents != [Commit::There(self.taken().clone())])
    }

    fn taken(&self) -> &CommitId {
        match &self.became {
            Became::Goes(goes) => &goes.to,
            _ => &self.was,
        }
    }

    pub(super) fn put_in(&self, draft: &mut Draft<Commit>) {
        let is_open = matches!(&self.became, Became::Goes(goes) if goes.own.first().is_some());
        let lock = self.lock.clone().map(|lock| match is_open {
            true => draft.commit_unsigned(lock),
            false => draft.commit(lock),
        });
        match (&self.became, lock) {
            (Became::Goes(goes), lock) => {
                let to = lock.unwrap_or_else(|| Commit::There(goes.to.clone()));
                goes.put_in(draft, to);
            }
            (_, Some(lock)) => {
                let (at, branch) = (self.at.clone(), self.branch.clone());
                draft.brings(at, branch, lock, WriteBit::Writable, &[By::Commit]);
            }
            (_, None) => {}
        }
        if let Some((file, text)) = &self.took_in {
            let text = Content::Text(Bytes(text.clone()));
            draft.writes(FileAt::Own(file.clone()), Some(text));
        }
    }

    pub(super) fn became(&self) -> (String, &Became) {
        (self.label.clone(), &self.became)
    }

    pub(super) fn was(&self) -> &CommitId {
        &self.was
    }

    pub(super) fn told(&self, told: Told) -> String {
        let moved = match &self.became {
            Became::Goes(goes) => Some(goes.told(told)),
            _ => None,
        };
        let [wholly, partly] = self.repinned.each_ref().map(|paths| listed(paths));
        let partly = match self.repinned[1].len() {
            0 => None,
            1 => Some(format!("of {partly} up to the one before its conflict")),
            _ => Some(format!("of {partly} up to the one before each conflict")),
        };
        let wholly = (!wholly.is_empty()).then(|| format!("of {wholly}"));
        let repinned: Vec<_> = wholly.into_iter().chain(partly).collect();
        let names = if told.is_done { "names" } else { "would name" };
        let names = (!repinned.is_empty()).then(|| {
            format!(
                "rwv.lock {names} the new commits {}",
                repinned.join(", and ")
            )
        });
        let said: Vec<_> = moved.into_iter().chain(names).collect();
        let said = match said.is_empty() {
            true => "nothing new".to_owned(),
            false if said[0].contains('\n') => said.join("\n    "),
            false => said.join("; "),
        };
        format!("{}: {said}", self.label)
    }
}
