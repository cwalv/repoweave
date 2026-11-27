//! The surfacing invariants of a weave or workweave root, checked after any
//! step that ran a tool or an rwv verb.
//!
//! Scope: what a root holds at the names rwv surfaces from `projects/<p>/`,
//! and what `rwv doctor --json` says of it. Held constant: the project dir is
//! `<root>/projects/<project>`; a directory holding a `.git` entry is a member
//! checkout and is not walked; `projects`, `.workweaves` and the tool output
//! directories in [`SKIPPED_DIRS`] are not walked. Never sampled: the contents
//! of members, the integrations' per-weave uncommitted wrapper files, and a
//! root with a project other than the one named.
//!
//! The names rwv surfaces are not listed here. They are the symlinks the
//! [`Baseline`] saw at the root before the step, plus every file the project
//! dir holds that the root also holds a path for. Which of them a tool writes
//! through its link is not listed either: a real file at a surfaced name is
//! `pending-adoption` only when doctor says it is a tool's write waiting to be
//! taken into the project.
//!
//! A link that dangled in the baseline and whose project file is still absent
//! is [`Class::NotYetGenerated`]: the link stands before the lock a tool has
//! not yet written. Once the file exists it must be that link resolving into
//! the project ([`Class::Generated`]), or a real file doctor names as a tool's
//! write awaiting adoption; never a dangling link and never a stray real file.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const SKIPPED_DIRS: &[&str] = &[
    "projects",
    ".workweaves",
    ".git",
    "node_modules",
    "target",
    ".venv",
    "__pycache__",
    ".pnpm-store",
];

const PENDING_ADOPTION_PHRASE: &str = "not yet taken into";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strictness {
    /// A written-through file may be a real file waiting to be adopted.
    Lenient,
    /// Only a link is acceptable.
    Strict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Link,
    PendingAdoption,
    NotYetGenerated,
    /// A link that stood before its file and now resolves into the project:
    /// the tool's first write went through it.
    Generated,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LinkState {
    dangling: bool,
    project_file_present: bool,
}

/// The symlinks at a root before a step.
#[derive(Clone, Debug, Default)]
pub struct Baseline {
    links: BTreeMap<String, LinkState>,
}

impl Baseline {
    pub fn capture(root: &Path, project: &str) -> Baseline {
        let project_dir = project_dir(root, project);
        let links = root_symlinks(root)
            .into_iter()
            .map(|rel| {
                let state = LinkState {
                    dangling: !root.join(&rel).exists(),
                    project_file_present: project_dir.join(&rel).symlink_metadata().is_ok(),
                };
                (rel, state)
            })
            .collect();
        Baseline { links }
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.links.keys().map(String::as_str)
    }
}

#[derive(Debug, Default)]
pub struct Report {
    pub violations: Vec<String>,
    pub classes: BTreeMap<String, Class>,
}

impl Report {
    pub fn assert_clean(&self, context: &str) {
        assert!(
            self.violations.is_empty(),
            "{context}: {} surfacing violation(s):\n  {}\nclassified: {:?}",
            self.violations.len(),
            self.violations.join("\n  "),
            self.classes
        );
    }
}

fn project_dir(root: &Path, project: &str) -> PathBuf {
    root.join("projects").join(project)
}

fn is_member_checkout(dir: &Path) -> bool {
    dir.join(".git").symlink_metadata().is_ok()
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, std::fs::Metadata)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = path.symlink_metadata() else {
            continue;
        };
        let rel = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let name = entry.file_name().to_string_lossy().into_owned();
        if meta.is_dir() {
            if SKIPPED_DIRS.contains(&name.as_str()) || is_member_checkout(&path) {
                continue;
            }
            walk(root, &path, out);
        } else {
            out.push((rel, meta));
        }
    }
}

fn root_entries(root: &Path) -> Vec<(String, std::fs::Metadata)> {
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

fn root_symlinks(root: &Path) -> Vec<String> {
    root_entries(root)
        .into_iter()
        .filter(|(_, meta)| meta.file_type().is_symlink())
        .map(|(rel, _)| rel)
        .collect()
}

fn project_files(project_dir: &Path) -> BTreeSet<String> {
    fn go(base: &Path, dir: &Path, out: &mut BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            if name == ".git" || SKIPPED_DIRS.iter().any(|skipped| name == *skipped) {
                continue;
            }
            let Ok(meta) = path.symlink_metadata() else {
                continue;
            };
            if meta.is_dir() {
                go(base, &path, out);
            } else {
                out.insert(
                    path.strip_prefix(base)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
        }
    }
    let mut out = BTreeSet::new();
    go(project_dir, project_dir, &mut out);
    out
}

/// Every finding `rwv doctor --json` reports from `root`, one compact JSON
/// document each, or the reason the output could not be read.
pub fn doctor_findings(root: &Path) -> Result<Vec<String>, String> {
    let out = super::rwv()
        .args(["doctor", "--json"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("rwv doctor did not run: {e}"))?;
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).map_err(|e| {
        format!(
            "doctor --json is not JSON: {e}\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })?;
    Ok(["violations", "issues"]
        .iter()
        .flat_map(|channel| json[channel].as_array().cloned().unwrap_or_default())
        .map(|finding| finding.to_string())
        .collect())
}

/// Check `root`, reading doctor from the shipped binary.
///
/// A finding is accepted only if some entry of `allowed_findings` is a
/// substring of it, or it is the pending-adoption finding of a name that
/// is classified `pending-adoption` under [`Strictness::Lenient`].
pub fn check(
    root: &Path,
    project: &str,
    baseline: &Baseline,
    strictness: Strictness,
    allowed_findings: &[&str],
) -> Report {
    let (findings, unreadable) = match doctor_findings(root) {
        Ok(findings) => (findings, None),
        Err(why) => (Vec::new(), Some(why)),
    };
    let mut report = check_with_findings(root, project, baseline, strictness, &findings);
    if let Some(why) = unreadable {
        report.violations.push(format!("doctor: {why}"));
    }
    let adopted: Vec<&String> = report
        .classes
        .iter()
        .filter(|(_, class)| **class == Class::PendingAdoption)
        .map(|(name, _)| name)
        .collect();
    for finding in &findings {
        let tolerated = allowed_findings.iter().any(|a| finding.contains(a))
            || (strictness == Strictness::Lenient
                && finding.contains(PENDING_ADOPTION_PHRASE)
                && adopted
                    .iter()
                    .any(|name| finding.contains(&format!("`{name}`"))));
        if !tolerated {
            report.violations.push(format!("doctor reports {finding}"));
        }
    }
    report
}

/// The filesystem and ledger checks, given the doctor findings already read.
pub fn check_with_findings(
    root: &Path,
    project: &str,
    baseline: &Baseline,
    strictness: Strictness,
    findings: &[String],
) -> Report {
    let mut report = Report::default();
    let project_dir = project_dir(root, project);
    let projects_prefix = repoweave::path_spelling::CanonicalPath::of(&project_dir);
    let entries = root_entries(root);

    for (rel, meta) in &entries {
        if !meta.file_type().is_symlink() {
            continue;
        }
        let path = root.join(rel);
        match repoweave::path_spelling::resolve(&path) {
            Ok(resolved)
                if projects_prefix
                    .contains(&repoweave::path_spelling::CanonicalPath::of(&resolved)) => {}
            Ok(resolved) => report.violations.push(format!(
                "link `{rel}` resolves to {}, outside {}",
                resolved.display(),
                project_dir.display()
            )),
            Err(_) => {
                let was_unborn = baseline
                    .links
                    .get(rel)
                    .is_some_and(|state| state.dangling && !state.project_file_present)
                    && project_dir.join(rel).symlink_metadata().is_err();
                if !was_unborn {
                    report
                        .violations
                        .push(format!("link `{rel}` dangles: its target is gone"));
                }
            }
        }
    }

    let mut surfaced: BTreeSet<String> = baseline.names().map(str::to_owned).collect();
    for name in project_files(&project_dir) {
        if root.join(&name).symlink_metadata().is_ok() {
            surfaced.insert(name);
        }
    }
    for name in &surfaced {
        let path = root.join(name);
        let Ok(meta) = path.symlink_metadata() else {
            report
                .violations
                .push(format!("surfaced name `{name}` is gone from the root"));
            continue;
        };
        if meta.file_type().is_symlink() {
            let was_unborn = baseline
                .links
                .get(name)
                .is_some_and(|state| state.dangling && !state.project_file_present);
            let class = match (path.exists(), was_unborn) {
                (false, _) => Class::NotYetGenerated,
                (true, true) => Class::Generated,
                (true, false) => Class::Link,
            };
            if report
                .violations
                .iter()
                .all(|v| !v.contains(&format!("`{name}`")))
            {
                report.classes.insert(name.clone(), class);
            }
        } else if meta.is_file() {
            let pending = findings
                .iter()
                .any(|f| f.contains(PENDING_ADOPTION_PHRASE) && f.contains(&format!("`{name}`")));
            match (pending, strictness) {
                (true, Strictness::Lenient) => {
                    report.classes.insert(name.clone(), Class::PendingAdoption);
                }
                (true, Strictness::Strict) => report.violations.push(format!(
                    "`{name}` is a real file still pending adoption after the repair"
                )),
                (false, _) => report.violations.push(format!(
                    "`{name}` is a real file where rwv surfaces a link, and doctor does not \
                     name it as a tool's write awaiting adoption"
                )),
            }
        } else {
            report
                .violations
                .push(format!("`{name}` is a directory where rwv surfaces a link"));
        }
    }

    ledger_violations(&project_dir, &mut report);
    report
}

fn ledger_violations(project_dir: &Path, report: &mut Report) {
    let ledger = project_dir.join(".rwv-owned-digests");
    let Ok(text) = std::fs::read_to_string(&ledger) else {
        return;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        report
            .violations
            .push(".rwv-owned-digests is not JSON".to_string());
        return;
    };
    for name in json["generated"]
        .as_object()
        .into_iter()
        .flat_map(|map| map.keys())
    {
        if project_dir.join(name).symlink_metadata().is_err() {
            report.violations.push(format!(
                ".rwv-owned-digests names `{name}`, which the project dir does not hold"
            ));
        }
    }
}
