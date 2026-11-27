//! Where a member's checked-out branch stands to the branch it publishes to:
//! the `push-branch` axis, read from the seam's roles.

use crate::branch_ref::BranchRef;
use crate::diagnosis::{ChoiceId, Judged, State};
use crate::vcs::{
    short_revision, AttachedRef, CommitSummary, Range, RawRefName, Relation, RemoteHandle,
    ResolvedRevisionId, TrackingRef, Vcs, VcsError,
};
use std::fmt;
use std::path::Path;

/// How a branch stands to its push branch, as last fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Standing {
    /// Nowhere to publish: no push remote is configured and the repo has no
    /// url remote.
    NoPushTarget,
    /// The branch takes in from a branch of another name.
    ForeignUpstream {
        upstream: String,
    },
    /// The push target has no branch of this name, and none is recorded as
    /// the branch's upstream.
    Unpublished,
    /// The branch's upstream is gone from its remote.
    Gone {
        unpushed: Vec<CommitSummary>,
    },
    Even,
    Ahead,
    Behind {
        behind: usize,
    },
    Diverged {
        ahead: usize,
        behind: usize,
        unpushed: Vec<CommitSummary>,
        /// Everything the branch holds beyond the push branch is reached
        /// only by a superseded tip of it: the remote's copy was rewritten.
        rewritten: bool,
    },
}

/// `attached`'s push target, in the VCS's order, ending with `url_remote`, and
/// where the branch stands to the same-named branch there.
pub(crate) fn standing(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    attached: &AttachedRef,
    url_remote: Option<&RemoteHandle>,
) -> anyhow::Result<(Standing, Option<RemoteHandle>)> {
    standing_of_branch(
        vcs,
        views,
        attached.repo(),
        &RawRefName::new(attached.to_string()),
        url_remote,
    )
}

/// [`standing`] for the local branch `branch` of `repo`, checked out or not.
pub(crate) fn standing_of_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    branch: &RawRefName,
    url_remote: Option<&RemoteHandle>,
) -> anyhow::Result<(Standing, Option<RemoteHandle>)> {
    let Some(target) = views
        .store(vcs, repo)
        .map(|view| view.push_target(branch, url_remote))?
    else {
        return Ok((Standing::NoPushTarget, None));
    };
    let upstream = views
        .store(vcs, repo)
        .map(|view| view.takes_in_from(branch).cloned())?;
    if let Some(upstream) = &upstream {
        if upstream.branch != *branch {
            return Ok((
                Standing::ForeignUpstream {
                    upstream: format!("{}/{}", upstream.remote, upstream.branch),
                },
                Some(target),
            ));
        }
    }
    let unpushed = || views.unpushed_on(vcs, repo, branch);
    let copies = views.store(vcs, repo).map(|view| view.copies_of(branch))?;
    let standing = match copies.iter().find(|copy| copy.remote == target) {
        None if upstream
            .as_ref()
            .is_some_and(|up| !copies.iter().any(|copy| copy.remote == up.remote)) =>
        {
            Standing::Gone {
                unpushed: unpushed()?,
            }
        }
        None => Standing::Unpublished,
        Some(pushed) => {
            let tip = views
                .store(vcs, repo)
                .map(|view| view.resolved_tip(branch))?
                .ok_or_else(|| crate::refusal::revision_not_found(repo, branch))?;
            let store = views.store_handle(vcs, repo)?;
            let history = store.history();
            let beyond = |tip: &ResolvedRevisionId, base: &ResolvedRevisionId| {
                history
                    .commits(&Range::beyond(tip.id(), base.id()))
                    .map(|commits| commits.len())
            };
            match history.relation(tip.id(), pushed.tip.id())? {
                Relation::Same => Standing::Even,
                Relation::Ahead(_) => Standing::Ahead,
                Relation::Behind(_) => Standing::Behind {
                    behind: beyond(&pushed.tip, &tip)?,
                },
                Relation::Diverged { .. } | Relation::Unrelated => Standing::Diverged {
                    ahead: beyond(&tip, &pushed.tip)?,
                    behind: beyond(&pushed.tip, &tip)?,
                    unpushed: unpushed()?,
                    rewritten: history
                        .commits(&Range {
                            to: vec![tip.id().clone()],
                            excluding: [pushed.tip.id().clone()]
                                .into_iter()
                                .chain(views.store(vcs, repo)?.superseded_tips())
                                .collect(),
                            ..Range::default()
                        })?
                        .is_empty(),
                },
            }
        }
    };
    Ok((standing, Some(target)))
}

impl Standing {
    /// The state this standing is judged as, where it is one worth a line:
    /// not the even branch, not one the push target has never had, and not a
    /// gone upstream whose branch holds nothing the remote lacks.
    pub(crate) fn state(&self) -> Option<State> {
        match self {
            Standing::NoPushTarget => Some(State::PushBranchNoPushTarget),
            Standing::ForeignUpstream { .. } => Some(State::PushBranchForeignUpstream),
            Standing::Gone { unpushed } if !unpushed.is_empty() => Some(State::PushBranchGone),
            Standing::Gone { .. } => None,
            Standing::Ahead => Some(State::PushBranchAhead),
            Standing::Behind { .. } => Some(State::PushBranchBehind),
            Standing::Diverged { .. } => Some(State::PushBranchDiverged),
            Standing::Even | Standing::Unpublished => None,
        }
    }

    /// The commits only the branch holds, for the standings that list them.
    fn listed(&self) -> &[CommitSummary] {
        match self {
            Standing::Gone { unpushed } | Standing::Diverged { unpushed, .. } => unpushed,
            _ => &[],
        }
    }

    /// Whether publishing the branch would lose nothing the remote has: it
    /// holds no commit of its own that the push branch lacks and others lack.
    pub(crate) fn diverged_with_unpushed(&self) -> bool {
        matches!(self, Standing::Diverged { unpushed, .. } if !unpushed.is_empty())
    }
}

/// What a member's judged line is about: the repo and the branch checked out.
pub(crate) struct Subject<'a> {
    pub(crate) repo: &'a dyn fmt::Display,
    pub(crate) checkout: &'a Path,
    pub(crate) branch: &'a str,
    /// The branch the manifest declares, where the commits of a gone branch
    /// would be copied.
    pub(crate) declared: Option<&'a TrackingRef>,
    pub(crate) member: bool,
    /// The divergence is rwv's own rebase of what was published: a `rebased`
    /// backup holds the push branch's tip.
    pub(crate) republish: bool,
    /// Why this branch is judged, where it is not the one checked out; its
    /// choices then name it as `<repo>:<branch>`.
    pub(crate) why: Option<&'a str>,
}

/// `standing` judged for `subject`, when it is worth a line.
pub(crate) fn judge(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    subject: &Subject<'_>,
    standing: &Standing,
) -> Option<Judged> {
    let state = standing.state()?;
    let mut judging = state.of(subject.repo).checkout(subject.checkout);
    judging = if subject.member {
        judging.member().bind("<m>", subject.repo)
    } else {
        judging.project_repo()
    };
    judging = match standing {
        Standing::ForeignUpstream { upstream } => {
            judging.subject(format!("{} takes in from {upstream}", subject.branch))
        }
        Standing::NoPushTarget => judging.subject(subject.branch),
        _ => match subject.why {
            Some(why) => judging.subject(format!("'{}' {why}", subject.branch)),
            None => judging,
        },
    };
    if let Standing::Gone { .. } = standing {
        let on_declared = subject
            .declared
            .is_some_and(|declared| declared.local_counterpart().as_str() == subject.branch);
        judging = match (subject.member, on_declared) {
            (false, _) => judging.only(&[ChoiceId::C10]),
            (true, true) => judging.only(&[ChoiceId::C11, ChoiceId::C7]),
            (true, false) => judging.bind("<W>", subject.branch).only(&[
                ChoiceId::C22,
                ChoiceId::C9,
                ChoiceId::C7,
            ]),
        };
    } else if let Some(declared) = subject.declared {
        judging = judging.bind("<b>", declared);
    }
    judging = judging.bind("<repo>", subject.repo);
    if matches!(
        standing,
        Standing::ForeignUpstream { .. } | Standing::NoPushTarget
    ) {
        judging = judging.bind("<b>", subject.branch);
    }
    if let Standing::NoPushTarget = standing {
        let remotes = views
            .store(vcs, subject.checkout)
            .map(|view| view.recorded_urls())
            .unwrap_or_default();
        judging = judging.listing(
            remotes
                .iter()
                .map(|recorded| format!("remote {} has {}", recorded.remote, recorded.url)),
        );
    }
    if subject.member && subject.why.is_some() {
        let operand = format!("{}:{}", subject.repo, subject.branch);
        judging = judging.bind("<m>", &operand).bind("<repo>", &operand);
    }
    if subject.republish {
        judging = judging.by_verb("push");
    }
    let nothing_to_settle = matches!(
        standing,
        Standing::Diverged { unpushed, rewritten: false, .. } if unpushed.is_empty()
    );
    if nothing_to_settle {
        judging = judging.only(&[]);
    }
    if let Standing::Diverged { ahead, behind, .. } = standing {
        judging = judging
            .fact(crate::diagnosis::Fact {
                kind: crate::diagnosis::FactKind::Ahead,
                about: Some(ahead.to_string()),
            })
            .fact(crate::diagnosis::Fact {
                kind: crate::diagnosis::FactKind::Behind,
                about: Some(behind.to_string()),
            });
    }
    if let Standing::Behind { behind } = standing {
        judging = judging.fact(crate::diagnosis::Fact {
            kind: crate::diagnosis::FactKind::Behind,
            about: Some(behind.to_string()),
        });
    }
    if let Standing::Diverged {
        rewritten: true, ..
    } = standing
    {
        judging = judging.fact(crate::diagnosis::Fact {
            kind: crate::diagnosis::FactKind::Rewritten,
            about: None,
        });
    }
    if matches!(standing, Standing::Diverged { .. })
        && !nothing_to_settle
        && !upstream_is_push_branch(
            vcs,
            views,
            subject.checkout,
            &RawRefName::new(subject.branch),
            None,
        )
    {
        judging = judging.only(&[crate::diagnosis::ChoiceId::C2]);
    }
    judging = judging.listing(
        standing
            .listed()
            .iter()
            .map(|c| format!("{} {}", short_revision(c.id.as_str()), c.subject)),
    );
    Some(judging.judge(vcs))
}

/// Whether `branch` takes in from the branch it publishes to: a same-name
/// upstream on its push target. A reset to the upstream or a merge of it then
/// answers a diverged push branch.
pub(crate) fn upstream_is_push_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    branch: &RawRefName,
    url_remote: Option<&RemoteHandle>,
) -> bool {
    let Ok(Some(upstream)) = views
        .store(vcs, repo)
        .map(|view| view.takes_in_from(branch).cloned())
    else {
        return false;
    };
    upstream.branch == *branch
        && views
            .store(vcs, repo)
            .map(|view| view.push_target(branch, url_remote))
            .ok()
            .flatten()
            == Some(upstream.remote)
}

/// The remote-tracking copy a branch takes in from: its recorded upstream's;
/// with none recorded, the only remote's copy of its name, else `home`'s.
pub(crate) fn upstream_copy(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    branch: &RawRefName,
    home: Option<&RemoteHandle>,
) -> Result<Option<(BranchRef, ResolvedRevisionId)>, VcsError> {
    let (name, copies) = match views
        .store(vcs, repo)
        .map(|view| view.takes_in_from(branch).cloned())?
    {
        Some(upstream) => {
            let copy = views
                .store(vcs, repo)
                .map(|view| view.copies_of(&upstream.branch))?
                .into_iter()
                .find(|copy| copy.remote == upstream.remote);
            (upstream.branch, copy.into_iter().collect::<Vec<_>>())
        }
        None => {
            let copies = views.store(vcs, repo).map(|view| view.copies_of(branch))?;
            let chosen = match copies.as_slice() {
                [only] => Some(only.clone()),
                _ => copies.into_iter().find(|copy| Some(&copy.remote) == home),
            };
            (branch.clone(), chosen.into_iter().collect())
        }
    };
    Ok(copies.into_iter().next().map(|copy| {
        (
            BranchRef::Remote {
                remote: copy.remote,
                name,
            },
            copy.tip,
        )
    }))
}

/// A branch and its upstream copy, read as one tip.
#[derive(Debug, Clone)]
pub(crate) enum NewerOfBranchAndUpstream {
    Tip(ResolvedRevisionId),
    Nowhere,
    Diverged {
        local: ResolvedRevisionId,
        upstream: BranchRef,
        upstream_tip: ResolvedRevisionId,
    },
}

/// The newer of `branch` and its [`upstream_copy`], or that they diverged.
pub(crate) fn newer_of_branch_and_upstream(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    branch: &RawRefName,
    home: Option<&RemoteHandle>,
) -> Result<NewerOfBranchAndUpstream, VcsError> {
    let local = views
        .store(vcs, repo)
        .map(|view| view.resolved_tip(branch))?;
    let upstream = upstream_copy(vcs, views, repo, branch, home)?;
    Ok(match (local, upstream) {
        (None, None) => NewerOfBranchAndUpstream::Nowhere,
        (Some(tip), None) | (None, Some((_, tip))) => NewerOfBranchAndUpstream::Tip(tip),
        (Some(local), Some((upstream, upstream_tip))) => {
            match views
                .store_handle(vcs, repo)?
                .history()
                .relation(local.id(), upstream_tip.id())?
            {
                Relation::Behind(_) => NewerOfBranchAndUpstream::Tip(upstream_tip),
                Relation::Ahead(_) | Relation::Same => NewerOfBranchAndUpstream::Tip(local),
                Relation::Diverged { .. } | Relation::Unrelated => {
                    NewerOfBranchAndUpstream::Diverged {
                        local,
                        upstream,
                        upstream_tip,
                    }
                }
            }
        }
    })
}
