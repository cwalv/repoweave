//! `rwv member move`: members change projects, in one change of both.

use std::cell::RefCell;
use std::path::Path;

use crate::activate::ActivateOptions;
use crate::add_remove::find_project;
use crate::manifest::{LockEntry, LockFile, Manifest, ProjectName, RepoEntry, RepoPath};
use crate::manifest_commit::{committed_lock, committed_text};
use crate::op_state::MoveRecord;
use crate::path_spelling::CanonicalPath;
use crate::refusal::RefusalKind;
use crate::setter::{Edit, Listed};
use crate::vcs::project_vcs;
use crate::workspace::{project_dir, WorkspaceContext};

pub struct MoveArgs {
    pub repos: Vec<String>,
    pub to: String,
    pub no_materialize: bool,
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
    args: MoveArgs,
    output: crate::parallel::OutputMode,
) -> anyhow::Result<()> {
    let diverted = output.is_json().then(crate::stdout::Diverted::begin);
    let moved = moved(ctx, args)?;
    drop(diverted);
    if let Some(envelope) = moved.filter(|_| output.is_json()) {
        outln!("{}", serde_json::to_string_pretty(&envelope)?);
    }
    Ok(())
}

/// Move them, and answer what was moved, `None` where somebody set it back
/// meanwhile.
fn moved(ctx: &WorkspaceContext, args: MoveArgs) -> anyhow::Result<Option<MemberMoveJsonOutput>> {
    let (from, from_dir) = find_project(ctx)?;
    let to = ProjectName::new(args.to)?;
    let already_there = || {
        crate::refuse!(
            RefusalKind::InapplicableFlag,
            "rwv member move: `--to {to}` names the project the members are already in"
        )
    };
    if from == to {
        return already_there();
    }
    let ctx_to = &WorkspaceContext::resolve_for_project(ctx.active_root().as_path(), &to)?;
    let to_dir = project_dir(ctx_to.active_path(), &to);
    if CanonicalPath::of(&from_dir) == CanonicalPath::of(&to_dir) {
        return already_there();
    }
    let mut repos: Vec<RepoPath> = Vec::new();
    for named in &args.repos {
        let repo = RepoPath::new(named)?;
        if !repos.contains(&repo) {
            repos.push(repo);
        }
    }
    let between = &Between {
        from: from.clone(),
        to: to.clone(),
    };
    let pins = RefCell::default();
    let typed: Vec<&str> = repos.iter().map(RepoPath::as_str).collect();
    let typed = [&typed[..], &["--to", to.as_str()]].concat();
    let opts = ActivateOptions {
        no_materialize: args.no_materialize,
        ..Default::default()
    };
    let each = [ctx_to, ctx];
    let typed = ("member move", &typed[..]);
    let stands = crate::setter::set_each_with_tools(&each, typed, opts, &|listed| {
        let [destination, source] = listed else {
            unreachable!("two projects are asked of");
        };
        let entries = repos.iter().map(|repo| {
            let entry = between.entry(repo, source, destination)?;
            Ok((repo.clone(), entry))
        });
        let entries: Vec<(RepoPath, RepoEntry)> = entries.collect::<anyhow::Result<_>>()?;
        let locks = [source.lock()?, destination.lock()?];
        let pin = |repo: &RepoPath| {
            let mut locks = locks.iter().flatten();
            locks.find_map(|lock| lock.get_entry(repo).cloned())
        };
        let carried: Vec<(RepoPath, Option<LockEntry>)> =
            repos.iter().map(|repo| (repo.clone(), pin(repo))).collect();
        pins.replace(carried.clone());
        let enters = Edit {
            makes: Box::new(move |manifest| {
                for (repo, entry) in &entries {
                    if manifest.get_entry(repo).is_none() {
                        manifest.insert_repo(repo.clone(), entry.clone());
                    }
                }
            }),
            locks: Some(Box::new(move |lock| {
                for (repo, pin) in &carried {
                    if let Some(pin) = pin {
                        lock.repositories.insert(repo.clone(), pin.clone());
                    }
                }
            })),
            message: message("from", &repos, &from, "added"),
            ..Edit::default()
        };
        let named: Vec<String> = repos.iter().map(|repo| format!("'{repo}'")).collect();
        let leaves = Edit {
            makes: Box::new(|manifest| {
                for repo in &repos {
                    manifest.remove_repo(repo);
                }
            }),
            locks: Some(Box::new(|lock| {
                lock.repositories.retain(|repo, _| !repos.contains(repo));
            })),
            message: message("to", &repos, &to, "removed"),
            says: format!(
                "Moved {} from project `{from}` to project `{to}`",
                named.join(", ")
            ),
            ..Edit::default()
        };
        Ok(vec![enters, leaves])
    })?;
    let moved = pins.into_inner().into_iter();
    let moved = moved.map(
        |(repo, pin): (RepoPath, Option<LockEntry>)| MovedMemberOutput {
            path: repo.to_string(),
            pin: pin.map(|pin| pin.version.as_str().to_owned()),
        },
    );
    Ok(stands.then(|| MemberMoveJsonOutput {
        schema_url: MEMBER_MOVE_SCHEMA_URL.to_owned(),
        from: from.to_string(),
        to: to.to_string(),
        moved: moved.collect(),
    }))
}

struct Between {
    from: ProjectName,
    to: ProjectName,
}

impl Between {
    /// The entry of `repo` that goes over. Where the files have it moved already
    /// and no commit has, it's the rest of a move that was cut short as a tool ran.
    fn entry(
        &self,
        repo: &RepoPath,
        source: &Listed<'_, '_>,
        destination: &Listed<'_, '_>,
    ) -> anyhow::Result<RepoEntry> {
        let Self { from, to } = self;
        let of = |listed: &Listed<'_, '_>| {
            let committed = listed.declared.committed.as_ref();
            [Some(&listed.declared.file), committed].map(|it| it?.get_entry(repo).cloned())
        };
        let entry = match (of(source), of(destination)) {
            ([None, Some(committed)], [Some(_), None]) => return Ok(committed),
            ([None, None], _) => crate::refuse!(
                RefusalKind::RepoNotInManifest,
                "rwv member move: '{repo}' is not listed by project `{from}`"
            ),
            (_, [Some(_), _] | [_, Some(_)]) => crate::refuse!(
                RefusalKind::RepoAlreadyInProject,
                "rwv member move: project `{to}` already lists '{repo}'; \
                 `rwv member remove {repo} --project {from}` drops it from `{from}` alone"
            ),
            ([Some(file), Some(committed)], _) if is_same(&file, &committed) => Some(committed),
            _ => None,
        };
        let marked = source.staged();
        let marked = marked.map(|marked| marked.get_entry(repo).cloned());
        match (entry, marked) {
            (Some(entry), None) => Ok(entry),
            (Some(entry), Some(Some(marked))) if is_same(&entry, &marked) => Ok(entry),
            _ => Err(crate::untokened!(
                Owed,
                "rwv member move: the entry of '{repo}' in {}/{} has a change that is not \
                 committed, and only what is committed goes over: commit it or undo it, and run \
                 this again. Nothing was changed",
                crate::workspace::project_rel_path(from),
                Manifest::FILE_NAME
            )),
        }
    }
}

fn is_same(one: &RepoEntry, other: &RepoEntry) -> bool {
    let text = |entry| toml::Table::try_from(entry).ok();
    text(one) == text(other)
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
