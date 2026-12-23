//! Taking other work into a checkout's branch with jj's merges, and stopping
//! for the operator the way git does.

use super::change::Stop;
use super::engine::{self, author_of, jj_id, rwv_id, signature, Session, Settle};
use super::present::head::RefMove;
use super::present::stops::{self, CopySequence, CopyStop, Pick, ReplayStop};
use super::present::{config, index};
use super::write::Said;
use super::{failed, oid, records, OrFailed};
use crate::git::shared::{
    with_trailers, with_trailers_replaced, COPIED_FROM, DERIVED_CONTENT_DRIVER_NAME,
    RWV_MERGE_DRIVER_NAME,
};
use crate::state_file::StateFile;
use crate::vcs::{
    Annotation, Authorship, CheckoutView, CommitId, Committed, Conclude, Conflict,
    DerivedContentPolicy, DerivedContentResolution, EditKind, Effect, Held, HeldWhy, Integrated,
    Integration, MergeOrder, MessageFrom, NewCommit, On, Outcome, RawRefName, RecordKey, Resumed,
    Rewrites, StoppedKind, TreeFrom, VcsError, Why,
};
use jj_lib::commit::Commit;
use jj_lib::merge::Merge;
use jj_lib::merged_tree::MergedTree;
use jj_lib::merged_tree_builder::MergedTreeBuilder;
use jj_lib::repo::{MutableRepo, Repo};
use jj_lib::repo_path::RepoPathBuf;
use pollster::FutureExt as _;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// What an integration standing stopped in the checkout is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct State {
    pub(super) key: RecordKey,
    branch: Option<RawRefName>,
    pub(super) start: CommitId,
    what: What,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
enum What {
    Replay {
        onto: CommitId,
        from: CommitId,
        derived: DerivedContentPolicy,
        map: Vec<(CommitId, Option<CommitId>)>,
    },
    Merge {
        with: CommitId,
        order: MergeOrder,
        message: String,
        conclude: Conclude,
    },
    Copy {
        commits: Vec<CommitId>,
        mainline: Option<usize>,
        conclude: Conclude,
        /// The copies the branch had taken when the copy stopped.
        made: Vec<CommitId>,
    },
}

/// What stopped in the checkout whose private directory is `private_dir`; an
/// error where its record is there and does not read.
pub(super) fn read_state(private_dir: &Path) -> Result<Option<State>, VcsError> {
    let at = StateFile::JjIntegration.in_dir(private_dir);
    let what = format!("read {at}, which says what stopped here");
    let bytes = match at.read() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        bytes => bytes.or_failed(&what)?,
    };
    let state = serde_json::from_slice(&bytes);
    state.map(Some).map_err(|e| {
        failed(
            what,
            format!("{e:#}. Finish what stopped, or abort it, with git"),
        )
    })
}

fn write_state(private_dir: &Path, state: &State) -> Result<(), VcsError> {
    let bytes = serde_json::to_vec(state).expect("a state serializes");
    StateFile::JjIntegration
        .in_dir(private_dir)
        .publish(&bytes)
        .or_failed("record the stop")
}

pub(super) fn forget_state(private_dir: &Path) {
    let _ = StateFile::JjIntegration.in_dir(private_dir).remove();
}

impl State {
    pub(super) fn composed(&self) -> bool {
        matches!(
            self.what,
            What::Merge {
                conclude: Conclude::ByCore,
                ..
            } | What::Copy {
                conclude: Conclude::ByCore,
                ..
            }
        )
    }

    /// The commits a stopped copy put on its branch before it stopped.
    pub(super) fn made(&self) -> &[CommitId] {
        match &self.what {
            What::Copy { made, .. } => made,
            What::Replay { .. } | What::Merge { .. } => &[],
        }
    }

    /// Whether the stop git's files tell of is this one.
    pub(super) fn is(&self, stop: &stops::GitStop) -> bool {
        match &self.what {
            What::Replay { onto, .. } => {
                stop.kind == StoppedKind::Replay && stop.onto.as_ref() == Some(onto)
            }
            What::Merge { with, .. } => {
                stop.kind == StoppedKind::Merge && stop.at.as_ref() == Some(with)
            }
            What::Copy { commits, .. } => {
                stop.kind == StoppedKind::Copy
                    && stop.at.as_ref().is_none_or(|at| commits.contains(at))
                    && stop.onto.as_ref().is_none_or(|start| *start == self.start)
                    && (stop.at.is_some() || stop.onto.is_some())
            }
        }
    }
}

pub(super) struct At<'a> {
    pub(super) dir: &'a Path,
    pub(super) private_dir: &'a Path,
    pub(super) common_dir: &'a Path,
}

impl At<'_> {
    pub(super) fn view(&self) -> Result<CheckoutView, VcsError> {
        super::checkout::read(self.dir)
    }

    pub(super) fn refused(&self, why: Why, seen: &CheckoutView) -> VcsError {
        VcsError::Refused {
            repo: self.dir.to_path_buf(),
            refusal: Box::new(crate::vcs::Refusal {
                why,
                now: Some(crate::vcs::Now::Checkout(Box::new(seen.clone()))),
                effect: None,
            }),
        }
    }

    /// A session on the checkout, where it still stands as `seen`.
    fn open(&self, seen: &CheckoutView) -> Result<Session, VcsError> {
        let session = Session::open(self.dir)?;
        match session.stood_on(&seen.on) {
            true => Ok(session),
            false => Err(self.refused(Why::Moved, &self.view()?)),
        }
    }

    pub(super) fn startable(&self, seen: &CheckoutView) -> Result<(), VcsError> {
        if let Some(busy) = &seen.busy {
            return Err(self.refused(Why::Busy(busy.by.clone()), seen));
        }
        if seen.stopped.is_some() {
            return Err(self.refused(Why::Stopped, seen));
        }
        Ok(())
    }
}

/// A commit to write.
pub(super) struct Fresh {
    pub(super) tree: MergedTree,
    pub(super) parents: Vec<CommitId>,
    pub(super) message: String,
    /// The commit this one is a rewrite of, whose change it stays.
    pub(super) like: Option<CommitId>,
    /// Whose author it keeps; the committer's where none.
    pub(super) author: Option<CommitId>,
}

/// Write `fresh`, seen by nothing until a branch takes it.
pub(super) fn write(session: &Session, fresh: Fresh) -> Result<CommitId, VcsError> {
    let mut tx = session.transaction();
    let made = write_in(session, tx.repo_mut(), fresh)?;
    Ok(rwv_id(made.id()))
}

fn write_in(session: &Session, repo: &mut MutableRepo, fresh: Fresh) -> Result<Commit, VcsError> {
    let parents = match fresh.parents.is_empty() {
        true => vec![repo.store().root_commit_id().clone()],
        false => fresh.parents.iter().map(jj_id).collect(),
    };
    let mut builder = repo.new_commit(parents, fresh.tree).detach();
    builder.set_description(fresh.message);
    let git = &session.git;
    let who = config::signature(git);
    builder.set_committer(signature(&who));
    match &fresh.author {
        Some(of) => builder.set_author(session.commit(of)?.author().clone()),
        None => builder.set_author(signature(&config::author(git).unwrap_or(who))),
    };
    if let Some(like) = &fresh.like {
        let like = session.commit(like)?;
        builder.set_change_id(like.change_id().clone());
        builder.set_predecessors(vec![like.id().clone()]);
    }
    builder
        .write_hidden()
        .block_on()
        .or_failed("write a commit")
}

pub(super) fn paths_with_driver(
    session: &Session,
    declared_in: &CommitId,
    paths: Vec<String>,
) -> Result<Vec<(String, String)>, VcsError> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let git = &session.git;
    let tree = git
        .find_commit(oid(declared_in))
        .or_failed("read a commit")?
        .tree_id()
        .or_failed("read a commit")?;
    let state = git.index_from_tree(&tree).or_failed("read a tree")?;
    let mut stack = git
        .attributes_only(
            &state,
            gix::worktree::stack::state::attributes::Source::IdMapping,
        )
        .or_failed("read attributes")?;
    let mut found = stack.selected_attribute_matches(["merge"]);
    let mut out = Vec::new();
    for path in paths {
        let at = stack
            .at_entry(path.as_str(), None)
            .or_failed("read attributes")?;
        if at.matching_attributes(&mut found) {
            if let Some(gix::attrs::StateRef::Value(v)) =
                found.iter_selected().next().map(|m| m.assignment.state)
            {
                out.push((path, v.as_bstr().to_string()));
            }
        }
    }
    Ok(out)
}

/// Which side of a path both changed `derived` keeps, by the driver the path
/// names; `None` where it merges as any other.
fn kept_side(derived: &DerivedContentPolicy, theirs: &CommitId, driver: &str) -> Option<Side> {
    let lock = driver == RWV_MERGE_DRIVER_NAME;
    let generated = driver == DERIVED_CONTENT_DRIVER_NAME;
    match derived.resolution() {
        _ if !lock && !generated => None,
        DerivedContentResolution::VcsDefault => lock.then_some(Side::Ours),
        DerivedContentResolution::KeepIncoming { incoming } if incoming == theirs && generated => {
            Some(Side::Theirs)
        }
        _ => Some(Side::Ours),
    }
}

#[derive(Clone, Copy)]
pub(super) enum Side {
    Ours,
    Theirs,
}

/// `merged` with each path both sides changed, and that names one of rwv's
/// drivers, resolved to one side: jj runs no merge driver. Where a driver git's
/// config names fails, git leaves a conflict, and the text says how it failed.
pub(super) fn resolve_derived(
    session: &Session,
    merged: MergedTree,
    (base, ours, theirs): (&MergedTree, &MergedTree, &MergedTree),
    declared_in: &CommitId,
    side_kept: impl Fn(&str) -> Option<Side>,
) -> Result<(MergedTree, String), VcsError> {
    let git = &session.git;
    let ids = (
        engine::tree_id(base),
        engine::tree_id(ours),
        engine::tree_id(theirs),
    );
    let (Some(base_id), Some(ours_id), Some(theirs_id)) = ids else {
        return Ok((merged, String::new()));
    };
    let b = index::entries_of_tree(git, base_id)?;
    let mut o = index::entries_of_tree(git, ours_id)?;
    let mut t = index::entries_of_tree(git, theirs_id)?;
    let both: Vec<String> = index::differing(&b, &o)
        .into_iter()
        .filter(|path| t.get(path) != b.get(path) && t.get(path) != o.get(path))
        .collect();
    let settled: Vec<(String, Side)> = paths_with_driver(session, declared_in, both)?
        .into_iter()
        .filter_map(|(path, driver)| Some((path, side_kept(&driver)?)))
        .collect();
    let (merged, said) = match merged.has_conflict() {
        false => (merged, String::new()),
        true => {
            // gix runs the drivers git's config names, rwv's own among them: a
            // path settled here goes to it changed on the kept side alone.
            for (path, side) in &settled {
                let dropped = match side {
                    Side::Ours => &mut t,
                    Side::Theirs => &mut o,
                };
                match b.get(path) {
                    Some(entry) => dropped.insert(path.clone(), *entry),
                    None => dropped.remove(path),
                };
            }
            let (o, t) = (index::write_tree(git, &o)?, index::write_tree(git, &t)?);
            match super::present::merges::clean_as_git(git, base_id, o, t) {
                Ok(Some(tree)) => (engine::tree_at(session, tree), String::new()),
                Ok(None) => (merged, String::new()),
                Err(e) => (merged, format!("{e:#}")),
            }
        }
    };
    let mut builder = MergedTreeBuilder::new(merged);
    for (path, side) in settled {
        let from = match side {
            Side::Ours => ours,
            Side::Theirs => theirs,
        };
        let path = RepoPathBuf::from_internal_string(path).or_failed("read a path")?;
        let value = from.path_value(&path).block_on().or_failed("read a tree")?;
        builder
            .set_or_remove_merge(path, value)
            .or_failed("resolve a path")?;
    }
    let tree = builder.write_tree().block_on().or_failed("write a tree")?;
    Ok((tree, said))
}

/// `theirs` merged into `ours`, conflicts recorded.
pub(super) fn merged_tree(
    session: &Session,
    ours: &CommitId,
    theirs: &CommitId,
    derived: &DerivedContentPolicy,
) -> Result<MergedTree, VcsError> {
    let (a, b) = (session.commit(ours)?, session.commit(theirs)?);
    let mut tx = session.transaction();
    let repo = tx.repo_mut();
    repo.index_commits(&[a.clone(), b.clone()])
        .block_on()
        .or_failed("read history")?;
    let merged = jj_lib::rewrite::merge_commit_trees(repo, &[a.clone(), b.clone()])
        .block_on()
        .or_failed("merge")?;
    let base = session
        .git
        .merge_base(oid(ours), oid(theirs))
        .or_failed("find a merge base")?
        .map(|id| super::commit_id(id.detach()));
    let base = match base {
        Some(base) => session.commit(&base)?.tree(),
        None => repo.store().empty_merged_tree(),
    };
    resolve_derived(
        session,
        merged,
        (&base, &a.tree(), &b.tree()),
        ours,
        |driver| kept_side(derived, theirs, driver),
    )
    .map(|(tree, _)| tree)
}

fn effect(state: &State, tip: &CommitId) -> Effect {
    moved(state, &state.start, tip)
}

fn moved(state: &State, from: &CommitId, tip: &CommitId) -> Effect {
    match &state.branch {
        Some(name) if tip != from => Effect::Branch {
            name: name.clone(),
            from: Some(from.clone()),
            to: Some(tip.clone()),
        },
        _ => Effect::none(),
    }
}

/// Where the checkout stands once `state`'s branch is at `tip`.
fn standing(state: &State, tip: &CommitId) -> On {
    match &state.branch {
        Some(name) => On::Branch {
            name: name.clone(),
            tip: Some(tip.clone()),
        },
        None => On::Detached { at: tip.clone() },
    }
}

fn branch_move(state: &State, tip: &CommitId) -> Vec<RefMove> {
    branch_move_from(state, &state.start, tip)
}

fn branch_move_from(state: &State, from: &CommitId, tip: &CommitId) -> Vec<RefMove> {
    state
        .branch
        .iter()
        .map(|name| RefMove::branch(name, Some(from), Some(tip)))
        .collect()
}

pub(super) fn integrate(
    at: At<'_>,
    seen: &CheckoutView,
    how: Integration,
) -> Result<Integrated, VcsError> {
    at.startable(seen)?;
    let (branch, start) = match &seen.on {
        On::Branch {
            name,
            tip: Some(tip),
        } => (Some(name.clone()), tip.clone()),
        On::Detached { at } => (None, at.clone()),
        _ => return Err(at.refused(Why::Moved, seen)),
    };
    let held: Vec<Held> = seen
        .edits
        .iter()
        .filter(|e| e.kind != EditKind::Untracked)
        .map(|e| Held {
            path: e.path.clone(),
            why: HeldWhy::EditedAndMoved,
        })
        .collect();
    if !held.is_empty() {
        return Err(at.refused(Why::EditsHeld(held), seen));
    }
    let now = at.view()?;
    if now.on != seen.on || now.stopped.is_some() {
        return Err(at.refused(Why::Moved, &now));
    }
    let session = at.open(seen)?;
    let key = how.key().clone();
    match how {
        Integration::Replay {
            onto,
            from,
            derived,
            ..
        } => {
            if let DerivedContentResolution::KeepIncoming { .. } = derived.resolution() {
                return Err(at.refused(Why::Unsupported, seen));
            }
            let todo = commits_between(&session, &from, &start)?;
            let state = State {
                key,
                branch,
                start,
                what: What::Replay {
                    onto: onto.clone(),
                    from,
                    derived,
                    map: Vec::new(),
                },
            };
            replay(at, session, state, onto, todo)
        }
        Integration::Merge {
            with,
            order,
            message,
            notes,
            derived,
            conclude,
            ..
        } => {
            let state = State {
                key,
                branch,
                start: start.clone(),
                what: What::Merge {
                    with: with.clone(),
                    order,
                    message: with_trailers(&message, &notes),
                    conclude,
                },
            };
            merge(at, session, state, &start, &with, &derived)
        }
        Integration::Copy {
            commits,
            mainline,
            conclude,
            ..
        } => {
            if conclude == Conclude::ByCore && commits.len() != 1 {
                return Err(at.refused(Why::Unsupported, seen));
            }
            let state = State {
                key,
                branch,
                start: start.clone(),
                what: What::Copy {
                    commits: commits.clone(),
                    mainline,
                    conclude,
                    made: Vec::new(),
                },
            };
            copy(at, session, state, start, commits)
        }
    }
}

/// The commits of `from..to` that are no merge, oldest first.
fn commits_between(
    session: &Session,
    from: &CommitId,
    to: &CommitId,
) -> Result<Vec<CommitId>, VcsError> {
    use crate::vcs::History as _;
    let history = super::history::JjHistory {
        common_dir: session.git.common_dir().to_path_buf(),
    };
    let mut found: Vec<CommitId> = history
        .commits(&crate::vcs::Range::beyond(to, from))?
        .into_iter()
        .filter(|c| c.parents.len() <= 1)
        .map(|c| c.id)
        .collect();
    found.reverse();
    Ok(found)
}

fn pick(session: &Session, id: &CommitId) -> Result<Pick, VcsError> {
    let commit = session.commit(id)?;
    Ok(Pick {
        commit: id.clone(),
        summary: commit
            .description()
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned(),
    })
}

/// Copy each of `todo` onto `tip` in turn, and settle the checkout on the
/// result, or on the first commit that conflicts.
fn replay(
    at: At<'_>,
    mut session: Session,
    mut state: State,
    mut tip: CommitId,
    todo: Vec<CommitId>,
) -> Result<Integrated, VcsError> {
    let What::Replay {
        onto, derived, map, ..
    } = &mut state.what
    else {
        unreachable!("a replay's state is one");
    };
    let keeps_emptied = matches!(
        derived.resolution(),
        DerivedContentResolution::KeepTargetSideKeepingEmpty
    );
    for (n, id) in todo.iter().enumerate() {
        let old = session.commit(id)?;
        let below = old
            .parents()
            .block_on()
            .or_failed("read a commit's parents")?
            .remove(0);
        let dest = session.commit(&tip)?;
        if below.tree_ids() == old.tree_ids() {
            map.push((id.clone(), None));
            continue;
        }
        let tree = MergedTree::merge(Merge::from_vec(vec![
            (dest.tree(), dest.conflict_label()),
            (below.tree(), below.conflict_label()),
            (old.tree(), old.conflict_label()),
        ]))
        .block_on()
        .or_failed("replay a commit")?;
        let (tree, _) = resolve_derived(
            &session,
            tree,
            (&below.tree(), &dest.tree(), &old.tree()),
            &tip,
            |driver| kept_side(derived, id, driver),
        )?;
        if tree.has_conflict() {
            let (done, onto, map) = (todo[..n].to_vec(), onto.clone(), map.clone());
            return stop_replay(
                at,
                session,
                state,
                (tip, onto, map),
                done,
                id,
                &todo[n + 1..],
                tree,
            );
        }
        if tree.tree_ids() == dest.tree_ids() && !keeps_emptied {
            map.push((id.clone(), None));
            continue;
        }
        let made = write(
            &session,
            Fresh {
                tree,
                parents: vec![tip.clone()],
                message: old.description().to_owned(),
                like: Some(id.clone()),
                author: Some(id.clone()),
            },
        )?;
        map.push((id.clone(), Some(made.clone())));
        tip = made;
    }
    let map = map.clone();
    let outcome = replayed(&session, &state, &tip, map.clone())?;
    session.settle(
        Settle {
            moves: branch_move(&state, &tip),
            message: Some(format!(
                "rebase (finish): returning to refs/heads/{}",
                state.branch.as_ref().map_or("", |b| b.as_str())
            )),
            leaves: vec![state.start.clone()],
            copies: map.clone(),
            stop: Stop::Ends,
            ..Settle::at(standing(&state, &tip))
        },
        Said {
            key: Some(&state.key),
            outcome: Some(records::stored(&outcome)),
            ..Said::of("rwv: replay")
        },
    )?;
    drop(session);
    super::present::hooks::after_replay(&super::gix_at(at.dir)?, at.dir, &map);
    Ok(Integrated::Done {
        view: at.view()?,
        effect: effect(&state, &tip),
    })
}

fn replayed(
    session: &Session,
    state: &State,
    tip: &CommitId,
    map: Vec<(CommitId, Option<CommitId>)>,
) -> Result<Outcome, VcsError> {
    let What::Replay { onto, from, .. } = &state.what else {
        unreachable!("a replay's state is one");
    };
    let written = commits_between(session, onto, tip)?;
    let images: Vec<&CommitId> = map.iter().filter_map(|(_, now)| now.as_ref()).collect();
    let complete = written.iter().all(|w| images.contains(&w));
    Ok(Outcome::Integrated {
        tip: tip.clone(),
        rewrites: Rewrites {
            map,
            written,
            superseded: Vec::new(),
            complete,
        },
        derived_resolved: dropped_derived(session, from, &state.start, tip)?,
    })
}

/// What a stop came to that the operator ended with git's own command: its
/// branch moved and none of git's stop files left. git keeps no word of which
/// commit became which once its rebase is done, and drops jj's change ids, so
/// a copy is known by its author, their date and its subject.
pub(super) fn finished_outside(dir: &Path) -> Result<Option<Outcome>, VcsError> {
    let git = super::gix_at(dir)?;
    let private_dir = git.git_dir().to_path_buf();
    if stops::kind(&private_dir).is_some() {
        return Ok(None);
    }
    let Some(state) = read_state(&private_dir)? else {
        return Ok(None);
    };
    let tip = match &state.branch {
        Some(name) => {
            super::present::head::tip(&git, &format!("{}{name}", super::present::head::HEADS))?
        }
        None => super::present::head::on(&git)?.commit().cloned(),
    };
    let Some(tip) = tip.filter(|tip| *tip != state.start) else {
        return Ok(None);
    };
    let session = Session::open(dir)?;
    if let What::Copy { .. } = &state.what {
        return copied(&session, &state, &tip).map(Some);
    }
    let What::Replay {
        onto, from, map, ..
    } = &state.what
    else {
        let What::Merge { with, order, .. } = &state.what else {
            unreachable!("a stop is a replay, a merge or a copy");
        };
        let parents: Vec<CommitId> = session
            .commit(&tip)?
            .parent_ids()
            .iter()
            .map(rwv_id)
            .collect();
        let expected = match order {
            MergeOrder::HeadFirst => [state.start.clone(), with.clone()],
            MergeOrder::IncomingFirst => [with.clone(), state.start.clone()],
        };
        return Ok(Some(merged_outcome(
            &tip,
            vec![tip.clone()],
            parents == expected,
        )));
    };
    let mut map = map.clone();
    let written = commits_between(&session, onto, &tip)?;
    let known = |c: &CommitId| -> Result<([String; 3], String), VcsError> {
        let commit = session.commit(c)?;
        let subject = commit.description().lines().next().unwrap_or_default();
        Ok((author_of(&commit), subject.to_owned()))
    };
    let mut left: Vec<CommitId> = written
        .iter()
        .filter(|w| !map.iter().any(|(_, now)| now.as_ref() == Some(w)))
        .cloned()
        .collect();
    for was in commits_between(&session, from, &state.start)? {
        if map.iter().any(|(w, _)| *w == was) {
            continue;
        }
        let same = known(&was)?;
        let mut copy = None;
        for (n, now) in left.iter().enumerate() {
            if known(now)? == same {
                copy = Some(n);
                break;
            }
        }
        map.push((was, copy.map(|n| left.remove(n))));
    }
    Ok(Some(Outcome::Integrated {
        tip: tip.clone(),
        rewrites: Rewrites {
            map,
            complete: left.is_empty(),
            written,
            superseded: Vec::new(),
        },
        derived_resolved: dropped_derived(&session, from, &state.start, &tip)?,
    }))
}

/// The derived paths `from..start` changed whose version `tip` does not hold.
fn dropped_derived(
    session: &Session,
    from: &CommitId,
    start: &CommitId,
    tip: &CommitId,
) -> Result<Vec<String>, VcsError> {
    let git = &session.git;
    let base = git
        .merge_base(oid(from), oid(start))
        .or_failed("find a merge base")?
        .map_or(from.clone(), |id| super::commit_id(id.detach()));
    let (base, start, now) = (
        index::entries_of(git, &base)?,
        index::entries_of(git, start)?,
        index::entries_of(git, tip)?,
    );
    let candidates = index::differing(&base, &start)
        .into_iter()
        .filter(|path| start.get(path) != now.get(path))
        .collect();
    Ok(paths_with_driver(session, tip, candidates)?
        .into_iter()
        .filter(|(_, driver)| {
            driver == DERIVED_CONTENT_DRIVER_NAME || driver == RWV_MERGE_DRIVER_NAME
        })
        .map(|(path, _)| path)
        .collect())
}

/// Stand at the commit below the first that conflicts, its conflict in the
/// files and the index, with git's own rebase state beside it: the branch and
/// the commits still to copy stay as they were.
#[allow(clippy::too_many_arguments)]
fn stop_replay(
    at: At<'_>,
    mut session: Session,
    state: State,
    (tip, onto, map): (CommitId, CommitId, Vec<(CommitId, Option<CommitId>)>),
    done: Vec<CommitId>,
    stopped: &CommitId,
    todo: &[CommitId],
    tree: MergedTree,
) -> Result<Integrated, VcsError> {
    let old = session.commit(stopped)?;
    let conflicted = {
        let mut tx = session.transaction();
        let mut commit = tx.repo_mut().new_commit(vec![jj_id(&tip)], tree).detach();
        commit.set_change_id(old.change_id().clone());
        commit.set_predecessors(vec![old.id().clone()]);
        commit.set_description(old.description());
        commit.set_author(old.author().clone());
        stands_hidden(commit, "record the conflict")?
    };
    let rewritten: Vec<(CommitId, CommitId)> = map
        .iter()
        .filter_map(|(was, now)| Some((was.clone(), now.clone()?)))
        .collect();
    let copies = map.clone();
    let state = State {
        what: match state.what {
            What::Replay {
                onto,
                from,
                derived,
                ..
            } => What::Replay {
                onto,
                from,
                derived,
                map,
            },
            other => other,
        },
        ..state
    };
    let record_stop = |session: &Session| {
        let picks = |ids: &[CommitId]| {
            ids.iter()
                .map(|id| pick(session, id))
                .collect::<Result<Vec<_>, _>>()
        };
        stops::write_replay(
            at.private_dir,
            &ReplayStop {
                branch: state.branch.as_ref(),
                start: &state.start,
                onto: &onto,
                done: &picks(&done)?,
                at: &pick(session, stopped)?,
                todo: &picks(todo)?,
                message: old.description(),
                author: author_of(&old),
                rewritten: &rewritten,
            },
        )?;
        write_state(at.private_dir, &state)?;
        records::write_stop(at.common_dir, &state.key, StoppedKind::Replay, at.dir)
    };
    session.settle(
        Settle {
            message: Some(format!("rebase: checkout {tip}")),
            files: Some(conflicted),
            copies,
            stop: Stop::Begins,
            ..Settle::at(On::Detached { at: tip.clone() })
        },
        Said {
            key: Some(&state.key),
            then: Some(Box::new(record_stop)),
            ..Said::of("rwv: replay, stopped on a conflict")
        },
    )?;
    drop(session);
    stopped_now(at, Effect::none())
}

/// Write the commit a stop stands on, seen by nothing until the checkout does.
fn stands_hidden(
    commit: jj_lib::commit_builder::DetachedCommitBuilder,
    what: &str,
) -> Result<CommitId, VcsError> {
    let made = commit.write_hidden().block_on().or_failed(what)?;
    Ok(rwv_id(made.id()))
}

fn stopped_now(at: At<'_>, effect: Effect) -> Result<Integrated, VcsError> {
    let view = at.view()?;
    let conflicts = conflicts(at.dir, &view)?;
    let vcs_said = conflicts
        .iter()
        .map(|c| format!("CONFLICT: {}\n", c.path))
        .collect();
    Ok(Integrated::Stopped {
        view,
        effect,
        conflicts,
        vcs_said,
    })
}

fn merge(
    at: At<'_>,
    mut session: Session,
    state: State,
    start: &CommitId,
    with: &CommitId,
    derived: &DerivedContentPolicy,
) -> Result<Integrated, VcsError> {
    let What::Merge {
        order,
        message,
        conclude,
        ..
    } = &state.what
    else {
        unreachable!("a merge's state is one");
    };
    let holds = {
        let mut walk = session
            .git
            .rev_walk([oid(with)])
            .with_hidden([oid(start)])
            .all()
            .or_failed("walk history")?;
        walk.next().is_none()
    };
    if holds && *order == MergeOrder::HeadFirst {
        records::write_record(
            at.common_dir,
            &state.key,
            &merged_outcome(start, Vec::new(), true),
        )?;
        return Ok(Integrated::Done {
            view: at.view()?,
            effect: Effect::none(),
        });
    }
    let tree = merged_tree(&session, start, with, derived)?;
    let clean = !tree.has_conflict();
    if clean && *conclude == Conclude::ByVcs {
        let message = message.clone();
        let tip = conclude_merge(&mut session, &state, tree, message)?;
        return Ok(Integrated::Done {
            view: at.view()?,
            effect: effect(&state, &tip),
        });
    }
    let parents = [start, with].map(jj_id).to_vec();
    let standing_merge = {
        let mut tx = session.transaction();
        let mut commit = tx.repo_mut().new_commit(parents, tree.clone()).detach();
        commit.set_description(message.clone());
        stands_hidden(commit, "record the merge")?
    };
    let (_, unmerged) = engine::split(&session.git, &tree)?;
    let conflicted: Vec<String> = unmerged.into_keys().collect();
    let record_stop = |_: &Session| {
        stops::write_merge(at.private_dir, start, with, message, &conflicted)?;
        write_state(at.private_dir, &state)?;
        records::write_stop(at.common_dir, &state.key, StoppedKind::Merge, at.dir)
    };
    session.settle(
        Settle {
            files: Some(standing_merge),
            stop: Stop::Begins,
            ..Settle::at(standing(&state, start))
        },
        Said {
            key: Some(&state.key),
            then: Some(Box::new(record_stop)),
            ..Said::of("rwv: merge, stopped before its commit")
        },
    )?;
    drop(session);
    match clean {
        true => Ok(Integrated::Composed {
            view: at.view()?,
            effect: Effect::none(),
        }),
        false => stopped_now(at, Effect::none()),
    }
}

/// The parent of `old` a copy of it is taken against.
fn copied_against(old: &Commit, mainline: Option<usize>) -> Result<Commit, VcsError> {
    let mut parents = old
        .parents()
        .block_on()
        .or_failed("read a commit's parents")?;
    let id = rwv_id(old.id());
    let n = match mainline {
        Some(n) => n,
        None if parents.len() == 1 => 1,
        None => {
            return Err(super::failed(
                format!("copy {}", id.short()),
                "it is a merge, and no parent to copy it against was named",
            ))
        }
    };
    match n.checked_sub(1).filter(|at| *at < parents.len()) {
        Some(at) => Ok(parents.swap_remove(at)),
        None => Err(super::failed(
            format!("copy {}", id.short()),
            format!("it has no parent {n}"),
        )),
    }
}

/// `message` naming `source` as `git cherry-pick -x` does: in the trailer
/// block that ends it, or in one of its own.
fn copied_message(message: &str, source: &CommitId) -> String {
    let text = message.trim_end();
    let last = text.rsplit("\n\n").next().unwrap_or_default();
    let trailer = |line: &str| {
        line.starts_with(COPIED_FROM)
            || line.split_once(": ").is_some_and(|(token, _)| {
                !token.is_empty()
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
    };
    let ends_in_trailers = last.len() < text.len() && last.lines().all(trailer);
    let gap = match text.is_empty() {
        true => "",
        false if ends_in_trailers => "\n",
        false => "\n\n",
    };
    format!("{text}{gap}{COPIED_FROM}{source})\n")
}

/// Copy each of `todo` onto `stood`, where the branch stands, and settle the
/// checkout on the last copy, or on the last before the first that conflicts.
fn copy(
    at: At<'_>,
    mut session: Session,
    mut state: State,
    stood: CommitId,
    todo: Vec<CommitId>,
) -> Result<Integrated, VcsError> {
    let What::Copy {
        mainline,
        conclude,
        made,
        ..
    } = &mut state.what
    else {
        unreachable!("a copy's state is one");
    };
    let mut tip = stood.clone();
    for (n, id) in todo.iter().enumerate() {
        let old = session.commit(id)?;
        let below = copied_against(&old, *mainline)?;
        let dest = session.commit(&tip)?;
        let tree = MergedTree::merge(Merge::from_vec(vec![
            (dest.tree(), dest.conflict_label()),
            (below.tree(), below.conflict_label()),
            (old.tree(), old.conflict_label()),
        ]))
        .block_on()
        .or_failed("copy a commit")?;
        let held = *conclude == Conclude::ByCore;
        let (tree, _) = resolve_derived(
            &session,
            tree,
            (&below.tree(), &dest.tree(), &old.tree()),
            &tip,
            |driver| (held && driver == RWV_MERGE_DRIVER_NAME).then_some(Side::Ours),
        )?;
        if tree.has_conflict() || held {
            return stop_copy(at, session, state, (&stood, &tip), &todo[n..], tree);
        }
        if tree.tree_ids() == dest.tree_ids() {
            continue;
        }
        tip = write(
            &session,
            Fresh {
                tree,
                parents: vec![tip],
                message: copied_message(old.description(), id),
                like: None,
                author: Some(id.clone()),
            },
        )?;
        made.push(tip.clone());
    }
    finish_copy(at, &mut session, &state, &stood, &tip)
}

/// Stand with the branch at `tip` and the copy of the first of `todo` left in
/// the files and the index, as `git cherry-pick` leaves one: conflicted, or
/// for core to conclude.
fn stop_copy(
    at: At<'_>,
    mut session: Session,
    state: State,
    (stood, tip): (&CommitId, &CommitId),
    todo: &[CommitId],
    tree: MergedTree,
) -> Result<Integrated, VcsError> {
    let What::Copy {
        commits, mainline, ..
    } = &state.what
    else {
        unreachable!("a copy's state is one");
    };
    let old = session.commit(&todo[0])?;
    let message = copied_message(old.description(), &todo[0]);
    let conflicted = tree.has_conflict();
    let standing_copy = {
        let mut tx = session.transaction();
        let mut commit = tx
            .repo_mut()
            .new_commit(vec![jj_id(tip)], tree.clone())
            .detach();
        commit.set_description(message.clone());
        commit.set_author(old.author().clone());
        stands_hidden(commit, "record the copy")?
    };
    let (_, unmerged) = engine::split(&session.git, &tree)?;
    let conflicts: Vec<String> = unmerged.into_keys().collect();
    let logged = (stood != tip)
        .then(|| logged_copy(&session, tip))
        .transpose()?;
    let record_stop = |session: &Session| {
        let picks = todo
            .iter()
            .map(|id| pick(session, id))
            .collect::<Result<Vec<_>, _>>()?;
        stops::write_copy(
            at.private_dir,
            &CopyStop {
                at: &todo[0],
                message: &message,
                conflicts: &conflicts,
                sequence: (commits.len() > 1).then_some(CopySequence {
                    start: &state.start,
                    tip,
                    todo: &picks,
                    mainline: *mainline,
                }),
            },
        )?;
        write_state(at.private_dir, &state)?;
        records::write_stop(at.common_dir, &state.key, StoppedKind::Copy, at.dir)
    };
    session.settle(
        Settle {
            moves: branch_move_from(&state, stood, tip),
            message: logged,
            files: Some(standing_copy),
            stop: Stop::Begins,
            ..Settle::at(standing(&state, tip))
        },
        Said {
            key: Some(&state.key),
            then: Some(Box::new(record_stop)),
            ..Said::of("rwv: copy, stopped before its commit")
        },
    )?;
    drop(session);
    let effect = moved(&state, stood, tip);
    match conflicted {
        true => stopped_now(at, effect),
        false => Ok(Integrated::Composed {
            view: at.view()?,
            effect,
        }),
    }
}

/// What the log says of a branch moved to the copy `tip`.
fn logged_copy(session: &Session, tip: &CommitId) -> Result<String, VcsError> {
    Ok(format!("cherry-pick: {}", pick(session, tip)?.summary))
}

/// Move the branch from `stood` to the last copy, `tip`, and end the copy.
fn finish_copy(
    at: At<'_>,
    session: &mut Session,
    state: &State,
    stood: &CommitId,
    tip: &CommitId,
) -> Result<Integrated, VcsError> {
    let outcome = copied(session, state, tip)?;
    settle_copy(session, state, (stood, tip), copy_done(state, &outcome))?;
    Ok(Integrated::Done {
        view: at.view()?,
        effect: moved(state, stood, tip),
    })
}

fn copy_done<'a>(state: &'a State, outcome: &Outcome) -> (Stop, Said<'a>) {
    let said = Said {
        key: Some(&state.key),
        outcome: Some(records::stored(outcome)),
        ..Said::of("rwv: copy")
    };
    (Stop::Ends, said)
}

fn settle_copy(
    session: &mut Session,
    state: &State,
    (stood, tip): (&CommitId, &CommitId),
    (stop, said): (Stop, Said<'_>),
) -> Result<(), VcsError> {
    let message = (stood != tip)
        .then(|| logged_copy(session, tip))
        .transpose()?;
    session.settle(
        Settle {
            moves: branch_move_from(state, stood, tip),
            message,
            stop,
            ..Settle::at(standing(state, tip))
        },
        said,
    )
}

/// What each commit of the copy `state` is of became on the branch now at
/// `tip`, by the line `git cherry-pick -x` leaves in a copy's message, so that
/// one the operator's own git finished reads the same.
fn copied(session: &Session, state: &State, tip: &CommitId) -> Result<Outcome, VcsError> {
    let What::Copy { commits, .. } = &state.what else {
        unreachable!("a copy's state is one");
    };
    let written = commits_between(session, &state.start, tip)?;
    let mut sources = Vec::new();
    for made in &written {
        let text = session.commit(made)?.description().to_owned();
        let source = text.lines().rev().find_map(|line| {
            CommitId::parse(line.trim().strip_prefix(COPIED_FROM)?.strip_suffix(')')?).ok()
        });
        sources.push((source, made.clone()));
    }
    let map: Vec<(CommitId, Option<CommitId>)> = commits
        .iter()
        .map(|was| {
            let now = sources
                .iter()
                .find(|(source, _)| source.as_ref() == Some(was))
                .map(|(_, now)| now.clone());
            (was.clone(), now)
        })
        .collect();
    let complete = map.iter().filter(|(_, now)| now.is_some()).count() == written.len();
    Ok(copied_outcome(tip, map, written, complete))
}

fn copied_outcome(
    tip: &CommitId,
    map: Vec<(CommitId, Option<CommitId>)>,
    written: Vec<CommitId>,
    complete: bool,
) -> Outcome {
    Outcome::Integrated {
        tip: tip.clone(),
        rewrites: Rewrites {
            map,
            written,
            superseded: Vec::new(),
            complete,
        },
        derived_resolved: Vec::new(),
    }
}

/// Commit the resolution standing where a copy stopped, unless the operator
/// committed it or it holds no change, and copy the commits left.
fn resume_copy(at: At<'_>, seen: &CheckoutView, mut state: State) -> Result<Integrated, VcsError> {
    let stood = seen
        .on
        .commit()
        .cloned()
        .expect("a stopped copy stands on a commit");
    let mut session = at.open(seen)?;
    let mut tip = stood.clone();
    if let Some(id) = seen.stopped.as_ref().and_then(|s| s.at.clone()) {
        let tree = staged_tree(&session)?;
        if tree.tree_ids() != session.commit(&stood)?.tree_ids() {
            let message = match stops::message(at.private_dir) {
                Some(message) => message,
                None => copied_message(session.commit(&id)?.description(), &id),
            };
            tip = write(
                &session,
                Fresh {
                    tree,
                    parents: vec![stood.clone()],
                    message,
                    like: None,
                    author: Some(id),
                },
            )?;
        }
    }
    let left: Vec<CommitId> = stops::left_to_copy(at.private_dir)
        .into_iter()
        .skip(1)
        .collect();
    if left.is_empty() {
        return finish_copy(at, &mut session, &state, &stood, &tip);
    }
    if let What::Copy { made, .. } = &mut state.what {
        made.extend((tip != stood).then(|| tip.clone()));
    }
    let record_one = |_: &Session| {
        stops::copied_one(at.private_dir, &tip)?;
        write_state(at.private_dir, &state)
    };
    let said = Said {
        then: Some(Box::new(record_one)),
        ..Said::of("rwv: copy")
    };
    settle_copy(&mut session, &state, (&stood, &tip), (Stop::Stays, said))?;
    copy(at, session, state, tip, left)
}

/// Commit what stands staged as the copy core concludes; `None` where it
/// holds no change.
fn conclude_copy(
    session: &mut Session,
    state: &State,
    message: String,
) -> Result<Option<CommitId>, VcsError> {
    let What::Copy { commits, .. } = &state.what else {
        unreachable!("a copy's state is one");
    };
    let tree = staged_tree(session)?;
    let made = match tree.tree_ids() == session.commit(&state.start)?.tree_ids() {
        true => None,
        false => Some(write(
            session,
            Fresh {
                tree,
                parents: vec![state.start.clone()],
                message,
                like: None,
                author: None,
            },
        )?),
    };
    let tip = made.as_ref().unwrap_or(&state.start);
    let map = commits.iter().map(|was| (was.clone(), made.clone()));
    let outcome = copied_outcome(tip, map.collect(), made.iter().cloned().collect(), true);
    settle_copy(
        session,
        state,
        (&state.start, tip),
        copy_done(state, &outcome),
    )?;
    Ok(made)
}

fn merged_outcome(tip: &CommitId, written: Vec<CommitId>, complete: bool) -> Outcome {
    Outcome::Integrated {
        tip: tip.clone(),
        rewrites: Rewrites {
            map: Vec::new(),
            written,
            superseded: Vec::new(),
            complete,
        },
        derived_resolved: Vec::new(),
    }
}

/// Make the merge commit `state` is of, holding `tree`, and settle on it.
fn conclude_merge(
    session: &mut Session,
    state: &State,
    tree: MergedTree,
    message: String,
) -> Result<CommitId, VcsError> {
    let What::Merge { with, order, .. } = &state.what else {
        unreachable!("a merge's state is one");
    };
    let parents = match order {
        MergeOrder::HeadFirst => vec![state.start.clone(), with.clone()],
        MergeOrder::IncomingFirst => vec![with.clone(), state.start.clone()],
    };
    let tip = write(
        session,
        Fresh {
            tree,
            parents,
            message,
            like: None,
            author: None,
        },
    )?;
    let outcome = merged_outcome(&tip, vec![tip.clone()], true);
    session.settle(
        Settle {
            moves: branch_move(state, &tip),
            message: Some("commit (merge): rwv".to_owned()),
            stop: Stop::Ends,
            ..Settle::at(standing(state, &tip))
        },
        Said {
            key: Some(&state.key),
            outcome: Some(records::stored(&outcome)),
            ..Said::of("rwv: merge")
        },
    )?;
    Ok(tip)
}

/// What the operator staged, as the tree of the commit it becomes.
fn staged_tree(session: &Session) -> Result<MergedTree, VcsError> {
    let git = &session.git;
    let tree = index::write_tree(git, &index::staged(&index::open(git)?))?;
    Ok(engine::tree_at(session, tree))
}

pub(super) fn resume(at: At<'_>, seen: &CheckoutView) -> Result<Resumed, VcsError> {
    let Some(stopped) = &seen.stopped else {
        return Err(at.refused(Why::Moved, seen));
    };
    if let Some(busy) = &seen.busy {
        return Err(at.refused(Why::Busy(busy.by.clone()), seen));
    }
    let Some(mut state) = read_state(at.private_dir)?.filter(|_| stopped.record.is_some()) else {
        return Err(at.refused(Why::Unsupported, seen));
    };
    if !seen.unresolved_paths().is_empty() {
        return stopped_now(at, Effect::none()).map(Resumed::Integration);
    }
    if state.composed() {
        return Ok(Resumed::Integration(Integrated::Composed {
            view: seen.clone(),
            effect: Effect::none(),
        }));
    }
    if let What::Copy { .. } = &state.what {
        return resume_copy(at, seen, state).map(Resumed::Integration);
    }
    let head = seen.on.commit().cloned();
    let mut session = at.open(seen)?;
    let tree = staged_tree(&session)?;
    if let What::Merge { message, .. } = &state.what {
        let message = message.clone();
        let tip = conclude_merge(&mut session, &state, tree, message)?;
        return Ok(Resumed::Integration(Integrated::Done {
            view: at.view()?,
            effect: effect(&state, &tip),
        }));
    }
    let What::Replay { onto, map, .. } = &mut state.what else {
        unreachable!("only a replay is left");
    };
    let mut tip = head.expect("a stopped replay stands on a commit");
    let copied = stops::rewritten(at.private_dir);
    for was in stops::done(at.private_dir) {
        if !map.iter().any(|(known, _)| *known == was) {
            let now = copied
                .iter()
                .find(|(w, _)| *w == was)
                .map(|(_, now)| now.clone());
            if let Some(now) = now {
                map.push((was, Some(now)));
            }
        }
    }
    let known_tip = map
        .iter()
        .rev()
        .find_map(|(_, now)| now.clone())
        .unwrap_or_else(|| onto.clone());
    if let Some(at_commit) = stopped.at.clone() {
        let old = session.commit(&at_commit)?;
        let stands = session.commit(&tip)?;
        if tip != known_tip && tree.tree_ids() == stands.tree_ids() {
            map.push((at_commit, Some(tip.clone())));
        } else if tree.tree_ids() == stands.tree_ids() {
            map.push((at_commit, None));
        } else {
            let made = write(
                &session,
                Fresh {
                    tree,
                    parents: vec![tip.clone()],
                    message: message_at_stop(at.private_dir)
                        .unwrap_or_else(|| old.description().to_owned()),
                    like: Some(at_commit.clone()),
                    author: Some(at_commit.clone()),
                },
            )?;
            map.push((at_commit, Some(made.clone())));
            tip = made;
        }
    }
    let todo = stops::todo(at.private_dir);
    stand_clean(&mut session, &tip)?;
    replay(at, session, state, tip, todo).map(Resumed::Integration)
}

fn message_at_stop(private_dir: &Path) -> Option<String> {
    std::fs::read_to_string(private_dir.join("rebase-merge").join("message")).ok()
}

/// Leave the stopped commit's conflict behind: stand on `tip`, which holds
/// its resolution, with nothing left over in the files or the index.
fn stand_clean(session: &mut Session, tip: &CommitId) -> Result<(), VcsError> {
    let stands = On::Detached { at: tip.clone() };
    session.settle(
        Settle {
            message: Some("rebase (continue)".to_owned()),
            files: Some(tip.clone()),
            ..Settle::at(stands)
        },
        Said::of("rwv: take in the resolution"),
    )
}

/// `commit(.., CommitWhat::Composed, .., key)`.
pub(super) fn conclude(
    at: At<'_>,
    seen: &CheckoutView,
    message: &str,
    notes: &[Annotation],
    key: Option<&RecordKey>,
) -> Result<Committed, VcsError> {
    let state = read_state(at.private_dir)?
        .filter(|s| s.composed() && Some(&s.key) == key && seen.stopped.is_some());
    let Some(state) = state else {
        return Err(at.refused(Why::Stopped, seen));
    };
    let mut session = at.open(seen)?;
    let message = with_trailers(message, notes);
    if let What::Copy { .. } = &state.what {
        let id = conclude_copy(&mut session, &state, message)?;
        return Ok(Committed {
            effect: effect(&state, id.as_ref().unwrap_or(&state.start)),
            view: at.view()?,
            id,
        });
    }
    let tree = staged_tree(&session)?;
    let tip = conclude_merge(&mut session, &state, tree, message)?;
    Ok(Committed {
        id: Some(tip.clone()),
        view: at.view()?,
        effect: effect(&state, &tip),
    })
}

/// The conflicts standing in `now`: `yours` the branch's side.
pub(super) fn conflicts(dir: &Path, now: &CheckoutView) -> Result<Vec<Conflict>, VcsError> {
    let git = super::gix_at(dir)?;
    let replaying = now
        .stopped
        .as_ref()
        .is_some_and(|s| s.kind == StoppedKind::Replay);
    let mut stages = index::unmerged(&index::open(&git)?);
    now.edits
        .iter()
        .filter_map(|e| match &e.kind {
            EditKind::Unresolved(kind) => Some((e.path.clone(), kind.clone())),
            _ => None,
        })
        .map(|(path, kind)| {
            let [base, head, other] = stages.remove(&path).unwrap_or_default();
            let read = |side: Option<(gix::index::entry::Mode, gix::ObjectId)>| {
                side.filter(|(mode, _)| *mode != gix::index::entry::Mode::COMMIT)
                    .map(|(_, id)| index::text(&git, id))
                    .transpose()
            };
            let (yours, incoming) = match replaying {
                true => (other, head),
                false => (head, other),
            };
            Ok(Conflict {
                path,
                kind,
                base: read(base)?,
                yours: read(yours)?,
                incoming: read(incoming)?,
            })
        })
        .collect()
}

pub(super) fn write_commit(session: &Session, commit: NewCommit<'_>) -> Result<CommitId, VcsError> {
    let git = &session.git;
    let tree = match commit.tree {
        TreeFrom::Tree(id) => {
            gix::ObjectId::from_hex(id.as_str().as_bytes()).or_failed("read a tree")?
        }
        TreeFrom::Changed { of, changes } => changed_tree(git, Some(&of), changes)?,
    };
    let (message, like) = match commit.message {
        MessageFrom::New(text) => (text, None),
        MessageFrom::Like { of, key, notes } => {
            let old = session.commit(&of)?;
            let text = with_trailers_replaced(old.description().as_bytes(), key, notes);
            (String::from_utf8_lossy(&text).into_owned(), Some(of))
        }
    };
    write(
        session,
        Fresh {
            tree: engine::tree_at(session, tree),
            parents: commit.parents,
            message,
            like,
            author: match commit.authorship {
                Authorship::Now => None,
                Authorship::Of(of) => Some(of),
            },
        },
    )
}

pub(super) fn changed_tree(
    git: &gix::Repository,
    of: Option<&CommitId>,
    changes: &[crate::vcs::FileChange],
) -> Result<gix::ObjectId, VcsError> {
    let mut entries = match of {
        Some(of) => index::entries_of(git, of)?,
        None => index::Entries::new(),
    };
    for change in changes {
        match &change.content {
            Some(bytes) => {
                let id = git.write_blob(bytes).or_failed("store a file")?.detach();
                entries.insert(change.path.clone(), (gix::index::entry::Mode::FILE, id));
            }
            None => {
                entries.remove(&change.path);
            }
        }
    }
    index::write_tree(git, &entries)
}

#[cfg(test)]
mod tests;
