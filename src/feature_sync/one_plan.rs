//! `rwv sync` as one plan over every repo, whoever works out what its commits become.

mod comes;
mod dropped;
mod pinned;
pub(crate) mod project;
pub(super) mod screen;
#[cfg(test)]
mod tests;

use super::{asked, plan, Act, Args, Member};
use crate::alignment::{Accounting, Aligner};
use crate::git::checkouts;
use crate::git::{fetch_into, filters, restore_point_names};
use crate::left_clone::LeftClone;
use crate::manifest::{History, Manifest, RepoKey, RepoPath, Role, SubmoduleRecursion};
use crate::open_entries::{
    left_by, stop_showing_over_open, tell_all_ended, tell_hooks, writer, Stays,
};
use crate::parallel::OutputMode;
use crate::path_spelling::CanonicalPath;
use crate::plan::afterwards::By;
use crate::plan::snapshot::{checkout_named, Snapshot};
use crate::plan::{Commit, Draft, Lack, Otherwise, Planned, ToBring, WhyNot};
use crate::share::{is_empty_or_absent, unfilled_submodules};
use crate::tree_path::TreePath;
use crate::uncommitted::JudgedCheckout;
use crate::unmerged::held_at;
use crate::update::{bring_lacking, lacking};
use crate::vcs::{
    project_vcs, spelled_in, vcs_for, Action, BackupName, BackupSource, CommitId, CommitInfo, Edit,
    EditKind, Files, Held, OnDisk, Range, RestorePointMark, Stands, Vcs, WriteBit,
};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, RefAt, RootAt, Thing};
use crate::whose::facts::{Folder, Leads};
use crate::whose::moves;
use crate::works_out::{
    Answer, Asked as AskedOf, Came, Decide, OpenEntries, Repo, Signs, WorksOut, WouldStop,
};
use crate::workspace::{project_dir, project_rel_path, rwv_line_for, WorkspaceContext};
use crate::workweave::scan_uninitialized_submodules;
use crate::writer::effects::Watch;
use crate::writer::entry::Needs;
use crate::writer::{NotWritten, Typed, Writer};
use project::refused;
use screen::{Own, Told};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// How a sync ended that nothing refused.
pub enum Ended {
    Whole,
    /// Each repo whose commits can't go on without a person, the project last. No branch
    /// was moved in any repo.
    Stops(Vec<(RepoKey, WouldStop)>),
}

/// Why a branch doesn't go along.
enum Not {
    Left(String),
    Stops(WouldStop),
}

enum Looked {
    Seen(Box<Seen>),
    Stops(Vec<(RepoKey, WouldStop)>),
}

enum Became {
    /// It takes in nothing, for it has this already, or has nothing to take in.
    Stays(Option<CommitId>),
    Goes(Box<Goes>),
    /// It goes where its role has it.
    Pinned(Box<pinned::Pinned>),
    /// It has no checkout, and this makes it one.
    Comes(comes::Comes),
    /// The project no longer lists it.
    Dropped(dropped::Dropped),
    /// Its entry in `rwv.toml` is open, so it stays as it is, with its pin.
    Waits(Option<CommitId>),
    /// `pins` is where the lock pins it, for the target's may be further on.
    Left {
        why: String,
        pins: Option<CommitId>,
        own: Own,
    },
}

struct Goes {
    at: CheckoutAt,
    branch: BranchAt,
    was: CommitId,
    onto: CommitId,
    to: CommitId,
    otherwise: Otherwise,
    /// The branch's own commits as they come to stand.
    own: Own,
    /// Each commit that is written anew or let go, with what it became.
    became: Vec<(CommitId, Option<CommitId>)>,
    /// It has nothing of its own, and goes where a rewritten target is.
    follows: bool,
    holds: Vec<(String, CommitId)>,
    kept: Option<RefAt>,
    /// Where a commit is kept that an answer left nothing of.
    kept_for_answer: Option<RefAt>,
    lands_on: String,
    /// The branch it lands on has something new for it.
    is_newer: bool,
    /// How many of the branch's own commits that has already.
    had: usize,
    /// What it becomes once nothing in it is in conflict any more.
    becomes: Option<Role>,
}

/// What became of the members that no plan moves.
#[derive(Default)]
struct Rest {
    lines: BTreeMap<RepoPath, String>,
    /// What goes on with those that aren't as the lock has them.
    goes_on: Option<&'static str>,
}

struct Seen {
    project: project::Project,
    /// The members as they were listed, and those that are to be as the lock has
    /// them once it is written: new ones, and those this moves by no plan.
    listed: Manifest,
    to_be: Manifest,
    to_align: Vec<RepoPath>,
    /// Of those, what the primary has to be brought first.
    lacking: BTreeMap<RepoPath, &'static str>,
    /// The commits that submodules lack to come along, once no member lacks anything.
    of_submodules: Vec<ToBring>,
    unbrought: BTreeMap<RepoPath, String>,
    root: PathBuf,
    /// Those the project no longer lists whose clone in the primary stays.
    unlisted: Vec<RepoPath>,
    members: Vec<(RepoPath, Became)>,
    /// What is said of `rwv.toml`.
    asks: Vec<String>,
    /// What is open in it then.
    entries: OpenEntries,
    /// What the plan does without.
    stays: Vec<Stays>,
    /// What isn't as it was to be though the plan was written.
    undone: Vec<Stays>,
}

/// What was asked for in this run already, which is once.
#[derive(Default)]
struct Asked {
    members: BTreeSet<RepoPath>,
    /// Each member that nothing could be brought or made for, with why.
    unbrought: BTreeMap<RepoPath, String>,
    /// Each submodule with the commit it lacked.
    submodules: BTreeSet<(CheckoutAt, CommitId)>,
}

/// Where a test may end the process. The effects are counted over all the runs of the
/// writer that one command makes.
#[derive(Default)]
pub(super) struct Points(std::cell::Cell<usize>);

impl Watch for Points {
    fn before(&self, _: usize, what: &str, _: &[u32]) {
        self.0.set(self.0.get() + 1);
        crate::test_pause::before_effect(self.0.get(), what);
    }

    fn after(&self, _: usize) {}
}

/// What `rwv sync` alone asks for.
fn plain() -> Args {
    Args {
        from: None,
        target: None,
        reset_to_target: Vec::new(),
        stated: crate::one_run_take::Stated::default(),
        history: None,
        jobs: 1,
    }
}

/// Sync the project's feature as `by` works out its commits, or print what that would do.
pub fn run(ctx: &WorkspaceContext, dry_run: bool, by: &dyn WorksOut) -> anyhow::Result<Ended> {
    let args = &plain();
    let vcs = project_vcs();
    let points = Points::default();
    let writer = writer(ctx.weave_root(), &*vcs, &points);
    let dir = project_dir(ctx.active_path(), ctx.require_bound_project()?);
    let Some(kept_in) = crate::whose::removal::store_at(&*vcs, &dir)? else {
        return Err(NotWritten::Refused(format!("{} is no repository", dir.display())).into());
    };
    let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
    let stores = manifest.iter_entries().filter_map(|(member, entry)| {
        let dir = ctx.active_path().join(member.as_path());
        let store = crate::whose::removal::store_at(&*vcs_for(entry.vcs_type), &dir);
        store.ok().flatten().map(|store| store.0)
    });
    let stores = stores.chain([kept_in.0.clone()]).collect();
    let needs = Needs {
        weave: true,
        stores,
    };
    if dry_run {
        let what = ["a sync", "sync"];
        stop_showing_over_open(&writer, &needs, ctx.active_path(), what)?;
    }
    let looked = RefCell::new(None);
    let asked = RefCell::new(Asked::default());
    let planner = |now: &Snapshot<'_>, mut draft: Draft<Commit>| {
        let seen = look(ctx, args, now, by, dry_run, &asked.borrow());
        let mut lacks = Vec::new();
        if let Ok(Looked::Seen(seen)) = &seen {
            lacks = seen.lacks();
            put_in(&seen.members, &seen.project, &mut draft);
        }
        looked.replace(Some(seen));
        Ok(match dry_run || lacks.is_empty() {
            true => Planned::Plan(draft),
            false => Planned::Lacks(lacks),
        })
    };
    let (before, stays, this) = match dry_run {
        true => {
            let planned = crate::plan::planned(&writer.snapshot(), &planner);
            let planned = planned.map_err(NotWritten::Unread);
            let stays = match &planned {
                Ok(Planned::Plan(plan)) => plan.left().to_vec(),
                _ => Vec::new(),
            };
            let this = planned.map(|planned| planned.map(|_| None));
            (Vec::new(), stays, this)
        }
        false => {
            // A run that was killed may have left git's locks and no entry.
            let mut before = writer.end_open_in(&needs)?;
            let typed = Typed {
                verb: "sync".to_owned(),
                args: Vec::new(),
                workspace: ctx.active_path().to_path_buf(),
                kept_in: Some(kept_in),
                takes_back: None,
                goes_on_from: None,
            };
            loop {
                let went = writer.write_planned(&planner, &typed);
                before.extend(went.before);
                match (&went.this, looked.borrow().as_ref()) {
                    (Ok(Planned::Lacks(_)), Some(Ok(Looked::Seen(seen)))) => {
                        seen.brings_lacking(ctx, &writer, &mut asked.borrow_mut());
                    }
                    _ => break (before, went.left, went.this),
                }
            }
        }
    };
    tell_all_ended(&writer, &before);
    let seen = looked.take().transpose()?;
    let mut ended = match this? {
        Planned::Plan(ended) => ended,
        Planned::Refused(why) => return Err(NotWritten::Refused(why).into()),
        other => unreachable!("the planner asks nobody: {other:?}"),
    };
    let mut seen = match seen.expect("a planner is asked") {
        Looked::Seen(seen) => seen,
        Looked::Stops(stops) => return Ok(Ended::Stops(stops)),
    };
    seen.stays = stays
        .iter()
        .map(|left| seen.left_by_the_plan(left))
        .collect();
    let mut is_hook_owed = false;
    if let Some(ended) = &mut ended {
        ended
            .told
            .retain(|told| !seen.is_dropped_and_stays(ctx, told));
        seen.undone = left_by(ended);
        seen.undone.extend(Stays::is_for_good(ended));
        is_hook_owed = tell_hooks(ended);
        // Where its file can't go, the next command names it once more.
        let _ = writer.told(ended);
    }
    let told = Told { is_done: !dry_run };
    if dry_run {
        seen.names_the_unfilled(told);
        outln!("This is what rwv sync would do. Nothing is written.\n");
        let (lines, _) = seen.lines(told, seen.rest_to_come(told));
        lines.iter().for_each(|line| outln!("{line}"));
        return match seen.leaves_something() {
            true => Err(crate::exit_status::CompletedWithRemainder.into()),
            false => Ok(Ended::Whole),
        };
    }
    crate::test_pause::point("aligning-source");
    let rest = seen.brings_the_rest(ctx, told)?;
    seen.names_the_unfilled(told);
    let (lines, look) = seen.lines(told, rest.lines);
    lines.iter().for_each(|line| outln!("{line}"));
    outln!("\n{}", seen.last_lines(ctx.active_path(), by, look));
    if let Some(verb) = rest.goes_on {
        let line = crate::workspace::rwv_line(ctx.active_path(), verb);
        outln!("Not every repo is where rwv.lock has it. To go on with those:\n    {line}");
    }
    if seen.touches_what_tools_read(ctx)? {
        let line = crate::workspace::rwv_line(ctx.active_path(), "materialize");
        outln!("\nFiles that tools make from what changed may be old now. To make them anew:\n    {line}");
    }
    match seen.leaves_something() || rest.goes_on.is_some() || is_hook_owed {
        true => Err(crate::exit_status::CompletedWithRemainder.into()),
        false => Ok(Ended::Whole),
    }
}

fn of(it: &ToBring) -> (CheckoutAt, CommitId) {
    (it.at.clone(), it.commit.clone())
}

fn put_in(members: &[(RepoPath, Became)], project: &project::Project, draft: &mut Draft<Commit>) {
    for (_, became) in members {
        became.put_in(draft);
    }
    project.put_in(draft);
}

/// The commits that submodules lack to come along with `members` and `project`, and that
/// weren't asked for yet. Of a member that doesn't recurse into its submodules, only
/// what is on this disk.
fn submodules_lack(
    now: &Snapshot<'_>,
    (members, project): (&[(RepoPath, Became)], &project::Project),
    to_be: &Manifest,
    root: &RootAt,
    asked_for: &Asked,
) -> Vec<ToBring> {
    let Some(plan) = now.plan_of(&|draft| put_in(members, project, draft)) else {
        return Vec::new();
    };
    let skips = to_be.iter_entries().filter_map(|(path, entry)| {
        let is_skipped = entry.recurse_submodules == SubmoduleRecursion::Skip;
        is_skipped.then(|| CanonicalPath::of(&root.0.join(path.as_path())))
    });
    let skips: Vec<_> = skips.collect();
    let is_fetched = |it: &&ToBring| {
        let at = CanonicalPath::of(&it.at.0);
        it.follows && !skips.iter().any(|member| member.contains(&at))
    };
    let lack = plan.to_bring().iter();
    let lack = lack.chain(plan.to_fetch().iter().filter(is_fetched));
    let is_new = |it: &&ToBring| !asked_for.submodules.contains(&of(it));
    lack.filter(is_new).cloned().collect()
}

fn look(
    ctx: &WorkspaceContext,
    args: &Args,
    now: &Snapshot<'_>,
    by: &dyn WorksOut,
    dry_run: bool,
    asked_for: &Asked,
) -> anyhow::Result<Looked> {
    let views = &Views::new();
    let vcs = project_vcs();
    let project = ctx.require_bound_project()?.clone();
    let dir = project_dir(ctx.active_path(), &project);
    let seen = views.checkout(&*vcs, &dir)?;
    if seen.mid_operation().is_some() {
        let (repo, root) = (project_rel_path(&project), Some(ctx.active_path()));
        crate::commit_guard::refuse_commit_mid_operation(&*vcs, views, repo, &dir, root)?;
    }
    let is_unmerged = !seen.unresolved_paths().is_empty();
    if dry_run && !is_unmerged {
        let at = JudgedCheckout::here(project_rel_path(&project), &dir);
        if let Err(held) = at.left_by_a_move(&*vcs, views)? {
            return Err(held.project_repo().judge(&*vcs).refused());
        }
    } else if !is_unmerged {
        crate::uncommitted::settle_project_drift(views, &project, &dir)?;
    }
    let Some(branch) = crate::branch::checked_out(&*vcs, views, &dir)? else {
        let judging = crate::alignment::detached_project(&*vcs, views, &dir, &project);
        return Err(judging.judge(&*vcs).refused());
    };
    crate::branch::require_recorded(views, ctx)?;
    let (mut sync, as_mode) = asked(views, ctx, project, dir, vcs, branch, args)?;
    sync.in_one_plan = true;
    let planned = plan(&sync, as_mode, &[])?;
    let root = RootAt(ctx.active_path().to_path_buf());
    let mut members = Vec::new();
    let (to_be, entries, project_stops) = project::manifest_to_be(now, by, &sync, &planned, &root)?;
    let mut stops = Vec::new();
    let was = views.head(&*sync.vcs, &sync.dir)?.id().clone();
    let listed = super::manifest_at(&*sync.vcs, &sync.dir, &was);
    let listed = match listed {
        Some(listed) => listed,
        None => Manifest::from_path(&sync.dir.join(Manifest::FILE_NAME))?,
    };
    let becomes = |member: &RepoPath| {
        let role = to_be.get_entry(member).map(|entry| entry.role);
        role.filter(|role| pinned::is_read(*role))
    };
    let pins = held_at(&*sync.vcs, &sync.dir, &was)?.pins;
    let is_asked = |path: &RepoPath| entries.repos.contains(path.as_str());
    for member in &planned.members {
        if is_asked(&member.path) {
            let pin = pins.get(&member.path).cloned();
            members.push((member.path.clone(), Became::Waits(pin)));
            continue;
        }
        let becomes = becomes(&member.path);
        if becomes.is_some() && member.own_as_it_stands(views, by)?.asks.is_none() {
            members.push((member.path.clone(), Became::Stays(None)));
            continue;
        }
        let taking = Taking {
            becomes,
            ..member.taking(views)
        };
        let became = became(now, views, by, &root, &taking);
        let became = became.unwrap_or_else(|why| Err(Not::Left(format!("{why:#}"))));
        let became = match became {
            Ok(became) => became,
            Err(Not::Stops(stop)) => {
                stops.push((RepoKey::Member(member.path.clone()), stop));
                continue;
            }
            Err(Not::Left(why)) => Became::Left {
                why,
                pins: match becomes {
                    Some(_) => None,
                    None => Some(member.pin_as_it_stands(views, by)?),
                },
                own: member.own_as_it_stands(views, by)?,
            },
        };
        members.push((member.path.clone(), became));
    }
    stops.extend(project_stops.map(|stop| (RepoKey::Project, stop)));
    if !stops.is_empty() {
        return Ok(Looked::Stops(stops));
    }
    let of_project = |members: &[(RepoPath, Became)], signs: Option<Signs<'_>>| {
        project::planned(now, by, &sync, &planned, members, &root, signs)
    };
    let only_the_project = |stop| Ok(Looked::Stops(vec![(RepoKey::Project, stop)]));
    let mut project = match of_project(&members, None)? {
        Ok(project) => project,
        Err(stop) => return only_the_project(stop),
    };
    let aligner = Aligner::open(views, &root.0, &sync.project, Accounting::default())?;
    let mut unbrought = asked_for.unbrought.clone();
    let judged = members.len();
    for (path, entry) in to_be.iter_entries() {
        let of_it = members.iter().position(|(member, _)| member == path);
        let is_judged = of_it.is_some_and(|n| !matches!(members[n].1, Became::Stays(None)));
        let (dir, vcs) = (root.0.join(path.as_path()), vcs_for(entry.vcs_type));
        let role = listed.get_entry(path).map(|entry| entry.role);
        let is_missing = sync.is_to_be_made(path);
        let is_taken = sync.takes_to_its_pin(entry.role)
            || sync.plans_all_members() && role.is_some() && of_it.is_none();
        if is_judged || !is_missing && !(is_taken && dir.exists()) {
            continue;
        }
        let member = crate::alignment::Member {
            path,
            entry,
            dir: &dir,
            vcs: &*vcs,
        };
        let became = match is_missing {
            _ if is_asked(path) => Some(Became::Waits(pins.get(path).cloned())),
            false => {
                let had = (role, pins.get(path));
                pinned::planned(now, views, by, &aligner, &member, &project.locked, had)?
            }
            true => {
                let pin = project.locked.get_entry(path).map(|pin| &pin.version);
                let is_here = lacking(views, ctx, (path, entry), pin).is_none();
                let Some(pin) = pin.filter(|_| is_here && !unbrought.contains_key(path)) else {
                    continue;
                };
                let home = ctx.primary_path().join(path.as_path());
                let theirs = held_at(&*sync.vcs, &sync.dir, &planned.source)?.pins;
                let both = [pin, theirs.get(path).unwrap_or(pin)];
                let became = comes::planned(now, views, by, &aligner, &member, &home, both);
                match became.unwrap_or_else(|why| Some(Err(format!("{why:#}")))) {
                    Some(Err(why)) => {
                        unbrought.insert(path.clone(), format!(" {why}"));
                        continue;
                    }
                    became => became.and_then(Result::ok),
                }
            }
        };
        if let Some(became) = became {
            // The signing goes by the place of each that was planned.
            match of_it {
                Some(n) => members[n].1 = became,
                None => members.push((path.clone(), became)),
            }
        }
    }
    // The lock goes by where each of these stands, which was judged with it.
    if members[judged..]
        .iter()
        .any(|(_, became)| became.pin().is_some())
    {
        project = match of_project(&members, None)? {
            Ok(project) => project,
            Err(stop) => return only_the_project(stop),
        };
    }
    let [mut to_align, mut unlisted] = project.moves_members(&sync, [&listed, &to_be], &members);
    to_align.retain(|member| !unbrought.contains_key(member));
    let lacking = to_align.iter().filter_map(|member| {
        let pin = project.locked.get_entry(member).map(|pin| &pin.version);
        let what = lacking(views, ctx, (member, to_be.get_entry(member)?), pin)?;
        Some((member.clone(), what))
    });
    let lacking: BTreeMap<_, _> = lacking.collect();
    let of_submodules = match dry_run || lacking.is_empty() {
        true => submodules_lack(now, (&members, &project), &to_be, &root, asked_for),
        false => Vec::new(),
    };
    let is_thrown_away = !dry_run && !(lacking.is_empty() && of_submodules.is_empty());
    if sync.plans_all_members() && !is_thrown_away {
        for path in std::mem::take(&mut unlisted) {
            let vcs = vcs_for(listed.get_entry(&path).expect("it was listed").vcs_type);
            let became = Became::Dropped(dropped::planned(now, &*vcs, &sync, &path));
            members.push((path, became));
        }
    }
    // A plan that is thrown away for what is lacking asks for no key.
    if !dry_run && !is_thrown_away {
        // Each repo says whether it signs before a key is asked for in the first.
        let label = sync.label();
        let signs_project = by.signs(Repo {
            views,
            vcs: &*sync.vcs,
            dir: &sync.dir,
            label: &label,
            is_project: true,
        })?;
        let but_the_last = project.replaces_its_last();
        let mut signing = Vec::new();
        for (member, (_, became)) in planned.members.iter().zip(&mut members) {
            let has_own = matches!(became, Became::Goes(goes) if !goes.own.commits.is_empty());
            if has_own && by.signs(member.repo(views))? {
                signing.push((member, became));
            }
        }
        if signs_project || !signing.is_empty() {
            for (member, became) in signing {
                let taking = Taking {
                    signs: Some(Signs {
                        but_the_last: false,
                        says: &|n| tell_to_sign("sync", member.path.as_str(), n),
                    }),
                    becomes: becomes(&member.path),
                    ..member.taking(views)
                };
                *became = match self::became(now, views, by, &root, &taking)? {
                    Ok(became) => became,
                    Err(Not::Left(why)) => return refused(format!("{}: {why}", member.path)),
                    Err(Not::Stops(stop)) => {
                        let member = RepoKey::Member(member.path.clone());
                        return Ok(Looked::Stops(vec![(member, stop)]));
                    }
                };
            }
            let says = |n| tell_to_sign("sync", &label, n);
            let signs = signs_project.then_some(Signs {
                but_the_last,
                says: &says,
            });
            project = match of_project(&members, signs)? {
                Ok(project) => project,
                Err(stop) => return only_the_project(stop),
            };
        }
    }
    let edits = &views.checkout(&*sync.vcs, &sync.dir)?.edits;
    let is_edited = |edit: &&Edit| edit.path == Manifest::FILE_NAME;
    let is_edited = edits.iter().filter(is_edited).any(|edit| {
        matches!(
            edit.kind,
            EditKind::Changed | EditKind::Added | EditKind::Removed
        )
    });
    // Of a file that was answered, an edit is what goes beyond the answer.
    let is_edited = match project.became().1 {
        Became::Goes(goes) if goes.own.answered().contains(&Manifest::FILE_NAME) => {
            let beyond = &goes.otherwise.comes_to;
            beyond.contains_key(&TreePath::of_text(Manifest::FILE_NAME))
        }
        _ => is_edited,
    };
    let mut asks = entries.said.clone();
    if asks.is_empty() && is_edited {
        let commit = Action::CommitPaths(&[Manifest::FILE_NAME]);
        asks.push(format!(
            "{} has an edit that isn't committed: this sync went by the commit. To count \
             it:\n        {}\n        {}",
            Manifest::FILE_NAME,
            spelled_in(&*sync.vcs, commit, &sync.dir),
            rwv_line_for(&sync.dir, "sync"),
        ));
    }
    Ok(Looked::Seen(Box::new(Seen {
        project,
        members,
        listed,
        to_be,
        root: root.0,
        to_align,
        lacking,
        of_submodules,
        unbrought,
        unlisted,
        asks,
        entries,
        stays: Vec::new(),
        undone: Vec::new(),
    })))
}

pub(super) fn tell_to_sign(verb: &str, label: &str, n: usize) {
    let commits = if n == 1 { "commit" } else { "commits" };
    eprintln!("rwv {verb}: {label}: {n} {commits} to sign");
}

/// Why a branch can't move on past what of `held` isn't among `taken_up`.
fn in_the_way(mut held: Vec<Held>, taken_up: &BTreeSet<String>) -> Option<String> {
    held.retain(|held| !taken_up.contains(&held.path));
    let why = moves::in_the_way(&held, "the new commits");
    (!held.is_empty()).then(|| format!("{why}. Commit or move them, then sync again"))
}

/// A branch that takes in `act`: a member's, or the project's.
struct Taking<'a> {
    repo: Repo<'a>,
    act: &'a Act,
    was: &'a CommitId,
    already_holds: Option<&'a CommitId>,
    lands_on: &'a str,
    decide: &'a Decide<'a>,
    signs: Option<Signs<'a>>,
    becomes: Option<Role>,
}

impl Member {
    fn repo<'a>(&'a self, views: &'a Views) -> Repo<'a> {
        Repo {
            views,
            vcs: &*self.vcs,
            dir: &self.dir,
            label: self.path.as_str(),
            is_project: false,
        }
    }

    fn taking<'a>(&'a self, views: &'a Views) -> Taking<'a> {
        Taking {
            repo: self.repo(views),
            act: &self.act,
            was: self.was.as_ref().expect("a planned member has a tip"),
            already_holds: self.already_holds.as_ref(),
            lands_on: self.lands_on.as_deref().unwrap_or_default(),
            decide: &|_| Ok(Vec::new()),
            signs: None,
            becomes: None,
        }
    }

    fn stands_on(&self) -> Option<&CommitId> {
        self.source().or(self.already_holds.as_ref())
    }

    fn pin_as_it_stands(&self, views: &Views, by: &dyn WorksOut) -> anyhow::Result<CommitId> {
        let tip = views.head(&*self.vcs, &self.dir)?;
        by.pin(self.repo(views), tip.id(), self.stands_on())
    }

    fn own_as_it_stands(&self, views: &Views, by: &dyn WorksOut) -> anyhow::Result<Own> {
        let (Some(from), Some(tip)) = (self.stands_on(), &self.was) else {
            return Ok(Own::default());
        };
        let asks = by.asks(self.repo(views), tip, from)?;
        let commits = match asks {
            Some(_) => own_commits(self.repo(views), tip, from)?,
            None => Vec::new(),
        };
        Ok(Own {
            commits,
            asks,
            and_the_lock: false,
        })
    }
}

/// What `tip` reaches and `from` doesn't, parents first.
fn own_commits(repo: Repo<'_>, tip: &CommitId, from: &CommitId) -> anyhow::Result<Vec<CommitInfo>> {
    let store = repo.views.store_handle(repo.vcs, repo.dir)?;
    let mut own = store.history().commits(&Range::beyond(tip, from))?;
    own.reverse();
    Ok(own)
}

type Takes<'a> = (Option<&'a CommitId>, &'a CommitId);

/// What `act` takes in, after the commit beyond which the branch, at `was`, has
/// commits of its own that go onto it; `None` for nothing, else why it can't.
fn takes<'a>(act: &'a Act, was: &CommitId) -> Result<Option<Takes<'a>>, String> {
    Ok(Some(match act {
        Act::Nothing => return Ok(None),
        Act::FastForward(onto) | Act::Follow(onto) => (None, onto),
        Act::Carry { onto, base } if base == was => (None, onto),
        Act::Carry { onto, base } => (Some(base), onto),
        Act::Rebase(onto) => (Some(onto), onto),
        Act::Merge(_) => {
            return Err("it takes in by a merge commit, which this can't make yet".to_owned())
        }
        Act::Reset(_) => unreachable!("a reset is refused before"),
    }))
}

/// The branch checked out at `dir`, where that is still at `was`.
fn branch_at(
    now: &Snapshot<'_>,
    views: &Views,
    vcs: &dyn Vcs,
    dir: &Path,
    was: &CommitId,
) -> anyhow::Result<Option<BranchAt>> {
    let on = views.checkout(vcs, dir)?.on.attached().cloned();
    let store = crate::whose::removal::store_at(vcs, dir)?;
    let (Some(branch), Some(store)) = (on, store) else {
        return Ok(None);
    };
    let branch = BranchAt { store, branch };
    let stands = now.tip(&RefAt::Branch(branch.clone()));
    let is_there = matches!(stands, Ok(Some(Commit::There(tip))) if tip == *was);
    Ok(is_there.then_some(branch))
}

/// What becomes of the branch `taking`, where only commits are written, on no
/// branch, or why it doesn't go.
fn became(
    now: &Snapshot<'_>,
    views: &Views,
    by: &dyn WorksOut,
    root: &RootAt,
    taking: &Taking<'_>,
) -> anyhow::Result<Result<Became, Not>> {
    let &Taking { repo, was, .. } = taking;
    let (vcs, dir) = (repo.vcs, repo.dir);
    let left = |why: String| Ok(Err(Not::Left(why)));
    let (own_beyond, onto) = match takes(taking.act, was) {
        Err(why) => return left(why),
        Ok(Some(takes)) => takes,
        Ok(None) => match taking.already_holds {
            Some(onto) if by.is_owed(repo, was, onto)? => (Some(onto), onto),
            has => return Ok(Ok(Became::Stays(has.cloned()))),
        },
    };
    if let Leads::ThroughLink { to, .. } =
        crate::whose::weave::leads(&Folder(dir.to_path_buf()), root)?
    {
        return left(format!("it is a link to {}", to.display()));
    }
    let at = CheckoutAt(dir.to_path_buf());
    let view = views.checkout(vcs, dir)?;
    let Some(branch) = branch_at(now, views, vcs, dir, was)? else {
        return left("its branch moved while rwv looked at it".to_owned());
    };
    let came = match own_beyond {
        None => {
            let let_go = own_commits(repo, was, onto)?.into_iter();
            Came {
                tip: onto.clone(),
                became: let_go.map(|commit| (commit.id, None)).collect(),
                had: 0,
                holds: Vec::new(),
                otherwise: Otherwise::default(),
                not_in_the_way: BTreeSet::new(),
                leaves_out: false,
                asks: None,
            }
        }
        Some(from) => {
            let asked = AskedOf {
                repo,
                seen: &view,
                branch: &branch.branch,
                from,
                tip: was,
                onto,
                history: History::Linear,
                message: &crate::sync::merge_message(onto),
                decide: taking.decide,
                signs: taking.signs,
            };
            match by.work_out(&asked)? {
                Answer::Came(came) => *came,
                Answer::Cannot(why) => return left(why),
                Answer::Stops(stop) => return Ok(Err(Not::Stops(stop))),
            }
        }
    };
    let mut otherwise = came.otherwise;
    let has_edits = !view.edits.is_empty();
    let on_the_way = moves::judged(vcs, dir, [was, &came.tip], has_edits, None)?;
    let same = on_the_way.same;
    if let Some(why) = in_the_way(on_the_way.held, &came.not_in_the_way) {
        return left(why);
    }
    let in_conflict: Vec<_> = otherwise.conflicts.keys().map(TreePath::to_lossy).collect();
    if let Some((path, filter)) = filters(dir, &in_conflict)?.into_iter().next() {
        return left(format!(
            "`{path}` would be in conflict, and git's filter {filter:?} can't read a file with \
             conflict markers"
        ));
    }
    if !same.is_empty() {
        let has = Files::Of(came.tip.clone());
        let has = checkouts().has(&branch.store, &has, &same.iter().collect())?;
        let untracked = has.into_iter().map(|(path, file)| {
            let file = file.map(OnDisk::Recorded);
            (path, Stands { index: None, file })
        });
        otherwise.taken_up.extend(untracked);
    }
    let history = views.store_handle(vcs, dir)?;
    let is_newer = !history.history().is_ancestor(onto, was)?;
    let own = own_commits(repo, &came.tip, onto)?;
    let is_anew = own_beyond.is_some();
    let kept = |is_anew| kept(now, views, vcs, dir, &branch, [was, &came.tip], is_anew);
    let goes = Goes {
        kept: kept(is_anew)?,
        kept_for_answer: came.leaves_out.then(|| kept(false)).transpose()?.flatten(),
        lands_on: taking.lands_on.to_owned(),
        is_newer,
        had: came.had,
        becomes: taking.becomes,
        own: Own {
            commits: own,
            asks: came.asks,
            and_the_lock: false,
        },
        at,
        branch,
        was: was.clone(),
        onto: onto.clone(),
        to: came.tip,
        otherwise,
        became: came.became,
        follows: matches!(taking.act, Act::Follow(_)),
        holds: came.holds,
    };
    let why = match goes.moves_on() {
        true => why_refused(now.why_not(&goes.at, &|draft| {
            goes.brings(draft, Commit::There(goes.to.clone()));
        })),
        false => None,
    };
    why.map_or_else(|| Ok(Ok(Became::Goes(Box::new(goes)))), left)
}

/// Why the plan would be refused. What else `why` may say, that a commit is left which
/// nobody has, was judged before.
pub(super) fn why_refused(why: Option<WhyNot>) -> Option<String> {
    match why {
        Some(WhyNot::Refused(why)) => Some(why),
        Some(WhyNot::Leaves(_)) | None => None,
    }
}

impl Goes {
    /// Whether it's not yet what it is to be.
    fn is_open(&self) -> bool {
        self.own.first().is_some() || self.becomes.is_some()
    }

    fn moves_on(&self) -> bool {
        self.to != self.was
    }

    /// What git would do to move the branch to its tip, `None` where that runs no hook.
    fn by(&self) -> Option<By<Commit>> {
        if self.follows || !self.moves_on() {
            return None;
        }
        let became = self.became.iter().cloned();
        let became = became.map(|(was, is)| (Commit::There(was), is.map(Commit::There)));
        Some(match self.became.is_empty() {
            true => By::Merge,
            false => By::Rebase(became.collect()),
        })
    }

    fn brings(&self, draft: &mut Draft<Commit>, to: Commit) {
        let (at, branch) = (self.at.clone(), self.branch.clone());
        let otherwise = self.otherwise.clone();
        let commit = (to != Commit::There(self.to.clone())).then_some(By::Commit);
        let by: Vec<_> = self.by().into_iter().chain(commit).collect();
        draft.brings_otherwise(at, branch, to, WriteBit::Writable, &by, otherwise);
    }

    /// Bring the branch to `to`, which is its tip or stands on it.
    fn put_in(&self, draft: &mut Draft<Commit>, to: Commit) {
        let was = Commit::There(self.was.clone());
        if to != was {
            self.brings(draft, to);
        }
        for (spelled, commit) in &self.holds {
            let (store, spelled) = (self.branch.store.clone(), spelled.clone());
            let to = Commit::There(commit.clone());
            draft.moves(RefAt::Other { store, spelled }, Some(to));
        }
        for kept in self.kept.iter().chain(&self.kept_for_answer) {
            draft.moves(kept.clone(), Some(was.clone()));
        }
    }

    /// Its last commit below the first in conflict, which an answer leaves as it
    /// is.
    fn pin(&self) -> CommitId {
        match self.own.first() {
            None => self.to.clone(),
            Some(0) => self.onto.clone(),
            Some(n) => self.own.commits[n - 1].id.clone(),
        }
    }
}

pub(super) fn name_of(kept: &RefAt) -> Option<&BackupName> {
    match kept {
        RefAt::RestorePoint { name, .. } => Some(name),
        _ => None,
    }
}

/// Where to keep `was`, which the branch leaves for `to`: nothing else holds the
/// commits that are let go, and a push over a published branch asks for what is
/// published of those written `anew`, once.
fn kept(
    now: &Snapshot<'_>,
    views: &Views,
    vcs: &dyn Vcs,
    dir: &Path,
    at: &BranchAt,
    [was, to]: [&CommitId; 2],
    anew: bool,
) -> anyhow::Result<Option<RefAt>> {
    let history = views.store_handle(vcs, dir)?;
    let is_kept_already = || {
        let published = crate::backup::published_tip(vcs, views, dir, &at.branch);
        published.map_or(Ok(true), |tip| {
            crate::backup::rebased_from(vcs, views, dir, &at.branch, tip.id())
        })
    };
    if history.history().is_ancestor(was, to)? || anew && is_kept_already()? {
        return Ok(None);
    }
    let mark = anew.then_some(RestorePointMark::Rebased);
    restore_point(now, at, was, mark).map(Some)
}

/// The restore point of `at` that is to lead to `tip`, by the first name that is free.
pub(super) fn restore_point(
    now: &Snapshot<'_>,
    at: &BranchAt,
    tip: &CommitId,
    mark: Option<RestorePointMark>,
) -> anyhow::Result<RefAt> {
    for name in restore_point_names(&BackupSource::Branch(at.branch.clone()), tip, mark) {
        let store = at.store.clone();
        let kept = RefAt::RestorePoint { store, name, mark };
        let stands = now.tip(&kept).map_err(NotWritten::Unread)?;
        if stands.is_none_or(|stands| stands == Commit::There(tip.clone())) {
            return Ok(kept);
        }
    }
    unreachable!("a name with all of the commit's id in it names no other")
}

impl Became {
    fn pin(&self) -> Option<CommitId> {
        match self {
            Self::Stays(_) | Self::Dropped(_) => None,
            Self::Pinned(pinned) => pinned.is_older.clone(),
            Self::Goes(goes) => goes.becomes.is_none().then(|| goes.pin()),
            Self::Comes(comes) => comes.waits_at.clone(),
            Self::Left { pins, .. } | Self::Waits(pins) => pins.clone(),
        }
    }

    fn put_in(&self, draft: &mut Draft<Commit>) {
        match self {
            Self::Goes(goes) => goes.put_in(draft, Commit::There(goes.to.clone())),
            Self::Pinned(pinned) => pinned.put_in(draft),
            Self::Comes(comes) => comes.put_in(draft),
            Self::Dropped(dropped) => dropped.put_in(draft),
            Self::Stays(_) | Self::Waits(_) | Self::Left { .. } => {}
        }
    }
}

impl Seen {
    fn is_there(&self, member: &RepoPath) -> bool {
        self.root.join(member.as_path()).exists()
    }

    /// The role `member` had, if it was listed, and the one it has.
    fn roles(&self, member: &RepoPath) -> (Option<Role>, Role) {
        let role = |manifest: &Manifest| manifest.get_entry(member).map(|entry| entry.role);
        let is = role(&self.to_be).expect("what is aligned is listed");
        (role(&self.listed), is)
    }

    fn aligned(&self, told: Told, member: &RepoPath, was_missing: bool) -> String {
        let (was, is) = self.roles(member);
        told.aligned(was, is, was_missing)
    }

    /// What is said of each that nothing could be brought or made for.
    fn left_out(&self) -> impl Iterator<Item = (RepoPath, String)> + '_ {
        self.unbrought.iter().map(|(member, why)| {
            let is = match self.is_there(member) {
                true => "left as it is",
                false => "not here yet",
            };
            (member.clone(), format!("{is}:{why}"))
        })
    }

    fn lacks(&self) -> Vec<Lack> {
        let lacks = self.lacking.iter().map(|(member, what)| Lack {
            of: Thing::Checkout(CheckoutAt(self.root.join(member.as_path()))),
            what: (*what).to_owned(),
        });
        let of_submodules = self.of_submodules.iter().map(|it| Lack {
            of: Thing::Checkout(it.at.clone()),
            what: format!("commit {}", it.commit.short()),
        });
        lacks.chain(of_submodules).collect()
    }

    /// Bring each what it lacks, but for those `asked` for in this run already.
    fn brings_lacking(&self, ctx: &WorkspaceContext, writer: &Writer<'_>, asked: &mut Asked) {
        for it in &self.of_submodules {
            asked.submodules.insert(of(it));
            if let Err(e) = fetch_into(&it.from.0, &it.commit) {
                eprintln!(
                    "rwv sync: {}: {} couldn't be fetched: {e:#}",
                    it.at,
                    it.commit.short()
                );
            }
        }
        // What couldn't be had is among what the next plan leaves.
        writer.bring_over(&self.of_submodules);
        let views = &Views::new();
        let members = &mut asked.members;
        let not = self.lacking.iter().filter_map(|(member, what)| {
            if !members.insert(member.clone()) {
                let why = format!(" {what} is still not here after fetching");
                return Some((member.clone(), why));
            }
            let of = (member, self.to_be.get_entry(member)?);
            let brought = bring_lacking(views, ctx, of, &self.project.locked, "sync");
            let why = format!("{:#}", brought.err()?);
            let why: Vec<_> = why.lines().filter(|line| !line.is_empty()).collect();
            Some((member.clone(), format!("\n    {}", why.join("\n    "))))
        });
        asked.unbrought.extend(not);
    }

    /// What would become of the members that no plan moves.
    fn rest_to_come(&self, told: Told) -> BTreeMap<RepoPath, String> {
        let come = self.to_align.iter().map(|member| {
            let line = self.aligned(told, member, !self.is_there(member));
            let first = self
                .lacking
                .get(member)
                .map(|what| format!("; {what} would be fetched first"));
            (member, line + &first.unwrap_or_default())
        });
        let go = self.unlisted.iter().map(|member| {
            let line = "would be removed, unless something is only in its folder: the project no \
                        longer lists it";
            (member, line.to_owned())
        });
        let all = come.chain(go);
        let all = all.map(|(member, line)| (member.clone(), line));
        all.chain(self.left_out()).collect()
    }

    /// The members the plan moved or made that have a submodule with nothing in its folder:
    /// a plan takes along those that are there, and fills those of a checkout it makes only
    /// from what the clone has.
    fn to_fill(&self) -> Vec<RepoPath> {
        let moved = self.members.iter().filter(|(member, became)| {
            let is_moved = match became {
                Became::Goes(goes) => !goes.is_open(),
                became => matches!(became, Became::Pinned(_) | Became::Comes(_)),
            };
            is_moved && !scan_uninitialized_submodules(&self.root.join(member.as_path())).is_empty()
        });
        moved.map(|(member, _)| member.clone()).collect()
    }

    /// Name each submodule with nothing in its folder, whichever run was to fill it. A repo
    /// that is left, or waits for an answer, says already what comes before that.
    fn names_the_unfilled(&mut self, told: Told) {
        let is_held_up = |became: &Became| match became {
            Became::Left { .. } | Became::Waits(_) => true,
            Became::Goes(goes) => goes.is_open(),
            _ => false,
        };
        let to_come = match told.is_done {
            true => Vec::new(),
            false => [&self.to_align[..], &self.to_fill()].concat(),
        };
        let views = &Views::new();
        let unfilled = |vcs: &dyn Vcs, at: CheckoutAt, is_filled_next| {
            unfilled_submodules(vcs, views, &at.0, is_filled_next).left_in(&at)
        };
        let mut all = Vec::new();
        for (member, entry) in self.to_be.iter_entries() {
            let became = self.members.iter().find(|(it, _)| it == member);
            if entry.recurse_submodules == SubmoduleRecursion::Skip
                || became.is_some_and(|(_, became)| is_held_up(became))
            {
                continue;
            }
            let at = CheckoutAt(self.root.join(member.as_path()));
            let of_it = unfilled(&*vcs_for(entry.vcs_type), at, to_come.contains(member));
            if became.is_none() && !of_it.is_empty() {
                // So that it has a line to say this under.
                self.members.push((member.clone(), Became::Stays(None)));
            }
            all.extend(of_it);
        }
        if !is_held_up(self.project.became().1) {
            all.extend(unfilled(&*project_vcs(), self.project.at.clone(), false));
        }
        for it in all.iter().map(Stays::of) {
            if !self.undone.iter().any(|said| said.at == it.at) {
                self.undone.push(it);
            }
        }
    }

    fn left_by_the_plan(&self, left: &crate::plan::Left) -> Stays {
        let stays = Stays::of(left);
        // Only what is shown and not done still lacks anything.
        let mut lack = self.of_submodules.iter().filter(|it| it.follows);
        match lack.find(|it| stays.at.as_ref() == Some(&it.at.0)) {
            Some(it) => Stays {
                why: format!("its commit {} would be fetched first", it.commit.short()),
                ..stays
            },
            None => stays,
        }
    }

    /// Whether `told` is of a member that the plan had go and that stays after all, which
    /// its own line says from then on.
    fn is_dropped_and_stays(&mut self, ctx: &WorkspaceContext, told: &crate::writer::Told) -> bool {
        let (Thing::Checkout(at), crate::writer::Became::Left(why)) = (&told.thing, &told.became)
        else {
            return false;
        };
        let at = Some(checkout_named(at));
        let of_it = self.members.iter_mut().find(|(_, became)| match became {
            Became::Dropped(dropped) => dropped.goes().map(checkout_named) == at,
            _ => false,
        });
        let Some((member, became)) = of_it else {
            return false;
        };
        let stays = dropped::Dropped::stays(ctx, member, format!(": {why}"));
        *became = Became::Dropped(stays);
        true
    }

    /// Make or align the members that no plan moves, as `rwv update` does, and say of
    /// each clone that the project no longer lists what is in it.
    fn brings_the_rest(&mut self, ctx: &WorkspaceContext, told: Told) -> anyhow::Result<Rest> {
        let (views, project) = (&Views::new(), ctx.require_bound_project()?);
        let output = OutputMode::Quiet;
        let is_missing = |member: &&RepoPath| !self.is_there(member);
        let missing: BTreeSet<_> = self.to_align.iter().filter(is_missing).collect();
        let to_align = [&self.to_align[..], &self.to_fill()].concat();
        // The next sync takes a member onto its branch where the state still has the role
        // it had.
        let is_there = |member: &RepoPath| {
            let role = self.to_be.get_entry(member).map(|entry| entry.role);
            let on = views.on(&*project_vcs(), &self.root.join(member.as_path()));
            role.is_none_or(pinned::is_read) || on.is_ok_and(|on| on.attached().is_some())
        };
        let left = self.members.iter();
        let mut left = left.filter(|(_, became)| matches!(became, Became::Left { .. }));
        let all_are_there = left.all(|(member, _)| is_there(member));
        let is_empty = |it: &Stays| it.at.as_deref().is_some_and(is_empty_or_absent);
        let mut undone = std::mem::take(&mut self.undone);
        let was_empty: Vec<_> = undone.iter().map(is_empty).collect();
        let aligned = crate::update::align_after_sync(
            views,
            ctx,
            1,
            output,
            (Some(&to_align), all_are_there),
        );
        let (aligned, unfilled) = match aligned {
            Ok(run) => (run.tail, run.submodules),
            Err(e) => (Err(e), Vec::new()),
        };
        // It has tried once more to fill what the plan's writer couldn't.
        let unfilled: Vec<_> = unfilled.iter().map(Stays::of).collect();
        let mut was_empty = was_empty.into_iter();
        undone.retain(|it| {
            let is_filled = was_empty.next() == Some(true) && !is_empty(it);
            !is_filled && !unfilled.iter().any(|again| again.at == it.at)
        });
        if let Err(e) = &aligned {
            if !crate::exit_status::is_remainder(e) {
                eprintln!("rwv sync: {e:#}");
            }
        }
        let mut rest = Rest {
            // A later sync tries again only what wasn't there to be aligned.
            goes_on: match (aligned.is_ok(), self.unbrought.is_empty()) {
                (false, _) => Some("update"),
                (true, false) => Some("sync"),
                (true, true) => None,
            },
            ..Rest::default()
        };
        for member in &self.to_align {
            let line = match self.is_there(member) {
                true if aligned.is_err() && !missing.contains(member) => {
                    "maybe not at the commit rwv.lock pins yet".to_owned()
                }
                true => self.aligned(told, member, missing.contains(member)),
                false => "not here yet".to_owned(),
            };
            rest.lines.insert(member.clone(), line);
        }
        rest.lines.extend(self.left_out());
        let vcs = project_vcs();
        for member in &self.unlisted {
            if let Some(left) = LeftClone::of(&*vcs, views, ctx, project, member) {
                let line = format!(
                    "the project no longer lists it; its folder stays, for this is only there: {}",
                    screen::listed(&left.holds)
                );
                rest.lines.insert(member.clone(), line);
            }
        }
        undone.extend(unfilled);
        self.undone = undone;
        Ok(rest)
    }

    /// Whether the sync changed a file that an integration makes others from.
    fn touches_what_tools_read(&self, ctx: &WorkspaceContext) -> anyhow::Result<bool> {
        let moved = self
            .members
            .iter()
            .filter_map(|(member, became)| match became {
                Became::Goes(goes) => Some((member, goes)),
                _ => None,
            });
        let moved: BTreeMap<_, _> = moved.collect();
        let before = |_: &dyn Vcs, dir: &Path| {
            let goes = moved.values().find(|goes| goes.at.0 == dir);
            let was = goes.map(|goes| &goes.was);
            Some(was.unwrap_or(self.project.was()).clone())
        };
        let moves = |member: &RepoPath| moved.contains_key(member);
        let project = ctx.require_bound_project()?;
        let hits =
            super::delivered_materialized_inputs(&Views::new(), ctx, project, &moves, &before);
        let is_the_lock = |(_, file): &(_, String)| file == crate::manifest::LockFile::FILE_NAME;
        Ok(!hits.iter().all(is_the_lock))
    }

    /// Each member that a plan looked at, and the project.
    fn all(&self) -> impl Iterator<Item = (String, &Became)> {
        let members = self.members.iter();
        let members = members.map(|(member, became)| (member.to_string(), became));
        members.chain([self.project.became()])
    }

    fn leaves_something(&self) -> bool {
        let is_left = |(_, became): (_, &Became)| match became {
            Became::Stays(_) => false,
            Became::Pinned(pinned) => pinned.is_older.is_some(),
            Became::Goes(goes) => goes.is_open(),
            Became::Comes(comes) => comes.waits_at.is_some(),
            Became::Dropped(dropped) => dropped.goes().is_none(),
            Became::Left { .. } | Became::Waits(_) => true,
        };
        let is_open = !self.unbrought.is_empty() || !self.undone.is_empty();
        is_open || self.all().any(is_left)
    }
}
