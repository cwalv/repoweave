//! `rwv member split-branch`: give a member of a declared branch a branch of
//! its own for the commits only that configuration holds, which its checkout
//! carries on a branch other configurations declare.

use crate::alignment::{Aligner, Mode};
use crate::manifest::{LockFile, Manifest, RepoEntry, RepoPath, Role};
use crate::pins::{LivePin, Standing};
use crate::refusal::RefusalKind;
use crate::selector::RepoFilter;
use crate::vcs::{vcs_for, CommitId, RawRefName, Relation, ResolvedRevisionId, Vcs};
use crate::workspace::WorkspaceContext;
use std::path::{Path, PathBuf};

pub(crate) const VERB: &str = "member split-branch";

/// A member whose checkout carries, on `shared`, commits only the checked-out
/// branch holds, and how splitting moves its refs.
pub(crate) struct Splittable {
    pub(crate) member: RepoPath,
    pub(crate) dir: PathBuf,
    /// The branch the entry names, which other live weave branches declare.
    pub(crate) shared: RawRefName,
    /// The branch the member is given: the checked-out weave branch's name.
    pub(crate) own: RawRefName,
    pub(crate) head: CommitId,
    /// Where `shared` goes back to: the newest commit something else holds.
    pub(crate) back_to: CommitId,
    /// `own`'s tip, where the branch exists already behind `head`.
    pub(crate) own_tip: Option<CommitId>,
    pub(crate) carried: usize,
}

/// How [`judge`] found a member.
pub(crate) enum Splitting {
    /// The member carries no commits only this branch holds on a shared one.
    Nothing,
    Splittable(Splittable),
    /// It does, and splitting would have to guess: why.
    Withheld(String),
}

/// The checked-out declared branch, and the other one that `entry` has `member`
/// on where other live weave branches declare that too.
fn shares<'a>(
    aligner: &'a Aligner,
    member: &RepoPath,
    entry: &RepoEntry,
) -> Option<(&'a str, RawRefName)> {
    let own = aligner.checked_out()?;
    let shared = entry.branch.local_counterpart().as_str().to_owned();
    let may_split = aligner.mode == Mode::Declared
        && matches!(entry.role, Role::Owned | Role::Fork)
        && shared != own;
    if !may_split {
        return None;
    }
    let declarers = aligner.accounting.declarations().declarers(member, &shared);
    let is_elsewhere = declarers.iter().any(|declarer| {
        declarer.project != aligner.project || declarer.branch.name().as_str() != own
    });
    is_elsewhere.then(|| (own, RawRefName::new(shared)))
}

/// Whether `member`, checked out at `dir` at `head`, carries on a branch
/// other live weave branches declare unpushed commits beyond `pin` that no
/// live lock holds, while `aligner`'s workspace has a declared branch checked
/// out.
#[allow(clippy::too_many_arguments)]
pub(crate) fn judge(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    aligner: &Aligner,
    member: &RepoPath,
    entry: &RepoEntry,
    dir: &Path,
    pin: &ResolvedRevisionId,
    live: &[LivePin],
) -> anyhow::Result<Splitting> {
    let Some((own, shared)) = shares(aligner, member, entry) else {
        return Ok(Splitting::Nothing);
    };
    if views.on(vcs, dir)?.attached() != Some(&shared) {
        return Ok(Splitting::Nothing);
    }
    let head = views.head(vcs, dir)?;
    let standing = crate::pins::standing(vcs, views, dir, &head, pin, live)?;
    let own = RawRefName::new(own.to_owned());
    let store = views.store(vcs, dir)?;
    let history = views.store_handle(vcs, dir)?;
    let history = history.history();
    let reaches = |from: &CommitId, to: &CommitId| history.is_ancestor(to, from).unwrap_or(false);
    let beyond = match standing {
        Standing::Unpinned(beyond) => beyond,
        Standing::Ahead(_) => {
            let locked: Vec<&CommitId> = live
                .iter()
                .map(|p| &p.commit)
                .chain([pin.id()])
                .filter(|commit| reaches(head.id(), commit))
                .collect();
            let unlocked_published = store.copies_of(&shared).into_iter().find(|copy| {
                reaches(head.id(), copy.tip.id())
                    && !locked.iter().any(|commit| reaches(commit, copy.tip.id()))
            });
            return Ok(match unlocked_published {
                Some(copy) => Splitting::Withheld(format!(
                    "'{shared}' on {} already holds commits no lock pins, so moving '{shared}' \
                     back would rewrite what is published",
                    copy.remote
                )),
                None => Splitting::Nothing,
            });
        }
        _ => return Ok(Splitting::Nothing),
    };

    let mut held: Vec<CommitId> = live.iter().map(|p| p.commit.clone()).collect();
    held.push(pin.id().clone());
    held.extend(store.upstream_tip(&shared).cloned());
    held.retain(|commit| reaches(head.id(), commit));
    let Some(back_to) = held
        .iter()
        .find(|candidate| held.iter().all(|other| reaches(candidate, other)))
        .cloned()
    else {
        return Ok(Splitting::Withheld(format!(
            "the commits other branches hold on '{shared}' do not line up behind its tip, so no \
             one commit is where '{shared}' goes back to"
        )));
    };
    let carried = match history.relation(head.id(), &back_to)? {
        Relation::Ahead(count) => count as usize,
        _ => 0,
    };
    if carried != beyond.unpinned.len() {
        return Ok(Splitting::Withheld(format!(
            "'{shared}' holds commits something else holds after the first one only this branch \
             holds, so moving it back would take them off it"
        )));
    }
    let own_tip = store.tip(&own).cloned();
    if let Some(tip) = &own_tip {
        if !reaches(head.id(), tip) {
            return Ok(Splitting::Withheld(format!(
                "a branch '{own}' exists, holding commits the checkout does not"
            )));
        }
        if !store.holders(&own).is_empty() {
            return Ok(Splitting::Withheld(format!(
                "a branch '{own}' exists, checked out elsewhere"
            )));
        }
    }
    if let Some(copy) = store
        .copies_of(&own)
        .into_iter()
        .find(|copy| !reaches(head.id(), copy.tip.id()))
    {
        return Ok(Splitting::Withheld(format!(
            "'{own}' on {} holds commits the checkout does not",
            copy.remote
        )));
    }
    let here = crate::path_spelling::resolve(dir).unwrap_or_else(|_| dir.to_path_buf());
    if store.holders(&shared).iter().any(|holder| {
        crate::path_spelling::resolve(holder).unwrap_or_else(|_| holder.clone()) != here
    }) {
        return Ok(Splitting::Withheld(format!(
            "'{shared}' is also checked out elsewhere, so it cannot move back"
        )));
    }
    Ok(Splitting::Splittable(Splittable {
        member: member.clone(),
        dir: dir.to_path_buf(),
        shared,
        own,
        head: head.id().clone(),
        back_to,
        own_tip,
        carried,
    }))
}

/// How [`judge`] found each member `selects` admits in the workspace of
/// `aligner`, with its VCS, by the pins of `lock`. A member with no pin to judge
/// against is left out.
fn survey(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    aligner: &Aligner,
    (manifest, lock): (&Manifest, Option<&LockFile>),
    selects: &dyn Fn(&RepoPath, Role) -> bool,
) -> anyhow::Result<Vec<(RepoPath, crate::manifest::VcsType, Splitting)>> {
    let entries = manifest.iter_entries();
    let selected = entries.filter(|(member, entry)| selects(member, entry.role));
    let (sharing, alone): (Vec<_>, Vec<_>) =
        selected.partition(|(member, entry)| shares(aligner, member, entry).is_some());
    let alone = alone.into_iter();
    let mut found: Vec<_> = alone
        .map(|(member, entry)| (member.clone(), entry.vcs_type, Splitting::Nothing))
        .collect();
    if sharing.is_empty() {
        return Ok(found);
    }
    let (_, workweave_dir) = crate::lock::scope(ctx)?;
    let live = crate::pins::live_pins_sharing(
        views,
        ctx.primary_path(),
        ctx.active_path(),
        &aligner.project,
    )?;
    for (member, entry) in sharing {
        let (primary, workweave) = (ctx.primary_path(), workweave_dir.as_deref());
        let checkout = crate::workspace::member_checkout_dir(member, primary, workweave);
        let dir = checkout.path();
        let vcs = vcs_for(entry.vcs_type);
        let crate::alignment::Pin::At(pin) =
            crate::alignment::pin_of(vcs.as_ref(), views, dir, lock, member)?
        else {
            continue;
        };
        let held = live.get(member).map(Vec::as_slice).unwrap_or_default();
        let splitting = judge(vcs.as_ref(), views, aligner, member, entry, dir, &pin, held)?;
        found.push((member.clone(), entry.vcs_type, splitting));
    }
    Ok(found)
}

/// The line that splits `members`, as `rwv lock` and `rwv status` print it.
pub(crate) fn command<'a>(members: impl IntoIterator<Item = &'a RepoPath>) -> String {
    let mut line = format!("rwv {VERB}");
    for member in members {
        line.push(' ');
        line.push_str(member.as_str());
    }
    line
}

/// What `rwv lock` says of each member it records whose commits `rwv member
/// split-branch` would keep on the checked-out branch instead, or of why nobody
/// can say. `lock` is the one before.
pub(crate) fn told(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    aligner: &Aligner,
    of: (&Manifest, Option<&LockFile>),
    acting: &RepoFilter,
    committing: bool,
) -> Vec<String> {
    let selects = |member: &RepoPath, role| acting.matches(member, role);
    let found = match survey(views, ctx, aligner, of, &selects) {
        Ok(found) => found,
        Err(why) => {
            return vec![format!(
                "rwv lock: whether a branch that others declare too holds commits of this one \
                 alone can't be said: {why:#}"
            )]
        }
    };
    let mut told = Vec::new();
    for (_, _, splitting) in &found {
        let Splitting::Splittable(one) = splitting else {
            continue;
        };
        let commits = if one.carried == 1 {
            "1 commit".to_owned()
        } else {
            format!("{} commits", one.carried)
        };
        told.push(match committing {
            true => format!(
                "rwv lock: {}: {commits} only {} holds are recorded on '{}', which other weave \
                 branches declare too",
                one.member, one.own, one.shared
            ),
            false => format!(
                "rwv lock: {}: {commits} only {} holds sit on '{}', which other weave branches \
                 declare too; `{}` keeps them on a branch '{}' of the member's own",
                one.member,
                one.own,
                one.shared,
                command([&one.member]),
                one.own
            ),
        });
    }
    told
}

/// Execute `rwv member split-branch <repo>...`: judge every named member,
/// refuse before anything changes unless each one can be split, then split
/// each.
pub fn run(
    ctx: &WorkspaceContext,
    repos: &[String],
    opts: crate::activate::ActivateOptions,
) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let loaded = crate::member_branch::Loaded::open(views, ctx)?;
    let named: Vec<RepoPath> = repos
        .iter()
        .map(|repo| RepoPath::new(repo.as_str()))
        .collect::<Result<_, _>>()?;
    for member in &named {
        if loaded.manifest.get_entry(member).is_none() {
            crate::refuse!(
                RefusalKind::RepoNotInManifest,
                "rwv {VERB}: path '{member}' not found in manifest"
            );
        }
    }
    let project_vcs = crate::vcs::project_vcs();
    let committed = committed_lock(project_vcs.as_ref(), views, &loaded.project_dir);
    let lock = committed.as_ref().or(loaded.old.as_ref());
    let of = (&loaded.manifest, lock);
    let selects = |member: &RepoPath, _| named.contains(member);
    let found = survey(views, ctx, &loaded.aligner, of, &selects)?;
    let own = loaded
        .aligner
        .checked_out()
        .map_or_else(|| "this branch".to_owned(), |own| format!("'{own}'"));
    let mut refused = Vec::new();
    let mut splittable = Vec::new();
    for member in &named {
        let shared = loaded
            .manifest
            .get_entry(member)
            .map(|entry| entry.branch.local_counterpart().as_str().to_owned())
            .unwrap_or_default();
        match found.iter().position(|(m, _, _)| m == member) {
            Some(at) => match &found[at].2 {
                Splitting::Splittable(_) => splittable.push(at),
                Splitting::Withheld(why) => refused.push(format!(
                    "{member}: {why}; `rwv member set-branch {member} <branch> --new --at <rev>` \
                     gives it a branch of its own and leaves '{shared}' as it is"
                )),
                Splitting::Nothing => refused.push(format!(
                    "{member}: carries no commits only {own} holds on a branch another live \
                     weave branch declares; `rwv lock --commit` records its commits where they are"
                )),
            },
            None => refused.push(format!("{member}: has no pin to split from")),
        }
    }
    if !refused.is_empty() {
        crate::refuse!(
            RefusalKind::BranchNotSplittable,
            "rwv {VERB}: {}",
            refused.join("; ")
        );
    }
    for at in splittable {
        let (_, vcs_type, Splitting::Splittable(one)) = &found[at] else {
            continue;
        };
        let vcs = vcs_for(*vcs_type);
        split(vcs.as_ref(), views, ctx, one, opts)?;
    }
    Ok(())
}

fn split(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    one: &Splittable,
    opts: crate::activate::ActivateOptions,
) -> anyhow::Result<()> {
    let Splittable {
        member,
        dir,
        shared,
        own,
        head,
        back_to,
        own_tip,
        carried,
    } = one;
    views.store_write(vcs, dir, |store, _| {
        Ok((
            (),
            store.move_branch(crate::vcs::BranchMove::Tip {
                branch: own.clone(),
                expect: own_tip
                    .clone()
                    .map_or(crate::vcs::Expect::Absent, crate::vcs::Expect::Tip),
                to: head.clone(),
                warrant: if own_tip.is_some() {
                    crate::vcs::MoveWarrant::FastForward
                } else {
                    crate::vcs::MoveWarrant::Birth
                },
            })?,
        ))
    })?;
    crate::member_branch::set_branch_as(
        VERB,
        crate::member_branch::SetBranch {
            repo: member.as_str(),
            branch: own.as_str(),
            new: false,
            at: None,
            url: None,
        },
        ctx,
        opts,
    )?;
    let kept = views.store_write(vcs, dir, |store, _| {
        store.keep(
            &crate::vcs::BackupSource::Branch(shared.clone()),
            head,
            None,
        )
    })?;
    views.store_write(vcs, dir, |store, _| {
        Ok((
            (),
            store.move_branch(crate::vcs::BranchMove::Tip {
                branch: shared.clone(),
                expect: crate::vcs::Expect::Tip(head.clone()),
                to: back_to.clone(),
                warrant: crate::vcs::MoveWarrant::Kept(kept.clone()),
            })?,
        ))
    })?;
    let view = views.store(vcs, dir)?;
    let _ = crate::backup::drop_proved(vcs, views, dir, kept.backup(), |witness| {
        crate::vcs::DestroyProof::redundant_backup(
            vcs,
            dir,
            &view,
            witness,
            crate::vcs::RemoteTracking::Counted,
        )
    });
    eprintln!(
        "rwv {VERB}: {member}: {} now on {own}; {shared} back at {}",
        if *carried == 1 {
            "1 commit".to_owned()
        } else {
            format!("{carried} commits")
        },
        back_to.short()
    );
    Ok(())
}

/// The lock HEAD of the project repo holds.
fn committed_lock(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
) -> Option<LockFile> {
    let head = views.head(vcs, project_dir).ok()?;
    let text = views
        .store_handle(vcs, project_dir)
        .ok()?
        .history()
        .text(head.id(), LockFile::FILE_NAME)
        .ok()??;
    LockFile::from_json_str(&text).ok()
}
