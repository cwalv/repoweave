//! `rwv member add` and `rwv member remove` — manage repos in a project manifest.

use crate::activate::{activate_intent_for, ActivateOptions, ActivationFailure, RestorePoint};
use crate::brought::Brought;
use crate::integration_runner::missing_active_members;
use crate::manifest::{
    BelowError, LockEntry, LockFile, Manifest, ProjectName, RepoEntry, RepoPath, RepoUrl, Role,
    SubmoduleRecursion, UnspellableLocation, VcsType,
};
use crate::member_files::Coming;
use crate::member_removal::Taken;
use crate::naming::WorkweaveId;
use crate::path_spelling::{shell_word, CanonicalPath};
use crate::plan::linked::{self as plan, NewCheckout};
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft};
use crate::refusal::{refusal, RefusalKind};
use crate::registry::{
    builtin_registries, recorded_remotes, resolve_to_clone_info, without_secret, CloneUrl,
    CreationParamError, ParamKind, ParamMap, RecordedRemote, RegistryName, Upstream,
};
use crate::setter::{has_its_role, Carries, Declared, Edit, Listed, Relocks};
use crate::vcs::{
    vcs_for, CloneCheckout, CommitId, EphemeralRefName, On, RemoteHandle, TrackingRef, UrlRemote,
    Vcs, WriteBit,
};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, Leaving, RefAt, StoreAt};
use crate::workspace::{project_dir, Checkout, WorkspaceContext};
use anyhow::Context;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Resolve the project directory for an action verb.
///
/// The manifest (`rwv.toml`) is per-workspace state, so it lives under
/// [`WorkspaceContext::active_path`] — the workweave directory when CWD
/// is inside one, the primary weave when CWD is in the weave itself.
/// This mirrors the resolution `rwv lock` uses for `rwv.lock` (see
/// `src/lock.rs`): lock and manifest are siblings in the project repo,
/// so they follow the same per-workspace ownership rule. The
/// `lock-as-derived` joint at
/// `docs/explanation/joints/lock-as-derived.md` is the conceptual
/// reference.
///
/// The clone destination, in contrast, stays at [`WorkspaceContext::primary_path`]
/// — clones are global infrastructure shared across workweaves via
/// `git worktree` (canonical store at primary, linked workspaces in
/// workweaves; see `docs/explanation/joints/clone-topology.md`).
/// Callers compose `find_project` (workspace-owned state) with
/// `primary_path()` (global clones) explicitly.
///
/// The name travels with the directory because a [`ProjectName`] may carry a
/// separator (`chatly/web-app`); recovering it from the directory's last
/// component would silently collapse that to `web-app` and load a different
/// project's manifest.
pub(crate) fn find_project(ctx: &WorkspaceContext) -> anyhow::Result<(ProjectName, PathBuf)> {
    let name = ctx.require_active_project_on_disk()?.clone();
    let dir = project_dir(ctx.active_path(), &name);
    Ok((name, dir))
}

/// Write `edited` as `project`'s manifest and regenerate the integrations from
/// it, as one change; `None` regenerates from the manifest as it stands.
///
/// `rwv member add`/`rwv member remove` are **intent verbs**: they mutate `rwv.toml`, then
/// regenerate the integrations' managed/generated files so the new content can
/// be committed alongside the manifest change.
/// In a workweave we still regenerate (the workweave is a view onto the
/// project repo — symlinks write through to it) but skip install hooks; in
/// primary we run the full intent-mode activation.
///
/// A regeneration that fails before the install hooks puts `rwv.toml` and
/// every file it had rewritten back as they were, so the verb either lands
/// whole or not at all. The hooks are past that point: what `npm install` or
/// `cargo generate-lockfile` did to the disk has no inverse, so a failure there
/// leaves the change standing and says so.
///
/// Regeneration is withheld when an active repo the manifest declares is not
/// on disk: the managed files are authored from the repos the run can see, so
/// over a partial member set they would be rewritten without the rest. The
/// manifest change still lands, and `rwv doctor --fix` regenerates once the
/// member set is whole.
///
/// Returns the tools' files that [`crate::activate::Activated::made`] names.
pub(crate) fn settle_manifest(
    ctx: &WorkspaceContext,
    project: &ProjectName,
    edited: Option<&Manifest>,
    opts: ActivateOptions,
) -> anyhow::Result<BTreeSet<String>> {
    settle_manifest_and_lock(ctx, project, edited, None, opts)
}

fn turns_one_off(was: &Manifest, will_be: &Manifest) -> bool {
    use crate::integration::is_enabled_in;
    let builtin = crate::integrations::builtin_integrations();
    let mut all = builtin.iter().map(|integration| integration.as_ref());
    all.any(|integration| is_enabled_in(was, integration) && !is_enabled_in(will_be, integration))
}

/// [`settle_manifest`] for a change that also moves pins: `lock` is written
/// with the manifest, inside the same restore point, before anything is
/// regenerated, since a generation records the lock it was derived from.
pub(crate) fn settle_manifest_and_lock(
    ctx: &WorkspaceContext,
    project: &ProjectName,
    edited: Option<&Manifest>,
    lock: Option<(&crate::views::Views, &LockFile)>,
    opts: ActivateOptions,
) -> anyhow::Result<BTreeSet<String>> {
    let root = ctx.active_path();
    let manifest_path = project_dir(root, project).join(Manifest::FILE_NAME);
    let on_disk = Manifest::from_path(&manifest_path)
        .with_context(|| format!("failed to load manifest at {}", manifest_path.display()))?;
    let manifest = edited.unwrap_or(&on_disk);
    let committed = match edited {
        Some(_) => None,
        None => {
            let (vcs, views) = (crate::vcs::project_vcs(), crate::views::Views::new());
            let dir = project_dir(root, project);
            let committed = crate::manifest_commit::committed_manifest(vcs.as_ref(), &views, &dir);
            committed.ok().flatten()
        }
    };
    let was = committed.as_ref().unwrap_or(&on_disk);
    let restore_point = RestorePoint::take(root, project, &[was, &on_disk, manifest])?;
    if let Some(edited) = edited {
        Manifest::edit_file(&manifest_path, |m| *m = edited.clone())?;
    }
    if let Some((views, lock)) = lock {
        crate::lock::write_lock_in(views, lock, &project_dir(root, project))?;
    }

    let stripped = match turns_one_off(was, manifest) {
        true => crate::activate::strip_disabled(root, project),
        false => Ok(Vec::new()),
    };
    let mut made: BTreeSet<String> = BTreeSet::new();
    let stripped = stripped.map(|stripped| made.extend(stripped));

    let missing = missing_active_members(root, manifest.iter_entries());
    if stripped.is_ok() && !missing.is_empty() {
        eprintln!(
            "[warning] core: each managed file is {}",
            crate::integration_runner::left_without(root, &missing)
        );
        crate::exit_status::something_stays();
        return Ok(made);
    }

    let settled = stripped
        .map_err(ActivationFailure::BeforeHooks)
        .and_then(|()| activate_intent_for(project, ctx, opts));
    match settled {
        Ok(activated) => {
            // Report only: the manifest change has already landed.
            for issue in crate::activate::member_incompatibilities(root, project, manifest) {
                eprintln!("{}", issue.line());
            }
            made.extend(activated.made);
            Ok(made)
        }
        Err(ActivationFailure::BeforeHooks(e)) => {
            let unrestored = restore_point.restore();
            if unrestored.is_empty() {
                return Err(e.context(if edited.is_some() {
                    "rwv.toml is unchanged: the edit and every file its regeneration had \
                     rewritten were put back"
                } else {
                    "every file the regeneration had rewritten was put back"
                }));
            }
            let manifest_note = if unrestored
                .iter()
                .any(|held| held.is_file_at(&manifest_path))
            {
                "; rwv.toml still carries the change"
            } else {
                ""
            };
            Err(e.context(format!(
                "the regeneration failed, and these files could not be put back as they \
                 were: {}{manifest_note}",
                unrestored
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )))
        }
        Err(ActivationFailure::AtHooks(e)) if edited.is_some() => Err(e.context(
            "rwv.toml was updated and the integration files were regenerated from it; \
             only the install hooks did not complete",
        )),
        Err(ActivationFailure::AtHooks(e)) => Err(e),
    }
}

/// What a member `rwv member add` registers is given beyond where it comes
/// from.
#[derive(Debug, Clone, Copy)]
pub struct NewMemberSettings {
    pub role: Option<Role>,
    pub no_recurse_submodules: bool,
}

impl NewMemberSettings {
    fn role(self) -> Role {
        self.role.unwrap_or(Role::Owned)
    }

    fn recurse(self) -> SubmoduleRecursion {
        SubmoduleRecursion::from(!self.no_recurse_submodules)
    }

    fn typed(self) -> impl Iterator<Item = String> {
        let role = self
            .role
            .map(|role| ["--role".to_owned(), role.to_string()]);
        let skips = self.no_recurse_submodules;
        let skips = skips.then(|| "--no-recurse-submodules".to_owned());
        role.into_iter().flatten().chain(skips)
    }

    /// Refuse a flag that disagrees with the entry the manifest already holds:
    /// an add of a registered member changes nothing in its entry, so a flag
    /// that asks for a change would be ignored.
    fn refuse_if_disagrees(self, existing: &RepoEntry, repo_path: &RepoPath) -> anyhow::Result<()> {
        if let Some(role) = self.role.filter(|role| *role != existing.role) {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "rwv member add: '{repo_path}' is already a member with the role {}; --role {role} \
                 would change nothing here. `rwv member set-role {repo_path} {role}` changes it",
                existing.role
            );
        }
        if self.no_recurse_submodules && existing.recurse_submodules != SubmoduleRecursion::Skip {
            crate::refuse!(
                RefusalKind::InapplicableFlag,
                "rwv member add: '{repo_path}' is already a member that recurses into its \
                 submodules; --no-recurse-submodules would change nothing here. `rwv member \
                 set-recurse-submodules {repo_path} false` changes it"
            );
        }
        Ok(())
    }
}

/// How current a clone's copies of its remote's branches are known to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RemoteBranchCopies {
    /// Made by the clone this invocation just ran.
    JustCloned,
    /// Whatever the clone last fetched, which may be nothing at all.
    AsLastFetched,
}

/// How the operator gives `remote` a default branch from `clone`. Where the
/// clone's copies show branches, the remote names none of them as its
/// default, and the repair names the ones it has. Where they show none,
/// `copies` decides what that means: on a fresh clone the remote has no
/// branch yet and the repair is a first publish; on a clone of unknown age
/// the remote may simply not have been taken in, so the repair leads with
/// that and names both.
fn default_branch_repair(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    clone: &Path,
    remote: &RemoteHandle,
    copies: RemoteBranchCopies,
) -> anyhow::Result<String> {
    use crate::vcs::Action;
    let name = remote.name();
    let said = |action: Action, branch: &str| {
        format!(
            "`{}`",
            crate::vcs::spelled_in(vcs, action, clone)
                .replace("<remote>", name)
                .replace("<branch>", branch)
        )
    };
    let store = views.store(vcs, clone)?;
    let branches: Vec<String> = store
        .remotes
        .iter()
        .filter(|facts| facts.handle.name() == name)
        .flat_map(|facts| facts.copies.keys())
        .map(|branch| format!("`{branch}`"))
        .collect();
    let record = |branch: &str| {
        said(
            Action::RecordRemoteDefault {
                remote: "<remote>",
                branch: "<branch>",
            },
            branch,
        )
    };
    if !branches.is_empty() {
        return Ok(format!(
            "{name} names no default branch, and has {}; switch to the one to track there \
             ({}) and record it as {name}'s default ({})",
            branches.join(", "),
            said(Action::SwitchTo("<branch>"), "<branch>"),
            record("<branch>"),
        ));
    }
    let branch = match &views.checkout(vcs, clone)?.on {
        crate::vcs::On::Branch { name, .. } => name.to_string(),
        crate::vcs::On::Detached { .. } => "<branch>".to_owned(),
    };
    let first_publish = format!(
        "commit there, publish the branch ({}) and record it as {name}'s default ({})",
        said(
            Action::PublishBranch {
                remote: "<remote>",
                branch: "<branch>"
            },
            &branch
        ),
        record(&branch),
    );
    Ok(match copies {
        RemoteBranchCopies::JustCloned => {
            format!("{name} has no branch there, so it names no default branch; {first_publish}")
        }
        RemoteBranchCopies::AsLastFetched => format!(
            "{name} names no default branch and none of its branches has been taken in there; \
             take them in ({}), then, if {name} has a branch, record the one it names as its \
             default ({}), and if it has none, {first_publish}",
            said(Action::TakeInFrom("<remote>"), &branch),
            said(Action::LearnRemoteDefault("<remote>"), &branch),
        ),
    })
}

const ADD: &str = "member add";

/// A repository that is to be a member, or one that is and lacks something.
struct Adding<'a> {
    ctx: &'a WorkspaceContext,
    opts: ActivateOptions,
    project: ProjectName,
    vcs: Box<dyn Vcs>,
    member: RepoPath,
    settings: NewMemberSettings,
    /// What was typed after the verb, with no secret part of an address in it.
    typed: Vec<String>,
    /// Where the one clone of it belongs that all of the weave shares.
    place: PathBuf,
    /// The entry that `rwv.toml` has for it already.
    listed: Option<RepoEntry>,
}

/// The entry of a member that has none yet, and what is said once it has.
struct New {
    entry: RepoEntry,
    says: String,
}

/// What a member's checkout and its pin come to, to be told once all is written.
#[derive(Default)]
struct Told {
    /// Its files are not read-only, as they should be.
    is_stopped: bool,
    has_no_commit: bool,
    has_no_pin: bool,
}

/// What the plan has of the member beside its entry.
#[derive(Default)]
struct Comes {
    clone: Option<PathBuf>,
    checkout: Option<NewCheckout>,
    /// The checkout that stands already is to be as the role asks.
    settles: bool,
}

impl<'a> Adding<'a> {
    fn of(
        ctx: &'a WorkspaceContext,
        opts: ActivateOptions,
        member: RepoPath,
        settings: NewMemberSettings,
        typed: impl IntoIterator<Item = String>,
    ) -> anyhow::Result<Self> {
        let (project, dir) = find_project(ctx)?;
        crate::lock::read_old_lock(&dir)?;
        let file = dir.join(Manifest::FILE_NAME);
        let manifest = Manifest::from_path(&file)
            .with_context(|| format!("failed to load manifest at {}", file.display()))?;
        let listed = manifest.get_entry(&member).cloned();
        if let Some(entry) = &listed {
            settings.refuse_if_disagrees(entry, &member)?;
        }
        Ok(Self {
            ctx,
            opts,
            project,
            vcs: vcs_for(VcsType::Git),
            place: ctx.primary_path().join(member.as_path()),
            typed: typed.into_iter().chain(settings.typed()).collect(),
            member,
            settings,
            listed,
        })
    }

    fn entry(&self, url: RepoUrl, branch: TrackingRef) -> RepoEntry {
        RepoEntry {
            vcs_type: VcsType::Git,
            url,
            branch,
            role: self.settings.role(),
            recurse_submodules: self.settings.recurse(),
            history: None,
        }
    }

    fn again(&self) -> String {
        let words = self.typed.iter().map(|word| shell_word(word));
        words.fold(format!("rwv {ADD}"), |line, word| line + " " + &word)
    }

    fn typed(&self) -> Vec<&str> {
        self.typed.iter().map(String::as_str).collect()
    }

    /// Write what `drafts` has in a plan of its own.
    fn first(&self, drafts: &dyn Fn(&mut Draft<Commit>)) -> anyhow::Result<()> {
        crate::setter::first(self.ctx, (ADD, &self.typed()), drafts)
    }

    fn is_in_workweave(&self) -> bool {
        matches!(self.ctx.checkout, Checkout::Workweave { .. })
    }

    /// Have `fills` bring the clone into a folder of its own, once nothing about the
    /// project refuses the change that is to come.
    fn brings(&self, fills: impl FnOnce(&Path) -> anyhow::Result<()>) -> anyhow::Result<Brought> {
        self.first(&|_| {})?;
        let brought = Brought::beside(&self.place)
            .with_context(|| format!("failed to make a folder beside {}", self.place.display()))?;
        fills(brought.at())?;
        Ok(brought)
    }

    /// Have the clone that was brought be as the role asks in its place.
    fn settles(&self, brought: &Brought, role: Role) -> anyhow::Result<()> {
        if self.is_in_workweave() {
            return Ok(());
        }
        let held = crate::settle::role_held_beside(&self.place, role, Some(&self.project));
        crate::settle::settle(self.vcs.as_ref(), brought.at(), held).map(drop)
    }

    fn is_listed_now(&self) -> bool {
        let dir = project_dir(self.ctx.active_path(), &self.project);
        Manifest::from_path(&dir.join(Manifest::FILE_NAME))
            .is_ok_and(|manifest| manifest.contains_repo(&self.member))
    }

    /// Where the clone stands now, `None` where there is none.
    fn stands(&self, brought: Option<&Brought>) -> Option<PathBuf> {
        match brought {
            Some(brought) => Some(brought.at().to_path_buf()),
            None => self.place.exists().then(|| self.place.clone()),
        }
    }

    /// Have the project list the member with its first pin, and the clone and the
    /// checkout that it lacks come with that. `seen` is what is known of the clone,
    /// which only the first look goes by, for what it finds moved since is refused.
    fn adds(
        &self,
        brought: Option<&Brought>,
        new: Option<&New>,
        seen: &Views,
    ) -> anyhow::Result<()> {
        let stays = self.keeps_checkout_away(brought, new)?;
        let told = RefCell::default();
        let has_looked = Cell::new(self.is_in_workweave() && brought.is_none());
        let edit = |each: &[Listed<'_, '_>]| {
            let now = Views::new();
            let seen = match has_looked.replace(brought.is_none()) {
                true => &now,
                false => seen,
            };
            let clone = (brought, seen);
            let (edit, says) = self.edit(&each[0], clone, new, stays.is_some())?;
            told.replace(says);
            Ok(vec![edit])
        };
        crate::setter::set_each_with_tools(&[self.ctx], (ADD, &self.typed()), self.opts, &edit)?;
        told.into_inner().tell(self);
        if let Some(why) = stays {
            eprintln!("rwv {ADD}: {} gets no checkout here: {why}", self.member);
            crate::exit_status::something_stays();
        }
        Ok(())
    }

    fn edit<'v>(
        &self,
        listed: &Listed<'_, '_>,
        (brought, views): (Option<&Brought>, &Views),
        new: Option<&New>,
        is_kept_away: bool,
    ) -> anyhow::Result<(Edit<'v>, Told)> {
        let (vcs, member) = (self.vcs.as_ref(), &self.member);
        let (entry, mut says) = match (listed.declared.file.get_entry(member), new) {
            (Some(entry), _) => {
                let says = format!("Repository already exists in manifest at '{member}'");
                (entry.clone(), says)
            }
            (None, Some(new)) => (new.entry.clone(), new.says.clone()),
            (None, None) => {
                return Err(crate::untokened!(
                    EnvironmentPassthrough,
                    "'{member}' was taken out of rwv.toml while rwv looked at it; run this again"
                ))
            }
        };
        let clone = self.stands(brought);
        let on = clone.as_ref().map(|clone| views.on(vcs, clone));
        let on = on.transpose()?;
        if let (None, Some(clone), Some(on)) = (brought, &clone, &on) {
            self.goes_by(listed.asking, clone, on)?;
        }
        let mut told = Told::default();
        let held = listed.lock()?;
        let held = held.and_then(|lock| lock.get_entry(member).cloned());
        let pin = match (held, &clone) {
            (Some(held), _) => Some(held),
            (None, None) => None,
            (None, Some(clone)) => {
                let pin = first_pin(vcs, views, clone, &entry)?;
                match &pin {
                    Some(pin) => says += &format!("\nPinned '{member}' at {}", pin.id().short()),
                    None => told.has_no_pin = true,
                }
                pin.map(|pin| LockEntry {
                    vcs_type: entry.vcs_type,
                    url: entry.url.clone(),
                    version: pin.id().clone(),
                })
            }
        };
        let head = on.as_ref().and_then(On::commit);
        let comes = match &clone {
            Some(clone) => {
                let role = entry.role;
                self.comes(views, (clone, head), brought, role, is_kept_away, &mut told)?
            }
            None => Comes::default(),
        };
        let root = self.ctx.active_path();
        let is_coming =
            comes.checkout.is_some() || comes.clone.is_some() && !self.is_in_workweave();
        let coming = clone.filter(|_| is_coming);
        let coming = coming.map(|stands| Coming::new(root, member, stands));
        let pinned = pin.as_ref().map(|pin| pin.version.short().to_owned());
        let pinned = pinned.unwrap_or_else(|| "no pin".to_owned());
        let edit = Edit {
            message: format!("{ADD} {member}\n\n  - {member}: {pinned}"),
            says,
            makes: {
                let member = member.clone();
                Box::new(move |manifest| {
                    if !manifest.contains_repo(&member) {
                        manifest.insert_repo(member.clone(), entry.clone());
                    }
                })
            },
            locks: pin.map(|pin| -> Relocks<'v> {
                let member = member.clone();
                Box::new(move |lock| {
                    if !lock.contains_repo(&member) {
                        lock.insert_entry(member.clone(), pin.clone());
                    }
                })
            }),
            carries: self.carries(comes),
            coming,
        };
        Ok((edit, told))
    }

    fn carries<'v>(&self, comes: Comes) -> Option<Carries<'v>> {
        let Comes {
            clone,
            checkout,
            settles,
        } = comes;
        if clone.is_none() && checkout.is_none() && !settles {
            return None;
        }
        let (place, project, member) = (
            CheckoutAt(self.place.clone()),
            self.project.clone(),
            self.member.clone(),
        );
        let root = self.ctx.active_path().to_path_buf();
        Some(Box::new(move |draft, manifest| {
            if let Some(waits) = &clone {
                draft.puts_clone(waits.clone(), place.clone());
            }
            if let Some(checkout) = &checkout {
                draft.makes_checkout(checkout.clone());
            }
            match manifest.get_entry(&member).filter(|_| settles) {
                Some(entry) => has_its_role(
                    draft,
                    &Views::new(),
                    (&root.join(member.as_path()), &project),
                    entry,
                ),
                None => Ok(()),
            }
        }))
    }

    /// What comes with the entry, for a clone that `stands` there now, at `head`.
    fn comes(
        &self,
        views: &Views,
        (stands, head): (&Path, Option<&CommitId>),
        brought: Option<&Brought>,
        role: Role,
        is_kept_away: bool,
        told: &mut Told,
    ) -> anyhow::Result<Comes> {
        let clone = brought.map(|brought| brought.at().to_path_buf());
        let slot = self.ctx.active_path().join(self.member.as_path());
        if !self.is_in_workweave() {
            return Ok(Comes {
                settles: clone.is_none() && self.can_settle(views, stands, role, told)?,
                clone,
                ..Comes::default()
            });
        }
        let mut comes = Comes {
            clone,
            ..Comes::default()
        };
        if is_kept_away {
            return Ok(comes);
        }
        if slot.exists() {
            comes.settles = self.can_settle(views, &slot, role, told)?;
        } else if let Some(head) = head {
            comes.checkout = Some(self.checkout(views, stands, head, role)?);
        } else {
            told.has_no_commit = true;
        }
        Ok(comes)
    }

    /// The checkout that the workweave lacks: of an owned or a fork member on the
    /// workweave's own branch, where it stands if there is one already.
    fn checkout(
        &self,
        views: &Views,
        stands: &Path,
        head: &CommitId,
        role: Role,
    ) -> anyhow::Result<NewCheckout> {
        let store = match stands == self.place {
            true => self.store_of(stands)?,
            false => None,
        };
        let store = store.unwrap_or_else(|| StoreAt(crate::git::store_path_in(&self.place)));
        let on = match (&self.ctx.checkout, role) {
            (
                Checkout::Workweave {
                    name, dir, project, ..
                },
                Role::Owned | Role::Fork,
            ) => {
                let id = WorkweaveId {
                    project: project.clone(),
                    name: name.require(dir.as_path(), project)?.clone(),
                };
                let branch = EphemeralRefName::mint(&id.flat());
                let vcs = self.vcs.as_ref();
                crate::workweave::refuse_names_below(vcs, views, stands, &branch)?;
                let branch = branch.to_raw();
                let stands = views.store(vcs, stands)?.resolved_tip(&branch).is_some();
                let at = BranchAt { store, branch };
                match stands {
                    true => plan::On::Standing(at),
                    false => plan::On::New(at, head.clone()),
                }
            }
            _ => plan::On::None(store, head.clone()),
        };
        Ok(NewCheckout {
            at: CheckoutAt(self.ctx.active_path().join(self.member.as_path())),
            on,
            bit: match role {
                Role::Reference => WriteBit::ReadOnly,
                _ => WriteBit::Writable,
            },
            submodules: self.recurses() == SubmoduleRecursion::Recurse,
        })
    }

    /// The store of the clone at `clone`, which may be a link to it.
    fn store_of(&self, clone: &Path) -> anyhow::Result<Option<StoreAt>> {
        let clone = CanonicalPath::of(clone).into_path_buf();
        Ok(crate::whose::removal::store_at(self.vcs.as_ref(), &clone)?)
    }

    /// Whether the files of the checkout at `at` can be as `role` asks. While an
    /// operation is stopped there they are left alone.
    fn can_settle(
        &self,
        views: &Views,
        at: &Path,
        role: Role,
        told: &mut Told,
    ) -> anyhow::Result<bool> {
        let is_at_rest = views.handle(self.vcs.as_ref(), at)?.at_rest()?.is_some();
        told.is_stopped = !is_at_rest && role == Role::Reference;
        Ok(is_at_rest)
    }

    fn recurses(&self) -> SubmoduleRecursion {
        let listed = self.listed.as_ref();
        listed.map_or(self.settings.recurse(), |entry| entry.recurse_submodules)
    }

    /// Why the workweave gets no checkout, `None` where it has one or gets it with the
    /// entry. Until it stands, the integrations read what will be in it in the clone.
    /// Where the clone has edits, or the workweave's branch is elsewhere, that would be
    /// something else, and so the checkout comes by itself before the rest.
    fn keeps_checkout_away(
        &self,
        brought: Option<&Brought>,
        new: Option<&New>,
    ) -> anyhow::Result<Option<String>> {
        let entry = self.listed.as_ref().or(new.map(|new| &new.entry));
        let (
            Checkout::Workweave {
                name, dir, project, ..
            },
            Some(entry),
        ) = (&self.ctx.checkout, entry)
        else {
            return Ok(None);
        };
        let slot = dir.as_path().join(self.member.as_path());
        let (vcs, views) = (self.vcs.as_ref(), &Views::new());
        if let Some(why) = crate::workweave::stand_in(vcs, views, &slot, &self.place) {
            return Ok(Some(why));
        }
        if brought.is_some() || slot.exists() || !self.place.exists() {
            return Ok(None);
        }
        let on = views.on(vcs, &self.place)?;
        let Some(head) = on.commit() else {
            return Ok(None);
        };
        let store = views.store(vcs, &self.place)?;
        if store.registration(&slot).is_some() {
            let back = crate::workweave::materialize_member(
                vcs,
                views,
                self.ctx.primary_path(),
                dir.as_path(),
                project,
                name.require(dir.as_path(), project)?,
                &self.member,
                entry.role,
                entry.recurse_submodules,
                head.as_str(),
                None,
            );
            return match back {
                Ok(back) => {
                    eprintln!("rwv {ADD}: {}: {}", slot.display(), back.summary());
                    Ok(None)
                }
                Err(e) if crate::gone_record::stays(&e) => Ok(Some(format!("{e:#}"))),
                Err(e) => Err(e),
            };
        }
        let new = self.checkout(views, &self.place, head, entry.role)?;
        let is_at_head = match &new.on {
            plan::On::Standing(at) => {
                let tip = store.resolved_tip(&at.branch);
                tip.is_some_and(|tip| tip.id() == head)
            }
            _ => true,
        };
        if !is_at_head || !views.checkout(vcs, &self.place)?.edits.is_empty() {
            self.first(&|draft| draft.makes_checkout(new.clone()))?;
        }
        Ok(None)
    }

    /// Have the plan made anew where the clone, which somebody may work in, is
    /// elsewhere by the time it's written.
    fn goes_by(&self, asking: &Snapshot<'_>, clone: &Path, on: &On) -> anyhow::Result<()> {
        let moved = || {
            crate::untokened!(
                EnvironmentPassthrough,
                "{} was moved while rwv looked at it; run this again",
                clone.display()
            )
        };
        let store = self.store_of(clone)?.ok_or_else(moved)?;
        let at = match on {
            On::Branch { name, .. } => RefAt::Branch(BranchAt {
                store,
                branch: name.clone(),
            }),
            On::Detached { .. } => RefAt::Head {
                store,
                checkout: CheckoutAt(clone.to_path_buf()),
            },
        };
        let tip = asking.tip(&at).map_err(crate::setter::unread)?;
        let is_there = match &tip {
            Some(Commit::There(tip)) => on.commit() == Some(tip),
            Some(Commit::New(_)) => false,
            None => on.commit().is_none(),
        };
        is_there.then_some(()).ok_or_else(moved)
    }

    /// `why` the member isn't added, once the clone it was brought is in its place all
    /// the same, for the next run to find.
    fn refused(
        &self,
        brought: Option<&Brought>,
        why: impl FnOnce() -> anyhow::Error,
    ) -> anyhow::Error {
        let Some(brought) = brought.filter(|brought| brought.waits()) else {
            return why();
        };
        let to = CheckoutAt(self.place.clone());
        let put = self.first(&|draft| draft.puts_clone(brought.at().to_path_buf(), to.clone()));
        let member = &self.member;
        let remove = crate::workspace::spelled_here(format!("rwv member remove {member} --delete"));
        let place = self.place.display();
        why().context(match put {
            Ok(()) => format!(
                "the add did not complete and rwv.toml is unchanged; it kept the clone it made at \
                 {place}: once the cause below is fixed, `{}` reuses it, or `{remove}` in the \
                 primary weave removes it",
                self.again()
            ),
            Err(e) => format!(
                "the add did not complete and rwv.toml is unchanged; its clone was not kept \
                 ({e:#})"
            ),
        })
    }

    /// The branch that a new entry tracks: the default of `remote` in the clone at
    /// `clone`.
    fn default_of(
        &self,
        views: &Views,
        clone: &Path,
        remote: &RemoteHandle,
        copies: RemoteBranchCopies,
    ) -> anyhow::Result<TrackingRef> {
        let (vcs, member) = (self.vcs.as_ref(), &self.member);
        let store = views.store(vcs, clone).with_context(|| {
            let clone = clone.display();
            format!("failed to determine default branch for {clone}")
        })?;
        let Some(default) = store.remote_default(remote) else {
            crate::refuse!(
                RefusalKind::NoRemoteDefaultBranch,
                "rwv {ADD}: '{member}' at {}: {}, then re-run `{}`",
                clone.display(),
                default_branch_repair(vcs, views, clone, remote, copies)?,
                self.again()
            );
        };
        declared_branch(
            TrackingRef::try_from(&default),
            vcs,
            member,
            &format!(
                "the default branch of the remote of the clone at {}",
                clone.display()
            ),
            || {
                format!(
                    "rwv {ADD}: '{member}' at {}: the remote's default branch cannot be its \
                     declared `branch`",
                    clone.display()
                )
            },
        )
    }
}

impl Told {
    fn tell(self, of: &Adding<'_>) {
        if self.is_stopped {
            let fix = crate::workspace::spelled_here("rwv doctor --fix".to_owned());
            eprintln!(
                "rwv {ADD}: {}: a git operation is stopped there, so its files stay writable; \
                 once it is over, `{fix}` makes them read-only",
                of.member
            );
            crate::exit_status::something_stays();
        }
        if self.has_no_commit {
            let (vcs, member) = (of.vcs.as_ref(), &of.member);
            eprintln!(
                "rwv {ADD}: canonical clone at {} has no commits yet; skipping the checkout's \
                 creation in workweave (after the first commit, `rwv member pin {member} \
                 {current}` then `rwv doctor --fix` here create it)",
                of.place.display(),
                current = crate::vcs::spelled(vcs, crate::vcs::Action::NameCurrentCommit),
            );
        }
        if self.has_no_pin {
            let mut report = crate::diagnosis::Report::default();
            report.add(
                crate::diagnosis::State::PinNone
                    .of(&of.member)
                    .member()
                    .checkout(&of.place)
                    .bind("<m>", of.member.as_str())
                    .judge(of.vcs.as_ref()),
            );
            eprint!("{}", report.render_completed(ADD));
        }
    }
}

/// Execute `rwv member add URL [--role=ROLE]`.
///
/// `ctx` is the already-resolved invocation context (with `--project`
/// baked in when passed). Handlers must not re-resolve.
pub fn run_add(
    url: &str,
    settings: NewMemberSettings,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
) -> anyhow::Result<()> {
    let shown = without_secret(url);
    let parsed_url: RepoUrl = url.parse()?;
    let repo_path = match crate::registry::placement_result(&parsed_url) {
        Ok(repo_path) => repo_path,
        Err(crate::registry::PlacementError::Invalid(e)) => return Err(e.into()),
        Err(crate::registry::PlacementError::NoMatch) if !parsed_url.is_url() => {
            return Err(crate::registry::unresolvable_source(
                Some("rwv member add"),
                url,
                Some(format!(
                    "To register the clone already at that path under the weave root: \
                     `rwv member add --adopt {url}`."
                )),
            ));
        }
        Err(crate::registry::PlacementError::NoMatch) => {
            let registries = builtin_registries();
            let names = registries
                .iter()
                .map(|r| r.name().as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(refusal(
                RefusalKind::NoMatchingRegistry,
                format!(
                    "unrecognized URL '{shown}' — could not derive a local path \
                     (supported registries: {names})"
                ),
            ));
        }
    };
    let clone_url = resolve_to_clone_info(&parsed_url)?.url;
    let adding = Adding::of(ctx, opts, repo_path, settings, [shown.to_string()])?;
    let (vcs, views, member) = (adding.vcs.as_ref(), &Views::new(), &adding.member);
    let from = match &adding.listed {
        Some(existing) => {
            let declared = resolve_to_clone_info(&existing.url)?.url;
            if !declared.names_same_remote(&clone_url) {
                let remove = format!(
                    "`{}`",
                    crate::workspace::spelled_here(format!("rwv member remove {member} --delete"))
                );
                let replace = match adding.is_in_workweave() && adding.place.exists() {
                    true => {
                        format!(
                            "{remove} here and then in the primary weave, which holds the clone"
                        )
                    }
                    false => remove,
                };
                crate::refuse!(
                    RefusalKind::OccupiedPlacement,
                    "'{member}' already maps to '{}' in the manifest; this add would map it to \
                     '{shown}' instead. Re-run with the manifest's URL to finish that entry. If \
                     replacing it is what's intended, first run {replace}.",
                    without_secret(&existing.url.to_string()),
                );
            }
            declared
        }
        None => clone_url.clone(),
    };
    refuse_non_clone_at_placements(vcs, views, ctx, member, &adding.again())?;
    let stands = adding.place.exists();
    if stands && adding.listed.is_none() {
        refuse_foreign_clone_at_placement(vcs, views, &clone_url, &adding.place, member)?;
        eprintln!(
            "Directory already exists at '{}', skipping clone",
            adding.place.display()
        );
    }
    let role = adding.listed.as_ref().map_or(settings.role(), |it| it.role);
    if !stands || adding.listed.is_none() {
        warn_if_shared_clone(
            ctx.primary_path(),
            &adding.project,
            member,
            &adding.place,
            role,
        );
    }
    let brought = match stands {
        true => None,
        false => Some(adding.brings(|at| {
            let cloned = vcs.clone_repo(&from, at, CloneCheckout::BroughtAside);
            cloned.map(drop).map_err(|e| {
                let context = format!(
                    "failed to clone '{}' into {}",
                    without_secret(from.as_str()),
                    adding.place.display()
                );
                from.unsaid_in(e.into()).context(context)
            })
        })?),
    };
    let brought = brought.as_ref();
    let clone = brought.map_or(adding.place.as_path(), Brought::at);
    let seen = brought.map_or(views, Brought::views);
    let entry = |views: &Views, clone: &Path| {
        let remote = present_url_remote(vcs, views, clone, &clone_url)?;
        let copies = RemoteBranchCopies::JustCloned;
        let branch = adding.default_of(views, clone, &remote, copies)?;
        Ok(New {
            entry: adding.entry(parsed_url.clone(), branch),
            says: format!("Added '{member}' to manifest"),
        })
    };
    let new = match &adding.listed {
        Some(_) => None,
        None => Some(entry(seen, clone).map_err(|why: anyhow::Error| {
            let there = || entry(&Views::new(), &adding.place).err();
            adding.refused(brought, || there().unwrap_or(why))
        })?),
    };
    crate::workweave::fetch_member_submodules(
        vcs,
        seen,
        clone,
        member,
        role,
        adding.recurses(),
        "rwv member add: ",
    );
    let settled = brought.map_or(Ok(()), |brought| adding.settles(brought, role));
    let added = settled.and_then(|()| adding.adds(brought, new.as_ref(), seen));
    added.map_err(|why| adding.refused(brought, || why))
}

/// `rwv member add --adopt <path>`: register the clone the absolute `path` names. Its
/// member path is its position inside whichever weave root contains it, and
/// the clone itself is always the canonical one under the primary root.
pub fn run_add_adopt(
    path: &Path,
    settings: NewMemberSettings,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
) -> anyhow::Result<()> {
    let (vcs, views) = (vcs_for(VcsType::Git), &Views::new());
    let vcs = vcs.as_ref();
    find_project(ctx)?;
    let (member, clone) = adopt_placement(vcs, views, ctx, path)?;
    if !views.handle(vcs, &clone).is_ok() {
        crate::refuse!(
            RefusalKind::NoCloneToAdopt,
            "rwv member add --adopt: no clone at '{}'. --adopt registers a clone already under \
             the weave root; to clone from a remote instead, drop --adopt and give its URL \
             (`file://` for a local one).",
            clone.display()
        );
    }
    let typed = ["--adopt".to_owned(), path.display().to_string()];
    let adding = Adding::of(ctx, opts, member, settings, typed)?;
    let role = settings.role();
    warn_if_shared_clone(
        ctx.primary_path(),
        &adding.project,
        &adding.member,
        &clone,
        role,
    );
    let new = match &adding.listed {
        Some(_) => None,
        None => {
            let (remote, url) = only_remote(vcs, views, path, &clone)?;
            let copies = RemoteBranchCopies::AsLastFetched;
            let branch = adding.default_of(views, &clone, &remote, copies)?;
            Some(New {
                entry: adding.entry(RepoUrl::from(&url), branch),
                says: format!(
                    "Added '{}' to manifest (url: {})",
                    adding.member,
                    without_secret(url.as_str())
                ),
            })
        }
    };
    adding.adds(None, new.as_ref(), views)
}

/// The one remote of the clone at `clone`, which was named by `adopted`, and the url
/// it records.
fn only_remote(
    vcs: &dyn Vcs,
    views: &Views,
    adopted: &Path,
    clone: &Path,
) -> anyhow::Result<(RemoteHandle, CloneUrl)> {
    let remotes = recorded_remotes(vcs, views, clone)
        .with_context(|| format!("could not determine the remotes of '{}'", clone.display()))?;
    let (remote, recorded) = match remotes.as_slice() {
        [] => crate::refuse!(
            RefusalKind::NoRemoteUrl,
            "'{}' has no remote to read a URL from",
            clone.display()
        ),
        [only] => only.clone(),
        several => crate::refuse!(
            RefusalKind::NoRemoteUrl,
            "'{dir}' has {count} remotes ({listed}), and `--adopt` records the url of a \
             clone's only remote, which is a choice among these. Remove the remotes that are \
             not the member's, or, for a clone at the placement of one of these urls, name \
             that url: `rwv member add <url>`",
            dir = clone.display(),
            count = several.len(),
            listed = several
                .iter()
                .map(|(remote, url)| format!("{remote} = {}", without_secret(&url.to_string())))
                .collect::<Vec<_>>()
                .join(", "),
        ),
    };
    match recorded {
        RecordedRemote::Url(url) => Ok((remote, url)),
        RecordedRemote::RelativePath(path) => crate::refuse!(
            RefusalKind::NoRemoteUrl,
            "'{dir}' records its {remote} remote as the relative path '{path}', which git \
             reads from each checkout's own directory, so it names no one URL to record; \
             give it an absolute URL (`git -C {dir_word} remote set-url {remote} <url>`) and \
             re-run `rwv member add --adopt {adopted_word}`",
            dir = clone.display(),
            dir_word = crate::workspace::quoted(clone),
            adopted_word = crate::workspace::quoted(adopted),
        ),
    }
}

/// The first pin of a member just added: the commit its clone's HEAD is at,
/// where HEAD sits on the declared branch or that branch's upstream reaches
/// it; none where HEAD is unborn or holds commits only the clone has.
pub(crate) fn first_pin(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    clone: &Path,
    entry: &RepoEntry,
) -> anyhow::Result<Option<crate::vcs::ResolvedRevisionId>> {
    let attached = match views.on(vcs, clone)? {
        On::Branch { tip: None, .. } => return Ok(None),
        On::Branch { name, .. } => Some(name),
        On::Detached { .. } => None,
    };
    let head = views.head(vcs, clone)?;
    let declared = crate::vcs::RawRefName::new(entry.branch.local_counterpart().as_str());
    let sits_on_declared = attached.is_some_and(|attached| attached == declared);
    let store = views.store_handle(vcs, clone)?;
    let reached_by_upstream = views
        .store(vcs, clone)?
        .copies_of(&declared)
        .iter()
        .any(|copy| {
            copy.tip == head
                || store
                    .history()
                    .is_ancestor(head.id(), copy.tip.id())
                    .unwrap_or(false)
        });
    Ok((sits_on_declared || reached_by_upstream).then_some(head))
}

/// Anything at a placement this add materializes into — the primary's, and
/// from a workweave the workweave's own — that is not a clone: a directory,
/// empty or not, or a file. It has no remote to compare, so the add can
/// neither register it nor place a checkout over it.
fn refuse_non_clone_at_placements(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    repo_path: &RepoPath,
    retry: &str,
) -> anyhow::Result<()> {
    refuse_link_into_another(ctx, repo_path, retry)?;
    let placements = [ctx.primary_path(), ctx.active_path()];
    for at in placements.map(|root| root.join(repo_path.as_path())) {
        refuse_non_clone_at(vcs, views, &at, repo_path, retry)?;
    }
    Ok(())
}

/// A link at the primary's place is followed, but not into another workspace,
/// whose member the clone there would be.
fn refuse_link_into_another(
    ctx: &WorkspaceContext,
    repo_path: &RepoPath,
    retry: &str,
) -> anyhow::Result<()> {
    let place = ctx.primary_path().join(repo_path.as_path());
    let Some(link) = crate::workspace::link_into_another(ctx.primary_path(), &place) else {
        return Ok(());
    };
    crate::refuse!(
        RefusalKind::ForeignCloneAtPlacement,
        "rwv member add: {link}. Nothing was changed. Take the link away, then run `{retry}`"
    )
}

fn refuse_non_clone_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    at: &Path,
    repo_path: &RepoPath,
    retry: &str,
) -> anyhow::Result<()> {
    if !at.exists() || views.handle(vcs, at).is_ok() {
        return Ok(());
    }
    let found = if at.is_dir() {
        "a directory that is not a clone"
    } else {
        "a file"
    };
    crate::refuse!(
        RefusalKind::NonCloneAtPlacement,
        "rwv member add: the placement '{}' ({}) holds {found}, which can be neither registered \
         nor have a checkout placed over it. Move it aside and re-run `{retry}`.",
        repo_path.as_str(),
        at.display(),
    )
}

/// A clone already at the placement stands in for the one this add would make
/// only when one of its remotes names the same repo. Any other clone is
/// registered through `--adopt`, under its own remote.
fn refuse_foreign_clone_at_placement(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    clone_url: &CloneUrl,
    dest: &Path,
    repo_path: &RepoPath,
) -> anyhow::Result<()> {
    let recorded = recorded_remotes(vcs, views, dest)
        .with_context(|| format!("could not determine the remotes of '{}'", dest.display()))?;
    if recorded.iter().any(
        |(_, remote)| matches!(remote, RecordedRemote::Url(r) if r.names_same_remote(clone_url)),
    ) {
        return Ok(());
    }
    let found = match recorded.as_slice() {
        [] => "a clone with no remote".to_owned(),
        [(_, only)] => format!("a clone of '{}'", without_secret(&only.to_string())),
        several => format!(
            "a clone of {}",
            several
                .iter()
                .map(|(_, r)| format!("'{}'", without_secret(&r.to_string())))
                .collect::<Vec<_>>()
                .join(" and ")
        ),
    };
    crate::refuse!(
        RefusalKind::ForeignCloneAtPlacement,
        "rwv member add: '{path}' already holds {found}, not '{wanted}'. To register that \
         clone under the URL it records: `rwv member add --adopt {path}`. To add '{wanted}', \
         move the existing clone aside first.",
        path = repo_path.as_str(),
        wanted = without_secret(clone_url.as_str()),
    )
}

/// The member path an `--adopt` argument names, and the canonical clone at
/// that member path under the primary root.
///
/// The weave roots in play are the primary and, from a workweave, that
/// workweave. The innermost one containing the location `path` resolves to
/// decides the member path, so a `..` after a symlink climbs from where the
/// symlink points, as it does for the OS. Named inside a workweave, a clone
/// already there that is not a worktree of the primary's clone refuses:
/// adopting would register the primary's copy while the operator pointed at
/// another. A link at the place itself is followed only where it leads out of
/// every root: the member is then the link's own place.
fn adopt_placement(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    path: &Path,
) -> anyhow::Result<(RepoPath, PathBuf)> {
    let named = CanonicalPath::of(path);
    let primary = ctx.primary_root();
    let workweave = match &ctx.checkout {
        Checkout::Workweave { dir, .. } => Some(dir),
        Checkout::Primary { .. } => None,
    };
    let place_of = |at: &Path| {
        [Some(primary), workweave]
            .into_iter()
            .flatten()
            .filter_map(|root| match RepoPath::below(root.as_path(), at) {
                Ok(repo_path) => Some((root, Ok(repo_path))),
                Err(BelowError::Unspellable(why)) => Some((root, Err(why))),
                Err(BelowError::NotBelow) => None,
            })
            .max_by_key(|(root, _)| root.as_path().components().count())
    };
    let of_the_link = || {
        let (parent, leaf) = (path.parent()?, path.file_name()?);
        let at = CanonicalPath::of(parent).into_path_buf().join(leaf);
        crate::vcs::is_a_link(&at).then(|| place_of(&at)).flatten()
    };
    let Some((root, spelled)) = place_of(named.as_path()).or_else(of_the_link) else {
        let roots = match workweave {
            Some(ww) => format!(
                "this workweave ('{}') or the primary weave ('{}')",
                ww.as_path().display(),
                primary.as_path().display()
            ),
            None => format!("the weave root '{}'", primary.as_path().display()),
        };
        crate::refuse!(
            RefusalKind::AdoptPathOutsideWeave,
            "rwv member add --adopt: '{}' is not under {roots}. A relative path is read from the \
             directory rwv runs in (or -C/-w), and a symlink in it is followed; name the clone \
             by a path inside the weave. To make the repository there a member's remote \
             instead, drop --adopt and give its URL: `rwv member add {}`.",
            named.as_path().display(),
            crate::path_spelling::mint_file_url(&named.as_path().to_string_lossy())
        );
    };
    let repo_path = match spelled {
        Ok(repo_path) => repo_path,
        Err(UnspellableLocation::Rejected(e)) => return Err(e.into()),
        Err(why @ (UnspellableLocation::Backslash(_) | UnspellableLocation::NotUnicode(_))) => {
            crate::refuse!(
                RefusalKind::UnspellableDirectoryName,
                "rwv member add --adopt: no member path can name '{}': {why}. Rename the directory, \
                 then adopt the clone by its new path; rwv does not choose the name.",
                named.as_path().display()
            )
        }
    };
    let canonical = primary.as_path().join(repo_path.as_path());
    let retry = format!("rwv member add --adopt {}", path.display());
    refuse_link_into_another(ctx, &repo_path, &retry)?;
    if let Some(ww) = workweave.filter(|ww| *ww == root) {
        let checkout = ww.as_path().join(repo_path.as_path());
        if views.handle(vcs, &checkout).is_ok() && !shares_store(vcs, views, &checkout, &canonical)
        {
            crate::refuse!(
                RefusalKind::ForeignCloneInWorkweave,
                "rwv member add --adopt: '{}' is a clone of its own, not a linked checkout of the primary's \
                 clone at '{}'. --adopt registers the clone under the primary weave root; move \
                 '{}' there, or name '{}' directly and move this clone out of the workweave, then \
                 run `rwv doctor --fix`, which puts a linked checkout of it in this one's place.",
                checkout.display(),
                canonical.display(),
                checkout.display(),
                canonical.display()
            );
        }
        refuse_non_clone_at(vcs, views, &checkout, &repo_path, &retry)?;
    }
    Ok((repo_path, canonical))
}

fn shares_store(vcs: &dyn Vcs, views: &crate::views::Views, a: &Path, b: &Path) -> bool {
    let store = |p: &Path| {
        views
            .store_handle(vcs, p)
            .ok()
            .map(|store| store.shared_dir().to_path_buf())
            .and_then(|s| CanonicalPath::existing(&s).ok())
    };
    matches!((store(a), store(b)), (Some(x), Some(y)) if x == y)
}

/// The branch `rwv member add` declares for `repo_path`, from `parsed`; one that
/// reads as a revision is refused as that repo's `name` state, `whose` saying
/// where the name came from, and any other unusable name under `context`.
fn declared_branch(
    parsed: Result<TrackingRef, crate::naming::RefNameError>,
    vcs: &dyn Vcs,
    repo_path: &RepoPath,
    whose: &str,
    context: impl FnOnce() -> String,
) -> anyhow::Result<TrackingRef> {
    use crate::naming::RefNameError as E;
    let (name, shape) = match parsed {
        Ok(declared) => return Ok(declared),
        Err(E::ShaShaped(name)) => (name, "a commit id"),
        Err(E::TagShaped(name)) => (name, "a release tag"),
        Err(other) => return Err(anyhow::Error::new(other).context(context())),
    };
    Err(crate::diagnosis::State::NameARevision
        .of(repo_path)
        .subject(&name)
        .listing([format!(
            "{whose} reads as {shape}, so there is no branch to track"
        )])
        .judge(vcs)
        .refused())
}

/// The remote of the clone at `dest` that has `url`.
fn present_url_remote(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dest: &Path,
    url: &CloneUrl,
) -> anyhow::Result<RemoteHandle> {
    match crate::url_remote::of(vcs, views, dest, url)? {
        UrlRemote::Present(remote) => Ok(remote),
        UrlRemote::Absent(_) | UrlRemote::NameTaken(_) => Err(refusal(
            RefusalKind::NoRemoteUrl,
            format!(
                "'{}' has no remote with the url '{}'",
                dest.display(),
                without_secret(url.as_str())
            ),
        )),
    }
}

/// Execute `rwv member remove PATH [--delete]`.
///
/// An entry already gone from the manifest is finished the same way, as long
/// as its checkout is still on disk in this workspace and is this project's:
/// the lock still names it, or no other project lists it.
///
/// `delete` removes the checkout in the workspace `ctx` resolves to: the
/// canonical clone at primary, this workweave's worktree in a workweave. What
/// becomes of it is judged before the manifest is written; where it stays, the
/// member is off the list all the same.
///
/// `ctx` is the already-resolved invocation context. Handlers must not
/// re-resolve.
pub fn run_remove(
    path: &str,
    delete: bool,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
) -> anyhow::Result<()> {
    if delete {
        crate::workweave::refuse_in_a_linked_workweave(ctx)?;
    }
    let repo_path = &RepoPath::new(path)?;
    let (project, project_dir) = find_project(ctx)?;
    let vcs_of = |declared: &Declared| {
        let committed = declared.committed.as_ref();
        let listed = [Some(&declared.file), committed].into_iter().flatten();
        match listed.flat_map(|it| it.get_entry(repo_path)).next() {
            Some(entry) => Ok(entry.vcs_type),
            None => leftover_checkout_vcs(ctx, &project, &project_dir, repo_path),
        }
    };
    let judged = match delete {
        true => {
            let views = &crate::views::Views::new();
            let project_vcs = crate::vcs::project_vcs();
            let manifest_path = project_dir.join(Manifest::FILE_NAME);
            let vcs = vcs_for(vcs_of(&Declared {
                file: Manifest::from_path(&manifest_path).with_context(|| {
                    format!("failed to load manifest at {}", manifest_path.display())
                })?,
                committed: crate::manifest_commit::committed_manifest(
                    project_vcs.as_ref(),
                    views,
                    &project_dir,
                )?,
            })?);
            let judged = crate::member_removal::judged(
                vcs.as_ref(),
                views,
                ctx,
                &project,
                repo_path,
                Leaving::MemberDeleted,
            )?;
            judged.map(|judged| (vcs, judged))
        }
        false => None,
    };

    let typed = [path, "--delete"];
    let typed = if delete { &typed[..] } else { &typed[..1] };
    let stands = crate::setter::set_with_tools(ctx, ("member remove", typed), opts, &|declared| {
        vcs_of(declared)?;
        Ok(Edit {
            makes: Box::new(|manifest| drop(manifest.remove_repo(repo_path))),
            locks: Some(Box::new(|lock| {
                lock.repositories.remove(repo_path);
            })),
            message: format!("member remove {repo_path}\n\n  - {repo_path}: removed"),
            says: match declared.file.contains_repo(repo_path) {
                true => format!("Removed '{repo_path}' from manifest"),
                false => {
                    format!("'{repo_path}' was already out of the manifest; regenerated without it")
                }
            },
            ..Edit::default()
        })
    })?;
    if !stands {
        return Ok(());
    }

    if !delete {
        let checkout = ctx.active_path().join(repo_path.as_path());
        if checkout.exists() {
            eprintln!(
                "The clone at '{}' stays on disk, where `rwv doctor --all` reports it as \
                 orphaned-clone; `{}` removes it",
                checkout.display(),
                crate::workspace::spelled_here(format!("rwv member remove {repo_path} --delete"))
            );
        }
    }

    if !delete {
        return Ok(());
    }
    let views = &crate::views::Views::new();
    let at = ctx.active_path().join(repo_path.as_path());
    if let Some(trash) = crate::trash::beside(&at) {
        crate::trash::empty(&trash)
            .with_context(|| format!("failed to empty {}", trash.display()))?;
    }
    let Some((vcs, judged)) = judged else {
        return Ok(());
    };
    let unlocks = judged.unlocks(vcs.as_ref(), ctx, repo_path);
    let is_there = at.symlink_metadata().is_ok();
    crate::test_pause::point("member-remove-written");
    let taken = match judged.holds.is_empty() {
        true => judged.take(vcs.as_ref(), views, ctx, repo_path, None)?,
        false => Taken::Stays(judged.holds.join("\n  ")),
    };
    let went = match taken {
        Taken::Went(went) => went,
        Taken::Stays(why) => {
            eprintln!("It stays at {}:\n  {why}", at.display());
            if let Some(line) = unlocks {
                eprintln!("`{line}` unlocks it");
            }
            return Err(crate::exit_status::CompletedWithRemainder.into());
        }
    };
    if is_there {
        eprintln!("Deleted '{}'", at.display());
    }
    went.iter().for_each(|line| eprintln!("{line}"));
    Ok(())
}

/// The backend of the checkout `repo_path` names in this workspace when neither
/// the manifest nor HEAD's lists it, refusing unless that checkout is this
/// project's to finish removing: the checkout, or the trash holding what a
/// cut-short removal moved out of it, is there and this project's lock still
/// names it or no other project lists it.
fn leftover_checkout_vcs(
    ctx: &WorkspaceContext,
    project: &ProjectName,
    project_dir: &Path,
    repo_path: &RepoPath,
) -> anyhow::Result<VcsType> {
    let not_in_manifest = || {
        refusal(
            RefusalKind::RepoNotInManifest,
            format!("path '{}' not found in manifest", repo_path.as_str()),
        )
    };
    let lock_path = LockFile::path_in(project_dir);
    let locked = if lock_path.exists() {
        LockFile::from_state(&lock_path)
            .with_context(|| format!("failed to load lock at {lock_path}"))?
            .get_entry(repo_path)
            .map(|entry| entry.vcs_type)
    } else {
        None
    };
    let vcs_type = match locked {
        Some(vcs_type) => vcs_type,
        None if find_other_projects_referencing(ctx.primary_path(), project, repo_path)
            .is_empty() =>
        {
            VcsType::Git
        }
        None => return Err(not_in_manifest()),
    };
    let checkout = ctx.active_path().join(repo_path.as_path());
    let vcs = vcs_for(vcs_type);
    let views = crate::views::Views::new();
    if !views.handle(vcs.as_ref(), &checkout).is_ok() && !crate::trash::holds_from(&checkout) {
        return Err(not_in_manifest());
    }
    Ok(vcs_type)
}

/// Parse an `rwv member add --new` creation address into the registry it names and
/// the `(owner, repo)` prefix a three-segment shorthand fills, if any.
///
/// A bare registry name is one segment; the shorthand is exactly three
/// (`registry/owner/repo`, ruled to fill only that prefix — whatever else the
/// registry declares arrives via `--param`). Anything else does not look like
/// either spelling.
fn parse_creation_address(
    address: &str,
) -> anyhow::Result<(RegistryName, Option<(String, String)>)> {
    let segments: Vec<&str> = address.split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [registry] => Ok((RegistryName::new(*registry), None)),
        [registry, owner, repo] => Ok((
            RegistryName::new(*registry),
            Some((owner.to_string(), repo.to_string())),
        )),
        _ => crate::refuse!(
            RefusalKind::MalformedRepoPath,
            "'{}' does not look like a valid creation address (expected a bare registry \
             name, or `registry/owner/repo`)",
            address
        ),
    }
}

/// The `missing-creation-param` refusal text: every name in `missing`, with
/// the `help` its own registry declares for it, and the one-flag repair for
/// each. Renders entirely from `registry.creation_params()` and `supplied`'s
/// own keys — nothing here is a literal per-registry sentence, which is what
/// keeps a registry that grows a parameter from needing an edit here too.
fn missing_creation_param_message(
    registry: &dyn crate::registry::Registry,
    missing: &[&'static str],
    supplied: &ParamMap,
) -> String {
    let need: Vec<String> = registry
        .creation_params()
        .iter()
        .filter(|p| missing.contains(&p.name))
        .map(|p| format!("{} ({})", p.name, p.help))
        .collect();
    let supplied_keys: Vec<&str> = supplied.keys().collect();
    let supplied_desc = if supplied_keys.is_empty() {
        "nothing".to_string()
    } else {
        supplied_keys.join(", ")
    };
    let flags: Vec<String> = missing
        .iter()
        .map(|n| format!("--param {n}=<value>"))
        .collect();
    format!(
        "'{}' needs {}; the address supplied {}. Re-run with {} added.",
        registry.name().as_str(),
        need.join(", "),
        supplied_desc,
        flags.join(" ")
    )
}

/// Insert `name=value` into `map`, refusing if `name` already has an entry —
/// the address's own shorthand, `--param`, and `--params-json` are three
/// spellings for the same map, and a name arriving through more than one of
/// them is a conflict rather than a precedence question.
fn insert_creation_param(map: &mut ParamMap, name: &str, value: String) -> anyhow::Result<()> {
    if map.insert(name, value).is_some() {
        crate::refuse!(
            RefusalKind::UnusableCreationParam,
            "creation parameter '{}' was supplied more than once — by the address \
             shorthand, `--param`, and `--params-json` each supply values into the same \
             map, and only one of them may name a given parameter",
            name
        );
    }
    Ok(())
}

/// Merge a creation address's own `(owner, repo)` prefix with `--param` and
/// `--params-json` into one [`ParamMap`].
fn build_creation_params(
    prefix: Option<(String, String)>,
    params: &[String],
    params_json: Option<&str>,
) -> anyhow::Result<ParamMap> {
    let mut map = ParamMap::new();

    if let Some((owner, repo)) = prefix {
        insert_creation_param(&mut map, "owner", owner)?;
        insert_creation_param(&mut map, "repo", repo)?;
    }

    for raw in params {
        let (name, value) = raw.split_once('=').ok_or_else(|| {
            refusal(
                RefusalKind::UnusableCreationParam,
                format!("'--param {raw}' is not NAME=VALUE"),
            )
        })?;
        insert_creation_param(&mut map, name, value.to_string())?;
    }

    if let Some(json) = params_json {
        let value: serde_json::Value = serde_json::from_str(json).map_err(|e| {
            refusal(
                RefusalKind::UnusableCreationParam,
                format!("--params-json is not valid JSON: {e:#}"),
            )
        })?;
        let obj = value.as_object().ok_or_else(|| {
            refusal(
                RefusalKind::UnusableCreationParam,
                "--params-json must be a JSON object of string values",
            )
        })?;
        for (name, v) in obj {
            let s = v.as_str().ok_or_else(|| {
                refusal(
                    RefusalKind::UnusableCreationParam,
                    format!(
                        "--params-json's '{name}' is not a string; creation parameters \
                         take string values only"
                    ),
                )
            })?;
            insert_creation_param(&mut map, name, s.to_string())?;
        }
    }

    Ok(map)
}

/// An `rwv member add --new` creation as argv states it: the registry its address
/// names, and the parameter map the address, `--param` and `--params-json`
/// assemble. Its path parameters stay argv text until
/// [`Self::locate_path_params`] reads them from the directory rwv runs in, so
/// the planner sees absolute strings.
pub struct CreationRequest {
    address: String,
    registry: Box<dyn crate::registry::Registry>,
    params: ParamMap,
}

impl CreationRequest {
    pub fn parse(
        address: &str,
        params: &[String],
        params_json: Option<&str>,
    ) -> anyhow::Result<Self> {
        let (registry_name, prefix) = parse_creation_address(address)?;
        let registry = builtin_registries()
            .into_iter()
            .find(|r| r.name() == &registry_name)
            .ok_or_else(|| {
                let names = crate::registry::builtin_registry_names();
                let known: Vec<&str> = names.iter().map(|n| n.as_str()).collect();
                refusal(
                    RefusalKind::UnknownRegistry,
                    format!(
                        "'{}' is not a registry rwv can create through. Known registries: {}. \
                         To add a repo a registry already hosts, use `rwv member add <url>` instead.",
                        registry_name.as_str(),
                        known.join(", ")
                    ),
                )
            })?;
        let params = build_creation_params(prefix, params, params_json)?;
        Ok(Self {
            address: address.to_owned(),
            registry,
            params,
        })
    }

    /// The request as a line has it that is typed again.
    fn typed(&self) -> Vec<String> {
        let mut typed = vec![self.address.clone(), "--new".to_owned()];
        let is_shorthand = self.address.contains('/');
        for name in self.params.keys() {
            if !(is_shorthand && ["owner", "repo"].contains(&name)) {
                let value = self.params.get(name).unwrap_or_default();
                typed.extend(["--param".to_owned(), format!("{name}={value}")]);
            }
        }
        typed
    }

    /// Replace each non-empty [`ParamKind::Path`] value with the location
    /// `locate` reads it as. An empty value names no path and is left for the
    /// planner to refuse.
    pub fn locate_path_params(&mut self, locate: impl Fn(&str) -> PathBuf) -> anyhow::Result<()> {
        for spec in self
            .registry
            .creation_params()
            .iter()
            .filter(|s| s.kind == ParamKind::Path)
        {
            let Some(raw) = self.params.get(spec.name) else {
                continue;
            };
            if raw.is_empty() {
                continue;
            }
            let located = locate(raw);
            let Some(spelled) = located.to_str().map(str::to_owned) else {
                crate::refuse!(
                    RefusalKind::UnusableCreationParam,
                    "creation parameter '{}' resolves to '{}', which is not valid UTF-8",
                    spec.name,
                    located.display()
                );
            };
            self.params.insert(spec.name, spelled);
        }
        Ok(())
    }
}

/// Execute `rwv member add <creation-address> --new [--param NAME=VALUE]...
/// [--params-json JSON] [--role ROLE]`, for a `request` whose path parameters
/// are already located.
///
/// The address names a registry — a bare name, or a three-segment shorthand
/// that fills `owner` and `repo` for any registry (fork 7) — which turns a
/// filled-in parameter map into a [`registry::CreationPlan`](crate::registry::CreationPlan):
/// the URL the new member will be known by, and what, if anything, rwv must
/// create upstream before cloning the member from it. `placement` derives
/// the member's path from that URL; nothing here asserts one.
///
/// `ctx` is the already-resolved invocation context. Handlers must not
/// re-resolve.
pub fn run_add_new(
    request: CreationRequest,
    settings: NewMemberSettings,
    ctx: &WorkspaceContext,
    opts: ActivateOptions,
) -> anyhow::Result<()> {
    find_project(ctx)?;
    let typed = request.typed();
    let CreationRequest {
        registry,
        params: param_map,
        ..
    } = request;
    let registry_name = registry.name().clone();

    let plan = match registry.plan_creation(&param_map) {
        Ok(plan) => plan,
        Err(CreationParamError::Missing(missing)) => {
            let message = missing_creation_param_message(registry.as_ref(), &missing, &param_map);
            crate::refuse!(RefusalKind::MissingCreationParam, "{}", message);
        }
        Err(CreationParamError::NotAbsolute(name)) => {
            crate::refuse!(
                RefusalKind::UnusableCreationParam,
                "creation parameter '{}' must name a path, absolute or relative to the \
                 directory rwv runs in; got '{}'",
                name,
                param_map.get(name).unwrap_or_default()
            );
        }
        Err(CreationParamError::Unrecognized(name)) => {
            let declared: Vec<&str> = registry.creation_params().iter().map(|p| p.name).collect();
            crate::refuse!(
                RefusalKind::UnusableCreationParam,
                "'{}' does not accept a parameter named '{}'; it declares: {}",
                registry_name.as_str(),
                name,
                declared.join(", ")
            );
        }
    };

    let url = RepoUrl::from(&plan.url);
    let repo_path =
        crate::registry::placement(&url).expect("a CreationPlan's minted URL is always placeable");
    let adding = Adding::of(ctx, opts, repo_path, settings, typed)?;
    let (vcs, views, member) = (adding.vcs.as_ref(), &Views::new(), &adding.member);
    if let Some(existing) = &adding.listed {
        if !resolve_to_clone_info(&existing.url)?
            .url
            .names_same_remote(&plan.url)
        {
            crate::refuse!(
                RefusalKind::OccupiedPlacement,
                "'{member}' already maps to '{}' in the manifest; this creation would map it to \
                 '{}' instead. Placement is a function of the identity, not of `--param root` \
                 — two roots cannot both live at the same path.",
                without_secret(&existing.url.to_string()),
                plan.url
            );
        }
        return adding.adds(None, None, views);
    }
    refuse_non_clone_at_placements(vcs, views, ctx, member, &adding.again())?;
    let place = &adding.place;
    let stands = place.exists();
    if stands && !recorded_remotes(vcs, views, place)?.is_empty() {
        refuse_foreign_clone_at_placement(vcs, views, &plan.url, place, member)?;
    }
    warn_if_shared_clone(
        ctx.primary_path(),
        &adding.project,
        member,
        place,
        settings.role(),
    );
    let mut created = Created::default();
    let mut brings = || -> anyhow::Result<Option<Brought>> {
        let upstream = match &plan.upstream {
            Upstream::InitBareAt(bare) => {
                refuse_root_of_upstream(ctx, bare)?;
                Some(bare)
            }
            Upstream::Named => None,
        };
        if stands {
            if let Some(bare) = upstream {
                created.upstream(vcs, bare)?;
            }
            let skipped = upstream.map_or("init", |_| "clone");
            let place = place.display();
            eprintln!("Directory already exists at '{place}', skipping {skipped}");
            return Ok(None);
        }
        let brought = adding.brings(|at| match upstream {
            Some(bare) => {
                created.upstream(vcs, bare)?;
                let cloned = vcs.clone_repo(&plan.url, at, CloneCheckout::BroughtAside);
                cloned.map(drop).with_context(|| {
                    format!("failed to clone '{}' into {}", plan.url, place.display())
                })
            }
            None => {
                vcs.init_repo(at)
                    .with_context(|| format!("failed to init repo for {}", place.display()))?;
                crate::url_remote::ensure(vcs, &Views::new(), place.display(), ADD, at, &plan.url)
                    .map(drop)
                    .with_context(|| format!("failed to add the remote for {}", place.display()))
            }
        })?;
        adding.settles(&brought, settings.role())?;
        Ok(Some(brought))
    };
    let brought = brings();
    let added = brought.and_then(|brought| {
        let (now, clone) = (Views::new(), place.as_path());
        let of = brought.as_ref().map(|it| (it.views(), it.at()));
        let (views, clone) = of.unwrap_or((&now, clone));
        let created_on = match views.on(vcs, clone)? {
            On::Branch { name, .. } => TrackingRef::parse(name),
            On::Detached { .. } => {
                let of = match &plan.upstream {
                    Upstream::InitBareAt(bare) if !stands => bare,
                    _ => place,
                };
                return Err(crate::untokened!(
                    Owed,
                    "rwv {ADD}: {} stands on no branch, and a new entry tracks the one it stands \
                     on; give it one (`{}`), then retry `{}`",
                    of.display(),
                    crate::vcs::spelled(vcs, crate::vcs::Action::PointDefaultBranch("<branch>"))
                        .replace("<checkout>", &crate::workspace::quoted(of)),
                    adding.again()
                ));
            }
        };
        let place = place.display();
        let branch = declared_branch(
            created_on,
            vcs,
            member,
            &format!("the branch the repo at {place} was created on"),
            || {
                format!(
                    "rwv {ADD}: '{member}' at {place}: the branch the repo was created on cannot \
                     be its declared `branch`"
                )
            },
        )?;
        let new = New {
            entry: adding.entry(url, branch),
            says: format!("Added new repo '{member}' to manifest"),
        };
        adding.adds(brought.as_ref(), Some(&new), views)
    });
    added.map_err(
        |why| match !stands && place.exists() || adding.is_listed_now() {
            true => why,
            false => created.taken_back(vcs, why),
        },
    )
}

fn refuse_root_of_upstream(ctx: &WorkspaceContext, bare: &Path) -> anyhow::Result<()> {
    let root = bare
        .parent()
        .and_then(|p| p.parent())
        .expect("InitBareAt is always root/owner/repo");
    if !root.is_dir() {
        crate::refuse!(
            RefusalKind::UnusableCreationParam,
            "the root '{}' does not exist; rwv creates '<root>/<owner>/<repo>' but \
             not '<root>' itself — create it first",
            root.display()
        );
    }
    let root_canon = CanonicalPath::existing(root)
        .with_context(|| format!("failed to resolve root {}", root.display()))?;
    if ctx.primary_root().contains(&root_canon) {
        crate::refuse!(
            RefusalKind::UnusableCreationParam,
            "the root '{}' is inside the weave at '{}'; the upstream it would \
             create would then be walked, deletable, and reportable as a member \
             of the very weave it backs — choose a root outside the weave",
            root.display(),
            ctx.primary_path().display()
        );
    }
    Ok(())
}

/// The upstream that a creation made outside the weave, with the folders made for
/// it, the outermost first.
#[derive(Default)]
struct Created {
    folders: Vec<PathBuf>,
    bare: Option<PathBuf>,
}

impl Created {
    fn upstream(&mut self, vcs: &dyn Vcs, bare: &Path) -> anyhow::Result<()> {
        if bare.is_dir() {
            return Ok(());
        }
        let above = bare.ancestors().skip(1).take_while(|at| !at.exists());
        self.folders = above.map(Path::to_path_buf).collect();
        self.folders.reverse();
        self.bare = Some(bare.to_path_buf());
        vcs.init_bare_repo(bare)
            .with_context(|| format!("failed to init bare upstream at {}", bare.display()))
    }

    /// `why` nothing was added, once what was made for it is gone again, but for an
    /// upstream that somebody pushed to meanwhile.
    fn taken_back(self, vcs: &dyn Vcs, why: anyhow::Error) -> anyhow::Error {
        let gone = self.bare.filter(|bare| bare.exists()).map(|bare| {
            let said = bare.display().to_string();
            let is_empty = Views::new().store(vcs, &bare);
            match is_empty.map(|store| store.branch_tips().is_empty()) {
                Ok(true) => match std::fs::remove_dir_all(&bare) {
                    Ok(()) => format!("it removed {said}, which it had created"),
                    Err(e) => format!("{said} was created by it and could not be removed ({e:#})"),
                },
                Ok(false) => format!("{said}, which it had created, stays: it has commits by now"),
                Err(e) => format!("{said}, which it had created, stays: it can't be read ({e:#})"),
            }
        });
        for folder in self.folders.iter().rev() {
            let _ = std::fs::remove_dir(folder);
        }
        match gone {
            Some(gone) => why.context(format!(
                "the add did not complete and rwv.toml is unchanged; {gone}"
            )),
            None => why,
        }
    }
}

/// Scan `projects/*/rwv.toml` (excluding `active_project_dir`) and return the
/// names of any projects that reference `repo_path`.
pub(crate) fn find_other_projects_referencing(
    workspace_root: &Path,
    active_project: &ProjectName,
    repo_path: &RepoPath,
) -> Vec<ProjectName> {
    find_other_projects_with_roles(workspace_root, active_project, repo_path)
        .into_iter()
        .map(|(name, _role)| name)
        .collect()
}

/// Walk every project in the weave except `active_project` and return the
/// `(project, role)` pairs for those that register `repo_path`.
///
/// Used by `rwv member add` to emit shared-clone warnings and by `rwv member remove
/// --delete` to refuse a clone another project still declares.
fn find_other_projects_with_roles(
    workspace_root: &Path,
    active_project: &ProjectName,
    repo_path: &RepoPath,
) -> Vec<(ProjectName, Role)> {
    let mut referencing: Vec<(ProjectName, Role)> = Vec::new();

    for project in crate::workspace::discover_projects(workspace_root) {
        if &project == active_project {
            continue;
        }
        let manifest_path = project_dir(workspace_root, &project).join(Manifest::FILE_NAME);
        if let Ok(manifest) = Manifest::from_path(&manifest_path) {
            if let Some(entry) = manifest.get_entry(repo_path) {
                referencing.push((project, entry.role));
            }
        }
    }

    referencing
}

/// Emit `[warning] add: shared-clone` messages when `repo_path` is already
/// registered by other projects in this weave.
///
/// `this_role` is the role the caller is adding `repo_path` as; it is
/// included in the warning so the operator understands the full picture.
///
/// `workspace_root` is primary — even from a workweave the canonical
/// manifest set lives under primary's `projects/`.
fn warn_if_shared_clone(
    workspace_root: &Path,
    active_project: &ProjectName,
    repo_path: &RepoPath,
    clone_dest: &Path,
    this_role: Role,
) {
    let siblings = find_other_projects_with_roles(workspace_root, active_project, repo_path);
    for (other_project, other_role) in &siblings {
        eprintln!(
            "[warning] add: clone {} is already registered by project '{}' with role {}; \
             this project registers it as {} — the physical clone is shared",
            clone_dest.display(),
            other_project.as_str(),
            other_role,
            this_role,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{CreationPlan, ParamSpec, RepoId};

    // -----------------------------------------------------------------------
    // missing_creation_param_message (AC3's renderer pin)
    // -----------------------------------------------------------------------

    /// A registry whose parameter surface no built-in registry has, so a
    /// message-builder reading from a hardcoded literal instead of from
    /// `creation_params()` has something to disagree with.
    struct FixtureRegistry {
        registry_name: RegistryName,
    }

    const FIXTURE_PARAMS: &[ParamSpec] = &[ParamSpec {
        name: "warehouse",
        required: true,
        kind: crate::registry::ParamKind::Text,
        help: "the warehouse the widgets ship from",
    }];

    impl crate::registry::Registry for FixtureRegistry {
        fn name(&self) -> &RegistryName {
            &self.registry_name
        }
        fn matches(&self, _raw: &str) -> Option<RepoUrl> {
            None
        }
        fn clone_url(&self, _id: &RepoId) -> Option<crate::registry::CloneUrl> {
            None
        }
        fn creation_params(&self) -> &[ParamSpec] {
            FIXTURE_PARAMS
        }
        fn plan_creation(&self, _params: &ParamMap) -> Result<CreationPlan, CreationParamError> {
            unimplemented!("this fixture only exercises the message renderer")
        }
    }

    /// The missing-parameter refusal names the parameter and its `help` text
    /// exactly as a fixture registry — never seen by any hardcoded literal —
    /// declares them, with no edit to `missing_creation_param_message` itself.
    #[test]
    fn missing_creation_param_message_renders_from_the_registrys_own_declared_slice() {
        let fixture = FixtureRegistry {
            registry_name: RegistryName::new("fixture"),
        };
        let supplied = ParamMap::new();
        let message = missing_creation_param_message(&fixture, &["warehouse"], &supplied);
        assert!(
            message.contains("warehouse")
                && message.contains("the warehouse the widgets ship from"),
            "message must name the fixture's own declared parameter and help text: {message}"
        );
        assert!(
            message.contains("--param warehouse=<value>"),
            "message must print the one-flag repair: {message}"
        );
    }

    // -----------------------------------------------------------------------
    // parse_creation_address
    // -----------------------------------------------------------------------

    #[test]
    fn parse_creation_address_bare_registry_name() {
        let (registry, prefix) = parse_creation_address("local").unwrap();
        assert_eq!(registry.as_str(), "local");
        assert!(prefix.is_none());
    }

    #[test]
    fn parse_creation_address_three_segment_shorthand() {
        let (registry, prefix) = parse_creation_address("github/acme/fresh").unwrap();
        assert_eq!(registry.as_str(), "github");
        assert_eq!(prefix, Some(("acme".to_string(), "fresh".to_string())));
    }

    #[test]
    fn parse_creation_address_two_segments_is_malformed() {
        assert_eq!(
            crate::refusal::kind_of(&parse_creation_address("owner/repo").unwrap_err()),
            Some(RefusalKind::MalformedRepoPath)
        );
    }

    #[test]
    fn parse_creation_address_four_segments_is_malformed() {
        assert_eq!(
            crate::refusal::kind_of(
                &parse_creation_address("github/owner/repo/extra").unwrap_err()
            ),
            Some(RefusalKind::MalformedRepoPath)
        );
    }

    #[test]
    fn parse_creation_address_empty_is_malformed() {
        assert_eq!(
            crate::refusal::kind_of(&parse_creation_address("").unwrap_err()),
            Some(RefusalKind::MalformedRepoPath)
        );
    }

    // -----------------------------------------------------------------------
    // build_creation_params
    // -----------------------------------------------------------------------

    #[test]
    fn build_creation_params_merges_prefix_and_flags() {
        let map = build_creation_params(
            Some(("acme".to_string(), "fresh".to_string())),
            &["root=/srv/repos".to_string()],
            None,
        )
        .unwrap();
        assert_eq!(map.get("owner"), Some("acme"));
        assert_eq!(map.get("repo"), Some("fresh"));
        assert_eq!(map.get("root"), Some("/srv/repos"));
    }

    #[test]
    fn build_creation_params_merges_json_spelling() {
        let map = build_creation_params(None, &[], Some(r#"{"owner": "acme", "repo": "fresh"}"#))
            .unwrap();
        assert_eq!(map.get("owner"), Some("acme"));
        assert_eq!(map.get("repo"), Some("fresh"));
    }

    #[test]
    fn build_creation_params_duplicate_across_prefix_and_param_refuses() {
        let err = build_creation_params(
            Some(("acme".to_string(), "fresh".to_string())),
            &["owner=other".to_string()],
            None,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("owner"));
    }

    #[test]
    fn build_creation_params_duplicate_across_param_and_json_refuses() {
        let err = build_creation_params(None, &["root=/a".to_string()], Some(r#"{"root": "/b"}"#))
            .unwrap_err();
        assert!(format!("{err:#}").contains("root"));
    }

    #[test]
    fn build_creation_params_non_string_json_value_refuses() {
        let err = build_creation_params(None, &[], Some(r#"{"root": 1}"#)).unwrap_err();
        assert!(format!("{err:#}").contains("root"));
    }

    #[test]
    fn build_creation_params_non_object_json_refuses() {
        assert_eq!(
            crate::refusal::kind_of(
                &build_creation_params(None, &[], Some("[1,2,3]")).unwrap_err()
            ),
            Some(RefusalKind::UnusableCreationParam)
        );
    }

    #[test]
    fn build_creation_params_malformed_param_flag_refuses() {
        assert_eq!(
            crate::refusal::kind_of(
                &build_creation_params(None, &["no-equals-sign".to_string()], None).unwrap_err()
            ),
            Some(RefusalKind::UnusableCreationParam)
        );
    }
}
