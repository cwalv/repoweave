//! What is asked before a member's pin is taken from where the member stands.

use super::change::{
    Change, CheckoutAt, CheckoutDeed, PathAt, Region, RegionAt, RegionDeed, RootAt, StoreAt, Words,
};
use super::facts::{Facts, Folder, WhyUnread, Written};
use super::parts::ProjectFiles;
use super::readers::{checkout_state, texts, Belongs};
use super::removal::store_at;
use super::{judge, weave, Doubt, Hold, Verdict};
use crate::manifest::{LockFile, Manifest, ProjectName, RepoPath};
use crate::path_spelling::CanonicalPath;
use crate::vcs::{CommitId, Vcs};
use crate::workspace::WorkspaceSession;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Whose a pin is that the lock on disk has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Whose {
    Rwvs,
    /// A person set it.
    Persons,
    /// With why.
    NobodyCanSay(String),
}

impl Whose {
    /// Who set a pin that `rwv lock` leaves; `None` for one it moves.
    pub(crate) fn set_by(&self) -> Option<String> {
        match self {
            Self::Rwvs => None,
            Self::Persons => Some("name".to_owned()),
            Self::NobodyCanSay(why) => Some(format!("nobody can say: {why}")),
        }
    }

    /// Why `rwv lock` leaves the pin; `None` for one it moves.
    pub(crate) fn why_left(&self) -> Option<String> {
        match self {
            Self::Rwvs => None,
            Self::Persons => Some("set by name".to_owned()),
            Self::NobodyCanSay(why) => Some(format!("nobody can say who set it: {why}")),
        }
    }
}

/// Whose the pins are that the lock in one workspace has. They are looked up
/// the first time one is asked for, and not again.
pub(crate) struct WhosePins<'a> {
    /// `None` where no workspace has the branch checked out whose lock it is.
    workspace: Option<&'a Path>,
    project: &'a ProjectName,
    manifest: &'a Manifest,
    each: OnceCell<Result<BTreeMap<RepoPath, Whose>, String>>,
}

impl<'a> WhosePins<'a> {
    pub(crate) fn of(
        workspace: Option<&'a Path>,
        project: &'a ProjectName,
        manifest: &'a Manifest,
    ) -> Self {
        Self {
            workspace,
            project,
            manifest,
            each: OnceCell::new(),
        }
    }

    pub(crate) fn workspace(&self) -> Option<&'a Path> {
        self.workspace
    }

    pub(crate) fn whose(&self, member: &RepoPath) -> Whose {
        match self.each.get_or_init(|| self.look()) {
            Ok(each) => each.get(member).cloned().unwrap_or_else(|| {
                Whose::NobodyCanSay("it was not asked of this member".to_owned())
            }),
            Err(why) => Whose::NobodyCanSay(why.clone()),
        }
    }

    fn look(&self) -> Result<BTreeMap<RepoPath, Whose>, String> {
        let workspace = self
            .workspace
            .ok_or("its branch is not checked out here".to_owned())?;
        let vcs = crate::vcs::project_vcs();
        let session = WorkspaceSession::new(workspace);
        let manifest = self.manifest;
        let files = ProjectFiles::new(vcs.as_ref(), &session, self.project, manifest, manifest);
        let mut pins = Pins::of(vcs.as_ref(), files, workspace, None, []);
        let each = pins.each(manifest.iter_repo_paths());
        each.map_err(|e| format!("{e:#}"))
    }
}

pub(crate) struct Pins<'a> {
    files: ProjectFiles<'a>,
    root: RootAt,
    /// Where the members' own clones are, for a workweave.
    primary: Option<&'a Path>,
    facts: Facts,
    words: Words,
}

impl<'a> Pins<'a> {
    /// `named` are the members whose pins the person gave to this verb.
    pub(crate) fn of<'m>(
        vcs: &dyn Vcs,
        files: ProjectFiles<'a>,
        root: &Path,
        primary: Option<&'a Path>,
        named: impl IntoIterator<Item = &'m RepoPath>,
    ) -> Self {
        let (at, root) = (files.at().clone(), RootAt(root.to_path_buf()));
        let folder = Folder(at.0.clone());
        let lock = Written::File(PathAt::new(&at, LockFile::FILE_NAME));
        let mut facts = Facts::default();
        facts
            .leads
            .take(folder.clone(), weave::leads(&folder, &root));
        let read = texts(vcs, &at, None, &BTreeSet::new(), Some(&files));
        facts.texts.take(at, read);
        facts
            .would_write
            .take(lock.clone(), files.would_write(&lock));
        facts.last_wrote.take(lock.clone(), files.last_wrote(&lock));
        let mut pins = Self {
            files,
            root,
            primary,
            facts,
            words: Words::default(),
        };
        pins.words.regions = named.into_iter().map(|m| pins.pin_of(m)).collect();
        pins
    }

    fn pin_of(&self, member: &RepoPath) -> RegionAt {
        RegionAt {
            file: PathAt::new(self.files.at(), LockFile::FILE_NAME),
            region: Region::Pin(member.clone()),
        }
    }

    /// Whose the pin of each of `members` is, which have one.
    pub(crate) fn each<'m>(
        &mut self,
        members: impl IntoIterator<Item = &'m RepoPath>,
    ) -> anyhow::Result<BTreeMap<RepoPath, Whose>> {
        let members: BTreeSet<&RepoPath> = members.into_iter().collect();
        let each = members.into_iter();
        each.map(|member| Ok((member.clone(), self.whose(member)?)))
            .collect()
    }

    fn whose(&mut self, member: &RepoPath) -> anyhow::Result<Whose> {
        let pin = self.pin_of(member);
        let of = Written::Region(pin.clone());
        let last = self.files.last_wrote(&of);
        self.facts.last_wrote.take(of, last);
        match self.one(Change::Region(pin, RegionDeed::WritesOver)) {
            Verdict::Held { by, .. } if by.iter().any(|by| matches!(by, Hold::PlaceOf(_))) => {
                Err(crate::untokened!(
                    Owed,
                    "{member}: the project's folder leads to one of another workspace, whose lock \
                     is not this one's to write"
                ))
            }
            Verdict::Held { .. } => Ok(Whose::Persons),
            Verdict::Unknown(unknown) => Ok(Whose::NobodyCanSay(doubts(&unknown))),
            _ => Ok(Whose::Rwvs),
        }
    }

    /// Whether the commit that `dir` stands on may be the pin of `member`, whose
    /// place it is.
    pub(crate) fn taken_from(&mut self, vcs: &dyn Vcs, member: &RepoPath, dir: &Path) -> Verdict {
        let clone = self.primary.map(|primary| primary.join(member.as_path()));
        let (at, belongs) = match clone {
            Some(clone) if clone != dir => {
                let store = store_at(vcs, &clone).ok().flatten();
                let store = store.unwrap_or(StoreAt(clone));
                (dir.to_path_buf(), Belongs::LinkedTo(store))
            }
            _ => (CanonicalPath::of(dir).into_path_buf(), Belongs::Clone),
        };
        let at = CheckoutAt(at);
        let state = checkout_state(vcs, &at, &self.root, &belongs);
        self.facts.state.take(at.clone(), state);
        self.one(Change::Checkout(at, CheckoutDeed::CommitTaken))
    }

    fn one(&self, change: Change) -> Verdict {
        let mut verdicts = judge(&self.facts, &[change], &self.words);
        verdicts.pop().expect("one verdict for one change")
    }

    /// Whether the weave's own clone of `member` is known to lack `commit`.
    pub(crate) fn lacked_by_its_clone(
        &self,
        vcs: &dyn Vcs,
        member: &RepoPath,
        commit: &CommitId,
    ) -> bool {
        let clone = self.primary.map(|primary| primary.join(member.as_path()));
        let store = clone.and_then(|clone| store_at(vcs, &clone).ok().flatten());
        let held = store.map(|store| {
            let commit = std::slice::from_ref(commit);
            vcs.untouched().held(&store, commit)
        });
        held.is_some_and(|held| held.is_ok_and(|held| held.is_empty()))
    }
}

/// Why nobody can say, in words.
pub(crate) fn doubts(unknown: &[Doubt]) -> String {
    let why = unknown.iter().map(|doubt| match doubt {
        Doubt::Unread(unread) => match &unread.why {
            WhyUnread::CouldNotRead(why) => why.clone(),
            _ => unread.of.clone(),
        },
        Doubt::NotListed(thing) => thing.to_string(),
    });
    why.collect::<Vec<_>>().join("; ")
}
