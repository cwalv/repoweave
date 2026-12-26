//! What the stores inside a checkout hold that goes when it is removed.

use super::{
    held_beyond, held_by_name_in, held_by_no_ref, FetchedFrom, HeldAlone, Named, NestedGoes,
    NestedStore, RemoteHandle, RemoteRefs, RemotesHold, Store, StoreView, Vcs, VcsError, Why,
};
use crate::path_spelling::CanonicalPath;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What a store in a checkout holds that no remote has, edits in its files
/// included, or that could not be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NestedHolds {
    pub dir: PathBuf,
    pub is_submodule: bool,
    pub refs: Vec<(HeldAlone, Named)>,
    /// How many commits only `refs` reach.
    pub commits: usize,
    pub edits: Vec<NestedEdit>,
    pub is_stopped: bool,
    /// The id of everything a ref of it, or a checkout on no branch, names.
    pub tips: Vec<String>,
    /// Why it could not be read.
    pub unread: Option<String>,
    /// Each remote that counts for nothing, and why.
    pub lost: Vec<LostRemote>,
}

/// A remote on this machine that counts for nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostRemote {
    /// The remote, and why.
    said: String,
    /// Whether no repository stands where it is now, as on a disk that is not
    /// mounted.
    pub may_come_back: bool,
}

/// Everything one run removes, listed before any of it is judged.
#[derive(Debug, Default)]
pub struct RunRemoves(Vec<CanonicalPath>);

impl RunRemoves {
    /// Add a directory that goes with all in it.
    pub fn add(&mut self, dir: &Path) {
        self.0.push(CanonicalPath::of(dir));
    }

    fn takes(&self, dir: &Path) -> bool {
        let dir = CanonicalPath::of(dir);
        self.0.iter().any(|going| going.contains(&dir))
    }

    /// Why a remote at `from` holds nothing once the run is done; `None` where
    /// all of it stays.
    fn why_lost(&self, from: FetchedFrom) -> Option<String> {
        let takes = |dir: &PathBuf| self.takes(dir);
        match from {
            FetchedFrom::Elsewhere { .. } => None,
            FetchedFrom::NoneThere(at) => Some(format!(
                "is at {}, where no repository stands now",
                crate::workspace::shown(&at)
            )),
            FetchedFrom::Unread { at, why } => {
                let why: Vec<&str> = why.lines().map(str::trim).collect();
                Some(format!("at {at} cannot be read: {}", why.join("; ")))
            }
            FetchedFrom::Repository { at, stands_on, .. } => {
                let at = crate::workspace::shown(&at);
                match stands_on.first().is_some_and(takes) {
                    true => Some(format!("at {at} goes too")),
                    false if stands_on.iter().any(takes) => {
                        Some(format!("at {at} reads its commits out of what goes"))
                    }
                    false => None,
                }
            }
        }
    }
}

/// The remotes a store has once a run has removed all it removes. One on this
/// machine is looked for: its branches as last fetched say nothing of it.
pub struct RemotesLeft {
    /// The store's view, each remote that counts for nothing as one it has no
    /// url for.
    pub view: StoreView,
    /// Those on this machine that count.
    pub here: Vec<RemoteHandle>,
    /// Those of them with a cut history, which hold the commits they have and
    /// none before, each with where it opens.
    pub cut: Vec<(RemoteHandle, PathBuf)>,
    /// Those elsewhere whose branches as last fetched say nothing of them, once
    /// anything was pushed.
    pub unsettled: Vec<RemoteHandle>,
    /// Each other one on this machine.
    pub lost: Vec<LostRemote>,
}

impl RemotesLeft {
    /// Of `store`, one of those `run` removes. Without a run, which alone knows
    /// all that goes, none on this machine counts.
    pub fn read(store: &Store, run: Option<&RunRemoves>) -> Result<Self, VcsError> {
        let mut left = Self {
            view: store.view()?,
            here: Vec::new(),
            cut: Vec::new(),
            unsettled: Vec::new(),
            lost: Vec::new(),
        };
        for remote in left.view.remotes.iter_mut().filter(|r| !r.urls.is_empty()) {
            let name = &remote.handle;
            let from = store.fetched_from(name);
            let cut = match &from {
                Ok(FetchedFrom::Repository {
                    at,
                    is_shallow: true,
                    ..
                }) => Some(at.clone()),
                _ => None,
            };
            let may_come_back = matches!(from, Ok(FetchedFrom::NoneThere(_)));
            let lost = match from {
                Ok(FetchedFrom::Elsewhere { is_pushed_to }) => {
                    if !is_pushed_to {
                        left.unsettled.push(name.clone());
                    }
                    continue;
                }
                Ok(from) => match run {
                    Some(run) => run.why_lost(from),
                    None => Some("is on this machine, and was not asked".to_owned()),
                },
                Err(e) => Some(format!("cannot be read: {e:#}")),
            };
            match lost {
                None => {
                    left.here.push(name.clone());
                    left.cut.extend(cut.map(|at| (name.clone(), at)));
                }
                Some(why) => {
                    left.lost.push(LostRemote {
                        said: format!("its remote {name} {why}"),
                        may_come_back,
                    });
                    remote.urls.clear();
                }
            }
        }
        Ok(left)
    }

    /// Have `remotes` count what each of `asked`, which are of these, answered.
    pub fn count(
        &self,
        vcs: &dyn Vcs,
        asked: Vec<(RemoteHandle, RemoteRefs)>,
        remotes: &mut RemotesHold,
    ) -> Result<(), VcsError> {
        for (remote, refs) in asked {
            match self.cut.iter().find(|(cut, _)| *cut == remote) {
                Some((_, at)) => {
                    let all = super::all_reached(&vcs.open_store(at)?, &refs.ids)?;
                    remotes.without_history.extend(all);
                }
                None => remotes.answered.extend(refs.ids),
            }
            remotes.asked.insert(remote);
        }
        Ok(())
    }

    /// Whether what `nested`, whose remotes these are, holds is asked about.
    /// That it only fetched it settles that where no remote is a directory of
    /// this machine.
    pub fn asks_of(&self, nested: &NestedStore) -> bool {
        match nested.goes {
            NestedGoes::Store => true,
            NestedGoes::OnlyFetched => !(self.here.is_empty() && self.lost.is_empty()),
            NestedGoes::WorkingTree | NestedGoes::Unreadable(_) => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedEdit {
    pub path: String,
    pub is_tracked: bool,
    /// The file's size and time; `None` where none stands.
    pub stamp: Option<(u64, SystemTime)>,
}

impl NestedHolds {
    /// Read what `store`, listed in `checkout`, holds that `remotes` have not,
    /// once `run` is done; without one, as [`RemotesLeft::read`] says.
    pub fn read(
        vcs: &dyn Vcs,
        checkout: &Path,
        run: Option<&RunRemoves>,
        store: &NestedStore,
        remotes: &RemotesHold,
    ) -> Self {
        let mut holds = Self {
            dir: store.dir.clone(),
            is_submodule: store.is_submodule,
            ..Self::default()
        };
        let read = match &store.goes {
            NestedGoes::Unreadable(why) => Err(why.clone()),
            _ => holds
                .read_from(vcs, checkout, run, store, remotes)
                .map_err(|e| format!("{e:#}")),
        };
        holds.unread = read.err();
        holds
    }

    fn read_from(
        &mut self,
        vcs: &dyn Vcs,
        checkout: &Path,
        run: Option<&RunRemoves>,
        nested: &NestedStore,
        remotes: &RemotesHold,
    ) -> Result<(), VcsError> {
        let files = checkout.join(&nested.dir);
        let at = checkout.join(&nested.store);
        match &nested.edits {
            Some(edits) => self.edits.extend(
                edits
                    .iter()
                    .map(|path| NestedEdit::at(&files, path.clone(), true)),
            ),
            None => match vcs.open(&at) {
                Ok(opened) => {
                    let view = opened.view()?;
                    let edits = crate::uncommitted::edits_beside_drift(vcs, &at, &view);
                    self.edits.extend(
                        edits
                            .iter()
                            .map(|e| NestedEdit::at(&files, e.path.clone(), e.is_tracked())),
                    );
                    self.is_stopped = view.stopped.is_some();
                    if let (NestedGoes::WorkingTree, super::On::Detached { at: head }) =
                        (&nested.goes, &view.on)
                    {
                        let store = vcs.open_store(&at)?;
                        self.tips.push(head.as_str().to_owned());
                        self.commits = held_by_no_ref(&store, &store.view()?, head)?;
                        if self.commits > 0 {
                            let kind = super::HeldKind::CheckedOut;
                            let name = head.short().to_owned();
                            self.refs
                                .push((HeldAlone { kind, name }, Named::Commit(head.clone())));
                        }
                    }
                }
                // A store with no checkout of its own holds no edits.
                Err(e) if vcs.open_store(&at).is_err() => return Err(e),
                Err(_) => {}
            },
        }
        if nested.has_a_store() {
            let store = vcs.open_store(&at)?;
            let left = RemotesLeft::read(&store, run)?;
            if !left.asks_of(nested) {
                return Ok(());
            }
            let RemotesLeft { view, lost, .. } = left;
            self.lost = lost;
            self.tips
                .extend(view.every_ref().iter().map(|(_, named)| match named {
                    Named::Commit(id) => id.as_str().to_owned(),
                    Named::Object { id, .. } => id.clone(),
                }));
            let mut held = held_beyond(&store, &view, remotes)?;
            let stays = |copy: &PathBuf| run.is_some_and(|run| !run.takes(copy));
            let canonical = store.nested().and_then(|nested| nested.canonical_copy());
            if let Some(copy) = canonical.filter(|copy| !held.refs.is_empty() && stays(copy)) {
                // One that does not read holds nothing.
                if let Ok(brought) = held_by_name_in(vcs, &copy, &held.refs) {
                    let mut remotes = remotes.clone();
                    remotes.brought.extend(brought);
                    held = held_beyond(&store, &view, &remotes)?;
                }
            }
            self.refs = held.refs;
            self.commits = held.commits;
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.refs.is_empty() && self.edits.is_empty() && !self.is_stopped && self.unread.is_none()
    }

    pub fn is_the_checkout_itself(&self) -> bool {
        self.dir.as_os_str().is_empty()
    }

    fn is_edits_alone(&self) -> bool {
        self.refs.is_empty() && !self.is_stopped && self.unread.is_none()
    }

    /// What of it `judged` did not hold as it stands now.
    fn since(mut self, judged: &[NestedHolds]) -> Self {
        let Some(judged) = judged.iter().find(|j| j.dir == self.dir) else {
            return self;
        };
        self.refs.retain(|held| !judged.refs.contains(held));
        if self.refs.is_empty() {
            self.commits = 0;
        }
        self.edits.retain(|edit| !judged.edits.contains(edit));
        self.is_stopped &= !judged.is_stopped;
        if judged.unread.is_some() {
            self.unread = None;
        }
        self
    }
}

impl NestedEdit {
    fn at(files: &Path, path: String, is_tracked: bool) -> Self {
        let stands = files.join(&path).symlink_metadata().ok();
        let stamp = stands
            .filter(|m| !m.is_dir())
            .and_then(|m| Some((m.len(), m.modified().ok()?)));
        Self {
            path,
            is_tracked,
            stamp,
        }
    }
}

/// `names`, the first few, and how many more.
fn first_few(names: &[String]) -> String {
    const SHOWN: usize = 3;
    let mut said = names[..names.len().min(SHOWN)].join(", ");
    if names.len() > SHOWN {
        said.push_str(&format!(", {} more", names.len() - SHOWN));
    }
    said
}

fn counted(n: usize, what: &str) -> String {
    match n {
        1 => format!("1 {what}"),
        _ => format!("{n} {what}s"),
    }
}

/// The repository at `dir` in a checkout, as a refusal names it.
pub fn nested_name(is_submodule: bool, dir: &Path) -> String {
    let at = crate::path_spelling::weave_relative(dir);
    let at = crate::workspace::shown(Path::new(&at));
    match (is_submodule, dir.as_os_str().is_empty()) {
        (true, _) => format!("submodule {at}"),
        (false, false) => format!("clone {at}"),
        (false, true) => "the checkout, a full clone".to_owned(),
    }
}

impl std::fmt::Display for NestedHolds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: ", nested_name(self.is_submodule, &self.dir))?;
        let mut holds = Vec::new();
        let refs: Vec<String> = self.refs.iter().map(|(held, _)| held.to_string()).collect();
        match (self.commits, refs.is_empty()) {
            (_, true) => {}
            (0, false) => holds.push(first_few(&refs)),
            (n, false) => holds.push(format!("{} ({})", counted(n, "commit"), first_few(&refs))),
        }
        for (is_tracked, what) in [(true, "edited file"), (false, "untracked file")] {
            let edits = self.edits.iter().filter(|e| e.is_tracked == is_tracked);
            let paths: Vec<String> = edits.map(|e| e.path.clone()).collect();
            if !paths.is_empty() {
                let count = counted(paths.len(), what);
                holds.push(format!("{count} ({})", first_few(&paths)));
            }
        }
        if self.is_stopped {
            holds.push("an operation stopped in it".to_owned());
        }
        if let Some(why) = &self.unread {
            holds.push(format!("what could not be read ({why})"));
        }
        f.write_str(&holds.join(", "))?;
        match self.refs.is_empty() || self.lost.is_empty() {
            true => Ok(()),
            false => {
                let lost: Vec<&str> = self.lost.iter().map(|lost| lost.said.as_str()).collect();
                write!(f, "; {}", lost.join("; "))
            }
        }
    }
}

/// One line for each of `held`. Those with nothing but edits come last, and past
/// five lines are only counted and named; no other is ever folded.
pub fn nested_lines(held: &[NestedHolds]) -> String {
    const SHOWN: usize = 5;
    let (edited, mut shown): (Vec<_>, Vec<_>) = held.iter().partition(|h| h.is_edits_alone());
    let (first, folded) = edited.split_at(edited.len().min(SHOWN.saturating_sub(shown.len())));
    shown.extend(first);
    let mut said: String = shown.iter().map(|h| format!("\n  {h}")).collect();
    if !folded.is_empty() {
        let dir = |h: &&NestedHolds| {
            let dir = crate::path_spelling::weave_relative(&h.dir);
            crate::workspace::shown(Path::new(&dir)).to_string()
        };
        let names: Vec<String> = folded.iter().map(dir).collect();
        said.push_str(&format!(
            "\n  and {} more with edits only, {}: {}",
            folded.len(),
            counted(folded.iter().map(|h| h.edits.len()).sum(), "file"),
            names.join(", ")
        ));
    }
    said
}

/// Refuse the removal of `checkout` over each of `stores`, those in it, that
/// holds anything no remote has as last fetched, but what `judged` read there:
/// its caller named that to the operator, or a remote answered that it has it.
/// Gives all each of them holds.
pub fn refuse_over_nested(
    vcs: &dyn Vcs,
    checkout: &Path,
    stores: &[NestedStore],
    judged: &[NestedHolds],
) -> Result<Vec<NestedHolds>, VcsError> {
    let all = read_each(vcs, checkout, stores);
    refuse_what_holds(checkout, all.iter().map(|h| h.clone().since(judged)))?;
    Ok(all)
}

/// [`refuse_over_nested`] in a checkout whose removal was cut short once
/// `judged` were read there: of a store's commits, those none of the ids beside
/// it name; of its edits, the files written after `then`; and of those, what
/// `let_go`, judged since, did not hold.
pub fn refuse_over_nested_since(
    vcs: &dyn Vcs,
    checkout: &Path,
    stores: &[NestedStore],
    judged: &[(PathBuf, Vec<String>)],
    then: Option<SystemTime>,
    let_go: &[NestedHolds],
) -> Result<(), VcsError> {
    let since = |mut holds: NestedHolds| {
        let Some((_, tips)) = judged.iter().find(|(dir, _)| *dir == holds.dir) else {
            return holds;
        };
        holds.refs.retain(|(_, named)| match named {
            Named::Commit(id) => !tips.iter().any(|tip| tip == id.as_str()),
            Named::Object { id, .. } => !tips.contains(id),
        });
        holds.edits.retain(|edit| match (edit.stamp, then) {
            (Some((_, written)), Some(then)) => written > then,
            _ => false,
        });
        holds.is_stopped = false;
        holds.unread = None;
        holds
    };
    refuse_what_holds(
        checkout,
        read_each(vcs, checkout, stores)
            .into_iter()
            .map(|holds| since(holds).since(let_go)),
    )
}

fn read_each(vcs: &dyn Vcs, checkout: &Path, stores: &[NestedStore]) -> Vec<NestedHolds> {
    let mut run = RunRemoves::default();
    run.add(checkout);
    if let Ok(opened) = vcs.open(checkout) {
        opened
            .private_dir()
            .into_iter()
            .for_each(|dir| run.add(dir));
    }
    let remotes = RemotesHold::as_fetched();
    stores
        .iter()
        .map(|store| NestedHolds::read(vcs, checkout, Some(&run), store, &remotes))
        .collect()
}

fn refuse_what_holds(
    checkout: &Path,
    held: impl Iterator<Item = NestedHolds>,
) -> Result<(), VcsError> {
    let held: Vec<NestedHolds> = held.filter(|holds| !holds.is_empty()).collect();
    match held.is_empty() {
        true => Ok(()),
        false => Err(VcsError::refused(checkout, Why::HoldsNested(held))),
    }
}
