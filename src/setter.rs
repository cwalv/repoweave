//! What every verb shares that changes a setting of a project and commits that
//! change alone: a person's own edits stay where they are, staged or not.

mod adopted;
pub(crate) mod authored;
pub(crate) mod checkout;
pub(crate) mod ledger;
mod links;
mod lock;
mod member;
mod off;
mod pin;
pub(crate) mod presented;
pub(crate) mod tools;
mod whole;

use crate::activate::ActivateOptions;
use crate::alignment::planned::Came;
use crate::integration_runner::{left_without, missing_members};
use crate::lock::LockSite;
use crate::manifest::{LockFile, Manifest, ProjectName};
use crate::manifest_commit::{self, OldLocks};
use crate::member_files::{Coming, InOneLook};
use crate::open_entries::{not_written, tell_all_ended, tell_hooks, tell_left, tell_stays};
use crate::path_spelling::shell_word;
use crate::plan::afterwards::Does;
use crate::plan::snapshot::Snapshot;
use crate::plan::{Commit, Draft, HeadAt, Planned};
use crate::repin::Naming;
use crate::skipped::{SkipReason, SkippedEffect};
use crate::tree_path::TreePath;
use crate::uncommitted::DriftReading;
use crate::vcs::{Annotation, KeepsTexts, Recorded, Vcs};
use crate::views::Views;
use crate::whose::change::CheckoutAt;
use crate::whose::change::StoreAt;
use crate::whose::parts::ProjectFiles;
use crate::workspace::{Checkout, WeaveRoot};
use crate::workspace::{WorkspaceContext, WorkspaceSession};
use crate::writer::afterwards::GoesOn;
use crate::writer::{Ended, NotWritten, Typed, Writer};
pub(crate) use adopted::adopts;
use anyhow::Context;
use authored::Authored;
pub(crate) use checkout::{keeps, leads_to, restore_point_of, takes_in_from, unread};
use checkout::{Comes, HandedOn, InEach, ProjectAt, Texts, Turn};
use ledger::LedgerHeld;
use lock::BrokenLock;
pub(crate) use member::{has_its_role, settles_files};
pub(crate) use pin::pin;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::Path;
use std::rc::Rc;
use tools::{Failed, Leaves, Ran, Step, ToRun, Tools};
pub(crate) use whole::lock;

/// `rwv.toml` as a setter finds it.
pub(crate) struct Declared {
    pub(crate) committed: Option<Manifest>,
    pub(crate) file: Manifest,
}

/// The change to `rwv.toml` that a setter makes, in each place where it stands.
pub(crate) struct Edit<'v> {
    pub(crate) makes: Box<dyn Fn(&mut Manifest) + 'v>,
    pub(crate) message: String,
    /// The setting as it is then. That nothing had to change is said after it.
    pub(crate) says: String,
    /// The same change to `rwv.lock`, in each place where it stands.
    pub(crate) locks: Option<Relocks<'v>>,
    /// Whose word moves the pins that `locks` moves.
    pub(crate) naming: Naming,
    pub(crate) carries: Option<Carries<'v>>,
    /// The member whose clone `carries` puts in its place.
    pub(crate) coming: Option<Coming>,
}

pub(crate) type Relocks<'v> = Box<dyn Fn(&mut LockFile) + 'v>;

/// What else goes into the plan that writes the files, for the manifest as the
/// file has it then. What comes of members' checkouts is given back.
pub(crate) type Carries<'v> =
    Box<dyn Fn(&Snapshot<'_>, &mut Draft<Commit>, &Manifest) -> anyhow::Result<Option<Came>> + 'v>;

impl Default for Edit<'_> {
    fn default() -> Self {
        Self {
            makes: Box::new(|_| {}),
            message: String::new(),
            says: String::new(),
            locks: None,
            naming: Naming::Unnamed,
            carries: None,
            coming: None,
        }
    }
}

pub(crate) type Setter<'v> = dyn Fn(&Declared) -> anyhow::Result<Edit<'v>> + 'v;

/// A setter of several projects, which answers an edit for each of them.
pub(crate) type SetterOfEach<'s, 'v> =
    dyn Fn(&[Listed<'_, '_>]) -> anyhow::Result<Vec<Edit<'v>>> + 's;

type LooksAt<'l, T> =
    dyn Fn(&[ProjectAt<'_>], &Snapshot<'_>, &mut Draft<Commit>) -> anyhow::Result<T> + 'l;

/// What a look at the project came to.
struct Look<'v> {
    /// The change, where a tool is to run before anything is committed.
    edit: Option<Edit<'v>>,
    says: String,
    comes: Comes,
    behind: DriftReading,
    on_no_branch: bool,
    /// The manifest in the file, as it is then.
    file: Manifest,
    beside: Beside,
    /// Somebody set what this sets to something else while the tools ran.
    is_overtaken: bool,
    /// More than texts is in the plan, so something changes though no text does.
    carries_more: bool,
    /// What there is to say and to do of the members' checkouts.
    came: Option<Came>,
    /// For the look once the tools have run.
    hands_on: Option<HandedOn>,
}

/// What comes with a change to `rwv.toml`.
#[derive(Default)]
struct Beside {
    authored: Authored,
    /// Whether a member's folder is missing, so that no link was looked at.
    lacks_a_member: bool,
    root_shows_another: bool,
    /// Only a few files were looked at, and nothing else that is declared.
    is_partial: bool,
    to_run: Vec<ToRun>,
}

/// What came of a plan that was written.
pub(crate) struct Written<T> {
    /// What the look at it came to.
    pub(crate) came: T,
    pub(crate) ended: Option<Ended>,
    pub(crate) goes_on: Option<GoesOn>,
}

/// Make the change that `setter` answers in the project of `ctx`, whole or not
/// at all, for the verb that was `typed` with its arguments. It is asked anew
/// where something moved meanwhile, and so it says and writes nothing itself.
/// Whether a commit was made is given back.
pub(crate) fn set(
    ctx: &WorkspaceContext,
    typed: (&str, &[&str]),
    setter: &Setter<'_>,
) -> anyhow::Result<bool> {
    set_keeping(ctx, typed, crate::git::kept_texts(), setter)
}

/// [`set`] for a setter that looks at more of the project than what it declares.
pub(crate) fn set_listed(
    ctx: &WorkspaceContext,
    typed: (&str, &[&str]),
    setter: &SetterOfEach<'_, '_>,
) -> anyhow::Result<bool> {
    set_listed_keeping(ctx, typed, crate::git::kept_texts(), setter)
}

/// [`set`] for a setting that what the integrations' tools make may depend on:
/// where one is to run, the files come first and are committed once it has run,
/// in a plan that is made anew from what stands then. What a tool does is never
/// taken back, and whatever becomes of it, the change is committed. Whether it
/// stands is given back: not where somebody set it to something else meanwhile.
pub(crate) fn set_with_tools(
    ctx: &WorkspaceContext,
    typed: (&str, &[&str]),
    opts: ActivateOptions,
    setter: &Setter<'_>,
) -> anyhow::Result<bool> {
    set_each_with_tools(&[ctx], typed, None, opts, &of_one(setter))
}

/// Write what `drafts` has before the change of the setter that was `typed`, once
/// nothing about the project refuses a change.
pub(crate) fn first(
    ctx: &WorkspaceContext,
    typed: (&str, &[&str]),
    drafts: &dyn Fn(&mut Draft<Commit>),
) -> anyhow::Result<()> {
    let projects = Projects::of(&[ctx], crate::git::kept_texts())?;
    let look = |_: &[ProjectAt<'_>], _: &Snapshot<'_>, draft: &mut Draft<Commit>| {
        drafts(draft);
        Ok(())
    };
    let written = projects.planned(typed, None, &look)?;
    tell_left_by_the_plan(written.ended.as_ref(), []);
    Ok(())
}

/// [`set_with_tools`] in several projects of one workspace, all of them or none.
/// The command is typed for the last: its store keeps what was done, and what its
/// edit says is said last. `commits` is what commits the change where that fails once
/// the tools have run, and `None` where the same command does.
pub(crate) fn set_each_with_tools(
    each: &[&WorkspaceContext],
    typed: (&str, &[&str]),
    commits: Option<&str>,
    opts: ActivateOptions,
    setter: &SetterOfEach<'_, '_>,
) -> anyhow::Result<bool> {
    let projects = Projects::of(each, crate::git::kept_texts())?;
    let ctx = projects.last().ctx;
    let not_run = match &ctx.checkout {
        Checkout::Workweave { .. } => Some(SkipReason::InsideWorkweave),
        Checkout::Primary { .. } => opts.no_materialize.then_some(SkipReason::NoMaterialize),
    };
    let words = typed.1.iter().map(|arg| shell_word(arg));
    let again = words.fold(format!("rwv {}", typed.0), |line, word| line + " " + &word);
    let again = crate::workspace::spelled_here(commits.map_or(again, str::to_owned));
    let tools = Tools::new(not_run.clone(), &again);
    let Written {
        came: mut first,
        ended,
        goes_on,
    } = projects.writes(typed, &|_| Step::BeforeTools(&tools), None, setter)?;
    projects.settle(typed.0, &mut first, ended.as_ref());
    let mut all_ran = Vec::new();
    for (first, project) in first.iter_mut().zip(&projects.0) {
        let not_run = not_run.clone();
        if let Some(reason) = not_run.filter(|_| first.beside.presents_whole()) {
            let has_work = crate::activate::hooks_have_work(ctx.active_path(), &project.name);
            let skipped = has_work.then(|| SkippedEffect::install_hooks(reason));
            first.beside.authored.skipped.extend(skipped);
        }
        if first.beside.root_shows_another {
            let [_, tools] = SkippedEffect::not_presented(&project.name);
            first.beside.authored.skipped.push(tools);
        }
        let ran = ran(std::mem::take(&mut first.beside.to_run), ended.as_ref());
        let failed = ran.iter().filter_map(Ran::failure);
        first.beside.authored.failed.extend(failed);
        all_ran.push(ran);
        project.handed.replace(first.hands_on.take());
    }
    if all_ran.iter().all(Vec::is_empty) {
        projects.tell(first);
        return Ok(true);
    }
    let edits = first.iter_mut().map(|first| first.edit.take());
    let edits: Option<Vec<Edit<'_>>> = edits.collect();
    let edits = edits.expect("a look with tools to run keeps it");
    let stands_in = match first.iter().any(|first| first.carries_more) {
        true => "the files and the members' clones",
        false => "the files",
    };
    let is_not_committed = |why: anyhow::Error| {
        why.context(format!(
            "the change stands in {stands_in} and is not committed; once this is out of the way, \
             `{again}` commits it"
        ))
    };
    let Some(goes_on) = goes_on else {
        projects.tell_beside(first);
        let owed = ended.iter().flat_map(Ended::owed);
        let owed: Vec<String> = owed.map(ToString::to_string).collect();
        return Err(is_not_committed(crate::untokened!(
            EnvironmentPassthrough,
            "{}",
            owed.join("\n")
        )));
    };
    let from = Some(&goes_on);
    let after = |n: usize| Step::AfterTools(&all_ran[n], &edits[n]);
    let second = projects.writes(typed, &after, from, setter);
    match second.map(|second| second.came) {
        Ok(second) if second.iter().any(|second| second.is_overtaken) => {
            projects.tell_beside(first);
            for (project, _) in projects
                .0
                .iter()
                .zip(&second)
                .filter(|it| it.1.is_overtaken)
            {
                let file = match projects.0.len() {
                    1 => Manifest::FILE_NAME.to_owned(),
                    _ => format!(
                        "{}/{}",
                        crate::workspace::project_rel_path(&project.name),
                        Manifest::FILE_NAME
                    ),
                };
                eprintln!(
                    "[warning] core: {file} was changed while the tools ran and no longer has what \
                     this command set, so it stays as it is and nothing is committed; to set it \
                     again:\n    {again}"
                );
            }
            crate::exit_status::something_stays();
            projects.is_through(goes_on);
            Ok(false)
        }
        Ok(second) => {
            let both = second.into_iter().zip(first);
            projects.tell(both.map(|(second, first)| second.after(first)).collect());
            projects.is_through(goes_on);
            Ok(true)
        }
        Err(why) => {
            let not_committed = |n: usize| Step::NotCommitted(&all_ran[n], &edits[n]);
            let noted = projects.writes(typed, &not_committed, from, setter);
            projects.tell_beside(first);
            // Where that can't be written either, the next command names it too.
            if noted.is_ok() {
                projects.is_through(goes_on);
            }
            Err(is_not_committed(why))
        }
    }
}

/// Say what the plan did without, but for what a member that `came` passes over.
pub(crate) fn tell_left_by_the_plan<'c>(
    ended: Option<&Ended>,
    came: impl IntoIterator<Item = &'c Came>,
) {
    let came: Vec<&Came> = came.into_iter().collect();
    let left = ended.iter().flat_map(|ended| &ended.left);
    left.filter(|left| !came.iter().any(|came| came.passes_over(left)))
        .for_each(tell_stays);
    ended.iter().for_each(|ended| tell_restore_points(ended));
}

/// Name each restore point made of what only a gone checkout's record held.
pub(crate) fn tell_restore_points(ended: &Ended) {
    for (at, name) in &ended.restore_points {
        eprintln!(
            "rwv: what only the record of {at} held is kept as restore point {name} (`rwv \
             restore-point list`)"
        );
    }
}

/// How each tool ended that was `to_run`.
pub(crate) fn ran(to_run: Vec<ToRun>, ended: Option<&Ended>) -> Vec<Ran> {
    let how = |it: &ToRun| {
        let mut all = ended.iter().flat_map(|ended| &ended.afterwards);
        let after = all.find(|after| after.act.does == Does::Tool(it.tool.clone()));
        match after {
            Some(after) => after.did.why().map(str::to_owned),
            None => Some("it was not run".to_owned()),
        }
    };
    let ran = to_run.into_iter().map(|it| Ran {
        failed: how(&it),
        it,
    });
    ran.collect()
}

fn set_keeping(
    ctx: &WorkspaceContext,
    typed: (&str, &[&str]),
    keeps: &dyn KeepsTexts,
    setter: &Setter<'_>,
) -> anyhow::Result<bool> {
    set_listed_keeping(ctx, typed, keeps, &of_one(setter))
}

fn set_listed_keeping(
    ctx: &WorkspaceContext,
    typed: (&str, &[&str]),
    keeps: &dyn KeepsTexts,
    setter: &SetterOfEach<'_, '_>,
) -> anyhow::Result<bool> {
    let projects = Projects::of(&[ctx], keeps)?;
    let written = projects.writes(typed, &|_| Step::Alone, None, setter)?;
    let mut looks = written.came;
    projects.settle(typed.0, &mut looks, written.ended.as_ref());
    let committed = looks.iter().any(|it| matches!(it.comes, Comes::ACommit(_)));
    projects.tell(looks);
    Ok(committed)
}

fn of_one<'s, 'v>(
    setter: &'s Setter<'v>,
) -> impl Fn(&[Listed<'_, '_>]) -> anyhow::Result<Vec<Edit<'v>>> + use<'s, 'v> {
    |each| each.iter().map(|one| setter(&one.declared)).collect()
}

/// The projects whose settings change together.
struct Projects<'a>(Vec<Project<'a>>);

/// The project whose setting changes, in the workspace of `ctx`.
struct Project<'a> {
    ctx: &'a WorkspaceContext,
    vcs: Box<dyn Vcs>,
    keeps: &'a dyn KeepsTexts,
    name: ProjectName,
    at: CheckoutAt,
    store: StoreAt,
    /// Taken by the one look that comes next.
    handed: RefCell<Option<HandedOn>>,
}

impl<'a> Project<'a> {
    fn of(ctx: &'a WorkspaceContext, keeps: &'a dyn KeepsTexts) -> anyhow::Result<Self> {
        let vcs = crate::vcs::project_vcs();
        let (name, dir) = crate::add_remove::find_project(ctx)?;
        manifest_commit::judge(&Views::new(), &dir)?;
        let at = CheckoutAt(dir);
        let store = crate::whose::removal::store_at(vcs.as_ref(), &at.0)?;
        let store = store.ok_or_else(|| {
            crate::untokened!(EnvironmentPassthrough, "{at} is no checkout of its own")
        })?;
        Ok(Self {
            ctx,
            vcs,
            keeps,
            name,
            at,
            store,
            handed: RefCell::default(),
        })
    }

    fn open(
        &self,
        asking: &Snapshot<'_>,
        views: Rc<Views>,
        commits: bool,
    ) -> anyhow::Result<ProjectAt<'_>> {
        let by = (self.vcs.as_ref(), self.keeps);
        let of = (self.ctx.active_path(), &self.name);
        let at = (&self.at, &self.store);
        if let Some(handed) = self.handed.take() {
            if let Some(known) = ProjectAt::handed(by, asking, of, at, handed)? {
                return Ok(known);
            }
        }
        ProjectAt::open(by, asking, views, of, at, commits)
    }
}

impl<'a> Projects<'a> {
    fn of(each: &[&'a WorkspaceContext], keeps: &'a dyn KeepsTexts) -> anyhow::Result<Self> {
        let each = each.iter().map(|ctx| Project::of(ctx, keeps));
        each.collect::<anyhow::Result<_>>().map(Self)
    }

    fn last(&self) -> &Project<'a> {
        self.0.last().expect("a command is typed for a project")
    }

    /// Write one plan for all, each at its own `step`, which may be the rest of the
    /// run that goes on in `from`.
    fn writes<'s, 'v>(
        &self,
        typed: (&str, &[&str]),
        step: &dyn Fn(usize) -> Step<'s>,
        from: Option<&GoesOn>,
        setter: &SetterOfEach<'_, 'v>,
    ) -> anyhow::Result<Written<Vec<Look<'v>>>> {
        let steps: Vec<Step<'_>> = (0..self.0.len()).map(step).collect();
        let look = |each: &[ProjectAt<'_>], asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            set_each(each, asking, draft, setter, &steps)
        };
        let written = self.planned(typed, from, &look)?;
        let came = written.came.iter().filter_map(|look| look.came.as_ref());
        tell_left_by_the_plan(written.ended.as_ref(), came);
        Ok(written)
    }

    /// Write what `look` plans once each project was found fit to be changed.
    fn planned<T>(
        &self,
        typed: (&str, &[&str]),
        from: Option<&GoesOn>,
        look: &LooksAt<'_, T>,
    ) -> anyhow::Result<Written<T>> {
        let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            let each = self.0.iter();
            let each = each.map(|project| project.open(asking, Rc::default(), true));
            let each: Vec<ProjectAt<'_>> = each.collect::<anyhow::Result<_>>()?;
            look(&each, asking, draft)
        };
        self.writes_what(typed, from, &look)
    }

    /// Write what `look` plans, and say which checkouts it made.
    fn writes_what<T>(
        &self,
        (verb, args): (&str, &[&str]),
        from: Option<&GoesOn>,
        look: &dyn Fn(&Snapshot<'_>, &mut Draft<Commit>) -> anyhow::Result<T>,
    ) -> anyhow::Result<Written<T>> {
        let Project { ctx, vcs, .. } = self.last();
        let typed = Typed {
            verb: verb.to_owned(),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            workspace: ctx.active_path().to_path_buf(),
            kept_in: Some(self.last().store.clone()),
            takes_back: None,
            goes_on_from: from.map(|first| first.id().to_owned()),
        };
        let ledgers = self.0.iter().map(|project| &*project.at.0);
        let of = (ctx.weave_root(), vcs.as_ref());
        let written = written_holding(of, ledgers, &typed, look)?;
        if let Some(ended) = &written.ended {
            for (at, files) in &ended.placed {
                eprintln!("Created the checkout at {at} ({files})");
            }
        }
        Ok(written)
    }

    fn is_through(&self, goes_on: GoesOn) {
        let Project { ctx, vcs, .. } = self.last();
        crate::open_entries::is_through(ctx.weave_root(), vcs.as_ref(), goes_on);
    }

    /// Say what came of the members' checkouts, and do what is to be done after the
    /// plan. By now all is written, so what fails of it is named.
    fn settle(&self, verb: &str, looks: &mut [Look<'_>], ended: Option<&Ended>) {
        for (look, project) in looks.iter_mut().zip(&self.0) {
            let (Some(came), Some(ended)) = (look.came.take(), ended) else {
                continue;
            };
            let verb = came.verb.unwrap_or(verb);
            came.tell(verb);
            if let Err(why) = came.settles(&Views::new(), project.ctx, verb, Some(ended)) {
                eprintln!("[warning] core: {why:#}");
                crate::exit_status::something_stays();
            }
        }
    }

    fn tell(&self, looks: Vec<Look<'_>>) {
        for (look, project) in looks.into_iter().zip(&self.0) {
            look.tell(project);
        }
    }

    fn tell_beside(&self, looks: Vec<Look<'_>>) {
        for (look, project) in looks.into_iter().zip(&self.0) {
            look.tell_beside(project);
        }
    }
}

impl Beside {
    /// Whether the root shows this project and no member's folder is missing.
    fn presents_whole(&self) -> bool {
        !self.lacks_a_member && !self.root_shows_another
    }
}

impl Look<'_> {
    /// This look, which came after the tools that `first` had run.
    fn after(mut self, first: Self) -> Self {
        self.beside.authored.says_after(first.beside.authored);
        let comes = match self.comes {
            Comes::Nothing => first.comes,
            comes => comes,
        };
        Self {
            says: first.says,
            carries_more: first.carries_more,
            behind: first.behind,
            comes,
            ..self
        }
    }

    /// It has no error to give: by now all is written.
    fn tell(self, project: &Project<'_>) {
        let (says, comes) = (self.says.clone(), self.comes.is_nothing());
        let carries_more = self.carries_more;
        self.tell_beside(project);
        let nothing = match (comes, carries_more) {
            (true, false) => "; nothing to change",
            _ => "",
        };
        if !says.is_empty() {
            eprintln!("{says}{nothing}");
        }
    }

    fn tell_beside(self, project: &Project<'_>) {
        let (vcs, root) = (project.vcs.as_ref(), project.ctx.active_path());
        let (name, dir) = (&project.name, &project.at.0);
        let Beside {
            authored,
            lacks_a_member,
            root_shows_another,
            is_partial,
            ..
        } = self.beside;
        if root_shows_another {
            let [links, _] = SkippedEffect::not_presented(name);
            links.report();
        }
        let on = match self.on_no_branch {
            true => ", on no branch: nothing but this checkout leads to that commit",
            false => "",
        };
        let has_a_commit = matches!(self.comes, Comes::ACommit(_));
        let says_commit = || {
            authored.tells_commit(name, &self.behind, &self.comes, on);
            if has_a_commit {
                authored.old_locks.report(vcs, root, dir);
            }
        };
        authored.tells(says_commit, &|failed| {
            project.tell_failed(failed, has_a_commit, &self.file);
        });
        if !lacks_a_member && !is_partial {
            use crate::activate::{member_incompatibilities, static_files_missing};
            let missing = static_files_missing(root, name, &self.file);
            for issue in member_incompatibilities(root, name, &self.file)
                .iter()
                .chain(&missing)
            {
                eprintln!("{}", issue.line());
            }
        }
        let left = manifest_commit::report_left(vcs, &Views::new(), root, name, &self.file);
        if let Err(why) = left {
            eprintln!(
                "[warning] core: the change is made, but not what stays uncommitted: {why:#}"
            );
            crate::exit_status::something_stays();
        }
    }
}

impl Project<'_> {
    /// Say that a tool failed, and what the commit has of its file then.
    fn tell_failed(&self, failed: &Failed, has_a_commit: bool, manifest: &Manifest) {
        let Failed { integration, why } = failed;
        let session = WorkspaceSession::new(self.ctx.active_path());
        let files = ProjectFiles::new(self.vcs.as_ref(), &session, &self.name, manifest, manifest);
        let by_tools = files.by_tools();
        let locks = by_tools.iter().filter(|(_, of)| *of == integration);
        let has = locks.map(|(lock, _)| {
            let was = self.vcs.untouched().recorded(&self.at, lock, None);
            match was.is_ok_and(|was| was.committed.is_some()) {
                true => format!("; the commit has the old {lock}"),
                false => format!("; the commit has no {lock}"),
            }
        });
        let has: String = has.filter(|_| has_a_commit).collect();
        SkippedEffect::hook_failed(integration, format!("{why}{has}")).report();
    }
}

/// Write what `look` plans, and answer what the look came to that was written.
pub(crate) fn written<T>(
    writer: &Writer<'_>,
    typed: &Typed,
    look: &dyn Fn(&Snapshot<'_>, &mut Draft<Commit>) -> anyhow::Result<T>,
) -> anyhow::Result<Written<T>> {
    tried(writer, typed, look).map_err(not_written)?
}

/// As [`written`], for a caller that has its own words for what the writer refuses.
pub(crate) fn tried<T>(
    writer: &Writer<'_>,
    typed: &Typed,
    look: &dyn Fn(&Snapshot<'_>, &mut Draft<Commit>) -> anyhow::Result<T>,
) -> Result<anyhow::Result<Written<T>>, NotWritten> {
    let last = RefCell::new(None);
    let went = writer.write_planned(
        &|asking, mut draft| {
            let came = look(asking, &mut draft);
            let refused = came.as_ref().err().map(|why| format!("{why:#}"));
            last.replace(Some(came));
            Ok(match refused {
                Some(why) => Planned::Refused(why),
                None => Planned::Plan(draft),
            })
        },
        typed,
    );
    tell_all_ended(writer, &went.before);
    let last = last.into_inner();
    Ok(match (went.this, last) {
        (Err(why), _) => return Err(why),
        (Ok(Planned::Refused(_)), Some(Err(why))) => Err(why),
        (Ok(Planned::Refused(why)), _) => Err(not_written(NotWritten::Refused(why))),
        (Ok(Planned::Plan(mut ended)), Some(Ok(came))) => {
            if let Some(ended) = &mut ended {
                // What it did without the caller tells in words of its own.
                let without = std::mem::take(&mut ended.left);
                tell_left(ended);
                ended.left = [went.left, without].concat();
                if tell_hooks(ended) {
                    crate::exit_status::something_stays();
                }
                // What a tool didn't do is the caller's to tell.
                let _ = writer.told(ended);
            }
            Ok(Written {
                came,
                ended,
                goes_on: went.goes_on,
            })
        }
        (Ok(_), _) => Err(crate::untokened!(
            InternalInvariant,
            "internal: a setter answers with a plan or a refusal"
        )),
    })
}

/// [`written`] with the ledgers of the projects at `dirs` claimed for this plan
/// alone, and no longer once tools run.
pub(crate) fn written_holding<'d, T>(
    (root, vcs): (WeaveRoot, &dyn Vcs),
    dirs: impl IntoIterator<Item = &'d Path>,
    typed: &Typed,
    look: &dyn Fn(&Snapshot<'_>, &mut Draft<Commit>) -> anyhow::Result<T>,
) -> anyhow::Result<Written<T>> {
    let ledgers = LedgerHeld::from_now(dirs)?;
    let is_lost = || ledgers.is_lost();
    let writer = Writer {
        stopped: &is_lost,
        ..crate::open_entries::writer(root, vcs, &ledgers)
    };
    written(&writer, typed, look).map_err(|why| ledgers.why_stopped(why))
}

/// What a project declares, as a setter is asked of it.
pub(crate) struct Listed<'a, 's> {
    pub(crate) declared: Declared,
    project: &'a ProjectAt<'a>,
    pub(crate) asking: &'a Snapshot<'s>,
    from: Texts,
    recorded: BTreeMap<String, Recorded>,
}

impl Listed<'_, '_> {
    /// What this look has read beside the snapshot.
    pub(crate) fn views(&self) -> &Rc<Views> {
        &self.project.views
    }

    fn lock_texts(&self) -> anyhow::Result<Texts> {
        let recorded = &self.recorded[LockFile::FILE_NAME];
        (self.project).texts_with(self.asking, LockFile::FILE_NAME, recorded)
    }

    /// `rwv.lock` as the file has it.
    pub(crate) fn lock(&self) -> anyhow::Result<Option<LockFile>> {
        let text = self.lock_texts()?.file;
        let text = text.as_deref().map(as_text).transpose()?;
        crate::lock::lock_held(text, &self.project.at.0, LockSite::Checkout)
    }

    /// The manifest that is marked for commit, `None` where it does not read.
    pub(crate) fn staged(&self) -> Option<Manifest> {
        let text = as_text(self.from.staged.as_ref()?).ok()?;
        Manifest::edit_text(text, |_| {}).ok().map(|(_, read)| read)
    }

    fn file(&self) -> &Vec<u8> {
        self.from.file.as_ref().expect("a manifest was read of it")
    }

    /// Whether the file no longer has what `edit` made of it.
    fn is_overtaken(&self, edit: &Edit<'_>) -> anyhow::Result<bool> {
        let (_, then) = edit.of(self.file())?;
        Ok(!then.declares_same(&self.declared.file))
    }
}

impl Edit<'_> {
    fn of(&self, text: &[u8]) -> anyhow::Result<(Vec<u8>, Manifest)> {
        let (text, then) = Manifest::edit_text(as_text(text)?, |it| (self.makes)(it))?;
        Ok((text.into_bytes(), then))
    }
}

/// A project's part of a plan, up to whether it is committed in it.
struct Turning {
    beside: Beside,
    message: String,
    notes: Vec<Annotation>,
    file: Manifest,
    carries_more: bool,
    came: Option<Came>,
}

/// Ask `setter` once of all the projects, and put into the draft what comes of
/// it. Where one of them waits for a tool none is committed, and where one was
/// overtaken as its tools ran none is touched.
fn set_each<'v>(
    each: &[ProjectAt<'_>],
    asking: &Snapshot<'_>,
    draft: &mut Draft<Commit>,
    setter: &SetterOfEach<'_, 'v>,
    steps: &[Step<'_>],
) -> anyhow::Result<Vec<Look<'v>>> {
    let listed = each.iter().map(|project| project.listed(asking, true));
    let listed: Vec<Listed<'_, '_>> = listed.collect::<anyhow::Result<_>>()?;
    let made: Option<Vec<&Edit<'_>>> = steps
        .iter()
        .map(|step| step.after_tools().map(|(_, edit)| edit))
        .collect();
    let mut asked = match &made {
        Some(_) => Vec::new(),
        None => setter(&listed)?,
    };
    let edits = made.unwrap_or_else(|| asked.iter().collect());
    let says: Vec<String> = edits.iter().map(|edit| edit.says.clone()).collect();
    if steps[0].after_tools().is_some() {
        let overtaken = listed.iter().zip(&edits);
        let overtaken = overtaken.map(|(listed, edit)| listed.is_overtaken(edit));
        let overtaken: Vec<bool> = overtaken.collect::<anyhow::Result<_>>()?;
        if overtaken.contains(&true) {
            let looks = listed.into_iter().zip(says).zip(overtaken);
            let looks = looks.map(|((listed, says), is_overtaken)| Look {
                edit: None,
                says,
                comes: Comes::Nothing,
                behind: listed.project.behind.clone(),
                on_no_branch: false,
                file: listed.declared.file,
                beside: Beside::default(),
                is_overtaken,
                carries_more: false,
                came: None,
                hands_on: None,
            });
            return Ok(looks.collect());
        }
    }
    let mut turning = Vec::new();
    for ((listed, edit), step) in listed.iter().zip(&edits).zip(steps) {
        turning.push(listed.project.turning(draft, listed, edit, step)?);
    }
    let waits = turning.iter().any(|it| !it.beside.to_run.is_empty());
    let files_alone = waits || matches!(steps[0], Step::NotCommitted(..));
    let mut looks = Vec::new();
    for ((turning, project), says) in turning.into_iter().zip(each).zip(says) {
        looks.push(project.turned(draft, turning, says, files_alone)?);
    }
    if waits {
        let edits = asked.drain(..).zip(each);
        for (look, (edit, project)) in looks.iter_mut().zip(edits) {
            look.edit = Some(edit);
            look.hands_on = project.hands_on();
        }
    }
    Ok(looks)
}

impl ProjectAt<'_> {
    /// The committed manifest is read only where the run `commits`.
    fn listed<'a, 's>(
        &'a self,
        asking: &'a Snapshot<'s>,
        commits: bool,
    ) -> anyhow::Result<Listed<'a, 's>> {
        let both = [Manifest::FILE_NAME, LockFile::FILE_NAME].map(str::to_owned);
        let recorded = self.recorded(&both)?;
        let from = self.texts_with(asking, Manifest::FILE_NAME, &recorded[Manifest::FILE_NAME])?;
        let file = self.at.0.join(Manifest::FILE_NAME);
        let load = || format!("failed to load manifest at {}", file.display());
        let Some(text) = &from.file else {
            let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
            return Err(anyhow::Error::new(missing)
                .context(format!("failed to read {}", file.display()))
                .context(load()));
        };
        let read = Manifest::read_at(&file, as_text(text)?).with_context(load)?;
        let committed = from.committed.as_deref().filter(|_| commits);
        let committed = committed.map(|text| {
            let read = Manifest::at_commit(as_text(text)?, &self.at.0, &self.tip);
            read.with_context(|| {
                format!(
                    "the committed {name} does not parse, and the one in the file does: commit \
                     your {name} first, and run this again",
                    name = Manifest::FILE_NAME
                )
            })
        });
        let declared = Declared {
            committed: committed.transpose()?,
            file: read,
        };
        Ok(Listed {
            declared,
            project: self,
            asking,
            from,
            recorded,
        })
    }

    fn turning(
        &self,
        draft: &mut Draft<Commit>,
        listed: &Listed<'_, '_>,
        edit: &Edit<'_>,
        step: &Step<'_>,
    ) -> anyhow::Result<Turning> {
        let Listed {
            declared,
            asking,
            from,
            ..
        } = listed;
        let after_tools = step.after_tools();
        let (new, committed_then) = edit.of(from.committed.as_ref().unwrap_or(listed.file()))?;
        let (file_then, on_disk_then) = edit.of(listed.file())?;
        let carries = edit.carries.as_ref().filter(|_| after_tools.is_none());
        let carries_more = carries.is_some();
        let came = carries.map(|carries| carries(asking, draft, &on_disk_then));
        let came = came.transpose()?.flatten();
        if !matches!(step, Step::Alone) {
            crate::activate::refuse_what_no_tool_reads(self.root, self.project, &on_disk_then)?;
        }
        let mut marked_unread = Vec::new();
        let staged = match &from.staged {
            staged if *staged == from.committed => Some(new.clone()),
            Some(staged) => Some(edit.of(staged).map_or_else(
                |_| {
                    marked_unread.push(self.marked_unread(Manifest::FILE_NAME));
                    staged.clone()
                },
                |(text, _)| text,
            )),
            None => None,
        };
        let to = InEach {
            committed: Some(new),
            staged,
            file: Some(file_then),
        };
        let was = declared.committed.as_ref().unwrap_or(&declared.file);
        let lock = edit.locks.as_ref();
        let lock = lock.map(|edit| self.relocked(listed.lock_texts()?, BrokenLock::Refuses, edit));
        let lock = lock.transpose()?;
        let notes = lock.as_ref().map(|lock| lock.repins(&edit.naming));
        let (lock, written) = match lock {
            Some(it) => {
                let unread = it.is_marked_unread;
                let unread = unread.then(|| self.marked_unread(LockFile::FILE_NAME));
                marked_unread.extend(unread);
                (Some(it.turn), it.written)
            }
            None => (None, None),
        };
        let coming = edit.coming.clone().filter(|_| after_tools.is_none());
        let session = &WorkspaceSession::new(self.root).once_come(coming);
        let manifests = [was, &committed_then, &on_disk_then];
        let mut beside = self.beside(asking, draft, session, manifests, step, written)?;
        beside.authored.left.extend(marked_unread);
        let turns = &mut beside.authored.turns;
        turns.insert(
            0,
            Turn::new(Manifest::FILE_NAME.to_owned(), from.clone(), to),
        );
        turns.extend(lock.filter(|lock| lock.from != lock.to));
        Ok(Turning {
            beside,
            message: edit.message.clone(),
            notes: notes.unwrap_or_default(),
            file: on_disk_then,
            carries_more,
            came,
        })
    }

    fn turned<'v>(
        &self,
        draft: &mut Draft<Commit>,
        turning: Turning,
        says: String,
        files_alone: bool,
    ) -> anyhow::Result<Look<'v>> {
        let Turning {
            mut beside,
            message,
            notes,
            file,
            carries_more,
            came,
        } = turning;
        if files_alone {
            let all = std::mem::take(&mut beside.authored.turns).into_iter();
            beside.authored.turns = all.map(Turn::of_the_file).collect();
            beside.authored.below = BTreeMap::new();
        }
        let turns = &beside.authored.turns;
        let message = message + &beside.authored.untracked_lines();
        let message = self.keeps.annotated(&message, &notes);
        let comes = self.turns(draft, turns, &beside.authored.below, message)?;
        Ok(Look {
            edit: None,
            says,
            comes,
            behind: self.behind.clone(),
            on_no_branch: matches!(self.head, HeadAt::Lone(_)),
            file,
            beside,
            is_overtaken: false,
            carries_more,
            came,
            hands_on: None,
        })
    }

    fn marked_unread(&self, name: &str) -> String {
        let label = self.label();
        format!(
            "core: {label}: what is marked for commit of {name} does not parse, so it stays \
             without this change: mend it, or mark {name} as it is in the file"
        )
    }

    /// What the integrations write, the links at the root and the ledger, where
    /// `was` comes to the manifest that is `committed` and to the one in the
    /// `file`.
    fn beside(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        session: &WorkspaceSession,
        [was, committed, file]: [&Manifest; 3],
        step: &Step<'_>,
        lock: Option<lock::Written>,
    ) -> anyhow::Result<Beside> {
        let members = &InOneLook::new(asking);
        let to =
            |then| ProjectFiles::new(self.vcs, session, self.project, was, then).reading(members);
        let (in_commit, on_disk) = (to(committed), to(file));
        let missing = missing_members(on_disk.on_the_disk(), file.iter_entries());
        let lacks_a_member = !missing.is_empty();
        let files = [&in_commit, &on_disk];
        let mut authored = self.authored(
            asking,
            draft,
            session,
            files,
            [was, file],
            lacks_a_member,
            None,
        )?;
        authored.lock = lock;
        if let Some((ran, _)) = step.after_tools() {
            self.takes_locks(asking, files, ran, &mut authored)?;
        }
        if !matches!(step, Step::Alone) {
            self.newly_shown(asking, session, [was, committed], &mut authored)?;
        }
        authored.old_locks = self.old_locks(&in_commit, &authored)?;
        self.tells_to_commit(&mut authored);
        if lacks_a_member {
            let stays = left_without(self.root, &missing);
            authored
                .left
                .push(format!("core: each managed file is {stays}"));
            if !authored.off.goes.is_empty() {
                self.notes(asking, draft, &on_disk, &authored, None)?;
            } else if let Some(lock) = &authored.lock {
                self.notes_lock_alone(asking, draft, lock)?;
            }
            return Ok(Beside {
                authored,
                lacks_a_member,
                ..Beside::default()
            });
        }
        let links = self.links(asking, draft, session, file, &authored)?;
        let root_shows_another = links.is_none();
        let to_run = match (step, &links) {
            (Step::BeforeTools(tools), Some(links)) => {
                let as_committed = to(was);
                let leaves = |integration: &str, run: &_, authored: &_| {
                    let files = [&as_committed, &on_disk];
                    self.leaves_as_it_is(files, integration, run, links, authored)
                };
                let tools = (*tools, Some(&leaves as &Leaves<'_>));
                self.runs_tools(asking, draft, &on_disk, tools, links, &mut authored)?
            }
            _ => Vec::new(),
        };
        let kept = authored.kept_before_tools.take();
        authored.told.extend(kept);
        let surfaced = links.map(|links| {
            authored.takes_said(&links);
            links.recorded
        });
        self.notes(asking, draft, &on_disk, &authored, surfaced.as_ref())?;
        Ok(Beside {
            authored,
            lacks_a_member,
            root_shows_another,
            to_run,
            ..Beside::default()
        })
    }

    fn old_locks(
        &self,
        in_commit: &ProjectFiles<'_>,
        authored: &Authored,
    ) -> anyhow::Result<OldLocks> {
        let new = [&authored.parts, &authored.go_in];
        let is_committed = |lock: &str| self.in_tip.contains_key(&TreePath::of_text(lock));
        manifest_commit::old_locks(self.vcs, in_commit, self.root, new, &is_committed)
    }
}

fn as_text(text: &[u8]) -> anyhow::Result<&str> {
    std::str::from_utf8(text).context("it is no text")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{RepoPath, Role, SubmoduleRecursion};
    use crate::owned_state::LedgerClaim;
    use crate::plan::{Bytes, Content, FileAt};
    use crate::refusal::RefusalKind;
    use crate::vcs::{
        BackupName, BackupRestore, CheckoutView, CommitId, InTheMiddle, Keeps, Paths, Stands,
        ToRestore, TreeId, VcsError,
    };
    use crate::whose::change::{PathAt, StoreAt};
    use crate::whose::regions;
    use crate::writer::effects::Unwatched;
    use crate::writer::on_disk::sample::git;
    use std::cell::Cell;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::PathBuf;

    const LIB: &str = "github/acme/lib";
    const LIB_URL: &str = "https://example.invalid/acme/lib.git";
    const SKIPS: &str = "recurse-submodules = false\n";

    struct Weave {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        project: PathBuf,
    }

    fn manifest(comment: &str, setting: &str) -> String {
        format!(
            "history = \"linear\"\n# {comment}\n\n[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \
             \"{LIB_URL}\"\nbranch = \"main\"\nrole = \"owned\"\n{setting}"
        )
    }

    impl Weave {
        fn made() -> Self {
            let tmp = crate::tempdir().unwrap();
            let root = tmp.path().join("ws");
            let project = root.join("projects/demo");
            std::fs::create_dir_all(&project).unwrap();
            std::fs::write(root.join(".rwv-active"), "demo\n").unwrap();
            let weave = Self {
                _tmp: tmp,
                root,
                project,
            };
            weave.git(&["init", "-q", "-b", "main"]);
            weave.git(&["config", "user.name", "t"]);
            weave.git(&["config", "user.email", "t@t"]);
            weave.write("README", "old\n");
            weave.write(Manifest::FILE_NAME, &manifest("as committed", ""));
            weave.commit("a project");
            weave
        }

        fn git(&self, args: &[&str]) -> String {
            git(&self.project, args)
        }

        fn write(&self, path: &str, text: &str) {
            std::fs::write(self.project.join(path), text).unwrap();
        }

        fn commit(&self, message: &str) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", message]);
        }

        fn hook(&self, name: &str, script: &str) {
            let hook = self.project.join(".git/hooks").join(name);
            std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
            crate::write_executable(&hook, format!("#!/bin/sh\n{script}\n"));
        }

        /// The branch is led to a commit with `texts`, and no file or mark here
        /// comes along.
        fn moved_from_elsewhere(&self, texts: &[(&str, &str)]) {
            let other = self.root.join("other");
            self.git(&["worktree", "add", "-q", "--detach", path(&other)]);
            for (path, text) in texts {
                std::fs::write(other.join(path), text).unwrap();
            }
            git(&other, &["add", "-A"]);
            git(&other, &["commit", "-q", "-m", "elsewhere"]);
            let tip = git(&other, &["rev-parse", "HEAD"]);
            self.git(&["worktree", "remove", path(&other)]);
            self.git(&["update-ref", "refs/heads/main", &tip]);
        }

        fn stands(&self, path: &str) -> [String; 3] {
            let recorded = |of: &str| self.git(&["show", &format!("{of}:{path}")]) + "\n";
            let file = std::fs::read_to_string(self.project.join(path)).unwrap();
            [recorded("HEAD"), recorded(""), file]
        }

        fn commits(&self) -> usize {
            let count = self.git(&["rev-list", "--count", "HEAD"]);
            count.parse().unwrap()
        }

        fn set(&self, recurse: bool) -> anyhow::Result<()> {
            self.set_as(recurse, &|| {})
        }

        fn set_in(&self, project: &str, recurse: bool) -> anyhow::Result<()> {
            let project = ProjectName::new(project).unwrap();
            let ctx = WorkspaceContext::resolve_invocation(&self.root, Some(project)).unwrap();
            self.set_by(&ctx, recurse, &|| {})
        }

        /// `meanwhile` happens as rwv plans, after it read `rwv.toml`.
        fn set_as(&self, recurse: bool, meanwhile: &dyn Fn()) -> anyhow::Result<()> {
            let ctx = WorkspaceContext::resolve_invocation(&self.root, None).unwrap();
            self.set_by(&ctx, recurse, meanwhile)
        }

        fn set_by(
            &self,
            ctx: &WorkspaceContext,
            recurse: bool,
            meanwhile: &dyn Fn(),
        ) -> anyhow::Result<()> {
            self.set_with(ctx, recurse, meanwhile, crate::git::kept_texts())
        }

        fn set_with(
            &self,
            ctx: &WorkspaceContext,
            recurse: bool,
            meanwhile: &dyn Fn(),
            keeps: &dyn KeepsTexts,
        ) -> anyhow::Result<()> {
            let lib = RepoPath::new(LIB).unwrap();
            let typed = ("a setter", [].as_slice());
            set_keeping(ctx, typed, keeps, &|_| {
                meanwhile();
                let lib = lib.clone();
                Ok(Edit {
                    makes: Box::new(move |manifest| {
                        let mut entry = manifest.get_entry(&lib).cloned().unwrap();
                        entry.recurse_submodules = SubmoduleRecursion::from(recurse);
                        manifest.insert_repo(lib.clone(), entry);
                    }),
                    message: format!("recurse {recurse}"),
                    ..Edit::default()
                })
            })
            .map(|_| ())
        }
    }

    fn path(of: &Path) -> &str {
        of.to_str().unwrap()
    }

    #[test]
    fn the_commit_has_the_change_alone_and_each_edit_stays_where_it_was() {
        let as_is = "as committed";
        for (staged, file) in [
            (as_is, as_is),
            (as_is, "by hand"),
            ("by hand", "by hand"),
            ("by hand", as_is),
            ("by hand", "by hand, again"),
        ] {
            let weave = Weave::made();
            weave.write(Manifest::FILE_NAME, &manifest(staged, ""));
            weave.git(&["add", Manifest::FILE_NAME]);
            weave.write(Manifest::FILE_NAME, &manifest(file, ""));

            weave.set(false).unwrap();

            let with = |comment| manifest(comment, SKIPS);
            assert_eq!(
                weave.stands(Manifest::FILE_NAME),
                [with(as_is), with(staged), with(file)],
                "staged {staged:?}, in the file {file:?}"
            );
            assert_eq!(weave.commits(), 2);
            assert_eq!(weave.git(&["log", "-1", "--format=%B"]), "recurse false");
            let clean = staged == as_is && file == as_is;
            assert_eq!(weave.git(&["status", "--porcelain"]).is_empty(), clean);
        }
    }

    #[test]
    fn a_value_typed_by_hand_gives_way_and_no_commit_is_made() {
        let weave = Weave::made();
        weave.write(Manifest::FILE_NAME, &manifest("by hand", SKIPS));

        weave.set(true).unwrap();

        let as_committed = manifest("as committed", "");
        assert_eq!(
            weave.stands(Manifest::FILE_NAME),
            [as_committed.clone(), as_committed, manifest("by hand", "")]
        );
        assert_eq!(weave.commits(), 1);
    }

    #[test]
    fn nothing_is_written_where_every_text_has_the_value() {
        let weave = Weave::made();
        let before = weave.git(&["rev-parse", "HEAD"]);

        weave.set(true).unwrap();

        assert_eq!(weave.git(&["rev-parse", "HEAD"]), before);
        assert_eq!(weave.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn a_project_on_no_branch_takes_the_commit_and_its_branches_stay() {
        let weave = Weave::made();
        weave.git(&["checkout", "-q", "--detach"]);
        let main = weave.git(&["rev-parse", "main"]);

        weave.set(false).unwrap();

        assert_eq!(
            weave.git(&["rev-parse", "main", "HEAD~1"]),
            format!("{main}\n{main}")
        );
        assert_eq!(weave.git(&["branch", "--show-current"]), "");
        assert_eq!(weave.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn files_that_a_move_of_the_branch_left_behind_come_along() {
        for (recurse, commits, setting) in [(false, 3, SKIPS), (true, 2, "")] {
            let weave = Weave::made();
            let moved = manifest("moved", "");
            weave.moved_from_elsewhere(&[("README", "new\n"), (Manifest::FILE_NAME, &moved)]);
            weave.write("own", "untracked\n");

            weave.set(recurse).unwrap();

            let new = "new\n".to_owned();
            for (path, is) in [
                ("README", new),
                (Manifest::FILE_NAME, manifest("moved", setting)),
            ] {
                let [committed, staged, file] = weave.stands(path);
                assert_eq!([committed, staged], [is.clone(), is]);
                let as_the_vcs_writes_it = ["cat-file", "--filters", &format!("HEAD:{path}")];
                assert_eq!(file.trim_end(), weave.git(&as_the_vcs_writes_it));
            }
            assert_eq!(weave.commits(), commits);
            assert_eq!(weave.git(&["status", "--porcelain"]), "?? own");
        }
    }

    #[test]
    fn a_file_that_is_new_already_and_only_marked_as_old_comes_along() {
        for (recurse, setting) in [(false, SKIPS), (true, "")] {
            let weave = Weave::made();
            let moved = manifest("moved", "");
            weave.moved_from_elsewhere(&[("README", "new\n"), (Manifest::FILE_NAME, &moved)]);
            weave.write("README", "new\n");
            weave.write(Manifest::FILE_NAME, &moved);

            weave.set(recurse).unwrap();

            let is = manifest("moved", setting);
            assert_eq!(
                weave.stands(Manifest::FILE_NAME),
                [is.clone(), is.clone(), is]
            );
            assert_eq!(weave.git(&["status", "--porcelain"]), "");
        }
    }

    #[test]
    fn a_file_both_moved_and_edited_refuses_and_nothing_is_written() {
        let weave = Weave::made();
        weave.moved_from_elsewhere(&[("README", "new\n")]);
        weave.write("README", "by hand\n");
        let before = (weave.stands("README"), weave.stands(Manifest::FILE_NAME));

        let refused = weave.set(false).unwrap_err();

        assert!(format!("{refused:#}").contains("README"), "{refused:#}");
        let after = (weave.stands("README"), weave.stands(Manifest::FILE_NAME));
        assert_eq!(after, before);
    }

    #[test]
    fn what_a_person_saves_as_rwv_plans_is_in_the_file_afterwards() {
        let weave = Weave::made();
        let looks = Cell::new(0);

        weave
            .set_as(false, &|| {
                looks.set(looks.get() + 1);
                if looks.get() == 1 {
                    weave.write(Manifest::FILE_NAME, &manifest("just saved", ""));
                }
            })
            .unwrap();

        assert_eq!(looks.get(), 2);
        let [committed, _, file] = weave.stands(Manifest::FILE_NAME);
        assert_eq!(committed, manifest("as committed", SKIPS));
        assert_eq!(file, manifest("just saved", SKIPS));
        assert_eq!(weave.commits(), 2);
    }

    #[test]
    fn a_lock_that_comes_into_conflict_as_rwv_plans_refuses_where_it_looks_again() {
        let weave = Weave::made();
        let lock_on = |branch: &[&str], text: &str| {
            weave.git(branch);
            weave.write("rwv.lock", text);
            weave.commit(text);
        };
        lock_on(&["checkout", "-q", "-b", "theirs"], "theirs\n");
        lock_on(&["checkout", "-q", "main"], "ours\n");
        let looks = Cell::new(0);
        let meanwhile = || {
            looks.set(looks.get() + 1);
            let mut merge = crate::git::git_command_in_test();
            merge.args(["merge", "-q", "theirs"]);
            assert!(!merge
                .current_dir(&weave.project)
                .status()
                .unwrap()
                .success());
            weave.write(Manifest::FILE_NAME, &manifest("just saved", ""));
        };

        let refused = weave.set_as(false, &meanwhile).unwrap_err();

        let refused = format!("{refused:#}");
        assert!(refused.contains("lock unresolved"), "{refused}");
        assert_eq!(looks.get(), 1);
        let file = std::fs::read_to_string(weave.project.join(Manifest::FILE_NAME)).unwrap();
        assert_eq!(file, manifest("just saved", ""));
        assert_eq!(weave.commits(), 2);
        assert_eq!(open_entries(&weave.root), 0);
    }

    #[test]
    fn a_hook_that_rewrites_a_file_a_person_has_edited_refuses_the_change() {
        let weave = Weave::made();
        weave.write(Manifest::FILE_NAME, &manifest("by hand", ""));
        weave.hook(
            "pre-commit",
            "echo '# by a hook' >> rwv.toml && git add rwv.toml",
        );
        let before = weave.stands(Manifest::FILE_NAME);

        let refused = weave.set(false).unwrap_err();

        assert!(format!("{refused:#}").contains("rwv.toml"), "{refused:#}");
        assert_eq!(weave.stands(Manifest::FILE_NAME), before);
        assert_eq!(weave.commits(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_manifest_made_executable_and_not_committed_is_named_and_nothing_is_written() {
        use std::os::unix::fs::PermissionsExt;
        let weave = Weave::made();
        let file = weave.project.join(Manifest::FILE_NAME);
        std::fs::set_permissions(&file, PermissionsExt::from_mode(0o755)).unwrap();
        let before = weave.stands(Manifest::FILE_NAME);

        let refused = weave.set(false).unwrap_err();

        assert!(format!("{refused:#}").contains("rwv.toml"), "{refused:#}");
        assert_eq!(weave.stands(Manifest::FILE_NAME), before);
        assert_eq!(weave.commits(), 1);
        let mode = file.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    #[test]
    fn what_a_hook_adds_goes_in_where_nobody_has_an_edit() {
        let weave = Weave::made();
        weave.hook(
            "pre-commit",
            "echo '# by a hook' >> rwv.toml && git add rwv.toml",
        );

        weave.set(false).unwrap();

        let is = manifest("as committed", SKIPS) + "# by a hook\n";
        assert_eq!(
            weave.stands(Manifest::FILE_NAME),
            [is.clone(), is.clone(), is]
        );
    }

    #[test]
    fn a_marked_text_that_does_not_read_stays_marked() {
        let weave = Weave::made();
        weave.write(Manifest::FILE_NAME, "history =\n");
        weave.git(&["add", Manifest::FILE_NAME]);
        weave.write(Manifest::FILE_NAME, &manifest("as committed", ""));

        weave.set(false).unwrap();

        let is = manifest("as committed", SKIPS);
        assert_eq!(
            weave.stands(Manifest::FILE_NAME),
            [is.clone(), "history =\n".to_owned(), is]
        );
    }

    #[test]
    fn a_manifest_mended_by_hand_over_a_committed_one_that_does_not_read_is_to_be_committed_first()
    {
        let weave = Weave::made();
        weave.write(Manifest::FILE_NAME, "history =\n");
        weave.commit("broken");
        weave.write(Manifest::FILE_NAME, &manifest("mended", ""));
        let before = weave.stands(Manifest::FILE_NAME);

        let refused = format!("{:#}", weave.set(false).unwrap_err());

        assert!(refused.contains("commit your rwv.toml first"), "{refused}");
        assert_eq!(weave.stands(Manifest::FILE_NAME), before);
    }

    #[test]
    fn a_value_marked_by_hand_beside_an_edit_gives_way_and_the_edit_stays() {
        let weave = Weave::made();
        weave.write(Manifest::FILE_NAME, &manifest("as committed", SKIPS));
        weave.git(&["add", Manifest::FILE_NAME]);
        weave.write(Manifest::FILE_NAME, &manifest("by hand", SKIPS));

        weave.set(true).unwrap();

        let is = |comment| manifest(comment, "");
        assert_eq!(
            weave.stands(Manifest::FILE_NAME),
            [is("as committed"), is("as committed"), is("by hand")]
        );
        assert_eq!(weave.commits(), 1);
    }

    #[test]
    fn a_project_without_a_commit_is_refused() {
        let weave = Weave::made();
        weave.git(&["checkout", "-q", "--orphan", "new"]);
        let file = || std::fs::read_to_string(weave.project.join(Manifest::FILE_NAME)).unwrap();
        let before = file();

        let refused = weave.set(false).unwrap_err();

        let kind = crate::refusal::kind_of(&refused);
        assert_eq!(kind, Some(RefusalKind::RepoWithoutCommits), "{refused:#}");
        assert_eq!(file(), before);
    }

    #[test]
    fn a_manifest_never_committed_goes_in_whole() {
        let weave = Weave::made();
        weave.git(&["rm", "-q", "--cached", Manifest::FILE_NAME]);
        weave.git(&["commit", "-q", "-m", "without it"]);

        weave.set(false).unwrap();

        let is = manifest("as committed", SKIPS);
        assert_eq!(
            weave.stands(Manifest::FILE_NAME),
            [is.clone(), is.clone(), is]
        );
    }

    #[test]
    fn a_manifest_that_is_only_intended_for_adding_goes_in_whole_and_stays_so_in_the_index() {
        let weave = Weave::made();
        weave.git(&["rm", "-q", "--cached", Manifest::FILE_NAME]);
        weave.git(&["commit", "-q", "-m", "without it"]);
        weave.git(&["add", "-N", Manifest::FILE_NAME]);

        weave.set(false).unwrap();

        let is = manifest("as committed", SKIPS);
        assert_eq!(
            weave.stands(Manifest::FILE_NAME),
            [is.clone(), is.clone(), is]
        );
    }

    #[test]
    fn what_another_verb_notes_in_the_ledger_meanwhile_stands_beside_what_a_setter_notes() {
        struct Another<'a>(&'a Path, std::sync::mpsc::Receiver<()>);
        impl Another<'_> {
            fn notes(self) {
                LedgerClaim::hold(self.0, |claim| {
                    let read = crate::owned_state::ledger_path(self.0).read_to_string()?;
                    let _ = self.1.recv_timeout(std::time::Duration::from_secs(2));
                    let mut notes: serde_json::Value = serde_json::from_str(&read)?;
                    notes["surfaced-links"] = serde_json::json!(["one", "theirs"]);
                    let _ = claim;
                    std::fs::write(self.0.join(".rwv-owned-digests"), notes.to_string())?;
                    Ok(())
                })
                .unwrap();
            }
        }
        let weave = Weave::with_a_link();
        weave.write(Manifest::FILE_NAME, &with_static("\"one\", \"two\""));
        let target = Path::new("projects/demo/theirs");
        weave.write("theirs", "");
        let kind = crate::symlink::LinkTarget::on_disk(&weave.project.join("theirs"));
        crate::symlink::create(target, &weave.root.join("theirs"), kind).unwrap();

        std::thread::scope(|threads| {
            let (done, is_done) = std::sync::mpsc::channel();
            let another = Another(&weave.project, is_done);
            threads.spawn(move || another.notes());
            let claim = weave
                .project
                .join(crate::owned_state::OWNED_DIGESTS_CLAIM_FILE);
            while !claim.exists() {
                std::thread::yield_now();
            }
            weave.set(false).unwrap();
            let _ = done.send(());
        });

        assert_eq!(weave.leads("two").as_deref(), Some("projects/demo/two"));
        assert!(weave.recorded().contains(&"two".to_owned()));
    }

    #[test]
    fn a_hook_can_run_a_verb_that_writes_the_ledger() {
        let weave = Weave::made();
        let claim = weave
            .project
            .join(crate::owned_state::OWNED_DIGESTS_CLAIM_FILE);
        let claim = path(&claim);
        weave.hook(
            "pre-commit",
            &format!("for i in 1 2 3 4 5; do [ -e '{claim}' ] || exit 0; sleep 0.2; done; exit 1"),
        );

        weave.set(false).unwrap();

        assert_eq!(weave.commits(), 2);
    }

    #[test]
    fn a_ledger_that_cant_be_claimed_again_after_the_hooks_keeps_all_from_being_written() {
        for notes_something in [true, false] {
            let weave = Weave::with_a_link();
            if notes_something {
                weave.write(Manifest::FILE_NAME, &with_static("\"one\", \"two\""));
            }
            let claim = crate::owned_state::OWNED_DIGESTS_CLAIM_FILE;
            let claim = weave.project.join(claim);
            weave.hook("pre-commit", &format!("mkdir '{}'", path(&claim)));
            let stood = (weave.stands(Manifest::FILE_NAME), weave.recorded());

            let refused = weave.set(false).unwrap_err();

            let refused = format!("{refused:#}");
            assert!(refused.contains("owned-digest ledger"), "{refused}");
            let stands = (weave.stands(Manifest::FILE_NAME), weave.recorded());
            assert_eq!(stands, stood);
            assert_eq!(weave.leads("two"), None);
            assert_eq!(open_entries(&weave.root), 0);
        }
    }

    fn open_entries(root: &Path) -> usize {
        let entries = std::fs::read_dir(root.join(".rwv-entries"));
        let names = entries.into_iter().flatten().flatten();
        let names = names.filter(|entry| entry.path().extension().is_some_and(|it| it == "json"));
        names.count()
    }

    /// A person's save in the midst of a look: as it asks `when`, once.
    struct SavesAs<'d> {
        when: &'static str,
        save: &'d dyn Fn(),
        is_saved: Cell<bool>,
    }

    impl<'d> SavesAs<'d> {
        fn it_asks(when: &'static str, save: &'d dyn Fn()) -> Self {
            Self {
                when,
                save,
                is_saved: Cell::new(false),
            }
        }

        fn asked(&self, what: &str) -> &'static dyn KeepsTexts {
            if what == self.when && !self.is_saved.replace(true) {
                (self.save)();
            }
            crate::git::kept_texts()
        }
    }

    impl KeepsTexts for SavesAs<'_> {
        fn keep(&self, at: &CheckoutAt, text: &[u8]) -> Result<String, VcsError> {
            self.asked("keep").keep(at, text)
        }

        fn taken_in(
            &self,
            at: &CheckoutAt,
            path: &str,
            text: &[u8],
        ) -> Result<(String, Vec<u8>), VcsError> {
            self.asked("taken_in").taken_in(at, path, text)
        }

        fn keep_tree(
            &self,
            store: &StoreAt,
            of: &CommitId,
            paths: &Paths,
        ) -> Result<TreeId, VcsError> {
            self.asked("keep_tree").keep_tree(store, of, paths)
        }

        fn keep_below(
            &self,
            at: &CheckoutAt,
            of: &CommitId,
            folders: &BTreeSet<TreePath>,
        ) -> Result<BTreeMap<TreePath, Stands>, VcsError> {
            self.asked("keep_below").keep_below(at, of, folders)
        }

        fn keep_each(
            &self,
            at: &CheckoutAt,
            paths: &BTreeSet<TreePath>,
        ) -> Result<BTreeMap<TreePath, Stands>, VcsError> {
            self.asked("keep_each").keep_each(at, paths)
        }

        fn name_each(
            &self,
            at: &CheckoutAt,
            paths: &BTreeSet<TreePath>,
        ) -> Result<BTreeMap<TreePath, Stands>, VcsError> {
            self.asked("name_each").name_each(at, paths)
        }

        fn name_as_it_stands(
            &self,
            at: &CheckoutAt,
            paths: &BTreeSet<TreePath>,
        ) -> Result<InTheMiddle, VcsError> {
            self.asked("name_as_it_stands").name_as_it_stands(at, paths)
        }

        fn keep_state(
            &self,
            at: &CheckoutAt,
            what: Keeps<'_>,
        ) -> Result<Option<(BackupName, CommitId)>, VcsError> {
            self.asked("keep_state").keep_state(at, what)
        }

        fn to_restore(
            &self,
            at: &CheckoutAt,
            seen: &CheckoutView,
            of: (&BackupName, &CommitId),
            what: &BackupRestore,
        ) -> Result<ToRestore, VcsError> {
            self.asked("to_restore").to_restore(at, seen, of, what)
        }

        fn passes_over(&self, at: &CheckoutAt, path: &str) -> Result<bool, VcsError> {
            self.asked("passes_over").passes_over(at, path)
        }

        fn annotated(&self, message: &str, notes: &[Annotation]) -> String {
            crate::git::kept_texts().annotated(message, notes)
        }
    }

    impl Weave {
        fn set_while(&self, saves: &SavesAs<'_>) {
            let ctx = WorkspaceContext::resolve_invocation(&self.root, None).unwrap();
            self.set_with(&ctx, false, &|| {}, saves).unwrap();
            assert!(saves.is_saved.get());
        }
    }

    #[test]
    fn a_setting_a_person_adds_to_a_weaves_own_file_during_the_look_keeps_it_as_it_was() {
        const CONFIG: &str = ".cargo/config.toml";
        for is_tracked in [true, false] {
            let weave = Weave::made();
            let lib = weave.root.join(LIB);
            std::fs::create_dir_all(&lib).unwrap();
            let package = "[package]\nname = \"lib\"\nversion = \"0.0.0\"\n";
            std::fs::write(lib.join("Cargo.toml"), package).unwrap();
            let wrapper = "\n[integrations.cargo-workspace]\nrustc-wrapper = \"env\"\n";
            weave.write(Manifest::FILE_NAME, &(manifest("", "") + wrapper));
            weave.commit("a wrapper");
            std::fs::create_dir(weave.project.join(".cargo")).unwrap();
            let made = "[build]\n# managed by rwv\nrustc-wrapper = \"env\"\n";
            weave.write(CONFIG, made);
            if is_tracked {
                weave.commit("tracked by accident");
            }
            let theirs = format!("{made}\n[alias]\nmine = \"check\"\n");
            let save = || weave.write(CONFIG, &theirs);

            weave.set_while(&SavesAs::it_asks("keep_below", &save));

            let stands = std::fs::read_to_string(weave.project.join(CONFIG)).unwrap();
            assert!(stands.contains("mine = \"check\""), "{stands}");
            let shown = weave.git(&["status", "--porcelain", "-uall"]);
            assert!(shown.contains(CONFIG), "{shown}");
            let excluded = weave.project.join(".git/info/exclude");
            let excluded = std::fs::read_to_string(excluded).unwrap();
            assert!(!excluded.contains(CONFIG), "{excluded}");
            let tracked = weave.git(&["ls-files", CONFIG]);
            assert!(!is_tracked || tracked == CONFIG);
        }
    }

    #[test]
    fn a_members_manifest_saved_during_the_look_is_planned_from_as_it_was_saved() {
        let weave = Weave::made();
        let lib = weave.root.join(LIB);
        std::fs::create_dir_all(&lib).unwrap();
        let manifest = lib.join("package.json");
        std::fs::write(&manifest, "{\"name\": \"lib\"}\n").unwrap();
        let theirs = "{\"name\": \"lib\", \"workspaces\": [\"packages/*\"]}\n";
        let save = || std::fs::write(&manifest, theirs).unwrap();

        weave.set_while(&SavesAs::it_asks("keep_tree", &save));

        for stands in weave.stands("package.json") {
            assert!(stands.contains("github/acme/lib/packages/*"), "{stands}");
        }
    }

    #[test]
    fn a_members_manifest_that_is_made_during_the_look_is_planned_from() {
        let weave = Weave::made();
        let lib = weave.root.join(LIB);
        std::fs::create_dir_all(&lib).unwrap();
        let theirs = "{\"name\": \"lib\"}\n";
        let save = || std::fs::write(lib.join("package.json"), theirs).unwrap();

        weave.set_while(&SavesAs::it_asks("keep_tree", &save));

        for stands in weave.stands("package.json") {
            assert!(stands.contains(LIB), "{stands}");
        }
    }

    #[test]
    fn what_a_person_changes_in_a_part_that_no_setter_writes_is_never_noted_as_rwvs() {
        let weave = Weave::made();
        std::fs::create_dir_all(weave.root.join(LIB)).unwrap();
        let part =
            |member: &str| format!("[workspace]\n# managed by rwv\nmembers = [\"{member}\"]\n");
        weave.write("Cargo.toml", &part("github/acme/old"));
        let (vcs, project) = (crate::vcs::project_vcs(), ProjectName::new("demo").unwrap());
        let session = WorkspaceSession::new(&weave.root);
        let is = Manifest::from_path(&weave.project.join(Manifest::FILE_NAME)).unwrap();
        let files = ProjectFiles::new(vcs.as_ref(), &session, &project, &is, &is);
        crate::whose::notes::authored(&files, &[]).unwrap();
        let save = || weave.write("Cargo.toml", &part("github/acme/mine"));

        weave.set_while(&SavesAs::it_asks("passes_over", &save));

        let changed = regions::changed_unplanned(vcs.as_ref(), &files, &weave.root).unwrap();
        let left = changed.left.iter().map(|left| left.path().to_string());
        assert_eq!(left.collect::<Vec<_>>(), ["Cargo.toml"]);
    }

    #[test]
    fn a_text_that_is_had_after_the_judging_is_the_one_that_was_judged() {
        let weave = Weave::made();
        std::fs::create_dir_all(weave.root.join(LIB)).unwrap();
        let part = "[workspace]\n# managed by rwv\nmembers = [\"github/acme/old\"]\n";
        weave.write("Cargo.toml", part);
        let (vcs, project) = (crate::vcs::project_vcs(), ProjectName::new("demo").unwrap());
        let session = WorkspaceSession::new(&weave.root);
        let is = Manifest::from_path(&weave.project.join(Manifest::FILE_NAME)).unwrap();
        let files = ProjectFiles::new(vcs.as_ref(), &session, &project, &is, &is);
        crate::whose::notes::authored(&files, &[]).unwrap();
        let ledger = LedgerHeld::from_now([&*weave.project]).unwrap();
        let ctx = WorkspaceContext::resolve_invocation(&weave.root, None).unwrap();
        let writer = crate::open_entries::writer(ctx.weave_root(), vcs.as_ref(), &ledger);
        let asking = writer.snapshot();

        let judge = |asked: &_| regions::changed(asked, vcs.as_ref(), &files, &weave.root);
        let changed = asking.judged(&judge).unwrap();
        weave.write("Cargo.toml", &part.replace("old", "mine"));

        assert!(changed.left.is_empty());
        let file = PathAt::new(files.at(), "Cargo.toml");
        let text = asking.content_of(&FileAt::InCheckout(file)).unwrap();
        assert_eq!(text, Some(Content::Text(Bytes(part.into()))));
    }

    #[test]
    fn of_a_file_that_is_a_link_the_older_note_stays() {
        const FILE: &str = "Cargo.toml";
        let weave = Weave::made();
        let lib = weave.root.join(LIB);
        std::fs::create_dir_all(&lib).unwrap();
        let package = "[package]\nname = \"lib\"\nversion = \"0.0.0\"\n";
        std::fs::write(lib.join(FILE), package).unwrap();
        weave.set(false).unwrap();
        let file = weave.project.join(FILE);
        let as_rwv_writes_it = std::fs::read_to_string(&file).unwrap();
        let older = as_rwv_writes_it.replace(LIB, "github/acme/old");
        assert_ne!(older, as_rwv_writes_it);
        weave.write(FILE, &older);
        let (vcs, project) = (crate::vcs::project_vcs(), ProjectName::new("demo").unwrap());
        let session = WorkspaceSession::new(&weave.root);
        let is = Manifest::from_path(&weave.project.join(Manifest::FILE_NAME)).unwrap();
        let files = ProjectFiles::new(vcs.as_ref(), &session, &project, &is, &is);
        crate::whose::notes::authored(&files, &[]).unwrap();
        let theirs = weave.root.join("theirs.toml");
        std::fs::write(&theirs, &as_rwv_writes_it).unwrap();
        std::fs::remove_file(&file).unwrap();
        crate::symlink::create(&theirs, &file, crate::symlink::LinkTarget::File).unwrap();
        weave.commit("a link");
        let noted = || {
            let ledger = crate::owned_state::ledger_path(&weave.project);
            let ledger = ledger.read_to_string().unwrap();
            let ledger: serde_json::Value = serde_json::from_str(&ledger).unwrap();
            ledger["last-wrote"]["regions"][FILE].clone()
        };
        let before = noted();
        assert!(before.is_object(), "{before}");

        weave.set(true).unwrap();

        assert_eq!(noted(), before);
    }

    #[test]
    fn a_link_whose_file_is_gone_goes_and_no_record_has_it() {
        let weave = Weave::with_a_link();
        assert_eq!(weave.leads("one").as_deref(), Some("projects/demo/one"));
        std::fs::remove_file(weave.project.join("one")).unwrap();

        weave.set(false).unwrap();

        assert_eq!(weave.leads("one"), None);
        assert_eq!(weave.recorded(), [""; 0]);
    }

    fn with_static(files: &str) -> String {
        manifest("as committed", "")
            + &format!("\n[integrations.vscode-workspace]\nenabled = false\n\n[integrations.static-files]\nenabled = true\nfiles = [{files}]\n")
    }

    impl Weave {
        /// It has `one` and `two`, and the root shows `one` by a link of rwv's.
        fn with_a_link() -> Self {
            let weave = Self::made();
            std::fs::create_dir_all(weave.root.join(LIB)).unwrap();
            weave.write("one", "1\n");
            weave.write("two", "2\n");
            weave.write(Manifest::FILE_NAME, &with_static("\"one\""));
            weave.commit("static files");
            weave.set(true).unwrap();
            weave
        }

        fn leads(&self, name: &str) -> Option<String> {
            let to = std::fs::read_link(self.root.join(name)).ok()?;
            Some(crate::path_spelling::weave_relative(&to).to_string())
        }

        fn recorded(&self) -> Vec<String> {
            let links = crate::owned_state::surfaced_links(&self.project).unwrap();
            links.into_iter().collect()
        }
    }

    #[test]
    fn the_links_at_the_root_and_their_record_go_by_the_manifest_in_the_file() {
        let weave = Weave::with_a_link();
        assert_eq!(weave.leads("one").as_deref(), Some("projects/demo/one"));
        assert_eq!(weave.recorded(), ["one"]);
        let excluded = std::fs::read_to_string(weave.project.join(".git/info/exclude")).unwrap();
        assert!(excluded.lines().any(|line| line == ".rwv-owned-digests"));
        assert_eq!(weave.git(&["status", "--porcelain"]), "");
        weave.write(Manifest::FILE_NAME, &with_static("\"two\""));

        weave.set(false).unwrap();

        assert_eq!(weave.leads("one"), None);
        assert_eq!(weave.leads("two").as_deref(), Some("projects/demo/two"));
        assert_eq!(weave.recorded(), ["two"]);
    }

    #[test]
    fn what_a_person_put_in_a_links_place_stays_and_no_record_has_it() {
        let weave = Weave::with_a_link();
        let before = weave.commits();
        weave.write(Manifest::FILE_NAME, &with_static("\"one\", \"two\""));
        std::fs::write(weave.root.join("two"), "mine\n").unwrap();

        weave.set(false).unwrap();

        let stands = std::fs::read_to_string(weave.root.join("two")).unwrap();
        assert_eq!(stands, "mine\n");
        assert_eq!(weave.recorded(), ["one"]);
        assert_eq!(weave.commits(), before + 1);
    }

    /// Does its deed once, as the look it goes with ends.
    struct AsTheLookEnds<'d>(&'d Cell<bool>, &'d dyn Fn());

    impl Drop for AsTheLookEnds<'_> {
        fn drop(&mut self) {
            if !self.0.replace(true) {
                self.1();
            }
        }
    }

    #[test]
    fn what_a_person_puts_in_a_links_place_after_the_look_stays() {
        let weave = Weave::with_a_link();
        weave.write(Manifest::FILE_NAME, &with_static("\"one\", \"two\""));
        let ctx = WorkspaceContext::resolve_invocation(&weave.root, None).unwrap();
        let (did, looks) = (Cell::new(false), Cell::new(0));
        let deed = || std::fs::write(weave.root.join("two"), "mine\n").unwrap();

        set(&ctx, ("a setter", &[]), &|_| {
            looks.set(looks.get() + 1);
            let ends = AsTheLookEnds(&did, &deed);
            Ok(Edit {
                makes: Box::new(move |_| {
                    let _ = &ends;
                }),
                message: "a change".to_owned(),
                ..Edit::default()
            })
        })
        .unwrap();

        assert_eq!(looks.get(), 2);
        let stands = std::fs::read_to_string(weave.root.join("two")).unwrap();
        assert_eq!(stands, "mine\n");
        assert_eq!(weave.recorded(), ["one"]);
    }

    #[test]
    fn a_root_that_shows_another_project_keeps_its_links() {
        let weave = Weave::with_a_link();
        std::fs::create_dir_all(weave.root.join("projects/other")).unwrap();
        std::fs::write(
            weave.root.join("projects/other/rwv.toml"),
            "history = \"linear\"\n",
        )
        .unwrap();
        std::fs::write(weave.root.join(".rwv-active"), "other\n").unwrap();
        weave.write(Manifest::FILE_NAME, &with_static("\"two\""));

        weave.set_in("demo", false).unwrap();

        assert_eq!(weave.leads("one").as_deref(), Some("projects/demo/one"));
        assert_eq!(weave.leads("two"), None);
        assert_eq!(weave.recorded(), ["one"]);
    }

    #[test]
    fn a_file_that_comes_along_with_the_branch_gets_its_link() {
        let weave = Weave::with_a_link();
        let moved = with_static("\"one\", \"three\"");
        weave.moved_from_elsewhere(&[("three", "3\n"), (Manifest::FILE_NAME, &moved)]);

        weave.set(true).unwrap();

        assert_eq!(weave.leads("three").as_deref(), Some("projects/demo/three"));
        assert!(weave.root.join("three").exists());
        assert_eq!(weave.recorded(), ["one", "three"]);
    }

    #[test]
    fn a_link_that_another_project_has_at_the_root_goes_where_rwv_made_it() {
        let weave = Weave::with_a_link();
        let other = weave.root.join("projects/other");
        std::fs::create_dir_all(&other).unwrap();
        for name in ["rwvs", "mine"] {
            std::fs::write(other.join(name), "").unwrap();
            let target = Path::new("projects/other").join(name);
            crate::symlink::create(
                &target,
                &weave.root.join(name),
                crate::symlink::LinkTarget::on_disk(&other.join(name)),
            )
            .unwrap();
        }
        crate::owned_state::record_surfaced_links(&other, ["rwvs".to_owned()].into()).unwrap();

        weave.set(false).unwrap();

        assert_eq!(weave.leads("rwvs"), None);
        assert_eq!(weave.leads("mine").as_deref(), Some("projects/other/mine"));
    }

    #[test]
    fn a_file_that_rwv_makes_is_in_the_one_commit_and_gets_its_link() {
        let weave = Weave::made();
        std::fs::create_dir_all(weave.root.join(LIB)).unwrap();

        weave.set(false).unwrap();

        let name = "demo.code-workspace";
        let [committed, staged, file] = weave.stands(name);
        assert!(file.contains("rwv.generated"), "{file}");
        assert_eq!([committed.trim(), staged.trim()], [file.trim(); 2]);
        assert_eq!(weave.commits(), 2);
        let leads = format!("projects/demo/{name}");
        assert_eq!(weave.leads(name), Some(leads));
        assert_eq!(weave.recorded(), [name]);
        assert_eq!(weave.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn a_link_that_no_record_has_is_noted_where_it_is_declared_and_else_a_persons() {
        let weave = Weave::with_a_link();
        crate::owned_state::record_surfaced_links(&weave.project, [].into()).unwrap();
        let target = Path::new("projects/demo/two");
        let kind = crate::symlink::LinkTarget::on_disk(&weave.project.join("two"));
        crate::symlink::create(target, &weave.root.join("two"), kind).unwrap();

        weave.set(false).unwrap();

        assert_eq!(weave.recorded(), ["one"]);
        assert_eq!(weave.leads("two").as_deref(), Some("projects/demo/two"));
    }

    #[test]
    fn a_link_whose_folder_is_missing_is_made_with_it() {
        let weave = Weave::with_a_link();
        std::fs::create_dir(weave.project.join("deep")).unwrap();
        weave.write("deep/file", "");
        weave.write(Manifest::FILE_NAME, &with_static("\"one\", \"deep/file\""));

        weave.set(false).unwrap();

        let leads = weave.leads("deep/file");
        assert_eq!(leads.as_deref(), Some("../projects/demo/deep/file"));
        assert_eq!(weave.recorded(), ["deep/file", "one"]);
    }

    /// `mine` at the root is a link of the person's, to a folder of theirs.
    #[cfg(unix)]
    fn with_a_folder_of_a_persons(files: &str) -> (Weave, PathBuf) {
        let weave = Weave::with_a_link();
        let theirs = weave.root.parent().unwrap().join("theirs");
        std::fs::create_dir(&theirs).unwrap();
        std::os::unix::fs::symlink(&theirs, weave.root.join("mine")).unwrap();
        std::fs::create_dir(weave.project.join("mine")).unwrap();
        weave.write("mine/deep", "");
        weave.write(Manifest::FILE_NAME, &with_static(files));
        (weave, theirs)
    }

    #[cfg(unix)]
    #[test]
    fn no_link_is_made_through_a_link_of_a_persons_and_all_else_is_done() {
        let (weave, theirs) = with_a_folder_of_a_persons("\"one\", \"two\", \"mine/deep\"");
        let before = weave.commits();

        weave.set(false).unwrap();

        assert_eq!(std::fs::read_dir(&theirs).unwrap().count(), 0);
        assert_eq!(weave.leads("two").as_deref(), Some("projects/demo/two"));
        assert_eq!(weave.recorded(), ["one", "two"]);
        assert_eq!(weave.commits(), before + 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_stands_through_a_link_of_a_persons_is_not_removed() {
        let (weave, theirs) = with_a_folder_of_a_persons("\"two\", \"mine/deep\"");
        let target = Path::new("../projects/demo/mine/deep");
        std::os::unix::fs::symlink(target, theirs.join("deep")).unwrap();
        std::fs::remove_file(weave.project.join("mine/deep")).unwrap();

        weave.set(false).unwrap();

        assert_eq!(std::fs::read_link(theirs.join("deep")).unwrap(), target);
        assert_eq!(weave.leads("one"), None);
        assert_eq!(weave.leads("two").as_deref(), Some("projects/demo/two"));
    }

    #[test]
    fn line_ends_stay_as_the_file_has_them_where_the_vcs_would_write_others() {
        for comment in ["as committed", "by hand"] {
            let weave = Weave::made();
            weave.git(&["config", "core.autocrlf", "true"]);
            weave.write(Manifest::FILE_NAME, &manifest(comment, ""));

            weave.set(false).unwrap();

            let is = |comment| manifest(comment, SKIPS);
            assert_eq!(
                weave.stands(Manifest::FILE_NAME),
                [is("as committed"), is("as committed"), is(comment)]
            );
        }
    }

    #[test]
    fn a_file_that_comes_along_with_the_branch_has_the_line_ends_the_vcs_writes() {
        let weave = Weave::made();
        let crlf = |text: String| text.replace('\n', "\r\n");
        weave.git(&["config", "core.autocrlf", "true"]);
        weave.write(Manifest::FILE_NAME, &crlf(manifest("as committed", "")));
        weave.git(&["add", Manifest::FILE_NAME]);
        weave.moved_from_elsewhere(&[(Manifest::FILE_NAME, &manifest("moved", ""))]);

        weave.set(false).unwrap();

        let is = manifest("moved", SKIPS);
        assert_eq!(
            weave.stands(Manifest::FILE_NAME),
            [is.clone(), is.clone(), crlf(is)]
        );
    }

    #[test]
    fn line_ends_that_the_vcs_turns_are_no_edit_and_stay_beside_no_hooks_change() {
        for by_a_hook in [false, true] {
            let weave = Weave::made();
            weave.git(&["config", "core.autocrlf", "true"]);
            let crlf = |text: String| text.replace('\n', "\r\n");
            weave.write(Manifest::FILE_NAME, &crlf(manifest("as committed", "")));
            if by_a_hook {
                weave.hook(
                    "pre-commit",
                    "echo '# by a hook' >> rwv.toml && git add rwv.toml",
                );
                let before = weave.stands(Manifest::FILE_NAME);
                let refused = weave.set(false).unwrap_err();
                assert!(format!("{refused:#}").contains("rwv.toml"), "{refused:#}");
                assert_eq!(weave.stands(Manifest::FILE_NAME), before);
                continue;
            }

            weave.set(false).unwrap();

            let is = manifest("as committed", SKIPS);
            assert_eq!(
                weave.stands(Manifest::FILE_NAME),
                [is.clone(), is.clone(), crlf(is)]
            );
            assert_eq!(weave.git(&["status", "--porcelain"]), "");
        }
    }

    impl Weave {
        /// The member `LIB` is a checkout of its own with two tracked files.
        fn with_a_member(&self) -> PathBuf {
            let member = self.root.join(LIB);
            std::fs::create_dir_all(&member).unwrap();
            git(&member, &["init", "-q", "-b", "main"]);
            git(&member, &["config", "user.name", "t"]);
            git(&member, &["config", "user.email", "t@t"]);
            std::fs::write(member.join("one"), "1\n").unwrap();
            std::fs::write(member.join("two"), "2\n").unwrap();
            git(&member, &["add", "-A"]);
            git(&member, &["commit", "-q", "-m", "a member"]);
            member
        }

        fn set_role(&self, role: Role, keeps: &dyn KeepsTexts) -> anyhow::Result<bool> {
            let ctx = WorkspaceContext::resolve_invocation(&self.root, None).unwrap();
            let lib = RepoPath::new(LIB).unwrap();
            set_keeping(&ctx, ("a setter", &[]), keeps, &|_| {
                let lib = lib.clone();
                Ok(Edit {
                    makes: Box::new({
                        let lib = lib.clone();
                        move |manifest| {
                            let mut entry = manifest.get_entry(&lib).cloned().unwrap();
                            entry.role = role;
                            manifest.insert_repo(lib.clone(), entry);
                        }
                    }),
                    message: format!("role {role}"),
                    carries: Some(Box::new(move |_, draft, manifest| {
                        let project = ProjectName::new("demo")?;
                        settles_files(draft, (&self.root, &project), &lib, manifest)?;
                        Ok(None)
                    })),
                    ..Edit::default()
                })
            })
        }
    }

    const OTHER: &str = "github/acme/other";

    fn pinned(pins: &[(&str, char)]) -> String {
        let mut lock = LockFile {
            repositories: BTreeMap::new(),
        };
        for (member, digit) in pins {
            let entry = crate::manifest::LockEntry {
                vcs_type: crate::manifest::VcsType::Git,
                url: LIB_URL.parse().unwrap(),
                version: CommitId::parse(&digit.to_string().repeat(40)).unwrap(),
            };
            lock.insert_entry(RepoPath::new(*member).unwrap(), entry);
        }
        crate::lock::render(&lock).unwrap()
    }

    impl Weave {
        fn with_a_lock(text: &str) -> Self {
            let weave = Self::made();
            weave.write(LockFile::FILE_NAME, text);
            weave.commit("a lock");
            weave
        }

        fn remove_lib(&self) -> anyhow::Result<bool> {
            self.remove_lib_as(&|| {})
        }

        /// `meanwhile` happens as rwv plans, after it read `rwv.lock`.
        fn remove_lib_as(&self, meanwhile: &dyn Fn()) -> anyhow::Result<bool> {
            let ctx = WorkspaceContext::resolve_invocation(&self.root, None).unwrap();
            let lib = RepoPath::new(LIB).unwrap();
            set(&ctx, ("a setter", &[]), &|_| {
                Ok(Edit {
                    makes: Box::new(|manifest| drop(manifest.remove_repo(&lib))),
                    locks: Some(Box::new(|lock| {
                        meanwhile();
                        lock.repositories.remove(&lib);
                    })),
                    message: "without lib".to_owned(),
                    ..Edit::default()
                })
            })
        }

        fn all_stands(&self) -> [[String; 3]; 2] {
            [Manifest::FILE_NAME, LockFile::FILE_NAME].map(|file| self.stands(file))
        }
    }

    #[test]
    fn a_pin_goes_out_of_each_text_of_the_lock_and_every_other_pin_stays_where_it_was() {
        for (staged, file) in [('1', '1'), ('1', '2'), ('2', '2'), ('2', '1'), ('2', '3')] {
            let weave = Weave::with_a_lock(&pinned(&[(LIB, '7'), (OTHER, '1')]));
            weave.write(LockFile::FILE_NAME, &pinned(&[(LIB, '8'), (OTHER, staged)]));
            weave.git(&["add", LockFile::FILE_NAME]);
            weave.write(LockFile::FILE_NAME, &pinned(&[(LIB, '9'), (OTHER, file)]));

            assert!(weave.remove_lib().unwrap());

            let without = |other| pinned(&[(OTHER, other)]);
            assert_eq!(
                weave.stands(LockFile::FILE_NAME),
                [without('1'), without(staged), without(file)],
                "staged {staged:?}, in the file {file:?}"
            );
            assert_eq!(weave.commits(), 3);
            assert!(!weave.stands(Manifest::FILE_NAME)[0].contains(LIB));
        }
    }

    #[test]
    fn a_lock_without_the_pin_keeps_its_bytes_and_none_comes_of_nothing() {
        let by_hand = pinned(&[(OTHER, '1')]).replace("  ", "    ");
        let weave = Weave::with_a_lock(&by_hand);

        weave.remove_lib().unwrap();

        assert_eq!(
            weave.stands(LockFile::FILE_NAME),
            [by_hand.clone(), by_hand.clone(), by_hand]
        );

        let weave = Weave::made();
        weave.remove_lib().unwrap();
        assert_eq!(weave.git(&["ls-files", LockFile::FILE_NAME]), "");
        assert!(!weave.project.join(LockFile::FILE_NAME).exists());
    }

    #[test]
    fn a_lock_whose_line_ends_the_vcs_turns_keeps_them() {
        let weave = Weave::made();
        weave.git(&["config", "core.autocrlf", "true"]);
        let crlf = |text: String| text.replace('\n', "\r\n");
        weave.write(LockFile::FILE_NAME, &crlf(pinned(&[(LIB, '7')])));
        weave.commit("a lock");

        weave.remove_lib().unwrap();

        let is = pinned(&[]);
        assert_eq!(
            weave.stands(LockFile::FILE_NAME),
            [is.clone(), is.clone(), crlf(is)]
        );
        assert_eq!(weave.git(&["status", "--porcelain"]), "");
    }

    #[test]
    fn a_lock_that_does_not_read_refuses_but_where_it_is_only_marked() {
        let reads = pinned(&[(LIB, '7'), (OTHER, '1')]);
        for (committed, file) in [("{\n", reads.as_str()), (reads.as_str(), "{\n")] {
            let weave = Weave::with_a_lock(committed);
            weave.write(LockFile::FILE_NAME, file);
            let before = weave.all_stands();

            let refused = format!("{:#}", weave.remove_lib().unwrap_err());

            assert!(refused.contains("does not parse"), "{refused}");
            assert_eq!(weave.all_stands(), before);
            assert_eq!(weave.commits(), 2);
        }

        let weave = Weave::with_a_lock(&reads);
        weave.write(LockFile::FILE_NAME, "{\n");
        weave.git(&["add", LockFile::FILE_NAME]);
        weave.write(LockFile::FILE_NAME, &reads);

        weave.remove_lib().unwrap();

        let is = pinned(&[(OTHER, '1')]);
        assert_eq!(
            weave.stands(LockFile::FILE_NAME),
            [is.clone(), "{\n".to_owned(), is]
        );
    }

    #[test]
    fn a_lock_that_comes_into_conflict_after_it_was_read_is_never_written_over() {
        for is_still_merging in [true, false] {
            let weave = Weave::with_a_lock(&pinned(&[(LIB, '7'), (OTHER, '1')]));
            let lock_on = |branch: &[&str], other| {
                weave.git(branch);
                weave.write(LockFile::FILE_NAME, &pinned(&[(LIB, '7'), (OTHER, other)]));
                weave.commit("another pin");
            };
            lock_on(&["checkout", "-q", "-b", "theirs"], '2');
            lock_on(&["checkout", "-q", "main"], '3');
            let stands = || {
                let read = |file| std::fs::read_to_string(weave.project.join(file)).unwrap();
                let index = weave.git(&["ls-files", "--stage"]);
                (
                    index,
                    [Manifest::FILE_NAME, LockFile::FILE_NAME].map(read),
                    weave.commits(),
                )
            };
            let in_conflict = RefCell::new(None);
            let merges = || {
                if in_conflict.borrow().is_some() {
                    return;
                }
                let mut merge = crate::git::git_command_in_test();
                merge.args(["merge", "-q", "theirs"]);
                let merged = merge.current_dir(&weave.project).status().unwrap();
                assert!(!merged.success());
                if !is_still_merging {
                    weave.git(&["merge", "--quit"]);
                }
                in_conflict.replace(Some(stands()));
            };

            let refused = weave.remove_lib_as(&merges).unwrap_err();

            assert!(in_conflict.borrow().is_some());
            assert_eq!(Some(stands()), in_conflict.take(), "{refused:#}");
            assert_eq!(open_entries(&weave.root), 0);
        }
    }

    #[test]
    fn the_new_lock_is_noted_as_rwvs_where_a_members_folder_is_missing_too() {
        for is_missing in [false, true] {
            let weave = Weave::with_a_lock(&pinned(&[(LIB, '7'), (OTHER, '1')]));
            let other = manifest("both", "").replace(LIB, OTHER);
            let other = &other[other.find("[repositories").unwrap()..];
            weave.write(Manifest::FILE_NAME, &(manifest("both", "") + other));
            weave.commit("another member");
            if !is_missing {
                std::fs::create_dir_all(weave.root.join(OTHER)).unwrap();
            }
            let noted = crate::owned_state::PinWritten {
                pin: CommitId::parse(&"7".repeat(40)).unwrap(),
                over: None,
                set_by: crate::owned_state::PinSetBy::Rwv,
            };
            let lib = RepoPath::new(LIB).unwrap();
            crate::owned_state::note_pin(&weave.project, &lib, noted).unwrap();

            weave.remove_lib().unwrap();

            let own = crate::owned_state::own_texts(&weave.project).unwrap();
            let file = std::fs::read(weave.project.join(LockFile::FILE_NAME)).unwrap();
            let digest = crate::owned_state::owned_digest(&file);
            assert_eq!(own.files.get(LockFile::FILE_NAME), Some(&digest));
            assert!(own.pins.is_empty(), "{is_missing}: {:?}", own.pins);
        }
    }

    fn is_read_only(file: &Path) -> bool {
        std::fs::metadata(file).unwrap().permissions().readonly()
    }

    #[test]
    fn a_members_files_become_read_only_with_the_role_in_the_one_commit_and_writable_again() {
        let weave = Weave::made();
        let member = weave.with_a_member();

        assert!(weave
            .set_role(Role::Reference, crate::git::kept_texts())
            .unwrap());

        assert_eq!(weave.commits(), 2);
        assert!(["one", "two"].iter().all(|f| is_read_only(&member.join(f))));
        let note = std::fs::read_to_string(member.join(".git/rwv-settled")).unwrap();
        assert!(note.ends_with(" read-only\n"), "{note}");

        assert!(weave
            .set_role(Role::Owned, crate::git::kept_texts())
            .unwrap());

        assert!(["one", "two"]
            .iter()
            .all(|f| !is_read_only(&member.join(f))));
        let note = std::fs::read_to_string(member.join(".git/rwv-settled")).unwrap();
        assert!(note.ends_with(" writable\n"), "{note}");
    }

    #[test]
    fn a_change_to_reference_over_an_edit_of_a_tracked_file_is_refused_and_nothing_is_written() {
        let weave = Weave::made();
        let member = weave.with_a_member();
        std::fs::write(member.join("one"), "mine\n").unwrap();
        let stood = weave.stands(Manifest::FILE_NAME);

        let refused = weave
            .set_role(Role::Reference, crate::git::kept_texts())
            .unwrap_err();

        assert!(format!("{refused:#}").contains("edits"), "{refused:#}");
        assert_eq!(weave.stands(Manifest::FILE_NAME), stood);
        assert_eq!(weave.commits(), 1);
        assert!(!is_read_only(&member.join("two")));
        assert_eq!(open_entries(&weave.root), 0);
    }

    #[test]
    fn a_file_edited_after_the_judging_stays_writable_and_the_rest_are_made_read_only() {
        let weave = Weave::made();
        let member = weave.with_a_member();
        let edits = || std::fs::write(member.join("one"), "mine\n").unwrap();

        let saves = SavesAs::it_asks("keep_tree", &edits);
        assert!(weave.set_role(Role::Reference, &saves).unwrap());

        assert!(saves.is_saved.get());
        assert_eq!(
            std::fs::read_to_string(member.join("one")).unwrap(),
            "mine\n"
        );
        assert!(!is_read_only(&member.join("one")));
        assert!(is_read_only(&member.join("two")));
        assert_eq!(weave.commits(), 2);
    }

    #[test]
    fn a_member_without_a_checkout_has_the_manifest_alone_changed() {
        let weave = Weave::made();

        assert!(weave
            .set_role(Role::Reference, crate::git::kept_texts())
            .unwrap());

        assert_eq!(weave.commits(), 2);
    }

    const MARKER: &str = "made-up-marker";
    const FILES: [&str; 2] = ["demo.code-workspace", "package.json"];

    fn has_marker(bytes: &[u8]) -> bool {
        let mut windows = bytes.windows(MARKER.len());
        windows.any(|window| window == MARKER.as_bytes())
    }

    fn files_below(dir: &Path) -> Vec<PathBuf> {
        let Ok(read) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut files = Vec::new();
        for entry in read.map(Result::unwrap) {
            match entry.file_type().unwrap().is_dir() {
                true => files.extend(files_below(&entry.path())),
                false => files.push(entry.path()),
            }
        }
        files
    }

    /// Every object of the project's store, one that nothing leads to included,
    /// and every file of an entry.
    fn the_marker_is_in(weave: &Weave) -> Vec<String> {
        let mut shows = Vec::new();
        let mut asks = crate::git::git_command_in_test();
        asks.args(["cat-file", "--batch-all-objects", "--batch"]);
        let all = asks.current_dir(&weave.project).output().unwrap();
        assert!(all.status.success() && !all.stdout.is_empty());
        if has_marker(&all.stdout) {
            shows.push("an object of the project's store".to_owned());
        }
        for file in files_below(&weave.root.join(crate::writer::entry::DIR)) {
            if std::fs::read(&file).is_ok_and(|text| has_marker(&text)) {
                shows.push(file.display().to_string());
            }
        }
        shows
    }

    fn the_run_is_undone(weave: &Weave) {
        let vcs = crate::vcs::project_vcs();
        let store = crate::whose::removal::store_at(vcs.as_ref(), &weave.project);
        let store = store.unwrap().unwrap();
        let ctx = WorkspaceContext::resolve_invocation(&weave.root, None).unwrap();
        let writer = crate::open_entries::writer(ctx.weave_root(), vcs.as_ref(), &Unwatched);
        let kept = writer.finished(&store).unwrap();
        let undo = writer
            .taking_back(kept[0].as_ref().unwrap())
            .unwrap()
            .unwrap();
        let typed = Typed {
            verb: "undo".to_owned(),
            args: Vec::new(),
            workspace: weave.root.clone(),
            kept_in: Some(store),
            takes_back: None,
            goes_on_from: None,
        };
        writer.write(&undo, &typed).this.unwrap();
    }

    /// A weave where rwv made `name`, a person put a line of their own in it, and
    /// the next setter changes rwv's part of it. `ignored` says whether git
    /// ignores it, and else it is one that git doesn't track.
    fn with_theirs_beside_a_change_to_rwvs_part(name: &str, ignored: bool) -> Weave {
        let weave = Weave::made();
        let lib = weave.root.join(LIB);
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("package.json"), "{\"workspaces\": [\"one/*\"]}\n").unwrap();
        if ignored {
            weave.write(".gitignore", &format!("{name}\n"));
            weave.commit("ignores it");
        }
        weave.set(false).unwrap();
        if !ignored {
            weave.git(&["rm", "-q", "--cached", name]);
            weave.git(&["commit", "-q", "-m", "not tracked"]);
        }
        let made = std::fs::read_to_string(weave.project.join(name)).unwrap();
        let (opens, key) = match name.ends_with(".json") {
            true => ("{", "description"),
            false => ("\"settings\": {", "mine"),
        };
        let theirs = made.replacen(opens, &format!("{opens}\"{key}\": \"{MARKER}\","), 1);
        assert!(theirs.contains(MARKER), "{name}: {theirs}");
        weave.write(name, &theirs);
        let changes = std::fs::read_to_string(weave.project.join(Manifest::FILE_NAME)).unwrap();
        let changes = changes + "\n[integrations.vscode-workspace]\nhide-dotfiles = false\n";
        weave.write(Manifest::FILE_NAME, &changes);
        weave.git(&["commit", "-q", "-am", "changes it"]);
        std::fs::write(lib.join("package.json"), "{\"workspaces\": [\"two/*\"]}\n").unwrap();
        weave.set(true).unwrap();
        weave
    }

    #[test]
    fn a_file_git_ignores_has_its_text_in_no_object_no_entry_and_no_commit_and_an_undo_keeps_it() {
        for name in FILES {
            let weave = with_theirs_beside_a_change_to_rwvs_part(name, true);

            let now = std::fs::read_to_string(weave.project.join(name)).unwrap();
            assert!(now.contains(MARKER), "{name}: {now}");
            assert!(!now.contains("one/"), "{name}: {now}");
            assert_eq!(the_marker_is_in(&weave), Vec::<String>::new(), "{name}");
            assert_eq!(weave.git(&["status", "--porcelain"]), "", "{name}");
            assert_eq!(weave.git(&["ls-files", name]), "", "{name}");

            the_run_is_undone(&weave);

            let back = std::fs::read_to_string(weave.project.join(name)).unwrap();
            assert!(back.contains(MARKER), "{name}: {back}");
            assert_eq!(the_marker_is_in(&weave), Vec::<String>::new(), "{name}");
        }
    }

    #[test]
    fn a_file_git_does_not_track_and_does_not_ignore_has_rwvs_part_alone_in_the_commit_and_a_text_in_the_store_may_stay(
    ) {
        for name in FILES {
            let weave = with_theirs_beside_a_change_to_rwvs_part(name, false);

            let now = std::fs::read_to_string(weave.project.join(name)).unwrap();
            assert!(now.contains(MARKER), "{name}: {now}");
            assert!(!now.contains("one/"), "{name}: {now}");
            let [committed, ..] = weave.stands(name);
            assert!(!committed.contains(MARKER), "{name}: {committed}");
        }
    }
}
