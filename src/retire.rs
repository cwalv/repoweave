//! `rwv retire <project>`: reduce a project to a pointer.
//!
//! The project repo keeps its history and gains one commit: `rwv.toml`
//! becomes a `[retired]` table naming the successors and the members it had,
//! every integration off, and `README.md` says where the work went. Then each
//! member clone no other project names is removed. A run killed between the
//! two is finished by running it again, which reads the members from
//! `[retired]` and removes what is left under the same judgments.

use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::manifest::{LockFile, Manifest, ProjectName, RepoPath, Retired, Successor};
use crate::refusal::RefusalKind;
use crate::vcs::{project_vcs, vcs_for, Vcs};
use crate::workspace::{project_dir, WorkspaceContext};

const README: &str = "README.md";
const SHOWN: usize = 5;

/// What `rwv retire` was asked to do.
pub struct Retirement {
    pub project: ProjectName,
    /// `None` where the run named no successor spelling at all, which only a
    /// run finishing an earlier retire may do.
    pub successors: Option<Vec<Successor>>,
    pub keep_ignored: bool,
    pub discard_ignored: bool,
    pub discard_unpublished: Option<crate::cli::consent::DiscardUnpublishedConsent>,
}

impl Retirement {
    /// The words of this run, as a remedy runs it again.
    fn run_words(&self) -> String {
        let mut words = format!("retire {}", self.project);
        match &self.successors {
            Some(successors) if successors.is_empty() => words.push_str(" --no-successor"),
            Some(successors) => {
                for successor in successors {
                    match successor {
                        Successor::Project(name) => {
                            words.push_str(&format!(" --to-project {name}"))
                        }
                        Successor::Url(url) => words.push_str(&format!(" --to-url {url}")),
                    }
                }
            }
            None => {}
        }
        if self.keep_ignored {
            words.push_str(" --keep-ignored");
        }
        if self.discard_ignored {
            words.push_str(" --discard-ignored");
        }
        words
    }
}

/// Refuse when `project` under `primary` has been retired, naming where its
/// work went.
pub(crate) fn refuse_if_retired(primary: &Path, project: &ProjectName) -> anyhow::Result<()> {
    let dir = project_dir(primary, project);
    let Ok(manifest) = Manifest::from_path(&dir.join(Manifest::FILE_NAME)) else {
        return Ok(());
    };
    let Some(retired) = manifest.retired else {
        return Ok(());
    };
    crate::refuse!(
        RefusalKind::ProjectRetired,
        "project `{project}` is retired: {}. Its history stays in {}, and {} says where its \
         work went",
        successors_phrase(&retired.to),
        dir.display(),
        dir.join(README).display()
    );
}

fn successors_phrase(successors: &[Successor]) -> String {
    match successors {
        [] => "it named no successor".to_owned(),
        _ => format!(
            "its work continues at {}",
            successors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

pub fn run_retire(cwd: &Path, retirement: Retirement) -> anyhow::Result<()> {
    let ctx = WorkspaceContext::resolve_unbound(cwd)?;
    if let crate::workspace::Checkout::Workweave { dir, .. } = &ctx.checkout {
        crate::refuse!(
            RefusalKind::WrongCheckoutKind,
            "`rwv retire` runs in the primary weave, not in a workweave ({}); run it from {}",
            dir.as_path().display(),
            ctx.primary_path().display()
        );
    }
    let primary = ctx.primary_path().to_path_buf();
    let project = &retirement.project;
    let dir = project_dir(&primary, project);
    if !dir.is_dir() {
        crate::refuse!(
            RefusalKind::ProjectDirMissing,
            "there is no project `{project}` to retire: `projects/{project}/` does not exist in {}",
            primary.display()
        );
    }
    let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
    let views = crate::views::Views::new();
    let words = retirement.run_words();
    let cause = crate::sync::RemovalCause::ProjectRetire(&words);
    let vcs = project_vcs();
    crate::op_state::check_no_op_in_progress(&[primary.as_path()])?;
    views.finish_own_in(vcs.as_ref(), &dir, crate::vcs::Operation::Commit)?;
    let retired = match manifest.retired.clone() {
        Some(retired) => {
            if let Some(asked) = &retirement.successors {
                if *asked != retired.to {
                    crate::refuse!(
                        RefusalKind::InapplicableFlag,
                        "project `{project}` is already retired, and {}; run `rwv retire \
                         {project}` with no successor to finish removing its members",
                        successors_phrase(&retired.to)
                    );
                }
            }
            let uncommitted = views
                .checkout(vcs.as_ref(), &dir)
                .map(|view| view.tracked_paths())
                .with_context(|| format!("failed to read the status of projects/{project}"))?;
            if uncommitted.iter().any(|path| path == Manifest::FILE_NAME) {
                plan_clone_removals(&views, &ctx, &retirement, &retired.members, cause)?;
                commit_retirement(
                    vcs.as_ref(),
                    &views,
                    &primary,
                    project,
                    &dir,
                    &retired,
                    &uncommitted,
                )?;
                crate::test_pause::point("retire-committed");
            }
            retired
        }
        None => {
            let Some(successors) = retirement.successors.clone() else {
                crate::refuse!(
                    RefusalKind::InapplicableFlag,
                    "`rwv retire {project}` needs where the work went: `--to-project <name>` \
                     or `--to-url <url>` (each may repeat), or `--no-successor`"
                );
            };
            judge_successors(&primary, project, &successors)?;
            judge_no_workweaves(&primary, project)?;
            judge_project_edits(vcs.as_ref(), &views, project, &dir)?;
            if !retirement.keep_ignored {
                judge_ignored(
                    vcs.as_ref(),
                    &dir,
                    &format!("projects/{project}"),
                    &words,
                    false,
                )?;
            }
            let retired = Retired {
                to: successors,
                members: manifest.iter_repo_paths().cloned().collect(),
            };
            plan_clone_removals(&views, &ctx, &retirement, &retired.members, cause)?;
            commit_retirement(vcs.as_ref(), &views, &primary, project, &dir, &retired, &[])?;
            crate::test_pause::point("retire-committed");
            retired
        }
    };
    for member in &retired.members {
        let now = crate::views::Views::new();
        let removal =
            plan_clone_removals(&now, &ctx, &retirement, std::slice::from_ref(member), cause)?;
        remove_clones(&now, removal)?;
        crate::test_pause::point("retire-clone-removed");
    }
    eprintln!(
        "rwv retire: project `{project}` is retired; {}",
        successors_phrase(&retired.to)
    );
    Ok(())
}

fn judge_successors(
    primary: &Path,
    project: &ProjectName,
    successors: &[Successor],
) -> anyhow::Result<()> {
    for successor in successors {
        match successor {
            Successor::Project(name) => {
                let named = ProjectName::new(name.clone())?;
                if &named == project {
                    crate::refuse!(
                        RefusalKind::InapplicableFlag,
                        "`--to-project {name}` names the project being retired"
                    );
                }
                if !project_dir(primary, &named).is_dir() {
                    crate::refuse!(
                        RefusalKind::ProjectDirMissing,
                        "`--to-project {name}` names no project in this weave: `projects/{name}/` \
                         does not exist; name a location elsewhere with `--to-url <url>`"
                    );
                }
            }
            Successor::Url(url) => {
                let parsed: crate::manifest::RepoUrl = url.parse()?;
                if parsed.is_plain_path() {
                    crate::refuse!(
                        RefusalKind::InapplicableFlag,
                        "`--to-url {url}` is a path, not a url; spell a local location as \
                         `{}`",
                        crate::path_spelling::file_url_suggestion(url)
                    );
                }
            }
        }
    }
    Ok(())
}

fn judge_no_workweaves(primary: &Path, project: &ProjectName) -> anyhow::Result<()> {
    let standing: Vec<String> = crate::workweave_index::read(primary, project)?
        .map(|index| {
            index
                .workweaves
                .iter()
                .map(|(name, ww)| format!("{name} ({})", ww.path.as_path().display()))
                .collect()
        })
        .unwrap_or_default();
    if standing.is_empty() {
        return Ok(());
    }
    let deletes: Vec<String> = crate::workweave_index::read(primary, project)?
        .map(|index| {
            index
                .workweaves
                .keys()
                .map(|name| format!("`rwv workweave delete {name} --project {project}`"))
                .collect()
        })
        .unwrap_or_default();
    crate::refuse!(
        RefusalKind::ProjectHasWorkweaves,
        "project `{project}` has workweaves standing, and a retired project has none: {}. Land \
         or delete each first: {}",
        standing.join(", "),
        deletes.join(", ")
    );
}

fn judge_project_edits(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    project: &ProjectName,
    dir: &Path,
) -> anyhow::Result<()> {
    let dirty = views
        .checkout(vcs, dir)
        .map(|view| view.reported_paths())
        .with_context(|| format!("failed to read the status of projects/{project}"))?;
    let mut report = crate::diagnosis::Report::default();
    if let Some(judged) =
        crate::diagnosis::judge_edits(vcs, views, format!("projects/{project}"), dir, dirty, None)
    {
        report.add(judged);
    }
    report.into_result()
}

/// Refuse while `dir` holds files its VCS ignores and rwv did not write: a
/// tracker's local database, a build's output. `removed` says whether the
/// retire removes `dir` (a member clone) or leaves it outside any history.
fn judge_ignored(
    vcs: &dyn Vcs,
    dir: &Path,
    label: &str,
    words: &str,
    removed: bool,
) -> anyhow::Result<()> {
    let ignored: Vec<String> = vcs
        .open(dir)?
        .ignored()?
        .into_iter()
        .filter(|name| !name.starts_with(".rwv"))
        .collect();
    if ignored.is_empty() {
        return Ok(());
    }
    let more = match ignored.len().saturating_sub(SHOWN) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let shown = ignored[..ignored.len().min(SHOWN)].join(", ");
    if removed {
        crate::refuse!(
            RefusalKind::IgnoredFilesHeld,
            "{label} holds files its VCS ignores, which no remote holds and the retire would \
             remove with the clone: {shown}{more}. Move what you want to keep, then re-run \
             `rwv {words}`; or remove them with the clone: `rwv {words} --discard-ignored`"
        );
    }
    crate::refuse!(
        RefusalKind::IgnoredFilesHeld,
        "{label} holds files its VCS ignores, which the project's history does not carry: \
         {shown}{more}. A tracker's local data among them is exported into the history first; \
         then re-run `rwv {words}`; or retire leaving them on disk: `rwv {words} --keep-ignored`"
    );
}

struct CloneRemoval {
    member: RepoPath,
    checkout: PathBuf,
    vcs: Box<dyn Vcs>,
    plan: crate::sync::CheckoutRemoval,
}

/// The removal of each of `members`' clones that no other project names,
/// judged in full before anything moves.
fn plan_clone_removals(
    views: &crate::views::Views,
    ctx: &WorkspaceContext,
    retirement: &Retirement,
    members: &[RepoPath],
    cause: crate::sync::RemovalCause,
) -> anyhow::Result<Vec<CloneRemoval>> {
    let primary = ctx.primary_path();
    let words = retirement.run_words();
    let mut removals = Vec::new();
    for member in members {
        let checkout = primary.join(member.as_path());
        if !checkout.exists() {
            continue;
        }
        let others = crate::add_remove::find_other_projects_referencing(
            primary,
            &retirement.project,
            member,
        );
        if !others.is_empty() {
            eprintln!(
                "rwv retire: {member} stays on disk: {} names it too",
                others
                    .iter()
                    .map(|p| format!("project `{p}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            continue;
        }
        let Ok(Some(vcs_type)) = crate::manifest::VcsType::opening(&checkout) else {
            continue;
        };
        let vcs = vcs_for(vcs_type);
        if !retirement.discard_ignored {
            judge_ignored(vcs.as_ref(), &checkout, member.as_str(), &words, true)?;
        }
        let plan = crate::sync::plan_checkout_removal(
            vcs.as_ref(),
            views,
            ctx,
            member,
            cause,
            retirement.discard_unpublished,
        )?;
        removals.push(CloneRemoval {
            member: member.clone(),
            checkout,
            vcs,
            plan,
        });
    }
    Ok(removals)
}

fn remove_clones(views: &crate::views::Views, removals: Vec<CloneRemoval>) -> anyhow::Result<()> {
    for removal in removals {
        let removes = removal.plan.removes_anything();
        removal
            .plan
            .perform(removal.vcs.as_ref(), views, &removal.member, None)?;
        if removes {
            eprintln!("rwv retire: removed {}", removal.checkout.display());
        }
    }
    Ok(())
}

/// Write the retired manifest and the pointer, strip what the integrations
/// authored, and commit it all as one commit of the project repo.
fn commit_retirement(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    primary: &Path,
    project: &ProjectName,
    dir: &Path,
    retired: &Retired,
    left_uncommitted: &[String],
) -> anyhow::Result<()> {
    let presented = matches!(
        crate::workspace::observe_root(primary),
        Some(crate::workspace::RootObservation::Primary { ref pointer, .. })
            if pointer.named_project() == Some(project)
    );
    std::fs::write(dir.join(Manifest::FILE_NAME), retired_manifest(retired)?)
        .with_context(|| format!("failed to write projects/{project}/rwv.toml"))?;
    let mut changed = crate::activate::strip_disabled(primary, project)?;
    changed.push(Manifest::FILE_NAME.to_owned());
    std::fs::write(dir.join(README), pointer_text(project, &retired.to))
        .with_context(|| format!("failed to write projects/{project}/{README}"))?;
    changed.push(README.to_owned());
    let lock = LockFile::path_in(dir);
    let mut gone = Vec::new();
    if lock.exists() {
        lock.remove()
            .with_context(|| format!("failed to remove {lock}"))?;
        gone.push(LockFile::FILE_NAME.to_owned());
    }
    if presented {
        crate::workspace::clear_active_project(primary)?;
    }
    let (tracked, removed): (Vec<String>, Vec<String>) =
        changed.into_iter().partition(|p| dir.join(p).exists());
    gone.extend(removed);
    for path in left_uncommitted {
        if !dir.join(path).exists() && !gone.contains(path) {
            gone.push(path.clone());
        }
    }
    let add: Vec<&str> = tracked.iter().map(String::as_str).collect();
    let untrack: Vec<&str> = gone.iter().map(String::as_str).collect();
    views.stage(vcs, dir, crate::vcs::Staging::Add(&add))?;
    if !untrack.is_empty() {
        views.stage(vcs, dir, crate::vcs::Staging::Untrack(&untrack))?;
    }
    let mut paths = add.clone();
    paths.extend(untrack.iter().copied());
    crate::test_pause::point("retire-written");
    crate::repin::commit(
        vcs,
        views,
        dir,
        &paths,
        &format!("retire {project}\n\n{}", successors_phrase(&retired.to)),
        None,
        &crate::repin::Naming::Unnamed,
    )?;
    eprintln!("rwv retire: committed the retirement of `{project}` in projects/{project}");
    Ok(())
}

/// The `rwv.toml` of a retired project: no members, every integration off,
/// and the `[retired]` table.
fn retired_manifest(retired: &Retired) -> anyhow::Result<String> {
    let mut text = String::from("[repositories]\n");
    for integration in crate::integrations::builtin_integrations() {
        text.push_str(&format!(
            "\n[integrations.{}]\nenabled = false\n",
            integration.name()
        ));
    }
    #[derive(serde::Serialize)]
    struct Table<'a> {
        retired: &'a Retired,
    }
    text.push('\n');
    text.push_str(&toml::to_string(&Table { retired }).context("failed to render [retired]")?);
    Ok(text)
}

fn pointer_text(project: &ProjectName, successors: &[Successor]) -> String {
    let mut text = format!("# {project}\n\nThis project is retired. ");
    match successors {
        [] => text.push_str("Its work does not continue elsewhere.\n"),
        _ => {
            text.push_str("Its work continues at:\n\n");
            for successor in successors {
                text.push_str(&format!("- {successor}\n"));
            }
        }
    }
    text.push_str("\nIts history stays in this repository.\n");
    text
}
