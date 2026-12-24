//! The merge of a project by meaning: `rwv.toml` key by key and `rwv.lock`
//! member by member, both files together. It reads no store; what it must
//! know of a member's history it asks through [`Reach`].

use crate::manifest::{LockEntry, LockFile, Manifest, RepoPath, RepoUrl};
use crate::vcs::CommitId;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use toml_edit::{Array, DocumentMut, Item, RawString, Table, TableLike, Value};

/// A member's history as one checkout of it holds it.
pub trait Reach {
    /// Whether `of` contains `ancestor`; `None` where the checkout cannot say.
    fn reaches(&self, member: &RepoPath, ancestor: &CommitId, of: &CommitId) -> Option<bool>;
}

/// What a merge joins: its sides, and the bases they moved from, always one
/// fewer. The first side is the one held where a person is asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terms<T> {
    sides: Vec<T>,
    bases: Vec<T>,
}

impl<T> Terms<T> {
    pub fn new(sides: Vec<T>, bases: Vec<T>) -> Self {
        assert_eq!(sides.len(), bases.len() + 1, "one base fewer than sides");
        Terms { sides, bases }
    }

    pub fn three_way(base: T, ours: T, theirs: T) -> Self {
        Self::new(vec![ours, theirs], vec![base])
    }

    fn iter(&self) -> impl Iterator<Item = &T> {
        self.sides.iter().chain(&self.bases)
    }

    fn map<'a, U>(&'a self, mut f: impl FnMut(&'a T) -> U) -> Terms<U> {
        Terms {
            sides: self.sides.iter().map(&mut f).collect(),
            bases: self.bases.iter().map(&mut f).collect(),
        }
    }

    fn all<'a, U>(&'a self, mut f: impl FnMut(&'a T) -> Option<U>) -> Option<Terms<U>> {
        Some(Terms {
            sides: self.sides.iter().map(&mut f).collect::<Option<_>>()?,
            bases: self.bases.iter().map(&mut f).collect::<Option<_>>()?,
        })
    }
}

impl<T: PartialEq> Terms<T> {
    /// The value every side that moved away from a base agrees on.
    fn settled(&self) -> Option<&T> {
        let mut sides: Vec<&T> = self.sides.iter().collect();
        let mut bases: Vec<&T> = Vec::new();
        for base in &self.bases {
            match sides.iter().position(|side| *side == base) {
                Some(unmoved) => {
                    sides.remove(unmoved);
                }
                None => bases.push(base),
            }
        }
        let alike = |of: &[&T]| of.windows(2).all(|pair| pair[0] == pair[1]);
        (alike(&sides) && alike(&bases)).then(|| sides[0])
    }
}

/// One commit's two files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Side {
    /// `None` where what the commit declares is not known.
    pub manifest: Option<String>,
    pub lock: String,
}

/// Why the merge asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Why {
    /// A side holds a commit that lacks the one the sides started from.
    TakenBack,
    Removed,
    /// The sides hold the member at different urls or on different branches.
    Elsewhere,
    /// Which branch each side declares is not known.
    BranchUnknown,
    /// No side's commit holds every other's.
    Apart,
    /// The member's history here lacks a commit the answer turns on.
    Unseen,
    /// A key of `rwv.toml` no member's place or commit turns on.
    Key,
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Why::TakenBack => "taken back on one side, changed on the other",
            Why::Removed => "removed on one side, changed on the other",
            Why::Elsewhere => "on another branch or url on one side, changed on the other",
            Why::BranchUnknown => {
                "changed on both sides, and which branch each side declares is not known here"
            }
            Why::Apart => "changed on both sides, neither commit containing the other",
            Why::Unseen => {
                "changed on both sides, and this clone lacks a commit needed to compare them"
            }
            Why::Key => "changed differently on each side",
        })
    }
}

/// What only a person can say. The merged files hold the first side's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// The key in `rwv.toml`; a member's own is `repositories` and its path.
    pub at: Vec<String>,
    pub why: Why,
    /// What each side holds there.
    pub sides: Vec<String>,
}

impl Question {
    pub(crate) fn of_member(member: &RepoPath, why: Why, lines: &Terms<Option<Line>>) -> Self {
        Question {
            at: member_key(member),
            why,
            sides: lines
                .sides
                .iter()
                .map(|line| {
                    line.as_ref()
                        .map_or_else(|| "removed".to_owned(), Line::to_string)
                })
                .collect(),
        }
    }

    /// The member asked about, where the question is whether it is listed, at
    /// which url, on which branch or at which commit.
    pub fn member(&self) -> Option<&str> {
        match self.at.as_slice() {
            [table, member] if table == REPOSITORIES => Some(member),
            _ => None,
        }
    }
}

impl fmt::Display for Question {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.member() {
            Some(member) => f.write_str(member)?,
            None => f.write_str(&self.at.join("."))?,
        }
        write!(f, ": {} ({})", self.why, self.sides.join(" / "))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    /// `None` where some side's is not known.
    pub manifest: Option<String>,
    pub lock: String,
    pub questions: Vec<Question>,
    /// `manifest` with each question answered as one side holds it, a side
    /// each; empty where nothing is asked or `manifest` is not known.
    pub answered: Vec<String>,
}

/// A side's file that does not read, a field this release does not know
/// among the reasons.
#[derive(Debug)]
pub struct Unread {
    pub side: &'static str,
    pub file: &'static str,
    pub error: anyhow::Error,
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the {} {} does not read: {:#}",
            self.side, self.file, self.error
        )
    }
}

const REPOSITORIES: &str = "repositories";

fn member_key(member: &RepoPath) -> Vec<String> {
    vec![REPOSITORIES.to_owned(), member.to_string()]
}

/// Where a member comes from, the branch it is on and its commit. They are
/// one value: no side ever held a combination the merge could make of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    pub(crate) url: Option<String>,
    pub(crate) branch: Option<String>,
    pub(crate) commit: Option<CommitId>,
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(branch) = &self.branch {
            write!(f, "{branch} at ")?;
        }
        f.write_str(self.commit.as_ref().map_or("no commit", CommitId::short))
    }
}

/// The commit of one member the sides come to; `Ok(None)` where the member
/// goes, `Ok(Some(None))` where it stays unpinned.
///
/// A side listing the member without a commit has said nothing of it. Where
/// two sides moved it, one commit containing the other settles them only if
/// both contain the base's: a side that does not took a commit back. A base
/// whose branch is not known is read as on the branch the sides agree on.
pub(crate) fn settle(
    lines: &Terms<Option<Line>>,
    reaches: &dyn Fn(&CommitId, &CommitId) -> Option<bool>,
) -> Result<Option<Option<CommitId>>, Why> {
    let mut lines = lines.clone();
    let mut branches = lines.sides.iter().flatten().map(|side| &side.branch);
    let agreed = branches
        .next()
        .filter(|first| branches.all(|branch| branch == *first))
        .cloned()
        .flatten();
    for base in lines.bases.iter_mut().flatten() {
        if base.branch.is_none() {
            base.branch.clone_from(&agreed);
        }
    }
    if let Some(line) = lines.settled() {
        return Ok(line.as_ref().map(|line| line.commit.clone()));
    }
    let sides: Vec<&Line> = lines
        .sides
        .iter()
        .map(Option::as_ref)
        .collect::<Option<_>>()
        .ok_or(Why::Removed)?;
    let place = |line: &Line| (line.url.clone(), line.branch.clone());
    if sides.iter().all(|side| side.commit == sides[0].commit) {
        let part = |of: fn(&Line) -> &Option<String>| {
            let parts = lines.map(|line| line.as_ref().map(of));
            parts.settled().copied().flatten().cloned()
        };
        let places = part(|line| &line.url).zip(part(|line| &line.branch));
        return match places {
            Some(merged) if sides.iter().all(|side| place(side) != merged) => Err(Why::Elsewhere),
            _ => Ok(Some(sides[0].commit.clone())),
        };
    }
    let one_place = sides.iter().all(|side| place(side) == place(sides[0]));
    let commits = lines.map(|line| line.as_ref().and_then(|line| line.commit.clone()));
    if sides.iter().any(|side| side.branch.is_none()) {
        return Err(Why::BranchUnknown);
    }
    if !one_place {
        return Err(Why::Elsewhere);
    }
    let held: Vec<&CommitId> = commits.sides.iter().flatten().collect();
    if held.iter().all(|commit| commit == &held[0]) {
        return Ok(Some(held.first().map(|commit| (*commit).clone())));
    }
    let contains = |of: &CommitId, commit: &CommitId| match of == commit {
        true => Some(true),
        false => reaches(commit, of),
    };
    let mut unseen = false;
    for base in commits.bases.iter().flatten() {
        for side in &held {
            match contains(side, base) {
                Some(true) => {}
                Some(false) => return Err(Why::TakenBack),
                None => unseen = true,
            }
        }
    }
    if unseen {
        return Err(Why::Unseen);
    }
    for side in &held {
        let over: Option<Vec<bool>> = held.iter().map(|other| contains(side, other)).collect();
        match over {
            Some(over) if over.iter().all(|holds| *holds) => {
                return Ok(Some(Some((*side).clone())))
            }
            Some(_) => {}
            None => unseen = true,
        }
    }
    Err(if unseen { Why::Unseen } else { Why::Apart })
}

struct Term {
    manifest: Option<Declared>,
    lock: BTreeMap<RepoPath, LockEntry>,
}

/// An `rwv.toml` apart from its header, the comments no key follows.
struct Declared {
    members: BTreeSet<RepoPath>,
    text: String,
    header: String,
    table: Table,
    trailing: String,
}

impl Declared {
    fn read(text: &str) -> anyhow::Result<Self> {
        let manifest = Manifest::from_toml_str(text)?;
        let (header, body) =
            crate::manifest::split_header(text.strip_prefix('\u{feff}').unwrap_or(text));
        let document: DocumentMut = format!("\n{body}").parse()?;
        Ok(Declared {
            members: manifest.iter_repo_paths().cloned().collect(),
            text: text.to_owned(),
            header: header.to_owned(),
            trailing: raw(Some(document.trailing())),
            table: document.as_table().clone(),
        })
    }
}

impl Term {
    fn read(side: &Side, name: &'static str) -> Result<Self, Vec<Unread>> {
        let unread = |file, error| Unread {
            side: name,
            file,
            error,
        };
        let manifest = side.manifest.as_deref().map(Declared::read).transpose();
        let lock = LockFile::from_json_str(&side.lock);
        match (manifest, lock) {
            (Ok(manifest), Ok(lock)) => Ok(Term {
                manifest,
                lock: lock.repo_map().clone(),
            }),
            (manifest, lock) => Err(manifest
                .err()
                .map(|error| unread(Manifest::FILE_NAME, error))
                .into_iter()
                .chain(lock.err().map(|error| unread(LockFile::FILE_NAME, error)))
                .collect()),
        }
    }

    /// What this side holds of `member`. `listed` is whether any side's
    /// `rwv.toml` lists it: where one does, a side's own says whether it is
    /// there, else the lock does.
    fn line(&self, member: &RepoPath, listed: bool) -> Option<Line> {
        let pin = self.lock.get(member);
        let commit = pin.map(|pin| pin.version.clone());
        match &self.manifest {
            Some(manifest) if listed => {
                let entry = entry_in(&manifest.table, member)?;
                let text = |key| entry.get(key).and_then(Item::as_str);
                Some(Line {
                    url: text("url").map(same_url),
                    branch: text("branch").map(str::to_owned),
                    commit,
                })
            }
            _ => pin.map(|pin| Line {
                url: Some(pin.url.to_string()),
                branch: None,
                commit,
            }),
        }
    }
}

fn same_url(spelled: &str) -> String {
    match spelled.parse::<RepoUrl>() {
        Ok(url) => url.to_string(),
        Err(never) => match never {},
    }
}

fn read(sides: &Terms<Side>) -> Result<Terms<Term>, Vec<Unread>> {
    let mut unread = Vec::new();
    let mut read = |side: &Side, name| match Term::read(side, name) {
        Ok(term) => Some(term),
        Err(why) => {
            unread.extend(why);
            None
        }
    };
    let bases: Vec<Term> = sides
        .bases
        .iter()
        .filter_map(|side| read(side, "base"))
        .collect();
    let named = ["yours", "incoming"]
        .into_iter()
        .chain(std::iter::repeat("further"));
    let sides: Vec<Term> = sides
        .sides
        .iter()
        .zip(named)
        .filter_map(|(side, name)| read(side, name))
        .collect();
    match unread.is_empty() {
        true => Ok(Terms::new(sides, bases)),
        false => Err(unread),
    }
}

/// Whether [`merge`] merges `sides`: every file of them reads.
pub fn reads(sides: &Terms<Side>) -> bool {
    read(sides).is_ok()
}

/// Merge the two files of every side. Comments and the way each side writes
/// its file are kept; what the sides decided differently is asked.
pub fn merge(sides: &Terms<Side>, reach: &dyn Reach) -> Result<Merged, Vec<Unread>> {
    let terms = read(sides)?;
    let manifests = terms.all(|term| term.manifest.as_ref());
    let mut merging = manifests.as_ref().map(Merging::of);

    let listing: BTreeSet<&RepoPath> = terms
        .iter()
        .filter_map(|term| term.manifest.as_ref())
        .flat_map(|manifest| &manifest.members)
        .collect();
    let members: BTreeSet<&RepoPath> = terms
        .iter()
        .flat_map(|term| term.lock.keys())
        .chain(listing.iter().copied())
        .collect();

    let mut questions = Vec::new();
    let mut lock = LockFile {
        repositories: BTreeMap::new(),
    };
    for member in members {
        let lines = terms.map(|term| term.line(member, listing.contains(member)));
        let commit = match settle(&lines, &|a, b| reach.reaches(member, a, b)) {
            Ok(commit) => commit,
            Err(why) => {
                questions.push(Question::of_member(member, why, &lines));
                let held = lines.sides.iter().position(Option::is_some);
                if let (Some(merging), Some(held)) = (&mut merging, held) {
                    merging.hold_member(member, held);
                }
                held.and_then(|held| lines.sides[held].clone())
                    .map(|line| line.commit)
            }
        };
        let commit = commit.or_else(|| {
            merging.as_ref()?.lists(member).then(|| {
                let held = lines.sides.iter().flatten().next()?;
                held.commit.clone()
            })
        });
        if let Some(commit) = commit.flatten() {
            let mut entry = terms
                .iter()
                .filter_map(|term| term.lock.get(member))
                .find(|entry| entry.version == commit)
                .expect("a settled commit is one a side pins")
                .clone();
            if let Some(url) = merging.as_ref().and_then(|merging| merging.url(member)) {
                entry.url = url;
            }
            lock.insert_entry(member.clone(), entry);
        }
    }
    let mut answered = Vec::new();
    let manifest = merging.map(|merging| {
        questions.extend(merging.questions.iter().cloned());
        if !questions.is_empty() {
            let sides = 0..terms.sides.len();
            answered.extend(sides.map(|side| merging.answered(&questions, side)));
        }
        merging.written(merging.out.clone())
    });
    let mut lock = serde_json::to_string_pretty(&lock).expect("a lock is plain data");
    lock.push('\n');
    Ok(Merged {
        manifest,
        lock,
        questions,
        answered,
    })
}

/// `rwv.toml` as the merge writes it, onto the text of the side `onto`.
struct Merging<'a> {
    terms: Terms<&'a Declared>,
    onto: usize,
    out: Table,
    questions: Vec<Question>,
}

impl<'a> Merging<'a> {
    fn of(terms: &Terms<&'a Declared>) -> Self {
        let tables = terms.map(|term| term.table.clone());
        let onto = restyled(&tables).unwrap_or(0);
        let mut out = tables.sides[onto].clone();
        let mut questions = Vec::new();
        merge_table(&tables, &mut out, &mut Vec::new(), &mut questions);
        Merging {
            terms: terms.clone(),
            onto,
            out,
            questions,
        }
    }

    fn entry(&self, member: &RepoPath) -> Option<&dyn TableLike> {
        entry_in(&self.out, member)
    }

    fn lists(&self, member: &RepoPath) -> bool {
        self.entry(member).is_some()
    }

    fn url(&self, member: &RepoPath) -> Option<RepoUrl> {
        self.entry(member)?.get("url")?.as_str()?.parse().ok()
    }

    /// Hold what the side `held` holds of where `member` comes from and which
    /// branch it is on, whatever its keys came to one by one.
    fn hold_member(&mut self, member: &RepoPath, held: usize) {
        self.questions
            .retain(|question| match question.at.as_slice() {
                [table, of] => !(table == REPOSITORIES && of == member.as_str()),
                [table, of, key] => {
                    !(table == REPOSITORIES
                        && of == member.as_str()
                        && ["url", "branch"].contains(&key.as_str()))
                }
                _ => true,
            });
        let from = &self.terms.sides[held].table;
        let (Some(theirs), Some(members)) = (
            from.get(REPOSITORIES).map(as_table),
            self.out
                .get_mut(REPOSITORIES)
                .and_then(Item::as_table_like_mut),
        ) else {
            return;
        };
        let Some(entry) = members
            .get_mut(member.as_str())
            .and_then(Item::as_table_like_mut)
        else {
            if let Some(item) = theirs.get(member.as_str()) {
                members.insert(member.as_str(), unplaced(item.clone()));
            }
            return;
        };
        let held = theirs.get(member.as_str()).and_then(Item::as_table_like);
        for key in ["url", "branch"] {
            if let Some(value) = held.and_then(|held| held.get(key)) {
                if entry.get(key).map(meaning) != Some(meaning(value)) {
                    entry.insert(key, value.clone());
                }
            }
        }
    }

    fn answered(&self, questions: &[Question], side: usize) -> String {
        let mut out = self.out.clone();
        for question in questions {
            answer(&mut out, Some(&self.terms.sides[side].table), &question.at);
        }
        self.written(out)
    }

    fn written(&self, out: Table) -> String {
        let header = both_texts(&self.terms.map(|term| term.header.clone()));
        let trailing = both_texts(&self.terms.map(|term| term.trailing.clone()));
        let body = printed(out, &trailing);
        crate::manifest::in_the_form_of(
            &self.terms.sides[self.onto].text,
            header + body.strip_prefix('\n').unwrap_or(&body),
        )
    }
}

fn entry_in<'t>(table: &'t Table, member: &RepoPath) -> Option<&'t dyn TableLike> {
    table
        .get(REPOSITORIES)?
        .as_table_like()?
        .get(member.as_str())?
        .as_table_like()
}

fn printed(table: Table, trailing: &str) -> String {
    let mut document = DocumentMut::from(table);
    document.set_trailing(trailing);
    document.to_string()
}

/// A value apart from how it is written.
fn meaning(item: &Item) -> serde_json::Value {
    if let Some(table) = item.as_table_like() {
        return table
            .iter()
            .map(|(key, item)| (key.to_owned(), meaning(item)))
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .collect();
    }
    match item {
        Item::Value(Value::Array(array)) => array
            .iter()
            .map(|value| meaning(&Item::Value(value.clone())))
            .collect(),
        Item::Value(Value::String(text)) => text.value().as_str().into(),
        Item::Value(Value::Boolean(yes)) => (*yes.value()).into(),
        Item::Value(Value::Integer(number)) => (*number.value()).into(),
        other => other.to_string().trim().into(),
    }
}

fn as_table(item: &Item) -> Table {
    match item {
        Item::Table(table) => table.clone(),
        Item::Value(Value::InlineTable(table)) => table.clone().into_table(),
        _ => Table::new(),
    }
}

/// `item` without the place in the file it was read from.
fn unplaced(item: Item) -> Item {
    let Item::Table(read) = item else {
        return item;
    };
    let mut table = Table::new();
    *table.decor_mut() = read.decor().clone();
    table.set_implicit(read.is_implicit());
    table.set_dotted(read.is_dotted());
    for (key, _) in read.iter() {
        if let Some((spelled, inner)) = read.get_key_value(key) {
            table.insert_formatted(spelled, unplaced(inner.clone()));
        }
    }
    Item::Table(table)
}

/// Hold at the key `at` leads to what `from` holds there.
fn answer(out: &mut dyn TableLike, from: Option<&dyn TableLike>, at: &[String]) {
    let Some((key, below)) = at.split_first() else {
        return;
    };
    let item = from.and_then(|from| from.get(key));
    match (out.get_mut(key), item) {
        (Some(there), _) if !below.is_empty() => {
            if let Some(there) = there.as_table_like_mut() {
                answer(there, item.and_then(Item::as_table_like), below);
            }
        }
        (Some(there), Some(item)) => *there = unplaced(item.clone()),
        (None, Some(item)) if below.is_empty() => {
            out.insert(key, unplaced(item.clone()));
        }
        (_, None) => {
            out.remove(key);
        }
        (None, Some(_)) => {}
    }
}

fn take(out: &mut Table, key: &str, from: Option<&Table>) {
    let found = from.and_then(|from| from.get_key_value(key));
    match (found, out.get_mut(key)) {
        (None, _) => {
            out.remove(key);
        }
        (Some((_, item)), Some(there)) => *there = unplaced(item.clone()),
        (Some((spelled, item)), None) => {
            out.insert_formatted(spelled, unplaced(item.clone()));
        }
    }
}

fn merge_table(
    terms: &Terms<Table>,
    out: &mut Table,
    at: &mut Vec<String>,
    questions: &mut Vec<Question>,
) {
    let keys: BTreeSet<String> = terms
        .iter()
        .flat_map(|table| table.iter().map(|(key, _)| key.to_owned()))
        .collect();
    for key in keys {
        at.push(key.clone());
        merge_key(terms, out, &key, at, questions);
        at.pop();
        let of = |table: &Table| comments_of(table, &key);
        let sides: Option<Vec<_>> = terms.sides.iter().map(of).collect();
        let bases = terms.bases.iter().map(|base| of(base).unwrap_or_default());
        let comments = sides.map(|sides| Terms::new(sides, bases.collect()));
        if let (Some(comments), Some(_)) = (comments, out.get(&key)) {
            let above = both_texts(&comments.map(|(above, _)| above.clone()));
            let beside = both_texts(&comments.map(|(_, beside)| beside.clone()));
            comment(out, &key, above, beside);
        }
        let items = terms.map(|table| table.get(&key));
        if let Some(Item::Value(Value::Array(list))) = out.get_mut(&key) {
            keep_list_comments(&items, list);
        }
    }
}

fn merge_key(
    terms: &Terms<Table>,
    out: &mut Table,
    key: &str,
    at: &mut Vec<String>,
    questions: &mut Vec<Question>,
) {
    let items = terms.map(|table| table.get(key));
    let tables = |absent: bool| {
        items
            .iter()
            .all(|item| item.map_or(absent, Item::is_table_like))
            .then(|| items.map(|item| item.map_or_else(Table::new, as_table)))
    };
    if let (Some(tables), Some(Item::Table(inner))) = (tables(false), out.get_mut(key)) {
        return merge_table(&tables, inner, at, questions);
    }
    // A top-level table one side lacks is still judged entry by entry.
    if let (Some(tables), true) = (tables(true), at.len() == 1) {
        let mut inner = out.get(key).map_or_else(
            || {
                let mut fresh = Table::new();
                fresh.set_implicit(true);
                fresh
            },
            as_table,
        );
        merge_table(&tables, &mut inner, at, questions);
        match inner.is_empty() {
            true => out.remove(key),
            false => out.insert(key, Item::Table(inner)),
        };
        return;
    }
    let meanings = items.map(|item| item.map(meaning));
    if let Some(settled) = meanings.settled() {
        if out.get(key).map(meaning) != *settled {
            let from = meanings.sides.iter().position(|side| side == settled);
            take(out, key, from.map(|side| &terms.sides[side]));
        }
        return;
    }
    if let (Some(tables), Some(Item::Value(Value::InlineTable(inline)))) =
        (tables(false), out.get_mut(key))
    {
        let mut inner = inline.clone().into_table();
        merge_table(&tables, &mut inner, at, questions);
        let decor = inline.decor().clone();
        *inline = inner.into_inline_table();
        *inline.decor_mut() = decor;
        return;
    }
    if let (Some(words), Some(Item::Value(Value::Array(list)))) = (words(&items), out.get_mut(key))
    {
        return merge_words(&words, &items, list);
    }
    if out.get(key).is_none() {
        take(
            out,
            key,
            terms.sides.iter().find(|side| side.contains_key(key)),
        );
    }
    let removed = meanings.sides.iter().any(Option::is_none);
    questions.push(Question {
        at: at.clone(),
        why: if removed { Why::Removed } else { Why::Key },
        sides: meanings
            .sides
            .iter()
            .map(|side| match side {
                None => "removed".to_owned(),
                Some(serde_json::Value::Object(_)) => "changed in it".to_owned(),
                Some(value) => value.to_string(),
            })
            .collect(),
    });
}

/// The side that rewrote how its file is written, if one did: its change
/// replayed on the base does not read as its own text does.
fn restyled(terms: &Terms<Table>) -> Option<usize> {
    let base = terms.bases.first()?;
    let lines = |table: Table| {
        let mut lines: Vec<String> = printed(table, "")
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(str::to_owned)
            .collect();
        lines.sort();
        lines
    };
    terms.sides.iter().position(|side| {
        let mut replayed = base.clone();
        let one_sided = Terms::three_way(base.clone(), side.clone(), base.clone());
        merge_table(&one_sided, &mut replayed, &mut Vec::new(), &mut Vec::new());
        lines(replayed) != lines(side.clone())
    })
}

fn raw(text: Option<&RawString>) -> String {
    text.and_then(RawString::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// What is written above `key` and beside it.
fn comments_of(table: &Table, key: &str) -> Option<(String, String)> {
    let (spelled, item) = table.get_key_value(key)?;
    match item {
        Item::Table(inner) => Some((raw(inner.decor().prefix()), raw(inner.decor().suffix()))),
        Item::Value(value) => Some((
            raw(spelled.leaf_decor().prefix()),
            raw(value.decor().suffix()),
        )),
        _ => None,
    }
}

fn comment(table: &mut Table, key: &str, above: String, beside: String) {
    match table.get_mut(key) {
        Some(Item::Table(inner)) => {
            inner.decor_mut().set_prefix(above);
            inner.decor_mut().set_suffix(beside);
        }
        Some(Item::Value(value)) => {
            value.decor_mut().set_suffix(beside);
            if let Some(mut spelled) = table.key_mut(key) {
                spelled.leaf_decor_mut().set_prefix(above);
            }
        }
        _ => {}
    }
}

/// The lines each side added or left, less those any side removed.
fn both_lines(texts: &Terms<Vec<String>>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for line in texts.sides.iter().flatten() {
        let old = texts.bases.iter().any(|base| base.contains(line));
        let everywhere = texts.sides.iter().all(|side| side.contains(line));
        if !kept.contains(line) && (!old || everywhere) {
            kept.push(line.clone());
        }
    }
    kept
}

/// Three-way for text no value turns on: where both sides changed it, what
/// each wrote stays.
fn both_texts(texts: &Terms<String>) -> String {
    if let Some(settled) = texts.settled() {
        return settled.clone();
    }
    let lines = both_lines(&texts.map(|text| text.lines().map(str::to_owned).collect()));
    let mut kept = lines.join("\n");
    if !kept.is_empty() && texts.sides.iter().any(|side| side.ends_with('\n')) {
        kept.push('\n');
    }
    kept
}

/// A list of words is a set: what a side added stays, what a side removed
/// goes. `None` where some side holds anything else.
fn words(items: &Terms<Option<&Item>>) -> Option<Vec<String>> {
    let read = |item: &Item| -> Option<Vec<String>> {
        item.as_array()?
            .iter()
            .map(|value| value.as_str().map(str::to_owned))
            .collect()
    };
    let lists = Terms {
        sides: items
            .sides
            .iter()
            .map(|side| side.and_then(read))
            .collect::<Option<Vec<_>>>()?,
        bases: items
            .bases
            .iter()
            .map(|base| base.map_or_else(|| Some(Vec::new()), read))
            .collect::<Option<Vec<_>>>()?,
    };
    let mut words: Vec<String> = Vec::new();
    for word in lists.sides.iter().flatten() {
        let has = lists.map(|list| list.contains(word));
        if !words.contains(word) && has.settled() != Some(&false) {
            words.push(word.clone());
        }
    }
    Some(words)
}

/// One word of a list with the comment that follows its comma, which TOML
/// reads as part of whatever comes next.
struct Word {
    value: Value,
    beside: String,
}

/// `text` up to its first line break, and from it on.
fn at_line_break(text: &str) -> (&str, &str) {
    text.split_at(text.find('\n').unwrap_or(0))
}

fn words_of(list: &Array) -> (Vec<Word>, String) {
    let mut words: Vec<Word> = Vec::new();
    let follow = |words: &mut Vec<Word>, text: String| match words.last_mut() {
        Some(last) => {
            let (beside, rest) = at_line_break(&text);
            last.beside = beside.to_owned();
            rest.to_owned()
        }
        None => text,
    };
    for value in list {
        let mut value = value.clone();
        let above = follow(&mut words, raw(value.decor().prefix()));
        value.decor_mut().set_prefix(above);
        words.push(Word {
            value,
            beside: String::new(),
        });
    }
    let trailing = follow(&mut words, raw(Some(list.trailing())));
    (words, trailing)
}

fn merge_words(wanted: &[String], items: &Terms<Option<&Item>>, list: &mut Array) {
    let (mut merged, trailing) = words_of(list);
    let is = |word: &Word, wanted: &String| word.value.as_str() == Some(wanted);
    merged.retain(|word| wanted.iter().any(|wanted| is(word, wanted)));
    let above = merged
        .last()
        .map(|word| raw(word.value.decor().prefix()))
        .map(|above| match above.rfind('\n') {
            Some(at) => above[at..].to_owned(),
            None => " ".to_owned(),
        })
        .unwrap_or_default();
    for word in wanted {
        if merged.iter().any(|held| is(held, word)) {
            continue;
        }
        let found = items
            .sides
            .iter()
            .filter_map(|side| side.and_then(Item::as_array))
            .flat_map(|list| words_of(list).0)
            .find(|held| is(held, word));
        merged.extend(found.map(|mut found| {
            let decor = found.value.decor_mut();
            if !raw(decor.prefix()).contains('#') {
                decor.set_prefix(above.clone());
            }
            found
        }));
    }
    let after = |beside: String, text: String| match beside.contains('#') && !text.starts_with('\n')
    {
        true => format!("{beside}\n{text}"),
        false => beside + &text,
    };
    list.clear();
    let mut beside = String::new();
    for mut word in merged {
        let above = after(beside, raw(word.value.decor().prefix()));
        word.value.decor_mut().set_prefix(above);
        list.push_formatted(word.value);
        beside = word.beside;
    }
    list.set_trailing(after(beside, trailing));
}

fn comment_lines(value: &Value, into: &mut Vec<String>) {
    let mut lines = |text: String| {
        into.extend(
            text.lines()
                .map(str::trim)
                .filter(|line| line.starts_with('#'))
                .map(str::to_owned),
        )
    };
    lines(raw(value.decor().prefix()));
    lines(raw(value.decor().suffix()));
    if let Value::Array(list) = value {
        lines(raw(Some(list.trailing())));
        for value in list {
            comment_lines(value, into);
        }
    }
}

/// Put back each comment inside `list` that the merge keeps and the text it
/// was written onto does not hold.
fn keep_list_comments(items: &Terms<Option<&Item>>, list: &mut Array) {
    let inside = |list: &Array| {
        let mut lines = Vec::new();
        let mut bare = list.clone();
        bare.decor_mut().clear();
        comment_lines(&Value::Array(bare), &mut lines);
        lines
    };
    let wanted = both_lines(&items.map(|item| {
        item.and_then(|item| item.as_array())
            .map(inside)
            .unwrap_or_default()
    }));
    let held = inside(list);
    let missing: Vec<String> = wanted
        .into_iter()
        .filter(|line| !held.contains(line))
        .collect();
    if missing.is_empty() {
        return;
    }
    let mut trailing = raw(Some(list.trailing()));
    trailing.truncate(trailing.trim_end_matches([' ', '\t']).len());
    if !trailing.ends_with('\n') {
        trailing.push('\n');
    }
    for line in missing {
        trailing.push_str(&format!("  {line}\n"));
    }
    list.set_trailing(trailing);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One member of a made-up project. A commit is a word, and holds every
    /// commit whose word its own starts with.
    #[derive(Debug, Clone, PartialEq)]
    struct Member {
        branch: String,
        role: String,
        pin: String,
        notes: Vec<String>,
    }

    type Project = BTreeMap<String, Member>;

    const LETTERS: &str = "0abcdeostvx";

    fn commit(word: &str) -> CommitId {
        let hex: String = word
            .chars()
            .map(|letter| {
                let digit = LETTERS
                    .find(letter)
                    .expect("a letter commits are spelled in");
                char::from_digit(digit as u32, 16).unwrap()
            })
            .collect();
        CommitId::parse(&format!("{hex:0<40}")).unwrap()
    }

    fn word(commit: &str) -> String {
        commit
            .trim_end_matches('0')
            .chars()
            .map(|digit| LETTERS.as_bytes()[digit.to_digit(16).unwrap() as usize] as char)
            .collect()
    }

    struct Words;

    impl Reach for Words {
        fn reaches(&self, _: &RepoPath, ancestor: &CommitId, of: &CommitId) -> Option<bool> {
            Some(word(of.as_str()).starts_with(&word(ancestor.as_str())))
        }
    }

    fn member(pin: &str) -> Member {
        Member {
            branch: "main".to_owned(),
            role: "owned".to_owned(),
            pin: pin.to_owned(),
            notes: Vec::new(),
        }
    }

    fn project(names: &[&str]) -> Project {
        names
            .iter()
            .map(|name| (format!("github/{name}"), member("aaaaaaaa")))
            .collect()
    }

    fn manifest(project: &Project) -> String {
        let mut text = "history = \"linear\"\n".to_owned();
        for (name, member) in project {
            text.push('\n');
            for note in &member.notes {
                text.push_str(&format!("# {note}\n"));
            }
            text.push_str(&format!(
                "[repositories.\"{name}\"]\ntype = \"git\"\nurl = \"https://x.org/{name}.git\"\n\
                 branch = \"{}\"\nrole = \"{}\"\n",
                member.branch, member.role
            ));
        }
        text
    }

    fn lock(project: &Project) -> String {
        let entries: BTreeMap<&String, serde_json::Value> = project
            .iter()
            .map(|(name, member)| {
                (
                    name,
                    serde_json::json!({
                        "type": "git",
                        "url": format!("https://x.org/{name}.git"),
                        "version": commit(&member.pin).as_str(),
                    }),
                )
            })
            .collect();
        serde_json::to_string_pretty(&serde_json::json!({ "repositories": entries })).unwrap()
            + "\n"
    }

    fn side(project: &Project) -> Side {
        Side {
            manifest: Some(manifest(project)),
            lock: lock(project),
        }
    }

    fn read_back(merged: &Merged) -> Project {
        let text = merged.manifest.as_ref().unwrap();
        let manifest = Manifest::from_toml_str(text).unwrap_or_else(|e| panic!("{e:#}\n{text}"));
        let lock = LockFile::from_json_str(&merged.lock).unwrap();
        assert!(lock.iter_repo_paths().eq(manifest.iter_repo_paths()));
        manifest
            .iter_entries()
            .map(|(path, entry)| {
                let header = format!("[repositories.\"{path}\"]");
                let mut notes: Vec<String> = text[..text.find(&header).unwrap()]
                    .lines()
                    .rev()
                    .map_while(|line| line.strip_prefix("# "))
                    .map(str::to_owned)
                    .collect();
                notes.reverse();
                (
                    path.to_string(),
                    Member {
                        branch: entry.branch.local_counterpart().as_str().to_owned(),
                        role: entry.role.to_string(),
                        pin: word(lock.get_entry(path).unwrap().version.as_str()),
                        notes,
                    },
                )
            })
            .collect()
    }

    fn merge_projects(base: &Project, ours: &Project, theirs: &Project) -> Merged {
        merge(
            &Terms::three_way(side(base), side(ours), side(theirs)),
            &Words,
        )
        .unwrap()
    }

    type Change = fn(&mut Project);

    fn of<'a>(project: &'a mut Project, name: &str) -> &'a mut Member {
        project.get_mut(&format!("github/{name}")).unwrap()
    }

    fn add(project: &mut Project, name: &str, pin: &str) {
        project.insert(format!("github/{name}"), member(pin));
    }

    fn remove(project: &mut Project, name: &str) {
        project.remove(&format!("github/{name}"));
    }

    fn sides_of(ours: Change, theirs: Change) -> [Project; 3] {
        let base = project(&["a", "b", "c"]);
        let (mut one, mut two) = (base.clone(), base.clone());
        ours(&mut one);
        theirs(&mut two);
        [base, one, two]
    }

    #[test]
    fn what_the_sides_decided_apart_or_alike_merges_to_all_of_it() {
        let cases: [(&str, Change, Change, Change); 8] = [
            (
                "a moved, b moved",
                |p| of(p, "a").pin.push('o'),
                |p| of(p, "b").pin.push('t'),
                |p| {
                    of(p, "a").pin.push('o');
                    of(p, "b").pin.push('t');
                },
            ),
            (
                "a moved, and further along the same line",
                |p| of(p, "a").pin.push('o'),
                |p| of(p, "a").pin.push_str("ot"),
                |p| of(p, "a").pin.push_str("ot"),
            ),
            (
                "a's role changed, a moved",
                |p| of(p, "a").role = "fork".into(),
                |p| of(p, "a").pin.push('t'),
                |p| {
                    of(p, "a").role = "fork".into();
                    of(p, "a").pin.push('t');
                },
            ),
            (
                "x added, y added",
                |p| add(p, "x", "bbbb"),
                |p| add(p, "y", "cccc"),
                |p| {
                    add(p, "x", "bbbb");
                    add(p, "y", "cccc");
                },
            ),
            (
                "c removed, x added",
                |p| remove(p, "c"),
                |p| add(p, "x", "bbbb"),
                |p| {
                    remove(p, "c");
                    add(p, "x", "bbbb");
                },
            ),
            (
                "a removed by both, b moved",
                |p| remove(p, "a"),
                |p| {
                    remove(p, "a");
                    of(p, "b").pin.push('t');
                },
                |p| {
                    remove(p, "a");
                    of(p, "b").pin.push('t');
                },
            ),
            (
                "a taken back, b moved",
                |p| {
                    of(p, "a").pin.pop();
                },
                |p| of(p, "b").pin.push('t'),
                |p| {
                    of(p, "a").pin.pop();
                    of(p, "b").pin.push('t');
                },
            ),
            (
                "a noted, a's role changed",
                |p| of(p, "a").notes.push("keep on main until 2.0".into()),
                |p| of(p, "a").role = "fork".into(),
                |p| {
                    of(p, "a").notes.push("keep on main until 2.0".into());
                    of(p, "a").role = "fork".into();
                },
            ),
        ];
        for (name, ours, theirs, both) in cases {
            for (ours, theirs) in [(ours, theirs), (theirs, ours)] {
                let [base, one, two] = sides_of(ours, theirs);
                let merged = merge_projects(&base, &one, &two);
                assert_eq!(merged.questions, Vec::new(), "{name}");
                let mut wanted = base;
                both(&mut wanted);
                assert_eq!(read_back(&merged), wanted, "{name}");
            }
        }
    }

    #[test]
    fn what_both_sides_decided_of_one_member_is_asked_and_the_first_sides_held() {
        let cases: [(&str, Change, Change, Why); 6] = [
            (
                "a moved apart",
                |p| of(p, "a").pin.push('o'),
                |p| of(p, "a").pin.push('t'),
                Why::Apart,
            ),
            (
                "a taken back, a moved",
                |p| {
                    of(p, "a").pin.pop();
                },
                |p| of(p, "a").pin.push('t'),
                Why::TakenBack,
            ),
            (
                "a removed, a moved",
                |p| remove(p, "a"),
                |p| of(p, "a").pin.push('t'),
                Why::Removed,
            ),
            (
                "a's branch set at the same commit, a moved",
                |p| of(p, "a").branch = "dev".into(),
                |p| of(p, "a").pin.push('t'),
                Why::Elsewhere,
            ),
            (
                "a set to two branches",
                |p| of(p, "a").branch = "dev".into(),
                |p| {
                    of(p, "a").branch = "next".into();
                    of(p, "a").pin.push('t');
                },
                Why::Elsewhere,
            ),
            (
                "a removed, a's role changed",
                |p| remove(p, "a"),
                |p| of(p, "a").role = "fork".into(),
                Why::Removed,
            ),
        ];
        for (name, ours, theirs, why) in cases {
            for (ours, theirs) in [(ours, theirs), (theirs, ours)] {
                let [base, one, two] = sides_of(ours, theirs);
                let merged = merge_projects(&base, &one, &two);
                let asked: Vec<_> = merged
                    .questions
                    .iter()
                    .map(|question| (question.member(), question.why))
                    .collect();
                assert_eq!(asked, [(Some("github/a"), why)], "{name}");
                let held = one.get("github/a").or(two.get("github/a"));
                assert_eq!(read_back(&merged).get("github/a"), held, "{name}");
            }
        }
    }

    #[test]
    fn a_url_set_on_one_side_and_a_branch_on_the_other_is_asked_at_one_commit_too() {
        let base = side(&project(&["a", "b"]));
        let set = |from: &str, to: &str| Side {
            manifest: base
                .manifest
                .as_ref()
                .map(|text| text.replacen(from, to, 1)),
            ..base.clone()
        };
        let fork = set("https://x.org/github/a.git", "https://y.org/github/a.git");
        let on_dev = set("branch = \"main\"", "branch = \"dev\"");
        assert!(fork != base && on_dev != base);
        for (ours, theirs) in [(&fork, &on_dev), (&on_dev, &fork)] {
            let terms = Terms::three_way(base.clone(), ours.clone(), theirs.clone());
            let merged = merge(&terms, &Words).unwrap();
            let asked: Vec<_> = merged
                .questions
                .iter()
                .map(|question| (question.member(), question.why))
                .collect();
            assert_eq!(asked, [(Some("github/a"), Why::Elsewhere)]);
            assert_eq!(merged.manifest, ours.manifest);
        }
    }

    #[test]
    fn a_member_whose_commits_this_clone_cannot_compare_is_asked() {
        struct Blind;
        impl Reach for Blind {
            fn reaches(&self, _: &RepoPath, _: &CommitId, _: &CommitId) -> Option<bool> {
                None
            }
        }
        let [base, one, two] = sides_of(
            |p| of(p, "a").pin.push('o'),
            |p| of(p, "a").pin.push_str("ot"),
        );
        let merged = merge(
            &Terms::three_way(side(&base), side(&one), side(&two)),
            &Blind,
        )
        .unwrap();
        assert_eq!(merged.questions[0].why, Why::Unseen);
    }

    #[test]
    fn two_bases_keep_what_one_side_took_back_after_both_had_it() {
        let [base, a_moved, b_moved] =
            sides_of(|p| of(p, "a").pin.push('o'), |p| of(p, "b").pin.push('t'));
        let mut both = a_moved.clone();
        of(&mut both, "b").pin.push('t');
        let terms = Terms::new(
            vec![side(&b_moved), side(&both), side(&base)],
            vec![side(&a_moved), side(&b_moved)],
        );
        let merged = merge(&terms, &Words).unwrap();
        assert_eq!(merged.questions, Vec::new());
        assert_eq!(read_back(&merged), b_moved);
    }

    #[test]
    fn locks_alone_settle_what_one_side_moved_and_ask_the_rest() {
        let bare = |project: &Project| Side {
            manifest: None,
            lock: lock(project),
        };
        let [base, one, two] = sides_of(
            |p| of(p, "a").pin.push('o'),
            |p| {
                of(p, "a").pin.push_str("ot");
                of(p, "b").pin.push('t');
            },
        );
        let merged = merge(
            &Terms::three_way(bare(&base), bare(&one), bare(&two)),
            &Words,
        )
        .unwrap();
        assert_eq!(merged.manifest, None);
        let asked: Vec<_> = merged
            .questions
            .iter()
            .map(|question| (question.member(), question.why))
            .collect();
        assert_eq!(asked, [(Some("github/a"), Why::BranchUnknown)]);
        let pins = LockFile::from_json_str(&merged.lock).unwrap();
        let pin = |name: &str| {
            let entry = pins.get_entry(&RepoPath::new(name).unwrap()).unwrap();
            word(entry.version.as_str())
        };
        assert_eq!(pin("github/a"), "aaaaaaaao");
        assert_eq!(pin("github/b"), "aaaaaaaat");
    }

    #[test]
    fn a_base_whose_branches_are_not_known_asks_no_more_than_the_sides_differ() {
        let [base, one, two] = sides_of(|p| remove(p, "c"), |p| of(p, "a").pin.push('t'));
        let bare = Side {
            manifest: None,
            lock: lock(&base),
        };
        let merged = merge(&Terms::three_way(bare, side(&one), side(&two)), &Words).unwrap();
        assert_eq!(merged.questions, Vec::new());
        let pins = LockFile::from_json_str(&merged.lock).unwrap();
        assert_eq!(pins.len(), 2);
    }

    #[test]
    fn a_field_this_release_does_not_know_is_refused_by_name_on_whichever_side() {
        let good = side(&project(&["a"]));
        let bad = [
            Side {
                lock: good
                    .lock
                    .replace("\"version\"", "\"change\": \"zz\", \"version\""),
                ..good.clone()
            },
            Side {
                lock: good.lock.replacen('{', "{\"change\": 1,", 1),
                ..good.clone()
            },
            Side {
                manifest: good
                    .manifest
                    .as_ref()
                    .map(|text| format!("{text}change = \"zz\"\n")),
                ..good.clone()
            },
        ];
        for bad in bad {
            for (at, named) in ["base", "yours", "incoming"].into_iter().enumerate() {
                let mut terms = [good.clone(), good.clone(), good.clone()];
                terms[at] = bad.clone();
                let [base, ours, theirs] = terms;
                let unread = merge(&Terms::three_way(base, ours, theirs), &Words).unwrap_err();
                let [unread] = unread.as_slice() else {
                    panic!("{unread:?}")
                };
                assert_eq!(unread.side, named);
                assert!(unread.to_string().contains("change"), "{unread}");
            }
        }
    }

    const PLAIN: &str = r#"history = "linear"

[repositories."github/a"]
type = "git"
url = "https://x.org/a.git"
branch = "main"
role = "owned"

[workweave]
disposable = ["scratch"]
"#;

    const RESTYLED: &str = r#"# our weave, do not sort

history   = 'linear'

[repositories]
"github/a" = { type = 'git', url = 'https://x.org/a.git', branch = 'main', role = 'owned' } # the app

[workweave]
disposable = [
  'scratch', # throwaway
  # made by the build
  'tmp',
]
"#;

    fn hand_edited() -> String {
        PLAIN
            .replace(
                "role = \"owned\"",
                "# 2.0 breaks us\nrole = \"fork\" # until March",
            )
            .replace("[\"scratch\"]", "[\"scratch\", \".seat\"]")
            + "\n# ask before adding\n"
    }

    fn merge_texts(base: &str, ours: &str, theirs: &str) -> (String, Vec<Question>) {
        let side = |text: &str| Side {
            manifest: Some(text.to_owned()),
            lock: "{\"repositories\": {}}".to_owned(),
        };
        let merged = merge(
            &Terms::three_way(side(base), side(ours), side(theirs)),
            &Words,
        )
        .unwrap();
        let text = merged.manifest.unwrap();
        Manifest::from_toml_str(&text).unwrap_or_else(|e| panic!("{e:#}\n{text}"));
        (text, merged.questions)
    }

    fn comments(text: &str) -> BTreeSet<&str> {
        text.lines()
            .filter_map(|line| line.find('#').map(|at| line[at..].trim_end()))
            .collect()
    }

    #[test]
    fn a_hand_edit_with_comments_merges_with_changed_values_and_keeps_its_text() {
        let theirs = PLAIN
            .replace("linear", "merge")
            .replace("[\"scratch\"]", "[\"scratch\", \"tmp\"]");
        let (text, questions) = merge_texts(PLAIN, &hand_edited(), &theirs);
        assert_eq!(questions, Vec::new());
        assert_eq!(
            text,
            hand_edited()
                .replace("linear", "merge")
                .replace("\".seat\"]", "\".seat\", \"tmp\"]")
        );
    }

    #[test]
    fn a_side_that_restyled_the_file_is_written_onto_and_the_others_comments_stay() {
        for (ours, theirs) in [
            (RESTYLED.to_owned(), hand_edited()),
            (hand_edited(), RESTYLED.to_owned()),
        ] {
            let (text, questions) = merge_texts(PLAIN, &ours, &theirs);
            assert_eq!(questions, Vec::new());
            assert!(text.contains("history   = 'linear'"), "{text}");
            assert!(text.contains("  'scratch', # throwaway\n"), "{text}");
            assert!(text.contains("  # made by the build\n  'tmp',"), "{text}");
            let expected = [
                "# our weave, do not sort",
                "# the app",
                "# throwaway",
                "# made by the build",
                "# 2.0 breaks us",
                "# until March",
                "# ask before adding",
            ];
            assert_eq!(comments(&text), BTreeSet::from(expected), "{text}");
            let merged = Manifest::from_toml_str(&text).unwrap();
            let entry = merged
                .get_entry(&RepoPath::new("github/a").unwrap())
                .unwrap();
            assert_eq!(entry.role.to_string(), "fork");
            let kept = merged.workweave.unwrap().disposable.len();
            assert_eq!(kept, 3, "{text}");
        }
    }

    #[test]
    fn comments_both_sides_wrote_in_one_place_all_stay() {
        let said_by = |who: &str| {
            let entry = "[repositories.\"github/a\"]";
            let noted = PLAIN.replace(entry, &format!("# {who} on a\n{entry} # {who} beside a"));
            format!("# {who} on top\n\n{noted}\n# {who} at the end\n")
        };
        let (text, questions) = merge_texts(PLAIN, &said_by("one"), &said_by("two"));
        assert_eq!(questions, Vec::new());
        for who in ["one", "two"] {
            for at in ["on top", "on a", "beside a", "at the end"] {
                assert!(text.contains(&format!("{who} {at}")), "{who} {at}\n{text}");
            }
        }
    }

    #[test]
    fn a_comment_on_a_table_both_sides_added_stays() {
        let (base, _) = PLAIN.split_once("\n[workweave]").unwrap();
        let of = |who: &str| {
            let added = format!("# {who} on it\n[workweave] # {who} beside it\n");
            format!("{base}\n{added}copy = [\"{who}\"]\n")
        };
        let (text, questions) = merge_texts(base, &of("one"), &of("two"));
        assert_eq!(questions, Vec::new());
        for who in ["one", "two"] {
            for at in ["on it", "beside it"] {
                assert!(text.contains(&format!("{who} {at}")), "{who} {at}\n{text}");
            }
        }
    }

    #[test]
    fn a_comment_inside_a_list_the_other_side_changed_stays() {
        let listed = PLAIN.replace(
            "[\"scratch\"]",
            "[\n  \"scratch\", # throwaway\n  \"tmp\",\n]",
        );
        let noted = listed.replace("  \"tmp\"", "  # made by the build\n  \"tmp\"");
        let longer = listed.replace("  \"tmp\",\n", "  \"tmp\",\n  \"out\", # new\n");
        for (ours, theirs) in [(&noted, &longer), (&longer, &noted)] {
            let (text, questions) = merge_texts(&listed, ours, theirs);
            assert_eq!(questions, Vec::new());
            assert_eq!(
                comments(&text),
                BTreeSet::from(["# throwaway", "# made by the build", "# new"]),
                "{text}"
            );
        }
    }

    #[test]
    fn line_ends_and_the_byte_order_mark_are_the_first_sides() {
        let windows = |text: &str| format!("\u{feff}{}", text.replace('\n', "\r\n"));
        let theirs = PLAIN.replace("linear", "merge");
        let (text, _) = merge_texts(&windows(PLAIN), &windows(&hand_edited()), &windows(&theirs));
        assert_eq!(text, windows(&hand_edited().replace("linear", "merge")));
    }

    #[test]
    fn a_key_both_sides_changed_is_asked_where_it_stands() {
        let (text, questions) = merge_texts(
            PLAIN,
            &PLAIN.replace("linear", "merge"),
            &PLAIN.replace("linear", "ff-only"),
        );
        assert_eq!(text, PLAIN.replace("linear", "merge"));
        assert_eq!(
            questions,
            [Question {
                at: vec!["history".to_owned()],
                why: Why::Key,
                sides: vec!["\"merge\"".to_owned(), "\"ff-only\"".to_owned()],
            }]
        );
        assert_eq!(questions[0].member(), None);
    }

    struct Rng(u64);

    impl Rng {
        fn below(&mut self, limit: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % limit as u64) as usize
        }

        fn pick<'a>(&mut self, of: &[&'a str]) -> &'a str {
            of[self.below(of.len())]
        }
    }

    #[derive(Debug, Clone, PartialEq)]
    enum Edit {
        Move(String),
        Back,
        Remove,
        Branch(String),
        Track(String),
        Role(String),
        Note(String),
        Add(Member),
    }

    fn apply(project: &mut Project, name: &str, edit: &Edit) {
        let Some(held) = project.get_mut(name) else {
            if let Edit::Add(added) = edit {
                project.insert(name.to_owned(), added.clone());
            }
            return;
        };
        match edit {
            Edit::Move(pin) => held.pin.clone_from(pin),
            Edit::Back => {
                held.pin.pop();
            }
            Edit::Remove => {
                project.remove(name);
            }
            Edit::Branch(branch) => {
                held.branch.clone_from(branch);
                held.pin = format!("{branch}xxxx");
            }
            Edit::Track(branch) => held.branch.clone_from(branch),
            Edit::Role(role) => held.role.clone_from(role),
            Edit::Note(note) => held.notes.push(note.clone()),
            Edit::Add(_) => {}
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Comes {
        ToBoth,
        ToFirst,
        ToSecond,
        ToAsking,
    }

    /// What two edits of one member come to, judged from the edits alone.
    fn comes(first: &Edit, second: &Edit) -> Comes {
        use Edit::*;
        let further = |a: &str, b: &str| match (b.starts_with(a), a.starts_with(b)) {
            (true, _) => Comes::ToSecond,
            (_, true) => Comes::ToFirst,
            _ => Comes::ToAsking,
        };
        let placed = |edit: &Edit| matches!(edit, Move(_) | Back | Branch(_) | Track(_));
        match (first, second) {
            _ if first == second => Comes::ToBoth,
            (Move(a), Move(b)) => further(a, b),
            (Add(a), Add(b)) => further(&a.pin, &b.pin),
            (Note(_), _) | (_, Note(_)) => Comes::ToBoth,
            (Role(_), other) | (other, Role(_)) if placed(other) => Comes::ToBoth,
            _ => Comes::ToAsking,
        }
    }

    fn random_edits(rng: &mut Rng, me: &str) -> BTreeMap<String, Edit> {
        let mut edits = BTreeMap::new();
        for _ in 0..1 + rng.below(3) {
            let edit = match rng.below(12) {
                0..=4 => Edit::Move(format!("aaaaaaaa{}", rng.pick(&[me, me, "s", "st"]))),
                5 => Edit::Back,
                6 => Edit::Remove,
                7 => {
                    let branch = rng.pick(&["dev", me]).to_owned();
                    match rng.below(2) {
                        0 => Edit::Branch(branch),
                        _ => Edit::Track(branch),
                    }
                }
                8 => Edit::Role(rng.pick(&["fork", "dependency"]).to_owned()),
                9 => Edit::Note(format!("said by {me}")),
                _ => Edit::Add(member(&format!("bbbb{}", rng.pick(&["", me])))),
            };
            let name = match &edit {
                Edit::Add(_) => rng.pick(&["bb", "ee", "z1", "z2", "z3"]),
                _ => rng.pick(&["a", "b", "c", "d", "e", "f", "g", "h"]),
            };
            edits.insert(format!("github/{name}"), edit);
        }
        edits
    }

    #[test]
    fn random_edits_on_two_sides_merge_to_both_or_ask_where_they_meet() {
        let (mut merged_whole, mut asked) = (0, 0);
        for seed in 1..=300u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            let base = project(&["a", "b", "c", "d", "e", "f", "g", "h"]);
            let edits = [random_edits(&mut rng, "o"), random_edits(&mut rng, "t")];
            let [ours, theirs] = edits.each_ref().map(|edits| {
                let mut side = base.clone();
                for (name, edit) in edits {
                    apply(&mut side, name, edit);
                }
                side
            });
            let mut wanted = base.clone();
            let mut to_ask = BTreeSet::new();
            for name in edits[0]
                .keys()
                .chain(edits[1].keys())
                .collect::<BTreeSet<_>>()
            {
                let (first, second) = (edits[0].get(name), edits[1].get(name));
                let comes = match (first, second) {
                    (Some(first), Some(second)) => comes(first, second),
                    _ => Comes::ToBoth,
                };
                if comes == Comes::ToAsking {
                    to_ask.insert(name.clone());
                    continue;
                }
                if let Some(first) = first.filter(|_| comes != Comes::ToSecond) {
                    apply(&mut wanted, name, first);
                }
                let again = comes == Comes::ToBoth && first == second;
                if let Some(second) = second.filter(|_| comes != Comes::ToFirst && !again) {
                    apply(&mut wanted, name, second);
                }
            }
            for (one, two) in [(&ours, &theirs), (&theirs, &ours)] {
                let merged = merge_projects(&base, one, two);
                let questions: BTreeSet<String> = merged
                    .questions
                    .iter()
                    .map(|question| question.at[1].clone())
                    .collect();
                assert_eq!(questions, to_ask, "seed {seed}: {edits:?}");
                assert_eq!(merged.answered.is_empty(), questions.is_empty());
                for (side, text) in [one, two].into_iter().zip(&merged.answered) {
                    let answered = Manifest::from_toml_str(text).unwrap();
                    for question in &merged.questions {
                        let name = &question.at[1];
                        let entry = answered
                            .iter_entries()
                            .find(|(path, _)| path.as_str() == name);
                        let entry = entry.map(|(_, entry)| entry);
                        let held = side.get(name);
                        assert_eq!(entry.is_some(), held.is_some(), "seed {seed}: {text}");
                        if let (Some(entry), Some(held)) = (entry, held) {
                            let (branch, role) = (entry.branch.local_counterpart(), entry.role);
                            let is = |key| question.at.get(2).is_none_or(|of| of == key);
                            assert!(!is("branch") || branch.as_str() == held.branch, "{text}");
                            assert!(!is("role") || role.to_string() == held.role, "{text}");
                        }
                    }
                }
                let settled = |project: Project| -> Project {
                    project
                        .into_iter()
                        .filter(|(name, _)| !to_ask.contains(name))
                        .map(|(name, mut member)| {
                            member.notes.sort();
                            (name, member)
                        })
                        .collect()
                };
                assert_eq!(
                    settled(read_back(&merged)),
                    settled(wanted.clone()),
                    "seed {seed}: {edits:?}"
                );
            }
            match to_ask.is_empty() {
                true => merged_whole += 1,
                false => asked += 1,
            }
        }
        assert!(merged_whole > 200 && asked > 40, "{merged_whole} {asked}");
    }
}
