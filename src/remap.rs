//! The pins of a rebased project branch, mapped through the member rebases:
//! each replayed project commit pins what the commits it pinned became.

use crate::manifest::{LockEntry, LockFile, Manifest, RepoKey, RepoPath};
use crate::op_state::{Keyed, Rebasing};
use crate::vcs::{vcs_for, CommitId, RawRefName, RecordKey, Replayed, Vcs};
use std::collections::BTreeMap;
use std::path::Path;

/// One member's rebase, read back from its commits.
#[derive(Debug, Clone)]
pub(crate) struct MemberReplay {
    pub(crate) replayed: Replayed,
    pub(crate) onto: CommitId,
}

/// Where a pin goes when the commit it names was rebased.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Image {
    Replayed(CommitId),
    /// The rebase dropped the pinned commit: the image of the nearest
    /// replayed commit before it, else the commit the rebase replayed onto.
    Dropped(CommitId),
}

impl MemberReplay {
    /// The commit the replay made of `pin`, or for a commit it dropped, the
    /// one it made of the nearest commit before it; `None` where the replay
    /// did not hold `pin`.
    pub(crate) fn image_of(&self, pin: &CommitId) -> Option<CommitId> {
        match self.image(pin)? {
            Image::Replayed(now) | Image::Dropped(now) => Some(now),
        }
    }

    fn image(&self, pin: &CommitId) -> Option<Image> {
        let at = self
            .replayed
            .images
            .iter()
            .position(|(old, _)| old == pin)?;
        if let Some(new) = &self.replayed.images[at].1 {
            return Some(Image::Replayed(new.clone()));
        }
        let before = self.replayed.images[..at]
            .iter()
            .rev()
            .find_map(|(_, new)| new.clone())
            .unwrap_or_else(|| self.onto.clone());
        Some(Image::Dropped(before))
    }
}

/// What the integration keyed `key` recorded of each commit it took in,
/// read against `tip`; refused where its record is missing, cannot account
/// for every commit, or names another tip, since which commit became which
/// is then unknown. A rebase's result, `Rebased` with its repo and the
/// commit it replayed onto, is instead taken as it stands where a
/// `--take-as-finished` continue took `tip` as that repo's result.
#[allow(clippy::too_many_arguments)]
pub(crate) fn recorded(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    label: &str,
    key: &RecordKey,
    tip: &CommitId,
    held_by: HeldBy<'_>,
    rebased: Option<Rebased<'_>>,
) -> anyhow::Result<Replayed> {
    if let Some(done) = crate::take_in::integrated(vcs, views, dir, key)?
        .filter(|done| done.rewrites.complete && done.tip == *tip)
    {
        return Ok(Replayed {
            images: done.rewrites.map,
            written: done.rewrites.written,
        });
    }
    if let Some(Rebased { repo, onto }) = rebased {
        if held_by.takes_as_finished(repo, tip)? {
            let mut written: Vec<CommitId> = views
                .store_handle(vcs, dir)?
                .history()
                .commits(&crate::vcs::Range::beyond(tip, onto))?
                .into_iter()
                .map(|c| c.id)
                .collect();
            written.reverse();
            return Ok(Replayed {
                images: Vec::new(),
                written,
            });
        }
    }
    Err(crate::refusal::refusal(
        crate::refusal::RefusalKind::ReplayUnrecorded,
        format!(
            "{label}: no complete record of its replay describes the tip {}, so which \
             commit became which is unknown and no pin is moved by a guess; {}",
            tip.short(),
            held_by.choices(rebased.is_some())
        ),
    ))
}

/// A rebase of `repo` onto `onto`, whose result a `--take-as-finished`
/// continue may take as it stands.
#[derive(Clone, Copy)]
pub(crate) struct Rebased<'a> {
    pub(crate) repo: &'a RepoKey,
    pub(crate) onto: &'a CommitId,
}

/// The repo whose tip a refusal names, in the workspace holding the record
/// of the operation that moved it.
#[derive(Clone, Copy)]
pub(crate) struct HeldBy<'a> {
    pub(crate) workspace: &'a Path,
}

impl HeldBy<'_> {
    fn choices(&self, takeable: bool) -> String {
        let resume = crate::op_state::read_owner_header(self.workspace)
            .ok()
            .flatten()
            .filter(|_| takeable)
            .map(|header| crate::op_state::resume_command(header.verb));
        let take = resume.map_or_else(String::new, |resume| {
            format!(
                "`{resume} --take-as-finished` takes the branch as it stands as the \
                 integration's result and moves no pin by a guess, or "
            )
        });
        format!(
            "{take}this puts back what this operation moved, keeping as a restore point first any \
             tip it did not write:\n\t{}",
            crate::op_state::abort_command_at(self.workspace)
        )
    }

    /// Whether a `--take-as-finished` continue took `tip` as `repo`'s
    /// result: journaled earlier, or consented to by the continue running
    /// now, which journals it.
    pub(crate) fn takes_as_finished(&self, repo: &RepoKey, tip: &CommitId) -> anyhow::Result<bool> {
        let Some(mut record) = crate::op_state::read_owner(self.workspace)? else {
            return Ok(false);
        };
        let Some(take_in) = record.take_in.as_mut() else {
            return Ok(false);
        };
        if take_in.taken_as_finished.get(repo) == Some(tip) {
            return Ok(true);
        }
        if !take_in.take_as_finished_consent {
            return Ok(false);
        }
        take_in.taken_as_finished.insert(repo.clone(), tip.clone());
        crate::op_state::write_owner(self.workspace, &record)?;
        Ok(true)
    }
}

/// The member rebases of `rebases`, each read back from its branch's tip in
/// its checkout under `root`, or from the tip its record names where the
/// branch has been built on since, one whose branch is gone or still holds the
/// commits the rebase started from (integrated by a merge instead) left out,
/// and the member carries of `carries` that composed, each read back from the
/// tip it composed.
pub(crate) fn member_replays(
    views: &crate::views::Views,
    root: &Path,
    manifest: &Manifest,
    rebases: &[Keyed<Rebasing>],
    carries: &[crate::take_in::Composed],
    workspace: &Path,
) -> anyhow::Result<BTreeMap<RepoPath, Vec<MemberReplay>>> {
    let mut replays: BTreeMap<RepoPath, Vec<MemberReplay>> = BTreeMap::new();
    for crate::take_in::Composed {
        carrying: carry,
        record: key,
        tip: composed,
        ..
    } in carries
    {
        let RepoKey::Member(path) = &carry.repo else {
            continue;
        };
        let Some(entry) = manifest.get_entry(path) else {
            continue;
        };
        let replayed = recorded(
            vcs_for(entry.vcs_type).as_ref(),
            views,
            &root.join(path.as_path()),
            path.as_str(),
            key,
            composed,
            HeldBy { workspace },
            None,
        )?;
        replays.entry(path.clone()).or_default().push(MemberReplay {
            replayed,
            onto: carry.onto.clone(),
        });
    }
    for Keyed {
        intent: rebase,
        key,
    } in rebases
    {
        let RepoKey::Member(path) = &rebase.repo else {
            continue;
        };
        let Some(entry) = manifest.get_entry(path) else {
            continue;
        };
        let vcs = vcs_for(entry.vcs_type);
        let dir = root.join(path.as_path());
        let Some(tip) = views
            .store(vcs.as_ref(), &dir)
            .map(|view| view.resolved_tip(&RawRefName::new(rebase.branch.clone())))?
        else {
            continue;
        };
        if views
            .store_handle(vcs.as_ref(), &dir)?
            .history()
            .is_ancestor(&rebase.from, tip.id())?
        {
            continue;
        }
        let replayed = if rebase.base == rebase.from {
            Replayed {
                images: Vec::new(),
                written: Vec::new(),
            }
        } else {
            let at = match crate::take_in::integrated(vcs.as_ref(), views, &dir, key)? {
                Some(done)
                    if done.tip != *tip.id()
                        && vcs
                            .open_store(&dir)?
                            .history()
                            .is_ancestor(&done.tip, tip.id())? =>
                {
                    done.tip
                }
                _ => tip.id().clone(),
            };
            recorded(
                vcs.as_ref(),
                views,
                &dir,
                path.as_str(),
                key,
                &at,
                HeldBy { workspace },
                Some(Rebased {
                    repo: &rebase.repo,
                    onto: &rebase.onto,
                }),
            )?
        };
        replays.entry(path.clone()).or_default().push(MemberReplay {
            replayed,
            onto: rebase.onto.clone(),
        });
    }
    Ok(replays)
}

/// The verb a re-pin records where a rebase of the member, or a person's
/// rewrite of its branch, moved its pin.
pub(crate) const REBASE_VERB: &str = "rebase";

/// Each member of `rebases` whose pin in `from` its replay maps to its pin in
/// `to`, or to a commit on that pin's first-parent chain: the rebase's re-pin
/// of it by name, from the one pin to the other. So is the move of a member
/// whose checkout the operation recorded off the pin it had. A member the
/// replay did not hold, or whose pins it does not map so, is left out.
pub(crate) fn rebase_jumps(
    views: &crate::views::Views,
    root: &Path,
    manifest: &Manifest,
    rebases: &[Keyed<Rebasing>],
    from: &BTreeMap<RepoPath, CommitId>,
    to: &BTreeMap<RepoPath, CommitId>,
    workspace: &Path,
) -> anyhow::Result<Vec<crate::repin::Repin>> {
    let rebases: Vec<Keyed<Rebasing>> = rebases
        .iter()
        .filter(|rebase| matches!(rebase.intent.repo, RepoKey::Member(_)))
        .cloned()
        .collect();
    let followed = crate::op_state::read_owner(workspace)?
        .and_then(|owner| owner.take_in)
        .map(|take_in| take_in.relocked)
        .unwrap_or_default();
    let replays = match rebases.is_empty() {
        true => BTreeMap::new(),
        false => member_replays(views, root, manifest, &rebases, &[], workspace)?,
    };
    let mut jumps = Vec::new();
    for member in followed.keys() {
        let (Some(was), Some(now), Some(entry)) =
            (from.get(member), to.get(member), manifest.get_entry(member))
        else {
            continue;
        };
        let store = views.store_handle(
            vcs_for(entry.vcs_type).as_ref(),
            &root.join(member.as_path()),
        )?;
        if !store.history().is_ancestor(was, now)? {
            jumps.push(crate::repin::Repin {
                member: member.clone(),
                from: Some(was.clone()),
                to: now.clone(),
                verb: REBASE_VERB.to_owned(),
            });
        }
    }
    for (member, replays) in &replays {
        if jumps.iter().any(|jump| jump.member == *member) {
            continue;
        }
        let (Some(was), Some(now)) = (from.get(member), to.get(member)) else {
            continue;
        };
        let Some(entry) = manifest.get_entry(member) else {
            continue;
        };
        let checkout = root.join(member.as_path());
        let vcs = vcs_for(entry.vcs_type);
        let store = views.store_handle(vcs.as_ref(), &checkout)?;
        jumps.extend(jump(member, replays, was, now, |image| {
            Ok(store
                .history()
                .commits(&crate::vcs::Range {
                    to: vec![now.clone()],
                    first_parent: true,
                    ..crate::vcs::Range::default()
                })?
                .iter()
                .any(|c| c.id == *image))
        })?);
    }
    Ok(jumps)
}

/// The re-pin of `member` from `was` to `now` where `replays` maps `was` to
/// `now`, or to a commit `on_chain` finds on `now`'s first-parent chain.
fn jump(
    member: &RepoPath,
    replays: &[MemberReplay],
    was: &CommitId,
    now: &CommitId,
    on_chain: impl FnOnce(&CommitId) -> anyhow::Result<bool>,
) -> anyhow::Result<Option<crate::repin::Repin>> {
    if was == now {
        return Ok(None);
    }
    let Some(image) = replays.iter().find_map(|replay| replay.image_of(was)) else {
        return Ok(None);
    };
    if image != *now && !on_chain(&image)? {
        return Ok(None);
    }
    Ok(Some(crate::repin::Repin {
        member: member.clone(),
        from: Some(was.clone()),
        to: now.clone(),
        verb: REBASE_VERB.to_owned(),
    }))
}

/// A pin a dropped commit's re-map moved, by the project commit that pinned
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Remapped {
    pub(crate) member: RepoPath,
    pub(crate) was: CommitId,
    pub(crate) now: CommitId,
}

fn image_in(
    member: &RepoPath,
    commit: &CommitId,
    replays: &BTreeMap<RepoPath, Vec<MemberReplay>>,
) -> Option<Image> {
    replays
        .get(member)
        .into_iter()
        .flatten()
        .find_map(|replay| replay.image(commit))
}

fn map_pin(
    member: &RepoPath,
    pin: &CommitId,
    replays: &BTreeMap<RepoPath, Vec<MemberReplay>>,
) -> CommitId {
    match image_in(member, pin, replays) {
        None => pin.clone(),
        Some(Image::Replayed(now) | Image::Dropped(now)) => now,
    }
}

/// Each pin the re-map of a project replay moved off a commit a member
/// replay dropped, read from what each replayed project commit became:
/// `images`, the replay's record once the re-map composed into it. A pin
/// counts once the commit it became pins the dropped commit's image; where
/// the re-map dropped the commit as changing nothing, once the commit
/// changed that pin from its parent's.
pub(crate) fn remapped(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    images: &[(CommitId, Option<CommitId>)],
    replays: &BTreeMap<RepoPath, Vec<MemberReplay>>,
) -> Vec<Remapped> {
    let pin = |lock: &LockFile, member: &RepoPath| {
        lock.get_entry(member).map(|entry| entry.version.clone())
    };
    let mut remapped: Vec<Remapped> = Vec::new();
    for (original, now) in images {
        let Some(was_lock) = lock_readable_at(vcs, views, dir, original) else {
            continue;
        };
        let now_lock = now
            .as_ref()
            .and_then(|now| lock_readable_at(vcs, views, dir, now));
        let parent_lock = match now {
            Some(_) => None,
            None => vcs
                .open_store(dir)
                .ok()
                .and_then(|store| store.history().commit(original).ok().flatten())
                .and_then(|info| info.parents.first().cloned())
                .and_then(|parent| lock_readable_at(vcs, views, dir, &parent)),
        };
        let members: Vec<RepoPath> = match now
            .as_ref()
            .and_then(|now| manifest_at(vcs, views, dir, now))
        {
            Some(manifest) => manifest.iter_entries().map(|(p, _)| p.clone()).collect(),
            None => was_lock.iter_entries().map(|(p, _)| p.clone()).collect(),
        };
        for member in members {
            let Some(was) = pin(&was_lock, &member) else {
                continue;
            };
            let Some(Image::Dropped(image)) = image_in(&member, &was, replays) else {
                continue;
            };
            let moved = match (&now_lock, &parent_lock) {
                (Some(now_lock), _) => pin(now_lock, &member) == Some(image.clone()),
                (None, Some(parent_lock)) => pin(parent_lock, &member) != Some(was.clone()),
                (None, None) => now.is_none(),
            };
            if !moved {
                continue;
            }
            let entry = Remapped {
                member,
                was,
                now: image,
            };
            if !remapped.contains(&entry) {
                remapped.push(entry);
            }
        }
    }
    remapped
}

fn text_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
    path: &str,
) -> Option<String> {
    views
        .store_handle(vcs, dir)
        .ok()?
        .history()
        .text(commit, path)
        .ok()?
}

fn lock_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
) -> anyhow::Result<Option<LockFile>> {
    crate::lock::lock_held(
        text_at(vcs, views, dir, commit, LockFile::FILE_NAME).as_deref(),
        dir,
        crate::lock::LockSite::Commit(commit),
    )
}

fn lock_readable_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
) -> Option<LockFile> {
    lock_at(vcs, views, dir, commit).ok().flatten()
}

fn manifest_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
) -> Option<Manifest> {
    Manifest::reads_at_commit(&text_at(vcs, views, dir, commit, Manifest::FILE_NAME)?)
}

/// The lock a replayed commit carries: each pin the original commit changed
/// from its parent's, mapped through the member rebases; every other pin as
/// the commit before it in the replay holds it.
fn replayed_lock(
    members: &[RepoPath],
    before: Option<&LockFile>,
    original: Option<&LockFile>,
    original_parent: Option<&LockFile>,
    replays: &BTreeMap<RepoPath, Vec<MemberReplay>>,
) -> LockFile {
    let mut repositories = BTreeMap::new();
    for member in members {
        let ours = original.and_then(|lock| lock.get_entry(member));
        let parents = original_parent.and_then(|lock| lock.get_entry(member));
        let changed = ours.is_some_and(|o| parents.is_none_or(|p| p.version != o.version));
        let held = before.and_then(|lock| lock.get_entry(member));
        let entry: Option<LockEntry> = match (changed, held, ours) {
            (true, _, Some(ours)) | (false, None, Some(ours)) => Some(LockEntry {
                version: map_pin(member, &ours.version, replays),
                ..ours.clone()
            }),
            (_, Some(held), _) => Some(held.clone()),
            _ => None,
        };
        if let Some(entry) = entry {
            repositories.insert(member.clone(), entry);
        }
    }
    LockFile { repositories }
}

/// Whether `commit` changes nothing but its lock, once its `rwv.toml` is
/// `manifest` where that is given.
fn changes_nothing_but_the_lock(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
    manifest: Option<&str>,
) -> anyhow::Result<bool> {
    let Some(parent) = views
        .store_handle(vcs, dir)?
        .history()
        .commit(commit)?
        .map(|c| c.parents)
        .unwrap_or_default()
        .into_iter()
        .next()
    else {
        return Ok(false);
    };
    if let Some(manifest) = manifest {
        let at_parent = text_at(vcs, views, dir, &parent, Manifest::FILE_NAME);
        if at_parent.as_deref() != Some(manifest) {
            return Ok(false);
        }
    }
    Ok(views
        .store_handle(vcs, dir)?
        .history()
        .changed_paths(&parent, commit)?
        .iter()
        .all(|path| {
            path == LockFile::FILE_NAME || (manifest.is_some() && path == Manifest::FILE_NAME)
        }))
}

/// A rewritten tip, with what each commit the replay wrote became, `None` for
/// one dropped.
pub(crate) type Rewritten = (CommitId, Vec<(CommitId, Option<CommitId>)>);

/// A project branch's re-map: where any commit changed, the rewritten tip with what each commit the
/// replay wrote became, `None` for one dropped, and the replayed tip where
/// the `rwv.toml`
/// given for it left it changing nothing, so it was dropped.
#[derive(Debug, Default)]
pub(crate) struct ProjectRemap {
    pub(crate) rewritten: Option<Rewritten>,
    pub(crate) emptied: Option<CommitId>,
}

/// Rewrite each commit the project rebase `replayed` wrote onto `onto` so its
/// lock pins what the member rebases made of the commits it pinned, and the
/// last one, where `tip_manifest` is given, so its `rwv.toml` is that.
/// Commits already pinning so are kept as they are; one left changing
/// nothing, as the rebase drops a commit it leaves empty, is dropped. A
/// written commit no replayed commit became, such as a relock written after
/// the replay, keeps the pins it changed, so a re-map of a branch already
/// re-mapped keeps it.
pub(crate) fn remap_project(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    replayed: &Replayed,
    onto: &CommitId,
    replays: &BTreeMap<RepoPath, Vec<MemberReplay>>,
    tip_manifest: Option<&str>,
) -> anyhow::Result<ProjectRemap> {
    let mut became: Vec<(CommitId, CommitId)> = Vec::new();
    let mut parent = onto.clone();
    let mut before = lock_at(vcs, views, dir, onto)?;
    let mut rewritten = false;
    let mut emptied = None;
    for written in &replayed.written {
        let carried = tip_manifest.filter(|_| replayed.written.last() == Some(written));
        let manifest = match carried {
            Some(text) => Manifest::reads_at_commit(text),
            None => manifest_at(vcs, views, dir, written),
        };
        let members: Vec<RepoPath> = match manifest {
            Some(manifest) => manifest.iter_entries().map(|(p, _)| p.clone()).collect(),
            None => lock_at(vcs, views, dir, written)?
                .map(|lock| lock.iter_entries().map(|(p, _)| p.clone()).collect())
                .unwrap_or_default(),
        };
        let original = replayed.original(written).or(Some(written));
        let original_lock = original
            .map(|o| lock_at(vcs, views, dir, o))
            .transpose()?
            .flatten();
        let original_parent_lock = match original {
            Some(o) => views
                .store_handle(vcs, dir)?
                .history()
                .commit(o)?
                .map(|c| c.parents)
                .unwrap_or_default()
                .first()
                .map(|p| lock_at(vcs, views, dir, p))
                .transpose()?
                .flatten(),
            None => None,
        };
        let lock = replayed_lock(
            &members,
            before.as_ref(),
            original_lock.as_ref(),
            original_parent_lock.as_ref(),
            replays,
        );
        let rendered = crate::lock::render(&lock)?;
        let current = text_at(vcs, views, dir, written, LockFile::FILE_NAME);
        let pins_as_before = before
            .as_ref()
            .map(crate::lock::render)
            .transpose()?
            .is_some_and(|text| text == rendered);
        if pins_as_before && changes_nothing_but_the_lock(vcs, views, dir, written, carried)? {
            if carried.is_some() {
                emptied = Some(written.clone());
            }
            rewritten = true;
            continue;
        }
        let keep = carried.is_none() && !rewritten && current.as_deref() == Some(rendered.as_str());
        parent = if keep {
            written.clone()
        } else {
            rewritten = true;
            crate::repin::copy_with_lock(
                vcs,
                views,
                dir,
                written,
                &parent,
                rendered.into_bytes(),
                carried.map(|text| text.as_bytes().to_vec()),
                &mut |member, pin| map_pin(member, pin, replays),
            )?
        };
        became.push((written.clone(), parent.clone()));
        before = Some(lock);
    }
    Ok(ProjectRemap {
        rewritten: rewritten.then(|| {
            let rewrites = replayed
                .written
                .iter()
                .map(|written| {
                    let now = became
                        .iter()
                        .find(|(was, _)| was == written)
                        .map(|(_, now)| now.clone());
                    (written.clone(), now)
                })
                .collect();
            (parent, rewrites)
        }),
        emptied,
    })
}

/// What re-mapping the project branch did: each pin a dropped commit's
/// re-map moved, and, where the replayed tip was dropped as changing nothing
/// once its `rwv.toml` was the one given, the line that says so.
#[derive(Debug, Default)]
pub(crate) struct RemappedProject {
    pub(crate) emptied: Option<String>,
}

/// Re-map the project branch checked out in `project_dir` through the
/// rebases journaled in `rebases`, where the project branch is among them,
/// writing `tip_manifest`, where given, as the `rwv.toml` of its copy of the
/// replayed tip; `None` where it was not rebased.
pub(crate) fn remap_rebased_project(
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    root: &Path,
    rebases: &[Keyed<Rebasing>],
    workspace: &Path,
    tip_manifest: Option<&str>,
) -> anyhow::Result<Option<RemappedProject>> {
    let Some(Keyed {
        intent: project,
        key,
    }) = rebases.iter().find(|r| r.intent.repo == RepoKey::Project)
    else {
        return Ok(None);
    };
    let seen = views.checkout(project_vcs, project_dir)?;
    let crate::vcs::On::Branch { tip: Some(tip), .. } = &seen.on else {
        return Err(crate::untokened!(
            EnvironmentPassthrough,
            "{}: left its branch '{}' after its rebase",
            project_dir.display(),
            project.branch
        ));
    };
    let tip = tip.clone();
    if let Some(done) = crate::take_in::integrated(project_vcs, views, project_dir, key)?
        .filter(|done| done.tip != tip && done.rewrites.superseded.contains(&tip))
    {
        views.bring_to(
            project_vcs,
            project_dir,
            crate::vcs::BringTo::Rewritten {
                to: done.tip,
                key: key.clone(),
            },
            Some(key),
        )?;
        crate::test_pause::point("remap-moved");
        return Ok(Some(RemappedProject::default()));
    }
    if let Some(done) = crate::take_in::integrated(project_vcs, views, project_dir, key)? {
        let built_on = done.tip != tip
            && views
                .store_handle(project_vcs, project_dir)?
                .history()
                .is_ancestor(&done.tip, &tip)?;
        if built_on {
            return Ok(Some(RemappedProject::default()));
        }
    }
    let described = crate::take_in::integrated(project_vcs, views, project_dir, key)?
        .is_some_and(|done| done.rewrites.complete && done.tip == tip);
    if !described && (HeldBy { workspace }).takes_as_finished(&RepoKey::Project, &tip)? {
        return Ok(Some(RemappedProject::default()));
    }
    let replayed = recorded(
        project_vcs,
        views,
        project_dir,
        &project_dir.display().to_string(),
        key,
        &tip,
        HeldBy { workspace },
        Some(Rebased {
            repo: &RepoKey::Project,
            onto: &project.onto,
        }),
    )?;
    let manifest = match tip_manifest {
        Some(text) => Manifest::in_checkout(text, project_dir)?,
        None => Manifest::from_path(&project_dir.join(Manifest::FILE_NAME))?,
    };
    let replays = member_replays(views, root, &manifest, rebases, &[], workspace)?;
    let remap = remap_project(
        project_vcs,
        views,
        project_dir,
        &replayed,
        &project.onto,
        &replays,
        tip_manifest,
    )?;
    if let Some((rewritten, became)) = &remap.rewritten {
        views.store_write(project_vcs, project_dir, |store, _| {
            Ok(((), store.compose_rewrites(key, became, rewritten)?))
        })?;
        crate::test_pause::point("remap-recorded");
        views.bring_to(
            project_vcs,
            project_dir,
            crate::vcs::BringTo::Rewritten {
                to: rewritten.clone(),
                key: key.clone(),
            },
            Some(key),
        )?;
        crate::test_pause::point("remap-moved");
    }
    Ok(Some(RemappedProject {
        emptied: remap.emptied.map(|tip| {
            format!(
                "the replayed tip {} is dropped: with the resolved rwv.toml it changes nothing",
                tip.short()
            )
        }),
    }))
}

/// Each pin the re-map of the project replay among `rebases` moved off a
/// commit a member replay of them dropped, read back from the project
/// replay's record; empty where the project was not replayed or its record is
/// gone.
pub(crate) fn remapped_by_project_replay(
    project_vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    root: &Path,
    manifest: &Manifest,
    rebases: &[Keyed<Rebasing>],
    workspace: &Path,
) -> anyhow::Result<Vec<Remapped>> {
    let Some(Keyed { key, .. }) = rebases.iter().find(|r| r.intent.repo == RepoKey::Project) else {
        return Ok(Vec::new());
    };
    let Some(done) = crate::take_in::integrated(project_vcs, views, project_dir, key)? else {
        return Ok(Vec::new());
    };
    let replays = member_replays(views, root, manifest, rebases, &[], workspace)?;
    Ok(remapped(
        project_vcs,
        views,
        project_dir,
        &done.rewrites.map,
        &replays,
    ))
}

/// The subject of `moved.was`, the commit its member's rebase among
/// `rebases` dropped, unless the commit that rebase replayed onto was looked
/// in and carries an equivalent change: `None` only then.
pub(crate) fn left_out(
    views: &crate::views::Views,
    root: &Path,
    manifest: &Manifest,
    rebases: &[Keyed<Rebasing>],
    moved: &Remapped,
) -> Option<String> {
    let repo = RepoKey::Member(moved.member.clone());
    let looked = || -> Option<(bool, String)> {
        let vcs = vcs_for(manifest.get_entry(&moved.member)?.vcs_type);
        let rebase = &rebases.iter().rev().find(|r| r.intent.repo == repo)?.intent;
        let store = views
            .store_handle(vcs.as_ref(), &root.join(moved.member.as_path()))
            .ok()?;
        let history = store.history();
        let found = history
            .patch_equivalents(
                std::slice::from_ref(&moved.was),
                &crate::vcs::Range::beyond(&rebase.onto, &rebase.from),
            )
            .ok()?;
        let subject = history
            .commit(&moved.was)
            .ok()
            .flatten()
            .map(|info| info.summary)
            .unwrap_or_default();
        Some((!found.matched.is_empty(), subject))
    };
    match looked() {
        Some((true, _)) => None,
        Some((false, subject)) => Some(subject),
        None => Some(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(n: u8) -> CommitId {
        CommitId::parse(&format!("{n:040x}")).unwrap()
    }

    fn replay() -> MemberReplay {
        MemberReplay {
            replayed: Replayed {
                images: vec![
                    (commit(1), Some(commit(11))),
                    (commit(2), None),
                    (commit(3), Some(commit(13))),
                ],
                written: vec![commit(11), commit(13)],
            },
            onto: commit(9),
        }
    }

    #[test]
    fn a_pin_on_a_dropped_commit_takes_the_image_of_the_replayed_commit_before_it() {
        assert_eq!(
            replay().image(&commit(1)),
            Some(Image::Replayed(commit(11)))
        );
        assert_eq!(replay().image(&commit(2)), Some(Image::Dropped(commit(11))));
        assert_eq!(replay().image(&commit(4)), None);
    }

    #[test]
    fn a_rebase_jump_is_recorded_only_to_the_image_or_a_commit_built_on_it() {
        let member = RepoPath::new("m").unwrap();
        let replays = [replay()];
        let jump_to = |now: u8, on_chain: bool| {
            jump(&member, &replays, &commit(1), &commit(now), |_| {
                Ok(on_chain)
            })
            .unwrap()
            .map(|repin| repin.to)
        };
        assert_eq!(jump_to(11, false), Some(commit(11)));
        assert_eq!(jump_to(12, true), Some(commit(12)));
        assert_eq!(jump_to(12, false), None);
        assert_eq!(
            jump(&member, &replays, &commit(4), &commit(11), |_| Ok(true)).unwrap(),
            None
        );
    }

    #[test]
    fn a_dropped_first_commit_maps_to_the_commit_replayed_onto() {
        let mut first_dropped = replay();
        first_dropped.replayed.images[0].1 = None;
        assert_eq!(
            first_dropped.image(&commit(1)),
            Some(Image::Dropped(commit(9)))
        );
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = crate::test_env::command("git")
            .args(["-c", "user.name=T", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn lock_pinning(version: &str) -> String {
        format!(
            r#"{{"repositories":{{"github/o/lib":{{"type":"git","url":"https://example.invalid/o/lib.git","version":"{version}"}}}}}}"#
        )
    }

    fn commit_lock(dir: &Path, version: &str) -> CommitId {
        let lock = LockFile::from_json_str(&lock_pinning(version)).unwrap();
        std::fs::write(
            dir.join(LockFile::FILE_NAME),
            crate::lock::render(&lock).unwrap(),
        )
        .unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-qm", "lock"]);
        crate::views::Views::new()
            .head(&*crate::git::git_vcs(), dir)
            .unwrap()
            .id()
            .clone()
    }

    #[test]
    fn a_written_commit_no_replayed_commit_became_keeps_the_pins_it_changed() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q", "-b", "main"]);
        let onto = commit_lock(dir, &"a".repeat(40));
        let relock = commit_lock(dir, &"b".repeat(40));
        let replayed = Replayed {
            images: Vec::new(),
            written: vec![relock],
        };

        let remap = remap_project(
            crate::git::git_vcs().as_ref(),
            &crate::views::Views::new(),
            dir,
            &replayed,
            &onto,
            &BTreeMap::new(),
            None,
        )
        .unwrap();

        assert!(remap.rewritten.is_none());
    }
}
