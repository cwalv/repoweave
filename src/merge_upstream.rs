//! `--merge-upstream` and `--reset-to-upstream`: the take-in operations of
//! `pull` and `update --remote` that change a branch that has diverged from
//! its upstream.
//!
//! Both run under the op record: its starting states, the tips it wrote, and the
//! flags it was given, which `--continue` re-applies.

use crate::diagnosis::{Report, State};
use crate::manifest::{ProjectName, RepoKey, RepoOperand, ResetOperand};
use crate::op_state::{
    self, AcquiredOp, OpId, OpVerb, OwnerRecord, RefMove, SavepointKey, TakeInRecord,
    TouchedWorkspaces,
};
use crate::refusal::RefusalKind;
use crate::renamed_files::RenamedInOutput;
use crate::vcs::{BackupSource, CommitId, RawRefName, ResolvedRevisionId, SavepointDrop, Vcs};
use crate::workspace::WorkspaceContext;
use anyhow::Context;
use std::path::{Path, PathBuf};

/// The flags `pull` and `update --remote` take for a diverged branch.
#[derive(Debug, Clone, Default)]
pub struct Flags {
    pub merge_upstream: bool,
    pub reset_to_upstream: Vec<ResetOperand>,
}

impl Flags {
    pub fn any(&self) -> bool {
        self.merge_upstream || !self.reset_to_upstream.is_empty()
    }

    pub(crate) fn resets(&self, operand: &RepoOperand) -> bool {
        self.reset_to_upstream
            .iter()
            .any(|named| named.repo == *operand && named.branch.is_none())
    }

    /// Whether `--reset-to-upstream <m>:<branch>` names `branch` of `operand`.
    pub(crate) fn resets_branch(&self, operand: &RepoOperand, branch: &str) -> bool {
        self.reset_to_upstream
            .iter()
            .any(|named| named.repo == *operand && named.branch.as_deref() == Some(branch))
    }

    pub(crate) fn recorded(&self, take_in: &TakeInRecord) -> Self {
        Self {
            merge_upstream: take_in.merge_upstream,
            reset_to_upstream: take_in
                .reset_to_upstream
                .iter()
                .filter_map(|text| text.parse().ok())
                .collect(),
        }
    }

    pub(crate) fn to_record(&self) -> TakeInRecord {
        TakeInRecord {
            merge_upstream: self.merge_upstream,
            reset_to_upstream: self
                .reset_to_upstream
                .iter()
                .map(ToString::to_string)
                .collect(),
            ..TakeInRecord::default()
        }
    }
}

/// The op a take-in with a flag runs under.
pub(crate) struct Op {
    pub(crate) workspace: PathBuf,
    pub(crate) id: OpId,
}

impl Op {
    /// Acquire the op for `workspace` and starting state every repo it may move.
    pub(crate) fn begin(
        views: &crate::views::Views,
        workspace: &Path,
        project: &ProjectName,
        verb: OpVerb,
        history: Option<crate::manifest::History>,
        take_in: TakeInRecord,
        repos: &[(PathBuf, Box<dyn Vcs>)],
    ) -> anyhow::Result<Self> {
        let id = OpId::new_now();
        let mut record = OwnerRecord::new_take_in(&id, verb, project.clone(), workspace, take_in);
        record.history = history;
        let manifest_path = crate::workspace::project_dir(workspace, project)
            .join(crate::manifest::Manifest::FILE_NAME);
        record.journal_backends(&crate::manifest::Manifest::from_path(&manifest_path)?);
        let touched = TouchedWorkspaces::of(verb, workspace, Some(workspace));
        let held: AcquiredOp = op_state::acquire_op(&touched, &record)?;
        views.waited();
        crate::unrecorded::record_clean(views, repos, &op_state::verb_words(verb));
        views.enter_operation(id.clone());
        let key = SavepointKey::Op(id.clone());
        for (filed, (dir, vcs)) in repos.iter().enumerate() {
            let filed_here = views.checkout(&**vcs, dir).and_then(|seen| {
                let filing = [crate::vcs::SavepointFiling::checkout(dir, &seen)];
                views.store_write(&**vcs, dir, |store, _| {
                    Ok(((), store.file_savepoints(&key, &filing)?))
                })
            });
            if let Err(e) = filed_here {
                for (dir, vcs) in &repos[..filed] {
                    let _ = views.store_write(&**vcs, dir, |store, _| {
                        Ok(((), store.drop_savepoints(&key, SavepointDrop::All)?))
                    });
                }
                op_state::release_acquired(&held);
                if let Some(own) = crate::refusal::unfinished_beside(&e) {
                    return Err(own);
                }
                crate::refuse!(
                    RefusalKind::StartingStateUnfiled,
                    "could not file a starting state in {}, so the operation did not start: {e:#}",
                    dir.display()
                );
            }
            crate::test_pause::point("op-savepoint-taken");
        }
        Ok(Self {
            workspace: workspace.to_path_buf(),
            id,
        })
    }

    /// The op a `--continue` resumes: the record kept where it runs.
    pub(crate) fn resume(
        ctx: &WorkspaceContext,
        verb: OpVerb,
    ) -> anyhow::Result<(Self, ProjectName, TakeInRecord)> {
        let resolved = op_state::resume(ctx.active_path())?;
        let record = resolved.record;
        if record.verb != verb {
            crate::refuse!(
                RefusalKind::ResumeContradictsRecord,
                "in-progress op is `{recorded}` but `{invoked}` was invoked. Run `{resume}` \
                 instead, or `rwv abort` to discard.",
                recorded = record.verb,
                invoked = op_state::resume_command(verb),
                resume = op_state::resume_command(record.verb),
            );
        }
        let take_in = record
            .take_in
            .context("the op record holds no take-in to resume")?;
        Ok((
            Self {
                workspace: resolved.owner_workspace.as_path().to_path_buf(),
                id: record.id,
            },
            record.project,
            take_in,
        ))
    }

    /// File a starting state under the op's key in each of `repos` that holds
    /// none. [`Op::begin`] files every one before the op moves any repo, so
    /// one it holds none in is one a kill stopped it filing, and unmoved.
    pub(crate) fn refile(
        &self,
        views: &crate::views::Views,
        repos: &[(PathBuf, Box<dyn Vcs>)],
    ) -> anyhow::Result<()> {
        let key = SavepointKey::Op(self.id.clone());
        for (dir, vcs) in repos {
            if views
                .store(&**vcs, dir)
                .ok()
                .and_then(|view| view.saved_tip(&key))
                .is_some()
            {
                continue;
            }
            let filing = [crate::vcs::SavepointFiling::checkout(
                dir,
                &*views.checkout(&**vcs, dir)?,
            )];
            if let Err(e) = views.store_write(&**vcs, dir, |store, _| {
                Ok(((), store.file_savepoints(&key, &filing)?))
            }) {
                if let Some(own) = crate::refusal::unfinished_beside(&e) {
                    return Err(own);
                }
                crate::refuse!(
                    RefusalKind::StartingStateUnfiled,
                    "could not file the starting state of {} the operation began filing, so it does \
                     not go on: {e:#}",
                    dir.display()
                );
            }
        }
        Ok(())
    }

    /// The op a resumed run goes on under.
    pub(crate) fn adopt(op: &Op) -> Op {
        Op {
            workspace: op.workspace.clone(),
            id: op.id.clone(),
        }
    }

    /// The op is done: clear its record and drop its starting states. The files
    /// its steps placed by a rename, whose records go with it.
    pub(crate) fn finish(
        &self,
        views: &crate::views::Views,
        repos: &[(PathBuf, Box<dyn Vcs>)],
    ) -> Vec<RenamedInOutput> {
        let mut renamed = Vec::new();
        if let Ok(Some(owner)) = op_state::read_owner(&self.workspace) {
            renamed = crate::renamed_files::of_op(views, &owner, &self.workspace);
            crate::sync::release_records_in(
                views,
                &self.workspace,
                &owner,
                &mut std::collections::BTreeSet::new(),
            );
        }
        for (dir, vcs) in repos {
            let key = SavepointKey::Op(self.id.clone());
            let _ = views.store_write(&**vcs, dir, |store, _| {
                Ok(((), store.drop_savepoints(&key, SavepointDrop::All)?))
            });
        }
        op_state::clear_all_at(&self.workspace);
        views.leave_operation();
        renamed
    }

    pub(crate) fn record_upstream(&self, key: RepoKey, tip: &CommitId) -> anyhow::Result<()> {
        let mut record = op_state::read_owner(&self.workspace)?
            .context("the op record vanished while it was running")?;
        if let Some(take_in) = record.take_in.as_mut() {
            take_in.upstream_tips.insert(key, tip.clone());
        }
        op_state::write_owner(&self.workspace, &record)
    }
}

/// The branches `branch` has as dependents, as the records read, each
/// existing somewhere: a branch
/// moved to its upstream while another record lands into it would leave that
/// record on commits it never named.
pub(crate) fn dependents_of(
    views: &crate::views::Views,
    project_vcs: &dyn Vcs,
    project_dir: &Path,
    branch: &str,
) -> anyhow::Result<Vec<String>> {
    let Ok(name) = crate::records::BranchName::parse(project_vcs, branch) else {
        return Ok(Vec::new());
    };
    let store = crate::records::Store::open(project_vcs, views, project_dir)?;
    let view = store.view()?;
    let existing = crate::branch::ExistingBranches::of_checkout(
        project_vcs,
        views,
        project_dir,
        &crate::branch::dependent_names(&view, &name),
    )?;
    Ok(crate::branch::live_dependents(&view, &name, &existing)
        .into_iter()
        .map(|dependent| dependent.to_string())
        .collect())
}

/// What a reset to the upstream needs judged before anything moves: the
/// upstream still exists, nothing records a dependent on the branch, and the
/// checkout holding it has no edits.
pub(crate) fn judge_reset(
    repo: &str,
    upstream_tip: Option<&ResolvedRevisionId>,
    edits: Option<crate::diagnosis::Judged>,
    report: &mut Report,
) {
    if upstream_tip.is_none() {
        report.note(format!(
            "{repo}: its upstream is gone from the remote as last fetched, so there is nothing \
             to reset to"
        ));
    }
    report.extend(edits);
}

/// One `dependents` state per branch recorded as landing into `branch`, its
/// choices addressed to the workspace holding that branch.
pub(crate) fn judge_dependents(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_dir: &Path,
    branch: &str,
    report: &mut Report,
) -> anyhow::Result<()> {
    let dependents = dependents_of(views, vcs, project_dir, branch)?;
    if dependents.is_empty() {
        return Ok(());
    }
    let project = crate::workspace::project_at(project_dir).map(|(project, _)| project);
    let label = project.as_ref().map_or_else(
        || project_dir.display().to_string(),
        crate::workspace::project_rel_path,
    );
    let own_prefix = project.map(|project| format!("{}--", project.flat()));
    let store = crate::records::Store::open(vcs, views, project_dir)?;
    let target = crate::records::BranchName::parse(vcs, branch)
        .ok()
        .and_then(|name| match store.view().ok()?.lookup(&name) {
            crate::records::Lookup::Value(record) => record.target().map(|t| t.to_string()),
            _ => None,
        });
    for dependent in dependents {
        report.add(
            State::TargetDependents
                .of(&label)
                .project_repo()
                .subject(&dependent)
                .listing([format!("{dependent} lands into {branch}")])
                .dependent(vcs, views, project_dir, &dependent, target.as_deref())
                .bind(
                    "<ww>",
                    own_prefix
                        .as_deref()
                        .and_then(|prefix| dependent.strip_prefix(prefix))
                        .unwrap_or(&dependent),
                )
                .judge(vcs),
        );
    }
    Ok(())
}

/// Move `branch`, which the checkout at `dir` holds where `checked_out` and
/// nothing holds otherwise, to `upstream`, after a restore point of the tip it
/// leaves. Returns the restore point's name.
#[allow(clippy::too_many_arguments)]
pub(crate) fn reset_to_upstream(
    workspace: &Path,
    key: RepoKey,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &RawRefName,
    checked_out: bool,
    upstream: &ResolvedRevisionId,
) -> anyhow::Result<String> {
    let tip = views
        .store(vcs, dir)
        .map(|view| view.resolved_tip(branch))?
        .with_context(|| format!("'{branch}' does not exist here"))?;
    let kept = views.store_write(vcs, dir, |store, _| {
        store.keep(&BackupSource::Branch(branch.clone()), tip.id(), None)
    })?;
    match checked_out {
        true => {
            op_state::journal_held_ref_move(
                workspace,
                RefMove {
                    repo: key,
                    branch: branch.as_str().to_owned(),
                    to: upstream.id().clone(),
                },
            )?;
            views.bring_to(
                vcs,
                dir,
                crate::vcs::BringTo::Advance {
                    to: upstream.id().clone(),
                    warrant: crate::vcs::MoveWarrant::Kept(kept.clone()),
                },
                None,
            )?;
        }
        false => op_state::move_ref(
            workspace,
            vcs,
            views,
            dir,
            RefMove {
                repo: key,
                branch: branch.as_str().to_owned(),
                to: upstream.id().clone(),
            },
            tip.id(),
            crate::vcs::MoveWarrant::Kept(kept.clone()),
        )?,
    }
    crate::test_pause::point("reset-to-upstream");
    Ok(kept.backup().name.to_string())
}
