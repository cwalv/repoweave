//! The removal of a workweave as one plan the writer writes: everything here in one,
//! then its branches at the remotes.

use super::*;
use crate::deletion::{BranchAnswers, Request, Rule, Taken};
use crate::open_entries::tell_stays;
use crate::plan::linked::Going;
use crate::plan::records::GoingRecord;
use crate::plan::snapshot::{said as said_unread, Snapshot};
use crate::plan::{clones::GoingWhole, Bytes, Commit, Content, Draft, FileAt, Left};
use crate::setter::{keeps, restore_point_of};
use crate::state_file::OwnFile;
use crate::vcs::{BackupName, BackupSource, CommitId, HeldBy};
use crate::whose::change::{EntryAt, RecordAt, Thing};
use crate::whose::facts::{Facts, GoneRecord, RootEntry, Unread};
use crate::whose::{Kept, Noted, Persons};
use crate::workspace::WorkweaveMarker;
use crate::workweave_index::IndexHeld;
use crate::writer::{Became, Ended, Typed};
use std::cell::{Cell, RefCell};

/// Take the workweave away with all that is in it, or leave all of it as it stands.
pub(crate) fn take_away(goes: &Goes) -> anyhow::Result<End> {
    let run = Run {
        goes,
        vcs: project_vcs(),
        roots: goes.roots(),
        answered: Answered::default(),
        of_branches: RefCell::default(),
    };
    if goes.remote_deletes.any() {
        if let Err(held) = run.asks_remotes() {
            return Ok(End::Left(held));
        }
    }
    let typed = run.typed()?;
    let (stops, looks) = (RefCell::new(None), Cell::new(0));
    let look = |claim: &IndexHeld, asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
        let looked = match looks.replace(looks.get() + 1) {
            0 => Ok(()),
            _ => run.refuses_what_came_since(),
        };
        let looked = looked.and_then(|()| run.looks(claim, asking, draft));
        // Refused, and not planned as nothing: that would rest on all that was asked.
        looked.map_err(|(stop, why)| {
            stops.replace(Some(stop));
            why
        })
    };
    loop {
        stops.take();
        looks.set(0);
        let written = IndexHeld::written(goes.primary, goes.project, &typed, &look);
        let held = match (written, stops.take()) {
            (Ok(written), _) => return run.ends(written.came, written.ended).map(End::Gone),
            (Err(_), Some(Stop::WaitsForRemotes)) => run.asks_remotes().err(),
            (Err(held), Some(Stop::Held(by))) => match goes.landing {
                // A landing says beforehand what it will leave, and this came after that.
                Landing::Done(_) if looks.get() > 1 => return Err(goes.changed(&by)),
                _ => Some(held),
            },
            (Err(failed), None) => return Err(failed),
        };
        if let Some(held) = held {
            return Ok(End::Left(held));
        }
    }
}

struct Run<'r> {
    goes: &'r Goes<'r>,
    vcs: Box<dyn Vcs>,
    roots: (RootAt, RootAt),
    answered: Answered,
    of_branches: RefCell<Option<BranchAnswers>>,
}

/// Why nothing was planned.
enum Stop {
    /// By these, where it was judged.
    Held(Vec<String>),
    /// Nobody waits for one while others wait for this run.
    WaitsForRemotes,
}

type Looked<'r> = Result<Takes<'r>, (Stop, anyhow::Error)>;

fn waits_for_remotes() -> (Stop, anyhow::Error) {
    let why = "a remote is to be asked first";
    let why = crate::untokened!(InternalInvariant, "{why}");
    (Stop::WaitsForRemotes, why)
}

/// What the plan takes away, to be told once it's written.
#[derive(Default)]
struct Takes<'r> {
    of_each: Vec<(PathBuf, Discarded)>,
    of_all: Vec<String>,
    /// What each record of a checkout holds whose folder is gone.
    records: Vec<(CheckoutAt, GoneRecord)>,
    /// Each made out of this one, with what it's made out of from now on.
    children: Vec<(crate::manifest::WorkweaveId, PathBuf, PathBuf)>,
    branches: Option<(Rule<'r>, Taken)>,
    /// The restore points that the draft has by now.
    kept: BTreeSet<BackupName>,
    /// Whether an operation of its may hold claims and leases, which no plan has. A
    /// landing ends its own.
    may_hold_elsewhere: bool,
}

/// Everything that goes as it was before any of it was judged.
struct There {
    checkouts: Vec<Result<ThereAt, Unread>>,
    entries: Vec<(EntryAt, Result<Entry, Unread>)>,
}

/// What was judged, and what goes as it was before that.
struct Seen {
    all: Judged,
    there: There,
    feature: Option<(BranchName, BranchName)>,
    lost_operation: bool,
}

enum ThereAt {
    Checkout(Going),
    Nothing(GoingRecord),
}

enum Entry {
    File(FileAt),
    Whole(GoingWhole),
}

fn unread(why: Unread) -> anyhow::Error {
    crate::untokened!(EnvironmentPassthrough, "{}", said_unread(&why))
}

fn stands_at(at: &Path) -> bool {
    at.symlink_metadata().is_ok()
}

impl<'r> Run<'r> {
    fn typed(&self) -> anyhow::Result<Typed> {
        let goes = self.goes;
        let home = project_dir(goes.primary, goes.project);
        let (verb, args) = match goes.landing {
            Landing::None => {
                let project = ["--project".to_owned(), goes.project.to_string()];
                let mut args = vec![goes.name.to_string()];
                args.extend(project);
                args.extend(goes.discards.given().into_iter().map(str::to_owned));
                let deletes = goes.remote_deletes;
                args.extend(deletes.landed.then(|| "--delete-remote".to_owned()));
                for repo in &deletes.unlanded {
                    args.extend(["--delete-remote-unlanded".to_owned(), repo.to_string()]);
                }
                ("workweave delete", args)
            }
            Landing::NotBegun | Landing::Done(_) => ("land", vec!["--retire".to_owned()]),
        };
        Ok(Typed {
            verb: verb.to_owned(),
            args,
            workspace: goes.primary.to_path_buf(),
            kept_in: crate::whose::removal::store_at(self.vcs.as_ref(), &home)?,
            takes_back: None,
            goes_on_from: goes.goes_on_from.map(str::to_owned),
        })
    }

    fn asked(&self, feature: Option<(BranchName, BranchName)>) -> Asked<'_> {
        let vcs = self.vcs.as_ref();
        self.goes
            .asked(vcs, &self.roots, feature, Some(&self.answered))
    }

    /// The branch that goes with it, and the one that this lands into.
    fn feature(&self) -> anyhow::Result<Option<(BranchName, BranchName)>> {
        let goes = self.goes;
        let feature = standing_feature_of(goes.views, goes.primary, goes.project, goes.dir)?;
        Ok(feature.map(|(branch, recorded)| match goes.landing {
            Landing::Done(into) => (branch, into.clone()),
            Landing::None | Landing::NotBegun => (branch, recorded),
        }))
    }

    fn rule(
        &self,
        (branch, target): (BranchName, BranchName),
        plan: &Removal,
    ) -> anyhow::Result<Rule<'r>> {
        let goes = self.goes;
        let request = Request {
            primary: goes.primary,
            project: goes.project,
            branch,
            target,
            discard_unlanded: goes.discards.unlanded,
            remote_deletes: goes.remote_deletes,
            verb: match goes.landing {
                Landing::None => "workweave delete",
                Landing::NotBegun | Landing::Done(_) => "land",
            },
        };
        Rule::over(goes.views, request, plan)
    }

    /// A lost operation ends with its workweave, whatever of it is missing, and nobody
    /// is asked about a folder that rwv was taking away.
    fn judged(&self, plan: Removal, facts: Facts, is_lost: bool) -> Judged {
        let mut words = plan.words(&self.goes.discards.said(), &facts);
        let is_meant = |goes: &&CheckoutGoes| is_lost || self.was_cut_short(&goes.at);
        let meant = plan.checkouts.iter().filter(is_meant);
        let meant = meant.map(|goes| RecordAt::Checkout(goes.at.clone()));
        words.records.extend(meant);
        Judged::of(plan, facts, words)
    }

    /// Whether a kill cut short what another verb was doing to the checkout as a whole.
    fn was_cut_short(&self, at: &CheckoutAt) -> bool {
        let clone = self.vcs.open_store(&self.goes.clone_of(at));
        let writes = clone.and_then(|clone| clone.linked_writes());
        writes.is_ok_and(|writes| cut_short_at(&writes, &at.0).is_some())
    }

    /// Ask the remotes all that the judging may want of them, once nothing else holds
    /// the workweave.
    fn asks_remotes(&self) -> anyhow::Result<()> {
        let views = self.goes.views;
        views.waited();
        self.answered.may_wait.set(true);
        let lost_operation = self.lost_operation(self.goes.dir.exists())?;
        let feature = self.feature()?;
        let asked = self.asked(feature.clone());
        let plan = Removal::planned(views, &asked)?;
        let facts = plan.facts(views, &asked);
        self.answered.may_wait.set(false);
        let judged = self.judged(plan, facts, lost_operation);
        self.goes.refuse_held(&judged)?;
        if let Some(feature) = feature {
            let rule = self.rule(feature, &judged.plan)?;
            if rule.waits_for_remotes(&judged) {
                let answers = rule.asks(views)?;
                self.of_branches.replace(Some(answers));
            }
        }
        Ok(())
    }

    /// A word that lets something go for good is for what was there when the person
    /// said it, and not for what came since.
    fn refuses_what_came_since(&self) -> Result<(), (Stop, anyhow::Error)> {
        let Discards {
            unpublished,
            unrecognized,
            ..
        } = self.goes.discards;
        if unpublished.is_none() && unrecognized.is_none() {
            return Ok(());
        }
        let why = crate::refusal::refusal(
            RefusalKind::ChangedSinceJudged,
            format!(
                "something in {} changed while this ran, and what goes by these words goes for \
                 good. Nothing was removed; `{}` does it as it stands now",
                self.goes.dir.display(),
                self.goes.again(&[])
            ),
        );
        Err((Stop::Held(Vec::new()), why))
    }

    /// Have `draft` take all of it away. What goes is asked for first and judged after
    /// that, so that whatever comes in between is seen by the writer.
    fn looks(
        &self,
        claim: &IndexHeld,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
    ) -> Looked<'r> {
        let held = |why| (Stop::Held(Vec::new()), why);
        let judged = self.judges(asking).map_err(held)?;
        if self.answered.lacked_any() {
            return Err(waits_for_remotes());
        }
        let by = |why| (Stop::Held(self.goes.held_by(&judged.all)), why);
        self.goes.refuse_held(&judged.all).map_err(by)?;
        let rule = self.ruled(&judged, asking)?;
        let takes = self.takes(claim, asking, draft, judged, rule);
        takes.map_err(held)
    }

    fn judges(&self, asking: &Snapshot<'_>) -> anyhow::Result<Seen> {
        let goes = self.goes;
        let (views, dir) = (goes.views, goes.dir);
        views.waited();
        let stands = dir.exists();
        if stands {
            let what = format!("workweave `{}`", goes.name);
            refuse_closed(dir, &what, &goes.again(&[]))?;
        }
        if let Landing::Done(_) = goes.landing {
            let primary = CanonicalPath::of(goes.primary);
            refuse_a_linked_workweave(goes.primary, goes.project, goes.name)?;
            crate::workspace::require_agreement(views, &primary, goes.project, dir)?;
        }
        let lost_operation = self.lost_operation(stands)?;
        let feature = self.feature()?;
        let asked = self.asked(feature.clone());
        let told = self.of_branches.borrow();
        let gone = told.as_ref().map(|told| told.gone.clone());
        let plan = Removal::planned_without(views, &asked, gone.unwrap_or_default())?;
        let there = self.asks(asking, &plan, &asked.tool_outputs())?;
        let facts = plan.facts(views, &asked);
        Ok(Seen {
            all: self.judged(plan, facts, lost_operation),
            there,
            feature,
            lost_operation,
        })
    }

    /// The rule that the branches go by.
    fn ruled(
        &self,
        Seen { all, feature, .. }: &Seen,
        asking: &Snapshot<'_>,
    ) -> Result<Option<Rule<'r>>, (Stop, anyhow::Error)> {
        let held = |why| (Stop::Held(Vec::new()), why);
        let Some(feature) = feature else {
            return Ok(None);
        };
        let mut rule = self.rule(feature.clone(), &all.plan).map_err(held)?;
        match self.of_branches.borrow().clone() {
            Some(told) => rule.was_told(told),
            None if rule.waits_for_remotes(all) => return Err(waits_for_remotes()),
            None => {}
        }
        rule.refuse_moved(&all.plan, asking).map_err(held)?;
        Ok(Some(rule))
    }

    fn takes(
        &self,
        claim: &IndexHeld,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        seen: Seen,
        rule: Option<Rule<'r>>,
    ) -> anyhow::Result<Takes<'r>> {
        let goes = self.goes;
        draft.goes_back_where_cut_short();
        let Seen {
            all: judged,
            there,
            feature,
            lost_operation,
        } = seen;
        let mut takes = Takes {
            may_hold_elsewhere: matches!(goes.landing, Landing::None)
                && (lost_operation || !stands_at(goes.dir)),
            ..Takes::default()
        };
        if goes.discards.unpublished.is_some() && judged.asked_of_remotes() {
            takes.of_all.push(
                "what a remote elsewhere has of the repositories inside is told as last fetched"
                    .to_owned(),
            );
        }
        let is_missing = |goes: &CheckoutGoes| !stands_at(&goes.at.0);
        if lost_operation && judged.plan.checkouts.iter().any(is_missing) {
            takes.of_all.push(
                "the record of a missing folder went unasked, as this ends the operation that \
                 stood here, too"
                    .to_owned(),
            );
        }
        for (checkout, there) in judged.plan.checkouts.iter().zip(there.checkouts) {
            let there = there.map_err(unread)?;
            self.takes_checkout(draft, &judged, checkout, there, &mut takes)?;
        }
        self.takes_entries(draft, &judged, there.entries, &mut takes)?;
        if goes.dir.exists() {
            draft.takes_root_away(RootAt(goes.dir.to_path_buf()));
        }
        self.leads_notes(claim, asking, draft, feature.as_ref(), &mut takes)?;
        takes.branches = match rule {
            Some(rule) => {
                let taken = rule.takes(goes.views, asking, draft, &judged)?;
                Some((rule, taken))
            }
            None => None,
        };
        step_out_of(goes.dir);
        Ok(takes)
    }

    /// An operation that is open in it is refused whatever is let go, except one whose
    /// project checkout is gone: `abort` can't restore that, so this ends it.
    fn lost_operation(&self, stands: bool) -> anyhow::Result<bool> {
        let dir = self.goes.dir;
        if !(stands && matches!(self.goes.landing, Landing::None)) {
            return Ok(false);
        }
        let lost = operation_lost_its_project_checkout(dir)?.is_some();
        if !lost {
            crate::op_state::check_no_op_in_progress(&[dir])?;
        }
        Ok(lost)
    }

    fn asks(
        &self,
        asking: &Snapshot<'_>,
        plan: &Removal,
        outputs: &BTreeSet<String>,
    ) -> anyhow::Result<There> {
        let dir = self.goes.dir;
        let looks = |asking: &Snapshot<'_>, goes: &CheckoutGoes| match stands_at(&goes.at.0) {
            true => asking
                .checkout_that_goes(&goes.at, &goes.of, outputs)
                .map(ThereAt::Checkout),
            false => asking
                .record_that_goes(&goes.at, &goes.of)
                .map(ThereAt::Nothing),
        };
        let checkouts = || plan.checkouts.iter();
        asking.asks_ahead(
            checkouts().map(|goes| (goes.of.clone(), goes)),
            |asking, all| all.iter().for_each(|goes| drop(looks(asking, goes))),
        );
        let checkouts: Vec<_> = checkouts().map(|goes| looks(asking, goes)).collect();
        if !stands_at(dir) {
            let entries = Vec::new();
            return Ok(There { checkouts, entries });
        }
        let going = checkouts.iter().filter_map(|there| match there {
            Ok(ThereAt::Checkout(going)) => Some(going),
            _ => None,
        });
        let going: Vec<&Going> = going.collect();
        let root = RootAt(dir.to_path_buf());
        let mut entries = Vec::new();
        for (name, entry) in &plan.entries {
            let at = dir.join(crate::path_spelling::native_relative(name));
            // A checkout goes as one, and what is above one goes with the last in it.
            let mut checkouts = plan.checkouts.iter();
            if checkouts.any(|goes| goes.at.0.strip_prefix(&at).is_ok()) {
                continue;
            }
            let held_by = match entry {
                RootEntry::Disposable | RootEntry::ToolOutput => HeldBy::Repositories,
                _ => HeldBy::AnythingInIt,
            };
            let entry = EntryAt {
                root: root.clone(),
                name: name.clone(),
            };
            let there = self.asks_entry(asking, &entry, &at, held_by, (outputs, &going));
            entries.push((entry, there));
        }
        Ok(There { checkouts, entries })
    }

    fn asks_entry(
        &self,
        asking: &Snapshot<'_>,
        entry: &EntryAt,
        at: &Path,
        held_by: HeldBy,
        (outputs, going): (&BTreeSet<String>, &[&Going]),
    ) -> Result<Entry, Unread> {
        let file = match OwnFile::try_from(at.to_path_buf()) {
            _ if crate::vcs::is_a_link(at) => Some(FileAt::AtRoot(entry.clone())),
            Ok(own) => Some(FileAt::Own(own)),
            Err(_) => None,
        };
        if let Some(file) = file {
            asking.content_of(&file)?;
            return Ok(Entry::File(file));
        }
        let clone = CheckoutAt(at.to_path_buf());
        let stands = self.vcs.untouched().stands(&clone);
        let whole = match stands {
            Ok(Stands::HomeOf { .. }) => asking.clone_that_goes(&clone, outputs, going)?,
            _ => asking.entry_that_goes(entry, held_by)?,
        };
        Ok(Entry::Whole(whole))
    }

    fn takes_checkout(
        &self,
        draft: &mut Draft<Commit>,
        judged: &Judged,
        checkout: &CheckoutGoes,
        there: ThereAt,
        takes: &mut Takes<'r>,
    ) -> anyhow::Result<()> {
        let (goes, at) = (self.goes, &checkout.at);
        let verdict = judged.checkout(checkout);
        let label = goes.label(at);
        let mut done = Discarded {
            gone: said::goes(&label, &at.0, verdict.named()),
            ..Discarded::default()
        };
        match (judged.stands(checkout), there) {
            (Some(Stands::Linked { .. }), ThereAt::Checkout(going)) => {
                let edits: Vec<Kept> = verdict.kept().iter().filter(is_an_edit).cloned().collect();
                if !edits.is_empty() {
                    let name = self.keeps_edits(draft, checkout, &edits)?;
                    let holds = said::kept(&at.0, &edits);
                    done.edits.push(goes.kept_edits(at, name.to_string(), holds));
                }
                for kept in verdict.kept() {
                    let Kept::Persons(Persons::Commit(_, commit)) = kept else {
                        continue;
                    };
                    let name = self.keeps_commit(draft, checkout, commit, &mut takes.kept)?;
                    let holds = said::kept(&at.0, std::slice::from_ref(kept));
                    let work = goes.kept_commit(at, name.to_string(), holds, commit);
                    done.detached_commits.push(work);
                }
                done.gone.extend(self.own_config(at)?);
                draft.takes_checkout_away(going);
            }
            (Some(Stands::Missing { .. }), ThereAt::Nothing(record)) => {
                let holds = judged.facts.gone_record.of(at).map_err(unread)?;
                takes.records.push((at.clone(), holds.clone()));
                draft.takes_record_away(record);
            }
            _ => crate::refuse!(
                RefusalKind::ChangedSinceJudged,
                "{label} comes or goes while rwv looks at it: nothing was removed, and `{}` does it",
                goes.again(&[])
            ),
        }
        takes.of_each.push((at.0.clone(), done));
        Ok(())
    }

    fn keeps_edits(
        &self,
        draft: &mut Draft<Commit>,
        checkout: &CheckoutGoes,
        edits: &[Kept],
    ) -> anyhow::Result<BackupName> {
        let at = &checkout.at;
        let keeps = crate::git::kept_texts();
        let seen = self.goes.views.checkout(self.vcs.as_ref(), &at.0)?;
        let name = restore_point_of(draft, keeps, (at, &checkout.of), &seen, edits)?;
        name.with_context(|| {
            format!(
                "{}: no restore point takes in {}, so nothing was removed",
                self.goes.label(at),
                said::kept(&at.0, edits).join(", ")
            )
        })
    }

    fn keeps_commit(
        &self,
        draft: &mut Draft<Commit>,
        checkout: &CheckoutGoes,
        commit: &CommitId,
        kept: &mut BTreeSet<BackupName>,
    ) -> anyhow::Result<BackupName> {
        let store = self.vcs.open_store(&checkout.at.0)?;
        let name = store.name_kept_as(&BackupSource::DetachedHead, commit, None)?;
        if kept.insert(name.clone()) {
            keeps(draft, &checkout.of, &name, commit.clone());
        }
        Ok(name)
    }

    /// What the VCS was told for the checkout at `at` alone, which its clone doesn't
    /// know. What it writes there itself for a sparse checkout isn't named.
    fn own_config(&self, at: &CheckoutAt) -> anyhow::Result<Option<String>> {
        let handle = self.goes.views.handle(self.vcs.as_ref(), &at.0)?;
        let own = crate::git::own_config_of(handle.private_dir()?)?;
        Ok((!own.is_empty()).then(|| {
            format!(
                "{}: what git was told for this checkout alone went, kept nowhere: {}",
                self.goes.label(at),
                own.into_iter().collect::<Vec<_>>().join(", ")
            )
        }))
    }

    fn takes_entries(
        &self,
        draft: &mut Draft<Commit>,
        judged: &Judged,
        entries: Vec<(EntryAt, Result<Entry, Unread>)>,
        takes: &mut Takes<'r>,
    ) -> anyhow::Result<()> {
        let dir = self.goes.dir;
        let (mut declared, mut undeclared) = (Vec::new(), Vec::new());
        for (name, verdict) in judged.entries() {
            for noted in verdict.named() {
                match noted {
                    Noted::EntryGoes(at) => declared.push(at.name.clone()),
                    Noted::EntryGoesForGood(at) => undeclared.push(at.name.clone()),
                    _ => {}
                }
            }
            let gone = said::goes(name, dir, verdict.named());
            let at = dir.join(crate::path_spelling::native_relative(name));
            let done = Discarded {
                gone,
                ..Discarded::default()
            };
            takes.of_each.push((at, done));
        }
        for (names, how) in [
            (&declared, "declared to go with the workweave went"),
            (
                &undeclared,
                "that nothing declares disposable went, with no backup",
            ),
        ] {
            if !names.is_empty() {
                let (count, names) = (entry_count(names.len()), listed_entries(names));
                takes.of_all.push(format!("{count} {how}: {names}"));
            }
        }
        for (at, there) in entries {
            match there.map_err(unread)? {
                Entry::File(file) => draft.writes(file, None),
                Entry::Whole(whole) => {
                    self.refuse_repository_alone(judged, &at)?;
                    draft.takes_whole_away(whole);
                }
            }
        }
        Ok(())
    }

    /// Refuse an entry that is itself a repository and no clone: a bare one, or a
    /// checkout of a clone that isn't the weave's, in which rwv writes nothing.
    fn refuse_repository_alone(&self, judged: &Judged, entry: &EntryAt) -> anyhow::Result<()> {
        let at = CheckoutAt(entry.root.0.join(&entry.name));
        let folder = crate::whose::facts::Folder(at.0.clone());
        let is_one = judged.facts.inside.of(&folder).is_ok_and(|inside| {
            let mut inside = inside.0.keys();
            inside.any(|inside| inside.0 == at.0)
        });
        let what = match self.vcs.untouched().stands(&at) {
            Ok(Stands::Linked { store }) => {
                format!("a checkout of another clone, {store}, and rwv writes nothing in that")
            }
            Ok(Stands::HomeOf { .. }) => return Ok(()),
            _ if is_one => "a repository without files of its own".to_owned(),
            _ => return Ok(()),
        };
        crate::refuse!(
            RefusalKind::StandaloneInWorkweave,
            "{}: it is {what}. Move {} out of the workweave, or delete it; then `{}`",
            entry.name,
            at.0.display(),
            self.goes.again(&[])
        );
    }

    /// The weave's list without it, what those are made out of that were made out of
    /// it, and what its branch took in, by which one made of that branch again goes on.
    fn leads_notes(
        &self,
        claim: &IndexHeld,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        feature: Option<&(BranchName, BranchName)>,
        takes: &mut Takes<'r>,
    ) -> anyhow::Result<()> {
        let goes = self.goes;
        let (views, vcs) = (goes.views, self.vcs.as_ref());
        let parent = adoptive_parent_for_children(goes.dir, goes.primary);
        let own = CanonicalPath::of(goes.dir);
        let projects = std::slice::from_ref(goes.project);
        for (child, at) in list_workweave_dirs_of(views, goes.primary, projects) {
            let path = WorkweaveMarker::path_in(&at).for_a_plan();
            asking.content_of(&path).map_err(unread)?;
            let Ok(Some(mut marker)) = WorkweaveMarker::read(&at) else {
                continue;
            };
            if *marker.parent() != own || own.same_directory(&at) {
                continue;
            }
            let is_itself = CanonicalPath::of(&parent).same_directory(&at);
            let parent = match is_itself {
                true => goes.primary.to_path_buf(),
                false => parent.clone(),
            };
            marker.repoint_parent(&parent);
            draft.writes(path, Some(Content::Text(Bytes(marker.text()?))));
            takes.children.push((child, at, parent));
        }
        claim.leads(asking, draft, &|index| {
            index.workweaves.remove(goes.name);
            for (_, at, parent) in &takes.children {
                index.led_to(at, CanonicalPath::of(parent));
            }
        })?;
        let Some((branch, _)) = feature else {
            return Ok(());
        };
        let [checkout, clone] =
            [goes.dir, goes.primary].map(|root| project_dir(root, goes.project));
        let took_in = crate::alignment::took_in(vcs, views, &checkout, branch.as_str())?;
        let path = crate::alignment::state_path(vcs, views, &clone)?;
        let Some(path) = path.filter(|_| !took_in.is_empty()) else {
            return Ok(());
        };
        asking.content_of(&path.for_a_plan()).map_err(unread)?;
        let state = crate::alignment::with_took_in(vcs, views, &clone, branch.as_str(), took_in)?;
        if let Some((path, text)) = state {
            draft.writes(FileAt::Own(path), Some(Content::Text(Bytes(text))));
        }
        Ok(())
    }

    /// What came of it once it was written, and of its branches at the remotes.
    fn ends(&self, takes: Takes<'r>, ended: Option<Ended>) -> anyhow::Result<WorkweaveDeletion> {
        let goes = self.goes;
        goes.views.waited();
        let (left, stay) = self.left(ended.as_ref());
        let stays = |at: &Path| stay.iter().any(|left| left.same_directory(at));
        let mut discarded = Discarded::default();
        for (at, done) in takes.of_each {
            if !stays(&at) {
                discarded.edits.extend(done.edits);
                discarded.detached_commits.extend(done.detached_commits);
                discarded.gone.extend(done.gone);
            }
        }
        for record in &takes.records {
            let kept = ended.as_ref().map(|ended| &ended.restore_points);
            if let Some(kept) = kept.and_then(|kept| kept.get(&record.0)) {
                self.names_what_is_kept(record, kept, &mut discarded);
            }
        }
        discarded.gone.extend(takes.of_all);
        for (child, _, parent) in &takes.children {
            eprintln!(
                "adopted child workweave {child}: parent now {}",
                parent.display()
            );
        }
        if let Landing::None = goes.landing {
            crate::test_pause::point("workweave-delete-folder-removed");
        }
        if takes.may_hold_elsewhere {
            for line in crate::check::release_holds_of_gone(goes.views, goes.primary, goes.dir)? {
                eprintln!("rwv workweave delete: {line}");
            }
        }
        self.forgets_what_was_cut_short()?;
        let rule = match takes.branches {
            Some((rule, taken)) => Some(rule.ends(goes.views, taken, ended.as_ref())?),
            None => None,
        };
        goes.views.waited();
        Ok(WorkweaveDeletion {
            discarded,
            rule,
            left,
        })
    }

    /// Say what somebody put there or changed as this ran; a line for each, and where.
    fn left(&self, ended: Option<&Ended>) -> (Vec<String>, Vec<CanonicalPath>) {
        let (dir, mut lines, mut stay) = (self.goes.dir, Vec::new(), Vec::new());
        let changed = ended.iter().flat_map(|ended| &ended.told);
        let changed = changed.filter_map(|told| match &told.became {
            Became::Left(why) => {
                let (thing, why) = (told.thing.clone(), why.clone());
                Some((Left { thing, why }, true))
            }
            _ => None,
        });
        let since = ended.iter().flat_map(|ended| ended.left.iter().cloned());
        for (left, is_told) in changed.chain(since.map(|left| (left, false))) {
            let at = match &left.thing {
                Thing::Checkout(at) => at.0.clone(),
                Thing::Entry(at) => at.root.0.join(&at.name),
                Thing::Store(at) => at.0.parent().unwrap_or(&at.0).to_path_buf(),
                _ => continue,
            };
            if !is_told {
                tell_stays(&left);
            }
            lines.push(left.to_string());
            stay.push(CanonicalPath::of(&at));
        }
        for (stood, lies) in ended.iter().flat_map(|ended| ended.aside()) {
            let (stood, lies) = (stood.display(), lies.display());
            lines.push(format!(
                "{stood}: what was written there meanwhile lies at {lies}"
            ));
        }
        if stands_at(dir) {
            let rest = match holds_no_file(dir) {
                true => {
                    "no file is left in it; remove it once no terminal or other program is at \
                     work there"
                }
                false => "what is left in it is yours",
            };
            let whose = format!("{} is no workweave any more, and {rest}", dir.display());
            eprintln!("rwv: {whose}");
            lines.push(whose);
        }
        (lines, stay)
    }

    /// Name the restore point `kept` of what only the record of `at` led to.
    fn names_what_is_kept(
        &self,
        (at, holds): &(CheckoutAt, GoneRecord),
        kept: &BackupName,
        done: &mut Discarded,
    ) {
        let (goes, kept) = (self.goes, || kept.to_string());
        if !holds.staged.is_empty() {
            let staged = vec![said::staged(holds)];
            done.edits.push(goes.kept_edits(at, kept(), staged));
        }
        let commits = holds.commits.iter();
        let commits = commits.map(|commit| (commit.short().to_owned(), commit));
        let own = holds.own_refs.iter();
        let own = own.map(|(name, commit)| (name.clone(), commit));
        for (name, commit) in commits.chain(own) {
            let work = goes.kept_commit(at, kept(), vec![name], commit);
            done.detached_commits.push(work);
        }
    }

    /// Nothing is left that the mark of another verb's killed work is of.
    fn forgets_what_was_cut_short(&self) -> anyhow::Result<()> {
        let goes = self.goes;
        let listed = load_manifest(goes.primary, goes.project)?;
        let members = listed.iter_repo_paths().map(|path| path.as_path());
        for place in members.chain([project_rel_dir(goes.project)]) {
            let at = CheckoutAt(goes.dir.join(&place));
            if !stands_at(&at.0) && self.was_cut_short(&at) {
                let (vcs, clone) = (self.vcs.as_ref(), goes.clone_of(&at));
                let how = crate::vcs::RecoverHow::Abandon;
                goes.views.recover_linked(vcs, &clone, &at.0, how)?;
            }
        }
        Ok(())
    }
}

/// Nor anything else but folders, however deep.
fn holds_no_file(dir: &Path) -> bool {
    let is_bare = |entry: std::io::Result<std::fs::DirEntry>| {
        entry.is_ok_and(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_dir()) && holds_no_file(&entry.path())
        })
    };
    std::fs::read_dir(dir).is_ok_and(|mut entries| entries.all(is_bare))
}

fn is_an_edit(kept: &&Kept) -> bool {
    !matches!(kept, Kept::Persons(Persons::Commit(..)))
}

impl Goes<'_> {
    /// The checkouts and entries that hold it.
    fn held_by(&self, judged: &Judged) -> Vec<String> {
        let checkouts = judged.plan.checkouts.iter();
        let checkouts = checkouts.filter(|goes| judged.checkout(goes).held().is_some());
        let entries = judged.entries().filter(|(_, it)| it.held().is_some());
        let entries = entries.map(|(name, _)| name.to_owned());
        checkouts
            .map(|goes| self.label(&goes.at))
            .chain(entries)
            .collect()
    }

    fn changed(&self, by: &[String]) -> anyhow::Error {
        let what = match by.is_empty() {
            true => format!("something in {}", self.dir.display()),
            false => by.join(", "),
        };
        let why = format!("{what} changed while this ran, so nothing was removed");
        crate::refusal::refusal(RefusalKind::ChangedSinceJudged, why)
    }

    fn kept_edits(&self, at: &CheckoutAt, backup: String, holds: Vec<String>) -> KeptWork {
        let path = self.label(at);
        let args = format!(
            "restore-point restore {path} {backup} --project {}",
            self.project
        );
        KeptWork {
            back: crate::workspace::rwv_line(self.primary, &args),
            path,
            backup,
            holds,
        }
    }

    /// On a branch, which moves no checkout.
    fn kept_commit(
        &self,
        at: &CheckoutAt,
        backup: String,
        holds: Vec<String>,
        commit: &CommitId,
    ) -> KeptWork {
        let branch = crate::vcs::Action::CreateBranch {
            name: "<name>",
            at: "<commit>",
        };
        let vcs = project_vcs();
        let back = crate::vcs::spelled_in(vcs.as_ref(), branch, &self.clone_of(at));
        KeptWork {
            path: self.label(at),
            backup,
            holds,
            back: back.replace("<commit>", commit.as_str()),
        }
    }
}
