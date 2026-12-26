//! `rwv member move`: members change projects as one operation. The
//! destination's add and the source's remove are two commits in two project
//! repos, so the verb runs under an op record with a starting state of each repo:
//! `--continue` finishes what a stop or a kill left, and `rwv abort` puts both
//! branches back.

use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::activate::{ActivateOptions, RestorePoint};
use crate::add_remove::{find_project, settle_manifest_and_lock};
use crate::manifest::{LockFile, Manifest, ProjectName, RepoEntry, RepoPath};
use crate::manifest_commit::{committed_lock, committed_text};
use crate::merge_upstream::Op;
use crate::op_state::{MoveRecord, OpVerb, TakeInRecord};
use crate::refusal::{refusal, RefusalKind};
use crate::vcs::{project_vcs, Vcs};
use crate::workspace::{project_dir, WorkspaceContext};

pub struct MoveArgs {
    pub repos: Vec<String>,
    pub to: String,
    pub no_materialize: bool,
}

pub enum Run {
    Fresh(MoveArgs),
    Continue,
}

pub const MEMBER_MOVE_SCHEMA_URL: &str = crate::schema_url::schema_url!("member-move");

/// The envelope `rwv member move --json` prints once the move is done.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct MemberMoveJsonOutput {
    #[serde(rename = "$schema")]
    pub schema_url: String,
    /// The project the members left.
    pub from: String,
    /// The project they are in now.
    pub to: String,
    pub moved: Vec<MovedMemberOutput>,
}

/// One member a move carried.
#[derive(Debug, serde::Serialize, schemars::JsonSchema)]
pub struct MovedMemberOutput {
    /// As `rwv.toml` lists it.
    pub path: String,
    /// The pin it carried into the destination's lock, as the source's lock
    /// recorded it; absent where that lock held none for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
}

pub fn run_move(
    ctx: &WorkspaceContext,
    run: Run,
    output: crate::parallel::OutputMode,
) -> anyhow::Result<()> {
    let views = &crate::views::Views::new();
    let diverted = output.is_json().then(crate::stdout::Diverted::begin);
    let moved = match run {
        Run::Fresh(args) => fresh(ctx, views, args),
        Run::Continue => resume(ctx, views),
    }?;
    drop(diverted);
    if output.is_json() {
        let envelope = MemberMoveJsonOutput {
            schema_url: MEMBER_MOVE_SCHEMA_URL.to_owned(),
            from: moved.from.to_string(),
            to: moved.to.to_string(),
            moved: moved
                .repos
                .into_iter()
                .map(|(path, pin)| MovedMemberOutput {
                    path: path.to_string(),
                    pin,
                })
                .collect(),
        };
        outln!("{}", serde_json::to_string_pretty(&envelope)?);
    }
    Ok(())
}

/// What a finished move moved, and between which projects.
struct Moved {
    from: ProjectName,
    to: ProjectName,
    repos: Vec<(RepoPath, Option<String>)>,
}

struct Sides {
    from: ProjectName,
    to: ProjectName,
    ctx_from: WorkspaceContext,
    ctx_to: WorkspaceContext,
}

impl Sides {
    fn source_dir(&self) -> PathBuf {
        project_dir(self.ctx_from.active_path(), &self.from)
    }

    fn destination_dir(&self) -> PathBuf {
        project_dir(self.ctx_to.active_path(), &self.to)
    }

    fn savepoint_repos(&self) -> Vec<(PathBuf, Box<dyn Vcs>)> {
        vec![
            (self.source_dir(), project_vcs()),
            (self.destination_dir(), project_vcs()),
        ]
    }
}

fn sides(ctx: &WorkspaceContext, from: ProjectName, to: ProjectName) -> anyhow::Result<Sides> {
    if from == to {
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "rwv member move: `--to {to}` names the project the members are already in"
        );
    }
    let ctx_to = WorkspaceContext::resolve_for_project(ctx.active_root().as_path(), &to)?;
    let ctx_from = WorkspaceContext::resolve_for_project(ctx.active_root().as_path(), &from)?;
    Ok(Sides {
        from,
        to,
        ctx_from,
        ctx_to,
    })
}

fn fresh(
    ctx: &WorkspaceContext,
    views: &crate::views::Views,
    args: MoveArgs,
) -> anyhow::Result<Moved> {
    let (from, from_dir) = find_project(ctx)?;
    let to = ProjectName::new(args.to)?;
    let sides = sides(ctx, from.clone(), to.clone())?;
    let to_dir = sides.destination_dir();
    crate::uncommitted::settle_project_drift(views, &from, &from_dir)?;
    crate::uncommitted::settle_project_drift(views, &to, &to_dir)?;
    crate::lock::refuse_unreadable_lock(&from_dir)?;
    crate::lock::refuse_unreadable_lock(&to_dir)?;

    let source = Manifest::from_path(&from_dir.join(Manifest::FILE_NAME))?;
    let destination = Manifest::from_path(&to_dir.join(Manifest::FILE_NAME))?;
    let mut repos: Vec<RepoPath> = Vec::new();
    for named in &args.repos {
        let repo = RepoPath::new(named)?;
        if source.get_entry(&repo).is_none() {
            return Err(refusal(
                RefusalKind::RepoNotInManifest,
                format!("rwv member move: '{repo}' is not listed by project `{from}`"),
            ));
        }
        if destination.get_entry(&repo).is_some() {
            return Err(refusal(
                RefusalKind::RepoAlreadyInProject,
                format!(
                    "rwv member move: project `{to}` already lists '{repo}'; \
                     `rwv member remove {repo} --project {from}` drops it from `{from}` alone"
                ),
            ));
        }
        if !repos.contains(&repo) {
            repos.push(repo);
        }
    }
    if repos.is_empty() {
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "rwv member move: name at least one member to move"
        );
    }
    crate::manifest_commit::judge(views, &from_dir)?;
    crate::manifest_commit::judge(views, &to_dir)?;

    views.waited();
    let take_in = TakeInRecord {
        no_materialize: args.no_materialize,
        moving: Some(MoveRecord {
            to: to.clone(),
            repos: repos.clone(),
        }),
        ..TakeInRecord::default()
    };
    let op = Op::begin(
        views,
        ctx.active_path(),
        &from,
        OpVerb::MemberMove,
        None,
        take_in,
        &sides.savepoint_repos(),
    )?;
    carry_out(views, &op, &sides, &repos, args.no_materialize)
}

fn resume(ctx: &WorkspaceContext, views: &crate::views::Views) -> anyhow::Result<Moved> {
    let (op, from, take_in) = Op::resume(ctx, OpVerb::MemberMove)?;
    let moving = take_in
        .moving
        .context("the op record holds no member move to resume")?;
    let sides = sides(ctx, from, moving.to)?;
    op.refile(views, &sides.savepoint_repos())?;
    carry_out(views, &op, &sides, &moving.repos, take_in.no_materialize)
}

fn carry_out(
    views: &crate::views::Views,
    op: &Op,
    sides: &Sides,
    repos: &[RepoPath],
    no_materialize: bool,
) -> anyhow::Result<Moved> {
    let opts = ActivateOptions {
        no_materialize,
        ..Default::default()
    };
    let from_dir = sides.source_dir();
    let source = committed(views, &from_dir)?;
    let source_lock = crate::lock::read_old_lock(&from_dir)?;
    let carried: Vec<(RepoPath, Option<RepoEntry>)> = repos
        .iter()
        .map(|repo| (repo.clone(), source.get_entry(repo).cloned()))
        .collect();

    let held = |e: anyhow::Error| {
        refusal(
            RefusalKind::OpParked,
            format!(
                "rwv member move: stopped: {e:#}\nThe move is held: once what stopped it is \
                 fixed, run `{}`, or `{}` puts both projects back as they were",
                crate::op_state::resume_command_at(OpVerb::MemberMove, &op.workspace),
                crate::op_state::abort_command_at(&op.workspace),
            ),
        )
    };
    enter_destination(views, sides, &carried, source_lock.as_ref(), opts, repos).map_err(held)?;
    leave_source(views, sides, repos, opts).map_err(held)?;

    op.finish(views, &sides.savepoint_repos());
    eprintln!(
        "Moved {} from project `{}` to project `{}`",
        repos
            .iter()
            .map(|repo| format!("'{repo}'"))
            .collect::<Vec<_>>()
            .join(", "),
        sides.from,
        sides.to
    );
    Ok(Moved {
        from: sides.from.clone(),
        to: sides.to.clone(),
        repos: repos
            .iter()
            .map(|repo| {
                let pin = source_lock
                    .as_ref()
                    .and_then(|lock| lock.get_entry(repo))
                    .map(|entry| entry.version.as_str().to_owned());
                (repo.clone(), pin)
            })
            .collect(),
    })
}

fn committed(views: &crate::views::Views, dir: &std::path::Path) -> anyhow::Result<Manifest> {
    match crate::manifest_commit::committed_manifest(project_vcs().as_ref(), views, dir)? {
        Some(manifest) => Ok(manifest),
        None => Manifest::from_path(&dir.join(Manifest::FILE_NAME)),
    }
}

/// Take what a move cut short left in either project's `rwv.toml` and
/// `rwv.lock` back to its commit's: the text whole, with the line endings the
/// file has, where that is all the file changed, else the moved entries alone.
pub(crate) fn put_back(
    views: &crate::views::Views,
    root: &Path,
    from: &ProjectName,
    MoveRecord { to, repos }: &MoveRecord,
) -> anyhow::Result<()> {
    fn as_in<T: Clone>(of: &Entries<T>, repos: &[RepoPath], here: &mut Entries<T>) {
        here.retain(|repo, _| !repos.contains(repo));
        let moved = of.iter().filter(|(repo, _)| repos.contains(repo));
        here.extend(moved.map(|(repo, entry)| (repo.clone(), entry.clone())));
    }
    let vcs = &*project_vcs();
    for dir in [from, to].map(|project| project_dir(root, project)) {
        let path = dir.join(Manifest::FILE_NAME);
        let (now, head) = (Manifest::from_path(&path)?, committed(views, &dir)?);
        if (repos.iter()).all(|r| now.get_entry(r).is_some() == head.get_entry(r).is_some()) {
            continue;
        }
        let here = std::fs::read_to_string(&path)?;
        let text = committed_text(vcs, views, &dir).unwrap_or_default();
        let text = text.trim_start_matches('\u{feff}').to_owned();
        let text = crate::manifest::in_the_form_of(&here, text);
        let set =
            |of: &Manifest, m: &mut Manifest| as_in(&of.repositories, repos, &mut m.repositories);
        match Manifest::edit_text(&text, |m| set(&now, m))?.0 == here {
            true => crate::durable_file::replace(&path, text.as_bytes())?,
            false => drop(Manifest::edit_file(&path, |m| set(&head, m))?),
        }
        let head = committed_lock(vcs, views, &dir)?;
        if let Some((mut lock, head)) = crate::lock::read_old_lock(&dir)?.zip(head) {
            as_in(&head.repositories, repos, &mut lock.repositories);
            crate::lock::write_lock_in(views, &lock, &dir)?;
        }
        let files = [Manifest::FILE_NAME, LockFile::FILE_NAME];
        views.stage(vcs, &dir, crate::vcs::Staging::Unstage(&files))?;
    }
    Ok(())
}

type Entries<T> = std::collections::BTreeMap<RepoPath, T>;

fn message(verb: &str, repos: &[RepoPath], other: &ProjectName, role: &str) -> String {
    let lines: Vec<String> = repos
        .iter()
        .map(|repo| format!("  - {repo}: {role}"))
        .collect();
    format!(
        "member move {} {verb} {other}\n\n{}",
        repos
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(" "),
        lines.join("\n")
    )
}

fn enter_destination(
    views: &crate::views::Views,
    sides: &Sides,
    carried: &[(RepoPath, Option<RepoEntry>)],
    source_lock: Option<&LockFile>,
    opts: ActivateOptions,
    repos: &[RepoPath],
) -> anyhow::Result<()> {
    let to_dir = sides.destination_dir();
    let mut manifest = Manifest::from_path(&to_dir.join(Manifest::FILE_NAME))?;
    let before = manifest.clone();
    let held = committed(views, &to_dir)?;
    let pending: Vec<&(RepoPath, Option<RepoEntry>)> = carried
        .iter()
        .filter(|(repo, _)| held.get_entry(repo).is_none())
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    for (repo, entry) in &pending {
        let entry = entry
            .clone()
            .with_context(|| format!("'{repo}' is no longer listed by `{}`", sides.from))?;
        manifest.insert_repo(repo.clone(), entry);
    }
    let carries_a_pin = pending
        .iter()
        .any(|(repo, _)| source_lock.is_some_and(|l| l.repositories.contains_key(repo)));
    let lock = if carries_a_pin {
        let mut lock = crate::lock::read_old_lock(&to_dir)?.unwrap_or(LockFile {
            repositories: Default::default(),
        });
        for (repo, _) in &pending {
            if let Some(pin) = source_lock.and_then(|l| l.repositories.get(repo)) {
                lock.repositories.insert(repo.clone(), pin.clone());
            }
        }
        Some(lock)
    } else {
        None
    };
    let restore = RestorePoint::take(sides.ctx_to.active_path(), &sides.to, &[&before, &manifest])?;
    let settled = settle_manifest_and_lock(
        &sides.ctx_to,
        &sides.to,
        Some(&manifest),
        lock.as_ref().map(|lock| (views, lock)),
        opts,
    );
    let on_disk = Manifest::from_path(&to_dir.join(Manifest::FILE_NAME)).ok();
    if on_disk.is_some_and(|m| pending.iter().all(|(repo, _)| m.get_entry(repo).is_some())) {
        let authored = crate::manifest_commit::authored_across(
            views,
            &sides.ctx_to,
            &sides.to,
            &[&before, &manifest],
        );
        let entries: Vec<(RepoPath, RepoEntry)> = pending
            .iter()
            .filter_map(|(repo, entry)| Some((repo.clone(), entry.clone()?)))
            .collect();
        let pins: Vec<_> = pending
            .iter()
            .filter_map(|(repo, _)| {
                Some((repo.clone(), source_lock?.repositories.get(repo)?.clone()))
            })
            .collect();
        let edit_manifest = move |m: &mut Manifest| {
            for (repo, entry) in &entries {
                m.insert_repo(repo.clone(), entry.clone());
            }
        };
        let edit_lock = move |l: &mut LockFile| {
            for (repo, pin) in &pins {
                l.repositories.insert(repo.clone(), pin.clone());
            }
        };
        crate::manifest_commit::commit(
            views,
            &crate::manifest_commit::MemberCommit {
                project: &sides.to,
                project_dir: &to_dir,
                edit_manifest: &edit_manifest,
                edit_lock: Some(&edit_lock),
                authored: &authored,
                message: &message("from", repos, &sides.from, "added"),
                naming: crate::repin::Naming::Unnamed,
            },
        )
        .inspect_err(|_| {
            restore.restore();
        })?;
        crate::test_pause::point("member-move-entered");
    }
    settled
}

fn leave_source(
    views: &crate::views::Views,
    sides: &Sides,
    repos: &[RepoPath],
    opts: ActivateOptions,
) -> anyhow::Result<()> {
    let from_dir = sides.source_dir();
    let mut manifest = Manifest::from_path(&from_dir.join(Manifest::FILE_NAME))?;
    let before = manifest.clone();
    let held = committed(views, &from_dir)?;
    let pending: Vec<RepoPath> = repos
        .iter()
        .filter(|repo| held.get_entry(repo).is_some())
        .cloned()
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    for repo in &pending {
        manifest.remove_repo(repo);
    }
    let lock = crate::lock::read_old_lock(&from_dir)?.map(|mut lock| {
        for repo in &pending {
            lock.repositories.remove(repo);
        }
        lock
    });
    let restore = RestorePoint::take(
        sides.ctx_from.active_path(),
        &sides.from,
        &[&before, &manifest],
    )?;
    let settled = settle_manifest_and_lock(
        &sides.ctx_from,
        &sides.from,
        Some(&manifest),
        lock.as_ref().map(|lock| (views, lock)),
        opts,
    );
    let on_disk = Manifest::from_path(&from_dir.join(Manifest::FILE_NAME)).ok();
    if on_disk.is_some_and(|m| pending.iter().all(|repo| m.get_entry(repo).is_none())) {
        let authored = crate::manifest_commit::authored_across(
            views,
            &sides.ctx_from,
            &sides.from,
            &[&before, &manifest],
        );
        let gone = pending.clone();
        let edit_manifest = move |m: &mut Manifest| {
            for repo in &gone {
                m.remove_repo(repo);
            }
        };
        let gone = pending.clone();
        let edit_lock = move |l: &mut LockFile| {
            for repo in &gone {
                l.repositories.remove(repo);
            }
        };
        crate::manifest_commit::commit(
            views,
            &crate::manifest_commit::MemberCommit {
                project: &sides.from,
                project_dir: &from_dir,
                edit_manifest: &edit_manifest,
                edit_lock: Some(&edit_lock),
                authored: &authored,
                message: &message("to", &pending, &sides.to, "removed"),
                naming: crate::repin::Naming::Unnamed,
            },
        )
        .inspect_err(|_| {
            restore.restore();
        })?;
        crate::test_pause::point("member-move-left");
    }
    settled
}
