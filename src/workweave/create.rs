//! A new workweave in two plans: its checkouts with their branches and what stands
//! at its root, all of them or none; then what has its place in the checkouts.

use super::{
    digest_of_copy, materialize_member, pinned_start, populate_member_submodules,
    refuse_names_below, remake_checkout_of_project, store_behind, BranchChoice, CreateWorkweave,
    Placement, CREATE,
};
use crate::activate::{own_copy_owned_paths, ActivateOptions, LinksToBe};
use crate::alignment::{Accounting, Aligned, Aligner, Applied, Found, Member, Pin, Target};
use crate::manifest::{
    LockFile, Manifest, ProjectName, RepoEntry, RepoKey, RepoPath, Role, WorkweaveConfig,
    WorkweaveName,
};
use crate::member_branch::{Creation, EntryStep};
use crate::member_files::InOneLook;
use crate::owned_state::Generation;
use crate::path_spelling::{native_relative, resolve, shell_word, CanonicalPath};
use crate::placement::PlacementOutput;
use crate::plan::linked::{NewCheckout, On};
use crate::plan::snapshot::Snapshot;
use crate::plan::{Bytes, Commit, Content, Draft, FileAt};
use crate::records::planned::RecordsAt;
use crate::records::{BranchName, Record, RecordsTo, Store, Unchanged, Write};
use crate::refusal::RefusalKind;
use crate::setter::authored::Authored;
use crate::setter::checkout::{unread, ProjectAt};
use crate::setter::ledger::LedgerHeld;
use crate::setter::tools::{Ran, ToRun, Tools};
use crate::setter::Written;
use crate::share::FilePlacement;
use crate::skipped::{SkipReason, SkippedEffect};
use crate::state_file::StatePath;
use crate::switch::{Opening, Spelling};
use crate::tree_path::TreePath;
use crate::vcs::{
    project_vcs, vcs_for, CommitId, EphemeralRefName, RawRefName, ResolvedRevisionId, Upstream,
    Vcs, WriteBit,
};
use crate::views::Views;
use crate::whose::change::{BranchAt, CheckoutAt, ConfigAt, LineAt, PathAt, RefAt, StoreAt, Thing};
use crate::whose::parts::ProjectFiles;
use crate::workspace::{
    project_dir, project_rel_dir, WeaveRoot, WorkspaceContext, WorkspaceSession, WorkweaveMarker,
};
use crate::workweave_index::IndexHeld;
use crate::writer::afterwards::GoesOn;
use crate::writer::effects::Unwatched;
use crate::writer::{Ended, Typed};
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
    pub(super) branch: Its<'a>,
    pub(super) steps: &'a [EntryStep],
    /// The command's arguments as a person types them.
    pub(super) args: Vec<String>,
    pub(super) activation: ActivateOptions,
}

/// What came of one that was made.
pub(super) struct Made {
    /// Why the tools could not be started, where it stands without what they make.
    pub(super) not_started: Option<anyhow::Error>,
    pub(super) placements: Vec<PlacementOutput>,
}

/// The branch that its project repo is on.
#[derive(Clone, Copy)]
pub(super) enum Its<'a> {
    None,
    New(&'a BranchName, Option<&'a Record>),
    Opened(&'a Opening),
}

impl<'a> Its<'a> {
    fn name(self) -> Option<&'a BranchName> {
        match self {
            Self::None => None,
            Self::New(name, _) => Some(name),
            Self::Opened(opening) => Some(&opening.branch),
        }
    }

    fn record(self) -> Option<&'a Record> {
        match self {
            Self::None => None,
            Self::New(_, record) => record,
            Self::Opened(opening) => opening.record.as_ref(),
        }
    }

    fn is_feature(self) -> bool {
        matches!(self.record(), Some(Record::Feature { .. }))
    }
}

/// How a checkout comes to be on its branch, or on none.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Placed {
    Detached,
    OnNew,
    OnStanding,
}

/// A checkout that comes with it.
struct Comes<'a> {
    member: Option<&'a RepoPath>,
    place: PathBuf,
    store: StoreAt,
    commit: CommitId,
    placed: Placed,
    /// What a branch of that name at a remote is to the one here.
    upstream: Option<Upstream>,
    role: Role,
    submodules: bool,
    /// Its branch stands behind its pin, or takes in from one of another name,
    /// which [`Aligner::apply`] settles or says.
    is_unaligned: bool,
}

/// What stands once all checkouts do.
struct Standing {
    store: StoreAt,
    /// Each member with its commit, where its own note of that is still to be
    /// written.
    members: Vec<(PathBuf, CommitId, Role)>,
    state: State,
}

/// How the workspace state comes to be, which says that nothing is missing.
enum State {
    /// With what its branch took in, by member.
    With(BTreeMap<String, CommitId>),
    /// After the member entries are set.
    Later,
    /// As it was kept with the project's checkout, or else anew.
    AsKept,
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

impl<'a> Making<'a> {
    pub(super) fn makes(&self, views: &Views) -> anyhow::Result<Made> {
        let vcs = project_vcs();
        let vcs = vcs.as_ref();
        let comes = self.checkouts(vcs, views)?;
        let (goes_on, placements) = self.stands(vcs, views, &comes)?;
        let members = comes.iter().filter(|it| it.member.is_some());
        let standing = Standing {
            store: store_of(&comes),
            members: members
                .map(|it| (it.place.clone(), it.commit.clone(), it.role))
                .collect(),
            state: self.state_after(self.took_in(&comes)?),
        };
        let not_started = self.settles(vcs, views, &standing, Some(goes_on))?;
        if !self.steps.is_empty() {
            self.sets_entries()?;
        } else if comes.iter().any(|it| it.is_unaligned) {
            self.aligns(&Views::new())?;
        }
        Ok(Made {
            not_started,
            placements,
        })
    }

    /// Do what an earlier run of the same line did not come to, and answer why the
    /// tools could not be started, as [`Made`] does.
    pub(super) fn finishes(&self, views: &Views) -> anyhow::Result<Option<anyhow::Error>> {
        let vcs = project_vcs();
        let vcs = vcs.as_ref();
        let mut members = Vec::new();
        for (path, entry) in self.manifest.iter_entries() {
            let checkout = self.root.join(path.as_path());
            let stands_at = views.head(vcs_for(entry.vcs_type).as_ref(), &checkout)?;
            let place = path.as_path().to_path_buf();
            members.push((place, stands_at.id().clone(), entry.role));
        }
        let took_in = match self.branch {
            Its::New(..) => self.pins(views)?,
            Its::None | Its::Opened(_) => self.took_in(&[])?,
        };
        let store = views.store_handle(vcs, &self.dir())?;
        let standing = Standing {
            store: StoreAt(store.shared_dir().to_path_buf()),
            members,
            state: self.state_after(took_in),
        };
        let not_started = self.settles(vcs, views, &standing, None)?;
        if !self.steps.is_empty() {
            self.sets_entries()?;
        }
        Ok(not_started)
    }

    /// Bring back one whose folder is gone, on what its clones have recorded of it.
    pub(super) fn comes_back(&self, views: &Views, parent: &Path) -> anyhow::Result<Made> {
        let vcs = project_vcs();
        let vcs = vcs.as_ref();
        self.makes_folder()?;
        self.marker(parent).write(&self.root)?;
        let (primary, project, name) = (self.primary_root, self.project, self.name);
        let dir = self.dir();
        if let Some(above) = dir.parent() {
            std::fs::create_dir_all(above)?;
        }
        let made = remake_checkout_of_project(views, primary, project, name, &dir);
        let made = made.and_then(|made| {
            made.then_some(())
                .context("its record and its branch are gone")
        });
        made.with_context(|| {
            format!("could not bring back the project's checkout projects/{project}")
        })
        .inspect_err(|_| {
            let _ = WorkweaveMarker::path_in(&self.root).remove();
            let _ = std::fs::remove_dir(dir.parent().unwrap_or(&dir));
            let _ = std::fs::remove_dir(&self.root);
        })?;
        let (mut failed, mut placements) = (Vec::new(), Vec::new());
        for (path, entry) in self.manifest.iter_entries() {
            match self.member_comes_back(views, path, entry) {
                Ok(files) => {
                    let at = self.root.join(path.as_path());
                    let placed = files.map(|files| PlacementOutput::new(path, &at, files));
                    placements.extend(placed);
                }
                Err(why) => failed.push(format!("{path}: {why:#}")),
            }
        }
        if !failed.is_empty() {
            return Err(crate::untokened!(
                Tally,
                "{name} is back at {} but for {} of its {} member(s):\n  {}\nwhat came stays; \
                 once this is out of the way, this brings the rest:\n  {}",
                self.root.display(),
                failed.len(),
                self.manifest.len(),
                failed.join("\n  "),
                crate::workspace::rwv_line(&self.root, "update")
            ));
        }
        tells_placed(&placements);
        if Views::new().at_rest(vcs, &dir)?.is_none() {
            eprintln!(
                "rwv {CREATE}: an operation is stopped in {}; once it is over, this brings what \
                 belongs in the checkouts and no commit has:\n  {}",
                dir.display(),
                crate::workspace::rwv_line(&self.root, "materialize")
            );
            return Ok(Made {
                not_started: None,
                placements,
            });
        }
        let store = views.store_handle(vcs, &dir)?;
        let standing = Standing {
            store: StoreAt(store.shared_dir().to_path_buf()),
            members: Vec::new(),
            state: State::AsKept,
        };
        Ok(Made {
            not_started: self.settles(vcs, &Views::new(), &standing, None)?,
            placements,
        })
    }

    fn member_comes_back(
        &self,
        views: &Views,
        path: &RepoPath,
        entry: &RepoEntry,
    ) -> anyhow::Result<Option<FilePlacement>> {
        let vcs = vcs_for(entry.vcs_type);
        let vcs = vcs.as_ref();
        let clone = self.source_root.join(path.as_path());
        let start = pinned_start(self.lock, vcs, views, &clone, path)?;
        let made = materialize_member(
            vcs,
            views,
            self.primary_root,
            &self.root,
            self.project,
            self.name,
            path,
            entry.role,
            entry.recurse_submodules,
            start.id().as_str(),
            None,
        )?;
        eprintln!("rwv {CREATE}: {path}: {}", made.summary());
        let checkout = self.root.join(path.as_path());
        crate::settle::settle(vcs, &checkout, entry.role)?;
        populate_member_submodules(
            vcs,
            views,
            &checkout,
            path,
            entry.role,
            entry.recurse_submodules,
            &format!("rwv {CREATE}: "),
        );
        Ok(made.files)
    }

    fn makes_folder(&self) -> anyhow::Result<()> {
        let occupied = crate::workspace::create_identity_dir(&self.root)?;
        if let crate::workspace::MintedDir::Occupied(occupant) = occupied {
            crate::refuse!(
                RefusalKind::TargetDirOccupied,
                "cannot create workweave `{}` for project `{}`: {}.",
                self.name,
                self.project,
                occupant.describe()
            );
        }
        Ok(())
    }

    fn dir(&self) -> PathBuf {
        project_dir(&self.root, self.project)
    }

    fn marker(&self, parent: &Path) -> WorkweaveMarker {
        let (project, name) = (self.project.clone(), self.name.clone());
        WorkweaveMarker::new(self.primary_root, project, name, parent)
    }

    fn typed(&self, kept_in: &StoreAt, goes_on_from: Option<&GoesOn>) -> Typed {
        Typed {
            verb: CREATE.to_owned(),
            args: self.args.clone(),
            workspace: self.source_root.to_path_buf(),
            kept_in: kept_in.clone(),
            takes_back: None,
            goes_on_from: goes_on_from.map(|it| it.id().to_owned()),
        }
    }

    fn again(&self) -> String {
        let words = self.args.iter().map(|arg| shell_word(arg));
        let line = words.fold(format!("rwv {CREATE}"), |line, word| line + " " + &word);
        crate::workspace::spelled_here(line)
    }

    fn state_after(&self, took_in: BTreeMap<String, CommitId>) -> State {
        match self.steps.is_empty() {
            true => State::With(took_in),
            false => State::Later,
        }
    }

    /// The commit of each repo that a new branch begins after, or what the primary
    /// notes that the one opened took in.
    fn took_in(&self, comes: &[Comes<'_>]) -> anyhow::Result<BTreeMap<String, CommitId>> {
        match self.branch {
            Its::None => Ok(BTreeMap::new()),
            Its::New(..) => {
                let tips = comes.iter().map(|it| {
                    let key = it
                        .member
                        .map_or_else(|| self.own_key(), RepoPath::to_string);
                    (key, it.commit.clone())
                });
                Ok(tips.collect())
            }
            Its::Opened(opening) => {
                let home = project_dir(self.primary_root, self.project);
                let (vcs, branch) = (project_vcs(), opening.branch.to_string());
                crate::alignment::took_in(vcs.as_ref(), &Views::new(), &home, &branch)
            }
        }
    }

    fn own_key(&self) -> String {
        crate::alignment::took_in_key(&RepoKey::Project, self.project)
    }

    /// [`took_in`](Self::took_in) of a new branch, by what it began at.
    fn pins(&self, views: &Views) -> anyhow::Result<BTreeMap<String, CommitId>> {
        let mut pins = BTreeMap::from([(self.own_key(), self.start.id().clone())]);
        for (path, entry) in self.manifest.iter_entries() {
            let vcs = vcs_for(entry.vcs_type);
            let clone = self.source_root.join(path.as_path());
            let start = pinned_start(self.lock, vcs.as_ref(), views, &clone, path)?;
            pins.insert(path.to_string(), start.id().clone());
        }
        Ok(pins)
    }

    fn checkouts(&self, vcs: &dyn Vcs, views: &Views) -> anyhow::Result<Vec<Comes<'a>>> {
        let store_of = |vcs: &dyn Vcs, clone: &Path| -> anyhow::Result<StoreAt> {
            let store = views.store_handle(vcs, clone)?;
            Ok(StoreAt(store.shared_dir().to_path_buf()))
        };
        let mut comes = Vec::new();
        for (path, entry) in self.manifest.iter_entries() {
            let vcs = vcs_for(entry.vcs_type);
            let vcs = vcs.as_ref();
            let clone = self.source_root.join(path.as_path());
            let start = pinned_start(self.lock, vcs, views, &clone, path)?;
            let it = Comes {
                member: Some(path),
                place: path.as_path().to_path_buf(),
                store: store_of(vcs, &clone)?,
                commit: start.id().clone(),
                placed: Placed::Detached,
                upstream: None,
                role: entry.role,
                submodules: entry.recurse_submodules.into(),
                is_unaligned: false,
            };
            comes.push(match has_the_branch(self.branch, entry.role) {
                true => self.on_the_branch(vcs, views, it, entry, &clone)?,
                false => it,
            });
        }
        let (placed, upstream) = match self.branch {
            Its::None => (Placed::Detached, None),
            Its::New(..) => (Placed::OnNew, None),
            Its::Opened(opening) if opening.local.is_some() => (Placed::OnStanding, None),
            Its::Opened(opening) => {
                let upstream = opening.copy.as_ref().map(|copy| Upstream {
                    remote: copy.remote.clone(),
                    branch: opening.raw.clone(),
                });
                (Placed::OnNew, upstream)
            }
        };
        comes.push(Comes {
            member: None,
            place: project_rel_dir(self.project),
            store: store_of(vcs, &project_dir(self.source_root, self.project))?,
            commit: self.start.id().clone(),
            placed,
            upstream,
            role: Role::Owned,
            submodules: false,
            is_unaligned: false,
        });
        if let Some(branch) = self.branch.name() {
            let branch = EphemeralRefName::chosen(branch.as_str());
            for it in comes.iter().filter(|it| it.placed == Placed::OnNew) {
                let store = store_behind(vcs, views, &self.source_root.join(&it.place));
                refuse_names_below(vcs, views, &store, &branch)?;
            }
        }
        Ok(comes)
    }

    /// `it` on the feature's branch: a new one begins at the pin, and one that is
    /// opened stands wherever it does.
    fn on_the_branch<'m>(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
        it: Comes<'m>,
        entry: &RepoEntry,
        clone: &Path,
    ) -> anyhow::Result<Comes<'m>> {
        let (Some(name), Some(record), Some(path)) =
            (self.branch.name(), self.branch.record(), it.member)
        else {
            return Ok(it);
        };
        let upstream_of = |found: Found| match found {
            Found::OnRemote { upstream, .. } | Found::LocalGivenUpstream { upstream, .. } => {
                Some(upstream)
            }
            Found::Local { .. } | Found::Foreign { .. } | Found::Nowhere => None,
        };
        if let Its::New(..) = self.branch {
            let found = crate::alignment::find_e(vcs, views, clone, entry, &raw_of(name))?;
            return Ok(Comes {
                placed: Placed::OnNew,
                upstream: upstream_of(found),
                ..it
            });
        }
        let branch = Some((name, record));
        let accounting = Accounting::default();
        let aligner =
            Aligner::prospective(views, self.source_root, self.project, accounting, branch)?;
        let member = Member {
            path,
            entry,
            dir: clone,
            vcs,
        };
        let planned = aligner.plan(views, &member, self.lock.as_ref())?;
        let (found, is_behind) = match planned.target {
            Target::Branch {
                found,
                fast_forward_to,
                ..
            } => (found, fast_forward_to.is_some()),
            Target::Detached { .. } | Target::AsFound => return Ok(it),
        };
        let (placed, commit) = match (&found, &planned.pin) {
            (Found::Foreign { .. }, _) => {
                return Ok(Comes {
                    is_unaligned: true,
                    ..it
                })
            }
            (Found::Local { tip } | Found::LocalGivenUpstream { tip, .. }, _) => {
                (Placed::OnStanding, tip.id().clone())
            }
            (Found::OnRemote { tip, .. }, Pin::At(pin))
                if crate::alignment::reaches(vcs, views, clone, pin, tip)? =>
            {
                (Placed::OnNew, pin.id().clone())
            }
            (Found::OnRemote { tip, .. }, _) => (Placed::OnNew, tip.id().clone()),
            (Found::Nowhere, Pin::At(pin)) => (Placed::OnNew, pin.id().clone()),
            (Found::Nowhere, _) => return Ok(it),
        };
        Ok(Comes {
            placed,
            commit,
            upstream: upstream_of(found),
            is_unaligned: is_behind,
            ..it
        })
    }

    /// What `comes` is on. A branch that is left over from an earlier run and has
    /// nothing of its own is taken as it stands.
    fn on(&self, vcs: &dyn Vcs, asking: &Snapshot<'_>, comes: &Comes<'_>) -> anyhow::Result<On> {
        let (store, commit) = (comes.store.clone(), comes.commit.clone());
        let is_on_one = comes.placed != Placed::Detached;
        let Some(branch) = self.branch.name().filter(|_| is_on_one) else {
            return Ok(On::None(store, commit));
        };
        let at = BranchAt {
            store,
            branch: raw_of(branch),
        };
        if comes.placed == Placed::OnStanding {
            return Ok(On::Standing(at));
        }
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
    fn stands(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
        comes: &[Comes<'_>],
    ) -> anyhow::Result<(GoesOn, Vec<PlacementOutput>)> {
        let (store, project) = (store_of(comes), project_dir(self.source_root, self.project));
        let marker = self.marker(self.source_root);
        let parent = marker.parent().clone();
        let marker = (WorkweaveMarker::path_in(&self.root), marker.text()?);
        let look = |claim: &IndexHeld, asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
            for it in comes {
                draft.makes_checkout(NewCheckout {
                    at: CheckoutAt(self.root.join(&it.place)),
                    on: self.on(vcs, asking, it)?,
                    bit: bit_of(it.role),
                    submodules: it.submodules,
                });
                if let Some((branch, upstream)) = self.branch.name().zip(it.upstream.as_ref()) {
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
            self.links(draft, false);
            writes_own(draft, &marker);
            claim.leads(asking, draft, &|index| {
                index.records(self.name, CanonicalPath::of(&self.root), parent.clone());
            })?;
            let recorded = self.records(vcs, views, asking, draft, (&project, &store))?;
            draft.goes_on(&self.again());
            Ok(recorded)
        };
        let typed = self.typed(&store, None);
        let Written {
            came: recorded,
            ended,
            goes_on,
        } = in_the_index(self.primary_root, self.project, &typed, &look)?;
        // The texts of commits that were read are forgotten with the last handle.
        let _its_texts = views.store_handle(vcs, &project)?;
        views.may_have_moved(&project);
        let placements = ended.as_ref().map(|ended| self.placed(comes, ended));
        let placements = placements.unwrap_or_default();
        tells_placed(&placements);
        recorded.iter().for_each(|line| eprintln!("{line}"));
        if let Its::New(branch, Some(Record::Feature { target, as_mode })) = self.branch {
            let lines = crate::branch::target_recorded_lines(
                vcs, views, &project, branch, target, *as_mode,
            )?;
            for line in lines {
                eprintln!("rwv {CREATE}: {line}");
            }
        }
        if let Some(ended) = &ended {
            self.tells_left(comes, ended);
        }
        let goes_on = goes_on.with_context(|| {
            format!(
                "the workweave stands at {}, and what belongs in its checkouts is missing; this \
                 brings it:\n  {}",
                self.root.display(),
                self.again()
            )
        })?;
        Ok((goes_on, placements))
    }

    /// How the files of each member came. The submodules in it aren't counted.
    fn placed(&self, comes: &[Comes<'_>], ended: &Ended) -> Vec<PlacementOutput> {
        let placed = comes.iter().filter_map(|it| {
            let at = CheckoutAt(self.root.join(&it.place));
            let files = ended.placed.get(&at)?;
            Some(PlacementOutput::new(it.member?, &at.0, *files))
        });
        placed.collect()
    }

    fn tells_left(&self, comes: &[Comes<'_>], ended: &Ended) {
        let mut lack = BTreeSet::new();
        for left in &ended.left {
            eprintln!("rwv {CREATE}: {left}");
            let Thing::Path(at) = &left.thing else {
                continue;
            };
            if at.as_told().join(crate::git::GIT_DIR_ENTRY_NAME).exists() {
                continue;
            }
            let its = |it: &&Comes<'_>| self.root.join(&it.place) == at.checkout.0;
            lack.extend(comes.iter().find(its).and_then(|it| it.member));
        }
        if lack.is_empty() {
            return;
        }
        let members: Vec<&str> = lack.iter().map(|member| member.as_str()).collect();
        let advised = members.iter().map(|it| format!("`rwv update --repo {it}`"));
        eprintln!(
            "rwv {CREATE}: warning: submodules not initialized in {} repo(s): {}; run {} in {} \
             to fetch what they record and check them out",
            members.len(),
            members.join(", "),
            advised.collect::<Vec<_>>().join(" and "),
            self.root.display(),
        );
    }

    /// The links that `rwv.toml` names, those below a checkout or the others.
    fn links(&self, draft: &mut Draft<Commit>, below: bool) {
        let members = self.manifest.iter_repo_paths();
        let members = members.map(|path| path.as_path().to_path_buf());
        let places: Vec<PathBuf> = members.chain([project_rel_dir(self.project)]).collect();
        for entry in self.config().map_or(&[][..], |config| &config.link) {
            let source = self.source_root.join(entry);
            if !source.exists() {
                continue;
            }
            let source = resolve(&source).unwrap_or(source);
            let at = places.iter().find_map(|place| {
                let path = native_relative(entry);
                let path = path.strip_prefix(place).ok()?.to_path_buf();
                let path = crate::path_spelling::weave_relative(&path);
                let checkout = CheckoutAt(self.root.join(place));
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

    /// Have `draft` record its branch, as the target's mode stands then, and answer
    /// what there is to say of that once it is written.
    fn records(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
        asking: &Snapshot<'_>,
        draft: &mut Draft<Commit>,
        (project, store): (&Path, &StoreAt),
    ) -> anyhow::Result<Vec<String>> {
        let Its::New(branch, Some(record)) = self.branch else {
            return Ok(Vec::new());
        };
        let refused = |why| match Store::open(vcs, views, project) {
            Ok(of) => {
                crate::branch::write_refusal(vcs, views, &of, self.project, project, branch, why)
            }
            Err(unread) => anyhow::Error::new(unread),
        };
        let records = RecordsAt::asked(asking, vcs, views, project, store)?;
        let record =
            crate::switch::as_it_stands(records.view(), branch, record).map_err(refused)?;
        let had = records.view().entry(branch);
        let write = Write {
            branch: branch.clone(),
            record,
        };
        let to = RecordsTo {
            writes: vec![write],
            drops: Vec::new(),
            unchanged: Unchanged::Commit,
        };
        let written = records.leads(draft, &to).map_err(refused)?;
        let began = written.began.map(|began| began.to_string());
        let replaced = had.map(|had| crate::switch::replaced_line(branch, &had));
        let replaced = replaced.map(|line| format!("rwv {CREATE}: {line}"));
        Ok(began.into_iter().chain(replaced).collect())
    }

    /// Copy what `rwv.toml` names, and answer the digest of each. It stays out of
    /// every plan: a plan's texts are kept in a store.
    fn copies(&self, views: &Views, is_fresh: bool) -> anyhow::Result<BTreeMap<String, String>> {
        let members = self.manifest.iter_entries().map(|(path, entry)| {
            let checkout = self.root.join(path.as_path());
            (checkout, vcs_for(entry.vcs_type))
        });
        let own = (self.dir(), project_vcs());
        if let Some(link) = crate::vcs::link_on_the_way(&self.root) {
            return Err(std::io::Error::other(crate::vcs::a_link_stands(&link)))
                .with_context(|| format!("cannot write in {}", self.root.display()));
        }
        let tracked = TrackedHere::of(views, members.chain([own]).collect());
        let mut copied = BTreeMap::new();
        for entry in self.config().map_or(&[][..], |config| &config.copy) {
            let (source, to) = (self.source_root.join(entry), self.root.join(entry));
            if !source.exists() {
                continue;
            }
            let is_whole = copy_over(&self.root, entry, &source, &to, &tracked, is_fresh)?;
            let is_copied = is_whole && to.symlink_metadata().is_ok();
            if is_copied && crate::workspace::link_below(&self.root, &to).is_none() {
                copied.insert(entry.clone(), digest_of_copy(&to)?.0);
            }
        }
        Ok(copied)
    }

    fn sources(&self, vcs: &dyn Vcs, views: &Views, is_fresh: bool) -> anyhow::Result<FromSource> {
        let dir = project_dir(self.source_root, self.project);
        let mut names = own_copy_owned_paths(self.source_root, self.project, self.manifest);
        let mut made = BTreeMap::new();
        if self.starts_at_head {
            for (name, entry) in crate::owned_state::generated_in(&dir)? {
                let is_noted_anew = true;
                let carried = Generation {
                    entry,
                    is_noted_anew,
                };
                made.insert(name.clone(), carried);
                names.insert(name);
            }
        }
        let tracked = views.tracked(vcs, &self.dir())?;
        let texts = names.into_iter().filter_map(|name| {
            let file = dir.join(native_relative(&name));
            let is_file = match made.contains_key(&name) {
                true => file.is_file(),
                false => file.symlink_metadata().is_ok_and(|meta| meta.is_file()),
            };
            let is_carried = is_file && !tracked.holds(&name);
            Some((name, std::fs::read(file).ok().filter(|_| is_carried)?))
        });
        let texts: BTreeMap<_, _> = texts.collect();
        made.retain(|name, _| {
            let [here, there] = [&self.dir(), &dir].map(|dir| dir.join(native_relative(name)));
            texts.contains_key(name) || (tracked.holds(name) && is_same_text(&here, &there))
        });
        Ok(FromSource {
            texts,
            made,
            copies: self.copies(views, is_fresh)?,
        })
    }

    /// The state it begins with, `None` where it has one or is given it later.
    fn state(&self, vcs: &dyn Vcs, views: &Views, how: &State) -> anyhow::Result<Option<Own>> {
        let took_in = match how {
            State::With(took_in) => took_in.clone(),
            State::Later => return Ok(None),
            State::AsKept if crate::alignment::has_state(vcs, views, &self.dir())? => {
                return Ok(None)
            }
            State::AsKept => BTreeMap::new(),
        };
        let accounting = Accounting::default();
        let aligner = Aligner::open(views, &self.root, self.project, accounting)?;
        let mut state = aligner.next_state(self.manifest);
        if let (Some(branch), false) = (self.branch.name(), took_in.is_empty()) {
            state.took_in.insert(branch.to_string(), took_in);
        }
        if state.aligned.is_none() {
            state.aligned = Some(Aligned::Detached);
        }
        crate::alignment::state_to_be(vcs, views, &self.dir(), &state)
    }

    /// The second plan, and what comes of the tools: all that has its place in the
    /// checkouts. The plan that makes them can't write in them.
    fn settles(
        &self,
        vcs: &dyn Vcs,
        views: &Views,
        standing: &Standing,
        goes_on: Option<GoesOn>,
    ) -> anyhow::Result<Option<anyhow::Error>> {
        let dir = self.dir();
        let source = self.sources(vcs, views, goes_on.is_some())?;
        let mut own: Vec<Own> = Vec::from_iter(self.state(vcs, views, &standing.state)?);
        for (place, commit, role) in &standing.members {
            let checkout = self.root.join(place);
            let private = crate::git::git_dir_link(&checkout)
                .with_context(|| format!("{} is no checkout", checkout.display()))?;
            own.push(crate::settle::as_settled(private.git_dir(), commit, *role));
        }
        let (at, store) = (CheckoutAt(dir), &standing.store);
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
            let members = &InOneLook::new(asking);
            let files =
                ProjectFiles::new(vcs, &session, self.project, self.manifest, self.manifest)
                    .reading(members);
            let mut authored = self.brings(asking, &at, draft, &files, &source)?;
            self.links(draft, true);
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
        let typed = self.typed(store, goes_on.as_ref());
        let (settled, ended) = self.written(vcs, &typed, &second)?;
        if let Some(goes_on) = goes_on {
            let root = WeaveRoot::of(self.primary_root);
            let writer = crate::open_entries::writer(root, vcs, &Unwatched);
            // Where its file can't go, the next command names it once more.
            let _ = writer.through(goes_on);
        }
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

    /// Set the member entries in the first commit of its branch, and note then what
    /// it began with.
    fn sets_entries(&self) -> anyhow::Result<()> {
        let views = &Views::new();
        let seat = WorkspaceContext::resolve_for_project(&self.root, self.project)?;
        crate::member_branch::apply_entries(views, &seat, CREATE, self.steps, self.activation)
            .with_context(|| {
                format!(
                    "the workweave stands at {}, without the member entries that were asked for; \
                     once this is out of the way, this sets them:\n  {}",
                    self.root.display(),
                    self.again()
                )
            })?;
        self.aligns(views)?;
        let Some(branch) = self.branch.name() else {
            return Ok(());
        };
        let (vcs, dir) = (project_vcs(), self.dir());
        let mut tips = BTreeMap::new();
        let head = views.head(vcs.as_ref(), &dir)?;
        tips.insert(self.own_key(), head.id().clone());
        let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
        for (path, entry) in manifest.iter_entries() {
            let member = self.root.join(path.as_path());
            if let Ok(head) = views.head(vcs_for(entry.vcs_type).as_ref(), &member) {
                tips.insert(path.to_string(), head.id().clone());
            }
        }
        let branch = branch.to_string();
        crate::alignment::record_took_in(vcs.as_ref(), views, &dir, &branch, &tips)
    }

    /// Put the members that belong on the feature's branch where `rwv update` would,
    /// and note the workspace as aligned.
    fn aligns(&self, views: &Views) -> anyhow::Result<()> {
        let (root, project, dir) = (self.root.as_path(), self.project, self.dir());
        let manifest = Manifest::from_path(&dir.join(Manifest::FILE_NAME))?;
        let lock = LockFile::from_state(&LockFile::path_in(&dir)).ok();
        let accounting = Accounting::scan_sharing(views, self.primary_root, root, project)?;
        let aligner = Aligner::open(views, root, project, accounting)?;
        let on_it = manifest.iter_entries();
        for (path, entry) in on_it.filter(|(_, entry)| has_the_branch(self.branch, entry.role)) {
            let (dir, vcs) = (root.join(path.as_path()), vcs_for(entry.vcs_type));
            let member = Member {
                path,
                entry,
                dir: &dir,
                vcs: vcs.as_ref(),
            };
            let plan = aligner.plan(views, &member, lock.as_ref())?;
            if let Applied::Left { judged } = aligner.apply(views, &member, &plan, path)? {
                let mut report = crate::diagnosis::Report::default();
                judged.into_iter().for_each(|line| report.add(line));
                eprint!("{}", report.render(CREATE));
            }
        }
        crate::alignment::record(views, root, project).map(|_| ())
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
            let members = &InOneLook::new(asking);
            let files =
                ProjectFiles::new(vcs, &session, self.project, self.manifest, self.manifest)
                    .reading(members);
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
    ) -> anyhow::Result<(T, Option<Ended>)> {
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
        asking: &Snapshot<'_>,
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
        let (mut own, mut committed) = (BTreeMap::new(), Vec::new());
        for path in &per_weave {
            let (store, line) = (at.store.clone(), format!("/{path}"));
            draft.excludes(LineAt { store, line }, true);
            let recorded = at.vcs.untouched().recorded(&at.at, path, Some(&at.tip))?;
            match recorded.committed.is_some() {
                true => committed.push(path.as_str()),
                false => {
                    let text = texts.remove(path).flatten();
                    if text.is_some() || !self.activation.no_materialize {
                        own.insert(path.clone(), text);
                    }
                }
            }
        }
        if !committed.is_empty() {
            let words = committed.iter().map(|path| shell_word(path));
            authored.told.push(format!(
                "core: {} is committed, though each weave makes its own; it stays so here: \
                 `git rm --cached {}` in {} takes it out",
                committed.join(", "),
                words.collect::<Vec<_>>().join(" "),
                crate::workspace::project_rel_path(self.project)
            ));
        }
        if !own.is_empty() {
            texts.extend(files.written_into(&own)?);
        }
        for (path, text) in texts {
            let Some(text) = text else { continue };
            let at_path = at.file_at(&path);
            if asking.content_of(&at_path).map_err(unread)?.is_some() {
                authored.made.remove(&path);
                continue;
            }
            let content = Content::Text(Bytes(text.clone()));
            draft.writes(at_path, Some(content));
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

/// The arguments of the command that asks for `request`.
pub(super) fn typed_args(request: &CreateWorkweave<'_>) -> Vec<String> {
    let mut args = vec![request.name.to_string()];
    let mut says = |flag: &str, value: Option<String>| {
        args.push(flag.to_owned());
        args.extend(value);
    };
    match &request.branch {
        BranchChoice::Minted => {}
        BranchChoice::New(branch) => says("--new-branch", Some(branch.clone())),
        BranchChoice::Open(branch) => says("--branch", Some(branch.clone())),
        BranchChoice::Detach(rev) => says("--detach", Some(rev.clone())),
    }
    match &request.spelling {
        None => {}
        Some(Spelling::Target(target)) => says("--target", Some(target.clone())),
        Some(Spelling::Declared) => says("--declared", None),
    }
    for entry in &request.entries {
        let flag = match entry.creation {
            Creation::Existing => "--set-branch",
            Creation::New => "--set-new-branch",
        };
        says(flag, Some(format!("{}={}", entry.member, entry.branch)));
        if let Some(rev) = &entry.rev {
            says("--pin", Some(format!("{}={rev}", entry.member)));
        }
    }
    if let Some(at) = &request.at {
        says("--at", Some(at.clone()));
    }
    match request.placement {
        Placement::DefaultBasedir => {}
        Placement::Basedir(dir) => says("--basedir", Some(dir.display().to_string())),
        Placement::Dir(dir) => says("--dir", Some(dir.display().to_string())),
    }
    if request.activation.no_materialize {
        says("--no-materialize", None);
    }
    args
}

/// Whether a workweave can come to `dir`: nothing is there, or an empty folder.
/// What a run that was cut short has aside there is no person's.
pub(super) fn is_free(dir: &Path) -> bool {
    match dir.symlink_metadata() {
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        Ok(meta) if !meta.is_dir() => false,
        Ok(_) => std::fs::read_dir(dir).is_ok_and(|entries| {
            let mut entries = entries.map(|entry| entry.map(|entry| entry.path()));
            entries.all(|at| at.is_ok_and(|at| crate::writer::is_aside(&at)))
        }),
    }
}

/// Give the workweave that stands whole at `root` its `marker` and its entry in the
/// index, for the command with `args`.
pub(super) fn takes_up(
    primary_root: &Path,
    source_root: &Path,
    root: &Path,
    marker: &WorkweaveMarker,
    args: Vec<String>,
) -> anyhow::Result<()> {
    let (vcs, project) = (project_vcs(), marker.project());
    let home = project_dir(primary_root, project);
    let kept_in = crate::whose::removal::store_at(vcs.as_ref(), &home)?;
    let typed = Typed {
        verb: CREATE.to_owned(),
        args,
        workspace: source_root.to_path_buf(),
        kept_in: kept_in.with_context(|| format!("{} is no clone", home.display()))?,
        takes_back: None,
        goes_on_from: None,
    };
    let own = (WorkweaveMarker::path_in(root), marker.text()?);
    let look = |claim: &IndexHeld, asking: &Snapshot<'_>, draft: &mut Draft<Commit>| {
        writes_own(draft, &own);
        claim.leads(asking, draft, &|index| {
            let parent = marker.parent().clone();
            index.records(marker.name(), CanonicalPath::of(root), parent);
        })
    };
    in_the_index(primary_root, project, &typed, &look).map(|_| ())
}

type InTheIndex<'l, T> =
    dyn Fn(&IndexHeld, &Snapshot<'_>, &mut Draft<Commit>) -> anyhow::Result<T> + 'l;

/// Write what `look` plans, the index among it. This is the one place that claims
/// the index.
fn in_the_index<T>(
    primary_root: &Path,
    project: &ProjectName,
    typed: &Typed,
    look: &InTheIndex<'_, T>,
) -> anyhow::Result<Written<T>> {
    let (vcs, root) = (project_vcs(), WeaveRoot::of(primary_root));
    let held = IndexHeld::from_now(primary_root, project)?;
    let writer = crate::open_entries::writer(root, vcs.as_ref(), &held);
    crate::setter::written(&writer, typed, &|asking, draft| look(&held, asking, draft))
}

/// One line for all members, or none where nobody could say how their files came.
fn tells_placed(members: &[PlacementOutput]) {
    if members.is_empty() {
        return;
    }
    let mut total = FilePlacement::default();
    for PlacementOutput { files, .. } in members {
        total.reflinked += files.reflinked;
        total.hardlinked += files.hardlinked;
        total.written += files.written;
    }
    eprintln!(
        "rwv {CREATE}: files of {} member(s): {total}",
        members.len()
    );
}

fn store_of(comes: &[Comes<'_>]) -> StoreAt {
    let project = comes.last().expect("the project comes with it");
    project.store.clone()
}

/// Whether a member of `role` is on `branch` and not on none.
fn has_the_branch(branch: Its<'_>, role: Role) -> bool {
    branch.is_feature() && matches!(role, Role::Owned | Role::Fork)
}

/// What the checkouts just made in a new workweave track, each read once. That
/// is as the commit has it, whatever the workspace the workweave is made from
/// holds.
struct TrackedHere<'a> {
    views: &'a Views,
    checkouts: Vec<(PathBuf, Box<dyn Vcs>)>,
    read: std::cell::RefCell<BTreeMap<PathBuf, Option<crate::views::Tracked>>>,
}

impl<'a> TrackedHere<'a> {
    fn of(views: &'a Views, checkouts: Vec<(PathBuf, Box<dyn Vcs>)>) -> Self {
        Self {
            views,
            checkouts,
            read: Default::default(),
        }
    }

    /// Whether the checkout that `file` is in tracks it, or doesn't say.
    fn holds(&self, file: &Path) -> bool {
        let mut inside = self.checkouts.iter().filter_map(|(checkout, vcs)| {
            let path = file.strip_prefix(checkout).ok()?;
            Some((checkout, vcs, crate::path_spelling::weave_relative(path)))
        });
        inside.any(|(checkout, vcs, path)| {
            let mut read = self.read.borrow_mut();
            let read = read.entry(checkout.clone());
            let read = read.or_insert_with(|| self.views.tracked(vcs.as_ref(), checkout).ok());
            read.as_ref().is_none_or(|tracked| tracked.holds(&path))
        })
    }
}

/// Copy `src` to `dst`, a file or a directory, below `root`, and answer whether all
/// of it is there then but for what a checkout tracks, which stays as its commit has
/// it. Unless the workweave `is_fresh`, what stands there stays too. Nothing is written at a link or through one: one
/// line names it. A link the source holds too, leading to the same words, is what a
/// copy would make.
fn copy_over(
    root: &Path,
    entry: &str,
    src: &Path,
    dst: &Path,
    tracked: &TrackedHere,
    is_fresh: bool,
) -> anyhow::Result<bool> {
    if let Some(link) = crate::workspace::link_below(root, dst) {
        let same = link == dst && std::fs::read_link(src).ok() == std::fs::read_link(dst).ok();
        if !same {
            eprintln!(
                "rwv {CREATE}: {entry}: {}; the primary's was not copied",
                crate::vcs::a_link_stands(&link)
            );
        }
        return Ok(same);
    }
    let standing = std::fs::metadata(src);
    if standing.is_ok_and(|standing| !standing.is_dir() && !standing.is_file()) {
        eprintln!(
            "rwv {CREATE}: {entry}: {} is no file, folder or link, and was not copied",
            src.display()
        );
        return Ok(true);
    }
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        let mut is_whole = true;
        for child in std::fs::read_dir(src)?.flatten() {
            let to = dst.join(child.file_name());
            is_whole &= copy_over(root, entry, &child.path(), &to, tracked, is_fresh)?;
        }
        return Ok(is_whole);
    }
    if tracked.holds(dst) {
        return Ok(true);
    }
    if !is_fresh && dst.symlink_metadata().is_ok() {
        let is_same = std::fs::read(src)? == std::fs::read(dst)?;
        if !is_same {
            eprintln!(
                "rwv {CREATE}: {entry}: {} stands there and differs; the primary's was not copied",
                dst.display()
            );
        }
        return Ok(is_same);
    }
    let name = dst.file_name().context("a file has a name")?;
    let mut beside = std::ffi::OsString::from(".rwv-copy-");
    beside.push(name);
    let beside = dst.with_file_name(beside);
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(src, &beside)?;
    std::fs::rename(&beside, dst)?;
    Ok(true)
}

/// Whether both hold one text, however each checkout ends its lines.
fn is_same_text(here: &Path, there: &Path) -> bool {
    let read = |at: &Path| std::fs::read(at).ok();
    read(here).zip(read(there)).is_some_and(|(here, there)| {
        here == there
            || String::from_utf8(there).is_ok_and(|there| {
                crate::integrations::merge::holds_text(&here, &there.replace("\r\n", "\n"))
            })
    })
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
