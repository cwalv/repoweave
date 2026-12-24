//! The failures the scenario harness knows: the `stops` and `content` groups of
//! `tests/known-failures.tsv`. Its other lines begin with a test binary and are
//! read by `scripts/jj-judge.py`.
//!
//! The columns, tab separated: `<group> <key>`, the
//! engine (`jj`, `git`, `both`), the system (`linux`, `macos`, `both`), when it fails (`always`,
//! `sometimes`) and the cause, which in these groups begins with the tracker id of the fault,
//! then a colon. `<key>` is built by the module that reads the group. An entry for another engine
//! or system than this run's is ignored here. An `always` entry that does not fail fails the run.

use super::ENGINE;
use std::sync::OnceLock;

const LIST: &str = include_str!("../known-failures.tsv");

pub const GROUPS: [&str; 2] = ["stops", "content"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub group: String,
    pub key: String,
    pub engine: String,
    pub system: String,
    pub always: bool,
    pub cause: String,
}

impl Row {
    pub fn applies_here(&self) -> bool {
        let system = if cfg!(target_os = "macos") {
            "macos"
        } else if cfg!(target_os = "linux") {
            "linux"
        } else {
            return false;
        };
        [ENGINE, "both"].contains(&self.engine.as_str())
            && [system, "both"].contains(&self.system.as_str())
    }
}

pub fn parse(text: &str) -> Result<Vec<Row>, String> {
    let mut rows: Vec<Row> = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        let at = index + 1;
        let cells: Vec<&str> = line.split('\t').collect();
        if cells.len() != 5 || cells.iter().any(|cell| cell.trim().is_empty()) {
            return Err(format!(
                "line {at} has {} columns, not 5 with something in each",
                cells.len()
            ));
        }
        let Some((group, key)) = cells[0].split_once(' ').filter(|(_, k)| !k.contains(' ')) else {
            return Err(format!("line {at} does not begin with `<group> <key>`"));
        };
        if !["jj", "git", "both"].contains(&cells[1]) {
            return Err(format!("line {at} names no engine: {}", cells[1]));
        }
        if !["linux", "macos", "both"].contains(&cells[2]) {
            return Err(format!("line {at} names no system: {}", cells[2]));
        }
        let always = match cells[3] {
            "always" => true,
            "sometimes" => false,
            other => return Err(format!("line {at} does not say when: {other}")),
        };
        let named = cells[4]
            .split_once(": ")
            .is_some_and(|(id, _)| is_tracker_id(id));
        if GROUPS.contains(&group) && !named {
            return Err(format!(
                "line {at}: the cause does not begin with a tracker id and a colon"
            ));
        };
        let row = Row {
            group: group.to_owned(),
            key: key.to_owned(),
            engine: cells[1].to_owned(),
            system: cells[2].to_owned(),
            always,
            cause: cells[4].to_owned(),
        };
        let overlaps = |a: &str, b: &str| a == b || a == "both" || b == "both";
        if rows.iter().any(|seen| {
            (&seen.group, &seen.key) == (&row.group, &row.key)
                && overlaps(&seen.engine, &row.engine)
                && overlaps(&seen.system, &row.system)
        }) {
            return Err(format!("line {at}: {group} {key} is listed twice"));
        }
        rows.push(row);
    }
    Ok(rows)
}

fn is_tracker_id(text: &str) -> bool {
    let mut parts = text.split('.');
    let head = parts.next().unwrap_or_default();
    head.strip_prefix("rwv-")
        .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric()))
        && parts.all(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
}

pub fn all() -> &'static [Row] {
    static ROWS: OnceLock<Vec<Row>> = OnceLock::new();
    ROWS.get_or_init(|| parse(LIST).unwrap_or_else(|why| panic!("tests/known-failures.tsv: {why}")))
}

pub fn here(group: &str) -> Vec<&'static Row> {
    all()
        .iter()
        .filter(|row| row.group == group && row.applies_here())
        .collect()
}

pub fn slug(words: &str) -> String {
    words.replace(' ', "_")
}
