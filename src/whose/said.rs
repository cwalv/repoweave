//! What a verb says of what [`judge`](super::judge) held, kept and named, in
//! the words a person reads.

use super::change::{CheckoutAt, PathAt, StoreAt};
use super::facts::{Facts, GoneRecord, ListedBy, OwnInStore, WhyUnread};
use super::{Doubt, Hold, Kept, Noted, Persons, Seen};
use crate::vcs::{
    counted, first_few, project_vcs, CommitId, HeldAlone, HeldKind, RemotesLeft, RunRemoves,
    StoppedKind,
};
use std::collections::BTreeMap;
use std::path::Path;

/// What could not be read, a line for each thing: where one read of it fails the
/// others do.
pub(crate) fn doubts(all: &[Doubt]) -> Option<String> {
    let of = |doubt: &Doubt| match doubt {
        Doubt::Unread(unread) => unread.of.clone(),
        Doubt::NotListed(thing) => thing.to_string(),
    };
    let mut told = BTreeMap::new();
    for one in all {
        told.entry(of(one)).or_insert_with(|| doubt(one));
    }
    let lines: Vec<String> = told.into_values().collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

pub(crate) fn doubt(doubt: &Doubt) -> String {
    match doubt {
        Doubt::Unread(unread) => match &unread.why {
            WhyUnread::CouldNotRead(why) => format!("{} could not be read: {why}", unread.of),
            WhyUnread::NotAsked => format!("nobody looked at {}", unread.of),
            WhyUnread::AskedWithout(thing) => {
                format!("{} was read as if {thing} stayed", unread.of)
            }
        },
        Doubt::NotListed(thing) => format!("nobody looked at {thing}"),
    }
}

/// `at` as it is named from `base`.
pub(crate) fn below(base: &Path, at: &Path) -> String {
    let at = at.strip_prefix(base).unwrap_or(at);
    let at = crate::path_spelling::weave_relative(at);
    crate::workspace::shown(Path::new(&at))
}

fn path(base: &Path, at: &PathAt) -> String {
    below(base, &at.checkout.0.join(at.path.to_string()))
}

fn commit(held: &HeldAlone, commit: &CommitId) -> String {
    match held.kind {
        HeldKind::CheckedOut => held.to_string(),
        _ => format!("{held} ({})", commit.short()),
    }
}

/// How many of each kind there are, and the first few.
#[derive(Default)]
struct Listed(BTreeMap<&'static str, Vec<String>>);

impl Listed {
    fn add(&mut self, kind: &'static str, name: String) {
        self.0.entry(kind).or_default().push(name);
    }

    fn said(self) -> Vec<String> {
        let one = |(kind, names): (&str, Vec<String>)| {
            format!("{} ({})", counted(names.len(), kind), first_few(&names))
        };
        self.0.into_iter().map(one).collect()
    }
}

const EDITED: &str = "edited file";
const UNTRACKED: &str = "untracked file";
/// Git was told to say nothing of it.
const HIDDEN: &str = "edited file git is told not to look at";

/// Each thing in `by`, in a few words, as it is named from `base`.
pub(crate) fn holds(base: &Path, by: &[Hold]) -> Vec<String> {
    let mut edits = Listed::default();
    let mut said = Vec::new();
    let mut unconfirmed: BTreeMap<String, (Vec<String>, Vec<String>)> = BTreeMap::new();
    for hold in by {
        said.push(match hold {
            Hold::Edit { at, .. } if crate::git::store_path_in(&at.as_told()).exists() => {
                format!(
                    "the submodule {} stands on another commit than the recorded one",
                    path(base, at)
                )
            }
            Hold::Edit { at, seen } => {
                let kind = match seen {
                    Seen::Changed => EDITED,
                    Seen::Untracked => UNTRACKED,
                    Seen::Hidden => HIDDEN,
                };
                edits.add(kind, path(base, at));
                continue;
            }
            Hold::Unsettled(at) => {
                edits.add("file with both sides of a conflict", path(base, at));
                continue;
            }
            Hold::Region(at) | Hold::Pin(at) => {
                edits.add(EDITED, path(base, &at.file));
                continue;
            }
            Hold::Commit(held, id) => commit(held, id),
            Hold::Unconfirmed {
                held,
                commit: id,
                no_answer,
            } => {
                let silent = no_answer.iter();
                let silent = silent.map(|one| format!("{} ({})", one.remote, one.why));
                let silent = silent.collect::<Vec<_>>().join(", ");
                let (tags, others) = unconfirmed.entry(silent).or_default();
                match held.kind {
                    HeldKind::Tag => tags.push(commit(held, id)),
                    _ => others.push(commit(held, id)),
                }
                continue;
            }
            Hold::Inside(at, by) => inside(base, at, by),
            Hold::Ignored(at) => {
                edits.add("ignored file", path(base, at));
                continue;
            }
            Hold::OwnInStore(own) => format!("set up with {}", set_up(own).join(", ")),
            Hold::Stopped(kind) => format!("{} stopped in it", stopped(*kind)),
            Hold::UsedByAnotherProcess => "another process is writing in it".to_owned(),
            Hold::Locked { reason } if reason.is_empty() => "it is locked".to_owned(),
            Hold::Locked { reason } => format!("it is locked: {reason}"),
            Hold::StandsOnIt(at) => format!("the checkout {at} stands on it"),
            Hold::BisectGoesBackToIt(at) => format!("a bisect in {at} goes back to it"),
            Hold::BorrowsFromIt(at) => format!("the clone {} borrows from it", at.display()),
            Hold::ListedBy(ListedBy::Project(project)) => format!("project {project} lists it"),
            Hold::ListedBy(ListedBy::AsAnother(member)) => {
                format!("it is the clone at {member} too")
            }
            Hold::ListedBy(ListedBy::MayBe(project)) => {
                format!("project {project} may list it, for its list does not read")
            }
            Hold::LinkedElsewhere { .. } | Hold::Clone(_) | Hold::Entry(..) => continue,
            _ => "something only it has".to_owned(),
        });
    }
    let mut all = edits.said();
    all.extend(said);
    all.extend(unconfirmed.into_iter().map(|(silent, (tags, mut others))| {
        match tags.len() {
            0 | 1 => others.extend(tags),
            many => others.push(counted(many, "tag")),
        }
        format!("{}, and no answer from {silent}", others.join(", "))
    }));
    all
}

/// Why the clone or the checkout at `base` stays, a line for each reason.
pub(crate) fn stays(base: &Path, by: &[Hold], unknown: &[Doubt]) -> Vec<String> {
    let of_its_place = |hold: &Hold| {
        Some(match hold {
            Hold::Clone(at) if at.0 == base => "a clone of its own stands there".to_owned(),
            Hold::Clone(at) => format!("the repository {} is in it", below(base, &at.0)),
            Hold::LinkedElsewhere { store, .. } => {
                format!("it is a checkout of another clone, {store}")
            }
            Hold::Link { to, .. } => format!("a link to {} stands there", to.display()),
            Hold::NoRepository(_) => "it has no link to its clone any more".to_owned(),
            Hold::StoreGone(store) => format!("the clone it is a checkout of is gone, {store}"),
            Hold::PlaceOf(_) => crate::vcs::a_link_stands(&crate::vcs::link_on_the_way(base)?),
            _ => return None,
        })
    };
    let mut said: Vec<String> = by.iter().filter_map(of_its_place).collect();
    let rest = by.iter().filter(|hold| of_its_place(hold).is_none());
    said.extend(holds(base, &rest.cloned().collect::<Vec<_>>()));
    said.extend(doubts(unknown));
    said
}

/// The `commits` that nothing `names` but the log of a checkout or a store.
pub(crate) fn only_its_log(names: &str, commits: &[CommitId]) -> String {
    let ids: Vec<String> = commits.iter().map(|id| id.short().to_owned()).collect();
    let count = counted(ids.len(), "commit");
    format!(
        "{count} that only its log still {names}: {}",
        first_few(&ids)
    )
}

pub(crate) fn staged(record: &GoneRecord) -> String {
    format!("marked for the next commit: {}", first_few(&record.staged))
}

/// What the record of a checkout holds whose files are gone.
pub(crate) fn recorded(record: &GoneRecord) -> Vec<String> {
    let commits = record
        .commits
        .iter()
        .map(|id| format!("commit {}", id.short()));
    let own = record
        .own_refs
        .iter()
        .map(|(name, id)| format!("{name} ({})", id.short()));
    let staged = (!record.staged.is_empty()).then(|| staged(record));
    commits.chain(own).chain(staged).collect()
}

/// Why each remote of `store`, whose files stand at `home`, that is on this
/// machine counts for nothing once `run` is done; none where no commit of `by`
/// is only there.
pub(crate) fn lost(store: &StoreAt, home: &Path, run: &RunRemoves, by: &[Hold]) -> Vec<String> {
    if !by.iter().any(|hold| matches!(hold, Hold::Commit(..))) {
        return Vec::new();
    }
    let store = super::readers::opened(project_vcs().as_ref(), store, Some(home));
    let left = store.and_then(|store| RemotesLeft::read(&store, run));
    left.map(|left| left.lost).unwrap_or_default()
}

/// What only each repository of `by` holds, as a removal of `goes` leaves them,
/// and why a remote of its doesn't count.
pub(crate) fn insides(facts: &Facts, goes: &Path, base: &Path, by: &[Hold]) -> Vec<String> {
    let all = facts.inside.all().flat_map(|inside| &inside.0);
    let stores: BTreeMap<_, _> = all.map(|(at, it)| (at, &it.store)).collect();
    let mut run = RunRemoves::default();
    run.add(goes);
    stores.values().for_each(|store| run.add(&store.0));
    let said = |hold: &Hold| {
        let Hold::Inside(at, held) = hold else {
            return None;
        };
        let lost = stores.get(at).map(|store| lost(store, &at.0, &run, held));
        let lost = lost.into_iter().flatten().map(|lost| format!("; {lost}"));
        Some(inside(base, at, held) + &lost.collect::<String>())
    };
    by.iter().filter_map(said).collect()
}

/// What only the repository `at` holds.
fn inside(base: &Path, at: &CheckoutAt, by: &[Hold]) -> String {
    format!("{}: {}", below(base, &at.0), holds(&at.0, by).join(", "))
}

fn stopped(kind: StoppedKind) -> &'static str {
    match kind {
        StoppedKind::Replay => "a rebase",
        StoppedKind::Merge => "a merge",
        StoppedKind::Copy => "a cherry-pick",
        StoppedKind::Undo => "a revert",
        StoppedKind::Search => "a bisect",
        StoppedKind::Carry => "the carrying of edits onto a moved branch",
        StoppedKind::Other => "a write of rwv's own",
    }
}

fn persons<'a>(base: &Path, all: impl Iterator<Item = &'a Persons>) -> Vec<String> {
    let mut edits = Listed::default();
    let mut said = Vec::new();
    for one in all {
        match one {
            Persons::Edit(at) => edits.add("edited or untracked file", path(base, at)),
            Persons::StagedText(at) => edits.add("next-commit version", path(base, at)),
            Persons::Ignored(at) => edits.add("ignored file", path(base, at)),
            Persons::Commit(held, id) => said.push(commit(held, id)),
            Persons::Branch(at) => said.push(at.to_string()),
            Persons::RemoteTip(id) => said.push(format!("commit {}", id.short())),
            Persons::Record(_) => said.push("what was marked for the next commit".to_owned()),
        }
    }
    let mut all = edits.said();
    all.extend(said);
    all
}

/// What a restore point took in of the checkout at `base`.
pub(crate) fn kept(base: &Path, kept: &[Kept]) -> Vec<String> {
    let mut rwvs = Listed::default();
    let mut own = Vec::new();
    for kept in kept {
        match kept {
            Kept::GeneratedFile(at) => rwvs.add("generated file", path(base, at)),
            Kept::Region(at) => rwvs.add("generated part", path(base, &at.file)),
            Kept::Persons(one) => own.push(one),
        }
    }
    let mut all = persons(base, own.into_iter());
    all.extend(rwvs.said());
    all
}

/// The lines that tell what goes with the folder at `base`, named `label`,
/// and is kept nowhere. Read before it goes.
pub(crate) fn goes(label: &str, base: &Path, named: &[Noted]) -> Vec<String> {
    let mut ignored = Vec::new();
    // Told ahead of the repository they were in.
    let mut for_good = Vec::new();
    let (mut own, mut had) = (None, Vec::new());
    let mut said = Vec::new();
    let is_link = named.iter().any(|n| matches!(n, Noted::LinkGoes { .. }));
    for noted in named {
        match noted {
            Noted::IgnoredGoes(at) => {
                let file = at.as_told();
                let is_folder = file.is_dir() && !file.is_symlink();
                let end = if is_folder { "/" } else { "" };
                ignored.push((is_folder, format!("{}{end}", path(base, at))));
            }
            Noted::GoesForGood(one) => for_good.push(one),
            Noted::CloneGoes(at) => {
                let name = below(base, &at.0);
                let the = match name == label {
                    true => format!("{label}: the repository"),
                    false => format!("{label}: the repository {name}"),
                };
                let lost = persons(&at.0, for_good.drain(..)).join(", ");
                said.push(match lost.is_empty() {
                    true => format!("{the} went"),
                    false => format!("{the} went for good, with no restore point: {lost}"),
                });
                let own = own.take().map(|own| set_up(own).join(", "));
                said.extend(own.map(|own| format!("{the} was set up with {own}")));
                said.extend(had.drain(..).map(|had: String| format!("{the} had {had}")));
            }
            Noted::LinkGoes { to, .. } => said.push(format!(
                "{label}: a link to {} stood there; the link went, and what it leads to stays",
                to.display()
            )),
            Noted::OwnInStoreGoes(all) => own = Some(all),
            Noted::LoggedGo(all) => had.push(only_its_log("named", all)),
            Noted::TagsGo(names) => {
                let count = counted(names.len(), "tag");
                had.push(format!("{count} of its own: {}", first_few(names)));
            }
            Noted::UnaskedTagsGo(count) => had.push(format!(
                "{}; its remotes were not asked whether they have {}",
                counted(*count, "tag"),
                if *count == 1 { "it" } else { "them" }
            )),
            Noted::CloneElsewhere(store) => said.push(format!(
                "{label}: it was a checkout of the clone {store}, which still lists it"
            )),
            Noted::RecordGoes(_) if !is_link => said.push(format!(
                "{label}: its folder was gone, and its clone's record of it went"
            )),
            _ => {}
        }
    }
    ignored.sort();
    if !ignored.is_empty() {
        let names: Vec<String> = ignored.into_iter().map(|(_, name)| name).collect();
        let (count, few) = (names.len(), first_few(&names));
        said.insert(
            0,
            format!("{label}: {count} ignored went, kept nowhere: {few}"),
        );
    }
    if let Some(own) = own {
        said.push(format!(
            "{label}: the clone was set up with {}",
            set_up(own).join(", ")
        ));
    }
    said.extend(
        had.iter()
            .map(|had| format!("{label}: the clone had {had}")),
    );
    if !for_good.is_empty() {
        let all = persons(base, for_good.into_iter()).join(", ");
        said.push(format!(
            "{label}: gone for good, with no restore point: {all}"
        ));
    }
    said
}

fn set_up(own: &OwnInStore) -> Vec<String> {
    let all = [
        ("hook", &own.hooks),
        ("setting", &own.config),
        ("exclude line", &own.excludes),
    ];
    let one = |(kind, names): (&str, &Vec<String>)| {
        (!names.is_empty())
            .then(|| format!("{} ({})", counted(names.len(), kind), first_few(names)))
    };
    let own_identity = own.identity.iter().cloned();
    all.into_iter()
        .filter_map(one)
        .chain(own_identity)
        .collect()
}
