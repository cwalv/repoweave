//! The lock merge driver: the command the VCS runs to merge `rwv.lock` in a
//! merge rwv does not make, the setup that has it run, and the refusals that
//! hold every verb off a project whose setup or lock it leaves unsettled.

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::check::MissingLockMergeDriverKind;
use crate::diagnosis::{ChoiceId, Report, State};
use crate::manifest::{LockFile, Manifest, RepoPath};
use crate::vcs::{vcs_for, Checkout, CommitId, DeclareIn, LockDriverPart, MergeDriver, Vcs};
use crate::verbs::meaning::{self, Reach, Side, Terms};

/// How the lock merge driver stands in the project repo `dir`; `None` where
/// its backend runs none, so the lock merges as text.
pub(crate) fn driver_state(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> Result<Option<crate::vcs::LockDriverSetup>, crate::vcs::VcsError> {
    let Some(driver) = vcs.project(dir)?.merge_driver() else {
        return Ok(None);
    };
    driver.state(&views.handle(vcs, dir)?).map(Some)
}

/// Define the lock merge driver in the project repo `dir`'s store, where its
/// backend runs one.
pub(crate) fn install(vcs: &dyn Vcs, dir: &Path) -> Result<(), crate::vcs::VcsError> {
    match vcs.project(dir)?.merge_driver() {
        Some(driver) => driver.install(&vcs.open(dir)?),
        None => Ok(()),
    }
}

/// Refuse when `dir`'s lock merge driver is not set up as this release sets
/// it up, one line per part that is not. `workspace` is the workspace `dir`
/// belongs to when that is not the one the verb runs in.
pub(crate) fn refuse_unmigrated(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
    workspace: Option<&Path>,
) -> anyhow::Result<()> {
    let Ok(checkout) = views.handle(vcs, dir) else {
        return Ok(());
    };
    let Some(driver) = vcs.project(dir)?.merge_driver() else {
        return Ok(());
    };
    let setup = driver.state(&checkout).with_context(|| {
        format!(
            "failed to read the lock merge driver setup in {}",
            dir.display()
        )
    })?;
    if let Some(earlier) = crate::migrate::recognize(crate::migrate::Subject::LockDriver(setup)) {
        return Err(earlier.refusal(dir));
    }
    let mut report = Report::default();
    for gap in MissingLockMergeDriverKind::of(setup) {
        let judging = gap.state().of(&repo).project_repo().checkout(dir);
        report.add(
            match workspace {
                Some(workspace) => judging.elsewhere(workspace),
                None => judging,
            }
            .judge(vcs),
        );
    }
    report.into_result()
}

/// Refuse while `dir`'s `rwv.lock` is unmerged: whatever the working file
/// holds, it is not a lock any side agreed on.
pub(crate) fn refuse_unresolved(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl fmt::Display,
    dir: &Path,
    workspace: Option<&Path>,
) -> anyhow::Result<()> {
    if !views.handle(vcs, dir).is_ok() {
        return Ok(());
    }
    let unmerged = views
        .checkout(vcs, dir)
        .map(|view| view.unresolved_paths())?;
    if !unmerged.iter().any(|path| path == LockFile::FILE_NAME) {
        return Ok(());
    }
    let judging = State::EditsLockUnresolved
        .of(repo)
        .project_repo()
        .listing([LockFile::FILE_NAME])
        .bind_list("<paths>", [LockFile::FILE_NAME])
        .checkout(dir);
    let (judging, recorded) = crate::commit_guard::with_recorded_operation(judging, workspace);
    let without: &[ChoiceId] = if recorded.is_some() {
        &[ChoiceId::C32]
    } else {
        &[ChoiceId::ResumeOperation, ChoiceId::AbortOperation]
    };
    Err(judging.without(without).judge(vcs).refused())
}

/// What setting up the lock merge driver did.
#[derive(Debug, Default)]
pub(crate) struct Migrated {
    /// The checked-out commit's declaration was rewritten, in a commit
    /// holding only that.
    pub(crate) committed: bool,
    /// The working copy's declaration was rewritten.
    pub(crate) declared: bool,
    /// The clone's definition was written.
    pub(crate) defined: bool,
    /// Why the commit was not made, when it was owed and withheld.
    pub(crate) withheld: Option<String>,
    /// Each part that, read again after the writes, is still not set up.
    pub(crate) outranked: Vec<String>,
}

/// Which parts of the setup a run sets up, by how they stand.
#[derive(Clone, Copy)]
pub(crate) struct SetUp {
    /// The state of a part this run sets up; every other state is left.
    pub(crate) standing: LockDriverPart,
    /// Whether the declaration may be rewritten here.
    pub(crate) declaring: bool,
}

/// Set up the parts of the lock merge driver in the project repo `dir` that
/// stand as `what.standing`: the declaration rewritten in the checked-out
/// commit, committing only that, and in the working copy with its other edits
/// in place; the definition replaced.
///
/// The commit holds the rewrite alone, whatever else is staged; it is
/// withheld, the working copy then left alone too, while an operation is in
/// progress.
pub(crate) fn set_up(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    what: SetUp,
) -> anyhow::Result<Migrated> {
    let mut migrated = Migrated::default();
    let Some(driver) = vcs.project(dir)?.merge_driver() else {
        return Ok(migrated);
    };
    let checkout = views.handle(vcs, dir)?;
    let setup = driver.state(&checkout)?;
    let declaring = setup.declaration == what.standing && what.declaring;
    let defining = setup.definition == what.standing;
    if declaring {
        let seen = views.finish_own_in(vcs, dir, crate::vcs::Operation::Commit)?;
        crate::test_pause::point("migrate:lock-driver:declaration");
        let head = views.head(vcs, dir).ok();
        let rewritten = match &head {
            Some(head) => driver.declare(&checkout, DeclareIn::Commit(head.id()))?,
            None => None,
        };
        match (&rewritten, seen.mid_operation()) {
            (Some(_), Some(op)) => {
                migrated.withheld = Some(format!(
                    "a {} is in progress in the project repo; finish or abort it first",
                    op.operation()
                ))
            }
            (Some(declared), None) => {
                let mut working = None;
                migrated.committed = crate::repin::commit_after_writing(
                    vcs,
                    views,
                    dir,
                    &declared.file,
                    declared.text.as_bytes(),
                    "chore: set up the rwv.lock merge driver (rwv doctor)",
                    &mut || {
                        working = Some(driver.declare(&checkout, DeclareIn::WorkingCopy)?);
                        Ok(())
                    },
                )?;
                migrated.declared = working.is_some_and(|declared| declared.is_some());
            }
            (None, _) => {
                let declared = driver.declare(&checkout, DeclareIn::WorkingCopy);
                views.wrote_files(dir);
                migrated.declared = declared?.is_some();
            }
        }
    }
    if defining {
        crate::test_pause::point("migrate:lock-driver:definition");
        driver.install(&checkout)?;
        migrated.defined = true;
    }
    let after = driver.state(&checkout)?;
    if defining && after.definition != LockDriverPart::Current {
        migrated.outranked.push(format!(
            "{}'s merge driver is still defined otherwise: a configuration scope that outranks \
             the clone's own defines it; remove that definition",
            LockFile::FILE_NAME
        ));
    }
    if declaring && after.declaration != LockDriverPart::Current && migrated.withheld.is_none() {
        migrated.outranked.push(format!(
            "{} is still assigned another merge driver: an attribute source that outranks the \
             project repo's own declaration assigns it; remove that assignment",
            LockFile::FILE_NAME,
        ));
    }
    Ok(migrated)
}

/// How the driver ended: the merged lock written, or the file left
/// conflicted.
#[derive(Debug, PartialEq, Eq)]
pub enum DriverOutcome {
    Merged,
    Conflicted,
}

/// Merge the lock files `base`, `yours` and `incoming` as the VCS hands them to a
/// merge driver, writing the result over `yours`, from the project repo
/// checkout `dir` the VCS runs the driver in.
///
/// Both files merge by [`meaning::merge`], each side's `rwv.toml` read at its
/// commit where the VCS names both commits. Where it does not, no side's
/// branch is known, and any member the two sides moved differently is left
/// for the operator. A member the merge asks about leaves the whole file
/// conflicted: both locks, between conflict markers, which no verb reads as a
/// lock.
pub fn run(
    base: &Path,
    yours: &Path,
    incoming: &Path,
    dir: &Path,
) -> anyhow::Result<DriverOutcome> {
    let read = |path: &Path| -> anyhow::Result<String> {
        std::fs::read_to_string(path).map_err(|e| {
            crate::untokened!(
                HookInput,
                "rwv lock --merge-driver: cannot read {}: {e:#}; this form is the command a VCS \
                 runs to merge rwv.lock, given the base, yours and incoming files it wrote",
                path.display()
            )
        })
    };
    let (base_text, yours_text, incoming_text) = (read(base)?, read(yours)?, read(incoming)?);
    let vcs = crate::vcs::project_vcs();
    let views = &crate::views::Views::new();
    let decided = decide(
        vcs.as_ref(),
        views,
        dir,
        [&base_text, &yours_text, &incoming_text],
    );
    let (written, outcome, said) = ended(decided, &yours_text, &incoming_text);
    for line in said {
        eprintln!("rwv lock --merge-driver: {line}");
    }
    std::fs::write(yours, written)
        .with_context(|| format!("failed to write {}", yours.display()))?;
    Ok(outcome)
}

/// What [`run`] writes for the texts of the base, yours and incoming where the
/// VCS names no commits, how that ended, and what is left to the operator.
/// Opens no repository.
#[cfg(feature = "jj-engine")]
pub(crate) fn merge_texts(dir: &Path, texts: [&str; 3]) -> (String, DriverOutcome, Vec<String>) {
    let reach = MemberReach {
        views: &crate::views::Views::new(),
        root: None,
        manifests: Vec::new(),
    };
    let decided = settle(dir, texts, [None, None, None], &reach);
    ended(decided, texts[1], texts[2])
}

fn ended(
    decided: Result<String, Vec<String>>,
    yours: &str,
    incoming: &str,
) -> (String, DriverOutcome, Vec<String>) {
    match decided {
        Ok(lock) => (lock, DriverOutcome::Merged, Vec::new()),
        Err(unsettled) => (
            conflicted(yours, incoming),
            DriverOutcome::Conflicted,
            unsettled,
        ),
    }
}

fn conflicted(yours: &str, incoming: &str) -> String {
    let mut text = String::from("<<<<<<< yours\n");
    for side in [yours, "=======\n", incoming] {
        text.push_str(side);
        if !text.ends_with('\n') {
            text.push('\n');
        }
    }
    text.push_str(">>>>>>> incoming\n");
    text
}

fn decide(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    texts: [&str; 3],
) -> Result<String, Vec<String>> {
    let manifests = manifests_merged(vcs, views, dir);
    let reach = MemberReach {
        views,
        root: crate::workspace::enclosing_weaves(dir, crate::workspace::WeaveSearch::AbovePath)
            .next(),
        manifests: manifests
            .iter()
            .flatten()
            .filter_map(|text| Manifest::from_toml_str(text).ok())
            .collect(),
    };
    settle(dir, texts, manifests, &reach)
}

fn settle(
    dir: &Path,
    texts: [&str; 3],
    manifests: [Option<String>; 3],
    reach: &dyn Reach,
) -> Result<String, Vec<String>> {
    let at = PathBuf::from(LockFile::path_in(dir).to_string());
    let earlier: Vec<String> = texts
        .iter()
        .zip(["base", "yours", "incoming"])
        .filter_map(|(text, side)| {
            let refusal = crate::migrate::earlier_lock(text, &at)?;
            Some(format!(
                "the {side} rwv.lock does not read: {refusal:#}; left conflicted"
            ))
        })
        .collect();
    if !earlier.is_empty() {
        return Err(earlier);
    }

    let [base, yours, incoming] = {
        let mut locks = texts.into_iter();
        manifests.map(|manifest| Side {
            manifest,
            lock: locks.next().unwrap_or_default().to_owned(),
        })
    };
    let merged = meaning::merge(&Terms::three_way(base, yours, incoming), reach).map_err(
        |unread| -> Vec<String> {
            unread
                .iter()
                .map(|unread| format!("{unread}; left conflicted"))
                .collect()
        },
    )?;
    let unsettled: Vec<String> = merged
        .questions
        .iter()
        .filter(|question| question.member().is_some())
        .map(|question| format!("{question}; left conflicted with both pins marked"))
        .collect();
    match unsettled.is_empty() {
        true => Ok(merged.lock),
        false => Err(unsettled),
    }
}

/// `rwv.toml` as the merge's base and its two sides hold it, each `None`
/// where the VCS does not name its commit. A base this release does not read
/// is not known either: it is history nobody can mend.
fn manifests_merged(vcs: &dyn Vcs, views: &crate::views::Views, dir: &Path) -> [Option<String>; 3] {
    let Some((ours, theirs)) = vcs
        .open(dir)
        .ok()
        .zip(vcs.project_store().and_then(|p| p.merge_driver()))
        .and_then(|(checkout, driver): (Checkout, &dyn MergeDriver)| {
            driver.merging_commits(&checkout)
        })
    else {
        return [None, None, None];
    };
    let text = |commit: &CommitId| {
        let text = views
            .store_handle(vcs, dir)
            .ok()?
            .history()
            .text(commit, Manifest::FILE_NAME)
            .ok()??;
        Some(crate::migrate::historical(&text).into_owned())
    };
    let bases = views
        .store_handle(vcs, dir)
        .and_then(|store| store.history().merge_bases(&ours, &theirs))
        .unwrap_or_default();
    let base = <[CommitId; 1]>::try_from(bases)
        .ok()
        .and_then(|[only]| text(&only))
        .filter(|text| Manifest::from_toml_str(text).is_ok());
    [base, text(&ours), text(&theirs)]
}

struct MemberReach<'a> {
    views: &'a crate::views::Views,
    root: Option<&'a Path>,
    manifests: Vec<Manifest>,
}

impl Reach for MemberReach<'_> {
    fn reaches(&self, member: &RepoPath, ancestor: &CommitId, of: &CommitId) -> Option<bool> {
        let entry = self
            .manifests
            .iter()
            .find_map(|manifest| manifest.get_entry(member))?;
        self.views
            .store_handle(
                &*vcs_for(entry.vcs_type),
                &self.root?.join(member.as_path()),
            )
            .ok()?
            .history()
            .is_ancestor(ancestor, of)
            .ok()
    }
}
