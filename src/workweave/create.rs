//! A new workweave in two plans: its checkouts with their branches and what stands
//! at its root, all of them or none; then what has its place in the checkouts.

use super::{copy_over, digest_of_copy, pinned_start, TrackedHere, CREATE};
use crate::activate::{own_copy_owned_paths, ActivateOptions, LinksToBe};
use crate::alignment::{Aligned, Aligner, Found};
use crate::manifest::{
    LockFile, Manifest, ProjectName, RepoKey, RepoPath, Role, WorkweaveConfig, WorkweaveName,
};
use crate::owned_state::{Generation, LedgerEntry};
use crate::path_spelling::{native_relative, resolve, CanonicalPath};
use crate::plan::linked::{NewCheckout, On};
use crate::plan::snapshot::Snapshot;
use crate::plan::{Bytes, Commit, Content, Draft, FileAt};
use crate::records::{BranchName, Record};
use crate::setter::authored::Authored;
use crate::setter::checkout::{unread, ProjectAt};
use crate::setter::ledger::LedgerHeld;
use crate::setter::tools::{Ran, ToRun, Tools};
use crate::skipped::{SkipReason, SkippedEffect};
use crate::state_file::StatePath;
use crate::tree_path::TreePath;
use crate::vcs::{
    project_vcs, vcs_for, CommitId, RawRefName, ResolvedRevisionId, Upstream, Vcs, WriteBit,
};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, ConfigAt, LineAt, PathAt, RefAt, StoreAt};
use crate::whose::parts::ProjectFiles;
use crate::workspace::{
    project_dir, project_rel_dir, WeaveRoot, WorkspaceSession, WorkweaveMarker,
};
use crate::workweave_index::IndexClaim;
use crate::writer::afterwards::GoesOn;
use crate::writer::effects::Unwatched;
use crate::writer::Typed;
use anyhow::Context;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// A workweave that nothing stands in the way of, as it was judged.
pub(super) struct Making<'a> {
    pub(super) primary_root: &'a Path,
    pub(super) source_root: &'a Path,
    pub(super) project: &'a ProjectName,
    pub(super) name: &'a WorkweaveName,
    pub(super) root: PathBuf,
    pub(super) manifest: &'a Manifest,
    pub(super) lock: &'a Option<LockFile>,
    pub(super) start: &'a ResolvedRevisionId,
    pub(super) starts_at_head: bool,
    pub(super) branch: Option<(&'a BranchName, &'a Record)>,
    pub(super) activation: ActivateOptions,
}

/// A checkout that comes with it.
struct Comes<'a> {
    member: Option<&'a RepoPath>,
    place: PathBuf,
    store: StoreAt,
    commit: CommitId,
    on_branch: bool,
    /// What a branch of that name at a remote is to its new one here.
    upstream: Option<Upstream>,
    role: Role,
    submodules: bool,
}

/// What the second plan came to.
struct Settled {
    authored: Authored,
    to_run: Vec<ToRun>,
    links: LinksToBe,
}

/// What of its files is made from the source's, read once.
struct FromSource {
    texts: BTreeMap<String, Vec<u8>>,
    made: BTreeMap<String, Generation>,
    copies: BTreeMap<String, String>,
}

impl Making<'_> {
    /// Why the tools could not be started, where the workweave stands without
    /// what they make.
    pub(super) fn makes(&self, views: &Views) -> anyhow::Result<Option<anyhow::Error>> {
        let vcs = project_vcs();
        let vcs = vcs.as_ref();
        let comes = self.checkouts(vcs, views)?;
        let occupied = crate::workspace::create_identity_dir(&self.root)?;
        if let crate::workspace::MintedDir::Occupied(occupant) = occupied {
            crate::refuse!(
                crate::refusal::RefusalKind::TargetDirOccupied,
                "cannot create workweave `{}` for project `{}`: {}.",
                self.name,
                self.project,
                occupant.describe()
            );
        }
        let goes_on = self.stands(vcs, &comes).inspect_err(|_| {
            // It stays where anything is in it.
            let _ = std::fs::remove_dir(&self.root);
        })?;
        self.records(vcs)?;
        self.settles(vcs, &comes, goes_on)
    }

    fn dir(&self) -> PathBuf {
        project_dir(&self.root, self.project)
    }

    fn typed(&self, kept_in: &StoreAt, goes_on_from: Option<&GoesOn>) -> Typed {
        Typed {
            verb: CREATE.to_owned(),
            args: vec![self.name.to_string()],
            workspace: self.source_root.to_path_buf(),
            kept_in: kept_in.clone(),
            takes_back: None,
            goes_on_from: goes_on_from.map(|it| it.id().to_owned()),
        }
    }

    fn again(&self) -> String {
        crate::workspace::spelled_here(format!("rwv {CREATE} {}", self.name))
    }

    fn checkouts(&self, vcs: &dyn Vcs, views: &Views) -> anyhow::Result<Vec<Comes<'_>>> {
        let store_of = |vcs: &dyn Vcs, clone: &Path| -> anyhow::Result<StoreAt> {
            let store = views.store_handle(vcs, clone)?;
            Ok(StoreAt(store.shared_dir().to_path_buf()))
        };
        let is_feature = matches!(self.branch, Some((_, Record::Feature { .. })));
        let mut comes = Vec::new();
        for (path, entry) in self.manifest.iter_entries() {
            let vcs = vcs_for(entry.vcs_type);
            let vcs = vcs.as_ref();
            let clone = self.source_root.join(path.as_path());
            let on_branch = is_feature && matches!(entry.role, Role::Owned | Role::Fork);
            let branch = self.branch.filter(|_| on_branch);
            let upstream = match branch {
                Some((branch, _)) => {
                    match crate::alignment::find_e(vcs, views, &clone, entry, &raw_of(branch))? {
                        Found::OnRemote { upstream, .. }
                        | Found::LocalGivenUpstream { upstream, .. } => Some(upstream),
                        Found::Local { .. } | Found::Foreign { .. } | Found::Nowhere => None,
                    }
                }
                None => None,
            };
            let start = pinned_start(self.lock, vcs, views, &clone, path)?;
            comes.push(Comes {
                member: Some(path),
                place: path.as_path().to_path_buf(),
                store: store_of(vcs, &clone)?,
                commit: start.id().clone(),
                on_branch,
                upstream,
                role: entry.role,
                submodules: entry.recurse_submodules.into(),
            });
        }
        comes.push(Comes {
            member: None,
            place: project_rel_dir(self.project),
            store: store_of(vcs, &project_dir(self.source_root, self.project))?,
            commit: self.start.id().clone(),
            on_branch: self.branch.is_some(),
            upstream: None,
            role: Role::Owned,
            submodules: false,
        });
        Ok(comes)
    }

    /// What `comes` is on. A branch that is left over from an earlier run and has
    /// nothing of its own is taken as it stands.
    fn on(&self, vcs: &dyn Vcs, asking: &Snapshot<'_>, comes: &Comes<'_>) -> anyhow::Result<On> {
        let (store, commit) = (comes.store.clone(), comes.commit.clone());
        let Some((branch, _)) = self.branch.filter(|_| comes.on_branch) else {
            return Ok(On::None(store, commit));
        };
        let at = BranchAt {
            store,
            branch: raw_of(branch),
        };
        match asking.tip(&RefAt::Branch(at.clone())).map_err(unread)? {
            None => Ok(On::New(at, commit)),
            Some(Commit::There(tip)) if tip == commit => Ok(On::Standing(at)),
            Some(tip) => Err(crate::diagnosis::State::NameExists
                .of(comes.place.display())
                .subject(branch)
                .listing([format!(
                    "at {tip}; this create would have started it at {commit}"
                )])
                .judge(vcs)
                .refused()),
        }
    }

    /// The first plan: all that makes it a workweave.
    fn stands(&self, vcs: &dyn Vcs, comes: &[Comes<'_>]) -> anyhow::Result<GoesOn> {
        let kept_in = comes
            .last()
            .expect("the project comes with it")
            .store
            .clone();
        let marker = WorkweaveMarker::new(
            self.primary_root,
            self.project.clone(),
            self.name.clone(),
            self.source_root,
        );
        let parent = marker.parent().clone();
        let marker = (WorkweaveMarker::path_in(&self.root), marker.text()?);
        let look = |claim: &IndexClaim, asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            for it in comes {
                draft.makes_checkout(NewCheckout {
                    at: CheckoutAt(self.root.join(&it.place)),
                    on: self.on(vcs, asking, it)?,
                    bit: bit_of(it.role),
                    submodules: it.submodules,
                });
                if let Some((branch, upstream)) = self.branch.zip(it.upstream.as_ref()) {
                    let (branch, _) = branch;
                    let is = [
                        ("remote", upstream.remote.to_string()),
                        ("merge", format!("refs/heads/{}", upstream.branch)),
                    ];
                    for (key, value) in is {
                        let (store, key) = (it.store.clone(), format!("branch.{branch}.{key}"));
                        let value = vec![Bytes(value.into_bytes())];
                        draft.sets(ConfigAt { store, key }, value);
                    }
                }
            }
            self.links(comes, draft, false);
            writes_own(draft, &marker);
            claim.leads(asking, draft, &|index| {
                index.records(self.name, CanonicalPath::of(&self.root), parent.clone());
            })?;
            draft.goes_on(&self.again());
            Ok(())
        };
        let written = IndexClaim::hold(self.primary_root, self.project, |claim| {
            let root = WeaveRoot::of(self.primary_root);
            let writer = crate::open_entries::writer(root, vcs, &Unwatched);
            let typed = self.typed(&kept_in, None);
            crate::setter::written(&writer, &typed, &|asking, draft| look(claim, asking, draft))
        })?;
        written
            .goes_on
            .context("the workweave stands, and what belongs in its checkouts is missing")
    }

    /// The links that `rwv.toml` names, those below a checkout or the others.
    fn links(&self, comes: &[Comes<'_>], draft: &mut Draft<Commit>, below: bool) {
        for entry in self.config().map_or(&[][..], |config| &config.link) {
            let source = self.source_root.join(entry);
            if !source.exists() {
                continue;
            }
            let source = resolve(&source).unwrap_or(source);
            let at = comes.iter().find_map(|it| {
                let path = native_relative(entry);
                let path = path.strip_prefix(&it.place).ok()?.to_path_buf();
                let path = crate::path_spelling::weave_relative(&path);
                let checkout = CheckoutAt(self.root.join(&it.place));
                let path = TreePath::of_text(&path);
                Some(FileAt::InCheckout(PathAt::new(&checkout, path)))
            });
            if at.is_some() == below {
                let at = at.unwrap_or_else(|| LinksToBe::place(&self.root, entry));
                draft.writes(at, Some(Content::Link(source)));
            }
        }
    }

    fn config(&self) -> Option<&WorkweaveConfig> {
        self.manifest.workweave.as_ref()
    }

    /// Its branch's record, which belongs into the first plan.
    fn records(&self, vcs: &dyn Vcs) -> anyhow::Result<()> {
        let Some((branch, record)) = self.branch else {
            return Ok(());
        };
        let (views, dir) = (&Views::new(), project_dir(self.source_root, self.project));
        let replaced =
            crate::switch::write_created_record(vcs, views, self.project, &dir, branch, record)?;
        let mut lines: Vec<String> = replaced.into_iter().collect();
        if let Record::Feature { target, as_mode } = record {
            let recorded =
                crate::branch::target_recorded_lines(vcs, views, &dir, branch, target, *as_mode)?;
            lines.extend(recorded);
        }
        for line in lines {
            eprintln!("rwv {CREATE}: {line}");
        }
        Ok(())
    }

    /// Copy what `rwv.toml` names, and answer the digest of each. It stays out of
    /// every plan: a plan's texts are kept in a store.
    fn copies(&self, views: &Views) -> anyhow::Result<BTreeMap<String, String>> {
        let members = self.manifest.iter_entries().map(|(path, entry)| {
            let checkout = self.root.join(path.as_path());
            (checkout, vcs_for(entry.vcs_type))
        });
        let own = (self.dir(), project_vcs());
        let tracked = TrackedHere::of(views, members.chain([own]).collect());
        let mut copied = BTreeMap::new();
        for entry in self.config().map_or(&[][..], |config| &config.copy) {
            let (source, to) = (self.source_root.join(entry), self.root.join(entry));
            if !source.exists() {
                continue;
            }
            copy_over(&self.root, entry, &source, &to, &tracked)?;
            let is_copied = to.symlink_metadata().is_ok();
            if is_copied && crate::workspace::link_below(&self.root, &to).is_none() {
                copied.insert(entry.clone(), digest_of_copy(&to)?.0);
            }
        }
        Ok(copied)
    }

    fn from_source(&self, vcs: &dyn Vcs, views: &Views) -> anyhow::Result<FromSource> {
        let dir = project_dir(self.source_root, self.project);
        let mut names = own_copy_owned_paths(self.source_root, self.project, self.manifest);
        let mut made = BTreeMap::new();
        if self.starts_at_head {
            for (name, entry) in crate::owned_state::generated_in(&dir)? {
                if let LedgerEntry::Generated { digest, inputs } = entry {
                    let (notes_inputs, name_there) = (true, name.clone());
                    made.insert(
                        name_there,
                        Generation {
                            digest,
                            inputs,
                            notes_inputs,
                        },
                    );
                }
                names.insert(name);
            }
        }
        let tracked = views.tracked(vcs, &self.dir())?;
        let texts = names.into_iter().filter_map(|name| {
            let file = dir.join(native_relative(&name));
            let is_file = file.symlink_metadata().is_ok_and(|meta| meta.is_file());
            let is_carried = is_file && !tracked.holds(&name);
            Some((name, std::fs::read(file).ok().filter(|_| is_carried)?))
        });
        let texts: BTreeMap<_, _> = texts.collect();
        made.retain(|name, _| texts.contains_key(name));
        Ok(FromSource {
            texts,
            made,
            copies: self.copies(views)?,
        })
    }

    /// The state it begins with: aligned for its branch, which took in each commit
    /// that it stands on.
    fn state(&self, vcs: &dyn Vcs, views: &Views, comes: &[Comes<'_>]) -> anyhow::Result<Own> {
        let aligner = Aligner::open(views, &self.root, self.project, Default::default())?;
        let state = match self.branch {
            None => {
                let mut state = aligner.state.clone();
                state.aligned = Some(Aligned::Detached);
                state
            }
            Some((branch, _)) => {
                let mut state = aligner.next_state(self.manifest);
                let key = |it: &Comes<'_>| match it.member {
                    Some(member) => member.as_str().to_owned(),
                    None => crate::alignment::took_in_key(&RepoKey::Project, self.project),
                };
                let tips = comes.iter().map(|it| (key(it), it.commit.clone()));
                state.took_in.insert(branch.to_string(), tips.collect());
                state
            }
        };
        let text = crate::alignment::state_to_be(vcs, views, &self.dir(), &state)?;
        text.context("the project's checkout was made and is none")
    }

    /// The second plan, and what comes of the tools: all that has its place in the
    /// checkouts. The plan that makes them can't write in them.
    fn settles(
        &self,
        vcs: &dyn Vcs,
        comes: &[Comes<'_>],
        goes_on: GoesOn,
    ) -> anyhow::Result<Option<anyhow::Error>> {
        let (views, dir) = (&Views::new(), self.dir());
        let source = self.from_source(vcs, views)?;
        let mut own = vec![self.state(vcs, views, comes)?];
        for it in comes.iter().filter(|it| it.member.is_some()) {
            let checkout = self.root.join(&it.place);
            let private = crate::git::git_dir_link(&checkout)
                .with_context(|| format!("{} was made and is none", checkout.display()))?;
            let settled = crate::settle::as_settled(private.git_dir(), &it.commit, it.role);
            own.push(settled);
        }
        let at = CheckoutAt(dir.clone());
        let store = &comes.last().expect("the project comes with it").store;
        let not_started =
            crate::activate::refuse_what_no_tool_reads(&self.root, self.project, self.manifest)
                .err()
                .filter(|_| !self.activation.no_materialize);
        let not_run = (self.activation.no_materialize || not_started.is_some())
            .then_some(SkipReason::NoMaterialize);
        let again = self.again();
        let tools = Tools::new(not_run, &again);
        let second = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            let keeps = crate::git::kept_texts();
            let at = ProjectAt::open((vcs, keeps), asking, (&self.root, self.project), &at, store)?;
            let session = WorkspaceSession::new(&self.root);
            let files =
                ProjectFiles::new(vcs, &session, self.project, self.manifest, self.manifest)
                    .reading(asking);
            let mut authored = self.brings(&at, draft, &files, &source)?;
            self.links(comes, draft, true);
            own.iter().for_each(|own| writes_own(draft, own));
            let links = at.links(asking, draft, &session, self.manifest, &authored)?;
            let links = links.context("its marker names another project")?;
            let to_run = at.runs_tools(asking, draft, &files, &tools, &links, &mut authored)?;
            at.notes(asking, draft, &files, &authored, Some(&links.recorded))?;
            Ok(Settled {
                authored,
                to_run,
                links,
            })
        };
        let typed = self.typed(store, Some(&goes_on));
        let (settled, ended) = self.written(vcs, &typed, &second)?;
        drop(goes_on);
        let Settled {
            mut authored,
            to_run,
            links,
        } = settled;
        for left in &links.left {
            eprintln!("[warning] core: surfacing: {left}");
        }
        let ran = crate::setter::ran(to_run, ended.as_ref());
        if !ran.is_empty() {
            self.takes_in(vcs, &at, store, &ran)?;
        }
        authored.failed.extend(ran.iter().filter_map(Ran::failure));
        self.tells(authored);
        Ok(not_started)
    }

    /// Note what the tools made. No commit takes it in.
    fn takes_in(
        &self,
        vcs: &dyn Vcs,
        at: &CheckoutAt,
        store: &StoreAt,
        ran: &[Ran],
    ) -> anyhow::Result<()> {
        let third = |asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            let keeps = crate::git::kept_texts();
            let at = ProjectAt::open((vcs, keeps), asking, (&self.root, self.project), at, store)?;
            let session = WorkspaceSession::new(&self.root);
            let files =
                ProjectFiles::new(vcs, &session, self.project, self.manifest, self.manifest)
                    .reading(asking);
            let mut authored = Authored::default();
            at.takes_locks(asking, [&files, &files], ran, &mut authored)?;
            for turn in &authored.turns {
                if turn.from.file != turn.to.file {
                    let text = turn.to.file.clone().map(|text| Content::Text(Bytes(text)));
                    draft.writes(at.file_at(&turn.path), text);
                }
            }
            let links = at.links(asking, draft, &session, self.manifest, &authored)?;
            let recorded = links.as_ref().map(|links| &links.recorded);
            at.notes(asking, draft, &files, &authored, recorded)
        };
        let typed = self.typed(store, None);
        self.written(vcs, &typed, &third).map(|_| ())
    }

    fn written<T>(
        &self,
        vcs: &dyn Vcs,
        typed: &Typed,
        look: &dyn Fn(&Snapshot<'_>, &mut Draft<Commit>) -> anyhow::Result<T>,
    ) -> anyhow::Result<(T, Option<crate::writer::Ended>)> {
        let dir = self.dir();
        let ledger = LedgerHeld::from_now(&dir)?;
        let is_lost = || ledger.is_lost();
        let writer = crate::writer::Writer {
            stopped: &is_lost,
            ..crate::open_entries::writer(WeaveRoot::of(self.primary_root), vcs, &ledger)
        };
        crate::setter::written(&writer, typed, look)
            .map(|written| (written.came, written.ended))
            .map_err(|why| ledger.why_stopped(why))
    }

    /// The files that no commit has: those the source had made, and those each weave
    /// makes for itself.
    fn brings(
        &self,
        at: &ProjectAt<'_>,
        draft: &mut Draft<Commit>,
        files: &ProjectFiles<'_>,
        source: &FromSource,
    ) -> anyhow::Result<Authored> {
        let mut authored = Authored::default();
        authored.made.clone_from(&source.made);
        authored.copies.clone_from(&source.copies);
        let mut texts: BTreeMap<String, Option<Vec<u8>>> = source
            .texts
            .iter()
            .map(|(path, text)| (path.clone(), Some(text.clone())))
            .collect();
        let per_weave: BTreeSet<String> = files.per_weave();
        let mut own = BTreeMap::new();
        for path in &per_weave {
            let (store, line) = (at.store.clone(), format!("/{path}"));
            draft.excludes(LineAt { store, line }, true);
            let recorded = at.vcs.untouched().recorded(&at.at, path, Some(&at.tip))?;
            match recorded.committed.is_some() {
                true => authored.told.push(format!(
                    "core: {path} is committed, though each weave makes its own; it stays so \
                     here: `git rm --cached {path}` in {} takes it out",
                    crate::workspace::project_rel_path(self.project)
                )),
                false => drop(own.insert(path.clone(), texts.remove(path).flatten())),
            }
        }
        if !own.is_empty() {
            texts.extend(files.written_into(&own)?);
        }
        for (path, text) in texts {
            let Some(text) = text else { continue };
            let content = Content::Text(Bytes(text.clone()));
            draft.writes(at.file_at(&path), Some(content));
            authored.then.insert(path, Some(text));
        }
        Ok(authored)
    }

    fn tells(&self, authored: Authored) {
        authored.skipped.iter().for_each(SkippedEffect::report);
        for told in &authored.told {
            eprintln!("{told}");
        }
        for failed in &authored.failed {
            SkippedEffect::hook_failed(&failed.integration, failed.why.clone()).report();
        }
        for left in &authored.left {
            eprintln!("[warning] {left}");
            crate::exit_status::something_stays();
        }
        if self.activation.no_materialize
            && crate::activate::hooks_have_work(&self.root, self.project)
        {
            SkippedEffect::install_hooks(SkipReason::NoMaterialize).report();
        }
        crate::activate::warn_of_findings(&self.root, self.project, self.manifest);
    }
}

/// A file that only rwv writes, with its whole text.
type Own = (StatePath, Vec<u8>);

fn writes_own(draft: &mut Draft<Commit>, (path, text): &Own) {
    let own = path.clone().only_rwv_writes();
    let at = FileAt::Own(own.expect("nobody but rwv writes it"));
    draft.writes(at, Some(Content::Text(Bytes(text.clone()))));
}

fn raw_of(branch: &BranchName) -> RawRefName {
    RawRefName::new(branch.as_str())
}

fn bit_of(role: Role) -> WriteBit {
    match role {
        Role::Reference => WriteBit::ReadOnly,
        Role::Owned | Role::Fork | Role::Dependency => WriteBit::Writable,
    }
}
