//! `rwv branch set-history`: write or remove the checked-out weave branch's
//! `history`, the top-level one or a member's, and commit only that change.

use crate::manifest::{History, Manifest, ProjectName, RepoOperand, RepoPath};
use crate::member_branch::Loaded;
use crate::refusal::RefusalKind;
use crate::workspace::WorkspaceContext;

pub const VERB: &str = "branch set-history";

/// What `set-history` writes: a value, or none (`--unset`), at the top level
/// or for one member.
#[derive(Debug, Clone)]
pub struct SetHistory {
    pub history: Option<History>,
    pub repo: Option<RepoOperand>,
}

/// Which `history` of a manifest a write names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HistoryKey {
    TopLevel(ProjectName),
    Member(RepoPath),
}

impl HistoryKey {
    pub(crate) fn read(&self, manifest: &Manifest) -> Option<History> {
        match self {
            Self::TopLevel(_) => manifest.history,
            Self::Member(member) => manifest.get_entry(member).and_then(|entry| entry.history),
        }
    }

    pub(crate) fn write(&self, manifest: &mut Manifest, history: Option<History>) {
        match self {
            Self::TopLevel(_) => manifest.history = history,
            Self::Member(member) => {
                if let Some(mut entry) = manifest.get_entry(member).cloned() {
                    entry.history = history;
                    manifest.insert_repo(member.clone(), entry);
                }
            }
        }
    }
}

impl std::fmt::Display for HistoryKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TopLevel(project) => {
                write!(f, "{}", RepoOperand::Project(project.clone()))
            }
            Self::Member(member) => f.write_str(member.as_str()),
        }
    }
}

/// A `history` value as messages print it.
pub(crate) fn spelled(history: Option<History>) -> String {
    history.map_or_else(|| "unset".to_owned(), |h| h.to_string())
}

/// The line a change of `key` from `was` to `now` prints.
pub(crate) fn change_line(
    verb: &str,
    key: &HistoryKey,
    was: Option<History>,
    now: Option<History>,
) -> String {
    format!(
        "rwv {verb}: {key}: history {} -> {}",
        spelled(was),
        spelled(now)
    )
}

fn key_of(
    project: &ProjectName,
    manifest: &Manifest,
    repo: Option<&RepoOperand>,
) -> anyhow::Result<HistoryKey> {
    match repo {
        None => Ok(HistoryKey::TopLevel(project.clone())),
        Some(RepoOperand::Project(named)) if named == project => {
            Ok(HistoryKey::TopLevel(project.clone()))
        }
        Some(operand @ RepoOperand::Project(named)) => Err(crate::untokened!(
            Owed,
            "`{operand}` is the repo of project `{named}`, not of `{project}`; name this \
             project's top-level setting as `{}`, or run with `--project {named}`",
            RepoOperand::Project(project.clone())
        )),
        Some(RepoOperand::Member(member)) => {
            if !manifest.contains_repo(member) {
                crate::refuse!(
                    RefusalKind::RepoNotInManifest,
                    "path '{member}' not found in manifest"
                );
            }
            Ok(HistoryKey::Member(member.clone()))
        }
    }
}

/// Execute `rwv branch set-history (<h> | --unset) [--repo <m>]`.
///
/// Every refusal is reported before anything is written. The working
/// `rwv.toml` takes the change beside whatever else it holds, and one commit
/// carries HEAD's file with only this change, so a value a hand edit already
/// wrote is committed by re-running this.
pub fn run(
    ctx: &WorkspaceContext,
    request: SetHistory,
    output: crate::parallel::OutputMode,
) -> anyhow::Result<()> {
    let diverted = output.is_json().then(crate::stdout::Diverted::begin);
    let views = &crate::views::Views::new();
    let loaded = Loaded::open(views, ctx, Some(VERB))?;
    let key = key_of(&loaded.project, &loaded.manifest, request.repo.as_ref())?;
    let authored =
        crate::manifest_commit::authored_across(views, ctx, &loaded.project, &[&loaded.manifest]);
    crate::manifest_commit::judge(views, &loaded.project_dir)?;

    let was = key.read(&loaded.manifest);
    let now = request.history;
    let committed_was = crate::manifest_commit::committed_manifest(
        crate::vcs::project_vcs().as_ref(),
        views,
        &loaded.project_dir,
    )?
    .and_then(|head| key.read(&head));
    if was == now && committed_was == now {
        eprintln!(
            "rwv {VERB}: {key}: history is already {}; nothing to change",
            spelled(now)
        );
        if diverted.is_some() {
            drop(diverted);
            crate::branch::print_envelope(&crate::branch::BranchSetHistoryJsonOutput {
                schema_url: crate::branch::BRANCH_SET_HISTORY_SCHEMA_URL.to_owned(),
                key: key.to_string(),
                was: committed_was,
                history: now,
                committed: false,
            })?;
        }
        return Ok(());
    }
    let mut manifest = loaded.manifest.clone();
    key.write(&mut manifest, now);
    crate::add_remove::settle_manifest(
        ctx,
        &loaded.project,
        (was != now).then_some(&manifest),
        &[],
        crate::activate::ActivateOptions {
            hooks_never_run: true,
            ..Default::default()
        },
    )?;
    let edit = {
        let key = key.clone();
        move |manifest: &mut Manifest| key.write(manifest, now)
    };
    let committed = crate::manifest_commit::commit(
        views,
        &crate::manifest_commit::MemberCommit {
            project: &loaded.project,
            project_dir: &loaded.project_dir,
            edit_manifest: &edit,
            edit_lock: None,
            authored: &authored,
            message: &format!(
                "branch set-history {key} {}\n\n  - {key}: history {} -> {}",
                spelled(now),
                spelled(committed_was),
                spelled(now)
            ),
            naming: crate::repin::Naming::Unnamed,
        },
    )?;
    eprintln!("{}", change_line(VERB, &key, committed_was, now));
    if diverted.is_some() {
        drop(diverted);
        crate::branch::print_envelope(&crate::branch::BranchSetHistoryJsonOutput {
            schema_url: crate::branch::BRANCH_SET_HISTORY_SCHEMA_URL.to_owned(),
            key: key.to_string(),
            was: committed_was,
            history: now,
            committed,
        })?;
    }
    Ok(())
}

/// How a repo takes in or lands work a fast-forward does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Integration {
    /// Its commits are replayed onto the side they integrate with.
    Rebase,
    /// A merge commit joins the two.
    Merge,
}

/// The refusal for `--history` against a value the target records, whether or
/// not the run needs the setting.
pub(crate) fn contradicted(
    recorded: Option<History>,
    one_run: Option<History>,
    member: bool,
    scoped: impl Fn(crate::diagnosis::State) -> crate::diagnosis::Judging,
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
) -> Option<crate::diagnosis::Judged> {
    use crate::diagnosis::{Form, State};
    let (Some(recorded), Some(one_run)) = (recorded, one_run) else {
        return None;
    };
    if recorded == one_run {
        return None;
    }
    let set = if member {
        Form::C23SetHistoryRepo
    } else {
        Form::C23SetHistory
    };
    Some(
        scoped(State::HistoryContradicted)
            .on_target(vcs, views)
            .subject(format!(
                "`--history {one_run}` for one run, where the target records {recorded}"
            ))
            .only_forms(&[set, Form::KeepRecordedHistory])
            .judge(vcs),
    )
}

/// The setting that governs one repo of a `sync` or `land` where a
/// fast-forward does not do: the target's own, else `--history` for one run.
/// `--history` stands in only where the target records nothing; a value
/// differing from a recorded one is refused.
pub(crate) fn governing(
    recorded: Option<History>,
    one_run: Option<History>,
    member: bool,
    scoped: impl Fn(crate::diagnosis::State) -> crate::diagnosis::Judging,
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
) -> Result<History, Box<crate::diagnosis::Judged>> {
    use crate::diagnosis::{Form, State};
    if let Some(judged) = contradicted(recorded, one_run, member, &scoped, vcs, views) {
        return Err(Box::new(judged));
    }
    let set = if member {
        Form::C23SetHistoryRepo
    } else {
        Form::C23SetHistory
    };
    match (recorded, one_run) {
        (Some(recorded), _) => Ok(recorded),
        (None, Some(one_run)) => Ok(one_run),
        (None, None) => {
            let judging =
                scoped(State::HistoryUnset).subject("the target records no history for it");
            let judging = match feature_chain_root(views, &judging) {
                Some(root) => match (root.history, root.unset_links.is_empty()) {
                    (Some(history), false) => {
                        let repo = judging
                            .bound("<m>")
                            .map(|m| format!(" --repo {m}"))
                            .unwrap_or_default();
                        let lines = root
                            .unset_links
                            .iter()
                            .map(|(_, workspace)| {
                                crate::diagnosis::in_workspace(
                                    &format!("rwv branch set-history {history}{repo}"),
                                    workspace,
                                )
                            })
                            .collect();
                        judging
                            .bind("<h>", history)
                            .with_chain_lines(lines)
                            .only_forms(&[
                                Form::C23OneRun,
                                if member {
                                    Form::C23ChainSetHistoryRepo
                                } else {
                                    Form::C23ChainSetHistory
                                },
                            ])
                    }
                    (Some(history), true) => {
                        judging.bind("<h>", history).only_forms(&[Form::C23OneRun])
                    }
                    (None, _) => judging
                        .on_chain_root(&root.branch, root.workspace)
                        .only_forms(&[
                            Form::C23OneRun,
                            if member {
                                Form::C23RootSetHistoryRepo
                            } else {
                                Form::C23RootSetHistory
                            },
                        ]),
                },
                None => judging.on_target(vcs, views).only_forms(&[
                    Form::C23SetHistory,
                    set,
                    Form::C23Rerun,
                ]),
            };
            Err(Box::new(judging.judge(vcs)))
        }
    }
}

struct ChainRoot {
    branch: String,
    history: Option<History>,
    workspace: Option<std::path::PathBuf>,
    unset_links: Vec<(String, std::path::PathBuf)>,
}

/// Where the judged target is a feature, the branch its chain of landing
/// records ends on and what that records for the judged repo.
fn feature_chain_root(
    views: &crate::views::Views,
    judging: &crate::diagnosis::Judging,
) -> Option<ChainRoot> {
    let records_dir = std::path::Path::new(judging.bound("<records>")?);
    let target = judging.bound("<T>")?;
    chain_root(
        crate::vcs::project_vcs().as_ref(),
        views,
        records_dir,
        target,
        judging.bound("<m>"),
    )
}

fn history_on(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    dir: &std::path::Path,
    branch: &str,
    member: Option<&str>,
) -> Option<History> {
    let tip = views
        .store(vcs, dir)
        .ok()?
        .named_branches()
        .into_iter()
        .find(|b| b.local && b.name == branch)?
        .tip;
    let manifest = crate::vcs::text_at(vcs, dir, &tip, Manifest::FILE_NAME)
        .and_then(|text| Manifest::from_toml_str(&text).ok())?;
    match member {
        Some(member) => manifest
            .iter_entries()
            .find(|(path, _)| path.as_str() == member)
            .and_then(|(_, entry)| entry.history)
            .or(manifest.history),
        None => manifest.history,
    }
}

fn chain_root(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    records_dir: &std::path::Path,
    target: &str,
    member: Option<&str>,
) -> Option<ChainRoot> {
    use crate::records::{Lookup, Record, Store};
    let view = Store::open(vcs, views, records_dir).ok()?.view().ok()?;
    let mut at = crate::records::BranchName::parse(vcs, target).ok()?;
    if !matches!(view.lookup(&at), Lookup::Value(Record::Feature { .. })) {
        return None;
    }
    let mut links = vec![at.clone()];
    while let Lookup::Value(Record::Feature { target, .. }) = view.lookup(&at) {
        at = target;
        if matches!(view.lookup(&at), Lookup::Value(Record::Feature { .. })) {
            links.push(at.clone());
        }
    }
    let history = history_on(vcs, views, records_dir, at.as_str(), member);
    let unset_links = match history {
        Some(_) => links
            .iter()
            .rev()
            .filter(|link| history_on(vcs, views, records_dir, link.as_str(), member).is_none())
            .filter_map(|link| {
                Some((
                    link.as_str().to_owned(),
                    crate::diagnosis::workspace_holding(vcs, views, records_dir, link.as_str())?,
                ))
            })
            .collect(),
        None => Vec::new(),
    };
    Some(ChainRoot {
        branch: at.as_str().to_owned(),
        history,
        workspace: crate::diagnosis::workspace_holding(vcs, views, records_dir, at.as_str()),
        unset_links,
    })
}

/// The advisory line for a new feature that lands into the feature `target`,
/// where `target` records no top-level history: such a landing that needs
/// more than a fast-forward refuses.
pub(crate) fn unset_history_advisory(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    project_dir: &std::path::Path,
    target: &crate::records::BranchName,
) -> Option<String> {
    let root = chain_root(vcs, views, project_dir, target.as_str(), None)?;
    let tip = views
        .store(vcs, project_dir)
        .ok()?
        .named_branches()
        .into_iter()
        .find(|b| b.name == target.as_str())?
        .tip;
    let text = crate::vcs::text_at(vcs, project_dir, &tip, Manifest::FILE_NAME)?;
    if Manifest::from_toml_str(&text).ok()?.history.is_some() {
        return None;
    }
    let fix = match root.history {
        Some(history) => format!(
            "{} records {history}: record it on each link of the chain that records nothing, \
             root side first, with `rwv branch set-history {history}`",
            root.branch
        ),
        None => format!(
            "{} records none: record it there with `rwv branch set-history <h>`",
            root.branch
        ),
    };
    Some(format!(
        "target-recorded: {target} records no history, so a landing or sync that needs more \
         than a fast-forward refuses; give `--history <h>` for one run, or {fix}"
    ))
}

/// The first merge commit among the commits `tip` holds that `onto` lacks:
/// the commits a rebase onto `onto` would replay.
pub(crate) fn merge_in_range(
    vcs: &dyn crate::vcs::Vcs,
    views: &crate::views::Views,
    dir: &std::path::Path,
    tip: &crate::vcs::CommitId,
    onto: &crate::vcs::CommitId,
) -> Result<Option<crate::vcs::CommitId>, crate::vcs::VcsError> {
    let range = crate::vcs::Range::beyond(tip, onto);
    Ok(views
        .store_handle(vcs, dir)?
        .history()
        .commits(&range)?
        .into_iter()
        .rev()
        .find(|c| c.parents.len() > 1)
        .map(|c| c.id))
}

/// How a repo whose work a fast-forward does not integrate is integrated
/// under `history`: a linear-family setting rebases, unless the commits a
/// rebase would replay hold a merge, which a rebase would flatten; those are
/// integrated by a merge commit, the merge returned so the run reports it.
pub(crate) fn integration(
    history: History,
    merge_in_range: Option<crate::vcs::CommitId>,
) -> (Integration, Option<crate::vcs::CommitId>) {
    match (history, merge_in_range) {
        (History::Merge, _) => (Integration::Merge, None),
        (History::Linear | History::FfOnly, Some(merge)) => (Integration::Merge, Some(merge)),
        (History::Linear | History::FfOnly, None) => (Integration::Rebase, None),
    }
}

/// The `merged` report line for a repo whose range holding `merge` is
/// integrated by a merge commit under a rebasing setting.
pub(crate) fn merged_line(repo: &dyn std::fmt::Display, merge: &crate::vcs::CommitId) -> String {
    format!(
        "{repo}: merged: the commits a rebase would replay hold the merge {}, which a rebase \
         would flatten, so they are integrated by a merge commit",
        merge.short()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::git_vcs;

    fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn tip(dir: &std::path::Path) -> crate::vcs::CommitId {
        crate::vcs::CommitId::parse(&git(dir, &["rev-parse", "HEAD"])).unwrap()
    }

    #[test]
    fn a_range_with_no_merge_base_holds_its_merge_though_every_commit_is_pushed() {
        let tmp = crate::tempdir().unwrap();
        let repo = tmp.path();
        git(repo, &["init", "-b", "main"]);
        for (key, value) in [("user.email", "t@t"), ("user.name", "T")] {
            git(repo, &["config", key, value]);
        }
        git(repo, &["commit", "--allow-empty", "-m", "main"]);
        let onto = tip(repo);
        git(repo, &["checkout", "--orphan", "unrelated"]);
        git(repo, &["commit", "--allow-empty", "-m", "u1"]);
        git(repo, &["checkout", "-b", "side"]);
        git(repo, &["commit", "--allow-empty", "-m", "side"]);
        git(repo, &["checkout", "unrelated"]);
        git(repo, &["merge", "--no-ff", "side", "-m", "merge"]);
        let merge = tip(repo);
        git(
            repo,
            &[
                "update-ref",
                "refs/remotes/origin/unrelated",
                merge.as_str(),
            ],
        );

        let found = merge_in_range(
            git_vcs().as_ref(),
            &crate::views::Views::new(),
            repo,
            &merge,
            &onto,
        )
        .unwrap();

        assert_eq!(found, Some(merge));
    }
}
