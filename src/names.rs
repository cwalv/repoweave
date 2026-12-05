//! The Names rule: a member branch serves one feature, or a declared branch,
//! never both. Every verb that writes, opens, aligns or publishes a feature
//! judges it here.

use std::path::Path;

use crate::alignment::Accounting;
use crate::diagnosis::{Judged, Report, State};
use crate::manifest::{Manifest, ProjectName, RepoPath, Role};
use crate::records::{BranchName, Lookup, Record, Store};
use crate::vcs::{project_vcs, vcs_for, ResolvedRevisionId};

/// What the Names rule reads across the weave.
pub(crate) struct NameScan<'a> {
    pub(crate) primary: &'a Path,
    pub(crate) workspace: std::path::PathBuf,
    pub(crate) project: &'a ProjectName,
    pub(crate) accounting: Accounting,
}

impl<'a> NameScan<'a> {
    pub(crate) fn of(
        views: &crate::views::Views,
        primary: &'a Path,
        workspace: &Path,
        project: &'a ProjectName,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            primary,
            workspace: workspace.to_path_buf(),
            project,
            accounting: Accounting::scan_sharing(views, primary, workspace, project)?,
        })
    }
}

/// The projects other than `project` whose feature `name` lists `member` in
/// the `rwv.toml` at its tip.
pub(crate) fn other_projects_with_feature(
    views: &crate::views::Views,
    primary: &Path,
    project: &ProjectName,
    name: &BranchName,
    member: &RepoPath,
) -> anyhow::Result<Vec<String>> {
    let vcs = project_vcs();
    let mut found = Vec::new();
    for other in crate::shared_members::others_listing(primary, project, member) {
        let dir = crate::workspace::project_dir(primary, &other);
        if !views.handle(vcs.as_ref(), &dir).is_ok() {
            continue;
        }
        let view = Store::open(vcs.as_ref(), views, &dir)?.view()?;
        if !matches!(view.lookup(name), Lookup::Value(Record::Feature { .. })) {
            continue;
        }
        let branches = views
            .store(vcs.as_ref(), &dir)
            .map(|view| view.named_branches())?;
        let Some(branch) = branches.iter().find(|b| b.name == name.as_str()) else {
            continue;
        };
        let tip = ResolvedRevisionId::from(branch.tip.clone());
        let Some(text) = views
            .store_handle(vcs.as_ref(), &dir)?
            .history()
            .text(tip.id(), Manifest::FILE_NAME)?
        else {
            continue;
        };
        let lists = Manifest::reads_at_commit(&text)
            .is_some_and(|manifest| manifest.get_entry(member).is_some());
        if lists {
            found.push(crate::workspace::project_rel_path(&other));
        }
    }
    Ok(found)
}

/// The Names rule for a feature `name` whose `rwv.toml` is `manifest`, with
/// its members checked out under `root`: each `owned` or `fork` member whose
/// branch `name` a live weave branch declares (`name` declared), or another
/// project's feature `name` uses for a member both list (`name` feature).
pub(crate) fn judge_feature_names(
    views: &crate::views::Views,
    root: &Path,
    scan: &NameScan<'_>,
    name: &BranchName,
    manifest: &Manifest,
    verb: Option<&'static str>,
) -> anyhow::Result<Vec<Judged>> {
    let mut judged = Vec::new();
    for (path, entry) in manifest.iter_entries() {
        if !matches!(entry.role, Role::Owned | Role::Fork) {
            continue;
        }
        let dir = root.join(path.as_path());
        let vcs = vcs_for(entry.vcs_type);
        let judging = |state: State| {
            let judging = state
                .of(path)
                .member()
                .bind("<m>", path)
                .bind("<W>", name)
                .checkout(&dir)
                .subject(name);
            match verb {
                Some(verb) => judging.by_verb(verb),
                None => judging,
            }
        };
        let declarers = scan.accounting.declarers(path, name.as_str());
        if !declarers.is_empty() {
            judged.push(
                judging(State::NameDeclared)
                    .listing(declarers)
                    .judge(vcs.as_ref()),
            );
        }
        let elsewhere = other_projects_with_feature(views, scan.primary, scan.project, name, path)?;
        if !elsewhere.is_empty() {
            judged.push(
                judging(State::NameFeature)
                    .listing(elsewhere)
                    .judge(vcs.as_ref()),
            );
        }
    }
    Ok(judged)
}

/// Refuse a feature `name` the Names rule refuses: the gate of the verbs that
/// align, land or publish a branch whose record is `record`.
pub(crate) fn require_feature_names(
    views: &crate::views::Views,
    root: &Path,
    scan: &NameScan<'_>,
    name: &BranchName,
    record: &Record,
    manifest: &Manifest,
    verb: Option<&'static str>,
) -> anyhow::Result<()> {
    if !matches!(record, Record::Feature { .. }) {
        return Ok(());
    }
    let mut report = Report::default();
    for judged in judge_feature_names(views, root, scan, name, manifest, verb)? {
        report.add(judged);
    }
    report.into_result()
}
