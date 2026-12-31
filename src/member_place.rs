//! `rwv member place`: key a member's entry at the path its url places it at,
//! and move its clone there, carrying its pin and every other field of the entry.

use crate::activate::ActivateOptions;
use crate::diagnosis::Report;
use crate::manifest::{Manifest, RepoEntry, RepoPath, RepoUrl};
use crate::member_files::Coming;
use crate::refusal::RefusalKind;
use crate::registry::{recorded_remotes, resolve_to_clone_info, RecordedRemote};
use crate::setter::{Carries, Declared, Edit};
use crate::url_remote::Found;
use crate::vcs::{vcs_for, AbsentRemote, AtPlace, Look, Vcs};
use crate::views::Views;
use crate::whose::change::CheckoutAt;
use crate::workspace::WorkspaceContext;
use anyhow::Context;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) const VERB: &str = "member place";

/// Execute `rwv member place <repo>`.
///
/// The clone, the entry and its pin come to the path that the entry's url places it
/// at, all of them or none, and one commit has the entry and the pin. Where a clone
/// of the entry's remote stands there already, that one stays. A clone without a
/// remote of that url is given one first, once nothing refuses the rest.
pub fn run_place(repo: &str, ctx: &WorkspaceContext, opts: ActivateOptions) -> anyhow::Result<()> {
    if ctx.primary_identity().is_none() {
        crate::refuse!(
            RefusalKind::WrongCheckoutKind,
            "rwv {VERB} moves the canonical clone, which every workweave's checkout of it \
             links to: run it in the primary weave ({})",
            ctx.primary_path().display()
        );
    }
    let from = &RepoPath::new(repo)?;
    let (_, dir) = crate::add_remove::find_project(ctx)?;
    let manifest = dir.join(Manifest::FILE_NAME);
    let file = Manifest::from_path(&manifest)
        .with_context(|| format!("failed to load manifest at {}", manifest.display()))?;
    let typed = (VERB, &[from.as_str()][..]);
    let last = RefCell::new(None);
    let judged = Cell::new(None);
    if file.contains_repo(from) {
        let declared = Declared {
            committed: None,
            file,
        };
        let placing = Placing::judged(ctx, &declared, from)?;
        if placing.lacks.is_some() {
            placing.refuse_what_stays(from)?;
        }
        let added = placing.adds_its_remote(ctx, typed)?;
        if *from == placing.to {
            if !added {
                eprintln!("rwv {VERB}: {from} is already at its placement; nothing to change");
            }
            return Ok(());
        }
        judged.set(Some((declared.file, placing)));
    }
    let placed = crate::setter::set_with_tools(ctx, typed, opts, &|declared| {
        let placing = match judged.take() {
            Some((of, placing)) if of.declares_same(&declared.file) => placing,
            _ => Placing::judged(ctx, declared, from)?,
        };
        let (to, moves) = (placing.to.clone(), placing.moves.clone());
        last.replace(Some(placing));
        let lock_to = to.clone();
        let place = ctx.primary_path().join(to.as_path());
        let coming = moves.clone();
        let coming = coming.map(|stands| Coming::new(ctx.primary_path(), &to, stands));
        Ok(Edit {
            message: format!("{VERB} {from}\n\n  - {from}: moved to {to}"),
            says: format!("rwv {VERB}: {from} -> {to}"),
            makes: Box::new(move |manifest| {
                manifest.rename_repo(from, to.clone());
            }),
            locks: Some(Box::new(move |lock| {
                if let Some(held) = lock.repositories.remove(from) {
                    lock.insert_entry(lock_to.clone(), held);
                }
            })),
            carries: moves.map(|stands| -> Carries<'_> {
                Box::new(move |draft, _| {
                    draft.moves_clone(CheckoutAt(stands.clone()), CheckoutAt(place.clone()));
                    Ok(())
                })
            }),
            coming,
        })
    });
    if let (Err(_), Some(placing)) = (&placed, last.into_inner()) {
        placing.refuse_what_stays(from)?;
    }
    placed.map(drop)
}

/// Where the member goes, once nothing that rwv lists or that stands there is in
/// the way.
struct Placing {
    entry: RepoEntry,
    to: RepoPath,
    /// Where the clone stands that is to move, `None` where none is.
    moves: Option<PathBuf>,
    /// The clone with what it has no remote for yet.
    lacks: Option<(PathBuf, AbsentRemote)>,
}

impl Placing {
    fn judged(
        ctx: &WorkspaceContext,
        declared: &Declared,
        from: &RepoPath,
    ) -> anyhow::Result<Self> {
        let views = &Views::new();
        let root = ctx.primary_path();
        // The file alone has it moved where a run was cut short as a tool ran.
        let committed = declared.committed.as_ref();
        let committed = committed.and_then(|committed| committed.get_entry(from));
        let Some(entry) = declared.file.get_entry(from).or(committed).cloned() else {
            crate::refuse!(
                RefusalKind::RepoNotInManifest,
                "path '{from}' not found in manifest"
            );
        };
        let Some(to) = crate::registry::placement(&entry.url) else {
            crate::refuse!(
                RefusalKind::UnresolvableRepoSource,
                "rwv {VERB}: the url of '{from}' in rwv.toml places it nowhere; set a url that \
                 does with `rwv member set-url`"
            );
        };
        let vcs = vcs_for(entry.vcs_type);
        let vcs = vcs.as_ref();
        let (from_dir, to_dir) = (root.join(from.as_path()), root.join(to.as_path()));
        if *from == to {
            let lacks = match to_dir.exists() {
                true => {
                    views.handle(vcs, &to_dir)?;
                    lacks(vcs, views, from, &to_dir, &entry.url)?
                }
                false => None,
            };
            return Ok(Self {
                entry,
                to,
                moves: None,
                lacks,
            });
        }
        let (project, _) = crate::add_remove::find_project(ctx)?;
        if declared.file.contains_repo(from) && declared.file.contains_repo(&to) {
            crate::refuse!(
                RefusalKind::OccupiedPlacement,
                "rwv {VERB}: '{to}' is already a member of {project}; remove one of the two entries"
            );
        }
        let sharers = crate::add_remove::find_other_projects_referencing(root, &project, from);
        if let Some(other) = sharers.first() {
            crate::refuse!(
                RefusalKind::SharedCloneReferenced,
                "rwv {VERB}: '{from}' is also a member of project '{other}', whose entry would keep \
                 naming a path nothing holds; move it there first or remove it from that project"
            );
        }
        let stands = match (from_dir.exists(), to_dir.exists()) {
            (true, true) => crate::refuse!(
                RefusalKind::OccupiedPlacement,
                "rwv {VERB}: both '{from}' and '{to}' exist on disk; move one aside so a single \
                 clone stands for the member"
            ),
            (false, false) => crate::refuse!(
                RefusalKind::MissingCanonicalClone,
                "rwv {VERB}: no clone stands at '{from}' or '{to}'; run `rwv update` to \
                 re-materialize it, then re-run `rwv {VERB} {from}`"
            ),
            (true, false) => {
                if views.handle(vcs, &from_dir).is_err() {
                    crate::refuse!(
                        RefusalKind::NonCloneAtPlacement,
                        "rwv {VERB}: '{from}' holds no clone to move"
                    );
                }
                let held = crate::check::workweaves_holding(views, ctx, &from_dir, entry.vcs_type);
                if !held.is_empty() {
                    let held = held.iter().map(|workweave| format!("`{workweave}`"));
                    crate::refuse!(
                        RefusalKind::CloneTopology,
                        "rwv {VERB}: moving '{from}' would strand the linked checkouts of {}; land \
                         and retire each (`rwv land --retire` from it), then re-run `rwv {VERB} \
                         {from}`",
                        held.collect::<Vec<_>>().join(", ")
                    );
                }
                &from_dir
            }
            (false, true) => {
                if views.handle(vcs, &to_dir).is_err() {
                    crate::refuse!(
                        RefusalKind::NonCloneAtPlacement,
                        "rwv {VERB}: '{to}' holds a directory or file that is not a clone; move it \
                         aside and re-run `rwv {VERB} {from}`"
                    );
                }
                refuse_foreign(vcs, views, &to_dir, &to, &entry.url)?;
                &to_dir
            }
        };
        let lacks = lacks(vcs, views, from, stands, &entry.url)?;
        let moves = (*stands == from_dir).then_some(from_dir);
        Ok(Self {
            entry,
            to,
            moves,
            lacks,
        })
    }

    /// Give the clone the remote it lacks, and say so. Whether it lacked one is
    /// given back.
    fn adds_its_remote(
        &self,
        ctx: &WorkspaceContext,
        typed: (&str, &[&str]),
    ) -> anyhow::Result<bool> {
        let Some((dir, absent)) = &self.lacks else {
            return Ok(false);
        };
        let vcs = vcs_for(self.entry.vcs_type);
        let store = crate::whose::removal::store_at(vcs.as_ref(), dir)?;
        let store = store.ok_or_else(|| {
            crate::untokened!(EnvironmentPassthrough, "{} is no clone", dir.display())
        })?;
        crate::setter::first(ctx, typed, &|draft| absent.is_added(draft, &store))?;
        eprintln!(
            "rwv {VERB}: {}: remote {} added at the url rwv.toml has",
            self.to,
            absent.remote()
        );
        Ok(true)
    }

    /// Refuse, with the way on, where something about the clone keeps it from being
    /// moved.
    fn refuse_what_stays(&self, from: &RepoPath) -> anyhow::Result<()> {
        let Some(stands) = &self.moves else {
            return Ok(());
        };
        let vcs = vcs_for(self.entry.vcs_type);
        let untouched = vcs.untouched();
        let AtPlace::Stays(why) = untouched.clone_at(stands, Look::Moves, &BTreeSet::new())? else {
            return Ok(());
        };
        let to = &self.to;
        crate::refuse!(
            RefusalKind::CloneTopology,
            "rwv {VERB}: '{from}' can't be moved whole: {why}. Nothing was changed. Put that right \
             and run this again, or move the clone to '{to}' yourself: `rwv {VERB} {from}` then \
             changes the entry alone"
        )
    }
}

/// The clone at `dir` with the remote of `url` that it lacks. A name that another
/// url holds is refused.
fn lacks(
    vcs: &dyn Vcs,
    views: &Views,
    member: &RepoPath,
    dir: &Path,
    url: &RepoUrl,
) -> anyhow::Result<Option<(PathBuf, AbsentRemote)>> {
    let url = resolve_to_clone_info(url)?.url;
    match crate::url_remote::find(vcs, views, member, VERB, dir, &url)? {
        Found::Present(_) => Ok(None),
        Found::Missing(absent) => Ok(Some((dir.to_path_buf(), absent))),
        Found::Taken(judged) => {
            let mut refusals = Report::default();
            refusals.add(judged);
            refusals.into_result()?;
            Ok(None)
        }
    }
}

fn refuse_foreign(
    vcs: &dyn Vcs,
    views: &Views,
    dir: &Path,
    at: &RepoPath,
    url: &RepoUrl,
) -> anyhow::Result<()> {
    let declared = resolve_to_clone_info(url)?.url;
    let recorded = recorded_remotes(vcs, views, dir)?;
    if recorded.iter().any(
        |(_, remote)| matches!(remote, RecordedRemote::Url(r) if r.names_same_remote(&declared)),
    ) {
        return Ok(());
    }
    crate::refuse!(
        RefusalKind::ForeignCloneAtPlacement,
        "rwv {VERB}: '{at}' holds a clone that records no remote at the url that rwv.toml has for \
         the member; move it aside, or give the member that clone's url with `rwv member set-url`"
    )
}
