//! What [`judge`] says of a removal beside what the verb answered, for the
//! test build alone.
//!
//! `RWV_TEST_COMPARE=<file>` makes every removal append three lines of JSON to
//! `<file>`: that it began, how each thing of its list compares, and that it
//! ended. A removal that ended without the middle one was not compared. The
//! verb answers as it does without the variable: what is read is read before
//! it writes, starts no process a trace counts, and changes no file, which the
//! middle line says too.

use super::change::{Change, CheckoutAt, RecordAt, RefAt, StoreAt, Thing};
use super::facts::{Facts, Stands, WhyUnread};
use super::readers::Holders;
use super::removal::{journal_in, Asked, Removal, Said};
use super::{judge, Doubt, Hold, Kept, Noted, Persons, Seen, Verdict};
use crate::deletion::{Outcome, Reason};
use crate::diagnosis::{Report, State};
use crate::refusal::RefusalKind;
use crate::vcs::HeldKind;
use crate::views::Views;
use crate::workweave::Discarded;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

pub(crate) const VARIABLE: &str = "RWV_TEST_COMPARE";

/// Note that a removal is on its way, compared or not.
pub(crate) fn removes() {
    if let Some(file) = std::env::var_os(VARIABLE) {
        let line = json!({ "event": "removes" }).to_string();
        crate::test_pause::append(file.as_ref(), &line);
    }
}

/// What a removal that went through says it did.
#[derive(Default)]
pub(crate) struct Did<'a> {
    pub(crate) discarded: Option<&'a Discarded>,
    pub(crate) branches: Option<&'a Outcome>,
}

/// Run `verb` with what [`judge`] says of the same removal read before it, and
/// write down how the two compare.
pub(crate) fn beside<'a, T>(
    asked: impl FnOnce(&Views) -> anyhow::Result<Beside<'a>>,
    verb: impl FnOnce() -> anyhow::Result<T>,
    did: impl Fn(&T) -> Did<'_>,
) -> anyhow::Result<T> {
    let Some(file) = std::env::var_os(VARIABLE).map(PathBuf::from) else {
        return verb();
    };
    let line = |line: serde_json::Value| crate::test_pause::append(&file, &line.to_string());
    line(json!({ "event": "begins" }));
    let views = Views::new();
    let read = crate::test_pause::untraced(|| asked(&views).and_then(|asked| read(&views, asked)));
    let answer = verb();
    match read {
        Ok(read) => {
            let today = match &answer {
                Ok(done) => Ok(did(done)),
                Err(why) => Err(why),
            };
            line(crate::test_pause::untraced(|| read.compared(today)));
        }
        Err(why) => line(json!({
            "event": "compared",
            "unplanned": format!("{why:#}"),
            "refused": answer.is_err(),
        })),
    }
    line(json!({ "event": "ended" }));
    answer
}

pub(crate) struct Beside<'a> {
    pub(crate) asked: Asked<'a>,
    pub(crate) said: Said,
}

struct Read {
    primary: PathBuf,
    plan: Removal,
    changes: Vec<Change>,
    said: Said,
    facts: Facts,
    verdicts: Vec<Verdict>,
    stores: BTreeMap<StoreAt, Holders>,
    touched: Vec<PathBuf>,
    /// A removal cut short, or refused, had left its note.
    was_on_its_way: bool,
}

fn read(views: &Views, beside: Beside) -> anyhow::Result<Read> {
    let Beside { asked, said } = beside;
    let plan = Removal::planned(views, &asked)?;
    let mut below: BTreeSet<PathBuf> = plan.root.iter().map(|root| root.0.clone()).collect();
    let of_checkouts = plan.checkouts.iter().map(|goes| goes.of.clone());
    let of_branches = plan.branches.iter().map(|goes| goes.at.store.clone());
    let stores: BTreeSet<StoreAt> = of_checkouts.chain(of_branches).collect();
    below.extend(stores.iter().map(|store| store.0.clone()));
    let before = stamps(&below);
    let facts = plan.facts(views, &asked);
    let after = stamps(&below);
    let changes = plan.changes();
    let verdicts = judge(&facts, &changes, &plan.words(&said, &facts));
    let held = |store: StoreAt| Some((store.clone(), Holders::read(asked.vcs, &store).ok()?));
    Ok(Read {
        primary: asked.primary.0.clone(),
        said,
        verdicts,
        stores: stores.into_iter().filter_map(held).collect(),
        touched: before
            .iter()
            .chain(&after)
            .filter(|(at, stamp)| before.get(*at) != Some(stamp) || after.get(*at) != Some(stamp))
            .map(|(at, _)| at.clone())
            .collect(),
        was_on_its_way: plan
            .root
            .as_ref()
            .is_some_and(|root| journal_in(root).exists()),
        plan,
        changes,
        facts,
    })
}

/// Every file and folder below `roots`, with its size, its mode and when it
/// was last written.
fn stamps(roots: &BTreeSet<PathBuf>) -> BTreeMap<PathBuf, String> {
    let mut found = BTreeMap::new();
    let mut pending: Vec<PathBuf> = roots.iter().cloned().collect();
    while let Some(at) = pending.pop() {
        let Ok(meta) = at.symlink_metadata() else {
            continue;
        };
        if let (true, Ok(entries)) = (meta.is_dir(), std::fs::read_dir(&at)) {
            pending.extend(entries.flatten().map(|entry| entry.path()));
        }
        let (size, mode, written) = (meta.len(), meta.permissions(), meta.modified().ok());
        found.insert(at, format!("{size} {mode:?} {written:?}"));
    }
    found
}

/// What the verb says of one thing.
#[derive(Debug, Default)]
struct Today {
    /// It refuses over it, for this.
    asks: BTreeSet<&'static str>,
    keeps: BTreeSet<&'static str>,
    /// It goes on and leaves it, for this.
    leaves: Option<&'static str>,
    goes: bool,
}

#[derive(Debug, Default)]
struct Judged {
    holds: BTreeSet<&'static str>,
    keeps: BTreeSet<&'static str>,
    names: BTreeSet<&'static str>,
    unread: BTreeSet<String>,
}

impl Read {
    fn compared(&self, today: Result<Did, &anyhow::Error>) -> serde_json::Value {
        let why = today.as_ref().err().map(|why| format!("{why:#}"));
        let refused = today.as_ref().err().map(|why| self.refused(why));
        let mut differences = Vec::new();
        let mut says = Vec::new();
        let mut mixed = Vec::new();
        for (change, verdict) in self.changes.iter().zip(&self.verdicts) {
            let thing = change.thing();
            let judged = self.judged(&thing, verdict);
            let today = match (&today, &refused) {
                (Ok(did), _) => self.done(&thing, did),
                (Err(_), Some(refused)) => refused.of(&thing),
                (Err(_), None) => unreachable!("a refusal was read above"),
            };
            let of = kind(&thing);
            let mut found = differences_in(&thing, &judged, &today, refused.as_ref(), &self.said);
            for what in &mut found {
                what.push_str(self.in_which_case(&thing, &judged, what));
            }
            for what in found {
                differences.push(json!({
                    "of": of,
                    "what": what,
                    "thing": thing.to_string(),
                    "verdict": format!("{verdict:?}"),
                }));
            }
            let takes_both = |kept: &str| judged.keeps.contains(kept);
            if today.keeps.contains("edits") && takes_both("generated") && takes_both("edits") {
                mixed.push(thing.to_string());
            }
            says.push(json!({
                "of": of,
                "thing": thing.to_string(),
                "today": format!("{today:?}"),
                "holds": judged.holds,
                "keeps": judged.keeps,
                "names": judged.names,
                "unread": judged.unread,
            }));
        }
        match &today {
            Ok(did) => differences.extend(self.gone_without_a_line(did)),
            Err(_) => differences.extend(self.said_to_be_on_its_way()),
        }
        let elsewhere = self.facts.state.all().filter(|state| {
            matches!(&state.stands, Stands::Linked { store }
                if !self.stores.contains_key(store))
        });
        json!({
            "event": "compared",
            "refused": refused.map(|refused| refused.others),
            "why": why,
            "differences": differences,
            "says": says,
            "in_one_restore_point": mixed,
            "linked_to_another_store": elsewhere.count(),
            "touched": self.touched,
        })
    }

    /// What sets a difference there is a reason for apart from the same one
    /// without it.
    fn in_which_case(&self, thing: &Thing, judged: &Judged, what: &str) -> &'static str {
        let mut lines = self.changes.iter().zip(&self.verdicts);
        let mut a_branch_stays = || {
            lines.any(|(change, verdict)| {
                matches!(change.thing(), Thing::Ref(RefAt::Branch(_))) && verdict.holds()
            })
        };
        let keeps = |kept: &str| judged.keeps.contains(kept);
        let is_a_clone = |at: &super::change::EntryAt| {
            let folder = at.root.0.join(&at.name);
            let inside = self.facts.inside.of(&super::facts::Folder(folder.clone()));
            inside.is_ok_and(|inside| inside.0.contains_key(&CheckoutAt(folder)))
        };
        match (thing, what) {
            (_, "leaves no more: a member's stays") if !a_branch_stays() => ", for none does",
            (Thing::Record(_), "takes now") if !a_branch_stays() => ", for no branch stays",
            (_, "asks no more: edits") if keeps("generated") || keeps("region") => {
                ", for they are rwv's"
            }
            (_, "asks now: edits" | "asks now: commits")
                if judged.holds.contains("the other clone") =>
            {
                ", of another clone"
            }
            (Thing::Entry(at), "asks now: an undeclared entry") if is_a_clone(at) => {
                ", which is a clone"
            }
            _ => "",
        }
    }

    fn judged(&self, thing: &Thing, verdict: &Verdict) -> Judged {
        let mut judged = Judged::default();
        let (by, unknown) = match verdict {
            Verdict::Free => (&[][..], &[][..]),
            Verdict::Named(named) => {
                judged.names.extend(named.iter().filter_map(noted));
                (&[][..], &[][..])
            }
            Verdict::Keep { kept, named } => {
                judged.keeps.extend(kept.iter().map(keeps));
                judged.names.extend(named.iter().filter_map(noted));
                (&[][..], &[][..])
            }
            Verdict::Held { by, unknown } => (&by[..], &unknown[..]),
            Verdict::Unknown(unknown) => (&[][..], &unknown[..]),
        };
        judged
            .holds
            .extend(by.iter().map(|hold| self.holds(thing, hold)));
        judged
            .unread
            .extend(unknown.iter().map(|doubt| match doubt {
                Doubt::NotListed(thing) => format!("no line for {}", kind(thing)),
                Doubt::Unread(unread) => {
                    let why = match &unread.why {
                        WhyUnread::NotAsked => "nobody asked".to_owned(),
                        WhyUnread::AskedWithout(thing) => format!("asked without {}", kind(thing)),
                        WhyUnread::CouldNotRead(why) if why.contains("ermission denied") => {
                            return "closed to its owner".to_owned()
                        }
                        WhyUnread::CouldNotRead(why) => why.clone(),
                    };
                    format!("{:?} of {}: {why}", unread.question, unread.of)
                }
            }));
        judged
    }

    /// Whether the hold is on what a checkout holds itself, on a clone that
    /// stands in its place, or on something in a repository inside it.
    fn holds(&self, thing: &Thing, hold: &Hold) -> &'static str {
        let state = match thing {
            Thing::Checkout(at) => self.facts.state.of(at).ok(),
            _ => None,
        };
        let is_clone = matches!(
            state.map(|state| &state.stands),
            Some(Stands::CloneInstead { .. })
        );
        match hold {
            Hold::Inside(..) => "a repository inside",
            Hold::Edit { .. } | Hold::Stopped(_) | Hold::Commit(..) | Hold::Unconfirmed { .. }
                if is_clone =>
            {
                "a clone in its place"
            }
            Hold::Edit { seen, .. } => match seen {
                Seen::Hidden => "hidden edits",
                Seen::Changed | Seen::Untracked => "edits",
            },
            Hold::Stopped(_) => "a stopped operation",
            Hold::Commit(..) => "commits",
            Hold::LinkedElsewhere { .. } => "the other clone",
            Hold::NamesOneThatStays(_) => "a member's stays",
            Hold::Region(_) | Hold::Pin(_) | Hold::Unsettled(_) => "edits",
            Hold::Entry(..) => "an undeclared entry",
            Hold::Locked { .. } => "locked",
            Hold::FolderMissing(_) => "its folder is missing",
            Hold::NoRepository(_) => "no repository",
            Hold::StoreGone(_) => "its store is gone",
            Hold::PlaceOf(_) => "behind a link",
            Hold::StandsOnIt(_) | Hold::BorrowsFromIt(_) | Hold::ListedBy(_) if is_clone => {
                "a clone in its place"
            }
            Hold::StandsOnIt(_) => "a checkout is on it",
            Hold::LandsIntoIt(_) => "lands into it",
            Hold::NotLanded { .. } => "not landed",
            Hold::PinnedBy { .. } => "pinned",
            Hold::ItsBranchStays(_) => "its branch stays",
            _ => "something else",
        }
    }

    /// What a run that went through did with `thing`.
    fn done(&self, thing: &Thing, did: &Did) -> Today {
        let mut today = Today {
            goes: true,
            ..Today::default()
        };
        match thing {
            Thing::Checkout(at) => {
                let label = self.label(at);
                let is_it = |kept: &crate::workweave::KeptWork| is_label(&kept.path, &label);
                let discarded = did.discarded;
                if discarded.is_some_and(|kept| kept.edits.iter().any(is_it)) {
                    today.keeps.insert("edits");
                }
                if discarded.is_some_and(|kept| kept.detached_commits.iter().any(is_it)) {
                    today.keeps.insert("commits");
                }
            }
            Thing::Ref(RefAt::Branch(at)) => {
                let label = self.label_of_store(&at.store);
                self.branch(&mut today, did, &label, "local");
            }
            Thing::RemoteBranch(at) => {
                let label = self.label_of_store(&at.store);
                self.branch(&mut today, did, &label, &format!("remote {}", at.remote));
            }
            Thing::Record(RecordAt::Branch { name, .. }) => {
                let dropped = did.branches.map(|did| &did.records_dropped);
                today.goes = dropped.is_some_and(|all| all.iter().any(|n| n == name.as_str()));
            }
            _ => {}
        }
        today
    }

    fn branch(&self, today: &mut Today, did: &Did, label: &str, site: &str) {
        let is_local = site == "local";
        let Some(did) = did.branches else {
            today.goes = false;
            return;
        };
        let mut deleted = did.deleted.iter();
        let deleted = deleted.find(|gone| gone.path == label && gone.site == site);
        today.goes = deleted.is_some();
        if deleted.is_some_and(|gone| gone.backup.is_some()) {
            today.keeps.insert("branch");
        }
        let mut left = did.survivors.iter().filter(|_| is_local);
        today.leaves = left
            .find(|left| left.path == label)
            .map(|left| match left.reason {
                Reason::Unlanded => "not landed",
                Reason::Pinned => "pinned",
                Reason::OpenHead => "its copy is open",
                Reason::Members => "a member's stays",
                Reason::Unconfirmed => "a remote didn't answer",
            });
        let mut published = did.published.iter().filter(|_| !is_local);
        if published.any(|left| left.path == label) {
            today.leaves = Some("not landed");
        }
    }

    fn label(&self, at: &CheckoutAt) -> String {
        let below = self
            .plan
            .root
            .as_ref()
            .and_then(|root| at.0.strip_prefix(&root.0).ok());
        crate::path_spelling::weave_relative(below.unwrap_or(&at.0))
    }

    /// The name a report has for the repository whose store this is.
    fn label_of_store(&self, store: &StoreAt) -> String {
        let home = self.stores.get(store).and_then(Holders::home);
        let home = home.unwrap_or(&store.0);
        let below = home.strip_prefix(&self.primary).unwrap_or(home);
        crate::path_spelling::weave_relative(below)
    }

    fn refused(&self, why: &anyhow::Error) -> Refused {
        let mut refused = Refused::default();
        let text = format!("{why:#}");
        let named: Vec<(Thing, String)> = self
            .plan
            .checkouts
            .iter()
            .map(|goes| (Thing::Checkout(goes.at.clone()), self.label(&goes.at)))
            .collect();
        let first_line = text.lines().next().unwrap_or(&text);
        let of_the_named = |refused: &mut Refused, asks: &'static str| {
            let mut found = false;
            for (thing, _) in named
                .iter()
                .filter(|(_, label)| is_named_in(first_line, label))
            {
                refused.asks.push((thing.clone(), asks));
                found = true;
            }
            found
        };
        if let Some(report) = crate::diagnosis::report_of(why) {
            self.of_report(&mut refused, &report, &named);
        }
        let kind = crate::refusal::kind_of(why);
        let told = match kind {
            Some(RefusalKind::StandaloneInWorkweave) => {
                of_the_named(&mut refused, "a clone in its place")
            }
            Some(RefusalKind::DroppedRepoHasUniqueCommits | RefusalKind::RemotesUnconfirmed) => {
                let is_clone = text.contains("the checkout, a full clone");
                let asks = match is_clone {
                    true => "a clone in its place",
                    false => "a repository inside",
                };
                of_the_named(&mut refused, asks)
            }
            Some(RefusalKind::WorkweaveDrift) => {
                of_the_named(&mut refused, "its folder is missing")
            }
            Some(RefusalKind::UnrecognizedRootEntries) => {
                let entries = self.changes.iter().map(Change::thing);
                let named = entries.filter(
                    |thing| matches!(thing, Thing::Entry(at) if is_named_in(&text, &at.name)),
                );
                let before = refused.asks.len();
                let named = named.map(|thing| (thing, "an undeclared entry"));
                refused.asks.extend(named);
                of_the_named(&mut refused, "a clone in its place") || refused.asks.len() > before
            }
            _ if text.contains("a link stands") => of_the_named(&mut refused, "behind a link"),
            _ => false,
        };
        if text.contains("failure(s) out of") {
            refused
                .others
                .push("some checkout wasn't removed".to_owned());
        } else if !told && refused.asks.is_empty() {
            let is_told_by_its_path = |at: &std::path::Path| text.contains(&*at.to_string_lossy());
            let things = self.changes.iter().map(Change::thing);
            let unread = things.filter(|thing| match thing {
                Thing::Checkout(at) => is_told_by_its_path(&at.0),
                Thing::Entry(at) => {
                    let at = at.root.0.join(&at.name);
                    named.iter().all(|(thing, _)| {
                        !matches!(thing, Thing::Checkout(checkout) if checkout.0 == at)
                    }) && is_told_by_its_path(&at)
                }
                _ => false,
            });
            refused.asks = unread.map(|thing| (thing, UNREAD)).collect();
            let token = kind.map(|kind| format!("{kind:?}"));
            refused.others.push(token.unwrap_or(text));
        }
        refused
    }

    fn of_report(&self, refused: &mut Refused, report: &Report, named: &[(Thing, String)]) {
        for line in report.lines() {
            let (repo, state) = (line.repo(), line.state());
            let is_inside = repo.contains(" in clone ") || repo.contains(" in submodule ");
            let asks = match state {
                _ if is_inside => "a repository inside",
                State::EditsMidOperation => "a stopped operation",
                State::AlignmentDetachedUnpushed => "commits",
                State::TargetDependents => "lands into it",
                State::CheckoutInAnotherWorkspace | State::CheckoutInRawLinkedCheckout => {
                    "a checkout is on it"
                }
                _ if state.name() == "dirty" || line.state_line().starts_with("edits ") => "edits",
                _ => {
                    refused.others.push(line.state_line());
                    continue;
                }
            };
            let is_of_a_branch = ["lands into it", "a checkout is on it"].contains(&asks);
            let things = self
                .changes
                .iter()
                .map(Change::thing)
                .filter(|thing| match thing {
                    Thing::Ref(RefAt::Branch(at)) if is_of_a_branch => {
                        is_label(repo, &self.label_of_store(&at.store))
                    }
                    _ => false,
                });
            let checkouts = named
                .iter()
                .filter(|(_, label)| !is_of_a_branch && is_label(repo, label))
                .map(|(thing, _)| thing.clone());
            refused
                .asks
                .extend(things.chain(checkouts).map(|thing| (thing, asks)));
        }
    }

    /// The note of a removal that was refused all the same, by which a repair
    /// ends the removal later. No word is written before the last question.
    fn said_to_be_on_its_way(&self) -> Option<serde_json::Value> {
        let journal = journal_in(self.plan.root.as_ref()?);
        let mut lines = self.changes.iter().zip(&self.verdicts);
        let is_refused = lines.any(|(change, verdict)| {
            let thing = change.thing();
            matches!(thing, Thing::Checkout(_) | Thing::Entry(_)) && verdict.holds()
        });
        (is_refused && !self.was_on_its_way && journal.exists()).then(|| {
            json!({
                "of": "a record",
                "what": "writes no more: a refused removal is on its way",
                "thing": journal.display().to_string(),
            })
        })
    }

    /// What the run took away in a store it went to, and the list has no line
    /// for.
    fn gone_without_a_line(&self, did: &Did) -> Vec<serde_json::Value> {
        let mut found = Vec::new();
        let mut goes = |of: &str, thing: String| {
            let what = "goes without a line";
            found.push(json!({ "of": of, "what": what, "thing": thing }));
        };
        let listed: Vec<Thing> = self.changes.iter().map(Change::thing).collect();
        for (store, before) in &self.stores {
            let vcs = crate::vcs::project_vcs();
            let Ok(after) = Holders::read(vcs.as_ref(), store) else {
                continue;
            };
            let still: BTreeSet<RefAt> = after.refs_named().collect();
            for at in before.refs_named().filter(|at| !still.contains(at)) {
                let is_listed = |thing: &Thing| match thing {
                    Thing::Ref(listed) => super::readers::is_same_ref(listed, &at),
                    Thing::RemoteBranch(listed) => at == RefAt::RemoteCopy(listed.clone()),
                    _ => false,
                };
                if !listed.iter().any(is_listed) {
                    goes(kind(&Thing::Ref(at.clone())), at.to_string());
                }
            }
            let still: BTreeSet<PathBuf> = after.linked_checkouts().collect();
            for dir in before.linked_checkouts().filter(|dir| !still.contains(dir)) {
                let is_listed = |thing: &Thing| matches!(thing, Thing::Checkout(at) if super::readers::is_same_place(&at.0, &dir));
                if !listed.iter().any(is_listed) {
                    goes("a checkout", dir.display().to_string());
                }
            }
        }
        let dropped = did.branches.iter().flat_map(|did| &did.records_dropped);
        for name in dropped {
            let is_listed = |thing: &Thing| {
                matches!(thing, Thing::Record(RecordAt::Branch { name: listed, .. })
                    if listed.as_str() == name)
            };
            if !listed.iter().any(is_listed) {
                goes("a record", format!("the record of {name}"));
            }
        }
        found
    }
}

/// What a refusal says of a thing by its path alone, whose state it can't tell.
const UNREAD: &str = "how it stands";

/// What a refusal says, and of which thing.
#[derive(Debug, Default)]
struct Refused {
    asks: Vec<(Thing, &'static str)>,
    /// What it says of no thing in the list.
    others: Vec<String>,
}

impl Refused {
    fn of(&self, thing: &Thing) -> Today {
        let asks = self.asks.iter().filter(|(of, _)| of == thing);
        Today {
            asks: asks.map(|(_, asks)| *asks).collect(),
            ..Today::default()
        }
    }

    /// Whether it says this of everything it is true of, and said it of
    /// something. The other refusals stop at the first.
    fn says_all(&self, asks: &str) -> bool {
        let of_all = [
            "edits",
            "a stopped operation",
            "commits",
            "an undeclared entry",
        ];
        of_all.contains(&asks) && self.asks.iter().any(|(_, said)| *said == asks)
    }
}

fn differences_in(
    thing: &Thing,
    judged: &Judged,
    today: &Today,
    refused: Option<&Refused>,
    said: &Said,
) -> Vec<String> {
    let mut found = Vec::new();
    let mut unread = judged.unread.iter();
    if today.asks.is_empty() {
        found.extend(unread.by_ref().map(|unread| format!("unread: {unread}")));
    }
    let is_ref = matches!(
        thing,
        Thing::Ref(_) | Thing::RemoteBranch(_) | Thing::Record(_)
    );
    let is_unread = !judged.unread.is_empty();
    if let Some(refused) = refused {
        for asks in &today.asks {
            if is_ref {
                found.push(format!("no longer stops everything: {asks}"));
            } else if !judged.holds.contains(asks)
                && !is_unread
                && !(*asks == UNREAD && !judged.holds.is_empty())
            {
                found.push(format!("asks no more: {asks}"));
            }
        }
        for holds in judged.holds.iter().filter(|_| !is_ref) {
            let as_today = match *holds {
                "hidden edits" => "edits",
                same => same,
            };
            if refused.says_all(as_today) && !today.asks.contains(as_today) {
                found.push(format!("asks now: {holds}"));
            }
            if *holds == "locked" && !refused.others.is_empty() {
                found.push("asks beforehand: locked".to_owned());
            }
            let is_named_alone = match *holds {
                "the other clone" => true,
                "a repository inside" => matches!(thing, Thing::Entry(_)),
                _ => false,
            };
            if is_named_alone && !today.asks.is_empty() {
                found.push(format!("names now: {holds}"));
            }
        }
        return found;
    }
    if is_ref {
        let holds = judged.holds.iter().next();
        match (today.goes, today.leaves, holds) {
            (true, _, Some(holds)) => found.push(format!("leaves now: {holds}")),
            (false, Some(leaves), None) if !is_unread => {
                found.push(format!("leaves no more: {leaves}"));
            }
            (false, Some(leaves), Some(_)) if !judged.holds.contains(leaves) => {
                let holds: Vec<&str> = judged.holds.iter().copied().collect();
                let holds = holds.join(", ");
                found.push(format!("leaves for another reason: {holds}, not {leaves}"));
            }
            (false, None, None) if !is_unread && !is_told_by_what_is_gone(thing) => {
                found.push("takes now".to_owned());
            }
            (false, None, Some(holds)) if !matches!(thing, Thing::Record(_)) => {
                found.push(format!("names now: left, {holds}"));
            }
            _ => {}
        }
    } else {
        found.extend(judged.holds.iter().map(|holds| match *holds {
            "the other clone" => format!("names now: {holds}"),
            _ => format!("asks now: {holds}"),
        }));
    }
    if judged.holds.is_empty() && !is_unread {
        let as_today = |kept: &str| match kept {
            "what the next commit takes" | "generated" | "region" => "edits",
            "commits" => "commits",
            "branch" => "branch",
            "edits" => "edits",
            _ => "nothing",
        };
        for kept in &judged.keeps {
            if !today.keeps.contains(as_today(kept)) {
                found.push(format!("keeps now: {kept}"));
            }
        }
        for kept in &today.keeps {
            if !judged.keeps.iter().any(|judged| as_today(judged) == *kept) {
                found.push(format!("keeps no more: {kept}"));
            }
        }
        for names in &judged.names {
            if !(*names == "a repository inside" && said.repositories_inside) {
                found.push(format!("names now: {names}"));
            }
        }
    }
    found
}

/// Its run says nothing of it, so what stands afterwards has to.
fn is_told_by_what_is_gone(thing: &Thing) -> bool {
    matches!(
        thing,
        Thing::Ref(RefAt::RestorePoint { .. }) | Thing::Record(RecordAt::Note(_))
    )
}

fn kind(thing: &Thing) -> &'static str {
    match thing {
        Thing::Checkout(_) => "a checkout",
        Thing::Entry(_) => "an entry",
        Thing::Store(_) => "a store",
        Thing::Inside(_) => "a repository inside",
        Thing::Ref(RefAt::Branch(_)) => "a branch",
        Thing::Ref(RefAt::RemoteCopy(_)) => "a copy of a remote's branch",
        Thing::Ref(RefAt::RestorePoint { .. }) => "a restore point",
        Thing::Ref(RefAt::Tag { .. } | RefAt::Other { .. }) => "a ref",
        Thing::RemoteBranch(_) => "a branch at a remote",
        Thing::Record(_) => "a record",
        Thing::Path(_) | Thing::Region(_) | Thing::Config(_) => "a file",
    }
}

fn keeps(kept: &Kept) -> &'static str {
    match kept {
        Kept::GeneratedFile(_) => "generated",
        Kept::Region(_) => "region",
        Kept::Persons(Persons::Edit(_)) => "edits",
        Kept::Persons(Persons::StagedText(_)) => "what the next commit takes",
        Kept::Persons(Persons::Ignored(_)) => "ignored",
        Kept::Persons(Persons::Commit(held, _)) => match held.kind {
            HeldKind::CheckedOut => "commits",
            _ => "refs of its own",
        },
        Kept::Persons(Persons::Branch(_)) => "branch",
        Kept::Persons(Persons::RemoteTip(_)) => "branch",
        Kept::Persons(Persons::Record(_)) => "what its record holds",
    }
}

/// `None` for what the verb names as well.
fn noted(noted: &Noted) -> Option<&'static str> {
    Some(match noted {
        Noted::IgnoredGoes(_) => "ignored files",
        Noted::CloneGoes(_) => "a repository inside",
        Noted::LinkGoes { .. } => "a link",
        Noted::EntryGoes(_) => "a declared entry",
        Noted::OwnInStoreGoes(_) => "what is set up in a clone",
        Noted::CloneElsewhere(_) => "the other clone",
        Noted::RecordGoes(_) => "the record of a missing folder",
        Noted::GoesForGood(_)
        | Noted::EntryGoesForGood(_)
        | Noted::RefGoes { .. }
        | Noted::RestorePointGoes(_) => return None,
        _ => "something else",
    })
}

fn is_label(said: &str, label: &str) -> bool {
    said.strip_prefix(label)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

/// Whether `text` has `name` as a word of its own.
fn is_named_in(text: &str, name: &str) -> bool {
    let is_part = |c: char| c.is_ascii_alphanumeric() || "-_/.".contains(c);
    text.match_indices(name).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let mut after = text[at + name.len()..].chars();
        let next = after.next();
        let ends = match next {
            Some('.') => !after.next().is_some_and(is_part),
            Some(c) => !is_part(c),
            None => true,
        };
        ends && !before.is_some_and(|c| is_part(c) && c != '/')
    })
}
