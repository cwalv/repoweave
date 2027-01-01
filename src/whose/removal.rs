//! What goes when a workweave does, or when the branch of a landed feature
//! goes alone: what the verb plans, that as a list of changes, and the facts
//! the list is judged by.

use super::change::{
    BranchAt, Change, CheckoutAt, CheckoutDeed, EntryAt, EntryDeed, Leaving, PathAt, RecordAt,
    RecordDeed, RecordText, RefAt, RefDeed, Region, RegionAt, RemoteBranchAt, RemoteDeed,
    RemoteTipAt, RootAt, StoreAt, StoreDeed, Thing, Words,
};
use super::facts::{
    AtRemote, BranchMoved, CommitAt, Facts, Folder, Landed, LastWrote, OnlyHere, Parts, PathTexts,
    RootEntry, Stands, Texts, WorkInside, WouldWrite, Written,
};
use super::parts::ProjectFiles;
use super::readers::{checkout_state, texts, Belongs, Holders};
use super::stores::{OfAStore, RemotesTell};
use super::weave::{self, LiveLock};
use super::{judge, Hold, Verdict};
use crate::declarations::LiveDeclarations;
use crate::deletion::{branch_tip, manifest_at, weave_manifest, LandsInto, RemoteDeletes};
use crate::integration::{Integration, IntegrationContextBase};
use crate::integration_runner::{enabled_integrations, per_weave_files};
use crate::manifest::{IntegrationConfig, Manifest, ProjectName, RepoOperand, RepoPath};
use crate::records::{self, BranchName, Lookup, Mode, View};
use crate::state_file::{StateFile, StatePath};
use crate::sync::CLONES_ANSWER_WITHIN;
use crate::vcs::{
    project_vcs, vcs_for, BackupSource, CommitId, FetchedFrom, HeldAlone, HeldKind, MadeFrom,
    RawRefName, RemoteHandle, RestorePointMark, RunRemoves, StoreView, Vcs, VcsError,
};
use crate::views::Views;
use crate::workspace::{project_dir, project_rel_dir, WorkspaceSession};
use anyhow::Context;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

/// Everything that goes, each thing with what is to become of it.
#[derive(Clone)]
pub(crate) struct Judged {
    pub(crate) plan: Removal,
    pub(crate) facts: Facts,
    pub(crate) words: Words,
    pub(crate) verdicts: BTreeMap<Thing, Verdict>,
}

impl Judged {
    pub(crate) fn of(plan: Removal, facts: Facts, words: Words) -> Self {
        let changes = plan.changes();
        let verdicts = judge(&facts, &changes, &words);
        let things = changes.iter().map(Change::thing);
        Self {
            verdicts: things.zip(verdicts).collect(),
            plan,
            facts,
            words,
        }
    }

    pub(crate) fn checkout(&self, goes: &CheckoutGoes) -> &Verdict {
        &self.verdicts[&Thing::Checkout(goes.at.clone())]
    }

    pub(crate) fn stands(&self, goes: &CheckoutGoes) -> Option<&Stands> {
        self.facts
            .state
            .of(&goes.at)
            .ok()
            .map(|state| &state.stands)
    }

    /// Each root entry with what is to become of it.
    pub(crate) fn entries(&self) -> impl Iterator<Item = (&str, &Verdict)> {
        self.verdicts
            .iter()
            .filter_map(|(thing, verdict)| match thing {
                Thing::Entry(at) => Some((at.name.as_str(), verdict)),
                _ => None,
            })
    }

    /// Whether what a remote has of anything that goes was to be told.
    pub(crate) fn asked_of_remotes(&self) -> bool {
        self.facts.at_remote.all().next().is_some()
    }

    /// Whether a branch stays that may have landed since its remotes were asked.
    pub(crate) fn waits_for_remotes(&self) -> bool {
        self.verdicts.values().any(|verdict| {
            let held = verdict.held().map(|(by, _)| by).unwrap_or_default();
            held.iter()
                .any(|hold| matches!(hold, Hold::NotLanded { .. }))
        })
    }
}

/// What a verb that removes was asked for.
pub struct Asked<'a> {
    pub vcs: &'a dyn Vcs,
    pub primary: &'a RootAt,
    pub project: &'a ProjectName,
    /// The workweave that goes, `None` where only the branch does.
    pub workweave: Option<&'a RootAt>,
    /// The feature's branch and the one it lands into, where it has one.
    pub feature: Option<(BranchName, BranchName)>,
    pub remote_deletes: &'a RemoteDeletes,
    /// Whether a word given covers whatever they would answer.
    pub(crate) goes_as_fetched: bool,
    /// What they answered before, for a look that may not wait for them.
    pub(crate) answered: Option<&'a Answered>,
}

type Answer = Result<RemotesTell, String>;

/// What remotes answered of the clones that go. One that wasn't asked yet isn't
/// waited for unless that is said.
#[derive(Default)]
pub(crate) struct Answered {
    told: RefCell<BTreeMap<(StoreAt, OfAStore), Answer>>,
    lacks: Cell<bool>,
    pub(crate) may_wait: Cell<bool>,
}

impl Answered {
    /// Whether an answer was wanted since this was last asked that nobody has.
    pub(crate) fn lacked_any(&self) -> bool {
        self.lacks.take()
    }
}

impl Asked<'_> {
    /// The project's list where the run goes, and that of the weave.
    fn manifests(&self) -> [Result<Manifest, String>; 2] {
        [self.workweave.unwrap_or(self.primary), self.primary].map(|root| {
            let dir = project_dir(&root.0, self.project);
            let read = Manifest::from_path(&dir.join(Manifest::FILE_NAME));
            read.map_err(|e| format!("{e:#}"))
        })
    }

    /// The names that an enabled integration declares as what its tool writes. Only
    /// what the VCS ignores is that.
    pub fn tool_outputs(&self) -> BTreeSet<String> {
        tool_outputs(self.manifests().iter().flatten())
    }
}

fn tool_outputs<'m>(manifests: impl Iterator<Item = &'m Manifest>) -> BTreeSet<String> {
    let builtin = crate::integrations::builtin_integrations();
    let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
    let default = IntegrationConfig::default();
    let of = |manifest| -> Vec<&str> {
        let enabled = enabled_integrations(&integrations, manifest, &default);
        let names = enabled.flat_map(|(integration, _)| integration.tool_outputs());
        names.copied().collect()
    };
    manifests.flat_map(of).map(str::to_owned).collect()
}

/// Everything one such run takes away.
#[derive(Debug, Clone, Default)]
pub struct Removal {
    pub root: Option<RootAt>,
    pub leaving: Leaving,
    pub checkouts: Vec<CheckoutGoes>,
    /// The clones of the weave's own that go whole.
    pub clones: Vec<CheckoutGoes>,
    /// What stands at the root, by name.
    pub entries: BTreeMap<String, RootEntry>,
    /// The clones the feature may have a branch in.
    pub(crate) homes: Vec<Home>,
    /// The members in which live branches of the weave declare the feature's
    /// branch, so that it is theirs, each with who does.
    pub(crate) declared: BTreeMap<RepoPath, Vec<String>>,
    /// The copies of the feature's branch whose remote has said that it has no such
    /// branch: they go with it.
    pub(crate) gone_at_remotes: BTreeSet<RemoteBranchAt>,
    pub branches: Vec<BranchGoes>,
    pub at_remotes: Vec<RemoteGoes>,
    /// The restore points of rebases that go with those branches.
    pub rebased: Vec<RefAt>,
    /// The record of the branch, where no copy of it stays at a remote.
    pub records: Vec<RecordAt>,
    /// The notes outside the root that name what goes, and are written anew.
    pub notes: Vec<PathBuf>,
}

/// A checkout that stands, or that its clone still has a record of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckoutGoes {
    pub at: CheckoutAt,
    /// The store of the weave's own clone, or where that belongs.
    pub of: StoreAt,
}

/// A clone of the weave's in which a feature may have a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Home {
    pub(crate) repo: RepoOperand,
    pub(crate) dir: PathBuf,
    pub(crate) store: StoreAt,
    pub(crate) url_remote: Option<RemoteHandle>,
    pub(crate) lands_into: Vec<RawRefName>,
    /// The store as this was planned by it, and as what goes of it is judged.
    seen: Arc<StoreView>,
    /// Where each ref stood that the feature's branch is judged by; none in a
    /// member that hasn't the branch, of which nothing goes.
    pub(crate) stood: BTreeMap<RefAt, Option<CommitId>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchGoes {
    pub at: BranchAt,
    /// Any of them that has all of it says it has landed.
    pub lands_into: Vec<RawRefName>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteGoes {
    pub at: RemoteTipAt,
    pub lands_into: Vec<RawRefName>,
    /// The person named this repo as one whose branch may go unlanded.
    pub is_named: bool,
}

/// What the person said may go with all of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Said {
    pub edits: bool,
    pub commits: bool,
    pub repositories_inside: bool,
    pub entries: bool,
}

impl Removal {
    /// A line for every thing that goes or is written, each of its own.
    pub fn changes(&self) -> Vec<Change> {
        let checkouts = self.checkouts.iter().map(|checkout| {
            let deed = CheckoutDeed::Goes(self.leaving);
            Change::Checkout(checkout.at.clone(), deed)
        });
        let clones = self.clones.iter().map(|clone| {
            let (home, leaving) = (clone.at.clone(), self.leaving);
            Change::Store(clone.of.clone(), StoreDeed::Goes { home, leaving })
        });
        let entries = self
            .entries()
            .map(|at| Change::Entry(at, EntryDeed::GoesWithItsRoot));
        let branches = self.branches.iter().map(|branch| {
            let at = RefAt::Branch(branch.at.clone());
            Change::Ref(at, RefDeed::Goes)
        });
        let rebased = self.rebased.iter();
        let rebased = rebased.map(|at| Change::Ref(at.clone(), RefDeed::GoesWithItsBranch));
        let at_remotes = self.at_remotes.iter().map(|branch| {
            let tip = branch.at.tip.clone();
            Change::RemoteBranch(branch.at.branch.clone(), RemoteDeed::Goes { tip })
        });
        let records = self.records.iter();
        let records = records.map(|at| Change::Record(at.clone(), RecordDeed::Goes));
        let notes = self.notes.iter().map(|note| {
            let deed = RecordDeed::WrittenAnew(RecordText::Reads);
            Change::Record(RecordAt::Note(note.clone()), deed)
        });
        checkouts
            .chain(clones)
            .chain(entries)
            .chain(branches)
            .chain(rebased)
            .chain(at_remotes)
            .chain(records)
            .chain(notes)
            .collect()
    }

    fn entries(&self) -> impl Iterator<Item = EntryAt> + '_ {
        let root = self.root.iter();
        root.flat_map(|root| {
            self.entries.keys().map(|name| EntryAt {
                root: root.clone(),
                name: name.clone(),
            })
        })
    }

    /// Each word for all it covers. The repositories inside are those `facts`
    /// tell of.
    pub fn words(&self, said: &Said, facts: &Facts) -> Words {
        let all = || self.checkouts.iter().map(|checkout| checkout.at.clone());
        let mut words = Words::default();
        if said.edits {
            words.edits_in = all().collect();
            words.records = all().map(RecordAt::Checkout).collect();
        }
        if said.commits {
            words.commits_on_no_branch_in = all().collect();
            let branches = self.branches.iter();
            words.refs = branches.map(|b| RefAt::Branch(b.at.clone())).collect();
            let named = self.at_remotes.iter().filter(|branch| branch.is_named);
            words.remote_tips = named.map(|branch| branch.at.clone()).collect();
        }
        if said.repositories_inside {
            let found = facts.inside.all().flat_map(|inside| inside.0.keys());
            let of_records = facts.gone_record.all();
            let of_records = of_records.flat_map(|record| &record.submodule_stores);
            let of_records = of_records.map(|store| CheckoutAt(store.0.clone()));
            words.repositories_inside = found.cloned().chain(of_records).collect();
        }
        if said.entries {
            words.entries = self.entries().collect();
        }
        words
    }

    /// The plan of what `asked` wants, as the weave stands.
    pub fn planned(views: &Views, asked: &Asked) -> anyhow::Result<Self> {
        Self::planned_without(views, asked, BTreeSet::new())
    }

    /// [`planned`](Self::planned), where the remotes said that the copies `gone` are
    /// of a branch they haven't any more.
    pub(crate) fn planned_without(
        views: &Views,
        asked: &Asked,
        gone: BTreeSet<RemoteBranchAt>,
    ) -> anyhow::Result<Self> {
        let mut plan = Self {
            root: asked.workweave.cloned(),
            gone_at_remotes: gone,
            ..Self::default()
        };
        if let Some(root) = asked.workweave {
            plan.checkouts = checkouts_below(asked, root)?;
            if exists(&root.0)? {
                let found = weave::root_entries(root, asked.project, asked.primary)?;
                plan.entries = found.0;
            }
            plan.notes.extend(notes_naming(views, asked, root)?);
        }
        if let Some((branch, target)) = &asked.feature {
            plan.add_branches(views, asked, branch, target)?;
        }
        Ok(plan)
    }

    /// The clone of the one member at `at` in the primary, its checkout in a
    /// workweave, or nothing where neither stands.
    pub(crate) fn of_member(
        asked: &Asked,
        member: &RepoPath,
        leaving: Leaving,
    ) -> anyhow::Result<Self> {
        let clone = asked.primary.0.join(member.as_path());
        let root = asked.workweave.unwrap_or(asked.primary);
        let at = CheckoutAt(root.0.join(member.as_path()));
        let mut plan = Self {
            leaving,
            ..Self::default()
        };
        let state = asked.vcs.untouched().checkout_state(&at, None)?.0;
        let of = match (&state.stands, asked.workweave) {
            (Stands::HomeOf { store }, None) => {
                let of = store.clone();
                plan.clones.push(CheckoutGoes { at, of });
                return Ok(plan);
            }
            (Stands::Linked { store }, None) => Some(store.clone()),
            _ => store_at(asked.vcs, &clone)?,
        };
        let is_recorded = |of: &StoreAt| asked.vcs.untouched().record_holds(&at, of);
        let goes = exists(&at.0)?
            || match &of {
                Some(of) => is_recorded(of)?.is_some(),
                None => false,
            };
        if goes {
            let of = of.unwrap_or(StoreAt(clone));
            plan.checkouts.push(CheckoutGoes { at, of });
        }
        Ok(plan)
    }

    /// Read anew what goes of the feature's branches, the remotes having been
    /// asked since, and judge it. What else goes stays as it was read.
    pub(crate) fn branches_again(
        &mut self,
        views: &Views,
        asked: &Asked,
        facts: &mut Facts,
    ) -> anyhow::Result<()> {
        let Some((branch, target)) = &asked.feature else {
            return Ok(());
        };
        self.homes.clear();
        self.branches.clear();
        self.at_remotes.clear();
        self.rebased.clear();
        self.records.clear();
        self.add_branches(views, asked, branch, target)?;
        let mut reader = Reader::new(asked, self);
        reader.facts = std::mem::take(facts);
        reader.branches_go(self, records_of(views, asked));
        *facts = reader.facts;
        Ok(())
    }

    /// Everything that goes, by which each fact is asked.
    fn beside(&self) -> BTreeSet<Thing> {
        let changes = self.changes().into_iter();
        let going = changes.filter(|change| change.lets_go());
        going.map(|change| change.thing()).collect()
    }

    /// The feature's branch in the project, in each member its `rwv.toml`
    /// lists, and in the clone of every checkout that goes. One another live
    /// branch of the weave declares for a member belongs to that one.
    fn add_branches(
        &mut self,
        views: &Views,
        asked: &Asked,
        branch: &BranchName,
        target: &BranchName,
    ) -> anyhow::Result<()> {
        let (vcs, primary) = (asked.vcs, asked.primary.0.as_path());
        let project = project_dir(primary, asked.project);
        let name = RawRefName::new(branch.as_str());
        let home = views.store(vcs, &project)?.project_url_remote();
        let (lands_into, listed) = {
            let mode = match records_of(views, asked)?.lookup(target) {
                Lookup::Value(record) => record.mode(),
                _ => Mode::Feature,
            };
            let into = LandsInto::read(vcs, views, &project, home.as_ref(), target, mode)?;
            let listed = match branch_tip(vcs, views, &project, &name, home.as_ref())? {
                Some(tip) => manifest_at(vcs, views, &project, &tip),
                None if asked.workweave.is_none() => {
                    let target = RawRefName::new(target.as_str());
                    weave_manifest(vcs, views, &project, &target, home.as_ref())?
                }
                None => None,
            };
            (into, listed)
        };
        let sharing = crate::shared_members::projects_sharing(primary, primary, asked.project);
        let declared = LiveDeclarations::scan_projects(views, primary, &sharing)?;

        let named = listed.iter().flat_map(Manifest::iter_repo_paths).cloned();
        let below = |checkout: &CheckoutGoes| {
            let root = asked.workweave?;
            RepoPath::below(&root.0, &checkout.at.0).ok()
        };
        let is_projects = |goes: &CheckoutGoes| goes.at.0.ends_with(project_rel_dir(asked.project));
        let members: BTreeSet<RepoPath> = named
            .chain(
                self.checkouts
                    .iter()
                    .filter(|at| !is_projects(at))
                    .filter_map(below),
            )
            .collect();
        self.declared = members
            .iter()
            .map(|member| (member.clone(), declared.declarers(member, name.as_str())))
            .filter(|(_, by)| !by.is_empty())
            .map(|(member, by)| (member, by.iter().map(ToString::to_string).collect()))
            .collect();

        let seats = asked.workweave.and_then(|root| {
            let at = project_dir(&root.0, asked.project);
            Manifest::from_path(&at.join(Manifest::FILE_NAME)).ok()
        });
        let lands_into = |member: &RepoPath| {
            let into = lands_into.of_member(member);
            let its_own = seats.as_ref().or(listed.as_ref());
            match its_own.and_then(|own| own.get_entry(member)) {
                Some(entry) if into.is_empty() => {
                    vec![RawRefName::new(entry.branch.local_counterpart().as_str())]
                }
                _ => into,
            }
        };

        let into = vec![RawRefName::new(target.as_str())];
        let own = RepoOperand::Project(asked.project.clone());
        let mut homes = vec![(own, project, home, into)];
        let undeclared = |member: &&RepoPath| !self.declared.contains_key(*member);
        let clones = members.iter().filter(undeclared);
        let clones = clones.map(|member| {
            let entry = [&listed, &seats].into_iter().flatten();
            let entry = entry.filter_map(|of| of.get_entry(member)).next();
            let vcs = entry.map_or_else(project_vcs, |entry| vcs_for(entry.vcs_type));
            (vcs, primary.join(member.as_path()))
        });
        views.read_ahead(&clones.collect::<Vec<_>>());
        for member in members {
            if self.declared.contains_key(&member) {
                continue;
            }
            let (dir, into) = (primary.join(member.as_path()), lands_into(&member));
            let lists = |of: &Option<Manifest>| Some(of.as_ref()?.get_entry(&member)?.url.clone());
            let remote = match lists(&listed).or_else(|| lists(&seats)) {
                Some(url) => crate::url_remote::present(vcs, views, &dir, &url)?,
                None => None,
            };
            homes.push((RepoOperand::Member(member), dir, remote, into));
        }
        for (repo, dir, url_remote, lands_into) in homes {
            let Some(store) = store_at(vcs, &dir)? else {
                continue;
            };
            let view = views.store(vcs, &dir)?;
            let is_projects = matches!(repo, RepoOperand::Project(_));
            let mut judged_by = Vec::new();
            if is_projects || view.tip(&name).is_some() || !view.copies_of(&name).is_empty() {
                judged_by.extend(lands_into.iter().chain([&name]).cloned());
            }
            if is_projects {
                judged_by.push(RawRefName::new(vcs.project(&dir)?.records_branch()));
            }
            self.homes.push(Home {
                repo: repo.clone(),
                dir: dir.clone(),
                store: store.clone(),
                url_remote: url_remote.clone(),
                lands_into: lands_into.clone(),
                stood: stood(&view, &store, &judged_by),
                seen: Arc::clone(&view),
            });
            let at = BranchAt {
                store: store.clone(),
                branch: name.clone(),
            };
            let deletes = asked.remote_deletes;
            let mut copies = view.copies_of(&name);
            copies.retain(|copy| {
                let copy = RemoteBranchAt {
                    store: store.clone(),
                    remote: copy.remote.clone(),
                    branch: name.clone(),
                };
                !self.gone_at_remotes.contains(&copy)
            });
            let is_named = deletes.unlanded.contains(&repo);
            if deletes.landed || is_named {
                let target = view.push_target(&name, url_remote.as_ref());
                let (pushed, stay): (Vec<_>, Vec<_>) = copies
                    .into_iter()
                    .partition(|copy| Some(&copy.remote) == target.as_ref());
                copies = stay;
                self.at_remotes
                    .extend(pushed.into_iter().map(|copy| RemoteGoes {
                        at: RemoteTipAt {
                            branch: RemoteBranchAt {
                                store: store.clone(),
                                remote: copy.remote.clone(),
                                branch: name.clone(),
                            },
                            tip: copy.tip.id().clone(),
                        },
                        lands_into: lands_into.clone(),
                        is_named,
                    }));
            }
            if view.tip(&name).is_none() {
                continue;
            }
            let of_its_rebases = view.kept.backups.iter().filter(|backup| {
                backup.mark == Some(RestorePointMark::Rebased)
                    && backup.source == BackupSource::Branch(name.clone())
            });
            self.rebased
                .extend(of_its_rebases.map(|backup| RefAt::RestorePoint {
                    store: store.clone(),
                    name: backup.name.clone(),
                    mark: backup.mark,
                }));
            if is_projects && copies.is_empty() {
                self.records.push(RecordAt::Branch {
                    project: CheckoutAt(dir),
                    name: name.clone(),
                });
            }
            self.branches.push(BranchGoes { at, lands_into });
        }
        Ok(())
    }
}

/// Where `view` has each of `names`, and each copy of one, or that there is none.
fn stood(
    view: &StoreView,
    store: &StoreAt,
    names: &[RawRefName],
) -> BTreeMap<RefAt, Option<CommitId>> {
    let mut stood = BTreeMap::new();
    for name in names {
        let branch = BranchAt {
            store: store.clone(),
            branch: name.clone(),
        };
        stood.insert(RefAt::Branch(branch), view.tip(name).cloned());
        let its_own = view.takes_in_from(name).map(|upstream| &upstream.branch);
        for remote in &view.remotes {
            for branch in std::iter::once(name).chain(its_own) {
                let copy = RemoteBranchAt {
                    store: store.clone(),
                    remote: remote.handle.clone(),
                    branch: branch.clone(),
                };
                let tip = remote.copies.get(branch).cloned();
                stood.insert(RefAt::RemoteCopy(copy), tip);
            }
        }
    }
    stood
}

fn place(of: &StatePath) -> PathBuf {
    of.dir().join(of.file().file_name())
}

fn exists(at: &Path) -> anyhow::Result<bool> {
    match at.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("failed to look at {}", at.display())),
    }
}

/// The store of the clone at `dir`, `None` where none stands there.
pub(crate) fn store_at(vcs: &dyn Vcs, dir: &Path) -> Result<Option<StoreAt>, VcsError> {
    Ok(
        match vcs.untouched().stands(&CheckoutAt(dir.to_path_buf()))? {
            Stands::HomeOf { store } | Stands::Linked { store } => Some(store),
            _ => None,
        },
    )
}

fn records_of(views: &Views, asked: &Asked) -> anyhow::Result<View> {
    let project = project_dir(&asked.primary.0, asked.project);
    let store = records::Store::open(asked.vcs, views, &project)?;
    Ok(store.view()?)
}

/// The place of the project, of every member the primary or the workweave
/// itself lists, and of every other checkout linked to a clone of the weave's.
fn checkouts_below(asked: &Asked, root: &RootAt) -> anyhow::Result<Vec<CheckoutGoes>> {
    let own = project_rel_dir(asked.project);
    let manifest = |root: &Path| Manifest::from_path(&root.join(&own).join(Manifest::FILE_NAME));
    let mut places = BTreeSet::from([own.clone()]);
    let listed: Vec<Manifest> = [manifest(&asked.primary.0)?]
        .into_iter()
        .chain(manifest(&root.0).ok())
        .collect();
    let listed: Vec<&Manifest> = listed.iter().collect();
    let members = listed.iter().flat_map(|listed| listed.iter_repo_paths());
    places.extend(members.map(|path| path.as_path().to_path_buf()));
    let beside = weave::checkouts_beside(asked.vcs, root, asked.primary, &listed)?;
    let mut found: Vec<CheckoutGoes> = beside
        .into_iter()
        .map(|(place, of)| CheckoutGoes {
            at: CheckoutAt(root.0.join(place)),
            of,
        })
        .collect();
    for place in places {
        let at = CheckoutAt(root.0.join(&place));
        let clone = asked.primary.0.join(&place);
        let store = store_at(asked.vcs, &clone)?;
        let is_recorded = |of: &StoreAt| asked.vcs.untouched().record_holds(&at, of);
        let goes = match (&store, exists(&at.0)?) {
            (_, true) => true,
            // One that doesn't read is told so where it is judged.
            (Some(of), false) => is_recorded(of).map_or(true, |record| record.is_some()),
            (None, false) => false,
        };
        if goes {
            let of = store.unwrap_or(StoreAt(clone));
            found.push(CheckoutGoes { at, of });
        }
    }
    found.sort_by(|a, b| a.at.cmp(&b.at));
    Ok(found)
}

/// The weave's list of its workweaves, and the marker of each workweave made
/// out of this one.
fn notes_naming(views: &Views, asked: &Asked, root: &RootAt) -> anyhow::Result<Vec<PathBuf>> {
    let (primary, project) = (&asked.primary.0, asked.project);
    let index = crate::workweave_index::index_path(primary, project);
    let mut notes: Vec<PathBuf> = index.iter().map(place).collect();
    let projects = std::slice::from_ref(project);
    for (_, dir) in crate::workweave::list_workweave_dirs_of(views, primary, projects) {
        let made_out_of_it = crate::workspace::WorkweaveMarker::read(&dir)?.is_some_and(|marker| {
            super::readers::is_same_place(marker.parent().as_path(), &root.0)
        });
        if made_out_of_it && !super::readers::is_same_place(&dir, &root.0) {
            notes.push(place(&StateFile::WorkweaveMarker.in_dir(&dir)));
        }
    }
    Ok(notes)
}

fn commits_in(only: &OnlyHere) -> BTreeSet<CommitId> {
    only.tips.iter().map(|(_, commit)| commit.clone()).collect()
}

/// The facts the lines of one [`Removal`] are judged by, as they are read.
struct Reader<'a> {
    asked: &'a Asked<'a>,
    leaving: Leaving,
    beside: BTreeSet<Thing>,
    going: RunRemoves,
    session: WorkspaceSession,
    own: Result<Manifest, String>,
    tool_outputs: BTreeSet<String>,
    per_weave: BTreeSet<String>,
    stores: BTreeMap<StoreAt, Result<Holders, String>>,
    seen: BTreeMap<StoreAt, Arc<StoreView>>,
    /// The stores of the clones that go.
    clones: BTreeSet<StoreAt>,
    made_from: BTreeMap<StoreAt, MadeFrom>,
    /// What only these hold, of which their remotes are asked.
    unasked: BTreeMap<StoreAt, OfAStore>,
    facts: Facts,
}

impl Removal {
    /// Every fact its lines are judged by, read with all of it going. What
    /// can't be read is told so for the one thing it is asked of, and so is a
    /// folder closed to its owner: whoever goes by these facts opens it first.
    pub fn facts(&self, views: &Views, asked: &Asked) -> Facts {
        let mut reader = Reader::new(asked, self);
        for checkout in &self.checkouts {
            reader.checkout_goes(checkout, &Belongs::LinkedTo(checkout.of.clone()));
        }
        for clone in &self.clones {
            reader.checkout_goes(clone, &Belongs::Clone);
        }
        if let Some(root) = self.root.as_ref().filter(|_| !self.entries.is_empty()) {
            let found = weave::root_entries(root, asked.project, asked.primary);
            reader.facts.root_entries.take(root.clone(), found);
        }
        let is_a_checkouts = |at: &Path| self.checkouts.iter().any(|goes| goes.at.0 == at);
        for entry in self.entries() {
            let folder = Folder(entry.root.0.join(&entry.name));
            if !is_a_checkouts(&folder.0) {
                reader.repositories_in(&folder, true);
            }
        }
        reader.leave_what_their_sources_keep();
        reader.ask_the_remotes();
        reader.branches_go(self, records_of(views, asked));
        reader.facts
    }

    /// The names of what the tools of the enabled integrations make.
    pub(crate) fn tool_outputs(&self, asked: &Asked) -> BTreeSet<String> {
        Reader::new(asked, self).tool_outputs
    }
}

impl<'a> Reader<'a> {
    fn new(asked: &'a Asked<'a>, plan: &Removal) -> Self {
        let root = asked.workweave.unwrap_or(asked.primary);
        let [own, listed] = asked.manifests();
        let session = WorkspaceSession::new(&root.0);
        let builtin = crate::integrations::builtin_integrations();
        let integrations: Vec<&dyn Integration> = builtin.iter().map(|b| b.as_ref()).collect();
        let mut per_weave = BTreeSet::new();
        for manifest in own.iter().chain(&listed) {
            let cache = Default::default();
            let base = IntegrationContextBase::new(&session, asked.project, &cache, None);
            per_weave.extend(per_weave_files(&integrations, manifest, &base));
        }
        let mut going = RunRemoves::default();
        plan.root.iter().for_each(|root| going.add(&root.0));
        if plan.leaving != Leaving::WithItsWorkweave {
            plan.checkouts.iter().for_each(|goes| going.add(&goes.at.0));
        }
        Self {
            asked,
            leaving: plan.leaving,
            beside: plan.beside(),
            going,
            session,
            tool_outputs: tool_outputs(own.iter().chain(&listed)),
            own,
            per_weave,
            stores: BTreeMap::new(),
            seen: (plan.homes.iter())
                .map(|home| (home.store.clone(), Arc::clone(&home.seen)))
                .collect(),
            clones: BTreeSet::new(),
            made_from: BTreeMap::new(),
            unasked: BTreeMap::new(),
            facts: Facts::default(),
        }
    }

    /// Ask `ask` of the store at `at`, which is read once.
    fn in_store<T, E: std::fmt::Display>(
        &mut self,
        at: &StoreAt,
        ask: impl FnOnce(&Holders) -> Result<T, E>,
    ) -> Result<T, String> {
        let vcs = self.asked.vcs;
        let seen = self.seen.get(at);
        let read = || match seen {
            Some(seen) => Holders::as_seen(vcs, at, StoreView::clone(seen)),
            None => Holders::read(vcs, at),
        };
        let read = || read().map_err(|e| format!("{e:#}"));
        let holders = self.stores.entry(at.clone()).or_insert_with(read);
        let holders = holders.as_ref().map_err(String::clone)?;
        ask(holders).map_err(|e| format!("{e:#}"))
    }

    fn checkout_goes(&mut self, goes: &CheckoutGoes, belongs: &Belongs) {
        let (vcs, at) = (self.asked.vcs, &goes.at);
        let folder = Folder(at.0.clone());
        let root = RootAt(self.session.root().to_path_buf());
        let leads = weave::leads(&folder, &root);
        self.facts.leads.take(folder.clone(), leads);
        let state = checkout_state(vcs, at, &root, belongs);
        let stands = state.as_ref().ok().cloned();
        self.facts.state.take(at.clone(), state);
        let Some(state) = stands else { return };
        if let (Stands::Link { .. }, Some(around)) = (&state.stands, at.0.parent()) {
            let around = Folder(around.to_path_buf());
            let leads = weave::leads(&around, &root);
            self.facts.leads.take(around, leads);
        }
        match &state.stands {
            Stands::Linked { store } => {
                self.texts_of(at);
                self.only_here(&Thing::Checkout(at.clone()), store);
                self.repositories_in(&folder, false);
            }
            Stands::Missing { .. } | Stands::Link { .. } => {
                let beside = self.beside.clone();
                let record = |of: &Holders| of.gone_record(vcs, at, &state, &beside);
                let record = self.in_store(&goes.of, record);
                let inside = record.iter().flat_map(|record| &record.submodule_stores);
                let inside: Vec<StoreAt> = inside.cloned().collect();
                self.facts.gone_record.take(at.clone(), record);
                for store in &inside {
                    self.going.add(&store.0);
                    self.clones.insert(store.clone());
                    self.commits_of(store);
                }
            }
            Stands::HomeOf { store } => {
                self.texts_of(at);
                self.clone_goes(store, at, WorkInside::Possible);
                self.repositories_in(&folder, false);
            }
            // It stays, whatever is in it.
            Stands::CloneInstead { .. }
            | Stands::LinkedElsewhere { .. }
            | Stands::StoreGone { .. }
            | Stands::NoRepository => {}
        }
    }

    fn texts_of(&mut self, at: &CheckoutAt) {
        let asked = self.asked;
        let is_projects = at.0 == project_dir(self.session.root(), asked.project);
        let (session, project) = (&self.session, asked.project);
        let files = |own| ProjectFiles::new(asked.vcs, session, project, own, own);
        let files = match &self.own {
            Ok(own) if is_projects => Ok(Some(files(own))),
            Err(why) if is_projects => Err(why.clone()),
            _ => Ok(None),
        };
        let its_files = files.as_ref().ok().and_then(Option::as_ref);
        let moved = asked.vcs.untouched().branch_moved(at);
        let files_at = moved.as_ref().ok().and_then(BranchMoved::files_go_along);
        let read = texts(asked.vcs, at, files_at, &self.tool_outputs, its_files);
        self.facts.branch_moved.take(at.clone(), moved);
        let all = read
            .as_ref()
            .ok()
            .and_then(Texts::all)
            .into_iter()
            .flatten();
        for (path, versions) in all {
            let PathTexts::Compared { versions, .. } = versions else {
                continue;
            };
            let file = PathAt::new(at, path);
            let part = |region: &Region| {
                let (file, region) = (file.clone(), region.clone());
                Written::Region(RegionAt { file, region })
            };
            let parts: Vec<Written> = match versions {
                Parts::Whole(_) => vec![Written::File(file.clone())],
                Parts::Split { rwvs, .. } => rwvs.keys().map(part).collect(),
            };
            for of in parts {
                let why = |e: anyhow::Error| format!("{e:#}");
                let (would, last) = match &files {
                    Ok(Some(files)) => (
                        files.would_write(&of).map_err(why),
                        files.last_wrote(&of).map_err(why),
                    ),
                    Ok(None) => (Ok(WouldWrite::Nothing), Ok(LastWrote::NoRecord)),
                    Err(why) => (Err(why.clone()), Err(why.clone())),
                };
                self.facts.would_write.take(of.clone(), would);
                self.facts.last_wrote.take(of, last);
            }
        }
        self.facts.texts.take(at.clone(), read);
    }

    fn only_here(&mut self, this: &Thing, store: &StoreAt) {
        let beside = self.beside.clone();
        let read = self.in_store(store, |of| of.only_here(this, &beside));
        self.facts.only_here.take(this.clone(), read);
    }

    /// The commits of a clone that goes, of which the store it was made from
    /// and its remotes are to be asked.
    fn commits_of(&mut self, store: &StoreAt) {
        let this = Thing::Store(store.clone());
        let (vcs, beside) = (self.asked.vcs, self.beside.clone());
        let made_from = vcs.untouched().made_from(store);
        let read = self.in_store(store, |of| {
            let mut only = of.only_here(&this, &beside)?;
            only.logged = of.logged_beyond(vcs, &only.tips)?;
            only.tips.extend(of.copies_beyond(&only.tips, &made_from)?);
            only.own_tags = of.tags();
            Ok::<_, VcsError>(only)
        });
        self.facts.only_here.take(this, read);
        self.made_from.insert(store.clone(), made_from);
        self.unasked.insert(store.clone(), OfAStore::default());
    }

    /// Of each clone that goes, leave out what the store it was made from keeps,
    /// where that stays. One that doesn't read keeps nothing.
    fn leave_what_their_sources_keep(&mut self) {
        let vcs = self.asked.vcs;
        for store in self.unasked.keys().cloned().collect::<Vec<_>>() {
            let this = Thing::Store(store.clone());
            let Ok(mut only) = self.facts.only_here.of(&this).cloned() else {
                continue;
            };
            for from in self.made_from[&store].here.clone() {
                let (at, is_cut) = match &from {
                    FetchedFrom::Repository {
                        stands_on,
                        is_shallow,
                        ..
                    } => (StoreAt(stands_on[0].clone()), *is_shallow),
                    _ => continue,
                };
                if self.going.why_lost(from).is_some() {
                    continue;
                }
                let _ = self.in_store(&at, |_| Ok::<_, VcsError>(()));
                let (Ok(source), Ok(of)) = (&self.stores[&at], &self.stores[&store]) else {
                    continue;
                };
                let kept = source.keeps(vcs, &commits_in(&only), of, is_cut);
                let kept = kept.unwrap_or_default();
                only.tips.retain(|(_, commit)| !kept.contains(commit));
                let theirs = source.objects();
                let is_theirs = |id: &CommitId| theirs.iter().any(|(_, their)| their == id);
                only.objects.retain(|(_, object)| !is_theirs(object));
                let theirs = source.tags();
                only.own_tags.retain(|tag| !theirs.contains(tag));
            }
            let unasked = OfAStore {
                commits: commits_in(&only),
                objects: only.objects.iter().map(|(_, id)| id.clone()).collect(),
            };
            match unasked.is_empty() {
                true => drop(self.unasked.remove(&store)),
                false => drop(self.unasked.insert(store, unasked)),
            }
            self.facts.only_here.read(this, only);
        }
    }

    /// Ask which of the commits the clones hold a remote has that stays: their
    /// own, and what those leave, of the remotes of each other clone that goes
    /// and has it too.
    fn ask_the_remotes(&mut self) {
        let by = Instant::now() + crate::test_pause::asking_limit(CLONES_ANSWER_WITHIN);
        let unasked: Vec<_> = std::mem::take(&mut self.unasked).into_iter().collect();
        let mut left: BTreeSet<CommitAt> = BTreeSet::new();
        for (told, (store, asked)) in self.answers(&unasked, by).into_iter().zip(&unasked) {
            match told {
                Ok(told) => {
                    for (at, answer) in told.answers {
                        if !matches!(answer, AtRemote::Has(_)) {
                            left.insert(at.clone());
                        }
                        self.facts.at_remote.read(at, answer);
                    }
                    let this = Thing::Store(store.clone());
                    if let Ok(mut only) = self.facts.only_here.of(&this).cloned() {
                        only.own_tags.retain(|tag| !told.tags.contains(tag));
                        if told.is_one_unasked {
                            only.unasked_tags = std::mem::take(&mut only.own_tags).len();
                            let is_no_tag = |(held, _): &(HeldAlone, _)| held.kind != HeldKind::Tag;
                            only.tips.retain(is_no_tag);
                            only.objects.retain(is_no_tag);
                        }
                        self.facts.only_here.read(this, only);
                    }
                }
                Err(why) => {
                    for commit in asked.all() {
                        let (store, commit) = (store.clone(), commit.clone());
                        let at = CommitAt { store, commit };
                        self.facts.at_remote.could_not_read(at, why.clone());
                    }
                }
            }
        }
        let vcs = self.asked.vcs;
        let objects = unasked.iter().flat_map(|(_, asked)| &asked.objects);
        let objects: BTreeSet<CommitId> = objects.cloned().collect();
        let mut others = Vec::new();
        for store in self.clones.clone() {
            let lacks = left.iter().filter(|at| at.store != store);
            let lacks: Vec<CommitId> = lacks.map(|at| at.commit.clone()).collect();
            let has = self.in_store(&store, |of| vcs.untouched().held(of.store(), &lacks));
            let has = has.into_iter().flatten();
            let (objects, commits) = has.partition(|id| objects.contains(id));
            let has = OfAStore { commits, objects };
            others.extend((!has.is_empty()).then_some((store, has)));
        }
        let told = self.answers(&others, by).into_iter().flatten();
        let answers = told.flat_map(|told| told.answers);
        for (other, answer) in answers.filter(|(_, answer)| matches!(answer, AtRemote::Has(_))) {
            for at in left.iter().filter(|at| at.commit == other.commit) {
                self.facts.at_remote.read(at.clone(), answer.clone());
            }
        }
    }

    /// What the remotes of each store have of what is beside it, all asked
    /// side by side.
    fn answers(&mut self, of: &[(StoreAt, OfAStore)], by: Instant) -> Vec<Answer> {
        let Some(answered) = self.asked.answered else {
            return self.asks_remotes(of, by, self.asked.goes_as_fetched);
        };
        let is_new = |of: &&(StoreAt, OfAStore)| !answered.told.borrow().contains_key(of);
        let new: Vec<_> = of.iter().filter(is_new).cloned().collect();
        let may_wait = answered.may_wait.get();
        let told = self.asks_remotes(&new, by, !may_wait);
        if !may_wait {
            answered.lacks.set(answered.lacks.get() || !new.is_empty());
        }
        let known = answered.told.borrow().clone();
        let new: BTreeMap<_, _> = new.into_iter().zip(told).collect();
        if may_wait {
            answered.told.borrow_mut().extend(new.clone());
        }
        let of_each = of.iter().map(|of| known.get(of).or(new.get(of)));
        of_each.flatten().cloned().collect()
    }

    fn asks_remotes(
        &mut self,
        of: &[(StoreAt, OfAStore)],
        by: Instant,
        as_fetched: bool,
    ) -> Vec<Answer> {
        for (store, _) in of {
            // What fails here is told below.
            let _ = self.in_store(store, |_| Ok::<_, VcsError>(()));
        }
        let vcs = self.asked.vcs;
        let (stores, going) = (&self.stores, &self.going);
        let jobs = crate::parallel::resolve_jobs(None);
        crate::parallel::run_in_parallel(of, jobs, |_, (store, asked)| {
            let holders = stores[store].as_ref().map_err(String::clone)?;
            let answers = holders.at_remote(vcs, asked, going, (by, as_fetched));
            answers.map_err(|e| format!("{e:#}"))
        })
    }

    fn clone_goes(&mut self, store: &StoreAt, home: &CheckoutAt, work: WorkInside) {
        let asked = self.asked;
        self.going.add(&store.0);
        self.clones.insert(store.clone());
        let own = super::stores::own_in_store(asked.vcs, store, &self.per_weave);
        self.facts.own_in_store.take(store.clone(), own);
        if !work.is_none() {
            self.commits_of(store);
        }
        let (primary, but) = (asked.primary, Some(asked.project));
        let on_it = |of: &Holders| weave::on_store(asked.vcs, of, home, primary, but);
        let on_it = self.in_store(store, on_it);
        self.facts.on_store.take(store.clone(), on_it);
    }

    fn repositories_in(&mut self, folder: &Folder, itself_too: bool) {
        let vcs = self.asked.vcs;
        let read = vcs.untouched().repositories_inside(folder, itself_too);
        let found = read.as_ref().map(|found| found.0.clone());
        let found = found.unwrap_or_default();
        self.facts.inside.take(folder.clone(), read);
        let root = RootAt(self.session.root().to_path_buf());
        for (at, inside) in found {
            if self.facts.state.of(&at).is_err() {
                let state = checkout_state(vcs, &at, &root, &Belongs::Clone);
                self.facts.state.take(at.clone(), state);
            }
            self.texts_of(&at);
            if inside.work.is_none() && self.leaving == Leaving::WithItsWorkweave {
                if inside.store_is_inside {
                    self.clones.insert(inside.store);
                }
                continue;
            }
            if inside.store_is_inside {
                self.clone_goes(&inside.store, &at, inside.work);
            } else {
                self.only_here(&Thing::Checkout(at), &inside.store);
            }
        }
    }

    fn branches_go(&mut self, plan: &Removal, records: anyhow::Result<View>) {
        let copy = |goes: &RemoteGoes| RefAt::RemoteCopy(goes.at.branch.clone());
        let branches = plan.branches.iter();
        let branches = branches.map(|goes| (RefAt::Branch(goes.at.clone()), &goes.lands_into));
        let at_remotes = plan.at_remotes.iter();
        let at_remotes = at_remotes.map(|goes| (copy(goes), &goes.lands_into));
        let landing: Vec<_> = branches.chain(at_remotes).collect();
        let refs: Vec<&RefAt> = landing
            .iter()
            .map(|(at, _)| at)
            .chain(&plan.rebased)
            .collect();
        if refs.is_empty() {
            return;
        }
        let read = OnceCell::new();
        let (primary, of) = (self.asked.primary, self.asked.project);
        let locks = || {
            let all = || weave::live_locks(primary, of).map_err(|e| format!("{e:#}"));
            let all = read.get_or_init(all).as_deref();
            all.map_err(|why| crate::untokened!(EnvironmentPassthrough, "{why}"))
        };
        let records = records.map_err(|e| format!("{e:#}"));
        let project = project_dir(&self.asked.primary.0, self.asked.project);
        let project = store_at(self.asked.vcs, &project).ok().flatten();
        for at in refs {
            let mut read = self.on_ref(at, &locks, &records, project.as_ref());
            if let (Ok(on_it), RefAt::Branch(own)) = (&mut read, at) {
                if Some(&own.store) == project.as_ref() {
                    let all = plan.branches.iter().map(|goes| goes.at.clone());
                    on_it.of_its_members = all.filter(|at| at != own).collect();
                }
            }
            self.facts.on_ref.take(at.clone(), read);
        }
        for (at, lands_into) in &landing {
            let read = self.in_store(at.store(), |of| landed(of, at, lands_into));
            self.facts.landed.take(at.clone(), read);
        }
    }

    fn on_ref<'l>(
        &mut self,
        at: &RefAt,
        locks: &dyn Fn() -> anyhow::Result<&'l [LiveLock]>,
        records: &Result<View, String>,
        project: Option<&StoreAt>,
    ) -> Result<super::facts::OnRef, String> {
        let records = match Some(at.store()) == project {
            true => Some(records.as_ref().map_err(String::clone)?),
            false => None,
        };
        let beside = self.beside.clone();
        self.in_store(at.store(), |of| {
            weave::on_ref(of, at, &beside, locks, records)
        })
    }
}

/// Whether one of `into` has all of `at`; what the nearest of them lacks
/// where none has.
fn landed(of: &Holders, at: &RefAt, into: &[RawRefName]) -> Result<Landed, VcsError> {
    let mut nearest: Option<Landed> = None;
    let mut unread = None;
    for target in into {
        match of.landed(at, target) {
            Ok(found @ Landed::Into(_)) => return Ok(found),
            Ok(found) => {
                let lacks = |landed: &Landed| match landed {
                    Landed::Into(_) => 0,
                    Landed::Not { commits, .. } => commits.len(),
                };
                if nearest
                    .as_ref()
                    .is_none_or(|best| lacks(&found) < lacks(best))
                {
                    nearest = Some(found);
                }
            }
            Err(why) => unread = Some(why),
        }
    }
    let nowhere = || VcsError::unreadable(&at.store().0, "nothing says which branch it lands into");
    nearest.ok_or_else(|| unread.unwrap_or_else(nowhere))
}

#[cfg(test)]
mod tests {
    use super::super::facts::{Inside, RepositoriesInside, WorkInside};
    use super::super::on_disk::*;
    use super::super::readers::is_same_place;
    use super::super::weave::tests::{app, listing, onto, record, Two, LIB};
    use super::super::{judge, Verdict};
    use super::*;
    use crate::git::git_vcs;
    use crate::vcs::{BackupName, CommitId, RemoteHandle};

    const ADDED: &str = "github/acme/added";

    fn planned_with(two: &Two, remote_deletes: &RemoteDeletes) -> (Removal, Facts) {
        let vcs = git_vcs();
        let (primary, root) = (two.at_primary(), RootAt(two.feat()));
        let name = |of: &str| BranchName::parse(vcs.as_ref(), of).unwrap();
        let project = app();
        let asked = Asked {
            vcs: vcs.as_ref(),
            primary: &primary,
            project: &project,
            workweave: Some(&root),
            feature: Some((name("app--feat"), name("main"))),
            remote_deletes,
            goes_as_fetched: false,
            answered: None,
        };
        let views = Views::new();
        let plan = Removal::planned(&views, &asked).unwrap();
        let facts = plan.facts(&views, &asked);
        (plan, facts)
    }

    fn planned(two: &Two) -> (Removal, Facts) {
        planned_with(two, &RemoteDeletes::default())
    }

    fn a_whole_plan() -> Removal {
        let place = |of: &str| PathBuf::from("/w").join(of);
        let store = StoreAt(place("app/.git"));
        let branch = RawRefName::new("feat");
        let at = RemoteTipAt {
            branch: RemoteBranchAt {
                store: store.clone(),
                remote: RemoteHandle::new("origin"),
                branch: branch.clone(),
            },
            tip: CommitId::parse(&"1".repeat(40)).unwrap(),
        };
        Removal {
            root: Some(RootAt(place("feat"))),
            checkouts: vec![CheckoutGoes {
                at: CheckoutAt(place("feat/app")),
                of: store.clone(),
            }],
            entries: [("scratch".to_owned(), RootEntry::Disposable)].into(),
            leaving: Leaving::default(),
            clones: Vec::new(),
            homes: Vec::new(),
            declared: BTreeMap::new(),
            gone_at_remotes: BTreeSet::new(),
            branches: vec![BranchGoes {
                at: BranchAt {
                    store: store.clone(),
                    branch: branch.clone(),
                },
                lands_into: Vec::new(),
            }],
            at_remotes: vec![RemoteGoes {
                at,
                lands_into: Vec::new(),
                is_named: false,
            }],
            rebased: vec![RefAt::RestorePoint {
                store,
                name: BackupName::new("one"),
                mark: Some(RestorePointMark::Rebased),
            }],
            records: vec![RecordAt::Branch {
                project: CheckoutAt(place("projects/app")),
                name: branch,
            }],
            notes: vec![place("index")],
        }
    }

    #[test]
    fn each_part_of_a_plan_has_a_line_and_the_word_said_of_it_covers_it() {
        let mut plan = a_whole_plan();
        let lines: Vec<String> = plan
            .changes()
            .iter()
            .map(|c| c.thing().to_string())
            .collect();
        let told = |of: &str| lines.iter().filter(|line| line.contains(of)).count();
        let parts = [
            "feat/app",
            "scratch",
            "branch feat in",
            "origin/feat",
            "one",
            "record",
            "index",
        ];
        assert_eq!(lines.len(), parts.len(), "{lines:?}");
        for part in parts {
            assert!(told(part) > 0, "no line for {part}: {lines:?}");
        }

        let mut facts = Facts::default();
        let inside = CheckoutAt(PathBuf::from("/w/feat/app/nest"));
        let found = Inside {
            store: StoreAt(inside.0.join(".git")),
            store_is_inside: true,
            submodule: false,
            work: WorkInside::Possible,
        };
        let found = RepositoriesInside([(inside.clone(), found)].into());
        facts
            .inside
            .read(Folder(PathBuf::from("/w/feat/app")), found);
        let say = |set: fn(&mut Said), plan: &Removal| {
            let mut said = Said::default();
            set(&mut said);
            plan.words(&said, &facts)
        };
        assert_eq!(say(|_| {}, &plan), Words::default());
        let its_checkout = BTreeSet::from([CheckoutAt(PathBuf::from("/w/feat/app"))]);
        let its_record = RecordAt::Checkout(CheckoutAt(PathBuf::from("/w/feat/app")));
        let edits = Words {
            edits_in: its_checkout.clone(),
            records: BTreeSet::from([its_record]),
            ..Words::default()
        };
        assert_eq!(say(|said| said.edits = true, &plan), edits);
        let mut commits = Words {
            commits_on_no_branch_in: its_checkout,
            refs: BTreeSet::from([RefAt::Branch(plan.branches[0].at.clone())]),
            ..Words::default()
        };
        assert_eq!(say(|said| said.commits = true, &plan), commits);
        plan.at_remotes[0].is_named = true;
        commits.remote_tips = BTreeSet::from([plan.at_remotes[0].at.clone()]);
        assert_eq!(say(|said| said.commits = true, &plan), commits);
        let repositories = Words {
            repositories_inside: BTreeSet::from([inside]),
            ..Words::default()
        };
        assert_eq!(
            say(|said| said.repositories_inside = true, &plan),
            repositories
        );
        let entries = say(|said| said.entries = true, &plan);
        assert_eq!(entries.entries.len(), 1);
    }

    /// The branches of `plan`, each with the folder of its clone and where it
    /// lands.
    fn branches(plan: &Removal, two: &Two) -> Vec<(String, Vec<RawRefName>)> {
        let primary = crate::path_spelling::CanonicalPath::of(&two.primary()).into_path_buf();
        let told = plan.branches.iter().map(|goes| {
            assert_eq!(goes.at.branch, RawRefName::new("app--feat"));
            let clone = goes.at.store.0.parent().unwrap();
            let clone = clone.strip_prefix(&primary).unwrap();
            (
                crate::path_spelling::weave_relative(clone),
                goes.lands_into.clone(),
            )
        });
        told.collect()
    }

    #[test]
    fn a_workweave_goes_with_its_checkouts_its_entries_its_branches_and_its_record() {
        let two = Two::new();
        record(
            &two,
            &[
                ("app--feat", &onto("main")),
                ("main", "mode = \"declared\"\n"),
            ],
        );
        write(&two.feat(), "scratch/log", "log\n");
        let added = two.primary().join(ADDED);
        std::fs::create_dir_all(&added).unwrap();
        git(&added, &["init", "-q", "--initial-branch=trunk"]);
        commit(&added, "a", "a\n");
        let at = two.feat().join(ADDED);
        let add = [
            "worktree",
            "add",
            "-q",
            "-b",
            "app--feat",
            at.to_str().unwrap(),
        ];
        git(&added, &add);
        let seats = two.feat().join("projects/app");
        let of_the_added = listing(ADDED, "").replace("\"main\"", "\"trunk\"");
        let both = format!("{}{of_the_added}", listing(LIB, ""));
        commit(&seats, "rwv.toml", &both);

        let (plan, facts) = planned(&two);
        let checkouts: Vec<PathBuf> = plan.checkouts.iter().map(|c| c.at.0.clone()).collect();
        let places = [ADDED, LIB, "projects/app"].map(|place| two.feat().join(place));
        assert_eq!(checkouts, places);
        assert!(plan.entries.contains_key("scratch"));
        let into = |of: &str, target: &str| (of.to_owned(), vec![RawRefName::new(target)]);
        let expected = [
            into("projects/app", "main"),
            into(ADDED, "trunk"),
            into(LIB, "main"),
        ];
        assert_eq!(branches(&plan, &two), expected);
        assert_eq!(plan.records.len(), 1);
        assert_eq!((plan.at_remotes.len(), plan.rebased.len()), (0, 0));
        let verdicts = judge(&facts, &plan.changes(), &Words::default());
        let unread = |verdict: &Verdict| match verdict {
            Verdict::Unknown(why) => Some(format!("{why:?}")),
            Verdict::Held { unknown, .. } if !unknown.is_empty() => Some(format!("{unknown:?}")),
            _ => None,
        };
        let unread: Vec<String> = verdicts.iter().filter_map(unread).collect();
        assert_eq!(unread, [""; 0]);
    }

    #[test]
    fn a_branch_goes_at_a_remote_where_that_was_asked_for_and_its_record_with_the_last_copy() {
        let two = Two::new();
        record(&two, &[("app--feat", &onto("main"))]);
        let project = two.primary().join("projects/app");
        git(
            &project,
            &["config", "remote.origin.url", "https://example.invalid/x"],
        );
        git(
            &project,
            &["update-ref", "refs/remotes/origin/app--feat", "app--feat"],
        );
        let (stays, _) = planned(&two);
        assert_eq!((stays.at_remotes.len(), stays.records.len()), (0, 0));
        let asked_for = RemoteDeletes {
            landed: true,
            ..RemoteDeletes::default()
        };
        let (goes, _) = planned_with(&two, &asked_for);
        assert_eq!((goes.at_remotes.len(), goes.records.len()), (1, 1));
    }

    #[test]
    fn what_tools_write_is_declared_by_the_list_of_the_weave_and_by_that_of_the_workweave() {
        let two = Two::new();
        let says = |root: PathBuf, integrations: &str| {
            let project = root.join("projects/app");
            commit(&project, "rwv.toml", &listing(LIB, integrations));
        };
        let is = |name: &str, on: bool| format!("[integrations.{name}]\nenabled = {on}\n");
        let [cargo, npm, uv] = ["cargo-workspace", "npm-workspaces", "uv-workspace"];
        let pnpm = is("pnpm-workspaces", false);
        says(
            two.primary(),
            &[is(cargo, true), is(npm, false), is(uv, false), pnpm.clone()].concat(),
        );
        says(
            two.feat(),
            &[is(cargo, false), is(npm, true), is(uv, false), pnpm].concat(),
        );
        let (primary, feat, project) = (two.at_primary(), RootAt(two.feat()), app());
        let (vcs, nothing) = (git_vcs(), RemoteDeletes::default());
        let of = |workweave| {
            let asked = Asked {
                vcs: vcs.as_ref(),
                primary: &primary,
                project: &project,
                workweave,
                feature: None,
                remote_deletes: &nothing,
                goes_as_fetched: false,
                answered: None,
            };
            Vec::from_iter(asked.tool_outputs())
        };
        assert_eq!(of(None), ["target"]);
        assert_eq!(of(Some(&feat)), ["node_modules", "target"]);
    }

    #[test]
    fn beside_the_checkouts_one_linked_to_a_clone_of_the_weave_is_a_checkout_and_no_other() {
        let two = Two::new();
        let declares = "[workweave]\ndisposable = [\"scratch\"]\n";
        let seats = two.feat().join("projects/app");
        commit(&seats, "rwv.toml", &listing(LIB, declares));
        let elsewhere = two.primary().with_file_name("elsewhere");
        let clones = ["scratch/some/clone", "github/acme/clone"].map(|at| two.feat().join(at));
        for clone in clones.iter().chain([&elsewhere]) {
            std::fs::create_dir_all(clone).unwrap();
            git(clone, &["init", "-q", "--initial-branch=main"]);
            commit(clone, "a", "a\n");
        }
        let linked = |of: &Path, name: &str| {
            let at = two.feat().join("github/acme").join(name);
            let add = ["worktree", "add", "-q", "--detach", at.to_str().unwrap()];
            git(of, &add);
            at
        };
        let ours = linked(&two.lib(), "second");
        let theirs = linked(&elsewhere, "theirs");
        let broken = two.feat().join("github/acme/broken");
        std::fs::create_dir_all(&broken).unwrap();
        write(&broken, ".git", "gitdir: /nowhere\n");

        let (plan, facts) = planned(&two);
        let checkouts: Vec<PathBuf> = plan.checkouts.iter().map(|c| c.at.0.clone()).collect();
        let places = [two.feat().join(LIB), ours, two.feat().join("projects/app")];
        assert_eq!(checkouts, places);
        assert!(is_same_place(
            &plan.checkouts[1].of.0,
            &two.lib().join(".git")
        ));
        let told = |of: &str| {
            let folder = Folder(two.feat().join(of));
            let inside = &facts.inside.of(&folder).unwrap().0;
            inside.keys().map(|at| at.0.clone()).collect::<Vec<_>>()
        };
        assert!(plan.entries.contains_key("scratch"));
        assert_eq!(told("scratch"), [clones[0].clone()]);
        for (name, at) in [("clone", &clones[1]), ("theirs", &theirs)] {
            let name = format!("github/acme/{name}");
            assert!(plan.entries.contains_key(&name), "{:?}", plan.entries);
            assert_eq!(told(&name), std::slice::from_ref(at));
        }
    }

    #[test]
    fn a_projects_branch_is_told_with_those_of_its_members() {
        let two = Two::new();
        let (plan, facts) = planned(&two);
        let of_its_members = |goes: &BranchGoes| {
            let at = RefAt::Branch(goes.at.clone());
            facts.on_ref.of(&at).unwrap().of_its_members.clone()
        };
        let [project, member] = &plan.branches[..] else {
            panic!("{:?}", plan.branches)
        };
        assert_eq!(of_its_members(project), std::slice::from_ref(&member.at));
        assert_eq!(of_its_members(member), []);
    }

    #[test]
    fn no_remote_is_asked_about_a_clone_nobody_worked_in_or_one_in_a_checkouts_place() {
        let two = Two::new();
        let app = two.feat().join(LIB);
        for (nest, works) in [("fetched", false), ("worked", true)] {
            let from = two.lib();
            let (from, nest) = (from.to_str().unwrap(), app.join(nest));
            git(&two.feat(), &["clone", "-q", from, nest.to_str().unwrap()]);
            git(
                &nest,
                &["config", "remote.origin.url", "ssh://127.0.0.1:1/x"],
            );
            if works {
                commit(&nest, "mine", "mine\n");
            }
        }
        let home = two.feat().join(LIB);
        let beside = two.feat().join("github/acme/moved");
        std::fs::rename(&home, &beside).unwrap();
        git(
            &two.feat(),
            &["clone", "-q", two.lib().to_str().unwrap(), LIB],
        );
        let away = ["config", "remote.origin.url", "ssh://127.0.0.1:1/x"];
        git(&home, &away);
        commit(&home, "mine", "mine\n");
        let (_, facts) = planned(&two);
        let state = facts.state.of(&CheckoutAt(home.clone())).unwrap();
        assert!(matches!(&state.stands, Stands::CloneInstead { .. }));
        let asked: BTreeSet<&StoreAt> = facts.at_remote.asked().map(|at| &at.store).collect();
        let worked = beside.join("worked/.git");
        let asked: Vec<bool> = asked
            .iter()
            .map(|store| is_same_place(&store.0, &worked))
            .collect();
        assert_eq!(asked, [true]);
    }
}
