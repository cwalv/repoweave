use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub(crate) const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub(crate) version: u32,
    pub(crate) id: String,
    pub(crate) created_ms: u64,
    pub(crate) verb: String,
    pub(crate) args: Vec<String>,
    pub(crate) who: Who,
    pub(crate) parents: Vec<String>,
    pub(crate) repos: Vec<RepoStep>,
    pub(crate) captures: Vec<Capture>,
    pub(crate) state: State,
    pub(crate) waits_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Who {
    pub(crate) workweave: String,
    pub(crate) host: String,
    pub(crate) pid: u32,
}

/// `before` and every id in `ops` are snapshot ids the log never interprets.
/// `ops` holds each operation the verb made in the repo, in order: a sibling
/// checkout's operation can sit between two of them, so the span from `before`
/// to the last is not the verb's to revert.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RepoStep {
    pub(crate) repo: String,
    pub(crate) before: String,
    pub(crate) ops: Vec<String>,
    pub(crate) finished: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Capture {
    pub(crate) checkout: String,
    pub(crate) path: String,
    pub(crate) hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Open,
    Done,
    Reverted { by: String },
}

impl Who {
    pub(crate) fn this_process(workweave: &str) -> Who {
        Who {
            workweave: workweave.to_owned(),
            host: crate::liveness::host(),
            pid: std::process::id(),
        }
    }
}

impl Entry {
    pub(crate) fn holder_gone(&self) -> bool {
        crate::liveness::holder_is_gone(&crate::liveness::body_of(self.who.pid, &self.who.host))
    }
}

#[derive(Debug)]
pub(crate) enum Read {
    Entry(Box<Entry>),
    UnknownVersion(serde_json::Value),
    Torn(String),
}

#[derive(Debug)]
pub(crate) struct Listed {
    pub(crate) file: PathBuf,
    pub(crate) read: Read,
}

pub(crate) fn parse(bytes: &[u8]) -> Read {
    let value: serde_json::Value = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(e) => return Read::Torn(e.to_string()),
    };
    match value.get("version").and_then(serde_json::Value::as_u64) {
        Some(v) if v == u64::from(VERSION) => match serde_json::from_value(value) {
            Ok(entry) => Read::Entry(Box::new(entry)),
            Err(e) => Read::Torn(e.to_string()),
        },
        Some(_) => Read::UnknownVersion(value["version"].clone()),
        None => Read::Torn("no version".to_owned()),
    }
}
