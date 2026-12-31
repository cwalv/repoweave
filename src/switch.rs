//! `rwv switch` and `rwv branch create`: open a weave branch in place. Both
//! judge every repo they would move before anything moves. A create has the
//! record and every checkout in one plan; a switch puts the project repo on the
//! branch, and then aligns the members.

mod planned;

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::add_remove::find_project;
use crate::alignment::{Accounting, Aligned, Aligner, Departure, Member};
use crate::branch::{
    checked_out, feature_record, judge_lookup, judge_name_taken, label, target_recorded_lines,
    write_refusal, Moving,
};
use crate::diagnosis::{ChoiceId, Judged, Report, State};
use crate::manifest::{LockFile, Manifest, ProjectName, RepoKey};
use crate::member_branch::{Creation, EntryStep};
use crate::names::{judge_feature_names, NameScan};
use crate::plan::linked::On as PutOn;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft};
use crate::records::planned::RecordsAt;
use crate::records::{
    BranchName, Entry, Lookup, NameError, Record, RecordsTo, Store, Unchanged, View, Write,
};
use crate::refusal::{refusal, RefusalKind};
use crate::uncommitted::JudgedCheckout;
use crate::vcs::{
    project_vcs, short_revision, vcs_for, On, OnTheWay, RawRefName, RemoteTip, ResolvedRevisionId,
    Upstream, Vcs, VcsError,
};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, PathAt, StoreAt};
use crate::whose::parts::ProjectFiles;
use crate::whose::Kept;
use crate::workspace::WorkspaceContext;
use planned::{Came, LackedPins, Moves, Onto, Room};

/// How an opening spells the branch's use, where the record does not say.
#[derive(Debug, Clone)]
pub enum Spelling {
    Target(String),
    Declared,
}

/// What `rwv branch create` is asked to do.
#[derive(Debug, Clone)]
pub struct Create {
    pub branch: String,
    pub spelling: Option<Spelling>,
    pub at: Option<String>,
    pub entries: Vec<crate::member_branch::BranchEntry>,
}

/// What `rwv switch` is asked to do.
#[derive(Debug, Clone)]
pub enum Switch {
    Branch(String),
    Detach(String),
}

const CREATE: &str = "branch create";
const SWITCH: &str = "switch";

pub(crate) fn named(
    vcs: &dyn Vcs,
    project: &ProjectName,
    dir: &Path,
    text: &str,
    verb: &'static str,
) -> anyhow::Result<BranchName> {
    match BranchName::parse(vcs, text) {
        Ok(name) => Ok(name),
        Err(NameError::Reserved) => Err(State::NameReserved
            .of(label(project))
            .subject(text)
            .checkout(dir)
            .by_verb(verb)
            .only(&[ChoiceId::AnotherName])
            .judge(vcs)
            .refused()),
        Err(NameError::Invalid(e)) => Err(refusal(
            RefusalKind::InvalidRefName,
            format!("`{text}` is not a usable branch name: {e:#}"),
        )),
    }
}

/// The project repo's files as the workspace will read them at `at`: the
/// working tree's where `at` is the commit checked out, else the commit's. One
/// that only a move of the branch left behind reads as that commit has it.
/// The manifest is its own result, since a pre-schema one moves the project
/// repo alone; a lock that is there and does not read is an error.
pub(crate) fn project_files(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    at: &ResolvedRevisionId,
) -> anyhow::Result<(anyhow::Result<Manifest>, Option<LockFile>)> {
    if &views.head(vcs, dir)? == at {
        let behind = crate::uncommitted::read_drift(vcs, views, dir).unwrap_or_default();
        let is_behind = [Manifest::FILE_NAME, LockFile::FILE_NAME].map(|n| behind.refreshes(n));
        if is_behind == [true, true] {
            return committed_files(vcs, views, dir, at);
        }
        let text = match LockFile::path_in(dir).read_to_string() {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let lock = crate::lock::lock_held(text.as_deref(), dir, crate::lock::LockSite::Checkout)?;
        let here = (Manifest::from_path(&dir.join(Manifest::FILE_NAME)), lock);
        return Ok(match is_behind {
            [false, false] => here,
            [is_behind, _] => {
                let committed = committed_files(vcs, views, dir, at)?;
                match is_behind {
                    true => (committed.0, here.1),
                    false => (here.0, committed.1),
                }
            }
        });
    }
    committed_files(vcs, views, dir, at)
}

/// The manifest and lock the project repo holds at the commit `at`, whatever
/// its working tree says.
pub(crate) fn committed_files(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    at: &ResolvedRevisionId,
) -> anyhow::Result<(anyhow::Result<Manifest>, Option<LockFile>)> {
    let store = views.store_handle(vcs, dir)?;
    let files = [Manifest::FILE_NAME, LockFile::FILE_NAME];
    let [manifest, lock] = store.history().texts_at(at.id(), files)?;
    let manifest = manifest
        .map_err(anyhow::Error::from)
        .and_then(|text| {
            text.ok_or_else(|| crate::refusal::file_not_at(dir, at.id(), Manifest::FILE_NAME))
        })
        .and_then(|text| Manifest::at_commit(&text, dir, at.id()));
    let lock = crate::lock::lock_held(
        lock?.as_deref(),
        dir,
        crate::lock::LockSite::Commit(at.id()),
    )?;
    Ok((manifest, lock))
}

/// Every uncommitted name in the project repo that matters to a move of its
/// checkout: tracked files with changes, and `rwv.toml` or `rwv.lock` where
/// untracked.
pub(crate) fn uncommitted_names(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> anyhow::Result<Vec<String>> {
    let mut names = views.checkout(vcs, dir).map(|view| view.tracked_paths())?;
    let tracked = views.tracked(vcs, dir)?;
    for name in [Manifest::FILE_NAME, LockFile::FILE_NAME] {
        if dir.join(name).exists() && !tracked.holds(name) {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

/// What the move of the project repo's checkout is held back by.
pub(crate) struct ProjectMove<'a> {
    pub(crate) project: &'a ProjectName,
    /// The weave root the project's integrations author into.
    pub(crate) root: &'a Path,
    pub(crate) dir: &'a Path,
    pub(crate) detached: bool,
    pub(crate) verb: &'static str,
    /// The files that refuse the move where uncommitted.
    pub(crate) refused_files: &'static [&'static str],
    /// The commit the checkout ends at, where it is not the one it is at.
    pub(crate) destination: Option<&'a ResolvedRevisionId>,
}

/// A move judged clear to run, holding the files the project's integrations
/// own that the checkout holds untracked where the destination tracks them
/// byte for byte: the move writes each back as it stood.
#[must_use = "a judged move takes those files out of its way just before it runs"]
pub(crate) struct JudgedMove {
    dir: PathBuf,
    regenerable: Vec<(String, Vec<u8>)>,
    generated: Vec<String>,
    /// With the bytes rwv left them with.
    rwvs: Vec<(String, Vec<u8>)>,
    /// New files with the very bytes the move brings.
    same: Vec<String>,
}

fn bytes_of(dir: &Path, paths: &[String]) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
    let read = paths.iter().map(|path| {
        let file = dir.join(path);
        let bytes = std::fs::read(&file);
        let bytes = bytes.with_context(|| format!("failed to read {}", file.display()))?;
        Ok((path.clone(), bytes))
    });
    read.collect()
}

impl JudgedMove {
    /// Take what isn't committed out of the generated files, for the move
    /// brings its own. What rwv didn't write itself is kept first, and named on
    /// stderr.
    pub(crate) fn take_out_generated(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        project: &ProjectName,
    ) -> anyhow::Result<()> {
        let changed = bytes_of(&self.dir, &self.generated)?;
        let kept = self.kept();
        let name = label(project).to_string();
        let of = (self.dir.as_path(), name.as_str());
        let point = crate::activate::keep_before_it_goes(vcs, views, of, &kept)?;
        let captured = changed.iter().chain(&self.rwvs);
        let captured: Vec<(&Path, &[u8])> = captured
            .map(|(path, bytes)| (Path::new(path), bytes.as_slice()))
            .collect();
        views.discard_captured(vcs, &self.dir, &captured)?;
        if let Some(point) = point {
            point.say();
        }
        Ok(())
    }

    /// What is kept in a restore point before it goes.
    fn kept(&self) -> Vec<Kept> {
        let at = CheckoutAt(self.dir.clone());
        let of = |path: &String| PathAt::new(&at, crate::tree_path::TreePath::of_text(path));
        let generated = self.generated.iter();
        generated
            .map(|path| Kept::GeneratedFile(of(path)))
            .collect()
    }

    /// Every file that makes room for what the move brings.
    fn makes_room(self) -> Vec<String> {
        let rwvs = self.rwvs.into_iter().map(|(path, _)| path);
        let changed = self.generated.into_iter().chain(rwvs);
        changed.chain(self.same).collect()
    }

    /// The files [`JudgedMove::clear`] removes, for a caller that journals
    /// them first.
    pub(crate) fn regenerable_paths(&self) -> Vec<String> {
        self.regenerable
            .iter()
            .map(|(path, _)| path.clone())
            .collect()
    }

    /// Remove the files the move writes back byte for byte, each only while it
    /// still holds the bytes it was judged by; run just before the move. A
    /// file edited since stays, and the move refuses over it.
    pub(crate) fn clear(self, views: &crate::views::Views) -> anyhow::Result<()> {
        if !self.regenerable.is_empty() {
            crate::test_pause::point("move-clearing");
        }
        for (path, judged) in &self.regenerable {
            let file = self.dir.join(crate::path_spelling::native_relative(path));
            if std::fs::read(&file).ok().as_ref() == Some(judged) {
                std::fs::remove_file(&file)?;
            }
        }
        if !self.regenerable.is_empty() {
            views.wrote_files(&self.dir);
        }
        Ok(())
    }
}

impl ProjectMove<'_> {
    /// Refuse the uncommitted files the move refuses, and every edited file
    /// the move to the destination would overwrite.
    pub(crate) fn judge(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        report: &mut Report,
    ) -> anyhow::Result<JudgedMove> {
        self.judge_beside(vcs, views, &[], report)
    }

    /// [`ProjectMove::judge`] for a plan that brings the paths `behind` along by
    /// itself.
    fn judge_beside(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        behind: &[String],
        report: &mut Report,
    ) -> anyhow::Result<JudgedMove> {
        let regenerable = match self.destination {
            Some(to) => crate::activate::regenerable_in_the_way(
                vcs,
                views,
                self.root,
                self.project,
                to.id(),
            )?,
            None => Vec::new(),
        };
        let files: Vec<String> = uncommitted_names(vcs, views, self.dir)?
            .into_iter()
            .filter(|name| self.refused_files.contains(&name.as_str()) && !behind.contains(name))
            .collect();
        let apart = [&files, behind].concat();
        let at = JudgedCheckout::here(label(self.project), self.dir);
        let (held, found) = match self.destination {
            Some(to) => {
                let session = crate::workspace::WorkspaceSession::new(self.root);
                let manifest = Manifest::from_path(&self.dir.join(Manifest::FILE_NAME)).ok();
                let own = manifest.as_ref().map(|manifest| {
                    ProjectFiles::new(vcs, &session, self.project, manifest, manifest)
                });
                at.held_on_the_way(vcs, views, to.id(), own.as_ref(), &apart)?
            }
            None => (at.held_by_operation(vcs, views)?, OnTheWay::default()),
        };
        report.extend(held.map(|held| held.judge(vcs)));
        let seen = views.checkout(vcs, self.dir)?;
        if !files.is_empty() && !seen.carry_holds() {
            let choice = if self.detached {
                ChoiceId::C30
            } else {
                ChoiceId::C5
            };
            report.add(
                State::EditsLockFilesUncommitted
                    .of(label(self.project))
                    .listing(files)
                    .checkout(self.dir)
                    .bind("<W>", "<W>")
                    .by_verb(self.verb)
                    .only(&[choice])
                    .judge(vcs),
            );
        }
        Ok(JudgedMove {
            dir: self.dir.to_path_buf(),
            regenerable,
            generated: found.generated,
            rwvs: bytes_of(self.dir, &found.rwvs)?,
            same: found.same,
        })
    }
}

/// Each member the workspace has on disk that moving the project repo to the
/// branch would move, judged as alignment would judge it.
fn judge_members(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    aligner: &Aligner,
    manifest: &Manifest,
    lock: Option<&LockFile>,
    report: &mut Report,
) -> anyhow::Result<()> {
    for (path, entry) in manifest.iter_entries() {
        let dir = ctx.active_path().join(path.as_path());
        if !dir.exists() || crate::workweave::is_dangling_link(&dir) {
            continue;
        }
        let vcs = vcs_for(entry.vcs_type);
        let member = Member {
            path,
            entry,
            dir: &dir,
            vcs: vcs.as_ref(),
        };
        if !views.handle(vcs.as_ref(), &dir).is_ok() {
            continue;
        }
        if aligner.stand_in(views, &member).is_some() {
            continue;
        }
        let plan = aligner.plan(views, &member, lock)?;
        aligner.refuse_claimed(views, &member, &plan)?;
        for judged in aligner.blocked(views, &member, &plan, path)? {
            report.add(judged);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn judge_members_at(
    ctx: &WorkspaceContext,
    project: &ProjectName,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    at: &ResolvedRevisionId,
    branch: Option<(&BranchName, &Record)>,
    report: &mut Report,
) -> anyhow::Result<()> {
    let (manifest, lock) = project_files(vcs, views, dir, at)?;
    let manifest = match views.head(vcs, dir)? == *at {
        true => manifest,
        false => {
            crate::cherry_pick::refuse_unparseable_at(vcs, label(project), dir, at.id(), manifest)?
        }
    };
    let Ok(manifest) = manifest else {
        return Ok(());
    };
    let aligner = Aligner::prospective(
        views,
        ctx.active_path(),
        project,
        Accounting::scan_sharing(views, ctx.primary_path(), ctx.active_path(), project)?,
        branch,
    )?;
    judge_members(views, ctx, &aligner, &manifest, lock.as_ref(), report)
}

/// The copy of `branch` a remote holds that this clone takes it from: the
/// only one, else the project's home remote's.
fn remote_copy(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &RawRefName,
) -> anyhow::Result<Option<RemoteTip>> {
    let view = views.store(vcs, dir)?;
    let copies = view.copies_of(branch);
    Ok(match copies.as_slice() {
        [] => None,
        [only] => Some(only.clone()),
        several => match view.project_url_remote() {
            Some(url_remote) => {
                let home = view.home_remote(&url_remote);
                several.iter().find(|copy| copy.remote == home).cloned()
            }
            None => None,
        },
    })
}

pub(crate) fn no_such_branch(
    vcs: &dyn Vcs,
    project: &ProjectName,
    dir: &Path,
    what: impl std::fmt::Display,
    verb: &'static str,
) -> Judged {
    State::NameNoSuchBranch
        .of(label(project))
        .project_repo()
        .subject(what)
        .checkout(dir)
        .by_verb(verb)
        .only(&[ChoiceId::C33])
        .judge(vcs)
}

fn after_project_move(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    project: &ProjectName,
    dir: &Path,
    verb: &'static str,
) -> anyhow::Result<()> {
    Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
    let aligned = crate::update::align_after_switch(views, ctx, verb);
    crate::activate::author_what_the_branch_lacks(views, ctx.active_path(), project)?;
    aligned
}

/// A failed record computation as the judged line of the state it is: the
/// target that lacks a record, the cycle, the record that does not read.
fn judged_write_error(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    store: &Store<'_>,
    project: &ProjectName,
    dir: &Path,
    branch: &BranchName,
    error: crate::records::WriteError,
) -> anyhow::Result<Judged> {
    use crate::records::WriteError;
    match error {
        WriteError::Cycle(chain) => judge_lookup(
            vcs,
            views,
            store,
            project,
            dir,
            branch,
            Lookup::Cycle(chain),
        ),
        WriteError::TargetUnrecorded(target) | WriteError::Unrecorded(target) => {
            judge_lookup(vcs, views, store, project, dir, &target, Lookup::Unrecorded)
        }
        WriteError::TargetUnreadable(target, lookup) => {
            judge_lookup(vcs, views, store, project, dir, &target, lookup)
        }
        other => Err(write_refusal(
            vcs, views, store, project, dir, branch, other,
        )),
    }
}

fn spelled_record(
    view: &View,
    branch: &BranchName,
    spelling: &Spelling,
    parse: &dyn Fn(&str) -> anyhow::Result<BranchName>,
) -> anyhow::Result<Result<Record, crate::records::WriteError>> {
    Ok(match spelling {
        Spelling::Declared => Ok(Record::Declared),
        Spelling::Target(target) => feature_record(view, branch, &parse(target)?),
    })
}

pub(crate) fn spelling_agrees(
    view: &View,
    branch: &BranchName,
    spelling: &Spelling,
    existing: &Record,
    vcs: &dyn Vcs,
    (project, dir, verb): (&ProjectName, &Path, &'static str),
) -> anyhow::Result<bool> {
    let parse = |text: &str| named(vcs, project, dir, text, verb);
    Ok(match spelled_record(view, branch, spelling, &parse)? {
        Ok(spelled) => agrees(existing, &spelled),
        Err(_) => false,
    })
}

fn agrees(existing: &Record, spelled: &Record) -> bool {
    match (existing, spelled) {
        (Record::Declared, Record::Declared) => true,
        (Record::Feature { target: a, .. }, Record::Feature { target: b, .. }) => a == b,
        _ => false,
    }
}

/// Where a created branch starts.
#[derive(Clone, Copy)]
enum Start<'a> {
    At(&'a str),
    Head,
    TargetTip(&'a RawRefName),
}

/// What a create judged: the branch, its record (`None` where the record did
/// not compute, which the report says), where it starts, and the parent
/// project repo's own commit.
pub(crate) struct Planned {
    pub new: BranchName,
    pub record: Option<Record>,
    pub start: ResolvedRevisionId,
    pub head: ResolvedRevisionId,
    pub detached: bool,
}

/// The rules `branch create` and `workweave create` share for a new branch:
/// its name, the spelling that records it, where it starts, and whether any
/// repo of the workspace already has it, by the records in `view`. Everything it
/// finds goes into `report`; nothing is written.
#[allow(clippy::too_many_arguments)]
pub(crate) fn judge_creation(
    view: &View,
    ctx: &WorkspaceContext,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    branch: &str,
    spelling: Option<&Spelling>,
    at: Option<&str>,
    verb: &'static str,
    from_commits: bool,
    report: &mut Report,
) -> anyhow::Result<Option<Planned>> {
    let parse = |text: &str| named(vcs, project, dir, text, verb);
    let new = parse(branch)?;
    let current = checked_out(vcs, views, dir)?;
    let detached = current.is_none();
    let head = views.head(vcs, dir)?;

    let target = match (spelling, &current) {
        (Some(Spelling::Declared), _) => None,
        (Some(Spelling::Target(text)), _) => Some(parse(text)?),
        (None, Some(text)) => Some(parse(text)?),
        (None, None) => {
            return Err(crate::branch::refuse_off_branch(
                vcs,
                views,
                dir,
                project,
                verb,
                "a bare create has no branch to land into; spell it with `--target <T>` or \
                 `--declared`",
            ));
        }
    };

    let record = match &target {
        None => Some(Record::Declared),
        Some(target) => match feature_record(view, &new, target) {
            Ok(record) => Some(record),
            Err(error) => {
                let store = Store::open(vcs, views, dir)?;
                report.add(judged_write_error(
                    vcs, views, &store, project, dir, &new, error,
                )?);
                None
            }
        },
    };

    let target_raw = target.as_ref().map(|t| RawRefName::new(t.as_str()));
    let start_from = match (at, &target_raw) {
        (Some(rev), _) => Start::At(rev),
        (None, _) if detached => Start::Head,
        (None, None) => Start::Head,
        (None, Some(target_raw)) => Start::TargetTip(target_raw),
    };
    let start = match start_from {
        Start::At(rev) => match views
            .handle(vcs, dir)?
            .resolve_spelled(&crate::vcs::Spelled::by_operator(rev))?
        {
            Some(at) => Some(at),
            None => {
                report.add(no_such_branch(vcs, project, dir, rev, verb));
                None
            }
        },
        Start::Head => Some(head.clone()),
        Start::TargetTip(target_raw) => {
            let home = views
                .store(vcs, dir)
                .map(|view| view.project_url_remote())?;
            match crate::push_branch::newer_of_branch_and_upstream(
                vcs,
                views,
                dir,
                target_raw,
                home.as_ref(),
            )? {
                crate::push_branch::NewerOfBranchAndUpstream::Tip(tip) => Some(tip),
                crate::push_branch::NewerOfBranchAndUpstream::Diverged { local, .. } => {
                    diverged_start(vcs, views, project, dir, target_raw, verb, report)?;
                    Some(local)
                }
                crate::push_branch::NewerOfBranchAndUpstream::Nowhere => {
                    report.add(no_such_branch(vcs, project, dir, target_raw.as_str(), verb));
                    None
                }
            }
        }
    };

    let Some(start) = start else {
        return Ok(None);
    };
    report_names(
        ctx,
        vcs,
        views,
        project,
        dir,
        &new,
        record.as_ref(),
        &start,
        verb,
        from_commits,
        report,
    )?;
    Ok(Some(Planned {
        new,
        record,
        start,
        head,
        detached,
    }))
}

/// Write `record` as the record of `new`, a branch that now exists,
/// reporting a record it replaced because its branch existed nowhere.
pub(crate) fn write_created_record(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    new: &BranchName,
    record: &Record,
) -> anyhow::Result<Option<String>> {
    let store = Store::open(vcs, views, dir)?;
    let replaced = store.settle().ok().and_then(|view| view.entry(new));
    let written = store
        .write_created(|view| {
            Ok(vec![Write {
                branch: new.clone(),
                record: as_it_stands(view, new, record)?,
            }])
        })
        .map_err(|e| write_refusal(vcs, views, &store, project, dir, new, e));
    written?;
    Ok(replaced.map(|old| replaced_line(new, &old)))
}

/// `record` with the mode that its target has in `view`.
pub(crate) fn as_it_stands(
    view: &View,
    new: &BranchName,
    record: &Record,
) -> Result<Record, crate::records::WriteError> {
    match record {
        Record::Declared => Ok(Record::Declared),
        Record::Feature { target, .. } => feature_record(view, new, target),
    }
}

pub(crate) fn replaced_line(new: &BranchName, old: &Entry) -> String {
    let was = match old {
        Entry::Value(old) => old.to_string(),
        Entry::Conflict(..) => "conflict".to_owned(),
        Entry::Unreadable(why) => format!("unreadable: {why}"),
    };
    format!("replaced the record of {new}: its branch exists nowhere ({was})")
}

/// `rwv branch create <W> [--target <T> | --declared] [--at <rev>]`: the project
/// repo and its members onto the new branch in one plan. The member entries it is
/// given are set after that.
pub fn run_create(
    ctx: &WorkspaceContext,
    request: Create,
    output: crate::parallel::OutputMode,
) -> anyhow::Result<()> {
    let diverted = output.is_json().then(crate::stdout::Diverted::begin);
    let (project, dir) = find_project(ctx)?;
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    let first = Views::new();
    let seen = first.finish_keyless(vcs, &dir, crate::vcs::Operation::Switch)?;
    crate::vcs::refuse_interrupted(&dir, (*seen).clone())?;
    let moving = Moves {
        ctx,
        project: &project,
        dir: &dir,
        vcs,
        store: StoreAt(first.store_handle(vcs, &dir)?.shared_dir().to_path_buf()),
        verb: CREATE,
    };
    let first = RefCell::new(Some(first));
    let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>, lacks: &mut LackedPins| {
        let views = first.take().unwrap_or_default();
        creates(&moving, &request, &views, (asking, draft), lacks)
    };
    let (created, ended) = moving.written(request.args(), &look)?;
    let Created {
        new,
        record,
        start,
        steps,
        began,
        replaced,
        members,
    } = created;
    began.iter().for_each(|line| eprintln!("{line}"));
    replaced.iter().for_each(|line| outln!("{line}"));
    let at = start.id().as_str();
    outln!("created {new} at {}: {record}", short_revision(at));
    let views = &Views::new();
    if let Record::Feature { target, as_mode } = &record {
        for line in target_recorded_lines(vcs, views, &dir, &new, target, *as_mode)? {
            outln!("{line}");
        }
    }
    moving.finishes(views, members, &ended)?;
    crate::activate::author_what_the_branch_lacks(views, ctx.active_path(), &project)?;
    let opts = crate::activate::ActivateOptions::default();
    crate::member_branch::apply_entries(views, ctx, CREATE, &steps, opts)?;
    if diverted.is_some() {
        drop(diverted);
        crate::branch::print_envelope(&crate::branch::BranchCreateJsonOutput {
            schema_url: crate::branch::BRANCH_CREATE_SCHEMA_URL.to_owned(),
            branch: new.to_string(),
            record: crate::branch::value_output(&record),
            at: at.to_owned(),
        })?;
    }
    Ok(())
}

/// A new branch as it is planned, with what is said once it is there.
struct Created {
    new: BranchName,
    record: Record,
    start: ResolvedRevisionId,
    steps: Vec<EntryStep>,
    /// How the records branch came to be, where it wasn't there.
    began: Option<String>,
    replaced: Option<String>,
    members: Came,
}

fn creates(
    moving: &Moves<'_>,
    request: &Create,
    views: &Views,
    (asking, draft): (&Snapshot<'_>, &mut Draft<Commit>),
    lacks: &mut LackedPins,
) -> anyhow::Result<Created> {
    let &Moves {
        ctx,
        project,
        dir,
        vcs,
        ..
    } = moving;
    moving.asks(asking, views)?;
    let behind = JudgedCheckout::here(label(project), dir).left_by_a_move(vcs, views)?;
    let behind = behind.map_err(|held| held.project_repo().judge(vcs).refused())?;
    let mut report = Report::default();
    let records = RecordsAt::asked(asking, vcs, views, dir, &moving.store)?;
    let planned = judge_creation(
        records.view(),
        ctx,
        vcs,
        views,
        project,
        dir,
        &request.branch,
        request.spelling.as_ref(),
        request.at.as_deref(),
        CREATE,
        false,
        &mut report,
    )?;
    let Some(planned) = planned else {
        return Err(refused(report));
    };
    let Planned {
        new, record, start, ..
    } = planned;
    let at_head = start == planned.head;
    let way = ProjectMove {
        project,
        root: ctx.active_path(),
        dir,
        detached: planned.detached,
        verb: CREATE,
        refused_files: match at_head {
            true => &[],
            false => &[LockFile::FILE_NAME],
        },
        destination: (!at_head).then_some(&start),
    };
    let way = way.judge_beside(vcs, views, &behind.stale(), &mut report)?;
    let Some(record) = record else {
        return Err(refused(report));
    };
    let (manifest, lock) = project_files(vcs, views, dir, &start)?;
    let manifest = manifest?;
    let branch = BranchAt {
        store: moving.store.clone(),
        branch: RawRefName::new(new.as_str()),
    };
    let onto = Onto {
        on: PutOn::New(branch, start.id().clone()),
        branch: Some((&new, &record)),
        manifest: &manifest,
        lock: lock.as_ref(),
        kept: way.kept(),
        room: Room::of(&label(project), &behind, way.makes_room()),
    };
    let members = moving.judges(views, &onto, &mut report, lacks)?;
    let steps = match request.entries.is_empty() {
        true => Vec::new(),
        false => crate::member_branch::judge_entries(
            views,
            ctx,
            CREATE,
            (manifest.clone(), lock.clone()),
            (&new, &record),
            &request.entries,
            true,
            &mut report,
        )?,
    };
    report.into_result()?;

    let members = moving.leads(views, (asking, draft), &onto, members)?;
    let had = records.view().entry(&new);
    let to = RecordsTo {
        writes: vec![Write {
            branch: new.clone(),
            record: record.clone(),
        }],
        drops: Vec::new(),
        unchanged: Unchanged::Commit,
    };
    let written = match records.leads(draft, &to) {
        Ok(written) => written,
        Err(why) => {
            let store = Store::open(vcs, views, dir)?;
            return Err(write_refusal(vcs, views, &store, project, dir, &new, why));
        }
    };
    Ok(Created {
        replaced: had.map(|had| replaced_line(&new, &had)),
        new,
        record,
        start,
        steps,
        began: written.began.map(|began| began.to_string()),
        members,
    })
}

fn refused(report: Report) -> anyhow::Error {
    report
        .into_result()
        .expect_err("what is in the way was reported")
}

impl Create {
    /// The arguments as a person types them.
    fn args(&self) -> Vec<String> {
        let mut args = vec![self.branch.clone()];
        let mut flag = |flag: &str, value: String| args.extend([flag.to_owned(), value]);
        match &self.spelling {
            Some(Spelling::Target(target)) => flag("--target", target.clone()),
            Some(Spelling::Declared) => flag("--declared", String::new()),
            None => {}
        }
        if let Some(at) = &self.at {
            flag("--at", at.clone());
        }
        for entry in &self.entries {
            let sets = match entry.creation {
                Creation::Existing => "--set-branch",
                Creation::New => "--set-new-branch",
            };
            flag(sets, format!("{}={}", entry.member, entry.branch));
            if let Some(rev) = &entry.rev {
                flag("--pin", format!("{}={rev}", entry.member));
            }
        }
        args.retain(|arg| !arg.is_empty());
        args
    }
}

fn diverged_start(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    target: &RawRefName,
    verb: &'static str,
    report: &mut Report,
) -> anyhow::Result<()> {
    let home = views
        .store(vcs, dir)
        .map(|view| view.project_url_remote())?;
    let crate::push_branch::NewerOfBranchAndUpstream::Diverged { upstream, .. } =
        crate::push_branch::newer_of_branch_and_upstream(vcs, views, dir, target, home.as_ref())?
    else {
        return Ok(());
    };
    let unpushed = views.unpushed_on(vcs, dir, target)?;
    report.add(
        State::PushBranchDiverged
            .of(label(project))
            .project_repo()
            .subject(format!("{target} and {upstream}"))
            .listing(
                unpushed
                    .iter()
                    .map(|c| format!("{} {}", short_revision(c.id.as_str()), c.subject)),
            )
            .checkout(dir)
            .bind("<T>", target)
            .by_verb(verb)
            .only(&[ChoiceId::C34])
            .judge(vcs),
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn report_names(
    ctx: &WorkspaceContext,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    new: &BranchName,
    record: Option<&Record>,
    start: &ResolvedRevisionId,
    verb: &'static str,
    from_commits: bool,
    report: &mut Report,
) -> anyhow::Result<()> {
    let (manifest, _) = if from_commits {
        committed_files(vcs, views, dir, start)?
    } else {
        project_files(vcs, views, dir, start)?
    };
    let manifest = if from_commits || views.head(vcs, dir)? != *start {
        crate::cherry_pick::refuse_unparseable_at(vcs, label(project), dir, start.id(), manifest)??
    } else {
        manifest?
    };
    let mut repos = vec![Moving::present(
        label(project),
        dir.to_path_buf(),
        project_vcs(),
        None,
    )];
    for (path, entry) in manifest.iter_entries() {
        let member_dir = ctx.active_path().join(path.as_path());
        let member_vcs = vcs_for(entry.vcs_type);
        if !views.handle(member_vcs.as_ref(), &member_dir).is_ok() {
            continue;
        }
        repos.push(Moving::present(
            path.to_string(),
            member_dir,
            member_vcs,
            Some(path.clone()),
        ));
    }
    if matches!(record, Some(Record::Feature { .. })) {
        let scan = NameScan::of(views, ctx.primary_path(), ctx.active_path(), project)?;
        for judged in
            judge_feature_names(views, ctx.active_path(), &scan, new, &manifest, Some(verb))?
        {
            report.add(judged);
        }
    }
    let mut project_repo_has_it = false;
    for repo in &repos {
        let offer_open = repo.member.is_none() || project_repo_has_it;
        let taken = judge_name_taken(views, repo, new, false, offer_open, verb, report)?;
        project_repo_has_it |= repo.member.is_none() && taken;
    }
    Ok(())
}

/// Which checkouts of the branch an opening refuses.
pub(crate) enum Checkouts<'a> {
    /// The branch is where the workspace already is.
    Unchecked,
    /// Any checkout but this one.
    Except(&'a Path),
    /// Any checkout: the opening makes a new workspace.
    All,
}

/// What opening a branch found: where it is and the record it is opened by.
pub(crate) struct Opening {
    pub branch: BranchName,
    pub raw: RawRefName,
    pub record: Option<Record>,
    pub local: Option<ResolvedRevisionId>,
    pub copy: Option<RemoteTip>,
    pub destination: ResolvedRevisionId,
}

/// The rules `switch` and `workweave create --branch` share for opening a
/// branch: it must exist here or on a remote, it must have a record, which
/// opens it, and a branch checked out elsewhere is refused. Findings go into
/// `report`; nothing is written.
#[allow(clippy::too_many_arguments)]
pub(crate) fn judge_opening(
    ctx: &WorkspaceContext,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    text: &str,
    verb: &'static str,
    checkouts: Checkouts<'_>,
    report: &mut Report,
) -> anyhow::Result<Opening> {
    let parse = |text: &str| named(vcs, project, dir, text, verb);
    let branch = parse(text)?;
    let raw = RawRefName::new(branch.as_str());

    let local = views.store(vcs, dir).map(|view| view.resolved_tip(&raw))?;
    let copy = if local.is_none() {
        remote_copy(vcs, views, dir, &raw)?
    } else {
        None
    };
    let destination = local
        .clone()
        .or_else(|| copy.as_ref().map(|c| c.tip.clone()));
    let Some(destination) = destination else {
        return Err(no_branch_here(ctx, project, vcs, views, dir, &branch, verb));
    };

    let store = Store::open(vcs, views, dir)?;
    let settled = store.settle();
    let view = settled.map_err(|e| write_refusal(vcs, views, &store, project, dir, &branch, e))?;
    let record = match view.lookup(&branch) {
        Lookup::Value(record) => Some(record),
        lookup => {
            report.add(judge_lookup(
                vcs, views, &store, project, dir, &branch, lookup,
            )?);
            None
        }
    };

    if let Some(Record::Feature { .. }) = &record {
        if let Ok(manifest) = committed_files(vcs, views, dir, &destination)?.0 {
            let scan = NameScan::of(views, ctx.primary_path(), ctx.active_path(), project)?;
            for judged in judge_feature_names(
                views,
                ctx.active_path(),
                &scan,
                &branch,
                &manifest,
                Some(verb),
            )? {
                report.add(judged);
            }
        }
    }

    if !matches!(checkouts, Checkouts::Unchecked) {
        let recorded = crate::sync::recorded_workweaves_sharing(
            ctx.primary_path(),
            ctx.active_path(),
            project,
        )?;
        let here = match checkouts {
            Checkouts::Except(here) => Some(crate::path_spelling::CanonicalPath::of(here)),
            _ => None,
        };
        let seen = views.store(vcs, dir)?;
        let holding = seen
            .holders(&raw)
            .into_iter()
            .chain(seen.gone_holders(&raw));
        for checkout in holding {
            if Some(crate::path_spelling::CanonicalPath::of(&checkout)) != here {
                report.add(crate::sync::judge_checkout(
                    vcs,
                    views,
                    label(project),
                    &checkout,
                    dir,
                    &recorded,
                    Some((verb, branch.as_str())),
                ));
            }
        }
    }
    Ok(Opening {
        branch,
        raw,
        record,
        local,
        copy,
        destination,
    })
}

/// Give the project repo a local branch from the remote copy a branch only
/// a remote had.
pub(crate) fn localize_opened(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    opening: &Opening,
) -> anyhow::Result<()> {
    if opening.local.is_some() {
        return Ok(());
    }
    let copy = opening
        .copy
        .clone()
        .expect("a branch found nowhere refused before");
    views.store_write(vcs, dir, |store, _| {
        Ok((
            (),
            crate::vcs::create_branch(
                store,
                &opening.raw,
                copy.tip.id(),
                Some(&Upstream {
                    remote: copy.remote,
                    branch: opening.raw.clone(),
                }),
            )?,
        ))
    })?;
    Ok(())
}

/// `rwv switch <W> [--target <T> | --declared]` and `rwv switch --detach
/// <rev>`.
pub fn run_switch(ctx: &WorkspaceContext, request: Switch) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let (project, dir) = find_project(ctx)?;
    crate::uncommitted::settle_project_drift(views, &project, &dir)?;
    let vcs = project_vcs();
    let vcs = vcs.as_ref();
    views.finish_own_in(vcs, &dir, crate::vcs::Operation::Switch)?;
    let text = match &request {
        Switch::Detach(rev) => return switch_detached(ctx, vcs, views, &project, &dir, rev),
        Switch::Branch(branch) => branch,
    };
    let current = checked_out(vcs, views, &dir)?;
    let detached = current.is_none();
    if current.as_deref() != Some(text.as_str()) {
        let moved: Vec<_> = current
            .iter()
            .chain([text])
            .map(|name| (RepoKey::Project, name.clone()))
            .collect();
        crate::landing_claim::refuse_moving_claimed(vcs, views, &dir, &project, &moved, None)?;
    }
    let mut report = Report::default();
    let already = current.as_deref() == Some(text.as_str());
    let opening = judge_opening(
        ctx,
        vcs,
        views,
        &project,
        &dir,
        text,
        SWITCH,
        if already {
            Checkouts::Unchecked
        } else {
            Checkouts::Except(&dir)
        },
        &mut report,
    )?;
    let Opening {
        branch,
        raw,
        record,
        destination,
        ..
    } = &opening;
    let (branch, raw, destination) = (branch.clone(), raw.clone(), destination.clone());
    let record = record.clone();

    let way = ProjectMove {
        project: &project,
        root: ctx.active_path(),
        dir: &dir,
        detached,
        verb: SWITCH,
        refused_files: &[Manifest::FILE_NAME, LockFile::FILE_NAME],
        destination: Some(&destination),
    }
    .judge(vcs, views, &mut report)?;
    if let Some(record) = &record {
        judge_members_at(
            ctx,
            &project,
            vcs,
            views,
            &dir,
            &destination,
            Some((&branch, record)),
            &mut report,
        )?;
    }
    report.into_result()?;

    if current.as_deref() != Some(branch.as_str()) {
        let departure = Departure::of_move(vcs, views, &dir, &destination)?;
        localize_opened(vcs, views, &dir, &opening)?;
        way.take_out_generated(vcs, views, &project)?;
        way.clear(views)?;
        views
            .switch_to(vcs, &dir, &raw, &destination, departure)
            .map(drop)?;
    }
    outln!("switched to {branch}");
    after_project_move(views, ctx, &project, &dir, SWITCH)
}

fn no_branch_here(
    ctx: &WorkspaceContext,
    project: &ProjectName,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    branch: &BranchName,
    verb: &'static str,
) -> anyhow::Error {
    let raw = RawRefName::new(branch.as_str());
    let mut report = Report::default();
    let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME)).ok();
    type Holder = (String, PathBuf, Box<dyn Vcs>, Option<RemoteTip>);
    let mut members: Vec<Holder> = Vec::new();
    for (path, entry) in manifest.iter().flat_map(|m| m.iter_entries()) {
        let member_dir = ctx.active_path().join(path.as_path());
        let member_vcs = vcs_for(entry.vcs_type);
        if !views.handle(member_vcs.as_ref(), &member_dir).is_ok() {
            continue;
        }
        let local = views
            .store(member_vcs.as_ref(), &member_dir)
            .map(|view| view.resolved_tip(&raw))
            .ok()
            .flatten()
            .is_some();
        let copy = views
            .store(member_vcs.as_ref(), &member_dir)
            .map(|view| view.copies_of(&raw))
            .ok()
            .and_then(|copies| copies.into_iter().next());
        if local || copy.is_some() {
            members.push((path.to_string(), member_dir, member_vcs, copy));
        }
    }
    if members.is_empty() {
        report.add(no_such_branch(vcs, project, dir, branch, verb));
    }
    for (path, member_dir, member_vcs, copy) in members {
        let seen = views.checkout(&*member_vcs, &member_dir);
        let unpushed = match seen.as_deref().map(|view| &view.on) {
            Ok(crate::vcs::On::Detached { at }) => views
                .stray_commits(&*member_vcs, &member_dir, at, None, None)
                .map(|commits| !commits.is_empty())
                .unwrap_or(true),
            _ => false,
        };
        let choice = if unpushed {
            ChoiceId::C14
        } else {
            ChoiceId::C24
        };
        let mut judging = State::NameNoSuchBranch
            .of(&path)
            .member()
            .subject(format!("{branch} is a branch of {path} only"))
            .checkout(&member_dir)
            .bind("<b>", branch)
            .by_verb(verb)
            .only(&[choice]);
        if let Some(copy) = copy {
            judging = judging.bind("<r>", copy.remote);
        }
        report.add(judging.judge(member_vcs.as_ref()));
    }
    report
        .into_result()
        .expect_err("a report holding a line refuses")
}

fn switch_detached(
    ctx: &WorkspaceContext,
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
    rev: &str,
) -> anyhow::Result<()> {
    let mut report = Report::default();
    let current = checked_out(vcs, views, dir)?;
    let detached = current.is_none();
    let left: Vec<_> = current
        .into_iter()
        .map(|name| (RepoKey::Project, name))
        .collect();
    crate::landing_claim::refuse_moving_claimed(vcs, views, dir, project, &left, None)?;
    let destination = match views
        .handle(vcs, dir)?
        .resolve_spelled(&crate::vcs::Spelled::by_operator(rev))?
    {
        Some(destination) => destination,
        None => return Err(no_such_branch(vcs, project, dir, rev, SWITCH).refused()),
    };
    let way = ProjectMove {
        project,
        root: ctx.active_path(),
        dir,
        detached,
        verb: SWITCH,
        refused_files: &[Manifest::FILE_NAME, LockFile::FILE_NAME],
        destination: Some(&destination),
    }
    .judge(vcs, views, &mut report)?;
    judge_members_at(
        ctx,
        project,
        vcs,
        views,
        dir,
        &destination,
        None,
        &mut report,
    )?;
    report.into_result()?;

    let departure = Departure::of_move(vcs, views, dir, &destination)?;
    way.take_out_generated(vcs, views, project)?;
    way.clear(views)?;
    match views.on(vcs, dir)? {
        On::Branch { tip: Some(_), .. } | On::Detached { .. } => views
            .bring_to(
                vcs,
                dir,
                crate::vcs::BringTo::Detach {
                    at: destination.id().clone(),
                    departure,
                },
                None,
            )
            .map(drop),
        On::Branch { tip: None, .. } => Err(VcsError::command_failed(
            vec!["switch".to_owned(), "--detach".to_owned()],
            dir,
            "the project repo has no commit to leave".to_owned(),
        )),
    }?;
    let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME));
    let aligner = Aligner::open(views, ctx.active_path(), project, Accounting::default())?;
    if let Some(why) = &aligner.corrupt {
        eprintln!(
            "rwv {SWITCH}: the workspace state of {} reads as absent: {why}",
            crate::workspace::project_rel_path(project)
        );
    }
    let mut state = aligner.state.clone();
    state.aligned = Some(Aligned::Detached);
    crate::alignment::store_state(vcs, views, dir, &state)?;
    outln!(
        "detached at {}: this workspace is detached; every repo is at its pin",
        short_revision(destination.id().as_str())
    );
    manifest?;
    let aligned = crate::update::align_after_switch(views, ctx, SWITCH);
    crate::activate::author_what_the_branch_lacks(views, ctx.active_path(), project)?;
    aligned
}

#[cfg(test)]
mod tests {
    use super::JudgedMove;

    #[test]
    fn a_judged_move_removes_only_the_files_still_holding_the_bytes_it_was_judged_by() {
        let tmp = crate::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        std::fs::write(dir.join("as-judged"), "generated\n").unwrap();
        std::fs::write(dir.join("edited-since"), "the operator's edit\n").unwrap();
        let judged = JudgedMove {
            dir: dir.clone(),
            regenerable: vec![
                ("as-judged".to_owned(), b"generated\n".to_vec()),
                ("edited-since".to_owned(), b"generated\n".to_vec()),
            ],
            generated: Vec::new(),
            rwvs: Vec::new(),
            same: Vec::new(),
        };

        judged.clear(&crate::views::Views::new()).unwrap();

        assert!(!dir.join("as-judged").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("edited-since")).unwrap(),
            "the operator's edit\n"
        );
    }
}
