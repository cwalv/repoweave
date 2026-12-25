//! What the stores inside a checkout hold that goes when it is removed.

use super::{
    held_beyond, held_by_no_ref, HeldAlone, Named, NestedGoes, NestedStore, RemotesHold, Vcs,
    VcsError, Why,
};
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NestedEdit {
    pub path: String,
    pub is_tracked: bool,
    /// The file's size and time; `None` where none stands.
    pub stamp: Option<(u64, SystemTime)>,
}

impl NestedHolds {
    /// Read what `store`, listed in `checkout`, holds that `remotes` have not.
    pub fn read(
        vcs: &dyn Vcs,
        checkout: &Path,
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
                .read_from(vcs, checkout, store, remotes)
                .map_err(|e| format!("{e:#}")),
        };
        holds.unread = read.err();
        holds
    }

    fn read_from(
        &mut self,
        vcs: &dyn Vcs,
        checkout: &Path,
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
        if nested.goes == NestedGoes::Store {
            let store = vcs.open_store(&at)?;
            let view = store.view()?;
            self.tips
                .extend(view.every_ref().iter().map(|(_, named)| match named {
                    Named::Commit(id) => id.as_str().to_owned(),
                    Named::Object { id, .. } => id.clone(),
                }));
            let held = held_beyond(&store, &view, remotes)?;
            self.refs = held.refs;
            self.commits = held.commits;
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.refs.is_empty() && self.edits.is_empty() && !self.is_stopped && self.unread.is_none()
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

impl std::fmt::Display for NestedHolds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self.is_submodule {
            true => "submodule",
            false => "clone",
        };
        let dir = crate::path_spelling::weave_relative(&self.dir);
        write!(f, "{kind} {}: ", crate::workspace::shown(Path::new(&dir)))?;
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
        f.write_str(&holds.join(", "))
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
    stores
        .iter()
        .map(|store| NestedHolds::read(vcs, checkout, store, &RemotesHold::as_fetched()))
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
