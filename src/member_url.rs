//! `rwv member set-url`, and the relink a url change carries: the branch a
//! member sits on, taking in from the old url's remote, takes in from the new
//! url's remote instead.

use crate::diagnosis::{Report, State};
use crate::manifest::{LockEntry, RepoPath, RepoUrl};
use crate::member_branch::Loaded;
use crate::path_spelling::shell_word;
use crate::plan::Bytes;
use crate::registry::{without_secret, CloneUrl};
use crate::setter::{Carries, Edit};
use crate::url_remote::Found;
use crate::vcs::{Action, RawRefName, RemoteHandle, Upstream, UrlRemote, Vcs};
use crate::whose::change::ConfigAt;
use crate::workspace::WorkspaceContext;
use crate::writer::Typed;
use std::cell::RefCell;
use std::path::Path;

pub(crate) const VERB: &str = "member set-url";

/// A branch to take in from the new url's remote.
#[derive(Debug, Clone)]
pub(crate) struct Relink {
    branch: RawRefName,
    upstream: Upstream,
}

impl Relink {
    pub(crate) fn apply(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
    ) -> anyhow::Result<()> {
        views.store_write(vcs, dir, |store, seen| {
            Ok((
                (),
                store.set_takes_in_from(
                    &self.branch,
                    seen.takes_in_from(&self.branch),
                    Some(&self.upstream),
                )?,
            ))
        })?;
        Ok(())
    }

    pub(crate) fn describe(&self, member: &RepoPath) -> String {
        format!(
            "{member}: '{}' takes in from {}/{} now",
            self.branch, self.upstream.remote, self.upstream.branch
        )
    }
}

/// What a url change does to the branch the member sits on.
#[derive(Debug, Clone)]
pub(crate) enum Relinking {
    To(Relink),
    /// The new url's remote holds no copy of the branch as last fetched: none
    /// is added and nothing fetched here, so the relink waits for a fetch.
    Unfetched {
        branch: RawRefName,
        url: RepoUrl,
    },
    Stays,
}

impl Relinking {
    pub(crate) fn apply(
        &self,
        vcs: &dyn Vcs,
        views: &crate::views::Views,
        dir: &Path,
    ) -> anyhow::Result<()> {
        match self {
            Relinking::To(relink) => relink.apply(vcs, views, dir),
            Relinking::Unfetched { .. } | Relinking::Stays => Ok(()),
        }
    }

    /// Have a plan do what [`Self::apply`] does for the clone at `dir`.
    pub(crate) fn planned(
        &self,
        vcs: &dyn Vcs,
        dir: &Path,
        draft: &mut crate::plan::Draft<crate::plan::Commit>,
    ) -> anyhow::Result<()> {
        let Relinking::To(relink) = self else {
            return Ok(());
        };
        let Some(store) = crate::whose::removal::store_at(vcs, dir)? else {
            return Ok(());
        };
        for (key, value) in crate::git::upstream_settings(&relink.branch, &relink.upstream) {
            let store = store.clone();
            let at = crate::whose::change::ConfigAt { store, key };
            draft.sets(at, vec![crate::plan::Bytes(value.into_bytes())]);
        }
        Ok(())
    }

    /// The lines saying what the change did to the branch, each beginning
    /// with `member`; nothing where it leaves the branch as it was for good.
    pub(crate) fn describe(&self, vcs: &dyn Vcs, member: &RepoPath) -> Option<String> {
        match self {
            Relinking::To(relink) => Some(relink.describe(member)),
            Relinking::Unfetched { branch, url } => Some(format!(
                "{member}: '{branch}' relinks to {} once a fetch finds it there\n{}",
                shown(url),
                crate::diagnosis::next_text(
                    vcs,
                    &[crate::diagnosis::Form::C33],
                    &Default::default()
                )
                .trim_end()
            )),
            Relinking::Stays => None,
        }
    }
}

/// `url` for a person to read: no secret part of it.
pub(crate) fn shown(url: &RepoUrl) -> String {
    without_secret(&url.to_string()).into_owned()
}

fn clone_url(url: &RepoUrl) -> anyhow::Result<CloneUrl> {
    Ok(crate::registry::resolve_to_clone_info(url)?.url)
}

/// What relinking the branch the member sits on takes: a relink to do, one
/// waiting for a fetch, or nothing, or a refusal added to `refusals`.
///
/// The branch relinks when it takes in from the old url's remote and has no
/// push remote of its own, and the new url's remote has a branch of its name
/// as last fetched. A branch that has diverged from that one is refused.
#[allow(clippy::too_many_arguments)]
pub(crate) fn judge_relink(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    member: &RepoPath,
    dir: &Path,
    old: &RepoUrl,
    new: &RepoUrl,
    verb: &'static str,
    refusals: &mut Report,
) -> anyhow::Result<Relinking> {
    let Some(attached) = views.on(vcs, dir)?.attached().cloned() else {
        return Ok(Relinking::Stays);
    };
    judge_relink_of(vcs, views, member, dir, &attached, old, new, verb, refusals)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn judge_relink_of(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    member: &RepoPath,
    dir: &Path,
    branch: &RawRefName,
    old: &RepoUrl,
    new: &RepoUrl,
    verb: &'static str,
    refusals: &mut Report,
) -> anyhow::Result<Relinking> {
    let view = views.store(vcs, dir)?;
    let Some(upstream) = view.takes_in_from(branch).cloned() else {
        return Ok(Relinking::Stays);
    };
    let Some(old_remote) = crate::url_remote::present(vcs, views, dir, old)? else {
        return Ok(Relinking::Stays);
    };
    if upstream.remote != old_remote
        || view
            .branches
            .get(branch)
            .is_some_and(|facts| facts.publishes_to.is_some())
    {
        return Ok(Relinking::Stays);
    }
    let unfetched = Relinking::Unfetched {
        branch: branch.clone(),
        url: new.clone(),
    };
    let new_remote: RemoteHandle =
        match crate::url_remote::find(vcs, views, member, verb, dir, &clone_url(new)?)? {
            crate::url_remote::Found::Present(remote) => remote,
            crate::url_remote::Found::Missing(_) => return Ok(unfetched),
            crate::url_remote::Found::Taken(judged) => {
                refusals.add(judged);
                return Ok(Relinking::Stays);
            }
        };
    let Some(copy) = view
        .copies_of(branch)
        .into_iter()
        .find(|copy| copy.remote == new_remote)
    else {
        return Ok(unfetched);
    };
    if let Some(local) = view.resolved_tip(branch) {
        let store = views.store_handle(vcs, dir)?;
        let history = store.history();
        if history.relation(local.id(), copy.tip.id())?.is_diverged() {
            let count = |tip: &crate::vcs::CommitId, base: &crate::vcs::CommitId| {
                history
                    .commits(&crate::vcs::Range::beyond(tip, base))
                    .map_or(0, |c| c.len())
            };
            let (ahead, behind) = (
                count(local.id(), copy.tip.id()),
                count(copy.tip.id(), local.id()),
            );
            refusals.add(
                State::PushBranchDiverged
                    .of(member)
                    .member()
                    .subject(format!("{ahead} ahead, {behind} behind"))
                    .listing([format!(
                        "'{branch}' and {new_remote}/{branch} have each moved"
                    )])
                    .checkout(dir)
                    .judge(vcs),
            );
            return Ok(Relinking::Stays);
        }
    }
    Ok(Relinking::To(Relink {
        branch: branch.clone(),
        upstream: Upstream {
            remote: new_remote,
            branch: branch.clone(),
        },
    }))
}

/// Execute `rwv member set-url <repo> <url>`.
///
/// The entry, the lock's url for it and what the branch the member sits on takes
/// in from change together or not at all, and one commit carries the entry and the
/// lock, leaving every other edit where it stands. Every refusal is reported before
/// anything changes.
pub fn run_set_url(repo: &str, url: &str, ctx: &WorkspaceContext) -> anyhow::Result<()> {
    if let Ok(crate::manifest::RepoOperand::Project(project)) = repo.parse() {
        return run_set_project_url(&project, url, ctx);
    }
    let member = &RepoPath::new(repo)?;
    let new: &RepoUrl = &url.parse()?;
    let (place, shown) = (&clone_url(new)?, &shown(new));
    let checkout = ctx.checkout_of(member);
    let dir = checkout.path();
    let told = RefCell::default();
    crate::setter::set_listed(ctx, (VERB, &[repo, shown]), &|listed| {
        let (views, declared) = (listed[0].views(), &listed[0].declared);
        let Some(entry) = declared.file.get_entry(member) else {
            crate::refuse!(
                crate::refusal::RefusalKind::RepoNotInManifest,
                "path '{}' not found in manifest",
                member.as_str()
            );
        };
        crate::branch::require_recorded_unwritten(views, ctx)?;
        Loaded::of(views, ctx, declared.file.clone(), None)?;
        let committed = declared.committed.as_ref();
        let committed = committed.and_then(|it| Some(&it.get_entry(member)?.url));
        let was = committed.unwrap_or(&entry.url);
        let vcs = crate::vcs::vcs_for(entry.vcs_type);
        let (mut relink, mut lines) = (Relinking::Stays, Vec::new());
        if dir.exists() {
            relink = relinking(vcs.as_ref(), views, (member, dir), was, (new, place))?;
            lines.extend(relink.describe(vcs.as_ref(), member));
            lines.extend(spelled_otherwise(vcs.as_ref(), views, member, dir, place)?);
        } else {
            lines.push(format!(
                "{member}: no clone on disk; `rwv update` clones it"
            ));
        }
        let is_spelled_as = |one: &RepoUrl, other: &RepoUrl| one.to_string() == other.to_string();
        let replaced = match &entry.url {
            file if is_spelled_as(file, new) || is_spelled_as(file, was) => String::new(),
            file => format!("; your uncommitted {} is replaced", self::shown(file)),
        };
        let says = match committed.is_some_and(|it| is_spelled_as(it, new)) {
            true => format!("rwv {VERB}: {member} already has that url"),
            false => format!("rwv {VERB}: {member}: url {} -> {shown}", self::shown(was)),
        };
        told.replace(lines);
        Ok(vec![Edit {
            makes: Box::new(move |manifest| {
                if let Some(mut held) = manifest.get_entry(member).cloned() {
                    held.url = new.clone();
                    manifest.insert_repo(member.clone(), held);
                }
            }),
            locks: Some(Box::new(move |lock| set_lock_url(lock, member, new))),
            message: format!("{VERB} {member}\n\n  - {member}: {shown}"),
            says: says + &replaced,
            carries: matches!(relink, Relinking::To(_)).then(|| -> Carries<'_> {
                Box::new(move |_, draft, _| {
                    relink.planned(vcs.as_ref(), dir, draft)?;
                    Ok(None)
                })
            }),
            ..Edit::default()
        }])
    })?;
    let told: Vec<String> = told.into_inner();
    told.iter().for_each(|line| eprintln!("rwv {VERB}: {line}"));
    Ok(())
}

/// What the branch that the clone of a member at a place is on takes in from, once
/// the url that `was` its entry's is the `new` one.
fn relinking(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    (member, dir): (&RepoPath, &Path),
    was: &RepoUrl,
    (new, place): (&RepoUrl, &CloneUrl),
) -> anyhow::Result<Relinking> {
    if clone_url(was).map_or(true, |was| was.names_same_remote(place)) {
        return Ok(Relinking::Stays);
    }
    let mut refusals = Report::default();
    let found = crate::url_remote::find(vcs, views, member, VERB, dir, place)?;
    if let Found::Taken(judged) = found {
        refusals.add(judged);
    }
    let relink = judge_relink(vcs, views, member, dir, was, new, VERB, &mut refusals)?;
    refusals.into_result()?;
    Ok(relink)
}

/// What to say where the clone at `dir` spells the place of `url` otherwise, for it
/// goes on so.
fn spelled_otherwise(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    repo: impl std::fmt::Display,
    dir: &Path,
    url: &CloneUrl,
) -> anyhow::Result<Option<String>> {
    let UrlRemote::Present(remote) = crate::url_remote::of(vcs, views, dir, url)? else {
        return Ok(None);
    };
    let recorded = views.store(vcs, dir)?.recorded_urls();
    let Some(held) = recorded.into_iter().find(|it| it.remote == remote) else {
        return Ok(None);
    };
    let as_written = held.url.parse::<RepoUrl>()?.to_string();
    if held.url == url.as_str() || as_written == url.as_str() {
        return Ok(None);
    }
    let shown = without_secret(url.as_str());
    let (name, url) = ("<r>", "<url>");
    let line = crate::vcs::spelled_in(vcs, Action::RepointRemote { name, url }, dir)
        .replace(name, &shell_word(remote.name()))
        .replace(url, &shell_word(&shown));
    Ok(Some(format!(
        "{repo}: the clone's remote {remote} keeps its url, {}; to change it there too:\n    \
         {line}",
        without_secret(&held.url)
    )))
}

/// Record `url`'s remote as the project repo's url remote, adding the remote
/// when the repo has none for it. Nothing in `rwv.toml` changes: the project
/// repo is not a member.
fn run_set_project_url(
    project: &crate::manifest::ProjectName,
    url: &str,
    ctx: &WorkspaceContext,
) -> anyhow::Result<()> {
    let dir = &crate::workspace::project_dir(ctx.active_path(), project);
    let operand = crate::manifest::RepoOperand::Project(project.clone());
    let url = &clone_url(&url.parse()?)?;
    let shown = without_secret(url.as_str());
    let vcs = crate::vcs::project_vcs();
    let vcs = vcs.as_ref();
    let store = match dir.exists() {
        true => crate::whose::removal::store_at(vcs, dir)?,
        false => None,
    };
    let Some(store) = store else {
        return Err(crate::untokened!(
            Owed,
            "{operand}: no project repo on disk at {}",
            dir.display()
        ));
    };
    let typed = Typed {
        verb: VERB.to_owned(),
        args: vec![operand.to_string(), shown.clone().into_owned()],
        workspace: ctx.active_path().to_path_buf(),
        kept_in: Some(store.clone()),
        takes_back: None,
        goes_on_from: None,
    };
    let of = (ctx.weave_root(), vcs);
    let written = crate::setter::written_holding(of, [], &typed, &|_, draft| {
        let views = crate::views::Views::new();
        let found = crate::url_remote::find(vcs, &views, project, VERB, dir, url)?;
        let found = found.plan_or_refuse()?;
        if let Some(absent) = &found.add {
            absent.is_added(draft, &store);
        }
        let (key, value) = crate::git::url_remote_setting(&found.remote);
        let store = store.clone();
        draft.sets(ConfigAt { store, key }, vec![Bytes(value.into_bytes())]);
        let line = spelled_otherwise(vcs, &views, &operand, dir, url)?;
        Ok((found.remote, line))
    })?;
    crate::setter::tell_left_by_the_plan(written.ended.as_ref(), []);
    let (remote, line) = written.came;
    eprintln!("rwv {VERB}: {operand}: url remote {remote} ({shown})");
    line.iter().for_each(|line| eprintln!("rwv {VERB}: {line}"));
    Ok(())
}

pub(crate) fn merge_refusal(refusals: &mut Report, error: anyhow::Error) -> anyhow::Result<()> {
    match crate::diagnosis::report_of(&error) {
        Some(report) => {
            for line in report.lines() {
                refusals.add(line.clone());
            }
            Ok(())
        }
        None => Err(error),
    }
}

fn set_lock_url(lock: &mut crate::manifest::LockFile, member: &RepoPath, url: &RepoUrl) {
    if let Some(held) = lock.get_entry(member).cloned() {
        lock.insert_entry(
            member.clone(),
            LockEntry {
                url: url.clone(),
                ..held
            },
        );
    }
}
