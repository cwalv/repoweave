//! `rwv log` — the VCS's log in every repo of the workspace, or the commits
//! beyond what a weave branch pins.

use std::path::Path;

use anyhow::Context;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::diagnosis::{Judged, JudgedOutput, Report, State};
use crate::manifest::{LockFile, Manifest, RepoKey};
use crate::parallel::OutputMode;
use crate::vcs::{
    project_vcs, vcs_for, CommitId, CommitSummary, Range, RawRefName, RawRevisionId,
    ResolvedRevisionId, Spelled, TrackingRef, Vcs, VcsError,
};
use crate::workspace::{project_dir, project_rel_path, WorkspaceContext};

pub const LOG_SCHEMA_URL: &str = crate::schema_url::schema_url!("log");

/// What `rwv log` reads: a range in the VCS's own syntax, or what HEAD adds
/// beyond a weave branch's pins.
pub enum LogQuery {
    Range(Option<String>),
    Against { weave_branch: String, diff: bool },
}

impl LogQuery {
    fn measure<'a>(&'a self, base: Base<'a>) -> Measure<'a> {
        match self {
            Self::Range(range) => Measure::Range(range.as_deref()),
            Self::Against { weave_branch, diff } => Measure::Beyond {
                branch: weave_branch,
                diff: *diff,
                base,
            },
        }
    }

    fn header(&self) -> String {
        match self {
            Self::Range(Some(range)) => format!("log {range}"),
            Self::Range(None) => "log".to_owned(),
            Self::Against { weave_branch, diff } => {
                let what = if *diff { "diff" } else { "log" };
                format!("{what} against {weave_branch}")
            }
        }
    }

    fn nothing(&self) -> String {
        match self {
            Self::Range(_) => "(no commits)".to_owned(),
            Self::Against { weave_branch, .. } => format!("(nothing beyond {weave_branch})"),
        }
    }
}

/// Top-level envelope for `rwv log --json`.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct LogJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    /// The range as spelled; absent for a bare log and with `--against`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<String>,
    /// The weave branch `--against` read the pins of.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub against: Option<String>,
    /// Whether each repo carries a diff in place of its commits (`--diff`).
    pub diff: bool,
    /// Every member of the workspace's project, then the project repo.
    pub repos: Vec<LogRepo>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct LogRepo {
    /// The repo's manifest-relative path, or `(project)` for the project repo.
    pub path: RepoKey,
    /// The checkout's HEAD, if readable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<CommitId>,
    /// With `--against`, the commit the weave branch pins for this repo: the
    /// branch's own tip for the project repo. Absent for a member the branch
    /// does not pin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<CommitId>,
    /// With a range, the commit each endpoint of the range names in this repo.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub endpoints: Vec<LogEndpoint>,
    /// The commits, newest first; empty with `--diff`.
    pub commits: Vec<LogCommit>,
    /// With `--diff`, the common ancestor of the pin and HEAD that the diff
    /// starts from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff_base: Option<CommitId>,
    /// With `--diff`, the unified diff from `diff_base` to HEAD.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// Why this repo could not be listed in full. The repo is still listed,
    /// so the gap is seen rather than silently omitted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The state that made the verb exit non-zero in this repo.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub refused: Vec<JudgedOutput>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct LogEndpoint {
    /// The endpoint as spelled in the range.
    pub spelled: String,
    pub id: CommitId,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct LogCommit {
    pub sha: CommitId,
    pub short: String,
    pub subject: String,
}

impl From<CommitSummary> for LogCommit {
    fn from(commit: CommitSummary) -> Self {
        Self {
            short: commit.id.short().to_owned(),
            sha: commit.id,
            subject: commit.subject,
        }
    }
}

/// One repo's listing, and the state it was refused in when an endpoint
/// named nothing there.
struct Section {
    repo: LogRepo,
    refused: Option<Judged>,
    /// Under `--diff`, the line saying the commits beyond the pin change no
    /// file; text only, since `note` means the repo was not read in full.
    unchanging_beyond: Option<String>,
}

impl Section {
    fn new(path: RepoKey) -> Self {
        Self {
            repo: LogRepo {
                path,
                head: None,
                pin: None,
                endpoints: Vec::new(),
                commits: Vec::new(),
                diff_base: None,
                diff: None,
                note: None,
                refused: Vec::new(),
            },
            refused: None,
            unchanging_beyond: None,
        }
    }

    fn noting(mut self, note: String) -> Self {
        self.repo.note = Some(note);
        self
    }
}

/// What a repo's listing is measured against.
enum Measure<'a> {
    Range(Option<&'a str>),
    Beyond {
        branch: &'a str,
        diff: bool,
        base: Base<'a>,
    },
}

enum Base<'a> {
    Pin(&'a RawRevisionId),
    Tip(&'a ResolvedRevisionId),
    NotPinned,
}

/// A weave branch as `--against` reads it: its tip in the project repo and
/// the pins its `rwv.lock` holds there.
struct WeaveBranch {
    tip: ResolvedRevisionId,
    lock: Option<LockFile>,
}

pub fn run(ctx: &WorkspaceContext, query: &LogQuery, mode: OutputMode) -> anyhow::Result<()> {
    let project = ctx.require_active_project_on_disk()?;
    let workspace = ctx.active_path();
    let project_repo = project_dir(workspace, project);
    let project_vcs = project_vcs();
    let views = &crate::views::Views::new();
    let manifest = crate::backup::members_manifest(views, &project_repo)?;

    let branch = match query {
        LogQuery::Against { weave_branch, .. } => Some(
            read_weave_branch(project_vcs.as_ref(), views, &project_repo, weave_branch)?
                .ok_or_else(|| {
                    State::NameNoSuchBranch
                        .of(project_rel_path(project))
                        .subject(weave_branch)
                        .judge(project_vcs.as_ref())
                        .refused()
                })?,
        ),
        LogQuery::Range(_) => None,
    };

    let mut sections: Vec<Section> = Vec::new();
    for (path, entry) in manifest.iter_entries() {
        let pinned = branch
            .as_ref()
            .and_then(|b| b.lock.as_ref())
            .and_then(|lock| lock.get_entry(path));
        let base = match pinned {
            Some(pin) => Base::Pin(&pin.version),
            None => Base::NotPinned,
        };
        sections.push(read_repo(
            vcs_for(entry.vcs_type).as_ref(),
            views,
            RepoKey::Member(path.clone()),
            path.as_str(),
            &workspace.join(path.as_path()),
            query.measure(base),
        ));
    }
    let project_base = match &branch {
        Some(b) => Base::Tip(&b.tip),
        None => Base::NotPinned,
    };
    sections.push(read_repo(
        project_vcs.as_ref(),
        views,
        RepoKey::Project,
        &project_rel_path(project),
        &project_repo,
        query.measure(project_base),
    ));

    let mut report = Report::default();
    for section in &mut sections {
        if let Some(judged) = &section.refused {
            section.repo.refused.push(judged.output());
            report.add(judged.clone());
        }
    }

    if mode.is_json() {
        let (range, against, diff) = match query {
            LogQuery::Range(range) => (range.clone(), None, false),
            LogQuery::Against { weave_branch, diff } => (None, Some(weave_branch.clone()), *diff),
        };
        let envelope = LogJsonOutput {
            schema_url: LOG_SCHEMA_URL.to_owned(),
            range,
            against,
            diff,
            repos: sections.into_iter().map(|s| s.repo).collect(),
        };
        let out = serde_json::to_string_pretty(&envelope)
            .context("failed to serialize the log to JSON")?;
        outln!("{out}");
    } else {
        print_text(query, &sections);
    }
    report.into_result()
}

/// The weave branch `name` in the project repo at `project_repo`, or `None`
/// when `name` is no branch there or its tip carries no `rwv.toml`.
fn read_weave_branch(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project_repo: &Path,
    name: &str,
) -> anyhow::Result<Option<WeaveBranch>> {
    let Some(tip) = branch_tip(vcs, views, project_repo, name)? else {
        return Ok(None);
    };
    let store = views.store_handle(vcs, project_repo)?;
    let history = store.history();
    if history
        .file(tip.id().into(), Manifest::FILE_NAME)?
        .is_none()
    {
        return Ok(None);
    }
    let lock = match history.text(tip.id(), LockFile::FILE_NAME)? {
        Some(text) => Some(
            LockFile::from_json_str(&text)
                .with_context(|| format!("failed to read the pins of `{name}`"))?,
        ),
        None => None,
    };
    Ok(Some(WeaveBranch { tip, lock }))
}

/// The tip of the branch `name` in the project repo: the local branch, else the
/// one on its url remote as last fetched.
fn branch_tip(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    name: &str,
) -> anyhow::Result<Option<ResolvedRevisionId>> {
    let raw = RawRefName::new(name);
    if let Some(tip) = views.store(vcs, repo).map(|view| view.resolved_tip(&raw))? {
        return Ok(Some(tip));
    }
    let Ok(tracking) = TrackingRef::parse(raw) else {
        return Ok(None);
    };
    let Some(url_remote) = views
        .store(vcs, repo)
        .map(|view| view.project_url_remote())?
    else {
        return Ok(None);
    };
    let branch = RawRefName::new(tracking.on_remote().branch());
    Ok(views.store(vcs, repo)?.on_remote(&url_remote, &branch))
}

fn read_repo(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    key: RepoKey,
    judged_as: &str,
    repo: &Path,
    measure: Measure<'_>,
) -> Section {
    let mut section = Section::new(key);
    if !repo.exists() {
        return section.noting(format!(
            "checkout missing at {}; `rwv doctor` names the repair",
            repo.display()
        ));
    }
    let head = views.head(vcs, repo);
    section.repo.head = head.as_ref().ok().map(|h| h.id().clone());
    match measure {
        Measure::Range(range) => match log_range(vcs, views, repo, range) {
            Ok((endpoints, commits)) => {
                section.repo.endpoints = endpoints;
                section.repo.commits = commits;
            }
            Err(RangeFailure::NamesNothing(rev)) => {
                section.refused = Some(
                    State::NameNoSuchBranch
                        .of(judged_as)
                        .subject(rev)
                        .judge(vcs),
                );
            }
            Err(e) => section.repo.note = Some(format!("log failed: {e:#}")),
        },
        Measure::Beyond { branch, diff, base } => {
            let head = match head {
                Ok(head) => head,
                Err(e) => {
                    return section.noting(format!("the checkout's commit does not read: {e:#}"))
                }
            };
            let base = match base {
                Base::NotPinned => return section.noting(format!("not in {branch}")),
                Base::Tip(tip) => tip.clone(),
                Base::Pin(pin) => match views
                    .handle(vcs, repo)
                    .and_then(|checkout| checkout.resolve_spelled(&Spelled::in_lock(pin.as_str())))
                {
                    Ok(Some(pin)) => pin,
                    Ok(None) => {
                        return section.noting(format!(
                            "{branch} pins {pin}, which this checkout does not resolve"
                        ))
                    }
                    Err(e) => {
                        return section.noting(format!(
                            "{branch} pins {pin}, which this checkout does not resolve: {e:#}"
                        ))
                    }
                },
            };
            section.repo.pin = Some(base.id().clone());
            if diff {
                match diff_beyond(vcs, views, repo, &base, head.id()) {
                    Ok((anchor, text)) => {
                        if text.is_empty() {
                            let beyond = views
                                .store_handle(vcs, repo)
                                .and_then(|store| {
                                    store
                                        .history()
                                        .commits(&Range::beyond(head.id(), base.id()))
                                })
                                .map_or(0, |commits| commits.len());
                            if beyond > 0 {
                                section.unchanging_beyond = Some(format!(
                                    "{beyond} commit(s) beyond {branch} change no file"
                                ));
                            }
                        }
                        section.repo.diff_base = Some(anchor);
                        section.repo.diff = Some(text);
                    }
                    Err(e) => section.repo.note = Some(format!("diff failed: {e:#}")),
                }
            } else {
                match views.store_handle(vcs, repo).and_then(|store| {
                    store
                        .history()
                        .commits(&Range::beyond(head.id(), base.id()))
                }) {
                    Ok(commits) => {
                        section.repo.commits = commits
                            .into_iter()
                            .map(|c| CommitSummary::from(c).into())
                            .collect();
                    }
                    Err(e) => section.repo.note = Some(format!("log failed: {e:#}")),
                }
            }
        }
    }
    section
}

/// What `head` adds beyond `base`, shown from a common ancestor of the two,
/// which is returned with it: work `base` gained after `head` forked is not
/// part of `head`'s history, and a diff from `base` itself would show it
/// undone.
fn diff_beyond(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    base: &ResolvedRevisionId,
    head: &CommitId,
) -> anyhow::Result<(CommitId, String)> {
    let store = views.store_handle(vcs, repo)?;
    let history = store.history();
    let anchor = history
        .merge_bases(base.id(), head)?
        .into_iter()
        .next()
        .with_context(|| format!("{base} and the checkout's commit share no history"))?;
    let text = history.diff(&anchor, head)?;
    Ok((anchor, text))
}

/// The commits of `range` in `repo`, newest first, and the commit each of
/// its endpoints names there. `A..B` lists what `B` reaches and `A` does not,
/// `A...B` what one reaches and not both, `^A` what HEAD reaches and `A` does
/// not; an empty side is HEAD, which names no endpoint, and no range is HEAD's
/// whole history.
fn log_range(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: &Path,
    range: Option<&str>,
) -> Result<(Vec<LogEndpoint>, Vec<LogCommit>), RangeFailure> {
    let checkout = views.handle(vcs, repo)?;
    let store = checkout.store();
    let mut endpoints = Vec::new();
    let mut side = |spelled: &str| -> Result<CommitId, RangeFailure> {
        if spelled.is_empty() {
            return Ok(views.head(vcs, repo)?.id().clone());
        }
        let id = checkout
            .resolve(&Spelled::by_operator(spelled))?
            .ok_or_else(|| RangeFailure::NamesNothing(spelled.to_owned()))?;
        endpoints.push(LogEndpoint {
            spelled: spelled.to_owned(),
            id: id.clone(),
        });
        Ok(id)
    };
    let range = match range {
        None => Range::reached_by(&side("")?),
        Some(text) => match text.split_once("...") {
            Some((left, right)) => {
                let (left, right) = (side(left)?, side(right)?);
                Range {
                    excluding: store.history().merge_bases(&left, &right)?,
                    to: vec![left, right],
                    ..Range::default()
                }
            }
            None => match text.split_once("..") {
                Some((left, right)) => {
                    let left = side(left)?;
                    Range::beyond(&side(right)?, &left)
                }
                None => match text.strip_prefix('^') {
                    Some(excluded) => {
                        let excluded = side(excluded)?;
                        Range::beyond(&side("")?, &excluded)
                    }
                    None => Range::reached_by(&side(text)?),
                },
            },
        },
    };
    let commits = store
        .history()
        .commits(&range)?
        .into_iter()
        .map(|c| CommitSummary::from(c).into())
        .collect();
    Ok((endpoints, commits))
}

/// Why a log range could not be read: an endpoint names nothing, or the VCS
/// failed.
#[derive(Debug)]
enum RangeFailure {
    NamesNothing(String),
    Vcs(VcsError),
}

impl From<VcsError> for RangeFailure {
    fn from(e: VcsError) -> Self {
        Self::Vcs(e)
    }
}

impl std::fmt::Display for RangeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NamesNothing(spelled) => write!(f, "{spelled} names no commit"),
            Self::Vcs(e) => write!(f, "{e:#}"),
        }
    }
}

fn print_text(query: &LogQuery, sections: &[Section]) {
    outln!("{}", query.header());
    for section in sections {
        let repo = &section.repo;
        outln!();
        outln!("=== {} ===", repo.path);
        if let Some(note) = &repo.note {
            outln!("  note: {note}");
        }
        if let Some(judged) = &section.refused {
            outln!("  {}", judged.state_line());
        } else if let Some(diff) = &repo.diff {
            if diff.is_empty() {
                match &section.unchanging_beyond {
                    Some(line) => outln!("  {line}"),
                    None if repo.note.is_none() => outln!("  {}", query.nothing()),
                    None => {}
                }
            } else {
                if let Some(base) = &repo.diff_base {
                    outln!("  (diff from {} to the checkout's commit)", base.short());
                }
                outln!("{diff}");
            }
        } else if repo.commits.is_empty() {
            if repo.note.is_none() {
                outln!("  {}", query.nothing());
            }
        } else {
            for commit in &repo.commits {
                outln!("  {} {}", commit.short, commit.subject);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::git_command_in_test;

    fn log(
        dir: &Path,
        range: Option<&str>,
    ) -> Result<(Vec<LogEndpoint>, Vec<LogCommit>), RangeFailure> {
        log_range(
            &*crate::git::git_vcs(),
            &crate::views::Views::new(),
            dir,
            range,
        )
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = git_command_in_test()
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn commit(repo: &Path, name: &str) -> CommitId {
        std::fs::write(repo.join(name), name).unwrap();
        git(repo, &["add", "."]);
        git(repo, &["commit", "-m", name]);
        crate::views::Views::new()
            .head(&*crate::git::git_vcs(), repo)
            .unwrap()
            .id()
            .clone()
    }

    /// `main` at `base`, then `feat` one commit past it and `main` one commit
    /// past it, with HEAD on `feat`.
    fn diverged() -> (tempfile::TempDir, CommitId, CommitId, CommitId) {
        let tmp = crate::tempdir().unwrap();
        let p = tmp.path();
        git(p, &["init", "-b", "main"]);
        git(p, &["config", "user.email", "t@t"]);
        git(p, &["config", "user.name", "T"]);
        let base = commit(p, "base");
        git(p, &["branch", "feat"]);
        let main_tip = commit(p, "main-work");
        git(p, &["switch", "feat"]);
        let feat_tip = commit(p, "feat-work");
        (tmp, base, main_tip, feat_tip)
    }

    #[test]
    fn diff_beyond_starts_at_the_merge_base_not_at_the_base() {
        let (tmp, base, main_tip, feat_tip) = diverged();

        let (anchor, text) = diff_beyond(
            &*crate::git::git_vcs(),
            &crate::views::Views::new(),
            tmp.path(),
            &ResolvedRevisionId::from(main_tip),
            &feat_tip,
        )
        .unwrap();

        assert_eq!(anchor, base);
        assert!(text.contains("feat-work"), "{text}");
        assert!(
            !text.contains("main-work"),
            "work the base gained after the fork is not a reversal:\n{text}"
        );
    }

    fn subjects(commits: &[LogCommit]) -> Vec<&str> {
        commits.iter().map(|c| c.subject.as_str()).collect()
    }

    #[test]
    fn log_lists_a_range_newest_first_with_the_commit_each_endpoint_names() {
        let (tmp, _base, main_tip, feat_tip) = diverged();

        let (endpoints, commits) = log(tmp.path(), Some("main..feat")).unwrap();

        assert_eq!(subjects(&commits), ["feat-work"]);
        let endpoints: Vec<(&str, &CommitId)> = endpoints
            .iter()
            .map(|e| (e.spelled.as_str(), &e.id))
            .collect();
        assert_eq!(endpoints, [("main", &main_tip), ("feat", &feat_tip)]);
    }

    #[test]
    fn log_with_no_range_is_the_log_of_head() {
        let (tmp, _base, _main_tip, _feat_tip) = diverged();

        let (endpoints, commits) = log(tmp.path(), None).unwrap();

        assert_eq!(subjects(&commits), ["feat-work", "base"]);
        assert!(endpoints.is_empty());
    }

    #[test]
    fn log_names_the_endpoint_that_resolves_to_nothing_as_spelled() {
        let (tmp, ..) = diverged();

        match log(tmp.path(), Some("main..nosuch")) {
            Err(RangeFailure::NamesNothing(rev)) => assert_eq!(rev, "nosuch"),
            other => panic!("expected an endpoint naming nothing, got {other:?}"),
        }
    }

    #[test]
    fn log_does_not_read_a_spelling_git_would_take_for_an_option() {
        let (tmp, ..) = diverged();

        for spelled in ["--all", "main..--all", "-1"] {
            match log(tmp.path(), Some(spelled)) {
                Err(RangeFailure::NamesNothing(rev)) => {
                    assert!(spelled.contains(&rev), "{spelled}: {rev}");
                }
                other => panic!("{spelled}: expected an endpoint naming nothing, got {other:?}"),
            }
        }
    }

    #[test]
    fn log_does_not_read_a_file_named_like_the_endpoint_as_a_revision() {
        let (tmp, ..) = diverged();
        std::fs::write(tmp.path().join("nosuch"), "a file").unwrap();

        assert!(matches!(
            log(tmp.path(), Some("nosuch")),
            Err(RangeFailure::NamesNothing(_))
        ));
    }
}
