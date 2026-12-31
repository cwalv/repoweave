//! `rwv restore-point restore`: what a restore point holds comes back in one
//! change, together with a restore point of what stood there.

use super::{repo_named, BackupRepo};
use crate::add_remove::find_project;
use crate::manifest::{Manifest, RepoOperand, Role};
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft, HeadAt, Otherwise};
use crate::setter::written;
use crate::vcs::{
    BackupName, BackupRestore, CheckoutView, NamedPath, On, RestorePointMark, ToRestore, WriteBit,
};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, RefAt, StoreAt};
use crate::workspace::{project_dir, WorkspaceContext};
use crate::writer::effects::Unwatched;
use crate::writer::Typed;

/// The checkout that a restore point is restored in.
struct RestoredIn<'a> {
    operand: &'a RepoOperand,
    repo: BackupRepo,
    at: CheckoutAt,
    store: StoreAt,
    bit: WriteBit,
}

impl<'a> RestoredIn<'a> {
    fn of(ctx: &WorkspaceContext, operand: &'a RepoOperand) -> anyhow::Result<Self> {
        let (project, own) = find_project(ctx)?;
        let repo = repo_named(&Views::new(), ctx, &project, operand)?;
        let dir = match operand {
            RepoOperand::Project(project) => project_dir(ctx.active_path(), project),
            RepoOperand::Member(path) => ctx.active_path().join(path.as_path()),
        };
        let store = crate::whose::removal::store_at(repo.vcs.as_ref(), &dir)?;
        let store = store.ok_or_else(|| {
            crate::untokened!(
                EnvironmentPassthrough,
                "{operand}: no checkout at {}",
                dir.display()
            )
        })?;
        let role = match operand {
            RepoOperand::Project(_) => None,
            RepoOperand::Member(path) => Manifest::from_path(&own.join(Manifest::FILE_NAME))
                .ok()
                .and_then(|manifest| manifest.get_entry(path).map(|entry| entry.role)),
        };
        let held = role.map(|role| crate::settle::role_held_beside(&dir, role, Some(&project)));
        let bit = match held {
            Some(Role::Reference) => WriteBit::ReadOnly,
            _ => WriteBit::Writable,
        };
        Ok(Self {
            operand,
            repo,
            at: CheckoutAt(dir),
            store,
            bit,
        })
    }

    fn restore_point(&self, name: &BackupName, mark: Option<RestorePointMark>) -> RefAt {
        RefAt::RestorePoint {
            store: self.store.clone(),
            name: name.clone(),
            mark,
        }
    }

    fn head(&self, seen: &CheckoutView) -> anyhow::Result<(HeadAt, Commit)> {
        let store = self.store.clone();
        let (head, stands) = match &seen.on {
            On::Branch {
                name,
                tip: Some(tip),
            } => {
                let branch = name.clone();
                (BranchAt { store, branch }.into(), tip)
            }
            On::Detached { at } => (HeadAt::Lone(store), at),
            On::Branch { tip: None, .. } => {
                return Err(crate::untokened!(
                    Owed,
                    "{}: it has no commit yet, and rwv can't restore anything there before it has",
                    self.operand
                ))
            }
        };
        Ok((head, Commit::There(stands.clone())))
    }

    fn look(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        name: &BackupName,
        what: &BackupRestore,
    ) -> anyhow::Result<ToRestore> {
        let from = self.restore_point(name, None);
        let Some(Commit::There(tip)) = asking.tip(&from).map_err(unread)? else {
            return Err(crate::untokened!(
                Owed,
                "{}: the store holds no restore point {name}",
                self.operand
            ));
        };
        let seen = Views::new().checkout(self.repo.vcs.as_ref(), &self.at.0)?;
        let keeps = crate::git::kept_texts();
        let restores = keeps.to_restore(&self.at, &seen, (name, &tip), what)?;
        if let Some((name, kept)) = &restores.kept {
            let kept = Commit::There(kept.clone());
            let mark = Some(RestorePointMark::KeptBeforeRestore);
            draft.moves(self.restore_point(name, mark), Some(kept));
            let mut otherwise = Otherwise::default();
            for (path, [stands, comes]) in &restores.paths {
                otherwise.taken_up.insert(path.clone(), stands.clone());
                otherwise.comes_to.insert(path.clone(), comes.clone());
            }
            let (head, on) = self.head(&seen)?;
            draft.brings_otherwise(self.at.clone(), head, on, self.bit, &[], otherwise);
        }
        if let Some(renamed) = &restores.renamed {
            draft.moves(from, None);
            let mark = Some(RestorePointMark::SetAsideTakenBack);
            draft.moves(self.restore_point(renamed, mark), Some(Commit::There(tip)));
        }
        Ok(restores)
    }
}

pub(super) fn restore(
    ctx: &WorkspaceContext,
    operand: &RepoOperand,
    (name, named): (&BackupName, &[NamedPath]),
    what: &BackupRestore,
) -> anyhow::Result<()> {
    let here = RestoredIn::of(ctx, operand)?;
    let writer = crate::open_entries::writer(ctx.weave_root(), here.repo.vcs.as_ref(), &Unwatched);
    let typed = Typed {
        verb: "restore-point restore".to_owned(),
        args: vec![operand.to_string(), name.to_string()],
        workspace: ctx.active_path().to_path_buf(),
        kept_in: here.store.clone(),
        takes_back: None,
        goes_on_from: None,
    };
    let restored = written(&writer, &typed, &|asking, draft| {
        here.look(asking, draft, name, what)
    })?
    .came;
    if let Some((kept, _)) = &restored.kept {
        outln!(
            "{operand}: what stood is kept as restore point {kept} (`rwv restore-point show \
             {operand} {kept}`)"
        );
    }
    let wrote: Vec<String> = restored.paths.keys().map(ToString::to_string).collect();
    for path in &wrote {
        outln!("restored {path}");
    }
    for name in named {
        if !wrote.iter().any(|path| name.covers(path)) {
            outln!("nothing to restore at {name}: it stands as this restore would leave it");
        }
    }
    if let Some(renamed) = &restored.renamed {
        outln!(
            "{operand}: every edit restore point {name} set aside is back in the checkout; the \
             restore point stays, renamed {renamed}, and no longer counts as the only home of \
             what it holds"
        );
    }
    Ok(())
}

fn unread(it: crate::whose::facts::Unread) -> anyhow::Error {
    crate::untokened!(
        EnvironmentPassthrough,
        "{} can't be read: {:?}",
        it.of,
        it.why
    )
}
