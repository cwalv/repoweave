//! The removal of a workweave as one plan the writer writes: everything here in one,
//! then its branches at the remotes.

use super::*;
use crate::deletion::{BranchAnswers, Request, Rule, Taken};
use crate::plan::linked::Going;
use crate::plan::records::GoingRecord;
use crate::plan::snapshot::{said as said_unread, Snapshot};
use crate::plan::{clones::GoingWhole, Bytes, Commit, Content, Draft, FileAt, Left};
use crate::setter::restore_point_of;
use crate::state_file::OwnFile;
use crate::vcs::{Backup, BackupName, BackupSource, CommitId, HeldBy, Keeps};
use crate::whose::change::{EntryAt, RecordAt, RefAt, Thing};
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
    let (stops, has_looked) = (RefCell::new(None), Cell::new(false));
    let look = |claim: &IndexHeld, asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
        let looked = match has_looked.replace(true) {
            true => run.refuses_what_came_since(),
            false => Ok(()),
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
        has_looked.set(false);
        let written = IndexHeld::written(goes.primary, goes.project, &typed, &look);
        let held = match (written, stops.take()) {
            (Ok(written), _) => return run.ends(written.came, written.ended).map(End::Gone),
            (Err(_), Some(Stop::WaitsForRemotes)) => run.asks_remotes().err(),
            (Err(held), Some(Stop::Held)) => Some(held),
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
    Held,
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
    records: Vec<OfRecord>,
    /// Each made out of this one, with what it's made out of from now on.
    children: Vec<(crate::manifest::WorkweaveId, PathBuf, PathBuf)>,
    branches: Option<(Rule<'r>, Taken)>,
    lost_operation: Option<crate::op_state::OwnerRecord>,
    /// The restore points that the draft has by now.
    kept: BTreeSet<RefAt>,
}

/// What a clone has of a checkout whose folder is gone, and the restore points it had
/// before the writer made those of it.
struct OfRecord {
    at: CheckoutAt,
    clone: PathBuf,
    holds: GoneRecord,
    had: BTreeSet<BackupName>,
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
    lost_operation: Option<crate::op_state::OwnerRecord>,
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

/// Whether nothing is in the folder or the file at `at` that a person would miss: what
/// is told of a root leaves it out.
fn holds_nothing(at: &Path) -> bool {
    if is_finders_own(at) {
        return true;
    }
    let is_folder = at.symlink_metadata().is_ok_and(|meta| meta.is_dir());
    let entries = std::fs::read_dir(at).ok().filter(|_| is_folder);
    entries.is_some_and(|mut entries| {
        entries.all(|entry| entry.is_ok_and(|entry| holds_nothing(&entry.path())))
    })
}

/// What in the folder `root` is none of `known`, holds none of them and is in none.
fn beside(root: &Path, known: &BTreeSet<PathBuf>) -> anyhow::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for name in names_in(root)? {
        let at = root.join(name);
        if known.contains(&at) {
            continue;
        }
        match known.iter().any(|known| known.starts_with(&at)) {
            true if at.is_dir() => found.extend(beside(&at, known)?),
            true => {}
            false => found.push(at),
        }
    }
    Ok(found)
}

impl<'r> Run<'r> {
    fn typed(&self) -> anyhow::Result<Typed> {
        let goes = self.goes;
        let home = project_dir(goes.primary, goes.project);
        let (verb, args) = match goes.landing {
            Landing::None => {
                let mut args = vec![goes.name.to_string()];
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
        let (vcs, clone) = (self.vcs.as_ref(), self.goes.clone_of(at));
        let cut = cut_short_at(vcs, self.goes.views, &clone, &at.0);
        cut.is_ok_and(|cut| cut.is_some())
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
        let judged = self.judged(plan, facts, lost_operation.is_some());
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
        Err((Stop::Held, why))
    }

    /// Have `draft` take all of it away. What goes is asked for first and judged after
    /// that, so that whatever comes in between is seen by the writer.
    fn looks(
        &self,
        claim: &IndexHeld,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
    ) -> Looked<'r> {
        let held = |why| (Stop::Held, why);
        let judged = self.judges(asking).map_err(held)?;
        if self.answered.lacked_any() {
            return Err(waits_for_remotes());
        }
        self.goes.refuse_held(&judged.all).map_err(held)?;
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
            all: self.judged(plan, facts, lost_operation.is_some()),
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
        let held = |why| (Stop::Held, why);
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
        let Seen {
            all: judged,
            there,
            feature,
            lost_operation,
        } = seen;
        let mut takes = Takes::default();
        if goes.discards.unpublished.is_some() && judged.asked_of_remotes() {
            takes.of_all.push(
                "what a remote elsewhere has of the repositories inside is told as last fetched"
                    .to_owned(),
            );
        }
        let is_missing = |goes: &CheckoutGoes| !stands_at(&goes.at.0);
        if lost_operation.is_some() && judged.plan.checkouts.iter().any(is_missing) {
            takes.of_all.push(
                "the record of a missing folder went unasked, as this ends the operation that \
                 stood here, too"
                    .to_owned(),
            );
        }
        takes.lost_operation = lost_operation;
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
    fn lost_operation(&self, stands: bool) -> anyhow::Result<Option<crate::op_state::OwnerRecord>> {
        let dir = self.goes.dir;
        if !(stands && matches!(self.goes.landing, Landing::None)) {
            return Ok(None);
        }
        let lost = operation_lost_its_project_checkout(dir)?;
        if lost.is_none() {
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
        let checkouts = plan.checkouts.iter();
        let checkouts = checkouts.map(|goes| match stands_at(&goes.at.0) {
            true => asking
                .checkout_that_goes(&goes.at, &goes.of, outputs)
                .map(ThereAt::Checkout),
            false => asking
                .record_that_goes(&goes.at, &goes.of)
                .map(ThereAt::Nothing),
        });
        let checkouts: Vec<_> = checkouts.collect();
        if !stands_at(dir) {
            let entries = Vec::new();
            return Ok(There { checkouts, entries });
        }
        let going = checkouts.iter().filter_map(|there| match there {
            Ok(ThereAt::Checkout(going)) => Some(going),
            _ => None,
        });
        let going: Vec<&Going> = going.collect();
        let mut known: BTreeSet<PathBuf> = plan
            .checkouts
            .iter()
            .map(|goes| goes.at.0.clone())
            .collect();
        let root = RootAt(dir.to_path_buf());
        let mut entries = Vec::new();
        for (name, entry) in &plan.entries {
            let at = dir.join(crate::path_spelling::native_relative(name));
            // A checkout goes as one, and what is above one goes with the last in it.
            let mut checkouts = plan.checkouts.iter();
            if checkouts.any(|goes| goes.at.0.starts_with(&at)) {
                continue;
            }
            known.insert(at.clone());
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
        for at in beside(dir, &known)? {
            if holds_nothing(&at) {
                let entry = EntryAt {
                    root: root.clone(),
                    name: said::below(dir, &at),
                };
                let there = asking.entry_that_goes(&entry, HeldBy::AnythingInIt);
                entries.push((entry, there.map(Entry::Whole)));
            }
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
                let clone = goes.clone_of(at);
                takes.records.push(OfRecord {
                    at: at.clone(),
                    had: self.restore_points(&clone)?.into_keys().collect(),
                    holds: holds.clone(),
                    clone,
                });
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
        let of_a_persons = edits.iter().filter_map(|kept| match kept {
            Kept::Persons(Persons::Edit(at) | Persons::StagedText(at)) => Some(at.path.clone()),
            Kept::Region(at) => Some(at.file.path.clone()),
            _ => None,
        });
        let writing: BTreeSet<_> = of_a_persons.collect();
        let seen = self.goes.views.checkout(self.vcs.as_ref(), &at.0)?;
        let name = match writing.is_empty() {
            true => restore_point_of(draft, keeps, (at, &checkout.of), &seen, edits)?,
            // The VCS may be told not to look at one of them.
            false => {
                let (writing, had) = (&writing, &Vec::from_iter(seen.on.commit())[..]);
                let state = keeps.keep_state(at, Keeps::Before { writing, had })?;
                state.map(|(name, commit)| {
                    let store = checkout.of.clone();
                    let restore_point = RefAt::RestorePoint {
                        store,
                        name: name.clone(),
                        mark: None,
                    };
                    draft.moves(restore_point, Some(Commit::There(commit)));
                    name
                })
            }
        };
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
        kept: &mut BTreeSet<RefAt>,
    ) -> anyhow::Result<BackupName> {
        let store = self.vcs.open_store(&checkout.at.0)?;
        let name = store.name_kept_as(&BackupSource::DetachedHead, commit, None)?;
        let restore_point = RefAt::RestorePoint {
            store: checkout.of.clone(),
            name: name.clone(),
            mark: None,
        };
        if kept.insert(restore_point.clone()) {
            draft.moves(restore_point, Some(Commit::There(commit.clone())));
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

    fn restore_points(&self, clone: &Path) -> anyhow::Result<BTreeMap<BackupName, Backup>> {
        let seen = self.goes.views.store(self.vcs.as_ref(), clone)?;
        let all = seen.kept.backups.iter();
        Ok(all.map(|it| (it.name.clone(), it.clone())).collect())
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
        let Some(path) = crate::alignment::state_path(vcs, views, &clone)? else {
            return Ok(());
        };
        asking.content_of(&path.for_a_plan()).map_err(unread)?;
        let state = crate::alignment::with_took_in(vcs, views, &clone, branch.as_str(), &took_in)?;
        if let Some(state) = state {
            let state = crate::alignment::state_to_be(vcs, views, &clone, &state)?;
            if let Some((path, text)) = state {
                draft.writes(path.for_a_plan(), Some(Content::Text(Bytes(text))));
            }
        }
        Ok(())
    }

    /// What came of it once it was written, and of its branches at the remotes.
    fn ends(&self, takes: Takes<'r>, ended: Option<Ended>) -> anyhow::Result<WorkweaveDeletion> {
        let goes = self.goes;
        goes.views.waited();
        let (left, stay) = self.left(&takes, ended.as_ref());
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
            self.names_what_is_kept(record, &mut discarded)?;
        }
        discarded.gone.extend(takes.of_all);
        for (child, _, parent) in &takes.children {
            eprintln!(
                "adopted child workweave {child}: parent now {}",
                parent.display()
            );
        }
        self.lets_go_elsewhere(takes.lost_operation.as_ref())?;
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

    /// What somebody put there or changed as this ran, a line for each, and where.
    fn left(&self, takes: &Takes<'r>, ended: Option<&Ended>) -> (Vec<String>, Vec<CanonicalPath>) {
        let (dir, mut lines, mut stay) = (self.goes.dir, Vec::new(), Vec::new());
        let changed = ended.iter().flat_map(|ended| &ended.told);
        let changed = changed.filter_map(|told| match &told.became {
            Became::Left(why) => Some(Left {
                thing: told.thing.clone(),
                why: why.clone(),
            }),
            _ => None,
        });
        let since = ended.iter().flat_map(|ended| ended.left.iter().cloned());
        for left in changed.chain(since) {
            let at = match &left.thing {
                Thing::Checkout(at) => at.0.clone(),
                Thing::Entry(at) => at.root.0.join(&at.name),
                Thing::Store(at) => at.0.parent().unwrap_or(&at.0).to_path_buf(),
                _ => continue,
            };
            // What only a record had that went is told with its restore point.
            let is_its = |it: &&OfRecord| CanonicalPath::of(&it.at.0).same_directory(&at);
            let mut records = takes.records.iter().filter(is_its);
            if records.any(|it| !self.has_a_record(it)) {
                continue;
            }
            lines.push(left.to_string());
            stay.push(CanonicalPath::of(&at));
        }
        if stands_at(dir) {
            lines.push(format!(
                "{} is no workweave any more, and what is left in it is yours",
                dir.display()
            ));
        }
        (lines, stay)
    }

    /// Whether the clone still has it: one that can't be read may.
    fn has_a_record(&self, OfRecord { at, clone, .. }: &OfRecord) -> bool {
        let seen = self.goes.views.store(self.vcs.as_ref(), clone);
        seen.map_or(true, |seen| seen.registration(&at.0).is_some())
    }

    /// Name the restore points that the writer made of what only `record` had.
    fn names_what_is_kept(&self, record: &OfRecord, done: &mut Discarded) -> anyhow::Result<()> {
        let OfRecord {
            at,
            clone,
            holds,
            had,
        } = record;
        let commits = holds.commits.iter();
        let commits = commits.map(|commit| (commit.short().to_owned(), commit));
        let own = holds.own_refs.iter();
        let own = own.map(|(name, commit)| (name.clone(), commit));
        let commits: Vec<(String, &CommitId)> = commits.chain(own).collect();
        if holds.staged.is_empty() && commits.is_empty() {
            return Ok(());
        }
        let now = self.restore_points(clone)?;
        let of = |commit: &CommitId| now.values().find(|it| it.tip.id() == commit);
        let is_a_commits = |it: &&Backup| commits.iter().any(|(_, commit)| it.tip.id() == *commit);
        let mut new = now.values().filter(|it| !had.contains(&it.name));
        let whole = new.find(|it| !is_a_commits(it));
        if let Some(whole) = whole.filter(|_| !holds.staged.is_empty()) {
            let staged = vec![said::staged(holds)];
            let work = self.goes.kept_edits(at, whole.name.to_string(), staged);
            done.edits.push(work);
        }
        for (name, commit) in &commits {
            if let Some(kept) = of(commit).or(whole) {
                let kept = kept.name.to_string();
                let work = self.goes.kept_commit(at, kept, vec![name.clone()], commit);
                done.detached_commits.push(work);
            }
        }
        Ok(())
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

    /// End the claims and leases of a workweave that is gone, which no plan holds.
    fn lets_go_elsewhere(
        &self,
        lost_operation: Option<&crate::op_state::OwnerRecord>,
    ) -> anyhow::Result<()> {
        let goes = self.goes;
        if let Some(record) = lost_operation {
            release_leases_of(record, goes.dir);
        }
        if let Landing::None = goes.landing {
            crate::test_pause::point("workweave-delete-folder-removed");
            crate::landing_claim::LandingClaim::release_owned_by(
                self.vcs.as_ref(),
                goes.views,
                &project_dir(goes.primary, goes.project),
                goes.dir,
            )?;
        }
        Ok(())
    }
}

fn is_an_edit(kept: &&Kept) -> bool {
    !matches!(kept, Kept::Persons(Persons::Commit(..)))
}

impl Goes<'_> {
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

/// End the leases of an operation whose record goes with its workweave.
fn release_leases_of(record: &crate::op_state::OwnerRecord, owner: &Path) {
    let target = record
        .target
        .iter()
        .map(|target| target.as_path().to_path_buf());
    let in_place = record
        .take_in
        .iter()
        .flat_map(crate::op_state::TakeInRecord::in_place_workspaces);
    for leased in target.chain(in_place) {
        crate::op_state::clear_lease_owned_by(&leased, owner);
    }
}
