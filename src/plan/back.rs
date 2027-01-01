//! What takes back what a finished run changed, each thing by how it stands now,
//! or why one of them can't go back.

use super::part::PartAt;
use super::snapshot::{self, Snapshot};
use super::{
    clones, folder_of, linked, Between, Bytes, Change, Content, LeadsTo, Left, OfCheckout, OfFile,
    OfPart,
};
use crate::tree_path::TreePath;
use crate::vcs::{CommitId, OnCommit, Place, Places, Stages};
use crate::whose::change::{CheckoutAt, ConfigAt, RefAt};
use crate::whose::facts::Unread;
use crate::writer::Reached;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

/// A change that can't be taken back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotBack {
    pub change: Change,
    pub why: WhyNotBack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhyNotBack {
    /// The ref stands elsewhere than the run led it: there now, or nowhere.
    Moved(RefAt, Option<CommitId>),
    /// The checkout is on something else by now. A branch is still where the run led
    /// it.
    NotOn(RefAt),
    /// The checkout's folder isn't there. Its store may still have it on its branch.
    Gone,
    /// This checkout is on it, and does not leave it in the same plan.
    InUse(RefAt, CheckoutAt),
    /// This one stays. The run made it on the branch it made too, whatever it's on by
    /// now, or had it come to the branch, or the restore point holds what stood in it.
    StillOn(CheckoutAt),
    /// It's not as the run left it.
    Changed,
    /// Another one stands in its place.
    Another,
    /// The setting had or was given an address with a password, which rwv doesn't keep, so
    /// nobody can tell whose stands there. What it was before, with `***` for that.
    Hidden(ConfigAt, Vec<Bytes>),
    /// Paths of the checkout, each with what is in the way there.
    Paths(BTreeMap<TreePath, String>),
    /// What stood there before is nowhere any more.
    NotKept,
    /// Whatever was asked about it says why it has to stay.
    Stays(String),
    /// It's another weave's, or its store is gone.
    OutOfReach(String),
    Unread(String),
}

impl NotBack {
    /// Whether it can be left as it is, with the others of its run taken back.
    pub fn lets_the_rest_go(&self) -> bool {
        match (&self.change, &self.why) {
            (_, WhyNotBack::OutOfReach(_) | WhyNotBack::StillOn(_) | WhyNotBack::NotKept) => true,
            (Change::Clone(_) | Change::Linked(_), _) => true,
            (Change::Bits(_), why) => !matches!(why, WhyNotBack::Unread(_)),
            (Change::File(it), _) => it.sides.to.as_ref().is_some_and(Content::is_by_digest),
            (Change::Ref(_) | Change::Checkout(_) | Change::Part(_) | Change::Record(_), _) => {
                false
            }
        }
    }

    pub fn left(&self) -> Left {
        Left {
            thing: self.change.thing(),
            why: self.said(),
        }
    }

    fn said(&self) -> String {
        match &self.why {
            WhyNotBack::Moved(at, Some(tip)) => format!("{at} was moved to {}", tip.short()),
            WhyNotBack::Moved(at, None) => format!("{at} {}", snapshot::isnt_there(at)),
            WhyNotBack::NotOn(at) => format!("it's no longer on {at}"),
            WhyNotBack::Gone => "its folder is gone".to_owned(),
            WhyNotBack::InUse(at, by) => format!("{at} is in use in {by}"),
            WhyNotBack::StillOn(at) => match &self.change {
                Change::Ref(it) if matches!(it.at, RefAt::RestorePoint { .. }) => {
                    format!("it may hold what stood in {at}, which isn't brought back")
                }
                _ => format!("{at}, which came with it, stays"),
            },
            WhyNotBack::Changed => "it was changed since".to_owned(),
            WhyNotBack::Another => "another one stands there".to_owned(),
            WhyNotBack::Hidden(_, before) => format!(
                "an address in it had a password, which rwv doesn't keep, so what stands there \
                 is left to whoever set it; before it was {}",
                super::texts(before)
            ),
            WhyNotBack::Paths(paths) => {
                let paths = paths.iter().map(|(path, why)| format!("{path}: {why}"));
                paths.collect::<Vec<_>>().join("; ")
            }
            WhyNotBack::NotKept => match &self.change {
                Change::File(_) => {
                    "git doesn't have the file, so rwv kept no text of it, and \
                                    what stood there can't be brought back"
                }
                Change::Ref(_) => "the store no longer has what it held",
                Change::Record(_) => {
                    "its folder was gone already, so there is nothing to bring back"
                }
                Change::Checkout(_) => {
                    "what was stopped in it is gone, and no undo brings that back"
                }
                _ => "it was taken away for good",
            }
            .to_owned(),
            WhyNotBack::Stays(why) | WhyNotBack::OutOfReach(why) | WhyNotBack::Unread(why) => {
                why.clone()
            }
        }
    }
}

impl fmt::Display for NotBack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.left().fmt(f)
    }
}

impl From<Unread> for WhyNotBack {
    fn from(unread: Unread) -> Self {
        Self::Unread(snapshot::said(&unread))
    }
}

/// What takes a change back, with what else is to be said of it, or `None` where the
/// thing stands already as it did before.
pub(super) type Judged<C> = Result<Option<(Change<C>, Vec<Left>)>, WhyNotBack>;

/// What takes changes back in one plan: what came last goes first, or a folder that two
/// of them made isn't empty when the one that made it goes. Write bits are last.
#[derive(Debug)]
pub(super) struct Back<C> {
    pub(super) changes: Vec<Change<C>>,
    pub(super) left: Vec<Left>,
    pub(super) not_back: Vec<NotBack>,
}

fn submodules_of<C>(it: &OfCheckout<C>) -> impl Iterator<Item = CheckoutAt> + '_ {
    let paths = it.paths.iter();
    let paths = paths.filter(|(_, sides)| sides.iter().all(Place::is_a_submodules));
    paths.filter_map(|(path, _)| folder_of(it, path))
}

/// A checkout that is left has its branch stay, what comes from a clone goes before it,
/// and what a checkout is a submodule of brings it along.
fn turn(change: &Change) -> (usize, Option<&CheckoutAt>) {
    match change {
        Change::Linked(_) => (0, None),
        Change::Clone(_) => (1, None),
        Change::Checkout(it) => (2, Some(&it.at)),
        Change::Ref(_) => (3, None),
        Change::File(_) | Change::Part(_) | Change::Record(_) => (4, None),
        Change::Bits(_) => (5, None),
    }
}

/// `beside` is what the plan changes by its other leads.
pub(super) fn all<C: LeadsTo>(
    asking: &Snapshot<'_>,
    mut taken: Vec<Reached>,
    beside: &[Change<C>],
) -> Back<C> {
    taken.sort_by(|one, other| turn(one.change()).cmp(&turn(other.change())));
    let moves = taken.iter().filter_map(|of| match of.change() {
        Change::Ref(it) => Some(it.clone().reversed()),
        _ => None,
    });
    let mut moves: Vec<_> = moves.collect();
    moves.retain(|it| asking.tip_as::<CommitId>(&it.at).ok().as_ref() != Some(&it.to));

    let brought = beside.iter().filter_map(|change| match change {
        Change::Checkout(it) => Some(submodules_of(it)),
        _ => None,
    });
    let mut come: BTreeSet<CheckoutAt> = brought.flatten().collect();
    // By the branch that each is on, and by its store.
    let (mut stay, mut ended) = (BTreeMap::new(), BTreeMap::new());
    let mut changes: Vec<(_, Change<C>)> = Vec::new();
    let (mut left, mut not_back) = (Vec::new(), Vec::new());
    for of in taken {
        let others = beside
            .iter()
            .chain(changes.iter().map(|(_, change)| change));
        let judged = match of.change() {
            Change::Linked(it) => {
                let judged = linked::back(asking, it, &moves);
                let stands = it.branch().filter(|_| !it.is_taken_away());
                if let (Err(_), Some(branch)) = (&judged, stands) {
                    stay.insert(RefAt::Branch(branch), it.sides.at.clone());
                }
                judged
            }
            Change::Clone(it) => {
                let linked = others.filter_map(|change| match change {
                    Change::Linked(it) => Some(it.sides.at.0.clone()),
                    _ => None,
                });
                clones::back(asking, it, &linked.collect())
            }
            Change::Checkout(it) => {
                let is_alone = !it.switches() && it.head.to.branch.is_none();
                let comes_along = is_alone && come.contains(&it.at);
                let judged = match comes_along {
                    true => Ok(None),
                    false => checkout(asking, it, &moves),
                };
                if comes_along || matches!(judged, Ok(Some(_))) {
                    come.extend(submodules_of(it));
                }
                if judged == Err(WhyNotBack::NotKept) {
                    stay.insert(it.led_by(&it.head.to), it.at.clone());
                    ended.insert(it.store().clone(), it.at.clone());
                }
                judged
            }
            Change::Ref(it) => {
                let stays = match &it.at {
                    RefAt::RestorePoint { store, .. } => {
                        ended.get(store).filter(|_| it.to.is_some())
                    }
                    at => stay.get(at),
                };
                match stays {
                    Some(at) => Err(WhyNotBack::StillOn(at.clone())),
                    None => of_ref(asking, it, others),
                }
            }
            Change::File(it) => file(asking, it),
            Change::Part(it) => part(asking, it),
            Change::Record(_) => Err(WhyNotBack::NotKept),
            Change::Bits(it) => match asking.bits(&it.sides.at, &it.store) {
                Ok(bits) => match bits.closed {
                    Some(why) => Err(WhyNotBack::Stays(why)),
                    None => goes(Change::Bits(it.clone().reversed())),
                },
                Err(unread) => Err(unread.into()),
            },
        };
        match judged {
            Ok(None) => {}
            Ok(Some((change, named))) => {
                let is_bits = matches!(change, Change::Bits(_));
                changes.push(((is_bits, Reverse(of.nth())), change));
                left.extend(named);
            }
            Err(why) => {
                let change = of.into_change();
                not_back.push(NotBack { change, why });
            }
        }
    }
    changes.sort_by_key(|(order, _)| *order);
    Back {
        changes: changes.into_iter().map(|(_, change)| change).collect(),
        left,
        not_back,
    }
}

fn goes<C>(change: Change<C>) -> Judged<C> {
    Ok(Some((change, Vec::new())))
}

fn of_ref<'c, C: LeadsTo + 'c>(
    asking: &Snapshot<'_>,
    was: &Between<RefAt, Option<CommitId>>,
    others: impl Iterator<Item = &'c Change<C>> + Clone,
) -> Judged<C> {
    let tip = asking.tip_as::<CommitId>(&was.at)?;
    if tip == was.from {
        return Ok(None);
    }
    if tip != was.to {
        return Err(WhyNotBack::Moved(was.at.clone(), tip));
    }
    if let (RefAt::RestorePoint { store, .. }, Some(held)) = (&was.at, &was.from) {
        if !asking.lacks(store, &[held.as_str()].into())?.is_empty() {
            return Err(WhyNotBack::NotKept);
        }
    }
    let leaves = |by: &CheckoutAt| {
        others.clone().any(|change| match change {
            Change::Linked(it) => it.is_taken_away() && it.sides.at == *by,
            Change::Checkout(it) => it.switches() && it.at == *by,
            _ => false,
        })
    };
    let on_it = asking.in_use(&was.at)?.into_iter();
    let mut on_it = on_it.map(|at| snapshot::checkout_named(&at));
    if let Some(by) = on_it.find(|by| !leaves(by)) {
        return Err(WhyNotBack::InUse(was.at.clone(), by));
    }
    goes(Change::Ref(Between {
        at: was.at.clone(),
        from: was.to.clone().map(C::there),
        to: was.from.clone().map(C::there),
    }))
}

fn file<C>(asking: &Snapshot<'_>, was: &OfFile) -> Judged<C> {
    let stands = asking.content_of(&was.sides.at)?;
    match &was.sides {
        sides if stands == sides.from => Ok(None),
        sides if sides.from.as_ref().is_some_and(Content::is_by_digest) => Err(WhyNotBack::NotKept),
        sides if stands == sides.to => goes(Change::File(was.clone().reversed())),
        _ => Err(WhyNotBack::Changed),
    }
}

fn part<C>(asking: &Snapshot<'_>, was: &OfPart) -> Judged<C> {
    let stands = asking.part_of(&was.sides.at)?;
    let mut both = was.sides.from.iter().chain(&was.sides.to);
    if let (PartAt::Config(at), true) = (&was.sides.at, both.any(Bytes::has_hidden)) {
        let stands: Vec<_> = stands.iter().map(Bytes::hidden).collect();
        return match stands == was.sides.from {
            true => Ok(None),
            false => Err(WhyNotBack::Hidden(at.clone(), was.sides.from.clone())),
        };
    }
    match &was.sides {
        sides if stands == sides.from => Ok(None),
        sides if stands == sides.to => goes(Change::Part(was.clone().reversed())),
        _ => Err(WhyNotBack::Changed),
    }
}

/// `moves` are the refs that are taken back in the same plan.
fn checkout<C: LeadsTo>(
    asking: &Snapshot<'_>,
    was: &OfCheckout,
    moves: &[Between<RefAt, Option<CommitId>>],
) -> Judged<C> {
    if matches!(was.at.0.try_exists(), Ok(false)) {
        return Err(WhyNotBack::Gone);
    }
    if was.ends.is_some() {
        return Err(WhyNotBack::NotKept);
    }
    let paths = match stands_as_it_was_left(asking, was) {
        Ok(paths) => paths,
        Err(why) => {
            let is_back = is_alone_on(asking, was, &was.head.from).is_ok()
                && paths_stand(asking, was, was.side(0))
                    .is_ok_and(|conflicts| conflicts.is_empty());
            return if is_back { Ok(None) } else { Err(why) };
        }
    };
    asking.has_the_texts_of(was)?;
    has_what_is_kept_out(asking, was)?;
    if was.switches() {
        // What it left in conflict itself is asked about with its paths.
        let in_conflict = paths.values().any(|[stands, _]| stands.stages().is_some());
        if !in_conflict {
            if let Some(why) = asking.keeps_from_switching(&was.at, was.store())? {
                return Err(WhyNotBack::Stays(why));
            }
        }
        if was.head.from.branch.is_some() {
            let left = was.led_by(&was.head.from);
            let comes_there = moves
                .iter()
                .any(|it| it.at == left && it.to.as_ref() == Some(&was.head.from.commit));
            let tip = asking.tip_as::<CommitId>(&left)?;
            if !comes_there && tip.as_ref() != Some(&was.head.from.commit) {
                return Err(WhyNotBack::Moved(left, tip));
            }
            let was_there = |by: &CheckoutAt| was.shared(was.head.from.branch.as_ref(), by);
            if let Some(by) = asking.in_use(&left)?.into_iter().find(|by| !was_there(by)) {
                return Err(WhyNotBack::InUse(left, by));
            }
        }
    }
    let there = |on: &OnCommit| OnCommit {
        branch: on.branch.clone(),
        commit: C::there(on.commit.clone()),
    };
    goes(Change::Checkout(OfCheckout {
        at: was.at.clone(),
        head: Between {
            at: was.store().clone(),
            from: there(&was.head.to),
            to: there(&was.head.from),
        },
        paths: Arc::new(paths),
        bit: was.bit,
        ends: None,
        others: was.others.clone(),
    }))
}

/// Of what no commit has and the entry holds no text of.
fn has_what_is_kept_out(asking: &Snapshot<'_>, was: &OfCheckout) -> Result<(), WhyNotBack> {
    let kept_out: Vec<_> = was.kept_out().collect();
    let texts: BTreeSet<&str> = kept_out.iter().map(|(_, text)| text.id.as_str()).collect();
    if texts.is_empty() {
        return Ok(());
    }
    let lacks = asking.lacks(was.store(), &texts)?;
    let gone = kept_out
        .into_iter()
        .filter(|(_, text)| lacks.contains(&text.id));
    let why = "git doesn't have the file, and the restore point that had its text is gone";
    let gone: BTreeMap<_, _> = gone
        .map(|(path, _)| (path.clone(), why.to_owned()))
        .collect();
    match gone.is_empty() {
        true => Ok(()),
        false => Err(WhyNotBack::Paths(gone)),
    }
}

fn is_alone_on(asking: &Snapshot<'_>, was: &OfCheckout, on: &OnCommit) -> Result<(), WhyNotBack> {
    let of = was.led_by(on);
    let tip = asking.tip_as::<CommitId>(&of)?;
    if tip.is_none() && matches!(of, RefAt::Head { .. }) {
        return Err(WhyNotBack::NotOn(of));
    }
    if tip.as_ref() != Some(&on.commit) {
        return Err(WhyNotBack::Moved(of, tip));
    }
    let on_it = asking.in_use(&of)?;
    let is_it = |at: &CheckoutAt| snapshot::checkout_named(at) == was.at;
    if !on_it.iter().any(is_it) {
        return Err(WhyNotBack::NotOn(of));
    }
    let may_be = |at: &CheckoutAt| is_it(at) || was.shared(on.branch.as_ref(), at);
    match on_it.into_iter().find(|at| !may_be(at)) {
        Some(by) => Err(WhyNotBack::InUse(of, by)),
        None => Ok(()),
    }
}

/// Those of `paths` that are in conflict though they're asked for as committed.
fn paths_stand(
    asking: &Snapshot<'_>,
    was: &OfCheckout,
    paths: Places,
) -> Result<BTreeMap<TreePath, Stages>, WhyNotBack> {
    let stand = asking.stand(&was.at, was.store(), &paths)?;
    match stand.closed {
        Some(why) => Err(WhyNotBack::Stays(why)),
        None => {
            let mut differ = stand.differ;
            let left_out = stand.left_out.into_iter();
            let why = "it has no file since, for git is told to leave it out";
            differ.extend(left_out.map(|path| (path, why.to_owned())));
            match differ.is_empty() {
                true => Ok(stand.conflicts),
                false => Err(WhyNotBack::Paths(differ)),
            }
        }
    }
}

/// The way back of its paths. One that the run left in conflict may have been put
/// back to the commit's own since: nothing of a person's is in that.
fn stands_as_it_was_left(
    asking: &Snapshot<'_>,
    was: &OfCheckout,
) -> Result<BTreeMap<TreePath, [Place; 2]>, WhyNotBack> {
    is_alone_on(asking, was, &was.head.to)?;
    let as_committed = |place: Place| match place {
        Place::InConflict {
            file: Some(file), ..
        } if !file.is_submodule() => Place::Committed(Some(file)),
        other => other,
    };
    let left = was.side(1).into_iter();
    let left = left.map(|(path, place)| (path, as_committed(place)));
    let conflicts = paths_stand(asking, was, left.collect())?;
    let mut otherwise = BTreeMap::new();
    let mut paths = BTreeMap::new();
    for (path, [before, left]) in &*was.paths {
        let stages = conflicts.get(path);
        if stages.is_some_and(|stages| Some(stages) != left.stages()) {
            let why = "it's in conflict, and not as it was left".to_owned();
            otherwise.insert(path.clone(), why);
        }
        let stands = match stages {
            Some(_) => left.clone(),
            None => as_committed(left.clone()),
        };
        paths.insert(path.clone(), [stands, before.clone()]);
    }
    if !otherwise.is_empty() {
        return Err(WhyNotBack::Paths(otherwise));
    }
    paths.retain(|_, [stands, before]| !stands.is_as(before));
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{Draft, NoneBack, Plan, Planned};
    use crate::vcs::WriteBit;
    use crate::whose::change::Thing;
    use crate::writer::on_disk::sample::{below, git, made, text, that_go_back, Kind, Weave};
    use crate::writer::{Ended, Writer};
    use std::path::Path;
    use std::path::PathBuf;

    const EMPTY: &str = "an empty folder";

    fn last(writer: &Writer<'_>, weave: &Weave) -> Vec<Reached> {
        let kept = writer.finished(&weave.store("a")).unwrap();
        let (reached, out_of_reach) = writer.within_reach(kept[0].as_ref().unwrap());
        assert_eq!(out_of_reach, []);
        reached
    }

    fn write(weave: &Weave, plan: &Plan) -> Ended {
        let went = weave.writer().write(plan, &weave.typed("write")).this;
        went.unwrap().unwrap()
    }

    fn undone(weave: &Weave) -> Result<Plan, NoneBack> {
        let writer = weave.writer();
        let kept = writer.finished(&weave.store("a")).unwrap();
        writer.taking_back(kept[0].as_ref().unwrap()).unwrap()
    }

    /// Every file with how it can be read and written, and what git says of each store
    /// and each checkout, but for the log of runs and for checkouts that are gone.
    fn looks(weave: &Weave) -> BTreeMap<PathBuf, String> {
        let mut looks = BTreeMap::new();
        for file in below(&weave.dir) {
            let is_gits = |at: &Path| at.file_name().is_some_and(|name| name == ".git");
            if is_gits(&file) || file.ends_with(".git/HEAD") {
                let of_it = file.ancestors().find(|at| is_gits(at)).unwrap();
                let at = of_it.parent().unwrap();
                let git = |args: &[&str]| git(at, &[&["--no-optional-locks"], args].concat());
                let refs = git(&["for-each-ref"]);
                let refs = refs.lines().filter(|line| !line.contains("refs/rwv/"));
                let list = git(&["worktree", "list", "--porcelain"]);
                let list = list.split("\n\n").filter(|one| !one.contains("prunable"));
                let says = [
                    refs.collect::<Vec<_>>().join("\n"),
                    list.collect(),
                    git(&["status", "--porcelain", "-b", "--ignored"]),
                    git(&["ls-files", "-s"]),
                    git(&["config", "--local", "--list"]),
                ];
                looks.insert(at.to_path_buf(), says.join("\n"));
            }
            let is_in_store = file.ancestors().skip(1).any(is_gits);
            if is_in_store && !file.ends_with("info/exclude") {
                continue;
            }
            if is_in_store {
                // A line that comes back comes to the end.
                let text = std::fs::read_to_string(&file).unwrap();
                let mut lines: Vec<_> = text.lines().collect();
                lines.sort_unstable();
                looks.insert(file, lines.join("\n"));
                continue;
            }
            let meta = file.symlink_metadata().unwrap();
            let says = match meta.is_symlink() {
                true => format!("{:?}", std::fs::read_link(&file).unwrap()),
                false => String::from_utf8_lossy(&std::fs::read(&file).unwrap()).into_owned(),
            };
            #[cfg(unix)]
            let says = {
                use std::os::unix::fs::PermissionsExt;
                // Whether a group can write is not brought back.
                format!("{:o} {says}", meta.permissions().mode() & 0o700)
            };
            looks.insert(file, says);
        }
        let mut folders = vec![weave.dir.clone()];
        while let Some(folder) = folders.pop() {
            let inside = std::fs::read_dir(&folder).unwrap();
            let inside: Vec<_> = inside.map(|entry| entry.unwrap()).collect();
            if inside.is_empty() {
                looks.insert(folder, EMPTY.to_owned());
            }
            let below = inside.iter().filter(|entry| entry.file_name() != ".git");
            let below = below.filter(|entry| entry.file_type().unwrap().is_dir());
            folders.extend(below.map(std::fs::DirEntry::path));
        }
        // Where the writer keeps what a run is in the middle of.
        looks.remove(&weave.dir.join(".rwv-entries"));
        looks
    }

    #[test]
    fn what_came_last_goes_first_in_whatever_order_it_is_asked_for() {
        let (_dir, weave) = made();
        let plan = weave.plan_of_all(&[Kind::Ref, Kind::File, Kind::Checkout, Kind::Config]);
        write(&weave, &plan);
        let mut came = last(&weave.writer(), &weave);
        let things =
            |changes: &[Change]| -> Vec<Thing> { changes.iter().map(Change::thing).collect() };
        let mut expected = things(plan.changes());
        expected.reverse();
        for _ in 0..2 {
            let undo = weave.plan(|draft| {
                for change in &came {
                    draft.takes_back(change.clone());
                }
            });
            assert_eq!(things(undo.changes()), expected);
            came.reverse();
        }
    }

    #[test]
    fn a_change_of_every_kind_goes_back_to_the_weave_as_it_was() {
        let each = Kind::ALL.iter().map(std::slice::from_ref);
        let mut differ = Vec::new();
        for kinds in each.chain([Kind::ALL]) {
            let (_dir, weave) = made();
            // What a tool wrote in a checkout that goes isn't brought back with it.
            let output = weave.dir.join("leaves").join(Weave::OUTPUTS[0]);
            std::fs::remove_dir_all(output).unwrap();
            let mut plan = weave.plan_of_all(kinds);
            if !plan.changes_a_store() {
                // No store would keep its entry.
                plan = weave.plan_of_all(&[&[Kind::Ref], kinds].concat());
            }
            let goes_back = that_go_back(plan.changes());
            let stood = looks(&weave);
            let mut before = stood.clone();
            for change in plan.changes() {
                let Change::Clone(it) = change else {
                    continue;
                };
                // One that was brought to its place goes for good, to be brought again.
                if it.sides.from.is_none() || it.is_taken_away() {
                    before.retain(|at, _| !it.places().any(|gone| at.strip_prefix(gone).is_ok()));
                    let lay_in = it.waits.iter().filter_map(|at| at.parent());
                    let is_empty =
                        |at: &&Path| !before.keys().any(|it| it.strip_prefix(at).is_ok());
                    let empty: Vec<_> = lay_in.filter(is_empty).map(Path::to_path_buf).collect();
                    before.extend(empty.into_iter().map(|at| (at, EMPTY.to_owned())));
                }
            }
            write(&weave, &plan);
            // Git has no more to say of a record that is gone than while it was prunable.
            assert!(
                looks(&weave) != stood || kinds == [Kind::Record],
                "{kinds:?}"
            );
            let undo = undone(&weave).unwrap();
            let left: Vec<_> = undo.left().iter().map(|left| left.thing.clone()).collect();
            let for_good = plan.changes().iter();
            let for_good = for_good.filter(|change| !goes_back.contains(change));
            let named = |left: &&Left| left.why.starts_with("its folder isn't there");
            let missing = undo.left().iter().filter(named).count();
            assert_eq!(left.len() - missing, for_good.count(), "{kinds:?}: {undo}");
            assert_eq!(
                undo.does_nothing(),
                goes_back.is_empty(),
                "{kinds:?}: {undo}"
            );
            if !undo.does_nothing() {
                write(&weave, &undo);
            }
            let after = looks(&weave);
            for at in before.keys().chain(after.keys()) {
                let sides = [&before, &after].map(|looks| looks.get(at).map_or("", String::as_str));
                let [was, is] = sides.map(|text| text.lines().collect::<BTreeSet<_>>());
                if before.get(at) != after.get(at) {
                    let lines: Vec<_> = was.symmetric_difference(&is).collect();
                    differ.push(format!("{kinds:?}: {}: {lines:?}", at.display()));
                }
            }
            assert_eq!(weave.left_by_rwv(), Vec::<PathBuf>::new());
        }
        assert_eq!(differ, Vec::<String>::new());
    }

    #[test]
    fn what_somebody_did_with_a_thing_since_is_the_no_for_that_and_for_no_other() {
        let (_dir, weave) = made();
        write(&weave, &weave.plan_of_all(Kind::ALL));
        let all = last(&weave.writer(), &weave);
        let n_of = |kind: Kind| {
            let is_it = |one: &Reached| Kind::of(one.change()) == kind;
            all.iter().position(is_it).unwrap()
        };
        for kind in Kind::ALL {
            let (_dir, weave) = made();
            write(&weave, &weave.plan_of_all(Kind::ALL));
            let writer = weave.writer();
            let all = last(&writer, &weave);
            let nos = || {
                let takes = |draft: &mut Draft| {
                    for change in &all {
                        draft.takes_back(change.clone());
                    }
                };
                writer.snapshot().why_not_back(&takes).unwrap()
            };
            let before = nos();
            assert!(
                before.iter().all(|it| it.why == WhyNotBack::NotKept),
                "{before:?}"
            );
            let change = all[n_of(*kind)].change();
            if !weave.disturb(change) {
                assert_eq!(*kind, Kind::Excluded);
                continue;
            }
            let mut after = nos();
            after.retain(|it| !before.contains(it));
            let lets = after.iter().all(NotBack::lets_the_rest_go);
            let is_it = |it: &NotBack| match (kind, &it.why) {
                (Kind::Ref, WhyNotBack::Moved(RefAt::Branch(_), Some(_))) => !lets,
                (Kind::File | Kind::Config, WhyNotBack::Changed) => !lets,
                (Kind::Region, WhyNotBack::Unread(why)) => {
                    !lets && why.contains("somebody changed it")
                }
                (Kind::Checkout, WhyNotBack::Paths(paths)) => {
                    !lets && paths.keys().eq([&"changes".into()])
                }
                (Kind::Linked, WhyNotBack::Stays(why)) => lets && why.contains("theirs"),
                (Kind::Linked, WhyNotBack::StillOn(_)) => {
                    lets && matches!(it.change, Change::Ref(_))
                }
                _ => false,
            };
            println!("{kind:?}: {after:?}");
            match kind {
                // Its write bits go back, and the edit stays.
                Kind::Bits => assert_eq!(after, []),
                // These went for good, whatever stands there since.
                Kind::Folder | Kind::Record => assert_eq!(after, []),
                Kind::Clone => assert_eq!(after.len(), 1),
                Kind::Linked => assert!(after.len() == 2 && after.iter().all(is_it), "{after:?}"),
                _ => assert!(after.len() == 1 && after.iter().all(is_it), "{after:?}"),
            }
        }
    }

    /// Somebody put one thing back by hand.
    #[test]
    fn what_stands_as_before_keeps_nothing_from_going_back_and_is_no_change() {
        let (_dir, weave) = made();
        let kinds = [Kind::Ref, Kind::File, Kind::Checkout, Kind::Config];
        let plan = weave.plan_of_all(&kinds);
        write(&weave, &plan);
        let member = weave.member().0;
        git(&member, &["reset", "-q", "--hard", "refs/x/before"]);
        let at = weave.dir.join("a");
        git(&at, &["update-ref", "refs/heads/moves", "refs/x/one"]);
        git(&at, &["config", "rwv.changes", "old"]);
        std::fs::remove_file(weave.note("made")).unwrap();
        let undo = undone(&weave).unwrap();
        assert_eq!(undo.left(), []);
        let things: Vec<_> = undo.changes().iter().map(Change::thing).collect();
        for back in [
            Thing::Ref(weave.branch("a", "moves")),
            Thing::Checkout(weave.member()),
            Thing::Config(weave.key("a", "changes")),
            weave.file("made").thing(),
        ] {
            assert!(
                !things.iter().any(|it| it.to_string() == back.to_string()),
                "{back}"
            );
        }
        assert_eq!(things.len(), plan.changes().len() - 4);
        write(&weave, &undo);
        assert_eq!(
            weave.stands("b", "refs/heads/back"),
            Some(weave.commit("b", "three").to_string())
        );
    }

    /// The files of its commit stand, and one of the person's beside them.
    #[test]
    fn a_checkout_that_is_back_in_part_is_no_more_back_than_before() {
        let (_dir, weave) = made();
        write(&weave, &weave.plan_of_all(&[Kind::Checkout]));
        let member = weave.member().0;
        git(&member, &["reset", "-q", "--hard", "refs/x/before"]);
        std::fs::write(member.join("changes"), "theirs").unwrap();
        let Err(NoneBack::For(not_back)) = undone(&weave) else {
            panic!("it goes back");
        };
        assert!(matches!(
            not_back[..],
            [NotBack {
                why: WhyNotBack::Moved(..),
                ..
            }]
        ));
    }

    fn sets(weave: &Weave, at: &ConfigAt, value: &str) {
        let args = ["config", "--replace-all", &at.key, value];
        git(&weave.dir.join("a"), &args);
    }

    /// The setting's address had a password on the side that it says, or on both.
    #[test]
    fn a_password_that_rwv_does_not_keep_is_never_written_over_and_its_line_comes_first() {
        let [old, new] = ["https://old@h/x", "https://new@h/y"];
        let [plain, other] = ["https://h/x", "https://h/y"];
        for (from, to, hides) in [
            (old, new, "https://***@h/x"),
            (old, other, "https://***@h/x"),
            (plain, new, plain),
        ] {
            let (_dir, weave) = made();
            let at = weave.key("a", "address");
            sets(&weave, &at, from);
            let plan = weave.plan(|draft| {
                draft.sets(at.clone(), vec![Bytes(to.into())]);
                draft.sets(weave.key("a", "beside"), vec![Bytes(b"set".to_vec())]);
            });
            write(&weave, &plan);
            let theirs = "https://a-persons-own@h/y";
            for stands in [to, theirs] {
                sets(&weave, &at, stands);
                let Err(NoneBack::For(not_back)) = undone(&weave) else {
                    panic!("{from} to {to}, now {stands}: it goes back");
                };
                let [NotBack { why, .. }] = &not_back[..] else {
                    panic!("{not_back:?}");
                };
                let expected = WhyNotBack::Hidden(at.clone(), vec![Bytes(hides.into())]);
                assert_eq!(*why, expected);
                assert_eq!(weave.values("a", "rwv.address"), [stands]);
                assert_eq!(weave.values("a", "rwv.beside"), ["set"]);
            }
            let typed = if from == plain {
                plain
            } else {
                "https://yet-another@h/x"
            };
            sets(&weave, &at, typed);
            let undo = undone(&weave).unwrap();
            assert_eq!(undo.changes().len(), 1, "{undo}");
            write(&weave, &undo);
            assert_eq!(weave.values("a", "rwv.address"), [typed]);
            assert!(weave.values("a", "rwv.beside").is_empty());
        }
    }

    #[test]
    fn write_bits_taken_back_say_how_a_checkout_led_beside_them_comes() {
        for role in [None, Some(WriteBit::ReadOnly)] {
            let (_dir, weave) = made();
            let at = CheckoutAt(weave.dir.join("c"));
            let head = weave.head_of(&at, "c");
            write(&weave, &weave.plan_of_all(&[Kind::Bits]));
            let writer = weave.writer();
            let mut taken = last(&writer, &weave).remove(0);
            if let Some(role) = role {
                taken = taken.by_role(role);
            }
            let plan = weave.plan(|draft| {
                let two = weave.commit("c", "two");
                draft.brings(at.clone(), head.clone(), two, WriteBit::ReadOnly, &[]);
                draft.takes_back(taken.clone());
            });
            write(&weave, &plan);
            let f = at.0.join("f");
            assert_eq!(std::fs::read(&f).unwrap(), b"two");
            let is_read_only = f.metadata().unwrap().permissions().readonly();
            assert_eq!(is_read_only, role.is_some());
        }
    }

    #[test]
    fn a_thing_that_is_led_and_taken_back_in_one_plan_has_two_ends() {
        let (_dir, weave) = made();
        write(&weave, &weave.plan_of_all(&[Kind::Ref, Kind::File]));
        let writer = weave.writer();
        let taken = last(&writer, &weave);
        let planned = crate::plan::planned(&writer.snapshot(), &|_, mut draft: Draft| {
            draft.writes(weave.file("changes"), text("another"));
            for change in &taken {
                draft.takes_back(change.clone());
            }
            Ok(Planned::Plan(draft))
        });
        let Planned::Refused(why) = planned.unwrap() else {
            panic!("it was planned");
        };
        assert!(why.contains("two ends"), "{why}");
    }
}
