//! The file that says what is being written: one per run, the whole plan in it
//! before the first change, gone once the run has ended. Then the store the
//! run belongs to keeps its text, for as long as the VCS keeps the log it's in.

use super::checkouts::OnDisk;
use super::disk::FileSeen;
use super::lays::laid_by;
use super::{Became, Way};
use crate::address;
use crate::plan::afterwards::{Act, AtRemote, Does, Hook, HookCall, Sent, Tool};
use crate::plan::bits::OfBits;
use crate::plan::clones::{Is, OfClone};
use crate::plan::linked::OfLinked;
use crate::plan::part::{FileThen, OfPart, PartAt};
use crate::plan::records::OfRecord;
use crate::plan::region::EitherOf;
use crate::plan::{Between, Bytes, Change, Content, FileAt, OfCheckout, OfFile};
use crate::state_file::OwnFile;
use crate::tree_path::TreePath;
use crate::vcs::{
    AllInIt, BackupName, CommitId, HeldBy, Linked, LinkedAt, OnCommit, Place, Process, RawRefName,
    RemoteHandle, RestorePointMark, Start, Stop, StoreSeen, ToKeep, Which, Work, WriteBit,
};
use crate::whose::change::{BranchAt, CheckoutAt, EntryAt, PathAt, RefAt};
use crate::whose::change::{ConfigAt, LineAt, Region, RegionAt, RemoteBranchAt, RootAt, StoreAt};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// It goes up where what an entry already says comes to mean something else, or
/// a struct in it gets another field. A kind of change is added without that: a
/// release that doesn't know the kind can't read an entry that holds one, and
/// says so.
pub(crate) const VERSION: u32 = 1;

pub(crate) const DIR: &str = ".rwv-entries";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub(crate) head: Head,
    pub(crate) args: Vec<String>,
    /// The store that keeps the entry once it has ended, `None` where the run
    /// changes nothing in one. Then this file alone says that it has.
    pub(crate) kept_in: Option<PathBuf>,
    #[serde(with = "spelled")]
    pub(crate) changes: Vec<Change>,
    /// Of each checkout among them, in their order.
    pub(super) on_disk: Vec<OnDisk>,
    /// For a person reading it, as the plan printed them.
    pub(crate) left: Vec<String>,
    /// In the file of one that has ended, those of them that aren't done.
    #[serde(with = "spelled_acts")]
    pub(crate) afterwards: Vec<Act>,
    /// The run whose command goes on with this one, which is through once this
    /// one has gone on.
    pub(super) goes_on_from: Option<String>,
    pub(super) git: Vec<HeldByGit>,
    /// The person stopped it, or its plan wants it so where it's cut short: whoever
    /// finds it takes it back, and never goes on.
    pub(super) called_off: bool,
    /// In the text its store keeps, and in the file of one that no store is to keep
    /// or that has something to do afterwards: a run whose entry is kept has ended,
    /// whatever became of the file.
    pub(super) ended: Option<How>,
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct How {
    pub(super) way: Way,
    /// What closed the way on, where it went back.
    pub(super) why: Vec<String>,
    /// Of each piece of the changes, in their order.
    pub(super) became: Vec<Became>,
    /// Branches of others that stand on a commit this took a ref back from.
    pub(super) others_on_it: Vec<String>,
}

/// What an entry's file begins with. Its shape is the one thing no version may
/// change: by it a release judges the entries of every other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Head {
    pub(crate) version: u32,
    /// The rwv release that wrote it.
    pub(crate) release: String,
    pub(crate) id: String,
    pub(crate) created_ms: u64,
    /// The entry this one takes back.
    pub(crate) takes_back: Option<String>,
    /// The root of the weave it was written for. In the file the paths below
    /// it are written from there, so a weave that was moved finds its entries
    /// whole, and one that was copied has them speak of the copy.
    pub(crate) root: PathBuf,
    pub(crate) needs: Needs,
    pub(crate) verb: String,
    pub(crate) who: Who,
}

impl Head {
    fn with_paths(mut self, spelled: &dyn Fn(PathBuf) -> PathBuf) -> Self {
        self.who.workspace = spelled(self.who.workspace);
        self.needs.stores = self.needs.stores.into_iter().map(spelled).collect();
        self
    }

    /// What ran, as a person is told of it: the command, when and where.
    pub(crate) fn run(&self) -> String {
        self.run_as(&self.verb)
    }

    fn run_as(&self, typed: &str) -> String {
        format!(
            "`rwv {typed}` of {} in {}",
            when(self.created_ms, now_ms()),
            self.who.workspace.display()
        )
    }

    /// Whether `at` is no place of the weave at `root`: it lies outside it,
    /// and the entry was written for another.
    pub(super) fn is_elsewhere(&self, at: &Path, root: &Path) -> bool {
        self.root != root && at.strip_prefix(root).is_err()
    }

    /// Where `at` was when the entry was written, of the weave that is at `root` now.
    pub(super) fn stood_at(&self, at: &Path, root: &Path) -> PathBuf {
        match at.strip_prefix(root) {
            Ok(below) => self.root.join(below),
            Err(_) => at.to_path_buf(),
        }
    }
}

/// What nobody else may write in until the entry has ended.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Needs {
    /// The files of the weave that are in no store.
    pub(crate) weave: bool,
    pub(crate) stores: BTreeSet<PathBuf>,
}

impl Needs {
    pub(crate) fn meet(&self, other: &Needs) -> bool {
        (self.weave && other.weave) || !self.stores.is_disjoint(&other.stores)
    }

    /// In a store, or in the weave's own files.
    pub(crate) fn needs(&mut self, store: Option<&StoreAt>) {
        match store {
            Some(store) => drop(self.stores.insert(store.0.clone())),
            None => self.weave = true,
        }
    }

    pub(crate) fn add(&mut self, other: &Needs) {
        self.weave |= other.weave;
        self.stores.extend(other.stores.iter().cloned());
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Who {
    pub(crate) workspace: PathBuf,
    pub(crate) host: String,
    pub(crate) pid: u32,
}

/// A process of git's that had refs locked when the entry was written, with
/// the files it made for that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HeldByGit {
    pub(super) process: Process,
    pub(super) files: Vec<FileSeen>,
}

/// What several have at once is spelled as if each had its own.
pub(super) mod shared {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::sync::Arc;

    pub(crate) fn serialize<T: Serialize, S: Serializer>(
        it: &Arc<T>,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        T::serialize(it, to)
    }

    pub(crate) fn deserialize<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
        from: D,
    ) -> Result<Arc<T>, D::Error> {
        T::deserialize(from).map(Arc::new)
    }
}

/// A change as the file spells it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "kebab-case")]
enum Spelled {
    Branch {
        store: PathBuf,
        branch: RawRefName,
        from: Option<CommitId>,
        to: Option<CommitId>,
    },
    Tag {
        store: PathBuf,
        tag: RawRefName,
        from: Option<CommitId>,
        to: Option<CommitId>,
    },
    RemoteBranch {
        store: PathBuf,
        remote: String,
        branch: RawRefName,
        from: Option<CommitId>,
        to: Option<CommitId>,
    },
    RestorePoint {
        store: PathBuf,
        name: String,
        mark: Option<RestorePointMark>,
        from: Option<CommitId>,
        to: Option<CommitId>,
    },
    OtherRef {
        store: PathBuf,
        name: String,
        from: Option<CommitId>,
        to: Option<CommitId>,
    },
    File {
        at: SpelledAt,
        from: Option<Content>,
        to: Option<Content>,
        mode: Option<u32>,
        makes: Vec<PathBuf>,
        folders: Option<usize>,
    },
    Checkout {
        checkout: PathBuf,
        store: PathBuf,
        from: OnCommit,
        to: OnCommit,
        #[serde(with = "shared")]
        paths: Arc<BTreeMap<TreePath, [Place; 2]>>,
        bit: WriteBit,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ends: Option<Stop>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        others: BTreeMap<PathBuf, RawRefName>,
    },
    Config {
        store: PathBuf,
        key: String,
        from: Vec<Bytes>,
        to: Vec<Bytes>,
        file: FileThen,
    },
    Excluded {
        store: PathBuf,
        line: String,
        from: Vec<Bytes>,
        to: Vec<Bytes>,
        file: FileThen,
    },
    Region {
        checkout: PathBuf,
        path: TreePath,
        region: Region,
        from: Vec<Bytes>,
        to: Vec<Bytes>,
        file: FileThen,
    },
    Clone {
        which: Option<StoreSeen>,
        from: Option<PathBuf>,
        to: Option<PathBuf>,
        store: Option<PathBuf>,
        /// Of a folder that is no repository.
        held_by: Option<HeldBy>,
        waits: Option<PathBuf>,
        holds: Option<AllInIt>,
        linked: Vec<Linked>,
        makes: Vec<PathBuf>,
        folders: Option<usize>,
        leaves: usize,
    },
    LinkedCheckout {
        checkout: PathBuf,
        store: PathBuf,
        waits_in: Option<PathBuf>,
        from: Option<OnCommit>,
        to: Option<OnCommit>,
        bit: WriteBit,
        submodules: bool,
        makes: Vec<PathBuf>,
        folders: Option<usize>,
        which: Option<Which>,
        holds: Option<AllInIt>,
        gone: Option<String>,
        kept: Option<ToKeep>,
    },
    GoneRecord {
        checkout: PathBuf,
        store: PathBuf,
        record: String,
        makes: Vec<PathBuf>,
        holds: AllInIt,
        kept: Option<ToKeep>,
    },
    WriteBits {
        checkout: PathBuf,
        store: PathBuf,
        from: WriteBit,
        to: WriteBit,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum SpelledAt {
    Own(OwnFile),
    AtRoot { root: PathBuf, name: String },
    InCheckout { checkout: PathBuf, path: TreePath },
}

impl From<FileAt> for SpelledAt {
    fn from(at: FileAt) -> Self {
        match at {
            FileAt::Own(at) => Self::Own(at),
            FileAt::AtRoot(EntryAt { root, name }) => Self::AtRoot { root: root.0, name },
            FileAt::InCheckout(PathAt { checkout, path }) => Self::InCheckout {
                checkout: checkout.0,
                path,
            },
        }
    }
}

impl From<SpelledAt> for FileAt {
    fn from(at: SpelledAt) -> Self {
        match at {
            SpelledAt::Own(at) => Self::Own(at),
            SpelledAt::AtRoot { root, name } => Self::AtRoot(EntryAt {
                root: RootAt(root),
                name,
            }),
            SpelledAt::InCheckout { checkout, path } => Self::InCheckout(PathAt {
                checkout: CheckoutAt(checkout),
                path,
            }),
        }
    }
}

impl From<Change> for Spelled {
    fn from(change: Change) -> Self {
        let it = match change {
            Change::File(OfFile {
                sides,
                mode,
                makes,
                folders,
            }) => {
                return Self::File {
                    at: sides.at.into(),
                    from: sides.from,
                    to: sides.to,
                    mode,
                    makes,
                    folders,
                }
            }
            Change::Checkout(OfCheckout {
                at,
                head,
                paths,
                bit,
                ends,
                others,
            }) => {
                return Self::Checkout {
                    checkout: at.0,
                    store: head.at.0,
                    from: head.from,
                    to: head.to,
                    paths,
                    bit,
                    ends,
                    others: others.into_iter().map(|(at, on)| (at.0, on)).collect(),
                };
            }
            Change::Part(OfPart { sides, file }) => {
                let (from, to) = (sides.from, sides.to);
                return match sides.at {
                    PartAt::Config(ConfigAt { store, key }) => Self::Config {
                        store: store.0,
                        key,
                        from,
                        to,
                        file,
                    },
                    PartAt::Excluded(LineAt { store, line }) => Self::Excluded {
                        store: store.0,
                        line,
                        from,
                        to,
                        file,
                    },
                    PartAt::Region(it) => Self::Region {
                        checkout: it.at.file.checkout.0,
                        path: it.at.file.path,
                        region: it.at.region,
                        from,
                        to,
                        file,
                    },
                };
            }
            Change::Clone(it) => {
                let OfClone {
                    sides,
                    is,
                    waits,
                    holds,
                    linked,
                    makes,
                    folders,
                    leaves,
                } = it;
                let (store, held_by) = match is {
                    Is::Clone => (None, None),
                    Is::CheckoutOf(store) => (Some(store.0), None),
                    Is::AtRoot(held_by) => (None, Some(held_by)),
                };
                return Self::Clone {
                    which: sides.at,
                    from: sides.from.map(|at| at.0),
                    to: sides.to.map(|at| at.0),
                    store,
                    held_by,
                    waits,
                    holds,
                    linked,
                    makes,
                    folders,
                    leaves,
                };
            }
            Change::Linked(it) => {
                let OfLinked {
                    sides,
                    store,
                    waits_in,
                    bit,
                    submodules,
                    makes,
                    folders,
                    which,
                    holds,
                    gone,
                    kept,
                } = it;
                return Self::LinkedCheckout {
                    checkout: sides.at.0,
                    store: store.0,
                    waits_in: waits_in.map(|store| store.0),
                    from: sides.from,
                    to: sides.to,
                    bit,
                    submodules,
                    makes,
                    folders,
                    which,
                    holds,
                    gone,
                    kept,
                };
            }
            Change::Record(it) => {
                return Self::GoneRecord {
                    checkout: it.at.0,
                    store: it.store.0,
                    record: it.id,
                    makes: it.makes,
                    holds: it.holds,
                    kept: it.kept,
                };
            }
            Change::Bits(it) => {
                return Self::WriteBits {
                    checkout: it.sides.at.0,
                    store: it.store.0,
                    from: it.sides.from,
                    to: it.sides.to,
                };
            }
            Change::Ref(it) => it,
        };
        let (from, to) = (it.from, it.to);
        match it.at {
            RefAt::Branch(BranchAt { store, branch }) => Self::Branch {
                store: store.0,
                branch,
                from,
                to,
            },
            RefAt::Head { .. } => unreachable!("a HEAD moves with its checkout"),
            RefAt::Tag { store, tag } => Self::Tag {
                store: store.0,
                tag,
                from,
                to,
            },
            RefAt::RemoteCopy(at) => Self::RemoteBranch {
                store: at.store.0,
                remote: at.remote.name().to_owned(),
                branch: at.branch,
                from,
                to,
            },
            RefAt::RestorePoint { store, name, mark } => Self::RestorePoint {
                store: store.0,
                name: name.as_str().to_owned(),
                mark,
                from,
                to,
            },
            RefAt::Other { store, spelled } => Self::OtherRef {
                store: store.0,
                name: spelled,
                from,
                to,
            },
        }
    }
}

impl From<Spelled> for Change {
    fn from(spelled: Spelled) -> Self {
        let (at, from, to) = match spelled {
            Spelled::File {
                at,
                from,
                to,
                mode,
                makes,
                folders,
            } => {
                let at = at.into();
                let sides = Between { at, from, to };
                return Self::File(OfFile {
                    sides,
                    mode,
                    makes,
                    folders,
                });
            }
            Spelled::Checkout {
                checkout,
                store,
                from,
                to,
                paths,
                bit,
                ends,
                others,
            } => {
                let at = StoreAt(store);
                let others = others.into_iter();
                return Self::Checkout(OfCheckout {
                    at: CheckoutAt(checkout),
                    head: Between { at, from, to },
                    paths,
                    bit,
                    ends,
                    others: others.map(|(at, on)| (CheckoutAt(at), on)).collect(),
                });
            }
            Spelled::Config {
                store,
                key,
                from,
                to,
                file,
            } => {
                let store = StoreAt(store);
                let at = PartAt::Config(ConfigAt { store, key });
                let sides = Between { at, from, to };
                return Self::Part(OfPart { sides, file });
            }
            Spelled::Excluded {
                store,
                line,
                from,
                to,
                file,
            } => {
                let store = StoreAt(store);
                let at = PartAt::Excluded(LineAt { store, line });
                let sides = Between { at, from, to };
                return Self::Part(OfPart { sides, file });
            }
            Spelled::Region {
                checkout,
                path,
                region,
                from,
                to,
                file,
            } => {
                let checkout = CheckoutAt(checkout);
                let of = PathAt { checkout, path };
                let at = RegionAt { file: of, region };
                let at = PartAt::Region(EitherOf::new(at, from.clone(), to.clone()));
                let sides = Between { at, from, to };
                return Self::Part(OfPart { sides, file });
            }
            Spelled::WriteBits {
                checkout,
                store,
                from,
                to,
            } => {
                let at = CheckoutAt(checkout);
                return Self::Bits(OfBits {
                    sides: Between { at, from, to },
                    store: StoreAt(store),
                });
            }
            Spelled::GoneRecord {
                checkout,
                store,
                record,
                makes,
                holds,
                kept,
            } => {
                return Self::Record(OfRecord {
                    at: CheckoutAt(checkout),
                    store: StoreAt(store),
                    id: record,
                    makes,
                    holds,
                    kept,
                });
            }
            Spelled::LinkedCheckout {
                checkout,
                store,
                waits_in,
                from,
                to,
                bit,
                submodules,
                makes,
                folders,
                which,
                holds,
                gone,
                kept,
            } => {
                let at = CheckoutAt(checkout);
                return Self::Linked(OfLinked {
                    sides: Between { at, from, to },
                    store: StoreAt(store),
                    waits_in: waits_in.map(StoreAt),
                    bit,
                    submodules,
                    makes,
                    folders,
                    which,
                    holds,
                    gone,
                    kept,
                });
            }
            Spelled::Clone {
                which,
                from,
                to,
                store,
                held_by,
                waits,
                holds,
                linked,
                makes,
                folders,
                leaves,
            } => {
                let sides = Between {
                    at: which,
                    from: from.map(CheckoutAt),
                    to: to.map(CheckoutAt),
                };
                return Self::Clone(OfClone {
                    sides,
                    is: match (store, held_by) {
                        (Some(store), _) => Is::CheckoutOf(StoreAt(store)),
                        (None, Some(held_by)) => Is::AtRoot(held_by),
                        (None, None) => Is::Clone,
                    },
                    waits,
                    holds,
                    linked,
                    makes,
                    folders,
                    leaves,
                });
            }
            Spelled::Branch {
                store,
                branch,
                from,
                to,
            } => {
                let store = StoreAt(store);
                (RefAt::Branch(BranchAt { store, branch }), from, to)
            }
            Spelled::Tag {
                store,
                tag,
                from,
                to,
            } => {
                let store = StoreAt(store);
                (RefAt::Tag { store, tag }, from, to)
            }
            Spelled::RemoteBranch {
                store,
                remote,
                branch,
                from,
                to,
            } => {
                let at = RemoteBranchAt {
                    store: StoreAt(store),
                    remote: RemoteHandle::new(remote),
                    branch,
                };
                (RefAt::RemoteCopy(at), from, to)
            }
            Spelled::RestorePoint {
                store,
                name,
                mark,
                from,
                to,
            } => {
                let (store, name) = (StoreAt(store), BackupName::new(name));
                (RefAt::RestorePoint { store, name, mark }, from, to)
            }
            Spelled::OtherRef {
                store,
                name,
                from,
                to,
            } => {
                let (store, spelled) = (StoreAt(store), name);
                (RefAt::Other { store, spelled }, from, to)
            }
        };
        Self::Ref(Between { at, from, to })
    }
}

/// An act as the file spells it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "kebab-case")]
enum SpelledAct {
    Hook {
        checkout: PathBuf,
        call: HookCall,
    },
    Tool {
        program: String,
        args: Vec<String>,
        dir: PathBuf,
        by_hand: String,
    },
    RemoteBranch {
        store: PathBuf,
        remote: String,
        branch: RawRefName,
        from: Option<CommitId>,
        to: Option<CommitId>,
        rewritten: bool,
        checkout: Option<PathBuf>,
        by_hand: String,
    },
    Start {
        checkout: PathBuf,
        store: PathBuf,
        branch: RawRefName,
        from: CommitId,
        does: Work,
        by_hand: String,
    },
    GoesOn {
        by_hand: String,
    },
}

impl From<Act> for SpelledAct {
    fn from(Act { does, by_hand }: Act) -> Self {
        match does {
            Does::Hook(Hook { at, call }) => Self::Hook {
                checkout: at.0,
                call,
            },
            Does::Tool(Tool { program, args, dir }) => Self::Tool {
                program,
                args,
                dir,
                by_hand,
            },
            Does::Remote(AtRemote {
                at,
                from,
                to,
                run_in,
            }) => Self::RemoteBranch {
                store: at.store.0,
                remote: at.remote.name().to_owned(),
                branch: at.branch,
                from,
                to: to.commit().cloned(),
                rewritten: matches!(to, Sent::Over(_)),
                checkout: run_in.map(|run_in| run_in.0),
                by_hand,
            },
            Does::Start(it) => Self::Start {
                checkout: it.at.0,
                store: it.store.0,
                branch: it.branch,
                from: it.from,
                does: it.does,
                by_hand,
            },
            Does::GoesOn => Self::GoesOn { by_hand },
        }
    }
}

impl From<SpelledAct> for Act {
    fn from(spelled: SpelledAct) -> Self {
        match spelled {
            SpelledAct::Hook { checkout, call } => Self::hook(Hook {
                at: CheckoutAt(checkout),
                call,
            }),
            SpelledAct::Tool {
                program,
                args,
                dir,
                by_hand,
            } => Self {
                does: Does::Tool(Tool { program, args, dir }),
                by_hand,
            },
            SpelledAct::RemoteBranch {
                store,
                remote,
                branch,
                from,
                to,
                rewritten,
                checkout,
                by_hand,
            } => {
                let at = RemoteBranchAt {
                    store: StoreAt(store),
                    remote: RemoteHandle::new(remote),
                    branch,
                };
                let to = match (to, rewritten) {
                    (Some(to), true) => Sent::Over(to),
                    (Some(to), false) => Sent::OnTop(to),
                    (None, _) => Sent::Gone,
                };
                Self {
                    does: Does::Remote(AtRemote {
                        at,
                        from,
                        to,
                        run_in: checkout.map(CheckoutAt),
                    }),
                    by_hand,
                }
            }
            SpelledAct::Start {
                checkout,
                store,
                branch,
                from,
                does,
                by_hand,
            } => Self {
                does: Does::Start(Start {
                    at: CheckoutAt(checkout),
                    store: StoreAt(store),
                    branch,
                    from,
                    does,
                }),
                by_hand,
            },
            SpelledAct::GoesOn { by_hand } => Self {
                does: Does::GoesOn,
                by_hand,
            },
        }
    }
}

mod spelled_acts {
    use super::{Act, SpelledAct};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<S: Serializer>(acts: &[Act], to: S) -> Result<S::Ok, S::Error> {
        let spelled: Vec<SpelledAct> = acts.iter().cloned().map(SpelledAct::from).collect();
        spelled.serialize(to)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<Act>, D::Error> {
        let spelled = Vec::<SpelledAct>::deserialize(from)?;
        Ok(spelled.into_iter().map(Act::from).collect())
    }
}

mod spelled {
    use super::{Change, Spelled};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<S: Serializer>(changes: &[Change], to: S) -> Result<S::Ok, S::Error> {
        let spelled: Vec<Spelled> = changes.iter().cloned().map(Spelled::from).collect();
        spelled.serialize(to)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<Change>, D::Error> {
        let spelled = Vec::<Spelled>::deserialize(from)?;
        Ok(spelled.into_iter().map(Change::from).collect())
    }
}

impl Entry {
    pub fn id(&self) -> &str {
        &self.head.id
    }

    pub fn verb(&self) -> &str {
        &self.head.verb
    }

    /// [`Head::run`], with its arguments.
    pub(crate) fn run(&self) -> String {
        let words = std::iter::once(&self.head.verb).chain(&self.args);
        let words: Vec<_> = words.map(|word| address::hidden(word)).collect();
        self.head.run_as(&words.join(" "))
    }

    pub fn takes_back(&self) -> Option<&str> {
        self.head.takes_back.as_deref()
    }

    pub fn changes(&self) -> &[Change] {
        &self.changes
    }

    fn has_names_of_this_disk(&self) -> Result<(), String> {
        let is_one = |path: &TreePath| match path.on_disk() {
            Ok(_) => Ok(()),
            Err(why) => Err(format!("{path}: {why}")),
        };
        for change in &self.changes {
            let file = match change {
                Change::File(it) => it.sides.at.in_its_root(),
                Change::Part(OfPart { sides, .. }) => match &sides.at {
                    PartAt::Region(it) => Some(it.at.file.clone()),
                    PartAt::Config(_) | PartAt::Excluded(_) => None,
                },
                _ => None,
            };
            file.map_or(Ok(()), |file| is_one(&file.path))?;
        }
        let mut written = self.on_disk.iter().flat_map(OnDisk::paths);
        written.try_for_each(is_one)
    }

    /// A weave that was copied has clones and checkouts of its own in the same
    /// places.
    fn tells_clones_by_place(&mut self) {
        for change in &mut self.changes {
            match change {
                Change::Clone(it) => it.sides.at = None,
                Change::Linked(it) => {
                    it.which.iter_mut().for_each(|which| which.folder = None);
                }
                _ => {}
            }
        }
    }

    fn with_paths(self, spelled: &dyn Fn(PathBuf) -> PathBuf) -> Self {
        let change = |change: Change| match change {
            Change::File(mut it) => {
                match &mut it.sides.at {
                    FileAt::Own(at) => {
                        *at = at.clone().in_folder(|at| spelled(at.to_path_buf()));
                    }
                    FileAt::AtRoot(at) => at.root.0 = spelled(std::mem::take(&mut at.root.0)),
                    FileAt::InCheckout(at) => {
                        at.checkout.0 = spelled(std::mem::take(&mut at.checkout.0));
                    }
                }
                it.makes = it.makes.into_iter().map(spelled).collect();
                Change::File(it)
            }
            Change::Checkout(mut it) => {
                it.at.0 = spelled(it.at.0);
                it.head.at = StoreAt(spelled(it.head.at.0));
                let others = it.others.into_iter();
                let others = others.map(|(at, on)| (CheckoutAt(spelled(at.0)), on));
                it.others = others.collect();
                Change::Checkout(it)
            }
            Change::Bits(mut it) => {
                it.sides.at.0 = spelled(it.sides.at.0);
                it.store.0 = spelled(it.store.0);
                Change::Bits(it)
            }
            Change::Record(mut it) => {
                it.at.0 = spelled(it.at.0);
                it.store.0 = spelled(it.store.0);
                it.makes = it.makes.into_iter().map(spelled).collect();
                Change::Record(it)
            }
            Change::Linked(mut it) => {
                it.sides.at.0 = spelled(it.sides.at.0);
                it.store.0 = spelled(it.store.0);
                it.waits_in = it.waits_in.map(|store| StoreAt(spelled(store.0)));
                it.makes = it.makes.into_iter().map(spelled).collect();
                Change::Linked(it)
            }
            Change::Part(mut it) => {
                it.sides.at = it.sides.at.in_folder(spelled);
                Change::Part(it)
            }
            Change::Clone(it) => {
                let side = |side: Option<CheckoutAt>| side.map(|at| CheckoutAt(spelled(at.0)));
                let linked = |one: Linked| match one.at {
                    LinkedAt::Inside(_) => one,
                    LinkedAt::Elsewhere(at) => Linked {
                        at: LinkedAt::Elsewhere(spelled(at)),
                        ..one
                    },
                };
                Change::Clone(OfClone {
                    sides: Between {
                        at: it.sides.at,
                        from: side(it.sides.from),
                        to: side(it.sides.to),
                    },
                    is: match it.is {
                        Is::CheckoutOf(store) => Is::CheckoutOf(StoreAt(spelled(store.0))),
                        is => is,
                    },
                    waits: it.waits.map(spelled),
                    linked: it.linked.into_iter().map(linked).collect(),
                    makes: it.makes.into_iter().map(spelled).collect(),
                    ..it
                })
            }
            Change::Ref(it) => {
                let store = StoreAt(spelled(it.at.store().0.clone()));
                Change::Ref(Between {
                    at: it.at.in_store(store),
                    ..it
                })
            }
        };
        let held = |mut held: HeldByGit| {
            for file in &mut held.files {
                file.path = spelled(std::mem::take(&mut file.path));
            }
            held
        };
        let on_disk = |mut on_disk: OnDisk| {
            on_disk.index = spelled(on_disk.index);
            on_disk
        };
        Self {
            head: self.head.with_paths(spelled),
            on_disk: self.on_disk.into_iter().map(on_disk).collect(),
            kept_in: self.kept_in.map(spelled),
            changes: self.changes.into_iter().map(change).collect(),
            afterwards: self
                .afterwards
                .into_iter()
                .map(|act| act.with_paths(spelled))
                .collect(),
            git: self.git.into_iter().map(held).collect(),
            ..self
        }
    }

    pub(super) fn text(&self, root: &Path) -> anyhow::Result<Vec<u8>> {
        let from_root = |at: PathBuf| match at.strip_prefix(root) {
            Ok(below) => below.to_path_buf(),
            Err(_) => at,
        };
        let mut bytes = serde_json::to_vec_pretty(&self.clone().with_paths(&from_root))?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

/// What a store is given to keep. It lies there where nobody looks for a secret, and
/// no removal of a file takes it away.
pub(super) struct TextToKeep(String);

impl TextToKeep {
    pub(super) fn text(&self) -> &str {
        &self.0
    }

    /// What says whose commits a store holds while `id` stands open.
    pub(super) fn held_for(id: &str) -> Self {
        Self(format!("rwv holds what {id} needs"))
    }

    pub(super) fn entry(entry: &Entry, root: &Path) -> anyhow::Result<Self> {
        let text = entry.text(root)?;
        Self::kept(serde_json::from_slice(&text)?, "")
    }

    /// Of an entry that this release can't read, after the line it begins with.
    pub(super) fn unread(value: serde_json::Value, begins: &str) -> anyhow::Result<Self> {
        Self::kept(value, begins)
    }

    fn kept(mut value: serde_json::Value, begins: &str) -> anyhow::Result<Self> {
        hide(&mut value);
        let text = serde_json::to_string_pretty(&value)?;
        Ok(Self(format!("{begins}{text}\n")))
    }
}

/// Whether a store is to keep less than all of `text`, an entry's.
pub(super) fn has_a_secret(text: &[u8]) -> bool {
    let all = serde_json::from_slice(text).unwrap_or(serde_json::Value::Null);
    let mut kept = all.clone();
    hide(&mut kept);
    kept != all
}

/// Hide the secret of every address, but in what an undo writes back as it is: the
/// text of a file, and of a region.
fn hide(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) => {
            let hidden = address::hidden(text).into_owned();
            *text = hidden;
        }
        serde_json::Value::Array(all) => all.iter_mut().for_each(hide),
        serde_json::Value::Object(all) => {
            let kind = all.get("kind").and_then(|kind| kind.as_str());
            let has_texts = matches!(kind, Some("file" | "region"));
            for (name, value) in all.iter_mut() {
                if !(has_texts && ["from", "to"].contains(&name.as_str())) {
                    hide(value);
                }
            }
        }
        _ => {}
    }
}

/// Why a file is no entry this release can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Why {
    /// The head, where that can be read.
    pub(crate) head: Option<Box<Head>>,
    /// The release that wrote it, where it says so.
    pub(crate) release: Option<String>,
    /// Whether the file could be read at all, be it no entry.
    pub(crate) was_read: bool,
    pub(crate) detail: String,
}

/// Of the weave whose entry is in `file`.
pub(crate) fn root_of(file: &Path) -> &Path {
    file.ancestors().nth(2).unwrap_or(file)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable {
    pub(crate) file: PathBuf,
    pub(crate) why: Why,
}

impl Unreadable {
    /// By which a person names it.
    pub(crate) fn id(&self) -> &str {
        let of_its_file = || self.file.file_stem().and_then(OsStr::to_str);
        let head = self.why.head.as_ref();
        head.map_or_else(|| of_its_file().unwrap_or_default(), |head| &head.id)
    }

    /// Whether it keeps others from writing in `needs`: everywhere, where not
    /// even its head can be read.
    pub(crate) fn stands_in(&self, needs: &Needs) -> bool {
        self.why
            .head
            .as_ref()
            .is_none_or(|head| head.needs.meet(needs))
    }
}

/// A time of day in UTC, with its date where that isn't `now_ms`'s.
fn when(at_ms: u64, now_ms: u64) -> String {
    let (y, mo, d, h, mi, _) = crate::op_state::unix_secs_to_ymd_hms(at_ms / 1000);
    let (ny, nmo, nd, ..) = crate::op_state::unix_secs_to_ymd_hms(now_ms / 1000);
    let date = match (y, mo, d) == (ny, nmo, nd) {
        true => String::new(),
        false => format!("{y:04}-{mo:02}-{d:02} "),
    };
    format!("{date}{h:02}:{mi:02} UTC")
}

impl Unreadable {
    fn kept_from(&self) -> String {
        match &self.why.head {
            Some(head) => {
                let stores: Vec<_> = head.needs.stores.iter().map(PathBuf::from).collect();
                super::listed_paths(&stores)
            }
            None => "this weave".to_owned(),
        }
    }

    /// What stands and why this release can't read it, without a full stop.
    pub(crate) fn unread(&self) -> String {
        let (file, detail) = (self.file.display(), &self.why.detail);
        if !self.why.was_read {
            return format!("The record of an rwv run can't be read ({file}: {detail})");
        }
        let Some(head) = &self.why.head else {
            let by = match &self.why.release {
                Some(release) => format!(". It was written by rwv {release}"),
                None => String::new(),
            };
            return format!(
                "The record of an rwv run isn't whole ({file}: {detail}), so nobody can tell \
                 what the run was at{by}"
            );
        };
        let reading = match head.version > VERSION {
            true => format!(
                "it is of version {}, which this rwv does not read",
                head.version
            ),
            false => detail.clone(),
        };
        format!(
            "{} didn't end, and this rwv can't read its record ({file}: {reading})",
            head.run()
        )
    }

    /// What stands, why this release can't read it, what it keeps, and who can
    /// end it properly: every line but the one that ends it where it stands.
    pub(crate) fn reasons(&self) -> String {
        let mut lines = vec![format!(
            "{}. Until it has ended, rwv writes nothing in {}.",
            self.unread(),
            self.kept_from()
        )];
        if !self.why.was_read {
            lines.push(
                "Once the file can be read again, the next rwv command that writes here ends the \
                 run by itself."
                    .to_owned(),
            );
        }
        if let Some(head) = &self.why.head {
            let release = &head.release;
            if head.version > VERSION {
                lines.push(format!(
                    "Upgrade rwv: rwv {release} can end it properly, by the next command that \
                     writes here."
                ));
            } else if release != env!("CARGO_PKG_VERSION") {
                lines.push(format!(
                    "rwv {release} wrote it and can end it properly: the next command that \
                     writes here, run with that version."
                ));
            }
        }
        lines.join("\n")
    }

    /// How a line that ends it where it stands begins, before its colon.
    pub(crate) fn how_to_end(&self) -> &'static str {
        let proper = self.why.head.as_ref().is_some_and(|head| {
            head.version > VERSION || head.release != env!("CARGO_PKG_VERSION")
        });
        match (&self.why.head, proper) {
            (None, _) if !self.why.was_read => {
                "Or, where it stays unread, end it with everything where it stands, giving up what \
                 it was still to write"
            }
            (None, _) => "To end it with everything where it stands",
            (Some(_), true) => {
                "Or end it with everything where it stands, giving up what it was still to write"
            }
            (Some(_), false) => {
                "To end it with everything where it stands, giving up what it was still to write"
            }
        }
    }
}

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}\n{}: `{}`",
            self.reasons(),
            self.how_to_end(),
            super::command_that_ends(root_of(&self.file), self.id())
        )
    }
}

/// The entry in `bytes`, as the weave at `root` finds it.
pub(crate) fn parse(bytes: &[u8], root: &Path) -> Result<Entry, Why> {
    let at_root = |at: PathBuf| root.join(at);
    let torn = |e: serde_json::Error| Why {
        head: None,
        release: None,
        was_read: true,
        detail: address::hidden(&format!("{e:#}")).into_owned(),
    };
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(torn)?;
    let head = value.get("head").cloned().unwrap_or_default();
    let release = head.get("release").and_then(|r| r.as_str());
    let release = release.map(str::to_owned);
    // What it stumbles on is quoted.
    let why = |head: Option<Head>, detail: String| Why {
        head: head.map(Box::new),
        release: release.clone(),
        was_read: true,
        detail: address::hidden(&detail).into_owned(),
    };
    let head: Head =
        serde_json::from_value(head).map_err(|e| why(None, format!("its head: {e:#}")))?;
    let mut head = head.with_paths(&at_root);
    let needs = std::mem::take(&mut head.needs.stores).into_iter();
    head.needs.stores = needs.filter(|at| !head.is_elsewhere(at, root)).collect();
    if head.version != VERSION {
        return Err(why(Some(head), "another version's".to_owned()));
    }
    let read = serde_json::from_value::<Entry>(value).map_err(|e| format!("{e:#}"));
    let read = read.and_then(|entry| {
        entry.has_names_of_this_disk()?;
        Ok(entry)
    });
    match read {
        Ok(mut entry) => {
            if head.root != root {
                entry.tells_clones_by_place();
            }
            Ok(Entry {
                head,
                ..entry.with_paths(&at_root)
            })
        }
        Err(detail) => Err(why(Some(head), detail)),
    }
}

/// The entries that haven't ended, and the files among them that can't be read
/// as one.
#[derive(Debug, Default)]
pub struct Open {
    pub entries: Vec<Entry>,
    pub unreadable: Vec<Unreadable>,
}

/// The entries kept at the root of a weave.
pub(crate) struct Entries {
    pub(crate) root: PathBuf,
}

impl Entries {
    pub(crate) fn dir(&self) -> PathBuf {
        self.root.join(DIR)
    }

    pub(crate) fn file_of(&self, id: &str) -> PathBuf {
        self.dir().join(format!("{id}.json"))
    }

    pub(super) fn one(&self, id: &str) -> std::io::Result<Option<Entry>> {
        let open = self.open()?.entries;
        Ok(open.into_iter().find(|entry| entry.id() == id))
    }

    /// The runs that say here what they lay.
    pub(super) fn with_notes(&self) -> BTreeSet<String> {
        let files = std::fs::read_dir(self.dir()).into_iter().flatten();
        let files = files.filter_map(|file| Some(file.ok()?.path()));
        files.filter_map(|file| laid_by(&file)).collect()
    }

    /// Oldest first.
    pub(crate) fn open(&self) -> std::io::Result<Open> {
        let names = match std::fs::read_dir(self.dir()) {
            Ok(names) => names,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Open::default()),
            Err(e) => return Err(e),
        };
        let files: Result<Vec<PathBuf>, _> = names.map(|name| name.map(|n| n.path())).collect();
        let mut files = files?;
        let mut open = Open::default();
        files.retain(|file| file.extension() == Some(OsStr::new("json")));
        files.sort();
        for file in files {
            let bytes = match std::fs::read(&file) {
                Ok(bytes) => bytes,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    let why = Why {
                        head: None,
                        release: None,
                        was_read: false,
                        detail: format!("{e:#}"),
                    };
                    open.unreadable.push(Unreadable { file, why });
                    continue;
                }
            };
            match parse(&bytes, &self.root).and_then(|entry| of_its_name(entry, &file)) {
                Ok(entry) => open.entries.push(entry),
                Err(why) => open.unreadable.push(Unreadable { file, why }),
            }
        }
        Ok(open)
    }
}

fn of_its_name(entry: Entry, file: &Path) -> Result<Entry, Why> {
    match file.file_stem() == Some(OsStr::new(&entry.head.id)) {
        true => Ok(entry),
        false => Err(Why {
            head: None,
            release: Some(entry.head.release),
            was_read: true,
            detail: format!("it holds entry {}", entry.head.id),
        }),
    }
}

pub(super) fn now_ms() -> u64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |since| since.as_millis() as u64)
}

/// Whether `name` is one that [`new_id`] gives.
pub(super) fn is_id(name: &str) -> bool {
    let digits = |of: &str| of.len() >= 13 && of.bytes().all(|b| b.is_ascii_digit());
    let hex = |of: &str| of.len() == 8 && of.bytes().all(|b| b.is_ascii_hexdigit());
    name.split_once('-')
        .is_some_and(|(at, suffix)| digits(at) && hex(suffix))
}

/// A name no other entry has, which sorts by when it was given.
pub(super) fn new_id(now_ms: u64) -> String {
    static SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let digest = Sha256::digest(format!(
        "{} {serial} {nanos} {}",
        std::process::id(),
        crate::liveness::host()
    ));
    let suffix: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    format!("{now_ms:013}-{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::path_spelling::command_word;
    use crate::plan::reversed;
    use crate::state_file::StateFile;
    use crate::vcs::{IndexAsRead, Tracked};

    fn kept() -> ToKeep {
        ToKeep {
            name: BackupName::new("side/kept"),
            commit: CommitId::parse(&"7".repeat(40)).unwrap(),
        }
    }

    fn holds() -> AllInIt {
        AllInIt {
            files: "all".to_owned(),
            inside: [("modules/one".into(), "its".to_owned())].into(),
            index: Some(IndexAsRead {
                stood: Some("then".to_owned()),
                lists: "these".to_owned(),
            }),
            outputs: ["target".into(), "web/node_modules".into()].into(),
        }
    }

    fn id(of: char) -> Option<CommitId> {
        Some(CommitId::parse(&of.to_string().repeat(40)).unwrap())
    }

    fn entry() -> Entry {
        let store = || StoreAt(PathBuf::from("/weave/a/.git"));
        let branch = |name: &str| RawRefName::new(name);
        let refs = [
            RefAt::Branch(BranchAt {
                store: store(),
                branch: branch("topic/x"),
            }),
            RefAt::Tag {
                store: store(),
                tag: branch("v1"),
            },
            RefAt::RemoteCopy(RemoteBranchAt {
                store: store(),
                remote: RemoteHandle::new("origin"),
                branch: branch("main"),
            }),
            RefAt::RestorePoint {
                store: store(),
                name: BackupName::new("kept"),
                mark: None,
            },
            RefAt::Other {
                store: store(),
                spelled: "refs/notes/x".to_owned(),
            },
        ];
        let sides = [(None, id('a')), (id('a'), id('b')), (id('b'), None)];
        let refs = refs.into_iter().zip(sides.into_iter().cycle());
        let mut changes: Vec<Change> = refs
            .map(|(at, (from, to))| Change::Ref(Between { at, from, to }))
            .collect();
        let text = |bytes: &[u8]| Some(Content::Text(Bytes(bytes.to_vec())));
        let link = Some(Content::Link(PathBuf::from("/weave/leads/here")));
        let own = StateFile::WorkspaceState.in_dir(Path::new("/weave"));
        let own = FileAt::Own(own.only_rwv_writes().unwrap());
        let at_root = FileAt::AtRoot(EntryAt {
            root: RootAt(PathBuf::from("/weave")),
            name: "note".to_owned(),
        });
        let in_checkout = FileAt::InCheckout(PathAt {
            checkout: CheckoutAt(PathBuf::from("/weave/")),
            path: "note".into(),
        });
        for (at, from, to, mode) in [
            (own, text(b"text\n"), text(&[0, 0xff, b'"']), Some(0o600)),
            (at_root, link, None, None),
            (in_checkout, None, text(b"made"), None),
        ] {
            let sides = Between { at, from, to };
            changes.push(Change::File(OfFile {
                sides,
                mode,
                makes: vec![PathBuf::from("/weave/above")],
                folders: mode.is_none().then_some(1),
            }));
        }
        let store = || StoreAt(PathBuf::from("/weave/a/.git"));
        for at in [
            PartAt::Config(ConfigAt {
                store: store(),
                key: "a.b".to_owned(),
            }),
            PartAt::Excluded(LineAt {
                store: store(),
                line: "b".to_owned(),
            }),
            PartAt::Region(EitherOf::new(
                RegionAt {
                    file: PathAt {
                        checkout: CheckoutAt(PathBuf::from("/weave/a")),
                        path: "in/f".into(),
                    },
                    region: Region::Pin(crate::manifest::RepoPath::new("github/x/a").unwrap()),
                },
                Vec::new(),
                vec![Bytes(b"b".to_vec()), Bytes(vec![0xff])],
            )),
        ] {
            let (from, to) = (Vec::new(), vec![Bytes(b"b".to_vec()), Bytes(vec![0xff])]);
            let sides = Between { at, from, to };
            let file = FileThen::WasNone;
            changes.push(Change::Part(OfPart { sides, file }));
        }
        let text = Tracked {
            mode: "100644".to_owned(),
            id: "a".repeat(40),
        };
        let paths = [&b"no text\xff"[..], b"\"quoted\"", b"a\nline", b"text"];
        let comes = [Place::Committed(None), Place::Committed(Some(text))];
        changes.push(Change::Checkout(OfCheckout {
            at: CheckoutAt(PathBuf::from("/weave/a")),
            head: Between {
                at: store(),
                from: OnCommit {
                    branch: None,
                    commit: id('a').unwrap(),
                },
                to: OnCommit {
                    branch: Some(RawRefName::new("b")),
                    commit: id('b').unwrap(),
                },
            },
            paths: Arc::new(
                paths
                    .map(|path| (TreePath::of_bytes(path), comes.clone()))
                    .into(),
            ),
            bit: WriteBit::Writable,
            ends: Some(Stop {
                kind: crate::vcs::Kind::Merge,
                branch: None,
                began: None,
                onto: None,
                at: vec![id('a').unwrap()],
            }),
            others: [(CheckoutAt(PathBuf::from("/weave/c")), RawRefName::new("b"))].into(),
        }));
        let at = |name: &str| Some(CheckoutAt(Path::new("/weave").join(name)));
        let linked = [
            LinkedAt::Inside(PathBuf::from("in/it")),
            LinkedAt::Elsewhere(PathBuf::from("/weave/out")),
        ];
        let linked = linked.map(|at| Linked {
            id: "it".to_owned(),
            at,
        });
        changes.push(Change::Bits(OfBits {
            sides: Between {
                at: CheckoutAt(PathBuf::from("/weave/a")),
                from: WriteBit::Writable,
                to: WriteBit::ReadOnly,
            },
            store: StoreAt(PathBuf::from("/weave/a/.git")),
        }));
        for (from, to, is, waits) in [
            (at("a"), at("b"), Is::Clone, None),
            (at("e"), at("f"), Is::CheckoutOf(store()), None),
            (
                None,
                at("c"),
                Is::Clone,
                Some(PathBuf::from("/weave/brought")),
            ),
            (at("d"), None, Is::Clone, None),
            (at("g"), None, Is::AtRoot(HeldBy::AnythingInIt), None),
            (at("h"), None, Is::AtRoot(HeldBy::Repositories), None),
        ] {
            let which = StoreSeen {
                inode: "7".to_owned(),
                born_ns: Some(7),
            };
            changes.push(Change::Clone(OfClone {
                sides: Between {
                    at: Some(which),
                    from,
                    to,
                },
                is,
                waits,
                holds: Some(holds()),
                linked: linked.to_vec(),
                makes: vec![PathBuf::from("/weave/above")],
                folders: Some(1),
                leaves: 1,
            }));
        }
        let on = |branch: Option<&str>| {
            Some(OnCommit {
                branch: branch.map(RawRefName::new),
                commit: id('a').unwrap(),
            })
        };
        for (from, to) in [(None, on(Some("main"))), (on(None), None)] {
            let is_made = from.is_none();
            changes.push(Change::Linked(OfLinked {
                sides: Between {
                    at: CheckoutAt(PathBuf::from("/weave/above/linked")),
                    from,
                    to,
                },
                store: store(),
                waits_in: is_made.then(|| StoreAt(PathBuf::from("/weave/brought/.git"))),
                bit: WriteBit::ReadOnly,
                submodules: is_made,
                makes: vec![PathBuf::from("/weave/above")],
                folders: is_made.then_some(1),
                which: Some(Which {
                    id: "linked".to_owned(),
                    folder: Some(StoreSeen {
                        inode: "7".to_owned(),
                        born_ns: None,
                    }),
                }),
                holds: (!is_made).then(holds),
                gone: is_made.then(|| "linked1".to_owned()),
                kept: is_made.then(kept),
            }));
        }
        changes.push(Change::Record(OfRecord {
            at: CheckoutAt(PathBuf::from("/weave/above/gone")),
            store: store(),
            id: "gone1".to_owned(),
            makes: vec![PathBuf::from("/weave/above")],
            holds: holds(),
            kept: Some(kept()),
        }));
        Entry {
            head: Head {
                version: VERSION,
                release: "0.1.0".to_owned(),
                id: "0000000000007-0badcafe".to_owned(),
                created_ms: 7,
                takes_back: None,
                root: PathBuf::from("/weave"),
                needs: Needs {
                    weave: true,
                    stores: BTreeSet::from([store().0]),
                },
                verb: "land".to_owned(),
                who: Who {
                    workspace: PathBuf::from("/weave"),
                    host: "here".to_owned(),
                    pid: 1,
                },
            },
            args: vec!["--retire".to_owned()],
            kept_in: Some(store().0),
            on_disk: Vec::new(),
            changes,
            left: Vec::new(),
            afterwards: acts(),
            goes_on_from: Some("0000000000006-0badcafe".to_owned()),
            git: Vec::new(),
            called_off: false,
            ended: None,
        }
    }

    fn acts() -> Vec<Act> {
        let (a, b) = (|| id('a').unwrap(), || id('b').unwrap());
        let sent = [
            (
                None,
                Sent::OnTop(a()),
                Some(CheckoutAt("/weave/web".into())),
            ),
            (Some(a()), Sent::OnTop(b()), None),
            (Some(a()), Sent::Over(b()), None),
            (Some(a()), Sent::Gone, None),
        ];
        let at = || RemoteBranchAt {
            store: StoreAt(PathBuf::from("/weave/a/.git")),
            remote: RemoteHandle::new("origin"),
            branch: RawRefName::new("topic/x"),
        };
        let sent = sent.map(|(from, to, run_in)| {
            Does::Remote(AtRemote {
                at: at(),
                from,
                to,
                run_in,
            })
        });
        let tool = Does::Tool(Tool {
            program: "a-tool".to_owned(),
            args: vec!["--now".to_owned()],
            dir: PathBuf::from("/weave/web"),
        });
        let by_hand = || "rwv push".to_owned();
        let calls = [
            HookCall::PostCheckout {
                from: None,
                to: a(),
                by_rebase: false,
            },
            HookCall::PostCheckout {
                from: Some(a()),
                to: b(),
                by_rebase: true,
            },
            HookCall::PostCommit,
            HookCall::PostMerge,
            HookCall::PostRewrite {
                became: vec![(a(), Some(b()))],
                lie_in: Some(PathBuf::from("/weave/web/.git/became")),
            },
        ];
        let hooks = calls.map(|call| {
            Act::hook(Hook {
                at: CheckoutAt(PathBuf::from("/weave/web")),
                call,
            })
        });
        let works = [
            Work::Rebase {
                onto: a(),
                base: b(),
            },
            Work::Merge {
                with: a(),
                message: "both".to_owned(),
            },
            Work::Pick {
                commits: vec![a(), b()],
            },
        ];
        let starts = works.map(|does| {
            Does::Start(Start {
                at: CheckoutAt(PathBuf::from("/weave/web")),
                store: StoreAt(PathBuf::from("/weave/a/.git")),
                branch: RawRefName::new("topic/x"),
                from: a(),
                does,
            })
        });
        let others = std::iter::once(tool).chain(sent).chain(starts);
        let others = others.chain([Does::GoesOn]);
        let others = others.map(|does| Act {
            does,
            by_hand: by_hand(),
        });
        hooks.into_iter().chain(others).collect()
    }

    #[test]
    fn an_entry_reads_back_as_it_was_written_and_so_does_what_takes_it_back() {
        let one = entry();
        let root = Path::new("/weave");
        assert_eq!(parse(&one.text(root).unwrap(), root), Ok(one.clone()));
        let back = Entry {
            changes: reversed(one.changes.clone()),
            ..one
        };
        assert_eq!(parse(&back.text(root).unwrap(), root), Ok(back));
    }

    #[test]
    fn what_a_store_keeps_has_no_secret_of_an_address_but_in_the_text_of_a_file_or_a_region() {
        const ADDRESS: &str = "https://a:made-up-secret@host/x";
        let root = Path::new("/weave");
        let mut entry = entry();
        let has_it = |bytes: &mut Vec<Bytes>| bytes.push(Bytes(ADDRESS.into()));
        entry.args.push(ADDRESS.to_owned());
        let (mut hides, mut keeps) = (1, 0);
        for change in &mut entry.changes {
            match change {
                Change::Part(it) => {
                    has_it(&mut it.sides.from);
                    has_it(&mut it.sides.to);
                    match &it.sides.at {
                        PartAt::Region(_) => keeps += 2,
                        PartAt::Config(_) | PartAt::Excluded(_) => hides += 2,
                    }
                }
                Change::File(it) => {
                    it.sides.to = Some(Content::Text(Bytes(ADDRESS.into())));
                    keeps += 1;
                }
                _ => {}
            }
        }
        for act in &mut entry.afterwards {
            // A hook's own line is worked out anew by whoever reads the entry.
            if !matches!(act.does, Does::Hook(_)) {
                act.by_hand.push_str(ADDRESS);
                hides += 1;
            }
            match &mut act.does {
                Does::Tool(tool) => {
                    tool.args.push(ADDRESS.to_owned());
                    hides += 1;
                }
                Does::Remote(it) => {
                    it.at.remote = RemoteHandle::new(ADDRESS);
                    hides += 1;
                }
                Does::Hook(_) | Does::Start(_) | Does::GoesOn => {}
            }
        }
        entry.ended = Some(How {
            way: Way::Neither,
            why: vec![format!("git said {ADDRESS}")],
            became: vec![Became::Left(format!("git said {ADDRESS}"))],
            others_on_it: Vec::new(),
        });
        hides += 2;
        assert!(keeps >= 5 && hides >= 11, "{keeps}, {hides}");
        let value = serde_json::from_slice(&entry.text(root).unwrap()).unwrap();
        for kept in [
            TextToKeep::entry(&entry, root).unwrap(),
            TextToKeep::unread(value, "it begins so\n").unwrap(),
        ] {
            let kept = kept.text();
            assert_eq!(kept.matches("made-up-secret").count(), keeps, "{kept}");
            assert_eq!(kept.matches("https://***@host/x").count(), hides, "{kept}");
            let text = kept.trim_start_matches("it begins so\n");
            let read = parse(text.as_bytes(), root).unwrap();
            for (read, was) in read.changes.iter().zip(&entry.changes) {
                if matches!(was, Change::File(_)) {
                    assert_eq!(read, was);
                }
            }
        }
    }

    #[test]
    fn a_path_is_written_as_it_prints_and_one_no_file_here_can_have_is_not_read() {
        let one = entry();
        let root = Path::new("/weave");
        let text = String::from_utf8(one.text(root).unwrap()).unwrap();
        for spelled in [
            r#""\"no text\\377\"": ["#,
            r#""\"\\\"quoted\\\"\"": ["#,
            r#""\"a\\nline\"": ["#,
            r#""text": ["#,
        ] {
            assert!(text.contains(spelled), "{spelled}: {text}");
        }
        let named = r#""path": "note""#;
        assert!(text.contains(named), "{text}");
        let other = text.replace(named, r#""path": "\"note\\377\"""#);
        let read = parse(other.as_bytes(), root);
        assert_eq!(read.is_ok(), cfg!(not(target_vendor = "apple")));
        if let Err(why) = read {
            assert!(
                why.detail.starts_with(r#""note\377": no file"#),
                "{}",
                why.detail
            );
        }
    }

    /// What lies outside the root is nothing of another weave's, and what lies
    /// below it goes along.
    #[test]
    fn an_entry_read_at_another_root_speaks_of_what_is_there() {
        let mut one = entry();
        let outside = PathBuf::from("/elsewhere/b/.git");
        one.head.needs.stores.insert(outside.clone());
        let text = one.text(Path::new("/weave")).unwrap();
        let moved = Path::new("/moved");
        let read = parse(&text, moved).unwrap();
        let there = moved.join("a/.git");
        assert_eq!(read.head.needs.stores, BTreeSet::from([there.clone()]));
        assert_eq!(
            (read.kept_in.as_ref(), &read.head.who.workspace),
            (Some(&there), &moved.join(""))
        );
        assert!(read.changes.iter().all(|change| match change {
            Change::Ref(it) => it.at.store().0 == there,
            Change::File(it) => {
                let mut makes = it.makes.iter().map(PathBuf::as_path);
                it.sides.at.path().parent() == Some(moved)
                    && makes.all(|at| at.parent() == Some(moved))
            }
            Change::Checkout(it) => it.store().0 == there,
            Change::Bits(it) => it.store.0 == there && it.sides.at.0.parent() == Some(moved),
            Change::Record(it) => {
                let mut all = it.makes.iter().chain([&it.at.0]);
                it.store.0 == there && all.all(|at| at.strip_prefix(moved).is_ok())
            }
            Change::Part(it) => it.sides.at.file().strip_prefix(moved).is_ok(),
            Change::Linked(it) => {
                let waits = it.waits_in.iter().map(|store| store.0.as_path());
                let makes = it.makes.iter().map(PathBuf::as_path);
                let mut all = makes.chain(waits).chain([it.sides.at.0.as_path()]);
                let which = it.which.as_ref().unwrap();
                let is_told_by_place = which.folder.is_none();
                it.store.0 == there
                    && is_told_by_place
                    && all.all(|at| at.strip_prefix(moved).is_ok())
            }
            Change::Clone(it) => {
                let linked = it.linked.iter().filter_map(|one| match &one.at {
                    LinkedAt::Elsewhere(at) => Some(at.as_path()),
                    LinkedAt::Inside(_) => None,
                });
                let makes = it.makes.iter().map(PathBuf::as_path);
                let mut all = it.places().chain(linked).chain(makes);
                it.is.store().iter().all(|store| store.0 == there)
                    && it.sides.at.is_none()
                    && all.all(|at| at.parent() == Some(moved))
            }
        }));
        assert!(read.afterwards.iter().all(|act| match &act.does {
            Does::Hook(hook) => {
                let web = moved.join("web");
                let there = format!("git -C {} hook run ", command_word(&web));
                let lie = command_word(&web.join(".git/became"));
                let reads = matches!(hook.call, HookCall::PostRewrite { .. });
                hook.at.0 == web
                    && act.by_hand.starts_with(&there)
                    && act.by_hand.contains(&lie) == reads
            }
            Does::Tool(tool) => tool.dir == moved.join("web"),
            Does::Remote(it) => {
                let mut run_in = it.run_in.iter();
                it.at.store.0 == there && run_in.all(|at| at.0 == moved.join("web"))
            }
            Does::Start(it) => it.store.0 == there && it.at.0 == moved.join("web"),
            Does::GoesOn => true,
        }));
        assert!(read.head.is_elsewhere(&outside, moved));
        assert!(!read.head.is_elsewhere(&there, moved));
        let again = parse(&read.text(moved).unwrap(), Path::new("/weave")).unwrap();
        one.tells_clones_by_place();
        assert_eq!(
            (&again.changes, &again.afterwards),
            (&one.changes, &one.afterwards)
        );
        let at_home = parse(&text, Path::new("/weave")).unwrap();
        assert!(at_home.head.needs.stores.contains(&outside));
    }

    #[test]
    fn the_head_is_spelled_as_every_release_spells_it() {
        let text = String::from_utf8(entry().text(Path::new("/weave")).unwrap()).unwrap();
        let head = r#"{
  "head": {
    "version": 1,
    "release": "0.1.0",
    "id": "0000000000007-0badcafe",
    "created_ms": 7,
    "takes_back": null,
    "root": "/weave",
    "needs": {
      "weave": true,
      "stores": [
        "a/.git"
      ]
    },
    "verb": "land",
    "who": {
      "workspace": "",
      "host": "here",
      "pid": 1
    }
  },
"#;
        assert!(text.starts_with(head), "{text}");
    }

    fn with(change: impl FnOnce(&mut serde_json::Value)) -> Why {
        let mut value = serde_json::to_value(entry()).unwrap();
        change(&mut value);
        parse(value.to_string().as_bytes(), Path::new("/weave")).unwrap_err()
    }

    #[test]
    fn what_this_release_does_not_know_is_told_and_the_head_still_read() {
        let newer = with(|entry| {
            entry["head"]["version"] = (VERSION + 1).into();
            entry["changes"] = "spelled otherwise".into();
        });
        assert_eq!(newer.head.as_ref().unwrap().needs, entry().head.needs);
        let said = unread(&newer);
        assert!(
            said.contains("is of version 2, which this rwv does not read"),
            "{said}"
        );
        assert!(
            said.starts_with("`rwv land` of 1970-01-01 00:00 UTC in /weave didn't end"),
            "{said}"
        );

        let kind = with(|entry| entry["changes"][0]["kind"] = "hologram".into());
        assert!(kind.head.is_some());
        let said = unread(&kind);
        assert!(
            said.starts_with("`rwv land` of 1970-01-01 00:00 UTC in /weave"),
            "{said}"
        );
        assert!(said.contains("hologram"), "{said}");

        let field = with(|entry| entry["more"] = 1.into());
        assert!(field.head.is_some());
        assert!(unread(&field).contains("more"), "{field:?}");
    }

    #[test]
    fn a_head_that_cannot_be_read_says_nobody_can_tell_what_ran() {
        let no_verb = with(|entry| drop(entry["head"].as_object_mut().unwrap().remove("verb")));
        assert!(no_verb.head.is_none());
        let said = unread(&no_verb);
        assert!(
            said.starts_with("The record of an rwv run isn't whole ("),
            "{said}"
        );
        assert!(
            said.contains("so nobody can tell what the run was at"),
            "{said}"
        );
        assert!(said.ends_with("It was written by rwv 0.1.0"), "{said}");
    }

    fn unread(why: &Why) -> String {
        Unreadable {
            file: PathBuf::from("/weave/.rwv-entries/x.json"),
            why: why.clone(),
        }
        .unread()
    }

    #[test]
    fn a_time_names_its_date_unless_it_is_today() {
        let day = 86_400_000;
        let at = 1_000 * day + 14 * 3_600_000 + 2 * 60_000;
        assert_eq!(when(at, at + 1), "14:02 UTC");
        assert_eq!(when(at, at + day), "1972-09-27 14:02 UTC");
    }

    #[test]
    fn an_entry_cut_off_anywhere_is_none() {
        let text = entry().text(Path::new("/weave")).unwrap();
        for end in 0..text.len() - 2 {
            let why = parse(&text[..end], Path::new("/weave")).unwrap_err();
            assert_eq!(why.head, None, "{end}");
        }
        let anywhere = Unreadable {
            file: PathBuf::new(),
            why: parse(b"", Path::new("/weave")).unwrap_err(),
        };
        assert!(anywhere.stands_in(&Needs::default()));
    }

    #[test]
    fn an_entry_under_anothers_name_is_not_taken_for_it() {
        let dir = crate::tempdir().unwrap();
        let entries = Entries {
            root: dir.path().to_path_buf(),
        };
        std::fs::create_dir(entries.dir()).unwrap();
        let text = entry().text(Path::new("/weave")).unwrap();
        std::fs::write(entries.file_of("another"), &text).unwrap();
        std::fs::write(entries.file_of(entry().id()), &text).unwrap();
        std::fs::write(entries.dir().join("a.tmp"), "half").unwrap();
        let open = entries.open().unwrap();
        let ids: Vec<_> = open.entries.iter().map(Entry::id).collect();
        assert_eq!(ids, [entry().id()]);
        assert_eq!(open.unreadable.len(), 1);
        assert_eq!(open.unreadable[0].file, entries.file_of("another"));
    }

    #[test]
    fn names_differ_and_sort_by_when_they_were_given() {
        let names: Vec<String> = (0..100).map(|at| new_id(at / 2)).collect();
        assert_eq!(names.iter().collect::<BTreeSet<_>>().len(), names.len());
        assert!(names.iter().all(|name| is_id(name)));
        for other in ["entries", "op", "workweave", "0000000000001-", "1-0badcafe"] {
            assert!(!is_id(other), "{other}");
        }
        assert!(names.windows(3).all(|three| three[0] < three[2]));
    }
}
