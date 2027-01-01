//! What comes once an entry is closed, each act by itself and with nothing of
//! the writer's held, and then the deleting of the clones it took away, which
//! whoever finds some of one left goes on with. What isn't done yet stands in
//! the entry's own file, which says that the run has ended, so that whoever
//! finds it after a kill can name it with what does it. Nobody but the run
//! itself ever does an act.

use super::aside::Aside;
use super::effects::Numbered;
use super::entry::{Entry, How, Needs};
use super::linked::Rest;
use super::{checkout_of, disk, Became, Ended, Outcome, Run, Told, Typed, Way, Writer};
use crate::address;
use crate::git::store_path_in;
use crate::liveness::{Running, Runs};
use crate::parallel::Turns;
use crate::plan::afterwards::{Act, Afterwards, AtRemote, Does, Ground, Hook, HookCall};
use crate::plan::Plan;
use crate::vcs::{Answered, CommitId, Said, VcsError};
use crate::whose::change::{CheckoutAt, StoreAt, Thing};
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

const STOPPED: &str = "it was stopped";
const CUT_SHORT: &str = "rwv was cut short before this was known to be done";

/// One act and what came of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct After {
    pub act: Act,
    pub did: Did,
    /// Only what a remote was asked for has any, and after a kill nobody knows it.
    pub said: Said,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Did {
    Done,
    /// It isn't, and nobody will.
    Not(String),
    /// Likewise, and it was never begun, for something it depends on isn't so.
    HeldBack(String),
    /// Nothing here says whether it is.
    Unknown(String),
}

impl Did {
    /// Why it isn't known to be done.
    pub fn why(&self) -> Option<&str> {
        match self {
            Self::Done => None,
            Self::Not(why) | Self::HeldBack(why) | Self::Unknown(why) => Some(why),
        }
    }
}

/// Whether the run of an entry that has ended still works on what comes after
/// it, or why that can't be told.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum AtWork {
    Yes,
    No,
    CantTell(String),
}

/// A command between two of its steps. While it has this, no other command says
/// a word of the first; let go of before [`Writer::through`] or the end of the
/// step that [names](super::Typed::goes_on_from) it, as by a kill, the next one
/// names what is owed.
#[must_use]
#[derive(Debug)]
pub struct GoesOn {
    id: String,
    _running: Option<Running>,
}

impl GoesOn {
    pub fn id(&self) -> &str {
        &self.id
    }
}

/// What this run has to do once it has let go of its claims.
pub(super) struct ToDo {
    id: String,
    /// `None` where none was written.
    entry: Option<Entry>,
    afterwards: Vec<Afterwards>,
    running: Option<Running>,
}

/// This run as it does what comes afterwards.
struct Working<'d, 'r, 'a> {
    run: &'d Run<'r, 'a>,
    afterwards: &'d [Afterwards],
    ended: &'d mut Ended,
    /// The entry, `None` where none was written.
    owed: Option<Entry>,
}

/// Those of them, from the one at `first` on, that go to remotes.
struct Sending<'s, 'd, 'r, 'a> {
    working: &'s mut Working<'d, 'r, 'a>,
    first: usize,
}

type Answer = Result<(Answered, Said), VcsError>;

impl Ended {
    /// What a person is to be told of, with what does it.
    pub fn owed(&self) -> impl Iterator<Item = &After> {
        let owed = |after: &&After| after.did != Did::Done;
        self.afterwards.iter().filter(owed)
    }

    /// Whether the VCS was to begin something and has begun none of it, so that the
    /// operation it was noted for is to end.
    pub fn began_nothing(&self) -> bool {
        let is_start = |after: &&After| matches!(after.act.does, Does::Start(_));
        let mut starts = self.afterwards.iter().filter(is_start).peekable();
        starts.peek().is_some() && starts.all(|after| matches!(after.did, Did::Not(_)))
    }
}

impl Act {
    /// The commits a remote may be the last to have, or is to be given.
    pub(super) fn commits_in(&self, of: &Path) -> Vec<CommitId> {
        match &self.does {
            Does::Remote(it) if it.at.store.0 == of => {
                let both = [it.from.as_ref(), it.to.commit()];
                both.into_iter().flatten().cloned().collect()
            }
            Does::Hook(_) | Does::Remote(_) | Does::Tool(_) | Does::Start(_) | Does::GoesOn => {
                Vec::new()
            }
        }
    }

    pub(super) fn with_paths(self, spelled: &dyn Fn(PathBuf) -> PathBuf) -> Self {
        let does = match self.does {
            Does::Hook(Hook { at, mut call }) => {
                let at = CheckoutAt(spelled(at.0));
                if let HookCall::PostRewrite { lie_in, .. } = &mut call {
                    *lie_in = lie_in.take().map(spelled);
                }
                return Self::hook(Hook { at, call });
            }
            Does::Tool(mut tool) => {
                tool.dir = spelled(tool.dir);
                Does::Tool(tool)
            }
            Does::Remote(mut it) => {
                it.at.store = StoreAt(spelled(it.at.store.0));
                it.run_in = it.run_in.map(|at| CheckoutAt(spelled(at.0)));
                Does::Remote(it)
            }
            Does::Start(mut it) => {
                it.at = CheckoutAt(spelled(it.at.0));
                it.store = StoreAt(spelled(it.store.0));
                Does::Start(it)
            }
            Does::GoesOn => Does::GoesOn,
        };
        Self { does, ..self }
    }
}

/// What a checkout's file of rewritten commits is called before the id of its run.
const REWRITTEN: &str = "rwv-rewritten-";

impl Entry {
    fn went_on(&self) -> bool {
        self.ended.as_ref().is_some_and(|how| how.way == Way::On)
    }

    /// Whether anything was to come after it.
    fn owes(&self) -> bool {
        self.went_on() && !self.afterwards.is_empty()
    }

    fn owed(&self, why: &str, did: fn(String) -> Did) -> Vec<After> {
        match self.owes() {
            true => self.each_act(why, did),
            false => Vec::new(),
        }
    }

    fn each_act(&self, why: &str, did: fn(String) -> Did) -> Vec<After> {
        let named = |act: &Act| After {
            act: act.clone(),
            did: did(why.to_owned()),
            said: Said::default(),
        };
        self.afterwards.iter().map(named).collect()
    }

    /// What was to come after one that a person ended where it stood.
    pub(super) fn never_ran(&self) -> Vec<After> {
        let why = "the entry it was to come after was ended where everything stood";
        self.each_act(why, Did::Not)
    }
}

/// The stores of the remotes `afterwards` asks: what one of them loses is held
/// in its store.
pub(super) fn places(afterwards: &[Afterwards], needs: &mut Needs) {
    for it in afterwards {
        if let Does::Remote(it) = &it.act.does {
            needs.needs(Some(&it.at.store));
        }
    }
}

impl Writer<'_> {
    /// Forget what `ended` owes, once the person has been told. Until then every
    /// command that comes upon it names it again, and for good where the run
    /// may still work on it.
    pub fn told(&self, ended: &Ended) -> Result<(), String> {
        match ended.owed().next() {
            Some(_) if ended.file_stays.is_none() => self.run().forget(&ended.id),
            _ => Ok(()),
        }
    }

    /// The command has nothing more to write, so what it goes on from is through.
    pub fn through(&self, goes_on: GoesOn) -> Result<(), String> {
        self.run().owes_nothing(&goes_on.id)
    }

    /// What `entry`, whose run has ended, lists that nobody is known to do.
    pub fn owed_by(&self, entry: &Entry) -> Vec<After> {
        match self.at_work(entry) {
            AtWork::Yes => Vec::new(),
            AtWork::No => entry.owed(CUT_SHORT, Did::Unknown),
            AtWork::CantTell(why) => entry.owed(&why, Did::Unknown),
        }
    }

    pub(super) fn at_work(&self, entry: &Entry) -> AtWork {
        let file = self.entries().file_of(entry.id());
        let is_this_one = |who: &crate::liveness::Who| {
            who.pid == std::process::id() && who.host == crate::liveness::host()
        };
        let named = match Running::asks_beside(&file) {
            Runs::Yes(_) => return AtWork::Yes,
            Runs::Unknown(Some(who)) if is_this_one(&who) => return AtWork::Yes,
            Runs::No => return AtWork::No,
            Runs::Unknown(named) => named,
        };
        let who = &entry.head.who;
        let (host, pid) = named.map_or_else(|| (who.host.clone(), who.pid), |it| (it.host, it.pid));
        AtWork::CantTell(format!(
            "whether rwv on {host} (process {pid}) still works on it can't be told from here"
        ))
    }
}

impl Run<'_, '_> {
    /// `afterwards` as the run `id` does it: a hook that reads what was rewritten has
    /// a file for that.
    pub(super) fn placed(
        &self,
        afterwards: &[Afterwards],
        id: &str,
    ) -> Result<Vec<Afterwards>, VcsError> {
        let placed = afterwards.iter().cloned().map(|mut it| {
            if let Does::Hook(Hook { at, call }) = it.act.does {
                let mut call = call.told()?;
                if let HookCall::PostRewrite { lie_in, .. } = &mut call {
                    let folder = match self.writer.files.folder_of(&at) {
                        Ok(folder) => folder,
                        Err(e) => return Some(Err(e)),
                    };
                    *lie_in = Some(folder.join(format!("{REWRITTEN}{id}")));
                }
                it.act = Act::hook(Hook { at, call });
            }
            Some(Ok(it))
        });
        placed.flatten().collect()
    }

    /// Have ORIG_HEAD name the tip that is to be left, where git has it do so. It's
    /// true before that too, so a kill in between leaves nothing to put right.
    pub(super) fn keep_old_tips(&self, entry: &Entry) -> Result<(), String> {
        for act in &entry.afterwards {
            let Does::Hook(hook) = &act.does else {
                continue;
            };
            let mut changes = entry.changes.iter().filter_map(checkout_of);
            let of_it = changes.find(|it| it.at == hook.at);
            let Some(it) = of_it.filter(|_| hook.call.keeps_the_tip()) else {
                continue;
            };
            let (refs, was) = (self.writer.refs, &it.head.from.commit);
            self.effects
                .make("keep the old tip", |by| refs.keep_tip(by, &it.at, was))
                .map_err(|e| format!("{e:#}"))?;
        }
        Ok(())
    }

    /// Have what was rewritten lie where the hook, or a person's line, reads it. That
    /// of a run whose entry is gone goes: it was done, or a person was told of it.
    fn lay_what_was_rewritten(&self, call: &HookCall) {
        let HookCall::PostRewrite {
            became,
            lie_in: Some(file),
        } = call
        else {
            return;
        };
        let is_over = |of: &str| !self.entries.file_of(of).exists();
        for other in disk::beside(file, REWRITTEN, &is_over) {
            let _ = self.clear_if_there(&other);
        }
        let told = became
            .iter()
            .filter_map(|(was, is)| Some((was, is.as_ref()?)));
        let told: String = told.map(|(was, is)| format!("{was} {is}\n")).collect();
        // Where it can't be laid the hook doesn't run, and that is told.
        let _ = self.effects.make("lay what was rewritten", |by| {
            disk::publish_again(by, file, told.as_bytes())
        });
    }

    /// What `entry` owes now that all of it `became` what it is: which hooks there are
    /// may have changed by it, and none is owed where all it was to follow was left, or
    /// where no checkout stands any more. One that can't be asked about is left to its
    /// turn.
    pub(super) fn owed_of(&self, entry: &Entry, became: &[Became]) -> Vec<Act> {
        let pieces = entry.pieces();
        let was_left = |at: &CheckoutAt| {
            let of_it = pieces.iter().zip(became).filter(|(piece, _)| {
                matches!(piece.thing(), Thing::Checkout(all) if all == *at)
                    || matches!(piece.thing(), Thing::Path(path) if path.checkout == *at)
            });
            let mut of_it = of_it.map(|(_, became)| became).peekable();
            of_it.peek().is_some() && of_it.all(|became| matches!(became, Became::Left(_)))
        };
        let files = self.writer.files;
        let is_owed = |act: &Act| match &act.does {
            Does::Hook(hook) => {
                let stands = store_path_in(&hook.at.0).symlink_metadata().is_ok();
                stands && !was_left(&hook.at) && files.has_hook(hook).unwrap_or(true)
            }
            Does::Tool(_) | Does::Remote(_) | Does::Start(_) | Does::GoesOn => true,
        };
        let (acts, jobs) = (&entry.afterwards, crate::parallel::resolve_jobs(None));
        let are_owed = crate::parallel::run_in_parallel(acts, jobs, |_, act| is_owed(act));
        let owed = acts.iter().zip(are_owed).filter(|(_, is_owed)| *is_owed);
        let owed: Vec<Act> = owed.map(|(act, _)| act.clone()).collect();
        for act in &owed {
            if let Does::Hook(hook) = &act.does {
                self.lay_what_was_rewritten(&hook.call);
            }
        }
        owed
    }

    /// What `plan` has run, which changes nothing. Whatever it goes on from is through
    /// with it, as with one that has an entry.
    pub(super) fn has_run_under_no_entry(
        &self,
        plan: &Plan,
        needs: Needs,
        typed: &Typed,
        id: &str,
    ) -> Result<Ended, String> {
        let acts = plan.afterwards().iter().map(|it| it.act.clone());
        let entry = Entry {
            afterwards: acts.collect(),
            ended: Some(How {
                way: Way::On,
                why: Vec::new(),
                became: Vec::new(),
                others_on_it: Vec::new(),
            }),
            ..self.writer.entry_of(plan, needs, typed, id)?
        };
        self.to_do.borrow_mut().push(ToDo {
            id: id.to_owned(),
            entry: None,
            afterwards: plan.afterwards().to_vec(),
            running: None,
        });
        Ok(Ended {
            afterwards: entry.owed(CUT_SHORT, Did::Not),
            file_stays: self.forget_the_first_of(&entry).err(),
            ..super::ended(&entry, Ok(None))
        })
    }

    /// The entry, which has ended, stays for what comes after it. This run does
    /// that where it's given `to_do`, and only once a kill can leave none of it
    /// unnamed.
    pub(super) fn stays(
        &self,
        entry: Entry,
        kept: Result<Option<StoreAt>, String>,
        to_do: &[Afterwards],
    ) -> Outcome<Ended> {
        let file = self.entries.file_of(entry.id());
        let deletes = self.has_a_rest(&entry);
        let does_nothing = to_do.is_empty() && !deletes;
        let running = match does_nothing {
            true => Ok(None),
            false => self
                .effects
                .make("say that it goes on", |by| disk::hold_beside(by, &file)),
        };
        let mut still_aside = self.asides_left_by(&entry, &kept);
        let noted = match &entry.kept_in {
            Some(_) => self.write_over(&entry),
            None => kept.clone().map(drop),
        };
        let why = match (&running, &noted) {
            (Err(e), _) => Some(format!("that it goes on can't be noted: {e:#}")),
            (Ok(_), Err(e)) if kept.is_err() => {
                Some(format!("what is still to do can't be noted: {e:#}"))
            }
            _ => None,
        };
        let why_not = why.clone().unwrap_or_else(|| CUT_SHORT.to_owned());
        let afterwards = entry.owed(&why_not, Did::Not);
        if kept.is_err() && noted.is_err() {
            drop(running);
            let _ = self.remove_beside(entry.id());
            // After a kill nothing would say that what is left of one isn't a person's.
            let whole = self.to_delete(&entry).into_iter().map(|(_, lies)| lies);
            still_aside.extend(whole);
            still_aside.extend(
                self.rest_of(&entry)
                    .into_iter()
                    .filter_map(|rest| match rest {
                        Rest::Delete(_, lies) => Some(lies),
                        Rest::Forget(_) | Rest::Fill(_) => None,
                    }),
            );
            let ended = self.remove_entry(entry, kept)?;
            return Ok(Ended {
                afterwards,
                still_aside,
                ..ended
            });
        }
        let ended = Ended {
            afterwards,
            still_aside,
            file_stays: why.clone().filter(|_| deletes),
            ..super::ended(&entry, kept)
        };
        if let (Ok(running), None, false) = (running, why, does_nothing) {
            self.to_do.borrow_mut().push(ToDo {
                id: entry.id().to_owned(),
                entry: Some(entry),
                afterwards: to_do.to_vec(),
                running,
            });
        }
        Ok(ended)
    }

    /// Do what `ended` owes, one after the other but for what goes to remotes. An
    /// act whose end can't be noted is named after a kill though it was done. What
    /// the command itself is to do stays owed, and is the command's from then on.
    pub(super) fn do_afterwards(&self, ended: &mut Ended) -> Option<GoesOn> {
        let to_do = self.to_do_of(&ended.id)?;
        let (afterwards, running) = (&to_do.afterwards[..], to_do.running);
        if !afterwards.is_empty() {
            self.effects.let_go();
        }
        let mut working = Working {
            run: self,
            afterwards,
            ended,
            owed: to_do.entry,
        };
        let mut n = 0;
        while let Some(it) = afterwards.get(n) {
            if let Does::Remote(_) = &it.act.does {
                n += working.sends_from(n);
                continue;
            }
            if let Some(did) = working.kept_from(n) {
                working.is_over(n, did, Said::default());
            } else if it.act.does == Does::GoesOn {
                let Working { ended, owed, .. } = working;
                ended.afterwards.truncate(n);
                if let Some(owed) = &owed {
                    let why = self.delete_what_went(owed, ended).err();
                    ended.file_stays = why.or_else(|| Some("the command goes on".to_owned()));
                }
                return Some(GoesOn {
                    id: ended.id.clone(),
                    _running: running,
                });
            } else {
                self.writer.watch.begins(&it.act);
                working.is_over(n, self.does(&it.act.does), Said::default());
            }
            n += 1;
        }
        let Working { ended, owed, .. } = working;
        if let Some(owed) = owed {
            self.delete_for(&owed, running, ended);
        }
        None
    }

    /// Whether something of `entry`, which has ended, is still to be deleted or
    /// filled.
    pub(super) fn has_a_rest(&self, entry: &Entry) -> bool {
        !self.to_delete(entry).is_empty() || !self.rest_of(entry).is_empty()
    }

    /// Delete what `entry` took away, and have `ended` say what stays of it, and
    /// why the entry's file does, where that's not for what it owes.
    fn delete_for(&self, entry: &Entry, running: Option<Running>, ended: &mut Ended) {
        let deleted = self.delete_what_went(entry, ended);
        drop(running);
        let file_stays = match (deleted, entry.owes()) {
            (Ok(()), false) => self.forget(entry.id()).err(),
            (Ok(()), true) => self.remove_beside(entry.id()).err(),
            (Err(why), _) => {
                let _ = self.remove_beside(entry.id());
                Some(why)
            }
        };
        ended.file_stays = file_stays.or(ended.file_stays.take());
    }

    fn delete_what_went(&self, entry: &Entry, ended: &mut Ended) -> Result<(), String> {
        let asides = self.asides_with_more(entry);
        self.do_the_rest(entry, ended)?;
        self.delete_clones(entry, &mut ended.still_aside)?;
        let has_theirs = |aside: &Aside| {
            (ended.still_aside.iter()).any(|at| at.strip_prefix(&aside.dir).is_ok())
        };
        for aside in &asides {
            match has_theirs(aside) {
                true if self.has_claimed(aside) => self.release_aside(aside),
                true => {}
                false => self.remove_if_ours(aside),
            }
        }
        Ok(())
    }

    /// The folders aside that something of `entry` lies in which is still to be deleted.
    /// To clear one of what is empty would change that before the last look at it.
    pub(super) fn asides_with_more(&self, entry: &Entry) -> BTreeSet<Aside> {
        let clones = self.to_delete(entry).into_iter().map(|(_, lies)| lies);
        let linked = self.rest_of(entry).into_iter();
        let linked = linked.filter_map(|rest| match rest {
            Rest::Delete(_, lies) => Some(lies),
            Rest::Forget(it) => Some(it.going),
            Rest::Fill(_) => None,
        });
        let lie = clones.chain(linked);
        lie.filter_map(|lies| Aside::around(&lies)).collect()
    }

    /// Whether the deleting stopped at something. What somebody changed was told of
    /// then, and is theirs.
    fn has_more_to_delete(&self, entry: &Entry) -> bool {
        let clones = self.to_delete(entry);
        let mut clones = clones.iter();
        clones.any(|(it, lies)| !self.is_a_changed_clone(it, lies))
            || self.rest_of(entry).iter().any(|rest| match rest {
                Rest::Delete(it, lies) => !self.is_a_changed_checkout(it, lies, entry.id()),
                Rest::Forget(it) => self.has_changed(it).is_none(),
                Rest::Fill(_) => false,
            })
    }

    /// Go on deleting what other runs left, told in `before`.
    pub(super) fn delete_left(&self, before: &mut [Ended]) {
        for ended in before {
            let Some(to_do) = self.to_do_of(&ended.id) else {
                continue;
            };
            if let Some(entry) = &to_do.entry {
                self.delete_for(entry, to_do.running, ended);
            }
        }
    }

    fn to_do_of(&self, id: &str) -> Option<ToDo> {
        let mut all = self.to_do.borrow_mut();
        let n = all.iter().position(|it| it.id == id)?;
        Some(all.swap_remove(n))
    }

    /// What is neither a remote's nor the command's own.
    fn does(&self, does: &Does) -> Did {
        let ended = |ran: Result<(), String>| match ran {
            Ok(()) => Did::Done,
            Err(_) if (self.writer.stopped)() => Did::Not(STOPPED.to_owned()),
            Err(why) => Did::Not(why),
        };
        match does {
            Does::Start(it) => self.starts(it),
            Does::Hook(hook) => {
                let files = self.writer.files;
                ended(
                    self.effects
                        .make("run a hook", |by| files.run_hook(by, hook)),
                )
            }
            Does::Tool(tool) => ended(self.effects.make("run a tool", |by| disk::run(by, tool))),
            Does::Remote(_) | Does::GoesOn => unreachable!("it's done elsewhere"),
        }
    }

    fn stands_on(&self, ground: &Ground, told: &[Told]) -> Result<(), String> {
        match ground {
            Ground::Written(thing) => {
                let is_in_it = |part: &Thing| match (part, thing) {
                    (Thing::Path(at), Thing::Checkout(all)) => at.checkout == *all,
                    _ => part == thing,
                };
                let of_it = told.iter().filter(|told| is_in_it(&told.thing));
                let mut left = of_it.filter_map(|told| match &told.became {
                    Became::Left(why) => Some(why),
                    Became::Written | Became::AlreadySo => None,
                });
                left.next()
                    .map_or(Ok(()), |why| Err(format!("{thing} was left: {why}")))
            }
            Ground::Has {
                store,
                remote,
                commit,
            } => match self.writer.remotes.has(store, remote, commit) {
                Ok(true) => Ok(()),
                Ok(false) => Err(format!(
                    "{remote} isn't known here to have {}",
                    commit.short()
                )),
                Err(e) => Err(format!(
                    "whether {remote} has {} can't be read: {e:#}",
                    commit.short()
                )),
            },
        }
    }

    /// What a run that has ended and whose file still stands owes, told in
    /// `before` once. `false` where the entry hasn't ended.
    pub(super) fn has_ended(&self, entry: &Entry, before: &mut Vec<Ended>) -> Outcome<bool> {
        if before.iter().any(|ended| ended.id == entry.id()) {
            return Ok(true);
        }
        let its_file_says = entry.ended.is_some();
        let kept = match self.kept(entry) {
            Err(why) if !its_file_says => return Err(why),
            kept => kept.ok().flatten(),
        };
        let through = match its_file_says {
            true => Some(entry),
            false => kept.as_ref(),
        };
        let Some(through) = through else {
            return Ok(false);
        };
        let store = entry.kept_in.clone().map(StoreAt);
        let is_kept = match (store, &kept) {
            (Some(store), None) => Err(format!("{store} doesn't show it")),
            (store, _) => Ok(store),
        };
        before.extend(self.passed(through, is_kept, !its_file_says));
        Ok(true)
    }

    fn passed(
        &self,
        entry: &Entry,
        kept: Result<Option<StoreAt>, String>,
        never_began: bool,
    ) -> Option<Ended> {
        let at_work = self.writer.at_work(entry);
        if at_work == AtWork::Yes {
            return None;
        }
        let first_stays = self.forget_the_first_of(entry).err();
        let still_aside = self.asides_left_by(entry, &kept);
        let by_word = matches!(&entry.ended, Some(how) if how.way == Way::Neither);
        let deletes = self.has_a_rest(entry);
        let mut not_deleted = None;
        if deletes {
            let file = self.entries.file_of(entry.id());
            let running = self
                .effects
                .make("say that it goes on", |by| disk::hold_beside(by, &file));
            match running {
                Ok(running) => self.to_do.borrow_mut().push(ToDo {
                    id: entry.id().to_owned(),
                    entry: Some(entry.clone()),
                    afterwards: Vec::new(),
                    running,
                }),
                Err(e) => {
                    not_deleted = Some(format!(
                        "{}: what it took away isn't all deleted: {e:#}",
                        file.display()
                    ));
                }
            }
        }
        let (afterwards, file_stays) = match at_work {
            _ if deletes && !entry.owes() => (Vec::new(), not_deleted),
            _ if by_word => (entry.never_ran(), self.forget(entry.id()).err()),
            _ if !entry.owes() => (Vec::new(), self.forget(entry.id()).err()),
            AtWork::No if never_began => (entry.owed(CUT_SHORT, Did::Not), None),
            AtWork::No | AtWork::Yes => (entry.owed(CUT_SHORT, Did::Unknown), None),
            AtWork::CantTell(why) => (entry.owed(&why, Did::Unknown), Some(why)),
        };
        Some(Ended {
            afterwards,
            file_stays: file_stays.or(first_stays),
            still_aside,
            restore_points: self.restore_points_of(entry),
            ..super::ended(entry, kept)
        })
    }

    fn remove_beside(&self, id: &str) -> Result<(), String> {
        let beside = crate::liveness::beside(&self.entries.file_of(id));
        match beside.symlink_metadata() {
            Ok(_) => self.clears(&beside, "say that it's through"),
            Err(_) => Ok(()),
        }
    }

    /// Where `entry` went on, the run it goes on from is through. Whoever comes
    /// before this is done finds `entry` ended, and does it.
    pub(super) fn forget_the_first_of(&self, entry: &Entry) -> Result<(), String> {
        match &entry.goes_on_from {
            Some(first) if entry.went_on() => self.owes_nothing(first),
            _ => Ok(()),
        }
    }

    /// The entry of `id` stays only for what is still to be deleted.
    fn owes_nothing(&self, id: &str) -> Result<(), String> {
        let Some(mut entry) = self.entries.one(id).map_err(|e| format!("{e:#}"))? else {
            return Ok(());
        };
        if !self.has_more_to_delete(&entry) {
            return self.forget(id);
        }
        entry.afterwards.clear();
        self.write_over(&entry)?;
        self.remove_beside(id)
    }

    /// The entry last: while it stands, somebody comes to clear both.
    fn forget(&self, id: &str) -> Result<(), String> {
        self.remove_beside(id)?;
        self.clears(&self.entries.file_of(id), "remove the entry")
    }

    fn clears(&self, file: &Path, what: &str) -> Result<(), String> {
        self.effects
            .make(what, |by| disk::clear(by, file))
            .map_err(|e| format!("{}: {e:#}", file.display()))
    }
}

impl Working<'_, '_, '_> {
    /// What comes of the `n`th where it isn't to begin.
    fn kept_from(&self, n: usize) -> Option<Did> {
        if (self.run.writer.stopped)() {
            return Some(Did::Not(STOPPED.to_owned()));
        }
        let mut grounds = self.afterwards[n].only_if.iter();
        let why = grounds.find_map(|ground| self.run.stands_on(ground, &self.ended.told).err());
        why.map(Did::HeldBack)
    }

    fn is_over(&mut self, n: usize, did: Did, said: Said) {
        let (run, after) = (self.run, &mut self.ended.afterwards[n]);
        (after.did, after.said) = (did, said);
        if after.did == Did::Done {
            if let Some(owed) = &mut self.owed {
                owed.afterwards = self.ended.owed().map(|after| after.act.clone()).collect();
                let _ = run.write_over(owed);
            }
            let read = match &self.afterwards[n].act.does {
                Does::Hook(hook) => hook.call.reads(),
                _ => None,
            };
            if let Some(file) = read {
                let _ = run.clear_if_there(file);
            }
        }
        run.writer.watch.ends(&self.ended.afterwards[n]);
    }

    /// Send what is to go to remotes from the one at `first` on, and say how many
    /// those were. Two pushes from one store would wait for the same locks, so there
    /// one waits for the other.
    fn sends_from(&mut self, first: usize) -> usize {
        let sends = self.afterwards[first..].iter().map_while(|it| {
            let Does::Remote(send) = &it.act.does else {
                return None;
            };
            Some((send, &it.only_if[..]))
        });
        let sends: Vec<(&AtRemote, &[Ground])> = sends.collect();
        let waits_for = |(send, only_if): &(&AtRemote, &[Ground]),
                         before: &(&AtRemote, &[Ground])| {
            let store = &before.0.at.store;
            let asks =
                |ground: &Ground| matches!(ground, Ground::Has { store: of, .. } if of == store);
            send.at.store == *store || only_if.iter().any(asks)
        };
        let writer = self.run.writer;
        let at_once = match self.run.effects.sees_each() {
            true => 1,
            false => writer.sends_at_once,
        };
        let remotes = writer.remotes;
        let asks = |(send, _): &(&AtRemote, &[Ground]), by: Numbered| {
            let answer = remotes.send(&by, send);
            (by, answer)
        };
        let mut sending = Sending {
            working: self,
            first,
        };
        crate::parallel::in_turns(&sends, at_once, waits_for, asks, &mut sending);
        sends.len()
    }
}

impl Turns<Numbered, (Numbered, Answer)> for Sending<'_, '_, '_, '_> {
    fn begins(&mut self, n: usize) -> Option<Numbered> {
        let (n, working) = (self.first + n, &mut *self.working);
        if let Some(did) = working.kept_from(n) {
            working.is_over(n, did, Said::default());
            return None;
        }
        working.run.writer.watch.begins(&working.afterwards[n].act);
        Some(working.run.effects.begin("ask a remote to move a branch"))
    }

    fn ends(&mut self, n: usize, (by, answer): (Numbered, Answer)) {
        let (n, working) = (self.first + n, &mut *self.working);
        working.run.effects.end(by);
        let (did, said) = match answer {
            Ok((Answered::Yes, said)) => (Did::Done, said),
            Ok((Answered::No(why), said)) => (Did::Not(why), said),
            Ok((Answered::Nothing(why), said)) => {
                let Does::Remote(send) = &working.afterwards[n].act.does else {
                    unreachable!("only those are sent");
                };
                let remote = &send.at.remote;
                let why = format!("git ended without an answer of {remote}: {why}");
                (Did::Unknown(why), said)
            }
            Err(e) => (Did::Not(format!("{e:#}")), Said::default()),
        };
        working.is_over(n, did, said);
    }
}

impl fmt::Display for After {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (did, why) = match &self.did {
            Did::Done => return write!(f, "{}: done", self.act),
            Did::Not(why) | Did::HeldBack(why) => ("not done", why),
            Did::Unknown(why) => ("maybe not done", why),
        };
        let by_hand = &self.act.by_hand;
        let said = format!("{did}: {why}. `{by_hand}` does it, which wasn't tried here");
        write!(f, "{}: {}", self.act, address::hidden(&said))
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    mod hooks;
    #[cfg(unix)]
    mod sends;

    use super::*;
    use crate::owned_state::LedgerClaim;
    use crate::plan::afterwards::{Sent, Tool};
    use crate::plan::{planned, Draft, Plan, Planned};
    use crate::vcs::CommitId;
    use crate::whose::change::{CheckoutAt, PathAt, Thing};
    use crate::writer::effects::{SeesEach, Watch};
    use crate::writer::on_disk::sample::{git, text, ActKind, Kind, Weave};
    use crate::writer::{NotWritten, Typed};
    use std::cell::{Cell, RefCell};

    fn made(storage: &[&str]) -> (tempfile::TempDir, Weave) {
        let dir = crate::tempdir().unwrap();
        let weave = Weave::make(&dir.path().join("weave"), storage).with_remotes();
        (dir, weave)
    }

    struct Before<F: Fn(&str)>(F);

    impl<F: Fn(&str)> SeesEach for Before<F> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            (self.0)(what);
        }

        fn after(&self, _: usize) {}
    }

    fn acts_of(weave: &Weave, kinds: &[ActKind]) -> Plan {
        weave.plan(|draft| weave.sample_acts(kinds, draft))
    }

    fn write(writer: &Writer<'_>, weave: &Weave, plan: &Plan) -> Ended {
        let went = writer.write(plan, &weave.typed("write")).this;
        went.unwrap().unwrap()
    }

    fn sends(weave: &Weave, name: &str, to: Sent) -> Plan {
        weave.plan(|draft| {
            let at = weave.at_origin("a", name);
            draft.sends(at, to.clone(), None, "type it", Vec::new());
        })
    }

    fn why(ended: &Ended) -> Vec<String> {
        let owed = ended.owed().map(|after| match &after.did {
            Did::Not(why) | Did::HeldBack(why) => why.clone(),
            other => panic!("{other:?}"),
        });
        owed.collect()
    }

    #[test]
    fn what_comes_afterwards_is_done_tools_first_and_leaves_nothing() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            let plan = acts_of(&weave, ActKind::ALL);
            assert!(plan.changes().is_empty());
            let order = std::cell::RefCell::new(Vec::new());
            let watch = Before(|what: &str| order.borrow_mut().push(what.to_owned()));
            let ended = write(&weave.watched(&watch), &weave, &plan);
            assert_eq!(ended.owed().count(), 0, "{:?}", ended.afterwards);
            assert!(plan.afterwards().iter().all(|it| weave.is_done(&it.act)));
            assert_eq!(weave.ran(), ["first", "second"]);
            let order = order.into_inner();
            let at = |what: &str| order.iter().position(|one| one == what).unwrap();
            let last = |what: &str| order.iter().rposition(|one| one == what).unwrap();
            assert!(last("run a tool") < at("ask a remote to move a branch"));
            assert!(last("release") < at("run a tool"));
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
            let undoable = weave.writer().finished(&weave.store("a")).unwrap();
            assert!(undoable.is_empty(), "nothing in it can be taken back");
        }
    }

    /// Somebody pushed between the plan's look and ours, to every branch, and what
    /// they pushed was fetched here since.
    #[test]
    fn a_remote_loses_no_commit_the_plan_did_not_see() {
        let (_dir, weave) = made(&[]);
        let origin = weave.origin("a");
        let tree = git(&origin, &["rev-parse", "refs/heads/on^{tree}"]);
        let theirs = git(&origin, &["commit-tree", "-m", "theirs", &tree]);
        let watch = Before(|what: &str| {
            if what == "ask a remote to move a branch" {
                for name in ["on", "over", "made", "gone"] {
                    git(
                        &origin,
                        &["update-ref", &format!("refs/heads/{name}"), &theirs],
                    );
                }
                git(&weave.dir.join("a"), &["fetch", "-q", "origin"]);
            }
        });
        let plan = acts_of(&weave, &[ActKind::Remote]);
        let ended = write(&weave.watched(&watch), &weave, &plan);
        let told = why(&ended);
        assert_eq!(told.len(), 5, "{told:?}");
        assert!(
            told[..4].iter().all(|why| why.contains("[rejected]")),
            "{told:?}"
        );
        assert!(told[1].contains("stale info") && told[3].contains("stale info"));
        for name in ["on", "over", "made", "gone"] {
            assert_eq!(
                weave.origin_has("a", name).as_ref(),
                Some(&theirs),
                "{name}"
            );
        }
        assert!(
            told[4].contains("origin isn't known here to have"),
            "{told:?}"
        );
    }

    #[test]
    fn a_branch_said_to_go_on_is_never_rewritten() {
        let (_dir, weave) = made(&[]);
        let plan = sends(&weave, "over", Sent::OnTop(weave.commit("a", "apart")));
        let told = why(&write(&weave.writer(), &weave, &plan));
        assert!(told[0].contains("non-fast-forward"), "{told:?}");
        let three = weave.commit("a", "three").to_string();
        assert_eq!(weave.origin_has("a", "over"), Some(three));
    }

    #[test]
    fn a_copy_that_moved_since_the_plan_has_nothing_sent() {
        let (_dir, weave) = made(&[]);
        let plan = acts_of(&weave, &[ActKind::Remote]);
        let a = weave.dir.join("a");
        git(
            &a,
            &["update-ref", "refs/remotes/origin/over", "refs/x/two"],
        );
        let went = weave.writer().write(&plan, &weave.typed("write")).this;
        assert!(matches!(went, Err(NotWritten::Moved(_))), "{went:?}");
        assert!(!plan.afterwards().iter().any(|it| weave.is_done(&it.act)));
    }

    /// Git moves the copy of no branch the refspec leaves out, so what is planned
    /// next starts from an old one, or from none.
    #[test]
    fn a_branch_whose_copy_git_does_not_move_is_not_rewritten_a_second_time() {
        let (_dir, weave) = made(&[]);
        let a = weave.dir.join("a");
        let covered = "+refs/heads/on:refs/remotes/origin/on";
        git(&a, &["config", "remote.origin.fetch", covered]);
        let apart = weave.commit("a", "apart");
        let writer = weave.writer();
        let ended = write(
            &writer,
            &weave,
            &sends(&weave, "over", Sent::Over(apart.clone())),
        );
        assert_eq!(ended.owed().count(), 0);
        let copy = weave.stands("a", "refs/remotes/origin/over");
        assert_eq!(copy, Some(weave.commit("a", "three").to_string()));

        let again = sends(&weave, "over", Sent::Over(weave.commit("a", "two")));
        let told = why(&write(&writer, &weave, &again));
        assert!(told[0].contains("stale info"), "{told:?}");
        assert_eq!(weave.origin_has("a", "over"), Some(apart.to_string()));

        let made = sends(&weave, "made", Sent::OnTop(apart));
        assert_eq!(write(&writer, &weave, &made).owed().count(), 0);
        for to in [Sent::Over(weave.commit("a", "two")), Sent::Gone] {
            let now = writer.snapshot();
            let refused = planned::<CommitId>(&now, &|_, mut draft: Draft<_>| {
                let at = weave.at_origin("a", "made");
                draft.sends(at, to.clone(), None, "type it", Vec::new());
                Ok(Planned::Plan(draft))
            });
            match refused.unwrap() {
                Planned::Refused(why) => assert!(why.contains("fetch refspec"), "{why}"),
                other => panic!("{other:?}"),
            }
        }
    }

    /// The copy tells of the repository it was fetched from, and the lease holds
    /// the other one to it.
    #[test]
    fn a_remote_that_is_pushed_to_elsewhere_loses_nothing_there() {
        let (_dir, weave) = made(&[]);
        let (a, other) = (weave.dir.join("a"), weave.origin("other"));
        std::fs::create_dir(&other).unwrap();
        git(&other, &["init", "-q", "--bare", "--template="]);
        git(
            &a,
            &[
                "push",
                "-q",
                "../remotes/other",
                "refs/x/two:refs/heads/over",
            ],
        );
        git(&a, &["config", "remote.origin.pushurl", "../remotes/other"]);
        let writer = weave.writer();
        let apart = weave.commit("a", "apart");
        let told = why(&write(
            &writer,
            &weave,
            &sends(&weave, "over", Sent::Over(apart)),
        ));
        assert!(told[0].contains("stale info"), "{told:?}");
        let two = weave.commit("a", "two").to_string();
        assert_eq!(weave.origin_has("other", "over"), Some(two));

        let three = weave.commit("a", "three");
        let made = sends(&weave, "made", Sent::OnTop(three.clone()));
        assert_eq!(write(&writer, &weave, &made).owed().count(), 0);
        let copy = weave.stands("a", "refs/remotes/origin/made");
        assert_eq!(copy, Some(three.to_string()));
        assert_eq!(weave.origin_has("a", "made"), None);
    }

    /// Git moves the copy with the first answer, whatever the second one is.
    #[test]
    fn a_no_of_one_of_two_places_a_remote_is_pushed_to_is_told() {
        let (_dir, weave) = made(&[]);
        let (a, other) = (weave.dir.join("a"), weave.origin("other"));
        std::fs::create_dir(&other).unwrap();
        git(&other, &["init", "-q", "--bare", "--template="]);
        git(
            &a,
            &[
                "push",
                "-q",
                "../remotes/other",
                "refs/x/apart:refs/heads/on",
            ],
        );
        for url in ["../remotes/a", "../remotes/other"] {
            git(&a, &["remote", "set-url", "--add", "--push", "origin", url]);
        }
        let two = weave.commit("a", "two");
        let plan = sends(&weave, "on", Sent::OnTop(two.clone()));
        let told = why(&write(&weave.writer(), &weave, &plan));
        assert!(told[0].contains("[rejected]"), "{told:?}");
        let copy = weave.stands("a", "refs/remotes/origin/on");
        assert_eq!(copy, Some(two.to_string()));
    }

    #[test]
    fn a_commit_at_a_remote_is_no_other_remotes() {
        let (_dir, weave) = made(&[]);
        let a = weave.dir.join("a");
        let fetch = "+refs/heads/*:refs/remotes/origin/other/*";
        for (key, value) in [("url", "../remotes/a"), ("fetch", fetch)] {
            let key = format!("remote.origin/other.{key}");
            git(&a, &["config", &key, value]);
        }
        let copy = "refs/remotes/origin/other/on";
        git(&a, &["update-ref", copy, "refs/x/apart"]);
        let remotes = weave.writer().remotes;
        let has = |remote: &str, commit: &str| {
            let remote = crate::vcs::RemoteHandle::new(remote);
            let commit = weave.commit("a", commit);
            remotes.has(&weave.store("a"), &remote, &commit).unwrap()
        };
        assert!(has("origin/other", "apart") && !has("origin", "apart"));
        assert!(has("origin", "one") && has("origin", "three"));
        assert!(!has("origin/other", "one"));
    }

    #[test]
    fn a_tool_that_is_missing_or_fails_is_named_and_what_comes_after_it_goes_on() {
        let (_dir, weave) = made(&[]);
        let plan = weave.plan(|draft| {
            let mut missing = weave.tool("missing");
            missing.program = "no-such-tool".to_owned();
            let mut fails = weave.tool("fails");
            fails.args = vec!["no-such-command".to_owned()];
            draft.writes(weave.file("made"), text("made"));
            for tool in [missing, fails, weave.tool("last")] {
                draft.runs(tool, "type it", Vec::new());
            }
        });
        let ended = write(&weave.writer(), &weave, &plan);
        let told = why(&ended);
        assert_eq!(told.len(), 2, "{told:?}");
        assert_eq!(told[0], "no-such-tool isn't on PATH");
        assert!(told[1].starts_with("git ended with"), "{told:?}");
        assert_eq!(weave.ran(), ["last"]);
        let said = ended.owed().next().unwrap().to_string();
        assert!(
            said.contains("not done") && said.contains("`type it`"),
            "{said}"
        );

        assert_eq!(weave.entry_files().len(), 1);
        weave.writer().told(&ended).unwrap();
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn what_depends_on_a_change_that_was_left_is_not_done() {
        let (_dir, weave) = made(&[]);
        let writer = weave.writer();
        let run = writer.run();
        let of = Thing::Ref(weave.branch("a", "moves"));
        let told = |became| {
            let thing = of.clone();
            [Told {
                thing,
                became,
                blocked: None,
            }]
        };
        let asks = |of: &Thing, told: &[Told]| run.stands_on(&Ground::Written(of.clone()), told);
        assert_eq!(asks(&of, &told(Became::Written)), Ok(()));
        assert_eq!(asks(&of, &told(Became::AlreadySo)), Ok(()));
        let left = told(Became::Left("somebody was there".to_owned()));
        assert!(asks(&of, &left).unwrap_err().contains("somebody was there"));
        assert_eq!(asks(&Thing::Ref(weave.branch("a", "goes")), &left), Ok(()));

        let checkout = CheckoutAt(weave.dir.join("a"));
        let path = PathAt {
            checkout: checkout.clone(),
            path: "f".into(),
        };
        let [mut left] = left;
        left.thing = Thing::Path(path);
        assert!(asks(&Thing::Checkout(checkout), &[left]).is_err());
    }

    /// The word comes while the first tool runs, which ends by it.
    #[test]
    fn what_a_person_stops_is_named_at_once_with_all_that_comes_after_it() {
        let (_dir, weave) = made(&[]);
        let runs = Cell::new(false);
        let watch = Before(|what: &str| runs.set(runs.get() || what == "run a tool"));
        let writer = Writer {
            stopped: &|| runs.get(),
            ..weave.watched(&watch)
        };
        let plan = weave.plan(|draft| {
            let mut stopped = weave.tool("stopped");
            stopped.args = vec!["no-such-command".to_owned()];
            draft.runs(stopped, "type it", Vec::new());
            weave.sample_acts(ActKind::ALL, draft);
        });
        let ended = write(&writer, &weave, &plan);
        assert_eq!(why(&ended), vec!["it was stopped"; plan.afterwards().len()]);
        assert!(!plan.afterwards().iter().any(|it| {
            let Does::Tool(tool) = &it.act.does else {
                return weave.is_done(&it.act);
            };
            weave.ran().contains(tool.args.last().unwrap())
        }));
    }

    const AGAIN: &str = "type all of it again";

    fn goes_on_after(weave: &Weave, tools: &[Tool]) -> Plan {
        weave.plan(|draft| {
            draft.goes_on(AGAIN);
            draft.writes(weave.file("made"), text("made"));
            for tool in tools {
                draft.runs(tool.clone(), AGAIN, Vec::new());
            }
        })
    }

    fn between(weave: &Weave) -> GoesOn {
        let plan = goes_on_after(weave, &[weave.tool("first")]);
        let went = weave.writer().write(&plan, &weave.typed("write"));
        assert_eq!(went.this.unwrap().unwrap().owed().count(), 0);
        went.goes_on.unwrap()
    }

    fn goes_on_from(weave: &Weave, goes_on: &GoesOn) -> Typed {
        Typed {
            goes_on_from: Some(goes_on.id().to_owned()),
            ..weave.typed("write")
        }
    }

    /// What the next command names, which is then told to the person.
    fn named_next(weave: &Weave) -> Vec<String> {
        let writer = weave.writer();
        let went = weave.next(&writer);
        assert!(went.this.unwrap().is_some());
        let named = went.before.iter().flat_map(Ended::owed);
        let named = named.map(ToString::to_string).collect();
        went.before
            .iter()
            .for_each(|ended| writer.told(ended).unwrap());
        named
    }

    fn only_the_rest_is_named(weave: &Weave) {
        let named = named_next(weave);
        assert_eq!(named.len(), 1, "{named:?}");
        assert!(named[0].starts_with("go on with the rest of the command: "));
        assert!(named[0].contains(AGAIN), "{named:?}");
        assert_eq!(named_next(weave), Vec::<String>::new());
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn the_commands_next_step_is_its_own_and_nobody_names_it_while_it_is_at_work() {
        let (_dir, weave) = made(&[]);
        let goes_on = between(&weave);
        assert_eq!(weave.ran(), ["first"]);
        for _ in 0..2 {
            assert_eq!(named_next(&weave), Vec::<String>::new());
        }
        assert!(weave.writer().open().unwrap().entries.is_empty());
        assert_eq!(weave.entry_files().len(), 1);
        drop(goes_on);
        only_the_rest_is_named(&weave);
        assert_eq!(weave.ran(), ["first"]);
    }

    #[test]
    fn a_second_step_that_is_written_ends_the_first_with_it() {
        let (_dir, weave) = made(&[]);
        let goes_on = between(&weave);
        let plan = acts_of(&weave, ActKind::ALL);
        let went = weave.writer().write(&plan, &goes_on_from(&weave, &goes_on));
        assert!(went.before.is_empty(), "{:?}", went.before);
        assert_eq!(went.this.unwrap().unwrap().owed().count(), 0);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        drop(goes_on);
        assert_eq!(named_next(&weave), Vec::<String>::new());
    }

    /// Of each kind of thing that lies aside until it's deleted: what is done to it,
    /// and where it lay.
    fn takes_away(kind: Kind) -> (&'static str, &'static str) {
        match kind {
            Kind::Clone => ("delete the clone", "old/goes"),
            Kind::Folder => ("delete what stood at a root", "old/copied"),
            Kind::Linked => ("delete the checkout", "old/leaves"),
            other => panic!("{other:?}"),
        }
    }

    fn goes_on_once_it_is_gone(weave: &Weave, kind: Kind) -> Plan {
        weave.plan(|draft| {
            draft.goes_on(AGAIN);
            weave.sample(&[kind], draft);
            draft.runs(weave.tool("first"), AGAIN, Vec::new());
        })
    }

    fn lies_aside(weave: &Weave, at: &str) -> Option<PathBuf> {
        let mut lie = weave.asides().into_iter().map(|aside| aside.join(at));
        lie.find(|lies| lies.exists())
    }

    fn goes_on_with(weave: &Weave, goes_on: &GoesOn) {
        let plan = weave.plan_of_all(&[Kind::File]);
        let went = weave.writer().write(&plan, &goes_on_from(weave, goes_on));
        assert!(went.before.is_empty(), "{:?}", went.before);
        went.this.unwrap().unwrap();
    }

    #[test]
    fn what_the_first_step_took_away_is_deleted_before_the_command_goes_on() {
        for kind in [Kind::Clone, Kind::Folder, Kind::Linked] {
            let (_dir, weave) = made(&[]);
            let (deletes, at) = takes_away(kind);
            let order = RefCell::new(Vec::new());
            let watch = Before(|what: &str| order.borrow_mut().push(what.to_owned()));
            let plan = goes_on_once_it_is_gone(&weave, kind);
            let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
            let goes_on = went.goes_on.unwrap();
            assert_eq!(lies_aside(&weave, at), None);
            assert_eq!(weave.asides(), Vec::<PathBuf>::new());
            let order = order.into_inner();
            let at = |what: &str| order.iter().position(|one| one == what).unwrap();
            assert!(at("run a tool") < at(deletes), "{order:?}");
            goes_on_with(&weave, &goes_on);
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn what_somebody_changed_as_it_lay_aside_is_told_of_and_the_first_step_ends_all_the_same() {
        for kind in [Kind::Clone, Kind::Folder, Kind::Linked] {
            let (_dir, weave) = made(&[]);
            let (_, at) = takes_away(kind);
            let watch = Before(|what: &str| {
                if what == "run a tool" {
                    let lies = lies_aside(&weave, at).unwrap();
                    std::fs::write(lies.join("theirs"), "theirs").unwrap();
                }
            });
            let plan = goes_on_once_it_is_gone(&weave, kind);
            let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
            let lies = lies_aside(&weave, at).unwrap();
            let aside = went.this.unwrap().unwrap().still_aside;
            assert_eq!(aside, std::slice::from_ref(&lies));
            goes_on_with(&weave, &went.goes_on.unwrap());
            assert_eq!(weave.entry_files(), Vec::<PathBuf>::new(), "{kind:?}");
            assert_eq!(std::fs::read(lies.join("theirs")).unwrap(), b"theirs");
        }
    }

    #[cfg(unix)]
    #[test]
    fn what_could_not_all_be_deleted_is_deleted_by_the_next_command_and_the_rest_not_named() {
        use std::os::unix::fs::PermissionsExt;
        for kind in [Kind::Clone, Kind::Folder, Kind::Linked] {
            let (_dir, weave) = made(&[]);
            let (deletes, at) = takes_away(kind);
            let at = &at.replace("old/", "going/");
            let mode = |at: &Path, mode| {
                std::fs::set_permissions(at, std::fs::Permissions::from_mode(mode)).unwrap();
            };
            let closed = RefCell::new(None);
            let watch = Before(|what: &str| {
                if what == deletes {
                    let lies = lies_aside(&weave, at).unwrap();
                    mode(lies.parent().unwrap(), 0o500);
                    closed.replace(Some(lies));
                }
            });
            let plan = goes_on_once_it_is_gone(&weave, kind);
            let went = weave.watched(&watch).write(&plan, &weave.typed("write"));
            let lies = closed.take().unwrap();
            mode(lies.parent().unwrap(), 0o700);
            if !lies.exists() {
                return crate::report_skip("this user deletes in a folder closed to writing");
            }
            let why = went.this.unwrap().unwrap().file_stays.unwrap();
            assert!(why.contains(lies.to_str().unwrap()), "{why}");
            goes_on_with(&weave, &went.goes_on.unwrap());
            assert_eq!(weave.entry_files().len(), 1, "{kind:?}");
            assert_eq!(named_next(&weave), Vec::<String>::new());
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
    }

    #[test]
    fn a_second_step_that_writes_nothing_leaves_the_first_to_be_named() {
        type Answer = fn(&Weave, Draft<CommitId>) -> Planned<Draft<CommitId>>;
        let answers: [Answer; 3] = [
            |_, _| Planned::Refused("not so".to_owned()),
            |_, _| Planned::Questions(Vec::new()),
            |weave, mut draft| {
                draft.moves(weave.branch("a", "goes"), None);
                Planned::Plan(draft)
            },
        ];
        for (n, answer) in answers.into_iter().enumerate() {
            let (_dir, weave) = made(&[]);
            let goes_on = between(&weave);
            let is_asked = Cell::new(0);
            let stopped = || {
                is_asked.set(is_asked.get() + 1);
                true
            };
            let writer = Writer {
                stopped: &stopped,
                ..weave.writer()
            };
            let typed = goes_on_from(&weave, &goes_on);
            let went = writer.write_planned(&|_, draft| Ok(answer(&weave, draft)), &typed);
            assert!(went.before.is_empty(), "{n}");
            assert!(!matches!(went.this, Ok(Planned::Plan(_))), "{n}");
            assert_eq!(is_asked.get() > 0, n == 2);
            assert_eq!(named_next(&weave), Vec::<String>::new(), "{n}");
            drop(goes_on);
            only_the_rest_is_named(&weave);
        }
    }

    #[test]
    fn a_command_that_says_it_is_through_owes_nothing() {
        let (_dir, weave) = made(&[]);
        let goes_on = between(&weave);
        weave.writer().through(goes_on).unwrap();
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        assert_eq!(named_next(&weave), Vec::<String>::new());
    }

    #[test]
    fn a_tool_that_fails_does_not_keep_the_command_from_going_on() {
        let (_dir, weave) = made(&[]);
        let mut missing = weave.tool("missing");
        missing.program = "no-such-tool".to_owned();
        let writer = weave.writer();
        let plan = goes_on_after(&weave, &[missing]);
        let went = writer.write(&plan, &weave.typed("write"));
        let ended = went.this.unwrap().unwrap();
        assert_eq!(why(&ended), ["no-such-tool isn't on PATH"]);
        writer.told(&ended).unwrap();
        drop(went.goes_on.unwrap());
        let named = named_next(&weave);
        assert_eq!(
            named.len(),
            2,
            "telling of the tool forgot the rest: {named:?}"
        );
    }

    #[test]
    fn a_command_that_is_stopped_does_not_go_on() {
        let (_dir, weave) = made(&[]);
        let runs = Cell::new(false);
        let watch = Before(|what: &str| runs.set(runs.get() || what == "run a tool"));
        let writer = Writer {
            stopped: &|| runs.get(),
            ..weave.watched(&watch)
        };
        let plan = goes_on_after(&weave, &[weave.tool("first")]);
        let went = writer.write(&plan, &weave.typed("write"));
        assert!(went.goes_on.is_none());
        let ended = went.this.unwrap().unwrap();
        assert_eq!(why(&ended), ["it was stopped"]);
        writer.told(&ended).unwrap();
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    #[test]
    fn tools_alone_run_under_no_entry_and_the_answer_says_how_each_ended() {
        let (_dir, weave) = made(&[]);
        let mut missing = weave.tool("missing");
        missing.program = "no-such-tool".to_owned();
        let plan = weave.plan(|draft| {
            draft.goes_on(AGAIN);
            draft.runs(missing.clone(), AGAIN, Vec::new());
            draft.runs(weave.tool("first"), AGAIN, Vec::new());
        });
        let effects = RefCell::new(Vec::new());
        let watch = Before(|what: &str| {
            effects.borrow_mut().push(what.to_owned());
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new(), "{what}");
        });
        let writer = weave.watched(&watch);
        let went = writer.write(&plan, &weave.typed("write"));
        let ended = went.this.unwrap().unwrap();
        assert_eq!((&ended.kept, &ended.file_stays), (&Ok(None), &None));
        assert_eq!(why(&ended), ["no-such-tool isn't on PATH"]);
        assert_eq!(ended.afterwards.len(), 2);
        assert_eq!(weave.ran(), ["first"]);
        writer.told(&ended).unwrap();
        let effects = effects.into_inner();
        assert!(!effects.contains(&"claim".to_owned()), "{effects:?}");
        assert!(
            !effects.contains(&"write the entry".to_owned()),
            "{effects:?}"
        );

        goes_on_with(&weave, &went.goes_on.unwrap());
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        assert_eq!(named_next(&weave), Vec::<String>::new());
    }

    #[test]
    fn a_rest_that_only_runs_tools_ends_the_first_step_before_they_run() {
        let (_dir, weave) = made(&[]);
        let goes_on = between(&weave);
        let stood = RefCell::new(Vec::new());
        let watch = Before(|what: &str| {
            if what == "run a tool" {
                stood.borrow_mut().push(weave.entry_files().len());
            }
        });
        let plan = weave.plan(|draft| draft.runs(weave.tool("rest"), AGAIN, Vec::new()));
        let typed = goes_on_from(&weave, &goes_on);
        let went = weave.watched(&watch).write(&plan, &typed);
        assert!(went.before.is_empty(), "{:?}", went.before);
        assert_eq!(went.this.unwrap().unwrap().owed().count(), 0);
        assert_eq!(stood.into_inner(), [0]);
        drop(goes_on);
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        assert_eq!(named_next(&weave), Vec::<String>::new());
    }

    #[test]
    fn a_tool_does_not_run_where_what_the_plan_looked_at_has_moved() {
        let (_dir, weave) = made(&[]);
        let moves = weave.branch("a", "moves");
        let plan = planned(&weave.writer().snapshot(), &|now, mut draft| {
            now.tip(&moves)?;
            draft.runs(weave.tool("first"), AGAIN, Vec::new());
            Ok(Planned::<Draft<CommitId>>::Plan(draft))
        });
        let Planned::Plan(plan) = plan.unwrap() else {
            panic!("it's a plan");
        };
        git(
            &weave.dir.join("a"),
            &["update-ref", "refs/heads/moves", "refs/x/apart"],
        );
        let went = weave.writer().write(&plan, &weave.typed("write"));
        assert!(
            matches!(went.this, Err(NotWritten::Moved(_))),
            "{:?}",
            went.this
        );
        assert_eq!(weave.ran(), Vec::<String>::new());
        assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
    }

    /// As a caller holds what is its own while the writer works.
    struct Holds<'w> {
        weave: &'w Weave,
        /// Whether what runs then stands in an entry.
        entered: bool,
        claim: RefCell<Option<LedgerClaim>>,
        let_go: Cell<usize>,
        came: RefCell<Vec<String>>,
    }

    impl<'w> Holds<'w> {
        fn of(weave: &'w Weave, plan: &Plan) -> Self {
            Self {
                weave,
                entered: !plan.writes_no_entry(),
                claim: RefCell::new(Some(LedgerClaim::acquire(&weave.dir).unwrap())),
                let_go: Cell::new(0),
                came: RefCell::default(),
            }
        }
    }

    impl Watch for Holds<'_> {
        fn before(&self, _: usize, what: &str, _: &[u32]) {
            let is_act = ["run a tool", "ask a remote to move a branch"].contains(&what);
            if is_act && self.let_go.get() == 1 && self.came.borrow().is_empty() {
                drop(LedgerClaim::acquire(&self.weave.dir).unwrap());
                self.came.replace(named_next(self.weave));
                self.came.borrow_mut().push("another wrote".to_owned());
            }
        }

        fn after(&self, _: usize) {}

        fn let_go(&self) {
            self.let_go.set(self.let_go.get() + 1);
            let left = self.weave.left_by_rwv();
            let is_claim = |file: &&PathBuf| file.ends_with(crate::writer::CLAIM);
            assert_eq!(left.iter().find(is_claim), None);
            let entries = self.weave.entry_files().into_iter();
            let entries = entries.map(|file| std::fs::read_to_string(file).unwrap());
            let entries: Vec<_> = entries.collect();
            assert_eq!(entries.len(), usize::from(self.entered));
            let says_so = |entry: &String| entry.contains("\"way\": \"on\"");
            assert!(entries.iter().all(says_so), "{entries:?}");
            assert_eq!(self.weave.ran(), Vec::<String>::new());
            self.claim.take();
        }

        fn sees_each(&self) -> bool {
            true
        }
    }

    #[test]
    fn a_caller_is_told_once_when_all_is_let_go_and_others_write_while_a_tool_runs() {
        let plans: [fn(&Weave) -> Plan; 3] = [
            |weave| acts_of(weave, &[ActKind::Tool]),
            |weave| acts_of(weave, &[ActKind::Remote]),
            |weave| goes_on_after(weave, &[weave.tool("first"), weave.tool("second")]),
        ];
        for (n, plan) in plans.into_iter().enumerate() {
            let (_dir, weave) = made(&[]);
            let plan = plan(&weave);
            let holds = Holds::of(&weave, &plan);
            let went = weave.watched(&holds).write(&plan, &weave.typed("write"));
            assert_eq!(went.this.unwrap().unwrap().owed().count(), 0, "{n}");
            assert_eq!(holds.let_go.get(), 1, "{n}");
            assert_eq!(holds.came.into_inner(), ["another wrote"], "{n}");
        }
    }

    #[test]
    fn a_caller_is_told_nothing_where_nothing_comes_afterwards() {
        for kinds in [&[Kind::File][..], &[Kind::Clone], &[]] {
            let (_dir, weave) = made(&[]);
            let plan = weave.plan_of_all(kinds);
            let holds = Holds::of(&weave, &plan);
            let went = weave.watched(&holds).write(&plan, &weave.typed("write"));
            assert_eq!(went.this.unwrap().is_some(), !kinds.is_empty());
            assert_eq!(holds.let_go.get(), 0, "{kinds:?}");
        }
    }

    /// Else a kill among them would leave some that nobody ever names.
    #[test]
    fn nothing_is_done_afterwards_that_cannot_be_noted_first() {
        let (_dir, weave) = made(&[]);
        let beside = || crate::liveness::beside(&weave.entry_files()[0]);
        let watch = Before(|what: &str| {
            if what == "say that it goes on" {
                std::fs::create_dir(beside()).unwrap();
            }
        });
        let plan = acts_of(&weave, ActKind::ALL);
        let ended = write(&weave.watched(&watch), &weave, &plan);
        let told = why(&ended);
        assert_eq!(told.len(), plan.afterwards().len());
        assert!(
            told.iter().all(|why| why.contains("can't be noted")),
            "{told:?}"
        );
        assert!(!plan.afterwards().iter().any(|it| weave.is_done(&it.act)));
        std::fs::remove_dir(beside()).unwrap();
        let named = weave.next(&weave.writer()).before;
        assert_eq!(named[0].owed().count(), plan.afterwards().len());
    }

    /// The branch goes with the log of its copy, and nothing else had the commit.
    /// It's held in the store it's lost from, whichever keeps the entry.
    #[test]
    fn a_commit_a_remote_lost_can_still_be_had_here() {
        for storage in crate::git::ref_storages() {
            let (_dir, weave) = made(storage);
            for clone in ["a", "b"] {
                let at = weave.dir.join(clone);
                let tree = git(&at, &["rev-parse", "refs/x/one^{tree}"]);
                let only = git(&at, &["commit-tree", "-m", "only there", &tree]);
                let push = format!("{only}:refs/heads/lone");
                git(&at, &["push", "-q", "origin", &push]);
                let plan = weave.plan(|draft| {
                    let lone = weave.at_origin(clone, "lone");
                    draft.sends(lone, Sent::Gone, None, "type it", Vec::new());
                });
                let ended = write(&weave.writer(), &weave, &plan);
                assert_eq!(ended.owed().count(), 0);
                assert_eq!(weave.origin_has(clone, "lone"), None);
                assert_eq!(weave.stands(clone, "refs/remotes/origin/lone"), None);
                git(&at, &["gc", "-q", "--prune=now"]);
                git(&at, &["cat-file", "-e", &only]);
            }
        }
    }
}
