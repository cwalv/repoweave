//! An `rwv.toml` a merge or a replay left unmerged, read from the sides the
//! VCS recorded for it, and the check of a text merge of it the VCS made
//! with no conflict. Each key of a member, of an integration's table or of
//! `[workweave]`, where every side holds that table, is one entry; a table
//! some side lacks and every other top-level key are each one, whole. An
//! entry the two sides changed, added or removed differently is in conflict
//! where the VCS left it inside a region in conflict.

use crate::manifest::Manifest;
use crate::op_state::OpVerb;
use crate::op_state::{ManifestStop, ManifestStopKind, StopSides};
use crate::path_spelling::shell_word;
use crate::vcs::{Action, CommitId, ConflictSides, Vcs, VcsError};
use crate::works_out::Decided;
use crate::workspace::rwv_line_for;
use anyhow::Context;
use std::path::Path;

/// What `--continue --keep` keeps: in each region of a conflict the VCS
/// left, the branch checked out's side or the side it takes in; or, where
/// the check stopped a text merge that differs from the merge of the values,
/// that text merge, or `rwv.toml` as it stands in the working copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Side {
    /// In each region both sides changed, the branch checked out's value (or the branch a carry replays)
    Yours,
    /// In each region both sides changed, the value of the side taken in
    Incoming,
    /// Where the check stopped a text merge: that text merge, as the VCS made it
    TextMerge,
    /// Where the check stopped a text merge: `rwv.toml` as it stands in the working copy
    Working,
}

/// What `rwv cherry-pick --continue --keep` keeps where the check stopped a
/// text merge of `rwv.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum CheckedSide {
    /// The text merge the check stopped, as the VCS made it
    TextMerge,
    /// `rwv.toml` as it stands in the working copy
    Working,
}

impl From<CheckedSide> for Side {
    fn from(side: CheckedSide) -> Self {
        match side {
            CheckedSide::TextMerge => Self::TextMerge,
            CheckedSide::Working => Self::Working,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Taking {
    Yours,
    Incoming,
}

impl Side {
    fn word(self) -> &'static str {
        match self {
            Self::Yours => "yours",
            Self::Incoming => "incoming",
            Self::TextMerge => "text-merge",
            Self::Working => "working",
        }
    }
}

/// Top-level tables whose keys are each one entry.
const KEYED_TABLES: [&str; 2] = ["repositories", "integrations"];

const BY_HAND: &str = "edit rwv.toml into what you mean, then mark it resolved";

pub(crate) const KEEP_TEXT_MERGE: &str = "keep the text merge as the VCS made it";
pub(crate) const STAGE_OWN: &str =
    "edit rwv.toml into what you mean and mark it resolved, then continue";
pub(crate) const TAKE_WORKING: &str =
    "edit rwv.toml into what you mean, then take it as it stands in the working copy";

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EntryConflict {
    pub(crate) path: Vec<String>,
    pub(crate) base: Option<toml::Value>,
    pub(crate) yours: Option<toml::Value>,
    pub(crate) incoming: Option<toml::Value>,
}

/// What is said of a repo that an open entry names.
pub(crate) const WAITS: &str = "left as it is until rwv.toml is answered";

#[allow(
    dead_code,
    reason = "said by whoever works out commits that leave one open"
)]
impl EntryConflict {
    pub(crate) fn repo(&self) -> Option<&str> {
        match &self.path[..] {
            [table, repo, ..] if table == "repositories" => Some(repo),
            _ => None,
        }
    }

    pub(crate) fn said(&self, incoming: &str) -> String {
        let told = self.told(incoming);
        format!("rwv.toml: both sides changed {told}. Yours is used here until you answer")
    }

    pub(crate) fn name(&self) -> String {
        match &self.path[..] {
            [table, member, field] if table == "repositories" => format!("the {field} of {member}"),
            path => entry_name(path),
        }
    }

    /// The lines that answer with the incoming value and with mine, for the project at
    /// `dir`. `None` where no command sets one of them.
    pub(crate) fn answers(&self, dir: &Path) -> Option<[String; 2]> {
        let words: Vec<_> = self.path.iter().map(|key| shell_word(key)).collect();
        let path: Vec<_> = words.iter().map(|key| &**key).collect();
        let is_removed = self.incoming.is_none() || self.yours.is_none();
        let line = |value: &Option<toml::Value>| {
            let to = value.as_ref().and_then(toml::Value::as_str).map(shell_word);
            let args = match (&path[..], value) {
                (["repositories", repo, key @ ("role" | "branch" | "url")], _) => {
                    format!("member set-{key} {repo} {}", to?)
                }
                (["repositories", repo], None) => format!("member remove {repo}"),
                (["repositories", _], Some(entry)) if is_removed => {
                    format!("member add {}", shell_word(entry.get("url")?.as_str()?))
                }
                (["integrations", name, "enabled"], Some(is_on)) => {
                    format!("integration set-enabled {name} {is_on}")
                }
                ([.., "history"], _) => {
                    let of_repo = path.get(1).map(|repo| format!(" --repo {repo}"));
                    let to = to.unwrap_or("--unset".into());
                    format!("branch set-history {to}{}", of_repo.unwrap_or_default())
                }
                _ => return None,
            };
            Some(rwv_line_for(dir, &args))
        };
        Some([line(&self.incoming)?, line(&self.yours)?])
    }

    /// What each side made of it, the incoming one called `incoming`.
    pub(crate) fn told(&self, incoming: &str) -> String {
        let name = self.name();
        let made = |side: &Option<toml::Value>| match side {
            None => "removed".to_owned(),
            Some(toml::Value::Table(_)) if self.base.is_none() => "added".to_owned(),
            Some(toml::Value::Table(_)) => "changed".to_owned(),
            Some(toml::Value::String(value)) => value.clone(),
            Some(value) => value.to_string(),
        };
        format!(
            "{name}: {incoming} {}, yours {}",
            made(&self.incoming),
            made(&self.yours)
        )
    }
}

#[derive(Debug)]
pub(crate) enum Reading {
    /// The VCS merged the text with no conflict and the check stopped it:
    /// the text merge, and how it differs from the merge of the values.
    Checked {
        text_merge: String,
        lines: Vec<String>,
    },
    /// The VCS left regions in conflict: each entry in them both sides
    /// changed differently, and for each side the file that takes it there,
    /// or why there is none.
    Conflicted {
        conflicts: Vec<EntryConflict>,
        taking: [Result<String, String>; 2],
    },
    Unreadable {
        what: String,
    },
}

struct Sides {
    base: Option<Manifest>,
    yours: Manifest,
    incoming: Manifest,
}

fn read(sides: &ConflictSides) -> Result<Sides, (&'static str, String)> {
    let parse = |side: &'static str, text: &Option<String>| -> Result<Manifest, _> {
        let text = text
            .as_deref()
            .ok_or((side, "it holds no rwv.toml".to_owned()))?;
        Manifest::merge_side(text).map_err(|e| (side, format!("{e:#}")))
    };
    Ok(Sides {
        base: sides
            .base
            .is_some()
            .then(|| parse("common base", &sides.base))
            .transpose()?,
        yours: parse("yours", &sides.yours)?,
        incoming: parse("incoming", &sides.incoming)?,
    })
}

impl Sides {
    /// A side with no file reads as no table.
    fn tables(&self) -> anyhow::Result<[toml::Table; 3]> {
        Ok([
            self.base
                .as_ref()
                .map(Manifest::whole)
                .transpose()?
                .unwrap_or_default(),
            self.yours.whole()?,
            self.incoming.whole()?,
        ])
    }

    /// The merge of the values with each entry both sides changed
    /// differently as `text_merge` holds it: that entry is the text merge's
    /// to make.
    fn merged_over(&self, text_merge: &Manifest) -> anyhow::Result<Manifest> {
        let text_merge = text_merge.whole()?;
        let [_, yours, _] = self.tables()?;
        self.merged_with(yours, None, |path, _, _| at(&text_merge, path).cloned())
    }

    /// `regions`, the file taking `taking`'s side in each region in
    /// conflict, with each entry the two sides' files differ in settled by
    /// its values: the side that changed it, or `taking`'s where both did.
    fn settled(
        &self,
        regions: &toml::Table,
        other: &toml::Table,
        taking: Taking,
    ) -> anyhow::Result<Manifest> {
        let in_regions = self.in_regions(regions, other)?;
        self.merged_with(regions.clone(), Some(&in_regions), |_, yours, incoming| {
            match taking {
                Taking::Yours => yours,
                Taking::Incoming => incoming,
            }
            .cloned()
        })
    }

    /// `text`, the file taking `taking`'s side in each region in conflict,
    /// rewritten to [`Self::settled`]'s merge, the keys `ignore-if-unknown`
    /// names and the list itself included.
    fn settled_text(
        &self,
        text: &str,
        regions: &toml::Table,
        other: &toml::Table,
        taking: Taking,
    ) -> anyhow::Result<String> {
        let merged = self.settled(regions, other, taking)?;
        Ok(Manifest::edit_text(&self.listing_every_side(text), |m| *m = merged)?.0)
    }

    /// `text` listing in `ignore-if-unknown` every entry any side lists: a
    /// file taking one side in each region in conflict holds the keys the
    /// other side added and listed, which only the union lets it read.
    fn listing_every_side(&self, text: &str) -> String {
        let mut union: Vec<String> = [self.base.as_ref(), Some(&self.yours), Some(&self.incoming)]
            .into_iter()
            .flatten()
            .flat_map(|side| side.ignore_if_unknown.iter())
            .map(|pattern| pattern.spelled().to_owned())
            .collect();
        union.sort();
        union.dedup();
        crate::manifest::ignore_list::written(text, &union)
    }

    /// The reading of a stop whose region-taking files are `yours` and
    /// `incoming`, as the VCS's picks give them.
    fn conflicted(&self, yours: &str, incoming: &str) -> anyhow::Result<Reading> {
        let parsed = |side: &str, text: &str| {
            Manifest::merge_side(&self.listing_every_side(text))
                .and_then(|m| m.whole())
                .map_err(|e| {
                    format!(
                        "rwv.toml taking {side} in each region in conflict does not read as a \
                         manifest ({e:#})"
                    )
                })
        };
        let (yours_table, incoming_table) =
            match (parsed("yours", yours), parsed("incoming", incoming)) {
                (Ok(y), Ok(i)) => (y, i),
                (Err(what), _) | (_, Err(what)) => return Ok(Reading::Unreadable { what }),
            };
        let settle = |taking, text: &str, regions, other| {
            self.settled_text(text, regions, other, taking)
                .map_err(|e| format!("{e:#}"))
        };
        Ok(Reading::Conflicted {
            conflicts: self.in_conflict(&yours_table, &incoming_table)?,
            taking: [
                settle(Taking::Yours, yours, &yours_table, &incoming_table),
                settle(Taking::Incoming, incoming, &incoming_table, &yours_table),
            ],
        })
    }

    /// `on`, with each entry of `only` (every entry where it is `None`) set
    /// to the merge of its values: the side that changed it, or
    /// `in_conflict` where both changed it differently.
    fn merged_with(
        &self,
        mut on: toml::Table,
        only: Option<&[Vec<String>]>,
        in_conflict: impl Fn(
            &[String],
            Option<&toml::Value>,
            Option<&toml::Value>,
        ) -> Option<toml::Value>,
    ) -> anyhow::Result<Manifest> {
        let [base, yours, incoming] = self.tables()?;
        let paths = match only {
            Some(only) => only.to_vec(),
            None => entries(&[&base, &yours, &incoming]),
        };
        for path in paths {
            let (b, o, t) = (at(&base, &path), at(&yours, &path), at(&incoming, &path));
            let value = if o == b {
                t.cloned()
            } else if t == b || t == o {
                o.cloned()
            } else {
                in_conflict(&path, o, t)
            };
            put(&mut on, &path, value);
        }
        let text = toml::to_string(&on).context("failed to serialize the merged rwv.toml")?;
        Manifest::from_toml_str(&text)
    }

    /// Each entry whose value differs between `regions` and `other`, the
    /// files taking each side in the regions in conflict.
    fn in_regions(
        &self,
        regions: &toml::Table,
        other: &toml::Table,
    ) -> anyhow::Result<Vec<Vec<String>>> {
        let [base, yours, incoming] = self.tables()?;
        Ok(entries(&[&base, &yours, &incoming, regions, other])
            .into_iter()
            .filter(|path| at(regions, path) != at(other, path))
            .collect())
    }

    /// Each entry both sides changed differently whose value differs
    /// between `regions` and `other`.
    fn in_conflict(
        &self,
        regions: &toml::Table,
        other: &toml::Table,
    ) -> anyhow::Result<Vec<EntryConflict>> {
        let [base, yours, incoming] = self.tables()?;
        Ok(self
            .in_regions(regions, other)?
            .into_iter()
            .filter_map(|path| {
                let (b, o, t) = (at(&base, &path), at(&yours, &path), at(&incoming, &path));
                (o != t && t != b && o != b).then(|| EntryConflict {
                    path,
                    base: b.cloned(),
                    yours: o.cloned(),
                    incoming: t.cloned(),
                })
            })
            .collect())
    }
}

/// Whose value stands in a merge where both sides changed an entry differently.
#[derive(Clone, Copy)]
pub(crate) enum Stands {
    Incoming,
    Yours,
}

/// `by_lines`, the texts of `sides` merged by lines, or the incoming one where that
/// does not read, with each entry as the merge of its values has it; and each entry
/// both changed differently, which is as the side that `stands` has it.
pub(crate) fn merged_text(
    sides: &ConflictSides,
    by_lines: &str,
    stands: Stands,
) -> anyhow::Result<(String, Vec<EntryConflict>)> {
    let read = read(sides).map_err(|(side, why)| {
        crate::untokened!(EnvironmentPassthrough, "{side} does not read ({why})")
    })?;
    let [_, yours, incoming] = read.tables()?;
    let conflicts = read.in_conflict(&yours, &incoming)?;
    let merged = read.merged_with(incoming, None, |_, yours, incoming| {
        let value = match stands {
            Stands::Incoming => incoming,
            Stands::Yours => yours,
        };
        value.cloned()
    })?;
    let edited =
        |text: &str| Manifest::edit_text(&read.listing_every_side(text), |m| *m = merged.clone());
    let incoming = sides.incoming.as_deref().unwrap_or_default();
    let (text, _) = edited(by_lines).or_else(|_| edited(incoming))?;
    Ok((text, conflicts))
}

/// `sides`, main's, the base and mine, with what turned `from` into `to` done on each.
/// An entry that main has otherwise than `from` is open then, over what `from` has of
/// it, for that is what whoever wrote `to` saw.
fn changed_on_each(
    [from, to, sides]: [&[String; 3]; 3],
    by_lines: &dyn Fn([&str; 3]) -> String,
) -> anyhow::Result<[String; 3]> {
    let changed = |n: usize, stands| {
        let texts = ConflictSides {
            base: Some(from[n].clone()),
            yours: Some(to[n].clone()),
            incoming: Some(sides[n].clone()),
        };
        merged_text(&texts, &by_lines([&from[n], &to[n], &sides[n]]), stands)
    };
    let (main, both) = changed(0, Stands::Incoming)?;
    let (base, _) = changed(1, Stands::Incoming)?;
    let (mine, _) = changed(2, Stands::Yours)?;
    let mut saw = Manifest::merge_side(&base)?.whole()?;
    both.into_iter()
        .for_each(|entry| put(&mut saw, &entry.path, entry.base));
    let saw = Manifest::from_toml_str(&toml::to_string(&saw)?)?;
    let (base, _) = Manifest::edit_text(&base, |it| *it = saw)?;
    Ok([main, base, mine])
}

/// A text that all three sides have.
pub(crate) fn alike(text: &str) -> [String; 3] {
    [(); 3].map(|()| text.to_owned())
}

/// `onto`, the sides of the `rwv.toml` that `commit` comes to stand on, with each of
/// `changes`, from which sides to which, done to it; an entry that both changed is left
/// open. `by_lines` merges a base, yours and theirs. Made anew at each move, for what no
/// author wrote would be taken for news.
pub(crate) fn with_changes(
    by_lines: &dyn Fn([&str; 3]) -> Result<String, VcsError>,
    commit: &CommitId,
    changes: &[[[String; 3]; 2]],
    onto: [String; 3],
) -> anyhow::Result<Decided> {
    let unmerged = std::cell::RefCell::new(None);
    let by_lines = |texts: [&str; 3]| {
        by_lines(texts).unwrap_or_else(|e| {
            unmerged.replace(Some(e));
            texts[2].to_owned()
        })
    };
    let mut changes = changes.iter();
    let sides = changes.try_fold(onto, |sides, [from, to]| {
        changed_on_each([from, to, &sides], &by_lines)
    });
    if let Some(e) = unmerged.take() {
        return Err(e.into());
    }
    let sides = sides.with_context(|| {
        format!(
            "both sides changed it, and commit {} can't go along",
            commit.short()
        )
    })?;
    let [incoming, base, yours] = sides.clone().map(Some);
    let texts = ConflictSides {
        base,
        yours,
        incoming,
    };
    let (text, asks) = merged_text(&texts, &sides[0], Stands::Incoming)?;
    Ok(match asks.is_empty() {
        true => Decided::File(text),
        false => Decided::Open(sides),
    })
}

/// The `ignore-if-unknown` list, each of whose entries is one entry here, as
/// the keys of a member are: two sides each adding one keep both.
const LISTED: &str = crate::manifest::ignore_list::KEY;

static LISTED_HERE: toml::Value = toml::Value::Boolean(true);

fn listed_in(side: &toml::Table) -> impl Iterator<Item = &str> {
    side.get(LISTED)
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str)
}

pub(crate) fn entries(sides: &[&toml::Table]) -> Vec<Vec<String>> {
    let mut keys: Vec<&String> = sides.iter().flat_map(|side| side.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut paths = Vec::new();
    for key in keys {
        if key == LISTED {
            let mut listed: Vec<&str> = sides.iter().flat_map(|side| listed_in(side)).collect();
            listed.sort();
            listed.dedup();
            paths.extend(
                listed
                    .into_iter()
                    .map(|entry| vec![key.clone(), entry.to_owned()]),
            );
            continue;
        }
        let keyed = KEYED_TABLES.contains(&key.as_str())
            && sides
                .iter()
                .all(|side| side.get(key).is_none_or(toml::Value::is_table));
        let tables: Vec<Vec<String>> = if keyed {
            let mut subs: Vec<&String> = sides
                .iter()
                .filter_map(|side| side.get(key).and_then(toml::Value::as_table))
                .flat_map(toml::Table::keys)
                .collect();
            subs.sort();
            subs.dedup();
            subs.into_iter()
                .map(|sub| vec![key.clone(), sub.clone()])
                .collect()
        } else {
            vec![vec![key.clone()]]
        };
        for table in tables {
            match fields(sides, &table) {
                Some(fields) => paths.extend(fields.into_iter().map(|field| {
                    let mut path = table.clone();
                    path.push(field.clone());
                    path
                })),
                None => paths.push(table),
            }
        }
    }
    paths
}

/// The keys of the table at `entry`, a member, an integration or
/// `[workweave]`, where every side holds it as a table; `None` otherwise,
/// and the entry is judged whole.
fn fields<'a>(sides: &[&'a toml::Table], entry: &[String]) -> Option<Vec<&'a String>> {
    if entry.len() == 1 && entry[0] != "workweave" {
        return None;
    }
    let tables = sides
        .iter()
        .map(|side| at(side, entry).and_then(toml::Value::as_table))
        .collect::<Option<Vec<_>>>()?;
    let mut fields: Vec<&String> = tables.iter().flat_map(|table| table.keys()).collect();
    fields.sort();
    fields.dedup();
    Some(fields)
}

pub(crate) fn at<'a>(table: &'a toml::Table, path: &[String]) -> Option<&'a toml::Value> {
    if let [key, entry] = path {
        if key == LISTED {
            return listed_in(table).any(|e| e == entry).then_some(&LISTED_HERE);
        }
    }
    let (last, parents) = path.split_last()?;
    let mut table = table;
    for key in parents {
        table = table.get(key)?.as_table()?;
    }
    table.get(last)
}

pub(crate) fn put(table: &mut toml::Table, path: &[String], value: Option<toml::Value>) {
    if let [key, entry] = path {
        if key == LISTED {
            let mut listed: Vec<String> = listed_in(table)
                .filter(|e| e != entry)
                .map(str::to_owned)
                .collect();
            if value.is_some() {
                listed.push(entry.clone());
            }
            listed.sort();
            match listed.is_empty() {
                true => table.remove(LISTED),
                false => table.insert(
                    LISTED.to_owned(),
                    toml::Value::Array(listed.into_iter().map(toml::Value::String).collect()),
                ),
            };
            return;
        }
    }
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut table = table;
    for key in parents {
        let Some(inner) = table
            .entry(key.clone())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
        else {
            return;
        };
        table = inner;
    }
    match value {
        Some(value) => table.insert(last.clone(), value),
        None => table.remove(last),
    };
}

/// How `rwv.toml` in `dir` reads at `stop`: `None` where no check's stop
/// stands and the VCS holds it merged.
pub(crate) fn reading(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    stop: Option<&ManifestStop>,
) -> anyhow::Result<Option<Reading>> {
    let checked = stop.is_some_and(|stop| stop.kind == ManifestStopKind::Checked);
    if !checked && !unmerged(vcs, views, dir)? {
        return Ok(None);
    }
    let Some(stop) = stop else {
        return Ok(Some(Reading::Unreadable {
            what: "the stop at rwv.toml was not recorded, so no side of it can be taken; to take \
                   one, abort the operation and run it again"
                .to_owned(),
        }));
    };
    let recorded = match &stop.sides {
        StopSides::Read(recorded) => recorded,
        StopSides::NotText(why) => {
            return Ok(Some(Reading::Unreadable {
                what: format!(
                    "rwv.toml's sides do not read as text ({why}), so no side of it can be taken"
                ),
            }))
        }
    };
    let sides = match read(recorded) {
        Ok(sides) => sides,
        Err((side, why)) => {
            return Ok(Some(Reading::Unreadable {
                what: format!("rwv.toml's {side} side does not read as a manifest ({why})"),
            }))
        }
    };
    if stop.kind == ManifestStopKind::Checked {
        return Ok(Some(Reading::Checked {
            lines: differences(&stop.working, &sides)?,
            text_merge: stop.working.clone(),
        }));
    }
    let Some([yours, incoming]) = views
        .handle(vcs, dir)?
        .picks(Manifest::FILE_NAME, &stop.working)?
    else {
        return Ok(Some(Reading::Unreadable {
            what: "rwv.toml as the stop left it holds no region in conflict the VCS marked"
                .to_owned(),
        }));
    };
    sides.conflicted(&yours, &incoming).map(Some)
}

/// How `text_merge`, a text merge of `rwv.toml`, differs from the merge of
/// the values of `sides` in an entry at most one side changed, then each
/// entry both sides changed that it holds as one side's value; nothing where
/// no entry at most one side changed differs, or where it does not parse,
/// which the stop for an unparseable result answers.
fn differences(text_merge: &str, sides: &Sides) -> anyhow::Result<Vec<String>> {
    let Ok(text_merge) = Manifest::from_toml_str(text_merge) else {
        return Ok(Vec::new());
    };
    let values = sides.merged_over(&text_merge)?.whole()?;
    let text_merge = text_merge.whole()?;
    let differing: Vec<String> = entries(&[&text_merge, &values])
        .into_iter()
        .filter_map(|path| {
            let (t, v) = (at(&text_merge, &path), at(&values, &path));
            (t != v).then(|| {
                format!(
                    "  {}: {} in the text merge, {} in the merge of the values",
                    entry_name(&path),
                    shown(t),
                    shown(v)
                )
            })
        })
        .collect();
    if differing.is_empty() {
        return Ok(Vec::new());
    }
    let [base, yours, incoming] = sides.tables()?;
    let both_changed: Vec<String> = entries(&[&base, &yours, &incoming])
        .into_iter()
        .filter_map(|path| {
            let (b, o, t) = (at(&base, &path), at(&yours, &path), at(&incoming, &path));
            let held = at(&text_merge, &path);
            (o != b && t != b && o != t && (held == o || held == t)).then(|| {
                format!(
                    "  {}: {} in yours, {} incoming; the text merge holds {}",
                    entry_name(&path),
                    shown(o),
                    shown(t),
                    shown(held)
                )
            })
        })
        .collect();
    let mut lines = vec![
        "rwv.toml: the VCS merged its text with no conflict, into a manifest that differs from \
         the merge of both sides' values:"
            .to_owned(),
    ];
    lines.extend(differing);
    if !both_changed.is_empty() {
        lines.push(
            "both sides changed these entries, and the text merge holds one side's value:"
                .to_owned(),
        );
        lines.extend(both_changed);
    }
    Ok(lines)
}

/// The sides of `sides`, read, where `text_merge` differs from the merge of
/// their values and both sides changed `rwv.toml`.
fn differing(sides: &ConflictSides, text_merge: &str) -> anyhow::Result<Option<Sides>> {
    if sides.yours == sides.base || sides.incoming == sides.base {
        return Ok(None);
    }
    let Ok(read) = read(sides) else {
        return Ok(None);
    };
    Ok((!differences(text_merge, &read)?.is_empty()).then_some(read))
}

/// How `tip`, the replayed tip's `rwv.toml`, differs from the merge of the
/// values of `sides`: the merge base, the branch's tip before the replay and
/// the commit replayed onto. A tip that does not parse is not judged.
pub(crate) fn check_tip(sides: &ConflictSides, tip: &str) -> anyhow::Result<Option<Vec<String>>> {
    Ok(match differing(sides, tip)? {
        Some(read) => Some(differences(tip, &read)?),
        None => None,
    })
}

/// Journal the check's stop at `rwv.toml` in `dir` on the op at `workspace`,
/// with `sides` and the working file as the VCS merged it. The VCS's own
/// record of the path is left as its merge made it: the stop stands while
/// the op's record holds it.
fn stop_checked(dir: &Path, workspace: &Path, sides: &ConflictSides) -> anyhow::Result<()> {
    let working = std::fs::read_to_string(dir.join(Manifest::FILE_NAME))
        .context("failed to read the merged rwv.toml")?;
    crate::op_state::journal_manifest_stop(
        workspace,
        Some(ManifestStop {
            kind: ManifestStopKind::Checked,
            working,
            sides: StopSides::Read(sides.clone()),
        }),
    )
}

/// Check `text_merge`, the text the VCS merged `rwv.toml` into in `dir` with
/// no conflict, for a port that carries the tables of `rwv.toml` and keeps
/// `ours`' entries and `history`: it is judged against the merge of the
/// values of `sides` with those standing on every side. Where it does not
/// parse or differs, journal the check's stop, the working file left as the
/// VCS merged it, and return the lines saying how.
pub(crate) fn check_ported_text_merge(
    dir: &Path,
    workspace: &Path,
    sides: &ConflictSides,
    text_merge: &str,
    ours: &Manifest,
) -> anyhow::Result<Option<Vec<String>>> {
    let hold = |text: &str| -> anyhow::Result<String> {
        Ok(Manifest::edit_text(text, |m| {
            m.history = ours.history;
            m.keep_repositories_of(ours);
        })?
        .0)
    };
    let lines = match Manifest::in_checkout(text_merge, dir) {
        Err(error) => std::iter::once(
            "rwv.toml: the VCS merged its text with no conflict, into a file that does not parse:"
                .to_owned(),
        )
        .chain(format!("{error:#}").lines().map(|line| format!("  {line}")))
        .collect(),
        Ok(_) => {
            let held = ConflictSides {
                base: sides.base.as_deref().map(hold).transpose()?,
                yours: sides.yours.as_deref().map(hold).transpose()?,
                incoming: sides.incoming.as_deref().map(hold).transpose()?,
            };
            let Ok(read) = read(&held) else {
                return Ok(None);
            };
            differences(&hold(text_merge)?, &read)?
        }
    };
    if lines.is_empty() {
        return Ok(None);
    }
    stop_checked(dir, workspace, sides)?;
    Ok(Some(lines))
}

/// The sides of `rwv.toml` a merge or replay of `incoming` into `yours` over
/// `base` records.
pub(crate) fn sides_at(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    base: Option<&CommitId>,
    yours: &CommitId,
    incoming: &CommitId,
) -> ConflictSides {
    let store = views.store_handle(vcs, dir).ok();
    let at = |commit: &CommitId| {
        store
            .as_ref()?
            .history()
            .text(commit, Manifest::FILE_NAME)
            .ok()?
    };
    ConflictSides {
        base: base.and_then(at),
        yours: at(yours),
        incoming: at(incoming),
    }
}

/// The sides of `rwv.toml` a merge of `incoming` into `yours` is checked
/// against, over the one base of the two.
pub(crate) fn sides_to_check(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    yours: &CommitId,
    incoming: &CommitId,
) -> anyhow::Result<ConflictSides> {
    let base = crate::merge_base::MergeBase::of_manifest(vcs, views, dir, yours, incoming)?;
    let sides = sides_at(vcs, views, dir, None, yours, incoming);
    Ok(ConflictSides {
        base: base
            .as_ref()
            .and_then(|base| base.text())
            .map(str::to_owned),
        ..sides
    })
}

/// Whether `text_merge`, the text the VCS merged `rwv.toml` into with no
/// conflict, differs from the merge of the values of `sides`.
pub(crate) fn text_merge_differs(sides: &ConflictSides, text_merge: &str) -> anyhow::Result<bool> {
    Ok(differing(sides, text_merge)?.is_some())
}

/// Check the merge of `incoming` stopped in `dir`, where it left `rwv.toml`
/// merged, against the merge of the values of its sides. Where they differ, journal
/// the check's stop on the op at `workspace`, the working file left as the
/// VCS merged it; return whether it did.
pub(crate) fn check_merge_in_flight(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    incoming: &CommitId,
    workspace: &Path,
) -> anyhow::Result<bool> {
    let seen = views.checkout(vcs, dir)?;
    if !crate::take_in::stopped_in(&seen, crate::vcs::StoppedKind::Merge)
        || seen
            .unresolved_paths()
            .iter()
            .any(|path| path == Manifest::FILE_NAME)
    {
        return Ok(false);
    }
    let Some(text_merge) = views
        .handle(vcs, dir)?
        .next_commit_version(Manifest::FILE_NAME)?
    else {
        return Ok(false);
    };
    let yours = views.head(vcs, dir)?.id().clone();
    let sides = sides_to_check(vcs, views, dir, &yours, incoming)?;
    if differing(&sides, &text_merge)?.is_none() {
        return Ok(false);
    }
    stop_checked(dir, workspace, &sides)?;
    Ok(true)
}

/// At the `typed` continue of the operation stopped in the active project,
/// `keep` naming what to take. Where `rwv.toml` is unmerged with regions in
/// conflict, write the file taking `keep`'s side in them and mark it
/// resolved, rwv.toml holding nothing but what the stop wrote; where the check
/// stopped a text merge, `--keep text-merge` marks the working file resolved
/// while it holds that text merge, and nothing is written. Where the replayed
/// tip's `rwv.toml` differs from the merge of the values, `--keep text-merge`
/// keeps it. Refuse a bare continue while `rwv.toml` is unmerged, a side
/// named where no region is in conflict, and a merge or replay in flight that
/// is not the operation's.
pub(crate) fn continue_at_stop(
    ctx: &crate::workspace::WorkspaceContext,
    typed: OpVerb,
    keep: Option<Side>,
) -> anyhow::Result<()> {
    let Some(project) = ctx.active_project() else {
        return Ok(());
    };
    let dir = crate::workspace::project_dir(ctx.active_path(), project);
    let vcs = crate::vcs::project_vcs();
    let vcs = vcs.as_ref();
    let views = &crate::views::Views::new();
    if !views.handle(vcs, &dir).is_ok() {
        return Ok(());
    }
    let Some(record) = crate::op_state::read_owner(ctx.active_path())? else {
        crate::op_state::resume(ctx.active_path())?;
        return Ok(());
    };
    let checked = record
        .take_in
        .as_ref()
        .and_then(|take_in| take_in.manifest_stop.as_ref())
        .is_some_and(|stop| stop.kind == ManifestStopKind::Checked);
    if typed == OpVerb::CherryPick && !checked {
        return match keep {
            None => Ok(()),
            Some(side) => Err(crate::refusal::refusal(
                crate::refusal::RefusalKind::OpParked,
                format!(
                    "no text merge of rwv.toml is stopped for a check here, so `--keep {}` has \
                     nothing to settle; run `{}` without it",
                    side.word(),
                    crate::op_state::resume_command(typed)
                ),
            )),
        };
    }
    let workspace = ctx.active_path();
    crate::sync::hold_on_drift(
        vcs,
        views,
        crate::workspace::project_rel_path(project),
        &dir,
        crate::diagnosis::Judging::project_repo,
        record.verb,
    )?;
    let resume = crate::op_state::resume_command_at(record.verb, workspace);
    let refused = |head: &str, lines: Vec<String>| {
        let mut text = format!(
            "{head} in {} at {}:\n",
            crate::workspace::project_rel_path(project),
            dir.display()
        );
        let keeps = lines
            .iter()
            .any(|line| line.contains(&format!("{resume} --keep")));
        for line in lines {
            text.push_str(&line);
            text.push('\n');
        }
        let abort = crate::op_state::abort_command_at(workspace);
        let tail = match keeps {
            true => format!(
                "or `{abort}` to put everything back as it was, keeping first as a restore point each \
                 edit and commit it would discard"
            ),
            false => format!(
                "then run `{resume}`, or `{abort}` to put everything back as it was, keeping \
                 first as a restore point each edit and commit it would discard"
            ),
        };
        text.push_str(&tail);
        crate::refusal::refusal(crate::refusal::RefusalKind::OpParked, text)
    };
    let path = dir.join(Manifest::FILE_NAME);
    let done = crate::op_state::resume_command(typed);
    let stop = record
        .take_in
        .as_ref()
        .and_then(|take_in| take_in.manifest_stop.clone());
    let resolved = || -> anyhow::Result<()> {
        views.stage(vcs, &dir, crate::vcs::Staging::Add(&[Manifest::FILE_NAME]))?;
        crate::op_state::journal_manifest_stop(workspace, None)
    };
    let Some(reading) = reading(vcs, views, &dir, stop.as_ref())? else {
        if stop.is_some() {
            crate::op_state::journal_manifest_stop(workspace, None)?;
        }
        if record.verb != typed {
            return Ok(());
        }
        if let Some((rebase, _)) =
            crate::project_merge::replayed_tip_differs(vcs, views, &dir, workspace)?
        {
            return settle_tip(
                vcs, views, &dir, workspace, rebase, keep, &done, &refused, &resume,
            );
        }
        match keep {
            Some(side @ (Side::TextMerge | Side::Working)) => {
                return Err(refused(
                    "no text merge of rwv.toml is stopped for a check here",
                    vec![format!(
                        "`--keep {}` settles a text merge the check stopped; run `{resume}` \
                         without it",
                        side.word()
                    )],
                ))
            }
            Some(side) => eprintln!(
                "{done}: rwv.toml is not conflicted, so `--keep {}` takes nothing",
                side.word()
            ),
            None => {}
        }
        return Ok(());
    };
    let carried = carried_branch(views, workspace);
    let still = |reading: &Reading| {
        refused(
            match reading {
                Reading::Checked { .. } => {
                    "the check's stop at rwv.toml stands until --keep settles it"
                }
                Reading::Conflicted { .. } | Reading::Unreadable { .. } => {
                    "rwv.toml is still in conflict"
                }
            },
            reading_lines(vcs, &dir, reading, Some(&resume), carried.as_deref()),
        )
    };
    if record.verb != typed {
        return Err(still(&reading));
    }
    if let (Reading::Checked { text_merge, lines }, true) =
        (&reading, nothing_in_flight(vcs, views, &dir)?)
    {
        return concluded_outside(
            vcs, views, &dir, workspace, text_merge, lines, keep, &done, &resume,
        );
    }
    if !in_flight_is_the_operations(vcs, views, &dir, &record)? {
        return Err(refused(
            "the merge or replay in progress is not the one the stopped operation started",
            vec![format!(
                "conclude or abandon it as you started it, in {}",
                dir.display()
            )],
        ));
    }
    let (conflicts, taking) = match (&reading, keep) {
        (Reading::Conflicted { conflicts, taking }, Some(Side::Yours | Side::Incoming) | None) => {
            (conflicts, taking)
        }
        (Reading::Checked { text_merge, .. }, Some(Side::TextMerge)) => {
            if std::fs::read_to_string(&path).ok().as_ref() != Some(text_merge) {
                return Err(edited_text_merge(&resume, &refused));
            }
            resolved()?;
            eprintln!(
                "{done}: kept the text merge of rwv.toml as the VCS made it, marked resolved"
            );
            return Ok(());
        }
        (Reading::Checked { .. }, Some(Side::Working)) => {
            if !path.exists() {
                return Err(refused(
                    "rwv.toml is absent from the working copy, so `--keep working` has nothing \
                     to take",
                    reading_lines(vcs, &dir, &reading, Some(&resume), carried.as_deref()),
                ));
            }
            if let Err(error) = Manifest::from_path(&path) {
                return Err(refused(
                    "rwv.toml as it stands in the working copy does not read as a manifest, so \
                     `--keep working` takes nothing",
                    format!("{error:#}")
                        .lines()
                        .map(|line| format!("  {line}"))
                        .chain([
                            format!("{TAKE_WORKING}:"),
                            format!("  {resume} --keep working"),
                        ])
                        .collect(),
                ));
            }
            views.stage(vcs, &dir, crate::vcs::Staging::Add(&[Manifest::FILE_NAME]))?;
            crate::op_state::journal_manifest_kept_working(workspace)?;
            eprintln!("{done}: took rwv.toml as it stands in the working copy, marked resolved");
            return Ok(());
        }
        (Reading::Conflicted { .. } | Reading::Unreadable { .. }, Some(Side::Working)) => {
            return Err(refused(
                "`--keep working` takes rwv.toml where the check stopped a text merge the VCS \
                 made with no conflict; here the VCS left it unmerged",
                reading_lines(vcs, &dir, &reading, Some(&resume), carried.as_deref()),
            ))
        }
        (Reading::Checked { .. }, Some(side)) => {
            return Err(refused(
                &format!(
                    "the VCS merged rwv.toml with no conflict, so `--keep {}` has no side to take",
                    side.word()
                ),
                reading_lines(vcs, &dir, &reading, Some(&resume), carried.as_deref()),
            ))
        }
        (Reading::Conflicted { .. }, Some(Side::TextMerge)) => {
            return Err(refused(
                "rwv.toml is in conflict in the VCS's own text merge, so there is no text merge \
                 to keep",
                reading_lines(vcs, &dir, &reading, Some(&resume), carried.as_deref()),
            ))
        }
        (Reading::Checked { .. } | Reading::Unreadable { .. }, _) => return Err(still(&reading)),
    };
    let side = match keep {
        Some(side) => side,
        None if conflicts.is_empty() => Side::Yours,
        None => return Err(still(&reading)),
    };
    let text = match &taking[usize::from(side == Side::Incoming)] {
        Ok(text) => text,
        Err(why) => {
            return Err(refused(
                &format!(
                    "taking {} in each region of rwv.toml in conflict leaves no manifest ({why})",
                    side.word()
                ),
                vec![
                    format!("{BY_HAND}:"),
                    format!("  {}", mark_resolved(vcs, &dir)),
                ],
            ))
        }
    };
    if let Some(working) = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| Manifest::from_toml_str(&text).ok())
    {
        if working.declares_same(&Manifest::in_checkout(text, &dir)?) {
            resolved()?;
            eprintln!(
                "{done}: rwv.toml as it stands declares the merge of both sides; marked it resolved"
            );
            return Ok(());
        }
        return Err(refused(
            "rwv.toml as it stands reads as a manifest other than the merge of both sides",
            vec![
                "to keep it as it stands, mark it resolved, then run the continue again:"
                    .to_owned(),
                format!("  {}", mark_resolved(vcs, &dir)),
            ],
        ));
    }
    if std::fs::read_to_string(&path).ok() != stop.map(|stop| stop.working) {
        return Err(refused(
            "rwv.toml was edited since the stop",
            vec![
                "no side is written over an edit; to take one, abort the operation and run it \
                 again; to finish it by hand, mark it resolved once it holds what you mean, then \
                 run the continue again:"
                    .to_owned(),
                format!("  {}", mark_resolved(vcs, &dir)),
            ],
        ));
    }
    crate::durable_file::replace(&path, text.as_bytes()).context("failed to write rwv.toml")?;
    resolved()?;
    let took = match keep {
        Some(side) if conflicts.is_empty() => format!(
            "; no entry was in conflict, so `--keep {}` took nothing",
            side.word()
        ),
        Some(side) => format!(", taking {} for each entry in conflict", side.word()),
        None => String::new(),
    };
    eprintln!("{done}: wrote the merge of both sides of rwv.toml{took}, marked resolved");
    Ok(())
}

/// At the stop where the replayed tip's `rwv.toml` in `dir` differs from the
/// merge of the values: `--keep text-merge` keeps the tip as the VCS made it
/// and settles it for the rest of the operation, refused where another
/// `rwv.toml` is marked resolved. A bare continue leaves the stop to the
/// operation, which takes an `rwv.toml` marked resolved that parses, and
/// stops again without one.
#[allow(clippy::too_many_arguments)]
fn settle_tip(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    workspace: &Path,
    rebase: crate::op_state::Rebasing,
    keep: Option<Side>,
    done: &str,
    refused: &dyn Fn(&str, Vec<String>) -> anyhow::Error,
    resume: &str,
) -> anyhow::Result<()> {
    let Some(keep) = keep else {
        return Ok(());
    };
    if keep != Side::TextMerge {
        return Err(refused(
            &format!(
                "the VCS merged the replayed tip's rwv.toml with no conflict, so `--keep {}` \
                 has no side to take",
                keep.word()
            ),
            vec![
                format!("to {KEEP_TEXT_MERGE}:"),
                format!("  {resume} --keep text-merge"),
                format!("or {STAGE_OWN}:"),
                format!("  {}", mark_resolved(vcs, dir)),
            ],
        ));
    }
    let head = views.head(vcs, dir)?;
    let committed = views
        .store_handle(vcs, dir)?
        .history()
        .text(head.id(), Manifest::FILE_NAME)
        .ok()
        .flatten();
    if views
        .handle(vcs, dir)?
        .next_commit_version(Manifest::FILE_NAME)?
        != committed
    {
        return Err(refused(
            "an rwv.toml other than the replayed tip's is marked resolved",
            vec![
                format!("to take it, run `{resume}` without `--keep`"),
                "to keep the replayed tip's text merge, withdraw it first:".to_owned(),
                format!(
                    "  {}",
                    crate::vcs::spelled_in(vcs, Action::TakeOutOfNextCommit(&["<paths>"]), dir)
                        .replace("<paths>", Manifest::FILE_NAME)
                ),
            ],
        ));
    }
    eprintln!("{done}: kept the replayed tip's rwv.toml as the VCS merged it");
    crate::op_state::journal_tip_settled(workspace, rebase)
}

fn edited_text_merge(
    resume: &str,
    refused: &dyn Fn(&str, Vec<String>) -> anyhow::Error,
) -> anyhow::Error {
    refused(
        "rwv.toml was edited since the stop, so it no longer holds the text merge as the VCS \
         made it",
        vec![
            "to take it as it stands in the working copy:".to_owned(),
            format!("  {resume} --keep working"),
        ],
    )
}

/// Whether no merge, replay or copy is in progress in `dir`.
fn nothing_in_flight(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> anyhow::Result<bool> {
    Ok(views.checkout(vcs, dir)?.stopped.is_none())
}

/// A check's stop that still stands where what it stopped was concluded
/// with the VCS directly: the commit made holds whatever rwv.toml was
/// staged, which the check judged wrong where it is the text merge. Only
/// `--keep text-merge` against a commit holding that text merge goes on.
#[allow(clippy::too_many_arguments)]
fn concluded_outside(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    workspace: &Path,
    text_merge: &str,
    lines: &[String],
    keep: Option<Side>,
    done: &str,
    resume: &str,
) -> anyhow::Result<()> {
    let head = views.head(vcs, dir)?;
    let committed = views
        .store_handle(vcs, dir)?
        .history()
        .text(head.id(), Manifest::FILE_NAME)
        .ok()
        .flatten();
    let holds_text_merge = committed.as_deref() == Some(text_merge);
    if holds_text_merge && keep == Some(Side::TextMerge) {
        crate::op_state::journal_manifest_stop(workspace, None)?;
        eprintln!(
            "{done}: kept the text merge of rwv.toml that commit {} holds, as the VCS made it",
            head.id().short()
        );
        return Ok(());
    }
    let abort = crate::op_state::abort_command_at(workspace);
    let mut text = if holds_text_merge {
        format!(
            "what the check stopped at rwv.toml in {} was concluded outside rwv: commit {} \
             holds the text merge the check judged to differ from the merge of the values:\n",
            dir.display(),
            head.id().short()
        )
    } else {
        format!(
            "what the check stopped at rwv.toml in {} was concluded outside rwv: commit {} \
             holds an rwv.toml other than the text merge the check stopped:\n",
            dir.display(),
            head.id().short()
        )
    };
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    if holds_text_merge {
        text.push_str(&format!(
            "to {KEEP_TEXT_MERGE}, as that commit holds it:\n  {resume} --keep text-merge\n"
        ));
    }
    text.push_str(&format!(
        "to put everything back as it was, keeping first as a restore point each edit and commit it \
         would discard:\n  {abort}"
    ));
    Err(crate::refusal::refusal(
        crate::refusal::RefusalKind::OpParked,
        text,
    ))
}

/// Whether the merge or replay stopped in `dir`, if one is, is a step of
/// the operation `record`.
fn in_flight_is_the_operations(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    record: &crate::op_state::OwnerRecord,
) -> anyhow::Result<bool> {
    let seen = views.checkout(vcs, dir)?;
    Ok(seen.stopped.is_none() || crate::take_in::own_stop(&seen, &record.id).is_some())
}

/// The VCS's own steps for resolving `paths`, a line each, left out where
/// `rwv.toml` is the only one and `lines`, the stop's own, say how to settle
/// it.
pub(crate) fn resolution_hint(
    vcs: &dyn Vcs,
    dir: &Path,
    op: crate::vcs::ConflictOp,
    paths: &[String],
    lines: &[String],
) -> String {
    if !lines.is_empty() && paths.iter().all(|path| path == Manifest::FILE_NAME) {
        return String::new();
    }
    format!(
        "{}\n",
        crate::vcs::resolving(vcs, op).replace("<checkout>", &crate::workspace::quoted(dir))
    )
}

pub(crate) fn mark_resolved(vcs: &dyn Vcs, dir: &Path) -> String {
    crate::vcs::spelled(vcs, crate::vcs::Action::MarkResolved(&["<paths>"]))
        .replace("<checkout>", &crate::workspace::quoted(dir))
        .replace("<paths>", Manifest::FILE_NAME)
}

fn entry_name(path: &[String]) -> String {
    match path {
        [table, member] if table == "repositories" => member.clone(),
        [table, member, field] if table == "repositories" => format!("{member} {field}"),
        [table, name] if table == "integrations" => format!("[integrations.{name}]"),
        [table, name, field] if table == "integrations" => {
            format!("[integrations.{name}] {field}")
        }
        [table, field] if table == "workweave" => format!("[workweave] {field}"),
        [table] if table == "workweave" => "[workweave]".to_owned(),
        [table, entry] if table == LISTED => format!("{LISTED} {entry}"),
        [key] => key.clone(),
        _ => path.join("."),
    }
}

/// The table holding the entry at `path` where the entry is one of its keys.
fn keyed_in(path: &[String]) -> Option<&[String]> {
    match path {
        [_, _, _] => Some(&path[..2]),
        [table, _] if table == "workweave" => Some(&path[..1]),
        _ => None,
    }
}

/// The lines a stop of the op at `workspace` prints for an unmerged
/// `rwv.toml` in `dir`: each entry in conflict with both sides' values, and
/// the ways on. A stop the check did not journal is a conflict the VCS left,
/// journaled here with its working file. `resume` is the continue of the
/// operation stopped there, spelled to run against its workspace.
pub(crate) fn enter_stop(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    workspace: &Path,
    resume: &str,
) -> Vec<String> {
    match entered(vcs, views, dir, workspace) {
        Ok(Some(reading)) => reading_lines(
            vcs,
            dir,
            &reading,
            Some(resume),
            carried_branch(views, workspace).as_deref(),
        ),
        _ => Vec::new(),
    }
}

/// The project branch a carry of the op at `workspace` is replaying, while
/// one is: the last carry journaled whose replay has not ended.
fn carried_branch(views: &crate::views::Views, workspace: &Path) -> Option<String> {
    let owner = crate::op_state::read_owner(workspace).ok()??;
    crate::take_in::uncomposed_project_carries(views, &owner, workspace)
        .pop()
        .map(|c| c.branch)
}

fn unmerged(vcs: &dyn Vcs, views: &crate::views::Views, dir: &Path) -> anyhow::Result<bool> {
    Ok(views
        .checkout(vcs, dir)
        .map(|view| view.unresolved_paths())?
        .iter()
        .any(|path| path == Manifest::FILE_NAME))
}

fn entered(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
    workspace: &Path,
) -> anyhow::Result<Option<Reading>> {
    let mut stop = journaled_stop(workspace)?;
    if stop
        .as_ref()
        .is_some_and(|stop| stop.kind == ManifestStopKind::Checked)
    {
        return reading(vcs, views, dir, stop.as_ref());
    }
    if !unmerged(vcs, views, dir)? {
        return Ok(None);
    }
    if stop.is_none() {
        if let Ok(working) = std::fs::read_to_string(dir.join(Manifest::FILE_NAME)) {
            let sides = match manifest_conflict(vcs, views, dir) {
                Ok(Some(conflict)) => sides_of(&conflict),
                Ok(None) => return Ok(None),
                Err(e) => StopSides::NotText(format!("{e:#}")),
            };
            let conflicted = ManifestStop {
                kind: ManifestStopKind::Conflicted,
                working,
                sides,
            };
            crate::op_state::journal_manifest_stop(workspace, Some(conflicted.clone()))?;
            stop = Some(conflicted);
        }
    }
    reading(vcs, views, dir, stop.as_ref())
}

/// The conflict the checkout at `dir` records at `rwv.toml`.
fn manifest_conflict(
    vcs: &dyn Vcs,
    views: &crate::views::Views,
    dir: &Path,
) -> Result<Option<crate::vcs::Conflict>, crate::vcs::VcsError> {
    let seen = views.checkout(vcs, dir)?;
    Ok(views
        .handle(vcs, dir)?
        .conflicts(&seen)?
        .into_iter()
        .find(|conflict| conflict.path == Manifest::FILE_NAME))
}

/// A conflict's sides as text, or that one is not.
fn sides_of(conflict: &crate::vcs::Conflict) -> StopSides {
    let text = |side: &Option<Vec<u8>>| side.clone().map(String::from_utf8).transpose();
    match (
        text(&conflict.base),
        text(&conflict.yours),
        text(&conflict.incoming),
    ) {
        (Ok(base), Ok(yours), Ok(incoming)) => StopSides::Read(ConflictSides {
            base,
            yours,
            incoming,
        }),
        _ => StopSides::NotText(format!("a side of {} is not text", conflict.path)),
    }
}

fn journaled_stop(workspace: &Path) -> anyhow::Result<Option<ManifestStop>> {
    Ok(crate::op_state::read_owner(workspace)?
        .and_then(|record| record.take_in)
        .and_then(|take_in| take_in.manifest_stop))
}

/// `resume`: `None` where no operation of rwv's is stopped in `dir`.
/// `carried`: the branch a carry is replaying in `dir`, whose side is
/// yours; `None` where yours is the branch checked out there.
pub(crate) fn reading_lines(
    vcs: &dyn Vcs,
    dir: &Path,
    reading: &Reading,
    resume: Option<&str>,
    carried: Option<&str>,
) -> Vec<String> {
    let mut lines = Vec::new();
    match reading {
        Reading::Unreadable { what } => lines.push(format!("{what}; {BY_HAND}:")),
        Reading::Checked { lines: listed, .. } => {
            lines.extend(listed.iter().cloned());
            match resume {
                Some(resume) => {
                    lines.extend(settle_checked(resume));
                    return lines;
                }
                None => lines.push(format!("rwv.toml: {BY_HAND}:")),
            }
        }
        Reading::Conflicted { conflicts, taking } => {
            let mut heading: Option<&[String]> = None;
            for conflict in conflicts {
                let [yours, incoming] = [conflict.yours.as_ref(), conflict.incoming.as_ref()];
                let shown_pair = format!("{} in yours, {} incoming", shown(yours), shown(incoming));
                match keyed_in(&conflict.path) {
                    Some(table) => {
                        if heading != Some(table) {
                            heading = Some(table);
                            lines.push(format!(
                                "rwv.toml entry {} is in conflict:",
                                entry_name(table)
                            ));
                        }
                        let field = conflict.path.last().map_or("", String::as_str);
                        lines.push(format!("  {field}: {shown_pair}"));
                    }
                    None => {
                        heading = None;
                        lines.push(format!(
                            "rwv.toml entry {} is in conflict: {shown_pair}",
                            entry_name(&conflict.path)
                        ));
                        if let [Some(toml::Value::Table(yours)), Some(toml::Value::Table(theirs))] =
                            [yours, incoming]
                        {
                            let mut keys: Vec<&String> =
                                yours.keys().chain(theirs.keys()).collect();
                            keys.sort();
                            keys.dedup();
                            for key in keys.into_iter().filter(|k| yours.get(*k) != theirs.get(*k))
                            {
                                lines.push(format!(
                                    "  {key}: {} in yours, {} incoming",
                                    shown(yours.get(key)),
                                    shown(theirs.get(key))
                                ));
                            }
                        }
                    }
                }
            }
            if !conflicts.is_empty() {
                let yours = match carried {
                    Some(branch) => format!("'{branch}', the branch being carried"),
                    None => format!("the side of the branch checked out in {}", dir.display()),
                };
                lines.push(format!("(yours: {yours}; incoming: the side it takes in)"));
            }
            match resume {
                Some(resume) if conflicts.is_empty() && taking[0].is_ok() => lines.extend([
                    format!(
                        "rwv.toml: no entry is in conflict; `{resume}` writes the merge of both \
                         sides, marked resolved"
                    ),
                    format!("or {BY_HAND}:"),
                ]),
                Some(resume) => {
                    lines.push(
                        "to take one side for every entry in conflict, and write the merge of \
                         both sides, marked resolved:"
                            .to_owned(),
                    );
                    for (side, taken) in [Side::Yours, Side::Incoming].into_iter().zip(taking) {
                        lines.push(match taken {
                            Ok(_) => format!("  {resume} --keep {}", side.word()),
                            Err(why) => {
                                format!("  (taking {} leaves no manifest: {why})", side.word())
                            }
                        });
                    }
                    lines.push(format!("or {BY_HAND}:"));
                }
                None => lines.push(format!("rwv.toml: {BY_HAND}:")),
            }
        }
    }
    if lines.last().is_some_and(|line| line.ends_with(':')) {
        lines.push(format!("  {}", mark_resolved(vcs, dir)));
    }
    lines
}

/// The two ways a check's stop is settled, each spelled in full.
fn settle_checked(resume: &str) -> [String; 4] {
    [
        format!("to {KEEP_TEXT_MERGE}:"),
        format!("  {resume} --keep text-merge"),
        format!("or {TAKE_WORKING}:"),
        format!("  {resume} --keep working"),
    ]
}

fn shown(value: Option<&toml::Value>) -> String {
    match value {
        Some(toml::Value::Table(_)) => "set".to_owned(),
        Some(value) => value.to_string(),
        None => "absent".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{RepoPath, Role};

    fn member(name: &str, branch: &str) -> String {
        format!(
            "[repositories.\"local/{name}\"]\ntype = \"git\"\nurl = \"https://example.com/{name}.git\"\nbranch = \"{branch}\"\nrole = \"owned\"\n"
        )
    }

    fn sides(base: &str, ours: &str, theirs: &str) -> Sides {
        read(&ConflictSides {
            base: Some(base.to_owned()),
            yours: Some(ours.to_owned()),
            incoming: Some(theirs.to_owned()),
        })
        .unwrap()
    }

    /// Each side's file standing whole for the region in conflict.
    fn whole(sides: &Sides) -> [toml::Table; 2] {
        let [_, yours, incoming] = sides.tables().unwrap();
        [yours, incoming]
    }

    fn paths(sides: &Sides) -> Vec<String> {
        let [yours, incoming] = whole(sides);
        sides
            .in_conflict(&yours, &incoming)
            .unwrap()
            .iter()
            .map(|c| entry_name(&c.path))
            .collect()
    }

    impl Sides {
        fn merged(&self, take_incoming: bool) -> anyhow::Result<Manifest> {
            let [yours, incoming] = whole(self);
            if take_incoming {
                self.settled(&incoming, &yours, Taking::Incoming)
            } else {
                self.settled(&yours, &incoming, Taking::Yours)
            }
        }
    }

    fn branch_of(merged: &Manifest, name: &str) -> String {
        merged
            .get_entry(&RepoPath::new(format!("local/{name}")).unwrap())
            .unwrap()
            .branch
            .local_counterpart()
            .as_str()
            .to_owned()
    }

    /// Each side's file taking it in every region in conflict, as git's
    /// merge of the three texts leaves them.
    fn region_texts(base: &str, ours: &str, theirs: &str) -> [String; 2] {
        let dir = crate::tempdir().unwrap();
        for (name, text) in [("base", base), ("ours", ours), ("theirs", theirs)] {
            std::fs::write(dir.path().join(name), text).unwrap();
        }
        let out = crate::test_env::command("git")
            .args(["merge-file", "-p", "ours", "base", "theirs"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        let conflicted = String::from_utf8(out.stdout).unwrap();
        assert!(conflicted.contains("<<<<<<<"), "{conflicted}");
        [true, false].map(|taking_ours| {
            let mut kept = String::new();
            let mut region = 0;
            for line in conflicted.split_inclusive('\n') {
                if line.starts_with("<<<<<<<") {
                    region = 1;
                } else if line.starts_with("=======") && region == 1 {
                    region = 2;
                } else if line.starts_with(">>>>>>>") && region == 2 {
                    region = 0;
                } else if region == 0 || (region == 1) == taking_ours {
                    kept.push_str(line);
                }
            }
            kept
        })
    }

    /// [`merged_text`] over `by_lines`, with the names of the entries in conflict.
    fn text_of(texts: [&str; 3], by_lines: &str) -> (String, Vec<String>) {
        let [base, yours, incoming] = texts.map(|text| Some(text.to_owned()));
        let sides = ConflictSides {
            base,
            yours,
            incoming,
        };
        let (text, conflicts) = merged_text(&sides, by_lines, Stands::Incoming).unwrap();
        let names = conflicts.iter().map(|c| entry_name(&c.path));
        (text, names.collect())
    }

    #[test]
    fn a_merge_by_lines_that_holds_both_sides_is_left_as_it_is_with_its_comments() {
        let base = member("lib", "main");
        let added = |name: &str| format!("\n# why {name}\n{}", member(name, "main"));
        let [yours, incoming] = ["mine", "theirs"].map(|name| base.clone() + &added(name));
        let by_lines = base.clone() + &added("theirs") + &added("mine");
        let (text, conflicts) = text_of([&base, &yours, &incoming], &by_lines);
        assert_eq!((text, conflicts), (by_lines, vec![]));
    }

    #[test]
    fn an_entry_a_merge_by_lines_lost_or_took_from_the_wrong_side_is_put_right_alone() {
        let base = format!("# lib\n{}", member("lib", "main"));
        let yours = base.replace("owned", "fork");
        let incoming = base.replace("\"main\"", "\"next\" # since June");
        for by_lines in [&incoming, &yours, &base] {
            let (text, conflicts) = text_of([&base, &yours, &incoming], by_lines);
            assert_eq!(conflicts, Vec::<String>::new());
            assert!(text.starts_with("# lib\n"), "{text}");
            let merged = Manifest::from_toml_str(&text).unwrap();
            assert_eq!(branch_of(&merged, "lib"), "next");
            assert!(text.contains("role = \"fork\""), "{text}");
        }
    }

    #[test]
    fn the_incoming_value_stands_where_both_changed_an_entry_and_only_there() {
        let base = member("lib", "main") + &member("docs", "main");
        let yours = base.replace("owned", "fork") + "[workweave]\ncopy = [\"mine\"]\n";
        let incoming = base.replacen("owned", "dependency", 1);
        let (text, conflicts) = text_of([&base, &yours, &incoming], &incoming);
        assert_eq!(conflicts, ["local/lib role"]);
        for (part, times) in [("\"dependency\"", 1), ("\"fork\"", 1), ("\"mine\"", 1)] {
            assert_eq!(text.matches(part).count(), times, "{part}: {text}");
        }
    }

    #[test]
    fn an_entry_in_conflict_has_all_three_values_and_says_what_each_side_made_of_it() {
        let base = member("lib", "main") + &member("docs", "main");
        let yours = base
            .replacen("owned", "fork", 1)
            .replace("docs.git", "mine.git");
        let incoming = member("lib", "main").replace("owned", "dependency");
        let [base, yours, incoming] = [base, yours, incoming].map(Some);
        let sides = ConflictSides {
            base,
            yours,
            incoming: incoming.clone(),
        };
        let (_, conflicts) = merged_text(&sides, &incoming.unwrap(), Stands::Incoming).unwrap();
        let told: Vec<_> = conflicts.iter().map(|c| c.told("main")).collect();
        let role = "the role of local/lib: main dependency, yours fork";
        assert_eq!(told, ["local/docs: main removed, yours changed", role]);
        let base = conflicts[1].base.as_ref().unwrap();
        assert_eq!(base.as_str(), Some("owned"));
    }

    #[test]
    fn a_member_removed_against_changed_is_as_the_incoming_side_has_it() {
        let with = member("lib", "main") + &member("docs", "main");
        let without = member("lib", "main");
        let changed = member("lib", "main") + &member("docs", "next");
        for (yours, incoming) in [(&changed, &without), (&without, &changed)] {
            let (text, conflicts) = text_of([&with, yours, incoming], incoming);
            assert_eq!(
                (&text, &conflicts[..]),
                (incoming, &["local/docs".to_owned()][..])
            );
        }
    }

    #[test]
    fn a_member_both_added_that_reads_twice_by_lines_is_written_once() {
        let base = member("lib", "main");
        let yours = base.clone() + &member("docs", "mine") + &member("own", "main");
        let incoming = base.clone() + "# theirs\n" + &member("docs", "theirs");
        let by_lines = incoming.clone() + &member("docs", "mine") + &member("own", "main");
        let (text, conflicts) = text_of([&base, &yours, &incoming], &by_lines);
        assert_eq!(conflicts, ["local/docs"]);
        assert!(text.starts_with(&incoming), "{text}");
        let merged = Manifest::from_toml_str(&text).unwrap();
        assert_eq!(branch_of(&merged, "docs"), "theirs");
        assert_eq!(branch_of(&merged, "own"), "main");
    }

    #[test]
    fn a_side_that_is_no_manifest_is_named_and_nothing_is_merged() {
        let base = member("lib", "main");
        let sides = ConflictSides {
            base: Some(base.clone()),
            yours: Some("<<<<<<< x\n".to_owned()),
            incoming: Some(base.clone()),
        };
        let why = format!(
            "{:#}",
            merged_text(&sides, &base, Stands::Incoming).unwrap_err()
        );
        assert!(why.starts_with("yours does not read ("), "{why}");
    }

    /// The role of lib and of docs on each of `sides`.
    fn roles(sides: [String; 3]) -> [[String; 2]; 3] {
        sides.map(|side| {
            let read = Manifest::from_toml_str(&side).unwrap();
            ["lib", "docs"].map(|name| {
                let path = RepoPath::new(format!("local/{name}")).unwrap();
                read.get_entry(&path).unwrap().role.to_string()
            })
        })
    }

    #[test]
    fn a_change_done_on_each_side_opens_what_main_changed_too_and_leaves_what_was_open() {
        let of = |lib: &str, docs: &str| {
            let [lib, docs] = [("lib", lib), ("docs", docs)]
                .map(|(name, role)| member(name, "main").replace("owned", role));
            lib + &docs
        };
        let done = |from: [&str; 2], to: [&str; 2], sides: [String; 3]| {
            let [from, to] = [from, to].map(|[lib, docs]| [(); 3].map(|()| of(lib, docs)));
            changed_on_each([&from, &to, &sides], &|[_, _, side]| side.to_owned()).unwrap()
        };
        let main = of("dependency", "reference");
        let first = done(
            ["owned", "owned"],
            ["fork", "owned"],
            [&main; 3].map(Clone::clone),
        );
        let is = [
            ["dependency", "reference"],
            ["owned", "reference"],
            ["fork", "reference"],
        ];
        assert_eq!(roles(first.clone()), is);

        let second = done(["fork", "owned"], ["fork", "fork"], first.clone());
        let is = [
            ["dependency", "reference"],
            ["owned", "owned"],
            ["fork", "fork"],
        ];
        assert_eq!(roles(second), is);

        let again = done(["fork", "owned"], ["reference", "owned"], first);
        let is = [
            ["dependency", "reference"],
            ["fork", "reference"],
            ["reference", "reference"],
        ];
        assert_eq!(roles(again), is);
    }

    #[test]
    fn a_stop_where_each_side_listed_a_key_reads_and_either_side_keeps_both() {
        let base = format!(
            "{}\n[workweave]\nlink = [\".env\"]\n",
            member("lib", "main")
        );
        let ours = format!("ignore-if-unknown = [\n    \"workweave.mine\",\n]\n{base}mine = 1\n");
        let theirs = format!(
            "ignore-if-unknown = [\n    \"repositories.*.theirs\",\n]\n{}",
            base.replace("role = \"owned\"\n", "role = \"owned\"\ntheirs = 2\n")
        );
        let sides = sides(&base, &ours, &theirs);
        let [yours, incoming] = region_texts(&base, &ours, &theirs);
        let Reading::Conflicted { conflicts, taking } =
            sides.conflicted(&yours, &incoming).unwrap()
        else {
            panic!("the stop does not read");
        };
        assert!(conflicts.is_empty());
        for written in taking {
            let written = written.unwrap_or_else(|e| panic!("{e}"));
            let read = Manifest::from_toml_str(&written).unwrap_or_else(|e| panic!("{e:#}"));
            let listed: Vec<&str> = read
                .ignore_if_unknown
                .iter()
                .map(|pattern| pattern.spelled())
                .collect();
            assert_eq!(
                listed,
                ["repositories.*.theirs", "workweave.mine"],
                "{written}"
            );
            assert!(
                written.contains("mine = 1") && written.contains("theirs = 2"),
                "{written}"
            );
        }
    }

    #[test]
    fn two_sides_each_listing_a_key_keep_both_entries_and_both_keys() {
        let base = format!(
            "{}\n[workweave]\nlink = [\".env\"]\n",
            member("lib", "main")
        );
        let ours = format!("ignore-if-unknown = [\"workweave.mine\"]\n{base}mine = 1\n");
        let theirs = format!(
            "ignore-if-unknown = [\"repositories.*.theirs\"]\n{}",
            base.replace("role = \"owned\"\n", "role = \"owned\"\ntheirs = 2\n")
        );
        let sides = sides(&base, &ours, &theirs);
        assert_eq!(
            paths(&sides),
            Vec::<String>::new(),
            "an entry each side added is no conflict"
        );
        for take_incoming in [false, true] {
            let merged = sides.merged(take_incoming).unwrap();
            let listed: Vec<&str> = merged
                .ignore_if_unknown
                .iter()
                .map(|pattern| pattern.spelled())
                .collect();
            assert_eq!(listed, ["repositories.*.theirs", "workweave.mine"]);
            let ignored: Vec<String> = merged.ignored().iter().map(|k| k.listed_path()).collect();
            assert_eq!(
                ignored,
                ["repositories.\"local/lib\".theirs", "workweave.mine"],
                "take_incoming {take_incoming}"
            );
            let [yours_table, incoming_table] = whole(&sides);
            let written = if take_incoming {
                sides.settled_text(&theirs, &incoming_table, &yours_table, Taking::Incoming)
            } else {
                sides.settled_text(&ours, &yours_table, &incoming_table, Taking::Yours)
            }
            .unwrap();
            let read = Manifest::from_toml_str(&written).unwrap_or_else(|e| panic!("{e:#}"));
            assert!(read.declares_same(&merged), "{written}");
            assert!(
                written.contains("mine = 1") && written.contains("theirs = 2"),
                "{written}"
            );
        }
    }

    #[test]
    fn different_fields_of_one_member_do_not_conflict_and_merge_both() {
        let base = member("lib", "main");
        let ours = base.replace("role = \"owned\"", "role = \"fork\"");
        let theirs = member("lib", "dev");
        let sides = sides(&base, &ours, &theirs);
        assert!(paths(&sides).is_empty());
        let merged = sides.merged(false).unwrap();
        let lib = merged
            .get_entry(&RepoPath::new("local/lib").unwrap())
            .unwrap();
        assert_eq!(lib.role, Role::Fork);
        assert_eq!(branch_of(&merged, "lib"), "dev");
    }

    #[test]
    fn one_field_both_sides_changed_differently_conflicts_alone() {
        let base = member("lib", "main");
        let ours = member("lib", "x").replace("role = \"owned\"", "role = \"fork\"");
        let theirs = member("lib", "y");
        assert_eq!(paths(&sides(&base, &ours, &theirs)), ["local/lib branch"]);
    }

    #[test]
    fn keeping_a_side_takes_it_for_each_entry_in_conflict_and_the_other_side_elsewhere() {
        let base = format!("{}{}", member("a", "main"), member("b", "main"));
        let ours = format!(
            "{}{}",
            member("a", "x"),
            member("b", "main").replace("role = \"owned\"", "role = \"fork\"")
        );
        let theirs = format!("{}{}", member("a", "y"), member("b", "z"));
        let sides = sides(&base, &ours, &theirs);
        let kept_ours = sides.merged(false).unwrap();
        let kept_theirs = sides.merged(true).unwrap();
        assert_eq!(branch_of(&kept_ours, "a"), "x");
        assert_eq!(branch_of(&kept_theirs, "a"), "y");
        for merged in [&kept_ours, &kept_theirs] {
            assert_eq!(branch_of(merged, "b"), "z");
            let b = merged
                .get_entry(&RepoPath::new("local/b").unwrap())
                .unwrap();
            assert_eq!(b.role, Role::Fork);
        }
    }

    #[test]
    fn a_member_both_sides_added_differently_conflicts_whole() {
        let base = member("a", "main");
        let ours = format!("{base}{}", member("lib", "x"));
        let theirs = format!(
            "{base}{}",
            member("lib", "x").replace("role = \"owned\"", "role = \"fork\"")
        );
        assert_eq!(paths(&sides(&base, &ours, &theirs)), ["local/lib"]);
    }

    #[test]
    fn members_changed_on_one_side_each_do_not_conflict_and_merge_both() {
        let base = format!("{}{}", member("a", "main"), member("b", "main"));
        let ours = format!("{}{}", member("a", "x"), member("b", "main"));
        let theirs = format!("{}{}", member("a", "main"), member("b", "y"));
        let sides = sides(&base, &ours, &theirs);
        assert!(paths(&sides).is_empty());
        let merged = sides.merged(false).unwrap();
        assert_eq!(
            (branch_of(&merged, "a"), branch_of(&merged, "b")),
            ("x".to_owned(), "y".to_owned())
        );
    }

    #[test]
    fn removed_against_changed_conflicts_either_way_and_keeping_a_side_keeps_its_outcome() {
        let base = format!("{}{}", member("a", "main"), member("b", "main"));
        let changed = format!("{}{}", member("a", "x"), member("b", "main"));
        let removed = member("b", "main");
        assert_eq!(paths(&sides(&base, &changed, &removed)), ["local/a"]);
        let theirs_changed = sides(&base, &removed, &changed);
        assert_eq!(paths(&theirs_changed), ["local/a"]);
        let a = RepoPath::new("local/a").unwrap();
        assert!(!theirs_changed.merged(false).unwrap().contains_repo(&a));
        assert_eq!(branch_of(&theirs_changed.merged(true).unwrap(), "a"), "x");
    }

    #[test]
    fn workweave_keys_and_history_are_entries() {
        let base = format!("{}[workweave]\ncopy = [\"b\"]\n", member("a", "main"));
        let ours = format!(
            "history = \"merge\"\n{}[workweave]\ncopy = [\"o\"]\n",
            member("a", "main")
        );
        let theirs = format!(
            "history = \"linear\"\n{}[workweave]\ncopy = [\"t\"]\nlink = [\"l\"]\n",
            member("a", "main")
        );
        let sides = sides(&base, &ours, &theirs);
        assert_eq!(paths(&sides), ["history", "[workweave] copy"]);
        let merged = sides.merged(true).unwrap();
        let workweave = merged.workweave.unwrap();
        assert_eq!(workweave.copy, ["t"]);
        assert_eq!(workweave.link, ["l"]);
    }

    #[test]
    fn an_integrations_keys_are_each_an_entry() {
        let table = |enabled: bool, files: &str| {
            format!(
                "{}[integrations.static-files]\nenabled = {enabled}\nfiles = [{files}]\n",
                member("a", "main")
            )
        };
        let sides = sides(
            &table(true, "\"a\""),
            &table(false, "\"a\""),
            &table(true, "\"b\""),
        );
        assert!(paths(&sides).is_empty());
        let merged = toml::to_string(&sides.merged(false).unwrap().declared().unwrap()).unwrap();
        assert!(merged.contains("enabled = false"), "{merged}");
        assert!(merged.contains("\"b\""), "{merged}");
    }

    #[test]
    fn an_entry_both_sides_changed_the_regions_agree_on_is_not_in_conflict_and_kept() {
        let base = format!("{}[workweave]\ncopy = [\"b\"]\n", member("a", "main"));
        let ours = base
            .replace("[\"b\"]", "[\"b\", \"o\"]")
            .replace("main", "x");
        let theirs = base
            .replace("[\"b\"]", "[\"t\", \"b\"]")
            .replace("main", "y");
        let sides = sides(&base, &ours, &theirs);
        let merged_list = base
            .replace("[\"b\"]", "[\"t\", \"b\", \"o\"]")
            .replace("main", "x");
        let regions = Manifest::from_toml_str(&merged_list)
            .unwrap()
            .declared()
            .unwrap();
        let other = Manifest::from_toml_str(&merged_list.replace("\"x\"", "\"y\""))
            .unwrap()
            .declared()
            .unwrap();
        let listed: Vec<String> = sides
            .in_conflict(&regions, &other)
            .unwrap()
            .iter()
            .map(|c| entry_name(&c.path))
            .collect();
        assert_eq!(listed, ["local/a branch"]);
        let settled = toml::to_string(
            &sides
                .settled(&regions, &other, Taking::Yours)
                .unwrap()
                .declared()
                .unwrap(),
        )
        .unwrap();
        assert!(settled.contains("\"t\", \"b\", \"o\""), "{settled}");
        assert!(settled.contains("branch = \"x\""), "{settled}");
    }

    fn manifest_of(members: &[(&str, &str, Option<bool>)]) -> String {
        let mut text = "[repositories]\n".to_owned();
        for (name, role, submodules) in members {
            text.push_str(&format!(
                "\n[repositories.\"local/remotes/{name}\"]\ntype = \"git\"\nurl = \
                 \"file:///r/{name}.git\"\nbranch = \"main\"\nrole = \"{role}\"\n"
            ));
            if let Some(submodules) = submodules {
                text.push_str(&format!("recurse-submodules = {submodules}\n"));
            }
        }
        text
    }

    fn stopped_merge(repo: &Path, yours: &[u8], incoming: &[u8]) {
        let git = |args: &[&str]| {
            crate::git::git_command_in_test()
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(repo)
                .output()
                .unwrap()
                .status
                .success()
        };
        let commit = |text: &[u8]| {
            std::fs::write(repo.join(Manifest::FILE_NAME), text).unwrap();
            assert!(git(&["commit", "-qam", "side"]));
        };
        assert!(git(&["init", "-q", "-b", "main"]));
        crate::git::LineEndings::Verbatim.pin(repo);
        std::fs::write(repo.join(Manifest::FILE_NAME), member("a", "main")).unwrap();
        assert!(git(&["add", "."]) && git(&["commit", "-qm", "base"]));
        assert!(git(&["branch", "incoming"]));
        commit(yours);
        assert!(git(&["checkout", "-q", "incoming"]));
        commit(incoming);
        assert!(git(&["checkout", "-q", "main"]));
        assert!(!git(&["merge", "-q", "--no-edit", "incoming"]));
    }

    fn unreadable(reading: Option<Reading>) -> String {
        match reading {
            Some(Reading::Unreadable { what }) => what,
            other => panic!("not unreadable: {other:?}"),
        }
    }

    #[test]
    fn a_stop_not_recorded_names_the_abort_that_brings_the_sides_back() {
        let tmp = crate::tempdir().unwrap();
        stopped_merge(
            tmp.path(),
            member("a", "x").as_bytes(),
            member("a", "y").as_bytes(),
        );
        let vcs = crate::git::git_vcs();
        let what = unreadable(
            reading(vcs.as_ref(), &crate::views::Views::new(), tmp.path(), None).unwrap(),
        );
        assert!(
            what.contains("the stop at rwv.toml was not recorded"),
            "{what}"
        );
        assert!(
            what.contains("abort the operation and run it again"),
            "{what}"
        );
    }

    #[test]
    fn bytes_that_are_not_text_leave_only_the_hand_route() {
        let tmp = crate::tempdir().unwrap();
        let mut latin = member("a", "x").into_bytes();
        latin.extend_from_slice(b"# caf\xe9\n");
        stopped_merge(tmp.path(), &latin, member("a", "y").as_bytes());
        let vcs = crate::git::git_vcs();
        let stop = ManifestStop {
            kind: ManifestStopKind::Conflicted,
            working: String::new(),
            sides: match manifest_conflict(vcs.as_ref(), &crate::views::Views::new(), tmp.path()) {
                Ok(Some(conflict)) => sides_of(&conflict),
                Ok(None) => panic!("rwv.toml is not unmerged"),
                Err(e) => StopSides::NotText(format!("{e:#}")),
            },
        };
        let reading = reading(
            vcs.as_ref(),
            &crate::views::Views::new(),
            tmp.path(),
            Some(&stop),
        )
        .unwrap();
        let lines = reading_lines(
            vcs.as_ref(),
            tmp.path(),
            reading.as_ref().unwrap(),
            Some("rwv sync --continue"),
            None,
        );
        let what = unreadable(reading);
        assert!(
            what.contains("not UTF-8") || what.contains("do not read as text"),
            "{what}"
        );
        assert!(
            lines.iter().any(|line| line.contains("add -- rwv.toml")),
            "{lines:?}"
        );
    }

    #[test]
    fn keeping_a_side_takes_the_regions_of_the_working_file_git_left() {
        let tmp = crate::tempdir().unwrap();
        let repo = tmp.path();
        let git = |args: &[&str]| {
            let out = crate::git::git_command_in_test()
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .current_dir(repo)
                .output()
                .unwrap();
            out.status.success()
        };
        let commit = |text: String| {
            std::fs::write(repo.join(Manifest::FILE_NAME), text).unwrap();
            assert!(git(&["commit", "-qam", "side"]));
        };
        assert!(git(&["init", "-q", "-b", "main"]));
        crate::git::LineEndings::Verbatim.pin(repo);
        std::fs::write(
            repo.join(Manifest::FILE_NAME),
            manifest_of(&[
                ("docs", "owned", Some(false)),
                ("lib", "owned", Some(false)),
                ("zed", "owned", None),
            ]),
        )
        .unwrap();
        assert!(git(&["add", "."]) && git(&["commit", "-qm", "base"]));
        assert!(git(&["branch", "incoming"]));
        commit(manifest_of(&[
            ("docs", "owned", Some(false)),
            ("lib", "owned", Some(true)),
            ("zed", "fork", None),
        ]));
        assert!(git(&["checkout", "-q", "incoming"]));
        commit(manifest_of(&[
            ("docs", "owned", Some(false)),
            ("zed", "owned", None),
            ("zee", "owned", None),
        ]));
        assert!(git(&["checkout", "-q", "main"]));
        assert!(!git(&["merge", "-q", "--no-edit", "incoming"]));
        let vcs = crate::git::git_vcs();
        let stop = ManifestStop {
            kind: ManifestStopKind::Conflicted,
            working: std::fs::read_to_string(repo.join(Manifest::FILE_NAME)).unwrap(),
            sides: sides_of(
                &manifest_conflict(vcs.as_ref(), &crate::views::Views::new(), repo)
                    .unwrap()
                    .unwrap(),
            ),
        };
        let Some(Reading::Conflicted { conflicts, taking }) =
            reading(vcs.as_ref(), &crate::views::Views::new(), repo, Some(&stop)).unwrap()
        else {
            panic!("not read as a conflict: {}", stop.working);
        };
        let listed: Vec<String> = conflicts.iter().map(|c| entry_name(&c.path)).collect();
        assert_eq!(listed, ["local/remotes/lib"]);
        let kept = Manifest::from_toml_str(taking[0].as_ref().unwrap()).unwrap();
        let role = |name: &str| {
            kept.get_entry(&RepoPath::new(format!("local/remotes/{name}")).unwrap())
                .map(|entry| entry.role)
        };
        assert_eq!(role("zed"), Some(Role::Fork));
        assert_eq!(role("zee"), Some(Role::Owned));
        assert!(role("lib").is_some());
    }

    #[test]
    fn a_side_that_is_not_a_manifest_is_named() {
        let base = member("a", "main");
        let err = read(&ConflictSides {
            base: Some(base.clone()),
            yours: Some("<<<<<<< nope".to_owned()),
            incoming: Some(base),
        })
        .err()
        .unwrap();
        assert_eq!(err.0, "yours");
    }

    #[test]
    fn a_text_merge_that_moved_a_setting_differs_and_one_that_did_not_does_not() {
        let base = format!("{}{}", member("a", "main"), member("b", "main"));
        let ours = format!(
            "{}history = \"merge\"\n{}",
            member("a", "main"),
            member("b", "main")
        );
        let theirs = format!("{}{}", member("a", "main"), member("b", "x"));
        let sides = sides(&base, &ours, &theirs);
        let right = format!(
            "{}history = \"merge\"\n{}",
            member("a", "main"),
            member("b", "x")
        );
        assert!(differences(&right, &sides).unwrap().is_empty());
        let moved = format!(
            "{}{}history = \"merge\"\n",
            member("a", "main"),
            member("b", "x")
        );
        let lines = differences(&moved, &sides).unwrap();
        assert!(lines.iter().any(|line| line.contains("local/a history")));
        assert!(lines.iter().any(|line| line.contains("local/b history")));
        let duplicated = format!("{right}{}", member("b", "x"));
        assert!(differences(&duplicated, &sides).unwrap().is_empty());
    }
}
