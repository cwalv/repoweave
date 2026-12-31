//! A project as its weave root shows it, and what its tools make there: each
//! verb writes one plan, and the tools run once that is written.

use super::authored::Authored;
use super::checkout::Site;
use super::ledger::LedgerHeld;
use super::tools::{Leaves, Ran, ToRun, Tools};
use super::{ran, written, Written};
use crate::activate::{
    manifest_at, presented_asked, refuse_what_no_tool_reads, warn_integration_findings,
    written_through_names, LinksToBe, RebuiltLedger, SurfacingMode,
};
use crate::integration::{Integration, IntegrationContextBase};
use crate::integration_runner::build_detection_cache;
use crate::manifest::{Manifest, ProjectName};
use crate::owned_state::{
    ledger_anew, ledger_at, ledger_to_be, moved_inputs, owned_digest, Generation, LedgerEntry,
};
use crate::path_spelling::native_relative;
use crate::plan::snapshot::{Seen, Snapshot};
use crate::plan::{Bytes, Commit, Content, Draft};
use crate::refusal::RefusalKind;
use crate::root_write::{RootWrite, Verdict};
use crate::skipped::{SkipReason, SkippedEffect};
use crate::vcs::Vcs;
use crate::views::Views;
use crate::whose::change::{CheckoutAt, LineAt, StoreAt};
use crate::whose::parts::ProjectFiles;
use crate::whose::regions;
use crate::workspace::{
    active_project_at, active_project_text, project_dir, WeaveRoot, WorkspaceSession,
};
use crate::writer::effects::Unwatched;
use crate::writer::{Typed, Writer};
use anyhow::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// A project to be shown at a primary's root, in the place of the one that is.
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
}

impl<'a> Presenting<'a> {
    /// `None` where one of the two projects is in no repository.
    pub(crate) fn of(root: &'a Path, project: &ProjectName) -> anyhow::Result<Option<Self>> {
        let Some(project) = Placed::of(root, project) else {
            return Ok(None);
        };
        let mut leaves = None;
        if let Some(shown) = crate::shared_members::outgoing(root, &project.name) {
            if !left_by_tools(root, &shown)?.is_empty() {
                leaves = Placed::of(root, &shown);
                if leaves.is_none() {
                    return Ok(None);
                }
            }
        }
        Ok(Some(Self {
            root,
            vcs: crate::vcs::project_vcs(),
            project,
            leaves,
        }))
    }

    /// Have the root show the project, and its tools run where nothing says why
    /// they are not to.
    pub(crate) fn select(&self, not_run: Option<SkipReason>) -> anyhow::Result<Vec<SkippedEffect>> {
        let name = &self.project.name;
        let mut args = vec![name.to_string()];
        if not_run.is_some() {
            args.push("--no-materialize".to_owned());
        }
        let rebuilt = self.ledger_reads("activate", &args)?;
        let again = crate::workspace::spelled_here(format!("rwv activate {name}"));
        let tools = Tools::new(not_run, &again);
        let typed = self.typed("activate", args);
        let Written {
            came: mut look,
            ended,
            goes_on,
        } = self.writes(&typed, &|asking, draft| self.shown(asking, draft, &tools))?;
        let ran = ran(std::mem::take(&mut look.to_run), ended.as_ref());
        let failed = ran.iter().filter_map(Ran::failure);
        look.authored.failed.extend(failed);
        let mut noted = Ok(());
        if ran.iter().any(|ran| ran.failed.is_none()) {
            let typed = Typed {
                goes_on_from: goes_on.as_ref().map(|first| first.id().to_owned()),
                ..typed
            };
            let after = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
                self.made(asking, draft, &ran, &look.manifest)
            };
            match self.writes(&typed, &after) {
                Ok(second) => look.authored.left.extend(second.came.left),
                Err(why) => noted = Err(why),
            }
        }
        if let Some(goes_on) = goes_on.filter(|_| noted.is_ok()) {
            let root = WeaveRoot::of(self.root);
            let writer = crate::open_entries::writer(root, self.vcs.as_ref(), &Unwatched);
            // Where its file can't go, the next command names it once more.
            let _ = writer.through(goes_on);
        }
        let skipped = self.tell(look, &tools)?;
        noted.context("the project is shown, but what its tools made is not noted")?;
        rebuilt.report_recorded()?;
        Ok(skipped)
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
            site.fits_to_host(asking, draft, files, &each_weaves, &mut authored)?;
        }
        site.keeps_out(draft, &each_weaves, &mut authored)?;
        let home = self.goes_home(asking, draft, &mut authored)?;
        let is_there = |path: &str| match authored.then.get(path) {
            Some(text) => text.is_some(),
            None => site.at.0.join(native_relative(path)).exists(),
        };
        let asks: [&dyn Fn(&str) -> bool; 2] = [&is_there, &|path| home.contains(path)];
        let shows = (&manifest, SurfacingMode::Select);
        let links = site.links_shown(asking, draft, session, shows, asks)?;
        let links = links.expect("a project that is selected has links to be");
        for path in home.iter().filter(|path| !links.turns.contains_key(*path)) {
            draft.writes(LinksToBe::place(self.root, path), None);
        }
        let shown = Content::Text(Bytes(active_project_text(&self.project.name)));
        draft.writes(active_project_at(self.root), Some(shown));
        let left = links.left.iter();
        let left = left.map(|said| format!("core: surfacing: {said}"));
        authored.left.extend(left);
        authored.told.extend(links.told.iter().cloned());
        let leaves: &Leaves<'_> = &|_, _, _| false;
        let runs = (tools, leaves);
        let to_run = site.runs_tools(asking, draft, files, runs, &links, &mut authored)?;
        site.notes(asking, draft, files, &authored, Some(&links.recorded))?;
        Ok(Look {
            authored,
            to_run,
            manifest,
        })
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
        let (vcs, incoming) = (self.vcs.as_ref(), &self.project.name);
        let site = leaves.site(vcs, self.root);
        let found = asking.judged(&|asked| {
            if presented_asked(asked, self.root).as_ref() != Some(&leaves.name) {
                return Ok(Vec::new());
            }
            let left = left_by_tools(self.root, &leaves.name)?;
            for write in &left {
                let _ = asked.place(&LinksToBe::place(self.root, &write.name));
                let _ = asked.place(&site.file_at(&write.name));
            }
            if asked.lacks_any() {
                return Ok(Vec::new());
            }
            let judged = left.into_iter();
            let judged = judged.map(|write| Ok((write.verdict(vcs, self.root)?, write)));
            judged.collect::<anyhow::Result<Vec<_>>>()
        })?;
        let conflicts = found
            .iter()
            .filter(|(verdict, _)| *verdict == Verdict::Conflict);
        let conflicts = conflicts.map(|(_, write)| write.switch_refusal_message(incoming));
        let conflicts: Vec<String> = conflicts.collect();
        if !conflicts.is_empty() {
            crate::refuse!(
                RefusalKind::ConflictingRootWrite,
                "refusing to switch the weave root from project `{}` to `{incoming}`, and \
                 nothing was changed: {}",
                leaves.name,
                conflicts.join("; ")
            );
        }
        let (mut kept, mut rwvs) = (Vec::new(), BTreeMap::new());
        for (verdict, write) in &found {
            let Verdict::Adopt(first) = verdict else {
                continue;
            };
            if first.is_empty() {
                rwvs.insert(write.name.clone(), owned_digest(&write.bytes));
            }
            kept.extend(first.iter().cloned());
            let text = Content::Text(Bytes(write.bytes.clone()));
            draft.writes(site.file_at(&write.name), Some(text));
        }
        if !kept.is_empty() {
            let what = crate::whose::said::kept(&site.at.0, &kept);
            let name = site.restore_point(draft, &kept)?;
            authored
                .told
                .extend(name.map(|name| site.kept_as(&name, what)));
        }
        let text = asking.judged(&|asked| {
            let rwvs = rwvs.clone();
            let edit = |own: &mut crate::owned_state::OwnTexts| own.files.extend(rwvs);
            ledger_to_be(asked, &site.at.0, edit, BTreeMap::new(), None)
        })?;
        site.writes_ledger(draft, text);
        Ok(found.into_iter().map(|(_, write)| write.name).collect())
    }

    /// Note each lock that the tools that `ran` made, and what of.
    fn made(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        ran: &[Ran],
        manifest: &Manifest,
    ) -> anyhow::Result<Authored> {
        let site = &self.site();
        let session = &WorkspaceSession::new(self.root);
        let vcs = self.vcs.as_ref();
        let files = &ProjectFiles::new(vcs, session, &self.project.name, manifest, manifest);
        let mut authored = Authored::default();
        site.notes_locks(asking, files, ran, &mut authored)?;
        site.notes(asking, draft, files, &authored, None)?;
        Ok(authored)
    }

    /// It has no error to give but of what it only reads: by now all is written.
    fn tell(&self, look: Look, tools: &Tools<'_>) -> anyhow::Result<Vec<SkippedEffect>> {
        let Look {
            mut authored,
            manifest,
            ..
        } = look;
        let name = &self.project.name;
        if let Some(reason) = tools.not_run.clone() {
            let has_work = crate::activate::hooks_have_work(self.root, name);
            let skipped = has_work.then(|| SkippedEffect::install_hooks(reason));
            authored.skipped.extend(skipped);
        }
        let failed = authored.failed.iter();
        let failed = failed.map(|it| SkippedEffect::hook_failed(&it.integration, it.why.clone()));
        authored.skipped.extend(failed);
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
        Ok(authored.skipped)
    }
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

    /// Have the settings that this host decides come to its answer, but for a part
    /// that somebody changed.
    fn fits_to_host(
        &self,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        files: &ProjectFiles<'_>,
        each_weaves: &BTreeSet<String>,
        authored: &mut Authored,
    ) -> anyhow::Result<()> {
        let mut paths = files.by_rwv();
        paths.extend(each_weaves.iter().cloned());
        let texts = asking.judged(&|asked| {
            let texts = paths.iter().filter_map(|path| {
                let text = match asked.text(&self.file_at(path)) {
                    Seen::Is(text) => text.map(<[u8]>::to_vec),
                    // rwv writes nothing through a person's link.
                    Seen::Cannot(_) | Seen::NotYet => return None,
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
        let mut turns = fitted.texts;
        turns.retain(|path, text| texts[path] != *text);
        if turns.is_empty() {
            return Ok(());
        }
        let changed =
            asking.judged(&|asked| regions::changed(asked, self.vcs, files, self.root))?;
        for left in changed.left {
            if turns.remove(&left.path().to_lossy()).is_some() {
                let integration = left.integration();
                let said = format!("{integration}: {}", left.says(self.root));
                authored.left.push(said);
            }
        }
        for part in changed.handed_over {
            turns.remove(&part.file.path.to_lossy());
        }
        for (path, text) in turns {
            let to = text.clone().map(|text| Content::Text(Bytes(text)));
            draft.writes(self.file_at(&path), to);
            authored.then.insert(path, text);
        }
        Ok(())
    }

    /// Have what each weave makes for itself stay out of the commits to come. What
    /// is in them already is for a verb that commits.
    fn keeps_out(
        &self,
        draft: &mut Draft<Commit>,
        each_weaves: &BTreeSet<String>,
        authored: &mut Authored,
    ) -> anyhow::Result<()> {
        if each_weaves.is_empty() {
            return Ok(());
        }
        let tracked = Views::new().tracked(self.vcs, &self.at.0)?;
        for path in each_weaves {
            let (store, line) = (self.store.clone(), format!("/{path}"));
            draft.excludes(LineAt { store, line }, true);
            if tracked.holds(path) {
                authored.left.push(format!(
                    "core: `{path}` is tracked in {}, though each weave makes its own: `{}` takes \
                     it out of the commits, and the file stays",
                    self.label(),
                    crate::workspace::rwv_line(self.root, "materialize")
                ));
            }
        }
        Ok(())
    }

    /// Have `authored` say of each lock that the tools that `ran` wrote what it is
    /// and what it was made from. One that stands at the root in the place of its
    /// link is left there.
    fn notes_locks(
        &self,
        asking: &Snapshot<'_>,
        files: &ProjectFiles<'_>,
        ran: &[Ran],
        authored: &mut Authored,
    ) -> anyhow::Result<()> {
        for Ran { it, .. } in ran.iter().filter(|ran| ran.failed.is_none()) {
            let lock = it.run.lock;
            let text_at = |at| match asking.content_of(&at) {
                Ok(Some(Content::Text(Bytes(text)))) => Some(text),
                _ => None,
            };
            if text_at(LinksToBe::place(self.root, lock)).is_some() {
                let said =
                    crate::root_write::unadopted(self.root, self.project, lock, "materialize");
                authored.left.push(format!("core: surfacing: {said}"));
                continue;
            }
            let Some(text) = text_at(self.file_at(lock)) else {
                continue;
            };
            let inputs = self.inputs(files, lock, authored);
            let moved = moved_inputs(&it.inputs, &inputs);
            if !moved.is_empty() {
                authored.left.push(format!(
                    "{}: {} changed while its tool ran, so {lock} may not follow from it: run \
                     `{}`",
                    it.integration,
                    moved.join(", "),
                    crate::workspace::rwv_line(self.root, "materialize")
                ));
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
