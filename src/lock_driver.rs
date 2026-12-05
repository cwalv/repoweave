//! The lock merge driver: the command the VCS runs to merge `rwv.lock` in a
//! merge rwv does not make, the setup that has it run, and the refusals that
//! hold every verb off a project whose setup or lock it leaves unsettled.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::check::MissingLockMergeDriverKind;
use crate::diagnosis::{ChoiceId, Report, State};
use crate::lock_merge::{merge_pins, Held, PinFinding, PinMerge, Reach};
use crate::manifest::{LockEntry, LockFile, Manifest, RepoPath};
use crate::vcs::{vcs_for, Checkout, CommitId, DeclareIn, LockDriverPart, MergeDriver, Vcs};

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
        views.finish_own_in(vcs, dir, crate::vcs::Operation::Commit)?;
        crate::test_pause::point("migrate:lock-driver:declaration");
        let head = views.head(vcs, dir).ok();
        let rewritten = match &head {
            Some(head) => driver.declare(&checkout, DeclareIn::Commit(head.id()))?,
            None => None,
        };
        match (&rewritten, views.mid_operation(vcs, dir)) {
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
/// Pins merge three-way by [`merge_pins`]. Which branch each side declares a
/// member on is read from each side's `rwv.toml` at its commit, where the VCS
/// names both commits; where it does not, any member the two sides moved
/// differently is left for the operator, because the rule that settles it
/// turns on what each side declares. A member left unsettled leaves the whole
/// file conflicted: both locks, between conflict markers, which no verb reads
/// as a lock.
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
    let (written, outcome) = match decided {
        Ok(lock) => {
            let mut json =
                serde_json::to_string_pretty(&lock).context("failed to serialize lock file")?;
            json.push('\n');
            (json, DriverOutcome::Merged)
        }
        Err(unsettled) => {
            for line in &unsettled {
                eprintln!("rwv lock --merge-driver: {line}");
            }
            (
                conflicted(&yours_text, &incoming_text),
                DriverOutcome::Conflicted,
            )
        }
    };
    std::fs::write(yours, written)
        .with_context(|| format!("failed to write {}", yours.display()))?;
    Ok(outcome)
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

/// A lock's pins, or why it does not read: it does not parse, pins a member by
/// anything but a commit id, or a newer rwv wrote it.
fn pins_of(dir: &Path, text: &str) -> anyhow::Result<(Held, BTreeMap<RepoPath, LockEntry>)> {
    if let Some(refusal) =
        crate::migrate::earlier_lock(text, &PathBuf::from(LockFile::path_in(dir).to_string()))
    {
        return Err(refusal);
    }
    let lock = LockFile::from_json_str(text)?;
    let mut held = Held::default();
    for (path, entry) in lock.iter_entries() {
        held.pins.insert(path.clone(), entry.version.clone());
    }
    Ok((held, lock.repo_map().clone()))
}

fn decide(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    texts: [&str; 3],
) -> Result<LockFile, Vec<String>> {
    let [base, yours, incoming] = texts.map(|text| pins_of(dir, text));
    let (base, yours, incoming) = match (base, yours, incoming) {
        (Ok(base), Ok(yours), Ok(incoming)) => (base, yours, incoming),
        (base, yours, incoming) => {
            return Err([("base", base), ("yours", yours), ("incoming", incoming)]
                .into_iter()
                .filter_map(|(side, read)| read.err().map(|e| (side, e)))
                .map(|(side, e)| {
                    format!(
                        "the {side} rwv.lock does not read: {}; left conflicted",
                        e.chain()
                            .map(ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(": ")
                    )
                })
                .collect());
        }
    };
    let (mut base_held, base_entries) = base;
    let (mut yours_held, yours_entries) = yours;
    let (mut incoming_held, incoming_entries) = incoming;

    let sides = vcs
        .open(dir)
        .ok()
        .zip(vcs.project_store().and_then(|p| p.merge_driver()))
        .and_then(|(checkout, driver): (Checkout, &dyn MergeDriver)| {
            driver.merging_commits(&checkout)
        });
    let mut ours_manifest = None;
    if let Some((ours_commit, theirs_commit)) = &sides {
        yours_held.declared = declared_at(vcs, views, dir, ours_commit);
        incoming_held.declared = declared_at(vcs, views, dir, theirs_commit);
        if let Ok([only]) = <[CommitId; 1]>::try_from(
            views
                .store_handle(vcs, dir)
                .and_then(|store| store.history().merge_bases(ours_commit, theirs_commit))
                .unwrap_or_default(),
        ) {
            base_held.declared = declared_at(vcs, views, dir, &only);
        }
        ours_manifest = manifest_at(vcs, views, dir, ours_commit);
    }

    let members: BTreeSet<&RepoPath> = base_held
        .pins
        .keys()
        .chain(yours_held.pins.keys())
        .chain(incoming_held.pins.keys())
        .collect();
    let mut merged_declared = BTreeMap::new();
    let mut undecided = BTreeSet::new();
    for member in members {
        let branch = three_way(
            base_held.declared.get(member),
            yours_held.declared.get(member),
            incoming_held.declared.get(member),
        );
        match branch {
            Some(Some(branch)) => {
                merged_declared.insert(member.clone(), branch.clone());
            }
            Some(None) | None => {
                undecided.insert(member.clone());
                merged_declared.insert(member.clone(), String::new());
            }
        }
    }

    let reach = MemberReach {
        views,
        root: weave_root_of(dir),
        manifest: ours_manifest.as_ref(),
    };
    let merged = merge_pins(
        &PinMerge {
            base: Some(&base_held),
            first: &yours_held,
            second: &incoming_held,
            merged_declared: &merged_declared,
            member_merges: &BTreeMap::new(),
        },
        &reach,
    );

    let mut unsettled = Vec::new();
    for finding in &merged.findings {
        match finding {
            PinFinding::Unmerged {
                member,
                first,
                second,
            } => unsettled.push(format!(
                "{member}: both sides moved the pin under one branch and neither contains the \
                 other ({} and {}); left conflicted with both pins marked",
                first.short(),
                second.short()
            )),
            PinFinding::DeclaredDiffer {
                member,
                kept_pin,
                other_pin,
                ..
            } if undecided.contains(member) => unsettled.push(format!(
                "{member}: the sides pin {} and {}, and which branch the merge keeps for it is \
                 not known here; left conflicted with both pins marked",
                kept_pin.short(),
                other_pin.short()
            )),
            PinFinding::DeclaredDiffer {
                member,
                kept_pin,
                other_pin,
                ..
            } => eprintln!(
                "rwv lock --merge-driver: {member}: the sides declare it differently; kept the \
                 pin {} of the branch the merge keeps; the other side's {} is not carried",
                kept_pin.short(),
                other_pin.short()
            ),
        }
    }
    if !unsettled.is_empty() {
        return Err(unsettled);
    }

    let mut lock = LockFile {
        repositories: BTreeMap::new(),
    };
    for (member, pin) in &merged.pins {
        let entry = [&yours_entries, &incoming_entries, &base_entries]
            .into_iter()
            .filter_map(|entries| entries.get(member))
            .find(|entry| &entry.version == pin)
            .expect("a merged pin is one a side holds");
        lock.insert_entry(member.clone(), entry.clone());
    }
    Ok(lock)
}

/// The three-way merge of one value: `Some` with the merged value, `None`
/// when both sides changed it differently.
fn three_way<'a, T: PartialEq>(
    base: Option<&'a T>,
    yours: Option<&'a T>,
    incoming: Option<&'a T>,
) -> Option<Option<&'a T>> {
    if yours == incoming || incoming == base {
        Some(yours)
    } else if yours == base {
        Some(incoming)
    } else {
        None
    }
}

fn manifest_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
) -> Option<Manifest> {
    let text = views
        .store_handle(vcs, dir)
        .ok()?
        .history()
        .text(commit, Manifest::FILE_NAME)
        .ok()??;
    Manifest::reads_at_commit(&text)
}

fn declared_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    commit: &CommitId,
) -> BTreeMap<RepoPath, String> {
    manifest_at(vcs, views, dir, commit)
        .map(|manifest| {
            manifest
                .iter_entries()
                .map(|(path, entry)| {
                    (
                        path.clone(),
                        entry.branch.local_counterpart().as_str().to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

fn weave_root_of(dir: &Path) -> Option<&Path> {
    dir.ancestors()
        .skip(1)
        .find(|candidate| crate::workspace::is_workspace_root(candidate))
}

struct MemberReach<'a> {
    views: &'a crate::views::Views,
    root: Option<&'a Path>,
    manifest: Option<&'a Manifest>,
}

impl Reach for MemberReach<'_> {
    fn reaches(&self, member: &RepoPath, ancestor: &CommitId, of: &CommitId) -> Option<bool> {
        let entry = self.manifest?.get_entry(member)?;
        let store = self
            .views
            .store_handle(
                &*vcs_for(entry.vcs_type),
                &self.root?.join(member.as_path()),
            )
            .ok()?;
        match store.history().is_ancestor(ancestor, of) {
            Err(crate::vcs::VcsError::NotInStore { .. }) => Some(false),
            reached => reached.ok(),
        }
    }
}
