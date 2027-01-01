//! What the remotes have of a branch that is to go, asked before it is judged.

use super::{Repo, Rule, Unconfirmed};
use crate::plan::{Commit, Draft};
use crate::push_branch::upstream_copy_in;
use crate::vcs::{
    BackupSource, BranchAtRemote, CommitId, RawRefName, RemoteHandle, RestorePointMark, Store,
    StoreView, VcsError,
};
use crate::whose::change::{RefAt, RemoteBranchAt};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Told {
    pub(super) answers: BranchAnswers,
    news: Vec<News>,
}

#[derive(Clone, Default)]
pub(crate) struct BranchAnswers {
    /// The copies of the branch whose remote has no such branch.
    pub(crate) gone: BTreeSet<RemoteBranchAt>,
    pub(super) unconfirmed: Unconfirmed,
}

/// A branch that a remote has elsewhere than its copy here.
struct News {
    of: Store,
    at: RemoteBranchAt,
    was: Option<CommitId>,
    tip: CommitId,
}

struct Asked<'r> {
    repo: &'r Repo,
    of: Store,
    seen: Arc<StoreView>,
    remote: RemoteHandle,
    /// `None` for all of them.
    names: Option<Vec<RawRefName>>,
}

type Answer = Result<BTreeMap<RawRefName, BranchAtRemote>, String>;

impl Asked<'_> {
    /// What the remote has, its commits brought. Of the project every branch is
    /// asked for, since any may declare the branch for a member.
    fn answer(&self) -> Result<Answer, VcsError> {
        let mut has = match self.of.branches_at(&self.remote, self.names.as_deref())? {
            Ok(has) => has,
            Err(why) => return Ok(Err(why)),
        };
        has.retain(|name, it| it.is_fetched || self.copy(name).is_some());
        let news = has
            .iter()
            .filter(|(name, it)| self.copy(name) != Some(&it.tip));
        let news: Vec<CommitId> = news.map(|(_, it)| it.tip.clone()).collect();
        let untouched = self.repo.vcs.untouched();
        let here = untouched.held(&self.repo.store, &news)?;
        let lacks: Vec<_> = news.into_iter().filter(|id| !here.contains(id)).collect();
        match self.of.bring_commits(&self.remote, &lacks, None) {
            Err(VcsError::Failed {
                detail, ran: true, ..
            }) => Ok(Err(detail)),
            brought => brought.map(|()| Ok(has)),
        }
    }

    fn copy(&self, name: &RawRefName) -> Option<&CommitId> {
        self.seen.copy(&self.remote, name)
    }

    fn at(&self, name: &RawRefName) -> RemoteBranchAt {
        RemoteBranchAt {
            store: self.repo.store.clone(),
            remote: self.remote.clone(),
            branch: name.clone(),
        }
    }
}

impl Rule<'_> {
    /// Ask the remotes that have the branch, or that it takes in from, where they
    /// have it and what it lands into, all side by side. Nothing here moves.
    pub(super) fn ask_remotes(&self, views: &crate::views::Views) -> anyhow::Result<Told> {
        let mut asked = Vec::new();
        for repo in &self.repos {
            let seen = views.store(repo.vcs.as_ref(), &repo.dir)?;
            let of = views.store_handle(repo.vcs.as_ref(), &repo.dir)?;
            for remote in self.remotes_of(&seen) {
                let names = repo.member.is_some().then(|| {
                    let into = repo.names_in_target.iter().filter_map(|name| {
                        let copy = upstream_copy_in(&seen, name, repo.url_remote.as_ref());
                        copy.map_or(Some(name.clone()), |(at, _)| Some(at.name().clone()))
                    });
                    std::iter::once(self.branch_name.clone())
                        .chain(into)
                        .collect()
                });
                asked.push(Asked {
                    repo,
                    of: of.clone(),
                    seen: Arc::clone(&seen),
                    remote,
                    names,
                });
            }
        }
        let jobs = crate::parallel::resolve_jobs(None);
        let answers = crate::parallel::run_in_parallel(&asked, jobs, |_, it| it.answer());
        let mut told = Told::default();
        for (it, answer) in asked.iter().zip(answers) {
            let has = match answer? {
                Ok(has) => has,
                Err(why) => {
                    let of = told
                        .answers
                        .unconfirmed
                        .entry(it.repo.dir.clone())
                        .or_default();
                    of.insert(it.remote.to_string(), why);
                    continue;
                }
            };
            let name = &self.branch_name;
            if it.copy(name).is_some() && !has.contains_key(name) {
                told.answers.gone.insert(it.at(name));
            }
            for (name, BranchAtRemote { tip, .. }) in has {
                let was = it.copy(&name).cloned();
                if was.as_ref() != Some(&tip) {
                    told.news.push(News {
                        of: it.of.clone(),
                        at: it.at(&name),
                        was,
                        tip,
                    });
                }
            }
        }
        Ok(told)
    }

    /// Lead the copies here to where their remotes have the branches: what goes at
    /// a remote goes from where its copy stands.
    pub(super) fn takes_in(&self, told: &Told) -> anyhow::Result<()> {
        if told.news.is_empty() {
            return Ok(());
        }
        self.write(&|_, draft: &mut Draft<Commit>| {
            for News { of, at, was, tip } in &told.news {
                if let Some(was) = was {
                    if !of.history().is_ancestor(was, tip)? {
                        let source = BackupSource::Branch(at.branch.clone());
                        let mark = Some(RestorePointMark::Superseded);
                        let name = of.name_kept_as(&source, was, mark)?;
                        let store = at.store.clone();
                        let kept = RefAt::RestorePoint { store, name, mark };
                        draft.moves(kept, Some(Commit::There(was.clone())));
                    }
                }
                let to = Commit::There(tip.clone());
                draft.moves(RefAt::RemoteCopy(at.clone()), Some(to));
            }
            Ok(())
        })?;
        Ok(())
    }

    pub(super) fn remotes_of(&self, seen: &StoreView) -> BTreeSet<RemoteHandle> {
        let takes_in = seen.takes_in_from(&self.branch_name);
        let takes_in = takes_in.map(|upstream| upstream.remote.clone());
        let copies = seen.copies_of(&self.branch_name).into_iter();
        takes_in
            .into_iter()
            .chain(copies.map(|copy| copy.remote))
            .collect()
    }
}
