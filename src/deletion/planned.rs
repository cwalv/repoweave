//! A deletion as plans the writer writes: everything here in one, then the
//! branches at the remotes, the project's last, then the record.

use super::{at_remote, Deleted, NamedTip, Outcome, Reason, Repo, Rule, LOCAL};
use crate::diagnosis::ChoiceOutput;
use crate::manifest::{Manifest, ProjectName};
use crate::plan::afterwards::{Ground, Sent};
use crate::plan::part::PartAt;
use crate::plan::snapshot::{said, Snapshot};
use crate::plan::{Bytes, Commit, Content, Draft, FileAt};
use crate::records::planned::RecordsAt;
use crate::records::{BranchName, RecordsTo, Unchanged};
use crate::vcs::{
    project_vcs, vcs_for, BackupSource, CommitId, RawRefName, RemoteHandle, RemoteTip,
};
use crate::views::Views;
use crate::whose::change::{BranchAt, ConfigAt, RefAt, RemoteBranchAt, StoreAt, Thing};
use crate::whose::removal::{store_at, Asked, Judged, Removal, Said};
use crate::workspace::{project_dir, spelled_here};
use crate::workweave_index::IndexHeld;
use crate::writer::afterwards::Did;
use crate::writer::{Became, Ended, Typed};
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::Path;

const A_MEMBERS_STAYS_THERE: &str = "a member branch that belongs to it stays at its remote, and \
                                     this one says which members it has";

/// What the plan of all that goes here came to.
#[derive(Default)]
pub(crate) struct Taken {
    outcome: Outcome,
    began: Option<String>,
    sends: Vec<Sending>,
    /// The project's branch, which goes once every member's has gone.
    last: Option<Sending>,
    /// Whether the record stays though every remote does as it is asked.
    stays: bool,
    /// Whether the branch of one repo does here, and at its remote.
    stays_here: bool,
    stays_there: bool,
    /// What the draft has go of the branch, and the restore points it makes.
    going: Vec<RefAt>,
    kept: BTreeSet<RefAt>,
}

/// A branch that is to go at a remote, only from where it was judged.
#[derive(Clone)]
struct Sending {
    /// Its repo, by its place in [`Rule::repos`].
    of: usize,
    at: RemoteBranchAt,
    tip: CommitId,
    /// `None` where a word alone lets it go.
    landed: Option<String>,
    restore_point: Option<String>,
    only_if: Vec<Ground<Commit>>,
}

/// The branch where it is published.
struct AtItsRemote {
    copy: RemoteTip,
    onto: Vec<NamedTip>,
    landed: Option<String>,
    becomes: Becomes,
}

enum Becomes {
    Gone,
    Pinned(Vec<String>),
    /// Left as it is, `true` where it was asked to go.
    AsItIs(bool),
}

impl Removal {
    /// Whether `asking` has every ref by which the branches were judged where it
    /// was then.
    fn stands(&self, asking: &Snapshot<'_>) -> anyhow::Result<bool> {
        for (at, stood) in self.homes.iter().flat_map(|home| &home.stood) {
            let now = asking.tip(at).map_err(unread)?;
            if now != stood.clone().map(Commit::There) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn unread(why: crate::whose::facts::Unread) -> anyhow::Error {
    crate::untokened!(EnvironmentPassthrough, "{}", said(&why))
}

impl<'a> Rule<'a> {
    /// Take away the branches of `judged` that nothing holds, and leave the
    /// others, each with what holds it. They are judged anew where a ref by which
    /// they were judged has moved.
    pub(crate) fn carried_out(
        self,
        views: &Views,
        asked: &Asked,
        said: &Said,
        judged: Judged,
    ) -> anyhow::Result<Outcome> {
        let (held, looked) = (RefCell::new(judged), Cell::new(false));
        let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            if looked.replace(true) || !held.borrow().plan.stands(asking)? {
                let anew = self.judged_anew(views, asked, said, &held.borrow())?;
                held.replace(anew);
                self.refuse_moved(&held.borrow().plan, asking)?;
            }
            let judged = held.borrow();
            let rule = self.of(&judged.plan);
            rule.takes(views, asking, draft, &judged)
        };
        let (taken, ended) = self.write(&look)?;
        let rule = self.of(&held.borrow().plan);
        rule.ends(views, taken, ended.as_ref())
    }

    /// Refuse where a ref by which the branches of `plan` were judged is no more where
    /// it was then.
    pub(crate) fn refuse_moved(&self, plan: &Removal, asking: &Snapshot<'_>) -> anyhow::Result<()> {
        match plan.stands(asking)? {
            true => Ok(()),
            false => Err(crate::untokened!(
                EnvironmentPassthrough,
                "{} or what it lands into moves while rwv looks at it: nothing was written, and \
                 the same line does it",
                self.branch_name
            )),
        }
    }

    /// The rule over the clones of `plan`.
    fn of(&self, plan: &Removal) -> Self {
        Self {
            repos: plan.homes.iter().map(Repo::at).collect(),
            request: self.request.clone(),
            branch_name: self.branch_name.clone(),
            gone_at_remotes: plan.gone_at_remotes.clone(),
            unconfirmed: self.unconfirmed.clone(),
            w_record_mode: self.w_record_mode,
            workweave: self.workweave.clone(),
        }
    }

    pub(super) fn write<T>(
        &self,
        look: &dyn Fn(&Snapshot<'_>, &mut Draft<Commit>) -> anyhow::Result<T>,
    ) -> anyhow::Result<(T, Option<Ended>)> {
        let of = &self.request;
        let mut args = vec![of.branch.to_string()];
        args.extend(["--target".to_owned(), of.target.to_string()]);
        args.extend(of.discard_unlanded.map(|_| "--discard-unlanded".to_owned()));
        let deletes = of.remote_deletes;
        args.extend(deletes.landed.then(|| "--delete-remote".to_owned()));
        for repo in &deletes.unlanded {
            args.extend(["--delete-remote-unlanded".to_owned(), repo.to_string()]);
        }
        written((of.primary, of.project), &self.repos[0].store, args, look)
    }

    fn named(&self) -> (&Path, &ProjectName, &BranchName) {
        let of = &self.request;
        (of.primary, of.project, &of.branch)
    }

    /// Which of `refs` reaches `tip`. One of the branch's own name says nothing.
    fn landed_on(
        &self,
        views: &Views,
        repo: &Repo,
        tip: &CommitId,
        refs: &[NamedTip],
    ) -> anyhow::Result<Option<String>> {
        let store = views.store_handle(repo.vcs.as_ref(), &repo.dir)?;
        let mut others = refs.iter().filter(|(at, _)| *at.name() != self.branch_name);
        others.try_fold(None, |found, (_, onto)| {
            let is_it = found.is_none() && store.history().is_ancestor(tip, onto.id())?;
            Ok(found.or(is_it.then(|| format!("landed on {}", onto.display_str()))))
        })
    }

    /// The branch as it was asked to go at its remote, and is again.
    fn once_more(&self) -> String {
        let (branch, target) = (&self.request.branch, &self.request.target);
        spelled_here(format!(
            "rwv branch delete {branch} --target {target} --delete-remote"
        ))
    }

    /// Have `draft` take away the branches of `judged` that nothing holds. What came of
    /// it is to be told to [`ends`](Self::ends) once that is written.
    pub(crate) fn takes(
        &self,
        views: &Views,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        judged: &Judged,
    ) -> anyhow::Result<Taken> {
        let mut taken = Taken::default();
        for index in (1..self.repos.len()).chain([0]) {
            let repo = &self.repos[index];
            let there = self.published(views, repo, judged)?;
            let was_here =
                self.goes_here(views, repo, there.as_ref(), draft, judged, &mut taken)?;
            let goes = was_here != Some(false);
            let sent = match &there {
                Some(there) => self.goes_there(views, index, there, was_here, draft, &mut taken)?,
                None => None,
            };
            let copies = judged.plan.gone_at_remotes.iter();
            let copies: Vec<_> = copies.filter(|it| goes && it.store == repo.store).collect();
            // Where it is published is known by them until it has gone there.
            let say_where = |it: &AtItsRemote| Some(&it.copy.remote) != repo.url_remote.as_ref();
            let went = was_here == Some(true) || !copies.is_empty();
            if went && !there.as_ref().is_some_and(say_where) {
                settings_go(draft, &repo.store, &self.branch_name)?;
            }
            for copy in copies {
                self.copy_goes(views, repo, copy, draft, &mut taken)?;
            }
            match repo.member {
                None if !taken.sends.is_empty() => taken.last = sent,
                _ => taken.sends.extend(sent),
            }
        }
        for it in &taken.sends {
            let (at, by_hand) = (it.at.clone(), self.once_more());
            draft.sends(at, Sent::Gone, None, &by_hand, it.only_if.clone());
        }
        taken.stays = taken.outcome.left_something();
        if !taken.stays && taken.sends.is_empty() {
            let store = &self.repos[0].store;
            let going = (&taken.going[..], self.workweave.as_deref());
            let (dropped, began) = record_goes(asking, draft, views, self.named(), store, going)?;
            taken.outcome.records_dropped = dropped;
            taken.began = began;
        }
        Ok(taken)
    }

    /// Whether the branch goes that `repo` has here, `None` where it has none.
    fn goes_here(
        &self,
        views: &Views,
        repo: &Repo,
        there: Option<&AtItsRemote>,
        draft: &mut Draft<Commit>,
        judged: &Judged,
        taken: &mut Taken,
    ) -> anyhow::Result<Option<bool>> {
        let seen = views.store(repo.vcs.as_ref(), &repo.dir)?;
        let Some(local) = seen.resolved_tip(&self.branch_name) else {
            return Ok(None);
        };
        let goes_there = there.is_some_and(|there| matches!(there.becomes, Becomes::Gone));
        if self.stays_here(views, repo, &local, judged, goes_there, taken)? {
            taken.stays_here = true;
            return Ok(Some(false));
        }
        let onto = self.landing_refs(views, repo)?;
        let landed = self.landed_on(views, repo, local.id(), &onto)?;
        let (because, restore_point) = match (landed, self.request.discard_unlanded) {
            (Some(because), _) => (because, None),
            (None, Some(_)) => {
                let (_, name) = self.kept_first(repo, local.id(), draft, taken)?;
                (kept_as(&name), Some(name))
            }
            (None, None) => {
                let detail = self.unlanded_commits(views, repo, &local, &super::tips(&onto));
                self.survives(repo, Reason::Unlanded, detail, &mut taken.outcome);
                taken.stays_here = true;
                return Ok(Some(false));
            }
        };
        let at = RefAt::Branch(self.branch_in(repo));
        draft.moves(at.clone(), None);
        taken.going.push(at);
        taken.outcome.deleted.push(Deleted {
            path: repo.label(),
            branch: self.branch_name.to_string(),
            site: LOCAL.to_owned(),
            because,
            backup: restore_point,
        });
        for rebased in &judged.plan.rebased {
            let verdict = judged.verdicts.get(&Thing::Ref(rebased.clone()));
            if rebased.store() == &repo.store && verdict.is_some_and(|it| !it.holds()) {
                draft.moves(rebased.clone(), None);
            }
        }
        Ok(Some(true))
    }

    /// What is to be sent to the remote, `None` where the branch stays there, which
    /// is then told.
    fn goes_there(
        &self,
        views: &Views,
        index: usize,
        there: &AtItsRemote,
        was_here: Option<bool>,
        draft: &mut Draft<Commit>,
        taken: &mut Taken,
    ) -> anyhow::Result<Option<Sending>> {
        let repo = &self.repos[index];
        let (remote, outcome) = (Some(&there.copy.remote), &mut taken.outcome);
        let goes = was_here != Some(false);
        match &there.becomes {
            Becomes::Gone if goes && repo.member.is_none() && taken.stays_there => {
                let detail = vec![A_MEMBERS_STAYS_THERE.to_owned()];
                self.survives_at(repo, remote, Reason::Members, detail, outcome);
            }
            Becomes::Gone if goes => {
                let mut sending = Sending {
                    of: index,
                    at: self.copy_in(repo, &there.copy.remote),
                    tip: there.copy.tip.id().clone(),
                    landed: there.landed.clone(),
                    restore_point: None,
                    only_if: Vec::new(),
                };
                if was_here.is_some() {
                    let here = RefAt::Branch(self.branch_in(repo));
                    sending.only_if.push(Ground::Written(Thing::Ref(here)));
                }
                if sending.landed.is_none() {
                    let (at, name) = self.kept_first(repo, &sending.tip, draft, taken)?;
                    sending.only_if.push(Ground::Written(Thing::Ref(at)));
                    sending.restore_point = Some(name);
                }
                return Ok(Some(sending));
            }
            Becomes::Pinned(detail) => {
                self.survives_at(repo, remote, Reason::Pinned, detail.clone(), outcome);
            }
            becomes @ (Becomes::Gone | Becomes::AsItIs(_)) => {
                let copy = (&there.copy, there.landed.is_some());
                self.is_left_at_its_remote(views, repo, copy, &there.onto, outcome);
                outcome.stays_though_asked |= !matches!(becomes, Becomes::AsItIs(false));
            }
        }
        taken.stays_there = true;
        Ok(None)
    }

    /// Whether the branch of `repo` stays here, which is then told. The project's
    /// does where a member's does, or where its copy that stays is an open head.
    fn stays_here(
        &self,
        views: &Views,
        repo: &Repo,
        local: &crate::vcs::ResolvedRevisionId,
        judged: &Judged,
        goes_there: bool,
        taken: &mut Taken,
    ) -> anyhow::Result<bool> {
        let (a_members, outcome) = (taken.stays_here, &mut taken.outcome);
        let verdict = &judged.verdicts[&Thing::Ref(RefAt::Branch(self.branch_in(repo)))];
        if let Some((reason, detail)) = self.held(views, repo, local, verdict)? {
            let is_a_line = self.w_record_mode == Some(crate::records::Mode::Declared);
            let is_given_up = is_a_line && reason == Reason::Unlanded;
            if !(is_given_up && self.is_an_open_head(views, repo, outcome)?) {
                self.survives(repo, reason, detail, outcome);
            }
            return Ok(true);
        }
        if repo.member.is_some() {
            return Ok(false);
        }
        if a_members {
            let detail = vec![super::A_MEMBERS_STAYS.to_owned()];
            self.survives(repo, Reason::Members, detail, outcome);
            return Ok(true);
        }
        Ok(!goes_there && self.is_an_open_head(views, repo, outcome)?)
    }

    fn published(
        &self,
        views: &Views,
        repo: &Repo,
        judged: &Judged,
    ) -> anyhow::Result<Option<AtItsRemote>> {
        let Some(copy) = self.push_branch_of(views, repo)? else {
            return Ok(None);
        };
        let (onto, tip) = (self.target_upstream_refs(views, repo)?, copy.tip.id());
        let landed = self.landed_on(views, repo, tip, &onto)?;
        let verdict = &judged
            .verdicts
            .get(&Thing::RemoteBranch(self.copy_in(repo, &copy.remote)));
        let is_named = self.request.remote_deletes.unlanded.contains(&repo.operand);
        let is_let_go = is_named && self.request.discard_unlanded.is_some();
        let becomes = match verdict.map(|verdict| verdict.held()) {
            None => Becomes::AsItIs(false),
            // What landed here may not have landed there yet.
            Some(None) if landed.is_some() || is_let_go => Becomes::Gone,
            Some(None) => Becomes::AsItIs(true),
            Some(Some((by, _))) => {
                let pinned: Vec<_> = by.iter().filter_map(|hold| self.pinned_by(hold)).collect();
                match pinned.is_empty() {
                    true => Becomes::AsItIs(true),
                    false => Becomes::Pinned(pinned),
                }
            }
        };
        Ok(Some(AtItsRemote {
            copy,
            onto,
            landed,
            becomes,
        }))
    }

    /// Have `draft` keep `tip`, which the branch of `repo` leaves, once.
    fn kept_first(
        &self,
        repo: &Repo,
        tip: &CommitId,
        draft: &mut Draft<Commit>,
        taken: &mut Taken,
    ) -> anyhow::Result<(RefAt, String)> {
        let of = repo.vcs.open_store(&repo.dir)?;
        let source = BackupSource::Branch(self.branch_name.clone());
        let name = of.name_kept_as(&source, tip, None)?;
        let at = RefAt::RestorePoint {
            store: repo.store.clone(),
            name: name.clone(),
            mark: None,
        };
        if taken.kept.insert(at.clone()) {
            crate::setter::keeps(draft, &repo.store, &name, tip.clone());
        }
        Ok((at, name.to_string()))
    }

    /// Have the copy `at` go, whose remote has no such branch any more. What it
    /// alone holds is kept first.
    fn copy_goes(
        &self,
        views: &Views,
        repo: &Repo,
        at: &RemoteBranchAt,
        draft: &mut Draft<Commit>,
        taken: &mut Taken,
    ) -> anyhow::Result<()> {
        let seen = views.store(repo.vcs.as_ref(), &repo.dir)?;
        if let Some(tip) = seen.copy(&at.remote, &at.branch) {
            let store = views.store_handle(repo.vcs.as_ref(), &repo.dir)?;
            // What it holds of the branch here has landed, or a restore point has it.
            let is_held = match seen.tip(&self.branch_name) {
                Some(local) => store.history().is_ancestor(tip, local)?,
                None => false,
            };
            let onto = self.landing_refs(views, repo)?;
            if !is_held && self.landed_on(views, repo, tip, &onto)?.is_none() {
                self.kept_first(repo, tip, draft, taken)?;
            }
        }
        let copy = RefAt::RemoteCopy(at.clone());
        draft.moves(copy.clone(), None);
        taken.going.push(copy);
        Ok(())
    }

    /// What came of `taken` once it was written, and of all that comes after it.
    pub(crate) fn ends(
        &self,
        views: &Views,
        taken: Taken,
        ended: Option<&Ended>,
    ) -> anyhow::Result<Outcome> {
        let Taken {
            mut outcome,
            began,
            mut sends,
            last,
            stays,
            ..
        } = taken;
        began.iter().for_each(|began| eprintln!("{began}"));
        self.but_for_what_was_left(ended, &mut outcome);
        let mut gone = self.answered(ended, &sends, &mut outcome)?;
        if let Some(last) = last {
            if gone.len() == sends.len() {
                let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
                    let at = RefAt::RemoteCopy(last.at.clone());
                    if asking.tip(&at).map_err(unread)? != Some(Commit::There(last.tip.clone())) {
                        return Err(crate::untokened!(
                            EnvironmentPassthrough,
                            "{at} was moved since it was judged, and stays at the remote; `{}` \
                             judges it anew",
                            self.once_more()
                        ));
                    }
                    let by_hand = self.once_more();
                    draft.sends(last.at.clone(), Sent::Gone, None, &by_hand, Vec::new());
                    Ok(())
                };
                let ((), ended) = self.write(&look)?;
                gone.extend(self.answered(
                    ended.as_ref(),
                    std::slice::from_ref(&last),
                    &mut outcome,
                )?);
            } else {
                let detail = vec![A_MEMBERS_STAYS_THERE.to_owned()];
                let (repo, site) = (&self.repos[last.of], Some(&last.at.remote));
                self.survives_at(repo, site, Reason::Members, detail, &mut outcome);
            }
            sends.push(last);
        }
        if gone.is_empty() {
            return Ok(outcome);
        }
        crate::test_pause::point("branch-delete-remotes-answered");
        views.waited();
        let is_all_gone = !stays && gone.len() == sends.len();
        let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            for of in &gone {
                settings_go(draft, &self.repos[*of].store, &self.branch_name)?;
            }
            match is_all_gone {
                true => record_goes(
                    asking,
                    draft,
                    views,
                    self.named(),
                    &self.repos[0].store,
                    (&[], None),
                ),
                false => Ok((Vec::new(), None)),
            }
        };
        let ((dropped, began), _) = self.write(&look)?;
        began.iter().for_each(|began| eprintln!("{began}"));
        outcome.records_dropped = dropped;
        Ok(outcome)
    }

    /// What somebody changed as this wrote was left, and told of.
    fn but_for_what_was_left(&self, ended: Option<&Ended>, outcome: &mut Outcome) {
        let told = ended.iter().flat_map(|ended| &ended.told);
        for told in told.filter(|told| matches!(told.became, Became::Left(_))) {
            let Thing::Ref(RefAt::Branch(left)) = &told.thing else {
                continue;
            };
            let is_it = |repo: &&Repo| {
                crate::path_spelling::CanonicalPath::of(&repo.store.0).same_directory(&left.store.0)
            };
            if let Some(repo) = self.repos.iter().find(is_it) {
                let is_its = |it: &Deleted| it.path == repo.label() && it.site == LOCAL;
                outcome.deleted.retain(|it| !is_its(it));
                outcome.stays_though_asked = true;
            }
        }
    }

    /// The repos whose remote let the branch go; what every other said is told.
    fn answered(
        &self,
        ended: Option<&Ended>,
        sends: &[Sending],
        outcome: &mut Outcome,
    ) -> anyhow::Result<Vec<usize>> {
        let answers = ended.map_or(&[][..], |ended| &ended.afterwards);
        let mut gone = Vec::new();
        for (sent, after) in sends.iter().zip(answers) {
            let (repo, remote) = (&self.repos[sent.of], &sent.at.remote);
            let branch = &self.branch_name;
            let why = match &after.did {
                Did::Done => {
                    let kept = sent.restore_point.as_deref().map(kept_as);
                    outcome.deleted.push(Deleted {
                        path: repo.label(),
                        branch: branch.to_string(),
                        site: at_remote(remote),
                        because: sent.landed.clone().or(kept).unwrap_or_default(),
                        backup: sent.restore_point.clone(),
                    });
                    gone.push(sent.of);
                    continue;
                }
                Did::Not(why) if crate::git::has_it_elsewhere(why) => format!(
                    "{remote} has {branch} elsewhere than when it was judged, or no more, so \
                     somebody pushed to it or deleted it; nothing was deleted there"
                ),
                Did::Not(why) | Did::HeldBack(why) => {
                    format!("{remote} did not take the delete: {why}")
                }
                Did::Unknown(why) => {
                    format!("whether {remote} took the delete can't be told: {why}")
                }
            };
            let mut detail: Vec<String> = why.lines().map(|line| line.trim().to_owned()).collect();
            let kept = sent.restore_point.as_deref().map(kept_as);
            detail.extend(kept);
            detail.push(format!(
                "{branch} is gone here; its record stays until {remote} has let it go"
            ));
            let choice = self.way_to_the_remote(repo, remote)?;
            self.survives_at(repo, Some(remote), Reason::Unconfirmed, detail, outcome);
            if let Some(it) = outcome.survivors.last_mut() {
                it.choices = vec![choice];
            }
        }
        Ok(gone)
    }

    /// What a person types once `remote` takes the delete. The members of a branch
    /// that is gone everywhere are those of the branch it landed into, so for any
    /// other it is the VCS's own line.
    fn way_to_the_remote(
        &self,
        repo: &Repo,
        remote: &RemoteHandle,
    ) -> anyhow::Result<ChoiceOutput> {
        let its_own_is_known = |member| -> anyhow::Result<bool> {
            let (project, views) = (&self.repos[0], &Views::new());
            let seen = views.store(project.vcs.as_ref(), &project.dir)?;
            if !seen.copies_of(&self.branch_name).is_empty() {
                return Ok(true);
            }
            let here = Manifest::from_path(&project.dir.join(Manifest::FILE_NAME)).ok();
            let target = RawRefName::new(self.request.target.as_str());
            let home = project.url_remote.as_ref();
            let vcs = project.vcs.as_ref();
            let into = super::weave_manifest(vcs, views, &project.dir, &target, home)?;
            let lists = |of: Option<Manifest>| of.is_some_and(|of| of.contains_repo(member));
            Ok(lists(here) && lists(into))
        };
        let is_known = match &repo.member {
            Some(member) => its_own_is_known(member)?,
            None => true,
        };
        let (phrase, run) = match is_known {
            true => (
                format!("once {remote} takes it, judged by what it has then"),
                vec![self.once_more()],
            ),
            false => {
                let at = crate::path_spelling::command_word(&repo.dir);
                let branch = &self.branch_name;
                (
                    format!(
                        "once {remote} takes it; no branch that is left lists {}, so rwv won't \
                         look there again",
                        repo.label()
                    ),
                    vec![
                        format!("git -C {at} push {remote} --delete {branch}"),
                        spelled_here(format!("rwv branch delete {branch}")),
                    ],
                )
            }
        };
        Ok(ChoiceOutput {
            id: None,
            phrase,
            at: None,
            run,
        })
    }
}

fn kept_as(name: &str) -> String {
    format!("kept as restore point {name}")
}

/// Have every setting go that the store has of the branch `name`.
fn settings_go(
    draft: &mut Draft<Commit>,
    store: &StoreAt,
    name: &RawRefName,
) -> anyhow::Result<()> {
    let of = |key: String| ConfigAt {
        store: store.clone(),
        key,
    };
    let section = format!("branch.{name}");
    let file = PartAt::Config(of(section.clone())).file();
    for key in crate::git::config_file().keys(&file, &section)? {
        draft.sets(of(key), Vec::new());
    }
    Ok(())
}

/// Have the record of the branch go, unless the project has the branch somewhere, or
/// a workspace is aligned for it, but for the refs and the workweave that are
/// `going`. The records dropped, and how their branch began again.
fn record_goes(
    asking: &Snapshot<'_>,
    draft: &mut Draft<Commit>,
    views: &Views,
    (primary, project, branch): (&Path, &ProjectName, &BranchName),
    store: &StoreAt,
    (going, workweave): (&[RefAt], Option<&Path>),
) -> anyhow::Result<(Vec<String>, Option<String>)> {
    let vcs = project_vcs();
    let dir = project_dir(primary, project);
    let name = RawRefName::new(branch.as_str());
    let here = RefAt::Branch(BranchAt {
        store: store.clone(),
        branch: name.clone(),
    });
    let seen = views.store(vcs.as_ref(), &dir)?;
    let copies = seen.remotes.iter().map(|remote| {
        RefAt::RemoteCopy(RemoteBranchAt {
            store: store.clone(),
            remote: remote.handle.clone(),
            branch: name.clone(),
        })
    });
    for at in std::iter::once(here).chain(copies) {
        if !going.contains(&at) && asking.tip(&at).map_err(unread)?.is_some() {
            return Ok((Vec::new(), None));
        }
    }
    let states =
        crate::branch::states_of_workspaces(vcs.as_ref(), views, project, primary, workweave)?;
    for state in states {
        let Some(file) = state.clone().only_rwv_writes() else {
            continue;
        };
        if let Some(Content::Text(Bytes(text))) =
            asking.content_of(&FileAt::Own(file)).map_err(unread)?
        {
            let aligned = crate::alignment::state_in(&text, &state)?.aligned_for();
            if aligned.as_deref() == Some(branch.as_str()) {
                return Ok((Vec::new(), None));
            }
        }
    }
    let records = RecordsAt::asked(asking, vcs.as_ref(), views, &dir, store)?;
    let to = RecordsTo {
        writes: Vec::new(),
        drops: vec![branch.clone()],
        unchanged: Unchanged::Skip,
    };
    let written = records.leads(draft, &to);
    let written =
        written.map_err(|e| anyhow::Error::new(e).context("could not drop the branch records"))?;
    Ok((
        written.dropped,
        written.began.map(|began| began.to_string()),
    ))
}

/// Have what `look` plans written, as the command `args` of the verb. All who
/// change the records of the project's branches this way wait for each other, but
/// for no remote.
fn written<T>(
    (primary, project): (&Path, &ProjectName),
    kept_in: &StoreAt,
    args: Vec<String>,
    look: &dyn Fn(&Snapshot<'_>, &mut Draft<Commit>) -> anyhow::Result<T>,
) -> anyhow::Result<(T, Option<Ended>)> {
    let typed = Typed {
        verb: "branch delete".to_owned(),
        args,
        workspace: primary.to_path_buf(),
        kept_in: Some(kept_in.clone()),
        takes_back: None,
        goes_on_from: None,
    };
    let look =
        |_: &IndexHeld, asking: &Snapshot<'_>, draft: &mut Draft<Commit>| look(asking, draft);
    let written = IndexHeld::written(primary, project, &typed, &look)?;
    Ok((written.came, written.ended))
}

/// Have the record go of a branch that no repo has any more, and the settings that
/// are left of it. Nothing where there is no record.
pub(crate) fn drop_record_alone(
    views: &Views,
    primary: &Path,
    project: &ProjectName,
    branch: &BranchName,
) -> anyhow::Result<Vec<String>> {
    let vcs = project_vcs();
    let dir = project_dir(primary, project);
    let store = crate::whose::removal::store_at(vcs.as_ref(), &dir)?;
    let Some(store) = store else {
        return Ok(Vec::new());
    };
    let name = RawRefName::new(branch.as_str());
    let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
        let gone = record_goes(
            asking,
            draft,
            views,
            (primary, project, branch),
            &store,
            (&[], None),
        )?;
        if gone.0.is_empty() {
            return Ok(gone);
        }
        let listed = Manifest::from_path(&dir.join(Manifest::FILE_NAME)).ok();
        let mut stores = BTreeSet::from([store.clone()]);
        for (member, entry) in listed.iter().flat_map(|listed| listed.iter_entries()) {
            stores.extend(store_at(
                vcs_for(entry.vcs_type).as_ref(),
                &primary.join(member.as_path()),
            )?);
        }
        for store in stores {
            settings_go(draft, &store, &name)?;
        }
        Ok(gone)
    };
    let ((dropped, began), _) =
        written((primary, project), &store, vec![branch.to_string()], &look)?;
    began.iter().for_each(|began| eprintln!("{began}"));
    Ok(dropped)
}

#[cfg(test)]
mod tests {
    use super::super::{delete_branch_with, RemoteDeletes};
    use super::*;
    use crate::writer::on_disk::sample::git;

    fn with_feat(repo: &Path, manifest: &str) {
        std::fs::write(repo.join("rwv.toml"), manifest).unwrap();
        git(repo, &["add", "."]);
        git(repo, &["commit", "-q", "-m", "one"]);
        git(repo, &["commit", "-q", "--allow-empty", "-m", "two"]);
        git(repo, &["branch", "feat"]);
        git(repo, &["commit", "-q", "--allow-empty", "-m", "more"]);
        git(repo, &["update-ref", "refs/x/more", "HEAD"]);
        git(repo, &["reset", "-q", "--hard", "HEAD^"]);
    }

    /// What the branch of `at` came to, where `args` of git moves a ref there once it
    /// was judged.
    fn moved_once_judged(at: &str, args: &[&str]) {
        let tmp = crate::tempdir().unwrap();
        let root = crate::path_spelling::resolve(tmp.path()).unwrap();
        let (project, member) = (root.join("projects/demo"), root.join("github/acme/lib"));
        for repo in [&project, &member] {
            std::fs::create_dir_all(repo).unwrap();
            git(repo, &["init", "-q", "-b", "main"]);
        }
        with_feat(&member, "");
        git(&project, &["switch", "-q", "--orphan", "rwv-records"]);
        for name in ["main", "feat"] {
            let entry = project.join(crate::records::entry_path(name));
            std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
            std::fs::write(entry, "mode = \"declared\"\n").unwrap();
        }
        git(&project, &["add", "."]);
        git(&project, &["commit", "-q", "-m", "records"]);
        git(&project, &["switch", "-q", "--orphan", "main"]);
        let listed = "history = \"linear\"\n\n[repositories.\"github/acme/lib\"]\n\
                      type = \"git\"\nurl = \"https://example.invalid/acme/lib.git\"\n\
                      version = \"main\"\nrole = \"owned\"\n";
        with_feat(&project, listed);
        let vcs = project_vcs();
        let name = |of: &str| BranchName::parse(vcs.as_ref(), of).unwrap();
        let of = ProjectName::new("demo").unwrap();
        let request = super::super::Request {
            primary: &root,
            project: &of,
            branch: name("feat"),
            target: name("main"),
            discard_unlanded: None,
            remote_deletes: &RemoteDeletes::default(),
            verb: "branch delete",
        };
        let repo = root.join(at);
        let stood = std::cell::RefCell::new(String::new());
        let somebody_moves_it = || {
            git(&repo, args);
            stood.replace(git(&repo, &["rev-parse", "feat"]));
        };

        let outcome = delete_branch_with(&Views::new(), request, &somebody_moves_it).unwrap();

        let reason = outcome.survivors.first().map(|it| it.reason);
        assert_eq!(reason, Some(Reason::Unlanded), "{at}: {args:?}");
        assert_eq!(git(&repo, &["rev-parse", "feat"]), *stood.borrow());
    }

    #[test]
    fn a_ref_by_which_a_branch_was_judged_that_moves_since_keeps_it() {
        let goes_on = ["fetch", "-q", ".", "refs/x/more:refs/heads/feat"];
        let target_goes_back = ["update-ref", "refs/heads/main", "main^"];
        for at in ["projects/demo", "github/acme/lib"] {
            moved_once_judged(at, &goes_on);
            moved_once_judged(at, &target_goes_back);
        }
    }
}
