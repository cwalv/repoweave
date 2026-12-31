//! A project as its weave root shows it, and what its tools make there: each
//! verb writes one plan, and the tools run once that is written.

use super::authored::Authored;
use super::checkout::{Comes, ProjectAt, Site};
use super::ledger::LedgerHeld;
use super::off::Off;
use super::tools::{Failed, Leaves, Ran, ToRun, Tools};
use super::{ran, written, Written};
use crate::activate::{
    manifest_at, presented_asked, refuse_what_no_tool_reads, report_and_check_activate_hook_issues,
    warn_integration_findings, written_through_names, LinksToBe, RebuiltLedger, SurfacingMode,
};
use crate::cli::consent::{RegenerateConsent, RemoveUndeclaredLinksConsent};
use crate::integration::{
    Integration, IntegrationContextBase, Issue, IssueKind, IssueMessage, IssueSource, Severity,
};
use crate::integration_runner::build_detection_cache;
use crate::manifest::{Manifest, ProjectName};
use crate::owned_state::{
    attested_asked, ledger_anew, ledger_at, ledger_to_be, moved_inputs, not_recorded, owned_digest,
    Generation, LedgerEntry,
};
use crate::path_spelling::native_relative;
use crate::plan::snapshot::{Asked, Seen, Snapshot};
use crate::plan::{Bytes, Commit, Content, Draft};
use crate::refusal::RefusalKind;
use crate::root_write::{unadopted, RootWrite, Verdict};
use crate::skipped::{SkipReason, SkippedEffect};
use crate::uncommitted::DriftReading;
use crate::vcs::{Staging, Vcs};
use crate::views::Views;
use crate::whose::change::{CheckoutAt, LineAt, StoreAt};
use crate::whose::parts::ProjectFiles;
use crate::whose::{regions, turned_off};
use crate::workspace::{
    active_project_at, active_project_text, project_dir, rwv_line, WeaveRoot, WorkspaceSession,
};
use crate::writer::effects::Unwatched;
use crate::writer::{Typed, Writer};
use anyhow::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;

/// Both verbs have every tool run: that a lock follows from its inputs doesn't
/// say that what the tool installs from it is there.
const NONE_LEFT_OUT: &Leaves<'static> = &|_, _, _| false;

/// A project that a weave root shows, or is to show in the place of another.
pub(crate) struct Presenting<'a> {
    root: &'a Path,
    vcs: Box<dyn Vcs>,
    project: Placed,
    /// The project that is shown, where its tools left files of its own there.
    leaves: Option<Placed>,
}

struct Placed {
    name: ProjectName,
    at: CheckoutAt,
    store: StoreAt,
}

impl Placed {
    /// `None` where it is in no repository.
    fn of(root: &Path, name: &ProjectName) -> Option<Self> {
        let at = CheckoutAt(project_dir(root, name));
        let store = StoreAt(crate::git::store_on_disk(&at.0)?);
        let name = name.clone();
        Some(Self { name, at, store })
    }

    fn site<'a>(&'a self, vcs: &'a dyn Vcs, root: &'a Path) -> Site<'a> {
        let keeps = crate::git::kept_texts();
        let (at, store) = (self.at.clone(), self.store.clone());
        Site::new((vcs, keeps), (root, &self.name), at, store)
    }
}

/// What a look came to.
struct Look {
    authored: Authored,
    to_run: Vec<ToRun>,
    manifest: Manifest,
    /// The locks that go so that their tools make new ones, as they stood.
    made_anew: BTreeMap<String, Vec<u8>>,
    before_tools: Vec<Stood>,
    comes: Comes,
    /// What a move of the branch from elsewhere had left behind, where it is
    /// brought along.
    behind: DriftReading,
    /// Said on standard output.
    removed: Vec<String>,
}

/// A lock whose tool runs, as it stands before that.
struct Stood {
    lock: &'static str,
    text: Option<Vec<u8>>,
    /// Somebody changed it since it was committed or made.
    was_changed: bool,
}

/// What a person asks of `rwv materialize` beside the tools.
struct Asks {
    regenerates: bool,
    takes_undeclared: bool,
}

/// What the tools of a project left in the place of its links.
#[derive(Default)]
struct Home {
    /// The texts that go to the project.
    comes: BTreeMap<String, Vec<u8>>,
    /// Those of them that take nobody's change away, each by its digest.
    rwvs: BTreeMap<String, String>,
    /// Each over a copy in the project that can't be kept.
    conflicts: Vec<RootWrite>,
    told: Option<String>,
}

type Looks<'l> = dyn Fn(&Snapshot<'_>, &mut Draft<Commit>) -> anyhow::Result<Look> + 'l;

impl<'a> Presenting<'a> {
    /// `project` where `root` shows it already, `None` where it is in no repository.
    pub(crate) fn shown_at(root: &'a Path, project: &ProjectName) -> Option<Self> {
        Some(Self {
            root,
            vcs: crate::vcs::project_vcs(),
            project: Placed::of(root, project)?,
            leaves: None,
        })
    }

    /// `project` in the place of the one that `root` shows, `None` where one of the
    /// two is in no repository.
    pub(crate) fn next_at(root: &'a Path, project: &ProjectName) -> anyhow::Result<Option<Self>> {
        let Some(mut presenting) = Self::shown_at(root, project) else {
            return Ok(None);
        };
        if let Some(shown) = crate::shared_members::outgoing(root, project) {
            if !left_by_tools(root, &shown)?.is_empty() {
                presenting.leaves = Placed::of(root, &shown);
                if presenting.leaves.is_none() {
                    return Ok(None);
                }
            }
        }
        Ok(Some(presenting))
    }

    /// Have the root show the project, and its tools run where nothing says why
    /// they are not to.
    pub(crate) fn select(
        &self,
        not_run: Option<SkipReason>,
        is_said: bool,
    ) -> anyhow::Result<Vec<SkippedEffect>> {
        let name = &self.project.name;
        let mut args = vec![name.to_string()];
        if not_run.is_some() {
            args.push("--no-materialize".to_owned());
        }
        let again = crate::workspace::spelled_here(format!("rwv activate {name}"));
        let said = not_run.clone().filter(|_| is_said);
        let tools = Tools::new(not_run, &again);
        let mode = SurfacingMode::Select;
        let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            let mut look = self.shown(asking, draft, &tools)?;
            let skipped = said.clone().filter(|_| {
                let (root, name) = (self.root, &self.project.name);
                crate::activate::hooks_have_work(root, name)
            });
            let skipped = skipped.map(SkippedEffect::install_hooks);
            look.authored.skipped.extend(skipped);
            Ok(look)
        };
        self.runs(("activate", args), mode, &look)
    }

    /// Make real what the manifest of the project asks for: what is off goes, and
    /// the tools make their files.
    pub(crate) fn materialize(
        &self,
        regenerate: Option<RegenerateConsent>,
        undeclared: Option<RemoveUndeclaredLinksConsent>,
    ) -> anyhow::Result<Vec<SkippedEffect>> {
        let asks = Asks {
            regenerates: regenerate.is_some(),
            takes_undeclared: undeclared.is_some(),
        };
        let flags = [
            asks.regenerates.then_some("--regenerate"),
            asks.takes_undeclared.then_some("--remove-undeclared-links"),
        ];
        let args: Vec<String> = flags.into_iter().flatten().map(str::to_owned).collect();
        let again = args.iter().fold("rwv materialize".to_owned(), |line, arg| {
            format!("{line} {arg}")
        });
        let again = crate::workspace::spelled_here(again);
        let tools = Tools::new(None, &again);
        let mode = SurfacingMode::Repair;
        let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            self.made_real(asking, draft, &tools, &asks)
        };
        self.runs(("materialize", args), mode, &look)
    }

    /// Write what `look` plans, and then what the tools made of it.
    fn runs(
        &self,
        (verb, args): (&str, Vec<String>),
        mode: SurfacingMode,
        look: &Looks<'_>,
    ) -> anyhow::Result<Vec<SkippedEffect>> {
        let rebuilt = self.ledger_reads(verb, &args)?;
        let typed = self.typed(verb, args);
        let Written {
            came: mut look,
            ended,
            goes_on,
        } = self.writes(&typed, look)?;
        let ran = ran(std::mem::take(&mut look.to_run), ended.as_ref());
        let failed = ran.iter().filter_map(Ran::failure);
        look.authored.failed.extend(failed);
        let mut noted = Ok(());
        if !look.made_anew.is_empty() || ran.iter().any(|ran| ran.failed.is_none()) {
            let typed = Typed {
                goes_on_from: goes_on.as_ref().map(|first| first.id().to_owned()),
                ..typed
            };
            let after = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
                self.made(asking, draft, &ran, &look, mode)
            };
            match self.writes(&typed, &after) {
                Ok(second) => {
                    let Authored {
                        left, told, failed, ..
                    } = second.came;
                    let first = &mut look.authored;
                    first.failed.extend(failed);
                    for (all, more) in [(&mut first.left, left), (&mut first.told, told)] {
                        let more = more.into_iter().filter(|said| !all.contains(said));
                        let more: Vec<String> = more.collect();
                        all.extend(more);
                    }
                }
                Err(why) => noted = Err(why),
            }
        }
        if let Some(goes_on) = goes_on.filter(|_| noted.is_ok()) {
            let root = WeaveRoot::of(self.root);
            let writer = crate::open_entries::writer(root, self.vcs.as_ref(), &Unwatched);
            // Where its file can't go, the next command names it once more.
            let _ = writer.through(goes_on);
        }
        self.compares_locks(&mut look);
        let told = self.tell(look, mode);
        noted.context("all else is done, but what the tools made is not noted as rwv's")?;
        rebuilt.report_recorded()?;
        told
    }

    fn typed(&self, verb: &str, args: Vec<String>) -> Typed {
        Typed {
            verb: verb.to_owned(),
            args,
            workspace: self.root.to_path_buf(),
            kept_in: Some(self.project.store.clone()),
            takes_back: None,
            goes_on_from: None,
        }
    }

    /// Have the project's ledger made anew where it doesn't read, ahead of the plan
    /// that is judged by it: whoever judges reads it from the disk.
    fn ledger_reads(&self, verb: &str, args: &[String]) -> anyhow::Result<RebuiltLedger> {
        let dir = &self.project.at.0;
        if crate::owned_state::unreadable_ledger(dir).is_none() {
            return Ok(RebuiltLedger(None));
        }
        let site = &self.site();
        let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            // What is judged here comes after the asking.
            let _ = asking.content_of(&ledger_at(dir));
            let manifest = site.manifest(asking)?;
            let session = WorkspaceSession::new(self.root);
            let files = ProjectFiles::new(site.vcs, &session, site.project, &manifest, &manifest);
            let anew = ledger_anew(dir, || crate::whose::notes::made_anew(&files))?;
            let (fault, text) = anew.unzip();
            site.writes_ledger(draft, text);
            Ok(fault)
        };
        let typed = self.typed(verb, args.to_vec());
        let fault = self.writes(&typed, &look)?.came;
        Ok(match fault {
            Some(fault) => RebuiltLedger::told(dir.clone(), &fault),
            None => RebuiltLedger(None),
        })
    }

    fn writes<T>(
        &self,
        typed: &Typed,
        look: &dyn Fn(&Snapshot<'_>, &mut Draft<Commit>) -> anyhow::Result<T>,
    ) -> anyhow::Result<Written<T>> {
        let both = [Some(&self.project), self.leaves.as_ref()];
        let ledgers = LedgerHeld::from_now(both.into_iter().flatten().map(|it| &*it.at.0))?;
        let is_lost = || ledgers.is_lost();
        let root = WeaveRoot::of(self.root);
        let writer = Writer {
            stopped: &is_lost,
            ..crate::open_entries::writer(root, self.vcs.as_ref(), &ledgers)
        };
        written(&writer, typed, look).map_err(|why| ledgers.why_stopped(why))
    }

    fn site(&self) -> Site<'_> {
        self.project.site(self.vcs.as_ref(), self.root)
    }

    fn shown(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        tools: &Tools<'_>,
    ) -> anyhow::Result<Look> {
        let (site, vcs) = (&self.site(), self.vcs.as_ref());
        let manifest = site.manifest(asking)?;
        let has_tools = tools.not_run.is_none();
        if has_tools {
            refuse_what_no_tool_reads(self.root, &self.project.name, &manifest)?;
        }
        let session = &WorkspaceSession::new(self.root);
        let files = &ProjectFiles::new(vcs, session, &self.project.name, &manifest, &manifest);
        let mut authored = Authored::default();
        let each_weaves = site.per_weave(asking, files)?;
        if has_tools {
            let fits = site.fits_to_host(asking, files, &each_weaves, &mut authored)?;
            site.writes_each(draft, fits);
        }
        for path in site.keeps_out(draft, &each_weaves)? {
            authored.left.push(format!(
                "core: `{path}` is tracked in {}, though each weave makes its own: `{}` takes it \
                 out of the commits, and the file stays",
                site.label(),
                rwv_line(self.root, "materialize")
            ));
        }
        let home = self.goes_home(asking, draft, &mut authored)?;
        let takes_in = |path: &str| home.contains(path);
        let shows = (&manifest, SurfacingMode::Select);
        let links = site.links_come(asking, draft, session, shows, &takes_in, &mut authored)?;
        for path in home.iter().filter(|path| !links.turns.contains_key(*path)) {
            draft.writes(LinksToBe::place(self.root, path), None);
        }
        let shown = Content::Text(Bytes(active_project_text(&self.project.name)));
        draft.writes(active_project_at(self.root), Some(shown));
        let runs = (tools, NONE_LEFT_OUT);
        let to_run = site.runs_tools(asking, draft, files, runs, &links, &mut authored)?;
        site.notes(asking, draft, files, &authored, Some(&links.recorded))?;
        Ok(Look {
            before_tools: site.stand(asking, &to_run),
            authored,
            to_run,
            manifest,
            made_anew: BTreeMap::new(),
            comes: Comes::Nothing,
            behind: DriftReading::default(),
            removed: Vec::new(),
        })
    }

    fn made_real(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        tools: &Tools<'_>,
        asks: &Asks,
    ) -> anyhow::Result<Look> {
        let (site, vcs, name) = (&self.site(), self.vcs.as_ref(), &self.project.name);
        let _ = asking.content_of(&active_project_at(self.root));
        let manifest = site.manifest(asking)?;
        refuse_what_no_tool_reads(self.root, name, &manifest)?;
        let session = &WorkspaceSession::new(self.root);
        let files = &ProjectFiles::new(vcs, session, name, &manifest, &manifest);
        let mut authored = Authored::default();
        let each_weaves = site.per_weave(asking, files)?;
        let is_tracked = !site.keeps_out(draft, &each_weaves)?.is_empty();
        authored.off = self.goes_off(asking, draft, session, &manifest, &mut authored)?;
        let has_a_commit = is_tracked || !authored.off.goes.is_empty();
        let project = has_a_commit.then(|| {
            let of = (self.root, name);
            ProjectAt::open(
                (vcs, site.keeps),
                asking,
                Rc::default(),
                of,
                (&site.at, &site.store),
                true,
            )
        });
        let project = project.transpose()?;
        if let Some(project) = &project {
            project.strips(asking, files, &mut authored)?;
        }
        let mut fits = site.fits_to_host(asking, files, &each_weaves, &mut authored)?;
        let (mut comes, mut behind) = (Comes::Nothing, DriftReading::default());
        if let Some(project) = project {
            project.leaves_to_each(asking, files, &each_weaves, &mut authored)?;
            let turns = &authored.turns;
            fits.retain(|path, _| turns.iter().all(|turn| turn.path != *path));
            comes = project.turns(draft, turns, &authored.below, message(&authored))?;
            behind = project.behind.clone();
        }
        site.writes_each(draft, fits);
        let mut home = site.home(asking, draft, &|_| true)?;
        authored.told.extend(home.told.take());
        for (path, text) in &home.comes {
            authored.then.insert(path.clone(), Some(text.clone()));
        }
        let shows = (&manifest, SurfacingMode::Repair);
        let takes_in = |path: &str| home.comes.contains_key(path);
        let links = site.links_come(asking, draft, session, shows, &takes_in, &mut authored)?;
        self.tells_conflicts(&home, &mut authored);
        let removed = match asks.takes_undeclared {
            true => self.takes_undeclared(draft, &links, &mut authored),
            false => Vec::new(),
        };
        site.forgets_what_nothing_makes(asking, files, &mut authored)?;
        let mut made_anew = BTreeMap::new();
        if asks.regenerates {
            for (path, integration) in files.by_tools() {
                let stands = match authored.then.get(&path) {
                    Some(text) => text.clone(),
                    None => site.text_of(asking, &path),
                };
                if let Some(text) = stands.filter(|_| files.installs(integration)) {
                    authored.then.insert(path.clone(), None);
                    made_anew.insert(path, text);
                }
            }
        }
        let runs = (tools, NONE_LEFT_OUT);
        let mut to_run = site.runs_tools(asking, draft, files, runs, &links, &mut authored)?;
        let before_tools = site.stand(asking, &to_run);
        made_anew.retain(|path, text| {
            let its = to_run.iter_mut().find(|it| it.run.lock == path);
            let Some(its) = its else {
                authored.then.insert(path.clone(), Some(text.clone()));
                return false;
            };
            its.was_changed = false;
            if its.run.seed.is_none() {
                draft.writes(site.file_at(path), None);
            }
            home.comes.remove(path);
            true
        });
        let comes_home = std::mem::take(&mut home.comes).into_iter();
        site.writes_each(draft, comes_home.map(|(path, text)| (path, Some(text))));
        authored.by_tools.extend(home.rwvs);
        site.notes(asking, draft, files, &authored, Some(&links.recorded))?;
        Ok(Look {
            authored,
            to_run,
            manifest,
            made_anew,
            before_tools,
            comes,
            behind,
            removed,
        })
    }

    /// What goes of the integrations that are off.
    fn goes_off(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        session: &WorkspaceSession,
        manifest: &Manifest,
        authored: &mut Authored,
    ) -> anyhow::Result<Off> {
        let Placed { name, at, .. } = &self.project;
        let left = turned_off::left_by_what_is_off(session, name, manifest);
        if left.is_empty() {
            return Ok(Off::default());
        }
        let vcs = self.vcs.as_ref();
        let committed = crate::manifest_commit::committed_manifest(vcs, &Views::new(), &at.0);
        let committed = committed.ok().flatten();
        let mut was = manifest.clone();
        for left in left {
            was.set_integration_enabled(&left.integration, true);
        }
        let files = &ProjectFiles::new(vcs, session, name, &was, manifest);
        let manifests = (committed.as_ref(), manifest);
        self.site()
            .off(asking, draft, session, files, manifests, authored)
    }

    /// Have every link go that leads to the project at a name it doesn't declare,
    /// whoever made it, and answer what is said of each.
    fn takes_undeclared(
        &self,
        draft: &mut Draft<Commit>,
        links: &LinksToBe,
        authored: &mut Authored,
    ) -> Vec<String> {
        let name = &self.project.name;
        for link in &links.undeclared {
            let withdrawn = link.withdrawn_from(name);
            authored.told.retain(|said| *said != withdrawn);
            if !links.turns.contains_key(link.name()) {
                draft.writes(LinksToBe::place(self.root, link.name()), None);
            }
        }
        match links.undeclared.is_empty() {
            true => {
                let nothing = "core: no weave-root links at undeclared names; nothing to remove";
                vec![nothing.to_owned()]
            }
            false => {
                let removed = links.undeclared.iter();
                removed.map(|link| link.removed_from(name)).collect()
            }
        }
    }

    /// Say of each file that can't go home why, in the place of how it would.
    fn tells_conflicts(&self, home: &Home, authored: &mut Authored) {
        for write in &home.conflicts {
            let otherwise = unadopted(self.root, &self.project.name, &write.name, "materialize");
            let otherwise = format!("core: surfacing: {otherwise}");
            authored.left.retain(|said| *said != otherwise);
            let why = write.conflict_message(self.root);
            authored.left.push(format!("core: surfacing: {why}"));
        }
    }

    /// Have each file that the tools of the project shown until now left in the
    /// place of its link go home to that project, and name them. Where the copy
    /// there was changed it is kept first, and where it can't be the project stays.
    fn goes_home(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        authored: &mut Authored,
    ) -> anyhow::Result<BTreeSet<String>> {
        let Some(leaves) = &self.leaves else {
            return Ok(BTreeSet::new());
        };
        let incoming = &self.project.name;
        let site = leaves.site(self.vcs.as_ref(), self.root);
        let is_shown =
            |asked: &Asked| presented_asked(asked, self.root).as_ref() == Some(&leaves.name);
        let home = site.home(asking, draft, &is_shown)?;
        if !home.conflicts.is_empty() {
            let conflicts = home.conflicts.iter();
            let conflicts = conflicts.map(|write| write.switch_refusal_message(incoming));
            let conflicts: Vec<String> = conflicts.collect();
            crate::refuse!(
                RefusalKind::ConflictingRootWrite,
                "refusing to switch the weave root from project `{}` to `{incoming}`, and \
                 nothing was changed: {}",
                leaves.name,
                conflicts.join("; ")
            );
        }
        authored.told.extend(home.told);
        let names = home.comes.keys().cloned().collect();
        let texts = home.comes.into_iter();
        site.writes_each(draft, texts.map(|(path, text)| (path, Some(text))));
        let text = asking.judged(&|asked| {
            let rwvs = home.rwvs.clone();
            let edit = |own: &mut crate::owned_state::OwnTexts| own.files.extend(rwvs);
            ledger_to_be(asked, &site.at.0, edit, BTreeMap::new(), None)
        })?;
        site.writes_ledger(draft, text);
        Ok(names)
    }

    /// Note each lock that the tools that `ran` made, and what of. One that they
    /// wrote in the place of its link is taken in where `mode` repairs the links.
    fn made(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        ran: &[Ran],
        look: &Look,
        mode: SurfacingMode,
    ) -> anyhow::Result<Authored> {
        let (site, vcs) = (&self.site(), self.vcs.as_ref());
        // It may have been edited while the tools ran.
        let manifest = &site.manifest(asking)?;
        let session = &WorkspaceSession::new(self.root);
        let files = &ProjectFiles::new(vcs, session, &self.project.name, manifest, manifest);
        let mut authored = Authored::default();
        let mut surfaced = None;
        if mode == SurfacingMode::Repair {
            let home = site.home(asking, draft, &|_| true)?;
            let failed = ran.iter().filter(|ran| ran.failed.is_some());
            let failed: BTreeSet<&str> = failed.map(|ran| ran.it.run.lock).collect();
            for (path, text) in &look.made_anew {
                let is_there = home.comes.contains_key(path)
                    || (site.text_of(asking, path).is_some() && !failed.contains(path.as_str()));
                if !is_there {
                    site.writes_each(draft, [(path.clone(), Some(text.clone()))]);
                }
            }
            for (path, text) in &home.comes {
                authored.then.insert(path.clone(), Some(text.clone()));
            }
            let takes_in = |path: &str| home.comes.contains_key(path);
            let links = (manifest, mode);
            let links = site.links_come(asking, draft, session, links, &takes_in, &mut authored)?;
            self.tells_conflicts(&home, &mut authored);
            authored.told.extend(home.told);
            authored.by_tools.extend(home.rwvs);
            let texts = home.comes.into_iter();
            site.writes_each(draft, texts.map(|(path, text)| (path, Some(text))));
            surfaced = Some(links.recorded);
        }
        site.notes_locks(asking, files, ran, &mut authored)?;
        site.notes(asking, draft, files, &authored, surfaced.as_ref())?;
        Ok(authored)
    }

    /// Say how a changed lock comes back where its tool made another of it, and have
    /// the index take one along that is another by nothing but its line ends.
    fn compares_locks(&self, look: &mut Look) {
        if look.before_tools.is_empty() {
            return;
        }
        let dir = &self.project.at.0;
        let mut changed = look.before_tools.iter().filter(|stood| stood.was_changed);
        let is_another = changed.any(|stood| {
            let now = std::fs::read(dir.join(native_relative(stood.lock)));
            now.ok() != stood.text
        });
        if is_another {
            let kept = look.authored.kept_before_tools.take();
            look.authored.told.extend(kept);
        }
        let checkout = self.vcs.open(dir);
        let refreshed = checkout.and_then(|checkout| checkout.stage(Staging::Unchanged));
        if let Err(why) = refreshed {
            look.authored.told.push(format!(
                "[warning] core: {}: files the install hooks rewrote without changing may read \
                 as edited: {why:#}",
                dir.display()
            ));
        }
    }

    /// By now all is written: the one error to give is of a tool that failed where
    /// running it is what was asked for.
    fn tell(&self, look: Look, mode: SurfacingMode) -> anyhow::Result<Vec<SkippedEffect>> {
        let Look {
            mut authored,
            manifest,
            comes,
            behind,
            removed,
            ..
        } = look;
        let name = &self.project.name;
        for removed in removed {
            outln!("{removed}");
        }
        if let Some(brought) = behind.brought() {
            let label = crate::workspace::project_rel_path(name);
            eprintln!("rwv: {label}: {}", brought.describe());
        }
        if let Comes::ACommit(paths) = &comes {
            eprintln!("Committed {}", authored.named(paths).join(", "));
            if !authored.untracked.is_empty() {
                let untracked = authored.untracked.join(", ");
                eprintln!("{untracked}: untracked, since each weave generates its own");
            }
        }
        let failed = std::mem::take(&mut authored.failed).into_iter();
        let ended = match mode {
            SurfacingMode::Select => {
                let failed = failed
                    .map(|it| SkippedEffect::hook_failed(&it.integration, it.why.to_string()));
                authored.skipped.extend(failed);
                Ok(())
            }
            SurfacingMode::Repair => {
                let issues = failed.map(|it| Issue {
                    source: IssueSource::integration(&it.integration),
                    severity: Severity::Error,
                    message: it.why,
                    kind: IssueKind::IntegrationFailed,
                    safe_to_fix: true,
                });
                report_and_check_activate_hook_issues(&issues.collect::<Vec<_>>())
            }
        };
        authored.skipped.iter().for_each(SkippedEffect::report);
        for told in &authored.told {
            eprintln!("{told}");
        }
        for left in &authored.left {
            eprintln!("[warning] {left}");
            crate::exit_status::something_stays();
        }
        let session = WorkspaceSession::new(self.root);
        let builtin = crate::integrations::builtin_integrations();
        let integrations: Vec<&dyn Integration> = builtin.iter().map(|own| own.as_ref()).collect();
        let detected = build_detection_cache(&integrations, self.root, manifest.iter_entries());
        let workweave = manifest.workweave.as_ref();
        let base = IntegrationContextBase::new(&session, name, &detected, workweave);
        warn_integration_findings(&integrations, &manifest, &base);
        ended.map(|()| authored.skipped)
    }
}

/// The message of a commit without what is off, and what each weave makes for itself.
fn message(authored: &Authored) -> String {
    let stripped: BTreeSet<&str> = authored.off.each().map(|(_, path)| path.name()).collect();
    let subject = match stripped.is_empty() {
        true => "untrack what each weave generates for itself\n",
        false => "materialize: strip what disabled integrations authored\n",
    };
    let stripped = stripped.iter().map(|path| format!("\n  - {path}"));
    let untracked = authored.untracked.iter();
    let untracked = untracked.map(|path| format!("\n  - {path}: untracked, each weave's own"));
    subject.to_owned() + &stripped.chain(untracked).collect::<String>()
}

/// The files that the tools of `project`, which `root` shows, left there in the
/// place of its links.
fn left_by_tools(root: &Path, project: &ProjectName) -> anyhow::Result<Vec<RootWrite>> {
    let names = written_through_names(root, project)?.into_iter();
    let left = names.map(|name| crate::root_write::read(root, project, &name));
    left.filter_map(Result::transpose).collect()
}

impl Site<'_> {
    fn manifest(&self, asking: &Snapshot<'_>) -> anyhow::Result<Manifest> {
        let file = self.at.0.join(Manifest::FILE_NAME);
        match asking.content_of(&manifest_at(&self.at.0)) {
            Ok(Some(Content::Text(Bytes(text)))) => {
                let read = super::as_text(&text).and_then(|text| Manifest::read_at(&file, text));
                read.with_context(|| format!("failed to load manifest at {}", file.display()))
            }
            // It may be a link, and what is wrong is best said by the one who reads it.
            _ => Manifest::from_path(&file),
        }
    }

    fn stand(&self, asking: &Snapshot<'_>, to_run: &[ToRun]) -> Vec<Stood> {
        let stand = to_run.iter().map(|it| Stood {
            lock: it.run.lock,
            text: self.text_of(asking, it.run.lock),
            was_changed: it.was_changed,
        });
        stand.collect()
    }

    fn text_of(&self, asking: &Snapshot<'_>, path: &str) -> Option<Vec<u8>> {
        match asking.content_of(&self.file_at(path)) {
            Ok(Some(Content::Text(Bytes(text)))) => Some(text),
            _ => None,
        }
    }

    fn writes_each(
        &self,
        draft: &mut Draft<Commit>,
        texts: impl IntoIterator<Item = (String, Option<Vec<u8>>)>,
    ) {
        for (path, text) in texts {
            let text = text.map(|text| Content::Text(Bytes(text)));
            draft.writes(self.file_at(&path), text);
        }
    }

    /// The settings that this host decides, where they come to another answer: each
    /// file with its new text, but for a part that somebody changed.
    fn fits_to_host(
        &self,
        asking: &Snapshot<'_>,
        files: &ProjectFiles<'_>,
        each_weaves: &BTreeSet<String>,
        authored: &mut Authored,
    ) -> anyhow::Result<BTreeMap<String, Option<Vec<u8>>>> {
        let mut paths = files.by_rwv();
        paths.extend(each_weaves.iter().cloned());
        let texts = asking.judged(&|asked| {
            let texts = paths.iter().filter_map(|path| {
                let text = match (authored.then.get(path), asked.text(&self.file_at(path))) {
                    (Some(text), _) => text.clone(),
                    (None, Seen::Is(text)) => text.map(<[u8]>::to_vec),
                    // rwv writes nothing through a person's link.
                    (None, Seen::Cannot(_) | Seen::NotYet) => return None,
                };
                Some((path.clone(), text))
            });
            Ok(texts.collect::<BTreeMap<_, _>>())
        })?;
        let fitted = files.fitted_to_host(&texts)?;
        for (integration, why) in &fitted.failed {
            eprintln!("[error] {integration}: {why:#}");
        }
        if !fitted.failed.is_empty() {
            return Err(crate::untokened!(
                Tally,
                "nothing was changed: {} integration(s) could not bring host-dependent settings \
                 to this host",
                fitted.failed.len()
            ));
        }
        authored.told.extend(fitted.told);
        let mut fits = fitted.texts;
        fits.retain(|path, text| texts[path] != *text);
        let changed = asking.judged(&|asked| regions::changed_in(asked, files, &fits))?;
        for left in changed {
            fits.remove(&left.path().to_lossy());
            let said = format!("{}: {}", left.integration(), left.says(self.root));
            authored.left.push(said);
        }
        authored.then.extend(fits.clone());
        Ok(fits)
    }

    /// Have what each weave makes for itself stay out of the commits to come, and
    /// answer what is in them already.
    fn keeps_out(
        &self,
        draft: &mut Draft<Commit>,
        each_weaves: &BTreeSet<String>,
    ) -> anyhow::Result<Vec<String>> {
        if each_weaves.is_empty() {
            return Ok(Vec::new());
        }
        for path in each_weaves {
            let (store, line) = (self.store.clone(), format!("/{path}"));
            draft.excludes(LineAt { store, line }, true);
        }
        let tracked = Views::new().tracked(self.vcs, &self.at.0)?;
        let paths = each_weaves.iter().filter(|path| tracked.holds(path));
        Ok(paths.cloned().collect())
    }

    /// Have the links come to what the manifest declares, and `authored` say what
    /// stays of what is in their way.
    fn links_come(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        session: &WorkspaceSession,
        shows: (&Manifest, SurfacingMode),
        takes_in: &dyn Fn(&str) -> bool,
        authored: &mut Authored,
    ) -> anyhow::Result<LinksToBe> {
        let is_there = |path: &str| match authored.then.get(path) {
            Some(text) => text.is_some(),
            None => self.at.0.join(native_relative(path)).exists(),
        };
        let links = self.links_shown(asking, draft, session, shows, [&is_there, takes_in])?;
        let links = links.ok_or_else(|| {
            crate::untokened!(
                EnvironmentPassthrough,
                "{} shows another project than {} now; run this again",
                self.root.display(),
                self.project
            )
        })?;
        let left = links.left.iter();
        let left = left.map(|said| format!("core: surfacing: {said}"));
        authored.left.extend(left);
        authored.told.extend(links.told.iter().cloned());
        Ok(links)
    }

    /// What the tools of the project left in the place of its links, where the root
    /// `is_shown` to have it.
    fn home(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        is_shown: &dyn Fn(&Asked) -> bool,
    ) -> anyhow::Result<Home> {
        let found = asking.judged(&|asked| {
            let _ = asked.place(&ledger_at(&self.at.0));
            let _ = asked.place(&manifest_at(&self.at.0));
            if !is_shown(asked) {
                return Ok(Vec::new());
            }
            let left = left_by_tools(self.root, self.project)?;
            for write in &left {
                let _ = asked.place(&LinksToBe::place(self.root, &write.name));
                let _ = asked.place(&self.file_at(&write.name));
            }
            if asked.lacks_any() {
                return Ok(Vec::new());
            }
            let judged = left.into_iter();
            let judged = judged.map(|write| Ok((write.verdict(self.vcs, self.root)?, write)));
            judged.collect::<anyhow::Result<Vec<_>>>()
        })?;
        let (mut home, mut kept) = (Home::default(), Vec::new());
        for (verdict, write) in found {
            let Verdict::Adopt(first) = verdict else {
                home.conflicts.push(write);
                continue;
            };
            if first.is_empty() {
                let digest = owned_digest(&write.bytes);
                home.rwvs.insert(write.name.clone(), digest);
            }
            kept.extend(first);
            home.comes.insert(write.name, write.bytes);
        }
        if home.conflicts.is_empty() && !kept.is_empty() {
            let what = crate::whose::said::kept(&self.at.0, &kept);
            let name = self.restore_point(draft, &kept)?;
            home.told = name.map(|name| self.kept_as(&name, what));
        }
        Ok(home)
    }

    /// Have rwv vouch no more for a tool's file that no integration makes. The file
    /// stays.
    fn forgets_what_nothing_makes(
        &self,
        asking: &Snapshot<'_>,
        files: &ProjectFiles<'_>,
        authored: &mut Authored,
    ) -> anyhow::Result<()> {
        let mut noted = asking.judged(&|asked| attested_asked(asked, &self.at.0))?;
        let made = files.generated();
        let goes: BTreeSet<&str> = authored.off.files().collect();
        noted.retain(|path| !made.contains_key(path) && !goes.contains(path.as_str()));
        let said = noted.iter().map(|path| {
            format!("[forgot] core: nothing enabled here generates {path}; rwv no longer vouches for it")
        });
        authored.told.extend(said);
        authored.forgotten = noted;
        Ok(())
    }

    /// Have `authored` say of each lock that the tools that `ran` wrote what it is
    /// and what it was made from. One that stands at the root in the place of its
    /// link is left there, unless `authored` has it come home.
    fn notes_locks(
        &self,
        asking: &Snapshot<'_>,
        files: &ProjectFiles<'_>,
        ran: &[Ran],
        authored: &mut Authored,
    ) -> anyhow::Result<()> {
        for Ran { it, .. } in ran.iter().filter(|ran| ran.failed.is_none()) {
            let lock = it.run.lock;
            let at_root = asking.content_of(&LinksToBe::place(self.root, lock));
            let text = match authored.then.get(lock) {
                Some(text) => text.clone(),
                None if matches!(at_root, Ok(Some(Content::Text(_)))) => {
                    let said = unadopted(self.root, self.project, lock, "materialize");
                    let said = format!("core: surfacing: {said}");
                    if !authored.left.contains(&said) {
                        authored.left.push(said);
                    }
                    continue;
                }
                None => self.text_of(asking, lock),
            };
            let Some(text) = text else {
                continue;
            };
            let inputs = self.inputs(files, lock, authored);
            let moved = moved_inputs(&it.inputs, &inputs);
            if !moved.is_empty() {
                let why = not_recorded(&self.at.0, lock, &moved);
                authored.failed.push(Failed {
                    integration: it.integration.clone(),
                    why: IssueMessage::of_error(&why),
                });
                continue;
            }
            let digest = owned_digest(&text);
            if !it.was_changed {
                authored.by_tools.insert(lock.to_owned(), digest.clone());
            }
            let made = Generation {
                entry: LedgerEntry::Generated { digest, inputs },
                is_noted_anew: it.run.notes_inputs,
            };
            authored.made.insert(lock.to_owned(), made);
        }
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::activate::ActivateOptions;
    use crate::workspace::WorkspaceContext;
    use crate::writer::effects::Watch;
    use crate::writer::on_disk::sample::{copy, git};
    use std::cell::Cell;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    const LIB: &str = "github/acme/lib";
    const EACH_WEAVES: &str = ".cargo/config.toml";
    const OFF: &str = "demo.code-workspace";

    const LOOK: &str = "RWV_TEST_PRESENTED_LOOK";
    const EFFECT: &str = "RWV_TEST_PRESENTED_EFFECT";
    const ROOT: &str = "RWV_TEST_PRESENTED_ROOT";
    const GITS: &str = "gits";

    /// Kills the process right before the effect with this number, once it wrote
    /// into the folder which gits it leaves.
    struct DiesAt {
        effect: usize,
        met: Cell<usize>,
        notes: PathBuf,
    }

    impl Watch for DiesAt {
        fn before(&self, _: usize, _: &str, git: &[u32]) {
            if self.met.replace(self.met.get() + 1) == self.effect {
                let git: Vec<String> = git.iter().map(ToString::to_string).collect();
                std::fs::write(self.notes.join(GITS), git.join("\n")).unwrap();
                let own = nix::unistd::getpid();
                nix::sys::signal::kill(own, nix::sys::signal::Signal::SIGKILL).unwrap();
                loop {
                    std::thread::park();
                }
            }
        }

        fn after(&self, _: usize) {}
    }

    struct Weave {
        tmp: Option<tempfile::TempDir>,
        root: PathBuf,
    }

    impl Weave {
        /// It shows `other`, a tool of which left its lock there. The commit of `demo`
        /// has a file that each weave makes, and one of an integration that is off.
        fn made() -> Self {
            let tmp = crate::tempdir().unwrap();
            let root = crate::path_spelling::resolve(tmp.path())
                .unwrap()
                .join("ws");
            std::fs::create_dir(&root).unwrap();
            let tmp = Some(tmp);
            let weave = Self { tmp, root };
            weave.write(
                &format!("{LIB}/Cargo.toml"),
                "[package]\nname = \"lib\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
            );
            weave.write(&format!("{LIB}/src/lib.rs"), "");
            weave.is_a_repository(LIB);
            for name in ["demo", "other"] {
                let manifest = format!(
                    "history = \"linear\"\n\n[repositories.\"{LIB}\"]\ntype = \"git\"\nurl = \
                     \"https://example.invalid/acme/lib.git\"\nbranch = \"main\"\nrole = \
                     \"owned\"\n\n[integrations.cargo-workspace]\nrustc-wrapper = \"sh\"\n"
                );
                weave.write(&format!("projects/{name}/rwv.toml"), &manifest);
                weave.write(
                    &format!("projects/{name}/Cargo.lock"),
                    &format!("version = 4\n# {name}\n"),
                );
                weave.is_a_repository(&format!("projects/{name}"));
                weave.write(".rwv-active", &format!("{name}\n"));
                let ctx = WorkspaceContext::resolve_invocation(&weave.root, None).unwrap();
                let opts = ActivateOptions {
                    no_materialize: true,
                    ..Default::default()
                };
                let code = "vscode-workspace";
                crate::integration_settings::run_set_enabled(code, true, &ctx, opts).unwrap();
            }
            let demo = weave.root.join("projects/demo");
            weave.shows("demo").select(None, false).map(drop).unwrap();
            assert!(demo.join(EACH_WEAVES).is_file() && demo.join(OFF).is_file());
            git(&demo, &["add", "-f", "."]);
            git(&demo, &["commit", "-q", "-m", "all of it"]);
            let manifest = std::fs::read_to_string(demo.join("rwv.toml")).unwrap();
            let is_off = manifest.replace("enabled = true", "enabled = false");
            assert_ne!(is_off, manifest);
            weave.write("projects/demo/rwv.toml", &is_off);
            weave
        }

        fn copied(&self) -> Self {
            let tmp = crate::tempdir().unwrap();
            let root = crate::path_spelling::resolve(tmp.path())
                .unwrap()
                .join("ws");
            copy(&self.root, &root);
            let tmp = Some(tmp);
            Self { tmp, root }
        }

        fn with_other_shown(self) -> Self {
            let no_tools = Some(SkipReason::NoMaterialize);
            self.shows("other").select(no_tools, false).unwrap();
            std::fs::remove_file(self.root.join("Cargo.lock")).unwrap();
            self.write("Cargo.lock", "version = 4\n# a tool's\n");
            self
        }

        fn shows(&self, name: &str) -> Presenting<'_> {
            let name = ProjectName::new(name).unwrap();
            Presenting::next_at(&self.root, &name).unwrap().unwrap()
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn is_a_repository(&self, at: &str) {
            let at = &self.root.join(at);
            git(at, &["init", "-q", "-b", "main"]);
            git(at, &["config", "user.name", "t"]);
            git(at, &["config", "user.email", "t@t"]);
            git(at, &["add", "-A"]);
            git(at, &["commit", "-q", "-m", "one"]);
        }

        /// All that a person sees of the root and of both projects, without what the
        /// writer keeps for itself.
        fn state(&self) -> BTreeMap<String, String> {
            let mut state = BTreeMap::new();
            let mut folders = vec![self.root.clone()];
            while let Some(folder) = folders.pop() {
                for entry in std::fs::read_dir(folder).unwrap() {
                    let path = entry.unwrap().path();
                    let name = path.strip_prefix(&self.root).unwrap();
                    let name = name.to_string_lossy().into_owned();
                    let own = path.file_name().unwrap().to_string_lossy();
                    if own == ".rwv-entries" || own.starts_with(".rwv-1") {
                        continue;
                    }
                    if let Ok(leads) = std::fs::read_link(&path) {
                        state.insert(name, format!("-> {}", leads.display()));
                    } else if path.is_dir() {
                        if !name.ends_with(".git") {
                            folders.push(path);
                        }
                    } else {
                        let text = std::fs::read(&path).unwrap();
                        state.insert(name, String::from_utf8_lossy(&text).into_owned());
                    }
                }
            }
            for name in ["demo", "other"] {
                let at = self.root.join("projects").join(name);
                for asked in [
                    &["ls-tree", "-r", "HEAD"][..],
                    &["ls-files", "-s"],
                    &["status", "--porcelain"],
                    &["log", "--format=%s"],
                ] {
                    state.insert(format!("{name}: {asked:?}"), git(&at, asked));
                }
                let excludes = std::fs::read_to_string(at.join(".git/info/exclude"));
                state.insert(format!("{name}: excluded"), excludes.unwrap());
            }
            state
        }

        /// Have `demo` looked at, and answer how many effects there were.
        fn runs(&self, look: &str, effect: usize) -> usize {
            let presenting = self.shows("demo");
            let watch = DiesAt {
                effect,
                met: Cell::new(0),
                notes: self.root.parent().unwrap().to_owned(),
            };
            let tools = Tools::new(Some(SkipReason::NoMaterialize), "again");
            let writer = WeaveRoot::of(&self.root);
            let writer = crate::open_entries::writer(writer, presenting.vcs.as_ref(), &watch);
            let typed = presenting.typed(look, Vec::new());
            let asks = Asks {
                regenerates: false,
                takes_undeclared: false,
            };
            let look = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| match look {
                SWITCH => presenting.shown(asking, draft, &tools),
                _ => presenting.made_real(asking, draft, &tools, &asks),
            };
            written(&writer, &typed, &look).map(drop).unwrap();
            watch.met.get()
        }

        /// The same in a process of its own, which is killed before `effect`.
        fn is_killed(&self, look: &str, effect: usize) {
            use std::os::unix::process::ExitStatusExt;
            let name = concat!(module_path!(), "::plays_the_verb");
            let name = name.split_once("::").unwrap().1;
            let tmp = self.root.parent().unwrap();
            let out = crate::test_env::command(std::env::current_exe().unwrap())
                .args(["--exact", name, "--test-threads=1", "--nocapture"])
                // What a killed process leaves goes with the weave.
                .env("TMPDIR", tmp)
                .env(LOOK, look)
                .env(EFFECT, effect.to_string())
                .env(ROOT, &self.root)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.signal(), Some(9), "{look} at {effect}: {said}");
            let gits = std::fs::read_to_string(tmp.join(GITS)).unwrap();
            for git in gits.lines() {
                let git = nix::unistd::Pid::from_raw(git.parse().unwrap());
                while nix::sys::signal::kill(git, None).is_ok() {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
        }
    }

    const SWITCH: &str = "switch";
    const REAL: &str = "make real";

    #[test]
    fn plays_the_verb() {
        let Some(root) = std::env::var_os(ROOT) else {
            return;
        };
        let asked = |name: &str| std::env::var(name).unwrap();
        let root = PathBuf::from(root);
        let weave = Weave { tmp: None, root };
        weave.runs(&asked(LOOK), asked(EFFECT).parse().unwrap());
    }

    #[track_caller]
    fn is_whole_wherever_it_dies(made: &Weave, look: &str) -> Weave {
        let whole = made.copied();
        assert!(whole.tmp.is_some());
        let old = whole.state();
        let effects = whole.runs(look, usize::MAX);
        let new = whole.state();
        assert_ne!(old, new);
        assert!(effects > 5, "{effects}");
        let (next, ends) = (AtomicUsize::new(0), Mutex::new(BTreeSet::new()));
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| loop {
                    let effect = next.fetch_add(1, Ordering::SeqCst);
                    if effect >= effects {
                        break;
                    }
                    let goes_on = is_whole_at(&made.copied(), look, effect, [&old, &new]);
                    ends.lock().unwrap().insert(goes_on);
                });
            }
        });
        let ends = ends.into_inner().unwrap();
        assert_eq!(ends.len(), 2, "some are taken back and some are ended");
        whole
    }

    /// Whether the run that is killed before `effect` is ended, and not taken back.
    fn is_whole_at(
        weave: &Weave,
        look: &str,
        effect: usize,
        [old, new]: [&BTreeMap<String, String>; 2],
    ) -> bool {
        assert_eq!(weave.state(), *old);
        weave.is_killed(look, effect);

        crate::open_entries::meet(&weave.root, true).unwrap();

        let state = weave.state();
        let differs = |from: &BTreeMap<String, String>| {
            let paths = state.keys().chain(from.keys());
            let paths = paths.filter(|path| state.get(*path) != from.get(*path));
            paths.cloned().collect::<BTreeSet<_>>()
        };
        let from = [old, new].map(differs);
        assert!(
            from.iter().any(BTreeSet::is_empty),
            "killed before effect {effect}, it is another than before in {:?} and than after \
             in {:?}",
            from[0],
            from[1]
        );
        weave.runs(look, usize::MAX);
        assert_eq!(weave.state(), *new, "typed again after effect {effect}");
        from[1].is_empty()
    }

    #[test]
    fn a_switch_that_dies_anywhere_leaves_the_old_project_shown_or_the_new_one() {
        let whole = is_whole_wherever_it_dies(&Weave::made().with_other_shown(), SWITCH);
        let state = whole.state();
        assert_eq!(state[".rwv-active"], "demo\n");
        assert_eq!(
            state["projects/other/Cargo.lock"],
            "version = 4\n# a tool's\n"
        );
        assert_eq!(state["Cargo.lock"], "-> projects/demo/Cargo.lock");
    }

    #[test]
    fn a_materialize_that_dies_anywhere_did_nothing_or_all_of_it() {
        let whole = is_whole_wherever_it_dies(&Weave::made(), REAL);
        let demo = whole.root.join("projects/demo");
        assert_eq!(git(&demo, &["ls-files", EACH_WEAVES, OFF]), "");
        assert!(demo.join(EACH_WEAVES).is_file() && !demo.join(OFF).exists());
    }
}
